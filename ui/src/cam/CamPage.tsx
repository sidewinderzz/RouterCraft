// The CAM page: a full page (not a dialog) where CAM jobs are made, saved and reopened.
// Jobs save themselves to RouterCraft's jobs folder as you work, and the start screen lists them.
import { DEFAULT_PAINT, type StockPaint } from "../stock";
import { readStockStep, withStep } from "../stockStep";
import { isStockStep, queue } from "../components/jobQueue";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { call, errText, localFiles, transport } from "../api/backend";
import { store } from "../api/useMachine";
import { counted, fromMm, type Units } from "../format";
import { pageEscape } from "../keys";
import { ToolLibrary, type LibTool } from "../components/JobExtras";
import { choiceDialog, confirmDialog, Menu, MenuItem } from "../components/ui";
import { CamCanvas, type CanvasHandle, type Tool, type ToolOpts } from "./CamCanvas";
import {
  atZero, blankJob, camJobDelete, camJobOpen, camJobSave, camJobSaveAs, camJobsList, camOpenFile, camOpenPath, camRead, closeCam, failedPath, fileStem,
  loadView, newId, kindOf, saveView, toolLib, useCamPage, useJobHistory, type CamJob, type CamView, type GenResult, type Opened, type P, type SavedJob, type StepSource,
} from "./model";
import { JobSaver, type SaveState } from "./saver.ts";
import { newOp, OpsPanel, surfaceBit, surfaceJob } from "./OpsPanel";
import { tabsOf, usesTabs, type TabLayer } from "./tabs";
import { boxOf, makeShape, moveAny, toPath, withPath, type Draw, type SubPath, type TextDraw } from "./geom";
import { defaultFont, loadFonts, textPolys } from "./text";
import { ShapePanel } from "./ShapePanel";
import { autoOps, depthOf, isHoleIn } from "./auto";
import { DEFAULT_RULES, freesTooEarly, resolveJob, type CamRules } from "./feeds";
import { CamSim } from "./CamSim";
import { solve, type Sketch } from "./sketch/core.ts";
import { constrain, toggleConstruction, type Wish } from "./sketch/tools.ts";
import { follow, getSketch, reconcile, skEnts, withSketch } from "./sketch/sync.ts";
import type { SkOpts, SkTool } from "./sketch/SketchLayer";
import { FAMILIES, familyOf, SketchBar, SketchCard } from "./sketch/SketchPanel";

const DRAWING_EXT = ["dxf", "svg", "c2d", "gcam", "step", "stp"];
/** `held`: about a shape the sketch holds in place. It goes with the next edit that works. */
type Msg = { level: "info" | "error"; text: string; held?: boolean } | null;

const PICK_ICON = <path d="M5 3l11 6.5-5 1.2 3 5.3-2 1.1-3-5.3-4 3.4z" />;
const IMPORT_ICON = <path d="M11 3v10M7 9.5l4 4 4-4M4 14v4h14v-4" />;
const DRAW_ICON = <path d="M4 18l1-4L15 4l3 3L8 17zM13 6l3 3" />;
// Back-and-forth passes that turn round past the board's ends.
const SURFACE_ICON = <><rect x="5" y="3.5" width="12" height="15" rx="1" opacity="0.45" /><path d="M2.5 6h17a2 2 0 0 1 0 4h-17a2 2 0 0 0 0 4h17a2 2 0 0 1 0 4h-17" /></>;
// Floating panels over the drawing: the tool rail (left) and the job column (right).
const CANVAS_PAD = { l: 64, r: 396, t: 0, b: 44 };
const IMPORT_KINDS = "DXF, SVG, STEP or Carbide Create (.c2d)";
// Plain shape tools (not part of the sketch).
const TOOLS: { t: Tool; label: string; key: string; icon: JSX.Element }[] = [
  { t: "node", label: "Edit points of an imported shape: drag points and curve handles; double-click the outline to add a point, a point to make it a curve or corner", key: "N", icon: <><path d="M4 16C7 5 15 5 18 16" /><rect x="2.5" y="14.5" width="3" height="3" /><rect x="16.5" y="14.5" width="3" height="3" /><circle cx="11" cy="7.8" r="1.6" /></> },
  { t: "text", label: "Text: click where it starts, then type it in the Shape card", key: "T", icon: <path d="M5 5h12M11 5v13M8 18h6" /> },
  { t: "polygon", label: "Star or plain polygon (drag from the center; not part of the sketch)", key: "", icon: <path d="M11 3l2.4 5.2 5.6.6-4.2 3.8 1.2 5.6-5-2.9-5 2.9 1.2-5.6L3 8.8l5.6-.6z" /> },
];
// Sketch tools, Fusion's names and keys. A family button picks the variant used last.
const SK_TOOLS: { t: SkTool | string; label: string; key: string; icon: JSX.Element }[] = [
  { t: "line", label: "Line", key: "L", icon: <><path d="M5 17L17 5" /><circle cx="5" cy="17" r="1.6" /><circle cx="17" cy="5" r="1.6" /></> },
  { t: "rect", label: "Rectangle: 2-point, center or 3-point", key: "R", icon: <rect x="3.5" y="5.5" width="15" height="11" rx="0.5" /> },
  { t: "circle", label: "Circle: center, 2-point or 3-point", key: "C", icon: <><circle cx="11" cy="11" r="7.5" /><circle cx="11" cy="11" r="0.8" /></> },
  { t: "arc", label: "Arc: 3-point, center or tangent", key: "A", icon: <path d="M4 17A13 13 0 0 1 18 5" /> },
  { t: "slot", label: "Slot: center to center, overall or center point", key: "S", icon: <rect x="2.5" y="7" width="17" height="8" rx="4" /> },
  { t: "poly", label: "Polygon (set the sides above the drawing)", key: "P", icon: <path d="M11 3l6.9 4v8L11 19l-6.9-4V7z" /> },
  { t: "spline", label: "Spline: a smooth curve through the points you click", key: "", icon: <path d="M3 16C7 2 13 20 19 6" /> },
  { t: "point", label: "Point (to drill, or to dimension to)", key: "", icon: <><circle cx="11" cy="11" r="1.8" /><path d="M11 4v4M11 14v4M4 11h4M14 11h4" /></> },
  { t: "fillet", label: "Fillet: round a corner (set the radius above the drawing)", key: "", icon: <path d="M4 4v8a6 6 0 0 0 6 6h8" /> },
  { t: "trim", label: "Trim: click the piece to cut away", key: "T", icon: <path d="M3 11h4.5M14.5 11H19M9 7.5l4 7M13 7.5l-4 7" /> },
  { t: "dim", label: "Dimension: click what to measure, click where the number goes, type the size", key: "D", icon: <path d="M4 5.5v11M18 5.5v11M4 11h14M7 8.5L4 11l3 2.5M15 8.5l3 2.5-3 2.5" /> },
];
const SK_KEYS: Record<string, string> = { l: "line", r: "rect", c: "circle", a: "arc", s: "slot", p: "poly", d: "dim" };

