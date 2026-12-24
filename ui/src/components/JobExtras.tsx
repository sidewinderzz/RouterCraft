// Job extras: "pick up an unfinished job" banner, the job log and the tool library.
import { useCallback, useEffect, useState } from "react";
import { call, errText, isMock } from "../api/backend";
import { feedUnit, fmtDuration, fmtInt, type Units } from "../format";
import type { ReactNode } from "react";
import type { Prefs } from "../prefs";
import type { BitUse } from "../api/types";
import { bitText } from "../bits";
import { PlateCheck } from "./plateCheck";
import { choiceDialog, Dialog } from "./ui";
import { BitPicture } from "./BitPicture";
import { MATERIALS } from "../cam/feeds";
import { useJobStock } from "../jobstock";
import { queue, useQueue } from "./jobQueue";
import { useMachine } from "../api/useMachine";

type ResumeInfo = {
  name: string; line: number; suggest: number; lines: number; reason: string; when: string;
  remaining_ms: number; zero_moved: boolean | null; line_text: string;
  /** it was waiting for the next bit when it stopped */
  bit_change: boolean;
  /** the bit it needs from there on */
  bit: BitUse | null;
};
type LogEntry = {
  id: string; when: string; name: string; result: string; message: string | null; elapsed_ms: number; est_ms: number;
  from_line: number; end_line: number; lines: number; bit: string; stock: string; notes: string;
};
export type LibTool = {
  id: string; number: number | null; name: string; kind: "flat" | "ball" | "v"; diameter_mm: number; flutes: number;
  angle_deg: number | null; rpm: number; feed_mm_min: number; plunge_mm_min: number; doc_mm: number; notes: string;
  /** CAM defaults: pocket stepover as % of the diameter, and the finish pass (mm). */
  stepover_pct?: number; finish_mm?: number;
  /** Ramp-in angle (degrees): the bit goes into the stock on a slope along the cut instead of
   *  straight down. 0 or missing = straight plunge. Used by contours, pockets and cutouts. */
  ramp_deg?: number;
  /** Cutting length (mm): how far up the bit the cutting edges go. A finish pass deeper than
   *  this is split into steps. Missing = taken as 3 x the diameter (1 in at most). */
  flute_mm?: number | null;
  /** Feeds for one material ("Softwood", "MDF"...): only the numbers that differ from the bit's own. */
  feeds?: Record<string, { feed_mm_min?: number; plunge_mm_min?: number; rpm?: number; doc_mm?: number }>;
};

const cell: React.CSSProperties = { padding: "4px 6px", borderBottom: "1px solid var(--border)", textAlign: "left", verticalAlign: "top" };
const inp: React.CSSProperties = { width: "100%", minWidth: 60 };

