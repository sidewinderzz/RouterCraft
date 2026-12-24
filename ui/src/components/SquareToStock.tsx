// Floating "Square to stock" helper. Not a modal, so the jog buttons and keyboard jog keep
// working while it is open. Two ways to get the angle of one stock edge:
//  - BitZero: the XY-only bore probe (the XYZ probe without the Z touch and without zeroing) on
//    both corners of one edge. The bore centre is the stock corner whatever the angle, so the
//    line between the two is the edge itself: angle and corner-to-corner length. Corner 1 can
//    also be X0 Y0 when the XYZ probe already set it there.
//  - Jog and mark: jog the bit to a point along the edge, with X0 Y0 on the corner.
import { useEffect, useRef, useState } from "react";
import type { ToolInfo } from "../api/types";
import type { MachineHandle } from "../api/useMachine";
import { fmtLen, type Units } from "../format";
import type { Prefs } from "../prefs";
import { CornerPicker, type Corner } from "./CornerPicker";
import { plateFirst } from "./plateCheck";
import { probeTool, probeValues } from "./ProbePanel";
import { runTool } from "./runTool";

type Props = {
  m: MachineHandle;
  units: Units;
  tools: ToolInfo[];
  prefs: Prefs;
  corner: Corner;
  onCorner: (c: Corner) => void;
  onAngle: (deg: number) => void;
  onClose: () => void;
};

/** Direction from a corner into the stock: +X right, +Y back. */
const inward = (c: Corner): [number, number] => [c.endsWith("left") ? 1 : -1, c.startsWith("front") ? 1 : -1];

/** Counter-clockwise angle (degrees) of the stock edge through X0 Y0 and `p`. */
export function edgeAngle(c: Corner, edge: "x" | "y", p: [number, number]) {
  const [sx, sy] = inward(c);
  const d: [number, number] = edge === "x" ? [sx, 0] : [0, sy];
  const dot = d[0] * p[0] + d[1] * p[1];
  const cross = d[0] * p[1] - d[1] * p[0];
  return { deg: (Math.atan2(cross, dot) * 180) / Math.PI, along: dot, off: cross, len: Math.hypot(p[0], p[1]) };
}

type Pt = [number, number];

const XY_CAUTION = (
  <>
    <strong>Bit in the hole first.</strong> Hook the BitZero over the corner, clip the magnet to the bit, and lower the bit into
    the hole without touching it. Router off. Only X and Y are probed; no zero changes.
  </>
);

