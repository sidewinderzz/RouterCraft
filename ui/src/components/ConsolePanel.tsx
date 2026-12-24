import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { api } from "../api/backend";
import type { MachineHandle } from "../api/useMachine";
import type { Prefs, SetPrefs } from "../prefs";

const QUICK = [
  { cmd: "$$", title: "GRBL settings" },
  { cmd: "$#", title: "Work offsets and probe result" },
  { cmd: "$G", title: "Active modes" },
  { cmd: "$I", title: "Build info" },
];

const isNoise = (kind: string, text: string) => (kind === "ok" && text === "ok") || (kind === "recv" && text.startsWith("<")) || (kind === "sent" && text === "?");

/** Folded (the usual state) the console is not a row of its own: its switch, last line and
 *  command box sit in the bottom bar beside the status. Opened, it is the panel under the 3D
 *  view. `shown`: the Machine page is showing. */
export function ConsolePanel({ m, prefs, setPrefs, shown: onPage }: { m: MachineHandle; prefs: Prefs; setPrefs: SetPrefs; shown: boolean }) {
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  useEffect(() => setSlot(document.getElementById("statusbar-console")), []);
  const [text, setText] = useState("");
  const [history, setHistory] = useState<string[]>(() => {
    try {
      return JSON.parse(localStorage.getItem("gantry.mdi") ?? "[]");
    } catch {
      return [];
    }
  });
  const [hIdx, setHIdx] = useState(-1);
  const box = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const filter = prefs.consoleFilter;
  const canSend = m.connected && !m.jobActive;

  const shown = useMemo(() => (filter ? m.console.filter((l) => !isNoise(l.kind, l.text)) : m.console), [m.console, filter]);

  useLayoutEffect(() => {
    if (stick.current && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [shown, prefs.hideConsole]);
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const onScroll = () => (stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 30);
    el.addEventListener("scroll", onScroll);
    return () => el.removeEventListener("scroll", onScroll);
  }, [prefs.hideConsole]);

  const send = async (cmd: string) => {
    const c = cmd.trim();
    if (!c) return;
    const h = [c, ...history.filter((x) => x !== c)].slice(0, 100);
    setHistory(h);
    try {
      localStorage.setItem("gantry.mdi", JSON.stringify(h));
    } catch {
      /* ignore */
    }
    setHIdx(-1);
    setText("");
    await m.act(c, () => api.sendLine(c));
  };

  const closed = prefs.hideConsole;
  const last = shown.length ? shown[shown.length - 1] : null;

  // An error or alarm opens the console, so the lines around it can be read.
  const newest = m.console.length ? m.console[m.console.length - 1] : null;
  const seen = useRef<number | string | null>(newest?.id ?? null);
  useEffect(() => {
    if (!newest || newest.id === seen.current) return;
    seen.current = newest.id;
    if (closed && (newest.kind === "error" || newest.kind === "alarm")) setPrefs({ hideConsole: false });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [newest?.id]);

  const form = (
    <form
            className="row tight console-form"
            onSubmit={(e) => {
              e.preventDefault();
              send(text);
            }}
          >
            <input
              className="input mono grow"
              placeholder={canSend ? "G-code or $ command  (↑↓ history)" : m.jobActive ? "Busy: job running" : "Connect to send commands"}
              value={text}
              disabled={!canSend}
              onChange={(e) => setText(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "ArrowUp" && history.length) {
                  e.preventDefault();
                  const i = Math.min(hIdx + 1, history.length - 1);
                  setHIdx(i);
                  setText(history[i]);
                } else if (e.key === "ArrowDown") {
                  e.preventDefault();
                  const i = hIdx - 1;
                  setHIdx(Math.max(-1, i));
                  setText(i >= 0 ? history[i] : "");
                }
              }}
              aria-label="MDI command"
              spellCheck={false}
              autoComplete="off"
            />
            <button className="btn" type="submit" disabled={!canSend || !text.trim()}>Send</button>
            {!closed &&
              QUICK.map((q) => (
                <button key={q.cmd} type="button" className="btn sm mono" title={q.title} disabled={!canSend} onClick={() => send(q.cmd)}>
                  {q.cmd}
                </button>
              ))}
          </form>
  );
  const toggle = (
    <button className="panel-head as-btn console-toggle" onClick={() => setPrefs({ hideConsole: !closed })} aria-expanded={!closed} title={closed ? "Open the console" : "Fold the console back to one line"}>
      <span className="panel-title"><span className="caret">{closed ? "▸" : "▾"}</span>Console</span>
      {closed && last && <span className={`hint mono console-last ${last.kind}`}>{last.text}</span>}
    </button>
  );

  if (closed) return slot && onPage ? createPortal(<>{toggle}{form}</>, slot) : null;

  return (
    <section className="panel console">
      <div className="panel-head">
        {toggle}
        <div className="row tight">
          <label className="switch" title="Hide plain ok replies and status reports">
            <input type="checkbox" checked={filter} onChange={(e) => setPrefs({ consoleFilter: e.target.checked })} />
            Hide noise
          </label>
          <button className="btn xs ghost" onClick={m.clearConsole}>Clear</button>
          <button className="btn xs ghost" onClick={() => setPrefs({ consoleOff: true })} title="Put the console away completely. Show ▾ in the 3D view brings it back.">Hide</button>
        </div>
      </div>
      <div className="console-log" ref={box} role="log" aria-live="off">
        {shown.length === 0 && <div className="empty">Commands and machine replies show up here.</div>}
        {shown.map((l) => (
          <div key={l.id} className={`l ${l.kind}`}>{l.text}</div>
        ))}
      </div>
      {form}
    </section>
  );
}
