// The sketch controls on the CAM page: the bar above the drawing (tool variants, constraint
// buttons, Finish sketch) and the card on the right (what is picked, and the dimension list).
import { counted, fromMm, toMm, type Units } from "../../format";
import { NumInput } from "../../components/ui";
import { indexOf, isDim, measure, ORIGIN, radiusOf, remove, solve, type SkCon, type Sketch, type Solved } from "./core.ts";
import { setDim, toggleConstruction, WISH_LABEL, WISH_NEEDS, type Wish } from "./tools.ts";
import { CON_ICON, type SkOpts, type SkTool } from "./SketchLayer";

export const FAMILIES: Record<string, { label: string; variants: [SkTool, string, string][] }> = {
  rect: { label: "Rectangle", variants: [["rect2", "2-Point", "Corner to corner"], ["rectc", "Center", "Center, then a corner"], ["rect3", "3-Point", "One side at any angle, then the width"]] },
  circle: { label: "Circle", variants: [["circle", "Center", "Center, then the size"], ["circle2", "2-Point", "Two points across the diameter"], ["circle3", "3-Point", "Three points on the rim"]] },
  arc: { label: "Arc", variants: [["arc3", "3-Point", "Start, end, then a point on the arc"], ["arcc", "Center", "Center, start, end"], ["arct", "Tangent", "Carries on smoothly from the end of a line or arc"]] },
  slot: { label: "Slot", variants: [["slot", "Center to center", "The centers of the two round ends, then the width"], ["sloto", "Overall", "The two tips of the slot, then the width"], ["slotc", "Center point", "The middle, one end's center, then the width"]] },
};
export const familyOf = (t: SkTool | null): string | null => (t ? Object.keys(FAMILIES).find((f) => FAMILIES[f].variants.some(([v]) => v === t)) ?? null : null);

const WISHES: Wish[] = ["coincident", "h", "v", "par", "perp", "tan", "eq", "concentric", "mid", "col", "sym", "fix"];

export function SketchBar(p: {
  units: Units;
  tool: SkTool | null;
  setTool: (t: SkTool | null) => void;
  opts: SkOpts;
  setOpts: (o: SkOpts) => void;
  solved: Solved;
  sketch: Sketch;
  hasSel: boolean;
  onConstrain: (w: Wish) => void;
  onConstruction: () => void;
  onFinish: () => void;
}) {
  const u = p.units;
  const fam = familyOf(p.tool);
  const wish = p.tool?.startsWith("con:") ? p.tool.slice(4) : null;
  const empty = !p.sketch.ents.length;
  return (
    <div className="sk-bar">
      {fam && (
        <div className="seg xs" role="group" aria-label={`${FAMILIES[fam].label} type`}>
          {FAMILIES[fam].variants.map(([t, label, tip]) => (
            <button key={t} className={p.tool === t ? "on" : ""} onClick={() => p.setTool(t)} title={tip}>{label}</button>
          ))}
        </div>
      )}
      {p.tool === "poly" && (
        <>
          <label className="sk-opt">Sides<NumInput value={p.opts.sides} step={1} min={3} max={64} onChange={(v) => p.setOpts({ ...p.opts, sides: Math.max(3, Math.min(64, Math.round(v))) })} /></label>
          <div className="seg xs">
            <button className={!p.opts.flat ? "on" : ""} onClick={() => p.setOpts({ ...p.opts, flat: false })} title="The click is a corner (inscribed)">Corner</button>
            <button className={p.opts.flat ? "on" : ""} onClick={() => p.setOpts({ ...p.opts, flat: true })} title="The click is the middle of a side (circumscribed, the across-flats size)">Flat</button>
          </div>
        </>
      )}
      {p.tool === "fillet" && (
        <label className="sk-opt">Radius ({u})<NumInput value={+fromMm(p.opts.filletR, u).toFixed(u === "in" ? 4 : 2)} step={u === "in" ? 0.0625 : 1} min={0} onChange={(v) => p.setOpts({ ...p.opts, filletR: Math.max(0, toMm(v, u)) })} /></label>
      )}
      <div className="sk-cons" role="toolbar" aria-label="Constraints">
        {WISHES.map((w) => (
          <button key={w} className={`sk-con-btn${wish === w ? " on" : ""}`} onClick={() => p.onConstrain(w)} title={`${WISH_LABEL[w]}: ${WISH_NEEDS[w]}. Pick them first, or click this and then pick.`} aria-label={WISH_LABEL[w]} aria-pressed={wish === w}>
            <svg width="18" height="18" viewBox="0 0 14 14">{CON_ICON[w]}</svg>
          </button>
        ))}
      </div>
      <button className={`btn xs ${p.tool === "dim" ? "on" : ""}`} onClick={() => p.setTool(p.tool === "dim" ? null : "dim")} title="Dimension (D): click a line, circle, arc or two things, click where the number goes, type the size">Dimension</button>
      <button className="btn xs" disabled={!p.hasSel} onClick={p.onConstruction} title="Construction (X): the picked lines become guides that are never cut (or back again)">Construction</button>
      <span className={`sk-status ${empty ? "" : p.solved.dof === 0 ? "full" : "open"}`} title="White lines are fully pinned down by dimensions and constraints. Blue ones can still move if dragged.">
        {empty ? "Empty sketch" : !p.solved.ok ? "Constraints conflict" : p.solved.dof === 0 ? "Fully constrained" : `${p.solved.dof} left to pin down`}
      </span>
      <span className="grow" />
      <button className="btn sm primary" onClick={p.onFinish} title="Back to picking shapes and adding toolpaths. The sketch stays and can be edited again.">✓ Finish sketch</button>
    </div>
  );
}

