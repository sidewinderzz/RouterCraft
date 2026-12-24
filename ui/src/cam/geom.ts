// Drawn shapes (rectangle, circle, polygon, line...) and the moves, turns and flips the CAM
// page applies to shapes. A drawn shape keeps its recipe in `draw` so its size can be typed in
// later; `polys` is always the outline the toolpaths use.
import { newId, shapeBox, unionBox, type Box, type CamPoly, type CamShape, type P } from "./model";

export type Draw =
  | { kind: "rect"; x: number; y: number; w: number; h: number; r: number }
  | { kind: "ellipse"; cx: number; cy: number; rx: number; ry: number }
  | { kind: "polygon"; cx: number; cy: number; r: number; sides: number; star: number; rot: number }
  | { kind: "line"; pts: P[]; closed: boolean }
  | TextDraw;

/** Text: its outlines come from the font (made in Rust), so they're stored, not redrawn here. */
export type TextDraw = {
  kind: "text"; text: string; font: { name: string; path: string; index: number };
  height: number; spacing: number; line_gap: number; align: "left" | "center" | "right"; x: number; y: number;
};

export const DRAW_LABEL: Record<Draw["kind"], string> = { rect: "Rectangle", ellipse: "Circle", polygon: "Polygon", line: "Line", text: "Text" };

/** Segments for an arc of radius r so the flat sides are within 0.005 mm of the curve. */
const segs = (r: number, sweep: number) => Math.max(8, Math.min(720, Math.ceil(sweep / (2 * Math.acos(Math.max(-1, 1 - 0.005 / Math.max(r, 0.01)))))));

function arc(out: P[], cx: number, cy: number, rx: number, ry: number, a0: number, a1: number, first: boolean) {
  const n = segs(Math.max(rx, ry), Math.abs(a1 - a0));
  for (let k = first ? 0 : 1; k <= n; k++) {
    const a = a0 + ((a1 - a0) * k) / n;
    out.push([cx + rx * Math.cos(a), cy + ry * Math.sin(a)]);
  }
}

/** The outline of a drawn shape. Closed loops run counter-clockwise. */
export function drawPolys(d: Draw): CamPoly[] {
  switch (d.kind) {
    case "rect": {
      const x0 = Math.min(d.x, d.x + d.w), y0 = Math.min(d.y, d.y + d.h);
      const w = Math.abs(d.w), h = Math.abs(d.h);
      const r = Math.max(0, Math.min(d.r, w / 2, h / 2));
      if (r < 1e-6) return [{ pts: [[x0, y0], [x0 + w, y0], [x0 + w, y0 + h], [x0, y0 + h]], closed: true }];
      const pts: P[] = [];
      const H = Math.PI / 2;
      arc(pts, x0 + w - r, y0 + r, r, r, -H, 0, true);
      arc(pts, x0 + w - r, y0 + h - r, r, r, 0, H, true);
      arc(pts, x0 + r, y0 + h - r, r, r, H, 2 * H, true);
      arc(pts, x0 + r, y0 + r, r, r, 2 * H, 3 * H, true);
      return [{ pts: dedupe(pts), closed: true }];
    }
    case "ellipse": {
      const pts: P[] = [];
      arc(pts, d.cx, d.cy, Math.abs(d.rx), Math.abs(d.ry), 0, 2 * Math.PI, true);
      pts.pop();
      return [{ pts, closed: true }];
    }
    case "polygon": {
      const n = Math.max(3, Math.round(d.sides));
      const pts: P[] = [];
      const star = d.star > 0 && d.star < 1;
      const count = star ? n * 2 : n;
      for (let i = 0; i < count; i++) {
        const a = Math.PI / 2 + (d.rot * Math.PI) / 180 + (2 * Math.PI * i) / count;
        const r = star && i % 2 ? d.r * d.star : d.r;
        pts.push([d.cx + r * Math.cos(a), d.cy + r * Math.sin(a)]);
      }
      return [{ pts, closed: true }];
    }
    case "line":
      return [{ pts: d.pts, closed: d.closed && d.pts.length > 2 }];
    case "text":
      return [];
  }
}

function dedupe(pts: P[]): P[] {
  return pts.filter((p, i) => {
    const q = pts[(i + pts.length - 1) % pts.length];
    return i === 0 ? Math.hypot(p[0] - pts[pts.length - 1][0], p[1] - pts[pts.length - 1][1]) > 1e-6 : Math.hypot(p[0] - q[0], p[1] - q[1]) > 1e-6;
  });
}

