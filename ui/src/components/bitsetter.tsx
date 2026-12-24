// Measuring a bit on the BitSetter. The Measure bit and Change bit buttons say which it is; with no
// mode given (job start) RouterCraft works out what the measurement means:
//   - nothing measured yet: remember this bit (Z zero is not touched)
//   - Z zero untouched since the last measurement: move Z zero by the length difference
//   - Z zero set again since then: ask which bit that was done with
import { api, call, transport } from "../api/backend";
import { act, store } from "../api/useMachine";
import type { Prefs } from "../prefs";
import { splitLines } from "./runTool";
import { choiceDialog, confirmDialog } from "./ui";

const LABEL = "Measure bit";

/** The bit a prompt is about: its name, and the router's speed-dial line for it. */
export type BitNeed = { bit: string | null; dial: string | null };
/** The top of every bit prompt: which bit, and where the router's dial goes. */
export const needLines = (n?: BitNeed | null) =>
  n && (n.bit || n.dial) ? (
    <>
      {n.bit && <p className="bit-next">{n.bit}</p>}
      {n.dial && <p className="bit-dial">{n.dial}</p>}
    </>
  ) : null;

const CAUTION = (
  <>
    <strong>Check the BitSetter.</strong> The bit must be tight in the collet and the BitSetter button clear of chips. The machine
    raises Z, travels to the BitSetter and probes down onto it.
  </>
);

/** Resolves true once the machine reports Idle (the last move has really ended, not just been sent). */
function settle(timeoutMs = 3 * 60_000): Promise<boolean> {
  return new Promise((resolve) => {
    const t0 = Date.now();
    let idle = 0;
    const tick = () => {
      const st = store.get().status?.state ?? "";
      idle = st === "Idle" ? idle + 1 : 0;
      if (idle >= 3) return resolve(true);
      if (Date.now() - t0 > timeoutMs || st === "Alarm" || store.get().connection.state !== "connected") return resolve(false);
      window.setTimeout(tick, 150);
    };
    window.setTimeout(tick, 300);
  });
}

/** Resolves true when the block with this label ran to the end, false if it stopped. */
function blockDone(label: string, timeoutMs = 6 * 60_000): Promise<boolean> {
  return new Promise((resolve) => {
    const end = (ok: boolean) => {
      off();
      window.clearTimeout(t);
      resolve(ok);
    };
    const off = transport.onEvent((e) => {
      if (e.type === "console" && e.kind === "info" && e.text === `${label} finished`) end(true);
      else if (e.type === "console" && (e.kind === "error" || e.kind === "alarm")) end(false);
      else if (e.type === "alarm") end(false);
      else if (e.type === "connection" && e.state !== "connected") end(false);
    });
    const t = window.setTimeout(() => end(false), timeoutMs);
  });
}

/**
 * Measure the bit in the spindle. Returns true once the measurement has finished cleanly,
 * false if the user cancelled or it stopped. `quiet` skips the G-code confirm (the caller
 * has already asked).
 */
export async function measureBit(_prefs: Prefs, opts: { quiet?: boolean; mode?: "reference" | "shift"; /** the new bit is already in: no trip to the front, no second question */ swapped?: boolean; need?: BitNeed | null } = {}): Promise<boolean> {
  if (opts.mode === "shift" && !opts.swapped) {
    // Change bit: bring the spindle to the front first, wait for the swap, then measure. The
    // "Bit changed" press is the one confirmation.
    const label = "Bit change position";
    const there = blockDone(label, 3 * 60_000);
    const sent = await act(label, () => call("move_machine_xy", { front: true, label }));
    if (sent === undefined || !(await there) || !(await settle())) return false;
    const ok = await confirmDialog({
      title: "Change the bit",
      caution: CAUTION,
      body: <>{needLines(opts.need)}<p>The spindle is at the front. Put the new bit in and tighten it, then press Bit changed. The machine goes to the BitSetter, measures the new bit and moves Z zero by the difference in length.</p></>,
      confirmLabel: "Bit changed, measure it",
      tone: "go",
    });
    if (!ok) return false;
    opts = { ...opts, quiet: true };
  }
  const inputs = {};
  let r = await act(LABEL, () => api.toolRun("bitsetter_measure", { ...inputs, mode: opts.mode ?? "auto" }));
  if (!r) return false;
  if ((r.data as { plan?: string } | undefined)?.plan === "ask") {
    const a = await choiceDialog({
      title: "Was Z zero set with this bit?",
      body: (
        <>
          <p>Z zero has been set again since a bit was last measured, so RouterCraft can't tell which bit it belongs to.</p>
          <p>
            <strong>Yes</strong>: Z zero stays where it is and this bit is remembered.
            <br />
            <strong>No</strong>: the bit was changed after zeroing, so Z zero moves by the difference in length.
          </p>
        </>
      ),
      confirmLabel: "Yes, zeroed with this bit",
      altLabel: "No, bit changed since",
      tone: "primary",
    });
    if (!a) return false;
    r = await act(LABEL, () => api.toolRun("bitsetter_measure", { ...inputs, mode: a === "ok" ? "reference" : "shift" }));
    if (!r) return false;
  }
  if (!r.gcode) return false;
  const lines = splitLines(r.gcode);
  if (!opts.quiet) {
    const ok = await confirmDialog({ title: opts.mode === "shift" ? "Measure the new bit?" : "Measure the bit?", caution: CAUTION, body: r.message ? <p>{r.message}</p> : undefined, gcode: r.gcode, confirmLabel: "Measure", tone: "go" });
    if (!ok) return false;
  }
  const done = blockDone(LABEL);
  const sent = await act(LABEL, async () => {
    await api.sendLines(lines, LABEL);
    return true;
  });
  if (!sent) return false;
  if (!(await done)) return false;
  // "Finished" means the controller has taken every line; the last moves (up and off the
  // BitSetter) are still running. A job can only start or carry on from Idle.
  return settle();
}

