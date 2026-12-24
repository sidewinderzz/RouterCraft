// The project that was opened last (a zip with notes, references and attachments). It stays open
// while its jobs run and while you move between the pages, until another project is opened or it
// is closed. Its notes and files are a page of their own (the Notes tab beside Machine and CAM).
// Checklist ticks are kept per project and note, across restarts.
import { useSyncExternalStore } from "react";
import type { Project, RefFile } from "./sort";

type State = {
  project: Project | null;
  /** The Notes page is the one showing. */
  open: boolean;
  tab: number;
  seq: number;
  /** The Notes page has been looked at since this project was opened (the tab's dot goes away). */
  seen: boolean;
};
let s: State = { project: null, open: false, tab: 0, seq: 0, seen: false };
const subs = new Set<() => void>();
const set = (n: Partial<State>) => {
  s = { ...s, ...n };
  subs.forEach((f) => f());
};
export const useProject = () => useSyncExternalStore((f) => (subs.add(f), () => void subs.delete(f)), () => s);

// Blob URLs for the files the notes and viewer show; let go when the project changes.
let urls = new Map<Uint8Array, string>();
const MIME: Record<string, string> = {
  pdf: "application/pdf", png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif", webp: "image/webp", bmp: "image/bmp",
  svg: "image/svg+xml", txt: "text/plain", md: "text/plain", csv: "text/plain", json: "application/json",
};
export const mimeOf = (name: string) => MIME[(/\.([^.]+)$/.exec(name)?.[1] ?? "").toLowerCase()] ?? "application/octet-stream";
export function fileUrl(f: Pick<RefFile, "name" | "bytes">): string {
  let u = urls.get(f.bytes);
  if (!u) {
    u = URL.createObjectURL(new Blob([f.bytes as Uint8Array<ArrayBuffer>], { type: mimeOf(f.name) }));
    urls.set(f.bytes, u);
  }
  return u;
}

export const project = {
  get: () => s,
  /** Keeps this project. It never opens its page by itself: the Notes tab shows up with a dot
   *  and the Machine page stays where it was. */
  set(p: Project | null) {
    urls.forEach((u) => URL.revokeObjectURL(u));
    urls = new Map();
    set({ project: p, tab: 0, open: false, seen: false, seq: s.seq + 1 });
  },
  close: () => project.set(null),
  /** Shows or leaves the Notes page. */
  toggle(open = !s.open) {
    const on = !!s.project && open;
    if (on !== s.open || (on && !s.seen)) set({ open: on, seen: s.seen || on });
  },
  setTab: (tab: number) => set({ tab, open: true, seen: true }),
};

// ---------------------------------------------------------------- checklist ticks

const tickKey = (p: string, note: string) => `gantry.project.ticks:${p}:${note}`;
export function loadTicks(p: string, note: string): Record<number, boolean> {
  try {
    return JSON.parse(localStorage.getItem(tickKey(p, note)) ?? "{}");
  } catch {
    return {};
  }
}
export function saveTicks(p: string, note: string, t: Record<number, boolean>) {
  try {
    if (Object.keys(t).length) localStorage.setItem(tickKey(p, note), JSON.stringify(t));
    else localStorage.removeItem(tickKey(p, note));
  } catch {
    /* storage full or off: ticks just don't last */
  }
}
