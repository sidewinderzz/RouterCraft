// Run with: npm test
// CAM jobs saving themselves: a job only ever goes into its own file, whatever is open by then.
import assert from "node:assert/strict";
import { test } from "node:test";
import type { CamJob } from "../src/cam/model";
import { JobSaver, type SaveState } from "../src/cam/saver.ts";

const job = (name: string, n = 1): CamJob => ({
  name, source: "gantry", stock: { width: 100, height: 100, thickness: 10 }, material: "", retract: 6, ops: [], notes: [],
  shapes: Array.from({ length: n }, (_, i) => ({ id: `s${i}`, name: "", layer: "", polys: [], tabs: [] })),
});
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The backend's folder of jobs (camjobs.rs), with a stamp per version. */
class Disk {
  files = new Map<string, { job: CamJob; stamp: string }>();
  puts: string[] = [];
  n = 0;
  broken = false;
  slow = 0;
  put = async (j: CamJob, file: string | null, seen: string | null) => {
    if (this.slow) await sleep(this.slow);
    if (this.broken) throw new Error("the disk is full");
    const had = file ? this.files.get(file) : undefined;
    const moved = !!had && seen !== null && had.stamp !== seen;
    let f = file && !moved ? file : `${j.name}.gcam`;
    for (let i = 2; (!file || moved) && this.files.has(f); i++) f = `${j.name} (${i}).gcam`;
    const stamp = `v${++this.n}`;
    this.files.set(f, { job: structuredClone(j), stamp });
    this.puts.push(f);
    return { file: f, stamp, moved };
  };
  get = async (file: string) => structuredClone(this.files.get(file)!);
  shapes = (file: string) => this.files.get(file)?.job.shapes.length;
}
const setup = (wait = 10, again = 30) => {
  const disk = new Disk(), said: string[] = [], states: SaveState[] = [], taken: CamJob[] = [];
  const saver = new JobSaver({ put: disk.put, get: disk.get, state: (s) => states.push(s), say: (_, t) => said.push(t), take: (j) => { taken.push(j); saver.change(j); } }, wait, again);
  return { disk, said, states, taken, saver };
};

await test("a new job gets one file, once there is something in it", async () => {
  const { disk, saver, states } = setup();
  saver.open(job("Sign", 0));
  await sleep(30);
  assert.equal(disk.puts.length, 0, "a blank job isn't kept");
  saver.change(job("Sign", 1));
  saver.change(job("Sign", 2));
  await sleep(40);
  saver.change(job("Sign", 3));
  await saver.flush();
  assert.deepEqual(disk.puts, ["Sign.gcam", "Sign.gcam"]);
  assert.equal(disk.shapes("Sign.gcam"), 3);
  assert.equal(states.at(-1), "saved");
});

await test("a job that is left keeps its last edit, and never lands in the next one's file", async () => {
  const { disk, saver } = setup(200);
  disk.files.set("B.gcam", { job: job("B", 7), stamp: "b1" });
  disk.slow = 20;
  saver.open(job("A", 1));
  await saver.flush();
  saver.change(job("A", 2)); // waits 200 ms
  saver.open(job("B", 7), "B.gcam", "b1"); // opened right away
  saver.change(job("B", 8));
  await saver.flush();
  assert.equal(disk.shapes("A.gcam"), 2);
  assert.equal(disk.shapes("B.gcam"), 8);
  assert.equal(disk.files.size, 2);
});

await test("two new jobs of one name get two files, also when the first save is slow", async () => {
  const { disk, saver } = setup(5);
  disk.slow = 30;
  saver.open(job("New job", 1));
  await sleep(10);
  saver.open(job("New job", 2));
  saver.change(job("New job", 3));
  await sleep(20);
  await saver.flush();
  await saver.flush();
  assert.deepEqual([disk.shapes("New job.gcam"), disk.shapes("New job (2).gcam")], [1, 3]);
  assert.equal(disk.files.size, 2);
});