/**
 * The one check when a job starts. Returns true to go ahead (after measuring, if that was
 * chosen), false if the user backed out or the measurement stopped. `need` names the bit the
 * job starts with and the router dial for it; `change`: the file before this one in a queue
 * used another bit; `later`: bit changes further on in this file; `opens`: the file's first
 * act is a bit change, which won't stop to ask again after this.
 */
export async function bitCheckBeforeJob(prefs: Prefs, need: BitNeed & { change?: boolean; later?: number; opens?: boolean } = { bit: null, dial: null }): Promise<boolean> {
  if (!prefs.bitSetter) return bitQuestion(prefs, need);
  // A file in a queue that wants a different bit from the one before it always asks, even with
  // the bit check turned off: one question, naming the bit.
  if (prefs.bitCheck === "off" && !need.change) return true;
  // What a measurement would mean right now, so the question never needs a follow-up.
  const st = await call<{ measured: boolean; plan: "reference" | "shift" | "ask" }>("bitsetter_state").catch(() => null);
  // Z zero was set again since the last measurement: it was set with the bit that is in the
  // spindle now, so that bit becomes the reference. (A bit swapped after zeroing is what the
  // Change bit button is for.)
  const mode = st?.plan === "shift" ? "shift" : "reference";
  const lines = needLines(need);
  // The answer already says the new bit is in, so the measurement goes straight to the
  // BitSetter: one confirmation for the whole thing.
  let swapped = false;
  if (need.change) {
    const a = await choiceDialog(
      mode === "shift"
        ? { title: "Change bit", body: lines ?? undefined, confirmLabel: "Changed, measure & start", altLabel: "Same bit, start", tone: "go" }
        : { title: "Change bit", caution: CAUTION, body: <>{lines}<p>Zero Z with this bit first.</p></>, confirmLabel: "Measure, then start", altLabel: "Just start", tone: "go" },
    );
    if (!a) return false;
    if (a === "alt") return true;
    swapped = true;
  } else if (prefs.bitCheck === "ask") {
    if (mode === "shift") {
      // The bit was already measured and Z zero hasn't been touched since: the only question is
      // whether the bit was swapped. Starting with the same bit is the big, default button.
      const a = await choiceDialog({
        title: lines ? "Is this bit in?" : "Same bit as before?",
        body: (
          <>
            {lines}
            <p>The bit in the spindle is measured and Z zero hasn't changed since.</p>
          </>
        ),
        confirmLabel: "Same bit, start",
        altLabel: "I changed the bit",
        tone: "go",
      });
      if (!a) return false;
      if (a === "ok") return true;
      swapped = true;
    } else {
      const a = await choiceDialog({
        title: "Measure the bit before starting?",
        caution: CAUTION,
        body: (
          <>
            {lines}
            <p>
              {need.later
                ? `This job changes bits ${need.later === 1 ? "once" : `${need.later} times`} on the way. Measure this one now so the next bit cuts at the same depth.`
                : "RouterCraft remembers this bit's length, so a bit change later cuts at the same depth."}{" "}
              Z zero is not changed.
            </p>
          </>
        ),
        confirmLabel: "Measure, then start",
        altLabel: "Just start",
        tone: "go",
      });
      if (!a) return false;
      if (a === "alt") return true;
    }
  }
  if (!(await measureBit(prefs, { quiet: true, mode, swapped, need }))) return false;
  // Give the controller a moment to report Idle again before the job is sent.
  await new Promise((r) => window.setTimeout(r, 700));
  return true;
}

/** Without a BitSetter nothing can be measured: name the bit, and leave Z zero to the user. */
async function bitQuestion(prefs: Prefs, need: BitNeed & { change?: boolean; opens?: boolean }): Promise<boolean> {
  const lines = needLines(need);
  if (need.change)
    return confirmDialog({
      title: "Change bit",
      body: <>{lines}<p>Put this bit in and set Z zero with it. Another bit sticks out further or less far, so the old Z zero is wrong for it.</p></>,
      confirmLabel: "Bit in and zeroed, start",
      tone: "go",
    });
  if (prefs.bitCheck === "off" || !(lines || need.opens)) return true;
  return confirmDialog({
    title: lines ? "Is this bit in?" : "Is the right bit in?",
    body: <>{lines}<p>Z zero has to be set with the bit that is in now.</p></>,
    confirmLabel: "Yes, start",
    tone: "go",
  });
}
