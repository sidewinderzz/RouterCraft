// Guided calibration wizards (like gSender's): square the gantry, and calibrate steps/mm.
// Rust does the maths and the moves (calib_* commands, gantry-core/src/calibrate.rs);
// every move goes through the travel guard, and $100-$102 are only written after a firmware backup.
import { useEffect, useRef, useState } from "react";
import { api, errText } from "../api/backend";
import type { MachineHandle } from "../api/useMachine";
import { fromMm, roundFor, toMm, type Units } from "../format";
import { confirmDialog, Dialog, NumInput, WarnIcon } from "./ui";

type Tab = "square" | "steps";
const AX = ["X", "Y", "Z"] as const;

/** How far an axis can go (mm), when the controller has said so. */
const travelOf = (m: MachineHandle, axis: number): number | null => {
  const r = m.safety?.range?.[axis];
  return r ? r[1] - r[0] : null;
};
/** A length to start with: `usual`, or the round 10 mm that leaves room on a smaller machine. */
const startLen = (m: MachineHandle, axis: number, usual: number) => Math.min(usual, Math.max(10, Math.floor(((travelOf(m, axis) ?? Infinity) * 0.6) / 10) * 10));

/** Wait until the block we just sent has finished. Resolves true when it ran to the end. */
async function waitBlock(before: number): Promise<boolean> {
  const t0 = Date.now();
  while (Date.now() - t0 < 10 * 60_000) {
    await new Promise((r) => setTimeout(r, 300));
    const s = await api.calibStatus();
    if (!s.connected) return false;
    if (s.blocks_done > before && !s.block_running) return s.last_block_ok;
  }
  return false;
}

export function CalibrateDialog({ m, units, onClose }: { m: MachineHandle; units: Units; onClose: () => void }) {
  const [tab, setTab] = useState<Tab>("square");
  return (
    <Dialog title="Calibrate machine" onClose={onClose} wide footer={<button className="btn" onClick={onClose}>Close</button>}>
      <div className="tabs" role="tablist">
        {([["square", "Square the gantry"], ["steps", "Steps per mm"]] as [Tab, string][]).map(([k, l]) => (
          <button key={k} role="tab" aria-selected={tab === k} className={tab === k ? "on" : ""} onClick={() => setTab(k)}>{l}</button>
        ))}
      </div>
      <div className="tab-body calib">
        {tab === "square" ? <SquareWizard m={m} units={units} /> : <StepsWizard m={m} units={units} />}
      </div>
    </Dialog>
  );
}

function Step({ n, title, on, done, children }: { n: number; title: string; on: boolean; done?: boolean; children: React.ReactNode }) {
  return (
    <div className={`calib-step ${on ? "on" : ""} ${done ? "done" : ""}`}>
      <div className="calib-step-head"><span className="calib-n">{done ? "✓" : n}</span>{title}</div>
      {on && <div className="calib-step-body">{children}</div>}
    </div>
  );
}

function Len({ label, mm, set, units, help }: { label: string; mm: number; set: (mm: number) => void; units: Units; help?: string }) {
  return (
    <label className="field">
      {label} ({units})
      <NumInput value={roundFor(fromMm(mm, units), units)} step={units === "in" ? 0.001 : 0.1} min={0} onChange={(v) => set(toMm(v, units))} />
      {help && <span className="hint">{help}</span>}
    </label>
  );
}

const fmt = (mm: number, u: Units, d?: number) => `${fromMm(mm, u).toFixed(d ?? (u === "in" ? 3 : 2))} ${u}`;

// ---------------------------------------------------------------- squaring

type SquareResult = { angle_deg: number; diag_diff: number; drift_per_m: number; adjust_mm: number; direction: string; verdict: string; message: string; warnings: string[] };

