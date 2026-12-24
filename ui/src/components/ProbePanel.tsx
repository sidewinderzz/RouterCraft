// Probing. The buttons live in Macros; what can be set about them is in the "Probe and bit
// options" dialog, opened from the Macros menu. Which touch plate there is, and its heights, is
// a question of Machine setup (Settings, Machine tab).
import { useState } from "react";
import { api } from "../api/backend";
import type { ToolInfo } from "../api/types";
import { act, type MachineHandle } from "../api/useMachine";
import { fmtCoord, fromMm, roundFor, toMm, type Units } from "../format";
import type { Prefs, SetPrefs } from "../prefs";
import { CornerPicker, type Corner } from "./CornerPicker";
import { defaultsFor, ToolInputs } from "./ToolInputs";
import { runTool, splitLines } from "./runTool";
import { ROUTERS } from "../bits";
import { plateFirst } from "./plateCheck";
import { choiceDialog, confirmDialog, Dialog, Info, NumInput, type ConfirmOpts } from "./ui";
import { useJobStock } from "../jobstock";
import { cornerLabel, type ZeroShift } from "../stock";

// Used when the backend's tools_list doesn't describe a probe tool (inputs are then our guess).
const FALLBACK: Record<string, ToolInfo> = {
  probe_z: { id: "probe_z", name: "Z probe", summary: "", builtin: true, kind: "generate", inputs: [
    { id: "sits", label: "BitZero", type: "select", default: "flat on top", options: ["flat on top", "hooked on a corner"] },
    { id: "plate_mm", label: "Height lying flat", type: "number", unit: "mm", default: 15.5 },
    { id: "corner_mm", label: "Height on a corner", type: "number", unit: "mm", default: 13 },
  ] },
  probe_xyz: {
    id: "probe_xyz", name: "XYZ corner probe", summary: "", builtin: true, kind: "generate",
    inputs: [
      { id: "corner", label: "Stock corner", type: "select", default: "front-left", options: ["front-left", "front-right", "back-left", "back-right"] },
      { id: "plate_mm", label: "Plate height", type: "number", unit: "mm", default: 13 },
      { id: "search_mm", label: "Bore search", type: "number", unit: "mm", default: 15 },
    ],
  },
  bitsetter_first: { id: "bitsetter_first", name: "BitSetter: first bit", summary: "", builtin: true, kind: "generate", inputs: [{ id: "return", label: "Go back", type: "bool", default: false }] },
  bitsetter_new: { id: "bitsetter_new", name: "BitSetter: new bit", summary: "", builtin: true, kind: "generate", inputs: [{ id: "return", label: "Go back", type: "bool", default: true }] },
};

export const PROBE_IDS = Object.keys(FALLBACK);

export const probeTool = (tools: ToolInfo[], id: string) => tools.find((t) => t.id === id) ?? FALLBACK[id];
export const probeValues = (t: ToolInfo, prefs: Prefs) => {
  const d = defaultsFor(t.inputs);
  if ("bit_dia_mm" in d) d.bit_dia_mm = prefs.bitDiaMm;
  // Plate heights come from Settings only: the plate doesn't change, so it shouldn't be a box
  // to retype at every probe. Older saved per-probe values are ignored.
  const plate: Record<string, unknown> = t.id === "probe_z" ? { plate_mm: prefs.plateFlatMm, corner_mm: prefs.plateCornerMm } : t.id === "probe_xyz" ? { plate_mm: prefs.plateCornerMm } : {};
  return { ...d, ...prefs.toolInputs[t.id], ...plate };
};

/** Run the Z or XYZ probe with the saved probe options (the buttons in Macros).
 *  `shift`: the probed corner isn't the job's X0 Y0, so give it the job's X/Y for that corner. */
export const runProbe = (id: "probe_z" | "probe_xyz", tools: ToolInfo[], prefs: Prefs, shift?: ZeroShift | null, setPrefs?: SetPrefs) => {
  const t = probeTool(tools, id);
  const v = probeValues(t, prefs);
  if (id === "probe_z") return probeZ(t, v, prefs, setPrefs);
  return runTool(t, shift && shift.corner === v.corner ? { ...v, zero_x: shift.x, zero_y: shift.y } : v, BORE_CAUTION, { first: plateFirst(prefs) });
};

const FLAT = "flat on top";
const HOOKED = "hooked on a corner";
/**
 * Probe Z with a BitZero asks where the plate sits right where it starts: the box that shows the
 * moves has a second answer that switches between flat on top and hooked on a corner. The two
 * heights differ by 2.5 mm, so the wrong one cuts that much too deep. The answer is remembered
 * for next time. A plain plate only lies flat, so there is nothing to ask.
 */
