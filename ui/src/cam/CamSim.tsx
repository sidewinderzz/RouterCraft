// The CAM page's 3D view: the finished part, simulated. The backend makes the G-code for the
// job, then cuts it into the stock with each toolpath's own bit (cam_simulate); this draws the
// result with the Machine page's 3D scene, wood grain and all. Drag to turn, right-drag to pan.
import { useCallback, useEffect, useRef, useState } from "react";
import { call, errText } from "../api/backend";
import { applyHeightmap, maxTextureSide, type HeightmapWire, type StockSync, type StockView } from "../viewer/heightmap";
import { ViewPathScene, type ViewName } from "../viewer/scene";
import { failedPath, type CamJob, type ToolpathReport } from "./model";
import { paintRegions, type StockPaint } from "../stock";

type Mark = { name: string; seg: number };
type SimReply = {
  data: HeightmapWire;
  notes: string[];
  toolpaths: ToolpathReport[];
  segs: number;
  marks: Mark[];
  tip: [number, number, number] | null;
  est_ms: number;
};
/** Seconds a whole play-through takes at each speed. */
const SPEEDS = [["1x", 40], ["4x", 10], ["16x", 2.5]] as const;
const HIDE_TIP = { x: -1000, y: -1000, z: 1000 };

/** Wood look for a material (falls back to the Machine page's stock setting). */
const woodFor = (material: string, fallback: string) =>
  ({ Softwood: "pine", Hardwood: "oak", Plywood: "maple", MDF: "mdf" } as Record<string, string>)[material] ?? fallback;