function SquareWizard({ m, units }: { m: MachineHandle; units: Units }) {
  const [step, setStep] = useState(1);
  const [w, setW] = useState(() => startLen(m, 0, 400));
  const [h, setH] = useState(() => startLen(m, 1, 400));
  const [depth, setDepth] = useState(0.5);
  const [spindle, setSpindle] = useState(false);
  const [d1, setD1] = useState(0);
  const [d2, setD2] = useState(0);
  const [wm, setWm] = useState(0);
  const [hm, setHm] = useState(0);
  // Until it is typed: a little more than the bit can travel (the backend fills in the same).
  const [typedSpan, setSpan] = useState<number | null>(null);
  const travelX = travelOf(m, 0);
  const span = typedSpan ?? (travelX ? travelX + 50 : 0);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [res, setRes] = useState<SquareResult | null>(null);
  const plan = { width: w, height: h, depth, spindle };

  const mark = async () => {
    setErr(null);
    try {
      const preview = await api.calibSquareRun({ ...plan, go: false });
      const ok = await confirmDialog({
        title: "Mark the four corners?",
        body: `The machine will make four small marks in a ${fmt(w, units, 1)} × ${fmt(h, units, 1)} rectangle, starting right where the bit is now, then come back above the first mark.`,
        caution: spindle ? "The spindle will turn on. Keep hands clear and wear eye protection." : "The spindle stays off. Use a V-bit, a pen in a holder, or a scribe.",
        gcode: preview.lines.join("\n"),
        confirmLabel: "Mark corners",
        tone: "go",
      });
      if (!ok) return;
      setBusy(true);
      const before = (await api.calibStatus()).blocks_done;
      await api.calibSquareRun({ ...plan, go: true });
      const done = await waitBlock(before);
      if (done) setStep(3);
      else setErr("The marking didn't finish (see the console). Nothing was changed.");
    } catch (e) {
      setErr(errText(e));
    } finally {
      setBusy(false);
    }
  };

  const solve = async () => {
    setErr(null);
    try {
      setRes(await api.calibSquareSolve({ diag_fl_br: d1, diag_fr_bl: d2, width: w, height: h, width_measured: wm, height_measured: hm, gantry_span: typedSpan ?? 0 }));
      setStep(4);
    } catch (e) {
      setErr(errText(e));
    }
  };

  return (
    <div className="calib-steps">
      <Step n={1} title="Get ready" on={step === 1} done={step > 1}>
        <ul className="calib-list">
          {m.safety?.homing_enabled !== false && <li>Home the machine.</li>}
          <li>Put a V-bit (or a pen or scribe) in. Tape paper or a flat scrap sheet on the bed.</li>
          <li>Jog to the <b>front-left</b> of where the rectangle should go, and lower the bit until it <b>just touches</b> the surface.</li>
        </ul>
        <button className="btn primary" disabled={!m.idle} onClick={() => setStep(2)}>I'm ready</button>
        {!m.idle && <div className="hint">Connect and let the machine sit idle first.</div>}
      </Step>

      <Step n={2} title="Mark the corners" on={step === 2} done={step > 2}>
        <div className="hint">Bigger is more accurate. Use the biggest rectangle that fits your scrap.</div>
        <div className="inputs-grid">
          <Len label="Width (X)" mm={w} set={setW} units={units} />
          <Len label="Depth (Y)" mm={h} set={setH} units={units} />
          <Len label="Mark depth" mm={depth} set={setDepth} units={units} help="0 for a pen" />
        </div>
        <label className="row"><input type="checkbox" checked={spindle} onChange={(e) => setSpindle(e.target.checked)} /> Turn the spindle on for the marks</label>
        <div className="row">
          <button className="btn ghost" onClick={() => setStep(1)}>Back</button>
          <button className="btn primary" disabled={busy || !m.idle} onClick={mark}>{busy ? <span className="spin" /> : null}{busy ? "Marking…" : "Mark corners"}</button>
        </div>
      </Step>

      <Step n={3} title="Measure the diagonals" on={step === 3} done={step > 3}>
        <div className="calib-measure">
          <SquareDiagram />
          <div className="calib-inputs">
            <div className="hint">Measure corner to corner, mark center to mark center, as accurately as you can (a steel rule or tape, read at the same spot both times).</div>
            <Len label="Front-left ↔ back-right (blue)" mm={d1} set={setD1} units={units} />
            <Len label="Front-right ↔ back-left (orange)" mm={d2} set={setD2} units={units} />
            <details>
              <summary>More (optional)</summary>
              <Len label="Front edge measured" mm={wm} set={setWm} units={units} help="Checks X steps/mm too" />
              <Len label="Left edge measured" mm={hm} set={setHm} units={units} help="Checks Y steps/mm too" />
              <Len label="Gantry span (left rail to right rail)" mm={span} set={setSpan} units={units} help="Rough is fine; it only scales the adjustment" />
            </details>
          </div>
        </div>
        <div className="row">
          <button className="btn ghost" onClick={() => setStep(2)}>Mark again</button>
          <button className="btn primary" disabled={!(d1 > 0 && d2 > 0)} onClick={solve}>Work it out</button>
        </div>
      </Step>

      <Step n={4} title="Result" on={step === 4}>
        {res && (
          <>
            <div className={`calib-result ${res.verdict}`}>
              <div className="calib-big">{res.verdict === "good" ? "Square ✓" : res.verdict === "ok" ? "Close enough" : "Needs adjusting"}</div>
              <div>{res.message.replace(/(\d+(?:\.\d+)?) mm/g, (_, n) => fmt(Number(n), units))}</div>
            </div>
            <div className="calib-figures mono">
              <span>Diagonals differ: {fmt(Math.abs(res.diag_diff), units)}</span>
              <span>Out of square: {Math.abs(res.angle_deg).toFixed(3)}°</span>
              <span>Drift: {fmt(Math.abs(res.drift_per_m), units)} per {units === "in" ? "39.4 in" : "1000 mm"} of Y</span>
            </div>
            {res.verdict !== "good" && (
              <div className="hint">
                How to move it: if your machine squares itself when homing, shift the right-side Y homing sensor by that amount. Otherwise,
                with the motors off, loosen the right Y motor's pulley (or coupler), move that end of the gantry, and tighten it again.
                Check your machine's manual for the exact parts.
              </div>
            )}
            {res.warnings.map((x) => <div key={x} className="warning"><WarnIcon /> {x}</div>)}
            <div className="row">
              <button className="btn" onClick={() => { setStep(1); setRes(null); setD1(0); setD2(0); }}>Run it again</button>
            </div>
          </>
        )}
      </Step>
      {err && <div className="warning" role="alert"><WarnIcon /> {err}</div>}
    </div>
  );
}

