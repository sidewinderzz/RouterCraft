// The cut stock in the 3D view, drawn from the exact simulation (heightmap.rs).
//
// The simulation's grid can be very fine (0.02-0.15 mm, up to 16 million nodes), far more
// than a laptop can draw as triangles. So the depths go to the GPU as a texture (one 16-bit
// value per node, exactly what the backend sent), and every pixel looks its own depth up there:
// its colour (wood, paint or depth colours) and its shading (the slope, from the neighbouring
// nodes) come from the full-resolution grid. The triangles only give the shape its height for
// side views, from a coarser mesh. Looking straight down, what you see is the simulation itself,
// node for node: a 0.1 mm wide sliver of paint left between two cuts shows as one.
//
// Cut right through (down to the stock bottom) is see-through, so parts cut free look free.
import * as THREE from "three";
import type { CutGrid, GridRect } from "../api/types";
import { depthAt, topAt } from "./heightmap";

/** A painted area of the stock top: loops (outer edge, then holes) in mm from the board's front-left corner. */
export type PaintRegion = { color: string; loops: [number, number][][] };
export type PaintLook = { regions: PaintRegion[]; /** paint film thickness (mm): any cut deeper shows the wood */ thick: number };
export type StockLook = {
  wood: string;
  grainY: boolean;
  paint: PaintLook | null;
  /** colour the cut by its depth instead */
  depthColors: boolean;
};

/** Wood look: `early`/`late` are the light and dark ring colours, `ring` the ring spacing in mm. */
export const WOODS: Record<string, { early: number; late: number; ring: number; contrast: number; speckle: number }> = {
  pine: { early: 0xe6c88f, late: 0xb98545, ring: 5.5, contrast: 1.0, speckle: 0.03 },
  oak: { early: 0xc9a66b, late: 0x8f6a35, ring: 3.2, contrast: 0.8, speckle: 0.07 },
  maple: { early: 0xead7b0, late: 0xd2b684, ring: 2.6, contrast: 0.45, speckle: 0.02 },
  walnut: { early: 0x7a5233, late: 0x3f2616, ring: 3.6, contrast: 0.9, speckle: 0.04 },
  cherry: { early: 0xc47e52, late: 0x94512e, ring: 3.4, contrast: 0.6, speckle: 0.03 },
  mdf: { early: 0xb89a6c, late: 0xa98b5e, ring: 1.0, contrast: 0.0, speckle: 0.12 },
};

/** Most vertices in the shape mesh (the colours and shading use every node regardless). */
export const MESH_VERTS = 1_500_000;
/** Most grid points the close-up mesh may hold (one vertex per simulated point). */
export const DETAIL_VERTS = 2_000_000;

/** What the camera sees on the board (work mm), for the close-up mesh. */
export type StockView = { x0: number; y0: number; x1: number; y1: number; cx: number; cy: number; pxPerMm: number };
type NodeBox = { i0: number; j0: number; i1: number; j1: number }; // inclusive

/** Depth colours, shallow to deep (sRGB), for the legend. */
export const DEPTH_RAMP = ["#fde725", "#5ec962", "#21918c", "#3b528b", "#440154"];

// Grain as a 3D pattern: growth rings around a tree centre below the board, so a cut exposes
// the rings that are really at that depth.
const GRAIN_GLSL = /* glsl */ `
uniform vec3 uEarly; uniform vec3 uLate; uniform float uRing; uniform float uContrast; uniform float uSpeckle; uniform float uGrainY;
float gh(vec2 p) { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453); }
float gn(vec2 p) { vec2 i = floor(p), f = fract(p); f = f * f * (3.0 - 2.0 * f);
  return mix(mix(gh(i), gh(i + vec2(1, 0)), f.x), mix(gh(i + vec2(0, 1)), gh(i + vec2(1, 1)), f.x), f.y); }
vec3 woodGrain(vec3 q) {
  vec3 p = uGrainY > 0.5 ? vec3(q.y, q.x, q.z) : q;
  float wob = gn(vec2(p.x * 0.006, p.y * 0.02)) * 22.0 + gn(vec2(p.x * 0.03, p.y * 0.09)) * 3.0;
  float d = length(vec2(p.y * 0.35 + wob, p.z * 1.6 - 160.0));
  float r = fract(d / uRing);
  float late = smoothstep(0.55, 0.92, r) * (1.0 - smoothstep(0.96, 1.0, r));
  vec3 c = mix(uEarly, uLate, late * uContrast);
  float fibre = gn(vec2(p.x * 0.08, p.y * 3.0 + p.z * 2.0)) - 0.5;
  float sp = gh(floor(q.xy * 3.0) + floor(q.z * 3.0)) - 0.5;
  return c * (1.0 + fibre * 0.10 + sp * uSpeckle);
}`;

