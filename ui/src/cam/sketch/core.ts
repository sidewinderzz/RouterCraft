// The sketch: points, curves, geometric constraints and dimensions, and the solver that keeps
// them true. Works the way Fusion's sketches do: draw roughly, then constrain and dimension.
//
// The solver follows the usual recipe for sketchers: the unknowns are the coordinates of every
// point that isn't fixed plus every circle's radius; each constraint gives residuals in mm that are zero when it holds; Newton
// steps of least change bring them to zero, so an under-constrained sketch moves as little as
// it can; the rank of the Jacobian afterwards tells what is still free to move.
//
// Units are mm, Y up. This file has no imports so it can be tested on its own.

export type P = [number, number];
export type SkPoint = { id: string; x: number; y: number; fixed?: boolean };
type Base = { id: string; /** construction geometry: guides only, never cut */ con?: boolean };
export type SkLine = Base & { kind: "line"; a: string; b: string };
export type SkCircle = Base & { kind: "circle"; c: string; r: number };
/** Runs counter-clockwise from a to b around c. */
export type SkArc = Base & { kind: "arc"; c: string; a: string; b: string };
export type SkSpline = Base & { kind: "spline"; pts: string[]; closed?: boolean };
export type SkDot = Base & { kind: "point"; p: string };
export type SkEnt = SkLine | SkCircle | SkArc | SkSpline | SkDot;

/** Geometric: h v par perp col eq tan mid sym on.  Dimensions: dist dx dy pld rad ang.
 *  "eq" and "mid" name lines, or the points a line ran between before a corner was rounded or a
 *  piece cut off: eq [a, b, c, d] = a to b is as long as c to d, mid [m, a, b] = m is halfway. */
export type ConKind = "h" | "v" | "par" | "perp" | "col" | "eq" | "tan" | "mid" | "sym" | "on" | "dist" | "dx" | "dy" | "pld" | "rad" | "ang";
export type SkCon = {
  id: string;
  kind: ConKind;
  /** point ids */
  p?: string[];
  /** curve ids */
  e?: string[];
  /** a dimension's value: mm, or degrees for "ang" (a radius for "rad", also when shown as a diameter) */
  v?: number;
  /** where a dimension's label sits, as an offset from the middle of what it measures */
  o?: P;
  /** "rad" shown as a diameter */
  dia?: boolean;
  /** "ang": measure from the far end of line 1 / line 2 */
  r?: [boolean, boolean];
};
export type Sketch = { points: SkPoint[]; ents: SkEnt[]; cons: SkCon[] };

export const ORIGIN = "O";
export const DIM_KINDS: ConKind[] = ["dist", "dx", "dy", "pld", "rad", "ang"];
export const isDim = (c: SkCon) => DIM_KINDS.includes(c.kind);
export const emptySketch = (): Sketch => ({ points: [{ id: ORIGIN, x: 0, y: 0, fixed: true }], ents: [], cons: [] });

let seq = 0;
export const skId = (pre: string) => `${pre}${Date.now().toString(36)}${(seq++).toString(36)}${Math.random().toString(36).slice(2, 5)}`;

// ---------------------------------------------------------------- lookups

export type Index = { pt: Map<string, SkPoint>; ent: Map<string, SkEnt> };
export const indexOf = (sk: Sketch): Index => ({ pt: new Map(sk.points.map((p) => [p.id, p])), ent: new Map(sk.ents.map((e) => [e.id, e])) });
export const entPoints = (e: SkEnt): string[] =>
  e.kind === "line" ? [e.a, e.b] : e.kind === "circle" ? [e.c] : e.kind === "arc" ? [e.c, e.a, e.b] : e.kind === "spline" ? e.pts : [e.p];
/** The curve with its points renamed. */
export function renamed(e: SkEnt, r: (id: string) => string): SkEnt {
  switch (e.kind) {
    case "line": return { ...e, a: r(e.a), b: r(e.b) };
    case "circle": return { ...e, c: r(e.c) };
    case "arc": return { ...e, c: r(e.c), a: r(e.a), b: r(e.b) };
    case "spline": return { ...e, pts: e.pts.map(r) };
    case "point": return { ...e, p: r(e.p) };
  }
}
export const xy = (p: SkPoint): P => [p.x, p.y];
export const radiusOf = (e: SkCircle | SkArc, ix: Index): number => {
  if (e.kind === "circle") return e.r;
  const c = ix.pt.get(e.c)!, a = ix.pt.get(e.a)!;
  return Math.hypot(a.x - c.x, a.y - c.y);
};
/** An arc's start angle and its end angle (always after the start, at most a full turn on). */
export function arcAngles(e: SkArc, ix: Index): [number, number] {
  const c = ix.pt.get(e.c)!, a = ix.pt.get(e.a)!, b = ix.pt.get(e.b)!;
  const a0 = Math.atan2(a.y - c.y, a.x - c.x);
  let a1 = Math.atan2(b.y - c.y, b.x - c.x);
  while (a1 <= a0 + 1e-12) a1 += 2 * Math.PI;
  return [a0, a1];
}

// ---------------------------------------------------------------- residuals

type Row = { idx: number[]; f: (x: Float64Array) => number[]; con: number };
/** Every number in the sketch, where to find them, and which of the `n` unknowns moves each
 *  (-1: none, it stays). */
type Layout = { x: Float64Array; ip: Map<string, number>; ir: Map<string, number>; n: number; col: Int32Array };

function layout(sk: Sketch): Layout {
  const ip = new Map<string, number>(), ir = new Map<string, number>();
  const vals: number[] = [], col: number[] = [];
  let n = 0;
  for (const p of sk.points) {
    ip.set(p.id, vals.length);
    vals.push(p.x, p.y);
    col.push(p.fixed ? -1 : n++, p.fixed ? -1 : n++);
  }
  for (const e of sk.ents) if (e.kind === "circle") {
    ir.set(e.id, vals.length);
    vals.push(e.r);
    col.push(n++);
  }
  return { x: Float64Array.from(vals), ip, ir, n, col: Int32Array.from(col) };
}

const ANG_SCALE = 20; // mm per radian, so an angle's residual weighs like a length's
const wrap = (a: number) => Math.atan2(Math.sin(a), Math.cos(a));

/** The residual rows for the whole sketch. Choices a constraint leaves open (which side of a
 *  line, inside or outside tangency) are read from where things are now and then held. */
