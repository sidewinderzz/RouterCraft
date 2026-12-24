// Feeds and depths a toolpath actually cuts with.
//
// A toolpath made in RouterCraft takes its feed, plunge and RPM from the tool library entry for its
// bit and the job's material (`speeds_lib`), the way Carbide Create and VCarve do: change the
// bit's feeds in the library, or the job's material, and every toolpath follows. Switching
// Override on keeps the toolpath's own numbers instead. Toolpaths from .c2d files and jobs
// saved before this have no `speeds_lib` and keep their own numbers.
//
// A "through" toolpath (`through`) cuts the stock thickness plus a small overcut into the
// spoilboard, and follows the stock if its thickness changes.
import type { LibTool } from "../components/JobExtras";
import type { C2dTool, CamJob, CamOp } from "./model";
import { kindOf } from "./names.ts";

export const MATERIALS = ["Softwood", "Hardwood", "Plywood", "MDF", "Plastic", "Aluminum"] as const;
/** How far a through cut goes below the stock (mm): 0.01 in. */
export const OVERCUT_MM = 0.254;

/** Per-material feeds kept on a library bit, keyed by material name. Missing = the bit's own. */
export type MatFeeds = { feed_mm_min?: number; plunge_mm_min?: number; rpm?: number; doc_mm?: number };
export type LibFeeds = { feed_mm_min: number; plunge_mm_min: number; rpm: number; doc_mm: number; fromMaterial: boolean };

/** The library's bit for a toolpath's, if it is in there. The number alone doesn't say: bits
 *  people add themselves often have none, and another shop's T201 can be a different bit. So the
 *  kind, size and angle must agree too, and the name where there is no number. Same rule as the
 *  backend's `library_bit` (gantry-core jobtools.rs), which picks the bit the G-code is cut with. */
export function libBit(op: { tool?: Partial<C2dTool> }, bits: LibTool[]): LibTool | undefined {
  const t = op.tool;
  if (!t) return undefined;
  const n = t.number ?? 0;
  return bits.find((b) => {
    const kind = b.kind === "v" ? 2 : b.kind === "ball" ? 1 : 0;
    // Carbide Create keeps half of a V-bit's angle; the library has all of it.
    const angle = kind !== 2 || !((t.angle ?? 0) > 0) || typeof b.angle_deg !== "number" || Math.abs(t.angle! * 2 - b.angle_deg) < 0.5;
    return (b.number ?? 0) === n && Math.abs(b.diameter_mm - (t.diameter ?? 0)) < 0.01 && (t.type ?? kind) === kind && angle && (n !== 0 || !t.name || b.name === t.name);
  });
}

/** Is `b` the bit that is in the collet already? Same rule as gantry-cam's `Tool::same_bit`. */
export function sameBit(a: Partial<C2dTool>, b: Partial<C2dTool>): boolean {
  const n = a.number ?? 0, kind = a.type ?? 0;
  return n === (b.number ?? 0) && kind === (b.type ?? 0) && Math.abs((a.diameter ?? 0) - (b.diameter ?? 0)) < 0.005
    && (kind !== 2 || Math.abs((a.angle ?? 0) - (b.angle ?? 0)) < 0.05)
    && (n !== 0 || (a.name ?? "") === (b.name ?? "") || !a.name || !b.name);
}

/** The bits a toolpath cuts with, in order: a V-carve can clear its flat areas with another one first. */
export function bitsOf(op: CamOp): Partial<C2dTool>[] {
  const own = op.tool ?? {};
  const clear = isV(op) && op.pocket_enabled === true && (op.end_depth ?? 0) > 0.001 ? (op.tool_pocket as C2dTool | undefined) : undefined;
  if (!clear) return [own];
  return op.pocket_first === false ? [own, clear] : [clear, own];
}