export const getDraw = (s: CamShape): Draw | null => (s.draw && typeof s.draw === "object" ? (s.draw as Draw) : null);

export function makeShape(d: Draw, existing: CamShape[], polys?: CamPoly[]): CamShape {
  const label = DRAW_LABEL[d.kind];
  const n = existing.filter((s) => s.name.startsWith(label)).length + 1;
  const name = d.kind === "text" ? `Text "${d.text.split("\n")[0].slice(0, 20)}"` : `${label} ${n}`;
  return { id: newId(), name, layer: "", polys: polys ?? drawPolys(d), tabs: [], draw: d };
}
export const withDraw = (s: CamShape, d: Draw, polys?: CamPoly[]): CamShape => ({ ...s, polys: polys ?? drawPolys(d), draw: d });

// ---------------------------------------------------------------- moves, turns, flips

type Xf = (p: P) => P;
const mapPts = (s: CamShape, f: Xf, draw: Draw | null): CamShape => {
  const out: CamShape = { ...s, polys: s.polys.map((q) => ({ ...q, pts: q.pts.map(f) })), tabs: s.tabs.map(f) };
  if (draw) out.draw = draw;
  else delete out.draw;
  const path = getPath(s);
  if (path && !draw) out.path = path.map((sp) => ({ ...sp, nodes: sp.nodes.map((n) => ({ ...n, p: f(n.p), i: n.i && f(n.i), o: n.o && f(n.o) })) }));
  else delete out.path;
  return out;
};

export function translateDraw(d: Draw, dx: number, dy: number): Draw {
  switch (d.kind) {
    case "rect": return { ...d, x: d.x + dx, y: d.y + dy };
    case "ellipse":
    case "polygon": return { ...d, cx: d.cx + dx, cy: d.cy + dy };
    case "line": return { ...d, pts: d.pts.map(([x, y]) => [x + dx, y + dy] as P) };
    case "text": return { ...d, x: d.x + dx, y: d.y + dy };
  }
}

/** Scale about a point. Rectangles and circles stay editable; anything else becomes a plain outline. */
export function scaleShape(s: CamShape, o: P, sx: number, sy: number): CamShape {
  const f: Xf = ([x, y]) => [o[0] + (x - o[0]) * sx, o[1] + (y - o[1]) * sy];
  const d = getDraw(s);
  let nd: Draw | null = null;
  if (d?.kind === "rect") {
    const [x, y] = f([d.x, d.y]);
    nd = { ...d, x, y, w: d.w * sx, h: d.h * sy, r: d.r * Math.min(Math.abs(sx), Math.abs(sy)) };
  } else if (d?.kind === "ellipse") {
    const [cx, cy] = f([d.cx, d.cy]);
    nd = { ...d, cx, cy, rx: d.rx * Math.abs(sx), ry: d.ry * Math.abs(sy) };
  } else if (d?.kind === "polygon" && Math.abs(Math.abs(sx) - Math.abs(sy)) < 1e-9) {
    const [cx, cy] = f([d.cx, d.cy]);
    nd = { ...d, cx, cy, r: d.r * Math.abs(sx) };
  } else if (d?.kind === "line") nd = { ...d, pts: d.pts.map(f) };
  else if (d?.kind === "text" && Math.abs(sx - sy) < 1e-9 && sx > 0) {
    const [x, y] = f([d.x, d.y]);
    return mapPts(s, f, { ...d, x, y, height: d.height * sx, spacing: d.spacing * sx });
  }
  // Regenerate from the recipe so curves keep their smoothness.
  return nd ? { ...mapPts(s, f, nd), polys: drawPolys(nd) } : mapPts(s, f, null);
}