function buildRows(sk: Sketch, L: Layout): Row[] {
  const ix = indexOf(sk);
  const x0 = L.x;
  const rows: Row[] = [];
  const P_ = (id: string) => L.ip.get(id);
  const line = (id: string) => {
    const e = ix.ent.get(id);
    return e?.kind === "line" ? ([P_(e.a)!, P_(e.b)!] as const) : null;
  };
  /** A round thing: its centre, and how to read its radius. */
  const round = (id: string) => {
    const e = ix.ent.get(id);
    if (e?.kind === "circle") {
      const c = P_(e.c)!, r = L.ir.get(e.id)!;
      return { c, idx: [c, c + 1, r], rad: (x: Float64Array) => x[r], ends: [] as number[] };
    }
    if (e?.kind === "arc") {
      const c = P_(e.c)!, a = P_(e.a)!;
      return { c, idx: [c, c + 1, a, a + 1], rad: (x: Float64Array) => Math.hypot(x[a] - x[c], x[a + 1] - x[c + 1]), ends: [a, P_(e.b)!] };
    }
    return null;
  };
  const cross = (x: Float64Array, a: number, b: number, p: number) => (x[b] - x[a]) * (x[p + 1] - x[a + 1]) - (x[b + 1] - x[a + 1]) * (x[p] - x[a]);
  const len = (x: Float64Array, a: number, b: number) => Math.hypot(x[b] - x[a], x[b + 1] - x[a + 1]) || 1e-12;
  /** Signed distance of point p from the line through a and b (left of a->b is positive). */
  const side = (x: Float64Array, a: number, b: number, p: number) => cross(x, a, b, p) / len(x, a, b);
  const sgn = (v: number) => (v < 0 ? -1 : 1);
  const P2 = (i: number) => [i, i + 1];

  sk.ents.forEach((e) => {
    if (e.kind !== "arc") return;
    const c = P_(e.c)!, a = P_(e.a)!, b = P_(e.b)!;
    rows.push({ con: -1, idx: [...P2(c), ...P2(a), ...P2(b)], f: (x) => [len(x, c, a) - len(x, c, b)] });
  });

  sk.cons.forEach((k, ci) => {
    const add = (idx: number[], f: (x: Float64Array) => number[]) => rows.push({ con: ci, idx, f });
    const pts = (k.p ?? []).map(P_);
    if (pts.some((v) => v === undefined)) return;
    const [p0, p1] = pts as number[];
    const l0 = k.e?.[0] ? line(k.e[0]) : null, l1 = k.e?.[1] ? line(k.e[1]) : null;
    switch (k.kind) {
      case "h":
      case "v": {
        const [a, b] = l0 ?? [p0, p1];
        if (a === undefined || b === undefined) return;
        const o = k.kind === "h" ? 1 : 0;
        add([a + o, b + o], (x) => [x[a + o] - x[b + o]]);
        return;
      }
      case "par":
      case "perp": {
        if (!l0 || !l1) return;
        const [a, b] = l0, [c, d] = l1;
        const idx = [...P2(a), ...P2(b), ...P2(c), ...P2(d)];
        if (k.kind === "par") add(idx, (x) => [((x[b] - x[a]) * (x[d + 1] - x[c + 1]) - (x[b + 1] - x[a + 1]) * (x[d] - x[c])) / len(x, a, b)]);
        else add(idx, (x) => [((x[b] - x[a]) * (x[d] - x[c]) + (x[b + 1] - x[a + 1]) * (x[d + 1] - x[c + 1])) / len(x, a, b)]);
        return;
      }
      case "col": {
        if (!l0 || !l1) return;
        const [a, b] = l0, [c, d] = l1;
        add([...P2(a), ...P2(b), ...P2(c), ...P2(d)], (x) => [side(x, a, b, c), side(x, a, b, d)]);
        return;
      }
      case "eq": {
        const four = l0 && l1 ? [...l0, ...l1] : pts.length === 4 ? (pts as number[]) : null;
        if (four) {
          const [a, b, c, d] = four;
          add(four.flatMap(P2), (x) => [len(x, a, b) - len(x, c, d)]);
          return;
        }
        const r0 = k.e?.[0] ? round(k.e[0]) : null, r1 = k.e?.[1] ? round(k.e[1]) : null;
        if (r0 && r1) add([...r0.idx, ...r1.idx], (x) => [r0.rad(x) - r1.rad(x)]);
        return;
      }
      case "tan": {
        const ra = k.e?.[0] ? round(k.e[0]) : null, rb = k.e?.[1] ? round(k.e[1]) : null;
        const ln = l0 ?? l1, rd = l0 ? rb : ra;
        if (ln && rd) {
          const [a, b] = ln;
          // Where the line ends on the arc's own end, tangent means square to that radius.
          const shared = rd.ends.find((q) => q === a || q === b);
          if (shared !== undefined) {
            add([...P2(a), ...P2(b), ...P2(rd.c)], (x) => [((x[rd.c] - x[shared]) * (x[b] - x[a]) + (x[rd.c + 1] - x[shared + 1]) * (x[b + 1] - x[a + 1])) / len(x, a, b)]);
            return;
          }
          const s = sgn(side(x0, a, b, rd.c));
          add([...P2(a), ...P2(b), ...rd.idx], (x) => [s * side(x, a, b, rd.c) - rd.rad(x)]);
          return;
        }
        if (ra && rb) {
          const shared = ra.ends.find((q) => rb.ends.includes(q));
          if (shared !== undefined) {
            // Two arcs meeting end to end: the two centres and the meeting point line up.
            add([...P2(ra.c), ...P2(rb.c), ...P2(shared)], (x) => [side(x, ra.c, rb.c, shared)]);
            return;
          }
          const d0 = len(x0, ra.c, rb.c), r0 = ra.rad(x0), r1 = rb.rad(x0);
          const inside = Math.abs(d0 - Math.abs(r0 - r1)) < Math.abs(d0 - (r0 + r1));
          const s = sgn(r0 - r1);
          add([...ra.idx, ...rb.idx], (x) => [len(x, ra.c, rb.c) - (inside ? s * (ra.rad(x) - rb.rad(x)) : ra.rad(x) + rb.rad(x))]);
        }
        return;
      }
      case "mid": {
        const two = l0 ?? (pts.length === 3 ? (pts.slice(1) as number[]) : null);
        if (!two || p0 === undefined) return;
        const [a, b] = two;
        add([...P2(p0), ...P2(a), ...P2(b)], (x) => [x[p0] - (x[a] + x[b]) / 2, x[p0 + 1] - (x[a + 1] + x[b + 1]) / 2]);
        return;
      }
      case "sym": {
        if (!l0 || p0 === undefined || p1 === undefined) return;
        const [a, b] = l0;
        add([...P2(p0), ...P2(p1), ...P2(a), ...P2(b)], (x) => {
          const L_ = len(x, a, b);
          const mx = (x[p0] + x[p1]) / 2, my = (x[p0 + 1] + x[p1 + 1]) / 2;
          return [
            ((x[b] - x[a]) * (my - x[a + 1]) - (x[b + 1] - x[a + 1]) * (mx - x[a])) / L_,
            ((x[p1] - x[p0]) * (x[b] - x[a]) + (x[p1 + 1] - x[p0 + 1]) * (x[b + 1] - x[a + 1])) / L_,
          ];
        });
        return;
      }
      case "on": {
        if (p0 === undefined || !k.e?.[0]) return;
        if (l0) {
          const [a, b] = l0;
          if (p0 === a || p0 === b) return;
          add([...P2(p0), ...P2(a), ...P2(b)], (x) => [side(x, a, b, p0)]);
          return;
        }
        const rd = round(k.e[0]);
        if (rd && !rd.ends.includes(p0) && rd.c !== p0) add([...P2(p0), ...rd.idx], (x) => [len(x, rd.c, p0) - rd.rad(x)]);
        return;
      }
      case "dist": {
        if (p0 === undefined || p1 === undefined) return;
        const v = k.v ?? 0;
        if (v < 1e-9) add([...P2(p0), ...P2(p1)], (x) => [x[p0] - x[p1], x[p0 + 1] - x[p1 + 1]]);
        else add([...P2(p0), ...P2(p1)], (x) => [len(x, p0, p1) - v]);
        return;
      }
      case "dx":
      case "dy": {
        if (p0 === undefined || p1 === undefined) return;
        const o = k.kind === "dx" ? 0 : 1;
        const s = sgn(x0[p1 + o] - x0[p0 + o]);
        add([p0 + o, p1 + o], (x) => [s * (x[p1 + o] - x[p0 + o]) - (k.v ?? 0)]);
        return;
      }
      case "pld": {
        if (!l0 || p0 === undefined) return;
        const [a, b] = l0;
        const s = sgn(side(x0, a, b, p0));
        add([...P2(p0), ...P2(a), ...P2(b)], (x) => [s * side(x, a, b, p0) - (k.v ?? 0)]);
        return;
      }
      case "rad": {
        const rd = k.e?.[0] ? round(k.e[0]) : null;
        if (rd) add(rd.idx, (x) => [rd.rad(x) - (k.v ?? 0)]);
        return;
      }
      case "ang": {
        if (!l0 || !l1) return;
        const [a, b] = k.r?.[0] ? [l0[1], l0[0]] : l0;
        const [c, d] = k.r?.[1] ? [l1[1], l1[0]] : l1;
        const want = ((k.v ?? 0) * Math.PI) / 180;
        add([...P2(a), ...P2(b), ...P2(c), ...P2(d)], (x) => {
          const ux = x[b] - x[a], uy = x[b + 1] - x[a + 1], vx = x[d] - x[c], vy = x[d + 1] - x[c + 1];
          return [wrap(Math.atan2(ux * vy - uy * vx, ux * vx + uy * vy) - want) * ANG_SCALE];
        });
        return;
      }
    }
  });
  return rows;
}

