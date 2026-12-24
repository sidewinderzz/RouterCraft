import assert from "node:assert/strict";
import test from "node:test";
import { MACHINES, pickMachine } from "../src/machines.ts";
import { DEFAULT_PREFS, merge, type Prefs } from "../src/settings.ts";

const apply = (p: Prefs, id: string): Prefs => ({ ...p, ...pickMachine(id, p) });

test("the first pick fills in what that machine usually has", () => {
  const pro = apply(DEFAULT_PREFS, "shapeoko-5-pro");
  assert.deepEqual([pro.machineName, pro.bitSetter, pro.machineLook], ["Shapeoko 5 Pro", true, "ghost"]);
  // Changed their mind before pressing Done.
  const other = apply(pro, "other");
  assert.deepEqual([other.machineName, other.bitSetter, other.machineLook], ["GRBL router", false, "off"]);
});

test("later on, a pick leaves the answers and a typed name alone", () => {
  const done: Prefs = { ...apply(DEFAULT_PREFS, "carbide"), machineSetup: true, bitSetter: true, machineName: "Shop router" };
  const pro = apply(done, "shapeoko-5-pro");
  assert.deepEqual([pro.machineName, pro.bitSetter, pro.machineLook], ["Shop router", true, "ghost"]);
  // Hidden by hand: picking the same machine again changes nothing.
  assert.deepEqual(pickMachine("shapeoko-5-pro", { ...pro, machineLook: "off" }), {});
  assert.deepEqual(pickMachine("no such machine", pro), {});
});

test("settings from before Machine setup name a machine from the list", () => {
  const old = merge({ layoutV: 5 });
  assert.ok(MACHINES.some((k) => k.id === old.machine));
  assert.equal(old.machineSetup, true);
});