async function probeZ(t: ToolInfo, values: Record<string, unknown>, prefs: Prefs, setPrefs?: SetPrefs) {
  const bitzero = prefs.touchPlate === "bitzero";
  let v = bitzero ? values : { ...values, sits: FLAT };
  let checked = false;
  for (;;) {
    const r = await act(t.name, () => api.toolRun(t.id, v));
    if (!r?.gcode) return r;
    const hooked = v.sits === HOOKED;
    const gcode = r.gcode;
    const ask: ConfirmOpts = {
      title: bitzero ? `Probe Z: BitZero ${hooked ? "on a corner" : "flat on top"}` : "Probe Z",
      caution: PLATE_CAUTION,
      first: checked ? undefined : plateFirst(prefs, () => (checked = true)),
      body: (
        <>
          {r.message && <p>{r.message}</p>}
          {r.warnings?.length > 0 && <div className="warning">{r.warnings.map((w) => <div key={w}>{w}</div>)}</div>}
        </>
      ),
      gcode,
      confirmLabel: "Start probing",
      tone: "go",
    };
    const ans = bitzero ? await choiceDialog({ ...ask, altLabel: hooked ? "It lies flat on top" : "It is hooked on a corner" }) : (await confirmDialog(ask)) ? "ok" : null;
    if (ans === "ok") {
      const routine = (r.data as { routine?: string } | undefined)?.routine;
      return routine ? act(t.name, () => api.toolRun(t.id, { ...v, go: true })) : act(t.name, () => api.sendLines(splitLines(gcode), t.name));
    }
    if (ans !== "alt") return r;
    const sits = hooked ? FLAT : HOOKED;
    v = { ...v, sits };
    setPrefs?.((p) => ({ toolInputs: { ...p.toolInputs, probe_z: { ...p.toolInputs.probe_z, sits } } }));
  }
}

const MODES = [
  ["xyz", "Probe XYZ"],
  ["z", "Probe Z"],
  ["bitsetter", "Bits"],
] as const;

const PLATE_CAUTION = (
  <>
    <strong>Probe on, router off.</strong> Clip the probe to the bit and put the plate under the bit. The bit comes down until it
    touches the plate. If the controller doesn't notice the touch, the bit drives on into the plate.
  </>
);
const BORE_CAUTION = (
  <>
    <strong>Bit in the hole first.</strong> Hook the BitZero over the corner of the stock, clip the magnet to the bit, and lower the
    bit into the hole without touching it. Router off. If the controller doesn't notice a touch, the bit drives on into the BitZero.
  </>
);

type Props = { m: MachineHandle; tools: ToolInfo[]; prefs: Prefs; setPrefs: SetPrefs; units: Units; onClose: () => void };

