// Imperative three.js scene for the toolpath viewer. React drives it through setters.
import { MachineModel, type MachineLook } from "./machine";
import * as THREE from "three";
import { currentTheme, onTheme, type ViewColors } from "../theme";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { LineSegments2 } from "three/examples/jsm/lines/LineSegments2.js";
import { LineSegmentsGeometry } from "three/examples/jsm/lines/LineSegmentsGeometry.js";
import { LineMaterial } from "three/examples/jsm/lines/LineMaterial.js";
import { Move, type ViewPath } from "./path";
import type { CutBit, CutGrid, GridRect } from "../api/types";
import { CutStock, type StockLook, type StockView } from "./cutstock";
import { depthAt, topAt } from "./heightmap";
import { onLevel, seenSpot, type Board, type Spot } from "./pick";
import type { Box, Vec3 } from "../bed";

export type { Vec3 };
export type ViewName = "top" | "front" | "right" | "iso" | "fit" | "machine";
export type ColorMode = "depth" | "type";
/** Stock outline in work coordinates (mm). */
export type StockOutline = { x0: number; y0: number; width: number; depth: number; top: number; bottom: number };
/** A marked screw in work coordinates (mm). `keepOut` is the radius the bit's center must stay outside of. */
export type ScrewMark = { x: number; y: number; z: number; radius: number; keepOut: number; hit: boolean };

// Grid, bed and outline colours follow the theme (setTheme); the toolpath colours do not, so a
// cut always reads the same way.
const COLORS = {
  bed: 0x12161d,
  gridMinor: 0x22272d,
  gridMajor: 0x333a42,
  envelope: 0x74808c,
  rapid: 0xf87171,
  feed: 0x38bdf8,
  arc: 0xa78bfa,
  done: 0x4ade80,
  depthHigh: new THREE.Color(0x67e8f9),
  depthMid: new THREE.Color(0x818cf8),
  depthLow: new THREE.Color(0xf472b6),
  bbox: 0xf5f5f4,
  tool: 0xd4d4d8,
  toolTip: 0xff8a3d,
  screw: 0xfbbf24,
  screwHit: 0xef4444,
  lap: 0xfb923c,
};

export class ViewPathScene {
  readonly renderer: THREE.WebGLRenderer;
  private persp: THREE.PerspectiveCamera;
  private ortho: THREE.OrthographicCamera;
  private camera: THREE.PerspectiveCamera | THREE.OrthographicCamera;
  readonly controls: OrbitControls;
  private scene = new THREE.Scene();
  private world = new THREE.Group(); // work coordinate system
  private bedGroup = new THREE.Group();
  private pathGroup = new THREE.Group();
  private tool = new THREE.Group();
  private ghost = new THREE.Group();
  private screwGroup = new THREE.Group();
  private lapGroup = new THREE.Group();
  private stockGroup = new THREE.Group();
  private stockBoxGroup = new THREE.Group();
  private look: StockLook = { wood: "plain", grainY: false, paint: null, depthColors: false };
  private cut: CutStock;
  private grid: CutGrid | null = null;
  private toolBitKey = "?";
  private ghostBitKey = "?";
  private stockBox: StockOutline | null = null;
  private plumb: THREE.Line;
  private machine = new MachineModel();
  private resizeObs: ResizeObserver;
  /** Camera state last seen, and when it last moved (the close-up mesh waits for it to settle). */
  private viewKey = "";
  private viewMovedAt = 0;
  private viewPending = false;

  private toolpath: ViewPath | null = null;
  private cutGeom: THREE.BufferGeometry | null = null;
  private rapidGeom: THREE.BufferGeometry | null = null;
  private rapidLines: THREE.LineSegments | null = null;
  private cutLines: THREE.LineSegments | null = null;
  private showCuts = true;
  private cutPrefix = new Uint32Array(1); // cut segments before global segment i
  private rapidPrefix = new Uint32Array(1);
  private baseColors: Float32Array | null = null;
  private doneUpTo = 0; // global segment index painted as done
  private colorMode: ColorMode = "depth";
  private showRapids = true;
  /** The machine's travel, work mm. */
  private bed: Box = { min: { x: 0, y: 0, z: -100 }, max: { x: 800, y: 800, z: 0 } };
  private toolPos: Vec3 = { x: 0, y: 0, z: 0 };
  private follow = false;
  private floorZ = 0;
  private dirtyBed = true;
  private dirty = true;

