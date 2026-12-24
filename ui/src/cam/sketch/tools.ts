// What the sketch tools make: lines, the rectangle / circle / arc / slot families, polygons,
// splines, fillets and trims, plus turning a selection into a constraint or a dimension.
// Every function takes a sketch and returns a new one; the page solves it afterwards.
import {
  arcAngles, entPoints, flatten, indexOf, keepEqual, measure, mergePoints, ORIGIN, prune, radiusOf, skId, solve, tryAdd,
  type ConKind, type Index, type P, type SkArc, type SkCon, type SkEnt, type Sketch, type SkLine,
} from "./core.ts";

/** Where a click landed: on an existing point, on a curve, at a line's middle, or in the open. */
export type Pick = { p: P; point?: string; on?: string; mid?: string; h?: boolean; v?: boolean; kind: "point" | "mid" | "on" | "grid" | "free" };
export const freePick = (p: P): Pick => ({ p, kind: "free" });

const sub = (a: P, b: P): P => [a[0] - b[0], a[1] - b[1]];
const add = (a: P, b: P): P => [a[0] + b[0], a[1] + b[1]];
const mul = (a: P, s: number): P => [a[0] * s, a[1] * s];
const dot = (a: P, b: P) => a[0] * b[0] + a[1] * b[1];
const cross = (a: P, b: P) => a[0] * b[1] - a[1] * b[0];
const hyp = (a: P) => Math.hypot(a[0], a[1]);
const unit = (a: P): P => { const l = hyp(a) || 1; return [a[0] / l, a[1] / l]; };
const perp = (a: P): P => [-a[1], a[0]];
const dist = (a: P, b: P) => hyp(sub(a, b));

type NoId<T> = T extends unknown ? Omit<T, "id"> : never;

/** Collects new geometry onto a copy of the sketch. */
class Build {
  sk: Sketch;
  made: string[] = [];
  constructor(sk: Sketch) {
    this.sk = { points: [...sk.points], ents: [...sk.ents], cons: [...sk.cons] };
  }
  /** A point for a click: the point clicked on, or a new one (held on the curve it snapped to). */
  pt(at: Pick | P): string {
    const pick: Pick = Array.isArray(at) ? freePick(at) : at;
    if (pick.point) return pick.point;
    const id = skId("p");
    this.sk.points.push({ id, x: pick.p[0], y: pick.p[1] });
    if (pick.mid) this.con("mid", { p: [id], e: [pick.mid] });
    else if (pick.on) this.con("on", { p: [id], e: [pick.on] });
    return id;
  }
  ent(e: NoId<SkEnt>): string {
    const id = skId("e");
    this.sk.ents.push({ ...e, id } as SkEnt);
    this.made.push(id);
    return id;
  }
  line(a: string, b: string, con = false) { return this.ent({ kind: "line", a, b, ...(con ? { con: true } : {}) }); }
  arc(c: string, a: string, b: string) { return this.ent({ kind: "arc", c, a, b }); }
  con(kind: ConKind, rest: Partial<SkCon>) {
    this.sk.cons.push({ id: skId("c"), kind, ...rest });
  }
  xy(id: string): P {
    const p = this.sk.points.find((q) => q.id === id)!;
    return [p.x, p.y];
  }
}

export type Made = { sketch: Sketch; made: string[]; last?: string };
const done = (b: Build, last?: string): Made => ({ sketch: b.sk, made: b.made, last });

// ---------------------------------------------------------------- lines and points

export function addLine(sk: Sketch, a: Pick, b: Pick): Made | null {
  if (dist(a.p, b.p) < 1e-6 || (a.point && a.point === b.point)) return null;
  const B = new Build(sk);
  const pa = B.pt(a), pb = B.pt(b);
  const id = B.line(pa, pb);
  if (b.h) B.con("h", { e: [id] });
  else if (b.v) B.con("v", { e: [id] });
  return done(B, pb);
}

export function addPoint(sk: Sketch, at: Pick): Made | null {
  if (at.point) return null;
  const B = new Build(sk);
  B.ent({ kind: "point", p: B.pt(at) });
  return done(B);
}

export function addSpline(sk: Sketch, picks: Pick[], closed: boolean): Made | null {
  if (picks.length < 2) return null;
  const B = new Build(sk);
  const pts = picks.map((p) => B.pt(p));
  B.ent({ kind: "spline", pts, ...(closed && pts.length > 2 ? { closed: true } : {}) });
  return done(B);
}

// ---------------------------------------------------------------- rectangles

export type RectKind = "rect2" | "rectc" | "rect3";

function quad(B: Build, ids: string[]): string[] {
  return ids.map((id, i) => B.line(id, ids[(i + 1) % 4]));
}