export function rotateShape(s: CamShape, o: P, deg: number): CamShape {
  const a = (deg * Math.PI) / 180, c = Math.cos(a), sn = Math.sin(a);
  const f: Xf = ([x, y]) => [o[0] + (x - o[0]) * c - (y - o[1]) * sn, o[1] + (x - o[0]) * sn + (y - o[1]) * c];
  const d = getDraw(s);
  let nd: Draw | null = null;
  if (d?.kind === "ellipse" && (Math.abs(d.rx - d.ry) < 1e-9 || Math.abs(((deg % 180) + 180) % 180 - 90) < 1e-9 || Math.abs(deg % 180) < 1e-9)) {
    const [cx, cy] = f([d.cx, d.cy]);
    const quarter = Math.abs(((deg % 180) + 180) % 180 - 90) < 1e-9;
    nd = { ...d, cx, cy, rx: quarter ? d.ry : d.rx, ry: quarter ? d.rx : d.ry };
  } else if (d?.kind === "polygon") {
    const [cx, cy] = f([d.cx, d.cy]);
    nd = { ...d, cx, cy, rot: d.rot + deg };
  } else if (d?.kind === "rect" && Math.abs(((deg % 90) + 90) % 90) < 1e-9) {
    // Quarter turns keep a rectangle a rectangle.
    const b = shapeBox(mapPts(s, f, null));
    nd = { ...d, x: b.x0, y: b.y0, w: b.x1 - b.x0, h: b.y1 - b.y0 };
  } else if (d?.kind === "line") nd = { ...d, pts: d.pts.map(f) };
  return nd ? { ...mapPts(s, f, nd), polys: drawPolys(nd) } : mapPts(s, f, null);
}

/** Mirror left-right (axis "x") or top-bottom ("y") about a point. */
export function mirrorShape(s: CamShape, o: P, axis: "x" | "y"): CamShape {
  const f: Xf = ([x, y]) => (axis === "x" ? [2 * o[0] - x, y] : [x, 2 * o[1] - y]);
  const d = getDraw(s);
  if (d && d.kind !== "line" && d.kind !== "text") {
    // Symmetric shapes: just move the recipe.
    const b = shapeBox(s);
    const nb = shapeBox(mapPts(s, f, null));
    const moved = translateDraw(d, nb.x0 - b.x0, nb.y0 - b.y0);
    const nd = d.kind === "polygon" ? { ...(moved as typeof d), rot: axis === "x" ? 180 - d.rot : -d.rot } : moved;
    return { ...mapPts(s, f, nd), polys: drawPolys(nd) };
  }
  const nd = d?.kind === "line" ? { ...d, pts: d.pts.map(f) } : null;
  return mapPts(s, f, nd);
}


export const moveAny = (s: CamShape, dx: number, dy: number): CamShape => {
  const d = getDraw(s);
  return mapPts(s, ([x, y]) => [x + dx, y + dy], d ? translateDraw(d, dx, dy) : null);
};

export const boxOf = (shapes: CamShape[]): Box | null => unionBox(shapes.map(shapeBox).filter((b) => isFinite(b.x0)));

// ---------------------------------------------------------------- snapping

export type Snap = { p: P; kind: "grid" | "point" | "center" | "mid" };

/** Points a cursor can snap to on the shapes (corners, centres, midpoints). Big outlines are
 *  sampled, not walked point by point. */
export function snapPoints(shapes: CamShape[]): { p: P; kind: Snap["kind"] }[] {
  const out: { p: P; kind: Snap["kind"] }[] = [];
  for (const s of shapes) {
    const d = getDraw(s);
    const b = shapeBox(s);
    if (!isFinite(b.x0)) continue;
    out.push({ p: [(b.x0 + b.x1) / 2, (b.y0 + b.y1) / 2], kind: "center" });
    if (d?.kind === "ellipse") {
      out.push({ p: [d.cx + d.rx, d.cy], kind: "point" }, { p: [d.cx - d.rx, d.cy], kind: "point" }, { p: [d.cx, d.cy + d.ry], kind: "point" }, { p: [d.cx, d.cy - d.ry], kind: "point" });
      continue;
    }
    if (d?.kind === "rect") {
      for (const [x, y] of [[b.x0, b.y0], [b.x1, b.y0], [b.x1, b.y1], [b.x0, b.y1]] as P[]) out.push({ p: [x, y], kind: "point" });
      for (const [x, y] of [[(b.x0 + b.x1) / 2, b.y0], [(b.x0 + b.x1) / 2, b.y1], [b.x0, (b.y0 + b.y1) / 2], [b.x1, (b.y0 + b.y1) / 2]] as P[]) out.push({ p: [x, y], kind: "mid" });
      continue;
    }
    for (const q of s.polys) {
      if (q.pts.length > 400) {
        // A dense curve (a flattened circle or spline): only its ends matter.
        if (!q.closed) out.push({ p: q.pts[0], kind: "point" }, { p: q.pts[q.pts.length - 1], kind: "point" });
        continue;
      }
      q.pts.forEach((p, i) => {
        out.push({ p, kind: "point" });
        const n = q.pts[i + 1] ?? (q.closed ? q.pts[0] : null);
        if (n && Math.hypot(n[0] - p[0], n[1] - p[1]) > 1) out.push({ p: [(p[0] + n[0]) / 2, (p[1] + n[1]) / 2], kind: "mid" });
      });
    }
  }
  return out;
}

