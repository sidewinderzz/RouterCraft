import { api } from "../api/backend";
import type { RealtimeOp } from "../api/types";
import type { MachineHandle } from "../api/useMachine";
import { feedUnit, fmtCoord, fmtFeed, fmtLen, type Units } from "../format";
import { useJobStock } from "../jobstock";
import { cornerLabel, stockPoints } from "../stock";
import { Info, Menu, MenuItem } from "./ui";

const AXES = ["X", "Y", "Z"] as const;
const WCS = ["G54", "G55", "G56", "G57", "G58", "G59"];

export function DroPanel({ m, units, onUnits }: { m: MachineHandle; units: Units; onUnits: (u: Units) => void }) {
  const { status, act } = m;
  const idle = m.idle;
  const wcs = m.modal?.wcs ?? "G54";
  // Zeroing is allowed at a tool change (re-zero Z after swapping the bit).
  const canMove = idle && (!m.jobActive || m.job.state === "tool_change");
  // Measuring on another corner than the job's zero: give that corner its job X/Y instead of 0.
  const { shift, blocked, box, source } = useJobStock();
  const points = stockPoints(box);
  const canXY = canMove && !blocked;
  const val = { x: shift?.x ?? 0, y: shift?.y ?? 0, z: 0 };
  const zero = (axes: "X" | "Y" | "Z" | "XY" | "XYZ", label: string) => act(label, () => (shift && axes !== "Z" ? api.setZero(axes, val) : api.setZero(axes)));
  const at = (k: "x" | "y") => fmtLen(val[k], units, units === "in" ? 3 : 2);

  return (
    <section className="panel">
      <div className="panel-head">
        <span className="panel-title">Position</span>
        <div className="row tight">
          <div className="seg xs" role="group" aria-label="Units">
            {(["mm", "in"] as Units[]).map((u) => (
              <button key={u} className={units === u ? "on" : ""} onClick={() => onUnits(u)} title={u === "in" ? "Show inches" : "Show millimeters"}>
                {u}
              </button>
            ))}
          </div>
          <select
            className="select xs"
            value={wcs}
            disabled={!canMove}
            onChange={(e) => act("Set WCS", () => api.setWcs(e.target.value))}
            aria-label="Work coordinate system"
            title="Work coordinate system"
          >
            {WCS.map((w) => (
              <option key={w}>{w}</option>
            ))}
          </select>
        </div>
      </div>
      <div className="dro">
        {AXES.map((a, i) => (
          <div className="dro-row" key={a}>
            <span className={`dro-axis ${a.toLowerCase()}`}>{a}</span>
            <div className="dro-val" title="Big: from the zero of your work. Small: from the machine's own zero, the home corner.">
              <div className="w">{fmtCoord(status?.wpos[i], units)}</div>
              <div className="m">{fmtCoord(status?.mpos[i], units)}</div>
            </div>
            <button className="btn sm" disabled={a === "Z" ? !canMove : !canXY} onClick={() => zero(a, `Zero ${a}`)} title={blocked && a !== "Z" ? blocked : shift && a !== "Z" ? `Bit on the stock's ${cornerLabel(shift.corner)} corner: sets work ${a} to ${at(a === "X" ? "x" : "y")} here, so ${a}0 stays on the job's zero` : `Set work ${a} to zero here (G10 L20 P0)`}>
              Zero
            </button>
          </div>
        ))}
      </div>
      <div className="grid3">
        <button className="btn sm" disabled={!canXY} title={blocked ?? undefined} onClick={() => zero("XY", "Zero XY")}>Zero XY</button>
        <button className="btn sm" disabled={!canXY} title={blocked ?? undefined} onClick={() => zero("XYZ", "Zero all")}>Zero all</button>
        {/* Go to XY0, with the stock corners on the ▾ beside it (they used to be their own row). */}
        <div className="split-btn">
          <button className="btn sm goto0" disabled={!canMove} onClick={() => act("Go to X0 Y0", () => api.gotoZero("XY"))} title="Lift Z 2 in (no higher than the top), then move to work X0 Y0">Go to XY0</button>
          <Menu
            className="btn sm goto-corner"
            disabled={!canMove || !points.length}
            title={!points.length ? "Go to a stock corner: set the stock size (Stock, Job tab) or open a job that has one" : "Go to a stock corner or the center (lifts Z 2 in first)"}
            label={<span className="caret">▾</span>}
          >
            {(close) => (
              <>
                {points.map((pt) => (
                  <MenuItem key={pt.id} onClick={() => { close(); act(`Go to ${pt.label.toLowerCase()}`, () => api.moveXy(pt.x, pt.y)); }} hint={`X ${fmtLen(pt.x, units, units === "in" ? 3 : 1)} Y ${fmtLen(pt.y, units, units === "in" ? 3 : 1)}`}>
                    {pt.arrow} {pt.label}
                  </MenuItem>
                ))}
              </>
            )}
          </Menu>
        </div>
      </div>
      {blocked && <div className="hint zero-from warn" title={blocked}>X/Y zero off: {blocked}</div>}
      {shift && (
        <div className="hint zero-from row tight">
          <span className="grow">Zero corner: <b>{cornerLabel(shift.corner)}</b> (X {at("x")} Y {at("y")})</span>
          <Info>
            Zeroing on the stock's {cornerLabel(shift.corner)} corner: Zero XY sets X {at("x")} Y {at("y")} there, so X0 Y0 stays on the job's zero.
            {box && <> Uses the {source === "file" ? "job's (CAM)" : "custom"} stock size, {fmtLen(box.width, units, units === "in" ? 3 : 1)} × {fmtLen(box.depth, units, units === "in" ? 3 : 1)}: check it matches your board.</>}
            {" "}Change it under Stock in the Job tab, or the Probe corner.
          </Info>
        </div>
      )}
      <div className="readline mono">
        <span><i>Feed</i> {fmtFeed(status?.feed ?? 0, units)} <small>{feedUnit(units)}</small></span>
        <span><i>RPM</i> {Math.round(status?.spindle ?? 0)}</span>
      </div>
    </section>
  );
}

