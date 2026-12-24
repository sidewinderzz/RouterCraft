// Run with: npm test
// Shapes drawn in the sketch, moved on the CAM page: they keep their size, what hangs on them goes
// along, and what the sketch holds in place stays where it is.
import assert from "node:assert/strict";
import { test } from "node:test";
import type { CamJob, CamShape } from "../src/cam/model";
import { emptySketch, ORIGIN, solve, type Sketch, type SkLine } from "../src/cam/sketch/core.ts";
import { addLine, circle, constrain, dimFor, fillet, freePick, polygon, rect2, rectC, setDim, slot, type Pick } from "../src/cam/sketch/tools.ts";
import { follow, getSketch, reconcile, withSketch } from "../src/cam/sketch/sync.ts";

const near = (a: number, b: number, tol = 1e-6) => assert.ok(Math.abs(a - b) < tol, `${a} is not ${b}`);
const pk = (x: number, y: number): Pick => freePick([x, y]);
const zero: Pick = { p: [0, 0], point: ORIGIN, kind: "point" };
const must = <T extends object>(r: T | { error: string } | "more" | null): T => {
  if (!r || r === "more" || "error" in r) throw new Error(`failed: ${JSON.stringify(r)}`);
  return r as T;
};
const dim = (sk: Sketch, keys: string[], at: [number, number], v: number): Sketch => must(setDim(sk, { ...dimFor(sk, keys, at)!, v })).sketch;
const jobOf = (sk: Sketch): CamJob => withSketch({ name: "t", source: "gantry", stock: { width: 300, height: 300, thickness: 10 }, material: "", retract: 6, shapes: [], ops: [], notes: [] }, solve(sk).sketch);
const box = (s: CamShape): number[] => {
  const xs = s.polys[0].pts.map((p) => p[0]), ys = s.polys[0].pts.map((p) => p[1]);
  return [Math.min(...xs), Math.min(...ys), Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys)];
};
const isBox = (s: CamShape, want: number[]) => box(s).forEach((v, i) => near(v, want[i]));
/** A circle's middle and radius (it is drawn with flats, so its box is a hair small). */
const isRound = (s: CamShape, want: number[]) => {
  const pts = s.polys[0].pts, c = [0, 1].map((k) => pts.reduce((sum, p) => sum + p[k], 0) / pts.length);
  [...c, Math.hypot(pts[0][0] - c[0], pts[0][1] - c[1])].forEach((v, i) => near(v, want[i], 1e-5));
};
const moveAny = (s: CamShape, dx: number, dy: number): CamShape => {
  const by = ([x, y]: number[]): [number, number] => [x + dx, y + dy];
  return { ...s, polys: s.polys.map((q) => ({ ...q, pts: q.pts.map(by) })), tabs: s.tabs.map(by) };
};
/** Picks shapes by name and moves them, the way the page does it. */
const moved = (j: CamJob, names: string[], dx: number, dy: number): CamJob => ({ ...j, shapes: j.shapes.map((s) => (names.includes(s.name) ? moveAny(s, dx, dy) : s)) });
const move = (j: CamJob, names: string[], dx: number, dy: number): CamJob => reconcile(j, moved(j, names, dx, dy));
const get = (j: CamJob, name: string): CamShape => j.shapes.find((s) => s.name === name)!;
const lines = (sk: Sketch) => sk.ents.filter((e): e is SkLine => e.kind === "line" && !e.con);

test("a rectangle drawn from the zero point keeps its size when it is moved", () => {
  let j = move(jobOf(rect2(emptySketch(), zero, pk(50, 40))!.sketch), ["Profile 1"], 10, 7);
  isBox(get(j, "Profile 1"), [10, 7, 50, 40]);
  // And again, also back to where it was, and onto the other side.
  j = move(j, ["Profile 1"], -10, -7);
  isBox(get(j, "Profile 1"), [0, 0, 50, 40]);
  isBox(get(move(j, ["Profile 1"], -200, 3), "Profile 1"), [-200, 3, 50, 40]);
});

test("its dimensions go with it", () => {
  let sk = solve(rect2(emptySketch(), zero, pk(50, 40))!.sketch).sketch;
  const [bottom, right] = lines(sk);
  sk = dim(sk, [`e:${bottom.id}`], [25, -10], 60);
  sk = dim(sk, [`e:${right.id}`], [90, 20], 45);
  const j = move(jobOf(sk), ["Profile 1"], 10, 10);
  isBox(get(j, "Profile 1"), [10, 10, 60, 45]);
  const s = getSketch(j);
  assert.equal(solve(s).dof, 2, "only free to slide");
  const wide = withSketch(j, must(setDim(s, { ...s.cons.find((c) => c.v === 60)!, v: 80 })).sketch);
  const [, , w, h] = box(get(wide, "Profile 1"));
  near(w, 80); near(h, 45);
});