/** A bit's feeds for a material: the material's own numbers where set, else the bit's. */
export function feedsFor(b: LibTool, material: string): LibFeeds {
  const m = (b.feeds as Record<string, MatFeeds> | undefined)?.[material];
  const has = !!m && Object.values(m).some((v) => typeof v === "number");
  return {
    feed_mm_min: m?.feed_mm_min ?? b.feed_mm_min,
    plunge_mm_min: m?.plunge_mm_min ?? b.plunge_mm_min,
    rpm: m?.rpm ?? b.rpm,
    doc_mm: m?.doc_mm ?? b.doc_mm,
    fromMaterial: has,
  };
}

/** The depth per pass a toolpath (as `resolveOp` returns it) cuts with. With none set gantry-cam
 *  takes a cautious one and says so (its `default_step`); 0 = in one go. */
export function stepOf(op: CamOp): number {
  const set = Number(op.stepdown ?? op.depth_per_pass ?? 0);
  if (set > 0.01 || isV(op) || kindOf(op.type) === "drill") return set;
  return Math.min(2, Math.max(0.05, (op.tool?.diameter ?? 0) * 0.25));
}

/** Does this toolpath follow the library (no Override)? */
export const followsLib = (op: CamOp, bits: LibTool[]) => op.speeds_lib === true && !!libBit(op, bits);

/** Toolpath rules from Settings that apply to every job. */
export type CamRules = {
  /** The finish pass along a wall goes round once at full depth, after roughing is all the way
   *  down (Settings > Toolpaths). Off = once at every depth step. */
  finishOnce: boolean;
};
export const DEFAULT_RULES: CamRules = { finishOnce: true };

const isV = (op: CamOp) => /v_?carve/.test(op.type);
/** Carbide Create's cutouts have a name of their own for the depth per pass. */
const setStep = (o: CamOp, mm: number): CamOp => ({ ...o, stepdown: mm, ...(o.depth_per_pass !== undefined ? { depth_per_pass: mm } : {}) });

/** The toolpath as it will be cut: library feeds filled in, through depths set from the stock. */
export function resolveOp(op: CamOp, job: CamJob, bits: LibTool[], rules: CamRules = DEFAULT_RULES): CamOp {
  let o = op;
  // The bit's cutting length: a finish pass deeper than this is split into steps.
  const flute = libBit(op, bits)?.flute_mm;
  if (typeof flute === "number" && flute > 0.1 && op.tool && op.tool.flute_mm === undefined) o = { ...o, tool: { ...op.tool, flute_mm: flute } };
  if (!rules.finishOnce && op.finish_each_level === undefined) o = { ...o, finish_each_level: true };
  if (followsLib(op, bits)) {
    const f = feedsFor(libBit(op, bits)!, job.material);
    o = { ...o, speeds: { feedrate: f.feed_mm_min, plungerate: f.plunge_mm_min, rpm: f.rpm } };
    // Depth per pass comes from the bit too (V-carves included), unless set on the toolpath.
    if (op.stepdown_lib !== false) {
      let doc = f.doc_mm;
      // A V-bit with no depth per pass set takes the one the other V-bits use (0.1 in on the
      // stock #301), so a new bit doesn't cut a deep V in one go.
      if (!(doc > 0.05) && isV(op)) doc = bits.find((b) => b.kind === "v" && b.doc_mm > 0.05)?.doc_mm ?? 2.54;
      o = setStep(o, doc);
    }
    // The bit that clears a V-carve's flat areas has feeds for the material as well.
    const clear = op.pocket_enabled === true ? libBit({ tool: op.tool_pocket as C2dTool | undefined }, bits) : undefined;
    if (clear) {
      const c = feedsFor(clear, job.material);
      o = { ...o, speeds_pocket: { feedrate: c.feed_mm_min, plungerate: c.plunge_mm_min, rpm: c.rpm } };
      if (op.stepdown_pocket_lib === true) o = { ...o, stepdown_pocket: c.doc_mm };
    }
  }
  const ramp = canRamp(op) ? rampFor(op, bits) : undefined;
  if (ramp !== undefined) o = { ...o, enable_ramping: ramp > 0.5, ramp_angle: ramp > 0.5 ? ramp : 0 };
  if (op.through === true) {
    const d = job.stock.thickness + OVERCUT_MM;
    o = { ...o, end_depth: d, cut_depth: d };
  }
  return o;
}

