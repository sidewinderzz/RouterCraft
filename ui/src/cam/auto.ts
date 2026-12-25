// Auto toolpaths: turns shapes that have a depth (typed in the Shape card, or read from a STEP
// file) into the toolpaths to cut them. Through shapes get cut out, shallower ones pocketed,
// and holes the size of the bit drilled. Everything it makes is a normal toolpath to review.
import type { LibTool } from "../components/JobExtras";
import { counted } from "../format";
import { shapeBox, type CamJob, type CamOp, type CamShape, type P } from "./model";
import { newOp } from "./OpsPanel";

/** How deep a shape is cut (mm), or null when it has no depth set. */
export function depthOf(s: CamShape, thickness: number): number | null {
  if (s.through === true) return thickness;
  const d = typeof s.depth === "number" ? s.depth : null;
  return d !== null && d > 1e-6 ? Math.min(d, thickness) : null;
}

const closedPoly = (s: CamShape) => s.polys.find((q) => q.closed && q.pts.length > 2);

/** Diameter, if the shape is a single round hole. */
export function roundDia(s: CamShape): number | null {
  const closed = s.polys.filter((q) => q.closed);
  if (closed.length !== 1 || s.polys.length !== 1 || closed[0].pts.length < 8) return null;
  const b = shapeBox(s);
  const c: P = [(b.x0 + b.x1) / 2, (b.y0 + b.y1) / 2];
  const r = (b.x1 - b.x0) / 2;
  if (Math.abs(b.x1 - b.x0 - (b.y1 - b.y0)) > 0.02) return null;
  return closed[0].pts.every(([x, y]) => Math.abs(Math.hypot(x - c[0], y - c[1]) - r) < 0.02) ? 2 * r : null;
}

function pointIn(pts: P[], [x, y]: P): boolean {
  let inside = false;
  for (let i = 0, j = pts.length - 1; i < pts.length; j = i++) {
    const [xi, yi] = pts[i], [xj, yj] = pts[j];
    if (yi > y !== yj > y && x < ((xj - xi) * (y - yi)) / (yj - yi) + xi) inside = !inside;
  }
  return inside;
}
/** Is shape a inside shape b's outer outline? */
export const isHoleIn = (a: CamShape, b: CamShape) => within(a, b);
function within(a: CamShape, b: CamShape): boolean {
  if (a === b) return false;
  const A = shapeBox(a), B = shapeBox(b);
  if (A.x0 < B.x0 - 1e-6 || A.x1 > B.x1 + 1e-6 || A.y0 < B.y0 - 1e-6 || A.y1 > B.y1 + 1e-6) return false;
  if (A.x1 - A.x0 >= B.x1 - B.x0 - 1e-9 && A.y1 - A.y0 >= B.y1 - B.y0 - 1e-9) return false;
  const pa = closedPoly(a), pb = closedPoly(b);
  return !!pa && !!pb && pointIn(pb.pts, pa.pts[0]);
}

export type AutoResult = { ops: CamOp[]; notes: string[] };

/** The toolpaths for every shape that has a depth. `fmt` writes a length in the page's units. */
export function autoOps(job: CamJob, bits: LibTool[], fmt: (mm: number) => string): AutoResult {
  const notes: string[] = [];
  const T = job.stock.thickness;
  const bit = bits.find((b) => b.kind === "flat") ?? bits.find((b) => b.kind !== "v");
  if (!bit) return { ops: [], notes: ["The tool library has no flat end mill. Add one in Tools > Tool library."] };
  const D = bit.diameter_mm;
  const items = job.shapes.map((s) => ({ s, d: depthOf(s, T) })).filter((x): x is { s: CamShape; d: number } => x.d !== null && !!closedPoly(x.s));
  if (!items.length) return { ops: [], notes: ["No shape has a depth yet. Pick a shape and set its Depth in the Shape card, then try again."] };
  const through = items.filter((x) => x.d >= T - 1e-6);
  const blind = items.filter((x) => x.d < T - 1e-6);
  let n = 0;
  const ops: CamOp[] = [];
  const add = (kind: string, name: string, shapes: string[], patch: Partial<CamOp>) => {
    n++;
    ops.push({ ...newOp(kind, bit, job, shapes, job.ops.length + n), id: `auto${Date.now().toString(36)}${n}`, name, auto: true, ...patch });
  };
  const drills = new Map<number, string[]>();
  const pockets = new Map<string, { start: number; depth: number; shapes: string[] }>();
  const insides: string[] = [];
  const outers: string[] = [];
  const small: string[] = [];
  const pocket = (s: CamShape, depth: number, start: number, islands: string[]) => {
    const key = `${start.toFixed(3)}|${depth.toFixed(3)}`;
    const g = pockets.get(key) ?? { start, depth, shapes: [] };
    g.shapes.push(s.id, ...islands.filter((id) => !g.shapes.includes(id)));
    pockets.set(key, g);
  };
  const drillOrSmall = (s: CamShape, depth: number): boolean => {
    const dia = roundDia(s);
    const b = shapeBox(s);
    const narrow = Math.min(b.x1 - b.x0, b.y1 - b.y0);
    if (dia !== null && Math.abs(dia - D) < 0.06) { drills.set(depth, [...(drills.get(depth) ?? []), s.id]); return true; }
    if (narrow < D - 0.01) { small.push(s.name); return true; }
    return false;
  };
  for (const { s, d } of blind) {
    if (drillOrSmall(s, d)) continue;
    // A shallower pocket this one sits inside has already cleared down to its floor.
    const around = blind.filter((o) => o.d < d - 1e-6 && o.s.polys.length === 1 && within(s, o.s));
    const start = around.reduce((m, o) => Math.max(m, o.d), 0);
    // Anything inside that isn't cut as deep stands as an island.
    const islands = job.shapes.filter((o) => within(o, s) && (depthOf(o, T) ?? 0) < d - 1e-6 && !!closedPoly(o)).map((o) => o.id);
    pocket(s, d, start, islands);
  }
  for (const { s } of through) {
    if (!through.some((o) => within(s, o.s))) { outers.push(s.id); continue; }
    if (drillOrSmall(s, T)) continue;
    const b = shapeBox(s);
    if (Math.min(b.x1 - b.x0, b.y1 - b.y0) < 4 * D) pocket(s, T, 0, []);
    else insides.push(s.id);
  }
  for (const [depth, ids] of [...drills].sort((a, b) => a[0] - b[0])) add("drill", `Drill ${ids.length > 1 ? `${ids.length} holes` : "hole"} ${depth >= T - 1e-6 ? "through" : fmt(depth)}`, ids, { end_depth: depth, ...(depth >= T - 1e-6 ? { through: true } : {}) });
  for (const g of [...pockets.values()].sort((a, b) => a.depth - b.depth)) add("pocket", `Pocket ${g.depth >= T - 1e-6 ? "through" : fmt(g.depth)}`, g.shapes, { start_depth: g.start, end_depth: g.depth, ...(g.depth >= T - 1e-6 ? { through: true } : {}) });
  if (insides.length) add("contour", "Cut out openings", insides, { ofset_dir: 1, end_depth: T, through: true });
  if (outers.length) add("contour", "Cut out the part", outers, { ofset_dir: -1, end_depth: T, through: true });
  if (small.length) notes.push(`Skipped ${counted(small.length, "shape")} narrower than the ${fmt(D)} bit (${small.slice(0, 4).join(", ")}${small.length > 4 ? "…" : ""}). Use a smaller bit there.`);
  notes.unshift(`Made ${counted(ops.length, "toolpath")} with ${bit.name}. Check the depths and the bit, then Preview.`);
  return { ops, notes };
}
