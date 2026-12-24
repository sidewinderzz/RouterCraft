// CAM page data: the job (mirrors crates/gantry-cam/src/job.rs), the page's open/close store,
// file helpers, and undo history. The toolpath maths is in Rust; this is only the editor.
import { useCallback, useRef, useState, useSyncExternalStore } from "react";
import { call } from "../api/backend";
import type { Analysis } from "../api/types";
import type { LibTool } from "../components/JobExtras";
import { extOf, stemOf } from "./names.ts";
import type { SaveReply } from "./saver.ts";

export type P = [number, number];
export type CamPoly = { pts: P[]; closed: boolean };
export type CamShape = { id: string; name: string; layer: string; polys: CamPoly[]; tabs: P[]; [k: string]: unknown };
export type C2dTool = { number: number; name: string; diameter: number; type: number; angle: number; /** cutting length (mm), filled in from the library when the job is cut */ flute_mm?: number };
export type CamOp = {
  id: string;
  type: string;
  name: string;
  enabled: boolean;
  shapes: string[];
  tool: C2dTool;
  speeds: { feedrate: number; plungerate: number; rpm: number };
  start_depth?: number;
  end_depth?: number;
  stepdown?: number;
  stepover?: number;
  stock_to_leave?: number;
  ofset_dir?: number;
  finish_allowance?: number;
  tab_count?: number;
  tab_height?: number;
  tab_width?: number;
  climb?: boolean;
  [k: string]: unknown;
};
export type CamJob = {
  name: string;
  source: string;
  /** x, y, z: where the stock's lower-left corner and top are in work coordinates, when the
   *  board was measured where it lies instead of zeroed on its corner. Missing = X0 Y0 Z0. */
  stock: { width: number; height: number; thickness: number; x?: number; y?: number; z?: number };
  material: string;
  retract: number;
  shapes: CamShape[];
  ops: CamOp[];
  notes: string[];
  [k: string]: unknown;
};
/** One toolpath's outcome. The list has one for each of the job's toolpaths, in the same order. */
export type ToolpathReport = { name: string; kind: string; tool: string; status: "made" | "off" | "skipped" | "failed"; note: string };
/** Couldn't it be made? (One the user turned off is no failure.) */
export const failedPath = (t: ToolpathReport) => t.status !== "made" && t.status !== "off";
/** `notes`: what to read before cutting, the toolpaths that couldn't be made first. */
export type GenResult = { gcode: string; toolpaths: ToolpathReport[]; notes: string[]; analysis?: Analysis };
export type SavedJob = { file: string; name: string; modified: number; shapes: number; ops: number; stock: CamJob["stock"] | null };

export const LOW_RETRACT_MM = 3;
export const KIND_LABEL: Record<string, string> = { contour: "Contour", pocket: "Pocket", drill: "Drill", vcarve: "V-carve", cutout: "Cutout", advanced_vcarve: "Adv. V-carve", surface: "Surface" };
export { extOf, fileStem, kindOf, stemOf } from "./names.ts";
/** Files that open on the CAM page. (A .c2d opens as G-code on the Machine page when it is dropped there.) */
export const CAM_EXT = ["dxf", "svg", "step", "stp", "gcam"];

export const blankJob = (): CamJob => ({
  name: "New job",
  source: "gantry",
  stock: { width: 304.8, height: 304.8, thickness: 19.05 },
  material: "",
  retract: 6.35,
  shapes: [],
  ops: [],
  notes: [],
});

/** The job with its stock back on X0 Y0 Z0: what the CAM page draws, wherever the board was measured. */
export const atZero = (job: CamJob): CamJob => (job.stock.x || job.stock.y || job.stock.z ? { ...job, stock: { ...job.stock, x: 0, y: 0, z: 0 } } : job);

// ---------------------------------------------------------------- page open/close from anywhere

/** A STEP file on this computer, or one picked in the browser. */
export type StepSource = { path?: string; file?: File };
/** What was opened: a drawing can also go into the open job, a saved job (.gcam) is one itself. */
export type Opened = { job: CamJob; whole: boolean; step?: StepSource };
type PageState = { open: boolean; pending?: Opened; seq: number };
let page: PageState = { open: false, seq: 0 };
const subs = new Set<() => void>();
const setPage = (s: PageState) => {
  page = s;
  subs.forEach((f) => f());
};
/** Show the CAM page; with a job or a drawing, that is opened on it. */
export const openCam = (what?: Opened) => setPage({ open: true, pending: what, seq: page.seq + 1 });
export const closeCam = () => setPage({ ...page, open: false, pending: undefined });
export const useCamPage = () => useSyncExternalStore((f) => (subs.add(f), () => subs.delete(f)), () => page);

// ---------------------------------------------------------------- backend calls