// ---------------------------------------------------------------- the solver

type Jac = { cols: number[][]; vals: number[][]; f: number[]; rowCon: number[] };

function evalAll(rows: Row[], x: Float64Array): number[] {
  const f: number[] = [];
  for (const r of rows) for (const v of r.f(x)) f.push(v);
  return f;
}

/** Residuals and the Jacobian (by central differences, only over what each row touches). */
function jacobian(rows: Row[], L: Layout, x: Float64Array): Jac {
  const cols: number[][] = [], vals: number[][] = [], f: number[] = [], rowCon: number[] = [];
  const h = 1e-6;
  for (const r of rows) {
    const f0 = r.f(x);
    const base = f.length;
    for (const v of f0) {
      f.push(v);
      cols.push([]);
      vals.push([]);
      rowCon.push(r.con);
    }
    for (const i of new Set(r.idx)) {
      const c = L.col[i];
      if (c < 0) continue;
      const keep = x[i];
      x[i] = keep + h;
      const fp = r.f(x);
      x[i] = keep - h;
      const fm = r.f(x);
      x[i] = keep;
      for (let k = 0; k < f0.length; k++) {
        const d = (fp[k] - fm[k]) / (2 * h);
        if (d !== 0) {
          cols[base + k].push(c);
          vals[base + k].push(d);
        }
      }
    }
  }
  return { cols, vals, f, rowCon };
}

/** Solve A y = b for a symmetric A that may be rank deficient (dependent rows give y = 0). */
function solveSym(A: Float64Array[], b: number[]): number[] {
  const m = b.length;
  const M = A.map((r, i) => {
    const o = new Float64Array(m + 1);
    o.set(r);
    o[m] = b[i];
    return o;
  });
  let scale = 0;
  for (let i = 0; i < m; i++) scale = Math.max(scale, Math.abs(A[i][i]));
  const tiny = Math.max(scale, 1e-300) * 1e-11;
  const pivCol: number[] = [];
  let r = 0;
  for (let c = 0; c < m && r < m; c++) {
    let best = r;
    for (let i = r + 1; i < m; i++) if (Math.abs(M[i][c]) > Math.abs(M[best][c])) best = i;
    if (Math.abs(M[best][c]) < tiny) continue;
    [M[r], M[best]] = [M[best], M[r]];
    const pr = M[r], pv = pr[c];
    for (let i = r + 1; i < m; i++) {
      const fct = M[i][c] / pv;
      if (fct === 0) continue;
      const ri = M[i];
      for (let j = c; j <= m; j++) ri[j] -= fct * pr[j];
    }
    pivCol.push(c);
    r++;
  }
  const y = new Array<number>(m).fill(0);
  for (let k = pivCol.length - 1; k >= 0; k--) {
    const c = pivCol[k], row = M[k];
    let s = row[m];
    for (let j = c + 1; j < m; j++) s -= row[j] * y[j];
    y[c] = s / row[c];
  }
  return y;
}