/** Where the cursor lands: a shape point within `reach` mm wins, then the grid. */
export function snapPoint(at: P, pts: { p: P; kind: Snap["kind"] }[], grid: number, reach: number, useGrid: boolean): Snap {
  let best: Snap | null = null;
  let bd = reach;
  for (const c of pts) {
    const d = Math.hypot(c.p[0] - at[0], c.p[1] - at[1]);
    if (d < bd) {
      bd = d;
      best = { p: c.p, kind: c.kind };
    }
  }
  if (best) return best;
  if (useGrid && grid > 0) return { p: [Math.round(at[0] / grid) * grid, Math.round(at[1] / grid) * grid], kind: "grid" };
  return { p: at, kind: "grid" };
}

// ---------------------------------------------------------------- editable paths (points + curve handles)

/** A point on a path. `i` / `o` are the curve handles before and after it (absolute mm);
 *  none means a sharp corner. `smooth` keeps the two handles in line when one is dragged. */
export type PNode = { p: P; i?: P; o?: P; smooth?: boolean };
export type SubPath = { nodes: PNode[]; closed: boolean };

export const getPath = (s: CamShape): SubPath[] | null => (Array.isArray(s.path) ? (s.path as SubPath[]) : null);

const lerp = (a: P, b: P, t: number): P => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
export function cubicAt(a: P, c1: P, c2: P, b: P, t: number): P {
  const m = 1 - t;
  return [
    m * m * m * a[0] + 3 * m * m * t * c1[0] + 3 * m * t * t * c2[0] + t * t * t * b[0],
    m * m * m * a[1] + 3 * m * m * t * c1[1] + 3 * m * t * t * c2[1] + t * t * t * b[1],
  ];
}
const segCount = (a: P, c1: P, c2: P, b: P) => {
  const l = Math.hypot(c1[0] - a[0], c1[1] - a[1]) + Math.hypot(c2[0] - c1[0], c2[1] - c1[1]) + Math.hypot(b[0] - c2[0], b[1] - c2[1]);
  return Math.max(6, Math.min(400, Math.ceil(l / 0.4)));
};
/** Segment k of a subpath: from node k to the next. */
export function segment(sp: SubPath, k: number): { a: PNode; b: PNode; curved: boolean } {
  const a = sp.nodes[k], b = sp.nodes[(k + 1) % sp.nodes.length];
  return { a, b, curved: !!(a.o || b.i) };
}
export const segTotal = (sp: SubPath) => (sp.closed ? sp.nodes.length : sp.nodes.length - 1);

export function flattenPath(sp: SubPath): CamPoly {
  const pts: P[] = [];
  if (!sp.nodes.length) return { pts, closed: sp.closed };
  pts.push(sp.nodes[0].p);
  for (let k = 0; k < segTotal(sp); k++) {
    const { a, b, curved } = segment(sp, k);
    if (curved) {
      const c1 = a.o ?? a.p, c2 = b.i ?? b.p;
      const n = segCount(a.p, c1, c2, b.p);
      for (let j = 1; j <= n; j++) pts.push(cubicAt(a.p, c1, c2, b.p, j / n));
    } else pts.push(b.p);
  }
  if (sp.closed && pts.length > 1) pts.pop();
  return { pts, closed: sp.closed && sp.nodes.length > 2 };
}

export const withPath = (s: CamShape, path: SubPath[]): CamShape => {
  const out: CamShape = { ...s, path: path.filter((sp) => sp.nodes.length > 1), polys: [] };
  delete out.draw;
  out.polys = (out.path as SubPath[]).map(flattenPath);
  return out;
};