// Reading the depth grid. Same arithmetic as depthAt() in heightmap.ts and the backend.
const GRID_GLSL = /* glsl */ `
uniform highp usampler2D uDepth;
uniform vec4 uGrid; // x0, y0, node spacing, mm per depth step
uniform ivec2 uN;   // nodes in X and Y (0 = no grid)
uniform vec4 uHole; // area the close-up mesh covers (x0, y0, x1, y1); the coarse mesh leaves it out
// Inside the close-up area by more than half a grid step. The coarse mesh still draws that thin
// band along the edge, so the two overlap there and no crack shows where they meet.
bool inHole(vec2 xy) { float e = 0.5 * uGrid.z; return xy.x > uHole.x + e && xy.x < uHole.z - e && xy.y > uHole.y + e && xy.y < uHole.w - e; }
float cutNode(ivec2 p) { p = clamp(p, ivec2(0), uN - 1); return float(texelFetch(uDepth, p, 0).r) * uGrid.w; }
bool cutInside(vec2 xy) {
  vec2 f = (xy - uGrid.xy) / uGrid.z;
  return uN.x > 1 && uN.y > 1 && all(greaterThanEqual(f, vec2(-1e-4))) && all(lessThanEqual(f, vec2(uN - 1) + 1e-4));
}
float cutDepth(vec2 xy) {
  if (!cutInside(xy)) return 0.0;
  vec2 f = clamp((xy - uGrid.xy) / uGrid.z, vec2(0.0), vec2(uN - 1));
  ivec2 i = min(ivec2(floor(f)), uN - 2);
  vec2 t = f - vec2(i);
  float a = mix(cutNode(i), cutNode(i + ivec2(1, 0)), t.x);
  float b = mix(cutNode(i + ivec2(0, 1)), cutNode(i + ivec2(1, 1)), t.x);
  return mix(a, b, t.y);
}
vec2 cutSlope(ivec2 p) {
  return vec2(cutNode(p + ivec2(1, 0)) - cutNode(p - ivec2(1, 0)), cutNode(p + ivec2(0, 1)) - cutNode(p - ivec2(0, 1))) / (2.0 * uGrid.z);
}
// Normal of the cut surface (z = top - depth), blended between the four nodes around xy.
vec3 cutNormal(vec2 xy) {
  if (!cutInside(xy)) return vec3(0.0, 0.0, 1.0);
  vec2 f = clamp((xy - uGrid.xy) / uGrid.z, vec2(0.0), vec2(uN - 1));
  ivec2 i = min(ivec2(floor(f)), uN - 2);
  vec2 t = f - vec2(i);
  vec2 g = mix(mix(cutSlope(i), cutSlope(i + ivec2(1, 0)), t.x), mix(cutSlope(i + ivec2(0, 1)), cutSlope(i + ivec2(1, 1)), t.x), t.y);
  return normalize(vec3(g, 1.0));
}`;

// Colour of a point of the stock `d` mm below its uncut top.
const COLOR_GLSL = /* glsl */ `
uniform float uWood; uniform float uSpan; uniform float uBottom;
uniform sampler2D uPaint; uniform float uPaintOn; uniform float uPaintThick; uniform vec4 uBoard;
uniform float uTint; uniform float uDeep;
vec3 lin(vec3 c) { return pow(c, vec3(2.2)); }
vec3 depthRamp(float t) {
  vec3 c0 = lin(vec3(0.992, 0.906, 0.145)), c1 = lin(vec3(0.369, 0.788, 0.384)), c2 = lin(vec3(0.129, 0.569, 0.549)), c3 = lin(vec3(0.231, 0.322, 0.545)), c4 = lin(vec3(0.267, 0.004, 0.329));
  t = clamp(t, 0.0, 1.0) * 4.0;
  if (t < 1.0) return mix(c0, c1, t);
  if (t < 2.0) return mix(c1, c2, t - 1.0);
  if (t < 3.0) return mix(c2, c3, t - 2.0);
  return mix(c3, c4, t - 3.0);
}
vec3 stockColor(vec3 q, float d) {
  // Anything cut at all (5 microns and up) reads as cut, with a crisp edge.
  float cut = step(0.005, d);
  if (uTint > 0.5) return cut > 0.5 ? depthRamp(d / max(uDeep, 1e-3)) : lin(vec3(0.62, 0.63, 0.66));
  if (uPaintOn > 0.5 && d < uPaintThick) {
    vec4 p = texture(uPaint, (q.xy - uBoard.xy) / uBoard.zw);
    if (p.a > 0.5) return p.rgb;
  }
  float t = clamp(d / uSpan, 0.0, 1.0);
  if (uWood > 0.5) return woodGrain(q) * (1.0 - 0.14 * cut - 0.24 * t);
  return mix(vec3(0.578, 0.361, 0.194), vec3(0.147, 0.050, 0.012), max(t, 0.12 * cut));
}`;

