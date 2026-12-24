// Sketch solver and tool tests. Run: npm test
import assert from "node:assert/strict";
import { test } from "node:test";
import { emptySketch, indexOf, measure, mergePoints, ORIGIN, profiles, radiusOf, remove, solve, tryAdd, type Sketch, type SkArc, type SkCon, type SkLine } from "../src/cam/sketch/core.ts";
import { addLine, addSpline, arc3, arcTangent, circle, constrain, dimFor, fillet, freePick, polygon, rect2, rect3, rectC, setDim, slot, trim, type Pick } from "../src/cam/sketch/tools.ts";

const near = (a: number, b: number, tol = 1e-5) => assert.ok(Math.abs(a - b) < tol, `${a} is not ${b}`);
const pk = (x: number, y: number): Pick => freePick([x, y]);
const must = <T extends object>(r: T | { error: string } | "more" | null): T => {
  if (!r || r === "more" || "error" in r) throw new Error(`failed: ${JSON.stringify(r)}`);
  return r as T;
};
const dim = (sk: Sketch, keys: string[], at: [number, number], v: number): Sketch => {
  const c = dimFor(sk, keys, at)!;
  assert.ok(c, "no dimension for those picks");
  return must(setDim(sk, { ...c, v })).sketch;
};
const at = (sk: Sketch, id: string): [number, number] => { const p = indexOf(sk).pt.get(id)!; return [p.x, p.y]; };
const lines = (sk: Sketch) => sk.ents.filter((e): e is SkLine => e.kind === "line" && !e.con);
const length = (sk: Sketch, l: SkLine) => { const [a, b] = [at(sk, l.a), at(sk, l.b)]; return Math.hypot(b[0] - a[0], b[1] - a[1]); };
/** The outside size of the one outline in the sketch: left, bottom, width, height. */
const box = (sk: Sketch): number[] => {
  const pr = profiles(sk);
  assert.equal(pr.length, 1);
  const xs = pr[0].outline.pts.map((p) => p[0]), ys = pr[0].outline.pts.map((p) => p[1]);
  const [x0, y0] = [Math.min(...xs), Math.min(...ys)];
  return [x0, y0, Math.max(...xs) - x0, Math.max(...ys) - y0];
};
const isBox = (sk: Sketch, want: number[], tol = 1e-5) => box(sk).forEach((v, i) => near(v, want[i], tol));

test("a rectangle has 4 ways to move, and 0 once pinned and dimensioned", () => {
  let sk = rect2(emptySketch(), pk(10, 10), pk(60, 40))!.sketch;
  let s = solve(sk);
  assert.equal(s.ok, true);
  assert.equal(s.dof, 4);
  const [bottom, right] = sk.ents;
  sk = dim(sk, [`e:${bottom.id}`], [35, 0], 100);
  sk = dim(sk, [`e:${right.id}`], [120, 25], 50);
  s = solve(sk);
  assert.equal(s.dof, 2);
  const ix = indexOf(s.sketch);
  const b = s.sketch.ents[0];
  if (b.kind !== "line") throw new Error("not a line");
  near(Math.abs(ix.pt.get(b.b)!.x - ix.pt.get(b.a)!.x), 100);
  // Corner onto the origin: fully constrained.
  sk = must(constrain(s.sketch, "coincident", [`p:${ORIGIN}`, `p:${b.a}`])).sketch;
  s = solve(sk);
  assert.equal(s.dof, 0);
  assert.equal(s.free.size, 0);
  const pr = profiles(s.sketch);
  assert.equal(pr.length, 1);
  assert.equal(pr[0].kind, "loop");
  const xs = pr[0].outline.pts.map((p) => p[0]), ys = pr[0].outline.pts.map((p) => p[1]);
  near(Math.min(...xs), 0); near(Math.max(...xs), 100); near(Math.min(...ys), 0); near(Math.max(...ys), 50);
});

test("a dimension that fights the others is refused", () => {
  let sk = rect2(emptySketch(), pk(0, 0), pk(50, 30))!.sketch;
  const [bottom, , top] = sk.ents;
  sk = dim(sk, [`e:${bottom.id}`], [25, -10], 80);
  const c = dimFor(sk, [`e:${top.id}`], [25, 40])!;
  const r = setDim(sk, { ...c, v: 90 });
  assert.ok("error" in r);
  const r2 = setDim(sk, { ...c, v: 80 });
  assert.ok("error" in r2, "a repeat of a known size is refused too");
});

