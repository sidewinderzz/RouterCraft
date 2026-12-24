// The machine's travel as a box: the bed drawn in the 3D view, and what a job is held against
// before it starts. Plain code, so tests/bed.test.ts can run it.

export type Vec3 = { x: number; y: number; z: number };
export type Box = { min: Vec3; max: Vec3 };
/** Lowest and highest machine position per axis, mm. */
export type Range = [[number, number], [number, number], [number, number]];
/** Travel, mm. */
export type BedSize = { width: number; depth: number; height: number };

/** The longest travel that is drawn. A controller with a wild $130 must not fill the view with grid lines. */
const LONGEST = 10_000;

/** How far the machine goes on each axis. Null when the controller hasn't said, or says nothing usable. */
export function sizeOf(range: Range | null | undefined): BedSize | null {
  if (!range) return null;
  const [width, depth, height] = range.map(([lo, hi]) => Math.min(hi - lo, LONGEST));
  return [width, depth, height].every((v) => v >= 1) ? { width, depth, height } : null;
}

export const sameSize = (a: BedSize, b: BedSize) =>
  Math.abs(a.width - b.width) < 0.01 && Math.abs(a.depth - b.depth) < 0.01 && Math.abs(a.height - b.height) < 0.01;

const at = (range: Range, wco: Vec3): Box => ({
  min: { x: range[0][0] - wco.x, y: range[1][0] - wco.y, z: range[2][0] - wco.z },
  max: { x: range[0][1] - wco.x, y: range[1][1] - wco.y, z: range[2][1] - wco.z },
});

/** Where the machine can go, in work coordinates. Null when nobody knows: no controller, travel
 *  not read yet, or a machine that can't home (its positions count from wherever it woke up). */
export function reachInWork(range: Range | null | undefined, wco: Vec3 | null, noHome: boolean): Box | null {
  return range && wco && !noHome ? at(range, wco) : null;
}

/** The bed to draw, in work coordinates. Where the machine is isn't always known; then work zero
 *  is taken to be at the front left corner of the bed, with all of Z below it. */
export function bedInWork(size: BedSize, range: Range | null | undefined, wco: Vec3 | null, noHome: boolean): Box {
  const [w, d, h] = [size.width, size.depth, size.height].map((v) => Math.min(Math.max(v, 1), LONGEST));
  if (!wco || noHome) return { min: { x: 0, y: 0, z: -h }, max: { x: w, y: d, z: 0 } };
  // Machine positions run from minus the travel up to 0, except on a controller that counts up
  // from 0 at the left or the front.
  const span = (len: number, i: number): [number, number] => (range && range[i][0] >= 0 && range[i][1] > 0 ? [0, len] : [-len, 0]);
  return at([span(w, 0), span(d, 1), span(h, 2)], wco);
}

/** Is a spot that was noted down with this `place` (the safety event's at that moment) still at
 *  the same machine position? Same rule as the backend's `Snapshot::knows`. */
export const stillThere = (spot: { place?: string | null }, now: { place: string | null; no_home: boolean } | null | undefined): boolean =>
  !now || (spot.place ? spot.place === now.place : !now.no_home);

/** How far a program runs past each end of the travel: "X−", 12.5 and so on. */
export function overrun(job: { min: number[]; max: number[] }, reach: Box): { end: string; mm: number }[] {
  const out: { end: string; mm: number }[] = [];
  (["x", "y", "z"] as const).forEach((a, i) => {
    const low = reach.min[a] - job.min[i];
    const high = job.max[i] - reach.max[a];
    if (low > 0.05) out.push({ end: `${a.toUpperCase()}−`, mm: low });
    if (high > 0.05) out.push({ end: `${a.toUpperCase()}+`, mm: high });
  });
  return out;
}