/** Douglas-Peucker on an open run of points. */
function simplify(pts: P[], tol: number): P[] {
  if (pts.length < 3) return pts;
  const keep = new Uint8Array(pts.length);
  keep[0] = keep[pts.length - 1] = 1;
  const stack: [number, number][] = [[0, pts.length - 1]];
  while (stack.length) {
    const [a, b] = stack.pop()!;
    let best = 0, bi = -1;
    const [ax, ay] = pts[a], [bx, by] = pts[b];
    const dx = bx - ax, dy = by - ay, L = Math.hypot(dx, dy);
    for (let i = a + 1; i < b; i++) {
      // A closed run starts and ends on the same point: measure from that point instead.
      const d = L < 1e-9 ? Math.hypot(pts[i][0] - ax, pts[i][1] - ay) : Math.abs((pts[i][0] - ax) * dy - (pts[i][1] - ay) * dx) / L;
      if (d > best) { best = d; bi = i; }
    }
    if (bi >= 0 && best > tol) { keep[bi] = 1; stack.push([a, bi], [bi, b]); }
  }
  return pts.filter((_, i) => keep[i]);
}

const K = 0.5522847498; // handle length for a quarter circle, as a share of the radius

/** The shape as an editable path: drawn shapes keep their exact curves, imported outlines
 *  are thinned to the points that matter (within 0.02 mm). */
export function toPath(s: CamShape): SubPath[] {
  const have = getPath(s);
  if (have) return have;
  const d = getDraw(s);
  if (d?.kind === "ellipse") {
    const { cx, cy, rx, ry } = d;
    return [{ closed: true, nodes: [
      { p: [cx + rx, cy], i: [cx + rx, cy - K * ry], o: [cx + rx, cy + K * ry], smooth: true },
      { p: [cx, cy + ry], i: [cx + K * rx, cy + ry], o: [cx - K * rx, cy + ry], smooth: true },
      { p: [cx - rx, cy], i: [cx - rx, cy + K * ry], o: [cx - rx, cy - K * ry], smooth: true },
      { p: [cx, cy - ry], i: [cx - K * rx, cy - ry], o: [cx + K * rx, cy - ry], smooth: true },
    ] }];
  }
  if (d?.kind === "rect" && d.r > 1e-6) {
    const x0 = Math.min(d.x, d.x + d.w), y0 = Math.min(d.y, d.y + d.h), x1 = x0 + Math.abs(d.w), y1 = y0 + Math.abs(d.h);
    const r = Math.min(d.r, (x1 - x0) / 2, (y1 - y0) / 2), k = K * r;
    return [{ closed: true, nodes: [
      { p: [x1 - r, y0], o: [x1 - r + k, y0] }, { p: [x1, y0 + r], i: [x1, y0 + r - k] },
      { p: [x1, y1 - r], o: [x1, y1 - r + k] }, { p: [x1 - r, y1], i: [x1 - r + k, y1] },
      { p: [x0 + r, y1], o: [x0 + r - k, y1] }, { p: [x0, y1 - r], i: [x0, y1 - r + k] },
      { p: [x0, y0 + r], o: [x0, y0 + r - k] }, { p: [x0 + r, y0], i: [x0 + r - k, y0] },
    ] }];
  }
  return s.polys.map((q) => {
    let pts = q.pts;
    if (q.closed && pts.length > 3) {
      // Simplify as an open run that starts and ends at the first point.
      pts = simplify([...pts, pts[0]], 0.02);
      pts.pop();
    } else pts = simplify(pts, 0.02);
    return { closed: q.closed, nodes: pts.map((p) => ({ p })) };
  });
}

/** Split segment k at t, adding a point there. Curves keep their exact shape. */
export function insertNode(sp: SubPath, k: number, t: number): SubPath {
  const n = sp.nodes.map((x) => ({ ...x }));
  const ai = k, bi = (k + 1) % n.length;
  const a = n[ai], b = n[bi];
  let mid: PNode;
  if (a.o || b.i) {
    const c1 = a.o ?? a.p, c2 = b.i ?? b.p;
    const p01 = lerp(a.p, c1, t), p12 = lerp(c1, c2, t), p23 = lerp(c2, b.p, t);
    const q0 = lerp(p01, p12, t), q1 = lerp(p12, p23, t);
    mid = { p: lerp(q0, q1, t), i: q0, o: q1, smooth: true };
    if (a.o) a.o = p01;
    if (b.i) b.i = p23;
    if (!a.o) a.o = p01;
    if (!b.i) b.i = p23;
  } else mid = { p: lerp(a.p, b.p, t) };
  n.splice(ai + 1, 0, mid);
  return { ...sp, nodes: n };
}

