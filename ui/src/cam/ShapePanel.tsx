// The "Shape" card on the CAM page: where the picked shapes are, how big, and turn / flip /
// line up. One drawn shape also shows its own sizes (corner radius, diameter, sides).
import { useEffect, useRef, useState } from "react";
import { loadFonts, rememberFont, textPolys, type FontInfo } from "./text";
import { counted, fromMm, toMm, type Units } from "../format";
import { NumInput } from "../components/ui";
import { call, errText } from "../api/backend";
import { boxOf, getDraw, joinOpen, mirrorShape, moveAny, rotateShape, scaleShape, setCurve, toPath, withDraw, withPath, type Draw, type SubPath, type TextDraw } from "./geom";
import { newId, shapeBox, type CamJob, type CamPoly, type CamShape, type P } from "./model";
import type { Tool } from "./CamCanvas";

type Props = {
  units: Units;
  job: CamJob;
  sel: Set<string>;
  change: (f: (j: CamJob) => CamJob, group?: string) => void;
  onDuplicate: () => void;
  onDelete: () => void;
  tool: Tool;
  editId: string | null;
  nodeSel: Set<string>;
  setNodeSel: (s: Set<string>) => void;
  onEditPoints: (id: string) => void;
  onDone: () => void;
  onPath: (id: string, path: SubPath[]) => void;
  setSel: (s: Set<string>) => void;
  onMsg: (m: { level: "info" | "error"; text: string } | null) => void;
  /** Open the sketch (for shapes drawn in it). */
  onSketch: () => void;
};