test("dragging a corner keeps the rectangle square", () => {
  const sk = rect2(emptySketch(), pk(0, 0), pk(50, 30))!.sketch;
  const b = sk.ents[0];
  if (b.kind !== "line") throw new Error();
  const s = solve(sk, { pts: { [b.b]: [70, -5] } });
  assert.equal(s.ok, true);
  const ix = indexOf(s.sketch);
  near(ix.pt.get(b.b)!.x, 70, 1e-3); near(ix.pt.get(b.b)!.y, -5, 1e-3);
  near(ix.pt.get(b.a)!.y, -5, 1e-3);
  near(ix.pt.get(b.a)!.x, 0, 1e-3);
});

test("centre rectangle stays centred", () => {
  let sk = rectC(emptySketch(), { p: [0, 0], point: ORIGIN, kind: "point" }, pk(20, 10))!.sketch;
  const s0 = solve(sk);
  assert.equal(s0.dof, 2);
  sk = dim(sk, [`e:${sk.ents[0].id}`], [0, -30], 60);
  const pr = profiles(solve(sk).sketch);
  assert.equal(pr.length, 1, "the diagonal is construction, so one outline");
  const xs = pr[0].outline.pts.map((p) => p[0]);
  near(Math.min(...xs), -30); near(Math.max(...xs), 30);
});

test("three point rectangle keeps its corners square when turned", () => {
  const sk = rect3(emptySketch(), pk(0, 0), pk(40, 10), [0, 30])!.sketch;
  const s = solve(sk);
  assert.equal(s.dof, 5);
  const l = sk.ents[0];
  if (l.kind !== "line") throw new Error();
  const d = solve(sk, { pts: { [l.b]: [30, 30] } });
  assert.equal(d.ok, true);
  const ix = indexOf(d.sketch);
  const v = (e: any) => [ix.pt.get(e.b)!.x - ix.pt.get(e.a)!.x, ix.pt.get(e.b)!.y - ix.pt.get(e.a)!.y];
  const [a, b] = [v(d.sketch.ents[0]), v(d.sketch.ents[1])];
  near(a[0] * b[0] + a[1] * b[1], 0, 1e-4);
});

test("slot: 5 ways to move, stays a slot when dimensioned", () => {
  let sk = slot(emptySketch(), "slot", pk(0, 0), pk(40, 0), [10, 6])!.sketch;
  let s = solve(sk);
  assert.equal(s.ok, true);
  assert.equal(s.dof, 5);
  const arc = sk.ents.find((e) => e.kind === "arc")!;
  sk = dim(sk, [`e:${arc.id}`], [50, 10], 4);
  const centre = sk.ents.find((e) => e.kind === "line" && e.con)!;
  sk = dim(sk, [`e:${centre.id}`], [20, 20], 30);
  s = solve(sk);
  assert.equal(s.dof, 3);
  const ix = indexOf(s.sketch);
  for (const e of s.sketch.ents) if (e.kind === "arc") near(radiusOf(e, ix), 4);
  const pr = profiles(s.sketch);
  assert.equal(pr.length, 1);
  assert.equal(pr[0].kind, "loop");
  const xs = pr[0].outline.pts.map((p) => p[0]), ys = pr[0].outline.pts.map((p) => p[1]);
  near(Math.max(...xs) - Math.min(...xs), 38, 1e-3);
  near(Math.max(...ys) - Math.min(...ys), 8, 1e-3);
});

test("overall and centre slots land where clicked", () => {
  const o = solve(slot(emptySketch(), "sloto", pk(0, 0), pk(50, 0), [20, 5])!.sketch);
  const xs = profiles(o.sketch)[0].outline.pts.map((p) => p[0]);
  near(Math.min(...xs), 0, 1e-3); near(Math.max(...xs), 50, 1e-3);
  const c = solve(slot(emptySketch(), "slotc", pk(0, 0), pk(20, 0), [0, 5])!.sketch);
  const xc = profiles(c.sketch)[0].outline.pts.map((p) => p[0]);
  near(Math.min(...xc), -25, 1e-3); near(Math.max(...xc), 25, 1e-3);
  assert.equal(c.dof, 5);
});