/** The ramp-in angle a toolpath cuts with: its own when "ramp_lib" is false, else its library
 *  bit's. Undefined = neither says, so the toolpath keeps what it had (a .c2d's own ramping). */
export function rampFor(op: CamOp, bits: LibTool[]): number | undefined {
  if (op.ramp_lib === false) return typeof op.ramp_deg === "number" ? op.ramp_deg : 0;
  const b = libBit(op, bits);
  return b && b.kind !== "v" && typeof b.ramp_deg === "number" ? b.ramp_deg : undefined;
}

/** Toolpaths that can ramp in (along a closed loop). */
export const canRamp = (op: CamOp) => ["contour", "pocket", "cutout"].includes(kindOf(op.type));

export const resolveJob = (job: CamJob, bits: LibTool[], rules: CamRules = DEFAULT_RULES): CamJob => ({ ...job, ops: job.ops.map((o) => resolveOp(o, job, bits, rules)) });

/** Is this op a cut that frees the part (outside contour or cutout, full depth)? */
export function freesPart(op: CamOp, thickness: number): boolean {
  const k = kindOf(op.type);
  if (k !== "contour" && k !== "cutout") return false;
  if (k === "contour" && (op.ofset_dir ?? 0) !== -1) return false;
  const d = op.through === true ? thickness : (op.end_depth ?? (op.cut_depth as number) ?? 0);
  return d >= thickness - 0.01;
}

/** Bit changes in cutting order (enabled toolpaths). */
export function bitChanges(ops: CamOp[]): number {
  const all = ops.filter((o) => o.enabled).flatMap(bitsOf);
  return all.filter((t, i) => i > 0 && !sameBit(all[i - 1], t)).length;
}

/** An order that cuts parts free last and changes bits as few times as it can: surfacing, then
 *  the work that doesn't free the part, grouped by bit (bits in first-use order), then the cuts
 *  that free it. A cut that starts below the top stays after the ones above it that made room
 *  for it. Disabled toolpaths keep their place at the end. */
export function goodOrder(ops: CamOp[], thickness: number): CamOp[] {
  const start = (o: CamOp) => o.start_depth ?? 0;
  const first = (o: CamOp) => bitsOf(o)[0];
  const last = (o: CamOp) => bitsOf(o).slice(-1)[0];
  /** `list` with as few changes as go with that rule, starting from bit `bit` and leaving bit `late` for the end. */
  const group = (list: CamOp[], bit?: Partial<C2dTool>, late?: Partial<C2dTool>) => {
    const left = [...list], out: CamOp[] = [];
    while (left.length) {
      const ready = left.filter((o, i) => !left.slice(0, i).some((b) => start(b) < start(o) - 0.001));
      const next = ready.find((o) => bit && sameBit(first(o), bit)) ?? ready.find((o) => !late || !sameBit(first(o), late)) ?? ready[0];
      left.splice(left.indexOf(next), 1);
      out.push(next);
      bit = last(next);
    }
    return out;
  };
  const on = ops.filter((o) => o.enabled);
  const surface = on.filter((o) => kindOf(o.type) === "surface");
  const rest = on.filter((o) => !surface.includes(o));
  const free = rest.filter((o) => freesPart(o, thickness));
  // The work on the bit that frees the part goes last, so there is no change between them.
  const inner = group(rest.filter((o) => !free.includes(o)), surface.length ? last(surface[surface.length - 1]) : undefined, free.length ? first(free[0]) : undefined);
  return [...surface, ...inner, ...group(free, inner.length ? last(inner[inner.length - 1]) : undefined), ...ops.filter((o) => !o.enabled)];
}

/** Does a cut that frees the part come before other enabled work? */
export function freesTooEarly(ops: CamOp[], thickness: number): boolean {
  const on = ops.filter((o) => o.enabled);
  const first = on.findIndex((o) => freesPart(o, thickness));
  return first >= 0 && on.slice(first).some((o) => !freesPart(o, thickness));
}
