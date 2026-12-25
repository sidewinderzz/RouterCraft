import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { bitAt, type StockView } from "./heightmap";
import { DEPTH_RAMP, type StockLook } from "./cutstock";
import { fmtLen, fromMm, roundFor, toMm, type Units } from "../format";
import { Menu, MenuItem, NumInput } from "../components/ui";
import { jobActions } from "../components/jobActions";
import { useJobStock } from "../jobstock";
import { paintRegions, stockPoints, type StockPaint } from "../stock";
import type { ColorMode } from "../prefs";
import type { Box } from "../bed";
import { segmentsThroughLine, type ViewPath } from "./path";
import type { MachineLook } from "./machine";
import type { Spot } from "./pick";
import { ViewPathScene, type ScrewMark, type StockOutline, type Vec3, type ViewName } from "./scene";

type Props = {
  path: ViewPath | null;
  pathRev: number;
  toolPos: Vec3;
  /** the machine's travel, for the bed, and where it is known to be able to go (null = unknown); work mm */
  bedBox: Box;
  reach: Box | null;
  doneSegment: number;
  screws: ScrewMark[];
  colorMode: ColorMode;
  showRapids: boolean;
  showCuts: boolean;
  onShowCuts: (v: boolean) => void;
  followTool: boolean;
  /** null: there is no drawing of this machine */
  machineLook: MachineLook | null;
  onMachineLook: (v: MachineLook) => void;
  showStock: boolean;
  /** the cut stock (material removal), with the part that changed last */
  stockView: StockView | null;
  stockBox: StockOutline | null;
  wood: string;
  grainY: boolean;
  /** paint on the stock top */
  paint: StockPaint;
  /** cut stock coloured by depth */
  depthColors: boolean;
  onDepthColors: (v: boolean) => void;
  stockBusy: boolean;
  units: Units;
  running: boolean;
  /** side panels and console are folded away */
  maxed: boolean;
  onMaxed: (v: boolean) => void;
  onColorMode: (m: ColorMode) => void;
  onShowRapids: (v: boolean) => void;
  onFollowTool: (v: boolean) => void;
  onShowStock: (v: boolean) => void;
  /** scrubber position as a source line (null = whole job) */
  onPreviewLine: (line: number | null) => void;
  /** Move job: allowed now (a job is loaded and not running). */
  canMoveJob: boolean;
  /** shift being previewed (mm), or null when the tool is closed */
  onMovePreview: (d: { dx: number; dy: number } | null) => void;
  /** write the shifted G-code and load it */
  onMoveApply: (dx: number, dy: number) => Promise<boolean>;
  /** the one-line console under the view is shown */
  consoleShown: boolean;
  onConsoleShown: (v: boolean) => void;
  /** Right-click on the bed: what the machine is allowed to do right now. */
  bed: BedActions;
};

export type BedActions = {
  /** machine idle, no job running (or paused for a tool change) */
  canMove: boolean;
  /** current work position, for "zero here" */
  wpos: Vec3 | null;
  /** macros picked for this menu (Edit a macro to add or remove it) */
  macros: { name: string; title: string; run: () => void }[];
  /** machine idle and no job: a macro may run */
  canMacro: boolean;
  moveTo: (x: number, y: number) => void;
  /** raise Z, then go to work X0 Y0 */
  gotoZero: () => void;
  zeroHere: (x: number, y: number) => void;
};

/** `spot`: the place on the board or the bed that was clicked, null beside them. */
type Menu = { left: number; top: number; spot: Spot | null; inside: boolean; seg: number | null };

/** A bit's kind in a few words. */
function bitKind(c: { type: string; angle?: number; tip?: number }) {
  if (c.type === "v") return `${Math.round(c.angle ?? 90)}° V${c.tip ? " (tip)" : ""}`;
  return ({ flat: "flat", ball: "ball", bull: "bull nose", taper_ball: "tapered ball" } as Record<string, string>)[c.type] ?? c.type;
}

/** Steps on the scrubber. */
const SCRUB = 10000;