function SquareDiagram() {
  return (
    <svg className="calib-diagram" viewBox="0 0 160 150" aria-label="Rectangle with the two diagonals">
      <text x="80" y="12" textAnchor="middle" className="lbl">back</text>
      <text x="80" y="146" textAnchor="middle" className="lbl">front (you)</text>
      <rect x="30" y="25" width="100" height="100" className="edge" />
      <line x1="30" y1="125" x2="130" y2="25" className="d1" />
      <line x1="130" y1="125" x2="30" y2="25" className="d2" />
      {[[30, 125, "1"], [130, 125, "2"], [130, 25, "3"], [30, 25, "4"]].map(([x, y, t]) => (
        <g key={String(t)}>
          <circle cx={Number(x)} cy={Number(y)} r="7" className="pt" />
          <text x={Number(x)} y={Number(y) + 3.5} textAnchor="middle" className="ptl">{t}</text>
        </g>
      ))}
    </svg>
  );
}

// ---------------------------------------------------------------- steps per mm

type StepsResult = { key: string; old: number; new: number; change_pct: number; message: string; warnings: string[] };

function StepsWizard({ m, units }: { m: MachineHandle; units: Units }) {
  const [axis, setAxis] = useState(0);
  const [dist, setDist] = useState(() => startLen(m, 0, 300));
  const [step, setStep] = useState(1);
  const [moved, setMoved] = useState(0); // signed, commanded
  const [measured, setMeasured] = useState(0);
  const [res, setRes] = useState<StepsResult | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [saved, setSaved] = useState<string | null>(null);
  const [current, setCurrent] = useState<(number | null)[]>([null, null, null]);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    api.calibStatus().then((s) => alive.current && setCurrent(s.steps)).catch(() => {});
    return () => void (alive.current = false);
  }, [saved]);

  const pickAxis = (a: number) => {
    setAxis(a);
    setDist(startLen(m, a, a === 2 ? 50 : 300));
    setStep(1);
    setRes(null);
    setSaved(null);
    setErr(null);
  };

  const run = async (fn: () => Promise<void>) => {
    setErr(null);
    setBusy(true);
    try {
      await fn();
    } catch (e) {
      setErr(errText(e));
    } finally {
      setBusy(false);
    }
  };

  const move = () =>
    run(async () => {
      const args = { axis, distance: dist, feed: axis === 2 ? 300 : 1000 };
      const p = await api.calibStepsRun({ ...args, go: false });
      const dir = axis === 2 ? "down" : p.distance > 0 ? (axis === 0 ? "right" : "toward the back") : axis === 0 ? "left" : "toward the front";
      const ok = await confirmDialog({ title: `Move ${AX[axis]} ${fmt(Math.abs(p.distance), units, 1)} ${dir}?`, gcode: p.lines.join("\n"), confirmLabel: "Move", tone: "go" });
      if (!ok) return;
      const before = (await api.calibStatus()).blocks_done;
      const r = await api.calibStepsRun({ ...args, go: true });
      if (await waitBlock(before)) {
        setMoved(r.distance);
        setMeasured(Math.abs(r.distance));
        setStep(3);
      } else setErr("The move didn't finish (see the console).");
    });

  const solve = () =>
    run(async () => {
      setRes(await api.calibStepsSolve({ axis, commanded: moved, measured }));
      setStep(4);
    });

  const save = () =>
    run(async () => {
      if (!res) return;
      const ok = await confirmDialog({
        title: `Save ${res.key} = ${res.new.toFixed(3)}?`,
        body: `RouterCraft backs up all firmware settings first, then writes ${res.key} (now ${res.old}). You can restore the backup from Settings > Firmware.`,
        confirmLabel: "Back up and save",
        tone: "primary",
      });
      if (!ok) return;
      const r = await api.calibStepsApply({ axis, value: res.new });
      setSaved(`${r.key} is now ${r.value.toFixed(3)} (was ${r.old}). Backup saved as ${r.backup}. ${m.safety?.homing_enabled === false ? "Set your zero again" : "Home the machine again"}, then run this once more to check.`);
      m.toast("info", `${r.key} saved. Backup: ${r.backup}`);
    });

  const back = () =>
    run(async () => {
      const before = (await api.calibStatus()).blocks_done;
      await api.calibMove({ axis, by: -moved, feed: axis === 2 ? 300 : 1000 });
      await waitBlock(before);
    });

  const AxisInfo = ({ a }: { a: number }) => <span className="mono">${100 + a} = {current[a] ?? "?"}</span>;

  return (
    <div className="calib-steps">
      <div className="row calib-axes">
        {AX.map((a, i) => (
          <button key={a} className={`btn ${axis === i ? "primary" : ""}`} onClick={() => pickAxis(i)}>{a} <AxisInfo a={i} /></button>
        ))}
      </div>

      <Step n={1} title="Set up a measurement" on={step === 1} done={step > 1}>
        <ul className="calib-list">
          {m.safety?.homing_enabled !== false && <li>Home the machine.</li>}
          {axis === 2 ? (
            <li>Put a dial indicator or calipers against the Z carriage, or lower the bit onto a gauge block and note the reading.</li>
          ) : (
            <li>Clamp a steel rule along {AX[axis]}, or make a mark under the bit tip. You'll measure how far the bit moves.</li>
          )}
          <li>Longer moves are more accurate: use the longest your ruler covers.</li>
        </ul>
        <div className="inputs-grid">
          <Len label="Move distance" mm={dist} set={setDist} units={units} />
        </div>
        <button className="btn primary" disabled={!m.idle} onClick={() => setStep(2)}>Next</button>
      </Step>

      <Step n={2} title={`Move ${AX[axis]}`} on={step === 2} done={step > 2}>
        <div className="hint">Note exactly where the bit (or indicator) is now. Then let the machine move.</div>
        <div className="row">
          <button className="btn ghost" onClick={() => setStep(1)}>Back</button>
          <button className="btn primary" disabled={busy || !m.idle} onClick={move}>{busy ? <span className="spin" /> : null}Move {fmt(dist, units, 1)}</button>
        </div>
      </Step>

      <Step n={3} title="How far did it really move?" on={step === 3} done={step > 3}>
        <div className="hint">The machine was told to move {fmt(Math.abs(moved), units, 2)}. Measure the real distance.</div>
        <div className="inputs-grid">
          <Len label="Measured distance" mm={measured} set={setMeasured} units={units} />
        </div>
        <div className="row">
          <button className="btn ghost" disabled={busy} onClick={back}>Move back to start</button>
          <button className="btn primary" disabled={busy || !(measured > 0)} onClick={solve}>Work it out</button>
        </div>
      </Step>

      <Step n={4} title="Save the new setting" on={step === 4}>
        {res && (
          <>
            <div className="calib-result ok">
              <div>{res.message}</div>
              <div className="calib-figures mono">
                <span>{res.key}: {res.old} → {res.new.toFixed(3)}</span>
                <span>Change: {res.change_pct >= 0 ? "+" : ""}{res.change_pct.toFixed(2)}%</span>
              </div>
            </div>
            {res.warnings.map((x) => <div key={x} className="warning"><WarnIcon /> {x}</div>)}
            {saved ? (
              <div className="tool-note">{saved}</div>
            ) : (
              <div className="row">
                <button className="btn ghost" disabled={busy} onClick={back}>Move back to start</button>
                <button className="btn primary" disabled={busy || Math.abs(res.new - res.old) < 0.0005} onClick={save}>Back up and save {res.key}</button>
              </div>
            )}
            <div className="row"><button className="btn" onClick={() => pickAxis(axis)}>Start over</button></div>
          </>
        )}
      </Step>
      {err && <div className="warning" role="alert"><WarnIcon /> {err}</div>}
    </div>
  );
}
