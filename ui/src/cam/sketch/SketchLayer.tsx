// The sketch on the CAM page's drawing area: draws the curves, points, constraint badges and
// dimensions, and runs the tools (click to place, drag to move with the solver live).
// The canvas owns pan and zoom and hands the pointer events here while sketching.
import { forwardRef, useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import { fromMm, toMm, type Units } from "../../format";
import {
  arcAngles, entPoints, flatten, indexOf, isDim, measure, mergePoints, ORIGIN, radiusOf, remove, solve, splinePts,
  type Index, type P, type SkCon, type SkEnt, type Sketch, type Solved,
} from "./core.ts";
import {
  addLine, addPoint, addSpline, arc3, arcC, arcTangent, circle, circleThrough, constrain, dimAnchor, dimFor, fillet, leaving, polygon,
  rect2, rect3, rectC, setDim, slot, toggleConstruction, trim, WISH_LABEL, WISH_NEEDS, type Made, type Pick, type RectKind, type SlotKind, type Wish,
} from "./tools.ts";

export type SkTool = "line" | RectKind | "circle" | "circle2" | "circle3" | "arc3" | "arcc" | "arct" | SlotKind | "poly" | "spline" | "point" | "fillet" | "trim" | "dim" | `con:${Wish}`;
export type SkOpts = { sides: number; flat: boolean; filletR: number };
export type SkApi = { down: (e: React.PointerEvent, at: P) => void; move: (e: React.PointerEvent, at: P) => void; up: (e: React.PointerEvent) => void; dbl: (at: P) => void; cancel: () => void };
export type SkLayerProps = {
  sketch: Sketch;
  solved: Solved;
  tool: SkTool | null;
  setTool: (t: SkTool | null) => void;
  opts: SkOpts;
  /** Picked things, in the order picked: "p:id" points, "e:id" curves, "c:id" constraints and dimensions. */
  sel: Set<string>;
  setSel: (s: Set<string>) => void;
  onChange: (sk: Sketch, group?: string) => void;
  onMsg: (text: string | null, level?: "info" | "error") => void;
  onHint: (text: string) => void;
  units: Units;
  grid: number;
  snap: boolean;
};
type Ctx = { W: (x: number, y: number) => P; scale: number; onCursor: (p: P | null) => void };

type Spec = { n: number; make: (sk: Sketch, k: Pick[], o: SkOpts) => Made | null; hint: string[] };
const SPEC: Partial<Record<SkTool, Spec>> = {
  line: { n: 2, make: (s, [a, b]) => addLine(s, a, b), hint: ["Click where the line starts", "Click the next point · Esc or double-click ends the run · click the first point to close"] },
  rect2: { n: 2, make: (s, [a, b]) => rect2(s, a, b), hint: ["Click one corner", "Click the opposite corner"] },
  rectc: { n: 2, make: (s, [a, b]) => rectC(s, a, b), hint: ["Click the center", "Click a corner"] },
  rect3: { n: 3, make: (s, [a, b, c]) => rect3(s, a, b, c.p), hint: ["Click the first corner", "Click the end of that side", "Click how far the rectangle reaches"] },
  circle: { n: 2, make: (s, [a, b]) => circle(s, a, b), hint: ["Click the center", "Click the size"] },
  circle2: { n: 2, make: (s, k) => circleThrough(s, k), hint: ["Click one side of the circle", "Click the opposite side"] },
  circle3: { n: 3, make: (s, k) => circleThrough(s, k), hint: ["Click a point on the circle", "Click a second point on it", "Click a third point on it"] },
  arc3: { n: 3, make: (s, [a, b, m]) => arc3(s, a, b, m.p), hint: ["Click where the arc starts", "Click where it ends", "Click a point it passes through"] },
  arcc: { n: 3, make: (s, [c, a, e]) => arcC(s, c, a, e.p), hint: ["Click the center", "Click where the arc starts", "Click where it ends"] },
  arct: { n: 2, make: (s, [a, b]) => (a.point ? arcTangent(s, a.point, b) : null), hint: ["Click the end of a line or arc to carry on from", "Click where the arc ends"] },
  slot: { n: 3, make: (s, [a, b, c]) => slot(s, "slot", a, b, c.p), hint: ["Click the center of one end", "Click the center of the other end", "Click the width"] },
  sloto: { n: 3, make: (s, [a, b, c]) => slot(s, "sloto", a, b, c.p), hint: ["Click one tip of the slot", "Click the other tip", "Click the width"] },
  slotc: { n: 3, make: (s, [a, b, c]) => slot(s, "slotc", a, b, c.p), hint: ["Click the middle of the slot", "Click the center of one end", "Click the width"] },
  poly: { n: 2, make: (s, [a, b], o) => polygon(s, a, b.p, o.sides, o.flat), hint: ["Click the center", "Click a corner (or the middle of a side)"] },
  point: { n: 1, make: (s, [a]) => addPoint(s, a), hint: ["Click to place a point (for drilling, or to dimension to)"] },
};

const hyp = (a: P, b: P) => Math.hypot(a[0] - b[0], a[1] - b[1]);

/** The nearest curve to a spot, and the spot on it. */
function nearestEnt(S: Sketch, ix: Index, at: P, reach: number, skip?: (e: SkEnt) => boolean): { id: string; p: P; d: number } | null {
  let best: { id: string; p: P; d: number } | null = null;
  const seg = (a: P, b: P): P => {
    const dx = b[0] - a[0], dy = b[1] - a[1];
    const t = Math.max(0, Math.min(1, ((at[0] - a[0]) * dx + (at[1] - a[1]) * dy) / (dx * dx + dy * dy || 1)));
    return [a[0] + dx * t, a[1] + dy * t];
  };
  for (const e of S.ents) {
    if (e.kind === "point" || skip?.(e)) continue;
    let q: P | null = null;
    if (e.kind === "line") { const [a, b] = flatten(e, ix); q = seg(a, b); }
    else if (e.kind === "circle" || e.kind === "arc") {
      const c = ix.pt.get(e.c)!, r = radiusOf(e, ix);
      const d = Math.hypot(at[0] - c.x, at[1] - c.y) || 1;
      q = [c.x + ((at[0] - c.x) / d) * r, c.y + ((at[1] - c.y) / d) * r];
      if (e.kind === "arc") {
        const [a0, a1] = arcAngles(e, ix);
        let a = Math.atan2(q[1] - c.y, q[0] - c.x);
        while (a < a0) a += 2 * Math.PI;
        if (a > a1) { const A = ix.pt.get(e.a)!, B = ix.pt.get(e.b)!; q = hyp(at, [A.x, A.y]) < hyp(at, [B.x, B.y]) ? [A.x, A.y] : [B.x, B.y]; }
      }
    } else {
      const pts = flatten(e, ix);
      for (let i = 0; i + 1 < pts.length; i++) { const s = seg(pts[i], pts[i + 1]); if (!q || hyp(at, s) < hyp(at, q)) q = s; }
    }
    if (!q) continue;
    const d = hyp(at, q);
    if (d < reach && (!best || d < best.d)) best = { id: e.id, p: q, d };
  }
  return best;
}

function nearestPoint(S: Sketch, at: P, reach: number, skip?: Set<string>): string | null {
  let best: string | null = null, bd = reach;
  for (const p of S.points) {
    if (skip?.has(p.id)) continue;
    const d = Math.hypot(p.x - at[0], p.y - at[1]);
    if (d < bd) { bd = d; best = p.id; }
  }
  return best;
}

/** Where a click with a drawing tool lands: an existing point, a line's middle, on a curve,
 *  the grid, or level / plumb with the point before it. */
function pickAt(S: Sketch, ix: Index, at: P, scale: number, o: { grid: number; snap: boolean; free: boolean; ref?: P; skip?: Set<string> }): Pick {
  if (!o.free) {
    const pid = nearestPoint(S, at, 9 / scale, o.skip);
    if (pid) { const p = ix.pt.get(pid)!; return { p: [p.x, p.y], point: pid, kind: "point" }; }
    const skipEnt = (e: SkEnt) => !!o.skip && entPoints(e).some((id) => o.skip!.has(id));
    for (const e of S.ents) if (e.kind === "line" && !skipEnt(e)) {
      const [a, b] = flatten(e, ix);
      const m: P = [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2];
      if (hyp(at, m) < 8 / scale) return { p: m, mid: e.id, kind: "mid" };
    }
    const on = nearestEnt(S, ix, at, 7 / scale, skipEnt);
    if (on) return { p: on.p, on: on.id, kind: "on" };
  }
  const g = o.grid;
  const out: Pick = o.snap && !o.free && g > 0 ? { p: [Math.round(at[0] / g) * g, Math.round(at[1] / g) * g], kind: "grid" } : { p: at, kind: "free" };
  if (o.ref && !o.free) {
    const dx = Math.abs(out.p[0] - o.ref[0]) * scale, dy = Math.abs(out.p[1] - o.ref[1]) * scale;
    if (dy < 7 && dx > 7) { out.p = [out.p[0], o.ref[1]]; out.h = true; }
    else if (dx < 7 && dy > 7) { out.p = [o.ref[0], out.p[1]]; out.v = true; }
  }
  return out;
}

/** "1.5", "3/8", "1 3/8", with an optional mm or in on the end. Returns mm. */
export function parseLen(text: string, u: Units): number | null {
  let s = text.trim().toLowerCase();
  let unit: Units = u;
  if (s.endsWith("mm")) { unit = "mm"; s = s.slice(0, -2); }
  else if (s.endsWith("in")) { unit = "in"; s = s.slice(0, -2); }
  else if (s.endsWith('"')) { unit = "in"; s = s.slice(0, -1); }
  s = s.trim();
  const f = /^(?:(\d*\.?\d+)\s+)?(\d+)\s*\/\s*(\d+)$/.exec(s);
  const v = f ? Number(f[1] ?? 0) + Number(f[2]) / Number(f[3]) : s === "" ? NaN : Number(s);
  return isFinite(v) ? toMm(v, unit) : null;
}

// Small pictures for the constraint badges and buttons (14 x 14).
export const CON_ICON: Record<string, JSX.Element> = {
  coincident: <><circle cx="7" cy="7" r="4.5" /><circle cx="7" cy="7" r="1.3" fill="currentColor" /></>,
  on: <><path d="M1.5 11C4 3 10 3 12.5 11" /><circle cx="7" cy="5" r="1.5" fill="currentColor" /></>,
  h: <path d="M2 7h10" />,
  v: <path d="M7 2v10" />,
  par: <path d="M3 12l4-10M7 12l4-10" />,
  perp: <path d="M2 11.5h10M7 11.5v-9" />,
  tan: <><circle cx="7" cy="8.5" r="3.5" /><path d="M1.5 5h11" /></>,
  eq: <path d="M3 5h8M3 9h8" />,
  concentric: <><circle cx="7" cy="7" r="5" /><circle cx="7" cy="7" r="2.2" /></>,
  mid: <><path d="M1.5 10h11" /><path d="M7 9.5l-2.5-5h5z" fill="currentColor" /></>,
  col: <><path d="M1.5 7h4M8.5 7h4" /><circle cx="7" cy="7" r="0.8" fill="currentColor" /></>,
  sym: <><path d="M7 1.5v11" strokeDasharray="2 1.5" /><path d="M5 4L2 7l3 3zM9 4l3 3-3 3z" /></>,
  fix: <><rect x="3.5" y="6.5" width="7" height="5.5" rx="1" /><path d="M5 6.5V4.5a2 2 0 014 0v2" /></>,
};

export const SketchLayer = forwardRef<SkApi, SkLayerProps & Ctx>(function SketchLayer(p, ref) {
  const { W, scale, units: u } = p;
  const [picks, setPicks] = useState<Pick[]>([]);
  const chain = useRef<string | null>(null);
  const [hover, setHover] = useState<Pick | null>(null);
  const [hov, setHov] = useState<string | null>(null);
  const [live, setLive] = useState<Sketch | null>(null);
  const [box, setBox] = useState<{ a: P; b: P; add: boolean } | null>(null);
  const [edit, setEdit] = useState<{ con: SkCon; isNew: boolean } | null>(null);
  const [dimPos, setDimPos] = useState<{ id: string; o: P } | null>(null);
  const drag = useRef<null | { kind: "pts"; ids: string[]; grab: P; base: Map<string, P>; moved: boolean; one: string | null } | { kind: "rad"; ent: string; moved: boolean } | { kind: "dim"; id: string; anchor: P; moved: boolean }>(null);
  const liveRef = useRef<Sketch | null>(null);
  liveRef.current = live;

  const S = live ?? p.sketch;
  const ix = useMemo(() => indexOf(S), [S]);
  const pt = (id: string): P => { const q = ix.pt.get(id); return q ? [q.x, q.y] : [0, 0]; };
  const fmtLen = (mm: number) => String(+fromMm(mm, u).toFixed(u === "in" ? 4 : 2));

  // Leaving a tool drops what it had half made.
  useEffect(() => {
    setPicks([]);
    chain.current = null;
    editing.current = null;
    setEdit(null);
  }, [p.tool]);

  const spec = p.tool ? SPEC[p.tool] : undefined;
  const wish = p.tool?.startsWith("con:") ? (p.tool.slice(4) as Wish) : null;
  useEffect(() => {
    let h = "Click to pick · drag points and lines to move them · double-click a dimension to change it · Del removes · X makes construction lines";
    if (spec) h = spec.hint[Math.min(picks.length, spec.hint.length - 1)];
    else if (p.tool === "spline") h = picks.length ? "Click the next point · Enter or double-click ends · click the first point to close" : "Click where the curve starts";
    else if (p.tool === "fillet") h = "Click a corner where two lines meet";
    else if (p.tool === "trim") h = "Click the piece to cut away";
    else if (p.tool === "dim") h = p.sel.size ? "Click where the dimension goes (or click a second thing to measure between)" : "Click a line, circle, arc or point to dimension";
    else if (wish) h = `${WISH_LABEL[wish]}: click ${WISH_NEEDS[wish] ?? "what to constrain"}`;
    p.onHint(h);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [p.tool, picks.length, p.sel.size]);

  /** Solve and hand the sketch back. Tools that add geometry try again without the guessed
   *  constraints (level, on-a-curve) if those don't fit. */
  const commit = (sk: Sketch, group?: string): boolean => {
    const s = solve(sk);
    if (!s.ok) return false;
    p.onChange(s.sketch, group);
    return true;
  };
  const make = (k: Pick[]): Made | null => {
    if (!spec) return null;
    let m = spec.make(p.sketch, k, p.opts);
    if (m && !commit(m.sketch)) {
      m = spec.make(p.sketch, k.map((q) => ({ p: q.p, point: q.point, kind: q.kind })), p.opts);
      if (m && !commit(m.sketch)) m = null;
    }
    if (!m) p.onMsg("That doesn't fit there with the sketch's constraints.", "error");
    else p.onMsg(null);
    return m;
  };

  const pickNow = (e: { altKey: boolean }, at: P): Pick => {
    const prev = picks[picks.length - 1];
    return pickAt(p.sketch, ix, at, scale, { grid: p.grid, snap: p.snap, free: e.altKey, ref: p.tool === "line" && prev ? prev.p : undefined });
  };
  const hitKey = (at: P): string | null => {
    const pid = nearestPoint(S, at, 9 / scale);
    if (pid) return `p:${pid}`;
    const en = nearestEnt(S, ix, at, 7 / scale);
    return en ? `e:${en.id}` : null;
  };
  const endSpline = (closed: boolean) => {
    const k = picks.filter((q, i) => i === 0 || hyp(q.p, picks[i - 1].p) > 1e-6);
    setPicks([]);
    if (k.length < 2) return;
    const m = addSpline(p.sketch, k, closed);
    if (m && !commit(m.sketch)) p.onMsg("That curve doesn't fit with the sketch's constraints.", "error");
  };

  // The box can close twice (Enter, then losing focus as it goes away): only the first counts.
  const editing = useRef<{ con: SkCon; isNew: boolean } | null>(null);
  const openEdit = (con: SkCon, isNew: boolean) => { editing.current = { con, isNew }; setEdit({ con, isNew }); };
  const closeEdit = (text: string | null) => {
    const ed = editing.current;
    editing.current = null;
    setEdit(null);
    if (!ed || text === null) return;
    let v: number | null;
    if (ed.con.kind === "ang") v = Number(text.replace("°", ""));
    else {
      v = parseLen(text, u);
      if (v !== null && ed.con.kind === "rad" && ed.con.dia) v /= 2;
    }
    if (v === null || !isFinite(v)) return p.onMsg("Type a number (fractions like 3/8 work).", "error");
    const r = setDim(p.sketch, { ...ed.con, v });
    if ("error" in r) return p.onMsg(r.error, "error");
    p.onMsg(null);
    p.onChange(r.sketch);
    if (ed.isNew) p.setSel(new Set());
  };

  const down = (e: React.PointerEvent, at: P) => {
    if (edit) return;
    const tool = p.tool;
    if (spec) {
      const pk = pickNow(e, at);
      if (tool === "arct" && !picks.length && !(pk.point && leaving(p.sketch, pk.point))) return p.onMsg("Start on the end of a line or arc: the new arc carries on smoothly from it.", "error");
      const k = [...picks, pk];
      if (k.length < spec.n) return setPicks(k);
      const m = make(k);
      if (tool === "line" && m?.last) {
        const made = m.sketch.ents.find((x) => x.id === m.made[0]);
        if (!chain.current && made?.kind === "line") chain.current = made.a;
        // Back on the first point: the shape is closed, so the run ends.
        if (pk.point && pk.point === chain.current && picks[0].point !== chain.current) { chain.current = null; setPicks([]); }
        else setPicks([{ p: pk.p, point: m.last, kind: "point" }]);
      } else if (tool === "line") setPicks(m ? [] : picks);
      else setPicks([]);
      return;
    }
    if (tool === "spline") {
      const pk = pickNow(e, at);
      if (picks.length > 2 && hyp(pk.p, picks[0].p) * scale < 9) return endSpline(true);
      return setPicks([...picks, pk]);
    }
    if (tool === "fillet") {
      const pid = nearestPoint(p.sketch, at, 12 / scale);
      if (!pid) return p.onMsg("Click right on a corner where two lines meet.", "error");
      const r = fillet(p.sketch, pid, p.opts.filletR);
      if ("error" in r) return p.onMsg(r.error, "error");
      p.onMsg(null);
      return p.onChange(r.sketch);
    }
    if (tool === "trim") {
      const en = nearestEnt(p.sketch, ix, at, 8 / scale);
      if (!en) return;
      const t = trim(p.sketch, en.id, at);
      if (t && !commit(t)) p.onChange(t);
      return;
    }
    if (tool === "dim") {
      const key = hitKey(at);
      if (key && !p.sel.has(key) && p.sel.size < 2) return p.setSel(new Set([...p.sel, key]));
      const cand = dimFor(p.sketch, [...p.sel], at);
      // Opened just after this click, or the click itself would take the typing box's focus away.
      if (cand) return void window.setTimeout(() => openEdit(cand, true), 0);
      p.setSel(new Set());
      return p.onMsg(p.sel.size ? "Those can't be dimensioned together. Pick a line, a circle or arc, two points, two lines, or a point and a line." : null, "error");
    }
    if (wish) {
      const key = hitKey(at);
      if (!key) return p.setSel(new Set());
      const keys = [...p.sel].filter((k) => !k.startsWith("c:"));
      if (!keys.includes(key)) keys.push(key);
      const r = constrain(p.sketch, wish, keys);
      if (r === "more") return p.setSel(new Set(keys));
      p.setSel(new Set());
      if ("error" in r) return p.onMsg(r.error, "error");
      p.onMsg(null);
      return p.onChange(r.sketch);
    }
    // Picking and dragging.
    const key = hitKey(at);
    const add = e.shiftKey || e.ctrlKey || e.metaKey;
    if (!key) return setBox({ a: at, b: at, add });
    if (add) {
      const s = new Set(p.sel);
      if (s.has(key)) s.delete(key); else s.add(key);
      return p.setSel(s);
    }
    const group = p.sel.has(key) && p.sel.size > 1;
    if (!p.sel.has(key)) p.setSel(new Set([key]));
    const keys = group ? [...p.sel] : [key];
    const ids = new Set<string>();
    for (const k of keys) {
      if (k.startsWith("p:")) ids.add(k.slice(2));
      else if (k.startsWith("e:")) { const en = ix.ent.get(k.slice(2)); if (en) entPoints(en).forEach((id) => ids.add(id)); }
    }
    const en = key.startsWith("e:") ? ix.ent.get(key.slice(2)) : null;
    if (en?.kind === "circle" && !group) { drag.current = { kind: "rad", ent: en.id, moved: false }; return; }
    drag.current = { kind: "pts", ids: [...ids], grab: at, base: new Map([...ids].map((id) => [id, pt(id)])), moved: false, one: key.startsWith("p:") && !group ? key.slice(2) : null };
  };

  const move = (e: React.PointerEvent, at: P) => {
    const d = drag.current;
    if (d?.kind === "dim") {
      d.moved = true;
      setDimPos({ id: d.id, o: [at[0] - d.anchor[0], at[1] - d.anchor[1]] });
      return;
    }
    if (d?.kind === "rad") {
      const en = ix.ent.get(d.ent);
      if (en?.kind !== "circle") return;
      d.moved = true;
      const s = solve(liveRef.current ?? p.sketch, { radii: { [d.ent]: hyp(at, pt(en.c)) } }, false);
      if (s.ok) setLive(s.sketch);
      p.onCursor(at);
      return;
    }
    if (d?.kind === "pts") {
      if (!d.moved && hyp(at, d.grab) * scale < 4) return;
      d.moved = true;
      let dx = at[0] - d.grab[0], dy = at[1] - d.grab[1];
      if (d.one) {
        // One point: it can land on another point, a curve, or the grid.
        const pk = pickAt(liveRef.current ?? p.sketch, ix, at, scale, { grid: p.grid, snap: p.snap, free: e.altKey, skip: new Set([d.one]) });
        const b = d.base.get(d.one)!;
        dx = pk.p[0] - b[0];
        dy = pk.p[1] - b[1];
        setHover(pk.kind === "free" ? null : pk);
      }
      const pts: Record<string, P> = {};
      for (const id of d.ids) { const b = d.base.get(id)!; pts[id] = [b[0] + dx, b[1] + dy]; }
      const s = solve(liveRef.current ?? p.sketch, { pts }, false);
      if (s.ok) setLive(s.sketch);
      p.onCursor(at);
      return;
    }
    if (box) { setBox({ ...box, b: at }); return; }
    if (spec || p.tool === "spline") {
      const pk = pickNow(e, at);
      setHover(pk);
      setHov(null);
      p.onCursor(pk.p);
      return;
    }
    setHover(p.tool === "dim" ? { p: at, kind: "free" } : null);
    p.onCursor(at);
    if (p.tool === "trim") { const en = nearestEnt(S, ix, at, 8 / scale); setHov(en ? `e:${en.id}` : null); }
    else if (p.tool === "fillet") { const pid = nearestPoint(S, at, 12 / scale); setHov(pid ? `p:${pid}` : null); }
    else setHov(hitKey(at));
  };

  const up = () => {
    const d = drag.current;
    drag.current = null;
    setHover(null);
    if (d?.kind === "dim") {
      const pos = dimPos;
      setDimPos(null);
      if (d.moved && pos) p.onChange({ ...p.sketch, cons: p.sketch.cons.map((c) => (c.id === pos.id ? { ...c, o: pos.o } : c)) }, "dim-move");
      return;
    }
    if (d) {
      const lv = liveRef.current;
      setLive(null);
      if (!d.moved || !lv) return;
      if (d.kind === "pts" && d.one) {
        // Dropped on another point: join them (coincident), the way Fusion does.
        const me = lv.points.find((q) => q.id === d.one);
        const other = me && lv.points.find((q) => q.id !== d.one && Math.hypot(q.x - me.x, q.y - me.y) < 1e-6);
        if (me && other) {
          const s = solve(mergePoints(lv, d.one, other.id));
          if (s.ok) { p.setSel(new Set()); return p.onChange(s.sketch); }
        }
      }
      const s = solve(lv);
      p.onChange(s.ok ? s.sketch : lv);
      return;
    }
    if (box) {
      const x0 = Math.min(box.a[0], box.b[0]), x1 = Math.max(box.a[0], box.b[0]), y0 = Math.min(box.a[1], box.b[1]), y1 = Math.max(box.a[1], box.b[1]);
      const s = new Set(box.add ? p.sel : []);
      if ((x1 - x0) * scale > 4 || (y1 - y0) * scale > 4) {
        // Left to right: only what is fully inside. Right to left: anything the box touches.
        const touch = box.b[0] < box.a[0];
        const inside = (q: P) => q[0] >= x0 && q[0] <= x1 && q[1] >= y0 && q[1] <= y1;
        for (const en of p.sketch.ents) {
          const pts = en.kind === "point" ? [pt(en.p)] : flatten(en, ix);
          if (touch ? pts.some(inside) : pts.every(inside)) s.add(`e:${en.id}`);
        }
      }
      p.setSel(s);
      setBox(null);
    }
  };

  const dbl = () => {
    if (p.tool === "line") { setPicks([]); chain.current = null; }
    else if (p.tool === "spline") endSpline(false);
  };
  /** The drag was called off (the system took the pointer away): everything stays as it was. */
  const cancel = () => { drag.current = null; setLive(null); setDimPos(null); setBox(null); setHover(null); };
  useImperativeHandle(ref, () => ({ down, move, up, dbl, cancel }));

  // Keys: Esc backs out one step at a time, Del removes, X toggles construction.
  const keyState = useRef({ picks, edit, tool: p.tool, sel: p.sel, sketch: p.sketch });
  keyState.current = { picks, edit, tool: p.tool, sel: p.sel, sketch: p.sketch };
  const act = useRef({ endSpline, setTool: p.setTool, setSel: p.setSel, onChange: p.onChange });
  act.current = { endSpline, setTool: p.setTool, setSel: p.setSel, onChange: p.onChange };
  useEffect(() => {
    const kd = (e: KeyboardEvent) => {
      const t = e.target;
      if (t instanceof HTMLElement && (t.isContentEditable || ["INPUT", "SELECT", "TEXTAREA"].includes(t.tagName))) return;
      if (document.querySelector(".backdrop")) return;
      const st = keyState.current, A = act.current;
      const k = e.key.toLowerCase();
      if (k === "escape") {
        if (st.picks.length) { setPicks([]); chain.current = null; }
        else if (st.tool) A.setTool(null);
        else if (st.sel.size) A.setSel(new Set());
      } else if (k === "enter" && st.tool === "spline") A.endSpline(false);
      else if (k === "enter" && st.tool === "line") { setPicks([]); chain.current = null; }
      else if (k === "delete" || k === "backspace") {
        e.preventDefault();
        if (st.picks.length) return setPicks(st.picks.slice(0, -1));
        const ids = new Set([...st.sel].map((x) => x.slice(2)));
        ids.delete(ORIGIN);
        if (!ids.size) return;
        const next = remove(st.sketch, ids);
        const s = solve(next);
        A.onChange(s.ok ? s.sketch : next);
        A.setSel(new Set());
      } else if (k === "x" && !e.ctrlKey && !e.metaKey) {
        const ids = new Set([...st.sel].filter((x) => x.startsWith("e:")).map((x) => x.slice(2)));
        if (ids.size) A.onChange(toggleConstruction(st.sketch, ids));
      }
    };
    window.addEventListener("keydown", kd);
    return () => window.removeEventListener("keydown", kd);
  }, []);

  // ---------------------------------------------------------------- drawing

  const scr = (q: P) => W(q[0], q[1]);
  const pathOf = (pts: P[], closed: boolean) => (pts.length ? `M${pts.map((q) => scr(q).map((n) => n.toFixed(1)).join(",")).join("L")}${closed ? "Z" : ""}` : "");
  const free = p.solved.free;
  const entFree = (e: SkEnt) => entPoints(e).some((id) => free.has(id)) || free.has(e.id);
  const selEnts = new Set([...p.sel].filter((k) => k.startsWith("e:")).map((k) => k.slice(2)));
  const selPts = new Set([...p.sel].filter((k) => k.startsWith("p:")).map((k) => k.slice(2)));
  const selCons = new Set([...p.sel].filter((k) => k.startsWith("c:")).map((k) => k.slice(2)));
  // Constraints light up the things they tie together when picked.
  const tied = new Set<string>();
  for (const c of S.cons) if (selCons.has(c.id)) { c.e?.forEach((id) => tied.add(`e:${id}`)); c.p?.forEach((id) => tied.add(`p:${id}`)); }

  /** A spot beside a curve for its badges: its middle, and which way is "out". */
  const badgeSpot = (e: SkEnt): { at: P; n: P } => {
    if (e.kind === "line") {
      const [a, b] = flatten(e, ix).map(scr);
      const L = Math.hypot(b[0] - a[0], b[1] - a[1]) || 1;
      let n: P = [-(b[1] - a[1]) / L, (b[0] - a[0]) / L];
      if (n[1] > 0) n = [-n[0], -n[1]];
      return { at: [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2], n };
    }
    if (e.kind === "circle" || e.kind === "arc") {
      const c = pt(e.c), r = radiusOf(e, ix);
      const ang = e.kind === "arc" ? (() => { const [a0, a1] = arcAngles(e, ix); return (a0 + a1) / 2; })() : Math.PI / 4;
      return { at: scr([c[0] + r * Math.cos(ang), c[1] + r * Math.sin(ang)]), n: [Math.cos(ang), -Math.sin(ang)] };
    }
    const pts = e.kind === "point" ? [pt(e.p)] : flatten(e, ix);
    return { at: scr(pts[Math.floor(pts.length / 2)]), n: [0, -1] };
  };

  const badges: JSX.Element[] = [];
  const stack = new Map<string, number>();
  const badge = (c: SkCon, key: string, at: P, n: P) => {
    const i = stack.get(key) ?? 0;
    stack.set(key, i + 1);
    const x = at[0] + n[0] * 15 + i * 17 * Math.abs(n[1]) - 7, y = at[1] + n[1] * 15 + i * 17 * Math.abs(n[0]) - 7;
    const icon = c.kind === "on" ? "on" : c.kind;
    badges.push(
      <g key={`${c.id}-${key}`} transform={`translate(${x.toFixed(1)},${y.toFixed(1)})`} className={`sk-badge${selCons.has(c.id) ? " sel" : ""}`}
        onPointerDown={(e) => { if (e.button !== 0) return; e.stopPropagation(); const s = new Set(e.shiftKey ? p.sel : []); if (s.has(`c:${c.id}`)) s.delete(`c:${c.id}`); else s.add(`c:${c.id}`); p.setSel(s); }}>
        <title>{WISH_LABEL[c.kind]} (click, then Del to remove)</title>
        <rect width="14" height="14" rx="3" />
        <g className="sk-badge-icon">{CON_ICON[icon]}</g>
      </g>,
    );
  };
  for (const c of S.cons) {
    if (isDim(c)) continue;
    if ((c.kind === "on" || c.kind === "mid") && c.p?.[0]) { badge(c, `p:${c.p[0]}`, scr(pt(c.p[0])), [0.7, -0.7]); continue; }
    if (c.e?.length) for (const id of c.e) { const en = ix.ent.get(id); if (en) { const s = badgeSpot(en); badge(c, `e:${id}`, s.at, s.n); } }
    else if (c.p?.length === 2) { const a = scr(pt(c.p[0])), b = scr(pt(c.p[1])); badge(c, `m:${c.p.join()}`, [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2], [0, -1]); }
    // Equal sides of which a corner was rounded or an end trimmed: beside what is left of each.
    else if (c.kind === "eq" && c.p?.length === 4) for (const [a, b] of [[c.p[0], c.p[1]], [c.p[2], c.p[3]]].map((q) => q.map(pt))) {
      const len = hyp(a, b) || 1, along = (q: P) => ((q[0] - a[0]) * (b[0] - a[0]) + (q[1] - a[1]) * (b[1] - a[1])) / len;
      const lies = (q: P) => Math.abs((b[0] - a[0]) * (q[1] - a[1]) - (b[1] - a[1]) * (q[0] - a[0])) / len < 1e-4 && along(q) > -1e-4 && along(q) < len + 1e-4;
      const left = S.ents.find((e) => e.kind === "line" && !e.con && lies(pt(e.a)) && lies(pt(e.b)));
      if (left) { const s = badgeSpot(left); badge(c, `e:${left.id}`, s.at, s.n); }
      else badge(c, `m:${a.join()},${b.join()}`, scr([(a[0] + b[0]) / 2, (a[1] + b[1]) / 2]), [0, -1]);
    }
  }

  /** The lines, label spot and text of a dimension, on screen. */
  const dimGeom = (c: SkCon, T: Sketch = S): { d: string; at: P; text: string } | null => {
    const tix = T === S ? ix : indexOf(T);
    const tp = (id: string): P | null => { const q = tix.pt.get(id); return q ? [q.x, q.y] : null; };
    const o = dimPos?.id === c.id ? dimPos.o : c.o ?? [0, 0];
    const anchor = dimAnchor(T, c);
    const L: P = [anchor[0] + o[0], anchor[1] + o[1]];
    const val = c.v ?? measure(T, c);
    const ln = (a: P, b: P) => `M${scr(a).map((n) => n.toFixed(1)).join(",")}L${scr(b).map((n) => n.toFixed(1)).join(",")}`;
    if (c.kind === "rad") {
      const en = tix.ent.get(c.e![0]);
      if (!en || (en.kind !== "circle" && en.kind !== "arc")) return null;
      const cc = tp(en.c)!, r = radiusOf(en, tix);
      const dl = Math.hypot(L[0] - cc[0], L[1] - cc[1]);
      const dir: P = dl < 1e-9 ? [1, 0] : [(L[0] - cc[0]) / dl, (L[1] - cc[1]) / dl];
      const edge: P = [cc[0] + dir[0] * r, cc[1] + dir[1] * r];
      const from: P = c.dia ? [cc[0] - dir[0] * r, cc[1] - dir[1] * r] : cc;
      return { d: ln(from, dl > r ? L : edge), at: scr(L), text: `${c.dia ? "Ø" : "R"}${fmtLen(c.dia ? val * 2 : val)}` };
    }
    if (c.kind === "ang") {
      const R = Math.max(Math.hypot(o[0], o[1]), 4 / scale);
      const dirOf = (id: string, rev?: boolean): number | null => {
        const en = tix.ent.get(id);
        if (en?.kind !== "line") return null;
        const [a, b] = flatten(en, tix);
        return rev ? Math.atan2(a[1] - b[1], a[0] - b[0]) : Math.atan2(b[1] - a[1], b[0] - a[0]);
      };
      const a0 = dirOf(c.e![0], c.r?.[0]), a1r = dirOf(c.e![1], c.r?.[1]);
      if (a0 === null || a1r === null) return null;
      let a1 = a1r;
      while (a1 < a0) a1 += 2 * Math.PI;
      const n = 24;
      const arc = Array.from({ length: n + 1 }, (_, k) => { const a = a0 + ((a1 - a0) * k) / n; return [anchor[0] + R * Math.cos(a), anchor[1] + R * Math.sin(a)] as P; });
      return { d: pathOf(arc, false), at: scr(L), text: `${+val.toFixed(2)}°` };
    }
    let a: P | null, b: P | null;
    if (c.kind === "pld") {
      const en = tix.ent.get(c.e![0]);
      a = tp(c.p![0]);
      if (en?.kind !== "line" || !a) return null;
      const [la, lb] = flatten(en, tix);
      const ux = lb[0] - la[0], uy = lb[1] - la[1], t = ((a[0] - la[0]) * ux + (a[1] - la[1]) * uy) / (ux * ux + uy * uy || 1);
      b = [la[0] + ux * t, la[1] + uy * t];
    } else { a = tp(c.p![0]); b = tp(c.p![1]); }
    if (!a || !b) return null;
    let a2: P, b2: P;
    if (c.kind === "dx") { a2 = [a[0], L[1]]; b2 = [b[0], L[1]]; }
    else if (c.kind === "dy") { a2 = [L[0], a[1]]; b2 = [L[0], b[1]]; }
    else {
      const d = Math.hypot(b[0] - a[0], b[1] - a[1]) || 1;
      const n: P = [-(b[1] - a[1]) / d, (b[0] - a[0]) / d];
      const off = (L[0] - a[0]) * n[0] + (L[1] - a[1]) * n[1];
      a2 = [a[0] + n[0] * off, a[1] + n[1] * off];
      b2 = [b[0] + n[0] * off, b[1] + n[1] * off];
    }
    return { d: `${ln(a, a2)}${ln(b, b2)}${ln(a2, b2)}`, at: scr(L), text: fmtLen(val) };
  };

  // What the tool in hand would make with the next click.
  let preview: JSX.Element | null = null;
  if (hover && (spec || p.tool === "spline") && !drag.current) {
    let d = "";
    if (p.tool === "spline") d = pathOf(splinePts([...picks.map((q) => q.p), hover.p], false), false);
    else if (spec && picks.length + 1 === spec.n) {
      const m = spec.make(p.sketch, [...picks, hover], p.opts);
      if (m) { const mix = indexOf(m.sketch); d = m.made.map((id) => { const en = mix.ent.get(id)!; return pathOf(flatten(en, mix), en.kind === "circle"); }).join(""); }
    } else if (picks.length) d = pathOf([...picks.map((q) => q.p), hover.p], false);
    const tip = scr(hover.p);
    const prev = picks[picks.length - 1];
    const label = p.tool === "line" && prev ? fmtLen(hyp(prev.p, hover.p)) : (p.tool === "circle" || p.tool === "poly") && prev ? `Ø${fmtLen(2 * hyp(prev.p, hover.p))}` : p.tool === "rect2" && prev ? `${fmtLen(Math.abs(hover.p[0] - prev.p[0]))} × ${fmtLen(Math.abs(hover.p[1] - prev.p[1]))}` : "";
    preview = (
      <g pointerEvents="none">
        <path d={d} className="sk-preview" />
        {label && <text x={tip[0] + 14} y={tip[1] - 12} className="cam-dim">{label} {u}</text>}
        {(hover.h || hover.v) && <g transform={`translate(${tip[0] + 10},${tip[1] + 8})`} className="sk-badge infer"><rect width="14" height="14" rx="3" /><g className="sk-badge-icon">{CON_ICON[hover.h ? "h" : "v"]}</g></g>}
      </g>
    );
  }
  const snapMark = hover && hover.kind !== "free" && (() => {
    const [x, y] = scr(hover.p);
    if (hover.kind === "grid") return <path d={`M${x - 6},${y}h12M${x},${y - 6}v12`} className="cam-snap grid" pointerEvents="none" />;
    if (hover.kind === "mid") return <path d={`M${x},${y - 7}L${x + 7},${y + 5}H${x - 7}Z`} className="cam-snap" pointerEvents="none" />;
    if (hover.kind === "on") return <path d={`M${x - 5},${y - 5}l10,10M${x - 5},${y + 5}l10,-10`} className="cam-snap" pointerEvents="none" />;
    return <rect x={x - 6} y={y - 6} width={12} height={12} className="cam-snap" pointerEvents="none" />;
  })();
  const dimPreview = p.tool === "dim" && hover && !edit && p.sel.size ? dimFor(p.sketch, [...p.sel], hover.p) : null;
  const dimPrevGeom = dimPreview ? dimGeom(dimPreview, p.sketch) : null;

  const editGeom = edit ? dimGeom(edit.con, p.sketch) : null;
  const editText = edit ? (edit.con.kind === "ang" ? String(+(edit.con.v ?? 0).toFixed(3)) : fmtLen((edit.con.v ?? 0) * (edit.con.dia ? 2 : 1))) : "";

  return (
    <g className="sk-layer">
      {S.ents.map((e) => {
        if (e.kind === "point") return null;
        const key = `e:${e.id}`;
        const cls = `sk-ent${e.con ? " con" : ""}${entFree(e) ? "" : " def"}${selEnts.has(e.id) ? " sel" : ""}${tied.has(key) ? " tied" : ""}${hov === key ? (p.tool === "trim" ? " cut" : " hov") : ""}`;
        return <path key={e.id} d={pathOf(flatten(e, ix), e.kind === "circle" || (e.kind === "spline" && !!e.closed))} className={cls} />;
      })}
      {S.points.map((q) => {
        const [x, y] = scr([q.x, q.y]);
        const key = `p:${q.id}`;
        const cls = `sk-pt${q.fixed ? " fixed" : free.has(q.id) ? "" : " def"}${selPts.has(q.id) ? " sel" : ""}${tied.has(key) ? " tied" : ""}${hov === key ? " hov" : ""}`;
        return q.id === ORIGIN ? <circle key={q.id} cx={x} cy={y} r={5} className={cls} /> : <rect key={q.id} x={x - 3} y={y - 3} width={6} height={6} className={cls} />;
      })}
      {badges}
      {S.cons.filter(isDim).map((c) => {
        const g = dimGeom(c);
        if (!g || edit?.con.id === c.id) return null;
        const w = g.text.length * 7.2 + 10;
        return (
          <g key={c.id} className={`sk-dim${selCons.has(c.id) ? " sel" : ""}`}>
            <path d={g.d} />
            <rect x={g.at[0] - w / 2} y={g.at[1] - 10} width={w} height={20} rx={4} className="sk-dim-box"
              onPointerDown={(e) => {
                if (e.button !== 0 || p.tool) return;
                e.stopPropagation();
                p.setSel(new Set(e.shiftKey ? [...p.sel, `c:${c.id}`] : [`c:${c.id}`]));
                drag.current = { kind: "dim", id: c.id, anchor: dimAnchor(p.sketch, c), moved: false };
              }}
              onDoubleClick={(e) => { e.stopPropagation(); openEdit(c, false); }}>
              <title>Double-click to change · drag to move · Del removes</title>
            </rect>
            <text x={g.at[0]} y={g.at[1] + 4} textAnchor="middle" pointerEvents="none">{g.text}</text>
          </g>
        );
      })}
      {dimPrevGeom && (
        <g className="sk-dim ghost" pointerEvents="none">
          <path d={dimPrevGeom.d} />
          <text x={dimPrevGeom.at[0]} y={dimPrevGeom.at[1] + 4} textAnchor="middle">{dimPrevGeom.text}</text>
        </g>
      )}
      {preview}
      {snapMark}
      {box && (() => {
        const [ax, ay] = scr(box.a), [bx, by] = scr(box.b);
        return <rect x={Math.min(ax, bx)} y={Math.min(ay, by)} width={Math.abs(bx - ax)} height={Math.abs(by - ay)} className={`cam-rubber${bx < ax ? " touch" : ""}`} pointerEvents="none" />;
      })()}
      {edit && editGeom && (
        <g>
          <path d={editGeom.d} className="sk-dim-edit-line" pointerEvents="none" />
          <foreignObject x={editGeom.at[0] - 52} y={editGeom.at[1] - 15} width={104} height={30} onPointerDown={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()}>
            <input
              className="input mono sk-dim-input"
              autoFocus
              defaultValue={editText}
              onFocus={(e) => e.currentTarget.select()}
              onKeyDown={(e) => {
                e.stopPropagation();
                if (e.key === "Enter") closeEdit(e.currentTarget.value);
                else if (e.key === "Escape") closeEdit(null);
              }}
              onBlur={(e) => closeEdit(e.currentTarget.value)}
              aria-label="Dimension value"
            />
          </foreignObject>
        </g>
      )}
    </g>
  );
});