/** Corner to corner: sides stay level and upright. */
export function rect2(sk: Sketch, a: Pick, b: Pick): Made | null {
  if (Math.abs(a.p[0] - b.p[0]) < 1e-6 || Math.abs(a.p[1] - b.p[1]) < 1e-6) return null;
  const B = new Build(sk);
  const ids = [B.pt(a), B.pt([b.p[0], a.p[1]]), B.pt(b), B.pt([a.p[0], b.p[1]])];
  const l = quad(B, ids);
  B.con("h", { e: [l[0]] });
  B.con("v", { e: [l[1]] });
  B.con("h", { e: [l[2]] });
  B.con("v", { e: [l[3]] });
  return done(B);
}

/** Centre then a corner: a construction diagonal keeps the centre in the middle. */
export function rectC(sk: Sketch, c: Pick, corner: Pick): Made | null {
  const d = sub(corner.p, c.p);
  if (Math.abs(d[0]) < 1e-6 || Math.abs(d[1]) < 1e-6) return null;
  const B = new Build(sk);
  const ids = [B.pt([c.p[0] - d[0], c.p[1] - d[1]]), B.pt([c.p[0] + d[0], c.p[1] - d[1]]), B.pt(corner), B.pt([c.p[0] - d[0], c.p[1] + d[1]])];
  const l = quad(B, ids);
  B.con("h", { e: [l[0]] });
  B.con("v", { e: [l[1]] });
  B.con("h", { e: [l[2]] });
  B.con("v", { e: [l[3]] });
  const diag = B.line(ids[0], ids[2], true);
  let pc = c.point;
  if (!pc) {
    pc = B.pt(c.p);
    B.ent({ kind: "point", p: pc, con: true });
  }
  B.con("mid", { p: [pc], e: [diag] });
  return done(B);
}

/** Two clicks set one side (at any angle), the third sets how far the rectangle reaches. */
export function rect3(sk: Sketch, a: Pick, b: Pick, c: P): Made | null {
  const u = unit(sub(b.p, a.p));
  const w = cross(u, sub(c, a.p));
  if (dist(a.p, b.p) < 1e-6 || Math.abs(w) < 1e-6) return null;
  const n = mul(perp(u), w);
  const B = new Build(sk);
  const ids = [B.pt(a), B.pt(b), B.pt(add(b.p, n)), B.pt(add(a.p, n))];
  const l = quad(B, ids);
  B.con("perp", { e: [l[0], l[1]] });
  B.con("par", { e: [l[0], l[2]] });
  B.con("par", { e: [l[1], l[3]] });
  return done(B);
}

// ---------------------------------------------------------------- circles and arcs

export function circumcentre(a: P, b: P, c: P): P | null {
  const d = 2 * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
  if (Math.abs(d) < 1e-9) return null;
  const a2 = dot(a, a), b2 = dot(b, b), c2 = dot(c, c);
  return [(a2 * (b[1] - c[1]) + b2 * (c[1] - a[1]) + c2 * (a[1] - b[1])) / d, (a2 * (c[0] - b[0]) + b2 * (a[0] - c[0]) + c2 * (b[0] - a[0])) / d];
}

export function circle(sk: Sketch, c: Pick, edge: Pick): Made | null {
  const r = dist(c.p, edge.p);
  if (r < 1e-6) return null;
  const B = new Build(sk);
  const id = B.ent({ kind: "circle", c: B.pt(c), r });
  if (edge.point) B.con("on", { p: [edge.point], e: [id] });
  return done(B);
}

/** A circle through the clicked points (2 = across the diameter, 3 = on the rim). Points that
 *  were already there stay on the rim. */
export function circleThrough(sk: Sketch, picks: Pick[]): Made | null {
  const c = picks.length === 2 ? mul(add(picks[0].p, picks[1].p), 0.5) : circumcentre(picks[0].p, picks[1].p, picks[2].p);
  if (!c) return null;
  const r = dist(c, picks[0].p);
  if (r < 1e-6) return null;
  const B = new Build(sk);
  const id = B.ent({ kind: "circle", c: B.pt(c), r });
  for (const p of picks) if (p.point) B.con("on", { p: [p.point], e: [id] });
  return done(B);
}

/** Start, end, then a point the arc passes through. */
export function arc3(sk: Sketch, a: Pick, b: Pick, m: P): Made | null {
  const c = circumcentre(a.p, b.p, m);
  if (!c || dist(a.p, b.p) < 1e-6) return null;
  const ccw = cross(sub(m, a.p), sub(b.p, m)) > 0;
  const B = new Build(sk);
  const pa = B.pt(a), pb = B.pt(b);
  B.arc(B.pt(c), ccw ? pa : pb, ccw ? pb : pa);
  return done(B, pb);
}

/** Centre, start, then where it ends (the short way round). */
export function arcC(sk: Sketch, c: Pick, a: Pick, end: P): Made | null {
  const r = dist(c.p, a.p);
  if (r < 1e-6 || dist(end, c.p) < 1e-6) return null;
  const e = add(c.p, mul(unit(sub(end, c.p)), r));
  if (dist(e, a.p) < 1e-6) return null;
  const ccw = cross(sub(a.p, c.p), sub(e, c.p)) >= 0;
  const B = new Build(sk);
  const pc = B.pt(c), pa = B.pt(a), pe = B.pt(e);
  B.arc(pc, ccw ? pa : pe, ccw ? pe : pa);
  return done(B, pe);
}

