import test from "node:test";
import assert from "node:assert/strict";
import { bitAt, bitFrom, bitText, dialFor, firstBit, midChanges } from "../src/bits.ts";
import type { Analysis } from "../src/api/types.ts";

const bit = (line: number, tool: number | null, name: string | null, m6 = true) => ({ line, tool, name, rpm: 18000, m6, seg: 0 });
const job = (...bits: ReturnType<typeof bit>[]) => ({ bits }) as unknown as Analysis;
const two = job(bit(3, 201, "1/4 flat"), bit(12, 102, "1/8 flat"), bit(40, 301, "V-bit"));

test("a start from the middle names the bit that is in use there", () => {
  assert.equal(bitFrom(two, 8).bit?.tool, 201);
  assert.equal(bitFrom(two, 13).bit?.tool, 102);
  assert.equal(bitFrom(two, 500).bit?.tool, 301);
  // before the first bit is named it is still that one
  assert.equal(bitFrom(two, 2).bit?.tool, 201);
  assert.deepEqual(bitFrom(job(), 5), { bit: null, stops: false });
  assert.deepEqual(bitFrom(null, 5), { bit: null, stops: false });
});

test("only a start exactly at a bit change leaves the question to the job", () => {
  assert.equal(bitFrom(two, 12).stops, true);
  assert.equal(bitFrom(two, 11).stops, false);
  assert.equal(bitFrom(two, 13).stops, false);
  // a change at the top is the bit the job starts with: it doesn't stop there once a bit was confirmed
  assert.equal(bitFrom(two, 3).stops, false);
  // a file that names a bit without M6 never stops
  assert.equal(bitFrom(job(bit(1, 201, "a", false), bit(9, 102, "b", false)), 9).stops, false);
});

test("bit changes on the way, and the one a job waits for", () => {
  assert.equal(firstBit(two)?.tool, 201);
  assert.equal(midChanges(two), 2);
  assert.equal(bitAt(two, 12)?.tool, 102);
  assert.equal(bitAt(two, 39)?.tool, 102);
  assert.equal(bitAt(two, null)?.tool, 201);
});

test("a bit in words has its number once", () => {
  assert.equal(bitText({ tool: 201, name: "#201 1/4 in flat" }), "#201 1/4 in flat");
  assert.equal(bitText({ tool: 201, name: "1/4 in flat" }), "T201 · 1/4 in flat");
  assert.equal(bitText({ tool: 20, name: "#201 1/4 in flat" }), "T20 · #201 1/4 in flat");
  assert.equal(bitText({ tool: null, name: null }), null);
});

test("router dial: the nearest half step, and a speed the router can't do says so", () => {
  assert.deepEqual(dialFor(18000, "carbide"), { dial: 3, short: false });
  assert.deepEqual(dialFor(17000, "carbide"), { dial: 3, short: false });
  assert.deepEqual(dialFor(17000, "makita"), { dial: 3, short: false });
  assert.deepEqual(dialFor(6000, "carbide"), { dial: 1, short: true });
  assert.deepEqual(dialFor(40000, "makita"), { dial: 6, short: true });
  assert.equal(dialFor(18000, "none"), null);
});
