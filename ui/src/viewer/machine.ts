import * as THREE from "three";

/**
 * A rough 3D Shapeoko 5 Pro drawn around the bed: two Y rails with ball screws and drag chains,
 * a T-track spoilboard, and the gantry, X carriage and Z/router that follow the machine live.
 *
 * Everything is built in work coordinates from the travel box (envelope) and the bed height, so
 * it lines up with the toolpaths whatever the work offset is. Sizes are judged from photos of a
 * 4x4 machine, not from drawings; it's a picture, not a collision model.
 */
export type MachineLook = "off" | "ghost" | "solid";

type Box = { min: { x: number; y: number; z: number }; max: { x: number; y: number; z: number } };

const C = {
  black: 0x1c1e22,
  plate: 0x24272c,
  chain: 0x101113,
  steel: 0xb9bec6,
  screw: 0xd6dade,
  mdf: 0xc8a676,
  track: 0xa9aeb5,
  router: 0x2a2c30,
  nose: 0xc9ced4,
  accent: 0x2ee59d,
};

// Rough sizes, mm.
const RAIL_W = 55; // Y rail extrusion width
const RAIL_H = 95; // and height above the table
const RAIL_GAP = 75; // from the travel edge to the rail centre
const BEAM_D = 85; // gantry beam, front to back
const BEAM_H = 150;
const BEAM_BACK = 95; // bit centre to beam front face
const ROUTER_R = 36; // 71 mm router body
const ROUTER_LEN = 190;
const STICKOUT = 32; // bit tip to the bottom of the router's nose

export class MachineModel {
  readonly group = new THREE.Group();
  private frame = new THREE.Group();
  private gantry = new THREE.Group(); // moves in Y
  private carriage = new THREE.Group(); // moves in X (child of gantry)
  private zAxis = new THREE.Group(); // moves in Z (child of carriage)
  private mats: THREE.MeshStandardMaterial[] = [];
  private look: MachineLook = "off";
  private faded = false;

  constructor() {
    this.group.add(this.frame, this.gantry);
    this.gantry.add(this.carriage);
    this.carriage.add(this.zAxis);
    this.group.visible = false;
    this.group.renderOrder = 1;
  }

  setLook(look: MachineLook) {
    this.look = look;
    this.group.visible = look !== "off";
    this.applyOpacity();
  }

  /** Flat views and looking straight down: draw it fainter there so it doesn't hide the job. */
  setFaded(on: boolean): boolean {
    if (on === this.faded) return false;
    this.faded = on;
    this.applyOpacity();
    return true;
  }

  private applyOpacity() {
    const ghost = this.look === "ghost";
    const o = ghost ? (this.faded ? 0.16 : 0.4) : this.faded ? 0.5 : 1;
    for (const m of this.mats) {
      m.transparent = o < 1;
      m.opacity = o;
      m.depthWrite = o >= 1;
      m.needsUpdate = true;
    }
  }