export function SquareToStock({ m, units, tools, prefs, corner, onCorner, onAngle, onClose }: Props) {
  const bitzero = prefs.touchPlate === "bitzero";
  const [how, setHow] = useState<"bitzero" | "jog">(bitzero ? "bitzero" : "jog");
  const [edge, setEdge] = useState<"x" | "y">("x");
  const [pt, setPt] = useState<Pt | null>(null);
  // BitZero: the two corners in machine mm.
  const [c1, setC1] = useState<Pt | null>(null);
  const [c2, setC2] = useState<Pt | null>(null);
  const [waiting, setWaiting] = useState<1 | 2 | null>(null);
  const boreSeen = useRef(m.bore?.n ?? 0);

  const w = m.status?.wpos;
  const wco = m.status?.wco;
  const ready = m.connected && m.idle && !m.jobActive;
  const canMark = !!w && ready;
  const sideX = corner.startsWith("front") ? "front" : "back";
  const sideY = corner.endsWith("left") ? "left" : "right";
  const far: Corner = edge === "x"
    ? (`${corner.split("-")[0]}-${corner.endsWith("left") ? "right" : "left"}` as Corner)
    : (`${corner.startsWith("front") ? "back" : "front"}-${corner.split("-")[1]}` as Corner);
  const len = (mm: number) => fmtLen(mm, units, units === "in" ? 3 : 2);
  const reset = () => { setPt(null); setC1(null); setC2(null); setWaiting(null); };

  // A finished XY probe lands in the corner that asked for it.
  useEffect(() => {
    const b = m.bore;
    if (!b || b.n === boreSeen.current) return;
    boreSeen.current = b.n;
    if (waiting === 1) setC1(b.centre);
    if (waiting === 2) setC2(b.centre);
    setWaiting(null);
  }, [m.bore, waiting]);
  // A probe that stopped (error toast, alarm) never reports: let the button work again.
  useEffect(() => {
    if (waiting && m.state === "Alarm") setWaiting(null);
  }, [m.state, waiting]);

  const probe = async (which: 1 | 2) => {
    const t = probeTool(tools, "probe_xyz");
    const c = which === 1 ? corner : far;
    setWaiting(which);
    const r = await runTool(t, { ...probeValues(t, prefs), corner: c, xy_only: true }, XY_CAUTION, { first: plateFirst(prefs) });
    // Cancelled, or it failed to start: the result has the preview's G-code but no "Probing…".
    if (!r || r.gcode) setWaiting(null);
  };

  const p: Pt | null = how === "jog" ? pt : c1 && c2 ? [c2[0] - c1[0], c2[1] - c1[1]] : null;
  const r = p ? edgeAngle(corner, edge, p) : null;
  const problem = !r ? null
    : r.along <= 0 ? (how === "jog"
      ? "That point isn't along the edge from this corner. Check the corner, the edge, and that X0 Y0 is on the corner."
      : `Corner 2 isn't along the ${edge === "x" ? sideX : sideY} edge from corner 1. Check the corner and the edge picked here match where the BitZero went.`)
    : r.len < 50 ? (how === "jog" ? "The point is less than 50 mm from X0 Y0, so the angle won't be reliable. Mark further along the edge." : "The corners are less than 50 mm apart, so the angle won't be reliable.")
    : Math.abs(r.deg) > 45 ? "More than 45°: check the corner and edge."
    : null;

  const cornerRow = (which: 1 | 2) => {
    const v = which === 1 ? c1 : c2;
    const name = (which === 1 ? corner : far).replace("-", " ");
    return (
      <li>
        <div>Corner {which}: BitZero on the <b>{name}</b> corner, bit lowered into the hole.</div>
        <div className="row" style={{ marginTop: 4 }}>
          <button className="btn grow" disabled={!ready || waiting !== null} onClick={() => probe(which)}>
            {waiting === which ? <span className="spin" /> : null}
            {waiting === which ? "Probing…" : v ? "Probe again" : `Probe ${name} XY`}
          </button>
          {which === 1 && (
            <button className="btn" disabled={!wco || waiting !== null} title="X0 Y0 is already on this corner (the XYZ probe put it there)" onClick={() => wco && setC1([wco[0], wco[1]])}>
              Use X0 Y0
            </button>
          )}
        </div>
        {v && <div className="mono hint">machine X {len(v[0])} · Y {len(v[1])}</div>}
      </li>
    );
  };

  return (
    <div className="float-card" role="dialog" aria-label="Square to stock">
      <div className="dialog-head">
        <h2>Square to stock</h2>
        <button className="btn icon ghost" onClick={onClose} aria-label="Close">✕</button>
      </div>
      {bitzero && (
        <div className="seg full">
          <button className={how === "bitzero" ? "on" : ""} onClick={() => { setHow("bitzero"); reset(); }}>BitZero, two corners</button>
          <button className={how === "jog" ? "on" : ""} onClick={() => { setHow("jog"); reset(); }}>Jog and mark</button>
        </div>
      )}
      <ol className="steps">
        <li>{how === "bitzero" ? "Pick corner 1 (where X0 Y0 is, or will be)." : "Set X0 Y0 on a corner of the stock, then pick that corner."}</li>
        <li>
          Pick the edge to measure:
          <div className="seg full" style={{ marginTop: 4 }}>
            <button className={edge === "x" ? "on" : ""} onClick={() => { setEdge("x"); reset(); }}>{sideX} edge (X)</button>
            <button className={edge === "y" ? "on" : ""} onClick={() => { setEdge("y"); reset(); }}>{sideY} edge (Y)</button>
          </div>
        </li>
      </ol>
      <CornerPicker value={corner} onChange={(c) => { onCorner(c); reset(); }} second={far} />
      {how === "bitzero" ? (
        <ol className="steps" start={3}>
          {cornerRow(1)}
          {cornerRow(2)}
        </ol>
      ) : (
        <>
          <ol className="steps" start={3}>
            <li>Jog the bit to the {edge === "x" ? sideX : sideY} edge as far from the corner as you can (a V-bit or pointed bit is easiest to line up), then mark it.</li>
          </ol>
          <div className="row">
            <button className="btn grow" disabled={!canMark} onClick={() => w && setPt([w[0], w[1]])}>Mark this point</button>
          </div>
        </>
      )}
      {p && r && (
        <div className={problem ? "warning" : "tool-note"}>
          {how === "jog" && <div className="mono">X {len(p[0])} · Y {len(p[1])}</div>}
          {problem ?? (
            <>
              <div>
                The stock is turned <b>{Math.abs(r.deg).toFixed(3)}°</b> {r.deg >= 0 ? "counter-clockwise" : "clockwise"}: the edge is {len(Math.abs(r.off))} off
                square over {len(r.along)}.
              </div>
              {how === "bitzero" && <div>Corner to corner: <b>{len(r.len)}</b> (the {edge === "x" ? sideX : sideY} edge length).</div>}
            </>
          )}
        </div>
      )}
      <div className="row">
        <span className="grow" />
        <button className="btn" onClick={onClose}>Cancel</button>
        <button className="btn primary" disabled={!r || !!problem} onClick={() => { onAngle(Number(r!.deg.toFixed(4))); onClose(); }}>Use this angle</button>
      </div>
    </div>
  );
}