/** The segment and position nearest a point (for adding a point by double-click). */
export function nearestOnPath(path: SubPath[], at: P): { sp: number; k: number; t: number; d: number } | null {
  let best: { sp: number; k: number; t: number; d: number } | null = null;
  path.forEach((sp, si) => {
    for (let k = 0; k < segTotal(sp); k++) {
      const { a, b } = segment(sp, k);
      const c1 = a.o ?? a.p, c2 = b.i ?? b.p;
      for (let j = 0; j <= 40; j++) {
        const t = j / 40;
        const q = cubicAt(a.p, c1, c2, b.p, t);
        const d = Math.hypot(q[0] - at[0], q[1] - at[1]);
        if (!best || d < best.d) best = { sp: si, k, t, d };
      }
    }
  });
  return best;
}

/** Turn points into smooth curve points (handles along their neighbours) or back into corners. */
export function setCurve(sp: SubPath, idx: Set<number>, curve: boolean): SubPath {
  const n = sp.nodes.length;
  return {
    ...sp,
    nodes: sp.nodes.map((x, i) => {
      if (!idx.has(i)) return x;
      if (!curve) return { p: x.p };
      const prev = sp.nodes[i - 1] ?? (sp.closed ? sp.nodes[n - 1] : null);
      const next = sp.nodes[i + 1] ?? (sp.closed ? sp.nodes[0] : null);
      const A = prev?.p ?? x.p, B = next?.p ?? x.p;
      let dx = B[0] - A[0], dy = B[1] - A[1];
      const L = Math.hypot(dx, dy) || 1;
      dx /= L; dy /= L;
      const li = prev ? Math.hypot(x.p[0] - prev.p[0], x.p[1] - prev.p[1]) / 3 : 0;
      const lo = next ? Math.hypot(next.p[0] - x.p[0], next.p[1] - x.p[1]) / 3 : 0;
      return { p: x.p, i: prev ? [x.p[0] - dx * li, x.p[1] - dy * li] : undefined, o: next ? [x.p[0] + dx * lo, x.p[1] + dy * lo] : undefined, smooth: true };
    }),
  };
}

/** Join open lines whose ends are within `gap` mm into longer lines (closing them if the ends meet). */
export function joinOpen(paths: SubPath[], gap: number): SubPath[] {
  const open = paths.filter((p) => !p.closed).map((p) => ({ ...p, nodes: [...p.nodes] }));
  const closed = paths.filter((p) => p.closed);
  const near = (a: P, b: P) => Math.hypot(a[0] - b[0], a[1] - b[1]) <= gap;
  const rev = (sp: SubPath): SubPath => ({ ...sp, nodes: [...sp.nodes].reverse().map((n) => ({ ...n, i: n.o, o: n.i })) });
  let changed = true;
  while (changed) {
    changed = false;
    outer: for (let a = 0; a < open.length; a++) {
      for (let b = 0; b < open.length; b++) {
        if (a === b) continue;
        let A = open[a], B = open[b];
        const aEnd = A.nodes[A.nodes.length - 1].p;
        if (!near(aEnd, B.nodes[0].p)) {
          if (near(aEnd, B.nodes[B.nodes.length - 1].p)) B = rev(B);
          else if (near(A.nodes[0].p, B.nodes[0].p)) A = rev(A);
          else continue;
        }
        const last = A.nodes[A.nodes.length - 1];
        const merged = { ...last, o: B.nodes[0].o };
        open[a] = { closed: false, nodes: [...A.nodes.slice(0, -1), merged, ...B.nodes.slice(1)] };
        open.splice(b, 1);
        changed = true;
        break outer;
      }
    }
  }
  for (const sp of open) {
    const f = sp.nodes[0], l = sp.nodes[sp.nodes.length - 1];
    if (sp.nodes.length > 2 && near(f.p, l.p)) {
      sp.nodes = [{ ...f, i: l.i }, ...sp.nodes.slice(1, -1)];
      sp.closed = true;
    }
  }
  return [...closed, ...open];
}