/** The way a curve is heading as it leaves through one of its end points. */
export function leaving(sk: Sketch, pointId: string): { ent: string; dir: P } | null {
  const ix = indexOf(sk);
  const p = ix.pt.get(pointId);
  if (!p) return null;
  for (let i = sk.ents.length - 1; i >= 0; i--) {
    const e = sk.ents[i];
    if (e.kind === "line" && (e.a === pointId || e.b === pointId)) {
      const o = ix.pt.get(e.a === pointId ? e.b : e.a)!;
      return { ent: e.id, dir: unit([p.x - o.x, p.y - o.y]) };
    }
    if (e.kind === "arc" && (e.a === pointId || e.b === pointId)) {
      const c = ix.pt.get(e.c)!;
      const rad: P = [p.x - c.x, p.y - c.y];
      return { ent: e.id, dir: unit(e.b === pointId ? perp(rad) : mul(perp(rad), -1)) };
    }
  }
  return null;
}

/** An arc that carries on smoothly from the end of a line or arc. */
export function arcTangent(sk: Sketch, from: string, end: Pick): Made | null {
  const lv = leaving(sk, from);
  const ix = indexOf(sk);
  const p0 = ix.pt.get(from);
  if (!lv || !p0) return null;
  const s: P = [p0.x, p0.y];
  const d = sub(end.p, s);
  const n = perp(lv.dir);
  const nd = dot(n, d);
  if (Math.abs(nd) < 1e-6 || hyp(d) < 1e-6) return null;
  const c = add(s, mul(n, dot(d, d) / (2 * nd)));
  const ccw = nd > 0;
  const B = new Build(sk);
  const pe = B.pt(end);
  const id = B.arc(B.pt(c), ccw ? from : pe, ccw ? pe : from);
  B.con("tan", { e: [lv.ent, id] });
  return done(B, pe);
}

// ---------------------------------------------------------------- slots and polygons

export type SlotKind = "slot" | "sloto" | "slotc";

/** A slot from its two arc centres and its half width. Tangent all round, both ends the same size. */
export function slot(sk: Sketch, kind: SlotKind, p1: Pick, p2: Pick, edge: P): Made | null {
  let c1 = p1.p, c2 = p2.p;
  if (kind === "slotc") c1 = sub(mul(p1.p, 2), p2.p);
  const u = unit(sub(c2, c1));
  const r = Math.abs(cross(u, sub(edge, c1)));
  if (dist(c1, c2) < 1e-6 || r < 1e-6) return null;
  if (kind === "sloto") {
    if (dist(c1, c2) <= 2 * r + 1e-6) return null;
    c1 = add(c1, mul(u, r));
    c2 = sub(c2, mul(u, r));
  }
  const n = mul(perp(u), r);
  const B = new Build(sk);
  const k1 = kind === "slot" ? B.pt({ ...p1, on: undefined, mid: undefined }) : B.pt(c1);
  const k2 = kind === "sloto" ? B.pt(c2) : B.pt({ ...p2, on: undefined, mid: undefined });
  const a1 = B.pt(add(c1, n)), a2 = B.pt(sub(c1, n)), b1 = B.pt(add(c2, n)), b2 = B.pt(sub(c2, n));
  const lo = B.line(a2, b2);
  const arcB = B.arc(k2, b2, b1);
  const hi = B.line(b1, a1);
  const arcA = B.arc(k1, a1, a2);
  for (const [l, a] of [[lo, arcB], [hi, arcB], [hi, arcA], [lo, arcA]]) B.con("tan", { e: [l, a] });
  B.con("eq", { e: [arcA, arcB] });
  const mid = B.line(k1, k2, true);
  if (kind === "slotc") {
    let pc = p1.point;
    if (!pc) {
      pc = B.pt(p1.p);
      B.ent({ kind: "point", p: pc, con: true });
    }
    B.con("mid", { p: [pc], e: [mid] });
  }
  return done(B);
}

/** A regular polygon. `flat` = the click is the middle of a side (circumscribed), otherwise a corner. */
export function polygon(sk: Sketch, c: Pick, at: P, sides: number, flat: boolean): Made | null {
  const n = Math.max(3, Math.min(64, Math.round(sides)));
  const d = sub(at, c.p);
  if (hyp(d) < 1e-6) return null;
  const R = flat ? hyp(d) / Math.cos(Math.PI / n) : hyp(d);
  const a0 = Math.atan2(d[1], d[0]) + (flat ? Math.PI / n : 0);
  const B = new Build(sk);
  const pc = B.pt(c);
  const ring = B.ent({ kind: "circle", c: pc, r: R, con: true });
  const v = Array.from({ length: n }, (_, k) => B.pt([c.p[0] + R * Math.cos(a0 + (2 * Math.PI * k) / n), c.p[1] + R * Math.sin(a0 + (2 * Math.PI * k) / n)]));
  const l = v.map((id, k) => B.line(id, v[(k + 1) % n]));
  v.forEach((id) => B.con("on", { p: [id], e: [ring] }));
  for (let k = 1; k < n; k++) B.con("eq", { e: [l[0], l[k]] });
  return done(B);
}

