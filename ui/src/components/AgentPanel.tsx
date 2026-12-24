// The AI agent: type what you want, attach a photo or sketch, and the agent draws it, sets up
// toolpaths from the tool library, checks them against the cut preview and loads the job on
// the Machine page. It also answers how-to questions, adds bits to the tool library, writes
// custom G-code and saves macros. It never moves or starts the machine.
//
// It lives on the top bar: a small sparkle icon opens its card under the bar,
// on any page. The card stays until it is closed, and the agent keeps working while it is shut
// (the icon shows a dot while it works and when an answer is waiting).
//
// The agent runs in Rust (gantry-core/src/agent) on an agent program found on this PC
// (Claude Code, Codex CLI or Gemini CLI, signed in with your own account) or an Anthropic API
// key. Its chat lines arrive as "agent" events.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { call, transport } from "../api/backend";
import type { AgentEntry } from "../api/types";
import type { Prefs, SetPrefs } from "../prefs";
import { Icon } from "./ui";

/** A discreet line sparkle: one four-point star and a small one beside it. No emoji. */
const SparkIcon = () => (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
    <path d="M10 4.5l1.7 4.8 4.8 1.7-4.8 1.7L10 17.5l-1.7-4.8L3.5 11l4.8-1.7z" />
    <path d="M18.5 3.5v4M16.5 5.5h4M18.5 16v3.5M16.75 17.75h3.5" />
  </svg>
);

type Status = {
  running: boolean;
  log: AgentEntry[];
  cli: { path: string | null; version: string };
  clis?: { id: string; label: string; path: string | null; version: string; pref: keyof Prefs; install: string }[];
  active?: string | null;
  api_key: boolean;
  backend: string;
  model: string;
  default_model: string;
  out_dir: string;
};

const QUICK = [
  { label: "Check loaded job", text: "Look over the job loaded on the Machine page (or my latest CAM job) and tell me anything that could go wrong before I cut it." },
  { label: "Last cut", text: "What happened in my last cut? Read the job log and serial trace and tell me if anything went wrong." },
  { label: "How do I…", text: "What can you do in RouterCraft, and what are the quickest ways to use you? Keep it short." },
];

/** A picked or pasted picture: a PNG to look at and grey pixels to trace (long side ≤ 1500 px). */
async function savePicture(file: Blob): Promise<string> {
  const bmp = await createImageBitmap(file);
  const k = Math.min(1, 1500 / Math.max(bmp.width, bmp.height));
  const w = Math.max(1, Math.round(bmp.width * k));
  const h = Math.max(1, Math.round(bmp.height * k));
  const cv = document.createElement("canvas");
  cv.width = w;
  cv.height = h;
  const cx = cv.getContext("2d")!;
  cx.fillStyle = "#fff"; // see-through parts count as paper
  cx.fillRect(0, 0, w, h);
  cx.drawImage(bmp, 0, 0, w, h);
  const px = cx.getImageData(0, 0, w, h).data;
  const gray = new Uint8Array(w * h);
  for (let i = 0; i < w * h; i++) gray[i] = Math.round(0.299 * px[i * 4] + 0.587 * px[i * 4 + 1] + 0.114 * px[i * 4 + 2]);
  const b64 = (u: Uint8Array) => {
    let s = "";
    for (let i = 0; i < u.length; i += 0x8000) s += String.fromCharCode(...u.subarray(i, i + 0x8000));
    return btoa(s);
  };
  const png = cv.toDataURL("image/png").split(",")[1];
  const r = await call<{ id: string }>("agent_image_save", { w, h, gray_b64: b64(gray), png_b64: png });
  return r.id;
}

