// "Live adjust" in the Job panel: settings that rewrite the job's remaining lines as they are
// sent, so they can change while it runs. The controller already holds about 15 moves, so a
// change shows up a few moves later.
import { useEffect, useRef, useState } from "react";
import { api } from "../api/backend";
import type { Analysis, LiveFilterInfo } from "../api/types";
import type { MachineHandle } from "../api/useMachine";
import { fromMm, toMm, type Units } from "../format";
import { ToolInputs } from "./ToolInputs";
import { Collapse, Info } from "./ui";

type Props = { m: MachineHandle; analysis: Analysis | null; units: Units; /** stock top from Stock setup, work Z in mm */ stockTop: number };

export function LiveAdjust({ m, analysis, units, stockTop }: Props) {
  const [list, setList] = useState<LiveFilterInfo[]>([]);
  const [draft, setDraft] = useState<Record<string, Record<string, unknown>>>({});
  // Folded to one row like Stock: it is set once, if at all, and the row says what is on.
  const [open, setOpen] = useState(false);
  const timers = useRef<Record<string, number>>({});

  useEffect(() => {
    setDraft({});
    if (!analysis) return setList([]);
    // The retract floor follows the stock top (it matters when Z0 is the bottom of the stock).
    api
      .liveList()
      .then((l) => (l.some((f) => f.id === "retract") ? api.liveSet("retract", undefined, { stock_top: stockTop }) : l))
      .then(setList)
      .catch(() => setList([]));
  }, [analysis, stockTop]);

  if (!list.length) return null;

  const send = (id: string, enabled?: boolean, params?: Record<string, unknown>) =>
    m.act("Live adjust", () => api.liveSet(id, enabled, params)).then((l) => l && setList(l));
  const setParam = (f: LiveFilterInfo, k: string, v: unknown) => {
    const next = { ...(draft[f.id] ?? f.params), [k]: v };
    setDraft((d) => ({ ...d, [f.id]: next }));
    window.clearTimeout(timers.current[f.id]);
    timers.current[f.id] = window.setTimeout(() => send(f.id, undefined, next), 150);
  };
  const u = units === "in" ? "in" : "mm";
  const dec = units === "in" ? 3 : 1;

  const on = list.filter((f) => f.enabled);
  const summary = on.length
    ? on.map((f) => (f.id === "retract" ? `retract ${fromMm(Number((draft[f.id] ?? f.params).height ?? 0), units).toFixed(dec)} ${u}` : f.name.toLowerCase())).join(" · ")
    : "off";

  return (
    <Collapse title="Live adjust" summary={summary} open={open} onToggle={() => setOpen(!open)} className="live-adjust">
      <div className="live-head">
        <span className="hint grow">{m.jobActive ? "Changes the rest of the job as it runs." : "Set before Start, or while the job runs."}</span>
        <Info>Retracts already run at full rapid speed; use the Rapid 25/50/100% buttons to slow them.</Info>
      </div>
      {list.map((f) => {
        const params = draft[f.id] ?? f.params;
        return (
          <div key={f.id} className={`live-item ${f.enabled ? "on" : ""}`}>
            <div className="row tight">
              <label className="switch grow" title={f.summary}>
                <input type="checkbox" checked={f.enabled} onChange={(e) => send(f.id, e.target.checked)} />
                {f.name}
              </label>
              {f.note && <Info>{f.note}</Info>}
            </div>
            {f.id === "retract" && f.min !== undefined && f.max !== undefined ? (
              <RetractSlider
                mm={Number(params.height ?? f.file_height)}
                min={f.min}
                max={f.max}
                fileMm={f.file_height ?? f.max}
                units={units}
                onChange={(mm) => setParam(f, "height", mm)}
                label={`${fromMm(Number(params.height ?? 0), units).toFixed(dec)} ${u}`}
              />
            ) : (
              <ToolInputs inputs={f.inputs} values={params} onChange={(k, v) => setParam(f, k, v)} workPos={null} units={units} />
            )}
          </div>
        );
      })}
    </Collapse>
  );
}

function RetractSlider(p: { mm: number; min: number; max: number; fileMm: number; units: Units; onChange: (mm: number) => void; label: string }) {
  const step = p.units === "in" ? 0.01 : 0.25;
  const v = fromMm(p.mm, p.units);
  const lo = fromMm(p.min, p.units);
  const hi = fromMm(p.max, p.units);
  const clamp = (x: number) => Math.min(hi, Math.max(lo, x));
  return (
    <div className="retract-slider">
      <input
        type="range"
        min={lo}
        max={hi}
        step={step}
        value={clamp(v)}
        onChange={(e) => p.onChange(toMm(clamp(Number(e.target.value)), p.units))}
        aria-label="Retract height"
      />
      <span className="mono">{p.label}</span>
      <div className="hint" title="Lowest = a hair above the stock top and Z0. File = the retract height in the G-code.">
        min {fromMm(p.min, p.units).toFixed(p.units === "in" ? 3 : 2)} · file {fromMm(p.fileMm, p.units).toFixed(p.units === "in" ? 3 : 2)}
      </div>
    </div>
  );
}