type Uniforms = Record<string, THREE.IUniform>;

type MeshKind = "coarse" | "detail" | "wall";

function makeMaterial(uniforms: Uniforms, kind: MeshKind) {
  const mat = new THREE.MeshStandardMaterial({ roughness: 0.85, metalness: 0, side: THREE.DoubleSide, polygonOffset: true, polygonOffsetFactor: 1, polygonOffsetUnits: 1 });
  const wall = kind === "wall";
  mat.onBeforeCompile = (sh) => {
    Object.assign(sh.uniforms, uniforms);
    const defs = wall ? "#define CUT_WALL\n" : kind === "detail" ? "#define CUT_DETAIL\n" : "";
    const vary = "varying vec3 vCutPos; varying float vCutTop; varying vec3 vNM0; varying vec3 vNM1; varying vec3 vNM2;\n";
    sh.vertexShader = sh.vertexShader
      .replace("#include <common>", `#include <common>\n${defs}${vary}${GRID_GLSL}\n#ifdef CUT_WALL\nattribute float aTop;\n#endif`)
      .replace("#include <beginnormal_vertex>", "#include <beginnormal_vertex>\n#ifndef CUT_WALL\nobjectNormal = vec3(0.0, 0.0, 1.0);\n#endif")
      .replace(
        "#include <begin_vertex>",
        `#include <begin_vertex>
#ifdef CUT_WALL
  vCutTop = aTop;
#else
  vCutTop = position.z;
  transformed.z -= cutDepth(position.xy);
#endif
  vCutPos = transformed;
  vNM0 = normalMatrix[0]; vNM1 = normalMatrix[1]; vNM2 = normalMatrix[2];`,
      );
    sh.fragmentShader = sh.fragmentShader
      .replace("#include <common>", `#include <common>\n${defs}${vary}${GRID_GLSL}${GRAIN_GLSL}${COLOR_GLSL}`)
      .replace(
        "#include <color_fragment>",
        `#include <color_fragment>
#ifdef CUT_WALL
  float cutD = max(vCutTop - vCutPos.z, 0.0);
  vec3 cutQ = vCutPos;
#else
  float cutD = cutDepth(vCutPos.xy);
  vec3 cutQ = vec3(vCutPos.xy, vCutTop - cutD);
  if (cutQ.z <= uBottom + 0.002) discard; // cut right through
#ifndef CUT_DETAIL
  if (inHole(vCutPos.xy)) discard; // the close-up mesh draws here
#endif
  vec3 cutN = cutNormal(vCutPos.xy);
#endif
  diffuseColor.rgb *= stockColor(cutQ, cutD);`,
      )
      .replace(
        "#include <normal_fragment_begin>",
        `#include <normal_fragment_begin>
#ifndef CUT_WALL
  normal = normalize(mat3(vNM0, vNM1, vNM2) * cutN) * faceDirection;
  nonPerturbedNormal = normal;
#endif`,
      );
  };
  mat.customProgramCacheKey = () => "cutstock-" + kind;
  return mat;
}

const EMPTY: Uint16Array<ArrayBuffer> = new Uint16Array(1);

