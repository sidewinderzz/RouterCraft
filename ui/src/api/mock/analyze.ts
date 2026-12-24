// MOCK ONLY. A small G-code interpreter so the in-browser mock can return an `Analysis`
// like gantry-tools does. The real app never runs this: Rust parses jobs.
import type { Analysis, Vec3 } from "../types";

export type MockAnalysis = Analysis & { segFeed: number[]; text: string };

function stripComments(line: string): string {
  let out = "";
  let depth = 0;
  for (const ch of line) {
    if (ch === ";" && depth === 0) break;
    if (ch === "(") depth++;
    else if (ch === ")") depth = Math.max(0, depth - 1);
    else if (depth === 0) out += ch;
  }
  return out.trim();
}

const WORD = /([A-Z])\s*([-+]?(?:\d+\.?\d*|\.\d+))/g;

export function analyzeMock(name: string, text: string, rapid = 5000): MockAnalysis {
  const src = text.split(/\r?\n/);
  const segs: number[] = [];
  const kinds: number[] = [];
  const lineOf: number[] = [];
  const segFeed: number[] = [];
  const warnings = new Set<string>();
  const tools = new Set<number>();
  const min: Vec3 = [Infinity, Infinity, Infinity];
  const max: Vec3 = [-Infinity, -Infinity, -Infinity];
  let x = 0, y = 0, z = 0, motion = 0, abs = true, scale = 1, feed = 0, ms = 0;
  let fMin = Infinity, fMax = 0, inch = false;

  const push = (x1: number, y1: number, z1: number, kind: number, line: number) => {
    segs.push(x, y, z, x1, y1, z1);
    kinds.push(kind);
    lineOf.push(line);
    const d = Math.hypot(x1 - x, y1 - y, z1 - z);
    const f = kind === 0 ? rapid : feed || 1000;
    segFeed.push(f);
    ms += (d / f) * 60000;
    if (kind !== 0) {
      for (const p of [[x, y, z], [x1, y1, z1]]) {
        for (let i = 0; i < 3; i++) {
          min[i] = Math.min(min[i], p[i]);
          max[i] = Math.max(max[i], p[i]);
        }
      }
    }
    x = x1; y = y1; z = z1;
  };

  for (let li = 0; li < src.length; li++) {
    const code = stripComments(src[li]).toUpperCase();
    if (!code || code.startsWith("%") || code.startsWith("$")) continue;
    const w: Record<string, number> = {};
    const gs: number[] = [];
    const mcodes: number[] = [];
    WORD.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = WORD.exec(code))) {
      const v = parseFloat(m[2]);
      if (m[1] === "G") gs.push(v);
      else if (m[1] === "M") mcodes.push(v);
      else w[m[1]] = v;
    }
    let skip = false;
    for (const g of gs) {
      if (g >= 0 && g <= 3 && Number.isInteger(g)) motion = g;
      else if (g === 20) { scale = 25.4; inch = true; }
      else if (g === 21) scale = 1;
      else if (g === 90) abs = true;
      else if (g === 91) abs = false;
      else if (g === 53 || g === 28 || g === 30) { warnings.add("Machine-coordinate moves (G53/G28/G30) are not drawn."); skip = true; }
      else if (g === 10 || g === 92 || g === 4 || (g >= 38 && g < 39)) skip = true;
    }
    if (w.T !== undefined) tools.add(w.T);
    if (mcodes.includes(6) && w.T === undefined) warnings.add("M6 without a T number.");
    if (w.F !== undefined) {
      feed = w.F * scale;
      if (feed > 0) { fMin = Math.min(fMin, feed); fMax = Math.max(fMax, feed); }
    }
    const has = w.X !== undefined || w.Y !== undefined || w.Z !== undefined;
    if (!has || skip) continue;
    const t = (k: string, cur: number) => (w[k] === undefined ? cur : abs ? w[k] * scale : cur + w[k] * scale);
    const tx = t("X", x), ty = t("Y", y), tz = t("Z", z);
    if (motion === 0 || motion === 1) push(tx, ty, tz, motion, li + 1);
    else {
      const cw = motion === 2;
      let cx: number, cy: number;
      if (w.R !== undefined) {
        const r = w.R * scale, dx = tx - x, dy = ty - y, d = Math.hypot(dx, dy);
        if (d === 0) continue;
        let h = -Math.sqrt(Math.max(0, 4 * r * r - d * d)) / d;
        if (!cw) h = -h;
        if (r < 0) h = -h;
        cx = x + 0.5 * (dx - dy * h);
        cy = y + 0.5 * (dy + dx * h);
      } else {
        cx = x + (w.I ?? 0) * scale;
        cy = y + (w.J ?? 0) * scale;
      }
      const r = Math.hypot(x - cx, y - cy);
      const a0 = Math.atan2(y - cy, x - cx);
      let sweep = Math.atan2(ty - cy, tx - cx) - a0;
      if (cw && sweep >= -1e-9) sweep -= Math.PI * 2;
      if (!cw && sweep <= 1e-9) sweep += Math.PI * 2;
      if (Math.abs(x - tx) < 1e-6 && Math.abs(y - ty) < 1e-6) sweep = cw ? -Math.PI * 2 : Math.PI * 2;
      const steps = Math.max(4, Math.min(360, Math.ceil((Math.abs(sweep) * r) / 0.5)));
      const z0 = z;
      for (let s = 1; s <= steps; s++) {
        const a = a0 + (sweep * s) / steps;
        push(s === steps ? tx : cx + r * Math.cos(a), s === steps ? ty : cy + r * Math.sin(a), z0 + ((tz - z0) * s) / steps, 2, li + 1);
      }
    }
  }
  return {
    name,
    lines: src.length,
    bounds: Number.isFinite(min[0]) ? { min, max } : null,
    units: inch ? "in" : "mm",
    est_ms: Math.round(ms),
    feeds: fMax > 0 ? [Math.round(fMin), Math.round(fMax)] : [0, 0],
    tools: [...tools].sort((a, b) => a - b),
    warnings: [...warnings],
    segs,
    kinds,
    line_of_seg: lineOf,
    segFeed,
    text,
  };
}