test("hexagon stays regular", () => {
  let sk = polygon(emptySketch(), pk(0, 0), [20, 0], 6, false)!.sketch;
  let s = solve(sk);
  assert.equal(s.ok, true);
  assert.equal(s.dof, 4);
  const side = sk.ents.find((e) => e.kind === "line")!;
  sk = dim(sk, [`e:${side.id}`], [30, 30], 25);
  s = solve(sk);
  const ix = indexOf(s.sketch);
  for (const e of s.sketch.ents) if (e.kind === "line") near(Math.hypot(ix.pt.get(e.b)!.x - ix.pt.get(e.a)!.x, ix.pt.get(e.b)!.y - ix.pt.get(e.a)!.y), 25, 1e-4);
  assert.equal(profiles(s.sketch).length, 1);
});

test("fillet rounds a corner and stays tangent", () => {
  let sk = rect2(emptySketch(), pk(0, 0), pk(50, 30))!.sketch;
  const l = sk.ents[0];
  if (l.kind !== "line") throw new Error();
  sk = must(fillet(sk, l.b, 5)).sketch;
  const s = solve(sk);
  assert.equal(s.ok, true);
  assert.equal(s.dof, 4);
  const pr = profiles(s.sketch);
  assert.equal(pr.length, 1);
  assert.equal(pr[0].kind, "loop");
  const ix = indexOf(s.sketch);
  const arc = s.sketch.ents.find((e) => e.kind === "arc") as SkArc;
  near(radiusOf(arc, ix), 5);
  near(ix.pt.get(arc.c)!.x, 45); near(ix.pt.get(arc.c)!.y, 5);
  assert.ok("error" in fillet(sk, (sk.ents[2] as any).b, 500));
});

test("tangent line to circle, equal circles, concentric", () => {
  let sk = circle(emptySketch(), pk(0, 0), pk(10, 0))!.sketch;
  sk = circle(sk, pk(40, 5), pk(46, 5))!.sketch;
  sk = addLine(sk, pk(-20, 12), pk(60, 13))!.sketch;
  const [c1, c2, ln] = sk.ents;
  sk = must(constrain(sk, "tan", [`e:${ln.id}`, `e:${c1.id}`])).sketch;
  sk = must(constrain(sk, "tan", [`e:${ln.id}`, `e:${c2.id}`])).sketch;
  sk = must(constrain(sk, "eq", [`e:${c1.id}`, `e:${c2.id}`])).sketch;
  const ix = indexOf(sk);
  const r1 = radiusOf(sk.ents[0] as any, ix), r2 = radiusOf(sk.ents[1] as any, ix);
  near(r1, r2);
  const L = sk.ents[2] as any;
  const a = ix.pt.get(L.a)!, b = ix.pt.get(L.b)!;
  for (const c of [sk.ents[0], sk.ents[1]] as any[]) {
    const p = ix.pt.get(c.c)!;
    near(Math.abs((b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)) / Math.hypot(b.x - a.x, b.y - a.y), r1, 1e-5);
  }
  sk = must(constrain(sk, "concentric", [`e:${c1.id}`, `e:${c2.id}`])).sketch;
  assert.equal((sk.ents[0] as any).c, (sk.ents[1] as any).c);
});