// ---------------------------------------------------------------- fillet

/** Round the corner where two lines meet (guides that end there too don't count). The corner
 *  point stays as a guide if anything is measured to it: a dimension, or a side that is as long
 *  as another one. Those go on meaning the whole side, sharp corner to sharp corner. */
export function fillet(sk: Sketch, corner: string, r: number): { sketch: Sketch } | { error: string } {
  const ix = indexOf(sk);
  const here = sk.ents.filter((e): e is SkLine => e.kind === "line" && (e.a === corner || e.b === corner));
  const cut = here.filter((l) => !l.con);
  const lines = cut.length === 2 ? cut : here;
  if (lines.length !== 2) return { error: "Click a corner where exactly two lines meet." };
  if (!(r > 1e-6)) return { error: "Set a fillet radius first." };
  const P0 = ix.pt.get(corner)!;
  const p: P = [P0.x, P0.y];
  const far = lines.map((l) => { const o = ix.pt.get(l.a === corner ? l.b : l.a)!; return [o.x, o.y] as P; });
  const u1 = unit(sub(far[0], p)), u2 = unit(sub(far[1], p));
  const ang = Math.acos(Math.max(-1, Math.min(1, dot(u1, u2))));
  if (ang < 1e-3 || Math.PI - ang < 1e-3) return { error: "Those lines are in line with each other, so there is no corner to round." };
  const t = r / Math.tan(ang / 2);
  if (t > dist(far[0], p) - 1e-6 || t > dist(far[1], p) - 1e-6) return { error: "That radius is too big for this corner." };
  const whole = byEnds(sk, new Set(lines.map((l) => l.id)));
  const B = new Build({ ...sk, cons: whole });
  const t1 = B.pt(add(p, mul(u1, t))), t2 = B.pt(add(p, mul(u2, t)));
  const c = add(p, mul(unit(add(u1, u2)), r / Math.sin(ang / 2)));
  const pc = B.pt(c);
  B.sk.ents = B.sk.ents.map((e) => {
    if (e.id !== lines[0].id && e.id !== lines[1].id) return e;
    const to = e.id === lines[0].id ? t1 : t2;
    const l = e as SkLine;
    return l.a === corner ? { ...l, a: to } : { ...l, b: to };
  });
  const ccw = cross(sub(B.xy(t1), c), sub(B.xy(t2), c)) > 0;
  const arc = B.arc(pc, ccw ? t1 : t2, ccw ? t2 : t1);
  B.con("tan", { e: [lines[0].id, arc] });
  B.con("tan", { e: [lines[1].id, arc] });
  B.con("rad", { e: [arc], v: r, o: mul(unit(sub(c, p)), Math.max(r, 4)) });
  // Keep the sharp corner as a guide point when dimensions or other curves hang off it.
  const stillUsed = B.sk.ents.some((e) => entPoints(e).includes(corner)) || corner === ORIGIN;
  const wanted = whole.some((k) => k.p?.includes(corner));
  if (!stillUsed && wanted) B.ent({ kind: "point", p: corner, con: true });
  if (stillUsed || wanted) {
    B.con("on", { p: [corner], e: [lines[0].id] });
    B.con("on", { p: [corner], e: [lines[1].id] });
  }
  const s = solve(prune(B.sk));
  return s.ok ? { sketch: s.sketch } : { error: "The fillet doesn't fit with the constraints on this corner." };
}

/** The constraints, with "equal" and "midpoint" on these lines said by the points the lines run
 *  between now, so that a line made shorter doesn't take what is tied to it along. */
function byEnds(sk: Sketch, lines: Set<string>): SkCon[] {
  const ix = indexOf(sk);
  return sk.cons.map((k) => {
    if ((k.kind !== "eq" && k.kind !== "mid") || !k.e?.some((id) => lines.has(id))) return k;
    const { e, ...rest } = k;
    return { ...rest, p: [...(k.p ?? []), ...e!.flatMap((id) => entPoints(ix.ent.get(id)!))] };
  });
}

// ---------------------------------------------------------------- trim

type Geo = { ent: string; kind: "seg"; a: P; b: P } | { ent: string; kind: "round"; c: P; r: number; a0: number; a1: number };

