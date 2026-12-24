// The settings: what a saved file may hold, how screens keep in step, and the lists that the
// backend has too. Run: npm test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { mock } from "node:test";
import { DEFAULT_PREFS, merge, ONE_MACHINE, OWN, PrefsSync, type Prefs } from "../src/settings.ts";
import { HARMLESS, HARMLESS_STARTS, harmless } from "../src/api/late.ts";

let n = 0;
async function test(name: string, fn: () => void | Promise<void>) {
  await fn();
  n++;
  console.log("ok  " + name);
}
const rust = (f: string) => readFileSync(new URL(`../../crates/gantry-core/src/${f}`, import.meta.url), "utf8");
type Obj = Record<string, unknown>;

await test("nothing saved: a new install, with Machine setup still to do", () => {
  for (const raw of [null, undefined, {}, [], "x", 5]) assert.deepEqual(merge(raw), DEFAULT_PREFS);
  assert.equal(DEFAULT_PREFS.machineSetup, false);
  assert.equal(DEFAULT_PREFS.bitsetterX, null);
});

await test("settings from before Machine setup go on as they were", () => {
  const p = merge({ layoutV: 5, units: "in", machineLook: "off", bitsetterX: -2 });
  assert.equal(p.units, "in");
  assert.equal(p.machineLook, "off");
  assert.equal(p.bitsetterX, -2);
  for (const [k, v] of Object.entries(ONE_MACHINE)) if (k !== "machineLook" && k !== "bitsetterX") assert.deepEqual(p[k as keyof Prefs], v, k);
  assert.equal(p.layoutV, 6);
  // Answered since: nothing is filled in over it.
  assert.equal(merge({ layoutV: 6, bitSetter: false }).bitSetter, false);
  assert.equal(merge({ layoutV: 6 }).machineSetup, false);
});

await test("the backend fills in the same", () => {
  const list = /fn upgrade[\s\S]*?for \(k, v\) in \[([\s\S]*?)\]/.exec(rust("setup.rs"))![1];
  const got = Object.fromEntries([...list.matchAll(/\("(\w+)", json!\((.*?)\)\)/g)].map((m) => [m[1], JSON.parse(m[2])]));
  assert.deepEqual(got, ONE_MACHINE);
});

await test("a value that can't be right gets its default, the rest stays", () => {
  const p = merge({
    layoutV: 6, units: "cm", baud: "fast", rapidRate: -5, jogTapMs: 200, bitDiaMm: null, theme: 7, accent: 3, spots: [{ name: "a", x: 1, y: 2 }],
    jogPresets: { mm: { xy: [], z: [1, "2"], feeds: [100] }, in: null }, jogSel: { in: { xy: 0.25 } },
    envelope: { width: 400, depth: 0, homeCorner: "middle" }, realTravel: { x: -1, y: 700 }, keys: { stop: "F9", pause: 3 }, menuMacros: "Park",
    toolInputs: { trace: { hover: 5 } }, stock: { width: 100, wood: "glass", paint: { colors: ["#fff"], step: { name: 5 } } }, somethingNewer: { a: 1 },
  });
  assert.equal(p.units, "mm");
  assert.equal(p.baud, 115200);
  assert.equal(p.rapidRate, DEFAULT_PREFS.rapidRate);
  assert.equal(p.jogTapMs, 200);
  assert.equal(p.bitDiaMm, 6.35);
  assert.equal(p.theme, "gantry");
  assert.equal(p.accent, null);
  assert.deepEqual(p.spots, [null, null, null]);
  assert.deepEqual(p.jogPresets, { mm: { ...DEFAULT_PREFS.jogPresets.mm, feeds: [100] }, in: DEFAULT_PREFS.jogPresets.in });
  assert.deepEqual(p.jogSel, { mm: DEFAULT_PREFS.jogSel.mm, in: { ...DEFAULT_PREFS.jogSel.in, xy: 0.25 } });
  assert.deepEqual(p.envelope, { ...DEFAULT_PREFS.envelope, width: 400 });
  assert.deepEqual(p.realTravel, { x: 0, y: 700, z: 0 });
  assert.equal(p.keys.stop, "F9");
  assert.equal(p.keys.pause, " ");
  assert.deepEqual(p.menuMacros, DEFAULT_PREFS.menuMacros);
  assert.deepEqual(p.toolInputs, { trace: { hover: 5 } });
  assert.deepEqual(p.stock, { ...DEFAULT_PREFS.stock, width: 100, paint: { ...DEFAULT_PREFS.stock.paint, colors: ["#fff"] } });
  assert.deepEqual((p as unknown as Obj).somethingNewer, { a: 1 });
  // Everything a full file holds comes back as it was.
  const step = { name: "s.step", width: 1, depth: 2, regions: [{ color: "#fff", loops: [[[0, 0], [1, 0], [1, 1]]] }] };
  const full = { ...DEFAULT_PREFS, spots: [{ name: "a", x: 1, y: 2 }, null, null], leftW: 300, bitsetterX: -1, stock: { ...DEFAULT_PREFS.stock, paint: { ...DEFAULT_PREFS.stock.paint, step } } };
  assert.deepEqual(merge(JSON.parse(JSON.stringify(full))), full);
});

await test("the lists of what may still go out late are the same in the backend", () => {
  const src = rust("late.rs");
  const names = (what: string) => [...new RegExp(`const ${what}: [^=]*= \\[([\\s\\S]*?)\\];`).exec(src)![1].matchAll(/"(\w+)"/g)].map((m) => m[1]);
  assert.deepEqual(names("HARMLESS_STARTS"), HARMLESS_STARTS);
  assert.deepEqual(names("HARMLESS"), HARMLESS);
  assert.ok(harmless("job_stop", {}) && harmless("realtime", { op: "feed_hold" }) && harmless("tool_run", { id: "heightmap" }));
  assert.ok(!harmless("jog", {}) && !harmless("realtime", { op: "cycle_start" }) && !harmless("tool_run", { id: "probe_z" }) && !harmless("pause_everything", {}));
});

