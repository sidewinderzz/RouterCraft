import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { applyTheme } from "./theme";
import { api, call, callDesktop, errText, type UpdateState, isTauri, localFiles, remoteHost, type HeightmapResult } from "./api/backend";
import { Banners } from "./components/Banners";
import type { Screw, ScrewHit, ToolInfo } from "./api/types";
import { act, store, useMachine } from "./api/useMachine";
import type { MachineHandle } from "./api/useMachine";
import { bedInWork, overrun, reachInWork, sameSize, sizeOf, stillThere } from "./bed";
import { fmtLen } from "./format";
import { jobUnderWay } from "./keys";
import { machineKind } from "./machines";
import { usePrefs } from "./prefs";
import { segmentsThroughLine, toViewPath } from "./viewer/path";
import { jobStock, stockPoints, zeroPlan, type Corner } from "./stock";
import { JobStockContext, type JobStock } from "./jobstock";
import type { ScrewMark, Vec3 as V3 } from "./viewer/scene";
import { Viewer } from "./viewer/Viewer";
import { applyHeightmap, maxTextureSide, type StockSync, type StockView } from "./viewer/heightmap";
import { TopBar } from "./components/TopBar";
import { DroPanel } from "./components/DroPanel";
import { JogPanel } from "./components/JogPanel";
import { probeTool, probeValues } from "./components/ProbePanel";
import { MacrosPanel, runMacro } from "./components/MacrosPanel";
import { useMacroList } from "./components/macroStore";
import { JobPanel } from "./components/JobPanel";
import { JobStrip } from "./components/JobStrip";
import { Boundary } from "./components/Boundary";
import { ToolsPanel } from "./components/ToolsPanel";
import { ConsolePanel } from "./components/ConsolePanel";
import { SettingsDialog } from "./components/SettingsDialog";
import { FirstSetup } from "./components/MachineSetup";
import { ConfirmHost, confirmDialog } from "./components/ui";
import { ShortcutsDialog, useShortcuts } from "./components/Shortcuts";
import { UpdateDialog } from "./components/UpdateDialog";
import { CamPage } from "./cam/CamPage";
import { CAM_EXT, camRead, openCam, useCamPage } from "./cam/model";
import { GCODE_EXT, isStockStep, queue, readBatch } from "./components/jobQueue";
import { hasContext, summary } from "./project/sort";
import { project, useProject } from "./project/store";
import { NotesPage } from "./project/ProjectPanel";
import { readStockStep, withStep } from "./stockStep";
import { offerButton } from "./update";

const ext = (n: string) => (/\.([^.\\/]+)$/.exec(n)?.[1] ?? "").toLowerCase();

/** The same object for as long as its contents are the same (every report brings a new one). */
function useSame<T>(v: T): T {
  const ref = useRef(v);
  if (JSON.stringify(ref.current) !== JSON.stringify(v)) ref.current = v;
  return ref.current;
}