function geos(e: SkEnt, ix: Index): Geo[] {
  if (e.kind === "line") { const [a, b] = flatten(e, ix); return [{ ent: e.id, kind: "seg", a, b }]; }
  if (e.kind === "circle") { const c = ix.pt.get(e.c)!; return [{ ent: e.id, kind: "round", c: [c.x, c.y], r: e.r, a0: 0, a1: 2 * Math.PI }]; }
  if (e.kind === "arc") { const c = ix.pt.get(e.c)!; const [a0, a1] = arcAngles(e, ix); return [{ ent: e.id, kind: "round", c: [c.x, c.y], r: radiusOf(e, ix), a0, a1 }]; }
  if (e.kind === "spline") { const pts = flatten(e, ix); return pts.slice(1).map((b, i) => ({ ent: e.id, kind: "seg" as const, a: pts[i], b })); }
  return [];
}
const EPS = 1e-7;
const onSeg = (g: Extract<Geo, { kind: "seg" }>, p: P) => { const d = sub(g.b, g.a); const t = dot(sub(p, g.a), d) / (dot(d, d) || 1); return t > -EPS && t < 1 + EPS; };
const sweepAt = (g: Extract<Geo, { kind: "round" }>, p: P) => { let a = Math.atan2(p[1] - g.c[1], p[0] - g.c[0]) - g.a0; while (a < -1e-9) a += 2 * Math.PI; while (a >= 2 * Math.PI - 1e-9) a -= 2 * Math.PI; return Math.max(a, 0); };
const onRound = (g: Extract<Geo, { kind: "round" }>, p: P) => g.a1 - g.a0 >= 2 * Math.PI - 1e-9 || sweepAt(g, p) <= g.a1 - g.a0 + 1e-9;

/** Where two curves cross (within both). */
function crossings(g: Geo, h: Geo): P[] {
  let out: P[] = [];
  if (g.kind === "seg" && h.kind === "seg") {
    const d1 = sub(g.b, g.a), d2 = sub(h.b, h.a), den = cross(d1, d2);
    if (Math.abs(den) < 1e-12) return [];
    out = [add(g.a, mul(d1, cross(sub(h.a, g.a), d2) / den))];
  } else if (g.kind === "seg" || h.kind === "seg") {
    const s = (g.kind === "seg" ? g : h) as Extract<Geo, { kind: "seg" }>, c = (g.kind === "seg" ? h : g) as Extract<Geo, { kind: "round" }>;
    const d = unit(sub(s.b, s.a)), f = sub(s.a, c.c);
    const b = dot(f, d), disc = b * b - (dot(f, f) - c.r * c.r);
    if (disc < -1e-12) return [];
    const q = Math.sqrt(Math.max(disc, 0));
    out = (q < 1e-9 ? [-b] : [-b - q, -b + q]).map((t) => add(s.a, mul(d, t)));
  } else {
    const d = dist(g.c, h.c);
    if (d < 1e-9 || d > g.r + h.r + 1e-9 || d < Math.abs(g.r - h.r) - 1e-9) return [];
    const a = (d * d + g.r * g.r - h.r * h.r) / (2 * d), hh = Math.sqrt(Math.max(g.r * g.r - a * a, 0));
    const u = unit(sub(h.c, g.c)), m = add(g.c, mul(u, a));
    out = hh < 1e-9 ? [m] : [add(m, mul(perp(u), hh)), sub(m, mul(perp(u), hh))];
  }
  const within = (k: Geo, p: P) => (k.kind === "seg" ? onSeg(k, p) : onRound(k, p));
  return out.filter((p) => within(g, p) && within(h, p));
}

/** Cut away the piece of a line, arc or circle that was clicked, back to the nearest crossings
 *  on each side. With no crossings the whole curve goes. New ends stay on what cut them, and
 *  nothing else moves. */
export function trim(sk: Sketch, entId: string, at: P): Sketch | null {
  const next = cutAway(sk, entId, at);
  if (!next) return null;
  // What stood on the middle of a line that lost its end stays on the line, without the middle.
  const stood = new Set(sk.cons.filter((k) => k.kind === "mid" && k.e?.includes(entId)).map((k) => k.id));
  const left = new Set(next.ents.flatMap(entPoints)).add(ORIGIN);
  const rest = next.ents.find((e) => e.id === entId);
  const cons = next.cons.map((k): SkCon => {
    const [foot, ...ends] = k.p ?? [];
    if (!stood.has(k.id) || !rest || ends.every((p) => left.has(p)) || entPoints(rest).includes(foot)) return k;
    return { id: k.id, kind: "on", p: [foot], e: [entId] };
  });
  return keepEqual(sk, prune({ ...next, cons }));
}

