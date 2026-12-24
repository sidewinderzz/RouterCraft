// A run of G-code files loaded together (several files picked at once, or a zip of them). They run
// one at a time in order: when a file finishes the next one is loaded, and Start runs it. The bit
// each file wants is read from its T words and comments, so Start can ask for a bit change.
import { useSyncExternalStore } from "react";
import { api, call } from "../api/backend";
import type { LevelCheck } from "./saveJob";
import { act, store } from "../api/useMachine";

import { base, GCODE_EXT, isStockStep, mergeProjects, sortProject, STOCK_STEP, ext, type Project } from "../project/sort";
import { unzip } from "../project/unzip";
/** G-code extensions; a STEP model named stock.step (in a zip or picked with the G-code) paints the stock. */
export { GCODE_EXT, isStockStep, STOCK_STEP };

export type QStatus = "waiting" | "loaded" | "running" | "done" | "skipped" | "stopped";
export type QItem = {
  /** file name without folders */
  name: string;
  text: string;
  /** T numbers in the order the file calls them */
  tools: number[];
  /** the comment(s) that describe the bit, if the file has any */
  note: string | null;
  status: QStatus;
  /** Set once the file is bent to the height map: the flat file it was opened as. Bending again starts from this. */
  flat?: { name: string; text: string };
  /** How the bent file checked out against the flat one (null: it could not be checked). */
  level?: LevelCheck | null;
};

// ---------------------------------------------------------------- reading files

/** What a file says about its bit: T words (outside comments) and comments that name a bit. */
export function readBits(text: string): { tools: number[]; note: string | null } {
  const tools: number[] = [];
  const notes: string[] = [];
  const BIT = /\b(tool|bit|end ?mill|ball|v-?bit|downcut|upcut|compression|flute|flat|engrav|chamfer|surfac)/i;
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (line.length > 1000) continue; // not G-code: the controller takes 79 characters
    const comments: string[] = [];
    const code = line
      .replace(/\(([^)]*)\)?/g, (_, c: string) => (comments.push(c), " "))
      .replace(/;(.*)$/, (_, c: string) => (comments.push(c), ""));
    for (const t of code.matchAll(/\bT\s*(\d+)/gi)) {
      const n = Number(t[1]);
      if (tools[tools.length - 1] !== n) tools.push(n);
    }
    // Bit comments are near the top or next to a tool change; don't read a whole job's comments.
    if (notes.length < 3 && (i < 60 || /\bM0?6\b|\bT\d/i.test(code))) {
      for (const c of comments) {
        const s = c.trim().replace(/\s+/g, " ");
        // "(Toolpath: Pocket [pocket])" and the stock box are not about the bit.
        if (s && s.length <= 120 && BIT.test(s) && !/^(toolpath|stock)/i.test(s) && !notes.includes(s)) notes.push(s);
      }
    }
  }
  return { tools, note: notes.length ? notes.join(" · ") : null };
}


/**
 * Turns picked or dropped files (G-code, zips, and anything with them) into a project: queue items
 * in run order, the stock STEP, and the notes, references and other files (see project/sort.ts).
 * Loose files have no order of their own, so they go by name ("1-...", "2-...", "10-..."). A zip
 * keeps its own order unless its names are numbered (then numbering wins) or its project.json
 * names the order.
 */
export async function readBatch(files: { name: string; bytes: Uint8Array }[]): Promise<{ items: QItem[]; stock: { name: string; bytes: Uint8Array } | null; project: Project }> {
  const dec = new TextDecoder();
  const parts: Project[] = [];
  const loose: { name: string; bytes: Uint8Array }[] = [];
  for (const f of files) {
    if (ext(f.name) === "zip") {
      const inside = await unzip(f.bytes).catch((e: Error) => {
        throw new Error(files.length > 1 ? `${base(f.name)}: ${e.message}` : e.message);
      });
      parts.push(sortProject(inside, { name: f.name, ordered: true }));
    } else loose.push({ name: base(f.name), bytes: f.bytes });
  }
  if (loose.length) parts.push(sortProject(loose, { name: parts.length ? undefined : base(loose[0].name).replace(/\.[^.]+$/, "") }));
  const project = mergeProjects(parts)!;
  const items = project.jobs.map((f) => {
    const text = dec.decode(f.bytes);
    return { name: base(f.name), text, ...readBits(text), status: "waiting" as QStatus };
  });
  const stock = project.stock ? { name: base(project.stock.name), bytes: project.stock.bytes } : null;
  return { items, stock, project };
}

// ---------------------------------------------------------------- the queue

type QState = { items: QItem[]; cur: number };
let s: QState = { items: [], cur: -1 };
const subs = new Set<() => void>();
const set = (n: Partial<QState>) => {
  s = { ...s, ...n };
  subs.forEach((f) => f());
};
const setItem = (i: number, p: Partial<QItem>) => set({ items: s.items.map((it, k) => (k === i ? { ...it, ...p } : it)) });

