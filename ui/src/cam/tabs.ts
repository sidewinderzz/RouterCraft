// Holding tabs on the CAM page: which tabs a toolpath will leave on each of its shapes, and
// the nearest point of a shape's outline to a click. The rules are gantry-cam's (lib.rs
// `outlines`, geom.rs `even_points`), so what is drawn here is what gets cut.
import { kindOf, type CamJob, type CamOp, type CamShape, type P } from "./model";

export type OnOutline = { p: P; d: number; tan: P };

/** The nearest point of the shape's closed outlines to `at`, how far away it is, and which way
 *  the outline runs there. */
export function nearestOnShape(s: CamShape, at: P): OnOutline | null {
  let best: OnOutline | null = null;
  for (const q of s.polys) {
    const n = q.pts.length;
    if (!q.closed || n < 3) continue;
    for (let i = 0; i < n; i++) {
      const a = q.pts[i], b = q.pts[(i + 1) % n];
      const dx = b[0] - a[0], dy = b[1] - a[1];
      const l2 = dx * dx + dy * dy;
      if (l2 < 1e-18) continue;
      const t = Math.max(0, Math.min(1, ((at[0] - a[0]) * dx + (at[1] - a[1]) * dy) / l2));
      const p: P = [a[0] + dx * t, a[1] + dy * t];
      const d = Math.hypot(at[0] - p[0], at[1] - p[1]);
      if (!best || d < best.d) {
        const l = Math.sqrt(l2);
        best = { p, d, tan: [dx / l, dy / l] };
      }
    }
  }
  return best;
}

/** `n` tabs spread evenly round each closed outline of the shape, the first a quarter step in
 *  from the outline's start. */
export function autoTabs(s: CamShape, n: number): P[] {
  const out: P[] = [];
  if (n < 1) return out;
  for (const q of s.polys) {
    if (!q.closed || !q.pts.length) continue;
    const path = [...q.pts, q.pts[0]];
    let total = 0;
    for (let i = 1; i < path.length; i++) total += Math.hypot(path[i][0] - path[i - 1][0], path[i][1] - path[i - 1][1]);
    if (total < 1e-6) continue;
    for (let k = 0; k < n; k++) {
      const want = (total * (k + 0.25)) / n;
      let acc = 0;
      for (let i = 1; i < path.length; i++) {
        const a = path[i - 1], b = path[i];
        const l = Math.hypot(b[0] - a[0], b[1] - a[1]);
        if (acc + l >= want) {
          const t = l > 0 ? (want - acc) / l : 0;
          out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
          break;
        }
        acc += l;
      }
    }
  }
  return out;
}

/** Does this toolpath leave tabs at all? */
export const usesTabs = (op: CamOp) => (kindOf(op.type) === "contour" || kindOf(op.type) === "cutout") && Number(op.tab_height ?? 0) > 0 && op.ignore_tabs !== true;

/** shape id -> the tabs drawn on it. `auto`: the toolpath's automatic ones (no tab was placed
 *  on that shape by hand). */
export type ShownTabs = Map<string, { pts: P[]; auto: boolean }>;

/** The tabs a toolpath leaves on each of its shapes that has a closed outline. */
export function tabsOf(op: CamOp, job: CamJob): ShownTabs {
  const out: ShownTabs = new Map();
  if (!usesTabs(op)) return out;
  const n = Math.max(0, Math.round(Number(op.tab_count ?? 0)));
  for (const s of job.shapes) {
    if (!op.shapes.includes(s.id) || !s.polys.some((q) => q.closed && q.pts.length > 2)) continue;
    if (s.tabs?.length) out.set(s.id, { pts: s.tabs.map((t) => nearestOnShape(s, t)?.p ?? t), auto: false });
    else out.set(s.id, { pts: autoTabs(s, n), auto: true });
  }
  return out;
}

/** The tab layer the drawing shows for the open toolpath. */
export type TabLayer = {
  shown: ShownTabs;
  /** how long a tab is along the cut (mm) */
  length: number;
  /** Clicks place tabs: an outline gets one, a tab is slid by dragging and removed by a click. */
  edit: boolean;
  onChange: (shapeId: string, tabs: P[]) => void;
};
