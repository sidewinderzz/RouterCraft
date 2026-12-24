// What the stop and pause keys do, worked out from what is going on. Kept apart from the screen
// so the rules can be tested.

export type Moment = {
  /** a machine is connected and RouterCraft can be reached */
  connected: boolean;
  /** the job's state: "none", "running", "paused", "hold", "tool_change", "error_paused"… */
  job: string;
  /** paused, with the machine freed for jogging */
  free: boolean;
  /** what the controller says: "Idle", "Run", "Hold"… */
  state: string;
  /** a question, a dialog or a menu is open over the page */
  dialog: boolean;
};

/** What is going on, as the screen knows it (useMachine). */
export const moment = (m: { connected: boolean; state: string; job: { state: string; free?: boolean } }, dialog = false): Moment => ({
  connected: m.connected,
  job: m.job.state,
  free: !!m.job.free,
  state: m.state.split(":")[0],
  dialog,
});

const JOB_ON = ["running", "paused", "hold", "tool_change", "error_paused"];
/** A job has started and has not ended: cutting, paused, or waiting for a bit. */
export const jobUnderWay = (state: string) => JOB_ON.includes(state);

/** A job stands still and leaves the machine to the user: at a bit change, or freed for jogging. */
const jobWaits = (k: Moment) => k.job === "tool_change" || k.free;

/** A move that isn't the job's is running: a jog, Move here, a macro, measuring a bit. */
export const ownMove = (k: Moment) => k.connected && (!jobUnderWay(k.job) || jobWaits(k)) && ["Run", "Jog"].includes(k.state);

/** Held with no job to carry on: the pause button on the machine, or a move that was paused. */
export const ownHold = (k: Moment) => k.connected && (!jobUnderWay(k.job) || jobWaits(k)) && ["Hold", "Door"].includes(k.state);

/** Something is under way that the stop key ends. */
export const underWay = (k: Moment) => k.connected && (k.job === "running" || k.job === "error_paused" || ["Run", "Jog", "Home", "Hold", "Door"].includes(k.state));

/** What the Stop button does. "now": at once, a question would only slow it down. "move": end the
 *  move at once, then ask about the job, which stands still. "ask": only a job that stands still. */
export function stopButton(k: Moment): "now" | "move" | "ask" | null {
  if (!k.connected) return null;
  const own = ownMove(k) || ownHold(k) || k.state === "Home";
  if (k.job === "running") return "now";
  if (jobUnderWay(k.job)) return own ? "move" : "ask";
  return own ? "now" : null;
}

/** The pause key. Pausing is always fine; carrying on is not, while a question is on the screen. */
export function pauseKey(k: Moment): "pause" | "resume" | null {
  if (!k.connected) return null;
  if (k.job === "running" || ownMove(k)) return "pause";
  if (k.dialog) return null;
  return ownHold(k) || k.job === "paused" || k.job === "hold" ? "resume" : null;
}

/** The resume key: also carries on after a bit change. */
export function resumeKey(k: Moment): boolean {
  return k.connected && !k.dialog && (ownHold(k) || ["paused", "hold", "tool_change"].includes(k.job));
}

const TEXT_INPUTS = ["text", "number", "search", "email", "password", "url", "tel", ""];

/** Is the user typing? Only real text boxes count: a slider or a tick box that was just used
 *  keeps the focus, and the pause key has to work there. */
export function typingIn(el: { tagName?: string; type?: string; isContentEditable?: boolean } | null | undefined): boolean {
  if (!el) return false;
  if (el.isContentEditable) return true;
  if (el.tagName === "TEXTAREA") return true;
  return el.tagName === "INPUT" && TEXT_INPUTS.includes((el.type ?? "").toLowerCase());
}

/** Controls that can't be worked from the keyboard without the space bar. */
export const needsSpace = (el: { tagName?: string; type?: string } | null | undefined): boolean =>
  !!el && (el.tagName === "SELECT" || (el.tagName === "INPUT" && ["checkbox", "radio", "range", "color", "file"].includes((el.type ?? "").toLowerCase())));

/** The page in front of the machine page has a use for Escape of its own (a tool in hand, a
 *  selection, an unfinished line). The CAM page says so here; only then does the stop key wait
 *  for the next press. */
export const pageEscape: { busy?: () => boolean } = {};