export function CamSim(p: { job: CamJob; wood: string; paint?: StockPaint; onMsg: (m: { level: "info" | "error"; text: string } | null) => void }) {
  const host = useRef<HTMLDivElement>(null);
  const scene = useRef<ViewPathScene | null>(null);
  const [busy, setBusy] = useState(true);
  const [view, setView] = useState<ViewName>("iso");
  // The play bar: how far into the job the stock is cut (in moves), and the toolpath starts.
  const [total, setTotal] = useState(0);
  const [marks, setMarks] = useState<Mark[]>([]);
  const [pos, setPos] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [speed, setSpeed] = useState(1);
  const stock = useRef<StockView | null>(null);
  const have = useRef<StockSync | null>(null);
  const want = useRef<number | null>(null); // the position asked for while a request runs
  const inFlight = useRef(false);
  const gen = useRef(0); // bumped when the job changes; stale replies are dropped
  const [noGl, setNoGl] = useState(false);

  useEffect(() => {
    if (!host.current) return;
    try {
      scene.current = new ViewPathScene(host.current);
    } catch {
      setNoGl(true);
      return;
    }
    // The picture fits between the tool rail and the job column, which float over it.
    const main = host.current.closest(".cam-main");
    const wide = (sel: string) => { const e = main?.querySelector(sel); return e ? e.getBoundingClientRect().width + 12 : 0; };
    scene.current.setClear(wide(".cam-rail"), wide(".cam-side"));
    return () => {
      scene.current?.dispose();
      scene.current = null;
    };
  }, []);

  const { job } = p;
  /** Cut the stock up to move `upto` (all of it when null) and show it. */
  const cutTo = useCallback(async (upto: number | null, full: boolean) => {
    const g = gen.current;
    const sc = scene.current;
    if (!sc) return;
    const h = full ? null : have.current;
    const r = await call<SimReply>("cam_simulate", { job, upto: upto ?? undefined, have_key: h?.key, have_seg: h?.seg, max_side: maxTextureSide() });
    if (g !== gen.current || !scene.current) return null;
    const prev = full ? null : stock.current;
    const { view: v, have: nh } = applyHeightmap(r.data, prev, h);
    stock.current = v;
    have.current = nh;
    if (!v) sc.setHeightmap(null);
    else if (v === prev) { /* nothing changed */ }
    else if (v.patch && prev && v.map === prev.map) sc.patchHeightmap(v.map, v.patch);
    else sc.setHeightmap(v.map);
    const end = upto === null || upto >= r.segs;
    sc.setToolPosition(!end && r.tip ? { x: r.tip[0], y: r.tip[1], z: r.tip[2] } : HIDE_TIP);
    return r;
  }, [job]);

  // Simulate the whole job again when it changes (after a short pause, so typing a depth
  // doesn't start a simulation per key).
  useEffect(() => {
    let gone = false;
    gen.current++;
    stock.current = null;
    have.current = null;
    setPlaying(false);
    setBusy(true);
    const t = window.setTimeout(async () => {
      try {
        const sc = scene.current;
        if (!sc) return; // no WebGL: the message below says so
        const T = job.stock.thickness;
        const regions = paintRegions(p.paint, job.stock.width, job.stock.height);
        sc.setStockLook({ wood: woodFor(job.material, p.wood), grainY: false, paint: regions && p.paint ? { regions, thick: p.paint.thick } : null, depthColors: false });
        const r = await cutTo(null, true);
        if (gone || !r) return;
        sc.setStockBox({ x0: 0, y0: 0, width: job.stock.width, depth: job.stock.height, top: 0, bottom: -T }, false);
        sc.setFrame({ min: { x: 0, y: 0, z: -T }, max: { x: job.stock.width, y: job.stock.height, z: 0 } });
        sc.setView(view);
        setTotal(r.segs);
        setMarks(r.marks);
        setPos(r.segs);
        p.onMsg(r.notes.length ? { level: r.toolpaths.some(failedPath) ? "error" : "info", text: r.notes.join(" ") } : null);
      } catch (e) {
        if (!gone) p.onMsg({ level: "error", text: `Couldn't simulate: ${errText(e)}` });
      } finally {
        if (!gone) setBusy(false);
      }
    }, 300);
    return () => {
      gone = true;
      window.clearTimeout(t);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [job, p.paint]);

  /** Go to move `n`. One request runs at a time; the newest position asked for wins. */
  const seek = useCallback(async (n: number) => {
    setPos(n);
    want.current = n;
    if (inFlight.current) return;
    inFlight.current = true;
    try {
      while (want.current !== null) {
        const w = want.current;
        want.current = null;
        await cutTo(w, false);
      }
    } catch (e) {
      p.onMsg({ level: "error", text: `Couldn't simulate: ${errText(e)}` });
      setPlaying(false);
    } finally {
      inFlight.current = false;
    }
  }, [cutTo, p]);

  // Playing: step forward a slice at a time, each after the last one is drawn.
  const posRef = useRef(pos);
  posRef.current = pos;
  useEffect(() => {
    if (!playing || !total) return;
    let stop = false;
    const secs = SPEEDS[speed][1];
    const tick = async () => {
      if (stop) return;
      const t0 = performance.now();
      const step = Math.max(1, Math.round(total / (secs * 12)));
      const next = Math.min(total, posRef.current + step);
      await seek(next);
      if (stop) return;
      if (next >= total) return setPlaying(false);
      window.setTimeout(tick, Math.max(0, 83 - (performance.now() - t0)));
    };
    tick();
    return () => {
      stop = true;
    };
  }, [playing, speed, total, seek]);

  const play = () => {
    if (playing) return setPlaying(false);
    if (pos >= total) seek(0).then(() => setPlaying(true));
    else setPlaying(true);
  };
  const at = marks.filter((m) => m.seg <= pos).pop();
  const prevMark = () => {
    setPlaying(false);
    const m = [...marks].reverse().find((x) => x.seg < pos);
    seek(m ? m.seg : 0);
  };
  const nextMark = () => {
    setPlaying(false);
    const m = marks.find((x) => x.seg > pos);
    seek(m ? m.seg : total);
  };

  const go = (v: ViewName) => {
    setView(v);
    scene.current?.setView(v);
  };
  return (
    <div className="cam-sim">
      <div ref={host} className="cam-sim-host" />
      <div className="cam-sim-views seg xs">
        {([["iso", "3D"], ["top", "Top"], ["front", "Front"], ["right", "Side"]] as const).map(([v, l]) => (
          <button key={v} className={view === v ? "on" : ""} onClick={() => go(v)}>{l}</button>
        ))}
      </div>
      {noGl && <div className="viewer-empty">3D view needs WebGL, which is turned off here.</div>}
      {busy && !noGl && <div className="cam-sim-busy">Simulating…</div>}
      {total > 0 && (
        <div className="cam-play" role="group" aria-label="Simulation">
          <button className="btn sm icon ghost" onClick={prevMark} title="Back to the start of this toolpath (or the one before)" aria-label="Previous toolpath">
            <svg className="ico" width="16" height="16" viewBox="0 0 16 16"><path d="M4 3v10M13 3L6 8l7 5z" /></svg>
          </button>
          <button className="btn sm icon cam-play-btn" onClick={play} title={playing ? "Pause" : "Play the cut"} aria-label={playing ? "Pause" : "Play"}>
            {playing
              ? <svg className="ico" width="16" height="16" viewBox="0 0 16 16"><path d="M5 3v10M11 3v10" /></svg>
              : <svg className="ico" width="16" height="16" viewBox="0 0 16 16"><path d="M5 3l8 5-8 5z" /></svg>}
          </button>
          <button className="btn sm icon ghost" onClick={nextMark} title="Skip to the next toolpath" aria-label="Next toolpath">
            <svg className="ico" width="16" height="16" viewBox="0 0 16 16"><path d="M12 3v10M3 3l7 5-7 5z" /></svg>
          </button>
          <div className="cam-play-track">
            <input type="range" min={0} max={total} value={pos} onChange={(e) => { setPlaying(false); seek(Number(e.target.value)); }} aria-label="How far the job has cut" />
            {marks.map((m) => (
              <span key={m.name + m.seg} className="cam-play-mark" style={{ left: `${(m.seg / total) * 100}%` }} title={m.name} />
            ))}
          </div>
          <span className="cam-play-name small" title={at?.name}>{pos >= total ? "Finished" : pos === 0 ? "Start" : at?.name ?? ""}</span>
          <div className="seg xs" role="group" aria-label="Speed">
            {SPEEDS.map(([l], i) => <button key={l} className={speed === i ? "on" : ""} onClick={() => setSpeed(i)}>{l}</button>)}
          </div>
        </div>
      )}
    </div>
  );
}
