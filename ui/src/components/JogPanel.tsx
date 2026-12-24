import { useEffect, useRef, type PointerEvent, type ReactNode } from "react";
import { api, call } from "../api/backend";
import type { MachineHandle } from "../api/useMachine";
import { toMm, type Units } from "../format";
import { typingIn } from "../keys";
import type { Prefs, SetPrefs } from "../prefs";
import { confirmDialog, NumInput, Icon } from "./ui";

type Dir = { x?: number; y?: number; z?: number };
const HOLD_MS = 280;
/** How often a held jog tells the backend it's still held (backend deadman: 300 ms). */
const ALIVE_MS = 100;
/** Longest wait for a held key's first auto-repeat (Windows' default delay is about 0.5 s) ... */
const KEY_FIRST_REPEAT_MS = 800;
/** ... and between repeats after that (Windows' slowest rate is about 2.5 a second). */
const KEY_REPEAT_GAP_MS = 500;

/** Fastest held jog straight down in Z, mm/min. */
const Z_DOWN_HOLD_MAX = 1000;
/** Start of the backend's "stopped at the stock top" error. */
const FLOOR_ERR = "BELOW_STOCK_TOP:";

let seqN = Date.now();
/** Increasing number for jog calls, so the backend can drop a press that arrives after its release. */
const nextSeq = () => ++seqN;

const KEYMAP: Record<string, Dir> = {
  ArrowLeft: { x: -1 },
  ArrowRight: { x: 1 },
  ArrowUp: { y: 1 },
  ArrowDown: { y: -1 },
  PageUp: { z: 1 },
  PageDown: { z: -1 },
};

