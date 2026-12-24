import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { Analysis, Screw, ScrewHit, ToolInfo, ToolResult, Vec3 } from "../api/types";
import type { MachineHandle } from "../api/useMachine";
import { stillThere } from "../bed";
import { fmtLen, fromMm, roundFor, toMm, type Units } from "../format";
import type { Prefs, SetPrefs } from "../prefs";
import { PROBE_IDS } from "./ProbePanel";
import { CalibrateDialog } from "./CalibrateDialog";
import { defaultsFor, shownUnit, toShown, ToolInputs } from "./ToolInputs";
import { runTool } from "./runTool";
import { SquareToStock } from "./SquareToStock";
import { CornerPicker, type Corner } from "./CornerPicker";
import { Collapse, Icon, Info, NumInput, WarnIcon } from "./ui";
import { HeightMapDialog, JobLog, ToolLibrary } from "./JobExtras";
import { SurfaceBoard } from "./SurfaceBoard";
import { TRACE_KINDS, traceInputs, traceKind } from "./traceKinds";
import { jobActions } from "./jobActions";
import { cornerLabel, fromCorner, PAINT_AREAS, PAINT_LAYOUTS, WOODS, zeroCorner, type PaintLayout, type StockOrigin, type StockPaint, type StockPrefs, type Wood } from "../stock";
import { errText } from "../api/backend";
import { useJobStock } from "../jobstock";
import { readStockStep, withStep } from "../stockStep";

/** Tools with their own UI elsewhere ("trace" is the old full dry run; Trace is tool "perimeter").
 *  The old "surfacing" generator (a square zig-zag from X0 Y0 that turned inside the wood) gave
 *  way to the Surface toolpath and its card (SurfaceBoard). */
const HIDDEN = new Set([...PROBE_IDS, "screw_check", "heightmap", "move", "trace", "surfacing"]);

export const toolValues = (t: ToolInfo, prefs: Prefs) => ({ ...defaultsFor(t.inputs), ...prefs.toolInputs[t.id] });

type Props = {
  m: MachineHandle;
  tools: ToolInfo[];
  analysis: Analysis | null;
  prefs: Prefs;
  setPrefs: SetPrefs;
  units: Units;
  screws: Screw[];
  onScrews: (s: Screw[]) => void;
  hits: ScrewHit[];
  /** false while the Tools list is out of sight (CAM or Notes page): a pop-out card hides with it */
  shown: boolean;
};

const RUN_LABEL = { transform: "Apply to job", generate: "Generate…", check: "Check job" } as const;

// The list is in three groups. A plug-in lands in a group by what it does.
type Group = "before" | "setup" | "shop";
const GROUPS: [Group, string][] = [["before", "Before a cut"], ["setup", "Setup"], ["shop", "Shop"]];
const GROUP_OF: Record<string, Group> = { perimeter: "before", rotate: "setup", retract: "setup", surfacing: "shop" };
const groupOf = (t: ToolInfo): Group => GROUP_OF[t.id] ?? (t.kind === "check" ? "before" : t.kind === "transform" ? "setup" : "shop");

type Row = {
  id: string;
  group: Group;
  title: ReactNode;
  sum?: ReactNode;
  /** opens a window or does its job at once, instead of showing a card */
  go?: () => void;
  disabled?: boolean;
  why?: string;
  /** the card's heading and what is in it */
  name?: string;
  about?: ReactNode;
  card?: () => ReactNode;
};

