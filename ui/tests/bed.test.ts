// The bed in the 3D view and the "runs past the travel" warning.
import test from "node:test";
import assert from "node:assert/strict";
import { bedInWork, overrun, reachInWork, sameSize, sizeOf, type Range, stillThere } from "../src/bed.ts";

const v = (x: number, y: number, z: number) => ({ x, y, z });
/** Homes at the back right: 1232 x 1232 x 150, counting down from 0. */
const NEG: Range = [[-1232, 0], [-1232, 0], [-150, 0]];
/** Homes at the front left with a controller that counts up from there; Z still from the top. */
const POS: Range = [[0, 600], [0, 400], [-80, 0]];

test("the size comes from the controller's travel", () => {
  assert.deepEqual(sizeOf(NEG), { width: 1232, depth: 1232, height: 150 });
  assert.deepEqual(sizeOf(POS), { width: 600, depth: 400, height: 80 });
  assert.equal(sizeOf(null), null);
  assert.equal(sizeOf([[0, 0], [-100, 0], [-50, 0]]), null, "an axis without travel says nothing");
  assert.deepEqual(sizeOf([[-5e9, 0], [-100, 0], [-50, 0]]), { width: 10000, depth: 100, height: 50 });
  assert.ok(sameSize({ width: 1, depth: 2, height: 3 }, { width: 1.001, depth: 2, height: 3 }));
});

test("the bed is drawn where the machine can go", () => {
  const wco = v(-900, -1000, -60);
  const bed = bedInWork(sizeOf(NEG)!, NEG, wco, false);
  assert.deepEqual(bed, { min: v(-332, -232, -90), max: v(900, 1000, 60) });
  assert.deepEqual(reachInWork(NEG, wco, false), bed);
  assert.deepEqual(bedInWork(sizeOf(POS)!, POS, v(50, 40, -30), false), { min: v(-50, -40, -50), max: v(550, 360, 30) });
});

test("a size typed by hand keeps the side the controller counts to", () => {
  const typed = { width: 300, depth: 180, height: 45 };
  assert.deepEqual(bedInWork(typed, NEG, v(0, 0, 0), false), { min: v(-300, -180, -45), max: v(0, 0, 0) });
  assert.deepEqual(bedInWork(typed, POS, v(0, 0, 0), false), { min: v(0, 0, -45), max: v(300, 180, 0) });
  assert.deepEqual(bedInWork(typed, null, v(0, 0, 0), false), { min: v(-300, -180, -45), max: v(0, 0, 0) });
});

test("nobody knows where the bed is: no warning, and zero is drawn at its front left corner", () => {
  const size = { width: 300, depth: 180, height: 45 };
  const corner = { min: v(0, 0, -45), max: v(300, 180, 0) };
  assert.deepEqual(bedInWork(size, null, null, false), corner);
  assert.deepEqual(bedInWork(size, NEG, v(-20, 30, -5), true), corner);
  assert.equal(reachInWork(NEG, null, false), null);
  assert.equal(reachInWork(null, v(0, 0, 0), false), null);
  assert.equal(reachInWork(NEG, v(-20, 30, -5), true), null);
});

test("a wild size doesn't make a wild bed", () => {
  const bed = bedInWork({ width: 1e12, depth: -5, height: 0 }, null, null, false);
  assert.deepEqual(bed, { min: v(0, 0, -1), max: v(10000, 1, 0) });
});

test("a job past the travel is named end by end", () => {
  const reach = reachInWork(NEG, v(-900, -1000, -60), false)!;
  assert.deepEqual(overrun({ min: [0, 0, -10], max: [900, 1000, 5] }, reach), []);
  const over = overrun({ min: [-340, 0, -95], max: [901, 1000, 61] }, reach);
  assert.deepEqual(over.map((o) => [o.end, +o.mm.toFixed(3)]), [["X−", 8], ["X+", 1], ["Z−", 5], ["Z+", 1]]);
});

test("a spot on the table is only known as long as the machine's position is", () => {
  const homed = { place: null, no_home: false }, awake = { place: "7-0", no_home: true }, restarted = { place: "7-1", no_home: true };
  assert.ok(stillThere({}, homed));
  assert.ok(stillThere({}, { place: "7-0", no_home: false }), "homing brings it back");
  assert.ok(!stillThere({}, awake), "marked when the machine still homed");
  assert.ok(stillThere({ place: "7-0" }, awake));
  assert.ok(!stillThere({ place: "7-0" }, restarted));
  assert.ok(!stillThere({ place: "7-0" }, homed), "marked before homing");
  assert.ok(stillThere({ place: "7-0" }, null), "not connected: nothing to say");
});
