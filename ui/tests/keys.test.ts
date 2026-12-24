// The stop, pause and resume keys, and the Stop button. Run: npm test
import assert from "node:assert/strict";
import { test } from "node:test";
import { moment, needsSpace, ownHold, ownMove, pauseKey, resumeKey, stopButton, typingIn, underWay } from "../src/keys.ts";

const at = (state: string, job = "none", o: { free?: boolean; dialog?: boolean; connected?: boolean } = {}) =>
  moment({ connected: o.connected ?? true, state, job: { state: job, free: o.free } }, o.dialog);

test("the pause key pauses whatever moves, also with a question on the screen", () => {
  assert.equal(pauseKey(at("Run", "running")), "pause");
  assert.equal(pauseKey(at("Run", "running", { dialog: true })), "pause");
  assert.equal(pauseKey(at("Run")), "pause", "a macro with no job");
  assert.equal(pauseKey(at("Jog", "loaded")), "pause");
  assert.equal(pauseKey(at("Run", "tool_change")), "pause", "measuring the new bit");
  assert.equal(pauseKey(at("Run", "paused", { free: true })), "pause", "moved by hand during a pause");
});

test("the pause key carries on, but never past a question, a bit change or an error", () => {
  assert.equal(pauseKey(at("Hold:0", "paused")), "resume");
  assert.equal(pauseKey(at("Hold:0", "hold")), "resume");
  assert.equal(pauseKey(at("Hold:0")), "resume", "held with no job");
  assert.equal(pauseKey(at("Hold:0", "paused", { dialog: true })), null);
  assert.equal(pauseKey(at("Idle", "tool_change")), null);
  assert.equal(pauseKey(at("Hold:0", "error_paused")), null);
  assert.equal(pauseKey(at("Idle", "loaded")), null);
  assert.equal(pauseKey(at("Run", "running", { connected: false })), null);
});

test("the resume key also goes on after a bit change", () => {
  assert.ok(resumeKey(at("Idle", "tool_change")));
  assert.ok(resumeKey(at("Hold:0", "paused")));
  assert.ok(!resumeKey(at("Idle", "tool_change", { dialog: true })));
  assert.ok(!resumeKey(at("Hold:0", "error_paused")), "skipping a line takes the button");
  assert.ok(!resumeKey(at("Idle", "loaded")));
});

test("the job's own moves are not the user's", () => {
  assert.ok(!ownMove(at("Run", "running")));
  assert.ok(!ownMove(at("Hold:1", "paused")));
  assert.ok(!ownHold(at("Hold:0", "paused")), "that hold is the job's");
  assert.ok(ownHold(at("Hold:0", "tool_change")));
  assert.ok(ownMove(at("Jog", "paused", { free: true })));
});

test("Stop acts at once on what moves and asks only about a job that stands still", () => {
  assert.equal(stopButton(at("Run", "running")), "now");
  assert.equal(stopButton(at("Run")), "now");
  assert.equal(stopButton(at("Home")), "now");
  assert.equal(stopButton(at("Hold:0")), "now");
  assert.equal(stopButton(at("Run", "tool_change")), "move");
  assert.equal(stopButton(at("Jog", "paused", { free: true })), "move");
  assert.equal(stopButton(at("Hold:0", "paused")), "ask");
  assert.equal(stopButton(at("Idle", "tool_change")), "ask");
  assert.equal(stopButton(at("Idle", "loaded")), null);
  assert.equal(stopButton(at("Alarm")), null);
});

test("something is under way", () => {
  for (const s of ["Run", "Jog", "Home", "Hold:1", "Door:0"]) assert.ok(underWay(at(s)), s);
  assert.ok(underWay(at("Idle", "running")), "between two lines the controller can say Idle");
  assert.ok(!underWay(at("Idle", "tool_change")));
  assert.ok(!underWay(at("Alarm")));
});

test("only a text box keeps the keys", () => {
  const input = (type?: string) => ({ tagName: "INPUT", type });
  for (const t of ["text", "number", "search", "", undefined]) assert.ok(typingIn(input(t)), String(t));
  for (const t of ["checkbox", "range", "radio", "button"]) assert.ok(!typingIn(input(t)), t);
  assert.ok(typingIn({ tagName: "TEXTAREA" }));
  assert.ok(typingIn({ tagName: "DIV", isContentEditable: true }));
  assert.ok(!typingIn({ tagName: "SELECT" }));
  assert.ok(!typingIn(null));
  assert.ok(needsSpace(input("checkbox")) && needsSpace({ tagName: "SELECT" }));
  assert.ok(!needsSpace({ tagName: "BUTTON" }), "a late press must not press Start");
});