export type Drag = { pts?: Record<string, P>; radii?: Record<string, number> };
export type Solved = {
  sketch: Sketch;
  ok: boolean;
  /** Ways the sketch can still move (0 = fully constrained). -1 when not worked out. */
  dof: number;
  /** Points that can still move, and circles whose size can. */
  free: Set<string>;
  /** Constraints that could not be met (ids), when not ok. */
  bad: string[];
  rank: number;
};

const ACCEPT = 1e-6;

/** Make the sketch obey its constraints. `drag` asks points (or circle sizes) to go somewhere:
 *  they go as near as the constraints allow. A sketch that can't be solved comes back unchanged. */
export function solve(sk: Sketch, drag?: Drag, analyze = true): Solved {
  const first = solveOnce(sk, drag, analyze);
  if (first.ok || !drag?.pts) return first;
  // A long drag in one go can lose its way: walk there in steps instead.
  const ix = indexOf(sk);
  const STEPS = 8;
  let cur = sk;
  for (let k = 1; k <= STEPS; k++) {
    const pts: Record<string, P> = {};
    for (const [id, to] of Object.entries(drag.pts)) {
      const p = ix.pt.get(id);
      if (p) pts[id] = [p.x + ((to[0] - p.x) * k) / STEPS, p.y + ((to[1] - p.y) * k) / STEPS];
    }
    const s = solveOnce(cur, { ...drag, pts }, analyze && k === STEPS);
    if (!s.ok) return first;
    if (k === STEPS) return s;
    cur = s.sketch;
  }
  return first;
}

const maxAbs = (f: number[]) => f.reduce((s, v) => Math.max(s, Math.abs(v)), 0);

/** Newton steps of least change on `x`, until every residual is zero or a step doesn't help any
 *  more. `w`: how easily each unknown gives way. */
function settle(rows: Row[], L: Layout, x: Float64Array, w: Float64Array): Jac {
  const nf = L.n;
  const norm = (f: number[]) => f.reduce((s, v) => s + v * v, 0);
  let J = jacobian(rows, L, x);
  for (let it = 0; it < 60 && maxAbs(J.f) > 1e-9; it++) {
    const m = J.f.length;
    // A = J W J^T, built from the sparse rows.
    const byCol: [number, number][][] = Array.from({ length: nf }, () => []);
    for (let i = 0; i < m; i++) for (let k = 0; k < J.cols[i].length; k++) byCol[J.cols[i][k]].push([i, J.vals[i][k]]);
    const A = Array.from({ length: m }, () => new Float64Array(m));
    for (let c = 0; c < nf; c++) {
      const list = byCol[c];
      for (const [i, vi] of list) for (const [j, vj] of list) A[i][j] += vi * vj * w[c];
    }
    let tr = 0;
    for (let i = 0; i < m; i++) tr += A[i][i];
    const lam = (tr / Math.max(m, 1)) * 1e-9 + 1e-14;
    for (let i = 0; i < m; i++) A[i][i] += lam;
    const y = solveSym(A, J.f.map((v) => -v));
    const dx = new Float64Array(nf);
    for (let i = 0; i < m; i++) for (let k = 0; k < J.cols[i].length; k++) dx[J.cols[i][k]] += J.vals[i][k] * y[i] * w[J.cols[i][k]];
    // Shorten the step until it actually helps.
    const f0 = norm(J.f);
    const keep = x.slice();
    let t = 1, better = false;
    for (let tries = 0; tries < 12; tries++, t /= 2) {
      for (let i = 0; i < x.length; i++) if (L.col[i] >= 0) x[i] = keep[i] + t * dx[L.col[i]];
      for (const i of L.ir.values()) if (x[i] < 1e-4) x[i] = 1e-4;
      if (norm(evalAll(rows, x)) < f0 * (1 - 1e-4 * t)) {
        better = true;
        break;
      }
    }
    if (!better) {
      x.set(keep);
      break;
    }
    J = jacobian(rows, L, x);
  }
  return J;
}

function solveOnce(sk: Sketch, drag?: Drag, analyze = true): Solved {
  const L = layout(sk);
  const rows = buildRows(sk, L); // sides are read before the drag moves anything
  const x = L.x.slice();
  const nf = L.n;
  const w = new Float64Array(nf).fill(1);
  if (drag?.pts) for (const [id, to] of Object.entries(drag.pts)) {
    const i = L.ip.get(id);
    if (i === undefined || L.col[i] < 0) continue;
    x[i] = to[0];
    x[i + 1] = to[1];
    w[L.col[i]] = w[L.col[i + 1]] = 1e-6; // what is being dragged gives way last
  }
  if (drag?.radii) for (const [id, r] of Object.entries(drag.radii)) {
    const i = L.ir.get(id);
    if (i === undefined) continue;
    x[i] = Math.max(r, 1e-3);
    w[L.col[i]] = 1e-6;
  }
  const J = settle(rows, L, x, w);
  const worst = maxAbs(J.f);
  // A line squeezed to nothing "satisfies" parallel, square and the rest: that is not a solution.
  const collapsed = sk.ents.some((e) => {
    const [a, b] = e.kind === "line" ? [L.ip.get(e.a)!, L.ip.get(e.b)!] : e.kind === "arc" ? [L.ip.get(e.c)!, L.ip.get(e.a)!] : [-1, -1];
    if (a < 0) return false;
    const was = Math.hypot(L.x[b] - L.x[a], L.x[b + 1] - L.x[a + 1]), now = Math.hypot(x[b] - x[a], x[b + 1] - x[a + 1]);
    // While dragging, nothing gets squashed flat either: it stops at a tenth of a millimetre.
    return (now < 1e-5 && was > 1e-4) || (!!drag && now < 0.1 && was >= 0.1);
  }) || (!!drag && sk.ents.some((e) => e.kind === "circle" && x[L.ir.get(e.id)!] < 0.1 && e.r >= 0.1));
  const ok = worst < ACCEPT && !collapsed && x.every((v) => isFinite(v));
  if (!ok) {
    const bad = new Set<string>();
    J.f.forEach((v, i) => {
      if (Math.abs(v) > ACCEPT * 10 && J.rowCon[i] >= 0) bad.add(sk.cons[J.rowCon[i]].id);
    });
    return { sketch: sk, ok: false, dof: -1, free: new Set(), bad: [...bad], rank: -1 };
  }
  const out: Sketch = {
    ...sk,
    points: sk.points.map((p) => {
      const i = L.ip.get(p.id)!;
      return p.fixed || (p.x === x[i] && p.y === x[i + 1]) ? p : { ...p, x: x[i], y: x[i + 1] };
    }),
    ents: sk.ents.map((e) => (e.kind === "circle" && e.r !== x[L.ir.get(e.id)!] ? { ...e, r: x[L.ir.get(e.id)!] } : e)),
  };
  if (!analyze) return { sketch: out, ok: true, dof: -1, free: new Set(), bad: [], rank: -1 };
  const a = analyse(J, nf);
  const free = new Set<string>();
  for (const p of sk.points) {
    const i = L.ip.get(p.id)!;
    if (!p.fixed && (!a.fixed[L.col[i]] || !a.fixed[L.col[i + 1]])) free.add(p.id);
  }
  for (const [id, i] of L.ir) if (!a.fixed[L.col[i]]) free.add(id);
  return { sketch: out, ok: true, dof: nf - a.rank, free, bad: [], rank: a.rank };
}