/** prefs.json, and what every screen is told when it changes. */
class Backend {
  file: Obj;
  down = false;
  sent: Obj[] = [];
  screens: PrefsSync[] = [];
  errors = 0;
  constructor(file: Obj) {
    this.file = file;
  }
  screen(cached: unknown = null): PrefsSync {
    const s = new PrefsSync(
      {
        get: async () => {
          if (this.down) throw new Error("down");
          return structuredClone(this.file);
        },
        patch: async (p, from) => {
          if (this.down) throw new Error("down");
          this.sent.push(structuredClone(p));
          Object.assign(this.file, structuredClone(p));
          for (const x of this.screens) x.onSaved(structuredClone(p), from);
        },
        keep: () => {},
        failed: () => void this.errors++,
      },
      cached,
    );
    this.screens.push(s);
    return s;
  }
}
mock.timers.enable({ apis: ["setTimeout"] });
const settle = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
};
const pass = async (ms: number) => {
  mock.timers.tick(ms);
  await settle();
};

await test("only what changed is sent, and the first change makes the file whole", async () => {
  const b = new Backend({});
  const a = b.screen();
  assert.equal(a.loaded, false);
  await a.load();
  assert.equal(a.loaded, true);
  await pass(5000);
  assert.equal(b.sent.length, 0, "opening a window saves nothing");
  a.update({ units: "in" });
  a.update((p) => ({ jogTapMs: p.jogTapMs + 50 }));
  await pass(400);
  assert.equal(b.sent.length, 1);
  assert.deepEqual(b.file, { ...DEFAULT_PREFS, units: "in", jogTapMs: 200 });
  a.update({ units: "in" });
  a.update({ showStock: true });
  await pass(400);
  assert.deepEqual(b.sent[1], { showStock: true });
});

await test("two screens don't undo each other", async () => {
  const b = new Backend({ ...structuredClone(DEFAULT_PREFS) });
  const [a, c] = [b.screen(), b.screen()];
  await Promise.all([a.load(), c.load()]);
  a.update({ realTravel: { x: 1200, y: 0, z: 0 }, theme: "x" });
  await pass(400);
  assert.equal(c.prefs.realTravel.x, 1200, "the machine is the same on both");
  assert.equal(c.prefs.theme, "gantry", "the look is not");
  c.update({ guard: false });
  await pass(400);
  assert.equal(a.prefs.guard, false);
  assert.equal((b.file as unknown as Prefs).realTravel.x, 1200);
  assert.equal(b.file.theme, "x");
  // Both change the same thing: the later one counts, on both.
  a.update({ baud: 9600 });
  await pass(200);
  c.update({ baud: 57600 });
  await pass(200);
  assert.equal(c.prefs.baud, 57600);
  await pass(200);
  assert.deepEqual([a.prefs.baud, c.prefs.baud, b.file.baud], [57600, 57600, 57600]);
});

await test("a broken value from elsewhere doesn't get in", async () => {
  const b = new Backend({ ...structuredClone(DEFAULT_PREFS), units: "cm" });
  const a = b.screen();
  await a.load();
  a.onSaved({ jogSel: 5, baud: "x" }, null);
  assert.deepEqual(a.prefs, DEFAULT_PREFS);
  a.update({ showStock: true });
  await pass(400);
  assert.equal(b.file.units, "mm", "put right with the next change");
});

await test("changes made while RouterCraft can't be reached are kept and sent later", async () => {
  const b = new Backend({ ...structuredClone(DEFAULT_PREFS), realTravel: { x: 1231.9, y: 0, z: 0 } });
  b.down = true;
  const a = b.screen({ units: "in" });
  assert.equal(a.prefs.units, "in", "this browser remembers its units");
  void a.load();
  await settle();
  a.update({ showRapids: false });
  await pass(500);
  assert.equal(a.loaded, false);
  assert.equal(b.errors, 0);
  b.down = false;
  await pass(2000);
  assert.equal(a.loaded, true);
  assert.equal(a.prefs.realTravel.x, 1231.9);
  assert.equal(b.file.showRapids, false);
  assert.equal(b.file.units, "mm", "what this browser remembered is not a change");
  // The link drops while something is being changed.
  b.down = true;
  a.update({ guardRequireHome: false });
  await pass(400);
  await pass(5000);
  assert.equal(b.errors, 1, "said once");
  b.file.jogFloor = false;
  b.file.colorMode = "type";
  b.down = false;
  await a.load();
  await settle();
  assert.equal(b.file.guardRequireHome, false);
  assert.equal(a.prefs.guardRequireHome, false);
  assert.equal(a.prefs.jogFloor, false, "changed elsewhere meanwhile");
  assert.equal(a.prefs.colorMode, "depth", "this screen keeps its own look");
});

await test("closing the page sends what is waiting", async () => {
  const b = new Backend(structuredClone(DEFAULT_PREFS) as unknown as Obj);
  const a = b.screen();
  await a.load();
  a.update({ showStock: true });
  a.flush();
  await settle();
  assert.equal(b.file.showStock, true);
});

await test("what is a screen's own is a real setting", () => {
  for (const k of OWN) assert.ok(k in DEFAULT_PREFS, k);
});

console.log(`${n} tests passed`);