/** Index (1-based, as the scrubber counts) of the segment passing closest to (x, y), within `maxDist`. */
function nearestSegment(tp: ViewPath, x: number, y: number, maxDist: number): number | null {
  let best = maxDist * maxDist;
  let found: number | null = null;
  const P = tp.positions;
  for (let i = 0; i < tp.segmentCount; i++) {
    if (tp.kinds[i] === 0) continue; // rapids aren't "where the job cuts"
    const ax = P[i * 6], ay = P[i * 6 + 1], bx = P[i * 6 + 3], by = P[i * 6 + 4];
    const dx = bx - ax, dy = by - ay;
    const len2 = dx * dx + dy * dy;
    const t = len2 > 0 ? Math.max(0, Math.min(1, ((x - ax) * dx + (y - ay) * dy) / len2)) : 0;
    const ex = ax + t * dx - x, ey = ay + t * dy - y;
    const d2 = ex * ex + ey * ey;
    if (d2 < best) {
      best = d2;
      found = i + 1;
    }
  }
  return found;
}

const VIEWS: [ViewName, string][] = [
  ["top", "Top"],
  ["iso", "3D"],
  ["front", "Front"],
  ["right", "Side"],
  ["fit", "Fit"],
];

export function Viewer(p: Props) {
  const host = useRef<HTMLDivElement>(null);
  const scene = useRef<ViewPathScene | null>(null);
  const [preview, setPreview] = useState<number | null>(null);
  const [view, setView] = useState<ViewName>("top");
  const [webglError, setWebglError] = useState(false);
  const [menu, setMenu] = useState<Menu | null>(null);
  const corners = stockPoints(useJobStock().box);
  const downAt = useRef<{ x: number; y: number } | null>(null);

  // ---- Move job: left-drag slides the toolpath; right-drag and the wheel still move the view.
  const [move, setMove] = useState<{ dx: number; dy: number } | null>(null);
  const [moveBusy, setMoveBusy] = useState(false);
  const drag = useRef<{ x: number; y: number; dx: number; dy: number } | null>(null);
  const moveOn = move !== null;
  const { onMovePreview } = p;
  const setShift = (d: { dx: number; dy: number }, tell: boolean) => {
    setMove(d);
    scene.current?.setPathOffset(d.dx, d.dy);
    if (tell) onMovePreview(d);
  };
  const startMove = () => {
    scene.current?.setMoveMode(true);
    go("top");
    setShift({ dx: 0, dy: 0 }, true);
  };
  const endMove = () => {
    scene.current?.setMoveMode(false);
    setMove(null);
    drag.current = null;
    onMovePreview(null);
  };
  const onMoveDown = (e: React.PointerEvent) => {
    if (!move || e.button !== 0) return;
    const hit = scene.current?.pickLevel(e.clientX, e.clientY);
    if (hit) drag.current = { x: hit.x, y: hit.y, dx: move.dx, dy: move.dy };
  };
  const onMoveDrag = (e: React.PointerEvent) => {
    const d = drag.current;
    if (!d) return;
    const hit = scene.current?.pickLevel(e.clientX, e.clientY);
    if (hit) setShift({ dx: d.dx + hit.x - d.x, dy: d.dy + hit.y - d.y }, false);
  };
  const onMoveUp = () => {
    if (!drag.current) return;
    drag.current = null;
    // Snap to a tidy number, then check screws at the new spot.
    setMove((m) => {
      if (!m) return m;
      const snap = (v: number) => toMm(Math.round(fromMm(v, p.units) / (p.units === "in" ? 0.01 : 0.5)) * (p.units === "in" ? 0.01 : 0.5), p.units);
      const d = { dx: snap(m.dx), dy: snap(m.dy) };
      scene.current?.setPathOffset(d.dx, d.dy);
      onMovePreview(d);
      return d;
    });
  };
  // The Job panel's "Move job" button lands here.
  jobActions.moveJob = p.canMoveJob ? () => (moveOn ? endMove() : startMove()) : undefined;
  useEffect(() => {
    if (moveOn && !p.canMoveJob) endMove();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [moveOn, p.canMoveJob]);

  // Right-drag pans the view; a right-click without dragging opens the bed menu.
  const onPointerDown = (e: React.PointerEvent) => {
    if (e.button === 2) downAt.current = { x: e.clientX, y: e.clientY };
    if (e.button === 0) setMenu(null);
    onMoveDown(e);
  };
  const onContextMenu = (e: React.MouseEvent) => {
    e.preventDefault();
    const d = downAt.current;
    downAt.current = null;
    if (d && Math.hypot(e.clientX - d.x, e.clientY - d.y) > 5) return;
    openMenuAt(e.clientX, e.clientY);
  };
  // Touch: press and hold opens the same menu as a right-click.
  const hold = useRef<{ timer: number; x: number; y: number } | null>(null);
  const endHold = () => {
    if (hold.current) window.clearTimeout(hold.current.timer);
    hold.current = null;
  };
  const startHold = (e: React.PointerEvent) => {
    endHold();
    if (e.pointerType !== "touch" || !e.isPrimary || moveOn) return;
    const { clientX: x, clientY: y } = e;
    hold.current = { x, y, timer: window.setTimeout(() => { hold.current = null; openMenuAt(x, y); }, 600) };
  };
  const moveHold = (e: React.PointerEvent) => {
    const h = hold.current;
    if (h && (!e.isPrimary || Math.hypot(e.clientX - h.x, e.clientY - h.y) > 8)) endHold();
  };
  const openMenuAt = (clientX: number, clientY: number) => {
    const box = host.current?.getBoundingClientRect();
    if (!box || !scene.current) return;
    const spot = scene.current.pickWork(clientX, clientY);
    const to = p.reach;
    const inside = !!spot && (!to || (spot.x >= to.min.x && spot.x <= to.max.x && spot.y >= to.min.y && spot.y <= to.max.y));
    // While the job is being moved it is drawn beside where its G-code still is.
    const seg = spot && p.path ? nearestSegment(p.path, spot.x - (move?.dx ?? 0), spot.y - (move?.dy ?? 0), 10) : null;
    setMenu({ left: clientX - box.left, top: clientY - box.top, spot, inside, seg });
  };
  // The menu opens where the click was, or as much further up and left as it takes to fit.
  const menuBox = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = menuBox.current, box = host.current;
    if (!menu || !el || !box) return;
    el.style.left = `${Math.max(4, Math.min(menu.left, box.clientWidth - el.offsetWidth - 4))}px`;
    el.style.top = `${Math.max(4, Math.min(menu.top, box.clientHeight - el.offsetHeight - 4))}px`;
  }, [menu]);
  useEffect(() => {
    if (!menu) return;
    const close = (ev: KeyboardEvent) => ev.key === "Escape" && setMenu(null);
    window.addEventListener("keydown", close);
    return () => window.removeEventListener("keydown", close);
  }, [menu]);

  useEffect(() => {
    if (!host.current) return;
    try {
      scene.current = new ViewPathScene(host.current);
      // For screenshot checks of the cut view (tools/simcheck): ?testhooks puts the scene on window.
      if (new URLSearchParams(location.search).has("testhooks")) (window as unknown as { __gantryScene?: ViewPathScene }).__gantryScene = scene.current;
    } catch {
      setWebglError(true);
    }
    return () => {
      scene.current?.dispose();
      scene.current = null;
    };
  }, []);

  const go = (v: ViewName) => {
    scene.current?.setView(v);
    setView(v);
  };

  useEffect(() => {
    scene.current?.setViewPath(p.path);
    scene.current?.setLap(null, 0);
    lapAskRef.current?.done(false);
    setPreview(null);
    if (move) endMove();
    // Stay in the view the user chose (Top by default) when a file loads.
    if (p.path) go(view === "fit" ? "top" : view);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [p.path, p.pathRev]);

  useEffect(() => scene.current?.setToolPosition(p.toolPos), [p.toolPos]);
  useEffect(() => scene.current?.setBed(p.bedBox), [p.bedBox]);
  useEffect(() => scene.current?.setProgress(p.doneSegment), [p.doneSegment, p.path]);
  useEffect(() => scene.current?.setScrews(p.screws), [p.screws]);
  // Trace: the laps are drawn in orange and a card on the view asks before the machine moves.
  const [lapAsk, setLapAsk] = useState<{ text: string; warnings: string[]; done: (ok: boolean) => void } | null>(null);
  const lapAskRef = useRef(lapAsk);
  lapAskRef.current = lapAsk;
  useEffect(() => {
    jobActions.showLap = (loops, z) => scene.current?.setLap(loops, z);
    jobActions.askLap = (q) =>
      new Promise<boolean>((resolve) => {
        lapAskRef.current?.done(false);
        setLapAsk({ ...q, done: (ok) => { setLapAsk(null); resolve(ok); } });
      });
    return () => { jobActions.showLap = undefined; jobActions.askLap = undefined; lapAskRef.current?.done(false); };
  }, []);
  useEffect(() => scene.current?.setColorMode(p.colorMode), [p.colorMode]);
  useEffect(() => scene.current?.setShowRapids(p.showRapids), [p.showRapids]);
  useEffect(() => scene.current?.setShowCuts(p.showCuts), [p.showCuts]);
  useEffect(() => scene.current?.setFollowTool(p.followTool), [p.followTool]);
  useEffect(() => scene.current?.setMachineLook(p.machineLook ?? "off"), [p.machineLook]);
  useEffect(() => scene.current?.setPreview(p.running ? null : preview), [preview, p.running]);
  // The cut stock. A new map rebuilds it; while a job runs only the tiles that changed are
  // sent to the GPU, which keeps even a 16-million-node grid cheap.
  const map = p.showStock ? p.stockView?.map ?? null : null;
  const boardW = map?.stock?.width ?? p.stockBox?.width ?? 0;
  const boardD = map?.stock?.depth ?? p.stockBox?.depth ?? 0;
  const paintKey = JSON.stringify([p.paint, boardW, boardD]);
  const look: StockLook = useMemo(() => {
    const regions = paintRegions(p.paint, boardW, boardD);
    return { wood: p.wood, grainY: p.grainY, paint: regions ? { regions, thick: p.paint.thick } : null, depthColors: p.depthColors };
  }, [p.wood, p.grainY, paintKey, p.depthColors]); // eslint-disable-line react-hooks/exhaustive-deps
  const [deep, setDeep] = useState(0);
  useEffect(() => scene.current?.setStockLook(look), [look]);
  useEffect(() => {
    scene.current?.setHeightmap(map);
    scene.current?.setStockBox(p.stockBox, !map);
    setDeep(scene.current?.deepestCut ?? 0);
  }, [p.stockBox, map, p.path]);
  useEffect(() => {
    const v = p.stockView;
    if (v?.patch && map === v.map) {
      scene.current?.patchHeightmap(v.map, v.patch);
      setDeep(scene.current?.deepestCut ?? 0);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [p.stockView?.rev]);
  // The real bits (from the simulation, per tool number) on the tool and the scrubber's ghost.
  const bitsMap = p.stockView?.map ?? null;
  useEffect(() => scene.current?.setToolBit(bitAt(bitsMap, p.doneSegment)), [bitsMap, p.doneSegment]);
  useEffect(() => scene.current?.setGhostBit(bitAt(bitsMap, preview !== null ? Math.max(0, preview - 1) : Infinity)), [bitsMap, preview]);

  const spot = menu?.spot ?? null;
  const tp = p.path;
  const b = tp?.cutBounds;
  const segs = tp?.segmentCount ?? 0;
  const previewLine = tp && preview !== null && preview > 0 ? tp.lines[Math.min(preview, segs) - 1] : null;
  const { onPreviewLine } = p;
  useEffect(() => onPreviewLine(previewLine), [previewLine, onPreviewLine]);
  // The slider runs along the distance travelled, not the number of moves: a curve is drawn as
  // hundreds of short pieces and would otherwise take up nearly the whole slider.
  const cum = useMemo(() => {
    const c = new Float64Array(segs + 1);
    if (tp) for (let i = 0; i < segs; i++) {
      const q = tp.positions, o = i * 6;
      c[i + 1] = c[i] + Math.hypot(q[o + 3] - q[o], q[o + 4] - q[o + 1], q[o + 5] - q[o + 2]);
    }
    return c;
  }, [tp, segs]);
  const rawScrub = useRef(SCRUB);
  const scrubPos = (seg: number) => (cum[segs] > 0 ? Math.round((cum[Math.min(seg, segs)] / cum[segs]) * SCRUB) : 0);
  const scrubSeg = (v: number) => {
    const want = (v / SCRUB) * cum[segs];
    let lo = 0, hi = segs;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (cum[mid] < want) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  };
  // Other panels can ask to see the job up to a line (the restart point, for one).
  useEffect(() => {
    jobActions.showLine = tp ? (line: number) => setPreview(Math.max(1, Math.min(segs, segmentsThroughLine(tp, line)))) : undefined;
    return () => { jobActions.showLine = undefined; };
  }, [tp, segs]);
  const startHere = (seg: number) => {
    if (!tp || seg < 1) return;
    setPreview(seg);
    jobActions.fromLine?.(tp.lines[Math.min(seg, segs) - 1]);
  };

  return (
    <div className="viewer">
      <div className={`viewer-canvas ${moveOn ? "moving" : ""}`} ref={host} onPointerDown={(e) => { startHold(e); onPointerDown(e); }} onPointerMove={(e) => { moveHold(e); onMoveDrag(e); }} onPointerUp={() => { endHold(); onMoveUp(); }} onPointerLeave={() => { endHold(); onMoveUp(); }} onPointerCancel={endHold} onContextMenu={onContextMenu} />
      {menu && (
        <>
          <div className="ctx-backdrop" onPointerDown={() => setMenu(null)} onContextMenu={(e) => { e.preventDefault(); setMenu(null); }} />
          <div className="ctx-menu" ref={menuBox} style={{ left: menu.left, top: menu.top }} role="menu">
            <div className="ctx-head mono">
              {spot ? <>X {fmtLen(spot.x, p.units, p.units === "in" ? 3 : 1)}  Y {fmtLen(spot.y, p.units, p.units === "in" ? 3 : 1)}</> : "Not on the bed"}
            </div>
            <button
              role="menuitem"
              disabled={!p.bed.canMove || !menu.inside}
              title={!spot ? "Click a spot on the bed or the board" : !menu.inside ? "Outside the machine's travel" : !p.bed.canMove ? "The machine must be idle with no job running" : "Lifts Z to safe height, then rapids here"}
              onClick={() => { if (spot) p.bed.moveTo(spot.x, spot.y); setMenu(null); }}
            >
              Move here <small>Z up first</small>
            </button>
            <button role="menuitem" disabled={!p.bed.canMove} title="Raises Z, then moves to work X0 Y0" onClick={() => { p.bed.gotoZero(); setMenu(null); }}>
              Go to X0 Y0 <small>Z up first</small>
            </button>
            {corners.length > 0 && (
              <div className="ctx-corners" role="group" aria-label="Go to a stock corner">
                <span className="ctx-corners-label">Go to stock<small>Z up first</small></span>
                <div className="ctx-corner-grid">
                  {corners.map((c) => (
                    <button
                      key={c.id}
                      role="menuitem"
                      className={`cc-${c.id}`}
                      disabled={!p.bed.canMove}
                      title={`${c.label} of the stock: lifts Z to safe height, then rapids to X ${fmtLen(c.x, p.units, p.units === "in" ? 3 : 1)} Y ${fmtLen(c.y, p.units, p.units === "in" ? 3 : 1)}`}
                      aria-label={`Go to ${c.label.toLowerCase()}`}
                      onClick={() => { p.bed.moveTo(c.x, c.y); setMenu(null); }}
                    >
                      {c.arrow}
                    </button>
                  ))}
                </div>
              </div>
            )}
            <button
              role="menuitem"
              disabled={!p.bed.canMove || !p.bed.wpos || !spot}
              title={!spot ? "Click a spot on the bed or the board" : undefined}
              onClick={() => { if (spot) p.bed.zeroHere(spot.x, spot.y); setMenu(null); }}
            >
              Set X/Y zero here
            </button>
            <button
              role="menuitem"
              disabled={menu.seg === null || p.running}
              title={menu.seg === null ? "No cut near this spot" : "Moves the scrubber to the cut nearest this spot"}
              onClick={() => { setPreview(menu.seg); setMenu(null); }}
            >
              Show the job up to here{menu.seg !== null && tp ? <small>line {tp.lines[menu.seg - 1].toLocaleString("en-US")}</small> : null}
            </button>
            <button
              role="menuitem"
              disabled={menu.seg === null || !p.canMoveJob}
              title="Sets Start from line to the cut nearest this spot. The 3D view shows the job up to there; Start asks before it goes."
              onClick={() => { if (menu.seg !== null) startHere(menu.seg); setMenu(null); }}
            >
              Start the job from here
            </button>
            <button
              role="menuitem"
              disabled={!spot}
              onClick={() => {
                const d = p.units === "in" ? 4 : 3;
                const k = p.units === "in" ? 25.4 : 1;
                if (spot) navigator.clipboard?.writeText(`X${(spot.x / k).toFixed(d)} Y${(spot.y / k).toFixed(d)}`).catch(() => {});
                setMenu(null);
              }}
            >
              Copy coordinates
            </button>
            {p.bed.macros.length > 0 && <div className="ctx-sep">Macros</div>}
            {p.bed.macros.map((mac) => (
              <button
                key={mac.name}
                role="menuitem"
                disabled={!p.bed.canMacro}
                title={p.bed.canMacro ? mac.title : "The machine must be idle with no job running"}
                onClick={() => { mac.run(); setMenu(null); }}
              >
                {mac.name}
              </button>
            ))}
          </div>
        </>
      )}
      {webglError && <div className="viewer-empty">3D view needs WebGL, which is turned off here.</div>}
      {!tp && !webglError && (
        <div className="viewer-empty">
          <div>
            <div style={{ fontSize: 15, color: "var(--muted)" }}>No toolpath loaded</div>
            <div>Drop a .nc / .gcode / .c2d file or a zip anywhere, or use Open file. A file named stock.step in the zip paints the stock, and its notes and references get a Notes tab at the top.</div>
          </div>
        </div>
      )}

      <div className="overlay top">
        <div className="glass toolbar">
          {VIEWS.map(([v, label]) => (
            <button key={v} className={`btn ${view === v && v !== "fit" ? "on" : ""}`} onClick={() => go(v)} disabled={v === "fit" && !tp} title={v === "fit" ? "Zoom to the job" : v === "top" ? "Straight down on the whole bed" : undefined}>
              {label}
            </button>
          ))}
        </div>
        <span className="grow" />
        <div className="glass toolbar">
          <Menu
            className="btn"
            align="right"
            title="What the 3D view draws"
            label={<>Show{p.stockBusy && p.showStock && !p.running ? <span className="spin" /> : null} <span className="caret-d">▼</span></>}
          >
            {() => (
              <>
                <div className="menu-head">Color the cuts by</div>
                <MenuItem checked={p.colorMode === "depth"} onClick={() => p.onColorMode("depth")}>Depth</MenuItem>
                <MenuItem checked={p.colorMode === "type"} onClick={() => p.onColorMode("type")}>Kind of move</MenuItem>
                <div className="menu-sep" />
                <MenuItem checked={p.showCuts} onClick={() => p.onShowCuts(!p.showCuts)}>Cutting moves</MenuItem>
                <MenuItem checked={p.showRapids} onClick={() => p.onShowRapids(!p.showRapids)}>Rapid moves</MenuItem>
                <MenuItem checked={p.showStock} disabled={!tp} onClick={() => p.onShowStock(!p.showStock)} hint="exact, with the real bits">Cut stock</MenuItem>
                <MenuItem checked={p.depthColors} disabled={!p.showStock} onClick={() => p.onDepthColors(!p.depthColors)} hint="instead of wood and paint">Cut stock by depth</MenuItem>
                <MenuItem checked={p.followTool} onClick={() => p.onFollowTool(!p.followTool)} hint="camera stays on it">Follow the bit</MenuItem>
                <div className="menu-sep" />
                {p.machineLook !== null && (
                  <>
                    <div className="menu-head">Machine</div>
                    <MenuItem checked={p.machineLook === "ghost"} onClick={() => p.onMachineLook("ghost")} hint="moves with the machine">See-through</MenuItem>
                    <MenuItem checked={p.machineLook === "solid"} onClick={() => p.onMachineLook("solid")}>Solid</MenuItem>
                    <MenuItem checked={p.machineLook === "off"} onClick={() => p.onMachineLook("off")}>Hidden</MenuItem>
                    <div className="menu-sep" />
                  </>
                )}
                <MenuItem checked={p.consoleShown} onClick={() => p.onConsoleShown(!p.consoleShown)} hint="in the bottom bar">Console</MenuItem>
                {b && (
                  <>
                    <div className="menu-sep" />
                    <div className="menu-head">Colors</div>
                    <div className="legend menu-key">
                      {p.colorMode === "depth" ? (
                        <span><i style={{ background: "linear-gradient(90deg,#67e8f9,#818cf8,#f472b6)" }} />top → bottom</span>
                      ) : (
                        <>
                          <span><i style={{ background: "#38bdf8" }} />feed</span>
                          <span><i style={{ background: "#a78bfa" }} />arc</span>
                        </>
                      )}
                      {p.showRapids && <span><i style={{ background: "repeating-linear-gradient(90deg,#f87171 0 4px,transparent 4px 7px)" }} />rapid</span>}
                      <span><i style={{ background: "#2c7a48" }} />cut</span>
                      {p.showStock && !p.depthColors && <span><i style={{ background: "linear-gradient(90deg,#c8a27a,#6b3f1d)" }} />stock</span>}
                      {p.showStock && p.depthColors && (
                        <span>
                          <i style={{ background: "#9fa1a8" }} />uncut <i style={{ background: `linear-gradient(90deg,${DEPTH_RAMP.join(",")})`, width: 44 }} />0 → {fmtLen(deep, p.units, p.units === "in" ? 4 : 3)}
                        </span>
                      )}
                    </div>
                  </>
                )}
              </>
            )}
          </Menu>
          <button
            className={`btn ${p.maxed ? "active" : ""}`}
            onClick={() => p.onMaxed(!p.maxed)}
            title={p.maxed ? "Bring the side panels back" : "Big view: fold the side panels away so the 3D view fills the window"}
            aria-label={p.maxed ? "Bring the side panels back" : "Big view"}
            aria-pressed={p.maxed}
          >
            <svg width="13" height="13" viewBox="0 0 13 13" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
              {p.maxed ? <path d="M5 1v4H1M8 1v4h4M5 12V8H1M8 12V8h4" /> : <path d="M1 4.5V1h3.5M12 4.5V1H8.5M1 8.5V12h3.5M12 8.5V12H8.5" />}
            </svg>
          </button>
        </div>

      {lapAsk && (
          <div className="glass move-card lap-card" role="alertdialog" aria-label="Run the trace?">
            <b><i className="lap-swatch" aria-hidden />Run this trace?</b>
            <span>{lapAsk.text}</span>
            {lapAsk.warnings.map((w) => (
              <span className="warn-text" key={w}>{w}</span>
            ))}
            <div className="row">
              <button className="btn go grow" autoFocus onClick={() => lapAsk.done(true)}>Run</button>
              <button className="btn ghost" onClick={() => lapAsk.done(false)}>Cancel</button>
            </div>
          </div>
      )}

      {move && (
          <div className="glass move-card">
            <b>Move job</b>
            <span className="hint">Drag the toolpath with the left button. Right-drag pans, wheel zooms.</span>
            <div className="row">
              <label className="field">
                X ({p.units})
                <NumInput value={roundFor(fromMm(move.dx, p.units), p.units)} step={p.units === "in" ? 0.0625 : 1} onChange={(v) => setShift({ dx: toMm(v, p.units), dy: move.dy }, true)} />
              </label>
              <label className="field">
                Y ({p.units})
                <NumInput value={roundFor(fromMm(move.dy, p.units), p.units)} step={p.units === "in" ? 0.0625 : 1} onChange={(v) => setShift({ dx: move.dx, dy: toMm(v, p.units) }, true)} />
              </label>
            </div>
            <div className="row">
              <button
                className="btn primary grow"
                disabled={moveBusy || (move.dx === 0 && move.dy === 0)}
                onClick={async () => {
                  setMoveBusy(true);
                  const ok = await p.onMoveApply(move.dx, move.dy);
                  setMoveBusy(false);
                  if (ok) endMove();
                }}
              >
                Apply
              </button>
              <button className="btn" onClick={() => setShift({ dx: 0, dy: 0 }, true)}>Reset</button>
              <button className="btn ghost" onClick={endMove}>Cancel</button>
            </div>
          </div>
      )}

      </div>

      {/* One row along the bottom. The color key is in Show, and the job size shows here only in
          Big view, where the Job tab that states it is folded away. */}
      <div className="overlay bl">
        {b && p.maxed && (
          <div className="glass chip">
            <b>{fmtLen(b.max[0] - b.min[0], p.units)}</b> × <b>{fmtLen(b.max[1] - b.min[1], p.units)}</b> · depth{" "}
            <b>{fmtLen(Math.max(0, -b.min[2]), p.units, p.units === "in" ? 3 : 2)}</b>
          </div>
        )}
        {b && map && map.bits.length > 0 && (
          <div className="glass chip" title={`The bits the cut stock is drawn with. Grid: ${fmtLen(map.res, p.units, p.units === "in" ? 4 : 3)} between points, ${(map.nx * map.ny).toLocaleString("en-US")} points.${map.level ? " Following the height map the job was leveled with." : ""}`}>
            {map.bits.map((bit, i) => (
              <span key={i} className={bit.source === "settings" ? "warn-text" : ""}>
                {i ? " · " : ""}
                {bit.tool !== null ? `T${bit.tool} ` : ""}
                {fmtLen(bit.radius * 2, p.units, p.units === "in" ? 4 : 2)} {bitKind(bit.cutter)}
              </span>
            ))}
          </div>
        )}
        {tp && segs > 0 && !p.running && (
          <div className="glass scrubber">
            <button className="btn sm ghost" onClick={() => setPreview(null)} disabled={preview === null}>Show all</button>
            <input
              type="range"
              min={0}
              max={SCRUB}
              value={preview === null ? SCRUB : scrubSeg(rawScrub.current) === preview ? rawScrub.current : scrubPos(preview)}
              onChange={(e) => {
                const v = Number(e.target.value);
                // Remember where the thumb is, so it stays under the finger on a long move.
                rawScrub.current = v;
                setPreview(v >= SCRUB ? null : scrubSeg(v));
              }}
              aria-label="Simulate toolpath"
            />
            <span className="chip">{previewLine ? `line ${previewLine.toLocaleString("en-US")}` : "full path"}</span>
            {p.canMoveJob && (
              <button className="btn sm" disabled={preview === null || preview < 1} onClick={() => preview !== null && startHere(preview)} title="Start the job at the spot the slider shows, instead of at the top. Drag the slider first. Start still asks before it goes.">Start from here</button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