test("parallel, perpendicular, angle and midpoint", () => {
  let sk = addLine(emptySketch(), pk(0, 0), pk(30, 2))!.sketch;
  sk = addLine(sk, pk(0, 10), pk(28, 18))!.sketch;
  const [l1, l2] = sk.ents as any[];
  let a = must(constrain(sk, "par", [`e:${l1.id}`, `e:${l2.id}`])).sketch;
  let ix = indexOf(a);
  const d = (s: Sketch, l: any) => { const i = indexOf(s); return [i.pt.get(l.b)!.x - i.pt.get(l.a)!.x, i.pt.get(l.b)!.y - i.pt.get(l.a)!.y]; };
  let [u, v] = [d(a, l1), d(a, l2)];
  near(u[0] * v[1] - u[1] * v[0], 0, 1e-4);
  a = must(constrain(sk, "perp", [`e:${l1.id}`, `e:${l2.id}`])).sketch;
  [u, v] = [d(a, l1), d(a, l2)];
  near(u[0] * v[0] + u[1] * v[1], 0, 1e-4);
  const c = dimFor(sk, [`e:${l1.id}`, `e:${l2.id}`], [60, 20])!;
  assert.equal(c.kind, "ang");
  a = must(setDim(sk, { ...c, v: 30 })).sketch;
  near(measure(a, c), 30, 1e-4);
  ix = indexOf(sk);
  const m = addLine(sk, pk(50, 50), pk(60, 60))!.sketch;
  const l3 = m.ents[2] as any;
  const mm = must(constrain(m, "mid", [`p:${l3.a}`, `e:${l1.id}`])).sketch;
  const i2 = indexOf(mm);
  near(i2.pt.get(l3.a)!.x, (i2.pt.get(l1.a)!.x + i2.pt.get(l1.b)!.x) / 2);
});

test("tangent arc carries on from a line, and three point arcs keep their ends", () => {
  let sk = addLine(emptySketch(), pk(0, 0), pk(20, 0))!.sketch;
  const l = sk.ents[0] as any;
  sk = arcTangent(sk, l.b, pk(30, 10))!.sketch;
  let s = solve(sk);
  assert.equal(s.ok, true);
  const arc = s.sketch.ents[1] as SkArc;
  const ix = indexOf(s.sketch);
  near(ix.pt.get(arc.c)!.x, 20); near(ix.pt.get(arc.c)!.y, 10);
  assert.equal(profiles(s.sketch).length, 1, "line and arc make one open outline");
  // Drag the line's start: the arc stays tangent.
  s = solve(sk, { pts: { [l.a]: [0, -8] } });
  assert.equal(s.ok, true);
  const i2 = indexOf(s.sketch);
  const a = i2.pt.get(l.a)!, b = i2.pt.get(l.b)!, c = i2.pt.get(arc.c)!;
  near((c.x - b.x) * (b.x - a.x) + (c.y - b.y) * (b.y - a.y), 0, 1e-4);
  const t = arc3(emptySketch(), pk(0, 0), pk(10, 0), [5, 5])!.sketch;
  const pr = profiles(t)[0].outline.pts;
  assert.ok(pr.some((p) => Math.abs(p[0] - 5) < 0.2 && Math.abs(p[1] - 5) < 0.01), "passes through the middle click");
});

test("trim cuts a line back to what crosses it and a circle into an arc", () => {
  let sk = addLine(emptySketch(), pk(0, 0), pk(100, 0))!.sketch;
  sk = addLine(sk, pk(30, -10), pk(30, 10))!.sketch;
  sk = addLine(sk, pk(70, -10), pk(70, 10))!.sketch;
  const id = sk.ents[0].id;
  const mid = trim(sk, id, [50, 0])!;
  assert.equal(mid.ents.filter((e) => e.kind === "line").length, 4);
  assert.equal(solve(mid).ok, true);
  const end = trim(sk, id, [90, 0])!;
  const l = end.ents.find((e) => e.id === id) as any;
  near(indexOf(end).pt.get(l.b)!.x, 70);
  let c = circle(emptySketch(), pk(0, 0), pk(10, 0))!.sketch;
  c = addLine(c, pk(-20, 0), pk(20, 0))!.sketch;
  const cut = trim(c, c.ents[0].id, [0, 10])!;
  const arc = cut.ents.find((e) => e.kind === "arc") as SkArc;
  assert.ok(arc, "the circle became an arc");
  const pr = profiles(cut).find((p) => p.ents.includes(arc.id))!;
  assert.ok(pr.outline.pts.every((p) => p[1] < 1e-6), "the top half is gone");
  assert.equal(solve(cut).ok, true);
});