const b64 = async (f: File) => {
  const bytes = new Uint8Array(await f.arrayBuffer());
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin);
};
/** `up`: for a STEP part, the side that faces the spindle ("+z", "-y", …). Left out, RouterCraft picks. */
export const camOpenPath = (path: string, up?: string) => call<CamJob>("cam_open", { path, up });
export const camOpenFile = async (f: File, up?: string) => call<CamJob>("cam_open_bytes", { name: f.name, b64: await b64(f), up });
/** A drawing or a saved job, read and ready for the CAM page. */
export async function camRead(from: string | File): Promise<Opened> {
  const job = typeof from === "string" ? await camOpenPath(from) : await camOpenFile(from);
  const ext = extOf(typeof from === "string" ? from : from.name);
  if (ext === "gcam") return { job, whole: true };
  const step = /^(step|stp)$/.test(ext) ? (typeof from === "string" ? { path: from } : { file: from }) : undefined;
  return { job: { ...job, name: stemOf(job.name) }, whole: false, step };
}
export const camJobsList = () => call<SavedJob[]>("cam_jobs_list");
/** `stamp`: which version of the file this is (saver.ts). */
export const camJobOpen = (file: string) => call<{ job: CamJob; stamp: string }>("cam_job_open", { file });
export const camJobSave = (job: CamJob, file: string | null, stamp: string | null) => call<SaveReply>("cam_job_save", { job, file: file ?? undefined, seen: stamp ?? undefined });
export const camJobSaveAs = (job: CamJob, path: string) => call<{ path: string }>("cam_job_save", { job, path });
export const camJobDelete = (file: string) => call("cam_job_delete", { file });
export const toolLib = () => call<LibTool[]>("toollib_list");

// ---------------------------------------------------------------- geometry helpers

export type Box = { x0: number; y0: number; x1: number; y1: number };
export function shapeBox(s: CamShape): Box {
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const q of s.polys) for (const [x, y] of q.pts) {
    if (x < x0) x0 = x;
    if (y < y0) y0 = y;
    if (x > x1) x1 = x;
    if (y > y1) y1 = y;
  }
  return { x0, y0, x1, y1 };
}
export function unionBox(boxes: Box[]): Box | null {
  if (!boxes.length) return null;
  return boxes.reduce((a, b) => ({ x0: Math.min(a.x0, b.x0), y0: Math.min(a.y0, b.y0), x1: Math.max(a.x1, b.x1), y1: Math.max(a.y1, b.y1) }));
}
export const newId = (pre = "s") => `${pre}${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

// ---------------------------------------------------------------- undo history

/** The job with undo/redo. Changes with the same `group` within a second (typing in a box,
 *  one drag) count as one step. */
export function useJobHistory() {
  const [state, setState] = useState<{ past: CamJob[]; job: CamJob | null; future: CamJob[] }>({ past: [], job: null, future: [] });
  const last = useRef<{ group: string; t: number } | null>(null);

  const change = useCallback((f: (j: CamJob) => CamJob, group?: string) => {
    const now = Date.now();
    const merge = !!group && last.current?.group === group && now - last.current.t < 1000;
    last.current = group ? { group, t: now } : null;
    setState((s) => {
      if (!s.job) return s;
      const next = f(s.job);
      if (next === s.job) return s;
      return { past: merge ? s.past : [...s.past.slice(-199), s.job], job: next, future: [] };
    });
  }, []);
  const reset = useCallback((j: CamJob | null) => {
    last.current = null;
    setState({ past: [], job: j, future: [] });
  }, []);
  const undo = useCallback(() => {
    last.current = null;
    setState((s) => (s.past.length && s.job ? { past: s.past.slice(0, -1), job: s.past[s.past.length - 1], future: [s.job, ...s.future] } : s));
  }, []);
  const redo = useCallback(() => {
    last.current = null;
    setState((s) => (s.future.length && s.job ? { past: [...s.past, s.job], job: s.future[0], future: s.future.slice(1) } : s));
  }, []);
  return { job: state.job, change, reset, undo, redo, canUndo: state.past.length > 0, canRedo: state.future.length > 0 };
}

// ---------------------------------------------------------------- page settings (per computer)

/** drawTools: the drawing tools on the left are open (folded away by default; most jobs are imported). */
export type CamView = { gridMm: number; snap: boolean; showGrid: boolean; drawTools?: boolean };
const VIEW_KEY = "gantry.cam.view";
export function loadView(units: "mm" | "in"): CamView {
  try {
    const v = JSON.parse(localStorage.getItem(VIEW_KEY) ?? "null");
    if (v && typeof v.gridMm === "number") return v;
  } catch {
    /* no storage */
  }
  return { gridMm: units === "in" ? 6.35 : 5, snap: true, showGrid: true };
}
export function saveView(v: CamView) {
  try {
    localStorage.setItem(VIEW_KEY, JSON.stringify(v));
  } catch {
    /* no storage */
  }
}