/** Rank of the Jacobian, and which unknowns the constraints pin down completely. */
function analyse(J: Jac, nf: number): { rank: number; fixed: boolean[] } {
  const basis: Float64Array[] = [];
  for (let i = 0; i < J.f.length; i++) {
    const v = new Float64Array(nf);
    let n0 = 0;
    for (let k = 0; k < J.cols[i].length; k++) {
      v[J.cols[i][k]] = J.vals[i][k];
      n0 += J.vals[i][k] ** 2;
    }
    if (n0 < 1e-18) continue;
    for (let pass = 0; pass < 2; pass++) for (const q of basis) {
      let d = 0;
      for (let c = 0; c < nf; c++) d += q[c] * v[c];
      if (d !== 0) for (let c = 0; c < nf; c++) v[c] -= d * q[c];
    }
    let n1 = 0;
    for (let c = 0; c < nf; c++) n1 += v[c] * v[c];
    if (n1 < n0 * 1e-10) continue; // depends on rows already seen
    const s = 1 / Math.sqrt(n1);
    for (let c = 0; c < nf; c++) v[c] *= s;
    basis.push(v);
  }
  const fixed: boolean[] = [];
  for (let c = 0; c < nf; c++) {
    let s = 0;
    for (const q of basis) s += q[c] * q[c];
    fixed.push(s > 1 - 1e-6);
  }
  return { rank: basis.length, fixed };
}

/** Would this constraint add anything? "over" = it fights what is already there, "redundant" =
 *  already true because of the others (a dimension like that would over-constrain). */
export function tryAdd(sk: Sketch, c: SkCon): { ok: true; sketch: Sketch; solved: Solved } | { ok: false; why: "over" | "redundant" | "nothing" } {
  const before = solve(sk);
  const next: Sketch = { ...sk, cons: [...sk.cons, c] };
  const L = layout(next);
  const had = buildRows(sk, layout(sk)).length;
  if (buildRows(next, L).length === had) return { ok: false, why: "nothing" };
  const after = solve(next);
  if (!after.ok) return { ok: false, why: "over" };
  if (before.ok && after.rank <= before.rank) return { ok: false, why: "redundant" };
  return { ok: true, sketch: after.sketch, solved: after };
}

// ---------------------------------------------------------------- moving whole shapes

/** Constraints that say where things are to each other (parallel or equal lines can be anywhere). */
const places = (c: SkCon) => ["on", "mid", "sym", "tan", "col", "dist", "dx", "dy", "pld"].includes(c.kind) || (!!c.p && ["h", "v", "eq"].includes(c.kind));

/** Move curves by `d`, the way shapes are moved on the CAM page: as they are, so nothing in the
 *  sketch changes its size or shape. What is joined to them or placed on them goes along in one
 *  piece. Curves drawn from the zero point come off it, with the guides that are only there for
 *  them; what is still measured from it, or fixed, stays. Where the sketch holds the curves in one
 *  direction only, they go as far as it lets them; null when they can't move at all.
 *  `went`: every curve that moved, and how far. */