test("shapes drawn around the zero point come off it whole", () => {
  const cases: [string, Sketch, number[]][] = [
    ["center rectangle", rectC(emptySketch(), zero, pk(30, 20))!.sketch, [-30, -20, 60, 40]],
    ["hexagon", polygon(emptySketch(), zero, [20, 0], 6, false)!.sketch, [-20, -20 * Math.cos(Math.PI / 6), 40, 40 * Math.cos(Math.PI / 6)]],
    ["slot from its middle", slot(emptySketch(), "slotc", zero, pk(20, 0), [0, 5])!.sketch, [-25, -5, 50, 10]],
    ["slot from one end", slot(emptySketch(), "slot", zero, pk(40, 0), [10, 6])!.sketch, [-6, -6, 52, 12]],
    ["circle", circle(emptySketch(), zero, pk(10, 0))!.sketch, [-10, -10, 20, 20]],
    ["circle with zero on its rim", circle(emptySketch(), pk(10, 0), zero)!.sketch, [0, -10, 20, 20]],
  ];
  for (const [what, sk, [x, y, w, h]] of cases) {
    const j = jobOf(sk);
    assert.equal(j.shapes.length, 1, what);
    const m = move(j, [j.shapes[0].name], 60, -35.5);
    assert.equal(m.shapes.length, 1, what);
    box(m.shapes[0]).forEach((v, i) => near(v, [x + 60, y - 35.5, w, h][i], 0.02)); // round ones are drawn with flats
    assert.equal(solve(getSketch(m)).ok, true, what);
  }
  // Rounded at the zero corner: the sharp corner was held there.
  const sk = solve(rect2(emptySketch(), zero, pk(50, 40))!.sketch).sketch;
  isBox(get(move(jobOf(must(fillet(sk, ORIGIN, 6)).sketch), ["Profile 1"], 5, 5), "Profile 1"), [5, 5, 50, 40]);
});

/** A 100 x 60 plate from zero with a hole placed from the zero point (30, 20). */
const plate = (at: Pick = zero): Sketch => {
  let sk = solve(rect2(emptySketch(), at, pk(at.p[0] + 100, at.p[1] + 60))!.sketch).sketch;
  sk = circle(sk, pk(31, 21), pk(36, 21))!.sketch;
  const c = (sk.ents[4] as any).c as string;
  sk = dim(sk, [`p:${ORIGIN}`, `p:${c}`], [15, 80], 30);
  return dim(sk, [`p:${ORIGIN}`, `p:${c}`], [120, 10], 20);
};

test("a hole placed from zero: moved with its plate it keeps its place in it, alone it is held", () => {
  const j = jobOf(plate());
  const both = move(j, ["Profile 1", "Circle 1"], 12, 8);
  isBox(get(both, "Profile 1"), [12, 8, 100, 60]);
  isRound(get(both, "Circle 1"), [42, 28, 5]);
  // Both dimensions are still there, and now measure from the plate's corner.
  const s = getSketch(both);
  assert.equal(s.cons.filter((c) => c.kind === "dx" || c.kind === "dy").length, 2);
  assert.ok(s.cons.every((c) => !c.p?.includes(ORIGIN)));
  isRound(get(move(both, ["Profile 1"], 1, 1), "Circle 1"), [43, 29, 5]);
  // The plate alone: the hole is placed from the zero point and stays there.
  const alone = move(j, ["Profile 1"], 12, 8);
  isBox(get(alone, "Profile 1"), [12, 8, 100, 60]);
  isRound(get(alone, "Circle 1"), [30, 20, 5]);
  // The hole alone: nothing moves, and the page can say why.
  const r = follow(j, moved(j, ["Circle 1"], 5, 0));
  assert.equal(r.job, j);
  assert.match(r.held!, /^Circle 1 is held in place/);
  assert.equal(follow(j, moved(j, ["Profile 1"], 5, 0)).held, undefined);
});

test("a shape held in one direction goes as far as the sketch lets it", () => {
  let sk = circle(emptySketch(), pk(30, 20), pk(35, 20))!.sketch;
  sk = dim(sk, [`p:${ORIGIN}`, `p:${(sk.ents[0] as any).c}`], [15, 80], 30); // 30 to the side of zero
  let j = jobOf(sk);
  j = { ...j, shapes: j.shapes.map((s) => ({ ...s, tabs: [s.polys[0].pts[0]] })) };
  const m = get(move(j, ["Circle 1"], 12, 8), "Circle 1");
  isRound(m, [30, 28, 5]);
  near(m.tabs[0][0], m.polys[0].pts[0][0]); near(m.tabs[0][1], m.polys[0].pts[0][1]);
  assert.match(follow(j, moved(j, ["Circle 1"], 12, 0)).held!, /^Circle 1 is held/);
  // The same with something hanging on it: a plate, not at zero, and its hole.
  sk = solve(rect2(emptySketch(), pk(10, 10), pk(110, 70))!.sketch).sketch;
  const [, , , left] = lines(sk);
  sk = dim(sk, [`p:${ORIGIN}`, `p:${left.a}`], [5, 90], 10);
  sk = circle(sk, pk(40, 10), pk(45, 10))!.sketch;
  const c = (sk.ents[4] as any).c as string;
  sk = dim(sk, [`e:${left.id}`, `p:${c}`], [25, 60], 30);
  sk = must(constrain(sk, "h", [`p:${c}`, `p:${lines(sk)[0].a}`])).sketch;
  const p = move(jobOf(sk), ["Profile 1"], 9, 6);
  isBox(get(p, "Profile 1"), [10, 16, 100, 60]);
  isRound(get(p, "Circle 1"), [40, 16, 5]);
});

