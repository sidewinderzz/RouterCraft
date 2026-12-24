// Keyboard shortcuts (pause, go home, saved spots, start, resume) and their help / setup dialog.
import { useEffect, useRef, useState } from "react";
import { api, call } from "../api/backend";
import type { MachineHandle } from "../api/useMachine";
import { fmtCoord, type Units } from "../format";
import { moment, needsSpace, pageEscape, pauseKey, resumeKey, typingIn, underWay } from "../keys";
import { DEFAULT_KEYS, type Prefs, type SetPrefs, type ShortcutAction } from "../prefs";
import { jobActions } from "./jobActions";
import { confirmDialog, Dialog } from "./ui";

const ACTIONS: [ShortcutAction, string, string][] = [
  ["stop", "Pause and router off", "During a job: stops the feed and turns the router off, and Resume starts the router, waits for it to spin up and carries on. Any other move (jog, probe, macro) is stopped outright, also while a job waits at a bit change; the job stays. The Stop button ends a job for good. On the CAM page the key first puts down the tool or selection in hand; press it again for the machine."],
  ["pause", "Pause or resume the job", "Feed hold, and the same key carries on. The router keeps running while paused."],
  ["home", "Go to the home corner", "Z goes up first, then a rapid to just inside the home corner. This is not a homing cycle."],
  ["spot1", "Go to spot 1", ""],
  ["spot2", "Go to spot 2", ""],
  ["spot3", "Go to spot 3", ""],
  ["start", "Start the job", "Asks first, the same as the Start button."],
  ["resume", "Resume the job", "After a pause or a tool change."],
];

export const keyName = (k: string) => (k === " " ? "Space" : k === "" ? "none" : k.length === 1 ? k.toUpperCase() : k);

/** Installs the shortcuts. `onHelp` opens the help dialog ("?"). */
export function useShortcuts(m: MachineHandle, prefs: Prefs, onHelp: () => void) {
  const live = useRef({ m, prefs, onHelp });
  live.current = { m, prefs, onHelp };
  useEffect(() => {
    const find = (e: KeyboardEvent): ShortcutAction | null => {
      if (e.ctrlKey || e.altKey || e.metaKey) return null;
      const keys = live.current.prefs.keys;
      const hit = (Object.keys(keys) as ShortcutAction[]).find((a) => keys[a] && keys[a].toLowerCase() === e.key.toLowerCase());
      return hit ?? null;
    };
    const now = () => moment(live.current.m, !!document.querySelector(".backdrop"));
    const run = async (a: ShortcutAction) => {
      const { m, prefs } = live.current;
      const canMove = m.idle && !m.jobActive;
      if (a === "stop") {
        // RouterCraft itself decides what there is to stop: this screen can be a moment behind. With
        // nothing moving it does nothing. A job is paused with the router off, never ended.
        if (m.connected) m.act("Stop", api.halt);
        else if (!m.linkUp && !now().dialog) m.toast("error", "No link to RouterCraft, so this screen can't stop the machine. Use the machine's own switch.");
        return;
      }
      if (a === "pause") {
        const what = pauseKey(now());
        if (what === "pause") m.act("Pause", api.jobPause);
        else if (what === "resume") m.act("Resume", api.jobResume);
        return;
      }
      if (now().dialog) return;
      if (a === "resume") {
        if (resumeKey(now())) m.act("Resume", api.jobResume);
      } else if (a === "start") {
        const start = jobActions.start;
        if (!start) return void m.toast?.("info", "Nothing to start: open a job and make sure the machine is idle.");
        if (await confirmDialog({ title: "Start the job?", body: <p>The spindle will start and the machine will cut.</p>, confirmLabel: "Start", tone: "go" })) start();
      } else if (a === "home") {
        if (canMove) m.act("Go to home corner", () => call("move_machine_xy", { home: true, label: "Go to home corner" }));
      } else {
        const spot = prefs.spots[Number(a.slice(4)) - 1];
        if (!spot) return void m.toast?.("info", `Spot ${a.slice(4)} isn't set yet. Press ? to save one.`);
        if (canMove) m.act(spot.name, () => call("move_machine_xy", { x: spot.x, y: spot.y, label: `Go to ${spot.name}` }));
      }
    };
    // Keys taken here, so that letting go of them doesn't press the focused button either.
    const taken = new Set<string>();
    const down = (e: KeyboardEvent) => {
      if (document.querySelector("[data-key-capture]")) return;
      // Stop comes first: it works while typing and with a dialog open. The key is passed on, so
      // Escape still closes dialogs.
      const typing = typingIn(e.target as HTMLElement | null);
      if (find(e) === "stop" && !(typing && e.key.length === 1)) {
        if (e.repeat) return;
        if (document.querySelector("[data-cam-page]") && pageEscape.busy?.()) {
          // It puts down what is in hand in the drawing. Say so, or it looks like a stop.
          const k = now(), key = keyName(live.current.prefs.keys.stop);
          if (underWay(k)) live.current.m.toast("warn", k.job === "running" ? `The job is still running. Press ${key} again to pause it with the router off.` : `The machine is still moving. Press ${key} again to stop it.`);
          return;
        }
        run("stop");
        return;
      }
      if (typing) return;
      // The CAM page has its own keys (arrows nudge shapes, Delete removes them).
      if (document.querySelector("[data-cam-page], [data-notes-page]")) return;
      if (e.key === "?" && !document.querySelector(".backdrop")) {
        e.preventDefault();
        live.current.onHelp();
        return;
      }
      const a = find(e);
      if (!a) return;
      // Nothing to pause: a tick box, a list or a slider may have its Space bar. A button may not,
      // or a press that comes just after the job has ended would press Start again.
      if (e.key === " " && !pauseKey(now()) && needsSpace(e.target as HTMLElement | null)) return;
      // Stop the browser's own use of the key (F5 reload, F1 help, Space pressing a focused button).
      e.preventDefault();
      e.stopPropagation();
      taken.add(e.code);
      if (!e.repeat) run(a);
    };
    const up = (e: KeyboardEvent) => {
      if (!taken.delete(e.code)) return;
      e.preventDefault();
      e.stopPropagation();
    };
    window.addEventListener("keydown", down, true);
    window.addEventListener("keyup", up, true);
    return () => {
      window.removeEventListener("keydown", down, true);
      window.removeEventListener("keyup", up, true);
    };
  }, []);
}