export function slide(sk: Sketch, ids: Set<string>, d: P): { sketch: Sketch; went: Map<string, P> } | null {
  const pin = new Set(sk.points.filter((p) => p.fixed || p.id === ORIGIN).map((p) => p.id));
  // Curves that share a point are one piece, and a piece only moves as a whole.
  const pieces = new Groups();
  const ofEnt = (id: string) => pieces.of(`e:${id}`), ofPoint = (id: string) => pieces.of(`p:${id}`);
  for (const e of sk.ents) for (const p of entPoints(e)) if (!pin.has(p)) pieces.join(`e:${e.id}`, `p:${p}`);
  const mine = new Set([...ids].map(ofEnt));
  /** The pieces a constraint ties together, apart from what never moves. */
  const tied = (c: SkCon) => [...(c.p ?? []).filter((p) => !pin.has(p)).map(ofPoint), ...(c.e ?? []).map(ofEnt)];
  const only = (list: string[], set: Set<string>) => list.length > 0 && list.every((k) => set.has(k));

  // ---- off the zero point
  const atZero = (e: SkEnt) => entPoints(e).includes(ORIGIN);
  const placing = sk.cons.filter(places);
  /** A guide drawn from zero that only holds the moved curves together, like a polygon's ring. */
  const guides = new Set(sk.ents.filter((e) => e.con && atZero(e) && !mine.has(ofEnt(e.id))).map((e) => ofEnt(e.id)));
  for (const g of guides) {
    const ties = placing.filter((c) => tied(c).includes(g) && tied(c).some((k) => k !== g));
    if (!ties.length || !ties.every((c) => !isDim(c) && only(tied(c).filter((k) => k !== g), mine)) || sk.ents.some((e) => !e.con && ofEnt(e.id) === g)) guides.delete(g);
  }
  for (const g of guides) mine.add(g);
  const drawnFrom = sk.ents.some((e) => atZero(e) && mine.has(ofEnt(e.id)));
  const heldOn = sk.cons.some((c) => (c.kind === "mid" || c.kind === "on") && !!c.p?.includes(ORIGIN) && only(tied(c), mine));
  if (drawnFrom || heldOn) {
    // Everything that hangs on the moved curves measures from their own point now.
    const along = new Set(mine);
    for (let n = 0; n !== along.size; ) {
      n = along.size;
      for (const c of placing) if (tied(c).some((k) => along.has(k))) tied(c).forEach((k) => along.add(k));
    }
    const zero = sk.points.find((p) => p.id === ORIGIN)!;
    const own = skId("p");
    const swap = (id: string) => (id === ORIGIN ? own : id);
    const ents = sk.ents.map((e) => (atZero(e) && mine.has(ofEnt(e.id)) ? renamed(e, swap) : e));
    const cons = sk.cons.map((c) => (c.p?.includes(ORIGIN) && only(tied(c), along) ? { ...c, p: c.p.map(swap) } : c));
    if (!drawnFrom) ents.push({ id: skId("e"), kind: "point", p: own, con: true });
    sk = { points: [...sk.points, { id: own, x: zero.x, y: zero.y }], ents, cons };
    for (const e of ents) if (entPoints(e).includes(own)) pieces.join(`e:${e.id}`, `p:${own}`);
  }

  // ---- where everything goes
  const picked = new Set([...ids].map(ofEnt));
  const stays = new Set(sk.ents.filter((e) => entPoints(e).some((p) => pin.has(p))).map((e) => ofEnt(e.id)));
  if ([...picked].some((k) => stays.has(k))) return null;
  // First by exactly `d`; if the sketch won't have that, as near to it as it allows.
  for (const giving of [false, true]) {
    const L = layout(sk);
    const x = L.x.slice();
    /** What each number belongs to: what was picked, another piece, or what never moves (""). */
    const whose = new Array<string>(x.length).fill("");
    const slot = new Map<string, number>();
    const start: number[] = [];
    L.col.fill(-1);
    L.n = 0;
    for (const p of sk.points) {
      const i = L.ip.get(p.id)!, k = ofPoint(p.id), mark = picked.has(k) ? "picked" : k;
      if (pin.has(p.id) || stays.has(k)) continue;
      whose[i] = whose[i + 1] = mark;
      if (mark === "picked") start.push(i);
      if (mark === "picked" && !giving) continue;
      if (!slot.has(mark)) slot.set(mark, (L.n += 2) - 2);
      L.col[i] = slot.get(mark)!;
      L.col[i + 1] = L.col[i] + 1;
    }
    for (const e of sk.ents) if (e.kind === "circle") whose[L.ir.get(e.id)!] = whose[L.ip.get(e.c)!];
    const w = new Float64Array(L.n).fill(1);
    if (giving) w.fill(1e-6, slot.get("picked")!, slot.get("picked")! + 2); // what was picked gives way last
    // Only what ties two pieces together can go wrong. What wasn't true before doesn't count.
    const rows = buildRows(sk, L).filter((r) => new Set(r.idx.map((i) => whose[i])).size > 1 && maxAbs(r.f(L.x)) < 1e-4);
    // Giving way, it goes twice: once the others have come along, nothing of the way is lost to them.
    let left: number[] = [];
    for (let n = 0; n < (giving ? 2 : 1); n++) {
      for (const i of start) { x[i] = L.x[i] + d[0]; x[i + 1] = L.x[i + 1] + d[1]; }
      left = settle(rows, L, x, w).f;
    }
    if (maxAbs(left) > ACCEPT) continue;
    const went = new Map<string, P>();
    for (const e of sk.ents) {
      const i = L.ip.get(entPoints(e)[0])!;
      const t: P = !giving && picked.has(ofEnt(e.id)) ? d : [x[i] - L.x[i], x[i + 1] - L.x[i + 1]];
      if (Math.hypot(...t) > 1e-9) went.set(e.id, t);
    }
    if (giving && Math.hypot(...(went.get([...ids][0]) ?? [0, 0])) < 1e-4) return null;
    const points = sk.points.map((p) => { const i = L.ip.get(p.id)!; return x[i] === p.x && x[i + 1] === p.y ? p : { ...p, x: x[i], y: x[i + 1] }; });
    return { sketch: { ...sk, points }, went };
  }
  return null;
}

// ---------------------------------------------------------------- measuring

/** What a dimension reads right now (mm, or degrees for an angle). */
export function measure(sk: Sketch, c: SkCon): number {
  const ix = indexOf(sk);
  const p = (c.p ?? []).map((id) => ix.pt.get(id)!);
  const ln = (id?: string) => {
    const e = id ? ix.ent.get(id) : undefined;
    return e?.kind === "line" ? ([ix.pt.get(e.a)!, ix.pt.get(e.b)!] as const) : null;
  };
  switch (c.kind) {
    case "dist": return Math.hypot(p[1].x - p[0].x, p[1].y - p[0].y);
    case "dx": return Math.abs(p[1].x - p[0].x);
    case "dy": return Math.abs(p[1].y - p[0].y);
    case "pld": {
      const l = ln(c.e?.[0]);
      if (!l) return 0;
      const [a, b] = l;
      return Math.abs((b.x - a.x) * (p[0].y - a.y) - (b.y - a.y) * (p[0].x - a.x)) / (Math.hypot(b.x - a.x, b.y - a.y) || 1);
    }
    case "rad": {
      const e = ix.ent.get(c.e?.[0] ?? "");
      return e && (e.kind === "circle" || e.kind === "arc") ? radiusOf(e, ix) : 0;
    }
    case "ang": {
      const l0 = ln(c.e?.[0]), l1 = ln(c.e?.[1]);
      if (!l0 || !l1) return 0;
      const [a, b] = c.r?.[0] ? [l0[1], l0[0]] : l0;
      const [q, d] = c.r?.[1] ? [l1[1], l1[0]] : l1;
      const ux = b.x - a.x, uy = b.y - a.y, vx = d.x - q.x, vy = d.y - q.y;
      let ang = (Math.atan2(ux * vy - uy * vx, ux * vx + uy * vy) * 180) / Math.PI;
      if (ang < 0) ang += 360;
      return ang;
    }
  }
  return 0;
}

// ---------------------------------------------------------------- outlines for the toolpaths

export type Outline = { pts: P[]; closed: boolean };
const arcSegs = (r: number, sweep: number) => Math.max(2, Math.min(720, Math.ceil(sweep / (2 * Math.acos(Math.max(-1, 1 - 0.005 / Math.max(r, 0.01)))))));