  constructor(private host: HTMLElement) {
    // Transparent, so the page's backdrop shows behind the bed (the theme paints it in CSS).
    this.renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true });
    this.renderer.setClearColor(0x000000, 0);
    this.setTheme(currentTheme().view);
    this.offTheme = onTheme((t) => this.setTheme(t.view));
    host.appendChild(this.renderer.domElement);
    // The graphics card can start over: the laptop slept, or its driver was updated. three.js sets
    // itself up again then, but the picture stays empty until something is drawn.
    this.renderer.domElement.addEventListener("webglcontextrestored", this.onGraphicsBack);

    this.persp = new THREE.PerspectiveCamera(40, 1, 0.5, 20000);
    this.persp.up.set(0, 0, 1);
    this.persp.position.set(300, -500, 400);
    // Flat views (top/front/side) use an orthographic camera so nothing is distorted.
    this.ortho = new THREE.OrthographicCamera(-1, 1, 1, -1, -20000, 20000);
    this.ortho.up.set(0, 0, 1);
    this.camera = this.persp;

    // Registered before OrbitControls so a trackpad gesture can be taken before it sees it.
    this.renderer.domElement.addEventListener("wheel", this.onWheel, { passive: false });
    this.controls = new OrbitControls(this.camera, this.renderer.domElement);
    this.controls.enableDamping = true;
    this.controls.dampingFactor = 0.12;
    this.controls.screenSpacePanning = true;
    this.controls.mouseButtons = { LEFT: THREE.MOUSE.ROTATE, MIDDLE: THREE.MOUSE.PAN, RIGHT: THREE.MOUSE.PAN };
    this.controls.addEventListener("change", () => this.invalidate());

    this.scene.add(new THREE.HemisphereLight(0xffffff, 0x334155, 2.2));
    const sun = new THREE.DirectionalLight(0xffffff, 1.5);
    sun.position.set(1, -2, 3);
    this.scene.add(sun);

    this.scene.add(this.world);
    this.world.add(this.bedGroup, this.stockGroup, this.stockBoxGroup, this.pathGroup, this.screwGroup, this.lapGroup, this.ghost, this.tool);
    this.world.add(makeAxes(25));
    this.world.add(this.machine.group);

    this.cut = new CutStock(this.renderer);
    this.cut.onChange = () => this.invalidate();
    this.stockGroup.add(this.cut.group);
    this.setToolBit(null);
    this.setGhostBit(null);
    this.tool.renderOrder = 2;
    this.ghost.renderOrder = 2;
    this.ghost.visible = false;

    const plumbGeom = new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(), new THREE.Vector3(0, 0, -1)]);
    this.plumb = new THREE.Line(plumbGeom, new THREE.LineDashedMaterial({ color: COLORS.toolTip, dashSize: 3, gapSize: 3, transparent: true, opacity: 0.5 }));
    this.world.add(this.plumb);

    this.resizeObs = new ResizeObserver(() => this.resize());
    this.resizeObs.observe(host);
    this.resize();
    this.rebuildBed();
    this.setView("top");

    this.renderer.setAnimationLoop(() => this.frame());
  }

  dispose() {
    this.offTheme();
    this.renderer.domElement.removeEventListener("wheel", this.onWheel);
    this.renderer.domElement.removeEventListener("webglcontextrestored", this.onGraphicsBack);
    this.renderer.setAnimationLoop(null);
    this.resizeObs.disconnect();
    this.controls.dispose();
    this.clearPath();
    this.cut.dispose();
    this.machine.dispose();
    this.renderer.dispose();
    this.renderer.domElement.remove();
  }

  private onGraphicsBack = () => this.invalidate();

  private resize() {
    const w = this.host.clientWidth || 1;
    const h = this.host.clientHeight || 1;
    this.screenScale = window.devicePixelRatio;
    this.renderer.setPixelRatio(Math.min(this.screenScale, 2));
    this.renderer.setSize(w, h, false);
    this.persp.aspect = w / h;
    this.applyClear();
    this.persp.updateProjectionMatrix();
    this.updateOrthoFrustum();
    this.invalidate();
  }

  /** Real pixels per page pixel when the view was last sized. */
  private screenScale = 1;

  /** Canvas pixels hidden under floating panels at the left and right. Views then fit and centre
   *  in what is left (the CAM page's 3D result lies under the tool rail and the job column). */
  setClear(left: number, right: number) {
    this.clearPx = [Math.max(0, left), Math.max(0, right)];
    this.applyClear();
    this.invalidate();
  }
  private clearPx: [number, number] = [0, 0];
  private applyClear() {
    const [l, r] = this.clearPx;
    if (!l && !r) {
      this.persp.clearViewOffset();
      this.ortho.clearViewOffset();
      return;
    }
    const w = this.host.clientWidth || 1;
    const h = this.host.clientHeight || 1;
    const shift = (r - l) / 2;
    this.persp.setViewOffset(w, h, shift, 0, w, h);
    this.ortho.setViewOffset(w, h, shift, 0, w, h);
  }

  /** Something visible changed: draw on the next frame. */
  private invalidate() {
    this.dirty = true;
  }

  // Draws only when something changed, so a still view costs nothing (the cut surface is a
  // big mesh, and a laptop shouldn't redraw it 60 times a second for no reason).
  private frame() {
    // On a monitor with another scaling the view keeps its size on the page, so nothing else tells.
    if (window.devicePixelRatio !== this.screenScale) this.resize();
    if (this.dirtyBed) this.rebuildBed();
    if (this.follow) {
      const t = new THREE.Vector3(this.toolPos.x, this.toolPos.y, this.toolPos.z);
      const delta = t.sub(this.controls.target).multiplyScalar(0.15);
      if (delta.lengthSq() > 1e-8) {
        this.controls.target.add(delta);
        this.camera.position.add(delta);
        this.dirty = true;
      }
    }
    // Looking down through the gantry, or straight in from the front or side (flat views):
    // the machine would hide the job, so draw it fainter.
    if (this.machine.group.visible) {
      const d = this.camera.getWorldDirection(new THREE.Vector3());
      const faded = this.camera === this.ortho || d.z < -0.85;
      if (this.machine.setFaded(faded)) this.dirty = true;
    }
    this.controls.update(); // fires "change" while the view is moving or easing to a stop
    this.watchView();
    if (!this.dirty) return;
    this.dirty = false;
    this.setRange();
    this.renderer.render(this.scene, this.camera);
  }

  /** How near and how far the 3D camera sees goes along with the zoom. Out from a small job, the
   *  bed and the machine must not end halfway; close up, the depths must stay fine. */
  private setRange() {
    if (this.camera !== this.persp) return;
    const eye = this.persp.position;
    const dist = eye.distanceTo(this.controls.target);
    const { min, max } = this.bed;
    const size = Math.hypot(max.x - min.x, max.y - min.y);
    const toBed = eye.distanceTo(new THREE.Vector3((min.x + max.x) / 2, (min.y + max.y) / 2, this.floorZ));
    this.persp.near = Math.max(0.1, dist / 1000);
    this.persp.far = Math.max(dist * 20, toBed + size + 1000);
    this.persp.updateProjectionMatrix();
  }

  // Once the camera has settled for a moment, tell the cut stock what is in view so it can draw
  // the close-up mesh there (building it while the view moves would stutter).
  private watchView() {
    const c = this.camera;
    const e = c.matrixWorld.elements;
    const el = this.renderer.domElement;
    const key = `${e.map((v) => v.toFixed(4)).join(",")}|${c.type}|${c instanceof THREE.OrthographicCamera ? c.zoom.toFixed(5) + "," + c.top.toFixed(3) + "," + c.right.toFixed(3) : (c as THREE.PerspectiveCamera).fov}|${el.width}x${el.height}`;
    const now = performance.now();
    if (key !== this.viewKey) {
      this.viewKey = key;
      this.viewMovedAt = now;
      this.viewPending = true;
      return;
    }
    if (this.viewPending && now - this.viewMovedAt > 160) {
      this.viewPending = false;
      this.cut.setView(this.stockView());
    }
  }

  /** What the camera sees on the board's top (work mm), or null with no cut stock. */
  private stockView(): StockView | null {
    const g = this.grid;
    if (!g) return null;
    this.world.updateMatrixWorld();
    const plane = new THREE.Plane(new THREE.Vector3(0, 0, 1), -g.top).applyMatrix4(this.world.matrixWorld);
    const ray = new THREE.Raycaster();
    const hit = new THREE.Vector3();
    const gx1 = g.x0 + (g.nx - 1) * g.res, gy1 = g.y0 + (g.ny - 1) * g.res;
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity, missed = false;
    let cx: number | null = null, cy = 0;
    for (let a = -1; a <= 1.0001; a += 0.25) {
      for (let b = -1; b <= 1.0001; b += 0.25) {
        ray.setFromCamera(new THREE.Vector2(a, b), this.camera);
        if (!ray.ray.intersectPlane(plane, hit)) {
          missed = true;
          continue;
        }
        this.world.worldToLocal(hit);
        x0 = Math.min(x0, hit.x); y0 = Math.min(y0, hit.y);
        x1 = Math.max(x1, hit.x); y1 = Math.max(y1, hit.y);
        if (Math.abs(a) < 1e-6 && Math.abs(b) < 1e-6) {
          cx = hit.x;
          cy = hit.y;
        }
      }
    }
    if (missed) {
      // Looking past the horizon: the view runs off to the board's edges.
      x0 = Math.min(x0, g.x0); y0 = Math.min(y0, g.y0);
      x1 = Math.max(x1, gx1); y1 = Math.max(y1, gy1);
    }
    if (cx === null) {
      const t = this.world.worldToLocal(this.controls.target.clone());
      cx = t.x;
      cy = t.y;
    }
    // Screen pixels per mm on the board at the middle of the view.
    const el = this.renderer.domElement.getBoundingClientRect();
    const px = (x: number, y: number) => {
      const v = this.world.localToWorld(new THREE.Vector3(x, y, g.top)).project(this.camera);
      return new THREE.Vector2((v.x * el.width) / 2, (v.y * el.height) / 2);
    };
    const p0 = px(cx, cy);
    const pxPerMm = Math.max(px(cx + 1, cy).distanceTo(p0), px(cx, cy + 1).distanceTo(p0));
    if (!(x1 > x0 && y1 > y0) || !Number.isFinite(pxPerMm)) return null;
    return { x0, y0, x1, y1, cx, cy, pxPerMm };
  }

  // ---------- tool ----------

  /**
   * Draw a bit: its real cutting end turned from the profile the simulation cuts with (ball,
   * V with its tip, flat...), the flutes, a shank and the collet. The tip sits at the group's
   * origin. Null draws a generic 1/4" end mill.
   */
  private buildTool(group: THREE.Group, bit: CutBit | null, opacity: number) {
    disposeChildren(group);
    const see = opacity < 1;
    const mat = new THREE.MeshStandardMaterial({ color: COLORS.tool, metalness: 0.7, roughness: 0.35, transparent: see, opacity });
    const tipMat = new THREE.MeshStandardMaterial({ color: COLORS.toolTip, metalness: 0.4, roughness: 0.4, emissive: COLORS.toolTip, emissiveIntensity: 0.25, transparent: see, opacity, side: THREE.DoubleSide });
    const r = bit?.radius ?? 3.175;
    const outline = bit?.outline?.length ? bit.outline : [[0, 0], [r, 0]];
    const pts = outline.map(([d, h]) => new THREE.Vector2(Math.max(d, 1e-4), h));
    const endH = pts[pts.length - 1].y;
    const flute = Math.max(endH + 1.5, Math.min(22, Math.max(8, r * 6)));
    const shank = r < 1.6 ? 1.5875 : 3.175;
    pts.push(new THREE.Vector2(r, flute), new THREE.Vector2(1e-4, flute));
    const cutter = new THREE.Mesh(new THREE.LatheGeometry(pts, 48), tipMat);
    const top = flute + 30;
    const body = new THREE.Mesh(
      new THREE.LatheGeometry([new THREE.Vector2(1e-4, flute), new THREE.Vector2(shank, flute), new THREE.Vector2(shank, top), new THREE.Vector2(1e-4, top)], 32),
      mat,
    );
    const collet = new THREE.Mesh(new THREE.CylinderGeometry(9, 6, 14, 32), mat);
    for (const m of [cutter, body, collet]) {
      m.rotation.x = Math.PI / 2; // lathe and cylinder stand along Y; the spindle is Z
      if (m === collet) m.position.set(0, 0, top + 7);
      group.add(m);
    }
  }

  /** The bit the machine is cutting with (null: a generic one). */
  setToolBit(bit: CutBit | null) {
    const key = bit ? JSON.stringify(bit.outline) + bit.radius : "";
    if (key === this.toolBitKey) return;
    this.toolBitKey = key;
    this.buildTool(this.tool, bit, 1);
    this.invalidate();
  }

  /** The bit at the scrubber's position. */
  setGhostBit(bit: CutBit | null) {
    const key = bit ? JSON.stringify(bit.outline) + bit.radius : "";
    if (key === this.ghostBitKey) return;
    this.ghostBitKey = key;
    this.buildTool(this.ghost, bit, 0.45);
    this.invalidate();
  }

  /** Work XY of the spot seen under a screen point, on the board or on the bed. Null: neither. */
  pickWork(clientX: number, clientY: number): Spot | null {
    const { from, dir } = this.sight(clientX, clientY);
    const { min, max } = this.bed;
    return seenSpot(from, dir, this.board(), { x0: min.x, y0: min.y, x1: max.x, y1: max.y, z: this.floorZ });
  }

  /** Work XY under a screen point on the Z0 plane, for dragging the job over it. */
  pickLevel(clientX: number, clientY: number): Spot | null {
    const { from, dir } = this.sight(clientX, clientY);
    return onLevel(from, dir, 0);
  }

  /** The line of sight through a screen point, in work coordinates. */
  private sight(clientX: number, clientY: number) {
    const rect = this.renderer.domElement.getBoundingClientRect();
    const ndc = new THREE.Vector2(((clientX - rect.left) / rect.width) * 2 - 1, -((clientY - rect.top) / rect.height) * 2 + 1);
    this.camera.updateMatrixWorld();
    this.world.updateMatrixWorld();
    const caster = new THREE.Raycaster();
    caster.setFromCamera(ndc, this.camera);
    const { ray } = caster;
    // A flat view draws what lies behind its camera as well.
    if (this.camera === this.ortho) ray.origin.addScaledVector(ray.direction, -20000);
    ray.applyMatrix4(this.world.matrixWorld.clone().invert());
    return { from: ray.origin, dir: ray.direction };
  }

  /** The board as it is drawn: cut, a plain block, or with none set up, the job's own outline. */
  private board(): Board | null {
    const g = this.grid;
    const b = g?.stock ?? this.stockBox ?? (g && { x0: g.x0, y0: g.y0, width: (g.nx - 1) * g.res, depth: (g.ny - 1) * g.res, top: g.top, bottom: g.bottom });
    if (b) {
      const box = { x0: b.x0, y0: b.y0, x1: b.x0 + b.width, y1: b.y0 + b.depth, bottom: b.bottom, top: b.top };
      return g ? { ...box, top: Math.max(b.top, g.topMax), surface: (x, y) => topAt(g, x, y) - depthAt(g, x, y) } : box;
    }
    const job = this.toolpath?.cutBounds;
    return job && job.min[2] < 0 ? { x0: job.min[0], y0: job.min[1], x1: job.max[0], y1: job.max[1], bottom: job.min[2], top: 0 } : null;
  }

  setToolPosition(p: Vec3) {
    this.invalidate();
    this.toolPos = p;
    this.tool.position.set(p.x, p.y, p.z);
    this.machine.setPosition(p);
    this.updatePlumb();
  }

  private updatePlumb() {
    const p = this.toolPos;
    const attr = this.plumb.geometry.getAttribute("position") as THREE.BufferAttribute;
    attr.setXYZ(0, p.x, p.y, p.z);
    attr.setXYZ(1, p.x, p.y, this.floorZ);
    attr.needsUpdate = true;
    this.plumb.computeLineDistances();
    this.plumb.visible = p.z - this.floorZ > 1;
  }

  /** The 3D Shapeoko around the bed: off, see-through or solid. */
  setMachineLook(look: MachineLook) {
    this.machine.setLook(look);
    this.dirtyBed = true;
    this.invalidate();
  }

  setFollowTool(on: boolean) {
    this.invalidate();
    this.follow = on;
  }

  // ---------- machine bed ----------

  /** The machine's travel, in work coordinates (see bed.ts). It changes when a controller
   *  connects and when a zero is set: a view of the whole bed goes along with it, unless the
   *  user has moved the camera since. */
  setBed(box: Box) {
    const f = this.framed;
    const mine = !!f && this.camera.position.distanceTo(f.pos) < 0.5 && this.controls.target.distanceTo(f.target) < 0.5 && Math.abs(this.camera.zoom - 1) < 1e-3;
    this.bed = box;
    this.dirtyBed = true;
    this.invalidate();
    if (mine && !this.frameBox && (f.view === "top" || f.view === "machine" || !this.toolpath?.allBounds)) this.setView(f.view);
  }
  /** Where `setView` put the camera. */
  private framed: { view: ViewName; pos: THREE.Vector3; target: THREE.Vector3 } | null = null;

  private offTheme: () => void = () => {};
  private bboxMat: THREE.LineBasicMaterial | null = null;
  private cutMat: THREE.LineBasicMaterial | null = null;
  /** On a light theme the path colours are drawn deeper, so they still stand out on the pale bed. */
  private pathTint = 0xffffff;
  /** Take the grid, bed and outline colours from the theme. */
  setTheme(v: ViewColors) {
    const n = (c: string) => new THREE.Color(c).getHex();
    COLORS.bed = n(v.bed);
    COLORS.gridMinor = n(v.grid);
    COLORS.gridMajor = n(v.gridMajor);
    COLORS.envelope = n(v.envelope);
    COLORS.bbox = n(v.bbox);
    this.bboxMat?.color.setHex(COLORS.bbox);
    this.pathTint = v.dark ? 0xffffff : 0x8a8a8a;
    this.cutMat?.color.setHex(this.pathTint);
    this.dirtyBed = true;
    this.invalidate();
  }

  private rebuildBed() {
    this.dirtyBed = false;
    this.dirty = true;
    disposeChildren(this.bedGroup);
    const env = this.bed;
    const z = this.floorZ;
    const minor: number[] = [];
    const major: number[] = [];
    // A line per centimetre, a stronger one every ten; coarser on a really big machine.
    const step = Math.max(env.max.x - env.min.x, env.max.y - env.min.y) > 3000 ? 100 : 10;
    const x0 = Math.ceil(env.min.x / step) * step;
    const y0 = Math.ceil(env.min.y / step) * step;
    for (let x = x0; x <= env.max.x; x += step) {
      (Math.round(x) % (step * 10) === 0 ? major : minor).push(x, env.min.y, z, x, env.max.y, z);
    }
    for (let y = y0; y <= env.max.y; y += step) {
      (Math.round(y) % (step * 10) === 0 ? major : minor).push(env.min.x, y, z, env.max.x, y, z);
    }
    this.bedGroup.add(lines(minor, COLORS.gridMinor));
    this.bedGroup.add(lines(major, COLORS.gridMajor));

    const bed = new THREE.Mesh(
      new THREE.PlaneGeometry(env.max.x - env.min.x, env.max.y - env.min.y),
      new THREE.MeshBasicMaterial({ color: COLORS.bed, transparent: true, opacity: 0.85, depthWrite: false }),
    );
    bed.position.set((env.min.x + env.max.x) / 2, (env.min.y + env.max.y) / 2, z - 0.05);
    bed.renderOrder = -1;
    this.bedGroup.add(bed);

    if (!this.frameBox) {
      const box = new THREE.Box3(new THREE.Vector3(env.min.x, env.min.y, env.min.z), new THREE.Vector3(env.max.x, env.max.y, env.max.z));
      const helper = new THREE.Box3Helper(box, COLORS.envelope);
      (helper.material as THREE.LineBasicMaterial).transparent = true;
      (helper.material as THREE.LineBasicMaterial).opacity = 0.5;
      this.bedGroup.add(helper);
    }

    if (this.machine.group.visible) {
      this.machine.build(env, z);
      this.machine.setPosition(this.toolPos);
    }
  }

  // ---------- screws ----------

  /** Draw marked screws: a head at its real height, a post down to the bed, and the keep-out circle. */
  setScrews(screws: ScrewMark[]) {
    this.invalidate();
    disposeChildren(this.screwGroup);
    for (const s of screws) {
      const color = s.hit ? COLORS.screwHit : COLORS.screw;
      const head = new THREE.Mesh(
        new THREE.CylinderGeometry(s.radius, s.radius, 3, 24),
        new THREE.MeshStandardMaterial({ color, metalness: 0.5, roughness: 0.4, emissive: color, emissiveIntensity: s.hit ? 0.6 : 0.2 }),
      );
      head.rotation.x = Math.PI / 2;
      head.position.set(s.x, s.y, s.z - 1.5);
      this.screwGroup.add(head);

      const ring: number[] = [];
      for (let i = 0; i < 48; i++) {
        const a0 = (i / 48) * Math.PI * 2;
        const a1 = ((i + 1) / 48) * Math.PI * 2;
        ring.push(s.x + Math.cos(a0) * s.keepOut, s.y + Math.sin(a0) * s.keepOut, s.z, s.x + Math.cos(a1) * s.keepOut, s.y + Math.sin(a1) * s.keepOut, s.z);
      }
      // Cross through the center so the mark is easy to spot from straight above.
      ring.push(s.x - s.keepOut, s.y, s.z, s.x + s.keepOut, s.y, s.z, s.x, s.y - s.keepOut, s.z, s.x, s.y + s.keepOut, s.z);
      this.screwGroup.add(lines(ring, color));
    }
  }

  /** The Trace laps (work mm) at their hover height, or null to clear them. */
  setLap(loops: [number, number][][] | null, z: number) {
    this.invalidate();
    disposeChildren(this.lapGroup);
    if (!loops) return;
    const seg: number[] = [];
    for (const pts of loops) {
      if (pts.length < 2) continue;
      for (let i = 0; i < pts.length; i++) {
        const a = pts[i];
        const b = pts[(i + 1) % pts.length];
        seg.push(a[0], a[1], z, b[0], b[1], z);
      }
    }
    if (!seg.length) return;
    // A wide line drawn over everything: with no extra clearance a lap sits right on
    // the job's own outer cuts, and a hairline there could not be told from them.
    const geo = new LineSegmentsGeometry();
    geo.setPositions(seg);
    const mat = new LineMaterial({ color: COLORS.lap, linewidth: 3, depthTest: false, transparent: true });
    const lap = new LineSegments2(geo, mat);
    lap.renderOrder = 20;
    this.lapGroup.add(lap);
  }

  // ---------- move job ----------

  /** While on, left-drag belongs to the Move job tool instead of turning the view. */
  setMoveMode(on: boolean) {
    this.invalidate();
    this.controls.mouseButtons = { LEFT: on ? (-1 as unknown as THREE.MOUSE) : THREE.MOUSE.ROTATE, MIDDLE: THREE.MOUSE.PAN, RIGHT: THREE.MOUSE.PAN };
    this.controls.touches = { ONE: on ? (-1 as unknown as THREE.TOUCH) : THREE.TOUCH.ROTATE, TWO: THREE.TOUCH.DOLLY_PAN };
    if (!on) this.pathGroup.position.set(0, 0, 0);
  }

  /** Draw the toolpath shifted (preview only; the G-code changes on Apply). */
  setPathOffset(dx: number, dy: number) {
    this.invalidate();
    this.pathGroup.position.set(dx, dy, 0);
  }

  /** The bed sits under the stock when there is one, else just under the deepest cut. */
  private updateFloor() {
    const tp = this.toolpath;
    let z = tp?.cutBounds ? Math.min(0, tp.cutBounds.min[2]) - 0.5 : 0;
    const sb = this.grid?.stock?.bottom ?? this.stockBox?.bottom;
    if (sb !== undefined) z = Math.min(z, sb - 0.05);
    if (z === this.floorZ) return;
    this.floorZ = z;
    this.dirtyBed = true;
    this.updatePlumb();
  }

  // ---------- stock ----------

  /** Draw the stock from Stock setup: an outline, plus a see-through block unless the cut surface is shown. */
  setStockBox(b: StockOutline | null, solid: boolean) {
    this.invalidate();
    disposeChildren(this.stockBoxGroup);
    this.stockBox = b;
    this.updateFloor();
    if (!b) return;
    const min = new THREE.Vector3(b.x0, b.y0, b.bottom);
    const max = new THREE.Vector3(b.x0 + b.width, b.y0 + b.depth, b.top);
    const helper = new THREE.Box3Helper(new THREE.Box3(min, max), this.stockColor());
    this.stockBoxGroup.add(helper);
    if (solid) {
      const mesh = new THREE.Mesh(
        new THREE.BoxGeometry(b.width, b.depth, b.top - b.bottom),
        new THREE.MeshStandardMaterial({ color: this.stockColor(), transparent: true, opacity: 0.22, roughness: 0.9, depthWrite: false }),
      );
      mesh.position.set(b.x0 + b.width / 2, b.y0 + b.depth / 2, (b.top + b.bottom) / 2);
      this.stockBoxGroup.add(mesh);
    }
  }

  // ---------- material removal ----------

  /** How the cut stock looks: wood, paint, or coloured by depth. */
  setStockLook(look: StockLook) {
    this.look = look;
    this.cut.setLook(look);
  }

  private stockColor() {
    return CutStock.colorOf(this.look.wood);
  }

  /** The deepest cut in the stock shown (mm), for the depth colours' legend. */
  get deepestCut() {
    return this.cut.deepest;
  }

  /**
   * Draw the cut stock from the simulation: the grid over the part of the board the job reaches
   * (work mm), the rest of the board around it, and the board's sides. Null hides it.
   */
  setHeightmap(g: CutGrid | null) {
    this.invalidate();
    this.grid = g;
    if (g) {
      const cutFloor = this.toolpath?.cutBounds?.min[2];
      this.cut.setSpan(g.top - Math.max(g.bottom, cutFloor ?? g.top - 3));
    }
    this.cut.setGrid(g);
    this.viewPending = true; // the close-up mesh follows the new grid
    this.updateFloor();
  }

  /** Depths inside grid rectangle `r` changed (the grid's array was updated in place). */
  patchHeightmap(g: CutGrid, r: GridRect) {
    this.invalidate();
    if (g !== this.grid) {
      this.setHeightmap(g);
      return;
    }
    this.cut.patch(g, r);
  }

  // ---------- toolpath ----------

  private clearPath() {
    disposeChildren(this.pathGroup);
    this.cutGeom = this.rapidGeom = null;
    this.rapidLines = null;
    this.cutLines = null;
    this.baseColors = null;
  }

  setViewPath(tp: ViewPath | null) {
    this.invalidate();
    this.clearPath();
    this.toolpath = tp;
    this.doneUpTo = 0;
    this.updateFloor();
    if (!tp || tp.segmentCount === 0) return;

    let cuts = 0, rapids = 0;
    for (let i = 0; i < tp.segmentCount; i++) tp.kinds[i] === Move.Rapid ? rapids++ : cuts++;
    const cutPos = new Float32Array(cuts * 6);
    const rapidPos = new Float32Array(rapids * 6);
    this.cutPrefix = new Uint32Array(tp.segmentCount + 1);
    this.rapidPrefix = new Uint32Array(tp.segmentCount + 1);
    let c = 0, r = 0;
    for (let i = 0; i < tp.segmentCount; i++) {
      const src = tp.positions.subarray(i * 6, i * 6 + 6);
      if (tp.kinds[i] === Move.Rapid) rapidPos.set(src, r++ * 6);
      else cutPos.set(src, c++ * 6);
      this.cutPrefix[i + 1] = c;
      this.rapidPrefix[i + 1] = r;
    }

    this.cutGeom = new THREE.BufferGeometry();
    this.cutGeom.setAttribute("position", new THREE.BufferAttribute(cutPos, 3));
    this.cutGeom.setAttribute("color", new THREE.BufferAttribute(new Float32Array(cuts * 6), 3));
    // Cut lines sit below the wood until they are cut, so with "Cut stock" on the surface
    // hid every move still to come. Draw them over the stock instead; the tool and the
    // preview ghost still draw on top of the lines.
    this.cutLines = new THREE.LineSegments(
      this.cutGeom,
      (this.cutMat = new THREE.LineBasicMaterial({ vertexColors: true, depthTest: false, depthWrite: false, color: this.pathTint })),
    );
    this.cutLines.renderOrder = 1;
    this.cutLines.visible = this.showCuts;
    this.pathGroup.add(this.cutLines);

    this.rapidGeom = new THREE.BufferGeometry();
    this.rapidGeom.setAttribute("position", new THREE.BufferAttribute(rapidPos, 3));
    this.rapidLines = new THREE.LineSegments(
      this.rapidGeom,
      new THREE.LineDashedMaterial({ color: COLORS.rapid, dashSize: 2, gapSize: 2, transparent: true, opacity: 0.55 }),
    );
    this.rapidLines.computeLineDistances();
    this.rapidLines.visible = this.showRapids;
    this.pathGroup.add(this.rapidLines);

    if (tp.cutBounds) {
      const b = tp.cutBounds;
      const box = new THREE.Box3(new THREE.Vector3(...b.min), new THREE.Vector3(...b.max));
      const helper = new THREE.Box3Helper(box, COLORS.bbox);
      const mat = helper.material as THREE.LineBasicMaterial;
      mat.transparent = true;
      mat.opacity = 0.18;
      this.bboxMat = mat;
      this.pathGroup.add(helper);
    }
    this.paintBase();
  }

  setColorMode(mode: ColorMode) {
    this.invalidate();
    if (mode === this.colorMode) return;
    this.colorMode = mode;
    this.paintBase();
  }

  /** Draw the cutting moves (off to look at the cut stock alone). */
  setShowCuts(show: boolean) {
    this.invalidate();
    this.showCuts = show;
    if (this.cutLines) this.cutLines.visible = show;
  }

  setShowRapids(show: boolean) {
    this.invalidate();
    this.showRapids = show;
    if (this.rapidLines) this.rapidLines.visible = show;
  }

  private paintBase() {
    const tp = this.toolpath;
    if (!tp || !this.cutGeom) return;
    const attr = this.cutGeom.getAttribute("color") as THREE.BufferAttribute;
    const colors = attr.array as Float32Array;
    const pos = (this.cutGeom.getAttribute("position") as THREE.BufferAttribute).array as Float32Array;
    const zMin = tp.cutBounds?.min[2] ?? 0;
    const zMax = tp.cutBounds?.max[2] ?? 1;
    const span = Math.max(1e-6, zMax - zMin);
    const tmp = new THREE.Color();
    const feed = new THREE.Color(COLORS.feed);
    const arc = new THREE.Color(COLORS.arc);
    let k = 0;
    for (let i = 0; i < tp.segmentCount; i++) {
      if (tp.kinds[i] === Move.Rapid) continue;
      for (let v = 0; v < 2; v++) {
        if (this.colorMode === "depth" && zMax - zMin > 0.01) {
          const t = (pos[k * 3 + 2] - zMin) / span; // 1 = top, 0 = deepest
          if (t > 0.5) tmp.copy(COLORS.depthMid).lerp(COLORS.depthHigh, (t - 0.5) * 2);
          else tmp.copy(COLORS.depthLow).lerp(COLORS.depthMid, t * 2);
        } else {
          tmp.copy(tp.kinds[i] === Move.Arc ? arc : feed);
        }
        colors[k * 3] = tmp.r;
        colors[k * 3 + 1] = tmp.g;
        colors[k * 3 + 2] = tmp.b;
        k++;
      }
    }
    this.baseColors = colors.slice();
    const done = this.doneUpTo;
    this.doneUpTo = 0;
    this.setProgress(done);
    attr.needsUpdate = true;
  }

  /** Paint segments before `segment` as already cut. */
  setProgress(segment: number) {
    this.invalidate();
    const tp = this.toolpath;
    if (!tp || !this.cutGeom || !this.baseColors) return;
    segment = Math.max(0, Math.min(segment, tp.segmentCount));
    if (segment === this.doneUpTo) return;
    const attr = this.cutGeom.getAttribute("color") as THREE.BufferAttribute;
    const colors = attr.array as Float32Array;
    const done = new THREE.Color(COLORS.done);
    const a = this.cutPrefix[Math.min(segment, this.doneUpTo)] * 6;
    const b = this.cutPrefix[Math.max(segment, this.doneUpTo)] * 6;
    if (segment > this.doneUpTo) {
      for (let i = a; i < b; i += 3) {
        colors[i] = done.r * 0.55;
        colors[i + 1] = done.g * 0.55;
        colors[i + 2] = done.b * 0.55;
      }
    } else {
      colors.set(this.baseColors.subarray(a, b), a);
    }
    this.doneUpTo = segment;
    attr.needsUpdate = true;
  }

  /** Only draw up to `segment` (simulation scrubber); null shows everything. */
  setPreview(segment: number | null) {
    this.invalidate();
    const tp = this.toolpath;
    if (!tp || !this.cutGeom || !this.rapidGeom) return;
    if (segment === null) {
      this.cutGeom.setDrawRange(0, Infinity);
      this.rapidGeom.setDrawRange(0, Infinity);
      this.ghost.visible = false;
      return;
    }
    const s = Math.max(0, Math.min(segment, tp.segmentCount));
    this.cutGeom.setDrawRange(0, this.cutPrefix[s] * 2);
    this.rapidGeom.setDrawRange(0, this.rapidPrefix[s] * 2);
    const idx = Math.max(0, s - 1) * 6 + 3;
    if (tp.segmentCount > 0) {
      this.ghost.position.set(tp.positions[idx], tp.positions[idx + 1], tp.positions[idx + 2]);
      this.ghost.visible = true;
    }
  }

  // ---------- camera ----------

  // Wheel events come from three things that should not all do the same:
  //  - a mouse wheel zooms (left to OrbitControls),
  //  - a touchpad pinch zooms (it arrives as a wheel event with ctrlKey set),
  //  - a touchpad two-finger scroll slides the view, as it does in maps and drawing programs.
  // A mouse wheel moves in whole notches (40 px or more, straight up and down); a touchpad
  // sends many small steps, often with some sideways movement.
  private padUntil = 0;
  private onWheel = (e: WheelEvent) => {
    const pinch = e.ctrlKey;
    const now = performance.now();
    if (e.deltaMode === 0 && (e.deltaX !== 0 || Math.abs(e.deltaY) < 40)) this.padUntil = now + 400;
    if (!pinch && now >= this.padUntil) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (pinch) this.zoomBy(Math.exp(-e.deltaY * 0.01));
    else if (e.shiftKey) this.orbitBy(e.deltaX, e.deltaY);
    else this.panBy(e.deltaX, e.deltaY);
  };

  /** Zoom in (factor > 1) or out about the view centre. */
  zoomBy(factor: number) {
    if (!(factor > 0) || !isFinite(factor)) return;
    if (this.camera === this.ortho) {
      this.ortho.zoom = Math.min(200, Math.max(0.02, this.ortho.zoom * factor));
      this.ortho.updateProjectionMatrix();
    } else {
      const off = this.persp.position.clone().sub(this.controls.target);
      const len = Math.min(20000, Math.max(5, off.length() / factor));
      this.persp.position.copy(this.controls.target).add(off.setLength(len));
    }
    this.controls.update();
    this.invalidate();
  }

  /** Slide the view by screen pixels (positive x: look further right, positive y: further down). */
  panBy(dx: number, dy: number) {
    const h = this.renderer.domElement.clientHeight || 1;
    const perPx =
      this.camera === this.ortho
        ? (this.ortho.top - this.ortho.bottom) / this.ortho.zoom / h
        : (2 * this.persp.position.distanceTo(this.controls.target) * Math.tan(THREE.MathUtils.degToRad(this.persp.fov) / 2)) / h;
    const right = new THREE.Vector3().setFromMatrixColumn(this.camera.matrix, 0);
    const up = new THREE.Vector3().setFromMatrixColumn(this.camera.matrix, 1);
    const d = right.multiplyScalar(dx * perPx).add(up.multiplyScalar(-dy * perPx));
    this.camera.position.add(d);
    this.controls.target.add(d);
    this.controls.update();
    this.invalidate();
  }

  /** Orbit about the view centre by screen pixels. */
  orbitBy(dx: number, dy: number) {
    const off = this.camera.position.clone().sub(this.controls.target);
    const r = off.length();
    if (r < 1e-6) return;
    const theta = Math.atan2(off.y, off.x) - dx * 0.005;
    const phi = Math.min(Math.PI - 0.01, Math.max(0.01, Math.acos(Math.min(1, Math.max(-1, off.z / r))) - dy * 0.005));
    off.set(r * Math.sin(phi) * Math.cos(theta), r * Math.sin(phi) * Math.sin(theta), r * Math.cos(phi));
    this.camera.position.copy(this.controls.target).add(off);
    this.controls.update();
    this.invalidate();
  }

  private orthoHalfHeight = 200;

  private updateOrthoFrustum() {
    const aspect = this.persp.aspect;
    const h = this.orthoHalfHeight;
    this.ortho.left = -h * aspect;
    this.ortho.right = h * aspect;
    this.ortho.top = h;
    this.ortho.bottom = -h;
    this.ortho.updateProjectionMatrix();
  }

  private useCamera(cam: THREE.PerspectiveCamera | THREE.OrthographicCamera) {
    if (this.camera === cam) return;
    cam.position.copy(this.camera.position);
    this.camera = cam;
    this.controls.object = cam;
  }

  /** A box (work mm) every view frames instead of the job or bed: the CAM page's 3D simulation
   *  frames the stock. It lies on a grid with some room around it then, not in a machine's travel.
   *  Null = the usual. */
  setFrame(b: { min: Vec3; max: Vec3 } | null) {
    this.frameBox = b ? new THREE.Box3(new THREE.Vector3(b.min.x, b.min.y, b.min.z), new THREE.Vector3(b.max.x, b.max.y, b.max.z)) : null;
    if (!b) return;
    const room = Math.ceil(Math.max(b.max.x - b.min.x, b.max.y - b.min.y) / 40) * 10;
    this.bed = { min: { x: b.min.x - room, y: b.min.y - room, z: b.min.z }, max: { x: b.max.x + room, y: b.max.y + room, z: b.min.z } };
    this.dirtyBed = true;
  }
  private frameBox: THREE.Box3 | null = null;

  setView(view: ViewName) {
    this.invalidate();
    const tp = this.toolpath;
    let box: THREE.Box3;
    // Top shows the whole bed, so any spot on it can be clicked. "Fit job" zooms to the job.
    if (this.frameBox) {
      box = this.frameBox.clone();
    } else if (view !== "machine" && view !== "top" && tp?.allBounds) {
      const b = tp.cutBounds ?? tp.allBounds;
      box = new THREE.Box3(new THREE.Vector3(...b.min), new THREE.Vector3(...b.max));
    } else {
      const env = this.bed;
      box = new THREE.Box3(new THREE.Vector3(env.min.x, env.min.y, this.floorZ), new THREE.Vector3(env.max.x, env.max.y, this.floorZ + 50));
    }
    const center = box.getCenter(new THREE.Vector3());
    const size = box.getSize(new THREE.Vector3());
    const radius = Math.max(size.length() / 2, 20);
    const full = this.host.clientWidth || 1;
    const aspect = this.persp.aspect * Math.max(0.3, (full - this.clearPx[0] - this.clearPx[1]) / full);

    const dirs: Record<ViewName, THREE.Vector3> = {
      top: new THREE.Vector3(0, -0.0001, 1), // tiny tilt keeps +Y pointing up the screen
      front: new THREE.Vector3(0, -1, 0),
      right: new THREE.Vector3(1, 0, 0),
      iso: new THREE.Vector3(0.9, -1.3, 1.1),
      fit: this.camera.position.clone().sub(this.controls.target),
      machine: new THREE.Vector3(0.35, -1.1, 1.2),
    };
    const flat = view === "top" || view === "front" || view === "right" || (view === "fit" && this.camera === this.ortho);
    this.useCamera(flat ? this.ortho : this.persp);
    const dir = dirs[view].normalize();
    this.controls.target.copy(center);

    if (flat) {
      this.ortho.position.copy(center).addScaledVector(dir, radius * 4 + 500);
      this.ortho.lookAt(center);
      this.ortho.updateMatrixWorld();
      // Half the visible height needed to fit the box as seen from where the camera now looks.
      // Measured on screen axes, so "Fit" from Top fits the job's Y too (it used to fit only X
      // and the job's height in Z, which zoomed far too close on a tall job).
      const toCam = this.ortho.matrixWorldInverse;
      let halfW = 0, halfH = 0;
      for (let i = 0; i < 8; i++) {
        const c = new THREE.Vector3(i & 1 ? box.max.x : box.min.x, i & 2 ? box.max.y : box.min.y, i & 4 ? box.max.z : box.min.z);
        c.applyMatrix4(toCam);
        halfW = Math.max(halfW, Math.abs(c.x));
        halfH = Math.max(halfH, Math.abs(c.y));
      }
      // 1.25: room for the view buttons on top and the slider strip at the bottom.
      this.orthoHalfHeight = Math.max(halfH, halfW / aspect, 10) * 1.25;
      this.ortho.zoom = 1;
      this.updateOrthoFrustum();
    } else {
      // As close as the whole box still fits, measured at each of its corners: one that is nearer
      // to the camera takes up more of the window. With room for the view buttons on top, the
      // slider strip at the bottom and a little at the sides.
      this.persp.position.copy(center).add(dir);
      this.persp.lookAt(center);
      this.persp.updateMatrixWorld();
      const right = new THREE.Vector3().setFromMatrixColumn(this.persp.matrixWorld, 0);
      const up = new THREE.Vector3().setFromMatrixColumn(this.persp.matrixWorld, 1);
      const tan = Math.tan(THREE.MathUtils.degToRad(this.persp.fov) / 2);
      let dist = 60;
      for (let i = 0; i < 8; i++) {
        const c = new THREE.Vector3(i & 1 ? box.max.x : box.min.x, i & 2 ? box.max.y : box.min.y, i & 4 ? box.max.z : box.min.z).sub(center);
        dist = Math.max(dist, c.dot(dir) + Math.max(Math.abs(c.dot(right)) / (tan * aspect * 0.9), Math.abs(c.dot(up)) / (tan * 0.8)));
      }
      this.persp.position.copy(center).addScaledVector(dir, dist);
      this.setRange();
    }
    this.controls.update();
    this.framed = view === "fit" ? null : { view, pos: this.camera.position.clone(), target: this.controls.target.clone() };
  }
}

function lines(points: number[], color: number) {
  const g = new THREE.BufferGeometry();
  g.setAttribute("position", new THREE.Float32BufferAttribute(points, 3));
  return new THREE.LineSegments(g, new THREE.LineBasicMaterial({ color }));
}

function makeAxes(len: number) {
  const group = new THREE.Group();
  const axes: [THREE.Vector3, number][] = [
    [new THREE.Vector3(1, 0, 0), 0xff4d4d],
    [new THREE.Vector3(0, 1, 0), 0x4de06a],
    [new THREE.Vector3(0, 0, 1), 0x5aa9ff],
  ];
  for (const [dir, color] of axes) {
    group.add(new THREE.ArrowHelper(dir, new THREE.Vector3(), len, color, len * 0.22, len * 0.12));
  }
  return group;
}

function disposeChildren(group: THREE.Object3D) {
  for (const child of [...group.children]) {
    group.remove(child);
    child.traverse((o) => {
      const m = o as THREE.Mesh;
      m.geometry?.dispose?.();
      const mat = m.material as THREE.Material | THREE.Material[] | undefined;
      if (Array.isArray(mat)) mat.forEach((x) => x.dispose());
      else mat?.dispose?.();
    });
  }
}
