// Renders a tool's declared inputs (ToolInfo.inputs) generically.
import type { ToolInput, Vec3 } from "../api/types";
import { fmtLen, type Units } from "../format";
import { NumInput } from "./ui";

export function defaultsFor(inputs: ToolInput[]): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const i of inputs) {
    if (i.default !== undefined) out[i.id] = i.default;
    else if (i.type === "number") out[i.id] = 0;
    else if (i.type === "bool") out[i.id] = false;
    else if (i.type === "select") out[i.id] = i.options?.[0] ?? "";
    else if (i.type === "text") out[i.id] = "";
    else out[i.id] = null;
  }
  return out;
}

type Props = {
  inputs: ToolInput[];
  values: Record<string, unknown>;
  onChange: (id: string, v: unknown) => void;
  /** current work position (mm) for position inputs, null when unknown */
  workPos: Vec3 | null;
  units: Units;
  disabled?: boolean;
};

/** Lengths (mm) and feeds (mm/min) are stored in mm; show them in the user's units. */
export function shownUnit(unit: string | undefined, u: Units) {
  if (u === "in" && unit === "mm") return "in";
  if (u === "in" && unit === "mm/min") return "in/min";
  return unit ?? "";
}
export function toShown(v: number, unit: string | undefined, u: Units) {
  if (u !== "in" || (unit !== "mm" && unit !== "mm/min")) return v;
  return Number((v / 25.4).toFixed(unit === "mm" ? 4 : 1));
}
function fromShown(v: number, unit: string | undefined, u: Units) {
  if (u !== "in" || (unit !== "mm" && unit !== "mm/min")) return v;
  return v * 25.4;
}
function stepFor(unit: string | undefined, u: Units) {
  if (unit === "mm/min") return u === "in" ? 1 : 10;
  if (unit === "mm") return u === "in" ? 0.01 : 0.1;
  if (unit === "in") return 0.01;
  return 0.1;
}

export function ToolInputs({ inputs, values, onChange, workPos, units, disabled }: Props) {
  const plain = inputs.filter((i) => i.type !== "position" && i.type !== "bool");
  const others = inputs.filter((i) => i.type === "position" || i.type === "bool");
  return (
    <>
      {plain.length > 0 && (
        <div className={`inputs-grid n${Math.min(plain.length, 3)}`}>
          {plain.map((i) => (
            <label className="field" key={i.id} title={i.help}>
              <span className="lbl">
                {i.label}
                {i.unit ? ` (${shownUnit(i.unit, units)})` : ""}
              </span>
              {i.type === "number" ? (
                <NumInput
                  value={toShown(Number(values[i.id] ?? 0), i.unit, units)}
                  step={stepFor(i.unit, units)}
                  disabled={disabled}
                  onChange={(v) => onChange(i.id, fromShown(v, i.unit, units))}
                />
              ) : i.type === "select" ? (
                <select className="select" value={String(values[i.id] ?? "")} disabled={disabled} onChange={(e) => onChange(i.id, e.target.value)}>
                  {(i.options ?? []).map((o) => (
                    <option key={o}>{o}</option>
                  ))}
                </select>
              ) : (
                <input className="input" value={String(values[i.id] ?? "")} disabled={disabled} onChange={(e) => onChange(i.id, e.target.value)} />
              )}
            </label>
          ))}
        </div>
      )}
      {others.map((i) =>
        i.type === "bool" ? (
          <label className="switch" key={i.id} title={i.help}>
            <input type="checkbox" checked={!!values[i.id]} disabled={disabled} onChange={(e) => onChange(i.id, e.target.checked)} />
            {i.label}
          </label>
        ) : (
          <div className="pos-input" key={i.id}>
            <div className="lbl">{i.label}</div>
            <div className="row tight">
              <span className="mono grow pos-val">
                {Array.isArray(values[i.id])
                  ? (values[i.id] as Vec3).map((v, k) => `${"XYZ"[k]} ${fmtLen(v, units, units === "in" ? 3 : 1).replace(/ (mm|in)$/, "")}`).join("  ")
                  : <span className="hint">not set</span>}
              </span>
              <button className="btn xs" disabled={disabled || !workPos} onClick={() => workPos && onChange(i.id, [...workPos])} title={i.help ?? "Fill from the machine's current work position"}>
                Use current position
              </button>
              {Array.isArray(values[i.id]) && (
                <button className="btn xs ghost" onClick={() => onChange(i.id, null)} aria-label={`Clear ${i.label}`}>✕</button>
              )}
            </div>
          </div>
        ),
      )}
    </>
  );
}