export function ToolsPanel(p: Props) {
  const { m, prefs, setPrefs, units } = p;
  // One tool at a time opens as a card beside the list, so the list never grows or scrolls.
  // Not remembered between starts: a card left open would cover the 3D view next time.
  const [open, setOpen] = useState<string | null>(null);
  const [results, setResults] = useState<Record<string, ToolResult & { error?: boolean }>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [squaring, setSquaring] = useState(false);
  const [win, setWin] = useState<null | "log" | "tools" | "level" | "calib" | "surface">(null);
  const list = p.tools.filter((t) => !HIDDEN.has(t.id));
  const { box } = useJobStock();

  // "Trace settings…" on the Job tab's Trace button lands here.
  useEffect(() => {
    if (prefs.openTool === "perimeter") {
      setOpen("perimeter");
      setPrefs({ openTool: null });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [prefs.openTool]);

  const values = (t: ToolInfo) => ({ ...defaultsFor(t.inputs), ...prefs.toolInputs[t.id] });
  const setVal = (id: string) => (k: string, v: unknown) => setPrefs((pr) => ({ toolInputs: { ...pr.toolInputs, [id]: { ...pr.toolInputs[id], [k]: v } } }));

  const run = async (t: ToolInfo) => {
    setBusy(t.id);
    const r = await runTool(t, values(t));
    setBusy(null);
    if (r) setResults((x) => ({ ...x, [t.id]: r }));
  };

  const workPos = m.status?.wpos ?? null;
  const hitCount = p.hits.length;

  const toolCard = (t: ToolInfo) => {
    const needsJob = t.kind !== "generate" || t.id === "perimeter";
    const blocked = needsJob && !p.analysis ? "Open a G-code file first." : m.jobActive && t.kind !== "check" ? "Not while a job is running." : null;
    const r = results[t.id];
    const v = values(t);
    if (t.id === "perimeter") {
      const kind = traceKind(v.kind);
      const use = traceInputs(kind);
      const noStock = kind === "stock" && !box;
      return (
        <>
          <div className="seg full" role="radiogroup" aria-label="What the trace follows">
            {TRACE_KINDS.map((k) => (
              <button key={k.id} role="radio" aria-checked={kind === k.id} className={kind === k.id ? "on" : ""} title={k.hint} onClick={() => setVal(t.id)("kind", k.id)}>{k.label}</button>
            ))}
          </div>
          <div className="hint">{TRACE_KINDS.find((k) => k.id === kind)!.hint}</div>
          <ToolInputs inputs={t.inputs.filter((i) => use.includes(i.id))} values={v} onChange={setVal(t.id)} workPos={workPos} units={units} />
          {blocked || noStock ? (
            <div className="hint">{blocked ?? "Set the stock size first: Stock, in the Job tab."}</div>
          ) : (
            <button className="btn primary" disabled={!jobActions.trace} title={jobActions.trace ? "Shows the lap in orange and asks before it moves" : "Connect, home and let the machine sit idle first"} onClick={() => jobActions.trace?.()}>Trace…</button>
          )}
        </>
      );
    }
    return (
      <>
        {t.id === "rotate" ? (
          <>
            <ToolInputs inputs={t.inputs.filter((i) => i.id === "angle")} values={v} onChange={setVal(t.id)} workPos={workPos} units={units} disabled={busy === t.id} />
            <button className="btn" onClick={() => setSquaring(true)} disabled={squaring}>Measure the angle from the stock…</button>
          </>
        ) : (
          <ToolInputs inputs={t.inputs} values={v} onChange={setVal(t.id)} workPos={workPos} units={units} disabled={busy === t.id} />
        )}
        {blocked ? (
          <div className="hint">{blocked}</div>
        ) : (
          <button className={`btn ${t.kind === "generate" ? "" : "primary"}`} disabled={busy !== null} onClick={() => run(t)}>
            {busy === t.id ? <span className="spin" /> : null}
            {RUN_LABEL[t.kind]}
          </button>
        )}
        {r && (r.message || r.warnings.length > 0) && (
          <div className={r.warnings.length ? "warning" : "tool-note"}>
            {r.message && <div>{r.message}</div>}
            {r.warnings.map((w) => (
              <div key={w}><WarnIcon /> {w}</div>
            ))}
            {t.kind === "check" && !r.warnings.length && !r.message && <div>No problems found.</div>}
          </div>
        )}
      </>
    );
  };

  const toolRow = (t: ToolInfo): Row => ({
    id: t.id,
    group: groupOf(t),
    title: <>{t.name}{!t.builtin && <span className="badge plugin">plug-in</span>}</>,
    sum: t.id === "perimeter" ? TRACE_KINDS.find((k) => k.id === traceKind(values(t).kind))!.label.toLowerCase() : summaryFor(t, values(t), units),
    name: t.name,
    about: t.summary,
    card: () => toolCard(t),
  });
  const rows: Row[] = [
    ...list.map(toolRow),
    { id: "from-line", group: "before", title: "Start from a line", sum: "pick a job up part way", go: () => jobActions.fromLine?.(), disabled: !p.analysis || m.jobActive, why: "Open a job first. Not while a job is running." },
    {
      id: "screws", group: "setup", title: "Screws and clamps", sum: p.screws.some((s) => !stillThere(s, m.safety)) ? "mark again" : p.screws.length ? `${p.screws.length} marked` : "none marked", name: "Screws and clamps",
      about: "Jog the bit over a screw or clamp, lower it until the tip is just above the top, and mark it. Marks stay on the table when you change zero. RouterCraft warns you if the loaded job comes near one.",
      card: () => <ScrewsCard {...p} />,
    },
    { id: "surface", group: "setup", title: "Surface a board", sum: "flatten the top", go: () => setWin("surface") },
    { id: "level", group: "setup", title: "Height map", sum: "follow warped stock", go: () => setWin("level") },
    { id: "lib", group: "shop", title: "Tool library", sum: "bits, feeds and speeds", go: () => setWin("tools") },
    { id: "log", group: "shop", title: "Job log", sum: "every job you have run", go: () => setWin("log") },
    { id: "calib", group: "shop", title: "Calibrate machine", sum: "squaring, steps/mm", go: () => setWin("calib"), disabled: m.jobActive, why: "Not while a job is running." },
  ];
  // Within a group: the built-in order above, except that Trace leads and Faster retracts closes Setup.
  const rank = (r: Row) => (r.id === "perimeter" ? -1 : r.id === "retract" ? 1 : 0);
  const cur = rows.find((r) => r.id === open && r.card);
  const rotate = list.find((t) => t.id === "rotate");

  return (
    <section className="panel tools-list">
      {hitCount > 0 && <span className="pill bad">{hitCount} screw {hitCount === 1 ? "warning" : "warnings"}</span>}
      {list.length === 0 && <div className="hint">{m.linkUp ? "No tools reported by the backend." : "Waiting for the backend…"}</div>}
      {GROUPS.map(([g, label]) => {
        const mine = rows.filter((r) => r.group === g).map((r, i) => ({ r, i })).sort((a, b) => rank(a.r) - rank(b.r) || a.i - b.i);
        return (
          <div className="tool-group" key={g} role="group" aria-label={label}>
            <div className="tool-group-name">{label}</div>
            {mine.map(({ r }) => (
              <div className={`tool${open === r.id && r.card ? " picked" : ""}`} key={r.id}>
                <button
                  className={`tool-head${r.go ? " opens" : " pops"}`}
                  data-tool={r.id}
                  disabled={r.disabled}
                  title={r.disabled ? r.why : undefined}
                  aria-expanded={r.card ? open === r.id : undefined}
                  onClick={() => (r.go ? r.go() : setOpen(open === r.id ? null : r.id))}
                >
                  <span className="tool-title">{r.title}</span>
                  {r.sum !== undefined && r.sum !== "" && <span className="tool-sum">{r.sum}</span>}
                </button>
              </div>
            ))}
          </div>
        );
      })}

      {cur && p.shown && (
        <ToolCard key={cur.id} id={cur.id} title={cur.name ?? ""} about={cur.about} onClose={() => setOpen(null)}>
          {cur.card!()}
        </ToolCard>
      )}
      {squaring && rotate && (
        <SquareToStock
          m={m}
          units={units}
          tools={p.tools}
          prefs={prefs}
          corner={((values(rotate).corner as Corner) ?? "front-left")}
          onCorner={(c) => setVal(rotate.id)("corner", c)}
          onAngle={(a) => setVal(rotate.id)("angle", a)}
          onClose={() => setSquaring(false)}
        />
      )}
      {win === "log" && <JobLog onClose={() => setWin(null)} />}
      {win === "tools" && <ToolLibrary units={units} onClose={() => setWin(null)} />}
      {win === "level" && <HeightMapDialog inches={units === "in"} prefs={prefs} onClose={() => setWin(null)} />}
      {win === "calib" && <CalibrateDialog m={m} units={units} onClose={() => setWin(null)} />}
      {win === "surface" && <SurfaceBoard m={m} units={units} start={prefs.stock.on ? prefs.stock : null} onClose={() => setWin(null)} />}
    </section>
  );
}

/**
 * A tool's card: it floats beside the Tools list, level with its row, over the edge of the 3D
 * view. It stays until it is closed (✕, Esc, or its row again), so jogging with it open works.
 */
function ToolCard(p: { id: string; title: string; about?: ReactNode; onClose: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  const [at, setAt] = useState<{ right: number; top: number; maxH: number } | null>(null);
  const { onClose } = p;
  useLayoutEffect(() => {
    const place = () => {
      const row = document.querySelector<HTMLElement>(`.tools-list [data-tool="${p.id}"]`);
      const col = row?.closest<HTMLElement>(".column.right");
      const card = ref.current;
      if (!row || !col || !card) return;
      const r = row.getBoundingClientRect();
      const c = col.getBoundingClientRect();
      const rail = document.querySelector<HTMLElement>(".rail.right")?.getBoundingClientRect();
      const edge = rail && rail.width > 0 ? rail.left : c.left;
      const top0 = c.top;
      const maxH = window.innerHeight - top0 - 34;
      const h = Math.min(card.offsetHeight, maxH);
      // Level with the row; moved up only as far as it has to be to stay in the window.
      const top = Math.max(top0, Math.min(r.top, window.innerHeight - 34 - h));
      // Left of the list. In a narrow window (the list sits under the view) it goes over the list's left edge.
      const right = Math.max(8, Math.min(window.innerWidth - edge + 6, window.innerWidth - card.offsetWidth - 8));
      setAt({ right, top, maxH });
    };
    place();
    const ro = new ResizeObserver(place);
    if (ref.current) ro.observe(ref.current);
    window.addEventListener("resize", place);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", place);
    };
  }, [p.id]);
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      // Esc closes the card, unless a dialog or a menu is open above it or a box is being typed in.
      if (e.key !== "Escape" || document.querySelector(".backdrop, .menu-pop")) return;
      onClose();
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [onClose]);
  return createPortal(
    <div className="tool-card" ref={ref} role="dialog" aria-label={p.title} style={at ? { right: at.right, top: at.top, maxHeight: at.maxH } : { visibility: "hidden", right: 0, top: 0 }}>
      <div className="tool-card-head">
        <b className="grow">{p.title}</b>
        {p.about && <Info>{p.about}</Info>}
        <button className="btn icon ghost sm" onClick={onClose} aria-label={`Close ${p.title}`}><Icon name="close" /></button>
      </div>
      <div className="tool-card-body">{p.children}</div>
    </div>,
    document.body,
  );
}

function summaryFor(t: ToolInfo, v: Record<string, unknown>, u: Units) {
  // Show the first number input's value, like "Hover above Z0 0.5 in".
  const n = t.inputs.find((i) => i.type === "number" && v[i.id] !== undefined);
  if (n) {
    const val = toShown(Number(v[n.id]), n.unit, u);
    const unit = shownUnit(n.unit, u);
    return `${n.label.replace(/\s*\(.*\)$/, "")} ${Number(val.toFixed(u === "in" ? 3 : 2))}${unit ? " " + unit : ""}`;
  }
  return t.kind === "generate" ? "generates G-code" : t.kind === "check" ? "check" : "";
}

// ---------------------------------------------------------------- screws and clamps

function ScrewsCard(p: Props) {
  const { m, units, prefs, setPrefs, screws, onScrews, hits } = p;
  const wco: Vec3 | null = m.status?.wco ?? null;
  const canMark = m.idle && !m.jobActive && !!m.status;
  const len = (mm: number) => fmtLen(mm, units, units === "in" ? 3 : 1).replace(/ (mm|in)$/, "");
  const hitFor = (id: string) => hits.find((h) => h.screw_id === id);
  const lost = screws.filter((s) => !stillThere(s, m.safety));
  // A typed position counts from the zero. On a machine that can't home, that only holds as long as the zero does.
  const zeroLost = !!m.safety?.zero_stale.some(Boolean);

  const mark = () => {
    const s = m.status!;
    const n = screws.reduce((mx, x) => Math.max(mx, Number(/\d+/.exec(x.label)?.[0] ?? 0)), 0) + 1;
    onScrews([...screws, { id: `${Date.now().toString(36)}-${n}`, label: `Screw ${n}`, mx: s.mpos[0], my: s.mpos[1], mz: s.mpos[2], place: m.safety?.place ?? undefined }]);
  };

  // Typed position: measured from X0 Y0, or inward from a corner of the stock (Stock setup).
  const { box } = useJobStock();
  const [from, setFrom] = useState<"zero" | Corner>("zero");
  const [tx, setTx] = useState(0);
  const [ty, setTy] = useState(0);
  const [td, setTd] = useState(roundFor(fromMm(prefs.headDiaMm, units), units));
  const ref = from !== "zero" && !box ? "zero" : from;
  const addTyped = () => {
    if (!wco) return;
    const [x, y] = ref === "zero" ? [toMm(tx, units), toMm(ty, units)] : fromCorner(box!, ref, toMm(tx, units), toMm(ty, units));
    const n = screws.reduce((mx, s) => Math.max(mx, Number(/\d+/.exec(s.label)?.[0] ?? 0)), 0) + 1;
    const d = toMm(td, units);
    onScrews([...screws, { id: `${Date.now().toString(36)}-${n}`, label: `Screw ${n}`, mx: x + wco[0], my: y + wco[1], mz: (box?.top ?? 0) + wco[2], ...(d > 0 ? { dia: d } : {}), place: (m.safety?.no_home && m.safety.place) || undefined }]);
  };

  const dia = (k: "bitDiaMm" | "headDiaMm" | "extraMm", label: string) => (
    <label className="field">
      {label}
      <NumInput value={roundFor(fromMm(prefs[k], units), units)} step={units === "in" ? 0.0625 : 0.5} min={0} onChange={(v) => v >= 0 && setPrefs({ [k]: toMm(v, units) })} />
    </label>
  );

  return (
    <>
      <div className="row">
        <button className="btn grow" disabled={!canMark} onClick={mark}>Mark screw here</button>
        {screws.length > 0 && <button className="btn ghost" onClick={() => onScrews([])}>Clear all</button>}
      </div>
      {!canMark && <div className="hint">Connect and let the machine sit idle to mark screws.</div>}
      {lost.length > 0 && (
        <div className="warning" role="note">
          {lost.length === 1 ? `${lost[0].label} was` : `${lost.length} of these were`} marked before the machine {m.safety?.no_home ? "lost its position" : "was homed"}, so where {lost.length === 1 ? "it is" : "they are"} on
          the table isn't known any more. Jobs aren't checked against {lost.length === 1 ? "it" : "them"} until you mark {lost.length === 1 ? "it" : "them"} again.
          <div><button className="btn xs" onClick={() => onScrews(screws.filter((s) => !lost.includes(s)))}>Remove {lost.length === 1 ? "it" : "them"}</button></div>
        </div>
      )}
      <div className="typed-screw">
        <div className="field-title row tight">
          <span className="grow">Or type a position</span>
          {!box && <Info>Open a job that has its stock size, or set a custom stock under Stock in the Job tab, to measure from a corner of the stock.</Info>}
        </div>
        <label className="field">
          Measured from
          <select className="select" value={ref} onChange={(e) => setFrom(e.target.value as "zero" | Corner)}>
            <option value="zero">X0 Y0 (work zero)</option>
            {box && <option value="front-left">Stock front-left corner</option>}
            {box && <option value="front-right">Stock front-right corner</option>}
            {box && <option value="back-left">Stock back-left corner</option>}
            {box && <option value="back-right">Stock back-right corner</option>}
          </select>
        </label>
        <div className="inputs-grid n3">
          <label className="field">
            {ref === "zero" ? "X" : "In along X"} ({units})
            <NumInput value={tx} step={units === "in" ? 0.125 : 1} onChange={setTx} />
          </label>
          <label className="field">
            {ref === "zero" ? "Y" : "In along Y"} ({units})
            <NumInput value={ty} step={units === "in" ? 0.125 : 1} onChange={setTy} />
          </label>
          <label className="field">
            Keep-out dia ({units})
            <NumInput value={td} step={units === "in" ? 0.0625 : 1} min={0} onChange={(v) => v >= 0 && setTd(v)} />
          </label>
        </div>
        <button className="btn" disabled={!wco || zeroLost} onClick={addTyped}>Add screw at this position</button>
        {!wco ? <div className="hint">Connect so RouterCraft knows where work zero is.</div> : zeroLost && <div className="hint">Set the work zero again first: the controller restarted.</div>}
      </div>
      {screws.length > 0 && (
        <div className="screw-list">
          {screws.map((s) => {
            const hit = hitFor(s.id);
            return (
              <div className={`screw-row ${hit ? "hit" : ""}`} key={s.id}>
                <span className="screw-name">{s.label}</span>
                <span className="mono grow">
                  {lost.includes(s) ? "mark it again" : wco ? `X ${len(s.mx - wco[0])}  Y ${len(s.my - wco[1])}  top Z ${fmtLen(s.mz - wco[2], units, units === "in" ? 3 : 1)}${s.dia ? `  ⌀ ${fmtLen(s.dia, units, units === "in" ? 3 : 1)}` : ""}` : "connect to see position"}
                  {hit && <div className="screw-hit">Toolpath hits this at line {hit.line.toLocaleString("en-US")}</div>}
                </span>
                <button className="btn xs ghost" aria-label={`Remove ${s.label}`} onClick={() => onScrews(screws.filter((x) => x.id !== s.id))}>✕</button>
              </div>
            );
          })}
        </div>
      )}
      <div className="inputs-grid n3 keep3">
        {dia("bitDiaMm", "Bit dia")}
        {dia("headDiaMm", "Head dia")}
        {dia("extraMm", "Extra room")}
      </div>
    </>
  );
}

// ---------------------------------------------------------------- stock setup

const ORIGINS: [StockOrigin, string][] = [
  ["front-left", "Front-left corner"],
  ["front-right", "Front-right corner"],
  ["back-left", "Back-left corner"],
  ["back-right", "Back-right corner"],
  ["center", "Center"],
];

export function StockCard(p: { units: Units; prefs: Prefs; setPrefs: SetPrefs; open: boolean; onToggle: () => void }) {
  const { units, prefs, setPrefs } = p;
  const st = prefs.stock;
  const js = useJobStock();
  const set = (patch: Partial<StockPrefs>) => setPrefs((pr) => ({ stock: { ...pr.stock, ...patch } }));
  const len = (mm: number) => fmtLen(mm, units, units === "in" ? 3 : 1);
  const size = (b: { width: number; depth: number; top: number; bottom: number }) => `${len(b.width)} × ${len(b.depth)} × ${len(b.top - b.bottom)}`;
  const num = (k: "width" | "depth" | "thick", label: string) => (
    <label className="field">
      {label}
      <NumInput value={roundFor(fromMm(st[k], units), units)} step={units === "in" ? 0.125 : 1} min={0} onChange={(v) => v > 0 && set({ [k]: toMm(v, units) })} />
    </label>
  );
  const file = js.file;
  const customUsed = js.source === "custom";
  const z0 = js.box ? zeroCorner(js.box) : null;
  const fileZero = file ? zeroCorner(file) : null;
  const summary = js.box ? `${size(js.box)} · ${js.source === "file" ? "from the job" : "custom"}` : "not set";
  const cornerInfo = !js.box
    ? "Zeroing makes the spot you're on X0 Y0."
    : js.shift
      ? `Measure on the ${cornerLabel(js.corner)} corner (say a clamp is on the job's zero corner). Zero XY and Probe XYZ set X ${len(js.shift.x)} Y ${len(js.shift.y)} there, so the job still lands on the stock. The job and stock don't move.`
      : `The ${cornerLabel(js.corner)} corner is the job's X0 Y0: zeroing there works as usual. Pick another corner to measure from it instead.`;
  return (
    <Collapse open={p.open} onToggle={p.onToggle} title="Stock" summary={summary}>
      {file ? (
        <>
          <div className="stock-file row tight">
            <span className="grow"><b>Job stock:</b> {size(file)}</span>
            <Info>From the file (the stock set in CAM or Carbide Create). It changes with each job you open. The stock is drawn in the 3D view and used for the cut view, the lowest live retract height, typed screw positions and zeroing on another corner.</Info>
          </div>
          <label className="switch">
            <input type="checkbox" checked={js.override} onChange={(e) => js.setOverride(e.target.checked)} />
            Use custom size instead
          </label>
        </>
      ) : (
        <div className="row tight">
          <label className="switch grow">
            <input type="checkbox" checked={st.on} onChange={(e) => set({ on: e.target.checked })} />
            Custom stock
          </label>
          <Info>Used for G-code that doesn't say its stock size. The stock is drawn in the 3D view and used for the cut view, the lowest live retract height, typed screw positions and zeroing on another corner.</Info>
        </div>
      )}
      <fieldset className={`stock-custom ${customUsed ? "" : "dim"}`}>
        <legend>
          Custom ({units}){file && !js.override ? " · not used" : ""}{" "}
          <Info>
            {file
              ? "The job says where its zero is, so only the size changes. Enter the board you measured: zeroing on another corner uses this size."
              : "X0 Y0 and Z0: where the G-code's zero sits on the board. It doesn't change where you touch off: that's the zero corner below."}
          </Info>
        </legend>
        <div className="inputs-grid n3">
          {num("width", "Width")}
          {num("depth", "Depth")}
          {num("thick", "Thick")}
        </div>
        <div className="inputs-grid n2">
          {file ? (
            <div className="field">
              X0 Y0
              <div className="mono">{fileZero ? cornerLabel(fileZero) : "spot in the file"}</div>
            </div>
          ) : (
            <label className="field">
              X0 Y0
              <select className="select" value={st.origin} onChange={(e) => set({ origin: e.target.value as StockOrigin })}>
                {ORIGINS.map(([v, l]) => (
                  <option key={v} value={v}>{l}</option>
                ))}
              </select>
            </label>
          )}
          {file ? (
            <div className="field">
              Z0
              <div className="mono">{Math.abs(file.top) < 0.05 ? "top of the stock" : "bottom"}</div>
            </div>
          ) : (
            <label className="field">
              Z0
              <select className="select" value={st.zZero} onChange={(e) => set({ zZero: e.target.value as "top" | "bottom" })}>
                <option value="top">Stock top</option>
                <option value="bottom">Spoilboard</option>
              </select>
            </label>
          )}
        </div>
      </fieldset>
      <div className="field-title row tight">
        <span className="grow">Zero corner</span>
        <Info>{cornerInfo} Same setting as the Probe corner.</Info>
      </div>
      {js.blocked && <div className="hint"><b className="warn-text">{js.blocked}</b></div>}
      <CornerPicker small value={js.corner} onChange={js.setCorner} zeroMark={z0} label="Corner I zero X/Y on" />
      <div className="inputs-grid n2">
        <label className="field">
          <span>Wood <Info>The wood look shows in the cut view when Stock is on in the 3D view.</Info></span>
          <select className="select" value={st.wood} onChange={(e) => set({ wood: e.target.value as Wood })}>
            {WOODS.map(([v, l]) => (
              <option key={v} value={v}>{l}</option>
            ))}
          </select>
        </label>
        <label className="field">
          Grain
          <select className="select" value={st.grain} onChange={(e) => set({ grain: e.target.value as "x" | "y" })}>
            <option value="x">Along X</option>
            <option value="y">Along Y</option>
          </select>
        </label>
      </div>
      <PaintFields units={units} paint={st.paint} board={js.box} onChange={(paint) => set({ paint })} />
    </Collapse>
  );
}


/** Paint on the stock top: where a cut goes through it, the cut view shows the wood. */
function PaintFields(p: { units: Units; paint: StockPaint; board: { width: number; depth: number } | null; onChange: (v: StockPaint) => void }) {
  const { paint, units } = p;
  const [msg, setMsg] = useState<{ err: boolean; text: string } | null>(null);
  const set = (patch: Partial<StockPaint>) => p.onChange({ ...paint, ...patch });
  const areas = PAINT_AREAS[paint.layout];
  const step = paint.step;
  const misfit = step && p.board && (Math.abs(step.width - p.board.width) > 1 || Math.abs(step.depth - p.board.depth) > 1);
  const loadStep = async (f: File) => {
    setMsg(null);
    try {
      const r = await readStockStep(f.name, new Uint8Array(await f.arrayBuffer()));
      p.onChange(withStep(paint, r.step));
      setMsg({ err: false, text: r.notes.join(" ") });
    } catch (e) {
      setMsg({ err: true, text: errText(e) });
    }
  };
  return (
    <>
      <div className="inputs-grid n2">
        <label className="field">
          <span>Top <Info>Paint on the board. In the cut view (Show, Cut stock) a cut deeper than the paint shows the wood under it, so you can see every letter and line the bit will open up.</Info></span>
          <select className="select" value={paint.layout} onChange={(e) => set({ layout: e.target.value as PaintLayout })}>
            {PAINT_LAYOUTS.map(([v, l]) => (
              <option key={v} value={v}>{l}</option>
            ))}
          </select>
        </label>
        {paint.layout !== "none" && (
          <label className="field">
            <span>Paint ({units}) <Info>How thick the paint is. Any cut deeper than this shows wood.</Info></span>
            <NumInput value={roundFor(fromMm(paint.thick, units), units)} step={units === "in" ? 0.001 : 0.01} min={0} onChange={(v) => v >= 0 && set({ thick: toMm(v, units) })} />
          </label>
        )}
      </div>
      {areas.length > 0 && (
        <div className="paint-swatches">
          {areas.map((a, i) => (
            <label key={a} className="paint-swatch" title={a}>
              <input type="color" value={paint.colors[i] ?? "#888888"} onChange={(e) => { const c = [...paint.colors]; c[i] = e.target.value; set({ colors: c }); }} />
              <small>{a}</small>
            </label>
          ))}
        </div>
      )}
      {(paint.layout === "step" || paint.layout === "none") && (
        <div className="row tight wrap">
          <label className="btn sm">
            {paint.layout !== "step" ? "Load stock STEP…" : step ? "Other STEP file…" : "Choose STEP file…"}
            <input type="file" accept=".step,.stp" hidden onChange={(e) => { const f = e.target.files?.[0]; if (f) loadStep(f); e.target.value = ""; }} />
          </label>
          {paint.layout === "step" && step && <span className="hint grow">{step.name}: {step.regions.length} painted area{step.regions.length === 1 ? "" : "s"}</span>}
          <Info>A model of the board with its top faces colored (Fusion: drag appearances onto faces, then export STEP AP214 or AP242). Its front-left corner goes on the stock's front-left corner.</Info>
        </div>
      )}
      {misfit && step && p.board && (
        <div className="hint"><b className="warn-text">The STEP model is {fmtLen(step.width, units)} × {fmtLen(step.depth, units)}, the stock {fmtLen(p.board.width, units)} × {fmtLen(p.board.depth, units)}.</b> The paint is placed from the front-left corner.</div>
      )}
      {msg && <div className={`hint${msg.err ? " warn-text" : ""}`}>{msg.text}</div>}
    </>
  );
}