/** A curve as points (flat sides within 0.005 mm of the true curve). */
export function flatten(e: SkEnt, ix: Index): P[] {
  switch (e.kind) {
    case "line": return [xy(ix.pt.get(e.a)!), xy(ix.pt.get(e.b)!)];
    case "circle": {
      const c = ix.pt.get(e.c)!;
      const n = Math.max(24, arcSegs(e.r, 2 * Math.PI));
      return Array.from({ length: n }, (_, k) => [c.x + e.r * Math.cos((2 * Math.PI * k) / n), c.y + e.r * Math.sin((2 * Math.PI * k) / n)] as P);
    }
    case "arc": {
      const c = ix.pt.get(e.c)!;
      const r = radiusOf(e, ix);
      const [a0, a1] = arcAngles(e, ix);
      const n = arcSegs(r, a1 - a0);
      const out: P[] = [];
      for (let k = 0; k <= n; k++) {
        const a = a0 + ((a1 - a0) * k) / n;
        out.push([c.x + r * Math.cos(a), c.y + r * Math.sin(a)]);
      }
      // End exactly on the end points so neighbours join up.
      out[0] = xy(ix.pt.get(e.a)!);
      out[n] = xy(ix.pt.get(e.b)!);
      return out;
    }
    case "spline": return splinePts(e.pts.map((id) => xy(ix.pt.get(id)!)), !!e.closed);
    case "point": return [];
  }
}

/** A smooth curve through the points (centripetal Catmull-Rom). */
export function splinePts(p: P[], closed: boolean): P[] {
  const n = p.length;
  if (n < 3) return p.slice();
  const at = (i: number): P => (closed ? p[((i % n) + n) % n] : p[Math.max(0, Math.min(n - 1, i))]);
  const out: P[] = [p[0]];
  const segs = closed ? n : n - 1;
  for (let s = 0; s < segs; s++) {
    const p0 = at(s - 1), p1 = at(s), p2 = at(s + 1), p3 = at(s + 2);
    const d = (a: P, b: P) => Math.max(Math.sqrt(Math.hypot(b[0] - a[0], b[1] - a[1])), 1e-6);
    const t1 = d(p0, p1), t2 = t1 + d(p1, p2), t3 = t2 + d(p2, p3);
    const steps = Math.max(8, Math.min(200, Math.ceil(Math.hypot(p2[0] - p1[0], p2[1] - p1[1]) / 0.5)));
    for (let k = 1; k <= steps; k++) {
      const t = t1 + ((t2 - t1) * k) / steps;
      const L = (a: P, b: P, ta: number, tb: number): P => {
        const u = tb - ta < 1e-12 ? 0 : (t - ta) / (tb - ta);
        return [a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u];
      };
      const A1 = L(p0, p1, 0, t1), A2 = L(p1, p2, t1, t2), A3 = L(p2, p3, t2, t3);
      const B1 = L(A1, A2, 0, t2), B2 = L(A2, A3, t1, t3);
      out.push(L(B1, B2, t1, t2));
    }
  }
  if (closed) out.pop();
  return out;
}

export type Profile = { id: string; ents: string[]; outline: Outline; kind: "loop" | "circle" | "open" | "point" };

const area2 = (pts: P[]) => pts.reduce((s, p, i) => s + p[0] * pts[(i + 1) % pts.length][1] - pts[(i + 1) % pts.length][0] * p[1], 0);
const profileId = (ents: string[]) => `sk:${[...ents].sort().join("+")}`;

/** The shapes a sketch gives the toolpaths: curves that join end to end become one outline
 *  (closed when they come back round), circles are their own. Construction lines are left out. */
export function profiles(sk: Sketch): Profile[] {
  const ix = indexOf(sk);
  const out: Profile[] = [];
  type Edge = { id: string; a: string; b: string; pts: P[] };
  const edges: Edge[] = [];
  for (const e of sk.ents) {
    if (e.con) continue;
    if (e.kind === "circle") out.push({ id: profileId([e.id]), ents: [e.id], outline: { pts: flatten(e, ix), closed: true }, kind: "circle" });
    else if (e.kind === "point") {
      const p = ix.pt.get(e.p)!;
      // A point is cut as a tiny circle, so it can be drilled (same as a DXF point).
      const pts = Array.from({ length: 8 }, (_, k) => [p.x + 0.05 * Math.cos((Math.PI * k) / 4), p.y + 0.05 * Math.sin((Math.PI * k) / 4)] as P);
      out.push({ id: profileId([e.id]), ents: [e.id], outline: { pts, closed: true }, kind: "point" });
    } else if (e.kind === "spline" && e.closed) {
      const pts = flatten(e, ix);
      if (area2(pts) < 0) pts.reverse();
      out.push({ id: profileId([e.id]), ents: [e.id], outline: { pts, closed: true }, kind: "loop" });
    } else if (e.kind === "line") edges.push({ id: e.id, a: e.a, b: e.b, pts: flatten(e, ix) });
    else if (e.kind === "arc") edges.push({ id: e.id, a: e.a, b: e.b, pts: flatten(e, ix) });
    else if (e.kind === "spline" && e.pts.length > 1) edges.push({ id: e.id, a: e.pts[0], b: e.pts[e.pts.length - 1], pts: flatten(e, ix) });
  }
  const at = new Map<string, Edge[]>();
  for (const e of edges) for (const n of [e.a, e.b]) at.set(n, [...(at.get(n) ?? []), e]);
  const used = new Set<string>();
  const walk = (start: string, first: Edge) => {
    const ids: string[] = [];
    let pts: P[] = [];
    let node = start, e: Edge | undefined = first;
    while (e && !used.has(e.id)) {
      used.add(e.id);
      ids.push(e.id);
      const fwd = e.a === node;
      const seg = fwd ? e.pts : [...e.pts].reverse();
      pts = pts.length ? [...pts, ...seg.slice(1)] : [...seg];
      node = fwd ? e.b : e.a;
      if (node === start) break;
      const next: Edge[] = (at.get(node) ?? []).filter((q) => !used.has(q.id));
      e = (at.get(node) ?? []).length === 2 ? next[0] : undefined;
    }
    const closed = node === start && pts.length > 3;
    if (closed) {
      pts.pop();
      if (area2(pts) < 0) pts.reverse();
    }
    out.push({ id: profileId(ids), ents: ids, outline: { pts, closed }, kind: closed ? "loop" : "open" });
  };
  // Open runs start where a line ends alone or where three or more meet; what is left are rings.
  for (const [n, list] of at) if (list.length !== 2) for (const e of list) if (!used.has(e.id)) walk(n, e);
  for (const e of edges) if (!used.has(e.id)) walk(e.a, e);
  return out;
}

// ---------------------------------------------------------------- housekeeping