/** What can be set about probing and measuring. The buttons themselves are the first ones in Macros. */
export function ProbeOptions({ m, tools, prefs, setPrefs, units, onClose }: Props) {
  const plate = prefs.touchPlate;
  const modes = MODES.filter(([k]) => k === "bitsetter" || (k === "xyz" ? plate === "bitzero" : plate !== "none"));
  const [mode, setMode] = useState<string>(modes[0][0]);
  const tool = (id: string) => probeTool(tools, id);
  const values = (t: ToolInfo) => probeValues(t, prefs);
  const setVal = (id: string) => (k: string, v: unknown) =>
    setPrefs((p) => ({ toolInputs: { ...p.toolInputs, [id]: { ...p.toolInputs[id], [k]: v } } }));
  const { shift, blocked } = useJobStock();
  const cur = mode === "xyz" ? tool("probe_xyz") : mode === "z" ? tool("probe_z") : null;

  return (
    <Dialog title="Probe and bit options" onClose={onClose} className="probe-opts" footer={<button className="btn primary" onClick={onClose}>Done</button>}>
      {modes.length > 1 ? (
        <div className="row tight">
          <div className="seg full grow">
            {modes.map(([k, l]) => (
              <button key={k} className={mode === k ? "on" : ""} onClick={() => setMode(k)}>{l}</button>
            ))}
          </div>
          {mode === "xyz" ? (
            <Info>BitZero on a corner of the stock, bit lowered inside the bore. Finds the bore center for X0 Y0, then probes the square top for Z0.</Info>
          ) : mode === "z" ? (
            <Info>
              {plate === "bitzero"
                ? "Sets Z zero on top of the stock. The BitZero lies flat on top, or is hooked on a corner. The two heights are different, and Probe Z asks which before it starts."
                : "Sets Z zero on top of the stock: the bit comes down onto the plate, and Z zero goes the plate's thickness below that touch."}
            </Info>
          ) : prefs.bitSetter ? (
            <Info>
              <b>Measure bit</b>: measures the bit that's in now (the one you set Z zero with) and remembers it. Z zero stays.
              <br />
              <b>Change bit</b>: the spindle comes to the front and waits while you swap, then RouterCraft measures the new bit and moves Z zero by the difference in length, so it cuts at the same depth.
            </Info>
          ) : null}
        </div>
      ) : (
        <div className="hint">No touch plate or BitSetter is set up. If the machine has one, say so in Settings, on the Machine tab, and the buttons for it appear in Macros.</div>
      )}
      {cur ? (
        <>
          {mode === "xyz" && (
            <CornerPicker
              value={((values(cur).corner as Corner) ?? "front-left")}
              onChange={(c) => setVal(cur.id)("corner", c)}
              bitzero
            />
          )}
          {mode === "xyz" && blocked && <div className="hint zero-from warn">Probe XYZ is off: {blocked}</div>}
          {mode === "xyz" && shift && (
            <div className="hint zero-from" title="The job's zero isn't on this corner, so the probe sets it to these values. X0 Y0 stays on the job's zero.">
              Sets {cornerLabel(shift.corner)} to X {fmtCoord(shift.x, units)} Y {fmtCoord(shift.y, units)}
            </div>
          )}
          <ToolInputs inputs={cur.inputs.filter((i) => !["corner", "plate_mm", "corner_mm", ...(plate === "bitzero" ? [] : ["sits"])].includes(i.id))} values={values(cur)} onChange={setVal(cur.id)} workPos={m.status?.wpos ?? null} units={units} />
          <label className="field">
            <span>First touch speed ({units}/min) <Info>How fast the bit comes down onto the plate the first time. It can't slow down before that touch, because it doesn't know where the plate is until it touches. It then backs off and touches again slowly for the reading. Lower this for a fine V-bit tip.</Info></span>
            <NumInput
              value={roundFor(fromMm(prefs.bitzeroTouchFeed, units), units)}
              min={units === "in" ? 1 : 25}
              max={units === "in" ? 31.5 : 800}
              step={units === "in" ? 1 : 25}
              onChange={(v) => v > 0 && setPrefs({ bitzeroTouchFeed: Math.min(800, Math.max(25, toMm(v, units))) })}
              aria-label="First touch speed"
            />
          </label>
          <div className="hint">
            {plate === "bitzero"
              ? `Plate height: ${fmtCoord(prefs.plateFlatMm, units)} ${units} lying flat, ${fmtCoord(prefs.plateCornerMm, units)} ${units} on a corner.`
              : `Plate thickness: ${fmtCoord(prefs.plateFlatMm, units)} ${units}.`}{" "}
            Change it in Settings, on the Machine tab.
          </div>
        </>
      ) : (
        <>
          <label className="field">
            When a job starts
            <select value={prefs.bitSetter || prefs.bitCheck === "off" ? prefs.bitCheck : "ask"} onChange={(e) => setPrefs({ bitCheck: e.target.value as Prefs["bitCheck"] })}>
              <option value="ask">{prefs.bitSetter ? "Ask whether to measure the bit" : "Ask whether the right bit is in"}</option>
              {prefs.bitSetter && <option value="always">Always measure the bit first</option>}
              <option value="off">Don't ask</option>
            </select>
          </label>
          <label className="field">
            <span>Router <Info>A BitRunner only switches the router on and off; its speed is the dial on top. Every bit prompt gives the dial setting for the speed the job asks for with that bit. For any other router, or a spindle whose speed the job sets, no dial setting is shown.</Info></span>
            <select value={prefs.router} onChange={(e) => setPrefs({ router: e.target.value as Prefs["router"] })}>
              {ROUTERS.map(([k, l]) => <option key={k} value={k}>{l}</option>)}
            </select>
          </label>
          <label className="switch">
            <input type="checkbox" checked={prefs.bitChangeFront} onChange={(e) => setPrefs({ bitChangeFront: e.target.checked })} />
            Come to the front at a bit change
            <Info>When a job stops to change bits, the router turns off, Z goes up and the spindle comes to the front center by itself. Needs a homed machine. Off: it waits where the cut ended.</Info>
          </label>
          {prefs.bitSetter && (
            <>
              <label className="field">
                <span>Slow down above the button ({units}) <Info>After one bit has been measured, the next one comes down faster until it is this far above where that bit touched, then goes on at the first touch speed. The button stops it either way, so a much longer bit is fine. 0: the whole way at the first touch speed.</Info></span>
                <NumInput
                  value={roundFor(fromMm(prefs.bitsetterApproachMm, units), units)}
                  min={0}
                  step={units === "in" ? 0.25 : 5}
                  onChange={(v) => v >= 0 && setPrefs({ bitsetterApproachMm: toMm(v, units) })}
                  aria-label="BitSetter: slow down this far above the button"
                />
              </label>
              <label className="field">
                <span>First touch speed ({units}/min) <Info>The first touch stops when the button trips. Then the bit backs off and touches again slowly for the reading. A machine whose Z axis stops slowly goes slower than this by itself.</Info></span>
                <NumInput
                  value={roundFor(fromMm(prefs.bitsetterSeekFeed, units), units)}
                  min={units === "in" ? 4 : 100}
                  max={units === "in" ? 59 : 1500}
                  onChange={(v) => { const f = toMm(v, units); if (f >= 100 && f <= 1500) setPrefs({ bitsetterSeekFeed: f }); }}
                  aria-label="BitSetter first touch speed"
                />
              </label>
              <div className="hint">After measuring, the bit waits beside the BitSetter at the safe height.</div>
            </>
          )}
        </>
      )}
      {m.probe && (
        <div className={`hint mono ${m.probe.ok ? "" : "bad"}`} title="Where the last probe touched (machine reports it as PRB)">
          Last touch {m.probe.pos.map((v) => fmtCoord(v, units)).join(" ")}
        </div>
      )}
    </Dialog>
  );
}