test("lines joined end to end become one closed outline; merging closes a gap", () => {
  let sk = emptySketch();
  let last: Pick = pk(0, 0);
  const first = last;
  for (const [x, y] of [[40, 0], [40, 30], [0, 31]]) {
    const m = addLine(sk, last, pk(x, y))!;
    if (last === first) (first as any).point = (m.sketch.ents[0] as any).a;
    sk = m.sketch;
    last = { p: [x, y], point: m.last, kind: "point" };
  }
  assert.equal(profiles(sk)[0].kind, "open");
  sk = addLine(sk, last, { p: [0, 0], point: first.point, kind: "point" })!.sketch;
  const pr = profiles(sk);
  assert.equal(pr.length, 1);
  assert.equal(pr[0].kind, "loop");
  assert.equal(solve(sk).dof, 8);
  const again = mergePoints(sk, (sk.ents[1] as any).b, (sk.ents[0] as any).a);
  assert.ok(again.ents.length < sk.ents.length || again.points.length < sk.points.length);
});

test("distance dims pick level / upright / aligned from where the label goes", () => {
  const sk = addLine(emptySketch(), pk(0, 0), pk(30, 40))!.sketch;
  const k = [`e:${sk.ents[0].id}`];
  assert.equal(dimFor(sk, k, [15, -10])!.kind, "dx");
  assert.equal(dimFor(sk, k, [-10, 20])!.kind, "dy");
  assert.equal(dimFor(sk, k, [20, 10])!.kind, "dist");
  near(dimFor(sk, k, [20, 10])!.v!, 50);
  const s = must(setDim(sk, { ...dimFor(sk, k, [15, -10])!, v: 60 })).sketch;
  const l = s.ents[0] as any, ix = indexOf(s);
  near(Math.abs(ix.pt.get(l.b)!.x - ix.pt.get(l.a)!.x), 60);
});

test("over-constraining with geometry is refused", () => {
  const sk = rect2(emptySketch(), pk(0, 0), pk(50, 30))!.sketch;
  const r = constrain(sk, "perp", [`e:${sk.ents[0].id}`, `e:${sk.ents[2].id}`]);
  assert.ok(r !== "more" && "error" in r);
  const r2 = constrain(sk, "par", [`e:${sk.ents[0].id}`, `e:${sk.ents[2].id}`]);
  assert.ok(r2 !== "more" && "error" in r2, "already parallel");
  const c: SkCon = { id: "x", kind: "h", e: [sk.ents[1].id] };
  assert.equal(tryAdd(sk, c).ok, false);
});

// ---- edits that must leave the rest of the part alone

test("rounded corners keep a square the size it was drawn", () => {
  let sk = solve(rect2(emptySketch(), pk(0, 0), pk(90, 80))!.sketch).sketch;
  const [l0, l1, l2, l3] = lines(sk);
  sk = must(constrain(sk, "eq", [`e:${l0.id}`, `e:${l1.id}`])).sketch;
  sk = dim(sk, [`e:${l0.id}`], [45, -20], 100);
  const [x, y, w, h] = box(sk);
  near(w, 100); near(h, 100);
  for (const corner of [l0.b, l2.a, l3.a, l0.a]) {
    sk = must(fillet(sk, corner, 5)).sketch;
    isBox(sk, [x, y, 100, 100]);
  }
  assert.equal(sk.ents.filter((e) => e.kind === "arc").length, 4);
  // The sides are still equal, and the size still rules both.
  const c = sk.cons.find((k) => k.kind === "dx" || k.kind === "dist")!;
  sk = must(setDim(sk, { ...c, v: 120 })).sketch;
  const [, , w2, h2] = box(sk);
  near(w2, 120); near(h2, 120);
  const ix = indexOf(sk);
  for (const e of sk.ents) if (e.kind === "arc") near(radiusOf(e, ix), 5);
});

test("rounding a hexagon's corners leaves its sides where they are", () => {
  let sk = solve(polygon(emptySketch(), pk(0, 0), [20, 0], 6, false)!.sketch).sketch;
  for (const corner of lines(sk).map((l) => l.a)) sk = must(fillet(sk, corner, 3)).sketch;
  for (const l of lines(sk)) {
    const [a, b] = [at(sk, l.a), at(sk, l.b)];
    near(Math.abs(a[0] * b[1] - a[1] * b[0]) / length(sk, l), 20 * Math.cos(Math.PI / 6)); // center to flat
  }
  const [, , , h] = box(sk);
  near(h, 40 * Math.cos(Math.PI / 6));
});

