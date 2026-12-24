import { api } from "../api/backend";
import type { MachineHandle } from "../api/useMachine";
import { closeCam } from "../cam/model";
import { moment, ownHold, ownMove, stopButton } from "../keys";
import { project } from "../project/store";
import { stopJob } from "./JobPanel";

/**
 * How far the job is, with Pause and Stop, for where the job panel can't be seen: the CAM and
 * Notes pages (`bar`, in the top bar) and the Machine page with its right side folded away.
 */
export function JobStrip({ m, bar }: { m: MachineHandle; bar?: boolean }) {
  const k = moment(m);
  const st = m.job.state;
  const running = st === "running";
  const own = ownMove(k) || k.state === "Home";
  const held = ownHold(k);
  if (!m.connected || !(m.jobActive || (bar && (own || held)))) return null;
  const total = m.job.total || m.analysis?.lines || 0;
  const pct = total > 0 ? Math.min(100, (m.job.acked / total) * 100) : 0;
  const name = m.job.name ?? m.analysis?.name ?? "Job";
  // What needs the Machine page is shown there, not carried on with from here.
  const look = !!bar && (st === "tool_change" || st === "error_paused") && !held;
  const says = st === "tool_change" ? "Change bit" : st === "error_paused" ? "Stopped on an error" : m.jobActive ? `${pct.toFixed(1)}%` : held ? "On hold" : k.state === "Home" ? "Homing" : "Moving";
  // Each button keeps its place: a second click on Pause must not land on Resume.
  const buttons = (
    <>
      {look ? (
        <button key="show" className="btn go" onClick={() => { closeCam(); project.toggle(false); }}>Show</button>
      ) : (
        <button key="resume" className="btn go" disabled={running || own} onClick={() => m.act("Resume", api.jobResume)}>Resume</button>
      )}
      <button className="btn warn" disabled={!running && !ownMove(k)} onClick={() => m.act("Pause", api.jobPause)}>Pause</button>
      <button className="btn danger" disabled={!stopButton(k)} onClick={() => stopJob(m)}>Stop</button>
    </>
  );
  if (bar)
    return (
      <div className="job-mini" role="group" aria-label="Job" title={m.jobActive ? name : undefined}>
        <span className="mono">{says}</span>
        {buttons}
      </div>
    );
  return (
    <div className="panel job-strip" role="group" aria-label="Job">
      <span className="filename grow" title={name}>{name}</span>
      <span className="mono job-strip-pct">{pct.toFixed(1)}%</span>
      {buttons}
      <div className="progress"><div style={{ width: `${pct}%` }} className={running ? "" : "hold"} /></div>
    </div>
  );
}