export class CutStock {
  readonly group = new THREE.Group();
  private uniforms: Uniforms;
  private surfMat: THREE.MeshStandardMaterial;
  private detailMat: THREE.MeshStandardMaterial;
  private wallMat: THREE.MeshStandardMaterial;
  /** Coarse mesh: one vertex every `step` grid points. */
  private step = 1;
  /** Close-up mesh: every grid point in `detailBox`, drawn where the camera is looking. */
  private detail: THREE.Mesh | null = null;
  private detailBox: NodeBox | null = null;
  private view: StockView | null = null;
  private tex: THREE.DataTexture;
  private paintTex: THREE.CanvasTexture | null = null;
  private paintKey = "";
  private grid: CutGrid | null = null;
  private walls: THREE.Mesh | null = null;
  private look: StockLook = { wood: "plain", grainY: false, paint: null, depthColors: false };
  private deep = 0;
  /** Board (work mm): x0, y0, x1, y1, top, bottom. */
  private board: [number, number, number, number, number, number] | null = null;

  constructor(private renderer: THREE.WebGLRenderer) {
    this.tex = this.depthTexture(EMPTY, 1, 1);
    this.uniforms = {
      uDepth: { value: this.tex },
      uGrid: { value: new THREE.Vector4(0, 0, 1, 0) },
      uN: { value: new THREE.Vector2(0, 0) },
      uEarly: { value: new THREE.Color(0xc8a27a) },
      uLate: { value: new THREE.Color(0x6b3f1d) },
      uRing: { value: 1 },
      uContrast: { value: 0 },
      uSpeckle: { value: 0 },
      uGrainY: { value: 0 },
      uWood: { value: 0 },
      uSpan: { value: 1 },
      uBottom: { value: -1e9 },
      uPaint: { value: null },
      uPaintOn: { value: 0 },
      uPaintThick: { value: 0.05 },
      uBoard: { value: new THREE.Vector4(0, 0, 1, 1) },
      uTint: { value: 0 },
      uDeep: { value: 1 },
      uHole: { value: new THREE.Vector4(1, 1, 0, 0) },
    };
    this.surfMat = makeMaterial(this.uniforms, "coarse");
    this.detailMat = makeMaterial(this.uniforms, "detail");
    this.wallMat = makeMaterial(this.uniforms, "wall");
  }

  private depthTexture(data: Uint16Array<ArrayBuffer>, w: number, h: number) {
    const t = new THREE.DataTexture(data, w, h, THREE.RedIntegerFormat, THREE.UnsignedShortType);
    t.internalFormat = "R16UI";
    t.minFilter = THREE.NearestFilter;
    t.magFilter = THREE.NearestFilter;
    t.generateMipmaps = false;
    t.unpackAlignment = 2;
    t.needsUpdate = true;
    return t;
  }

  /** Something on the GPU changed (the scene should draw again). */
  onChange: () => void = () => {};

  dispose() {
    this.clear();
    this.tex.dispose();
    this.paintTex?.dispose();
    this.surfMat.dispose();
    this.detailMat.dispose();
    this.wallMat.dispose();
  }

  private clear() {
    for (const c of [...this.group.children]) {
      this.group.remove(c);
      (c as THREE.Mesh).geometry?.dispose();
    }
    this.walls = null;
    this.detail = null;
    this.detailBox = null;
    (this.uniforms.uHole.value as THREE.Vector4).set(1, 1, 0, 0);
  }

  /** The deepest cut drawn (mm). */
  get deepest() {
    return this.deep;
  }

  setLook(look: StockLook) {
    this.look = look;
    const w = WOODS[look.wood];
    const u = this.uniforms;
    (u.uEarly.value as THREE.Color).set(w?.early ?? 0xc8a27a);
    (u.uLate.value as THREE.Color).set(w?.late ?? 0x6b3f1d);
    u.uRing.value = w?.ring ?? 1;
    u.uContrast.value = w?.contrast ?? 0;
    u.uSpeckle.value = w?.speckle ?? 0;
    u.uWood.value = w ? 1 : 0;
    u.uGrainY.value = look.grainY ? 1 : 0;
    u.uTint.value = look.depthColors ? 1 : 0;
    u.uPaintThick.value = look.paint?.thick ?? 0;
    this.updatePaint();
    this.onChange();
  }

  /** Depth over which the wood darkens (the job's deepest cut, say). */
  setSpan(mm: number) {
    this.uniforms.uSpan.value = Math.max(0.5, mm);
  }

  /** The board's colour where it isn't cut (for the plain stock box). */
  static colorOf(wood: string) {
    return WOODS[wood]?.early ?? 0xc8a27a;
  }

