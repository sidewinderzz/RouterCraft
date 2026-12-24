// Floating "Surface a board" helper on the Machine page. Not a modal, so jogging keeps working
// while it is open. The board is typed in, or marked where it lies by jogging the bit over its
// corners; the surfacing job is then made around those marks without touching the work zero
// (the job's stock carries where the board is: CamJob.stock x, y, z).
import { useEffect, useMemo, useState } from "react";
import { call, errText } from "../api/backend";
import { store, type MachineHandle } from "../api/useMachine";
import { resolveJob } from "../cam/feeds";
import { blankJob, failedPath, openCam, toolLib, type CamJob, type GenResult } from "../cam/model";
import { newOp, surfaceBit, surfacePlan } from "../cam/OpsPanel";
import { stillThere } from "../bed";
import { fmtLen, fromMm, roundFor, toMm, type Units } from "../format";
import { CornerPicker, type Corner } from "./CornerPicker";
import { queue } from "./jobQueue";
import type { LibTool } from "./JobExtras";
import { Info, NumInput } from "./ui";

/** A corner: where the machine stood, so a zero that is set between two marks doesn't matter. */
type Mark = { x: number; y: number; z: number; place?: string | null };
type Props = {
  m: MachineHandle;
  units: Units;
  /** the stock already set on the Machine page, to start from */
  start: { width: number; depth: number; thick: number } | null;
  onClose: () => void;
};

/** Marks closer together than this (mm) across the board don't make a board. */
const MIN_SPAN = 5;
/** Taken off below the lowest corner when the corners were touched (0.01 in). */
const SKIM_MM = 0.254;

/** The board a set of marks describes: the box around them, and the highest and lowest touch. */
export function boardFromMarks(marks: Mark[]) {
  if (marks.length < 2) return null;
  const xs = marks.map((p) => p.x), ys = marks.map((p) => p.y), zs = marks.map((p) => p.z);
  const b = { x: Math.min(...xs), y: Math.min(...ys), width: Math.max(...xs) - Math.min(...xs), depth: Math.max(...ys) - Math.min(...ys), high: Math.max(...zs), low: Math.min(...zs) };
  return b.width >= MIN_SPAN && b.depth >= MIN_SPAN ? b : null;
}