function cutAway(sk: Sketch, entId: string, at: P): Sketch | null {
  const ix = indexOf(sk);
  const e = ix.ent.get(entId);
  if (!e || e.kind === "point" || e.kind === "spline") return e ? { ...sk, ents: sk.ents.filter((x) => x.id !== entId) } : null;
  const g = geos(e, ix)[0];
  const cuts: { t: number; p: P; by: string }[] = [];
  const total = g.kind === "seg" ? 1 : g.a1 - g.a0;
  const param = (p: P) => (g.kind === "seg" ? dot(sub(p, g.a), sub(g.b, g.a)) / (dot(sub(g.b, g.a), sub(g.b, g.a)) || 1) : sweepAt(g, p));
  const tol = g.kind === "seg" ? 1e-6 / (dist(g.a, g.b) || 1) : 1e-6 / (g.r || 1);
  for (const o of sk.ents) {
    if (o.id === entId) continue;
    for (const h of geos(o, ix)) for (const p of crossings(g, h)) cuts.push({ t: param(p), p, by: o.id });
  }
  const full = e.kind === "circle";
  let t0 = param(at);
  // A click just past an arc's end, or just before its start, means that end.
  if (g.kind === "round" && !full && t0 > total) t0 = t0 - total < 2 * Math.PI - t0 ? total : 0;
  const inside = cuts.filter((c) => full || (c.t > tol && c.t < total - tol)).sort((a, b) => a.t - b.t);
  const B = new Build({ ...sk, ents: sk.ents.filter((x) => x.id !== entId), cons: e.kind === "line" ? byEnds(sk, new Set([e.id])) : sk.cons });
  /** The new end at a cut: the cutter's own point if it ends right there, else held on the cutter. */
  const endAt = (c: { p: P; by: string }): string => {
    const by = ix.ent.get(c.by)!;
    const hit = entPoints(by).filter((id) => !(by.kind !== "line" && by.kind !== "spline" && id === (by as SkArc).c)).find((id) => { const q = ix.pt.get(id)!; return Math.hypot(q.x - c.p[0], q.y - c.p[1]) < 1e-6; });
    return hit ?? B.pt({ p: c.p, on: c.by, kind: "on" });
  };
  if (full) {
    const distinct = inside.filter((c, i) => i === 0 || c.t - inside[i - 1].t > tol);
    if (distinct.length < 2) return B.sk;
    const after = distinct.find((c) => c.t > t0) ?? distinct[0];
    const before = [...distinct].reverse().find((c) => c.t < t0) ?? distinct[distinct.length - 1];
    B.sk.ents.push({ id: e.id, kind: "arc", c: e.c, a: endAt(after), b: endAt(before), ...(e.con ? { con: true } : {}) });
    return B.sk;
  }
  const L = [...inside].reverse().find((c) => c.t < t0), R = inside.find((c) => c.t > t0);
  if (!L && !R) return B.sk;
  const ends = [e.a, e.b];
  const piece = (id: string, a: string, b: string): SkEnt => (e.kind === "line" ? { ...e, id, a, b } : { ...(e as SkArc), id, a, b });
  if (L) B.sk.ents.push(piece(e.id, ends[0], endAt(L)));
  if (R) {
    const id = L ? skId("e") : e.id;
    B.sk.ents.push(piece(id, endAt(R), ends[1]));
    if (L) {
      // The second piece keeps the first one's direction rules; two arc pieces stay one size.
      for (const k of sk.cons) if (k.e?.includes(e.id) && ["h", "v", "par", "perp", "col"].includes(k.kind)) B.con(k.kind, { e: k.e.map((x) => (x === e.id ? id : x)) });
      if (e.kind === "arc") B.con("eq", { e: [e.id, id] });
      else if (!sk.cons.some((k) => k.e?.includes(e.id) && ["h", "v"].includes(k.kind))) B.con("col", { e: [e.id, id] });
    }
  }
  return B.sk;
}

// ---------------------------------------------------------------- constraints from a selection

export type Wish = ConKind | "coincident" | "concentric" | "fix";
export const WISH_LABEL: Record<string, string> = {
  coincident: "Coincident", h: "Horizontal", v: "Vertical", par: "Parallel", perp: "Perpendicular", tan: "Tangent", eq: "Equal",
  concentric: "Concentric", mid: "Midpoint", col: "Collinear", sym: "Symmetry", fix: "Fix / unfix", on: "On curve",
  dist: "Distance", dx: "Horizontal distance", dy: "Vertical distance", pld: "Distance to line", rad: "Radius", ang: "Angle",
};
export const WISH_NEEDS: Record<string, string> = {
  coincident: "two points, or a point and a curve", h: "a line, or two points", v: "a line, or two points", par: "two lines", perp: "two lines",
  tan: "a line and an arc or circle, or two arcs or circles", eq: "two lines, or two arcs or circles", concentric: "two arcs or circles",
  mid: "a point and a line", col: "two lines", sym: "two points and the line between them", fix: "points or curves",
};
const WHY = { over: "That would over-constrain the sketch (it fights a constraint or dimension already there).", redundant: "That is already true because of the other constraints.", nothing: "Those are already joined that way." };

/** Turn picked things ("p:id" points, "e:id" curves) into a constraint. Returns "more" while
 *  the picks aren't enough yet. */
