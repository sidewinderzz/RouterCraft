// Run with: npm test
// What a CAM toolpath is cut with: the bit from the library, its feeds for the material, and
// the order of the toolpaths. gantry-core has the same rules (agent/tools.rs `resolved`,
// jobtools.rs `library_bit`) and gantry-cam cuts by them.
import assert from "node:assert/strict";
import { test } from "node:test";
import { bitChanges, feedsFor, freesTooEarly, goodOrder, libBit, resolveOp, sameBit, stepOf } from "../src/cam/feeds.ts";
import { fileStem, stemOf } from "../src/cam/names.ts";
import type { C2dTool, CamJob, CamOp } from "../src/cam/model";
import type { LibTool } from "../src/components/JobExtras";

const bit = (x: Partial<LibTool>): LibTool => ({ id: String(x.number ?? x.name), number: 0, name: "", kind: "flat", diameter_mm: 6.35, flutes: 2, rpm: 18000, feed_mm_min: 1900, plunge_mm_min: 500, doc_mm: 1.5, ...x }) as LibTool;
const LIB = [
  bit({ number: 301, name: "90", kind: "v", diameter_mm: 12.7, angle_deg: 90, feed_mm_min: 1000, plunge_mm_min: 300, doc_mm: 2.5 }),
  bit({ number: 201, name: "Flat", flute_mm: 19, feeds: { Aluminum: { feed_mm_min: 500, plunge_mm_min: 100, rpm: 12000, doc_mm: 0.3 } } } as Partial<LibTool>),
  bit({ name: "Mine", diameter_mm: 3 }),
  bit({ name: "Other", diameter_mm: 3 }),
];
const T = (number: number, name = "", diameter = 6.35, type = 0, angle = 0): C2dTool => ({ number, name, diameter, type, angle });
const FLAT = T(201, "Flat"), V90 = T(301, "90", 12.7, 2, 45);
let n = 0;
const op = (type: string, tool: C2dTool, x: Partial<CamOp> = {}): CamOp => ({ id: `o${++n}`, type, name: `${type} ${n}`, enabled: true, shapes: [], tool, speeds: { feedrate: 1, plungerate: 1, rpm: 1 }, ...x });
const job = (material = "", ops: CamOp[] = []): CamJob => ({ name: "", source: "gantry", stock: { width: 100, height: 100, thickness: 19 }, material, retract: 6, shapes: [], ops, notes: [] });

test("a bit is found by what it is, not by its number alone", () => {
  assert.equal(libBit({ tool: FLAT }, LIB)?.name, "Flat");
  assert.equal(libBit({ tool: T(201, "Flat", 3.175) }, LIB), undefined, "another shop's T201");
  assert.equal(libBit({ tool: T(301, "120", 12.7, 2, 60) }, LIB), undefined, "another angle");
  assert.equal(libBit({ tool: T(0, "Mine", 3) }, LIB)?.name, "Mine");
  assert.equal(libBit({ tool: T(0, "Other", 3) }, LIB)?.name, "Other");
  assert.equal(libBit({ tool: undefined }, LIB), undefined);
});

test("feeds come from the material where the bit has some", () => {
  const f = feedsFor(LIB[1], "Aluminum");
  assert.deepEqual([f.feed_mm_min, f.doc_mm, f.fromMaterial], [500, 0.3, true]);
  assert.equal(feedsFor(LIB[1], "MDF").fromMaterial, false);
  assert.equal(feedsFor(LIB[1], "MDF").feed_mm_min, 1900);
});

// Same cases as `resolved_knows_the_clearing_bit_and_a_cutouts_own_depth_per_pass`.
test("a V-carve's clearing bit follows the material too", () => {
  const o = op("vcarve", V90, { speeds_lib: true, end_depth: 3, pocket_enabled: true, tool_pocket: FLAT, stepdown_pocket: 1.1, stepdown_pocket_lib: true });
  const r = resolveOp(o, job("Aluminum"), LIB);
  assert.equal(r.speeds.feedrate, 1000);
  assert.deepEqual(r.speeds_pocket, { feedrate: 500, plungerate: 100, rpm: 12000 });
  assert.equal(r.stepdown_pocket, 0.3);
  assert.equal(resolveOp({ ...o, stepdown_pocket_lib: false }, job("Aluminum"), LIB).stepdown_pocket, 1.1);
  assert.equal(resolveOp({ ...o, pocket_enabled: false }, job("Aluminum"), LIB).speeds_pocket, undefined);
});