export function JobExtras(p: {
  jobState: string;
  active: boolean;
  /** this machine can't home, so nothing puts its position back after a restart */
  noHome: boolean;
  onResume: (line: number) => void;
  /** the row of job buttons (Check, Trace, Move job) */
  lead?: ReactNode;
}) {
  const [info, setInfo] = useState<ResumeInfo | null>(null);
  const [err, setErr] = useState("");
  // The record was loaded as the job: keep the banner away until that job has been started.
  const [loaded, setLoaded] = useState(false);
  useEffect(() => {
    if (p.jobState === "running") setLoaded(false);
  }, [p.jobState]);

  const refresh = useCallback(() => {
    call<ResumeInfo | null>("resume_info").then(setInfo).catch(() => setInfo(null));
  }, []);
  // Look again whenever a job starts, stops or finishes.
  useEffect(refresh, [refresh, p.jobState]);
  // At startup the link to the Rust core may not be up yet: ask until it answers.
  useEffect(() => {
    let tries = 0;
    let timer: number | undefined;
    const ask = () => {
      call<ResumeInfo | null>("resume_info").then(setInfo).catch(() => {
        if (!isMock && ++tries < 20) timer = window.setTimeout(ask, 1500);
      });
    };
    ask();
    return () => window.clearTimeout(timer);
  }, []);

  const resume = async () => {
    if (!info) return;
    try {
      await call("resume_load");
      p.onResume(info.suggest);
      setLoaded(true);
    } catch (e) {
      setErr(errText(e));
    }
  };
  // At a bit change either bit may be in: the job asks before it goes down.
  const bitIn = info?.bit_change ? "" : `${bitText(info?.bit) ? `${bitText(info?.bit)}` : "the same bit"} is in `;
  const forget = () => call("resume_clear").then(refresh).catch((e) => setErr(errText(e)));

  return (
    <>
      {info && !p.active && !loaded && (
        <div className="tool-note" style={{ display: "grid", gap: 6 }}>
          <div>
            <strong>{info.name} didn't finish</strong> ({info.when}). {info.reason}
          </div>
          <div>
            {info.bit_change
              ? <>It was waiting for the bit change at line {fmtInt(info.suggest)} of {fmtInt(info.lines)}, about {fmtDuration(info.remaining_ms)} left. It starts by asking for {bitText(info.bit) ?? "the next bit"}.</>
              : <>The bit stopped at line {fmtInt(info.suggest)} of {fmtInt(info.lines)} (<code>{info.line_text}</code>), about {fmtDuration(info.remaining_ms)} left.</>}
          </div>
          <div>
            {p.noHome
              ? `First: check that ${bitIn}the work zero is still on its spot. This machine can't home, so the zero is lost once the controller has been switched off or the machine pushed by hand.`
              : `First: home the machine${bitIn ? `, check that ${bitIn}` : " "}and don't touch the work zero.`}
            {info.zero_moved === true && <strong> The work zero is different from when this job ran. Set it again before restarting.</strong>}
          </div>
          {err && <div className="bad">{err}</div>}
          <div className="row tight">
            <button className="btn sm primary" onClick={resume} title="The 3D view then shows the job up to that spot. To restart somewhere else, drag the slider under the 3D view and press Start from here.">Load it at line {fmtInt(info.suggest)}</button>
            <button className="btn sm ghost" onClick={forget}>Forget it</button>
          </div>
        </div>
      )}
      {p.lead && <div className="row tight job-tools">{p.lead}</div>}
    </>
  );
}

/** Every job that was run, with notes. Opens from the Tools tab. */
export function JobLog(p: { onClose: () => void }) {
  const [rows, setRows] = useState<LogEntry[]>([]);
  const [msg, setMsg] = useState("");
  const load = useCallback(() => call<LogEntry[]>("joblog_list", { limit: 300 }).then(setRows).catch((e) => setMsg(errText(e))), []);
  useEffect(() => void load(), [load]);
  const save = (id: string, field: "notes" | "bit" | "stock", value: string) =>
    call("joblog_update", { id, [field]: value }).catch((e) => setMsg(errText(e)));
  const edit = (r: LogEntry, field: "notes" | "bit" | "stock") => (
    <input className="input" style={inp} defaultValue={r[field]} onBlur={(e) => e.target.value !== r[field] && save(r.id, field, e.target.value)} />
  );
  const exportCsv = () =>
    call<{ path: string }>("joblog_csv").then((r) => setMsg(`Saved ${r.path}`)).catch((e) => setMsg(errText(e)));
  return (
    <Dialog title="Job log" wide onClose={p.onClose} footer={<><span className="grow">{msg}</span><button className="btn sm" onClick={exportCsv}>Export CSV</button></>}>
      {rows.length === 0 ? (
        <p>No jobs yet. Every job you run is added here when it finishes or stops.</p>
      ) : (
        <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 13 }}>
          <thead>
            <tr>{["When", "File", "Result", "Run time", "Bit", "Stock", "Notes"].map((h) => <th key={h} style={cell}>{h}</th>)}</tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.id}>
                <td style={cell}>{r.when}</td>
                <td style={cell}>{r.name}{r.from_line > 1 && <small> · from line {fmtInt(r.from_line + 1)}</small>}</td>
                <td style={cell} title={r.message ?? ""}>{r.result === "finished" ? "Finished" : `Stopped at line ${fmtInt(r.end_line)}`}</td>
                <td style={cell}>{fmtDuration(r.elapsed_ms)}<small> / est {fmtDuration(r.est_ms)}</small></td>
                <td style={cell}>{edit(r, "bit")}</td>
                <td style={cell}>{edit(r, "stock")}</td>
                <td style={cell}>{edit(r, "notes")}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </Dialog>
  );
}

type FeedKey = "rpm" | "feed_mm_min" | "plunge_mm_min" | "doc_mm";

/** The tool library: every bit, its feeds and speeds, and (optionally) its feeds for each
 *  material. Opens from Tools and from the CAM page. `material` picks which feeds show first;
 *  `focus` is a bit id to start on. */
