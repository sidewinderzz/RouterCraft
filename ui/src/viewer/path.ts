// Turns the Rust `Analysis` (flattened segments) into typed arrays for the three.js scene.
import type { Analysis, Bounds } from "../api/types";

export const enum Move {
  Rapid = 0,
  Feed = 1,
  Arc = 2,
}

export type ViewPath = {
  positions: Float32Array; // 6 floats per segment
  kinds: Uint8Array;
  lines: Uint32Array; // 1-based source line per segment
  segmentCount: number;
  cutBounds: Bounds | null;
  allBounds: Bounds | null;
};

export function toViewPath(a: Analysis): ViewPath {
  const n = Math.min(a.kinds.length, Math.floor(a.segs.length / 6), a.line_of_seg.length);
  const positions = Float32Array.from(a.segs.length === n * 6 ? a.segs : a.segs.slice(0, n * 6));
  const kinds = Uint8Array.from(a.kinds.length === n ? a.kinds : a.kinds.slice(0, n));
  const lines = Uint32Array.from(a.line_of_seg.length === n ? a.line_of_seg : a.line_of_seg.slice(0, n));
  let allBounds: Bounds | null = null;
  if (n > 0) {
    const min: [number, number, number] = [Infinity, Infinity, Infinity];
    const max: [number, number, number] = [-Infinity, -Infinity, -Infinity];
    for (let i = 0; i < positions.length; i += 3) {
      for (let k = 0; k < 3; k++) {
        const v = positions[i + k];
        if (v < min[k]) min[k] = v;
        if (v > max[k]) max[k] = v;
      }
    }
    allBounds = { min, max };
  }
  return { positions, kinds, lines, segmentCount: n, cutBounds: a.bounds, allBounds };
}

/** Number of segments whose source line is <= `line` (lines are in file order). */
export function segmentsThroughLine(vp: ViewPath, line: number): number {
  let lo = 0, hi = vp.segmentCount;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (vp.lines[mid] <= line) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}
