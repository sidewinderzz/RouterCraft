// Keeps the job's shapes in step with its sketch. The sketch lives in `job.sketch`; every
// outline it makes is a normal shape (marked with `sk`, the curves it came from) that
// toolpaths can use. Editing the sketch re-makes those shapes and keeps toolpaths attached.
import type { CamJob, CamShape } from "../model";
import { emptySketch, profiles, remove, slide, type P, type Profile, type Sketch } from "./core.ts";

export const getSketch = (job: CamJob): Sketch => {
  const s = job.sketch as Sketch | undefined;
  return s && Array.isArray(s.points) && Array.isArray(s.ents) && Array.isArray(s.cons) ? s : emptySketch();
};
export const skEnts = (s: CamShape): string[] | null => (Array.isArray(s.sk) ? (s.sk as string[]) : null);

const LABEL: Record<Profile["kind"], string> = { loop: "Profile", circle: "Circle", open: "Line", point: "Point" };

/** The job with this sketch, its outlines re-made as shapes. A shape whose curves changed (a
 *  corner got a fillet, a line was trimmed) keeps its name, depth, tabs and toolpaths. */
export function withSketch(job: CamJob, sketch: Sketch): CamJob {
  const pr = profiles(sketch);
  const old = job.shapes.filter((s) => skEnts(s));
  const oldById = new Map(old.map((s) => [s.id, s]));
  const newIds = new Set(pr.map((p) => p.id));
  const claimed = new Set<string>();
  const from = new Map<string, CamShape>(); // new id -> the old shape it carries on from
  for (const p of pr) if (oldById.has(p.id)) from.set(p.id, oldById.get(p.id)!);
  for (const p of pr) {
    if (from.has(p.id)) continue;
    let best: CamShape | null = null, score = 0;
    for (const o of old) {
      if (newIds.has(o.id) || claimed.has(o.id)) continue;
      const n = skEnts(o)!.filter((e) => p.ents.includes(e)).length;
      if (n > score) { best = o; score = n; }
    }
    if (best) { from.set(p.id, best); claimed.add(best.id); }
  }
  const remap = new Map<string, string>();
  const names = new Set(job.shapes.map((s) => s.name));
  const made = new Map<string, CamShape>();
  for (const p of pr) {
    const o = from.get(p.id);
    if (o && o.id !== p.id) remap.set(o.id, p.id);
    let name = o?.name;
    if (!name) {
      for (let n = 1; !name || names.has(name); n++) name = `${LABEL[p.kind]} ${n}`;
      names.add(name);
    }
    made.set(p.id, { ...(o ?? { layer: "Sketch", tabs: [] }), id: p.id, name, polys: [p.outline], sk: p.ents } as CamShape);
  }
  const shapes: CamShape[] = [];
  const placed = new Set<string>();
  for (const s of job.shapes) {
    if (!skEnts(s)) { shapes.push(s); continue; }
    const id = made.has(s.id) ? s.id : remap.get(s.id);
    if (id && !placed.has(id)) { shapes.push(made.get(id)!); placed.add(id); }
  }
  for (const [id, s] of made) if (!placed.has(id)) shapes.push(s);
  const alive = new Set(shapes.map((s) => s.id));
  const ops = job.ops.map((o) => {
    const ids = [...new Set(o.shapes.map((id) => remap.get(id) ?? id))].filter((id) => alive.has(id) || !oldById.has(id));
    return ids.length === o.shapes.length && ids.every((id, i) => id === o.shapes[i]) ? o : { ...o, shapes: ids };
  });
  return { ...job, sketch, shapes, ops };
}

/** After an edit made outside the sketch (a sketch shape dragged, turned, deleted or copied on
 *  the CAM page): a plain move carries the sketch along, with what is placed on the shape;
 *  anything else turns that shape into an ordinary outline and takes its curves out of the
 *  sketch. When the sketch holds a moved shape where it is, nothing changes and `held` says so. */