const DIM_LABEL: Record<string, string> = { dist: "Length", dx: "Across", dy: "Up", pld: "Distance", rad: "Radius", ang: "Angle" };

export function SketchCard(p: {
  units: Units;
  sketch: Sketch;
  solved: Solved;
  sel: Set<string>;
  setSel: (s: Set<string>) => void;
  onChange: (sk: Sketch, group?: string) => void;
  onMsg: (text: string | null, level?: "info" | "error") => void;
}) {
  const { sketch: sk, units: u } = p;
  const ix = indexOf(sk);
  const fmt = (mm: number) => +fromMm(mm, u).toFixed(u === "in" ? 4 : 2);
  const step = u === "in" ? 0.0625 : 1;
  const keys = [...p.sel];
  const one = keys.length === 1 ? keys[0] : null;
  const pnt = one?.startsWith("p:") ? ix.pt.get(one.slice(2)) : null;
  const ent = one?.startsWith("e:") ? ix.ent.get(one.slice(2)) : null;
  const dims = sk.cons.filter(isDim);
  const apply = (next: Sketch, group?: string) => {
    const s = solve(next);
    if (s.ok) p.onChange(s.sketch, group);
    else p.onMsg("That doesn't fit with the sketch's constraints.", "error");
  };
  const movePoint = (x: number | null, y: number | null) => {
    if (!pnt) return;
    const s = solve(sk, { pts: { [pnt.id]: [x ?? pnt.x, y ?? pnt.y] } });
    if (s.ok) p.onChange(s.sketch, "sk-pt");
  };
  const del = () => {
    const ids = new Set(keys.map((k) => k.slice(2)));
    ids.delete(ORIGIN);
    apply(remove(sk, ids));
    p.setSel(new Set());
  };
  const setValue = (c: SkCon, shown: number) => {
    const v = c.kind === "ang" ? shown : toMm(shown, u) / (c.dia ? 2 : 1);
    const r = setDim(sk, { ...c, v });
    if ("error" in r) p.onMsg(r.error, "error");
    else { p.onMsg(null); p.onChange(r.sketch, `dim-${c.id}`); }
  };
  const describe = (c: SkCon): string => {
    if (c.kind === "rad") return c.dia ? "Diameter" : "Radius";
    return DIM_LABEL[c.kind] ?? c.kind;
  };
  return (
    <div className="cam-card cam-shape-card sk-card">
      <div className="row tight">
        <strong className="grow">Sketch</strong>
        <span className={`small ${p.solved.dof === 0 && sk.ents.length ? "sk-ok" : "muted"}`}>{counted(sk.ents.length, "curve")} · {counted(dims.length, "dimension")}</span>
      </div>
      {!sk.ents.length && <div className="muted small">Pick a tool on the left and click in the drawing. Draw it roughly, then pin it down: D adds a dimension, and the buttons above add constraints.</div>}

      {pnt && (
        <>
          <div className="cam-grid four">
            <label className="field">X ({u})<NumInput value={fmt(pnt.x)} step={step} disabled={!!pnt.fixed} onChange={(v) => movePoint(toMm(v, u), null)} /></label>
            <label className="field">Y ({u})<NumInput value={fmt(pnt.y)} step={step} disabled={!!pnt.fixed} onChange={(v) => movePoint(null, toMm(v, u))} /></label>
          </div>
          <div className="muted small">{pnt.id === ORIGIN ? "The zero point (the stock's lower-left corner). Join things to it to pin the sketch in place." : pnt.fixed ? "Fixed in place." : p.solved.free.has(pnt.id) ? "This point can still move." : "This point is fully pinned down."}</div>
        </>
      )}
      {ent && (
        <div className="muted small">
          {ent.kind === "line" && (() => { const a = ix.pt.get(ent.a)!, b = ix.pt.get(ent.b)!; return `Line · ${fmt(Math.hypot(b.x - a.x, b.y - a.y))} ${u} long`; })()}
          {ent.kind === "circle" && `Circle · Ø ${fmt(ent.r * 2)} ${u}`}
          {ent.kind === "arc" && `Arc · R ${fmt(radiusOf(ent, ix))} ${u}`}
          {ent.kind === "spline" && `Curve through ${ent.pts.length} points`}
          {ent.kind === "point" && "Point"}
          {ent.con ? " · construction (not cut)" : ""}
        </div>
      )}
      {keys.length > 0 && (
        <div className="cam-tools-row">
          <span className="muted small">{keys.length} picked</span>
          {keys.some((k) => k.startsWith("e:")) && <button className="btn xs" onClick={() => p.onChange(toggleConstruction(sk, new Set(keys.filter((k) => k.startsWith("e:")).map((k) => k.slice(2)))))} title="Guide lines that are never cut (X)">Construction</button>}
          <button className="btn xs ghost" onClick={del} title="Delete (Del)">Delete</button>
        </div>
      )}

      {dims.length > 0 && (
        <div className="sk-dims">
          {dims.map((c) => (
            <label key={c.id} className={`sk-dim-row${p.sel.has(`c:${c.id}`) ? " on" : ""}`} onFocus={() => p.setSel(new Set([`c:${c.id}`]))}>
              <span>{describe(c)}</span>
              <NumInput value={c.kind === "ang" ? +(c.v ?? measure(sk, c)).toFixed(3) : fmt((c.v ?? 0) * (c.dia ? 2 : 1))} step={c.kind === "ang" ? 1 : step} min={0} onChange={(v) => setValue(c, v)} />
              <span className="muted">{c.kind === "ang" ? "°" : u}</span>
              <button className="btn xs ghost" onClick={(e) => { e.preventDefault(); apply(remove(sk, new Set([c.id]))); }} title="Remove this dimension">✕</button>
            </label>
          ))}
        </div>
      )}
      <div className="muted small sk-keys">L line · R rectangle · C circle · A arc · S slot · P polygon · D dimension · T trim · X construction · Esc stops a tool · Alt: no snapping</div>
    </div>
  );
}