export function AgentButton(p: { prefs: Prefs; setPrefs: SetPrefs }) {
  const [open, setOpen] = useState(false);
  const openRef = useRef(open);
  openRef.current = open;
  /** An answer came in while the card was shut. */
  const [unread, setUnread] = useState(false);
  const [st, setSt] = useState<Status | null>(null);
  const [log, setLog] = useState<AgentEntry[]>([]);
  const [running, setRunning] = useState(false);
  const [text, setText] = useState("");
  const [pics, setPics] = useState<{ id: string; url: string }[]>([]);
  const [err, setErr] = useState("");
  const [setup, setSetup] = useState(false);
  const [key, setKey] = useState("");
  const [rules, setRules] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const fileIn = useRef<HTMLInputElement>(null);

  const refresh = () =>
    call<Status>("agent_status")
      .then((s) => {
        setSt(s);
        setLog(s.log);
        setRunning(s.running);
      })
      .catch((e) => setErr(String(e?.message ?? e)));

  useEffect(() => {
    if (open) {
      setUnread(false);
      refresh();
    }
  }, [open]);

  // The card hangs under the top bar and any banner, at the right, and stops short of the
  // Start / Pause / Stop row so those stay in reach while it is open.
  const [top, setTop] = useState(54);
  useLayoutEffect(() => {
    if (!open) return;
    const fit = () => {
      const under = [...document.querySelectorAll<HTMLElement>(".app > .topbar, .app > .banner")].reduce((b, el) => Math.max(b, el.getBoundingClientRect().bottom), 0);
      setTop(Math.round(under) + 8);
    };
    fit();
    window.addEventListener("resize", fit);
    const mo = new MutationObserver(fit); // a banner came or went
    const app = document.querySelector(".app");
    if (app) mo.observe(app, { childList: true });
    return () => {
      window.removeEventListener("resize", fit);
      mo.disconnect();
    };
  }, [open]);

  useEffect(
    () =>
      transport.onEvent((e) => {
        if (e.type !== "agent") return;
        if (e.entry.kind === "changed") return; // the agent changed macros or bits; not a chat line
        setLog((l) => [...l, e.entry].slice(-400));
        if (e.entry.kind === "done") setRunning(false);
        if (!openRef.current && e.entry.kind !== "tool" && e.entry.kind !== "user") setUnread(true);
      }),
    [],
  );

  useEffect(() => {
    box.current?.scrollTo({ top: box.current.scrollHeight });
  }, [log, open]);

  const send = async (t = text) => {
    if (!t.trim() && !pics.length) return;
    setErr("");
    try {
      await call("agent_ask", { text: t.trim() || "Turn this picture into a job.", images: pics.map((x) => x.id) });
      setRunning(true);
      setText("");
      setPics([]);
    } catch (e) {
      setErr(String((e as Error)?.message ?? e));
    }
  };

  const addFiles = async (files: Iterable<Blob>) => {
    setErr("");
    for (const f of files) {
      if (!f.type.startsWith("image/")) continue;
      try {
        const id = await savePicture(f);
        setPics((x) => [...x, { id, url: URL.createObjectURL(f) }]);
      } catch (e) {
        setErr(`Couldn't read that picture: ${String((e as Error)?.message ?? e)}`);
      }
    }
  };

  const found = (st?.clis ?? []).filter((c) => c.path);
  const want = p.prefs.agentBackend === "cli" ? "claude" : p.prefs.agentBackend;
  const pickedCli = found.find((c) => c.id === want) ?? (want === "api" && st?.api_key ? undefined : found[0]);
  const backendLine = !st
    ? ""
    : pickedCli
      ? `${pickedCli.label} ${pickedCli.version.match(/\d+(\.\d+)+/)?.[0] ?? ""}`.trim()
      : st.api_key
        ? `API key · ${p.prefs.agentModel || st.default_model}`
        : "Not set up";

  return (
    <>
    <button
      className={`btn icon ghost agent-btn${open ? " on" : ""}`}
      onClick={() => setOpen(!open)}
      aria-expanded={open}
      aria-label="AI agent"
      title={running ? "AI agent: working…" : unread ? "AI agent: it has answered" : "AI agent: ask it to draw a job, check one, or how to do something"}
    >
      <SparkIcon />
      {(running || unread) && <span className={`pendant-dot agent-dot${running ? " busy" : ""}`} aria-hidden />}
    </button>
    {open && createPortal(
    <section
      className="agent-card"
      style={{ top, maxHeight: `max(300px, calc(100vh - ${top}px - 150px))` }}
      aria-label="AI agent"
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.stopPropagation();
          setOpen(false);
        }
      }}
    >
      <div className="tool-card-head">
        <b>AI agent</b>
        <span className="hint grow agent-on">{running ? "working…" : backendLine}</span>
        <button className="btn sm icon ghost" onClick={() => setOpen(false)} aria-label="Close" title="Close. It keeps working, and the icon shows a dot when it has answered."><Icon name="close" /></button>
      </div>
      <div className="agent">
        <div className="agent-log" ref={box} aria-live="polite">
          {log.length === 0 && (
            <div className="hint">
              Say what to cut, or ask anything about RouterCraft. Examples: "6 x 4 in pine coaster, 3/4 thick, 4 in circle pocket 1/8 deep, cut out with tabs." · "Add my Amana 46171 1/4 in downcut to the bit library." · "Write G-code to surface a 24 x 18 in spoilboard with the 1 in bit, 0.02 deep." Attach a sketch or photo to trace it. It never moves the machine.
            </div>
          )}
          {log.map((e, i) =>
            e.kind === "done" ? (
              e.text || e.cost_usd ? <div key={i} className="agent-done muted small">{e.text ?? ""}{e.cost_usd ? ` $${e.cost_usd.toFixed(2)}` : ""}</div> : null
            ) : (
              <div key={i} className={`agent-msg ${e.kind === "tool" ? "step" : e.kind}`}>
                {e.kind === "tool" ? `· ${e.text}` : e.text}
                {e.images?.length ? <span className="muted small"> ({e.images.length} picture{e.images.length > 1 ? "s" : ""})</span> : null}
              </div>
            ),
          )}
          {running && <div className="agent-msg step">· working…</div>}
        </div>

        {pics.length > 0 && (
          <div className="agent-pics">
            {pics.map((x) => (
              <button key={x.id} className="agent-pic" title="Remove" onClick={() => setPics((l) => l.filter((y) => y.id !== x.id))}>
                <img src={x.url} alt="attached" />
              </button>
            ))}
          </div>
        )}

        <textarea
          className="input agent-in"
          rows={3}
          value={text}
          placeholder={running ? "Working… you can type the next ask" : "What should it make?"}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !running) {
              e.preventDefault();
              send();
            }
          }}
          onPaste={(e) => {
            const files = [...e.clipboardData.items].filter((i) => i.type.startsWith("image/")).map((i) => i.getAsFile()).filter((f): f is File => !!f);
            if (files.length) {
              e.preventDefault();
              addFiles(files);
            }
          }}
          onDrop={(e) => {
            if (e.dataTransfer.files.length) {
              e.preventDefault();
              e.stopPropagation();
              addFiles(e.dataTransfer.files);
            }
          }}
        />
        <div className="row wrap">
          {running ? (
            <button className="btn sm danger" onClick={() => call("agent_stop").catch(() => {})}>Stop</button>
          ) : (
            <button className="btn sm primary" onClick={() => send()} disabled={!text.trim() && !pics.length}>Send</button>
          )}
          <button className="btn sm" onClick={() => fileIn.current?.click()} title="Attach a photo or sketch">Picture</button>
        </div>
        <input ref={fileIn} type="file" accept="image/*" multiple hidden onChange={(e) => { if (e.target.files) addFiles(e.target.files); e.target.value = ""; }} />
        {err && <div className="hint bad">{err}</div>}

        <div className="row wrap agent-links">
          {!running &&
            QUICK.map((q) => (
              <button key={q.label} className="btn sm ghost" onClick={() => send(q.text)}>{q.label}</button>
            ))}
          <button className="btn sm ghost" onClick={() => setSetup((v) => !v)} aria-expanded={setup}>{setup ? "Hide setup" : "Setup"}</button>
          <button className="btn sm ghost" disabled={running} onClick={() => call("agent_reset").then(refresh).catch((e) => setErr(String(e?.message ?? e)))}>New chat</button>
          <button className="btn sm ghost" onClick={() => (rules === null ? call<{ text: string }>("agent_rules_get").then((r) => setRules(r.text)) : setRules(null))}>Shop rules</button>
        </div>

        {setup && st && (
          <div className="agent-setup">
            <label className="agent-field">
              <span>Run on</span>
              <select className="select" value={want} onChange={(e) => p.setPrefs({ agentBackend: e.target.value as Prefs["agentBackend"] })}>
                <option value="auto">Auto: first one found, else API key</option>
                {(st.clis ?? []).map((c) => (
                  <option key={c.id} value={c.id}>{c.label}{c.path ? "" : " (not found)"}</option>
                ))}
                <option value="api">Anthropic API key</option>
              </select>
            </label>
            {(st.clis ?? []).map((c) => (
              <div className="agent-field" key={c.id}>
                <span>
                  {c.label} {c.path ? <span className="muted small">found{c.version ? ` · ${c.version}` : ""}</span> : <span className="muted small">not found</span>}
                </span>
                <div className="row">
                  <input className="input" aria-label={`${c.label} path`} placeholder={c.path ?? "found automatically"} value={String(p.prefs[c.pref] ?? "")} onChange={(e) => p.setPrefs({ [c.pref]: e.target.value } as Partial<Prefs>)} />
                  <button className="btn sm" onClick={() => call("agent_recheck").then(refresh)}>Find</button>
                </div>
                {!c.path && <span className="small muted">{c.install}</span>}
              </div>
            ))}
            <div className="small muted">
              Agent programs use your own sign-in on this PC. They can use RouterCraft's tools, read files on this PC and search the web. They can't change your files or move the machine.
            </div>
            <div className="small muted">
              What you ask, and the drawings, pictures, logs and files the agent looks at, go to the company that runs it (Anthropic, OpenAI or Google). Nothing is sent until you ask it something.
            </div>
            <div className="agent-field">
              <span>API key {st.api_key ? "(saved)" : ""}</span>
              <div className="row">
                <input className="input" type="password" aria-label="API key" placeholder={st.api_key ? "••••••••" : "sk-ant-…"} value={key} onChange={(e) => setKey(e.target.value)} />
                <button className="btn sm" onClick={() => call("agent_key_set", { key }).then(() => { setKey(""); refresh(); }).catch((e) => setErr(String(e?.message ?? e)))}>{key ? "Save" : "Clear"}</button>
              </div>
            </div>
            <label className="agent-field">
              <span>Model</span>
              <input className="input" placeholder={`default (${st.default_model} with a key; the program's own default otherwise)`} value={p.prefs.agentModel} onChange={(e) => p.setPrefs({ agentModel: e.target.value })} />
            </label>
            <div className="small muted">G-code files go to {st.out_dir}</div>
          </div>
        )}

        {rules !== null && (
          <div className="agent-setup">
            <div className="small muted">The agent follows these on every job. Plain words.</div>
            <textarea className="input agent-rules" rows={10} value={rules} onChange={(e) => setRules(e.target.value)} />
            <div className="row wrap">
              <button className="btn sm primary" onClick={() => call("agent_rules_set", { text: rules }).then(() => setRules(null)).catch((e) => setErr(String(e?.message ?? e)))}>Save rules</button>
              <button className="btn sm ghost" onClick={() => setRules(null)}>Cancel</button>
            </div>
          </div>
        )}
      </div>
    </section>,
    document.body,
    )}
    </>
  );
}
