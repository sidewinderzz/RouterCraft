// A project zip: one zip that carries a whole job. Every file in it gets a role, nothing is dropped:
//   G-code (.nc .gcode .tap …)   jobs, run one after another
//   stock.step / stock.stp       the stock size and paint
//   .gcam                        CAM jobs, open on the CAM page
//   .md                          notes, shown on the Notes page (README.md or SETUP_SHEET.md first)
//   .pdf .png .jpg .svg .dxf …   references, open in a viewer
//   anything else                attachments, listed so they can be saved or opened
// An optional project.json in the zip names the order and roles and wins over the defaults.
// Pure functions (no React, no backend) so tests can run them under plain Node.

export type Entry = { name: string; bytes: Uint8Array };
export type RefKind = "pdf" | "image" | "svg" | "dxf" | "step" | "text" | "other";
export type NoteFile = { path: string; name: string; title: string; text: string };
export type RefFile = { path: string; name: string; title: string; kind: RefKind; bytes: Uint8Array };
export type Manifest = {
  name?: string;
  /** Markdown notes in tab order. The first is the main notes doc. */
  notes?: string[];
  /** G-code files in run order. G-code not named here runs after these. */
  jobs?: string[];
  /** The STEP model to use as the stock (default: stock.step). */
  stock?: string;
  /** CAM jobs (.gcam) in list order. */
  cam?: string[];
  /** Reference files in list order. Any file named here is a reference, whatever its type. */
  references?: string[];
  /** Files to leave out of the queue and the lists. They still show as attachments. */
  skip?: string[];
  /** Friendlier names for tabs and list rows: { "SETUP_SHEET.md": "Setup" }. */
  titles?: Record<string, string>;
};
export type Project = {
  name: string;
  /** G-code in run order. */
  jobs: Entry[];
  stock: Entry | null;
  cam: Entry[];
  /** Main notes first. */
  notes: NoteFile[];
  refs: RefFile[];
  attachments: RefFile[];
  manifest: Manifest | null;
  /** Problems worth telling the user about (a bad project.json, a name it lists that isn't there). */
  warnings: string[];
};

export const GCODE_EXT = ["nc", "gcode", "gc", "ngc", "tap", "txt", "cnc", "g"];
export const STOCK_STEP = /^stock\.(step|stp)$/i;
const NOTE_EXT = ["md", "markdown"];
const IMAGE_EXT = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];
const TEXT_EXT = ["txt", "csv", "json", "log", "ini", "yaml", "yml"];
/** Main notes names, best first. */
const MAIN_NOTES = ["readme.md", "setup_sheet.md", "setup-sheet.md", "setup.md", "notes.md", "readme.markdown"];
/** Folders whose files are context, never G-code to run. */
const CONTEXT_DIR = /^(notes?|references?|refs?|docs?|attachments?)\//i;