  private updatePaint() {
    const p = this.look.paint;
    const b = this.board;
    const key = p && b ? JSON.stringify([p.regions, b[2] - b[0], b[3] - b[1]]) : "";
    if (key !== this.paintKey) {
      this.paintKey = key;
      this.paintTex?.dispose();
      this.paintTex = p && b ? paintTexture(p.regions, b[2] - b[0], b[3] - b[1]) : null;
    }
    const u = this.uniforms;
    u.uPaint.value = this.paintTex;
    u.uPaintOn.value = this.paintTex ? 1 : 0;
    if (b) (u.uBoard.value as THREE.Vector4).set(b[0], b[1], b[2] - b[0], b[3] - b[1]);
  }

  /** Draw a new grid (null hides the stock). `maxVerts` caps the shape mesh. */
  setGrid(g: CutGrid | null, maxVerts = MESH_VERTS) {
    this.clear();
    this.grid = g;
    if (!g) {
      this.board = null;
      this.onChange();
      return;
    }
    const grid = g.nx >= 2 && g.ny >= 2 && g.depth.length >= g.nx * g.ny;
    const gx1 = g.x0 + (g.nx - 1) * g.res, gy1 = g.y0 + (g.ny - 1) * g.res;
    const st = g.stock;
    const b: [number, number, number, number, number, number] = st
      ? [st.x0, st.y0, st.x0 + st.width, st.y0 + st.depth, st.top, st.bottom]
      : [g.x0, g.y0, gx1, gy1, g.top, g.bottom];
    this.board = b;
    const [sx0, sy0, sx1, sy1] = b;
    const u = this.uniforms;
    u.uBottom.value = b[5];

    this.tex.dispose();
    this.tex = grid ? this.depthTexture(g.depth, g.nx, g.ny) : this.depthTexture(EMPTY, 1, 1);
    u.uDepth.value = this.tex;
    (u.uGrid.value as THREE.Vector4).set(g.x0, g.y0, g.res, g.scale);
    (u.uN.value as THREE.Vector2).set(grid ? g.nx : 0, grid ? g.ny : 0);
    this.deep = grid ? maxDepth(g, null) : 0;
    u.uDeep.value = this.deep;
    this.updatePaint();

    const clampX = (x: number) => Math.min(Math.max(x, sx0), sx1);
    const clampY = (y: number) => Math.min(Math.max(y, sy0), sy1);
    // Shape mesh: every `step`-th node, and always the last row and column.
    let xs = new Float32Array(0), ys = new Float32Array(0);
    if (grid) {
      const step = Math.max(1, Math.ceil(Math.sqrt((g.nx * g.ny) / maxVerts)));
      this.step = step;
      const cols = Math.ceil((g.nx - 1) / step) + 1, rows = Math.ceil((g.ny - 1) / step) + 1;
      const pos = new Float32Array(cols * rows * 3);
      xs = new Float32Array(cols);
      ys = new Float32Array(rows);
      for (let c = 0; c < cols; c++) xs[c] = clampX(g.x0 + Math.min(c * step, g.nx - 1) * g.res);
      for (let r = 0; r < rows; r++) ys[r] = clampY(g.y0 + Math.min(r * step, g.ny - 1) * g.res);
      let k = 0;
      for (let r = 0; r < rows; r++) {
        const y = ys[r];
        for (let c = 0; c < cols; c++, k += 3) {
          pos[k] = xs[c];
          pos[k + 1] = y;
          pos[k + 2] = g.level ? topAt(g, xs[c], y) : g.top;
        }
      }
      const idx = new Uint32Array((cols - 1) * (rows - 1) * 6);
      let o = 0;
      for (let r = 0; r < rows - 1; r++) {
        for (let c = 0; c < cols - 1; c++) {
          const a = r * cols + c, bb = a + 1, cc = a + cols, d = cc + 1;
          idx[o++] = a; idx[o++] = bb; idx[o++] = d;
          idx[o++] = a; idx[o++] = d; idx[o++] = cc;
        }
      }
      const geom = new THREE.BufferGeometry();
      geom.setAttribute("position", new THREE.BufferAttribute(pos, 3));
      geom.setIndex(new THREE.BufferAttribute(idx, 1));
      const mesh = new THREE.Mesh(geom, this.surfMat);
      mesh.frustumCulled = false;
      this.group.add(mesh);
    }

    // The board around the grid (flat, or following the measured surface of a leveled job).
    // Its edges along the grid use the shape mesh's own points, so the two meet without the
    // pinholes a long edge against many short ones leaves.
    const gx0 = grid ? clampX(g.x0) : sx0, gy0 = grid ? clampY(g.y0) : sy0;
    const gx1c = grid ? clampX(gx1) : sx0, gy1c = grid ? clampY(gy1) : sy0;
    const around: number[] = [];
    const split = (a: number, b: number) => {
      const n = g.level ? Math.max(1, Math.ceil((b - a) / 5)) : 1;
      return Array.from({ length: n + 1 }, (_, i) => a + ((b - a) * i) / n);
    };
    const sheet = (X: ArrayLike<number>, Y: ArrayLike<number>) => {
      const P = (x: number, y: number) => [x, y, topAt(g, x, y)];
      for (let j = 0; j + 1 < Y.length; j++) {
        if (Y[j + 1] - Y[j] < 1e-6) continue;
        for (let i = 0; i + 1 < X.length; i++) {
          if (X[i + 1] - X[i] < 1e-6) continue;
          const p00 = P(X[i], Y[j]), p10 = P(X[i + 1], Y[j]), p11 = P(X[i + 1], Y[j + 1]), p01 = P(X[i], Y[j + 1]);
          around.push(...p00, ...p10, ...p11, ...p00, ...p11, ...p01);
        }
      }
    };
    if (!grid) sheet(split(sx0, sx1), split(sy0, sy1));
    else {
      const left = split(sx0, gx0), right = split(gx1c, sx1);
      const across = [...left.slice(0, -1), ...xs, ...right.slice(1)];
      sheet(across, split(sy0, gy0)); // front
      sheet(across, split(gy1c, sy1)); // back
      sheet(left, ys); // left
      sheet(right, ys); // right
    }
    if (around.length) {
      const geom = new THREE.BufferGeometry();
      geom.setAttribute("position", new THREE.Float32BufferAttribute(around, 3));
      this.group.add(new THREE.Mesh(geom, this.surfMat));
    }
    this.buildWalls();
    this.updateDetail();
    this.onChange();
  }