test("a cutout's depth per pass has another name", () => {
  const r = resolveOp(op("cutout_toolpath", FLAT, { speeds_lib: true, stepdown: 9, depth_per_pass: 9 }), job("Aluminum"), LIB);
  assert.deepEqual([r.stepdown, r.depth_per_pass], [0.3, 0.3]);
  assert.equal(resolveOp(op("contour", FLAT, { speeds_lib: true }), job(), LIB).depth_per_pass, undefined);
});

test("the depth per pass that is shown is the one it cuts with", () => {
  assert.equal(stepOf(op("pocket", FLAT, { stepdown: 1 })), 1);
  // None set: gantry-cam takes a quarter of the bit, and warns.
  assert.equal(stepOf(op("pocket", FLAT)), 6.35 / 4);
  assert.equal(stepOf(op("pocket", T(1, "", 25.4), { stepdown: 0 })), 2);
  assert.equal(stepOf(op("drill", FLAT)), 0, "in one go");
  assert.equal(stepOf(op("vcarve", V90)), 0);
  assert.equal(resolveOp(op("pocket", FLAT), job(), LIB).stepdown, undefined, "not written into the job, or the warning would be gone");
});

test("bit changes are counted like the G-code has them", () => {
  assert.ok(sameBit(FLAT, { ...FLAT, name: "201 flat" }));
  assert.ok(!sameBit(T(0, "Mine", 3), T(0, "Other", 3)), "two bits without a number");
  assert.ok(!sameBit(V90, { ...V90, angle: 60 }));
  const v = op("vcarve", V90, { end_depth: 3, pocket_enabled: true, tool_pocket: FLAT });
  assert.equal(bitChanges([op("pocket", FLAT), v]), 1, "the clearing goes on with the bit that is in");
  assert.equal(bitChanges([op("pocket", FLAT), { ...v, pocket_first: false }]), 2);
  assert.equal(bitChanges([op("pocket", FLAT), op("drill", V90, { enabled: false }), op("pocket", FLAT)]), 0);
});

const names = (ops: CamOp[]) => ops.map((o) => o.name).join(" ");
const named = (name: string, type: string, tool: C2dTool, x: Partial<CamOp> = {}) => op(type, tool, { name, ...x });
const free = (tool = FLAT) => named("free", "contour", tool, { ofset_dir: -1, through: true });

test("Fix order: surfacing first, parts cut free last, no needless bit change", () => {
  const ops = [free(), named("v", "vcarve", V90), named("p", "pocket", FLAT, { end_depth: 3 }), named("face", "surface", T(202, "", 25.4)), named("off", "drill", FLAT, { enabled: false })];
  assert.ok(freesTooEarly(ops, 19));
  const good = goodOrder(ops, 19);
  assert.equal(names(good), "face v p free off");
  assert.equal(bitChanges(good), 2);
  assert.ok(!freesTooEarly(good, 19));
  assert.equal(names(goodOrder(good, 19)), names(good), "and it stays that way");
});

test("Fix order: a cut that starts lower stays after what made room for it", () => {
  const rough = named("rough", "pocket", FLAT, { end_depth: 6 });
  const fine = named("fine", "pocket", T(102, "", 3.175), { start_depth: 6, end_depth: 9 });
  const other = named("other", "pocket", T(102, "", 3.175), { end_depth: 2 });
  assert.equal(names(goodOrder([rough, fine, other], 19)), "rough fine other");
  // Not even when its bit is the one in the spindle already.
  assert.equal(names(goodOrder([other, rough, fine], 19)), "other rough fine");
});

test("names keep what isn't a file ending", () => {
  assert.equal(stemOf("plate.dxf"), "plate");
  assert.equal(stemOf("Slot 1.5 in"), "Slot 1.5 in");
  assert.equal(fileStem("a/b: c.svg"), "a_b_ c");
  assert.equal(fileStem("  "), "Job");
});
