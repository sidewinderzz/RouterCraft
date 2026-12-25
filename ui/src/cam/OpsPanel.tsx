// The right side of the CAM page. It shows one of two things: the list (Job setup and the
// toolpaths in cutting order), or one toolpath's settings, which take the list's place until
// the back arrow is pressed. The settings are split into short pages (Cut, Passes, Tabs) so
// they fit a laptop screen without scrolling. Feeds come from the tool library for the bit
// and material.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { counted, feedUnit, fromMm, toMm, type Units } from "../format";
import type { LibTool } from "../components/JobExtras";
import { BitPicture } from "../components/BitPicture";
import { AutoIcon, Icon, Info, NumInput, WarnIcon } from "../components/ui";
import { errText } from "../api/backend";
import type { StockPaint } from "../stock";
import { readStockStep, withStep } from "../stockStep";
import { failedPath, KIND_LABEL, kindOf, LOW_RETRACT_MM, shapeBox, unionBox, type C2dTool, type CamJob, type CamOp, type GenResult } from "./model";
import { tabsOf } from "./tabs";
import { bitChanges, canRamp, feedsFor, followsLib, freesTooEarly, goodOrder, libBit, MATERIALS, OVERCUT_MM, resolveOp, stepOf } from "./feeds";

const toC2dTool = (t: LibTool): C2dTool => ({
  number: t.number ?? 0,
  name: t.name,
  diameter: t.diameter_mm,
  type: t.kind === "v" ? 2 : t.kind === "ball" ? 1 : 0,
  angle: t.kind === "v" ? (t.angle_deg ?? 90) / 2 : 0,
});

export function newOp(kind: string, bit: LibTool, job: CamJob, shapes: string[], n: number): CamOp {
  const f = feedsFor(bit, job.material);
  const base: CamOp = {
    id: `op${Date.now()}${Math.random().toString(36).slice(2, 6)}`,
    type: kind,
    name: `${KIND_LABEL[kind]} ${n}`,
    enabled: true,
    shapes,
    tool: toC2dTool(bit),
    speeds: { feedrate: f.feed_mm_min, plungerate: f.plunge_mm_min, rpm: f.rpm },
    speeds_lib: true,
    start_depth: 0,
    stepdown: f.doc_mm,
  };
  const finish = bit.finish_mm ?? 0.5;
  switch (kind) {
    case "contour":
      return { ...base, end_depth: job.stock.thickness, through: true, ofset_dir: -1, finish_allowance: finish, tab_count: 4, tab_height: 3.175, tab_width: 6.35 };
    case "pocket":
      return { ...base, end_depth: 3.175, stepover: (bit.diameter_mm * (bit.stepover_pct ?? 40)) / 100, stock_to_leave: finish };
    case "drill":
      return { ...base, end_depth: 6.35 };
    case "vcarve":
      return { ...base, end_depth: 0, stepdown: 0, stepover: 0.5 };
    case "surface":
      // 0.04 in off, back and forth along the longer side, turning round clear of the board.
      return { ...base, name: n > 1 ? `Surface ${n}` : "Surface", end_depth: 1.016, stepover: (bit.diameter_mm * (bit.stepover_pct ?? 50)) / 100, overshoot: SURFACE_OVER_MM, surface_dir: "auto", surface_pattern: "zigzag", surface_turn: "off" };
  }
  return base;
}

/** How far past the board a surfacing cut carries on unless changed (0.08 in). */
export const SURFACE_OVER_MM = 2.032;
/** The bit a new Surface toolpath starts with: the widest flat one. */
export const surfaceBit = (bits: LibTool[]) => bits.filter((b) => b.kind === "flat").sort((a, b) => b.diameter_mm - a.diameter_mm)[0];
/** A new job that surfaces a board of the given size (the job's stock). */
export function surfaceJob(job: CamJob, bits: LibTool[]): CamJob | null {
  const bit = surfaceBit(bits);
  return bit ? { ...job, name: "Surfacing", ops: [newOp("surface", bit, job, [], 1)] } : null;
}

/** The passes a Surface toolpath makes, the way gantry-cam lays them out (cam::Surface). */
export function surfacePlan(op: CamOp, job: CamJob) {
  const dia = op.tool?.diameter ?? 0;
  const over = Math.min(50, Math.max(0, Number(op.overshoot ?? SURFACE_OVER_MM)));
  const picked = unionBox(job.shapes.filter((x) => op.shapes.includes(x.id) && x.polys.some((q) => q.pts.length)).map(shapeBox));
  const w = picked ? picked.x1 - picked.x0 : job.stock.width;
  const h = picked ? picked.y1 - picked.y0 : job.stock.height;
  const alongX = op.surface_dir === "x" ? true : op.surface_dir === "y" ? false : w >= h;
  const step = Math.min(Math.max(Number(op.stepover) > 0.01 ? Number(op.stepover) : dia * 0.5, 0.05), dia * 0.9);
  const span = Math.max(0, alongX ? h : w) + over;
  const passes = Math.max(1, Math.ceil(span / step - 1e-9));
  const cut = span / passes;
  const zigzag = op.surface_pattern !== "oneway";
  const endRun = (op.surface_turn !== "edge" ? dia / 2 : 0) + over + (zigzag && passes > 1 ? cut / 2 : 0);
  return { alongX, passes, cut, endRun, sideHang: Math.max(0, dia - cut), width: w, height: h, whole: !picked };
}