  /** Rebuild the fixed frame for this travel box (work mm) and bed height. */
  build(env: Box, floor: number) {
    for (const g of [this.frame, this.gantry, this.carriage, this.zAxis]) {
      for (const c of [...g.children]) if (c !== this.carriage && c !== this.zAxis) dispose(g, c);
    }
    this.mats = [];
    const x0 = env.min.x, x1 = env.max.x, y0 = env.min.y, y1 = env.max.y;
    const T = floor; // spoilboard top
    const railZ0 = T - 30, railZ1 = T + RAIL_H - 30;
    const yFront = y0 - 175, yBack = y1 + 110;
    const lx = x0 - RAIL_GAP, rx = x1 + RAIL_GAP;

    // Spoilboard: MDF slats between aluminum T-tracks that run front to back.
    const sbX0 = x0 - 25, sbX1 = x1 + 25, sbY0 = y0 - 120, sbY1 = y1 + 70;
    this.box(this.frame, C.mdf, sbX0, sbY0, T - 19, sbX1, sbY1, T - 0.6);
    const pitch = 155;
    const n = Math.max(2, Math.round((sbX1 - sbX0) / pitch));
    for (let i = 0; i <= n; i++) {
      const x = sbX0 + ((sbX1 - sbX0) * i) / n;
      this.box(this.frame, C.track, x - 11, sbY0, T - 19, x + 11, sbY1, T - 0.4);
    }
    // Aluminum edge strip along the front.
    this.box(this.frame, C.track, sbX0, sbY0 - 12, T - 22, sbX1, sbY0, T - 2);

    for (const [x, side] of [[lx, -1], [rx, 1]] as const) {
      // The rail extrusion, its linear rail on top, end plates, the ball screw and the drag chain.
      this.box(this.frame, C.black, x - RAIL_W / 2, yFront, railZ0, x + RAIL_W / 2, yBack, railZ1);
      this.box(this.frame, C.steel, x - 10, yFront + 40, railZ1, x + 10, yBack - 40, railZ1 + 14);
      this.box(this.frame, C.black, x - RAIL_W / 2 - 14, yFront - 22, railZ0 - 6, x + RAIL_W / 2 + 14, yFront, railZ1 + 12);
      this.box(this.frame, C.black, x - RAIL_W / 2 - 14, yBack, railZ0 - 6, x + RAIL_W / 2 + 14, yBack + 22, railZ1 + 12);
      const sx = x + side * (RAIL_W / 2 + 16);
      this.rod(this.frame, C.screw, sx, yFront, railZ0 + 28, sx, yBack, railZ0 + 28, 8);
      // Y stepper at the front end.
      this.box(this.frame, C.black, sx - 28, yFront - 80, railZ0 + 0, sx + 28, yFront - 22, railZ0 + 56);
      this.box(this.frame, C.chain, x - 22, (yFront + yBack) / 2 - 10, railZ1 + 14, x + 22, yBack - 40, railZ1 + 36);
    }
    // The "C" status light on the front of the right rail.
    this.box(this.frame, C.accent, rx - 8, yFront - 23, railZ1 - 35, rx + 8, yFront - 21, railZ1 - 10, true);

    // ---------- gantry (moves in Y; origin = bit position in Y, Z at the floor) ----------
    const beamZ0 = railZ1 + 22, beamZ1 = beamZ0 + BEAM_H;
    const by0 = BEAM_BACK, by1 = BEAM_BACK + BEAM_D;
    this.box(this.gantry, C.black, lx - 20, by0, beamZ0, rx + 20, by1, beamZ1);
    // Two linear rails and the ball screw on the beam's front face.
    this.box(this.gantry, C.steel, lx, by0 - 10, beamZ1 - 30, rx, by0, beamZ1 - 12);
    this.box(this.gantry, C.steel, lx, by0 - 10, beamZ0 + 14, rx, by0, beamZ0 + 32);
    this.rod(this.gantry, C.screw, lx, by0 - 14, (beamZ0 + beamZ1) / 2, rx, by0 - 14, (beamZ0 + beamZ1) / 2, 8);
    // Drag chain loop on top of the beam.
    this.box(this.gantry, C.chain, lx + 40, by0 + 12, beamZ1, rx - 120, by1 - 12, beamZ1 + 26);
    // Side plates riding the Y rails, with the X stepper on the left end.
    for (const x of [lx, rx]) {
      this.box(this.gantry, C.plate, x - RAIL_W / 2 - 18, by0 - 70, railZ0 - 10, x + RAIL_W / 2 + 18, by1 + 30, railZ1 + 18);
      this.box(this.gantry, C.plate, x - 22, by0 - 20, railZ1 + 10, x + 22, by1 + 20, beamZ1 + 10);
    }
    this.box(this.gantry, C.black, lx - 90, by0 + 10, (beamZ0 + beamZ1) / 2 - 28, lx - 34, by0 + 66, (beamZ0 + beamZ1) / 2 + 28);

    // ---------- X carriage (moves in X; origin = bit X) ----------
    this.box(this.carriage, C.plate, -78, by0 - 34, beamZ0 - 5, 78, by0 - 10, beamZ1 + 5);

    // ---------- Z axis: the router and its mount follow the bit (origin = bit tip) ----------
    const zr = this.zAxis;
    const plateY = by0 - 34;
    this.box(zr, C.plate, -62, plateY - 22, STICKOUT - 18, 62, plateY, STICKOUT + 245);
    this.box(zr, C.steel, -50, plateY - 26, STICKOUT, -38, plateY - 22, STICKOUT + 230);
    this.box(zr, C.steel, 38, plateY - 26, STICKOUT, 50, plateY - 22, STICKOUT + 230);
    // Z stepper on top.
    this.box(zr, C.black, -29, plateY - 50, STICKOUT + 245, 29, plateY + 8, STICKOUT + 300);
    // Router clamp ring, body, cap and nose.
    this.box(zr, C.black, -48, -48, STICKOUT + 60, 48, plateY - 22, STICKOUT + 100);
    this.cyl(zr, C.router, ROUTER_R, STICKOUT + 20, STICKOUT + ROUTER_LEN);
    this.cyl(zr, C.router, ROUTER_R * 0.85, STICKOUT + ROUTER_LEN, STICKOUT + ROUTER_LEN + 25);
    this.cyl(zr, C.nose, 26, STICKOUT - 6, STICKOUT + 20);
    this.cyl(zr, C.nose, 11, 8, STICKOUT - 6);

    this.applyOpacity();
  }

