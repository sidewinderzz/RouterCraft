// Wire format of the `heightmap` tool (and `cam_simulate`) and how the UI keeps its copy of
// the cut stock up to date.
//
// The backend sends depth below the stock's own uncut top at every grid node, as u16 steps of
// `scale` mm, in 64 x 64 tiles (base64, little-endian). A full reply carries only the tiles
// where something was cut (the rest are 0); while a job runs, a `patch` carries the tiles that
// changed since the reply before (see heightmap_tool in gantry-core/src/toolhost.rs and
// cutsim.rs). A leveled job's stock top follows the height map it was leveled with (`level`).
import type { CutBit, CutGrid, GridRect, LevelMap } from "../api/types";

type Tiles = { tile: number; tiles: number[]; depth_b64: string };
export type HeightmapWire = {
  nx: number; ny: number; x0: number; y0: number; res: number;
  top?: number; bottom?: number; top_max?: number; scale?: number;
  stock?: CutGrid["stock"];
  level?: LevelMap | null;
  bits?: CutBit[];
  runs?: [number, number, number | null][];
  key?: number;
  seg?: number;
  patch?: Tiles | null;
} & Partial<Tiles>;

function unb64(s: string): Uint8Array {
  const bin = atob(s);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

/** Copy tiles into `depth` (nx x ny). Returns the grid rectangle they cover, or null for none. */
export function unpackTiles(t: Tiles, nx: number, ny: number, depth: Uint16Array<ArrayBuffer>): GridRect | null {
  const bytes = unb64(t.depth_b64);
  const v = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const T = t.tile;
  let off = 0;
  let r: GridRect | null = null;
  for (let k = 0; k + 1 < t.tiles.length; k += 2) {
    const i0 = t.tiles[k] * T, j0 = t.tiles[k + 1] * T;
    const w = Math.min(T, nx - i0), h = Math.min(T, ny - j0);
    if (w <= 0 || h <= 0) continue;
    if (off + w * h * 2 > bytes.length) break;
    for (let row = 0; row < h; row++) {
      const base = (j0 + row) * nx + i0;
      for (let c = 0; c < w; c++, off += 2) depth[base + c] = v.getUint16(off, true);
    }
    if (!r) r = { i0, j0, i1: i0 + w, j1: j0 + h };
    else r = { i0: Math.min(r.i0, i0), j0: Math.min(r.j0, j0), i1: Math.max(r.i1, i0 + w), j1: Math.max(r.j1, j0 + h) };
  }
  return r;
}

export type StockView = { map: CutGrid; /** part that changed since the last revision; null = all of it */ patch: GridRect | null; rev: number };
export type StockSync = { key: number; seg: number };

/**
 * Fold a reply into the current view. Returns the next view and what to tell the backend we
 * have. A patch that doesn't fit what we hold is dropped; the next request then gets a full copy.
 */
export function applyHeightmap(d: HeightmapWire, cur: StockView | null, have: StockSync | null): { view: StockView | null; have: StockSync | null } {
  const rev = (cur?.rev ?? 0) + 1;
  const sync = d.key !== undefined && d.seg !== undefined ? { key: d.key, seg: d.seg } : null;
  if ("patch" in d) {
    const m = cur?.map;
    if (!m || !have || d.key !== have.key || m.nx !== d.nx || m.ny !== d.ny || (d.scale !== undefined && d.scale !== m.scale)) return { view: cur, have: null };
    if (d.bits) m.bits = d.bits;
    if (d.runs) m.runs = d.runs;
    const r = d.patch ? unpackTiles(d.patch, m.nx, m.ny, m.depth) : null;
    if (!r) return { view: cur, have: sync };
    return { view: { map: m, patch: r, rev }, have: sync };
  }
  const top = d.top ?? 0;
  const map: CutGrid = {
    nx: d.nx, ny: d.ny, x0: d.x0, y0: d.y0, res: d.res, top, bottom: d.bottom ?? top - 10,
    topMax: d.top_max ?? top, scale: d.scale ?? 0, stock: d.stock, level: d.level ?? null,
    depth: new Uint16Array(Math.max(0, d.nx * d.ny)), bits: d.bits ?? [], runs: d.runs ?? [],
  };
  if (d.tiles && d.depth_b64 && d.tile) unpackTiles({ tile: d.tile, tiles: d.tiles, depth_b64: d.depth_b64 }, map.nx, map.ny, map.depth);
  return { view: { map, patch: null, rev }, have: sync };
}

// ---------------------------------------------------------------- reading the grid

/** The measured surface at (x, y), bilinear and clamped at the edges, the same as HeightMap::at. */
export function levelAt(m: LevelMap, x: number, y: number): number {
  const fx = Math.min(Math.max((x - m.x0) / m.dx, 0), m.nx - 1);
  const fy = Math.min(Math.max((y - m.y0) / m.dy, 0), m.ny - 1);
  const ix = Math.min(Math.floor(fx), m.nx - 2), iy = Math.min(Math.floor(fy), m.ny - 2);
  const tx = fx - ix, ty = fy - iy;
  const g = (i: number, j: number) => m.z[j * m.nx + i];
  const a = g(ix, iy) * (1 - tx) + g(ix + 1, iy) * tx;
  const b = g(ix, iy + 1) * (1 - tx) + g(ix + 1, iy + 1) * tx;
  return a * (1 - ty) + b * ty;
}

/** Uncut top of the stock at (x, y): flat, or following the map a leveled job was made from. */
export function topAt(g: CutGrid, x: number, y: number): number {
  return g.level ? g.top + levelAt(g.level, x, y) - g.level.ref : g.top;
}

/** Depth cut below the uncut top at (x, y), bilinear between nodes; 0 off the grid. */
export function depthAt(g: CutGrid, x: number, y: number): number {
  const { nx, ny, res } = g;
  if (nx < 2 || ny < 2) return 0;
  let fx = (x - g.x0) / res, fy = (y - g.y0) / res;
  const e = 1e-6;
  if (fx < -e || fy < -e || fx > nx - 1 + e || fy > ny - 1 + e) return 0;
  fx = Math.min(Math.max(fx, 0), nx - 1);
  fy = Math.min(Math.max(fy, 0), ny - 1);
  const i = Math.min(Math.floor(fx), nx - 2), j = Math.min(Math.floor(fy), ny - 2);
  const tx = fx - i, ty = fy - j;
  const D = g.depth, k = j * nx + i;
  const a = D[k] * (1 - tx) + D[k + 1] * tx;
  const b = D[k + nx] * (1 - tx) + D[k + nx + 1] * tx;
  return (a * (1 - ty) + b * ty) * g.scale;
}

/** Deepest cut in the grid (mm). */
export function deepest(g: CutGrid): number {
  let m = 0;
  const D = g.depth;
  for (let i = 0; i < D.length; i++) if (D[i] > m) m = D[i];
  return m * g.scale;
}

/** The bit cutting at global segment `seg` (scrubber position), from the job's tool runs. */
export function bitAt(g: CutGrid | null, seg: number): CutBit | null {
  if (!g || !g.bits.length) return null;
  const run = g.runs.find(([a, b]) => seg >= a && seg < b) ?? (seg >= (g.runs[g.runs.length - 1]?.[1] ?? 0) ? g.runs[g.runs.length - 1] : g.runs[0]);
  const tool = run ? run[2] : null;
  return g.bits.find((b) => b.tool === tool) ?? g.bits.find((b) => b.tool === null) ?? g.bits[0];
}

let maxTex = 0;
/** Largest texture side this computer's GPU takes (the cut stock grid must fit in one). */
export function maxTextureSide(): number {
  if (!maxTex) {
    try {
      const gl = document.createElement("canvas").getContext("webgl2");
      maxTex = gl ? Number(gl.getParameter(gl.MAX_TEXTURE_SIZE)) || 4096 : 4096;
      gl?.getExtension("WEBGL_lose_context")?.loseContext();
    } catch {
      maxTex = 4096;
    }
  }
  return Math.min(maxTex, 16384);
}