/** Feed, rapid and spindle overrides. Shown in the Job panel while a job runs. */
export function Overrides({ m, feeds, units, waiting }: { m: MachineHandle; /** slowest and fastest cutting feed in the file, mm/min */ feeds?: [number, number]; units?: Units; /** the job hasn't started yet */ waiting?: boolean }) {
  const ov = m.status?.ov ?? [100, 100, 100];
  const at = (f: number) => fmtFeed((f * ov[0]) / 100, units ?? "mm");
  const rt = (op: RealtimeOp) => m.act("Override", () => api.realtime(op));
  return (
    <div className="ovr" role="group" aria-label="Speed overrides">
      <OvRow label="Feed" pct={ov[0]} disabled={!m.connected}
        onReset={() => rt("feed_100")} ops={[["−10", "feed_minus10"], ["−1", "feed_minus1"], ["+1", "feed_plus1"], ["+10", "feed_plus10"]]} rt={rt} />
      {feeds && units && feeds[1] > 0 && ov[0] !== 100 && (
        <div className="hint ov-note changed" title={`The file says ${feeds[0] === feeds[1] ? fmtFeed(feeds[1], units) : `${fmtFeed(feeds[0], units)} to ${fmtFeed(feeds[1], units)}`} ${feedUnit(units)}`}>
          {waiting ? "Starts at" : "Cutting at"} {feeds[0] === feeds[1] ? at(feeds[1]) : `${at(feeds[0])}–${at(feeds[1])}`} {feedUnit(units)}
        </div>
      )}
      <div className="ov-row">
        <span className="ov-k">Rapid</span>
        <span className={`ov-pct ${ov[1] !== 100 ? "changed" : ""}`}>{ov[1]}%</span>
        <div className="ov-btns">
          {([["25%", "rapid_25"], ["50%", "rapid_50"], ["100%", "rapid_100"]] as const).map(([l, op]) => (
            <button key={op} className={`btn xs ${ov[1] === parseInt(l) ? "active" : ""}`} disabled={!m.connected} onClick={() => rt(op)}>{l}</button>
          ))}
        </div>
      </div>
      <OvRow label="Spindle" pct={ov[2]} disabled={!m.connected}
        onReset={() => rt("spindle_100")} ops={[["−10", "spindle_minus10"], ["−1", "spindle_minus1"], ["+1", "spindle_plus1"], ["+10", "spindle_plus10"]]} rt={rt} />
    </div>
  );
}

function OvRow(p: { label: string; pct: number; disabled: boolean; onReset: () => void; ops: [string, RealtimeOp][]; rt: (op: RealtimeOp) => void }) {
  return (
    <div className="ov-row">
      <span className="ov-k">{p.label}</span>
      <button className={`ov-pct ${p.pct !== 100 ? "changed" : ""}`} onClick={p.onReset} disabled={p.disabled} title="Reset to 100%">{p.pct}%</button>
      <div className="ov-btns">
        {p.ops.map(([l, op]) => (
          <button key={op} className="btn xs" disabled={p.disabled} onClick={() => p.rt(op)}>{l}</button>
        ))}
      </div>
    </div>
  );
}