export const ext = (n: string) => (/\.([^.\\/]+)$/.exec(n)?.[1] ?? "").toLowerCase();
export const base = (n: string) => n.split(/[\\/]/).pop() ?? n;
const norm = (n: string) => n.replace(/\\/g, "/").replace(/^\.?\//, "");
/** Natural order: "2-x" before "10-x". */
export const natural = (a: string, b: string) => a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" });
export const isStockStep = (name: string) => STOCK_STEP.test(base(name));
/** Mac and hidden junk that zips pick up. */
export const isJunk = (name: string) => /(^|\/)(__MACOSX|\.)/.test(norm(name)) || /^(thumbs\.db|desktop\.ini)$/i.test(base(name));

export function refKind(name: string): RefKind {
  const e = ext(name);
  if (e === "pdf") return "pdf";
  if (IMAGE_EXT.includes(e)) return "image";
  if (e === "svg") return "svg";
  if (e === "dxf") return "dxf";
  if (e === "step" || e === "stp") return "step";
  if (TEXT_EXT.includes(e) || NOTE_EXT.includes(e)) return "text";
  return "other";
}
/** What a loose file would be on its own: used for the summary and the zip's default sort. */
function defaultRole(path: string): "job" | "stock" | "cam" | "note" | "ref" | "attachment" {
  const b = base(path), e = ext(path);
  if (isStockStep(b)) return "stock";
  if (NOTE_EXT.includes(e)) return "note";
  if (e === "gcam") return "cam";
  if (GCODE_EXT.includes(e) && !/readme/i.test(b) && !CONTEXT_DIR.test(norm(path))) return "job";
  if (refKind(path) !== "other" && refKind(path) !== "text") return "ref";
  if (CONTEXT_DIR.test(norm(path))) return "ref";
  return "attachment";
}

/** Reads project.json. Anything it doesn't understand is dropped with a warning, never thrown. */
export function parseManifest(text: string): { manifest: Manifest | null; warnings: string[] } {
  let raw: unknown;
  try {
    raw = JSON.parse(text.replace(/^﻿/, ""));
  } catch (e) {
    return { manifest: null, warnings: [`project.json isn't valid JSON (${(e as Error).message}), so it was ignored.`] };
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return { manifest: null, warnings: ["project.json should be an object { ... }, so it was ignored."] };
  const r = raw as Record<string, unknown>;
  const warnings: string[] = [];
  const m: Manifest = {};
  const list = (k: keyof Manifest) => {
    const v = r[k];
    if (v === undefined) return;
    if (typeof v === "string") return [v];
    if (Array.isArray(v) && v.every((x) => typeof x === "string")) return v as string[];
    warnings.push(`project.json: "${k}" should be a list of file names.`);
  };
  if (typeof r.name === "string") m.name = r.name;
  if (typeof r.stock === "string") m.stock = r.stock;
  else if (r.stock !== undefined) warnings.push('project.json: "stock" should be a file name.');
  for (const k of ["notes", "jobs", "cam", "references", "skip"] as const) {
    const v = list(k);
    if (v) m[k] = v;
  }
  if (r.titles && typeof r.titles === "object" && !Array.isArray(r.titles)) {
    m.titles = Object.fromEntries(Object.entries(r.titles as Record<string, unknown>).filter((kv): kv is [string, string] => typeof kv[1] === "string"));
  } else if (r.titles !== undefined) warnings.push('project.json: "titles" should be { "file": "title" }.');
  const known = new Set(["name", "stock", "notes", "jobs", "cam", "references", "skip", "titles", "$schema", "version", "description"]);
  const extra = Object.keys(r).filter((k) => !known.has(k));
  if (extra.length) warnings.push(`project.json: didn't use ${extra.map((k) => `"${k}"`).join(", ")}.`);
  return { manifest: m, warnings };
}

/** Finds the entry a manifest name means: the full path first, then the file name alone (any case). */
function finder(entries: Entry[]) {
  return (want: string): Entry | undefined => {
    const w = norm(want).toLowerCase();
    return entries.find((e) => norm(e.name).toLowerCase() === w) ?? entries.find((e) => base(e.name).toLowerCase() === base(w));
  };
}

const dec = new TextDecoder();
const titleOf = (m: Manifest | null, path: string) => {
  const t = m?.titles;
  if (t) {
    const hit = Object.entries(t).find(([k]) => norm(k).toLowerCase() === norm(path).toLowerCase()) ?? Object.entries(t).find(([k]) => base(k).toLowerCase() === base(path).toLowerCase());
    if (hit) return hit[1];
  }
  const b = base(path);
  return NOTE_EXT.includes(ext(b)) ? b.replace(/\.(md|markdown)$/i, "").replace(/[_-]+/g, " ") : b;
};

/**
 * Sorts the files of one zip (or one pick of loose files) into a project. `ordered`: the entries
 * already have a meaningful order (a zip's), kept for G-code unless every name starts with a number.
 */
export function sortProject(input: Entry[], opts: { name?: string; ordered?: boolean } = {}): Project {
  const entries = input.filter((e) => !isJunk(e.name) && !e.name.endsWith("/"));
  const warnings: string[] = [];
  const find = finder(entries);

  // project.json at the top (or the shallowest one).
  const mEntry = entries.filter((e) => base(e.name).toLowerCase() === "project.json").sort((a, b) => norm(a.name).split("/").length - norm(b.name).split("/").length)[0];
  let manifest: Manifest | null = null;
  if (mEntry) {
    const r = parseManifest(dec.decode(mEntry.bytes));
    manifest = r.manifest;
    warnings.push(...r.warnings);
  }
  const used = new Set<Entry>(mEntry && manifest ? [mEntry] : []);
  const missing: string[] = [];
  const pick = (names: string[] | undefined) => {
    const out: Entry[] = [];
    for (const n of names ?? []) {
      const e = find(n);
      if (!e) missing.push(n);
      else if (!out.includes(e)) out.push(e);
    }
    return out;
  };
  const skipped = new Set(pick(manifest?.skip));

  // Stock: the manifest's, else stock.step / stock.stp.
  let stock: Entry | null = null;
  if (manifest?.stock) {
    const e = find(manifest.stock);
    if (!e) missing.push(manifest.stock);
    else if (!["step", "stp"].includes(ext(e.name))) warnings.push(`project.json: stock "${manifest.stock}" isn't a STEP file, so it wasn't used as the stock.`);
    else stock = e;
  }
  if (!stock) stock = entries.find((e) => isStockStep(e.name) && !skipped.has(e)) ?? null;
  if (stock) used.add(stock);

  // A second stock.step (when project.json picks another stock) is a reference like any STEP.
  const roleOf = (e: Entry) => (defaultRole(e.name) === "stock" ? "ref" : defaultRole(e.name));
  const free = (role: ReturnType<typeof defaultRole>) => entries.filter((e) => !used.has(e) && !skipped.has(e) && roleOf(e) === role);
  const claim = (list: Entry[]) => (list.forEach((e) => used.add(e)), list);

  // Named lists from the manifest come first, in its order; the rest follow in the default order.
  const namedRefs = claim(pick(manifest?.references).filter((e) => e !== stock && !skipped.has(e)));
  const namedNotes = claim(pick(manifest?.notes).filter((e) => !skipped.has(e) && !namedRefs.includes(e)));
  const namedJobs = claim(pick(manifest?.jobs).filter((e) => !skipped.has(e) && !namedRefs.includes(e)));
  const namedCam = claim(pick(manifest?.cam).filter((e) => !skipped.has(e) && !namedRefs.includes(e)));

  let restJobs = claim(free("job"));
  if (!opts.ordered || restJobs.every((e) => /^\d/.test(base(e.name)))) restJobs = [...restJobs].sort((a, b) => natural(base(a.name), base(b.name)));
  const byName = (a: Entry, b: Entry) => natural(norm(a.name), norm(b.name));
  const depth = (e: Entry) => norm(e.name).split("/").length;

  // Main notes: named first in the manifest, else README.md / SETUP_SHEET.md, shallowest first.
  let restNotes = claim(free("note")).sort((a, b) => depth(a) - depth(b) || byName(a, b));
  if (!namedNotes.length) {
    const main = MAIN_NOTES.map((n) => restNotes.find((e) => base(e.name).toLowerCase() === n && depth(e) === Math.min(...restNotes.map(depth)))).find(Boolean)
      ?? MAIN_NOTES.map((n) => restNotes.find((e) => base(e.name).toLowerCase() === n)).find(Boolean);
    if (main) restNotes = [main, ...restNotes.filter((e) => e !== main)];
  }
  const restCam = claim(free("cam")).sort(byName);
  const restRefs = claim(free("ref")).sort((a, b) => depth(a) - depth(b) || byName(a, b));
  const attachments = entries.filter((e) => !used.has(e)).sort(byName);

  if (missing.length) warnings.push(`project.json names ${missing.length === 1 ? "a file" : "files"} not in the zip: ${missing.join(", ")}.`);
  const nonG = namedJobs.filter((e) => !GCODE_EXT.includes(ext(e.name)));
  if (nonG.length) warnings.push(`project.json: ${nonG.map((e) => base(e.name)).join(", ")} ${nonG.length === 1 ? "isn't" : "aren't"} G-code, but will run as a job.`);

  const asRef = (e: Entry): RefFile => ({ path: norm(e.name), name: base(e.name), title: titleOf(manifest, e.name), kind: refKind(e.name), bytes: e.bytes });
  const stem = opts.name ? base(opts.name).replace(/\.zip$/i, "") : "";
  return {
    name: manifest?.name || stem || "Project",
    jobs: [...namedJobs, ...restJobs],
    stock,
    cam: [...namedCam, ...restCam],
    notes: [...namedNotes, ...restNotes].map((e) => ({ path: norm(e.name), name: base(e.name), title: titleOf(manifest, e.name), text: dec.decode(e.bytes).replace(/^﻿/, "") })),
    refs: [...namedRefs, ...restRefs].map(asRef),
    attachments: attachments.map(asRef),
    manifest,
    warnings,
  };
}

/** Several zips (or a zip plus loose files) opened together: one project, lists joined in order. */
export function mergeProjects(ps: Project[]): Project | null {
  if (!ps.length) return null;
  if (ps.length === 1) return ps[0];
  const named = ps.find((p) => p.manifest?.name);
  return {
    name: named?.name ?? ps.find((p) => p.notes.length)?.name ?? ps[0].name,
    jobs: ps.flatMap((p) => p.jobs),
    stock: [...ps].reverse().find((p) => p.stock)?.stock ?? null,
    cam: ps.flatMap((p) => p.cam),
    notes: ps.flatMap((p) => p.notes),
    refs: ps.flatMap((p) => p.refs),
    attachments: ps.flatMap((p) => p.attachments),
    manifest: named?.manifest ?? ps.find((p) => p.manifest)?.manifest ?? null,
    warnings: ps.flatMap((p) => p.warnings),
  };
}

/** True when a project has something worth a Notes page (more than bare G-code). */
export const hasContext = (p: Project) => p.notes.length + p.refs.length + p.attachments.length + p.cam.length > 0;

/** One line for the toast: what loaded where. */
export function summary(p: Project): string {
  const n = (k: number, one: string, many = `${one}s`) => `${k} ${k === 1 ? one : many}`;
  const parts: string[] = [];
  if (p.jobs.length) parts.push(`${n(p.jobs.length, "G-code file")} queued`);
  if (p.stock) parts.push(`stock from ${base(p.stock.name)}`);
  if (p.cam.length) parts.push(n(p.cam.length, "CAM job"));
  if (p.notes.length) parts.push(n(p.notes.length, "note"));
  if (p.refs.length) parts.push(n(p.refs.length, "reference"));
  if (p.attachments.length) parts.push(n(p.attachments.length, "other file"));
  const where = hasContext(p) ? " The Notes tab has the notes and files." : "";
  return `${p.name}: ${parts.join(", ") || "nothing to load"}.${where}`;
}

/** Resolves a link or image path written in a note (relative to that note's folder) to a file in the project. */
export function resolveLink(p: Pick<Project, "notes" | "refs" | "attachments">, from: string, href: string): { note?: NoteFile; ref?: RefFile } | null {
  if (/^[a-z][a-z0-9+.-]*:/i.test(href) || href.startsWith("#")) return null;
  let target = href.split("#")[0].split("?")[0];
  try {
    target = decodeURIComponent(target);
  } catch {
    /* a plain % in the name ("50% scale.png") */
  }
  target = target.replace(/\\/g, "/");
  if (!target) return null;
  const dir = norm(from).split("/").slice(0, -1);
  const parts = target.startsWith("/") ? [] : [...dir];
  for (const s of target.replace(/^\/+/, "").split("/")) {
    if (s === "..") parts.pop();
    else if (s && s !== ".") parts.push(s);
  }
  target = parts.join("/").toLowerCase();
  const exact = <T extends { path: string }>(l: T[]) => l.find((f) => f.path.toLowerCase() === target);
  const loose = <T extends { path: string }>(l: T[]) => l.find((f) => base(f.path).toLowerCase() === base(target));
  const note = exact(p.notes) ?? loose(p.notes);
  if (note && NOTE_EXT.includes(ext(target))) return { note };
  const ref = exact(p.refs) ?? exact(p.attachments) ?? loose(p.refs) ?? loose(p.attachments);
  return ref ? { ref } : note ? { note } : null;
}