/** The library as it was just read. The array we had, if nothing in it changed: a preview made with it still holds. */
const sameLib = (had: LibTool[], now: LibTool[]) => (JSON.stringify(had) === JSON.stringify(now) ? had : now);

const typing = (t: EventTarget | null) => t instanceof HTMLElement && (t.isContentEditable || ["INPUT", "SELECT", "TEXTAREA"].includes(t.tagName));

export function CamPage(p: { units: Units; wood?: string; paint?: StockPaint; onPaint?: (v: StockPaint) => void; /** the board set up on the Machine page (its Stock card), to start a surfacing job from */ board?: { width: number; depth: number; thick: number } | null; /** Settings > Toolpaths */ rules?: CamRules }) {
  const u = p.units;
  const rules = p.rules ?? DEFAULT_RULES;
  const pg = useCamPage();
  const h = useJobHistory();
  const { job, change } = h;
  const [saved, setSaved] = useState<SaveState>(null);
  const [bits, setBits] = useState<LibTool[]>([]);
  const [sel, setSel] = useState<Set<string>>(new Set());
  const [openOp, setOpenOp] = useState<string | null>(null);
  // The tool library dialog: undefined = closed, else the bit to start on ("" = none).
  const [libOpen, setLibOpen] = useState<string | undefined>(undefined);
  // Drawing, or the simulated finished part in 3D.
  const [mode, setMode] = useState<"draw" | "sim">("draw");
  // Only for the job it was made from: an edit, an undo or other feeds end it.
  const [made, setMade] = useState<{ job: CamJob; bits: LibTool[]; rules: CamRules; r: GenResult } | null>(null);
  const preview = made && made.job === job && made.bits === bits && made.rules === rules ? made.r : null;
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<Msg>(null);
  const [cursor, setCursor] = useState<P | null>(null);
  const [view, setViewState] = useState<CamView>(() => loadView(u));
  const setView = (patch: Partial<CamView>) => setViewState((v) => { const n = { ...v, ...patch }; saveView(n); return n; });
  const [tool, setToolRaw] = useState<Tool>("select");
  const [editId, setEditId] = useState<string | null>(null);
  const [nodeSel, setNodeSel] = useState<Set<string>>(new Set());
  const selNow = useRef(sel);
  selNow.current = sel;
  // ---- the sketch
  const [sketching, setSketching] = useState(false);
  const [skTool, setSkToolRaw] = useState<SkTool | null>(null);
  const [skSel, setSkSel] = useState<Set<string>>(new Set());
  /** placing tabs by clicking on an outline (the Tabs page of a toolpath) */
  const [tabEdit, setTabEditRaw] = useState(false);
  const [skOpts, setSkOpts] = useState<SkOpts>({ sides: 6, flat: false, filletR: u === "in" ? 6.35 : 5 });
  const [skHint, setSkHint] = useState("");
  const lastVariant = useRef<Record<string, SkTool>>({ rect: "rect2", circle: "circle", arc: "arc3", slot: "slot" });
  const setSkTool = useCallback((t: SkTool | null) => {
    const f = familyOf(t);
    if (f && t) lastVariant.current[f] = t;
    setSkToolRaw(t);
    setSkSel(new Set());
  }, []);
  /** Start a sketch tool ("rect" etc. = that family's last variant); null = pick and drag. */
  const sketchWith = useCallback((t: string | null) => {
    setToolRaw("select");
    setEditId(null);
    setNodeSel(new Set());
    setSel(new Set());
    setSketching(true);
    setSkTool(t && FAMILIES[t] ? lastVariant.current[t] : (t as SkTool | null));
  }, [setSkTool]);
  const finishSketch = useCallback(() => {
    setSketching(false);
    setSkToolRaw(null);
    setSkSel(new Set());
  }, []);
  const setTool = useCallback((t: Tool) => {
    finishSketch();
    setToolRaw(t);
    setNodeSel(new Set());
    // Point editing works on one shape: the picked one, if exactly one is picked.
    setEditId(t === "node" && selNow.current.size === 1 ? [...selNow.current][0] : null);
  }, [finishSketch]);
  const jobNow = useRef(job);
  jobNow.current = job;
  const startEdit = useCallback((id: string | null) => {
    // A shape drawn in the sketch is edited there, with its dimensions and constraints.
    if (id && Array.isArray(jobNow.current?.shapes.find((x) => x.id === id)?.sk)) return sketchWith(null);
    finishSketch();
    setToolRaw("node");
    setEditId(id);
    setNodeSel(new Set());
    if (id) setSel(new Set([id]));
  }, [sketchWith, finishSketch]);
  const [toolOpts, setToolOpts] = useState<ToolOpts>({ sides: 6, star: 0 });
  const canvas = useRef<CanvasHandle>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const importMode = useRef(false);

  const fmt = (mm: number) => +fromMm(mm, u).toFixed(u === "in" ? 3 : 1);

  useEffect(() => {
    if (pg.open) toolLib().then((lib) => setBits((b) => sameLib(b, lib))).catch(() => {});
  }, [pg.open]);

  // ---- saving as you go (saver.ts)
  const [saver] = useState(() => new JobSaver({
    put: (j, file, stamp) => camJobSave(j, file, stamp).catch((e) => { throw new Error(errText(e)); }),
    get: camJobOpen,
    state: setSaved,
    say: (level, text) => setMsg({ level, text }),
    take: (j) => h.change(() => j),
  }));
  // With the job on the page and not a moment later: by then another one could be open.
  useLayoutEffect(() => {
    if (job) saver.change(job);
  }, [job, saver]);
  useEffect(() => {
    // Before the window goes away: leaving it, hiding it, closing it.
    const now = () => void saver.flush();
    const all = [[window, "blur"], [window, "pagehide"], [document, "visibilitychange"]] as const;
    all.forEach(([on, what]) => on.addEventListener(what, now));
    const off = transport.onEvent((e) => {
      if (e.type === "closing") now();
      if (e.type === "cam_saved") void saver.heard(e.file, e.stamp);
    });
    return () => {
      all.forEach(([on, what]) => on.removeEventListener(what, now));
      off();
    };
  }, [saver]);

  // ---- opening
  // The STEP file the job came from, kept so it can be read again with another side facing up.
  const [stepSrc, setStepSrc] = useState<StepSource | null>(null);
  /** Goes up with every job that is opened: the drawing is fitted to the window, and what an
   *  earlier job was still waiting for is dropped. */
  const [seq, setSeq] = useState(0);
  const seqNow = useRef(0);
  const show = useCallback((j: CamJob | null, from: { file?: string; stamp?: string; step?: StepSource } = {}) => {
    if (jobNow.current) saver.change(jobNow.current);
    saver.open(j, from.file, from.stamp);
    h.reset(j);
    setSeq(++seqNow.current);
    setStepSrc(from.step ?? null);
    setSel(new Set());
    finishSketch();
    setToolRaw("select");
    setEditId(null);
    setNodeSel(new Set());
    setTabEditRaw(false);
    setMode("draw");
    setOpenOp(null);
    setMsg(j?.notes.length ? { level: "info", text: j.notes.join("\n") } : null);
  }, [h, finishSketch, saver]);
  // A job handed over from elsewhere (a dropped DXF, Tools > CAM with a file).
  // With a job already open, a dropped or opened drawing can go into that job (keeping its
  // stock) instead of replacing it with a new job sized to the drawing.
  useEffect(() => {
    const o = pg.pending;
    if (!o) return;
    const nj = o.job;
    const cur = jobNow.current;
    if (!cur || o.whole) return show(nj, o);
    const st = cur.stock;
    choiceDialog({
      title: `Add ${nj.name} to ${cur.name || "this job"}?`,
      body: (
        <p>
          <b>Add to this job</b> puts the drawing's shapes in the open job and keeps its stock ({fmt(st.width)} × {fmt(st.height)} × {fmt(st.thickness)} {u}) and
          toolpaths. <b>New job</b> starts a separate job with a stock sized to the drawing. The open job is saved either way.
        </p>
      ),
      confirmLabel: "Add to this job",
      altLabel: "New job",
      tone: "primary",
    }).then((r) => {
      if (r === "ok") addInto(nj);
      else if (r === "alt") show(nj, o);
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pg.seq]);

  // ---- edits
  const edit = useCallback((f: (j: CamJob) => CamJob, group?: string) => {
    // Shapes drawn in the sketch follow it: a move here moves the sketch too, if it lets them.
    const cur = jobNow.current;
    const r = cur?.shapes.some(skEnts) ? follow(cur, f(cur)) : null;
    if (r?.held) return setMsg({ level: "error", text: r.held, held: true });
    setMsg((m) => (m?.held ? null : m));
    change((j) => (r && j === cur ? r.job : reconcile(j, f(j))), group);
  }, [change]);
  const hasJob = !!job, jobSketch = job?.sketch;
  const sketch = useMemo(() => (jobNow.current ? getSketch(jobNow.current) : null), [hasJob, jobSketch]); // eslint-disable-line react-hooks/exhaustive-deps
  const solved = useMemo(() => (sketch ? solve(sketch) : null), [sketch]);
  const setSketch = useCallback((sk: Sketch, group?: string) => edit((j) => withSketch(j, sk), group), [edit]);
  const skMsg = useCallback((text: string | null, level?: "info" | "error") => setMsg(text ? { level: level ?? "info", text } : null), []);
  const onConstrain = (w: Wish) => {
    if (!sketch) return;
    const keys = [...skSel].filter((k) => !k.startsWith("c:"));
    if (keys.length) {
      const r = constrain(sketch, w, keys);
      if (r !== "more") {
        if ("error" in r) skMsg(r.error, "error");
        else { skMsg(null); setSketch(r.sketch); setSkSel(new Set()); }
        return;
      }
    }
    setSkToolRaw(`con:${w}`);
  };
  const skConstruction = () => {
    const ids = new Set([...skSel].filter((k) => k.startsWith("e:")).map((k) => k.slice(2)));
    if (sketch && ids.size) setSketch(toggleConstruction(sketch, ids));
  };

  const deleteSel = () => {
    if (!sel.size) return;
    const gone = sel;
    edit((j) => ({ ...j, shapes: j.shapes.filter((s) => !gone.has(s.id)), ops: j.ops.map((o) => ({ ...o, shapes: o.shapes.filter((id) => !gone.has(id)) })) }));
    setSel(new Set());
  };
  const moveSel = (ids: string[], dx: number, dy: number, group?: string) => {
    const set = new Set(ids);
    edit((j) => ({ ...j, shapes: j.shapes.map((s) => (set.has(s.id) ? moveAny(s, dx, dy) : s)) }), group);
  };
  const duplicateSel = () => {
    if (!job || !sel.size) return;
    const g = view.gridMm || 5;
    const copies = job.shapes.filter((s) => sel.has(s.id)).map((s) => ({ ...moveAny(s, g, g), id: newId(), name: `${s.name} copy` }));
    edit((j) => ({ ...j, shapes: [...j.shapes, ...copies] }));
    setSel(new Set(copies.map((c) => c.id)));
  };

  const onDraw = useCallback(async (d: Draw) => {
    if (d.kind === "text") {
      // New text: the last font used, about an inch tall, ready to type over.
      setTool("select");
      try {
        const font = defaultFont(await loadFonts());
        if (!font) return setMsg({ level: "error", text: "No fonts were found on this computer." });
        const td: TextDraw = { ...d, text: "Text", font, height: u === "in" ? 25.4 : 25, spacing: 0 };
        const s = makeShape(td, jobNow.current?.shapes ?? [], await textPolys(td));
        edit((j) => ({ ...j, shapes: [...j.shapes, s] }));
        setSel(new Set([s.id]));
      } catch (e) {
        setMsg({ level: "error", text: errText(e) });
      }
      return;
    }
    const s = makeShape(d, jobNow.current?.shapes ?? []);
    edit((j) => ({ ...j, shapes: [...j.shapes, s] }));
    setSel(new Set([s.id]));
    setTool("select");
  }, [edit]);

  // ---- keys (only while the page is showing)
  const onPath = useCallback((id: string, path: SubPath[]) => {
    edit((j) => ({ ...j, shapes: j.shapes.map((s) => (s.id === id ? withPath(s, path) : s)) }));
  }, [edit]);
  const deletePoints = () => {
    const s = job?.shapes.find((x) => x.id === editId);
    if (!s || !nodeSel.size) return false;
    const path = toPath(s).map((sp, si) => ({ ...sp, nodes: sp.nodes.filter((_, ni) => !nodeSel.has(`${si}:${ni}`)) }))
      .filter((sp) => sp.nodes.length >= 2)
      .map((sp) => ({ ...sp, closed: sp.closed && sp.nodes.length > 2 }));
    setNodeSel(new Set());
    if (!path.length) deleteSel();
    else onPath(s.id, path);
    return true;
  };

  const live = useRef({ deleteSel, deletePoints, duplicateSel, moveSel, h, sel, job, view, tool, sketching, sketch, skTool, skSel, tabEdit });
  live.current = { deleteSel, deletePoints, duplicateSel, moveSel, h, sel, job, view, tool, sketching, sketch, skTool, skSel, tabEdit };
  // What Escape puts down here first, before it goes back to stopping the machine (keys.ts).
  useEffect(() => {
    if (!pg.open) return;
    pageEscape.busy = () => {
      const L = live.current;
      if (document.querySelector(".backdrop, .menu-pop, .sk-dim-input")) return true;
      return L.sketching ? !!L.skTool || L.skSel.size > 0 : L.sel.size > 0 || L.tool !== "select" || L.tabEdit;
    };
    return () => void delete pageEscape.busy;
  }, [pg.open]);
  useEffect(() => {
    if (!pg.open) return;
    const kd = (e: KeyboardEvent) => {
      if (typing(e.target) || document.querySelector(".backdrop")) return;
      const L = live.current;
      const k = e.key.toLowerCase();
      const ctrl = e.ctrlKey || e.metaKey;
      if (ctrl && k === "z" && !e.shiftKey) { e.preventDefault(); L.h.undo(); }
      else if (ctrl && (k === "y" || (k === "z" && e.shiftKey))) { e.preventDefault(); L.h.redo(); }
      else if (ctrl && k === "a") {
        e.preventDefault();
        if (L.sketching) setSkSel(new Set((L.sketch?.ents ?? []).map((x) => `e:${x.id}`)));
        else if (L.job) setSel(new Set(L.job.shapes.map((s) => s.id)));
      }
      else if (ctrl && k === "s") { e.preventDefault(); saver.flush(); }
      else if (!ctrl && !e.altKey && SK_KEYS[k]) sketchWith(SK_KEYS[k]);
      else if (!ctrl && !e.altKey && k === "t") { if (L.sketching) sketchWith("trim"); else setTool("text"); }
      else if (!ctrl && !e.altKey && k === "n") setTool("node");
      else if (!ctrl && !e.altKey && k === "v") { if (L.sketching) setSkTool(null); else setTool("select"); }
      else if (k === "f" && !ctrl) canvas.current?.fit();
      else if (L.sketching) return; // the sketch handles Esc, Del and X itself
      else if (ctrl && k === "d") { e.preventDefault(); L.duplicateSel(); }
      else if (k === "delete" || k === "backspace") { e.preventDefault(); if (L.tool !== "node" || !L.deletePoints()) L.deleteSel(); }
      else if (k === "escape") { setSel(new Set()); setTool("select"); setTabEditRaw(false); }
      else if (k.startsWith("arrow") && L.sel.size && L.tool !== "node") {
        e.preventDefault();
        const st = (L.view.gridMm || 1) * (e.shiftKey ? 10 : 1);
        const d: P = k === "arrowleft" ? [-st, 0] : k === "arrowright" ? [st, 0] : k === "arrowup" ? [0, st] : [0, -st];
        L.moveSel([...L.sel], d[0], d[1], "nudge");
      }
    };
    window.addEventListener("keydown", kd);
    return () => window.removeEventListener("keydown", kd);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pg.open]);

  // ---- files
  const stepUp = (job?.step as { up?: string } | undefined)?.up ?? null;
  /** The same job with the part the other way up. Undo turns it back. */
  const turnStep = async (up: string) => {
    if (!stepSrc) return;
    const n = seqNow.current;
    try {
      const j = stepSrc.path ? await camOpenPath(stepSrc.path, up) : await camOpenFile(stepSrc.file!, up);
      if (n !== seqNow.current) return; // another job was opened meanwhile
      finishSketch();
      setSel(new Set());
      setOpenOp(null);
      change((c) => ({ ...c, shapes: j.shapes, ops: [], stock: j.stock, notes: j.notes, step: j.step, sketch: undefined }));
      setSeq(++seqNow.current);
      setMsg(j.notes.length ? { level: "info", text: j.notes.join("\n") } : null);
    } catch (e) {
      setMsg({ level: "error", text: errText(e) });
    }
  };
  // A file named stock.step is the stock, not a design: its size becomes the job's stock and
  // its coloured top the stock paint.
  const stockStep = async (name: string, bytes: Uint8Array) => {
    const r = await readStockStep(name, bytes);
    p.onPaint?.(withStep(p.paint ?? DEFAULT_PAINT, r.step));
    const [w, d, t] = r.size;
    const size = { width: w, height: d, thickness: t };
    if (jobNow.current) edit((c) => ({ ...c, stock: { ...c.stock, ...size } }), "stock-step");
    else show({ ...blankJob(), stock: size });
    setMsg({ level: "info", text: [`The stock size is set from ${name}.`, ...r.notes].join("\n") });
  };
  const openPicker = async (importInto: boolean) => {
    importMode.current = importInto;
    if (!localFiles) return fileRef.current?.click();
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const r = await open({ multiple: false, title: importInto ? "Add a drawing to this job" : "Open a drawing or job", filters: [{ name: "Drawings and jobs", extensions: DRAWING_EXT }] });
      if (typeof r === "string" && isStockStep(r)) {
        const [f] = await call<{ name: string; b64: string }[]>("read_files", { paths: [r] });
        await stockStep(f.name, Uint8Array.from(atob(f.b64), (c) => c.charCodeAt(0)));
      } else if (typeof r === "string") got(await camRead(r), importInto);
    } catch (e) {
      setMsg({ level: "error", text: errText(e) });
    }
  };
  // Add a drawing's shapes to the open job, picked so they can be dragged into place. The job's
  // stock, toolpaths and settings stay as they are. A drawing that lands off the stock is moved
  // onto it (centred when it fits, else to the lower-left corner).
  function addInto(j: CamJob) {
    const cur = jobNow.current;
    if (!cur) return show(j);
    let shapes = j.shapes.map((s) => ({ ...s, id: newId() }));
    const b = boxOf(shapes);
    const { width: W, height: H } = cur.stock;
    let moved = false;
    if (b && (b.x0 < -0.01 || b.y0 < -0.01 || b.x1 > W + 0.01 || b.y1 > H + 0.01)) {
      const bw = b.x1 - b.x0, bh = b.y1 - b.y0;
      const dx = (bw <= W ? (W - bw) / 2 : 0) - b.x0;
      const dy = (bh <= H ? (H - bh) / 2 : 0) - b.y0;
      shapes = shapes.map((s) => moveAny(s, dx, dy));
      moved = true;
    }
    edit((c) => ({ ...c, shapes: [...c.shapes, ...shapes] }));
    setSel(new Set(shapes.map((s) => s.id)));
    setMsg({
      level: "info",
      text: `Added ${counted(shapes.length, "shape")} from ${j.name}. The stock stayed ${fmt(W)} × ${fmt(H)} ${u}.${moved ? " The drawing was off the stock, so it was moved onto it." : ""} Drag the drawing where you want it.`,
    });
  }
  const got = (o: Opened, into: boolean) => (into && jobNow.current ? addInto(o.job) : show(o.job, o));
  const saveAsFile = async () => {
    if (!job) return;
    try {
      if (localFiles) {
        const { save } = await import("@tauri-apps/plugin-dialog");
        const path = await save({ title: "Save a copy of the job", defaultPath: `${fileStem(job.name)}.gcam`, filters: [{ name: "RouterCraft CAM job", extensions: ["gcam"] }] });
        if (!path) return;
        await camJobSaveAs(job, path);
        setMsg({ level: "info", text: `Saved a copy to ${path}` });
      } else {
        const a = document.createElement("a");
        a.href = URL.createObjectURL(new Blob([JSON.stringify(job, null, 2)], { type: "application/json" }));
        a.download = `${fileStem(job.name)}.gcam`;
        a.click();
        window.setTimeout(() => URL.revokeObjectURL(a.href), 10_000);
      }
    } catch (e) {
      setMsg({ level: "error", text: errText(e) });
    }
  };

  // ---- toolpaths
  const addOp = (kind: string) => {
    if (!job) return;
    const shapes = [...sel];
    if (kind === "surface") {
      // The whole stock unless shapes are picked. Surfacing comes before everything else.
      const bit = surfaceBit(bits);
      if (!bit) return setMsg({ level: "error", text: "Surfacing needs a flat bit. Add one in the tool library." });
      const op = newOp("surface", bit, job, shapes, job.ops.filter((o) => kindOf(o.type) === "surface").length + 1);
      edit((j) => ({ ...j, ops: [op, ...j.ops] }));
      setOpenOp(op.id);
      setSel(new Set());
      return;
    }
    if (!shapes.length) return setMsg({ level: "error", text: "Click the shapes to cut first (they turn orange), then add the toolpath." });
    const want = kind === "vcarve" ? (b: LibTool) => b.kind === "v" : (b: LibTool) => b.kind !== "v";
    const bit = bits.find(want) ?? bits[0];
    if (!bit) return setMsg({ level: "error", text: "The tool library is empty. Add a bit in Tools > Tool library." });
    const n = job.ops.length + 1;
    let ops = [newOp(kind, bit, job, shapes, n)];
    if (kind === "contour") {
      // Like Auto: the part's outline is cut on the outside, holes in it on the inside, and
      // open lines on the line. One toolpath per side that has shapes.
      const picked = job.shapes.filter((s) => sel.has(s.id));
      const closed = (s: (typeof picked)[number]) => s.polys.some((q) => q.closed && q.pts.length > 2);
      const holes = picked.filter((s) => closed(s) && picked.some((o) => isHoleIn(s, o)));
      const outers = picked.filter((s) => closed(s) && !holes.includes(s));
      const open = picked.filter((s) => !closed(s));
      const name = `Contour ${n}`;
      const make = (ids: string[], dir: number, label: string) => {
        const o = newOp("contour", bit, job, ids, n);
        return { ...o, id: `${o.id}${dir + 1}`, name: label, ofset_dir: dir, ...(dir === 0 ? { through: false, end_depth: Math.min(1.5875, job.stock.thickness), tab_count: 0 } : {}) };
      };
      const groups = [[outers, -1, "outside"], [holes, 1, "holes"], [open, 0, "lines"]] as const;
      const used = groups.filter(([g]) => g.length);
      ops = used.map(([g, dir, what]) => make(g.map((s) => s.id), dir, used.length > 1 ? `${name} ${what}` : name));
      if (holes.length) ops = [...ops.filter((o) => o.ofset_dir !== -1), ...ops.filter((o) => o.ofset_dir === -1)];
    }
    edit((j) => ({ ...j, ops: [...j.ops, ...ops] }));
    // One new toolpath opens on its settings; several (outside, holes, lines) show in the list.
    setOpenOp(ops.length === 1 ? ops[0].id : null);
    setSel(new Set());
  };
  /** A new job that flattens a board: the stock is the board, one Surface toolpath. */
  const startSurfacing = async () => {
    const lib = bits.length ? bits : await toolLib().catch(() => [] as LibTool[]);
    if (!bits.length) setBits(lib);
    const base = { ...blankJob(), ...(p.board ? { stock: { width: p.board.width, height: p.board.depth, thickness: p.board.thick } } : {}) };
    const j = surfaceJob(base, lib);
    if (!j) return setMsg({ level: "error", text: "Surfacing needs a flat bit. Add one in the tool library." });
    show(j);
  };
  const run = async (load: boolean) => {
    if (!job) return;
    setBusy(true);
    setMsg(null);
    try {
      // The library as it is now: another screen or the assistant may have changed a bit's feeds.
      const now = sameLib(bits, await toolLib());
      setBits(now);
      const r = await call<GenResult>("cam_generate", { job: resolveJob(load ? job : atZero(job), now, rules), load });
      setMade({ job, bits: now, rules, r });
      if (load && r.analysis) {
        queue.clear(); // this job takes the place of the files that were loaded
        store.setAnalysis(r.analysis);
        const n = r.toolpaths.filter((t) => t.status === "made").length;
        store.toast("info", `${job.name}: ${n} toolpath${n === 1 ? "" : "s"} loaded. Retract ${fmt(job.retract)} ${u}.`);
        closeCam();
        return;
      }
      setMsg(r.notes.length ? { level: r.toolpaths.some(failedPath) ? "error" : "info", text: r.notes.join("\n") } : { level: "info", text: "Preview ready. The shaded band is what the bit cuts and the thin line is the bit's center." });
    } catch (e) {
      setMsg({ level: "error", text: errText(e) });
    } finally {
      setBusy(false);
    }
  };

  const runAuto = () => {
    if (!job) return;
    const r = autoOps(job, bits, (mm) => `${fmt(mm)} ${u}`);
    if (r.ops.length) {
      edit((j) => ({ ...j, ops: [...j.ops.filter((o) => !o.auto), ...r.ops] }));
      setOpenOp(null);
    }
    setMsg({ level: r.ops.length ? "info" : "error", text: r.notes.join("\n") });
  };
  const depths = useMemo(() => (job ? job.shapes.filter((x) => depthOf(x, job.stock.thickness) !== null).length : 0), [job]);

  const early = job ? freesTooEarly(job.ops, job.stock.thickness) : false;
  const simJob = useMemo(() => (job && mode === "sim" ? resolveJob(job, bits, rules) : null), [job, bits, mode, rules]);
  const opShapes = useMemo(() => new Set(job?.ops.find((o) => o.id === openOp)?.shapes ?? []), [job, openOp]);
  // The open toolpath's holding tabs show on its shapes. "Place tabs" (its Tabs page) makes
  // clicks in the drawing add, slide and remove them. Placing ends when the toolpath closes.
  const setTabEdit = useCallback((on: boolean) => {
    if (on) { setToolRaw("select"); setSel(new Set()); }
    setTabEditRaw(on);
  }, []);
  useEffect(() => setTabEditRaw(false), [openOp, mode, sketching]);
  useEffect(() => { if (tool !== "select") setTabEditRaw(false); }, [tool]);
  const tabLayer = useMemo((): TabLayer | null => {
    const op = job && !sketching && mode === "draw" ? job.ops.find((o) => o.id === openOp) : null;
    if (!job || !op || !usesTabs(op)) return null;
    return {
      shown: tabsOf(op, job),
      length: Number(op.tab_width ?? 0),
      edit: tabEdit,
      onChange: (id, tabs) => edit((j) => ({ ...j, shapes: j.shapes.map((x) => (x.id === id ? { ...x, tabs } : x)) })),
    };
  }, [job, openOp, sketching, mode, tabEdit, edit]);
  const gridChoices = u === "in"
    ? [[1.5875, "1/16 in"], [3.175, "1/8 in"], [6.35, "1/4 in"], [12.7, "1/2 in"], [25.4, "1 in"]] as const
    : [[1, "1 mm"], [2, "2 mm"], [5, "5 mm"], [10, "10 mm"], [25, "25 mm"]] as const;
  // The drawing tools fold away unless asked for, or one is in use (keys still start them).
  const toolHint = tool === "text" ? "Click where the text starts" : tool === "node" ? (editId ? "Drag points or handles · double-click the outline to add a point · Del removes points" : "Click a shape to edit its points") : tool === "line" ? "Click each point · click the first point to close · Enter ends" : "Drag to draw · Shift keeps it square · Alt: no snap · Esc: done";
  const drawOpen = !!view.drawTools || sketching || tool !== "select";
  const gridLabel = gridChoices.find(([g]) => Math.abs(g - view.gridMm) < 1e-6)?.[1] ?? `${fmt(view.gridMm)} ${u}`;

  return (
    <div className="cam-page" hidden={!pg.open} data-cam-page={pg.open ? "" : undefined}>
      <div className="cam-bar">
        <Menu label={<>Job <span className="caret">▼</span></>} className="btn sm" title="New, open and save jobs">
          {(close) => (
            <>
              <MenuItem onClick={() => { close(); openPicker(false); }} hint="DXF, SVG, STEP, .c2d">Import a design as a new job…</MenuItem>
              <MenuItem disabled={!job} onClick={() => { close(); openPicker(true); }} hint="keeps this job's stock">Import into this job…</MenuItem>
              <MenuItem onClick={() => { close(); show(blankJob()); }}>New blank job</MenuItem>
              <MenuItem onClick={() => { close(); show(null); }}>Saved jobs…</MenuItem>
              <MenuItem disabled={!job} onClick={() => { close(); saveAsFile(); }}>Save a copy as a file…</MenuItem>
              <MenuItem onClick={() => { close(); setLibOpen(""); }} hint="bits, feeds per material">Tool library…</MenuItem>
            </>
          )}
        </Menu>
        {job && (
          <>
            <button className="btn sm cam-import" onClick={() => openPicker(true)} title={`Import a ${IMPORT_KINDS} design into this job. Keeps the job's stock and toolpaths. You can also drop the file on the window. A STEP named stock.step sets the stock size and paint instead.`}>
              <svg width="16" height="16" viewBox="0 0 22 22">{IMPORT_ICON}</svg>Import
            </button>
            <input className="input cam-name" value={job.name} onChange={(e) => edit((j) => ({ ...j, name: e.target.value }), "name")} aria-label="Job name" />
            <span className={`cam-saved small ${saved ?? ""}`}>{saved === "saving" ? "Saving…" : saved === "saved" ? "Saved" : saved === "error" ? "Not saved" : ""}</span>
            {stepUp && stepSrc && (
              <Menu label={<>Top side {stepUp.toUpperCase()} <span className="caret">▼</span></>} className="btn sm ghost" title="Which side of the STEP part faces the spindle. Choosing another reads the part again: what was drawn and the toolpaths made so far are dropped. Undo brings them back.">
                {(close) => (
                  <>
                    {["+z", "-z", "+y", "-y", "+x", "-x"].map((s) => <MenuItem key={s} checked={s === stepUp} onClick={() => { close(); if (s !== stepUp) turnStep(s); }}>{s.toUpperCase()} side up</MenuItem>)}
                  </>
                )}
              </Menu>
            )}
            <div className="cam-bar-group">
              <button className="btn sm icon ghost" disabled={!h.canUndo} onClick={h.undo} title="Undo (Ctrl+Z)">↶</button>
              <button className="btn sm icon ghost" disabled={!h.canRedo} onClick={h.redo} title="Redo (Ctrl+Y)">↷</button>
            </div>
            <div className="cam-bar-group">
              <button className={`btn sm ${view.snap ? "on" : "ghost"}`} onClick={() => setView({ snap: !view.snap })} title="Snap moves to the grid (hold Alt to move freely)">Snap</button>
              <Menu label={<>Grid {gridLabel} <span className="caret">▼</span></>} className="btn sm ghost" title="Grid size">
                {(close) => (
                  <>
                    {gridChoices.map(([g, l]) => <MenuItem key={l} checked={Math.abs(g - view.gridMm) < 1e-6} onClick={() => { close(); setView({ gridMm: g }); }}>{l}</MenuItem>)}
                    <MenuItem checked={view.showGrid} onClick={() => { close(); setView({ showGrid: !view.showGrid }); }}>Show grid</MenuItem>
                  </>
                )}
              </Menu>
              <button className="btn sm ghost" onClick={() => canvas.current?.fit()} title="Fit the drawing (F)">Fit</button>
            </div>
            <span className="grow" />
            <div className="seg cam-mode" role="group" aria-label="View">
              <button className={mode === "draw" ? "on" : ""} onClick={() => setMode("draw")} title="The drawing and toolpaths, from above">Drawing</button>
              <button className={mode === "sim" ? "on" : ""} disabled={!job.ops.some((o) => o.enabled)} onClick={() => setMode("sim")} title="The finished part in 3D: every checked toolpath cut into the stock">3D result</button>
            </div>
            <button className="btn sm" disabled={busy || mode === "sim"} onClick={() => run(false)} title="Show each toolpath's cut on the drawing">Preview</button>
            <div className="cam-send">
              <button className="btn sm primary" disabled={busy || !job.ops.some((o) => o.enabled)} onClick={() => run(true)} title="Make the G-code and load it on the Machine page">Send to machine</button>
              {early && job.ops.some((o) => o.enabled) && <span className="cam-send-note warn">Check the order</span>}
            </div>
          </>
        )}
      </div>

      {!job ? (
        <JobList units={u} saver={saver} msg={msg} onMsg={setMsg} onOpen={show} onNew={() => { show(blankJob()); setView({ drawTools: true }); }} onDrawing={() => openPicker(false)} onSurface={startSurfacing} active={pg.open} />
      ) : (
        <div className="cam-main">
          <div className="cam-center">
            {sketching && sketch && solved && (
              <SketchBar units={u} tool={skTool} setTool={setSkTool} opts={skOpts} setOpts={setSkOpts} solved={solved} sketch={sketch} hasSel={[...skSel].some((k) => k.startsWith("e:"))} onConstrain={onConstrain} onConstruction={skConstruction} onFinish={finishSketch} />
            )}
            <div className="cam-canvas-row">
            <div className="cam-rail" role="toolbar" aria-label="Drawing tools">
              {(() => {
                const pickOn = sketching ? skTool === null : tool === "select";
                return (
                  <button className={`cam-tool${pickOn ? " on" : ""}`} onClick={() => (sketching ? setSkTool(null) : setTool("select"))} title={sketching ? "Pick and drag sketch lines and points (V)" : "Pick and move shapes (V)"} aria-pressed={pickOn}>
                    <svg width="22" height="22" viewBox="0 0 22 22">{PICK_ICON}</svg>
                  </button>
                );
              })()}
              <button className="cam-tool import" onClick={() => openPicker(true)} title={`Import a design (${IMPORT_KINDS})`}>
                <svg width="22" height="22" viewBox="0 0 22 22">{IMPORT_ICON}</svg>
              </button>
              <button className={`cam-tool${drawOpen ? " open" : ""}`} onClick={() => { if (drawOpen) { finishSketch(); setToolRaw("select"); setEditId(null); } setView({ drawTools: !drawOpen }); }} title={drawOpen ? "Fold the drawing tools away" : "Draw: sketch, text, shapes and point editing"} aria-expanded={drawOpen}>
                <svg width="22" height="22" viewBox="0 0 22 22">{DRAW_ICON}</svg>
              </button>
              {drawOpen && (
                <>
                <div className="cam-rail-sep" title="Sketch tools: draw roughly, then add dimensions and constraints">Sketch</div>
                {SK_TOOLS.map((x) => {
                  const on = sketching && (skTool === x.t || familyOf(skTool) === x.t);
                  return (
                    <button key={x.t} className={`cam-tool sk${on ? " on" : ""}`} onClick={() => sketchWith(x.t)} title={x.key ? `${x.label} (${x.key})` : x.label} aria-pressed={on}>
                      <svg width="22" height="22" viewBox="0 0 22 22">{x.icon}</svg>
                    </button>
                  );
                })}
                <div className="cam-rail-sep" title="Plain shapes and imported outlines">Other</div>
                {TOOLS.map((x) => (
                  <button key={x.t} className={`cam-tool${!sketching && tool === x.t ? " on" : ""}`} onClick={() => setTool(x.t)} title={x.key ? `${x.label} (${x.key})` : x.label} aria-pressed={!sketching && tool === x.t}>
                    <svg width="22" height="22" viewBox="0 0 22 22">{x.icon}</svg>
                  </button>
                ))}
                </>
              )}
              {!sketching && tool === "polygon" && (
                <div className="cam-rail-opts">
                  <label title="Sides">
                    <span>Sides</span>
                    <input className="input" type="number" min={3} max={64} value={toolOpts.sides} onChange={(e) => setToolOpts({ ...toolOpts, sides: Math.max(3, Math.min(64, Number(e.target.value) || 3)) })} />
                  </label>
                  <label title="Star: inner points as % of the outer size (0 = plain polygon)">
                    <span>Star %</span>
                    <input className="input" type="number" min={0} max={95} step={5} value={Math.round(toolOpts.star * 100)} onChange={(e) => setToolOpts({ ...toolOpts, star: Math.max(0, Math.min(95, Number(e.target.value) || 0)) / 100 })} />
                  </label>
                </div>
              )}
            </div>
            {simJob && <CamSim job={simJob} wood={p.wood ?? "pine"} paint={p.paint} onMsg={setMsg} />}
            <CamCanvas
              ref={canvas}
              job={job}
              fitKey={seq}
              units={u}
              view={view}
              sel={sel}
              setSel={setSel}
              highlight={opShapes}
              preview={preview}
              onMove={(ids, dx, dy) => moveSel(ids, dx, dy)}
              onCursor={setCursor}
              pad={CANVAS_PAD}
              tool={tool}
              toolOpts={toolOpts}
              onDraw={onDraw}
              editId={editId}
              onEdit={startEdit}
              nodeSel={nodeSel}
              setNodeSel={setNodeSel}
              onPath={onPath}
              tabs={tabLayer}
              sk={sketching && sketch && solved ? { sketch, solved, tool: skTool, setTool: setSkTool, opts: skOpts, sel: skSel, setSel: setSkSel, onChange: setSketch, onMsg: skMsg, onHint: setSkHint, units: u, grid: view.gridMm || 5, snap: view.snap } : null}
            />
            {!job.shapes.length && !drawOpen && mode === "draw" && !job.ops.some((o) => kindOf(o.type) === "surface") && (
              <div className="cam-empty">
                <div className="cam-empty-card">
                  <div className="row tight">
                    <button className="btn lg" onClick={() => openPicker(true)} title={`${IMPORT_KINDS}, or drop the file here. A STEP named stock.step sets the stock.`}>
                      <svg width="18" height="18" viewBox="0 0 22 22">{IMPORT_ICON}</svg>Import a design
                    </button>
                    <button className="btn lg" onClick={() => setView({ drawTools: true })} title="Open the sketch and shape tools">
                      <svg width="18" height="18" viewBox="0 0 22 22">{DRAW_ICON}</svg>Start drawing
                    </button>
                    <button className="btn lg" onClick={() => addOp("surface")} title="Flatten the top of the stock: set its size under Job setup">
                      <svg width="18" height="18" viewBox="0 0 22 22">{SURFACE_ICON}</svg>Surface the stock
                    </button>
                  </div>
                  <span className="muted small">or drop a DXF, SVG, STEP or .c2d file here</span>
                </div>
              </div>
            )}
            </div>
            <div className={`cam-float-bottom${mode === "sim" ? " sim" : ""}`}>
              {cursor && <span className="cam-pos mono">X {fmt(cursor[0])}  Y {fmt(cursor[1])} {u}</span>}
              {(sketching ? skHint : tool !== "select" ? toolHint : "") && <span className="cam-hint small">{sketching ? skHint : toolHint}</span>}
              {msg && (
                <span className={`cam-msg small ${msg.level === "error" ? "err" : ""}`}>
                  <span className="grow">{msg.text}</span>
                  <button className="btn xs ghost icon" onClick={() => setMsg(null)} aria-label="Dismiss">✕</button>
                </span>
              )}
            </div>
          </div>
          <OpsPanel
            units={u}
            job={job}
            bits={bits}
            sel={sel}
            openOp={sketching ? null : openOp}
            setOpenOp={setOpenOp}
            tabEdit={tabEdit}
            setTabEdit={setTabEdit}
            preview={preview}
            change={edit}
            onAdd={addOp}
            onAuto={runAuto}
            depths={depths}
            onEditBits={(id) => setLibOpen(id ?? "")}
            paint={p.paint}
            onPaint={p.onPaint}
            onMsg={setMsg}
            top={sketching && sketch && solved ? <SketchCard units={u} sketch={sketch} solved={solved} sel={skSel} setSel={setSkSel} onChange={setSketch} onMsg={skMsg} /> : <ShapePanel onSketch={() => sketchWith(null)} units={u} job={job} sel={sel} change={edit} onDuplicate={duplicateSel} onDelete={deleteSel} tool={tool} editId={editId} nodeSel={nodeSel} setNodeSel={setNodeSel} onEditPoints={startEdit} onDone={() => setTool("select")} onPath={onPath} setSel={setSel} onMsg={setMsg} />}
            onUsePicked={(id) => { const s = [...sel]; edit((j) => ({ ...j, ops: j.ops.map((o) => (o.id === id ? { ...o, shapes: s } : o)) })); setSel(new Set()); }}
          />
        </div>
      )}

      {libOpen !== undefined && (
        <ToolLibrary
          units={u}
          material={job?.material || ""}
          focus={libOpen || undefined}
          onClose={() => { setLibOpen(undefined); toolLib().then((lib) => setBits((b) => sameLib(b, lib))).catch(() => {}); }}
          onSaved={setBits}
        />
      )}
      <input
        ref={fileRef}
        type="file"
        accept={DRAWING_EXT.map((e) => "." + e).join(",")}
        hidden
        onChange={async (e) => {
          const f = e.target.files?.[0];
          e.target.value = "";
          if (!f) return;
          try {
            if (isStockStep(f.name)) return await stockStep(f.name, new Uint8Array(await f.arrayBuffer()));
            got(await camRead(f), importMode.current);
          } catch (er) {
            setMsg({ level: "error", text: errText(er) });
          }
        }}
      />
    </div>
  );
}

// ---------------------------------------------------------------- start screen: saved jobs

function JobList(p: { units: Units; saver: JobSaver; msg: Msg; onMsg: (m: Msg) => void; active: boolean; onOpen: (j: CamJob, from?: { file: string; stamp: string }) => void; onNew: () => void; onDrawing: () => void; onSurface: () => void }) {
  const [list, setList] = useState<SavedJob[] | null>(null);
  const [old, setOld] = useState<CamJob | null>(null);
  const { onMsg } = p;
  const refresh = useCallback(() => {
    camJobsList().then(setList).catch((e) => { setList([]); onMsg({ level: "error", text: errText(e) }); });
    call<CamJob | null>("cam_last").then(setOld).catch(() => {});
  }, [onMsg]);
  useEffect(() => {
    if (!p.active) return;
    refresh();
    // The job that was just left saves itself now, and other screens save theirs.
    return transport.onEvent((e) => e.type === "cam_saved" && refresh());
  }, [p.active, refresh]);
  const fmt = (mm: number) => +fromMm(mm, p.units).toFixed(p.units === "in" ? 2 : 0);
  const when = (s: number) => new Date(s * 1000).toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
  const open = async (f: string) => {
    try {
      await p.saver.flush();
      const r = await camJobOpen(f);
      p.onOpen(r.job, { file: f, stamp: r.stamp });
    } catch (e) {
      onMsg({ level: "error", text: errText(e) });
    }
  };
  const del = async (j: SavedJob) => {
    if (!(await confirmDialog({ title: `Delete "${j.name}"?`, body: <p>The saved job is removed. G-code already made from it is not touched.</p>, confirmLabel: "Delete", tone: "danger" }))) return;
    p.saver.forget(j.file);
    await p.saver.flush();
    await camJobDelete(j.file).catch((e) => onMsg({ level: "error", text: errText(e) }));
    refresh();
  };
  /** Two jobs of one name are told apart by the number in their files' names. */
  const title = (j: SavedJob) => {
    const n = / \(\d+\)\.gcam$/.exec(j.file)?.[0].slice(0, -5) ?? "";
    return n && !j.name.endsWith(n) && list?.some((o) => o !== j && o.name === j.name) ? j.name + n : j.name || j.file;
  };
  return (
    <div className="cam-start">
      <div className="cam-start-actions">
        <button className="cam-start-card import" onClick={p.onDrawing} title={`${IMPORT_KINDS}. You can also drop the file on the window. A STEP named stock.step sets the stock and its paint.`}>
          <svg width="26" height="26" viewBox="0 0 22 22">{IMPORT_ICON}</svg>
          <span><strong>Import a design</strong><span className="muted small">DXF, SVG, STEP or .c2d, or drop a file</span></span>
        </button>
        <button className="cam-start-card" onClick={p.onNew} title="A blank stock with the sketch and shape tools open">
          <svg width="26" height="26" viewBox="0 0 22 22">{DRAW_ICON}</svg>
          <span><strong>New drawing</strong><span className="muted small">Sketch, text and shapes</span></span>
        </button>
        <button className="cam-start-card" onClick={p.onSurface} title="Flatten the top of a board. Its size is typed in, or measured on the Machine page (Tools, Surface a board).">
          <svg width="26" height="26" viewBox="0 0 22 22">{SURFACE_ICON}</svg>
          <span><strong>Surface a board</strong><span className="muted small">Flatten the top, edge to edge</span></span>
        </button>
      </div>
      <div className="cam-start-head">
        <h2>Saved jobs</h2>
      </div>
      <p className="muted small">Jobs save themselves as you work. Click one to keep editing it.</p>
      {p.msg && <div className={p.msg.level === "error" ? "cam-err small" : "muted small"} role="status">{p.msg.text}</div>}
      <div className="cam-jobs">
        {list?.map((j) => (
          <div key={j.file} className="cam-job" role="button" tabIndex={0} onClick={() => open(j.file)} onKeyDown={(e) => e.key === "Enter" && e.target === e.currentTarget && open(j.file)}>
            <strong className="cam-job-name">{title(j)}</strong>
            <span className="muted small">{when(j.modified)}</span>
            <span className="muted small">
              {j.stock ? `${fmt(j.stock.width)} × ${fmt(j.stock.height)} ${p.units} · ` : ""}{counted(j.shapes, "shape")} · {counted(j.ops, "toolpath")}
            </span>
            <button className="btn xs ghost cam-job-del" onClick={(e) => { e.stopPropagation(); del(j); }} title="Delete this job">✕</button>
          </div>
        ))}
        {list && !list.length && old && (
          <div className="cam-job" role="button" tabIndex={0} onClick={() => p.onOpen(old)}>
            <strong className="cam-job-name">{old.name}</strong>
            <span className="muted small">Your last CAM job from before jobs were saved</span>
          </div>
        )}
        {list && !list.length && !old && <div className="muted">No saved jobs yet.</div>}
      </div>
    </div>
  );
}