export function ShapePanel(p: Props) {
  const { job, units: u, sel } = p;
  const [lock, setLock] = useState(true);
  const [angle, setAngle] = useState(45);
  const [offsetMm, setOffsetMm] = useState(u === "in" ? 3.175 : 3);
  const [busy, setBusy] = useState(false);
  if (p.tool === "node") return <PointTools {...p} />;
  const picked = job.shapes.filter((s) => sel.has(s.id));
  const b = boxOf(picked);
  if (!b || !picked.length) return null;
  const fmt = (mm: number) => +fromMm(mm, u).toFixed(u === "in" ? 4 : 2);
  const step = u === "in" ? 0.0625 : 1;
  const W = b.x1 - b.x0, H = b.y1 - b.y0;
  const mid: P = [(b.x0 + b.x1) / 2, (b.y0 + b.y1) / 2];

  const each = (f: (s: CamShape) => CamShape, group?: string) => p.change((j) => ({ ...j, shapes: j.shapes.map((s) => (sel.has(s.id) ? f(s) : s)) }), group);
  const setPos = (x: number | null, y: number | null) => each((s) => moveAny(s, x === null ? 0 : x - b.x0, y === null ? 0 : y - b.y0), "pos");
  const setSize = (w: number | null, h: number | null) => {
    let sx = w !== null && W > 1e-9 ? w / W : 1;
    let sy = h !== null && H > 1e-9 ? h / H : 1;
    if (lock) {
      if (w !== null) sy = sx;
      else sx = sy;
    }
    if (!(sx > 0) || !(sy > 0)) return;
    each((s) => scaleShape(s, [b.x0, b.y0], sx, sy), "size");
  };
  const rotate = (deg: number) => each((s) => rotateShape(s, mid, deg));
  const mirror = (axis: "x" | "y") => each((s) => mirrorShape(s, mid, axis));
  const align = (...axes: ("l" | "c" | "r" | "b" | "m" | "t")[]) => {
    const st = job.stock;
    let dx = 0, dy = 0;
    for (const ax of axes) {
      if (ax === "l") dx = -b.x0;
      if (ax === "c") dx = st.width / 2 - mid[0];
      if (ax === "r") dx = st.width - b.x1;
      if (ax === "b") dy = -b.y0;
      if (ax === "m") dy = st.height / 2 - mid[1];
      if (ax === "t") dy = st.height - b.y1;
    }
    each((s) => moveAny(s, dx, dy));
  };

  const one = picked.length === 1 ? picked[0] : null;
  const d = one ? getDraw(one) : null;
  const hasOpen = picked.some((x) => x.polys.some((q) => !q.closed));
  const polysOf = (x: CamShape) => x.polys.map((q) => ({ pts: q.pts, closed: q.closed }));
  const replaceWith = (shapes: CamShape[], remove: Set<string>) => {
    p.change((j) => ({
      ...j,
      shapes: [...j.shapes.filter((x) => !remove.has(x.id)), ...shapes],
      ops: j.ops.map((o) => {
        // A toolpath on a replaced shape moves to the new one.
        if (!o.shapes.some((id) => remove.has(id)) || !shapes.length) return o;
        return { ...o, shapes: [...o.shapes.filter((id) => !remove.has(id)), shapes[0].id] };
      }),
    }));
    p.setSel(new Set(shapes.map((x) => x.id)));
  };
  const offset = async (dir: 1 | -1) => {
    setBusy(true);
    try {
      const made: CamShape[] = [];
      for (const x of picked) {
        if (!x.polys.some((q) => q.closed)) continue;
        const polys = await call<CamPoly[]>("cam_offset", { polys: polysOf(x), dist: dir * offsetMm });
        made.push({ id: newId(), name: `${x.name} offset`, layer: x.layer, polys, tabs: [] });
      }
      if (!made.length) p.onMsg({ level: "error", text: "Only closed shapes can be offset." });
      else {
        p.change((j) => ({ ...j, shapes: [...j.shapes, ...made] }));
        p.setSel(new Set(made.map((m) => m.id)));
      }
    } catch (e) {
      p.onMsg({ level: "error", text: errText(e) });
    } finally {
      setBusy(false);
    }
  };
  const combine = async (op: "weld" | "subtract" | "overlap") => {
    // Subtract cuts everything else out of the biggest shape.
    const area = (x: CamShape) => { const bb = shapeBox(x); return (bb.x1 - bb.x0) * (bb.y1 - bb.y0); };
    const order = op === "subtract" ? [...picked].sort((a, b2) => area(b2) - area(a)) : picked;
    setBusy(true);
    try {
      const polys = await call<CamPoly[]>("cam_boolean", { shapes: order.map(polysOf), op });
      const label = op === "weld" ? "Weld" : op === "subtract" ? "Cut" : "Overlap";
      replaceWith([{ id: newId(), name: `${label} ${order[0].name}`, layer: order[0].layer, polys, tabs: [] }], new Set(picked.map((x) => x.id)));
    } catch (e) {
      p.onMsg({ level: "error", text: errText(e) });
    } finally {
      setBusy(false);
    }
  };
  const join = () => {
    const all = picked.flatMap((x) => toPath(x));
    const joined = joinOpen(all, 0.5);
    const base: CamShape = { id: newId(), name: `Joined ${picked[0].name}`, layer: picked[0].layer, polys: [], tabs: [] };
    replaceWith([withPath(base, joined)], new Set(picked.map((x) => x.id)));
    const open = joined.filter((sp) => !sp.closed).length;
    p.onMsg({ level: "info", text: open ? `Joined. Still open, with ends more than 0.5 mm apart: ${counted(open, "line")}.` : "Joined. Everything is closed now." });
  };
  const setDraw = (nd: Draw, group: string) => p.change((j) => ({ ...j, shapes: j.shapes.map((s) => (s.id === one!.id ? withDraw(s, nd) : s)) }), group);
  const len = (mm: number, on: (mm: number) => void, label: string, min = 0) => (
    <label className="field">
      {label} ({u})
      <NumInput value={fmt(mm)} step={step} min={min} onChange={(v) => on(toMm(v, u))} />
    </label>
  );

  return (
    <div className="cam-card cam-shape-card">
      <div className="row tight">
        {one ? (
          <input className="input grow" value={one.name} onChange={(e) => p.change((j) => ({ ...j, shapes: j.shapes.map((s) => (s.id === one.id ? { ...s, name: e.target.value } : s)) }), `nm-${one.id}`)} aria-label="Shape name" />
        ) : (
          <strong className="grow">{picked.length} shapes</strong>
        )}
        <button className="btn xs ghost" onClick={p.onDuplicate} title="Copy (Ctrl+D)">Copy</button>
        <button className="btn xs ghost" onClick={p.onDelete} title="Delete (Del)">Delete</button>
      </div>
      <div className="cam-grid four">
        {len(b.x0, (v) => setPos(v, null), "X", -1e9)}
        {len(b.y0, (v) => setPos(null, v), "Y", -1e9)}
        {len(W, (v) => setSize(v, null), "Width", 0.01)}
        {len(H, (v) => setSize(null, v), "Height", 0.01)}
      </div>
      <label className="row tight small muted"><input type="checkbox" checked={lock} onChange={(e) => setLock(e.target.checked)} /> Keep proportions</label>
      {picked.some((x) => x.polys.some((q) => q.closed)) && (() => {
        // How deep these shapes are cut. Auto toolpaths reads it.
        const T = job.stock.thickness;
        const ds = picked.map((x) => (x.through === true ? T : typeof x.depth === "number" ? x.depth : 0));
        const same = ds.every((v) => Math.abs(v - ds[0]) < 1e-6);
        const thru = picked.every((x) => x.through === true);
        const setDepth = (v: number | "through") => each((s) => {
          const { depth: _d, through: _t, ...rest } = s;
          void _d; void _t;
          return (v === "through" ? { ...rest, through: true } : v > 1e-6 ? { ...rest, depth: v } : rest) as CamShape;
        }, "depth");
        return (
          <div className="cam-depth" title="How deep this shape is cut. Set it on each shape, then press Auto toolpaths.">
            <label className="field">
              Depth ({u}){same ? "" : " · mixed"}
              <NumInput value={same ? fmt(ds[0]) : 0} step={step} min={0} disabled={thru} onChange={(v) => setDepth(Math.min(toMm(v, u), T))} />
            </label>
            <button className={`btn xs ${thru ? "on" : ""}`} onClick={() => setDepth(thru ? 0 : "through")} title="Cut all the way through the stock">Through</button>
            {same && ds[0] > 0 && <button className="btn xs ghost" onClick={() => setDepth(0)} title="No depth: Auto toolpaths leaves this shape alone">Clear</button>}
          </div>
        );
      })()}
      {picked.some((x) => Array.isArray(x.sk)) && (
        <div className="cam-tools-row">
          <button className="btn xs" onClick={p.onSketch} title="Change its lines, dimensions and constraints">Edit in the sketch</button>
          <span className="muted small">Drawn in the sketch. Moving it moves the sketch; turning, resizing or flipping it here makes it a plain outline.</span>
        </div>
      )}

      {d?.kind === "text" && one && <TextFields key={one.id} units={u} shape={one} d={d} change={p.change} onMsg={p.onMsg} />}
      {d?.kind === "rect" && <div className="cam-grid">{len(d.r, (v) => setDraw({ ...d, r: v }, "r"), "Corner radius")}</div>}
      {d?.kind === "ellipse" && (
        <div className="cam-grid">
          {Math.abs(d.rx - d.ry) < 1e-9
            ? len(d.rx * 2, (v) => setDraw({ ...d, rx: v / 2, ry: v / 2 }, "dia"), "Diameter", 0.01)
            : <>{len(d.rx * 2, (v) => setDraw({ ...d, rx: v / 2 }, "rx"), "Width", 0.01)}{len(d.ry * 2, (v) => setDraw({ ...d, ry: v / 2 }, "ry"), "Height", 0.01)}</>}
        </div>
      )}
      {d?.kind === "polygon" && (
        <div className="cam-grid">
          <label className="field">Sides<NumInput value={d.sides} step={1} min={3} onChange={(v) => setDraw({ ...d, sides: Math.max(3, Math.min(64, Math.round(v))) }, "sides")} /></label>
          <label className="field">Star (0 = none, %)<NumInput value={Math.round(d.star * 100)} step={5} min={0} onChange={(v) => setDraw({ ...d, star: Math.max(0, Math.min(95, v)) / 100 }, "star")} /></label>
          {len(d.r * 2, (v) => setDraw({ ...d, r: v / 2 }, "pr"), "Across points", 0.01)}
        </div>
      )}

      <div className="cam-tools-row">
        <button className="btn xs" onClick={() => rotate(90)} title="Turn 90° left">⟲ 90°</button>
        <button className="btn xs" onClick={() => rotate(-90)} title="Turn 90° right">⟳ 90°</button>
        <span className="cam-inline">
          <NumInput value={angle} step={5} onChange={setAngle} aria-label="Turn angle" />
          <button className="btn xs" onClick={() => rotate(angle)} title="Turn left by this many degrees (negative turns right)">Turn °</button>
        </span>
        <button className="btn xs" onClick={() => mirror("x")} title="Flip left-right">⇋ Flip</button>
        <button className="btn xs" onClick={() => mirror("y")} title="Flip top-bottom">⇵ Flip</button>
      </div>
      <div className="cam-tools-row">
        <span className="muted small">Line up on the stock:</span>
        <button className="btn xs ghost" onClick={() => align("l")} title="Left edge">⇤</button>
        <button className="btn xs ghost" onClick={() => align("c")} title="Center left-right">↔</button>
        <button className="btn xs ghost" onClick={() => align("r")} title="Right edge">⇥</button>
        <button className="btn xs ghost" onClick={() => align("b")} title="Bottom edge">⤓</button>
        <button className="btn xs ghost" onClick={() => align("m")} title="Center top-bottom">↕</button>
        <button className="btn xs ghost" onClick={() => align("t")} title="Top edge">⤒</button>
        <button className="btn xs" onClick={() => align("c", "m")} title="Center on the stock">Center</button>
      </div>
      <div className="cam-tools-row">
        {one && <button className="btn xs" onClick={() => p.onEditPoints(one.id)} title="Drag the shape's points and curves (N, or double-click the shape)">Edit points</button>}
        <span className="cam-inline">
          <NumInput value={fmt(offsetMm)} step={step} min={0} onChange={(v) => setOffsetMm(Math.abs(toMm(v, u)))} aria-label="Offset distance" />
          <button className="btn xs" disabled={busy} onClick={() => offset(1)} title="A new outline this far outside the picked shapes">Offset out</button>
          <button className="btn xs" disabled={busy} onClick={() => offset(-1)} title="A new outline this far inside the picked shapes">In</button>
        </span>
      </div>
      {picked.length > 1 && (
        <div className="cam-tools-row">
          <span className="muted small">Combine:</span>
          <button className="btn xs" disabled={busy} onClick={() => combine("weld")} title="Join overlapping shapes into one outline">Weld</button>
          <button className="btn xs" disabled={busy} onClick={() => combine("subtract")} title="Cut the smaller shapes out of the biggest one">Subtract</button>
          <button className="btn xs" disabled={busy} onClick={() => combine("overlap")} title="Keep only where the shapes overlap">Overlap</button>
        </div>
      )}
      {hasOpen && (picked.length > 1 || picked[0].polys.length > 1) && (
        <div className="cam-tools-row">
          <button className="btn xs" onClick={join} title="Join lines whose ends touch (within 0.5 mm) into one shape">Join lines</button>
          <span className="muted small">Open lines can only be cut on the line. Join them to make a closed shape.</span>
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------- point editing tools

function PointTools(p: Props) {
  const s = p.job.shapes.find((x) => x.id === p.editId);
  if (!s) {
    return (
      <div className="cam-card cam-shape-card">
        <strong>Edit points</strong>
        <div className="muted small">Click a shape to edit its points.</div>
        <div><button className="btn xs" onClick={p.onDone}>Done</button></div>
      </div>
    );
  }
  const path = toPath(s);
  const picked = new Map<number, Set<number>>();
  for (const k of p.nodeSel) {
    const [si, ni] = k.split(":").map(Number);
    if (!picked.has(si)) picked.set(si, new Set());
    picked.get(si)!.add(ni);
  }
  const count = path.reduce((a, sp) => a + sp.nodes.length, 0);
  const apply = (next: SubPath[]) => p.onPath(s.id, next);
  const curve = (on: boolean) => apply(path.map((sp, si) => (picked.has(si) ? setCurve(sp, picked.get(si)!, on) : sp)));
  const breakAt = () => {
    const out: SubPath[] = [];
    path.forEach((sp, si) => {
      const at = picked.get(si);
      if (!at || at.size !== 1) return void out.push(sp);
      const ni = [...at][0];
      if (sp.closed) {
        // Open the loop at this point.
        const nodes = [...sp.nodes.slice(ni), ...sp.nodes.slice(0, ni), { ...sp.nodes[ni], o: undefined }];
        nodes[0] = { ...nodes[0], i: undefined };
        out.push({ closed: false, nodes });
      } else if (ni > 0 && ni < sp.nodes.length - 1) {
        out.push({ closed: false, nodes: sp.nodes.slice(0, ni + 1).map((n, j) => (j === ni ? { ...n, o: undefined } : n)) });
        out.push({ closed: false, nodes: sp.nodes.slice(ni).map((n, j) => (j === 0 ? { ...n, i: undefined } : n)) });
      } else out.push(sp);
    });
    p.setNodeSel(new Set());
    apply(out);
  };
  const setClosed = (closed: boolean) => apply(path.map((sp, si) => (picked.size === 0 || picked.has(si) ? { ...sp, closed: closed && sp.nodes.length > 2 } : sp)));
  const delPts = () => {
    const next = path.map((sp, si) => ({ ...sp, nodes: sp.nodes.filter((_, ni) => !picked.get(si)?.has(ni)) })).filter((sp) => sp.nodes.length >= 2).map((sp) => ({ ...sp, closed: sp.closed && sp.nodes.length > 2 }));
    p.setNodeSel(new Set());
    if (next.length) apply(next);
  };
  const anyOpen = path.some((sp, si) => !sp.closed && (picked.size === 0 || picked.has(si)));
  return (
    <div className="cam-card cam-shape-card">
      <div className="row tight">
        <strong className="grow">Points of {s.name}</strong>
        <button className="btn xs primary" onClick={p.onDone} title="Back to picking (Esc)">Done</button>
      </div>
      <div className="muted small">{counted(count, "point")}{p.nodeSel.size ? `, ${p.nodeSel.size} picked` : ""}. Drag points or handles. Double-click the outline to add a point. Shift-click or drag a box to pick several.</div>
      <div className="cam-tools-row">
        <button className="btn xs" disabled={!p.nodeSel.size} onClick={() => curve(true)} title="Smooth curve through the picked points">Curve</button>
        <button className="btn xs" disabled={!p.nodeSel.size} onClick={() => curve(false)} title="Sharp corner at the picked points">Corner</button>
        <button className="btn xs" disabled={!p.nodeSel.size} onClick={delPts} title="Remove the picked points (Del)">Delete points</button>
        <button className="btn xs" disabled={p.nodeSel.size !== 1} onClick={breakAt} title="Cut the outline open at the picked point">Break here</button>
        {anyOpen
          ? <button className="btn xs" onClick={() => setClosed(true)} title="Join the last point back to the first">Close path</button>
          : <button className="btn xs ghost" onClick={() => setClosed(false)} title="Remove the side from the last point back to the first">Open path</button>}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- text

function TextFields(p: { units: Units; shape: CamShape; d: TextDraw; change: Props["change"]; onMsg: Props["onMsg"] }) {
  const u = p.units;
  const [fonts, setFonts] = useState<FontInfo[]>([]);
  const [draft, setDraft] = useState<TextDraw>(p.d);
  const first = useRef(true);
  useEffect(() => void loadFonts().then(setFonts).catch(() => {}), []);
  // Moves and resizes done elsewhere update the recipe; keep the boxes in step.
  useEffect(() => setDraft((cur) => (cur.text === p.d.text && cur.font.path === p.d.font.path ? { ...cur, x: p.d.x, y: p.d.y, height: p.d.height, spacing: p.d.spacing } : cur)), [p.d]);
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    if (!draft.text.trim()) return;
    const t = window.setTimeout(async () => {
      try {
        const polys = await textPolys(draft);
        const id = p.shape.id;
        p.change((j) => ({ ...j, shapes: j.shapes.map((s) => (s.id === id ? { ...withDraw(s, draft, polys), name: `Text "${draft.text.split("\n")[0].slice(0, 20)}"` } : s)) }), `text-${id}`);
      } catch (e) {
        p.onMsg({ level: "error", text: errText(e) });
      }
    }, 250);
    return () => window.clearTimeout(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [draft.text, draft.font.path, draft.font.index, draft.height, draft.spacing, draft.line_gap, draft.align]);
  const set = (patch: Partial<TextDraw>) => setDraft((d) => ({ ...d, ...patch }));
  const fmt = (mm: number) => +fromMm(mm, u).toFixed(u === "in" ? 3 : 1);
  const families = Array.from(new Set(fonts.map((f) => f.family)));
  return (
    <div className="cam-text">
      <textarea className="input cam-textarea" rows={2} value={draft.text} onChange={(e) => set({ text: e.target.value })} aria-label="Text" placeholder="Type the text" />
      <label className="field">
        Font
        <select className="select" value={`${draft.font.path}#${draft.font.index}`} onChange={(e) => {
          const f = fonts.find((x) => `${x.path}#${x.index}` === e.target.value);
          if (!f) return;
          const font = { name: f.name, path: f.path, index: f.index };
          rememberFont(font);
          set({ font });
        }}>
          {!fonts.some((f) => f.path === draft.font.path && f.index === draft.font.index) && <option value={`${draft.font.path}#${draft.font.index}`}>{draft.font.name}</option>}
          {families.map((fam) => (
            <optgroup key={fam} label={fam}>
              {fonts.filter((f) => f.family === fam).map((f) => <option key={`${f.path}#${f.index}`} value={`${f.path}#${f.index}`}>{f.name}</option>)}
            </optgroup>
          ))}
        </select>
      </label>
      <div className="cam-grid">
        <label className="field">Letter height ({u})<NumInput value={fmt(draft.height)} step={u === "in" ? 0.125 : 1} min={0.5} onChange={(v) => set({ height: Math.max(0.5, toMm(v, u)) })} /></label>
        <label className="field">Spacing ({u})<NumInput value={fmt(draft.spacing)} step={u === "in" ? 0.01 : 0.2} onChange={(v) => set({ spacing: toMm(v, u) })} /></label>
        <label className="field">Line gap (×)<NumInput value={draft.line_gap} step={0.1} min={0.6} onChange={(v) => set({ line_gap: Math.max(0.6, v) })} /></label>
      </div>
      <div className="seg cam-seg">
        {(["left", "center", "right"] as const).map((a) => <button key={a} className={draft.align === a ? "on" : ""} onClick={() => {
          // Keep the text where it is: the start point moves to the new edge.
          const b = shapeBox(p.shape);
          set({ align: a, x: a === "left" ? b.x0 : a === "center" ? (b.x0 + b.x1) / 2 : b.x1 });
        }}>{a === "left" ? "Left" : a === "center" ? "Center" : "Right"}</button>)}
      </div>
    </div>
  );
}