await test("a save that fails is tried again until it works, and is told once", async () => {
  const { disk, saver, said, states } = setup(5, 15);
  disk.broken = true;
  saver.open(job("A", 1));
  await sleep(60);
  assert.equal(states.at(-1), "error");
  assert.equal(said.length, 1);
  assert.match(said[0], /A isn't saved: the disk is full/);
  disk.broken = false;
  await sleep(40);
  assert.equal(disk.shapes("A.gcam"), 1);
  assert.equal(states.at(-1), "saved");
});

await test("a job left while saving fails is still saved later, without touching the open one", async () => {
  const { disk, saver, states } = setup(5, 15);
  disk.broken = true;
  saver.open(job("A", 1));
  await sleep(20);
  disk.files.set("B.gcam", { job: job("B", 7), stamp: "b1" });
  saver.open(job("B", 7), "B.gcam", "b1");
  assert.equal(states.at(-1), "saved");
  disk.broken = false;
  await sleep(40);
  assert.deepEqual([disk.shapes("A.gcam"), disk.shapes("B.gcam")], [1, 7]);
  assert.deepEqual(disk.puts, ["A.gcam"], "B wasn't changed, so it isn't written");
});

await test("changed elsewhere while there are edits of ours: both are kept", async () => {
  const { disk, saver, said } = setup();
  disk.files.set("A.gcam", { job: job("A", 1), stamp: "a1" });
  saver.open(job("A", 1), "A.gcam", "a1");
  saver.change(job("A", 2));
  disk.files.set("A.gcam", { job: job("A", 9), stamp: "a2" }); // the assistant
  void saver.heard("A.gcam", "a2");
  await sleep(40);
  assert.deepEqual([disk.shapes("A.gcam"), disk.shapes("A (2).gcam")], [9, 2]);
  assert.match(said.join(), /Both are kept: yours is now A \(2\)/);
  saver.change(job("A", 3));
  await saver.flush();
  assert.deepEqual([disk.shapes("A.gcam"), disk.shapes("A (2).gcam")], [9, 3], "it goes on in its own file");
});

await test("changed elsewhere with nothing of ours waiting: that is what is open now", async () => {
  const { disk, saver, said, taken } = setup();
  disk.files.set("A.gcam", { job: job("A", 1), stamp: "a1" });
  saver.open(job("A", 1), "A.gcam", "a1");
  const saved = await disk.put(job("A", 9), "A.gcam", "a1");
  await saver.heard("A.gcam", saved.stamp);
  assert.equal(taken.length, 1);
  assert.equal(taken[0].shapes.length, 9);
  assert.match(said[0], /changed by the assistant or on another screen/);
  // And an edit after that goes into the same file.
  saver.change(job("A", 10));
  await saver.flush();
  assert.equal(disk.shapes("A.gcam"), 10);
  assert.equal(disk.files.size, 1);
});

await test("our own save coming back as news changes nothing", async () => {
  const { disk, saver, taken } = setup();
  saver.open(job("A", 1));
  await saver.flush();
  await saver.heard("A.gcam", disk.files.get("A.gcam")!.stamp);
  await saver.heard("B.gcam", "b1");
  await saver.heard("A.gcam", "");
  assert.equal(taken.length, 0);
});

await test("a deleted job doesn't come back", async () => {
  const { disk, saver } = setup(5, 15);
  disk.files.set("A.gcam", { job: job("A", 1), stamp: "a1" });
  saver.open(job("A", 1), "A.gcam", "a1");
  disk.broken = true;
  saver.change(job("A", 2));
  await sleep(10);
  saver.open(null);
  saver.forget("A.gcam");
  disk.files.delete("A.gcam");
  disk.broken = false;
  await sleep(50);
  assert.equal(disk.files.size, 0);
});

await test("undone back to what is in the file: nothing to save", async () => {
  const { disk, saver, states } = setup(15);
  const a = job("A", 1);
  disk.files.set("A.gcam", { job: a, stamp: "a1" });
  saver.open(a, "A.gcam", "a1");
  saver.change(job("A", 2));
  saver.change(a);
  await sleep(40);
  assert.equal(disk.puts.length, 0);
  assert.equal(states.at(-1), "saved");
});