  /**
   * Where the camera is looking. Close in, the coarse mesh's facets get bigger than a couple of
   * pixels and steep groove walls would look soft at an angle, so the part in view gets a mesh
   * with a vertex at every simulated point (up to DETAIL_VERTS, centred on the view).
   */
  setView(v: StockView | null) {
    this.view = v;
    this.updateDetail();
  }

  private updateDetail() {
    const g = this.grid, v = this.view;
    const ok = g && g.nx >= 2 && g.ny >= 2 && g.depth.length >= g.nx * g.ny;
    // Only worth it when a coarse facet spans more than about two pixels.
    if (!g || !ok || !v || this.step <= 1 || this.step * g.res * v.pxPerMm < 2) {
      this.dropDetail();
      return;
    }
    const clampI = (i: number) => Math.min(Math.max(i, 0), g.nx - 1);
    const clampJ = (j: number) => Math.min(Math.max(j, 0), g.ny - 1);
    const fi0 = (v.x0 - g.x0) / g.res, fi1 = (v.x1 - g.x0) / g.res;
    const fj0 = (v.y0 - g.y0) / g.res, fj1 = (v.y1 - g.y0) / g.res;
    const mi = (fi1 - fi0) * 0.15, mj = (fj1 - fj0) * 0.15; // a margin, so small pans keep it
    let i0 = clampI(Math.floor(fi0 - mi)), i1 = clampI(Math.ceil(fi1 + mi));
    let j0 = clampJ(Math.floor(fj0 - mj)), j1 = clampJ(Math.ceil(fj1 + mj));
    if (i1 <= i0 || j1 <= j0) {
      this.dropDetail();
      return;
    }
    let w = i1 - i0 + 1, h = j1 - j0 + 1;
    if (w * h > DETAIL_VERTS) {
      // Too much in view: keep the part around the middle of the view.
      const side = Math.floor(Math.sqrt(DETAIL_VERTS));
      const nh = Math.min(h, w < side ? Math.floor(DETAIL_VERTS / w) : side);
      const nw = Math.min(w, Math.floor(DETAIL_VERTS / nh));
      const ci = (v.cx - g.x0) / g.res, cj = (v.cy - g.y0) / g.res;
      i0 = Math.round(Math.min(Math.max(ci - nw / 2, i0), i1 - nw + 1));
      j0 = Math.round(Math.min(Math.max(cj - nh / 2, j0), j1 - nh + 1));
      i1 = i0 + nw - 1;
      j1 = j0 + nh - 1;
      w = nw;
      h = nh;
    }
    // On the coarse mesh's lines, so the two meshes meet at shared points, and one coarse cell
    // in from the grid's edges: the coarse mesh always makes the seam with the board around
    // the grid (they share points there; the close-up mesh has more and would leave pinholes).
    const s = this.step;
    const lastI = (Math.ceil((g.nx - 1) / s) - 1) * s, lastJ = (Math.ceil((g.ny - 1) / s) - 1) * s;
    i0 = Math.max(s, Math.floor(i0 / s) * s);
    j0 = Math.max(s, Math.floor(j0 / s) * s);
    i1 = Math.min(lastI, Math.ceil(i1 / s) * s);
    j1 = Math.min(lastJ, Math.ceil(j1 / s) * s);
    if (i1 <= i0 || j1 <= j0) {
      this.dropDetail();
      return;
    }
    const cur = this.detailBox;
    if (cur && cur.i0 <= i0 && cur.j0 <= j0 && cur.i1 >= i1 && cur.j1 >= j1) return; // still covers the view
    this.dropDetail();
    // The mesh reaches one coarse cell past the area the coarse mesh leaves out, so the two
    // overlap along the edge: at a steep angle one pixel can span more than a thin band.
    const gi0 = Math.max(0, i0 - s), gj0 = Math.max(0, j0 - s);
    const gi1 = Math.min(g.nx - 1, i1 + s), gj1 = Math.min(g.ny - 1, j1 + s);
    const cols = gi1 - gi0 + 1, rows = gj1 - gj0 + 1;
    const pos = new Float32Array(cols * rows * 3);
    // Kept on the board, like the coarse mesh (the grid can reach past an edge the job cuts).
    const [bx0, by0, bx1, by1] = this.board ?? [-Infinity, -Infinity, Infinity, Infinity];
    let k = 0;
    for (let r = 0; r < rows; r++) {
      const y = Math.min(Math.max(g.y0 + (gj0 + r) * g.res, by0), by1);
      for (let c = 0; c < cols; c++, k += 3) {
        const x = Math.min(Math.max(g.x0 + (gi0 + c) * g.res, bx0), bx1);
        pos[k] = x;
        pos[k + 1] = y;
        pos[k + 2] = g.level ? topAt(g, x, y) : g.top;
      }
    }
    const idx = new Uint32Array((cols - 1) * (rows - 1) * 6);
    let o = 0;
    for (let r = 0; r < rows - 1; r++) {
      for (let c = 0; c < cols - 1; c++) {
        const a = r * cols + c, bb = a + 1, cc = a + cols, d = cc + 1;
        idx[o++] = a; idx[o++] = bb; idx[o++] = d;
        idx[o++] = a; idx[o++] = d; idx[o++] = cc;
      }
    }
    const geom = new THREE.BufferGeometry();
    geom.setAttribute("position", new THREE.BufferAttribute(pos, 3));
    geom.setIndex(new THREE.BufferAttribute(idx, 1));
    this.detail = new THREE.Mesh(geom, this.detailMat);
    this.detail.frustumCulled = false;
    this.group.add(this.detail);
    this.detailBox = { i0, j0, i1, j1 };
    (this.uniforms.uHole.value as THREE.Vector4).set(g.x0 + i0 * g.res, g.y0 + j0 * g.res, g.x0 + i1 * g.res, g.y0 + j1 * g.res);
    this.onChange();
  }