type Props = {
  units: Units;
  job: CamJob;
  bits: LibTool[];
  sel: Set<string>;
  openOp: string | null;
  setOpenOp: (id: string | null) => void;
  /** Tab placing: clicks in the drawing add, slide and remove the open toolpath's tabs. */
  tabEdit: boolean;
  setTabEdit: (on: boolean) => void;
  preview: GenResult | null;
  change: (f: (j: CamJob) => CamJob, group?: string) => void;
  /** stock paint (shared with the Machine page's Stock card) */
  paint?: StockPaint;
  onPaint?: (v: StockPaint) => void;
  onMsg?: (m: { level: "info" | "error"; text: string } | null) => void;
  onAdd: (kind: string) => void;
  onUsePicked: (opId: string) => void;
  /** Make toolpaths from the shapes' depths. `depths` = how many shapes have one. */
  onAuto: () => void;
  depths: number;
  /** Open the tool library (on this bit, when given). */
  onEditBits: (bitId?: string) => void;
  /** Shown first (the picked shapes' card). */
  top?: React.ReactNode;
};

export function OpsPanel(p: Props) {
  const { job, units: u, bits, change } = p;
  const fmt = (mm: number) => +fromMm(mm, u).toFixed(u === "in" ? 4 : 2);
  const short = (mm: number) => `${+fromMm(mm, u).toFixed(u === "in" ? 3 : 1)} ${u}`;
  const setOp = (id: string, patch: Partial<CamOp>, group?: string) => change((j) => ({ ...j, ops: j.ops.map((o) => (o.id === id ? { ...o, ...patch } : o)) }), group);
  const T = job.stock.thickness;
  const changes = bitChanges(job.ops);
  const early = freesTooEarly(job.ops, T);
  const cur = job.ops.find((o) => o.id === p.openOp) ?? null;
  // The settings page last looked at, kept while stepping from one toolpath to the next.
  const [pane, setPane] = useState<Pane>("cut");
  // When the column runs out of height the rows scroll inside the list, so the add buttons
  // stay in view. The list keeps its head and foot plus about three rows; when even that
  // cannot fit (a tall Shape card above it) it stays whole and the column scrolls instead.
  const listRef = useRef<HTMLDivElement>(null);
  const fitList = () => {
    const el = listRef.current, side = el?.parentElement;
    if (!el || !side) return;
    const rows = el.querySelector<HTMLElement>(".cam-rows");
    const all = rows?.scrollHeight ?? 0;
    const fixed = [...el.children].reduce((a, c) => a + (c === rows ? 0 : (c as HTMLElement).offsetHeight), el.offsetHeight - el.clientHeight);
    const cs = getComputedStyle(side);
    const gap = parseFloat(cs.rowGap) || 0;
    const others = [...side.children].reduce((a, c) => a + (c === el ? 0 : (c as HTMLElement).offsetHeight + gap), parseFloat(cs.paddingTop) + parseFloat(cs.paddingBottom));
    const floor = fixed + Math.min(all, 150);
    el.style.minHeight = `${others + floor > side.clientHeight ? fixed + all : floor}px`;
  };
  useLayoutEffect(fitList);
  const picked = p.sel.size > 0;
  useLayoutEffect(() => {
    const el = listRef.current, side = el?.parentElement;
    if (!el || !side || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(fitList);
    [side, ...side.children, ...el.children].forEach((c) => ro.observe(c));
    return () => ro.disconnect();
  }, [cur === null, picked]);

  if (cur) {
    return (
      <div className="cam-side detail">
        <OpCard key={cur.id} op={cur} {...p} setOp={setOp} fmt={fmt} short={short} index={job.ops.indexOf(cur)} pane={pane} setPane={setPane} />
      </div>
    );
  }
  return (
    <div className="cam-side">
      {p.top}
      <JobSetup units={u} job={job} change={change} paint={p.paint} onPaint={p.onPaint} onMsg={p.onMsg} />

      <div className="cam-list" ref={listRef}>
        <div className="cam-list-head">
          <span className="cam-section-title">Toolpaths <Info>Cut from the top of the list down. Pick shapes in the drawing, then add a toolpath. Contour cuts an outline on the outside and its holes on the inside by itself. Auto makes the toolpaths from each shape's Depth (Shape card; a STEP file fills it in).</Info></span>
          <span className="muted small">{job.ops.length ? `${changes} bit change${changes === 1 ? "" : "s"}` : ""}</span>
        </div>
        {early && (
          <div className="cam-list-warn">
            <span className="grow">A cut that frees the part runs before other work. The part can shift once it's loose.</span>
            <button className="btn xs primary" onClick={() => change((j) => ({ ...j, ops: goodOrder(j.ops, j.stock.thickness) }))} title="Cut-outs last, and the fewest bit changes">Fix order</button>
          </div>
        )}
        <div className="cam-rows" role="list" aria-label="Toolpaths in cutting order">
        {job.ops.map((op, i) => {
          const k = kindOf(op.type);
          const res = p.preview?.toolpaths[i];
          const r = resolveOp(op, job, bits);
          const depth = k === "vcarve" ? ((r.end_depth ?? 0) > 0.001 ? `flat ${short(r.end_depth ?? 0)}` : "V only") : k === "surface" ? `${short((r.end_depth ?? 0) - (r.start_depth ?? 0))} off` : op.through === true ? "through" : `${short(r.end_depth ?? (r.cut_depth as number) ?? 0)} deep`;
          const side = k === "contour" ? ((op.ofset_dir ?? 0) === -1 ? "outside" : (op.ofset_dir ?? 0) === 1 ? "inside" : "on the line") : "";
          return (
            <div key={op.id} role="listitem" className={`cam-row ${op.enabled ? "" : "off"}`} onClick={() => p.setOpenOp(op.id)} title="Open this toolpath's settings">
              <input type="checkbox" checked={op.enabled} onClick={(e) => e.stopPropagation()} onChange={(e) => setOp(op.id, { enabled: e.target.checked })} title="Cut this toolpath" aria-label={`Cut ${op.name}`} />
              <span className="cam-row-num">{i + 1}</span>
              <span className="cam-row-text">
                <strong>{op.name}</strong>
                <span className="muted small">{KIND_LABEL[k] ?? k}{side ? `, ${side}` : ""} · {depth}</span>
              </span>
              {res?.status === "made" && <span className="cam-made" title="Toolpath made" aria-label="Toolpath made"><svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true"><path d="M3 7.4l2.6 2.6L11 4.4" /></svg></span>}
              {res && failedPath(res) && <span className={`cam-badge ${res.status}`} title={res.note}>{res.status}</span>}
              <span className={`cam-chip ${op.tool?.type === 2 ? "v" : ""}`} title={op.tool?.name}>{op.tool?.number ? `T${op.tool.number}` : short(op.tool?.diameter ?? 0)}</span>
              <span className="cam-row-btns">
                <button className="btn xs ghost" disabled={i === 0} onClick={(e) => { e.stopPropagation(); change((j) => { const o = [...j.ops]; [o[i - 1], o[i]] = [o[i], o[i - 1]]; return { ...j, ops: o }; }); }} title="Cut earlier" aria-label="Cut earlier">▲</button>
                <button className="btn xs ghost" disabled={i === job.ops.length - 1} onClick={(e) => { e.stopPropagation(); change((j) => { const o = [...j.ops]; [o[i + 1], o[i]] = [o[i], o[i + 1]]; return { ...j, ops: o }; }); }} title="Cut later" aria-label="Cut later">▼</button>
                <button className="btn xs ghost" onClick={(e) => { e.stopPropagation(); change((j) => ({ ...j, ops: j.ops.filter((o) => o.id !== op.id) })); }} title="Delete" aria-label="Delete">✕</button>
              </span>
            </div>
          );
        })}
        </div>
        <div className="cam-list-foot">
          {p.sel.size > 0 && <span className="muted small">{p.sel.size} picked</span>}
          <div className="row tight wrap">
            {["contour", "pocket", "drill", "vcarve"].map((kk) => (
              <button key={kk} className="btn sm" disabled={!p.sel.size} onClick={() => p.onAdd(kk)} title={p.sel.size ? `${KIND_LABEL[kk]} on the picked shapes` : "Pick shapes in the drawing first"}>+ {KIND_LABEL[kk]}</button>
            ))}
            <button className="btn sm" onClick={() => p.onAdd("surface")} title={p.sel.size ? "Flatten the top of the picked shapes' box" : "Flatten the top of the whole stock. Runs first."}>+ Surface</button>
            <button className="btn sm cam-auto" onClick={p.onAuto} title="Makes the toolpaths from each shape's depth: through shapes are cut out, shallower ones pocketed, bit-sized holes drilled. Replaces the auto toolpaths made before; ones you added yourself stay.">
              <AutoIcon />Auto{p.depths ? ` (${p.depths})` : ""}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- Job setup

function JobSetup(p: { units: Units; job: CamJob; change: Props["change"]; paint?: StockPaint; onPaint?: Props["onPaint"]; onMsg?: Props["onMsg"] }) {
  const { job, units: u, change } = p;
  // Opens by itself on a new, empty job; folds to one line after.
  const [open, setOpen] = useState(() => !job.shapes.length);
  const fmt = (mm: number) => +fromMm(mm, u).toFixed(u === "in" ? 4 : 2);
  const s = (mm: number) => +fromMm(mm, u).toFixed(u === "in" ? 3 : 1);
  const stockLen = (key: "width" | "height" | "thickness", label: string) => (
    <label className="field">
      {label} ({u})
      <NumInput value={fmt(job.stock[key])} step={u === "in" ? 0.01 : 0.1} onChange={(v) => change((j) => ({ ...j, stock: { ...j.stock, [key]: toMm(v, u) } }), `stock-${key}`)} />
    </label>
  );
  // A low retract warns once; OK hides it until the retract changes (kept in the job).
  const low = job.retract < LOW_RETRACT_MM && (job as { retract_ok?: number }).retract_ok !== job.retract;
  const ack = () => change((j) => ({ ...j, retract_ok: j.retract }) as CamJob);
  const st = job.stock;
  return (
    <div className={`cam-setup ${open ? "open" : ""} ${low ? "low" : ""}`}>
      <button className="cam-setup-head" onClick={() => setOpen(!open)} aria-expanded={open}>
        <span className="cam-setup-title"><strong>Job setup</strong><span className="cam-setup-act">{open ? "Done" : "Edit"}</span></span>
        <span className="muted small">
          {s(st.width)} × {s(st.height)} × {s(st.thickness)} {u}{job.material ? ` ${job.material}` : ""} · {st.x || st.y || st.z ? "placed by measuring" : "zero lower-left, top"} · retract {s(job.retract)} {u}
        </span>

      </button>
      {low && (
        <div className="cam-note">
          <WarnIcon />
          <span className="grow" title={`Clamps or screws taller than ${s(job.retract)} ${u} will be hit.`}>Retract is low ({s(job.retract)} {u})</span>
          <button className="btn xs ghost" onClick={ack}>OK</button>
        </div>
      )}
      {open && (
        <div className="cam-setup-body">
          <div className="cam-grid">
            {stockLen("width", "Width")}
            {stockLen("height", "Height")}
            {stockLen("thickness", "Thickness")}
          </div>
          {(st.x || st.y || st.z) ? (
            <div className="row tight small muted">
              <span className="grow">Corner at X {s(st.x ?? 0)} Y {s(st.y ?? 0)}, top at Z {s(st.z ?? 0)} <Info>This board was marked where it lies on the Machine page, so the toolpaths are sent to that spot and the work zero stays where it is. The drawing here still starts at the board's lower-left corner.</Info></span>
              <button className="btn xs ghost" onClick={() => change((j) => ({ ...j, stock: { width: j.stock.width, height: j.stock.height, thickness: j.stock.thickness } }))} title="Put the board's lower-left corner and top back on X0 Y0 Z0">Back to X0 Y0</button>
            </div>
          ) : null}
          {p.paint && p.onPaint && <StockStepRow units={u} paint={p.paint} onPaint={p.onPaint} change={change} onMsg={p.onMsg} />}
          <div className="cam-grid two">
            <label className="field">
              <span>Material <Info>Each bit's feeds and speeds for this material come from the tool library.</Info></span>
              <select className="select" value={job.material || ""} onChange={(e) => change((j) => ({ ...j, material: e.target.value }))}>
                <option value="">Not set</option>
                {MATERIALS.map((m) => <option key={m} value={m}>{m}</option>)}
                {job.material && !(MATERIALS as readonly string[]).includes(job.material) && <option value={job.material}>{job.material}</option>}
              </select>
            </label>
            <label className="field">
              <span>Retract ({u}) <Info>Every move between cuts goes up to this height, then across. RouterCraft checks the G-code for any lower rapid before loading. X/Y zero is the stock's lower-left corner and Z zero its top; on the Machine page you can zero on any corner.</Info></span>
              <NumInput value={fmt(job.retract)} step={u === "in" ? 0.05 : 1} onChange={(v) => change((j) => ({ ...j, retract: toMm(v, u) }), "retract")} aria-label="Retract height" />
            </label>
          </div>
        </div>
      )}
    </div>
  );
}

/** Stock from a STEP model: its size becomes the job's stock, its coloured top the stock paint. */
function StockStepRow(p: { units: Units; paint: StockPaint; onPaint: (v: StockPaint) => void; change: Props["change"]; onMsg?: Props["onMsg"] }) {
  const step = p.paint.layout === "step" ? p.paint.step : null;
  const load = async (f: File) => {
    try {
      const r = await readStockStep(f.name, new Uint8Array(await f.arrayBuffer()));
      p.onPaint(withStep(p.paint, r.step));
      const [w, d, t] = r.size;
      p.change((j) => ({ ...j, stock: { ...j.stock, width: w, height: d, thickness: t } }), "stock-step");
      p.onMsg?.({ level: "info", text: `Stock from ${f.name}: ${r.notes.join(" ")} The stock size is set from it.` });
    } catch (e) {
      p.onMsg?.({ level: "error", text: `${f.name}: ${errText(e)}` });
    }
  };
  return (
    <div className="row tight wrap">
      <label className="btn sm">
        {step ? "Other stock STEP…" : "Stock from STEP…"}
        <input type="file" accept=".step,.stp" hidden onChange={(e) => { const f = e.target.files?.[0]; if (f) load(f); e.target.value = ""; }} />
      </label>
      {step && <span className="muted small grow">{step.name}: {step.regions.length} painted area{step.regions.length === 1 ? "" : "s"}</span>}
      <Info>A STEP model of the board with its top faces colored (export STEP AP214 or AP242). Its size becomes the stock size, and the colors paint the stock in the 3D result and on the Machine page. Name it stock.step and put it in a zip with the G-code to load it with the job.</Info>
    </div>
  );
}

// ---------------------------------------------------------------- the picked toolpath

/** The pages a toolpath's settings are split into. */
type Pane = "cut" | "passes" | "tabs";

function OpCard(p: Props & { op: CamOp; setOp: (id: string, patch: Partial<CamOp>, group?: string) => void; fmt: (mm: number) => number; short: (mm: number) => string; index: number; pane: Pane; setPane: (v: Pane) => void }) {
  const { op, job, bits, units: u, setOp, fmt, short } = p;
  const k = kindOf(op.type);
  const lb = libBit(op, bits);
  const lib = followsLib(op, bits);
  const r = resolveOp(op, job, bits);
  const res = p.preview?.toolpaths[p.index];
  const len = (mm: number | undefined, on: (mm: number) => void, label: string, disabled = false) => (
    <label className="field">
      {label} ({u})
      <NumInput value={fmt(mm ?? 0)} step={u === "in" ? 0.01 : 0.1} disabled={disabled} onChange={(v) => on(toMm(v, u))} />
    </label>
  );
  const feed = (mmMin: number, on: (v: number) => void, label: string) => (
    <label className="field">
      {label} ({feedUnit(u)})
      <NumInput value={+fromMm(mmMin, u).toFixed(1)} disabled={lib} onChange={(v) => on(toMm(v, u))} />
    </label>
  );
  const pickBit = (id: string) => {
    const b = bits.find((x) => x.id === id);
    if (!b) return;
    const f = feedsFor(b, job.material);
    // Another bit, another depth per pass: one typed for the bit before doesn't stay.
    const patch: Partial<CamOp> = { tool: toC2dTool(b), stepdown: f.doc_mm, depth_per_pass: f.doc_mm, stepdown_lib: undefined };
    if (!lib) patch.speeds = { feedrate: f.feed_mm_min, plungerate: f.plunge_mm_min, rpm: f.rpm };
    if (op.speeds_lib === undefined) patch.speeds_lib = true;
    if (k === "pocket") Object.assign(patch, { stepover: (b.diameter_mm * (b.stepover_pct ?? 40)) / 100, stock_to_leave: b.finish_mm ?? 0.5 });
    if (k === "contour") patch.finish_allowance = b.finish_mm ?? 0.5;
    if (k === "surface") patch.stepover = (b.diameter_mm * (b.stepover_pct ?? 50)) / 100;
    setOp(op.id, patch);
  };
  const canThrough = k === "contour" || k === "pocket" || k === "drill" || k === "cutout";
  const through = op.through === true;
  const depth = r.end_depth ?? (r.cut_depth as number) ?? 0;
  const dpp = stepOf(r);
  const passes = dpp > 0 ? Math.max(1, Math.ceil((depth - (r.start_depth ?? 0)) / dpp - 1e-9)) : 1;
  const bitName = op.tool?.name || `${short(op.tool?.diameter ?? 0)} bit`;
  // Pockets cut their first ring (and its ramp) with the whole bit: slower, same as gantry-cam's Feeds::with_slot_for.
  const dia = op.tool?.diameter ?? 0;
  const so = Number(r.stepover ?? 0);
  const slotFeed = k === "pocket" && dia > 0 && so > 0 && so < dia ? Math.max(r.speeds.feedrate * so / dia, r.speeds.feedrate * 0.3, Math.min(r.speeds.plungerate, r.speeds.feedrate)) : 0;
  const slotNote = slotFeed > 0 && slotFeed < r.speeds.feedrate - 0.5 ? ` (full-width first ring and ramp at ${+fromMm(slotFeed, u).toFixed(1)} ${feedUnit(u)})` : "";
  const sp = k === "surface" ? surfacePlan(r, job) : null;
  const summary = sp
    ? `${sp.whole ? "The whole stock" : "The picked shapes' box"} (${short(sp.width)} × ${short(sp.height)}): ${sp.passes} pass${sp.passes === 1 ? "" : "es"} along ${sp.alongX ? "X" : "Y"}, each ${short(sp.cut)} wide, ${passes} level${passes === 1 ? "" : "s"}, at ${+fromMm(r.speeds.feedrate, u).toFixed(1)} ${feedUnit(u)}. Leave ${short(sp.endRun + dia / 2)} clear past each end and ${short(sp.sideHang)} off the ${sp.alongX ? "front" : "left"} side.`
    : k === "vcarve"
    ? `V-carve with the ${bitName}${depth > 0.001 ? `, flat floors at ${short(depth)}` : ""}, ${dpp > 0.05 ? `at most ${short(dpp)} per pass` : "in one pass"}, at ${+fromMm(r.speeds.feedrate, u).toFixed(1)} ${feedUnit(u)}.`
    : `${KIND_LABEL[k] ?? k} with the ${bitName}, ${short(depth)} deep in ${passes} pass${passes === 1 ? "" : "es"} at ${+fromMm(r.speeds.feedrate, u).toFixed(1)} ${feedUnit(u)}${canRamp(op) ? ((r.enable_ramping || k === "cutout") && Number(r.ramp_angle ?? 0) > 0.5 ? `, ramping in at ${+Number(r.ramp_angle).toFixed(1)}°` : ", plunging straight in") : ""}${slotNote}.`;
  // A drill has one extra number, so it needs no second page.
  const panes: [Pane, string][] = [["cut", "Cut"]];
  if (k !== "drill") panes.push(["passes", "Passes"]);
  // Every tab this toolpath leaves: the ones placed by hand, and the automatic ones elsewhere.
  const tabs = k === "contour" ? tabsOf(op, job) : null;
  const tabTotal = tabs ? [...tabs.values()].reduce((a, t) => a + t.pts.length, 0) : 0;
  if (k === "contour") panes.push(["tabs", tabTotal > 0 ? `Tabs (${tabTotal})` : "Tabs"]);
  const pane = panes.some(([id]) => id === p.pane) ? p.pane : "cut";
  // Placing tabs belongs to the Tabs page: turning to another page ends it.
  const { tabEdit, setTabEdit } = p;
  useEffect(() => {
    if (pane !== "tabs" && tabEdit) setTabEdit(false);
  }, [pane, tabEdit, setTabEdit]);
  const step = (d: number) => { const o = job.ops[p.index + d]; if (o) p.setOpenOp(o.id); };
  const startDepth = len(op.start_depth, (v) => setOp(op.id, { start_depth: v }, `sd-${op.id}`), "Start depth");
  return (
    <div className="cam-opcard">
      <div className="cam-opcard-head">
        <button className="btn sm ghost icon" onClick={() => p.setOpenOp(null)} title="Back to the toolpath list" aria-label="Back to the toolpath list"><Icon name="back" size={16} /></button>
        <input className="input" value={op.name} onChange={(e) => setOp(op.id, { name: e.target.value }, `name-${op.id}`)} aria-label="Toolpath name" />
        <span className="cam-step">
          <button className="btn xs ghost icon" disabled={p.index === 0} onClick={() => step(-1)} title="The toolpath cut before this one" aria-label="Previous toolpath"><Icon name="left" /></button>
          <span className="muted small" title="Place in the cutting order">{p.index + 1} of {job.ops.length}</span>
          <button className="btn xs ghost icon" disabled={p.index === job.ops.length - 1} onClick={() => step(1)} title="The toolpath cut after this one" aria-label="Next toolpath"><Icon name="right" /></button>
        </span>
      </div>
      {(!op.enabled || (!lib && lb && op.speeds_lib === false)) && (
        <div className="row tight">
          {!op.enabled && <span className="cam-tag off" title="Unticked in the toolpath list, so it is left out of the G-code">Not cut</span>}
          {!lib && lb && op.speeds_lib === false && <span className="cam-tag">feeds edited</span>}
        </div>
      )}
      {panes.length > 1 && (
        <div className="seg cam-seg cam-panes" role="tablist" aria-label="Toolpath settings">
          {panes.map(([id, label]) => <button key={id} role="tab" aria-selected={pane === id} className={pane === id ? "on" : ""} onClick={() => p.setPane(id)}>{label}</button>)}
        </div>
      )}

      {pane === "cut" && (
        <>
          <div className="cam-bitrow">
            <BitPicture bit={lb ?? { kind: op.tool?.type === 2 ? "v" : op.tool?.type === 1 ? "ball" : "flat", diameter_mm: op.tool?.diameter ?? 6.35, angle_deg: (op.tool?.angle ?? 45) * 2 }} size={44} />
            <div className="field">
              <span className="cam-bitrow-label">
                <label htmlFor={`bit-${op.id}`}>Bit</label>
                <button className="btn xs ghost" onClick={() => p.onEditBits(lb?.id)} title="Open the tool library: add bits, change their feeds for each material">Edit bits…</button>
              </span>
              <select id={`bit-${op.id}`} className="select" value={lb?.id ?? ""} onChange={(e) => pickBit(e.target.value)}>
                {!lb && <option value="">{op.tool?.name || "From the design"}</option>}
                {bits.filter((b) => (k === "vcarve" ? b.kind === "v" : k === "surface" ? b.kind === "flat" : true)).map((b) => <option key={b.id} value={b.id}>{b.number ? `T${b.number} ` : ""}{b.name}</option>)}
              </select>
            </div>
          </div>

          {k === "contour" && (
            <div className="seg cam-seg">
              {([[-1, "Outside"], [1, "Inside"], [0, "On the line"]] as const).map(([d, l]) => (
                <button key={d} className={(op.ofset_dir ?? 0) === d ? "on" : ""} onClick={() => setOp(op.id, { ofset_dir: d })}>{l}</button>
              ))}
            </div>
          )}

          <div className="cam-depthrow">
            {k === "vcarve"
              ? len(op.end_depth, (v) => setOp(op.id, { end_depth: v }, `ed-${op.id}`), "Flat depth (0 = none)")
              : k === "surface"
              ? len(depth - (op.start_depth ?? 0), (v) => setOp(op.id, { end_depth: (op.start_depth ?? 0) + v }, `ed-${op.id}`), "Take off")
              : len(depth, (v) => setOp(op.id, { end_depth: v, cut_depth: v, through: false }, `ed-${op.id}`), "Depth", through)}
            {len(dpp, (v) => setOp(op.id, { stepdown: v, depth_per_pass: v, stepdown_lib: false }, `dp-${op.id}`), k === "drill" ? "Peck depth" : k === "vcarve" ? "Max depth per pass" : "Depth per pass")}
            {canThrough && (
              <button className={`btn sm ${through ? "primary" : ""}`} aria-pressed={through} onClick={() => setOp(op.id, through ? { through: false, end_depth: job.stock.thickness, cut_depth: job.stock.thickness } : { through: true })} title={`Cut through the stock plus ${short(OVERCUT_MM)} into the spoilboard. Follows the stock thickness.`}>Through</button>
            )}
          </div>
          {k === "surface" && <SurfaceOptions op={op} setOp={setOp} />}
          {(canRamp(op) || k === "drill") && (
            <div className="cam-grid">
              {canRamp(op) && (
                <label className="field">
                  <span>Ramp in (°) <Info>Goes into the stock on a slope along the cut instead of straight down. The angle is from flat, so a small number is a long gentle slope. 0 plunges straight down. Each bit's own angle is set in the tool library.</Info></span>
                  <NumInput value={+(r.enable_ramping || k === "cutout" ? Number(r.ramp_angle ?? 0) : 0).toFixed(1)} step={0.5} min={0} onChange={(v) => setOp(op.id, { ramp_lib: false, ramp_deg: Math.max(0, v) }, `rd-${op.id}`)} aria-label="Ramp in angle" />
                </label>
              )}
              {canRamp(op) && (
                <span className="small muted cam-ramp-src">
                  {op.ramp_lib === false
                    ? lb ? <button className="btn xs ghost" onClick={() => setOp(op.id, { ramp_lib: true })}>Use the bit's ({+(lb.ramp_deg ?? 0).toFixed(1)}°)</button> : ""
                    : lb && typeof lb.ramp_deg === "number" ? `Ramp from ${lb.number ? `T${lb.number}` : "the bit"}` : ""}
                </span>
              )}
              {k === "drill" && startDepth}
            </div>
          )}

          <div className={`cam-feeds ${lib ? "lib" : ""}`}>
            <div className="cam-feeds-head">
              <span className="small muted">
                {lib && lb ? <>Feeds from {lb.number ? `T${lb.number}` : lb.name}{!job.material ? "" : feedsFor(lb, job.material).fromMaterial ? ` for ${job.material}` : ` (none set for ${job.material})`}</> : lb ? "This toolpath's own feeds" : "Feeds from the design (bit not in the library)"}
              </span>
              {lb && (
                <label className="row tight small">
                  <input type="checkbox" checked={!lib} onChange={(e) => setOp(op.id, e.target.checked ? { speeds_lib: false, speeds: { ...r.speeds } } : { speeds_lib: true })} /> Override
                </label>
              )}
            </div>
            <div className="cam-grid">
              {feed(r.speeds.feedrate, (v) => setOp(op.id, { speeds: { ...op.speeds, feedrate: v } }, `f-${op.id}`), "Feed")}
              {feed(r.speeds.plungerate, (v) => setOp(op.id, { speeds: { ...op.speeds, plungerate: v } }, `pl-${op.id}`), "Plunge")}
              <label className="field">RPM<NumInput value={r.speeds.rpm} step={500} disabled={lib} onChange={(v) => setOp(op.id, { speeds: { ...op.speeds, rpm: v } }, `rpm-${op.id}`)} /></label>
            </div>
          </div>

          <div className="small">{summary}</div>
          <div className="row tight">
            <span className="muted small grow" title={res?.note}>{k === "surface" ? (op.shapes.length ? `Box around ${counted(op.shapes.length, "shape")}` : "Whole stock") : counted(op.shapes.length, "shape")}{res && k !== "surface" ? ` · ${res.note}` : ""}</span>
            {k === "surface" && op.shapes.length > 0 && <button className="btn xs ghost" onClick={() => setOp(op.id, { shapes: [] })}>Whole stock</button>}
            <button className="btn xs" disabled={!p.sel.size} onClick={() => p.onUsePicked(op.id)} title="Use the shapes picked in the drawing">Use picked shapes</button>
          </div>
        </>
      )}

      {pane === "passes" && (
        <div className="cam-op-body">
          <div className="cam-grid">
            {startDepth}
            {(k === "pocket" || k === "surface") && len(op.stepover, (v) => setOp(op.id, { stepover: v }, `so-${op.id}`), "Stepover")}
            {k === "surface" && len(Number(op.overshoot ?? SURFACE_OVER_MM), (v) => setOp(op.id, { overshoot: Math.max(0, v) }, `ov-${op.id}`), "Past the edges")}
            {k === "surface" && len(Number(op.finish_pass ?? 0), (v) => setOp(op.id, { finish_pass: Math.max(0, v) }, `fp-${op.id}`), "Light last pass")}
            {k === "pocket" && len(op.stock_to_leave, (v) => setOp(op.id, { stock_to_leave: v }, `stl-${op.id}`), "Finish pass (wall)")}
            {k === "contour" && (op.ofset_dir ?? 0) !== 0 && len(op.finish_allowance, (v) => setOp(op.id, { finish_allowance: v }, `fa-${op.id}`), "Finish pass")}
          </div>
          {(k === "contour" || k === "pocket" || k === "cutout") && (
            <Direction
              op={op}
              setOp={setOp}
              finish={k === "pocket" ? (op.stock_to_leave ?? 0) > 0.01 : k === "contour" ? (op.ofset_dir ?? 0) !== 0 && (op.finish_allowance ?? 0) > 0.001 : !!op.enable_finish_allowance}
            />
          )}
          {k === "vcarve" && <VCarveExtra op={op} clearStep={r.stepdown_pocket as number | undefined} material={job.material} bits={bits} units={u} setOp={setOp} len={len} />}
        </div>
      )}

      {pane === "tabs" && tabs && (() => {
        const placed = [...tabs.values()].filter((t) => !t.auto);
        const nPlaced = placed.reduce((a, t) => a + t.pts.length, 0);
        const off = !(Number(op.tab_height ?? 0) > 0);
        return (
          <div className="cam-op-body">
            <div className="cam-grid">
              <label className="field">
                <span>Per shape <Info>This many tabs are spaced evenly round each closed shape. A tab is a short bridge of stock left at the bottom of the cut, so the part stays put until you cut it free. 0 leaves none. A shape with tabs you placed yourself keeps those instead.</Info></span>
                <NumInput value={op.tab_count ?? 0} step={1} min={0} onChange={(v) => setOp(op.id, { tab_count: Math.max(0, Math.round(v)) }, `tc-${op.id}`)} aria-label="Tabs per shape" />
              </label>
              {len(op.tab_width, (v) => setOp(op.id, { tab_width: Math.max(0, v) }, `tw-${op.id}`), "Length")}
              {len(op.tab_height, (v) => setOp(op.id, { tab_height: Math.max(0, v) }, `th-${op.id}`), "Thickness")}
            </div>
            <div className="cam-dir">
              <div className="cam-dir-row">
                <span className="small muted">Sides <Info>Ramped: the bit climbs onto each tab and back down on a 45° slope. It never stops to plunge beside a tab, and the tab is stronger at its foot. Square: straight up and straight back down.</Info></span>
                <div className="seg xs">
                  <button className={op.tab_square !== true ? "on" : ""} onClick={() => setOp(op.id, { tab_square: false })}>Ramped</button>
                  <button className={op.tab_square === true ? "on" : ""} onClick={() => setOp(op.id, { tab_square: true })}>Square</button>
                </div>
              </div>
            </div>
            <div className="row tight cam-tabrow">
              <button className={`btn sm ${tabEdit ? "primary" : ""}`} aria-pressed={tabEdit} disabled={off || !tabs.size} onClick={() => setTabEdit(!tabEdit)} title={off ? "Give the tabs a thickness first" : !tabs.size ? "This toolpath has no closed shape to put a tab on" : undefined}>{tabEdit ? "Done placing" : "Place tabs"}</button>
              <Info>Click an outline to add a tab. Drag a tab to slide it along. Click a tab to remove it. A shape with tabs of its own stops using the automatic ones.</Info>
              <span className="muted small grow">{nPlaced ? `${nPlaced} placed${placed.length > 1 ? ` on ${placed.length} shapes` : ""}` : tabEdit ? "Click an outline" : ""}</span>
              {nPlaced > 0 && <button className="btn xs ghost" onClick={() => p.change((j) => ({ ...j, shapes: j.shapes.map((x) => (op.shapes.includes(x.id) && x.tabs.length ? { ...x, tabs: [] } : x)) }))} title="Remove the tabs placed by hand on this toolpath's shapes. They go back to the automatic ones.">Automatic again</button>}
            </div>
          </div>
        );
      })()}
    </div>
  );
}

// ---------------------------------------------------------------- Surface: how the passes run

function SurfaceOptions(p: { op: CamOp; setOp: (id: string, patch: Partial<CamOp>) => void }) {
  const { op } = p;
  const row = (label: string, key: string, cur: string, choices: [string, string][], info: string) => (
    <div className="cam-dir-row">
      <span className="small muted">{label} <Info>{info}</Info></span>
      <div className="seg xs">
        {choices.map(([v, l]) => <button key={v} className={cur === v ? "on" : ""} onClick={() => p.setOp(op.id, { [key]: v })}>{l}</button>)}
      </div>
    </div>
  );
  return (
    <div className="cam-dir">
      {row("Passes", "surface_dir", (op.surface_dir as string) ?? "auto", [["auto", "Long side"], ["x", "Along X"], ["y", "Along Y"]], "Along the longer side makes the fewest turns. Along the grain leaves the cleanest surface.")}
      {row("Pattern", "surface_pattern", (op.surface_pattern as string) ?? "zigzag", [["zigzag", "Back and forth"], ["oneway", "One way"]], "Back and forth never lifts: passes are joined by a half-circle, so the bit doesn't stop to turn. One way cuts every pass in the same direction and lifts to come back: slower, for wood that tears when cut both ways.")}
      {row("Turns", "surface_turn", (op.surface_turn as string) ?? "off", [["off", "Off the board"], ["edge", "At the edge"]], "Off the board: the bit runs right off each end before it turns, and comes down beside the board, so nothing burns. Needs the room given below. At the edge: the bit's center stops just past the edge, for when a stop or clamp stands at the ends.")}
    </div>
  );
}

// ---------------------------------------------------------------- V-carve: flat bottoms

function VCarveExtra(p: {
  op: CamOp;
  /** The clearing bit's depth per pass, from the library unless it was typed. */
  clearStep: number | undefined;
  material: string;
  bits: LibTool[];
  units: Units;
  setOp: (id: string, patch: Partial<CamOp>, group?: string) => void;
  len: (mm: number | undefined, on: (mm: number) => void, label: string) => JSX.Element;
}) {
  const { op, bits, units: u } = p;
  const half = op.tool?.angle ?? 45;
  const cone = op.tool?.type === 2 && half > 0 ? (op.tool.diameter / 2) / Math.tan((half * Math.PI) / 180) : 0;
  const fmt = (mm: number) => `${+fromMm(mm, u).toFixed(u === "in" ? 3 : 2)} ${u}`;
  const flat = (op.end_depth ?? 0) > 0.001;
  const floorStep = (op.stepover ?? 0) > 0.01 ? (op.stepover as number) : 0.5;
  const ridge = floorStep / 2 / Math.tan((half * Math.PI) / 180);
  const pocketOn = !!op.pocket_enabled;
  const pt = op.tool_pocket as C2dTool | undefined;
  const ptId = libBit({ tool: pt }, bits)?.id ?? "";
  const pick = (id: string) => {
    const b = bits.find((x) => x.id === id);
    if (!b) return;
    const f = feedsFor(b, p.material);
    p.setOp(op.id, {
      pocket_enabled: true,
      tool_pocket: toC2dTool(b),
      speeds_pocket: { feedrate: f.feed_mm_min, plungerate: f.plunge_mm_min, rpm: f.rpm },
      stepover_pocket: (b.diameter_mm * (b.stepover_pct ?? 40)) / 100,
      stepdown_pocket: f.doc_mm,
      stepdown_pocket_lib: true,
    });
  };
  return (
    <div className="cam-vcarve">
      <div className="small muted">
        V-carve{cone > 0 ? ` · up to ${fmt(cone)} deep` : ""}{" "}
        <Info>
          {cone > 0 ? `This V-bit can go ${fmt(cone)} deep (as wide as the bit). ` : ""}
          {flat
            ? "Where a shape is wider than the V reaches at the flat depth, the floor is cut flat."
            : "With no flat depth the V goes as deep as each shape is wide (pointed bottom everywhere)."}
        </Info>
      </div>
      {flat && (
        <>
          <div className="cam-dir-row" title="Direction the V-bit traces the walls of the flat areas.">
            <span className="small muted">Flat-area walls</span>
            <div className="seg xs">
              <button className={op.finish_climb === false ? "on" : ""} onClick={() => p.setOp(op.id, { finish_climb: false })}>Conventional</button>
              <button className={op.finish_climb !== false ? "on" : ""} onClick={() => p.setOp(op.id, { finish_climb: true })}>Climb</button>
            </div>
          </div>
          <label className="row tight small">
            <input type="checkbox" checked={pocketOn} onChange={(e) => (e.target.checked ? pick(ptId || bits.find((b) => b.kind !== "v")?.id || "") : p.setOp(op.id, { pocket_enabled: false }))} />
            <span title="Faster on big letters">Clear flat areas with a flat bit first</span>
          </label>
          {pocketOn ? (
            <div className="cam-grid">
              <label className="field">
                Clearing bit
                <select className="select" value={ptId} onChange={(e) => pick(e.target.value)}>
                  {!ptId && <option value="">{pt?.name || "Pick a bit"}</option>}
                  {bits.filter((b) => b.kind !== "v").map((b) => <option key={b.id} value={b.id}>{b.number ? `T${b.number} ` : ""}{b.name}</option>)}
                </select>
              </label>
              {p.len(op.stepover_pocket as number | undefined, (v) => p.setOp(op.id, { stepover_pocket: v }, `sop-${op.id}`), "Stepover")}
              {p.len(p.clearStep, (v) => p.setOp(op.id, { stepdown_pocket: v, stepdown_pocket_lib: false }, `sdp-${op.id}`), "Depth per pass")}
            </div>
          ) : null}
          <div className="cam-grid">{p.len(op.stepover, (v) => p.setOp(op.id, { stepover: v }, `so-${op.id}`), pocketOn ? "V-bit corner stepover" : "V-bit floor stepover")}</div>
          <div className="small muted">
            Ridges about {fmt(ridge)} high{" "}
            <Info>
              {pocketOn ? "The V-bit's point cleans the floor corners the clearing bit can't reach. " : "The V-bit's point clears the flat floor in side-by-side passes. "}
              A pointed bit leaves small ridges between passes: about {fmt(ridge)} high at this stepover. A smaller stepover is smoother and slower.
            </Info>
          </div>
        </>
      )}
    </div>
  );
}

// ---------------------------------------------------------------- cut direction

/** Roughing direction (Carbide's `climb`, off = conventional) and the finish pass's direction
 *  (RouterCraft's `finish_climb`, on unless set false). */
function Direction(p: { op: CamOp; setOp: (id: string, patch: Partial<CamOp>) => void; finish: boolean }) {
  const { op } = p;
  const rough = !!op.climb;
  const fin = op.finish_climb !== false;
  const seg = (on: boolean, set: (v: boolean) => void) => (
    <div className="seg xs">
      <button className={!on ? "on" : ""} onClick={() => set(false)}>Conventional</button>
      <button className={on ? "on" : ""} onClick={() => set(true)}>Climb</button>
    </div>
  );
  return (
    <div className="cam-dir">
      <div className="cam-dir-row" title="Conventional pushes against the bit's spin: steadier when taking a lot, the usual choice on a Shapeoko.">
        <span className="small muted">Cut direction</span>
        {seg(rough, (v) => p.setOp(op.id, { climb: v }))}
      </div>
      {p.finish && (
        <div className="cam-dir-row" title="Climb on a light finish pass leaves the cleanest wall, especially with an upcut bit.">
          <span className="small muted">Finish pass</span>
          {seg(fin, (v) => p.setOp(op.id, { finish_climb: v }))}
        </div>
      )}
    </div>
  );
}