export function JogPanel({ m, prefs, setPrefs }: { m: MachineHandle; prefs: Prefs; setPrefs: SetPrefs }) {
  const u: Units = prefs.units;
  const sel = prefs.jogSel[u];
  const presets = prefs.jogPresets[u];
  const canJog =
    m.connected && (m.state === "Idle" || m.state === "Jog" || ["tool_change", "paused", "hold"].includes(m.job.state)) && m.job.state !== "running";
  // A paused job still has the controller in its feed hold, where it can't jog. The first jog
  // frees it: router off, out of the hold, and Resume goes back to where the bit stopped.
  const mustFree = ["paused", "hold"].includes(m.job.state) && !m.job.free;
  const freeing = useRef(0);
  const freeFirst = () => {
    const now = performance.now();
    if (now - freeing.current < 1500) return;
    freeing.current = now;
    api
      .jobFreeToJog()
      .then(() => m.toast?.("info", "Router off and ready to jog. Press the jog again. Resume goes back to where it stopped and carries on."))
      .catch((e) => m.toast?.("error", `Jog: ${e instanceof Error ? e.message : String(e)}`));
  };
  // Why jogging is off, in words, so it never just stops without a reason on screen.
  const st = (m.state ?? "").split(":")[0];
  const blocked = canJog
    ? null
    : !m.connected
      ? "Not connected"
      : m.job.state === "running"
        ? "Job running"
        : st === "Hold"
          ? "On hold"
          : st === "Door"
            ? "Door open"
            : st === "Alarm"
              ? "Alarm: home or unlock"
              : st === "Home"
                ? "Homing"
                : st === "Waiting"
                  ? "Waiting for the controller"
                  : `Busy (${st || "unknown"})`;
  const resumeHold = st === "Hold" || st === "Door";
  const feedMm = toMm(sel.feed, u);

  const setSel = (patch: Partial<typeof sel>) => setPrefs((p) => ({ jogSel: { ...p.jogSel, [u]: { ...p.jogSel[u], ...patch } } }));

  // Fine = Shift held: a tenth of the step, and a tenth of the feed for a held crawl.
  const FINE = 0.1;
  const step = (d: Dir, fine = false) => {
    const k = fine ? FINE : 1;
    const xy = Math.max(toMm(sel.xy, u) * k, 0.01), z = Math.max(toMm(sel.z, u) * k, 0.01);
    const a: { x?: number; y?: number; z?: number; feed: number } = { feed: fine ? Math.max(feedMm * FINE, 50) : feedMm };
    if (d.x) a.x = d.x * xy;
    if (d.y) a.y = d.y * xy;
    if (d.z) a.z = d.z * z;
    // One step per tap, at most one tap per `jogTapMs`: a burst of key presses (or a bouncing
    // key) can't pile up moves.
    const now = performance.now();
    if (now - lastStep.current < (prefs.jogTapMs ?? 150)) return;
    lastStep.current = now;
    if (mustFree) return freeFirst();
    send(api.jog(a));
  };
  const lastStep = useRef(-1e9);
  // A jog call. When the stock-top floor refuses a down jog, ask before going lower.
  const send = (p: Promise<unknown>) =>
    p.catch(async (e) => {
      const msg = e instanceof Error ? e.message : String(e);
      if (!msg.startsWith(FLOOR_ERR)) return void m.toast?.("error", `Jog: ${msg}`);
      stopAll.current();
      const ok = await confirmDialog({
        title: "Jog below the top of the stock?",
        body: (
          <p>
            {msg.slice(FLOOR_ERR.length).trim()} Say yes to allow jogging lower for the next minute. You can turn this check off in
            Settings, Safety.
          </p>
        ),
        confirmLabel: "Yes, go lower",
        tone: "danger",
      });
      if (ok) call("jog_floor_ok").catch(() => {});
    });

  // ---- held jogs: fail safe ----
  // A held jog runs toward the end of travel until it's stopped, so every way a hold can end
  // stops it: key-up of ANY key (Fn can turn Page Down's key-up into Down Arrow), any other key
  // or Shift going down or up, the window losing focus or being hidden, and the key's own
  // auto-repeat going quiet. The backend has its own deadman too: no jog_alive for 300 ms and it
  // cancels. Every call carries a sequence number so a release can't be overtaken by its press.
  const active = useRef<{ seq: number; key: boolean; started: number; beat: number; repeats: number } | null>(null);
  const timer = useRef(0);
  const shiftDown = useRef(false);
  const stop = () => {
    const a = active.current;
    active.current = null;
    window.clearInterval(timer.current);
    timer.current = 0;
    // Always numbered past everything sent so far, so it covers a press still on its way.
    if (!a) return Promise.resolve(undefined);
    return m.act("Stop jog", () => api.jogStop(nextSeq()));
  };
  const startHold = (d: Dir, fine: boolean, key: boolean) => {
    if (mustFree) return freeFirst();
    if (active.current) stop();
    const seq = nextSeq();
    const now = performance.now();
    active.current = { seq, key, started: now, beat: now, repeats: 0 };
    // Held Z: at most 2000 mm/min up, and 1000 down toward the work, so any overrun is short.
    const f = d.z && !d.x && !d.y ? Math.min(feedMm, d.z < 0 ? Z_DOWN_HOLD_MAX : 2000) : feedMm;
    send(api.jog({ ...d, feed: fine ? Math.max(f * FINE, 25) : f, continuous: true, seq }));
    window.clearInterval(timer.current);
    timer.current = window.setInterval(() => {
      const h = active.current;
      if (!h) return void window.clearInterval(timer.current);
      if (h.key) {
        // Windows repeats a held key every ~30 ms after a 250-1000 ms delay. Silence means
        // the key-up went missing or the key isn't really held: stop.
        const quiet = performance.now() - h.beat;
        if (quiet > (h.repeats ? KEY_REPEAT_GAP_MS : KEY_FIRST_REPEAT_MS)) {
          stopAll.current();
          m.toast?.("info", "Jog stopped: the key stopped repeating. Press it again to keep going.");
          return;
        }
      }
      api.jogAlive(h.seq).catch(() => {});
    }, ALIVE_MS);
  };
  useEffect(() => {
    const on = (e: KeyboardEvent) => {
      if (e.key !== "Shift") return;
      const down = e.type === "keydown";
      if (e.repeat) return;
      const changed = down !== shiftDown.current;
      shiftDown.current = down;
      // Shift pressed or let go during a hold (key or button): stop. Changing speed by
      // restarting the jog is how a fast jog got left running after the keys came up.
      if (changed && (active.current || keyHold.current)) stopAll.current();
    };
    window.addEventListener("keydown", on, true);
    window.addEventListener("keyup", on, true);
    return () => {
      window.removeEventListener("keydown", on, true);
      window.removeEventListener("keyup", on, true);
    };
  }, []);

  // ---- buttons: tap = one step, hold = continuous until release ----
  const press = useRef<{ timer: number; holding: boolean; dir: Dir; fine: boolean } | null>(null);
  const down = (d: Dir) => (e: PointerEvent) => {
    if (!canJog || e.button !== 0) return;
    const p = { timer: 0, holding: false, dir: d, fine: e.shiftKey };
    p.timer = window.setTimeout(() => {
      if (press.current !== p) return;
      p.holding = true;
      startHold(d, p.fine, false);
    }, HOLD_MS);
    press.current = p;
  };
  const up = (tap: boolean) => () => {
    const p = press.current;
    if (!p) return;
    press.current = null;
    window.clearTimeout(p.timer);
    if (p.holding) stop();
    else if (tap) step(p.dir, p.fine);
  };

  // ---- keyboard: hold to jog ----
  // One key at a time. `pending` is a press not yet long enough to be a hold.
  const pending = useRef<{ key: string; code: string; timer: number; dir: Dir; fine: boolean } | null>(null);
  const keyHold = useRef<{ key: string; code: string } | null>(null);
  const live = useRef({ canJog, startHold, stop, step, blocked });
  live.current = { canJog, startHold, stop, step, blocked };
  // A jog key pressed while jogging is off says why (at most every 3 s), instead of nothing.
  const lastBlockedToast = useRef(0);
  const sayBlocked = () => {
    const why = live.current.blocked;
    const now = performance.now();
    if (!why || now - lastBlockedToast.current < 3000) return;
    lastBlockedToast.current = now;
    m.toast?.("error", `Jog: ${why}`);
  };
  const sayBlockedRef = useRef(sayBlocked);
  sayBlockedRef.current = sayBlocked;
  const stopAll = useRef(() => {});
  stopAll.current = () => {
    if (pending.current) window.clearTimeout(pending.current.timer);
    pending.current = null;
    keyHold.current = null;
    if (press.current) {
      window.clearTimeout(press.current.timer);
      press.current = null;
    }
    if (active.current) live.current.stop();
  };
  // Window focus lost, hidden or closing: whatever is held, stop it.
  useEffect(() => {
    // A key-up that happens while the window is away never arrives, so a Shift that was down
    // when focus left (Win+Shift+S, Alt+Tab with Shift) would stay "down" for good and every
    // later held key would be refused as "Shift changed". Forget it; the next key event says.
    const end = () => {
      shiftDown.current = false;
      stopAll.current();
    };
    const vis = () => document.visibilityState !== "visible" && end();
    window.addEventListener("blur", end);
    window.addEventListener("pagehide", end);
    document.addEventListener("visibilitychange", vis);
    return () => {
      window.removeEventListener("blur", end);
      window.removeEventListener("pagehide", end);
      document.removeEventListener("visibilitychange", vis);
      end();
    };
  }, []);
  useEffect(() => {
    if (!prefs.keyboardJog) return;
    const same = (e: KeyboardEvent, k: { key: string; code: string }) => e.key === k.key || (e.code !== "" && e.code === k.code);
    const kd = (e: KeyboardEvent) => {
      const d = KEYMAP[e.key];
      if (keyHold.current || pending.current) {
        if (e.repeat) {
          // Any auto-repeat while held is the heartbeat (after Shift goes down, Windows repeats
          // Shift instead of the jog key).
          const h = active.current;
          if (h && h.key) {
            h.beat = performance.now();
            h.repeats++;
          }
          if (d) e.preventDefault();
          return;
        }
        // A new key while holding: stop. Shift is handled by the Shift listener.
        if (e.key !== "Shift") stopAll.current();
        if (d) e.preventDefault();
        return;
      }
      // Only a box you type into keeps the jog keys. A focused checkbox (the Keyboard switch
      // right after clicking it), slider, button or drop-down must not: arrows and Page Up/Down
      // would scroll the page, move the feed slider or change the drop-down (G54) instead.
      if (!d || typingIn(e.target as HTMLElement | null) || e.altKey || e.ctrlKey || e.metaKey || document.querySelector(".backdrop") || document.querySelector("[data-cam-page], [data-notes-page]")) return;
      e.preventDefault();
      if (!live.current.canJog) return void (e.repeat || sayBlockedRef.current());
      if (e.repeat) return;
      // Every press starts as a tap. Only a key still down after HOLD_MS becomes a held jog;
      // a quick tap is one step and never a run-to-the-end jog that has to be stopped in time.
      const fine = e.shiftKey;
      // The key event itself says whether Shift is down; trust it over the tracked flag, which
      // can be stale after a Shift key-up went to another window.
      shiftDown.current = fine;
      const p = { key: e.key, code: e.code, timer: 0, dir: d, fine };
      p.timer = window.setTimeout(() => {
        if (pending.current !== p) return;
        pending.current = null;
        // Shift pressed or let go while waiting: the speed it was pressed at no longer
        // applies, so do nothing until the key is pressed again.
        if (shiftDown.current !== fine || !live.current.canJog) return;
        keyHold.current = { key: p.key, code: p.code };
        live.current.startHold(d, fine, true);
      }, HOLD_MS);
      pending.current = p;
    };
    const ku = (e: KeyboardEvent) => {
      const p = pending.current;
      if (p) {
        // Shift coming up first during a tap is normal; wait for the jog key itself.
        if (e.key === "Shift") return;
        window.clearTimeout(p.timer);
        pending.current = null;
        if (same(e, p) && live.current.canJog) {
          e.preventDefault();
          live.current.step(p.dir, p.fine);
        }
        return;
      }
      if (keyHold.current) {
        // Any key coming up ends the hold, whatever key it claims to be.
        if (KEYMAP[e.key]) e.preventDefault();
        stopAll.current();
      }
    };
    window.addEventListener("keydown", kd, true);
    window.addEventListener("keyup", ku, true);
    return () => {
      window.removeEventListener("keydown", kd, true);
      window.removeEventListener("keyup", ku, true);
      stopAll.current();
    };
  }, [prefs.keyboardJog]);

  // Jogging no longer allowed (alarm, job started, disconnected) while held: stop.
  useEffect(() => {
    if (!canJog && (active.current || pending.current || press.current)) stopAll.current();
  }, [canJog]);

  // Called as a function, not used as <J/>: a component defined inside render would be a new
  // type on every render, so React would remount the buttons ~5x a second (hover flicker, and
  // a hold could lose its button mid-press).
  const J = (p: { d: Dir; label: ReactNode; cls?: string; title?: string; say?: string }) => (
    <button
      key={p.say ?? String(p.label)}
      className={`btn ${p.cls ?? ""}`}
      aria-label={p.say}
      disabled={!canJog}
      title={p.title ?? "Tap = one step · hold = jog until released · Shift = fine (1/10 step; slow while Shift is held)"}
      onPointerDown={down(p.d)}
      onPointerUp={up(true)}
      onPointerLeave={up(false)}
      onPointerCancel={up(false)}
      onContextMenu={(e) => e.preventDefault()}
    >
      {p.label}
    </button>
  );

  // The squares in the middle of the pad show the step and cycle it: click = next, right-click = back.
  const cycle = (k: "xy" | "z", by: number) => {
    const list = presets[k];
    const i = list.indexOf(sel[k]);
    const n = i < 0 ? 0 : (i + by + list.length) % list.length;
    setSel({ [k]: list[n] } as Partial<typeof sel>);
  };
  const stepBtn = (k: "xy" | "z") => (
    <button
      className={`center mono step-btn${k === "z" ? " z" : ""}`}
      onClick={() => cycle(k, 1)}
      onContextMenu={(e) => { e.preventDefault(); cycle(k, -1); }}
      title={`${k === "xy" ? "XY" : "Z"} step: click for the next size, right-click to go back (${presets[k].join(" · ")} ${u})`}
      aria-label={`${k === "xy" ? "XY" : "Z"} step ${sel[k]} ${u}, click to change`}
    >
      <span className="step-v">{sel[k]}</span>
      <span className="step-u">{u}</span>
    </button>
  );
  // Nearest preset for the slider when a custom feed was typed in.
  const feedIdx = presets.feeds.reduce((best, f, i) => (Math.abs(f - sel.feed) < Math.abs(presets.feeds[best] - sel.feed) ? i : best), 0);

  return (
    <section className="panel">
      <div className="panel-head">
        <span className="panel-title">Jog</span>
        <label className="switch" title="Arrows jog X/Y, Page Up/Down jog Z. Hold the key to move. With Shift: tap for a tenth of the step, hold for a slow crawl.">
          <input type="checkbox" checked={prefs.keyboardJog} onChange={(e) => setPrefs({ keyboardJog: e.target.checked })} />
          Keyboard
        </label>
      </div>
      <div className="jog">
        {J({ d: { x: -1, y: 1 }, label: <Icon name="nw" size={16} />, cls: "diag", say: "Jog back left" })}
        {J({ d: { y: 1 }, label: "Y+" })}
        {J({ d: { x: 1, y: 1 }, label: <Icon name="ne" size={16} />, cls: "diag", say: "Jog back right" })}
        <span />
        {J({ d: { z: 1 }, label: "Z+", cls: "z" })}

        {J({ d: { x: -1 }, label: "X−" })}
        {stepBtn("xy")}
        {J({ d: { x: 1 }, label: "X+" })}
        <span />
        {stepBtn("z")}

        {J({ d: { x: -1, y: -1 }, label: <Icon name="sw" size={16} />, cls: "diag", say: "Jog front left" })}
        {J({ d: { y: -1 }, label: "Y−" })}
        {J({ d: { x: 1, y: -1 }, label: <Icon name="se" size={16} />, cls: "diag", say: "Jog front right" })}
        <span />
        {J({ d: { z: -1 }, label: "Z−", cls: "z" })}
      </div>
      {/* In an alarm the bar at the top says why, with its buttons. */}
      {blocked && m.connected && st !== "Alarm" && (
        <div className="jog-blocked" role="status" title={resumeHold ? "Press Resume (cycle start) to release the hold." : undefined}>
          <span className="grow">Jog off: {blocked}</span>
          {resumeHold && (
            <button className="btn xs go" onClick={() => m.act("Resume", api.jobResume)} title="Cycle start (~): releases the hold">
              Resume
            </button>
          )}
        </div>
      )}
      <div className="jog-feed-row" title={`Jog feed, ${u}/min. Slider snaps to ${presets.feeds.join(", ")}; type any other value in the box.`}>
        <span className="lbl">Feed</span>
        <div className="feed-track">
          {presets.feeds.map((f, i) => i === feedIdx ? null : (
            <i key={f} className={i <= feedIdx ? "lit" : ""} style={{ left: `calc(8px + (100% - 16px) * ${presets.feeds.length > 1 ? i / (presets.feeds.length - 1) : 0})` }} />
          ))}
        <input
          type="range"
          className="feed-slider"
          min={0}
          max={presets.feeds.length - 1}
          step={1}
          value={feedIdx}
          style={{ ["--pct" as string]: `${presets.feeds.length > 1 ? (feedIdx / (presets.feeds.length - 1)) * 100 : 0}%` }}
          onChange={(e) => setSel({ feed: presets.feeds[Number(e.target.value)] })}
          aria-label="Jog feed preset"
        />
        </div>
        <NumInput className="jog-feed" value={sel.feed} min={1} onChange={(v) => v > 0 && setSel({ feed: v })} aria-label="Jog feed" />
      </div>
    </section>
  );
}