  private dropDetail() {
    if (!this.detail) return;
    this.group.remove(this.detail);
    this.detail.geometry.dispose();
    this.detail = null;
    this.detailBox = null;
    (this.uniforms.uHole.value as THREE.Vector4).set(1, 1, 0, 0);
    this.onChange();
  }

  /** The close-up mesh's grid points (inclusive), for tests. */
  get detailArea() {
    return this.detailBox;
  }

  /** Depths inside grid rectangle `r` changed (the grid's array was updated in place). */
  patch(g: CutGrid, r: GridRect) {
    if (g !== this.grid || (this.tex.image.data as unknown) !== g.depth) {
      this.setGrid(g);
      return;
    }
    const i0 = Math.max(0, r.i0), j0 = Math.max(0, r.j0), i1 = Math.min(g.nx, r.i1), j1 = Math.min(g.ny, r.j1);
    if (i0 >= i1 || j0 >= j1) return;
    this.renderer.copyTextureToTexture(this.tex, this.tex, new THREE.Box2(new THREE.Vector2(i0, j0), new THREE.Vector2(i1, j1)), new THREE.Vector2(i0, j0));
    this.deep = Math.max(this.deep, maxDepth(g, { i0, j0, i1, j1 }));
    this.uniforms.uDeep.value = this.deep;
    if (i0 === 0 || j0 === 0 || i1 === g.nx || j1 === g.ny) this.buildWalls();
    this.onChange();
  }