export function ToolLibrary(p: { units: Units; onClose: () => void; onSaved?: (tools: LibTool[]) => void; material?: string; focus?: string }) {
  // One display unit in mm, and the decimals that go with it.
  const u = p.units;
  const inch = u === "in";
  const L = inch ? 25.4 : 1;
  const [FINE, LEN, RATE] = inch ? [4, 3, 1] : [3, 2, 0];
  const [tools, setTools] = useState<LibTool[]>([]);
  const [msg, setMsg] = useState("");
  const [dirty, setDirty] = useState(false);
  const [mat, setMat] = useState(p.material ?? "");
  const [cur, setCur] = useState<string | null>(p.focus ?? null);
  useEffect(() => void call<LibTool[]>("toollib_list").then((t) => { setTools(t); setCur((c) => c ?? t[0]?.id ?? null); }).catch((e) => setMsg(errText(e))), []);
  const set = (i: number, patch: Partial<LibTool>) => {
    setTools((t) => t.map((x, k) => (k === i ? { ...x, ...patch } : x)));
    setDirty(true);
  };
  // A feed cell: the bit's own number, or with a material picked, that material's (blank = same as the bit's).
  const feedVal = (t: LibTool, key: FeedKey): number | null => (mat ? t.feeds?.[mat]?.[key] ?? null : t[key]);
  const setFeed = (i: number, key: FeedKey, v: number | null) => {
    const t = tools[i];
    if (!mat) return set(i, { [key]: v ?? 0 } as Partial<LibTool>);
    const m = { ...(t.feeds?.[mat] ?? {}) };
    if (v == null) delete m[key];
    else m[key] = v;
    const feeds = { ...(t.feeds ?? {}) };
    if (Object.keys(m).length) feeds[mat] = m;
    else delete feeds[mat];
    set(i, { feeds });
  };
  const num = (i: number, key: keyof LibTool, scale = 1, dp = 0) => (
    <input
      className="input" style={{ width: 62, padding: "0 6px" }} type="number" step="any"
      value={tools[i][key] == null ? "" : +((tools[i][key] as number) / scale).toFixed(dp)}
      onChange={(e) => set(i, { [key]: e.target.value === "" ? null : Number(e.target.value) * scale } as Partial<LibTool>)}
    />
  );
  const feedNum = (i: number, key: FeedKey, scale = 1, dp = 0) => {
    const v = feedVal(tools[i], key);
    return (
      <input
        className="input" style={{ width: key === "rpm" ? 78 : 62, padding: "0 6px" }} type="number" step="any"
        placeholder={mat ? String(+((tools[i][key] as number) / scale).toFixed(dp)) : undefined}
        title={mat ? `Blank = the bit's own (${+((tools[i][key] as number) / scale).toFixed(dp)})` : undefined}
        value={v == null ? "" : +(v / scale).toFixed(dp)}
        onChange={(e) => setFeed(i, key, e.target.value === "" ? null : Number(e.target.value) * scale)}
      />
    );
  };
  const add = () => {
    const id = `t${Date.now()}`;
    setTools((t) => [...t, { id, number: null, name: "New bit", kind: "flat", diameter_mm: 6.35, flutes: 2, angle_deg: null, rpm: 18000, feed_mm_min: 1000, plunge_mm_min: 300, doc_mm: 2, stepover_pct: 40, finish_mm: 0.5, notes: "" }]);
    setCur(id);
    setDirty(true);
  };
  const save = () =>
    call<LibTool[]>("toollib_save", { tools }).then((t) => { setTools(t); setDirty(false); setMsg("Saved."); p.onSaved?.(t); return true; }).catch((e) => { setMsg(errText(e)); return false; });
  const close = async () => {
    if (!dirty) return p.onClose();
    const a = await choiceDialog({ title: "Save your changes?", body: "You changed bits in the tool library.", confirmLabel: "Save", altLabel: "Don't save" });
    if (a === "alt" || (a === "ok" && (await save()))) p.onClose();
  };
  const shown = tools.find((t) => t.id === cur);
  return (
    <Dialog title="Tool library" wide className="table" onClose={() => void close()}
      footer={<><span className="grow">{msg}</span><button className="btn sm" onClick={add}>Add bit</button><button className="btn sm primary" disabled={!dirty} onClick={save}>Save</button></>}>
      <div style={{ display: "flex", gap: 16, alignItems: "flex-start", flexWrap: "wrap" }}>
        {shown && (
          <div style={{ display: "grid", justifyItems: "center", gap: 4, width: 120 }}>
            <BitPicture bit={shown} size={120} />
            <strong style={{ fontSize: 13, textAlign: "center" }}>{shown.number ? `T${shown.number} ` : ""}{shown.name}</strong>
            <span className="muted small">{+(shown.diameter_mm / L).toFixed(FINE)} {u} {shown.kind === "v" ? `${shown.angle_deg ?? 90}° V` : shown.kind === "ball" ? "ball" : "flat"}</span>
          </div>
        )}
        <div style={{ flex: "1 1 320px", display: "grid", gap: 8 }}>
          <p style={{ margin: 0 }}>
            The T number is what the G-code calls the bit. Carbide Create uses the catalog number (T201 for a #201), so jobs find their bit here
            by themselves. Chip load is feed ÷ (rpm × flutes).
          </p>
          <label className="row tight small">
            Feeds for
            <select className="select" value={mat} onChange={(e) => setMat(e.target.value)} style={{ width: "auto" }}>
              <option value="">Every material (the bit's own)</option>
              {MATERIALS.map((m) => <option key={m} value={m}>{m}</option>)}
            </select>
            {mat && <span className="muted">Leave a box blank to use the bit's own number.</span>}
          </label>
        </div>
      </div>
      <div style={{ overflowX: "auto" }}>
      <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 13 }}>
        <thead>
          <tr>{["", "T", "Name", "Type", `Dia (${u})`, "Flutes", `Cut length (${u})`, "V angle", "RPM", `Feed (${feedUnit(u)})`, `Plunge (${feedUnit(u)})`, `Depth/pass (${u})`, "Stepover %", `Finish (${u})`, "Ramp in (°)", `Chip load (${u})`, "Notes", ""].map((h, k) => <th key={k} style={cell}>{h}</th>)}</tr>
        </thead>
        <tbody>
          {tools.map((t, i) => {
            const f = { rpm: feedVal(t, "rpm") ?? t.rpm, feed: feedVal(t, "feed_mm_min") ?? t.feed_mm_min };
            return (
            <tr key={t.id} onFocus={() => setCur(t.id)} onClick={() => setCur(t.id)} style={t.id === cur ? { background: "color-mix(in srgb, var(--accent, #f59e0b) 10%, transparent)" } : undefined}>
              <td style={cell}><BitPicture bit={t} size={28} /></td>
              <td style={cell}>{num(i, "number")}</td>
              <td style={cell}><input className="input" style={{ ...inp, minWidth: 130 }} value={t.name} onChange={(e) => set(i, { name: e.target.value })} /></td>
              <td style={cell}>
                <select className="select" value={t.kind} onChange={(e) => {
                  const kind = e.target.value as LibTool["kind"];
                  // A new V-bit starts with the depth per pass the other V-bits use.
                  const vdoc = tools.find((x) => x.kind === "v" && x.doc_mm > 0.05)?.doc_mm ?? 2.54;
                  set(i, kind === "v" && t.kind !== "v" ? { kind, angle_deg: t.angle_deg ?? 90, doc_mm: vdoc } : { kind });
                }}>
                  <option value="flat">Flat</option><option value="ball">Ball</option><option value="v">V</option>
                </select>
              </td>
              <td style={cell}>{num(i, "diameter_mm", L, FINE)}</td>
              <td style={cell}>{num(i, "flutes")}</td>
              <td style={cell} title="How far up the bit the cutting edges go. A finish pass deeper than this is cut in steps. Blank = 3 x the diameter.">
                {t.kind === "v" ? "—" : num(i, "flute_mm", L, LEN)}
              </td>
              <td style={cell}>{t.kind === "v" ? num(i, "angle_deg") : "—"}</td>
              <td style={cell}>{feedNum(i, "rpm")}</td>
              <td style={cell}>{feedNum(i, "feed_mm_min", L, RATE)}</td>
              <td style={cell}>{feedNum(i, "plunge_mm_min", L, RATE)}</td>
              <td style={cell}>{feedNum(i, "doc_mm", L, LEN)}</td>
              <td style={cell}>{num(i, "stepover_pct")}</td>
              <td style={cell}>{num(i, "finish_mm", L, LEN)}</td>
              <td style={cell} title="Go into the stock on a slope along the cut instead of straight down. 0 = straight plunge. 2-3° suits flattening bits and wide bits that don't plunge well; 5-10° for end mills.">
                {t.kind === "v" ? "—" : num(i, "ramp_deg", 1, 1)}
              </td>
              <td style={cell}>{f.rpm > 0 && t.flutes > 0 ? (f.feed / (f.rpm * t.flutes) / L).toFixed(FINE) : "—"}</td>
              <td style={cell}><input className="input" style={inp} value={t.notes} onChange={(e) => set(i, { notes: e.target.value })} /></td>
              <td style={cell}><button className="btn xs ghost" onClick={(e) => { e.stopPropagation(); setTools((x) => x.filter((_, k) => k !== i)); setDirty(true); }}>Remove</button></td>
            </tr>
            );
          })}
        </tbody>
      </table>
      </div>
    </Dialog>
  );
}

type LevelStatus = {
  state: "idle" | "moving" | "waiting" | "probing" | "done" | "error" | "cancelled";
  mode: string; index: number; total: number; points: [number, number][]; z: (number | null)[]; message: string;
  saved: null | { map: { nx: number; ny: number; x0: number; y0: number; dx: number; dy: number; z: number[] }; min: number; max: number; at_zero: number; mode: string };
};
const MODES = {
  auto: {
    label: "Foil + jumper wire (automatic)",
    how: "Lay kitchen foil or copper tape flat on the stock where the points are, and join it to the touch plate with a jumper wire. Put the plate's clip on the bit. On aluminum stock, wire the plate straight to the stock. RouterCraft probes every point by itself.",
    thick: 0.02, thickLabel: "Foil thickness",
  },
  plate: {
    label: "Move the touch plate to each point",
    how: "RouterCraft stops above each point and waits. Slide the plate flat under the bit, check there are no chips under it, and press Probe.",
    thick: 15.5, thickLabel: "Plate height lying flat",
  },
  touch: {
    label: "Jog to touch (paper)",
    how: "RouterCraft stops above each point and waits. Jog Z down in small steps until a sheet of paper just drags under the bit, then press Record. Slowest and least exact (about 0.05 mm).",
    thick: 0.1, thickLabel: "Paper thickness",
  },
} as const;

function levelPref(key: "retract" | "slow" | "window", fallback: number): number {
  try {
    const v = JSON.parse(localStorage.getItem("gantry.level") ?? "{}")[key];
    return typeof v === "number" && v > 0 ? v : fallback;
  } catch {
    return fallback;
  }
}

function levelFlag(key: "fastTap" | "cutsOnly"): boolean {
  try {
    return JSON.parse(localStorage.getItem("gantry.level") ?? "{}")[key] === true;
  } catch {
    return false;
  }
}

export function HeightMapDialog(p: { inches: boolean; prefs: Prefs; onClose: () => void }) {
  const { touchPlate, plateFlatMm, bitSetter, probeCheck } = p.prefs;
  const k = p.inches ? 25.4 : 1;
  const u = p.inches ? "in" : "mm";
  const show = (mm: number, dp = p.inches ? 4 : 2) => (mm / k).toFixed(dp);
  const [st, setSt] = useState<LevelStatus | null>(null);
  // Paper needs no wiring at all; the other two need something on the probe input.
  const [mode, setMode] = useState<keyof typeof MODES>(touchPlate === "none" ? "touch" : "auto");
  const [plateOk, setPlateOk] = useState(false);
  const checkPlate = probeCheck && mode !== "touch";
  const [spacing, setSpacing] = useState(p.inches ? 2 : 50);
  const [thick, setThick] = useState<number>(+(MODES[mode].thick / k).toFixed(4));
  // Retract height and slow zone are remembered between sessions (stored in mm).
  const [retract, setRetract] = useState(() => +(levelPref("retract", p.inches ? 6.35 : 6) / k).toFixed(4));
  const [slow, setSlow] = useState(() => +(levelPref("slow", p.inches ? 3.175 : 3) / k).toFixed(4));
  // Fast tapping (move-the-plate only) and how far past the expected touch a probe keeps looking.
  const [fastTap, setFastTap] = useState(() => levelFlag("fastTap"));
  const [win, setWin] = useState(() => +(levelPref("window", p.inches ? 1.27 : 1.5) / k).toFixed(4));
  const [cutsOnly, setCutsOnly] = useState(() => levelFlag("cutsOnly"));
  const [count, setCount] = useState<{ nx: number; ny: number; total: number } | null>(null);
  const [shapeOnly, setShapeOnly] = useState(false);
  const [msg, setMsg] = useState("");
  // What to measure: the loaded job's cutting area, or the whole stock, kept in from its edges.
  const { box } = useJobStock();
  const [area, setArea] = useState<"job" | "stock">("job");
  const [inset, setInset] = useState(p.inches ? 2 : 50);
  const stockArea = (() => {
    if (!box) return null;
    const i = Math.max(0, inset * k);
    const a = { x0: box.x0 + i, y0: box.y0 + i, x1: box.x0 + box.width - i, y1: box.y0 + box.depth - i };
    return a.x1 - a.x0 >= 5 && a.y1 - a.y0 >= 5 ? a : null;
  })();
  const fast = fastTap && mode === "plate";
  const areaArgs = { spacing: spacing * k, ...(area === "stock" && stockArea ? stockArea : {}), cuts_only: cutsOnly && area === "job" };
  const areaKey = JSON.stringify(areaArgs);
  // How many points these settings come to, asked a moment after the last change.
  useEffect(() => {
    let live = true;
    const t = window.setTimeout(() => {
      call<{ nx: number; ny: number; total: number }>("level_preview", JSON.parse(areaKey)).then((c) => live && setCount(c)).catch(() => live && setCount(null));
    }, 250);
    return () => { live = false; window.clearTimeout(t); };
  }, [areaKey]);
  useEffect(() => {
    let live = true;
    const tick = () => call<LevelStatus>("level_status").then((s) => live && setSt(s)).catch(() => {});
    tick();
    const t = window.setInterval(tick, 300);
    return () => { live = false; window.clearInterval(t); };
  }, []);
  const busy = !!st && ["moving", "waiting", "probing"].includes(st.state);
  const run = (cmd: string, args: Record<string, unknown> = {}) =>
    call<{ message?: string; warnings?: string[] } | null>(cmd, args)
      .then((r) => setMsg(r && r.message ? [r.message, ...(r.warnings ?? [])].join(" ") : ""))
      .catch((e) => setMsg(errText(e)));
  // With a list of files loaded (a zip, or several files), the map is applied to the list.
  const q = useQueue();
  const mach = useMachine();
  const jobActive = mach.jobActive;
  const listed = q.items.length > 1 && q.cur >= 0 && q.items[q.cur]?.name === mach.analysis?.name;
  const bendList = (only?: number) =>
    queue.bend(shapeOnly ? "zero" : "absolute", only)
      .then((r) => setMsg([r.message, ...r.warnings].join(" ")))
      .catch((e) => setMsg(errText(e)));
  const pick = (m: keyof typeof MODES) => { setMode(m); setThick(+(MODES[m].thick / k).toFixed(4)); };
  const start = () => {
    try { localStorage.setItem("gantry.level", JSON.stringify({ retract: retract * k, slow: slow * k, window: win * k, fastTap, cutsOnly })); } catch { /* not remembered, still works */ }
    if (area === "stock" && !stockArea) { setMsg(box ? "The stock is too small for that edge distance." : "This job has no stock size. Set one in the Stock card first."); return; }
    // The plate's height comes from Settings; only foil and paper are typed here.
    return run("level_start", { mode, thickness: mode === "plate" ? plateFlatMm : thick * k, retract: retract * k, slow: slow * k, ...areaArgs, ...(fast ? { fast_tap: true, depth: win * k } : {}) });
  };
  const done = st ? st.z.filter((z) => z !== null).length : 0;
  const sv = st?.saved ?? null;
  // The saved map as plain text: one line per point, back row first like the table.
  const copyMap = async () => {
    if (!sv) return;
    const mp = sv.map;
    const lines = [`Height map ${mp.nx} x ${mp.ny}, ${u}, surface height against Z zero (${show(sv.max - sv.min)} ${u} from lowest to highest)`, `X\tY\tHeight`];
    for (let iy = mp.ny - 1; iy >= 0; iy--)
      for (let ix = 0; ix < mp.nx; ix++)
        lines.push(`${show(mp.x0 + ix * mp.dx, p.inches ? 3 : 1)}\t${show(mp.y0 + iy * mp.dy, p.inches ? 3 : 1)}\t${show(mp.z[iy * mp.nx + ix], p.inches ? 4 : 3)}`);
    try {
      await navigator.clipboard.writeText(lines.join("\n"));
      setMsg("Copied. Paste it anywhere.");
    } catch {
      setMsg("Couldn't reach the clipboard. Take a screenshot of the table instead.");
    }
  };

  return (
    <Dialog title="Height map for warped stock" wide onClose={p.onClose}
      footer={<>
        <span className="grow">{msg}</span>
        {busy && <button className="btn sm danger" onClick={() => run("level_cancel")}>Stop</button>}
        {st?.state === "waiting" && <button className="btn sm go" onClick={() => run("level_continue")}>{st.mode === "touch" ? "Record" : "Probe"}</button>}
      </>}>
      <p>
        Measures the top of the stock on a grid over the loaded job or the whole stock, then bends the job's Z to follow it. Worth it for V-carving, engraving and
        lettering on a board that isn't flat. Before you start: home, set X/Y/Z zero as usual (Z zero on the stock top), router <strong>off</strong>.
      </p>
      {!busy && (
        <div style={{ display: "grid", gap: 8 }}>
          {(Object.keys(MODES) as (keyof typeof MODES)[]).filter((m) => m !== "plate" || touchPlate !== "none").map((m) => (
            <label key={m} style={{ display: "grid", gridTemplateColumns: "auto 1fr", gap: 8, alignItems: "start" }}>
              <input type="radio" name="level-mode" checked={mode === m} onChange={() => pick(m)} />
              <span><strong>{MODES[m].label}</strong>{mode === m && <><br />{MODES[m].how}</>}</span>
            </label>
          ))}
          <div className="row" style={{ gap: 12, flexWrap: "wrap", alignItems: "center" }}>
            <span>Measure</span>
            <div className="seg">
              <button className={area === "job" ? "on" : ""} onClick={() => setArea("job")}>Job area</button>
              <button className={area === "stock" ? "on" : ""} disabled={!box} title={box ? "The whole stock, kept in from its edges" : "This job has no stock size"} onClick={() => setArea("stock")}>Whole stock</button>
            </div>
            {area === "stock" && (
              <label>In from the edges ({u}) <input className="input" style={{ width: 80 }} type="number" step="any" min={0} value={inset} onChange={(e) => setInset(Number(e.target.value))} /></label>
            )}
            {area === "job" && (
              <label className="switch" title="Leaves out the grid points that no cut passes near. The cuts themselves are followed just as exactly.">
                <input type="checkbox" checked={cutsOnly} onChange={(e) => setCutsOnly(e.target.checked)} />
                Only under the cuts
              </label>
            )}
            {count && <small>{count.total === count.nx * count.ny ? `${count.nx} × ${count.ny} = ${count.total} points` : `${count.total} points (of a ${count.nx} × ${count.ny} grid)`}</small>}
          </div>
          <div className="row" style={{ gap: 12, flexWrap: "wrap" }}>
            <label>Point spacing ({u}) <input className="input" style={{ width: 80 }} type="number" step="any" value={spacing} onChange={(e) => setSpacing(Number(e.target.value))} /></label>
            {mode === "plate"
              ? <span title="Set once in Settings, on the Machine tab">Plate height {show(plateFlatMm, p.inches ? 3 : 1)} {u} (Settings)</span>
              : <label>{MODES[mode].thickLabel} ({u}) <input className="input" style={{ width: 90 }} type="number" step="any" value={thick} onChange={(e) => setThick(Number(e.target.value))} /></label>}
            <label>Retract height ({u}) <input className="input" style={{ width: 80 }} type="number" step="any" min={0} value={retract} onChange={(e) => setRetract(Number(e.target.value))} /></label>
            <label>Slow zone ({u}) <input className="input" style={{ width: 80 }} type="number" step="any" min={0} value={slow} onChange={(e) => setSlow(Number(e.target.value))} /></label>
            <button className="btn sm primary" disabled={checkPlate && !plateOk} title={checkPlate && !plateOk ? "Check the probe first" : undefined} onClick={start}>Start measuring</button>
          </div>
          {checkPlate && <PlateCheck ready={setPlateOk} />}
          {mode === "plate" && (
            <div className="row" style={{ gap: 12, flexWrap: "wrap", alignItems: "center" }}>
              <label className="switch" title="Less safe: any touch on the probe input counts as go, including the plate bumping the bit.">
                <input type="checkbox" checked={fastTap} onChange={(e) => setFastTap(e.target.checked)} />
                Fast tapping
              </label>
              {fastTap && (
                <label>Give up if nothing touches within ({u}) <input className="input" style={{ width: 80 }} type="number" step="any" min={0} value={win} onChange={(e) => setWin(Number(e.target.value))} /></label>
              )}
            </div>
          )}
          <small>
            After the first point RouterCraft knows the height. Between points it lifts only the retract height above the highest touch so far, drops
            fast to the slow zone above the last touch, and probes slowly from there. The retract has to clear any clamps and bumps between points.
            {mode !== "auto" && !fast && (bitSetter || mode === "plate") && ` At each point you can ${bitSetter ? "press and hold the BitSetter button" : "hold the plate against the bit"} for half a second instead of clicking: it goes when you let go.`}
            {fast && ` Fast tapping: a quick tap ${bitSetter ? "on the BitSetter" : "of the plate on the bit"} is enough, and a tap while the machine is still moving to the next point makes it probe the moment it gets there, so have the plate in place first. If nothing touches within the distance above, the bit lifts and waits at that point; nothing is lost. The first point always waits for you.`}
            {mode === "plate" && " The plate rests on the highest spot under it, so points closer together than the plate is wide (about 2 in for a BitZero) add nothing. Keep it turned the same way at every point."}
          </small>
        </div>
      )}
      {st && st.total > 0 && st.state !== "idle" && (
        <div className="tool-note" style={{ marginTop: 10 }}>
          <strong>{busy ? `Point ${Math.min(st.index + 1, st.total)} of ${st.total}` : st.state === "done" ? "Finished" : "Stopped"}</strong> · {done} measured
          {st.message && <div>{st.message}</div>}
        </div>
      )}
      {st?.state === "waiting" && st.mode === "touch" && (
        <div className="row tight" style={{ marginTop: 10, flexWrap: "wrap" }}>
          <span>Jog Z:</span>
          {[-1, -0.1, -0.02, 0.1, 1].map((d) => (
            <button key={d} className="btn sm" onClick={() => run("jog", { z: d, feed: 300 })}>
              {d > 0 ? "+" : "−"}{p.inches ? (Math.abs(d) / 25.4).toFixed(4) : Math.abs(d)} {u}
            </button>
          ))}
        </div>
      )}
      {sv && !busy && (
        <div style={{ marginTop: 12, display: "grid", gap: 8 }}>
          <div>
            <strong>Saved map:</strong> {sv.map.nx} × {sv.map.ny} points, surface from {show(sv.min)} to {show(sv.max)} {u} against Z zero
            ({show(sv.max - sv.min)} {u} of warp). At X0 Y0 it reads {show(sv.at_zero)} {u}.
          </div>
          <table style={{ borderCollapse: "collapse", fontSize: 12, fontFamily: "monospace" }}>
            <tbody>
              {Array.from({ length: sv.map.ny }, (_, r) => sv.map.ny - 1 - r).map((iy) => (
                <tr key={iy}>
                  {Array.from({ length: sv.map.nx }, (_, ix) => <td key={ix} style={{ ...cell, textAlign: "right" }}>{show(sv.map.z[iy * sv.map.nx + ix], p.inches ? 3 : 2)}</td>)}
                </tr>
              ))}
            </tbody>
          </table>
          <small>Front of the machine is at the bottom of this table.</small>
          <label className="switch">
            <input type="checkbox" checked={shapeOnly} onChange={(e) => setShapeOnly(e.target.checked)} />
            Only follow the shape (keep my Z zero as it is at X0 Y0)
          </label>
          <div className="row tight" style={{ flexWrap: "wrap" }}>
            {listed ? (
              <>
                <button className="btn sm primary" disabled={jobActive} title="Bends every file in the job list, each one once. Files that already ran are bent too, so the list stays one set." onClick={() => bendList()}>
                  Bend all {q.items.length} files to this map
                </button>
                <button className="btn sm" disabled={jobActive} title={`Bends only ${q.items[q.cur]?.name}. The other files in the list stay as they are.`} onClick={() => bendList(q.cur)}>Only the loaded file</button>
              </>
            ) : (
              <button className="btn sm primary" disabled={jobActive} onClick={() => run("level_apply", { reference: shapeOnly ? "zero" : "absolute" })}>Bend the loaded job to this map</button>
            )}
            <button className="btn sm" title="Copies every point as text (X, Y and height) so it can be pasted into a message or a spreadsheet" onClick={copyMap}>Copy the numbers</button>
            <button className="btn sm ghost" onClick={() => run("level_clear")}>Delete map</button>
          </div>
        </div>
      )}
    </Dialog>
  );
}