  /** Put the moving parts where the bit is (work mm). */
  setPosition(p: { x: number; y: number; z: number }) {
    this.gantry.position.set(0, p.y, 0);
    this.carriage.position.set(p.x, 0, 0);
    // Frame and gantry are built at absolute heights; the router is built about the bit tip.
    this.zAxis.position.z = p.z;
  }

  dispose() {
    for (const g of [this.frame, this.gantry]) for (const c of [...g.children]) if (c !== this.carriage) dispose(g, c);
    for (const g of [this.carriage, this.zAxis]) for (const c of [...g.children]) if (c !== this.zAxis) dispose(g, c);
  }

  // ---------- helpers ----------

  private mat(color: number, glow = false) {
    const m = new THREE.MeshStandardMaterial({
      color,
      roughness: color === C.steel || color === C.screw || color === C.nose || color === C.track ? 0.35 : 0.75,
      metalness: color === C.steel || color === C.screw || color === C.nose || color === C.track ? 0.6 : 0.1,
      emissive: glow ? color : 0x000000,
      emissiveIntensity: glow ? 0.8 : 0,
    });
    this.mats.push(m);
    return m;
  }

  private box(g: THREE.Group, color: number, ax: number, ay: number, az: number, bx: number, by: number, bz: number, glow = false) {
    const mesh = new THREE.Mesh(new THREE.BoxGeometry(Math.abs(bx - ax), Math.abs(by - ay), Math.abs(bz - az)), this.mat(color, glow));
    mesh.position.set((ax + bx) / 2, (ay + by) / 2, (az + bz) / 2);
    g.add(mesh);
  }

  /** A vertical cylinder on the group's Z axis. */
  private cyl(g: THREE.Group, color: number, r: number, z0: number, z1: number) {
    const mesh = new THREE.Mesh(new THREE.CylinderGeometry(r, r, z1 - z0, 32), this.mat(color));
    mesh.rotation.x = Math.PI / 2;
    mesh.position.set(0, 0, (z0 + z1) / 2);
    g.add(mesh);
  }

  private rod(g: THREE.Group, color: number, ax: number, ay: number, az: number, bx: number, by: number, bz: number, r: number) {
    const a = new THREE.Vector3(ax, ay, az), b = new THREE.Vector3(bx, by, bz);
    const len = a.distanceTo(b);
    const mesh = new THREE.Mesh(new THREE.CylinderGeometry(r, r, len, 12), this.mat(color));
    mesh.position.copy(a).add(b).multiplyScalar(0.5);
    mesh.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), b.clone().sub(a).normalize());
    g.add(mesh);
  }
}

function dispose(parent: THREE.Object3D, child: THREE.Object3D) {
  parent.remove(child);
  child.traverse((o) => {
    const m = o as THREE.Mesh;
    m.geometry?.dispose?.();
    (m.material as THREE.Material | undefined)?.dispose?.();
  });
}