export default function App() {
  const m = useMachine();
  const camPage = useCamPage();
  // Three pages, one at a time: Machine, CAM, and Notes while a project zip is open.
  const proj = useProject();
  const onNotes = !!proj.project && proj.open;
  useEffect(() => {
    if (camPage.open) project.toggle(false);
  }, [camPage.open, camPage.seq]);
  const [prefs, setPrefs, prefsLoaded] = usePrefs();
  useLayoutEffect(() => applyTheme(prefs.theme, prefs.accent), [prefs.theme, prefs.accent]);
  const setPrefsRef = useRef(setPrefs);
  setPrefsRef.current = setPrefs;
  const units = prefs.units;
  const camRules = useMemo(() => ({ finishOnce: prefs.finishOnce }), [prefs.finishOnce]);
  const [showSettings, setShowSettings] = useState(false);
  // The first start asks what machine this is. "Not now" keeps it closed until the next start.
  const [setupLater, setSetupLater] = useState(false);
  const askSetup = prefsLoaded && !prefs.machineSetup && !setupLater;
  const [dragOver, setDragOver] = useState(false);
  const [tools, setTools] = useState<ToolInfo[]>([]);
  const [screws, setScrews] = useState<Screw[]>([]);
  const [hits, setHits] = useState<ScrewHit[]>([]);
  const [jobShift, setJobShift] = useState<{ dx: number; dy: number } | null>(null);
  const [hitWarnings, setHitWarnings] = useState<string[]>([]);
  const [stockView, setStockView] = useState<StockView | null>(null);
  const [stockBusy, setStockBusy] = useState(false);
  const [previewLine, setPreviewLine] = useState<number | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const linkUp = m.linkUp;
  /** not "late" either: what is sent now arrives */
  const answering = m.link === "open";

  const macroList = useMacroList();
  const menuMacros = useMemo(() => prefs.menuMacros.map((n) => macroList.find((x) => x.name === n)).filter((x): x is NonNullable<typeof x> => !!x), [prefs.menuMacros, macroList]);
  const [showKeys, setShowKeys] = useState(false);
  useShortcuts(m, prefs, () => setShowKeys(true));

  // The desktop program's updater: "Restart to update" when a new version is in place, or a window
  // about one that can be had.
  const [update, setUpdate] = useState<UpdateState | null>(null);
  const [showUpdate, setShowUpdate] = useState(false);
  const loading = update?.state === "loading";
  useEffect(() => {
    if (!isTauri) return;
    const ask = () => callDesktop<typeof update>("update_poll").then(setUpdate, () => {});
    ask();
    const t = window.setInterval(ask, loading ? 400 : 3000);
    return () => window.clearInterval(t);
  }, [loading]);
  // A version that was taken back takes its window with it.
  const offered = !!update?.offer;
  useEffect(() => setShowUpdate((on) => on && offered), [offered]);
  const { analysis, status, job } = m;

  // ---------------------------------------------------------------- backend lists
  useEffect(() => {
    if (linkUp) m.act("Load screws", api.screwsList).then((s) => s && setScrews(s));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [linkUp]);
  // Plug-ins are files somebody drops in a folder: opening the Tools tab looks again.
  const onTools = prefs.rightTab === "tools";
  useEffect(() => {
    if (linkUp) m.act("Load tools", api.toolsList).then((t) => t && setTools(t));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [linkUp, onTools]);

  const onScrews = useCallback(async (next: Screw[]) => {
    setScrews(next);
    try {
      const saved = await api.screwsSet(next);
      if (Array.isArray(saved)) setScrews(saved);
    } catch (e) {
      store.toast("error", `Save screws: ${errText(e)}`);
    }
  }, []);

  // ---------------------------------------------------------------- opening files
  const loadText = useCallback(
    async (name: string, text: string) => {
      const a = await act(`Open ${name}`, () => api.loadJob(name, text));
      if (a) {
        queue.clear();
        store.setAnalysis(a);
      }
    },
    [],
  );
  const openPath = useCallback(
    async (path: string) => {
      if (CAM_EXT.includes(ext(path))) {
        const o = await act("Open drawing", () => camRead(path));
        if (o) openCam(o);
        return;
      }
      const a = await act("Open file", () => (ext(path) === "c2d" ? api.c2dExtract(path) : api.openPath(path)));
      if (a) {
        queue.clear();
        store.setAnalysis(a);
      }
    },
    [],
  );
  /** Several G-code files, or a zip of them: run one after another (see jobQueue.ts). */
  const openBatch = useCallback(async (files: { name: string; bytes: Uint8Array }[]) => {
    try {
      const { items, stock, project: pr } = await readBatch(files);
      // RouterCraft refuses to swap a job that is running; the list it came from must stay as well.
      if (items.length && jobUnderWay(store.get().job.state)) return store.toast("error", "Stop the running job before opening other files.");
      let stockNote = "";
      if (stock) {
        try {
          const r = await readStockStep(stock.name, stock.bytes);
          setPrefsRef.current((p) => ({ stock: { ...p.stock, paint: withStep(p.stock.paint, r.step) } }));
          stockNote = ` Stock paint: ${r.notes.join(" ")}`;
        } catch (e) {
          store.toast("error", `${stock.name}: ${errText(e)}`);
        }
      }
      // A zip with notes or other files is a project: keep it open beside the jobs.
      if (hasContext(pr)) project.set(pr);
      if (!items.length && !stock && !hasContext(pr)) return store.toast("error", "No G-code files in that.");
      if (files.length > 1 || hasContext(pr) || stock || pr.warnings.length) store.toast(pr.warnings.length ? "error" : "info", summary(pr) + stockNote + (pr.warnings.length ? ` ${pr.warnings.join(" ")}` : ""));
      if (!items.length) return;
      await queue.start(items);
    } catch (e) {
      store.toast("error", `Open files: ${errText(e)}`);
    }
  }, []);
  const isBatch = (names: string[]) => names.length > 1 || ext(names[0] ?? "") === "zip" || names.some(isStockStep) || names.some((n) => /\.(md|markdown)$/i.test(n));
  const openPaths = useCallback(
    async (paths: string[]) => {
      if (!isBatch(paths)) return paths[0] && openPath(paths[0]);
      const r = await act("Read files", () => call<{ name: string; b64: string }[]>("read_files", { paths }));
      if (r) openBatch(r.map((f) => ({ name: f.name, bytes: Uint8Array.from(atob(f.b64), (c) => c.charCodeAt(0)) })));
    },
    [openPath, openBatch],
  );
  const openBrowserFile = useCallback(
    async (f: File) => {
      if (CAM_EXT.includes(ext(f.name))) {
        const o = await act(`Open ${f.name}`, () => camRead(f));
        if (o) openCam(o);
        return;
      }
      if (ext(f.name) === "c2d") {
        const bytes = new Uint8Array(await f.arrayBuffer());
        let bin = "";
        for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
        const a = await act(`Open ${f.name}`, () => api.c2dOpenBytes(f.name, btoa(bin)));
        if (a) {
          queue.clear();
          store.setAnalysis(a);
        }
        return;
      }
      if (f.size > 60 * 1024 * 1024) {
        store.toast("error", `${f.name} is larger than 60 MB`);
        return;
      }
      loadText(f.name, await f.text());
    },
    [loadText],
  );
  const openBrowserFiles = useCallback(
    async (fl: File[]) => {
      if (!isBatch(fl.map((f) => f.name))) return fl[0] && openBrowserFile(fl[0]);
      openBatch(await Promise.all(fl.map(async (f) => ({ name: f.name, bytes: new Uint8Array(await f.arrayBuffer()) }))));
    },
    [openBatch, openBrowserFile],
  );
  const openDialog = useCallback(async () => {
    if (!localFiles) {
      fileInput.current?.click();
      return;
    }
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const r = await open({
        multiple: true,
        title: "Open job",
        filters: [
          { name: "G-code, Carbide Create and drawings", extensions: [...GCODE_EXT, "zip", "c2d", ...CAM_EXT, "md"] },
          { name: "All files", extensions: ["*"] },
        ],
      });
      if (typeof r === "string") openPath(r);
      else if (Array.isArray(r) && r.length) openPaths(r);
    } catch (e) {
      store.toast("error", `Open file: ${e}`);
    }
  }, [openPath, openPaths]);

  // Drag and drop: Tauri hands us paths, a browser hands us File objects.
  useEffect(() => {
    if (isTauri) {
      let un: (() => void) | undefined;
      let dead = false;
      import("@tauri-apps/api/webview").then(({ getCurrentWebview }) =>
        getCurrentWebview()
          .onDragDropEvent((e) => {
            const p = e.payload;
            if (p.type === "enter" || p.type === "over") setDragOver(true);
            else if (p.type === "leave") setDragOver(false);
            else if (p.type === "drop") {
              setDragOver(false);
              // RouterCraft on another computer can't read this PC's paths. The Open button sends the file itself.
              if (remoteHost) store.toast("info", `Connected to RouterCraft on ${remoteHost}: use Open (Ctrl+O) to send a file to it.`);
              else if (p.paths.length) openPaths(p.paths);
            }
          })
          .then((f) => (dead ? f() : (un = f))),
      );
      return () => {
        dead = true;
        un?.();
      };
    }
    const over = (e: DragEvent) => {
      if (!e.dataTransfer?.types.includes("Files")) return;
      e.preventDefault();
      setDragOver(true);
    };
    const leave = (e: DragEvent) => e.relatedTarget === null && setDragOver(false);
    const drop = (e: DragEvent) => {
      e.preventDefault();
      setDragOver(false);
      const fl = Array.from(e.dataTransfer?.files ?? []);
      if (fl.length) openBrowserFiles(fl);
    };
    window.addEventListener("dragover", over);
    window.addEventListener("dragleave", leave);
    window.addEventListener("drop", drop);
    return () => {
      window.removeEventListener("dragover", over);
      window.removeEventListener("dragleave", leave);
      window.removeEventListener("drop", drop);
    };
  }, [openBrowserFiles, openPaths]);

  // ---------------------------------------------------------------- geometry
  const path = useMemo(() => (analysis ? toViewPath(analysis) : null), [analysis]);
  const wp = status?.wpos;
  const toolPos = useMemo<V3>(() => ({ x: wp?.[0] ?? 0, y: wp?.[1] ?? 0, z: wp?.[2] ?? 0 }), [wp?.[0], wp?.[1], wp?.[2]]); // eslint-disable-line react-hooks/exhaustive-deps
  // Work offset only changes when zero is set; keep the same object between reports.
  const wcoKey = m.connected && status ? status.wco.map((v) => v.toFixed(2)).join(",") : "";
  const wco = useMemo<V3 | null>(() => {
    if (!wcoKey) return null;
    const [x, y, z] = wcoKey.split(",").map(Number);
    return { x, y, z };
  }, [wcoKey]);

  // A check goes through every line too, but cuts nothing.
  const showProgress = job.state !== "none" && job.state !== "loaded" && !job.check_mode;
  const doneSegment = path && showProgress ? segmentsThroughLine(path, job.acked) : 0;

  // The bed: as big as the connected machine says it is, or as typed in Settings. The last
  // machine's size is kept for when there is none to ask.
  const range = useSame(m.connected ? m.safety?.range ?? null : null);
  const noHome = m.connected && !!m.safety?.no_home;
  const told = useMemo(() => sizeOf(range), [range]);
  const bedSize = told && !prefs.bedByHand ? told : prefs.envelope;
  const keepSize = !!told && prefsLoaded && !prefs.bedByHand && m.connection.port !== "SIMULATOR" && !sameSize(told, prefs.envelope);
  useEffect(() => {
    if (keepSize && told) setPrefs({ envelope: told });
  }, [keepSize, told, setPrefs]);
  const bedBox = useMemo(() => bedInWork(bedSize, range, wco, noHome), [bedSize, range, wco, noHome]);
  const reach = useMemo(() => reachInWork(range, wco, noHome), [range, wco, noHome]);

  const fitWarning = useMemo(() => {
    const over = path?.allBounds && reach ? overrun(path.allBounds, reach) : [];
    return over.length ? `From the current zero this job runs past the machine's travel: ${over.map((o) => `${o.end} by ${fmtLen(o.mm, units)}`).join(", ")}.` : null;
  }, [path, reach, units]);

  // ---------------------------------------------------------------- screw check (Rust)
  useEffect(() => {
    if (!analysis || !screws.length || !wco || !linkUp) {
      setHits([]);
      setHitWarnings([]);
      return;
    }
    const t = window.setTimeout(async () => {
      try {
        const r = await api.toolRun("screw_check", { bit_dia: prefs.bitDiaMm, head_dia: prefs.headDiaMm, extra: prefs.extraMm, ...(jobShift ? { shift: [jobShift.dx, jobShift.dy] } : {}) });
        const h = ((r.data as { hits?: ScrewHit[] } | undefined)?.hits ?? []) as ScrewHit[];
        setHits(h);
        setHitWarnings(r.warnings);
      } catch {
        setHits([]);
        setHitWarnings([]);
      }
    }, 250);
    return () => window.clearTimeout(t);
  }, [analysis, screws, wco, m.safety?.place, prefs.bitDiaMm, prefs.headDiaMm, prefs.extraMm, linkUp, jobShift]);

  const screwMarks = useMemo<ScrewMark[]>(() => {
    if (!wco) return [];
    return screws.filter((s) => stillThere(s, m.safety)).map((s) => {
      const head = s.dia && s.dia > 0 ? s.dia : prefs.headDiaMm;
      return { x: s.mx - wco.x, y: s.my - wco.y, z: s.mz - wco.z, radius: head / 2, keepOut: (prefs.bitDiaMm + head) / 2 + prefs.extraMm, hit: hits.some((h) => h.screw_id === s.id) };
    });
  }, [screws, wco, prefs.bitDiaMm, prefs.headDiaMm, prefs.extraMm, hits, m.safety]);
  const lostScrews = screws.filter((s) => !stillThere(s, m.safety)).length;
  const screwNote = lostScrews
    ? `${lostScrews === 1 ? "A screw is" : `${lostScrews} screws are`} marked from before the machine ${m.safety?.no_home ? "lost its position" : "was homed"}. This job isn't checked against ${lostScrews === 1 ? "it" : "them"}: mark ${lostScrews === 1 ? "it" : "them"} again under Tools, Screws and clamps.`
    : null;

  const hitWarning = hits.length
    ? hitWarnings.length
      ? hitWarnings.join(" ")
      : `This job runs into ${hits.map((h) => `${screws.find((s) => s.id === h.screw_id)?.label ?? "a screw"} (line ${h.line.toLocaleString("en-US")})`).join(", ")}.`
    : null;

  // ---------------------------------------------------------------- material removal (Rust heightmap)
  const running = job.state === "running" && !job.check_mode;
  const uptoLine = showProgress ? job.acked : previewLine;
  const hmReq = useRef(0);
  const hmBusy = useRef(false);
  // What the backend last sent us (so it can send only what changed) and our copy of it.
  const hmHave = useRef<StockSync | null>(null);
  const hmView = useRef<StockView | null>(null);
  const hmWarned = useRef("");
  // The job's own stock (from the file) wins; the custom stock is for plain G-code, or when
  // overridden for this job. The override resets when another file is opened.
  const [stockOverride, setStockOverride] = useState(false);
  useEffect(() => setStockOverride(false), [analysis?.name]);
  const fileStock = analysis?.stock ?? null;
  const fileKey = JSON.stringify(fileStock);
  const js = useMemo(() => jobStock(prefs.stock, fileStock, stockOverride), [prefs.stock, fileKey, stockOverride]); // eslint-disable-line react-hooks/exhaustive-deps
  const stock = js.box;
  const zeroAtCorner = ((prefs.toolInputs.probe_xyz?.corner as Corner | undefined) ?? "front-left") as Corner;
  const jobStockCtx: JobStock = useMemo(
    () => ({
      box: js.box,
      source: js.source,
      file: fileStock,
      override: stockOverride,
      setOverride: setStockOverride,
      corner: zeroAtCorner,
      setCorner: (c: Corner) => setPrefs((p) => ({ toolInputs: { ...p.toolInputs, probe_xyz: { ...p.toolInputs.probe_xyz, corner: c } } })),
      ...zeroPlan(js.box, js.source, zeroAtCorner),
    }),
    [js, fileKey, stockOverride, zeroAtCorner], // eslint-disable-line react-hooks/exhaustive-deps
  );
  // The phone pendant runs Probe XYZ / Probe Z, zeroes and goes to stock corners with exactly
  // what this screen would use: send it the stock corners, the zero shift and the probe values.
  const pendantCtx = JSON.stringify({
    points: stockPoints(js.box).map(({ id, label, x, y }) => ({ id, label, x, y })),
    shift: jobStockCtx.shift,
    blocked: jobStockCtx.blocked,
    probe: Object.fromEntries((["probe_xyz", "probe_z"] as const).map((id) => {
      const t = probeTool(tools, id);
      const v: Record<string, unknown> = probeValues(t, prefs);
      if (id === "probe_xyz" && jobStockCtx.shift && jobStockCtx.shift.corner === v.corner) Object.assign(v, { zero_x: jobStockCtx.shift.x, zero_y: jobStockCtx.shift.y });
      return [id, v];
    })),
  });
  useEffect(() => {
    if (answering) call("pendant_context", JSON.parse(pendantCtx)).catch(() => {});
  }, [pendantCtx, answering]);
  // Stock-top floor for Z down jogs (Settings, Safety). Over the stock from Stock setup, or over
  // the open job's area, or anywhere when neither is known. Z0 when the stock isn't set up.
  const floorKey = JSON.stringify(
    !prefs.jogFloor
      ? { off: true }
      : stock
        ? { z: stock.top, area: [stock.x0, stock.y0, stock.x0 + stock.width, stock.y0 + stock.depth] }
        : analysis?.bounds
          ? { z: 0, area: [analysis.bounds.min[0] - 3, analysis.bounds.min[1] - 3, analysis.bounds.max[0] + 3, analysis.bounds.max[1] + 3] }
          : { z: 0 },
  );
  useEffect(() => {
    if (m.connected && answering) call("jog_floor", JSON.parse(floorKey)).catch(() => {});
  }, [floorKey, m.connected, answering]);
  const fetchHeightmap = useCallback(
    async (upto: number | null) => {
      if (!analysis) return;
      const id = ++hmReq.current;
      hmBusy.current = true;
      setStockBusy(true);
      try {
        const r = (await api.toolRun("heightmap", {
          bit_dia: prefs.bitDiaMm,
          bit_type: prefs.bitType,
          // The backend picks the grid spacing (finest it can within its node budget); the
          // grid must fit in one GPU texture.
          max_side: maxTextureSide(),
          upto_line: upto,
          ...(stock ? { stock } : {}),
          ...(hmHave.current ? { have_key: hmHave.current.key, have_seg: hmHave.current.seg } : {}),
        })) as HeightmapResult;
        if (id === hmReq.current && r.data) {
          // Bits the preview had to guess (not in the tool library, or the library and the file
          // disagree): say so once per job.
          const warn = (r.warnings ?? []).join(" ");
          if (warn && warn !== hmWarned.current) store.toast("warn", warn);
          hmWarned.current = warn;
          const next = applyHeightmap(r.data, hmView.current, hmHave.current);
          hmHave.current = next.have;
          if (next.view !== hmView.current) {
            hmView.current = next.view;
            setStockView(next.view);
          }
        }
      } catch (e) {
        if (id === hmReq.current) store.toast("error", `Stock simulation: ${(e as Error).message ?? e}`);
      } finally {
        if (id === hmReq.current) {
          hmBusy.current = false;
          setStockBusy(false);
        }
      }
    },
    [analysis, prefs.bitDiaMm, prefs.bitType, stock],
  );
  useEffect(() => {
    hmHave.current = null;
    hmView.current = null;
    setStockView(null);
  }, [analysis]);
  // Not running: recompute when the job, bit or scrubber changes (debounced).
  useEffect(() => {
    if (!prefs.showStock || !analysis || running) return;
    const t = window.setTimeout(() => fetchHeightmap(uptoLine ?? null), 300);
    return () => window.clearTimeout(t);
  }, [prefs.showStock, analysis, running, uptoLine, fetchHeightmap]);
  // Running: follow the cut. Each refresh only simulates and sends what finished since the last one.
  const ackedRef = useRef(job.acked);
  ackedRef.current = job.acked;
  useEffect(() => {
    if (!prefs.showStock || !analysis || !running) return;
    fetchHeightmap(ackedRef.current);
    const iv = window.setInterval(() => !hmBusy.current && fetchHeightmap(ackedRef.current), 500);
    return () => window.clearInterval(iv);
  }, [prefs.showStock, analysis, running, fetchHeightmap]);

  // ---------------------------------------------------------------- layout
  // Side panels and the console fold away so the 3D view can use a small screen.
  const { hideLeft, hideRight, hideConsole, consoleOff } = prefs;
  const maxed = hideLeft && hideRight;
  // Never leave a tool change or an error waiting behind a hidden panel.
  const needsJobPanel = job.state === "tool_change" || job.state === "error_paused" || (job.state === "paused" && !!job.message?.includes("router has not been turned on"));
  useEffect(() => {
    if (needsJobPanel && (hideRight || prefs.rightTab !== "job")) setPrefs({ hideRight: false, rightTab: "job" });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [needsJobPanel]);
  // Dragged sizes, kept sane for whatever window they are restored into.
  const [win, setWin] = useState({ w: window.innerWidth, h: window.innerHeight });
  useEffect(() => {
    const on = () => setWin({ w: window.innerWidth, h: window.innerHeight });
    window.addEventListener("resize", on);
    return () => window.removeEventListener("resize", on);
  }, []);
  const clampW = (v: number) => Math.round(Math.max(230, Math.min(v, win.w * 0.4, 560)));
  const clampH = (v: number) => Math.round(Math.max(80, Math.min(v, win.h * 0.6)));
  const sizeVars: Record<string, string> = {};
  if (prefs.leftW) sizeVars["--left-w"] = clampW(prefs.leftW) + "px";
  if (prefs.rightW) sizeVars["--right-w"] = clampW(prefs.rightW) + "px";
  if (prefs.consoleH) sizeVars["--console-h"] = clampH(prefs.consoleH) + "px";

  // ---------------------------------------------------------------- render
  return (
    <div className="app">
      <TopBar m={m} prefs={prefs} setPrefs={setPrefs} onSettings={() => setShowSettings(true)} onKeys={() => setShowKeys(true)} onOpen={openDialog} />

      <Boundary what="The message strip">
        <Banners m={m} setPrefs={setPrefs} units={units} />
      </Boundary>

      <Boundary what="The Notes page" look="page" hidden={!onNotes} resetKey={proj.project}>
        <NotesPage />
      </Boundary>
      <Boundary
        what="The CAM page"
        look="page"
        hidden={!camPage.open || onNotes}
        hint="Your job was saved as you worked on it. Start again, then open it from the list of saved jobs. If the page stops again on the same job, that job is what it trips over."
        againLabel="Start again"
        before={() => openCam()}
      >
        <CamPage units={units} rules={camRules} board={prefs.stock.on ? prefs.stock : null} wood={prefs.stock.wood} paint={prefs.stock.paint} onPaint={(paint) => setPrefs((pr) => ({ stock: { ...pr.stock, paint } }))} />
      </Boundary>
      <JobStockContext.Provider value={jobStockCtx}>
      <main hidden={camPage.open || onNotes} className={`workspace${hideLeft ? " no-left" : ""}${hideRight ? " no-right" : ""}`} style={sizeVars as React.CSSProperties}>
        <div className="column left" hidden={hideLeft}>
          <Boundary what="The position panel">
            <DroPanel m={m} units={units} onUnits={(u) => setPrefs({ units: u })} />
          </Boundary>
          <Boundary what="The jog panel">
            <JogPanel m={m} prefs={prefs} setPrefs={setPrefs} />
          </Boundary>
          {/* No Probe tile: the probe buttons are the first ones in Macros, and their options
              open from the Macros menu. */}
          <Boundary what="The macros panel">
            <MacrosPanel m={m} tools={tools} prefs={prefs} setPrefs={setPrefs} units={units} />
          </Boundary>
        </div>
        <Rail side="left" hidden={hideLeft} what="position, jog and macros" onToggle={() => setPrefs({ hideLeft: !hideLeft })} onSize={(v) => setPrefs({ leftW: v === null ? null : clampW(v) })} />

        <div className="center">
          {hideRight && <JobStrip m={m} />}
          <Boundary what="The 3D view" look="page" resetKey={m.analysisRev}>
          <Viewer
            path={path}
            pathRev={m.analysisRev}
            toolPos={toolPos}
            bedBox={bedBox}
            reach={reach}
            doneSegment={doneSegment}
            screws={screwMarks}
            colorMode={prefs.colorMode}
            showRapids={prefs.showRapids}
            showCuts={prefs.showCuts}
            onShowCuts={(v) => setPrefs({ showCuts: v })}
            followTool={prefs.followTool}
            machineLook={machineKind(prefs.machine)?.drawn ? prefs.machineLook : null}
            onMachineLook={(v) => setPrefs({ machineLook: v })}
            showStock={prefs.showStock}
            stockView={stockView}
            stockBox={stock}
            wood={prefs.stock.wood}
            grainY={prefs.stock.grain === "y"}
            paint={prefs.stock.paint}
            depthColors={prefs.stockDepthColors}
            onDepthColors={(v) => setPrefs({ stockDepthColors: v })}
            stockBusy={stockBusy}
            units={units}
            running={showProgress && m.jobActive}
            maxed={maxed}
            onMaxed={(v) => setPrefs({ hideLeft: v, hideRight: v })}
            consoleShown={!consoleOff}
            onConsoleShown={(v) => setPrefs({ consoleOff: !v })}
            onColorMode={(v) => setPrefs({ colorMode: v })}
            onShowRapids={(v) => setPrefs({ showRapids: v })}
            onFollowTool={(v) => setPrefs({ followTool: v })}
            onShowStock={(v) => setPrefs({ showStock: v })}
            onPreviewLine={setPreviewLine}
            canMoveJob={!!analysis && !m.jobActive}
            onMovePreview={setJobShift}
            onMoveApply={async (dx, dy) => !!(await m.act("Move job", () => api.toolRun("move", { dx, dy })))}
            bed={{
              canMove: m.idle && (!m.jobActive || m.job.state === "tool_change"),
              macros: menuMacros.map((mac) => ({ name: mac.name, title: mac.description || mac.gcode, run: () => runMacro(m, mac) })),
              canMacro: m.idle && !m.jobActive,
              wpos: m.status ? { x: m.status.wpos[0], y: m.status.wpos[1], z: m.status.wpos[2] } : null,
              moveTo: (x, y) => m.act("Move here", () => api.moveXy(x, y)),
              gotoZero: () => m.act("Go to X0 Y0", () => api.gotoZero("XY")),
              zeroHere: async (x, y) => {
                const w = m.status?.wpos;
                if (!w) return;
                const ok = await confirmDialog({
                  title: "Set X/Y zero here?",
                  body: "The spot you clicked becomes X0 Y0. The machine doesn't move. Z zero is not changed.",
                  confirmLabel: "Set zero",
                  tone: "primary",
                });
                if (ok) m.act("Set zero here", () => api.setZero("XY", { x: w[0] - x, y: w[1] - y }));
              },
            }}
          />
          </Boundary>
          {!consoleOff && !hideConsole && <ConsoleGrip onSize={(v) => setPrefs({ consoleH: v === null ? null : clampH(v) })} />}
          {!consoleOff && (
            <Boundary what="The console">
              <ConsolePanel m={m} prefs={prefs} setPrefs={setPrefs} shown={!camPage.open && !onNotes} />
            </Boundary>
          )}
        </div>

        <Rail side="right" hidden={hideRight} what="job and tools" onToggle={() => setPrefs({ hideRight: !hideRight })} onSize={(v) => setPrefs({ rightW: v === null ? null : clampW(v) })} />
        <div className="column right" hidden={hideRight}>
          <div className="side-tabs" role="tablist" aria-label="Right panel">
            {(["job", "tools"] as const).map((t) => (
              <button key={t} role="tab" aria-selected={prefs.rightTab === t} className={prefs.rightTab === t ? "on" : ""} onClick={() => setPrefs({ rightTab: t })}>
                {t === "job" ? "Job" : "Tools"}
                {t === "tools" && hits.length > 0 && <span className="pill bad">{hits.length}</span>}
              </button>
            ))}
          </div>
          <Boundary what="The job panel" stop resetKey={m.analysisRev}>
          <JobPanel
            prefs={prefs}
            setPrefs={setPrefs}
            tools={tools}
            tab={prefs.rightTab}
            m={m}
            analysis={analysis}
            units={units}
            stockTop={stock?.top ?? 0}
            onOpen={openDialog}
            fitWarning={fitWarning}
            hitWarning={hitWarning}
            screwNote={screwNote}
            toolsPane={
              <Boundary what="The tools list" before={() => setPrefs({ openTool: null })}>
                <ToolsPanel m={m} tools={tools} analysis={analysis} prefs={prefs} setPrefs={setPrefs} units={units} screws={screws} onScrews={onScrews} hits={hits} shown={!camPage.open && !onNotes && !hideRight} />
              </Boundary>
            }
          />
          </Boundary>
        </div>
      </main>
      </JobStockContext.Provider>

      <StatusBar m={m} onUpdates={() => setShowSettings(true)} update={update} onOffer={() => setShowUpdate(true)} />

      <input
        ref={fileInput}
        type="file"
        accept={[...GCODE_EXT, "zip", "c2d", ...CAM_EXT, "md"].map((e) => "." + e).join(",")}
        multiple
        hidden
        onChange={(e) => {
          const fl = Array.from(e.target.files ?? []);
          if (fl.length) openBrowserFiles(fl);
          e.target.value = "";
        }}
      />

      {askSetup && (
        <Boundary what="Machine setup" look="dialog" againLabel="Close" before={() => setSetupLater(true)}>
          <FirstSetup m={m} prefs={prefs} setPrefs={setPrefs} onLater={() => setSetupLater(true)} />
        </Boundary>
      )}
      {showSettings && (
        <Boundary what="Settings" look="dialog" againLabel="Close" before={() => setShowSettings(false)}>
          <SettingsDialog m={m} prefs={prefs} setPrefs={setPrefs} onOffer={() => setShowUpdate(true)} onClose={() => setShowSettings(false)} />
        </Boundary>
      )}
      {showUpdate && update?.offer && <UpdateDialog update={update} jobOn={m.jobActive} onUpdate={setUpdate} onClose={() => setShowUpdate(false)} />}
      {showKeys && <ShortcutsDialog m={m} prefs={prefs} setPrefs={setPrefs} units={units} onClose={() => setShowKeys(false)} />}
      <ConfirmHost />
      {dragOver && (
        <div className="backdrop drop-overlay">
          <div className="drop over">
            <strong>Drop to open</strong>
            <span className="hint">G-code, a project zip, Carbide Create (.c2d), or a DXF/SVG drawing for CAM</span>
          </div>
        </div>
      )}
      <div className="toasts" aria-live="polite">
        {m.toasts.map((t) => (
          <div key={t.id} className={`toast ${t.level}`} onClick={() => m.dismiss(t.id)} role={t.level === "error" ? "alert" : "status"}>
            {t.text}
          </div>
        ))}
      </div>
    </div>
  );
}

/** The thin bar between a side panel and the 3D view: click folds the panel, drag resizes it, double-click resets. */
function Rail(p: { side: "left" | "right"; hidden: boolean; what: string; onToggle: () => void; onSize: (px: number | null) => void }) {
  const pointsLeft = (p.side === "left") !== p.hidden;
  const drag = useRef<{ x: number; w: number; moved: boolean } | null>(null);
  const label = p.hidden ? `Show ${p.what}` : `Click to hide ${p.what} · drag to resize · double-click for the normal width`;
  return (
    <button
      className={`rail ${p.side}${p.hidden ? " closed" : ""}`}
      title={label}
      aria-label={`${p.hidden ? "Show" : "Hide"} ${p.what}`}
      aria-expanded={!p.hidden}
      onPointerDown={(e) => {
        if (p.hidden || e.button !== 0) return;
        const col = document.querySelector<HTMLElement>(`.column.${p.side}`);
        if (!col) return;
        drag.current = { x: e.clientX, w: col.offsetWidth, moved: false };
        e.currentTarget.setPointerCapture(e.pointerId);
      }}
      onPointerMove={(e) => {
        const d = drag.current;
        if (!d) return;
        const dx = (e.clientX - d.x) * (p.side === "left" ? 1 : -1);
        if (!d.moved && Math.abs(dx) < 4) return;
        d.moved = true;
        p.onSize(d.w + dx);
      }}
      onPointerUp={() => {
        // The click that follows a drag must not fold the panel.
        window.setTimeout(() => (drag.current = null), 0);
      }}
      onPointerCancel={() => (drag.current = null)}
      onClick={() => {
        if (drag.current?.moved) return;
        p.onToggle();
      }}
      onDoubleClick={() => p.onSize(null)}
    >
      <svg width="8" height="14" viewBox="0 0 8 14" aria-hidden>
        <path d={pointsLeft ? "M6.5 1.5 1.5 7l5 5.5" : "M1.5 1.5 6.5 7l-5 5.5"} fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    </button>
  );
}

/** Drag bar between the 3D view and the console. */
function ConsoleGrip(p: { onSize: (px: number | null) => void }) {
  const drag = useRef<{ y: number; h: number } | null>(null);
  return (
    <div
      className="hgrip"
      role="separator"
      aria-orientation="horizontal"
      title="Drag to resize the console · double-click for the normal height"
      onPointerDown={(e) => {
        const c = document.querySelector<HTMLElement>(".center .console");
        if (!c || e.button !== 0) return;
        drag.current = { y: e.clientY, h: c.offsetHeight };
        e.currentTarget.setPointerCapture(e.pointerId);
      }}
      onPointerMove={(e) => drag.current && p.onSize(drag.current.h - (e.clientY - drag.current.y))}
      onPointerUp={() => (drag.current = null)}
      onPointerCancel={() => (drag.current = null)}
      onDoubleClick={() => p.onSize(null)}
    />
  );
}

/** Bottom status bar: the latest message on the left, the build and Updates on the right. */
function StatusBar(p: { m: MachineHandle; onUpdates: () => void; update: UpdateState | null; onOffer: () => void }) {
  const { m, update } = p;
  const [build, setBuild] = useState<string>("");
  useEffect(() => {
    if (!m.linkUp) return;
    let alive = true;
    call<{ commit?: string; version?: string }>("build_info").then(
      (i) => alive && setBuild([i?.version && `v${i.version}`, i?.commit].filter(Boolean).join(" · ")),
      () => {},
    );
    return () => {
      alive = false;
    };
  }, [m.linkUp]);
  const c = m.connection;
  const last = m.toasts[m.toasts.length - 1];
  const text =
    last?.text ??
    (c.state === "connected"
      ? `Connected${c.port ? " · " + c.port.split(" ")[0] : ""}${c.firmware ? " · " + c.firmware : ""} · ${m.state}`
      : c.state === "connecting"
        ? "Connecting…"
        : "Not connected");
  const ready = update?.state === "ready";
  const blocked = !!update?.restarts && (update.busy || m.jobActive);
  const offer = (update?.state === "loading" || !update?.offer?.quiet) && offerButton(update);
  return (
    <footer className="statusbar">
      <span className={`statusbar-msg${last ? " " + last.level : ""}`} title={text}>{text}</span>
      {/* The folded console puts its switch and command box here (see ConsolePanel). */}
      <div id="statusbar-console" className="statusbar-console" />
      {ready && (
        <button
          className="statusbar-chip hot"
          disabled={blocked}
          title={blocked ? "Finish the job first" : `New version${update?.commit ? " " + update.commit : ""}${update?.subject ? ": " + update.subject : ""}.${update?.restarts ? " RouterCraft closes and opens again." : ""}`}
          onClick={() => m.act("Update", () => callDesktop("update_go"))}
        >
          {update?.action}
        </button>
      )}
      {offer && <button className="statusbar-chip hot" onClick={p.onOffer} title="What is new in it, and how to get it">{offer}</button>}
      {(build || isTauri) && (
        <button className="statusbar-chip" onClick={p.onUpdates} title={update?.message || (isTauri ? "Which version is running, and look for a newer one" : "The version of RouterCraft that runs the machine")}>
          {build || "Updates"}
          {update?.state === "building" ? " · updating…" : ""}
        </button>
      )}
    </footer>
  );
}