export function SurfaceBoard({ m, units, start, onClose }: Props) {
  const [mode, setMode] = useState<"typed" | "marks">("typed");
  const [size, setSize] = useState({ width: start?.width ?? 304.8, depth: start?.depth ?? 304.8 });
  const [corner, setCorner] = useState<Corner>("front-left");
  const [marks, setMarks] = useState<Mark[]>([]);
  const [touched, setTouched] = useState(false);
  const [bits, setBits] = useState<LibTool[]>([]);
  const [bitId, setBitId] = useState("");
  const [take, setTake] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  useEffect(() => {
    toolLib().then((l) => { setBits(l); setBitId((id) => id || surfaceBit(l)?.id || ""); }).catch((e) => setErr(errText(e)));
  }, []);

  const { mpos, wco } = m.status ?? {};
  const canMark = !!mpos && m.idle && !m.jobActive;
  const gone = marks.some((k) => !stillThere(k, m.safety));
  useEffect(() => {
    if (!gone) return;
    setMarks((l) => l.filter((k) => stillThere(k, m.safety)));
    setErr(`${m.safety?.homed ? "The machine was homed" : "The controller restarted"}, so the corners marked before that are gone. Mark them again.`);
  }, [gone, m.safety]);
  const flat = bits.filter((b) => b.kind === "flat");
  const bit = flat.find((b) => b.id === bitId);
  const marked = boardFromMarks(marks);
  const spread = mode === "marks" && touched && marked ? marked.high - marked.low : 0;
  const depth = take ?? (spread > 0 ? spread + SKIM_MM : 1.016);
  const len = (mm: number) => fmtLen(mm, units, units === "in" ? 3 : 1);

  const job = useMemo<CamJob | null>(() => {
    if (!bit) return null;
    const box = mode === "typed"
      ? { x: corner.endsWith("right") ? -size.width : 0, y: corner.startsWith("back") ? -size.depth : 0, z: 0, width: size.width, depth: size.depth }
      : marked && wco && { x: marked.x - wco[0], y: marked.y - wco[1], z: touched ? marked.high - wco[2] : 0, width: marked.width, depth: marked.depth };
    if (!box || !(box.width > 0 && box.depth > 0)) return null;
    const base: CamJob = { ...blankJob(), name: "Surfacing", stock: { width: box.width, height: box.depth, thickness: start?.thick ?? 19.05, x: box.x, y: box.y, z: box.z } };
    return { ...base, ops: [{ ...newOp("surface", bit, base, [], 1), end_depth: depth }] };
  }, [bit, mode, corner, size.width, size.depth, marked?.x, marked?.y, marked?.width, marked?.depth, marked?.high, wco?.[0], wco?.[1], wco?.[2], touched, depth, start?.thick]); // eslint-disable-line react-hooks/exhaustive-deps
  const plan = job ? surfacePlan(job.ops[0], job) : null;

  const load = async () => {
    if (!job) return;
    setBusy(true);
    setErr("");
    try {
      const r = await call<GenResult>("cam_generate", { job: resolveJob(job, bits), load: true });
      const bad = r.toolpaths.find(failedPath);
      if (bad || !r.analysis) return setErr(bad ? bad.note : "Nothing was made.");
      queue.clear(); // this job takes the place of the files that were loaded
      store.setAnalysis(r.analysis);
      store.toast("info", `Surfacing loaded: ${len(job.stock.width)} × ${len(job.stock.height)}, ${len(depth)} off with ${bit!.name}.`);
      onClose();
    } catch (e) {
      setErr(errText(e));
    } finally {
      setBusy(false);
    }
  };

  const num = (label: string, k: "width" | "depth") => (
    <label className="field">
      {label}
      <NumInput value={roundFor(fromMm(size[k], units), units)} step={units === "in" ? 0.125 : 1} min={0} onChange={(v) => v > 0 && setSize((s) => ({ ...s, [k]: toMm(v, units) }))} />
    </label>
  );

  return (
    <div className="float-card surface-card" role="dialog" aria-label="Surface a board">
      <div className="dialog-head">
        <h2>Surface a board</h2>
        <button className="btn icon ghost" onClick={onClose} aria-label="Close">✕</button>
      </div>
      <div className="seg full">
        <button className={mode === "typed" ? "on" : ""} onClick={() => setMode("typed")}>Type the size</button>
        <button className={mode === "marks" ? "on" : ""} onClick={() => setMode("marks")}>Mark the corners</button>
      </div>

      {mode === "typed" ? (
        <>
          <div className="grid2">
            {num(`Width X (${units})`, "width")}
            {num(`Depth Y (${units})`, "depth")}
          </div>
          <div className="row tight">
            <CornerPicker small value={corner} onChange={setCorner} zeroMark={corner} label="Corner at X0 Y0" />
            <span className="small muted grow">X0 Y0 is the {corner.replace("-", " ")} corner, Z0 the top. <Info>The board is taken from the work zero as it is now. Zero X and Y on that corner and Z on the top of the board first (on its highest spot if it isn't flat).</Info></span>
          </div>
        </>
      ) : (
        <>
          <div className="row tight">
            <button className="btn grow" disabled={!canMark} onClick={() => { if (!mpos) return; setErr(""); setMarks((l) => [...l, { x: mpos[0], y: mpos[1], z: mpos[2], place: m.safety?.place }]); }}>Mark corner {marks.length + 1}</button>
            <button className="btn ghost" disabled={!marks.length} onClick={() => setMarks((l) => l.slice(0, -1))}>Undo</button>
            <Info>Jog the center of the bit over a corner of the board and mark it. Two opposite corners are enough. Mark all four when the board lies crooked: the cut covers the box around every mark. The work zero isn't changed.</Info>
          </div>
          <label className="switch">
            <input type="checkbox" checked={touched} onChange={(e) => { setTouched(e.target.checked); setTake(null); }} />
            Bit touched the wood at each mark
            <Info>Lower the bit until it just touches the board at every corner you mark. The highest mark is then taken as the top, wherever Z zero is, and the depth is set to reach a little below the lowest one. Left off, the top is the current Z0.</Info>
          </label>
          <div className={marked ? "tool-note" : "hint"}>
            {marked ? (
              <>
                <div className="mono">{len(marked.width)} × {len(marked.depth)} · {marks.length} marks</div>
                {touched && <div>Corners differ by <b>{len(spread)}</b> in height.</div>}
              </>
            ) : marks.length ? `${marks.length} mark${marks.length > 1 ? "s" : ""}. Mark the opposite corner.` : "No marks yet."}
          </div>
        </>
      )}

      <div className="grid2">
        <label className="field">
          Bit
          <select className="input" value={bitId} onChange={(e) => setBitId(e.target.value)}>
            {!flat.length && <option value="">No flat bit</option>}
            {flat.map((b) => <option key={b.id} value={b.id}>{b.name}</option>)}
          </select>
        </label>
        <label className="field">
          Take off ({units})
          <NumInput value={roundFor(fromMm(depth, units), units)} step={units === "in" ? 0.005 : 0.1} min={0} onChange={(v) => v > 0 && setTake(toMm(v, units))} />
        </label>
      </div>

      {plan && job && (
        <div className="small muted">
          {plan.passes} passes along {plan.alongX ? "X" : "Y"}, back and forth. The bit runs {len(plan.endRun)} past each end.{" "}
          <Info>The passes run along the longer side and turn round off the board, so the bit never stops in the wood. The first pass hangs off the side so it only cuts one pass width. Keep clamps and stops clear of that strip, or open it in CAM to turn at the edge, run one way or change the direction.</Info>
        </div>
      )}
      {spread > 0 && depth < spread && <div className="warning">Less than the {len(spread)} the corners differ by: the low corner won't clean up.</div>}
      {err && <div className="warning">{err}</div>}
      <div className="row">
        <span className="grow" />
        <button className="btn" disabled={!job} onClick={() => { if (job) { openCam({ job, whole: true }); onClose(); } }}>Open in CAM</button>
        <button className="btn primary" disabled={!job || busy || m.jobActive} onClick={load}>{busy ? <span className="spin" /> : null}Load toolpath</button>
      </div>
    </div>
  );
}