export function constrain(sk: Sketch, wish: Wish, keys: string[]): { sketch: Sketch } | { error: string } | "more" {
  const ix = indexOf(sk);
  const pts = keys.filter((k) => k.startsWith("p:")).map((k) => k.slice(2));
  const ents = keys.filter((k) => k.startsWith("e:")).map((k) => ix.ent.get(k.slice(2))!).filter(Boolean);
  const lines = ents.filter((e) => e.kind === "line"), rounds = ents.filter((e) => e.kind === "circle" || e.kind === "arc");
  const one = (c: Omit<SkCon, "id">) => {
    const r = tryAdd(sk, { ...c, id: skId("c") });
    return r.ok ? { sketch: r.sketch } : { error: WHY[r.why] };
  };
  const many = (list: Omit<SkCon, "id">[]) => {
    let cur = sk, okAny = false, err = "";
    for (const c of list) {
      const r = tryAdd(cur, { ...c, id: skId("c") });
      if (r.ok) { cur = r.sketch; okAny = true; } else err = WHY[r.why];
    }
    return okAny ? { sketch: cur } : { error: err };
  };
  const settle = (next: Sketch) => { const s = solve(next); return s.ok ? { sketch: s.sketch } : { error: WHY.over }; };
  switch (wish) {
    case "coincident":
      if (pts.length >= 2) return settle(mergePoints(sk, pts[1], pts[0]));
      if (pts.length === 1 && ents.length === 1 && ents[0].kind !== "point") {
        if (entPoints(ents[0]).includes(pts[0]) && ents[0].kind !== "circle" && !(ents[0].kind === "arc" && ents[0].c === pts[0])) return { error: WHY.nothing };
        return one({ kind: "on", p: [pts[0]], e: [ents[0].id] });
      }
      return "more";
    case "h":
    case "v":
      if (lines.length) return many(lines.map((l) => ({ kind: wish, e: [l.id] })));
      if (pts.length >= 2) return one({ kind: wish, p: [pts[0], pts[1]] });
      return "more";
    case "par":
    case "perp":
    case "col":
      return lines.length >= 2 ? many(lines.slice(1).map((l) => ({ kind: wish, e: [lines[0].id, l.id] }))) : "more";
    case "eq":
      if (lines.length >= 2 && !rounds.length) return many(lines.slice(1).map((l) => ({ kind: "eq", e: [lines[0].id, l.id] })));
      if (rounds.length >= 2 && !lines.length) return many(rounds.slice(1).map((l) => ({ kind: "eq", e: [rounds[0].id, l.id] })));
      return lines.length && rounds.length ? { error: "Equal needs two lines, or two arcs or circles." } : "more";
    case "tan":
      if (lines.length === 1 && rounds.length === 1) return one({ kind: "tan", e: [lines[0].id, rounds[0].id] });
      if (rounds.length === 2) return one({ kind: "tan", e: [rounds[0].id, rounds[1].id] });
      return lines.length > 1 ? { error: "Tangent needs an arc or circle." } : "more";
    case "concentric":
      if (rounds.length < 2) return "more";
      return settle(mergePoints(sk, (rounds[1] as SkArc).c, (rounds[0] as SkArc).c));
    case "mid":
      return pts.length >= 1 && lines.length >= 1 ? one({ kind: "mid", p: [pts[0]], e: [lines[0].id] }) : "more";
    case "sym":
      return pts.length >= 2 && lines.length >= 1 ? one({ kind: "sym", p: [pts[0], pts[1]], e: [lines[0].id] }) : "more";
    case "fix": {
      const ids = new Set([...pts, ...ents.flatMap(entPoints)]);
      ids.delete(ORIGIN);
      if (!ids.size) return "more";
      const allFixed = [...ids].every((id) => ix.pt.get(id)?.fixed);
      return { sketch: { ...sk, points: sk.points.map((p) => (ids.has(p.id) ? { ...p, fixed: allFixed ? undefined : true } : p)) } };
    }
  }
  return { error: "Pick the things to constrain first." };
}

// ---------------------------------------------------------------- dimensions

/** The middle of what a dimension measures: its label is kept relative to this. */
export function dimAnchor(sk: Sketch, c: SkCon): P {
  const ix = indexOf(sk);
  const pt = (id: string): P => { const p = ix.pt.get(id); return p ? [p.x, p.y] : [0, 0]; };
  if (c.kind === "rad") {
    const e = ix.ent.get(c.e![0]);
    return e && (e.kind === "circle" || e.kind === "arc") ? pt(e.c) : [0, 0];
  }
  if (c.kind === "ang") return lineCross(sk, c.e![0], c.e![1]) ?? [0, 0];
  if (c.kind === "pld") {
    const l = ix.ent.get(c.e![0]) as SkLine;
    const a = pt(l.a), b = pt(l.b), p = pt(c.p![0]);
    const u = unit(sub(b, a));
    const foot = add(a, mul(u, dot(sub(p, a), u)));
    return mul(add(p, foot), 0.5);
  }
  return mul(add(pt(c.p![0]), pt(c.p![1])), 0.5);
}

