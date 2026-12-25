// The CAM page's drawing area: pan and zoom, grid, pick shapes (click or drag a box), drag
// picked shapes around with grid snap, and the cut preview on top.
//
// World units are mm, Y up, zero at the stock's lower-left corner. Screen = SVG pixels.
import { forwardRef, useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import { fromMm, type Units } from "../format";
import { shapeBox, unionBox, type Box, type CamJob, type CamShape, type CamView, type GenResult, type P } from "./model";
import { nearestOnShape, type TabLayer } from "./tabs";
import { SketchLayer, type SkApi, type SkLayerProps } from "./sketch/SketchLayer";
import { drawPolys, flattenPath, insertNode, nearestOnPath, setCurve, snapPoint, snapPoints, toPath, type Draw, type PNode, type Snap, type SubPath } from "./geom";

export type Tool = "select" | "node" | "rect" | "ellipse" | "polygon" | "line" | "text";
export type ToolOpts = { sides: number; star: number };

export type CanvasHandle = { fit: () => void; zoomBy: (f: number) => void };
type View = { cx: number; cy: number; s: number }; // s = px per mm

type Props = {
  job: CamJob;
  /** Another number = another job: the drawing is fitted to the window. */
  fitKey: number;
  units: Units;
  view: CamView;
  sel: Set<string>;
  setSel: (s: Set<string>) => void;
  highlight: Set<string>;
  preview: GenResult | null;
  onMove: (ids: string[], dx: number, dy: number) => void;
  onCursor: (p: P | null) => void;
  /** Screen space covered by floating panels (left, right, top, bottom px), kept clear by Fit. */
  pad?: { l: number; r: number; t: number; b: number };
  tool: Tool;
  toolOpts: ToolOpts;
  onDraw: (d: Draw) => void;
  /** Point editing: the shape being edited, its picked points ("path:point"), and the result. */
  editId: string | null;
  onEdit: (id: string | null) => void;
  nodeSel: Set<string>;
  setNodeSel: (s: Set<string>) => void;
  onPath: (id: string, path: SubPath[]) => void;
  /** Sketch mode: the sketch takes the clicks and the shapes fade back. */
  sk?: SkLayerProps | null;
  /** The open toolpath's holding tabs, drawn on its shapes. With `edit` on, clicks place them. */
  tabs?: TabLayer | null;
};

const snapTo = (v: number, g: number) => Math.round(v / g) * g;

export const CamCanvas = forwardRef<CanvasHandle, Props>(function CamCanvas(p, ref) {
  const { job } = p;
  const wrap = useRef<HTMLDivElement>(null);
  // 0 until it is measured: fitting the drawing to a guess left it small in a big window.
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [v, setV] = useState<View>({ cx: 150, cy: 150, s: 2 });
  const [drag, setDrag] = useState<
    | null
    | { kind: "pan"; sx: number; sy: number; v: View }
    | { kind: "box"; a: P; b: P; add: boolean }
    | { kind: "move"; ids: string[]; a: P; d: P; moved: boolean }
    | { kind: "shape"; a: P; b: P; shift: boolean }
    | { kind: "nodes"; grab: P; base: SubPath[]; keys: Set<string>; d: P; moved: boolean }
    | { kind: "handle"; si: number; ni: number; which: "i" | "o"; base: SubPath[]; at: P; grab: P; moved: boolean }
    | { kind: "tab"; id: string; i: number; pts: P[]; at: P; grab: P; moved: boolean; fresh: boolean }
  >(null);
  // Where a click would put a new tab (tab placing only).
  const [tabHover, setTabHover] = useState<P | null>(null);
  // A line being drawn point by point (clicks), and where the cursor snaps to.
  const [line, setLine] = useState<P[] | null>(null);
  const [hover, setHover] = useState<Snap | null>(null);
  const skRef = useRef<SkApi>(null);

  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      const r = el.getBoundingClientRect();
      if (r.width > 10 && r.height > 10) setSize({ w: r.width, h: r.height });
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const allBox = useCallback((): Box => {
    const b = unionBox(job.shapes.map(shapeBox).filter((b) => isFinite(b.x0)));
    const st: Box = { x0: 0, y0: 0, x1: job.stock.width || 100, y1: job.stock.height || 100 };
    return b ? { x0: Math.min(b.x0, st.x0), y0: Math.min(b.y0, st.y0), x1: Math.max(b.x1, st.x1), y1: Math.max(b.y1, st.y1) } : st;
  }, [job]);
  const fit = useCallback(() => {
    const b = allBox();
    const w = Math.max(b.x1 - b.x0, 10), h = Math.max(b.y1 - b.y0, 10);
    const pd = p.pad ?? { l: 0, r: 0, t: 0, b: 0 };
    const aw = Math.max(100, size.w - pd.l - pd.r), ah = Math.max(100, size.h - pd.t - pd.b);
    const s = Math.max(0.05, Math.min((aw - 60) / w, (ah - 60) / h));
    // Centre the drawing in the space the panels leave, not the whole canvas.
    setV({ cx: (b.x0 + b.x1) / 2 - (pd.l - pd.r) / 2 / s, cy: (b.y0 + b.y1) / 2 + (pd.t - pd.b) / 2 / s, s });
  }, [allBox, size, p.pad]);
  useImperativeHandle(ref, () => ({ fit, zoomBy: (f) => setV((o) => ({ ...o, s: Math.min(400, Math.max(0.02, o.s * f)) })) }), [fit]);
  // Fit once the real size is known, and again whenever a different job is opened.
  const fitted = useRef<number | null>(null);
  useEffect(() => {
    if (fitted.current !== p.fitKey && size.w > 50) {
      fitted.current = p.fitKey;
      fit();
    }
  }, [size, fit, p.fitKey]);

  const toWorld = (cx: number, cy: number): P => {
    const r = wrap.current!.getBoundingClientRect();
    return [(cx - r.left - size.w / 2) / v.s + v.cx, -(cy - r.top - size.h / 2) / v.s + v.cy];
  };

  // Wheel zooms about the cursor. Attached by hand so it can preventDefault (React's is passive).
  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    const on = (e: WheelEvent) => {
      e.preventDefault();
      const r = el.getBoundingClientRect();
      const f = Math.exp(-e.deltaY * (e.deltaMode === 1 ? 0.05 : 0.0015));
      setV((o) => {
        const s = Math.min(400, Math.max(0.02, o.s * f));
        const mx = (e.clientX - r.left - r.width / 2) / o.s + o.cx;
        const my = -(e.clientY - r.top - r.height / 2) / o.s + o.cy;
        return { s, cx: mx - (mx - o.cx) * (o.s / s), cy: my - (my - o.cy) * (o.s / s) };
      });
    };
    el.addEventListener("wheel", on, { passive: false });
    return () => el.removeEventListener("wheel", on);
  }, []);

  const space = useRef(false);
  useEffect(() => {
    const d = (e: KeyboardEvent) => { if (e.code === "Space" && !(e.target instanceof HTMLInputElement)) space.current = e.type === "keydown"; };
    const gone = () => { space.current = false; }; // let go in another window
    window.addEventListener("keydown", d);
    window.addEventListener("keyup", d);
    window.addEventListener("blur", gone);
    return () => { window.removeEventListener("keydown", d); window.removeEventListener("keyup", d); window.removeEventListener("blur", gone); };
  }, []);

  const shapeById = useMemo(() => new Map(job.shapes.map((s) => [s.id, s])), [job.shapes]);
  const grid = p.view.gridMm > 0 ? p.view.gridMm : 5;
  const targets = useMemo(() => (p.tool === "select" ? [] : snapPoints(p.tool === "node" ? job.shapes.filter((x) => x.id !== p.editId) : job.shapes)), [job.shapes, p.tool, p.editId]);
  // ---- point editing
  const editShape = p.tool === "node" && p.editId ? shapeById_(job.shapes, p.editId) : null;
  const basePath = useMemo(() => (editShape ? toPath(editShape) : null), [editShape]);
  const livePath: SubPath[] | null = (() => {
    if (!basePath || !drag) return basePath;
    if (drag.kind === "nodes" && drag.moved) return moveNodes(drag.base, drag.keys, drag.d);
    if (drag.kind === "handle" && drag.moved) return dragHandle(drag.base, drag.si, drag.ni, drag.which, drag.at);
    return basePath;
  })();
  const snap = (at: P, free: boolean): Snap => (p.view.snap && !free ? snapPoint(at, targets, grid, 10 / v.s, true) : { p: at, kind: "grid" });

  // Finish or drop a line when the tool changes, and on Enter / Esc.
  useEffect(() => setLine(null), [p.tool]);
  const lineRef = useRef(line);
  lineRef.current = line;
  const finishLine = useCallback((closed: boolean) => {
    const pts = lineRef.current;
    setLine(null);
    if (pts && pts.length >= 2) p.onDraw({ kind: "line", pts, closed: closed && pts.length > 2 });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [p.onDraw]);
  useEffect(() => {
    if (p.tool !== "line") return;
    const kd = (e: KeyboardEvent) => {
      if (e.key === "Enter") finishLine(false);
      else if (e.key === "Escape" && lineRef.current) { e.stopPropagation(); setLine(null); }
      else if (e.key === "Backspace" && lineRef.current) { e.preventDefault(); e.stopPropagation(); setLine((l) => (l && l.length > 1 ? l.slice(0, -1) : null)); }
    };
    window.addEventListener("keydown", kd, true);
    return () => window.removeEventListener("keydown", kd, true);
  }, [p.tool, finishLine]);

  /** The nearest point within reach on the outline of a shape that takes tabs. */
  const tabSpot = (at: P): { id: string; p: P } | null => {
    if (!p.tabs) return null;
    let best: { id: string; p: P; d: number } | null = null;
    for (const id of p.tabs.shown.keys()) {
      const sh = shapeById.get(id);
      const h = sh ? nearestOnShape(sh, at) : null;
      if (h && h.d < 11 / v.s && (!best || h.d < best.d)) best = { id, p: h.p, d: h.d };
    }
    return best;
  };

  const onDown = (e: React.PointerEvent, hit?: CamShape) => {
    (e.currentTarget as Element).setPointerCapture?.(e.pointerId);
    if (e.button === 1 || e.button === 2 || (e.button === 0 && space.current)) {
      e.preventDefault();
      setDrag({ kind: "pan", sx: e.clientX, sy: e.clientY, v });
      return;
    }
    if (e.button !== 0) return;
    const at = toWorld(e.clientX, e.clientY);
    if (p.sk) return skRef.current?.down(e, at);
    if (p.tabs?.edit) {
      // A tab under the cursor is picked up: dragged it slides along the outline, clicked it
      // is removed. Anywhere else on an outline a new tab starts, and can be slid before
      // letting go.
      const reach = 11 / v.s;
      let pick: { id: string; i: number; d: number } | null = null;
      for (const [id, t] of p.tabs.shown) {
        for (let i = 0; i < t.pts.length; i++) {
          const dd = Math.hypot(t.pts[i][0] - at[0], t.pts[i][1] - at[1]);
          if (dd < reach && (!pick || dd < pick.d)) pick = { id, i, d: dd };
        }
      }
      if (pick) {
        const t = p.tabs.shown.get(pick.id)!;
        setDrag({ kind: "tab", id: pick.id, i: pick.i, pts: t.pts, at: t.pts[pick.i], grab: [e.clientX, e.clientY], moved: false, fresh: false });
        return;
      }
      const on = tabSpot(at);
      if (on) {
        const t = p.tabs.shown.get(on.id)!;
        setDrag({ kind: "tab", id: on.id, i: t.pts.length, pts: [...t.pts, on.p], at: on.p, grab: [e.clientX, e.clientY], moved: false, fresh: true });
        setTabHover(null);
      }
      return;
    }
    if (p.tool === "node") {
      if (hit && hit.id !== p.editId) {
        p.onEdit(hit.id);
        p.setNodeSel(new Set());
        return;
      }
      setDrag({ kind: "box", a: at, b: at, add: e.shiftKey || e.ctrlKey });
      return;
    }
    if (p.tool !== "select") {
      const sp = snap(at, e.altKey).p;
      if (p.tool === "text") {
        // The page fills in the words and font; this is only where the text starts.
        p.onDraw({ kind: "text", text: "", font: { name: "", path: "", index: 0 }, height: 0, spacing: 0, line_gap: 1.4, align: "left", x: sp[0], y: sp[1] });
        return;
      }
      if (p.tool === "line") {
        const pts = line ?? [];
        // Clicking the first point again closes the shape; clicking the last point again ends it.
        if (pts.length > 2 && Math.hypot(sp[0] - pts[0][0], sp[1] - pts[0][1]) * v.s < 8) return finishLine(true);
        const last = pts[pts.length - 1];
        if (last && Math.hypot(sp[0] - last[0], sp[1] - last[1]) * v.s < 4) return finishLine(false);
        setLine([...pts, sp]);
        return;
      }
      setDrag({ kind: "shape", a: sp, b: sp, shift: e.shiftKey });
      return;
    }
    const add = e.ctrlKey || e.metaKey || e.shiftKey;
    if (hit) {
      let s = p.sel;
      if (add) {
        s = new Set(s);
        if (s.has(hit.id)) s.delete(hit.id); else s.add(hit.id);
        p.setSel(s);
        if (!s.has(hit.id)) return;
      } else if (!s.has(hit.id)) {
        s = new Set([hit.id]);
        p.setSel(s);
      }
      setDrag({ kind: "move", ids: [...s], a: at, d: [0, 0], moved: false });
      return;
    }
    setDrag({ kind: "box", a: at, b: at, add });
  };

  const onNodeDown = (e: React.PointerEvent, si: number, ni: number) => {
    e.stopPropagation();
    if (e.button !== 0 || !basePath) return onDown(e);
    (e.currentTarget as Element).setPointerCapture?.(e.pointerId);
    const key = `${si}:${ni}`;
    let keys = p.nodeSel;
    if (e.shiftKey || e.ctrlKey) {
      keys = new Set(keys);
      if (keys.has(key)) keys.delete(key); else keys.add(key);
    } else if (!keys.has(key)) keys = new Set([key]);
    p.setNodeSel(keys);
    setDrag({ kind: "nodes", grab: basePath[si].nodes[ni].p, base: basePath, keys, d: [0, 0], moved: false });
  };
  const onHandleDown = (e: React.PointerEvent, si: number, ni: number, which: "i" | "o") => {
    e.stopPropagation();
    if (e.button !== 0 || !basePath) return onDown(e);
    (e.currentTarget as Element).setPointerCapture?.(e.pointerId);
    setDrag({ kind: "handle", si, ni, which, base: basePath, at: basePath[si].nodes[ni][which]!, grab: [e.clientX, e.clientY], moved: false });
  };

  const onMoveEv = (e: React.PointerEvent) => {
    const at = toWorld(e.clientX, e.clientY);
    if (p.sk && drag?.kind !== "pan") return skRef.current?.move(e, at);
    const sn = p.tool !== "select" ? snap(at, e.altKey) : null;
    setHover(sn);
    p.onCursor(sn?.p ?? at);
    if (p.tabs?.edit && !drag) {
      const on = tabSpot(at)?.p ?? null;
      setTabHover((o) => (o === on || (o && on && o[0] === on[0] && o[1] === on[1]) ? o : on));
    }
    if (!drag) return;
    if (drag.kind === "tab") {
      const sh = shapeById.get(drag.id);
      const h = sh ? nearestOnShape(sh, at) : null;
      const moved = drag.moved || Math.hypot(e.clientX - drag.grab[0], e.clientY - drag.grab[1]) > 3;
      if (h && moved) setDrag({ ...drag, at: h.p, moved });
      return;
    }
    if (drag.kind === "shape") {
      setDrag({ ...drag, b: sn ? sn.p : at, shift: e.shiftKey });
      return;
    }
    if (drag.kind === "nodes") {
      const target = sn ? sn.p : at;
      const moved = drag.moved || Math.hypot(at[0] - drag.grab[0], at[1] - drag.grab[1]) * v.s > 3;
      if (moved) setDrag({ ...drag, moved, d: [target[0] - drag.grab[0], target[1] - drag.grab[1]] });
      return;
    }
    if (drag.kind === "handle") {
      const moved = drag.moved || Math.hypot(e.clientX - drag.grab[0], e.clientY - drag.grab[1]) > 3;
      if (moved) setDrag({ ...drag, moved, at: e.altKey ? at : sn && sn.kind !== "grid" ? sn.p : at });
      return;
    }
    if (drag.kind === "pan") {
      setV({ ...drag.v, cx: drag.v.cx - (e.clientX - drag.sx) / drag.v.s, cy: drag.v.cy + (e.clientY - drag.sy) / drag.v.s });
    } else if (drag.kind === "box") {
      setDrag({ ...drag, b: at });
    } else {
      let dx = at[0] - drag.a[0], dy = at[1] - drag.a[1];
      const moved = drag.moved || Math.hypot(dx, dy) * v.s > 4;
      if (!moved) return;
      if (p.view.snap && !e.altKey) {
        // Snap the picked shapes' lower-left corner to the grid.
        const b = unionBox(drag.ids.map((id) => shapeById.get(id)).filter(Boolean).map((s) => shapeBox(s!)));
        if (b) {
          dx = snapTo(b.x0 + dx, grid) - b.x0;
          dy = snapTo(b.y0 + dy, grid) - b.y0;
        }
      }
      setDrag({ ...drag, d: [dx, dy], moved });
    }
  };

  const onUp = (e: React.PointerEvent) => {
    if (p.sk && drag?.kind !== "pan") return skRef.current?.up(e);
    if (!drag) return;
    if (drag.kind === "tab") {
      const next = drag.pts.slice();
      if (!drag.moved && !drag.fresh) next.splice(drag.i, 1);
      else next[drag.i] = drag.at;
      p.tabs?.onChange(drag.id, next);
      setDrag(null);
      return;
    }
    if (drag.kind === "nodes" || drag.kind === "handle") {
      if (livePath && p.editId && drag.moved) p.onPath(p.editId, livePath);
      setDrag(null);
      return;
    }
    if (drag.kind === "box" && p.tool === "node") {
      const x0 = Math.min(drag.a[0], drag.b[0]), x1 = Math.max(drag.a[0], drag.b[0]);
      const y0 = Math.min(drag.a[1], drag.b[1]), y1 = Math.max(drag.a[1], drag.b[1]);
      const keys = new Set(drag.add ? p.nodeSel : []);
      if ((x1 - x0) * v.s >= 4 || (y1 - y0) * v.s >= 4) {
        basePath?.forEach((sp, si) => sp.nodes.forEach((n, ni) => {
          if (n.p[0] >= x0 && n.p[0] <= x1 && n.p[1] >= y0 && n.p[1] <= y1) keys.add(`${si}:${ni}`);
        }));
      }
      p.setNodeSel(keys);
      setDrag(null);
      return;
    }
    if (drag.kind === "shape") {
      const d = shapeFrom(p.tool, drag.a, drag.b, drag.shift, p.toolOpts);
      setDrag(null);
      if (d) p.onDraw(d);
      return;
    }
    if (drag.kind === "box") {
      const x0 = Math.min(drag.a[0], drag.b[0]), x1 = Math.max(drag.a[0], drag.b[0]);
      const y0 = Math.min(drag.a[1], drag.b[1]), y1 = Math.max(drag.a[1], drag.b[1]);
      const tiny = (x1 - x0) * v.s < 4 && (y1 - y0) * v.s < 4;
      if (tiny) {
        if (!drag.add) p.setSel(new Set());
      } else {
        // Left-to-right box: shapes fully inside. Right-to-left: anything it touches.
        const touch = drag.b[0] < drag.a[0];
        const hits = job.shapes.filter((s) => {
          const b = shapeBox(s);
          return touch ? b.x1 >= x0 && b.x0 <= x1 && b.y1 >= y0 && b.y0 <= y1 : b.x0 >= x0 && b.x1 <= x1 && b.y0 >= y0 && b.y1 <= y1;
        });
        const s = new Set(drag.add ? p.sel : []);
        hits.forEach((h) => s.add(h.id));
        p.setSel(s);
      }
    } else if (drag.kind === "move" && drag.moved && (drag.d[0] || drag.d[1])) {
      p.onMove(drag.ids, drag.d[0], drag.d[1]);
    }
    setDrag(null);
  };

  // Biggest shapes first, so small ones (holes, letters) sit on top and can be clicked.
  const shapes = useMemo(() => {
    const area = (s: CamShape) => {
      const b = shapeBox(s);
      return (b.x1 - b.x0) * (b.y1 - b.y0);
    };
    return [...job.shapes].sort((a, b) => area(b) - area(a));
  }, [job.shapes]);
  const cuts = useMemo(() => (p.preview ? previewPaths(p.preview.gcode) : { paths: [], holes: [] }), [p.preview]);

  // Screen transform for the world group.
  const T = `translate(${size.w / 2},${size.h / 2}) scale(${v.s},${-v.s}) translate(${-v.cx},${-v.cy})`;
  const W = (x: number, y: number): P => [(x - v.cx) * v.s + size.w / 2, size.h / 2 - (y - v.cy) * v.s];

  // Grid lines, drawn in screen space so they stay crisp. Minor lines thin out when zoomed out.
  const gridEls = useMemo(() => {
    if (!p.view.showGrid) return null;
    let step = grid;
    while (step * v.s < 7) step *= 2;
    const major = p.units === "in" ? 25.4 : 10;
    const x0 = v.cx - size.w / 2 / v.s, x1 = v.cx + size.w / 2 / v.s;
    const y0 = v.cy - size.h / 2 / v.s, y1 = v.cy + size.h / 2 / v.s;
    let minor = "", maj = "";
    const isMajor = (k: number) => Math.abs(k / major - Math.round(k / major)) < 1e-6;
    for (let x = Math.ceil(x0 / step) * step; x <= x1; x += step) {
      const sx = Math.round((x - v.cx) * v.s + size.w / 2) + 0.5;
      const seg = `M${sx},0V${size.h}`;
      if (isMajor(x)) maj += seg; else minor += seg;
    }
    for (let y = Math.ceil(y0 / step) * step; y <= y1; y += step) {
      const sy = Math.round(size.h / 2 - (y - v.cy) * v.s) + 0.5;
      const seg = `M0,${sy}H${size.w}`;
      if (isMajor(y)) maj += seg; else minor += seg;
    }
    return (
      <>
        <path d={minor} className="cam-grid-minor" />
        <path d={maj} className="cam-grid-major" />
      </>
    );
  }, [p.view.showGrid, grid, v, size, p.units]);

  // Ruler labels along the bottom and left edges at major lines.
  const labels = useMemo(() => {
    const major = p.units === "in" ? 25.4 : 10;
    let step = major;
    while (step * v.s < 60) step *= 2;
    const out: JSX.Element[] = [];
    const x0 = v.cx - size.w / 2 / v.s, x1 = v.cx + size.w / 2 / v.s;
    const y0 = v.cy - size.h / 2 / v.s, y1 = v.cy + size.h / 2 / v.s;
    const txt = (mm: number) => `${+fromMm(mm, p.units).toFixed(p.units === "in" ? 2 : 0)}`;
    for (let x = Math.ceil(x0 / step) * step; x <= x1; x += step) out.push(<text key={`x${x}`} x={W(x, 0)[0] + 3} y={size.h - 4} className="cam-ruler">{txt(x)}</text>);
    for (let y = Math.ceil(y0 / step) * step; y <= y1; y += step) {
      const at = W(0, y)[1] - 3;
      // The lowest line belongs to the x labels.
      if (at < size.h - 16) out.push(<text key={`y${y}`} x={3} y={at} className="cam-ruler">{txt(y)}</text>);
    }
    return out;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [v, size, p.units]);

  const d = (s: CamShape) => s.polys.map((q) => `M${q.pts.map(([x, y]) => `${x},${y}`).join("L")}${q.closed ? "Z" : ""}`).join("");
  const moving = drag?.kind === "move" && drag.moved ? drag : null;
  const movingIds = moving ? new Set(moving.ids) : null;
  const selBox = useMemo(() => unionBox([...p.sel].map((id) => shapeById.get(id)).filter(Boolean).map((s) => shapeBox(s!))), [p.sel, shapeById]);

  return (
    <div
      ref={wrap}
      className={`cam-wrap${drag?.kind === "pan" ? " panning" : ""}${(p.sk ? p.sk.tool : p.tool !== "select") ? " drawing" : ""}${p.sk ? " sketching" : ""}${p.tabs?.edit && !p.sk ? " tabbing" : ""}`}
      onPointerDown={(e) => onDown(e)}
      onPointerMove={onMoveEv}
      onPointerUp={onUp}
      onPointerCancel={() => { skRef.current?.cancel(); setDrag(null); }}
      onPointerLeave={() => { p.onCursor(null); setHover(null); setTabHover(null); }}
      onDoubleClick={(e) => {
        if (p.sk) return skRef.current?.dbl(toWorld(e.clientX, e.clientY));
        if (p.tabs?.edit) return;
        if (p.tool === "line") return finishLine(false);
        if (p.tool === "select" && p.sel.size === 1) return p.onEdit([...p.sel][0]);
        if (p.tool === "node" && basePath && p.editId) {
          // Double-click a point: corner <-> curve. Double-click the outline: add a point.
          const at = toWorld(e.clientX, e.clientY);
          for (let si = 0; si < basePath.length; si++) for (let ni = 0; ni < basePath[si].nodes.length; ni++) {
            const n = basePath[si].nodes[ni];
            if (Math.hypot(n.p[0] - at[0], n.p[1] - at[1]) * v.s < 7) {
              const next = basePath.map((sp, k) => (k === si ? setCurve(sp, new Set([ni]), !(n.i || n.o)) : sp));
              return p.onPath(p.editId, next);
            }
          }
          const hit = nearestOnPath(basePath, at);
          if (hit && hit.d * v.s < 8) {
            const next = basePath.map((sp, k) => (k === hit.sp ? insertNode(sp, hit.k, hit.t) : sp));
            p.onPath(p.editId, next);
            p.setNodeSel(new Set([`${hit.sp}:${hit.k + 1}`]));
          }
        }
      }}
      onContextMenu={(e) => e.preventDefault()}
    >
      <svg className="cam-svg" width={size.w} height={size.h}>
        {gridEls}
        <g transform={T}>
          <rect x={0} y={0} width={job.stock.width} height={job.stock.height} className="cam-stock" vectorEffect="non-scaling-stroke" />
          {shapes.map((s) => {
            const on = p.sel.has(s.id);
            const hl = p.highlight.has(s.id);
            const closed = s.polys.some((q) => q.closed);
            const off = movingIds?.has(s.id) ? `translate(${moving!.d[0]},${moving!.d[1]})` : undefined;
            return (
              <g key={s.id} transform={off} className="cam-shape-g" onPointerDown={(e) => { if (p.sk || (p.tool !== "select" && p.tool !== "node")) return; e.stopPropagation(); onDown(e, s); }}>
                <path d={d(s)} className="cam-hit" fill={closed ? "transparent" : "none"} fillRule="evenodd" vectorEffect="non-scaling-stroke" />
                <path d={d(s)} className={`cam-shape ${on ? "sel" : ""} ${hl ? "hl" : ""}`} fill="none" vectorEffect="non-scaling-stroke">
                  <title>{s.name}</title>
                </path>
              </g>
            );
          })}
          {/* What the bit actually removes: the path drawn as wide as the bit. */}
          <g className="cam-swaths">
            {cuts.paths.map((c, i) => (
              <polyline key={`w${i}`} points={c.pts.map(([x, y]) => `${x},${y}`).join(" ")} className="cam-swath" strokeWidth={c.dia} />
            ))}
            {cuts.holes.map((h, i) => <circle key={`h${i}`} cx={h.at[0]} cy={h.at[1]} r={h.dia / 2} className="cam-hole" />)}
          </g>
          {cuts.paths.map((c, i) => (
            <polyline key={i} points={c.pts.map(([x, y]) => `${x},${y}`).join(" ")} className="cam-cut" vectorEffect="non-scaling-stroke" />
          ))}
        </g>
        {/* Zero marker with X/Y arrows */}
        {(() => {
          const [zx, zy] = W(0, 0);
          return (
            <g className="cam-origin" pointerEvents="none">
              <path d={`M${zx},${zy}h28m-5,-4l5,4l-5,4`} className="x" />
              <path d={`M${zx},${zy}v-28m-4,5l4,-5l4,5`} className="y" />
              <circle cx={zx} cy={zy} r={4} />
            </g>
          );
        })()}
        {p.sk && <SketchLayer ref={skRef} {...p.sk} W={W} scale={v.s} onCursor={p.onCursor} />}
        {selBox && !moving && !p.sk && p.tool !== "node" && (() => {
          const [ax, ay] = W(selBox.x0, selBox.y1);
          const [bx, by] = W(selBox.x1, selBox.y0);
          return <rect x={ax - 4} y={ay - 4} width={bx - ax + 8} height={by - ay + 8} className="cam-selbox" pointerEvents="none" />;
        })()}
        {p.tabs && !p.sk && (() => {
          // Each tab is a bar as long as the tab, lying along the outline. Automatic ones are
          // drawn lighter; while placing, every tab has a dot to grab.
          const T2 = p.tabs;
          const live = drag?.kind === "tab" ? drag : null;
          const mark = (q: P, sh: CamShape | undefined, cls: string, key: string) => {
            const h = sh ? nearestOnShape(sh, q) : null;
            const [x, y] = W(q[0], q[1]);
            const half = Math.max(T2.length * v.s, 12) / 2;
            const tx = h ? h.tan[0] : 1, ty = h ? -h.tan[1] : 0;
            return (
              <g key={key} className={`cam-tab ${cls}`}>
                <line x1={x - tx * half} y1={y - ty * half} x2={x + tx * half} y2={y + ty * half} />
                {T2.edit && <circle cx={x} cy={y} r={4.5} />}
              </g>
            );
          };
          const out: JSX.Element[] = [];
          for (const [id, t] of T2.shown) {
            const sh = shapeById.get(id);
            const mine = live && live.id === id ? live : null;
            const pts = mine ? mine.pts.map((q, i) => (i === mine.i ? mine.at : q)) : t.pts;
            pts.forEach((q, i) => out.push(mark(q, sh, `${t.auto && !mine ? "auto" : ""}${mine && mine.i === i ? " live" : ""}`, `${id}-${i}`)));
          }
          if (T2.edit && tabHover && !drag) {
            const near = [...T2.shown.values()].some((t) => t.pts.some((q) => Math.hypot(q[0] - tabHover[0], q[1] - tabHover[1]) * v.s < 11));
            if (!near) {
              const sh = [...T2.shown.keys()].map((id) => shapeById.get(id)).find((x) => x && (nearestOnShape(x, tabHover)?.d ?? 1) < 1e-6);
              out.push(mark(tabHover, sh, "ghost", "ghost"));
            }
          }
          return <g pointerEvents="none">{out}</g>;
        })()}
        {livePath && (() => {
          const scr = (q: P) => W(q[0], q[1]);
          const outline = livePath.map(flattenPath).map((q) => `M${q.pts.map((pt) => scr(pt).join(",")).join("L")}${q.closed ? "Z" : ""}`).join("");
          const show = new Set<string>();
          // Handles show on picked points and their neighbours.
          livePath.forEach((sp, si) => sp.nodes.forEach((_, ni) => {
            if (p.nodeSel.has(`${si}:${ni}`)) {
              const n = sp.nodes.length;
              show.add(`${si}:${ni}`);
              show.add(`${si}:${(ni + 1) % n}`);
              show.add(`${si}:${(ni + n - 1) % n}`);
            }
          }));
          return (
            <g>
              <path d={outline} className="cam-edit-outline" pointerEvents="none" />
              {livePath.map((sp, si) => sp.nodes.map((n, ni) => {
                if (!show.has(`${si}:${ni}`)) return null;
                const [x, y] = scr(n.p);
                return (["i", "o"] as const).map((w) => {
                  const h = n[w];
                  if (!h) return null;
                  const [hx, hy] = scr(h);
                  return (
                    <g key={`h${si}-${ni}-${w}`}>
                      <line x1={x} y1={y} x2={hx} y2={hy} className="cam-handle-line" pointerEvents="none" />
                      <circle cx={hx} cy={hy} r={5} className="cam-handle" onPointerDown={(e) => onHandleDown(e, si, ni, w)} />
                    </g>
                  );
                });
              }))}
              {livePath.map((sp, si) => sp.nodes.map((n, ni) => {
                const [x, y] = scr(n.p);
                const on = p.nodeSel.has(`${si}:${ni}`);
                const curve = !!(n.i || n.o);
                return curve
                  ? <circle key={`n${si}-${ni}`} cx={x} cy={y} r={5} className={`cam-node${on ? " on" : ""}`} onPointerDown={(e) => onNodeDown(e, si, ni)} />
                  : <rect key={`n${si}-${ni}`} x={x - 4.5} y={y - 4.5} width={9} height={9} className={`cam-node${on ? " on" : ""}`} onPointerDown={(e) => onNodeDown(e, si, ni)} />;
              }))}
            </g>
          );
        })()}
        {(() => {
          // The shape being drawn, with its size.
          let d: Draw | null = null;
          if (drag?.kind === "shape") d = shapeFrom(p.tool, drag.a, drag.b, drag.shift, p.toolOpts);
          else if (line && hover) d = { kind: "line", pts: [...line, hover.p], closed: false };
          else if (line) d = { kind: "line", pts: line, closed: false };
          if (!d) return null;
          const path = drawPolys(d).map((q) => `M${q.pts.map(([x, y]) => W(x, y).join(",")).join("L")}${q.closed ? "Z" : ""}`).join("");
          const f = (mm: number) => `${+fromMm(mm, p.units).toFixed(p.units === "in" ? 3 : 1)}`;
          let label = "";
          if (d.kind === "rect") label = `${f(Math.abs(d.w))} × ${f(Math.abs(d.h))}`;
          else if (d.kind === "ellipse") label = `Ø ${f(d.rx * 2)}`;
          else if (d.kind === "polygon") label = `${d.sides} sides · Ø ${f(d.r * 2)}`;
          else if (d.kind === "line" && d.pts.length > 1) { const [a, b] = d.pts.slice(-2); label = `${f(Math.hypot(b[0] - a[0], b[1] - a[1]))}`; }
          const tip = drag?.kind === "shape" ? W(drag.b[0], drag.b[1]) : hover ? W(hover.p[0], hover.p[1]) : null;
          return (
            <g pointerEvents="none">
              <path d={path} className="cam-drawing" />
              {line && <circle cx={W(line[0][0], line[0][1])[0]} cy={W(line[0][0], line[0][1])[1]} r={5} className="cam-line-start" />}
              {tip && label && <text x={tip[0] + 12} y={tip[1] - 10} className="cam-dim">{label} {p.units}</text>}
            </g>
          );
        })()}
        {hover && !p.sk && p.tool !== "select" && (p.tool !== "node" || drag) && (() => {
          const [x, y] = W(hover.p[0], hover.p[1]);
          return hover.kind === "grid"
            ? <path d={`M${x - 6},${y}h12M${x},${y - 6}v12`} className="cam-snap grid" pointerEvents="none" />
            : hover.kind === "center"
              ? <circle cx={x} cy={y} r={6} className="cam-snap" pointerEvents="none" />
              : hover.kind === "mid"
                ? <path d={`M${x},${y - 7}L${x + 7},${y + 5}H${x - 7}Z`} className="cam-snap" pointerEvents="none" />
                : <rect x={x - 5} y={y - 5} width={10} height={10} className="cam-snap" pointerEvents="none" />;
        })()}
        {drag?.kind === "box" && (() => {
          const [ax, ay] = W(drag.a[0], drag.a[1]);
          const [bx, by] = W(drag.b[0], drag.b[1]);
          return <rect x={Math.min(ax, bx)} y={Math.min(ay, by)} width={Math.abs(bx - ax)} height={Math.abs(by - ay)} className={`cam-rubber${bx < ax ? " touch" : ""}`} pointerEvents="none" />;
        })()}
        <g pointerEvents="none">{labels}</g>
      </svg>
    </div>
  );
});

const shapeById_ = (shapes: CamShape[], id: string) => shapes.find((x) => x.id === id) ?? null;

/** Move the picked points (and their handles) by d. */
function moveNodes(base: SubPath[], keys: Set<string>, d: P): SubPath[] {
  const mv = (q?: P): P | undefined => q && [q[0] + d[0], q[1] + d[1]];
  return base.map((sp, si) => ({ ...sp, nodes: sp.nodes.map((n, ni) => (keys.has(`${si}:${ni}`) ? { ...n, p: mv(n.p)!, i: mv(n.i), o: mv(n.o) } : n)) }));
}

/** Drag one curve handle. On a smooth point the other handle swings to stay in line. */
function dragHandle(base: SubPath[], si: number, ni: number, which: "i" | "o", at: P): SubPath[] {
  return base.map((sp, k) => {
    if (k !== si) return sp;
    const nodes = sp.nodes.map((n, j): PNode => {
      if (j !== ni) return n;
      const out: PNode = { ...n, [which]: at };
      const other = which === "i" ? "o" : "i";
      const oh = n[other];
      if (n.smooth && oh) {
        const len = Math.hypot(oh[0] - n.p[0], oh[1] - n.p[1]);
        const dx = n.p[0] - at[0], dy = n.p[1] - at[1];
        const L = Math.hypot(dx, dy);
        if (L > 1e-9) out[other] = [n.p[0] + (dx / L) * len, n.p[1] + (dy / L) * len];
      }
      return out;
    });
    return { ...sp, nodes };
  });
}

/** The shape a drag from `a` to `b` makes with a drawing tool. Shift: square / 15° steps. */
function shapeFrom(tool: Tool, a: P, b: P, shift: boolean, o: ToolOpts): Draw | null {
  const dx = b[0] - a[0], dy = b[1] - a[1];
  if (Math.hypot(dx, dy) < 1e-6) return null;
  if (tool === "rect") {
    if (shift) {
      const m = Math.max(Math.abs(dx), Math.abs(dy));
      return { kind: "rect", x: a[0], y: a[1], w: Math.sign(dx || 1) * m, h: Math.sign(dy || 1) * m, r: 0 };
    }
    return { kind: "rect", x: Math.min(a[0], b[0]), y: Math.min(a[1], b[1]), w: Math.abs(dx), h: Math.abs(dy), r: 0 };
  }
  const r = Math.hypot(dx, dy);
  if (tool === "ellipse") return { kind: "ellipse", cx: a[0], cy: a[1], rx: r, ry: r };
  if (tool === "polygon") {
    let rot = (Math.atan2(dy, dx) * 180) / Math.PI - 90;
    if (shift) rot = Math.round(rot / 15) * 15;
    return { kind: "polygon", cx: a[0], cy: a[1], r, sides: o.sides, star: o.star, rot };
  }
  return null;
}

// ---------------------------------------------------------------- G-code preview (cuts only)

export function previewPaths(gcode: string): { paths: { pts: P[]; dia: number }[]; holes: { at: P; dia: number }[] } {
  const out: { pts: P[]; dia: number }[] = [];
  let dia = 6.35;
  let vHalf = 0; // V-bit half angle (degrees); 0 = straight bit
  const holes = new Map<string, { at: P; dia: number }>();
  let cur: [number, number, number][] = [];
  let x = 0, y = 0, z = 10, g = 0;
  // A V-bit cuts as wide as it is deep, so its band is split where the width changes.
  const width = (zz: number) => (vHalf > 0 ? Math.min(dia, 2 * Math.max(0, -zz) * Math.tan((vHalf * Math.PI) / 180)) : dia);
  const flush = () => {
    if (cur.length > 1) {
      if (vHalf <= 0) out.push({ pts: cur.map(([a, b]) => [a, b] as P), dia });
      else {
        let run: P[] = [[cur[0][0], cur[0][1]]];
        let w = Math.round(width(cur[0][2]) * 5) / 5;
        for (let k = 1; k < cur.length; k++) {
          const wk = Math.round(width((cur[k][2] + cur[k - 1][2]) / 2) * 5) / 5;
          if (wk !== w && run.length > 1) {
            out.push({ pts: run, dia: Math.max(w, 0.05) });
            run = [[cur[k - 1][0], cur[k - 1][1]]];
          }
          w = wk;
          run.push([cur[k][0], cur[k][1]]);
        }
        if (run.length > 1) out.push({ pts: run, dia: Math.max(w, 0.05) });
      }
    }
    cur = [];
  };
  for (const raw of gcode.split("\n")) {
    // The writer notes each tool, e.g. "(Tool 201: #201 6.350 mm flat end mill)" or "... 90° V-bit)".
    const tm = /\(Tool \d+:.*?([\d.]+) mm (?:flat|ball|(\d+)° V-bit|tool)/.exec(raw);
    if (tm) {
      flush();
      dia = Number(tm[1]);
      vHalf = tm[2] ? Number(tm[2]) / 2 : 0;
    }
    const line = raw.replace(/\(.*?\)/g, "").toUpperCase();
    if (!line.trim() || line.includes("G53")) continue;
    const w: Record<string, number> = {};
    for (const m of line.matchAll(/([A-Z])\s*(-?[\d.]+)/g)) {
      if (m[1] === "G") {
        const n = Number(m[2]);
        if (n >= 0 && n <= 3) g = n;
      } else w[m[1]] = Number(m[2]);
    }
    const nx = w.X ?? x, ny = w.Y ?? y, nz = w.Z ?? z;
    if (nx === x && ny === y) {
      // Straight down into the stock with no sideways move: a drilled hole (or a plunge).
      if (nz < 0 && g !== 0 && cur.length < 2) holes.set(`${x.toFixed(3)},${y.toFixed(3)}`, { at: [x, y], dia: width(nz) });
      if (cur.length) cur.push([x, y, nz]);
      z = nz;
      continue;
    }
    if (g === 0 || nz > 0) {
      flush();
    } else {
      if (!cur.length) cur.push([x, y, z]);
      if ((g === 2 || g === 3) && (w.I !== undefined || w.J !== undefined)) {
        const cx = x + (w.I ?? 0), cy = y + (w.J ?? 0);
        const r = Math.hypot(x - cx, y - cy);
        const a0 = Math.atan2(y - cy, x - cx);
        let a1 = Math.atan2(ny - cy, nx - cx);
        if (g === 2) { while (a1 >= a0) a1 -= 2 * Math.PI; } else { while (a1 <= a0) a1 += 2 * Math.PI; }
        const n = Math.max(4, Math.ceil(Math.abs(a1 - a0) / 0.15));
        for (let k = 1; k <= n; k++) {
          const a = a0 + ((a1 - a0) * k) / n;
          cur.push([cx + r * Math.cos(a), cy + r * Math.sin(a), z + ((nz - z) * k) / n]);
        }
      } else cur.push([nx, ny, nz]);
    }
    x = nx; y = ny; z = nz;
  }
  flush();
  return { paths: out, holes: [...holes.values()] };
}