test("what is placed on a moved shape goes along in one piece, with its tabs", () => {
  // A plate away from zero, 100 x 60 without a size typed in, and a hole 30 and 20 from its sides.
  let sk = solve(rect2(emptySketch(), pk(10, 10), pk(110, 70))!.sketch).sketch;
  const [bottom, , , left] = lines(sk);
  sk = circle(sk, pk(40, 30), pk(45, 30))!.sketch;
  const c = (sk.ents[4] as any).c as string;
  sk = dim(sk, [`e:${left.id}`, `p:${c}`], [25, 60], 30);
  sk = dim(sk, [`e:${bottom.id}`, `p:${c}`], [70, 20], 20);
  let j = jobOf(sk);
  j = { ...j, shapes: j.shapes.map((s) => ({ ...s, tabs: [s.polys[0].pts[0]] })) };
  isRound(get(j, "Circle 1"), [40, 30, 5]);
  for (const name of ["Profile 1", "Circle 1"]) {
    const m = move(j, [name], 7, -4);
    isBox(get(m, "Profile 1"), [17, 6, 100, 60]);
    isRound(get(m, "Circle 1"), [47, 26, 5]);
    for (const s of m.shapes) { near(s.tabs[0][0], s.polys[0].pts[0][0]); near(s.tabs[0][1], s.polys[0].pts[0][1]); }
  }
});

test("shapes tied in one direction only follow in that one", () => {
  // Two holes kept level with each other.
  let sk = circle(emptySketch(), pk(20, 20), pk(25, 20))!.sketch;
  sk = circle(sk, pk(60, 20), pk(65, 20))!.sketch;
  sk = must(constrain(sk, "h", sk.ents.map((e) => `p:${(e as any).c}`))).sketch;
  const j = jobOf(sk);
  let m = move(j, ["Circle 1"], -8, 0);
  isRound(get(m, "Circle 1"), [12, 20, 5]);
  isRound(get(m, "Circle 2"), [60, 20, 5]);
  m = move(j, ["Circle 1"], 0, 9);
  isRound(get(m, "Circle 2"), [60, 29, 5]);
  // Equal sizes tie no places.
  const eq = jobOf(must(constrain(sk, "eq", sk.ents.map((e) => `e:${e.id}`))).sketch);
  isRound(get(move(eq, ["Circle 2"], 5, 0), "Circle 1"), [20, 20, 5]);
});

test("a point that is fixed holds its shape, and a dimension to a held shape does too", () => {
  let sk = solve(rect2(emptySketch(), pk(10, 10), pk(60, 50))!.sketch).sketch;
  sk = must(constrain(sk, "fix", [`p:${lines(sk)[0].a}`])).sketch;
  sk = circle(sk, pk(100, 10), pk(105, 10))!.sketch;
  sk = dim(sk, [`p:${lines(sk)[0].b}`, `p:${(sk.ents[4] as any).c}`], [80, -5], 40);
  const j = jobOf(sk);
  for (const names of [["Profile 1"], ["Circle 1"], ["Profile 1", "Circle 1"]]) {
    const r = follow(j, moved(j, names, 3, 0));
    assert.equal(r.job, j);
    assert.ok(names.every((n) => r.held!.split(" held in place")[0].includes(n)), r.held);
  }
  // Up and down there is no dimension on the hole.
  isRound(get(move(j, ["Circle 1"], 0, 30), "Circle 1"), [100, 40, 5]);
});

test("lines that meet in a point move together, not stretched", () => {
  let sk = emptySketch();
  const hub: Pick = pk(50, 50);
  for (const to of [[90, 50], [50, 90], [20, 20]] as const) {
    const m = addLine(sk, hub, pk(...to))!;
    if (!hub.point) hub.point = (m.sketch.ents[0] as SkLine).a;
    sk = m.sketch;
  }
  const j = jobOf(sk);
  assert.equal(j.shapes.length, 3);
  const m = move(j, ["Line 1"], 5, 2);
  j.shapes.forEach((s, i) => { const [x, y, w, h] = box(s); isBox(m.shapes[i], [x + 5, y + 2, w, h]); });
});