/** What kind of pointer the app last heard from. Lets a touch-screen problem be reported exactly. */
const lastInput = { text: "nothing yet" };
if (typeof window !== "undefined") {
  const note = (kind: string) => (e: Event) => {
    const pe = e as PointerEvent;
    lastInput.text = `${kind} ${pe.pointerType ?? ""} at ${new Date().toLocaleTimeString()}`;
  };
  window.addEventListener("pointerdown", note("pointer down:"), true);
  window.addEventListener("touchstart", note("touch start"), { capture: true, passive: true });
  window.addEventListener("click", note("click"), true);
}

function InputReadout() {
  const [, tick] = useState(0);
  useEffect(() => {
    const t = window.setInterval(() => tick((n) => n + 1), 300);
    return () => window.clearInterval(t);
  }, []);
  return (
    <div className="hint">
      Touch test: tap anywhere with a finger. Last input the app received: <span className="mono">{lastInput.text}</span>
    </div>
  );
}

export function ShortcutsDialog({ m, prefs, setPrefs, units, onClose }: { m: MachineHandle; prefs: Prefs; setPrefs: SetPrefs; units: Units; onClose: () => void }) {
  const [capture, setCapture] = useState<ShortcutAction | null>(null);
  useEffect(() => {
    if (!capture) return;
    const on = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (["Shift", "Control", "Alt", "Meta"].includes(e.key)) return;
      if (e.key !== "Escape" || capture === "stop") {
        const key = e.key === "Backspace" || e.key === "Delete" ? "" : e.key;
        // One key, one job: take it away from whatever had it.
        setPrefs((p) => {
          const keys = { ...p.keys };
          for (const a of Object.keys(keys) as ShortcutAction[]) if (key && keys[a].toLowerCase() === key.toLowerCase()) keys[a] = "";
          keys[capture] = key;
          return { keys };
        });
      }
      setCapture(null);
    };
    window.addEventListener("keydown", on, true);
    return () => window.removeEventListener("keydown", on, true);
  }, [capture, setPrefs]);

  const mpos = m.status?.mpos ?? null;
  const setSpot = (i: number, v: Prefs["spots"][number]) => setPrefs((p) => ({ spots: p.spots.map((s, n) => (n === i ? v : s)) }));
  return (
    <Dialog title="Keyboard shortcuts" onClose={onClose} footer={<><button className="btn ghost" onClick={() => setPrefs({ keys: DEFAULT_KEYS })}>Reset keys</button><button className="btn primary" onClick={onClose}>Done</button></>}>
      <div {...(capture ? { "data-key-capture": "" } : {})} className="shortcuts">
        {ACTIONS.map(([a, label, help]) => {
          const i = a.startsWith("spot") ? Number(a.slice(4)) - 1 : -1;
          const spot = i >= 0 ? prefs.spots[i] : null;
          return (
            <div className="shortcut-row" key={a}>
              <button className={`btn sm kbd-btn${capture === a ? " on" : ""}`} onClick={() => setCapture(capture === a ? null : a)} title="Click, then press the key to use. Backspace clears it.">
                {capture === a ? "press a key…" : keyName(prefs.keys[a])}
              </button>
              <div className="grow">
                <div>{i >= 0 && spot ? `Go to ${spot.name}` : label}</div>
                {i >= 0 ? (
                  <div className="hint row tight" style={{ alignItems: "center" }}>
                    {spot ? (
                      <>
                        <input className="spot-name" value={spot.name} onChange={(e) => setSpot(i, { ...spot, name: e.target.value })} aria-label={`Name of spot ${i + 1}`} />
                        <span className="mono">machine X {fmtCoord(spot.x, units)} Y {fmtCoord(spot.y, units)}</span>
                      </>
                    ) : (
                      <span>Not set.</span>
                    )}
                    <button className="btn sm" disabled={!mpos || !m.connected} onClick={() => mpos && setSpot(i, { name: spot?.name ?? `Spot ${i + 1}`, x: mpos[0], y: mpos[1] })}>
                      Save where the machine is now
                    </button>
                    {spot && <button className="btn sm ghost" onClick={() => setSpot(i, null)}>Clear</button>}
                  </div>
                ) : (
                  help && <div className="hint">{help}</div>
                )}
              </div>
            </div>
          );
        })}
        <div className="hint">
          Jogging: arrow keys for X and Y, Page Up and Page Down for Z, when the Keyboard switch in Jog is on. Hold Shift to go slow. Shortcuts are
          ignored while you type in a box. Spots move Z up to the safe height first, then travel.
        </div>
        <InputReadout />
      </div>
    </Dialog>
  );
}
