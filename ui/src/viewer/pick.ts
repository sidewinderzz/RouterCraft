// Which spot a click in the 3D view means: the one that is seen there. From straight above any
// level plane gives the right answer. In the tilted view it doesn't: beside a 3 inch board the bed
// is seen 4 inches past where the same line of sight crosses the level of the board's top. And from
// the front or the side the line runs along the bed and crosses its plane miles off, if at all.
// Plain code, so tests/pick.test.ts can run it.
import type { Vec3 } from "../bed";

export type Spot = { x: number; y: number };
/** The board, work mm. `surface` is how high it stands at a spot (lower in a pocket). Without it
 *  the board is a plain block. */
export type Board = { x0: number; y0: number; x1: number; y1: number; bottom: number; top: number; surface?: (x: number, y: number) => number };
/** The drawn bed, work mm. */
export type Bed = { x0: number; y0: number; x1: number; y1: number; z: number };

/** A line of sight flatter than this (about 3 degrees) points at no particular spot. */
const FLAT = 0.05;
/** The cut surface is looked at this often along the line, mm. */
const STEP = 0.2;

/** The spot a line of sight meets first, on the board or on the bed. Null: neither. `dir` has length 1. */
export function seenSpot(from: Vec3, dir: Vec3, board: Board | null, bed: Bed): Spot | null {
  const hit = board && onBoard(from, dir, board);
  if (hit) return hit;
  const p = onLevel(from, dir, bed.z);
  // Where the machine is isn't always known, and then the bed is drawn at work zero. So a spot
  // beside it counts as well, as far as the bed is wide.
  const w = bed.x1 - bed.x0, d = bed.y1 - bed.y0;
  return p && p.x >= bed.x0 - w && p.x <= bed.x1 + w && p.y >= bed.y0 - d && p.y <= bed.y1 + d ? p : null;
}

/** Where a line of sight comes down on the level plane at `z`. */
export function onLevel(from: Vec3, dir: Vec3, z: number): Spot | null {
  if (dir.z > -FLAT) return null;
  const t = (z - from.z) / dir.z;
  return t >= 0 ? { x: from.x + t * dir.x, y: from.y + t * dir.y } : null;
}

function onBoard(from: Vec3, dir: Vec3, b: Board): Spot | null {
  // The stretch of the line that lies within the board's box.
  let t0 = 0, t1 = Infinity;
  for (const [p, v, lo, hi] of [
    [from.x, dir.x, b.x0, b.x1],
    [from.y, dir.y, b.y0, b.y1],
    [from.z, dir.z, b.bottom, b.top],
  ]) {
    if (Math.abs(v) < 1e-12) {
      if (p < lo || p > hi) return null;
      continue;
    }
    t0 = Math.max(t0, Math.min((lo - p) / v, (hi - p) / v));
    t1 = Math.min(t1, Math.max((lo - p) / v, (hi - p) / v));
  }
  if (!(t0 <= t1) || t1 === Infinity) return null;
  // The board may be cut: follow the line in until it meets what is left of it.
  const n = b.surface ? Math.min(20_000, Math.ceil((t1 - t0) / STEP)) : 0;
  for (let k = 0; k <= n; k++) {
    const t = n ? t0 + ((t1 - t0) * k) / n : t0;
    const x = from.x + t * dir.x, y = from.y + t * dir.y;
    if (!b.surface || (b.surface(x, y) > b.bottom && from.z + t * dir.z <= b.surface(x, y) + 1e-6)) return { x, y };
  }
  return null; // out again through a cut
}