function lineCross(sk: Sketch, e1: string, e2: string): P | null {
  const ix = indexOf(sk);
  const l1 = ix.ent.get(e1), l2 = ix.ent.get(e2);
  if (l1?.kind !== "line" || l2?.kind !== "line") return null;
  const [a, b] = flatten(l1, ix), [c, d] = flatten(l2, ix);
  const d1 = sub(b, a), d2 = sub(d, c), den = cross(d1, d2);
  if (Math.abs(den) < 1e-9 * hyp(d1) * hyp(d2)) return null;
  return add(a, mul(d1, cross(sub(c, a), d2) / den));
}

/** The dimension Fusion would make for these picks with the label dropped at `at`: a line or two
 *  points give a length (level or upright when the label sits straight above / beside them),
 *  a circle a diameter, an arc a radius, two lines an angle or their spacing, a point and a
 *  line the distance between them. */
export function dimFor(sk: Sketch, keys: string[], at: P): SkCon | null {
  const ix = indexOf(sk);
  let pts = keys.filter((k) => k.startsWith("p:")).map((k) => k.slice(2));
  const ents = keys.filter((k) => k.startsWith("e:")).map((k) => ix.ent.get(k.slice(2))!).filter(Boolean);
  const lines = ents.filter((e): e is SkLine => e.kind === "line");
  const round = ents.find((e) => e.kind === "circle" || e.kind === "arc");
  let c: SkCon | null = null;
  const id = skId("c");
  if (round && !pts.length && !lines.length) c = { id, kind: "rad", e: [round.id], dia: round.kind === "circle" };
  else if (lines.length === 2 && !pts.length) {
    const x = lineCross(sk, lines[0].id, lines[1].id);
    if (!x) c = { id, kind: "pld", p: [lines[1].a], e: [lines[0].id] };
    else {
      // The corner the label was dropped in decides which of the four angles is meant.
      const w = sub(at, x);
      const dir = (l: SkLine, rev: boolean) => { const [a, b] = flatten(l, ix); return rev ? sub(a, b) : sub(b, a); };
      for (const [i, j] of [[0, 1], [1, 0]]) for (const r1 of [false, true]) for (const r2 of [false, true]) {
        const u = dir(lines[i], r1), v = dir(lines[j], r2);
        if (!c && cross(u, v) > 0 && cross(u, w) >= 0 && cross(w, v) >= 0) c = { id, kind: "ang", e: [lines[i].id, lines[j].id], r: [r1, r2] };
      }
    }
  } else if (lines.length === 1 && pts.length === 1 && lines[0].a !== pts[0] && lines[0].b !== pts[0]) c = { id, kind: "pld", p: [pts[0]], e: [lines[0].id] };
  else {
    if (lines.length === 1 && !pts.length) pts = [lines[0].a, lines[0].b];
    if (pts.length === 2 && pts[0] !== pts[1]) {
      const a = ix.pt.get(pts[0])!, b = ix.pt.get(pts[1])!;
      const inX = at[0] > Math.min(a.x, b.x) && at[0] < Math.max(a.x, b.x), inY = at[1] > Math.min(a.y, b.y) && at[1] < Math.max(a.y, b.y);
      const kind: ConKind = inX && !inY && Math.abs(a.x - b.x) > 1e-6 ? "dx" : inY && !inX && Math.abs(a.y - b.y) > 1e-6 ? "dy" : "dist";
      c = { id, kind, p: pts };
    }
  }
  if (!c) return null;
  c.v = measure(sk, c);
  c.o = sub(at, dimAnchor(sk, c));
  return c;
}

/** Add a dimension, or change one's value. Fails when it would over-constrain the sketch. */
export function setDim(sk: Sketch, c: SkCon): { sketch: Sketch } | { error: string } {
  if (!(c.v !== undefined && isFinite(c.v)) || (c.kind !== "ang" && c.v < 0) || (c.kind === "rad" && c.v < 1e-6)) return { error: "Type a size above zero." };
  if (c.kind === "ang" && !(c.v > 0 && c.v < 180)) return { error: "Type an angle between 0 and 180." };
  const has = sk.cons.some((k) => k.id === c.id);
  if (has) {
    const s = solve({ ...sk, cons: sk.cons.map((k) => (k.id === c.id ? c : k)) });
    return s.ok ? { sketch: s.sketch } : { error: "The sketch can't take that size with its other constraints." };
  }
  const r = tryAdd(sk, c);
  if (r.ok) return { sketch: r.sketch };
  return { error: r.why === "redundant" ? "That size is already set by the other constraints and dimensions, so a dimension here would over-constrain the sketch." : WHY[r.why] };
}

export function toggleConstruction(sk: Sketch, ids: Set<string>): Sketch {
  const picked = sk.ents.filter((e) => ids.has(e.id));
  const all = picked.every((e) => e.con);
  return { ...sk, ents: sk.ents.map((e) => (ids.has(e.id) ? { ...e, con: all ? undefined : true } : e)) };
}