/** Drop constraints that point at something gone, and points nothing uses. */
export function prune(sk: Sketch): Sketch {
  const used = new Set<string>([ORIGIN]);
  for (const e of sk.ents) for (const p of entPoints(e)) used.add(p);
  const ents = new Set(sk.ents.map((e) => e.id));
  const ix = indexOf(sk);
  const cons = sk.cons.filter((c) => {
    if (!(c.p ?? []).every((p) => used.has(p)) || !(c.e ?? []).every((e) => ents.has(e))) return false;
    // A radius can only be set on round things, lengths compared like with like, and so on.
    if (c.kind === "rad") return ["circle", "arc"].includes(ix.ent.get(c.e![0])!.kind);
    return true;
  });
  const points = sk.points.filter((p) => used.has(p.id));
  return points.length === sk.points.length && cons.length === sk.cons.length ? sk : { ...sk, points, cons };
}

/** Remove curves, points and constraints by id. A point goes with every curve that uses it (a
 *  free curve goes on without it, while it has two points left). */
export function remove(sk: Sketch, ids: Set<string>): Sketch {
  const was: Sketch = { ...sk, cons: sk.cons.filter((c) => !ids.has(c.id)) };
  const ents = sk.ents.flatMap((e): SkEnt[] => {
    if (ids.has(e.id)) return [];
    if (e.kind === "spline") return spline(e, e.pts.filter((p) => !ids.has(p)));
    return entPoints(e).some((p) => ids.has(p)) ? [] : [e];
  });
  return keepEqual(was, prune({ ...was, ents }));
}

/** A free curve with these points instead: none when there are too few for one. */
function spline(e: SkSpline, pts: string[]): SkEnt[] {
  if (pts.length === e.pts.length) return [e];
  const { closed, ...open } = e;
  return pts.length < 2 ? [] : [{ ...open, pts, ...(closed && pts.length > 2 ? { closed } : {}) }];
}

/** What an "equal" constraint compares: two lengths, or the radii of two round things. */
type Size = { key: string; p?: [string, string]; e?: string };
function sizesOf(c: SkCon, ix: Index): Size[] {
  if (c.kind !== "eq") return [];
  const len = (a: string, b: string): Size => ({ key: [a, b].sort().join(" "), p: [a, b] });
  if (!c.e) return c.p?.length === 4 ? [len(c.p[0], c.p[1]), len(c.p[2], c.p[3])] : [];
  return c.e.flatMap((id): Size[] => {
    const e = ix.ent.get(id);
    return e?.kind === "line" ? [len(e.a, e.b)] : e?.kind === "circle" || e?.kind === "arc" ? [{ key: e.id, e: e.id }] : [];
  });
}

/** Things that were the same size because they were all compared with one that is gone (`was`
 *  had it, `now` doesn't) are compared with each other instead. */
export function keepEqual(was: Sketch, now: Sketch): Sketch {
  if (!was.cons.some((c) => c.kind === "eq")) return now;
  const groups = (sk: Sketch) => {
    const ix = indexOf(sk), g = new Groups(), all = new Map<string, Size>();
    for (const c of sk.cons) {
      const s = sizesOf(c, ix);
      if (s.length !== 2) continue;
      g.join(s[0].key, s[1].key);
      for (const v of s) all.set(v.key, v);
    }
    return { g, all };
  };
  const a = groups(was), b = groups(now);
  const ix = indexOf(now);
  const line = new Map<string, string>();
  for (const e of now.ents) if (e.kind === "line") line.set([e.a, e.b].sort().join(" "), e.id);
  const left = [...a.all].filter(([, v]) => (v.p ? v.p.every((p) => ix.pt.has(p)) : ix.ent.has(v.e!)));
  const first = new Map<string, Size>();
  const more: SkCon[] = [];
  // Whole lines first: the others are compared with one of those.
  for (const [key, v] of left.sort(([x], [y]) => Number(line.has(y)) - Number(line.has(x)))) {
    const f = first.get(a.g.of(key));
    if (!f) first.set(a.g.of(key), v);
    else if (b.g.join(f.key, key)) {
      const e = f.e && v.e ? [f.e, v.e] : [line.get(f.key), line.get(key)];
      more.push(e[0] && e[1] ? { id: skId("c"), kind: "eq", e: [e[0], e[1]] } : { id: skId("c"), kind: "eq", p: [...f.p!, ...v.p!] });
    }
  }
  return more.length ? { ...now, cons: [...now.cons, ...more] } : now;
}

/** Things sorted into groups by saying which two belong together. */
class Groups {
  private up = new Map<string, string>();
  of(k: string): string {
    for (let u = this.up.get(k); u !== undefined; u = this.up.get(k)) k = u;
    return k;
  }
  /** Were they apart until now? */
  join(a: string, b: string): boolean {
    a = this.of(a);
    b = this.of(b);
    if (a !== b) this.up.set(a, b);
    return a !== b;
  }
}

/** Make point `from` the same point as `into` (coincident). */
export function mergePoints(sk: Sketch, from: string, into: string): Sketch {
  if (from === into || from === ORIGIN) return from === ORIGIN && into !== ORIGIN ? mergePoints(sk, into, from) : sk;
  const r = (id: string) => (id === from ? into : id);
  const ents = sk.ents.map((e) => renamed(e, r)).flatMap((e): SkEnt[] => {
    if (e.kind === "line" && e.a === e.b) return [];
    // A free curve goes through a point once, not twice in a row.
    return e.kind === "spline" ? spline(e, e.pts.filter((id, i) => id !== (i || !e.closed ? e.pts[i - 1] : e.pts[e.pts.length - 1]))) : [e];
  });
  // A loose point sitting on another point adds nothing.
  const seen = new Set<string>();
  const ents2 = ents.filter((e) => {
    if (e.kind !== "point") return true;
    if (seen.has(e.p) || ents.some((o) => o.kind !== "point" && entPoints(o).includes(e.p))) return false;
    seen.add(e.p);
    return true;
  });
  // What was between the two points says nothing any more.
  const flat = (p: string[]) => (p.length === 2 && p[0] === p[1]) || (p.length === 3 && p[1] === p[2]) || (p.length === 4 && (p[0] === p[1] || p[2] === p[3]));
  const cons = sk.cons.map((c) => (c.p ? { ...c, p: c.p.map(r) } : c)).filter((c) => !c.p || !flat(c.p));
  return prune({ points: sk.points.filter((p) => p.id !== from), ents: ents2, cons });
}