export function follow(prev: CamJob, next: CamJob): { job: CamJob; held?: string } {
  if (next.sketch !== prev.sketch || next.shapes === prev.shapes) return { job: next };
  const before = new Map(prev.shapes.filter((s) => skEnts(s)).map((s) => [s.id, s]));
  if (!before.size && !next.shapes.some((s) => skEnts(s))) return { job: next };
  let sketch = getSketch(next);
  const have = new Set(sketch.ents.map((e) => e.id));
  const drop = new Set<string>();
  const moves: { d: P; shapes: CamShape[] }[] = [];
  const detach = new Set<string>();
  const seen = new Set<string>();
  for (const s of next.shapes) {
    const ents = skEnts(s);
    if (!ents) continue;
    const was = before.get(s.id);
    if (!was || seen.has(s.id) || !ents.every((e) => have.has(e))) { detach.add(s.id + "\0" + next.shapes.indexOf(s)); continue; }
    seen.add(s.id);
    if (was.polys === s.polys) continue;
    const d = shift(was, s);
    if (!d) {
      detach.add(s.id + "\0" + next.shapes.indexOf(s));
      ents.forEach((e) => drop.add(e));
      continue;
    }
    const same = moves.find((m) => Math.hypot(m.d[0] - d[0], m.d[1] - d[1]) < 1e-7);
    if (same) same.shapes.push(s);
    else moves.push({ d, shapes: [s] });
  }
  for (const [id, s] of before) if (!seen.has(id) && !next.shapes.some((x) => x.id === id && skEnts(x))) skEnts(s)!.forEach((e) => drop.add(e));
  // Curves a kept shape still uses stay.
  for (const s of next.shapes) if (seen.has(s.id) && !detach.has(s.id + "\0" + next.shapes.indexOf(s))) skEnts(s)!.forEach((e) => drop.delete(e));
  if (!drop.size && !moves.length && !detach.size) return { job: next };
  if (drop.size) sketch = remove(sketch, drop);
  // How far each curve has gone, and how far its shape already is in `next`.
  const went = new Map<string, P>(), asked = new Map<string, P>();
  for (const { d, shapes } of moves) {
    const curves = (list: CamShape[]) => new Set(list.flatMap((s) => skEnts(s)!));
    const r = slide(sketch, curves(shapes), d);
    if (!r) {
      const alone = shapes.filter((s) => !slide(sketch, curves([s]), d));
      const names = (alone.length ? alone : shapes).map((s) => s.name);
      const list = names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]} are` : `${names[0]} is`;
      return { job: prev, held: `${list} held in place in the sketch, by a dimension or a fixed point, so nothing was moved. Change that in the sketch first.` };
    }
    sketch = r.sketch;
    shapes.forEach((s) => asked.set(s.id, d));
    for (const [e, t] of r.went) { const was = went.get(e) ?? [0, 0]; went.set(e, [was[0] + t[0], was[1] + t[1]]); }
  }
  const renamed = new Map<string, string>();
  const shapes = next.shapes.map((s, i) => {
    if (detach.has(s.id + "\0" + i)) {
      const { sk: _sk, ...rest } = s;
      void _sk;
      // A copy keeps its new id; a shape changed in place gets a plain id so the sketch can't reclaim it.
      const id = s.id.startsWith("sk:") ? `s${Date.now().toString(36)}${i}${Math.random().toString(36).slice(2, 6)}` : s.id;
      if (id !== s.id && before.has(s.id) && !renamed.has(s.id)) renamed.set(s.id, id);
      return { ...rest, id } as CamShape;
    }
    // Its tabs go where its curves went.
    const t = went.get(skEnts(s)?.[0] ?? "") ?? [0, 0], d = asked.get(s.id) ?? [0, 0];
    return t[0] === d[0] && t[1] === d[1] ? s : { ...s, tabs: s.tabs.map(([x, y]) => [x + t[0] - d[0], y + t[1] - d[1]] as P) };
  }).filter((s) => !skEnts(s) || seen.has(s.id));
  const ops = renamed.size ? next.ops.map((o) => (o.shapes.some((id) => renamed.has(id)) ? { ...o, shapes: o.shapes.map((id) => renamed.get(id) ?? id) } : o)) : next.ops;
  return { job: withSketch({ ...next, shapes, ops }, sketch) };
}

/** The job after such an edit (as it was, if the sketch holds the shape). */
export const reconcile = (prev: CamJob, next: CamJob): CamJob => follow(prev, next).job;

/** If `b` is `a` slid over without any other change, by how much. */
function shift(a: CamShape, b: CamShape): P | null {
  if (a.polys.length !== b.polys.length || !a.polys.length || !a.polys[0].pts.length) return null;
  const d: P = [b.polys[0].pts[0][0] - a.polys[0].pts[0][0], b.polys[0].pts[0][1] - a.polys[0].pts[0][1]];
  for (let i = 0; i < a.polys.length; i++) {
    const p = a.polys[i].pts, q = b.polys[i].pts;
    if (p.length !== q.length) return null;
    for (let k = 0; k < p.length; k++) if (Math.abs(q[k][0] - p[k][0] - d[0]) > 1e-7 || Math.abs(q[k][1] - p[k][1] - d[1]) > 1e-7) return null;
  }
  return d;
}
