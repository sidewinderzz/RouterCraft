// The run of files loaded together: order, bit, status. Click a row to load it; the arrows
// reorder; the last button skips (or un-skips) a file. Drawn as one joined list with hairlines,
// the loaded file in the theme's selected colour, like the other lists in the app.
import { useLayoutEffect, useRef, useState } from "react";
import { fromMm, type Units } from "../format";
import { bitLabel, queue, useQueue, type QItem, type QStatus } from "./jobQueue";
import { saveQueue } from "./saveJob";
import { Icon, type IconName } from "./ui";

/** "leveled" tag for a file bent to the height map; red when its check against the flat file failed. */
function LevelTag({ it, any, units }: { it: QItem; any: boolean; units: Units }) {
  if (!it.flat) return any ? <span className="badge warn" title="This file is flat: it has not been bent to the height map.">flat</span> : null;
  const c = it.level;
  if (c && !c.ok) return <span className="badge bad" title={c.problems.join(" ")}>check failed</span>;
  const n = (mm: number, inchPlaces: number) => fromMm(mm, units).toFixed(units === "in" ? inchPlaces : inchPlaces - 1);
  const tip = c
    ? `Bent to the height map (Z moved ${n(c.shift[0], 4)} to ${n(c.shift[1], 4)} ${units}). Checked against ${it.flat.name}: largest difference ${n(c.worst, 5)} ${units}.${c.outside ? " Part of it is outside the measured area." : ""}`
    : "Bent to the height map. It could not be checked.";
  return <span className="badge ok" title={tip}>leveled</span>;
}

const MARK: Record<QStatus, { icon: IconName; fill?: boolean } | null> = {
  waiting: null,
  loaded: { icon: "play", fill: true },
  running: { icon: "play", fill: true },
  done: { icon: "check" },
  skipped: { icon: "minus" },
  stopped: { icon: "stop", fill: true },
};
const SAYS: Record<QStatus, string> = { waiting: "Waiting", loaded: "Loaded", running: "Running", done: "Done", skipped: "Skipped", stopped: "Stopped" };

export function QueueList({ name, active, units }: { name: string; active: boolean; units: Units }) {
  const q = useQueue();
  const shown = q.items.length >= 2 && q.items[q.cur]?.name === name;
  // The list is the one part of the Job tab that gives: it takes the room the rest of the tab
  // leaves and scrolls inside itself past that, so the buttons under it never slide off screen.
  const list = useRef<HTMLOListElement>(null);
  const [max, setMax] = useState<number | null>(null);
  useLayoutEffect(() => {
    const ol = list.current;
    const body = ol?.closest<HTMLElement>(".right-body");
    const panel = ol?.closest<HTMLElement>(".panel");
    if (!ol || !body || !panel) return;
    const fit = () => {
      if (!panel.offsetHeight) return; // the Tools tab is showing
      const cs = getComputedStyle(body);
      const rest = panel.offsetHeight - ol.offsetHeight;
      const room = body.clientHeight - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom) - rest;
      const row = ol.firstElementChild?.getBoundingClientRect().height ?? 34;
      setMax(Math.max(Math.round(row * 3), Math.floor(room)));
    };
    fit();
    const ro = new ResizeObserver(fit);
    ro.observe(body);
    ro.observe(panel);
    return () => ro.disconnect();
  }, [shown, q.items.length]);
  if (!shown) return null;
  const anyLeveled = q.items.some((x) => x.flat);
  const left = q.items.filter((x) => x.status === "waiting" || x.status === "loaded" || x.status === "stopped").length;
  return (
    <div className="queue">
      <div className="queue-head">
        <span className="grow">File {q.cur + 1} of {q.items.length}{left ? "" : " · all done"}</span>
        <button className="btn xs ghost" onClick={() => saveQueue(q.items)} title={`Saves a copy of every file in this list, exactly as RouterCraft will run it${anyLeveled ? ", with the leveling check report" : ""}, in a new folder in Downloads`}>Save files</button>
        {!active && <button className="btn xs ghost" onClick={() => queue.clear()} title="Keep this file loaded, forget the rest">Clear list</button>}
      </div>
      <ol ref={list} style={max === null ? undefined : { maxHeight: max }}>
        {q.items.map((it, i) => {
          const bit = bitLabel(it);
          const busy = active || it.status === "running";
          const mark = MARK[it.status];
          return (
            <li key={`${i}-${it.name}`} className={`q-${it.status}${i === q.cur ? " cur" : ""}`}>
              <span className="q-mark" role="img" aria-label={SAYS[it.status]} title={SAYS[it.status]}>{mark ? <Icon name={mark.icon} fill={mark.fill} size={12} /> : <span className="q-n">{i + 1}</span>}</span>
              <button className="q-name" disabled={busy || i === q.cur} onClick={() => queue.load(i)} title={`${it.name}${bit ? `\n${bit}` : ""}`}>
                <span className="q-file"><span className="q-fname">{it.name}</span><LevelTag it={it} any={anyLeveled} units={units} /></span>
                <span className="q-bit">{bit ?? "bit not named in file"}</span>
              </button>
              <span className="q-acts">
                <button className="q-act" disabled={active || i === 0} onClick={() => queue.move(i, -1)} aria-label="Move up" title="Move up"><Icon name="up" /></button>
                <button className="q-act" disabled={active || i === q.items.length - 1} onClick={() => queue.move(i, 1)} aria-label="Move down" title="Move down"><Icon name="down" /></button>
                <button className="q-act" disabled={busy || it.status === "done"} onClick={() => queue.skip(i)} aria-label={it.status === "skipped" ? "Don't skip" : "Skip"} title={it.status === "skipped" ? "Don't skip" : "Skip this file"}>
                  <Icon name={it.status === "skipped" ? "undo" : "skip"} />
                </button>
              </span>
            </li>
          );
        })}
      </ol>
    </div>
  );
}