export function useQueue(): QState {
  return useSyncExternalStore(
    (cb) => (subs.add(cb), () => void subs.delete(cb)),
    () => s,
  );
}

/** Short label for a file's bit: "T101 · 1/8 ball nose". Null when the file doesn't say. */
export function bitLabel(it: Pick<QItem, "tools" | "note">): string | null {
  const named = (n: number) => !!it.note && new RegExp(`\\bT\\s*${n}\\b`, "i").test(it.note);
  const t = it.tools.every(named) ? "" : it.tools.map((n) => `T${n}`).join(" → ");
  return [t, it.note].filter(Boolean).join(" · ") || null;
}

export const queue = {
  get: () => s,
  /** Replace the queue with these files and load the first. */
  async start(items: QItem[]) {
    set({ items, cur: -1 });
    if (items.length) await queue.load(0);
  },
  clear() {
    set({ items: [], cur: -1 });
  },
  /** Load item i as the job (not started). */
  async load(i: number) {
    const it = s.items[i];
    if (!it) return;
    const a = await act(`Open ${it.name}`, () => api.loadJob(it.name, it.text));
    if (!a) return;
    store.setAnalysis(a);
    set({
      cur: i,
      items: s.items.map((x, k) => (k === i ? { ...x, status: "loaded" } : x.status === "loaded" ? { ...x, status: "waiting" } : x)),
    });
  },
  /**
   * Bend files of the list to the saved height map (all of them, or only item `only`), each one
   * once: a file bent before starts again from its flat original. The loaded file is reloaded
   * as its bent copy; the list, its order and what has run stay as they are.
   */
  async bend(reference: "absolute" | "zero", only?: number): Promise<{ message: string; warnings: string[] }> {
    const idx = s.items.map((_, i) => i).filter((i) => only === undefined || i === only);
    const files = idx.map((i) => s.items[i].flat ?? { name: s.items[i].name, text: s.items[i].text });
    type Bent = { from: string; name: string; text: string; check: LevelCheck | null; warnings: string[] };
    const r = await call<{ files: Bent[]; message: string; warnings: string[] }>("level_apply", { reference, files });
    const items = [...s.items];
    idx.forEach((i, k) => {
      const b = r.files[k];
      items[i] = { ...items[i], name: b.name, text: b.text, flat: files[k], level: b.check };
    });
    const cur = s.cur;
    set({ items });
    if (idx.includes(cur)) {
      // Load the bent copy in place of the flat one; whether it already ran doesn't change.
      const it = s.items[cur];
      const a = await act(`Open ${it.name}`, () => api.loadJob(it.name, it.text));
      if (a) store.setAnalysis(a);
    }
    return { message: r.message, warnings: r.warnings ?? [] };
  },
  move(i: number, d: -1 | 1) {
    const j = i + d;
    if (j < 0 || j >= s.items.length) return;
    const items = [...s.items];
    [items[i], items[j]] = [items[j], items[i]];
    set({ items, cur: s.cur === i ? j : s.cur === j ? i : s.cur });
  },
  skip(i: number) {
    const it = s.items[i];
    if (!it) return;
    if (it.status === "skipped") return setItem(i, { status: "waiting" });
    setItem(i, { status: "skipped" });
    if (i === s.cur) queue.next();
  },
  /** Load the next file still to run, after the current one (or the first one left before it). */
  next() {
    const n = s.items.length;
    for (let k = 1; k <= n; k++) {
      const j = (s.cur + k) % n;
      if (s.items[j].status === "waiting" || s.items[j].status === "stopped") return void queue.load(j);
    }
  },
  /** The bit to put in before Start, when it differs from the file that ran before this one. */
  bitChange(jobName: string): string | null {
    const i = s.cur;
    const it = s.items[i];
    if (!it || it.name !== jobName) return null;
    let prev: QItem | undefined;
    for (let k = i - 1; k >= 0 && !prev; k--) if (s.items[k].status === "done" || s.items[k].status === "stopped") prev = s.items[k];
    if (!prev) return null;
    const label = bitLabel(it);
    if (!label) return null;
    const same = it.tools.length && prev.tools.length ? it.tools[0] === prev.tools[prev.tools.length - 1] : it.note === prev.note;
    return same ? null : label;
  },
};

/** Follows the job: marks the queued file running / done / stopped and loads the next one when it finishes. */
let lastState = "";
store.subscribe(() => {
  const { job, analysis } = store.get();
  if (job.state === lastState) return;
  lastState = job.state;
  if (job.check_mode) return; // Check runs the whole file too, but nothing is cut
  const i = s.cur;
  const it = s.items[i];
  if (!it || analysis?.name !== it.name) return;
  if (job.state === "running" && (it.status === "loaded" || it.status === "stopped")) setItem(i, { status: "running" });
  else if (job.state === "done" && it.status === "running") {
    setItem(i, { status: "done" });
    queue.next();
  } else if (job.state === "stopped" && it.status === "running") setItem(i, { status: "stopped" });
});