test("a side with something on its middle can be rounded and trimmed", () => {
  // A line stands on the middle of a 40 mm side.
  let sk = solve(rect2(emptySketch(), pk(0, 0), pk(40, 30))!.sketch).sketch;
  const side = lines(sk)[0];
  sk = solve(addLine(sk, { p: [20, 0], mid: side.id, kind: "mid" }, pk(20, -30))!.sketch).sketch;
  const foot = lines(sk)[4].a, tip = lines(sk)[4].b;
  const round = must(fillet(sk, side.b, 6)).sketch;
  near(at(round, foot)[0], 20); near(at(round, foot)[1], 0); near(at(round, tip)[0], 20);
  // The same side, cut back to a line across it: the standing line stays put, the corner is still a corner.
  const cutter = solve(addLine(sk, pk(30, -10), pk(30, 10))!.sketch).sketch;
  const cut = solve(trim(cutter, side.id, [35, 0])!);
  assert.equal(cut.ok, true);
  for (const p of cutter.points) if (cut.sketch.points.some((q) => q.id === p.id)) { near(at(cut.sketch, p.id)[0], p.x); near(at(cut.sketch, p.id)[1], p.y); }
  near(at(cut.sketch, foot)[0], 20);
  // On a loose line the far end goes away with the piece, and the foot stays on what is left.
  let loose = addLine(emptySketch(), pk(0, 0), pk(40, 0))!.sketch;
  const base = lines(loose)[0].id;
  loose = addLine(loose, { p: [20, 0], mid: base, kind: "mid" }, pk(20, 30))!.sketch;
  loose = solve(addLine(loose, pk(30, -10), pk(30, 10))!.sketch).sketch;
  loose = solve(trim(loose, base, [35, 0])!).sketch;
  const stand = lines(loose).find((l) => Math.abs(length(loose, l) - 30) < 1e-6 && l.id !== base)!;
  near(at(loose, stand.a)[0], 20); near(at(loose, stand.b)[0], 20);
  const up = solve(loose, { pts: { [lines(loose).find((l) => l.id === base)!.a]: [0, 5] } }).sketch;
  const [p, q, m] = [at(up, lines(up).find((l) => l.id === base)!.a), at(up, lines(up).find((l) => l.id === base)!.b), at(up, stand.a)];
  near((q[0] - p[0]) * (m[1] - p[1]) - (q[1] - p[1]) * (m[0] - p[0]), 0, 1e-4);
});

test("all four corners of a center rectangle can be rounded, and it stays centered", () => {
  let sk = solve(rectC(emptySketch(), pk(50, 40), pk(80, 60))!.sketch).sketch;
  for (const corner of lines(sk).map((l) => l.a)) sk = must(fillet(sk, corner, 4)).sketch;
  isBox(sk, [20, 20, 60, 40]);
  const flat = lines(sk).find((l) => Math.abs(at(sk, l.a)[1] - 20) < 1e-6)!;
  const s = solve(sk, { pts: { [flat.a]: [at(sk, flat.a)[0], 15], [flat.b]: [at(sk, flat.b)[0], 15] } });
  assert.equal(s.ok, true);
  const [x, y, w, h] = box(s.sketch);
  const middle = at(s.sketch, (sk.ents.find((e) => e.kind === "point") as any).p);
  near(y, 15, 1e-3); near(x + w / 2, middle[0]); near(y + h / 2, middle[1]);
});