  /** The board's four sides. Where the cut reaches an edge, the side follows it. */
  private buildWalls() {
    if (this.walls) {
      this.group.remove(this.walls);
      this.walls.geometry.dispose();
      this.walls = null;
    }
    const g = this.grid, b = this.board;
    if (!g || !b) return;
    const [sx0, sy0, sx1, sy1, , bottom] = b;
    const pos: number[] = [];
    const nrm: number[] = [];
    const tops: number[] = [];
    const side = (ax: number, ay: number, bx: number, by: number, nx: number, ny: number) => {
      const len = Math.hypot(bx - ax, by - ay);
      const n = Math.max(1, Math.min(20000, Math.ceil(len / Math.max(g.res, 1e-3))));
      let prev: [number, number, number, number] | null = null;
      for (let k = 0; k <= n; k++) {
        const x = ax + ((bx - ax) * k) / n, y = ay + ((by - ay) * k) / n;
        const top = topAt(g, x, y);
        const cur: [number, number, number, number] = [x, y, Math.max(top - depthAt(g, x, y), bottom), top];
        if (prev) {
          const [px, py, pz, pt] = prev;
          const [cx, cy, cz, ct] = cur;
          pos.push(px, py, bottom, cx, cy, bottom, cx, cy, cz, px, py, bottom, cx, cy, cz, px, py, pz);
          tops.push(pt, ct, ct, pt, ct, pt);
          for (let v = 0; v < 6; v++) nrm.push(nx, ny, 0);
        }
        prev = cur;
      }
    };
    side(sx0, sy0, sx1, sy0, 0, -1);
    side(sx0, sy1, sx1, sy1, 0, 1);
    side(sx0, sy0, sx0, sy1, -1, 0);
    side(sx1, sy0, sx1, sy1, 1, 0);
    const geom = new THREE.BufferGeometry();
    geom.setAttribute("position", new THREE.Float32BufferAttribute(pos, 3));
    geom.setAttribute("normal", new THREE.Float32BufferAttribute(nrm, 3));
    geom.setAttribute("aTop", new THREE.Float32BufferAttribute(tops, 1));
    this.walls = new THREE.Mesh(geom, this.wallMat);
    this.group.add(this.walls);
  }
}

/** Deepest depth (mm) in the grid, or in rectangle `r` of it. */
function maxDepth(g: CutGrid, r: GridRect | null) {
  const D = g.depth;
  let m = 0;
  if (!r) {
    for (let i = 0; i < D.length; i++) if (D[i] > m) m = D[i];
  } else {
    for (let j = r.j0; j < r.j1; j++) for (let i = j * g.nx + r.i0, e = j * g.nx + r.i1; i < e; i++) if (D[i] > m) m = D[i];
  }
  return m * g.scale;
}

/** The painted areas as a picture of the board (front-left corner at uv 0, 0). */
function paintTexture(regions: { color: string; loops: [number, number][][] }[], w: number, d: number) {
  const px = 2048 / Math.max(w, d);
  const cw = Math.max(2, Math.round(w * px)), ch = Math.max(2, Math.round(d * px));
  const c = document.createElement("canvas");
  c.width = cw;
  c.height = ch;
  const ctx = c.getContext("2d");
  if (ctx) {
    for (const r of regions) {
      ctx.fillStyle = r.color;
      ctx.beginPath();
      for (const l of r.loops) {
        l.forEach(([x, y], i) => (i ? ctx.lineTo(x * px, (d - y) * px) : ctx.moveTo(x * px, (d - y) * px)));
        ctx.closePath();
      }
      ctx.fill("evenodd");
    }
  }
  const t = new THREE.CanvasTexture(c);
  t.colorSpace = THREE.SRGBColorSpace;
  t.generateMipmaps = false;
  t.minFilter = THREE.LinearFilter;
  return t;
}