test("trimming one of several equal sides moves nothing, and the others stay equal", () => {
  let sk = solve(polygon(emptySketch(), pk(0, 0), [20, 0], 6, false)!.sketch).sketch;
  sk = solve(addLine(sk, pk(0, 0), pk(0, 40))!.sketch).sketch;
  // Every side in turn is the one that gets cut: the first one is what the others are compared with.
  const top = lines(sk).find((l) => Math.abs(at(sk, l.a)[1] - at(sk, l.b)[1]) < 1e-6 && at(sk, l.a)[1] > 10)!;
  const before = new Map(sk.points.map((p) => [p.id, [p.x, p.y]]));
  const s = solve(trim(sk, top.id, [5, at(sk, top.a)[1]])!);
  assert.equal(s.ok, true);
  for (const p of s.sketch.points) { const w = before.get(p.id); if (w) { near(p.x, w[0]); near(p.y, w[1]); } }
  // Three loose lines, all equal to the first. That one is cut short, the other two stay a pair.
  let t = emptySketch();
  for (const y of [0, 20, 40]) t = addLine(t, pk(0, y), pk(40, y))!.sketch;
  const [a, b, c] = lines(t);
  t = { ...t, cons: [{ id: "q1", kind: "eq", e: [a.id, b.id] }, { id: "q2", kind: "eq", e: [a.id, c.id] }] };
  t = addLine(t, pk(30, -10), pk(30, 10))!.sketch;
  t = solve(trim(t, a.id, [35, 0])!).sketch;
  near(length(t, lines(t).find((l) => l.id === a.id)!), 30);
  near(length(t, lines(t).find((l) => l.id === b.id)!), 40);
  t = dim(t, [`e:${b.id}`], [20, 21], 55);
  near(length(t, lines(t).find((l) => l.id === c.id)!), 55);
  near(length(t, lines(t).find((l) => l.id === a.id)!), 30);
});

test("deleting the line others are equal to leaves them equal, unless equal itself is deleted", () => {
  let t = emptySketch();
  for (const y of [0, 20, 40]) t = addLine(t, pk(0, y), pk(40, y))!.sketch;
  const [a, b, c] = lines(t);
  t = { ...t, cons: [{ id: "q1", kind: "eq", e: [a.id, b.id] }, { id: "q2", kind: "eq", e: [a.id, c.id] }] };
  const gone = dim(remove(t, new Set([a.id])), [`e:${b.id}`], [20, 21], 55);
  near(length(gone, lines(gone).find((l) => l.id === c.id)!), 55);
  const free = dim(remove(t, new Set([a.id, "q2"])), [`e:${b.id}`], [20, 21], 55);
  near(length(free, lines(free).find((l) => l.id === c.id)!), 40);
  let r = emptySketch();
  for (const x of [0, 40, 80]) r = circle(r, pk(x, 0), pk(x + 10, 0))!.sketch;
  const [o, p, q] = r.ents;
  r = remove({ ...r, cons: [{ id: "q1", kind: "eq", e: [o.id, p.id] }, { id: "q2", kind: "eq", e: [o.id, q.id] }] }, new Set([o.id]));
  r = dim(r, [`e:${p.id}`], [40, 5], 7);
  near(radiusOf(r.ents.find((e) => e.id === q.id) as any, indexOf(r)), 7);
});

test("an arc is trimmed at the end that was clicked", () => {
  // A half circle from (10,0) over the top to (-10,0), crossed near both ends.
  let sk = arc3(emptySketch(), pk(10, 0), pk(-10, 0), [0, 10])!.sketch;
  const arc = sk.ents[0].id;
  sk = addLine(sk, pk(8, 0), pk(8, 20))!.sketch;
  sk = addLine(sk, pk(-8, 0), pk(-8, 20))!.sketch;
  const ends = (t: Sketch) => { const e = t.ents.find((x) => x.id === arc) as SkArc; return [at(t, e.a), at(t, e.b)]; };
  // The click is a hair outside the arc's own end, as it is when the pointer is just past it.
  let [a, b] = ends(trim(sk, arc, [10, -0.5])!);
  near(a[0], 8); near(b[0], -10);
  [a, b] = ends(trim(sk, arc, [-10, -0.5])!);
  near(a[0], 10); near(b[0], -8);
});

test("a curve that lost its points is gone, and one with two left is open", () => {
  const made = addSpline(emptySketch(), [pk(0, 0), pk(10, 10), pk(20, 0), pk(10, -10)], true)!.sketch;
  const ids = (made.ents[0] as any).pts as string[];
  assert.equal(remove(made, new Set(ids)).ents.length, 0);
  assert.equal(remove(made, new Set(ids.slice(1))).ents.length, 0);
  const two = remove(made, new Set(ids.slice(2)));
  assert.equal(two.ents.length, 1);
  assert.equal(profiles(two)[0].kind, "open");
  assert.equal(profiles(remove(made, new Set(ids.slice(3))))[0].kind, "loop");
});
