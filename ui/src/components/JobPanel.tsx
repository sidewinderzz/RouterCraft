import { useEffect, useState } from "react";
import { api, call, callDesktop, errText, isTauri } from "../api/backend";
import type { ReactNode } from "react";
import type { Analysis, ToolInfo } from "../api/types";
import { ImportHelp } from "./ImportHelp";
import { store, type MachineHandle } from "../api/useMachine";
import { feedUnit, fmtDuration, fmtFeed, fmtInt, fmtLen, type Units, fromMm } from "../format";
import { JobExtras, type LibTool } from "./JobExtras";
import { LiveAdjust } from "./LiveAdjust";
import { confirmDialog, Info, Menu, MenuItem, NumInput } from "./ui";
import { TRACE_KINDS, traceKind, type TraceKind } from "./traceKinds";
import { useJobStock } from "../jobstock";
import { Overrides } from "./DroPanel";
import { StockCard, toolValues } from "./ToolsPanel";
import { runTool, splitLines } from "./runTool";
import { bitCheckBeforeJob, measureBit } from "./bitsetter";
import { bitAt, bitFrom, bitText, dialText, firstBit, midChanges } from "../bits";
import { moment, ownHold, ownMove, stopButton } from "../keys";
import { jobActions } from "./jobActions";
import { QueueList } from "./QueueList";
import { queue } from "./jobQueue";
import type { Prefs, SetPrefs } from "../prefs";

type Props = {
  prefs: Prefs;
  setPrefs: SetPrefs;
  tools: ToolInfo[];
  /** which tab is showing; the Start / Pause / Stop row stays under both */
  tab: "job" | "tools";
  /** the Tools tab's content */
  toolsPane: ReactNode;
  stockTop: number;
  m: MachineHandle;
  analysis: Analysis | null;
  units: Units;
  onOpen: () => void;
  fitWarning: string | null;
  /** e.g. "This job runs into Screw 1 (line 2,180)." */
  hitWarning: string | null;
  /** Marked screws the job isn't checked against, because nobody knows where they are any more. */
  screwNote: string | null;
};

/** The Stop button. Whatever moves is stopped at once; only a job that stands still is asked about. */
export async function stopJob(m: MachineHandle) {
  const what = stopButton(moment(m));
  if (!what) return;
  if (what === "now") return void m.act("Stop", api.jobStop);
  if (what === "move") m.act("Stop", api.halt);
  const ok = await confirmDialog({
    title: what === "move" ? "Move stopped. End the job too?" : "End the job?",
    body: "It can't be resumed afterwards, only started again from a line you pick.",
    confirmLabel: "End the job",
    tone: "danger",
  });
  if (ok) m.act("Stop job", api.jobStop);
}

/** Checks the backend makes itself when a job starts, that you may overrule. */
const MAY_CONFIRM: { says: RegExp; send: { confirm_laser?: boolean; confirm_hits?: boolean }; title: string }[] = [
  { says: /laser mode/, send: { confirm_laser: true }, title: "The controller is in laser mode" },
  { says: /runs into a screw or clamp/, send: { confirm_hits: true }, title: "Start into a marked screw?" },
];

async function startJob(m: MachineHandle, opts: Parameters<typeof api.jobStart>[0]) {
  try {
    await api.jobStart(opts);
  } catch (e) {
    const says = errText(e);
    const ask = MAY_CONFIRM.find((c) => c.says.test(says) && !Object.keys(c.send).some((k) => opts?.[k as keyof typeof c.send]));
    if (!ask) return m.toast("error", `Start job: ${says}`);
    const ok = await confirmDialog({ title: ask.title, caution: says.replace(/ Confirm to start anyway\.$/, ""), confirmLabel: "Start anyway", tone: "danger" });
    if (ok) await startJob(m, { ...opts, ...ask.send });
  }
}

/** What the CAM had to say about this job. The first few in full: the panel has to fit a laptop. */
function CamNotes({ notes }: { notes: string[] }) {
  const [all, setAll] = useState(false);
  const shown = all || notes.length <= 3 ? notes : notes.slice(0, 2);
  return (
    <div className="warning" role="note">
      {shown.map((n, i) => <div key={i}>{n}</div>)}
      {shown.length < notes.length && <button className="btn xs" onClick={() => setAll(true)}>{notes.length - shown.length} more</button>}
    </div>
  );
}

/** What a waiting job needs from you comes into view by itself: in a small window it sits further down. */
const intoView = (card: HTMLElement | null) => card?.scrollIntoView({ block: "nearest" });

export function JobPanel({ m, analysis: a, units, onOpen, fitWarning, hitWarning, screwNote, stockTop, prefs, setPrefs, tools, tab, toolsPane }: Props) {
  const { job, act } = m;
  const [fromOn, setFromOn] = useState(false);
  const [fromLine, setFromLine] = useState(1);
  const st = job.state;
  // A trace dry run stands in for the real job; the real one is kept and comes back afterwards.
  const [origin, setOrigin] = useState<string | null>(null);
  useEffect(() => {
    call<string | null>("job_origin").then(setOrigin, () => setOrigin(null));
  }, [a?.name]);
  const backToJob = () => act("Back to job", () => call("job_restore"));
  // Bit names come from the file; the tool library fills in for a file that only gives a number.
  const [lib, setLib] = useState<LibTool[]>([]);
  useEffect(() => {
    call<LibTool[]>("toollib_list").then(setLib, () => setLib([]));
  }, [a?.name]);
  const need = (b: ReturnType<typeof firstBit>) => ({ bit: bitText(b, lib), dial: dialText(b?.rpm, prefs.router) });
  // At a bit change: can the BitSetter carry Z zero over to the new bit? Only when the bit that
  // just came out was measured and Z zero hasn't been set again since.
  const [carry, setCarry] = useState<boolean | null>(null);
  useEffect(() => {
    if (st !== "tool_change") return setCarry(null);
    if (!prefs.bitSetter) return setCarry(false);
    call<{ plan: string }>("bitsetter_state").then((r) => setCarry(r.plan === "shift"), () => setCarry(false));
  }, [st, prefs.bitSetter]);
  const changeTo = st === "tool_change" ? bitAt(a, job.src_line) ?? (job.tool != null ? { tool: job.tool, name: null, rpm: null } : null) : null;
  const toFront = prefs.bitChangeFront && !!m.safety?.homed;
  const measureAndResume = async () => {
    // The spindle is already at the front and the new bit is in: straight to the BitSetter,
    // then on with the job. This press is the one confirmation.
    if (await measureBit(prefs, { mode: "shift", quiet: true, swapped: true })) act("Resume", api.jobResume);
  };
  useEffect(() => {
    if (origin && st === "done" && !job.check_mode) backToJob();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [st]);
  const running = st === "running";
  const paused = st === "paused" || st === "hold";
  const active = m.jobActive;
  const total = job.total || a?.lines || 0;
  const pct = total > 0 ? Math.min(100, (job.acked / total) * 100) : 0;
  const canStart = m.connected && !!a && !active && m.state === "Idle";
  // The machine is moving on its own (Move here, a macro, a jog, measuring at a bit change) or
  // held: Pause, Resume and Stop work on that move too.
  const k = moment(m);
  const manualMoving = ownMove(k);
  const manualHeld = ownHold(k);
  const b = a?.bounds;

  const start = async () => {
    if (hitWarning) {
      const ok = await confirmDialog({
        title: "Start into a marked screw?",
        caution: <>{hitWarning} The bit will hit metal unless the screw or clamp has been moved.</>,
        confirmLabel: "Start anyway",
        tone: "danger",
      });
      if (!ok) return;
    }
    // Started at a bit change, the job stops there for the new bit: that is the question.
    const part = !!a && fromOn && fromLine > 1 ? bitFrom(a, fromLine) : null;
    if (part) {
      const ok = await confirmDialog({
        title: `Start from line ${fmtInt(fromLine)}?`,
        body: part.stops ? (
          <p>
            Line {fmtInt(fromLine)} is a bit change. RouterCraft raises Z, waits for {bitText(part.bit, lib) ?? "the next bit"} with the router off, and
            cuts from there on once you press Resume.
          </p>
        ) : (
          <p>
            RouterCraft restores units, distance mode, work offset, spindle, coolant and feed from the lines before it, raises Z,
            moves to the start XY and then plunges into the cut at line {fmtInt(fromLine)}.
          </p>
        ),
        confirmLabel: "Start",
        tone: "go",
      });
      if (!ok) return;
    }
    if (!origin && !part?.stops) {
      // The next file of a queue wants another bit: the queue's own label when the file's
      // analysis has no name for it.
      const queued = a && !part ? queue.bitChange(a.name) : null;
      const n = need(part ? part.bit : firstBit(a));
      const later = part ? (a?.bits ?? []).filter((b) => b.m6 && b.line > fromLine).length : midChanges(a);
      if (!(await bitCheckBeforeJob(prefs, { bit: n.bit ?? queued, dial: n.dial, change: !!queued, later, opens: !part && !!firstBit(a)?.m6 }))) return;
    }
    // The bit was just checked (unless that check is turned off), so a tool change at the very
    // top of the file doesn't stop to ask again.
    const bit_ready = !!origin || prefs.bitCheck !== "off";
    await startJob(m, { ...(fromOn && fromLine > 1 ? { from_line: fromLine } : {}), ...(hitWarning ? { confirm_hits: true } : {}), bit_ready });
  };
  jobActions.start = canStart ? start : undefined;
  // "Start from a line" in the Tools tab lands here.
  jobActions.fromLine = a && !active ? (line?: number) => { setFromOn(true); if (line && line > 0) setFromLine(Math.min(line, a.lines)); setPrefs({ rightTab: "job" }); } : undefined;

  // Trace: the bit follows an outline with the spindle off, hovering above the stock. One
  // button, three kinds behind its ▼: round the whole cut area (organic), round each part, or
  // round the stock. Made fresh from the loaded job each time; the lap is
  // drawn in orange and it asks before it moves. Settings are the Trace card in Tools.
  const traceTool = tools.find((t) => t.id === "perimeter");
  const { box } = useJobStock();
  const kind = traceKind(traceTool ? toolValues(traceTool, prefs).kind : null);
  const setKind = (k: TraceKind) => setPrefs((pr) => ({ toolInputs: { ...pr.toolInputs, perimeter: { ...pr.toolInputs.perimeter, kind: k } } }));
  const trace = async () => {
    if (!traceTool) return;
    if (kind === "stock" && !box) {
      store.toast("warn", "Trace round the stock needs the stock size. Set it under Stock here in the Job tab.");
      return;
    }
    const values: Record<string, unknown> = { ...toolValues(traceTool, prefs), kind, ...(box ? { stock: [box.x0, box.y0, box.x0 + box.width, box.y0 + box.depth], stock_top: box.top } : {}) };
    if (!jobActions.askLap) {
      await runTool(traceTool, values);
      return;
    }
    const r = await act("Trace", () => api.toolRun(traceTool.id, values));
    if (!r?.gcode) return;
    // Draw the laps in orange and ask on the 3D view itself, so they can be seen while deciding.
    const d = r.data as { loops?: [number, number][][]; outline?: [number, number][]; hover?: number } | undefined;
    jobActions.showLap?.(d?.loops ?? (d?.outline ? [d.outline] : null), d?.hover ?? (Number(values.hover) || 12.7));
    const ok = await jobActions.askLap({ text: r.message ?? "", warnings: r.warnings });
    if (ok) await act("Trace", () => api.sendLines(splitLines(r.gcode!), "Trace"));
    else jobActions.showLap?.(null, 0);
  };
  // The whole job as a dry run (every move, hovering, spindle off): rare, so it sits at the
  // bottom of the Trace menu. It loads as a job of its own; Start runs it.
  const dryTool = tools.find((t) => t.id === "trace");
  const dryRun = async () => {
    if (!dryTool) return;
    const r = await runTool(dryTool, { ...toolValues(dryTool, prefs), ...(box ? { stock_top: box.top } : {}) });
    if (r?.message) store.toast(r.warnings.length ? "warn" : "info", [r.message, ...r.warnings].join(" "));
  };
  jobActions.trace = canStart && traceTool ? trace : undefined;

  return (
    <>
    <div className="right-body">
    <section className="panel" hidden={tab !== "job"}>
      <div className="panel-head">
        <span className="panel-title row tight">{a ? "Loaded" : "No job loaded"}<ImportHelp /></span>
        <div className="row tight">
          {a && !active && (
            <button className="btn xs ghost" onClick={() => { queue.clear(); act("Close job", api.jobUnload); }} title="Unload this job">Close</button>
          )}
          {a && <button className="btn xs ghost" onClick={saveJobCopy} title="Save the loaded G-code as a file, exactly as it will run (a leveled copy included)">Save…</button>}
          <button className="btn sm" onClick={onOpen} disabled={active}>Open file</button>
        </div>
      </div>

      {m.c2d?.state === "working" && (
        <div className="tool-note row tight">
          <span className="spin" /> Carbide Create: {m.c2d.text || `extracting toolpaths from ${m.c2d.file}`}
        </div>
      )}

      {!a ? (
        <button className="drop" onClick={onOpen}>
          <strong>Drop G-code, a zip or a Carbide Create file here</strong>
          <span className="hint">.nc .gcode .tap .ngc · .zip (a whole project: G-code, stock.step, notes, references) · .c2d · or click to browse</span>
        </button>
      ) : (
        <>
          <div className="filename" title={a.name}>{a.name}</div>
          <QueueList name={a.name} active={active} units={units} />
          {origin && (
            <div className="tool-note row" style={{ alignItems: "center", gap: 8 }}>
              <span className="grow">Dry run of {origin}. The real job comes back when the trace finishes.</span>
              <button className="btn sm" disabled={m.jobActive} onClick={backToJob}>Back to job</button>
            </div>
          )}
          <div className="stats">
            <div className="srow">
              <div><div className="k">Size</div><div className="v">{b ? `${fromMm(b.max[0] - b.min[0], units).toFixed(units === "in" ? 3 : 1)} × ${fmtLen(b.max[1] - b.min[1], units)}` : "—"}</div></div>
              <div><div className="k">Time</div><div className="v">{fmtDuration(a.est_ms)}</div></div>
            </div>
            <div className="srow">
              <div><div className="k">Feeds</div><div className="v">{a.feeds[1] > 0 ? `${fmtFeed(a.feeds[0], units)}–${fmtFeed(a.feeds[1], units)}` : "—"} <small>{feedUnit(units)}</small></div></div>
              <div><div className="k">Depth</div><div className="v">{b ? fmtLen(Math.max(0, -b.min[2]), units, units === "in" ? 3 : 2) : "—"}</div></div>
            </div>
            <div className="srow">
              {(a.bits ?? []).length ? (
                <div><div className="k">Bit changes</div><div className="v">{midChanges(a)}{a.units === "in" && <small> · inch file</small>}</div></div>
              ) : (
                <div><div className="k">Tools</div><div className="v" title={a.tools.map((t) => `T${t}`).join(" ")}>{a.tools.length ? a.tools.map((t) => `T${t}`).join(" ") : "—"}{a.units === "in" && <small> · inch file</small>}</div></div>
              )}
              <div><div className="k">Lines</div><div className="v">{fmtInt(a.lines)}</div></div>
            </div>
          </div>
          {(a.bits ?? []).some((b) => bitText(b, lib) || dialText(b.rpm, prefs.router)) && (
            <ol className="job-bits" aria-label="Bits this job uses, in order">
              {(a.bits ?? []).map((b, i) => (
                <li key={i} className={changeTo && b.line === (changeTo as { line?: number }).line ? "now" : ""}>
                  <span className="jb-name">{bitText(b, lib) ?? "Bit"}</span>
                  <span className="jb-dial">{dialText(b.rpm, prefs.router)?.replace(/^Router /, "") ?? (b.rpm ? `${Math.round(b.rpm).toLocaleString("en-US")} rpm` : "")}</span>
                </li>
              ))}
            </ol>
          )}
          {!!a.notes?.length && <CamNotes key={a.name} notes={a.notes} />}
          {a.warnings.map((w) => (
            <div className="hint" key={w}>{w}</div>
          ))}
        </>
      )}
      {fitWarning && <div className="warning">{fitWarning}</div>}
      {hitWarning && <div className="warning">{hitWarning}</div>}
      {a && screwNote && <div className="warning">{screwNote}</div>}

      {st === "tool_change" && (
        <div className="toolchange" role="alert" ref={intoView}>
          <div className="tc-title">
            Change bit{" "}
            {prefs.bitSetter ? (
              <Info>
                The router is off{toFront ? " and the spindle comes to the front" : ""}. Put this bit in and tighten it. One press then measures it on the
                BitSetter, moves Z zero by the difference in length and carries on with the job. Jogging is allowed. If you set Z zero by hand with the new bit
                instead, press Resume.
              </Info>
            ) : (
              <Info>
                The router is off{toFront ? " and the spindle comes to the front" : ""}. Put this bit in and tighten it, then jog to the stock and set Z zero with it, by
                hand or with the touch plate. Resume carries on with the job from where it stopped.
              </Info>
            )}
          </div>
          <div className="bit-next">{bitText(changeTo, lib) ?? "Next bit"}</div>
          {dialText(changeTo?.rpm, prefs.router) && <div className="bit-dial">{dialText(changeTo?.rpm, prefs.router)}</div>}
          {carry === false ? (
            <div className="tc-sub">{prefs.bitSetter ? "The last bit wasn't measured, so set Z zero with this bit, then press Resume." : "Put it in and set Z zero with it, then press Resume."}</div>
          ) : (
            <button className="btn go" disabled={!m.idle || carry === null} onClick={measureAndResume}>Bit is in: measure and resume</button>
          )}
        </div>
      )}
      {st === "paused" && job.message?.includes("router has not been turned on") && (
        <div className="errorcard" role="alert" ref={intoView}>
          <div className="tc-title">Router is off</div>
          <div className="tc-sub">{job.message}</div>
        </div>
      )}
      {st === "error_paused" && (
        <div className="errorcard" role="alert" ref={intoView}>
          <div className="tc-title">{job.message ?? "Paused on an error"}</div>
          <div className="tc-sub">Resume skips line {job.error_line ? fmtInt(job.error_line) : "?"} and carries on. Stop ends the job.</div>
        </div>
      )}
      {(st === "done" || st === "stopped") && job.message && <div className={st === "done" ? "tool-note" : "hint"}>{job.message}</div>}


      {/* Shown as soon as a job is loaded, so the feed can be turned down before Start. */}
      {(active || (a && m.connected)) && <Overrides m={m} feeds={a?.feeds} units={units} waiting={!active} />}

      {a && !active && fromOn && (
        <div className="row job-opts">
          <span className="nowrap">Start from line</span>
          <NumInput className="from-line" value={fromLine} min={1} max={a.lines} onChange={(v) => setFromLine(Math.max(1, Math.round(v)))} aria-label="Start line" />
          <span className="grow" />
          <button className="btn xs" onClick={() => jobActions.showLine?.(fromLine)} title="Show the job up to this line in the 3D view. Drag the slider under the 3D view to another spot and press Start from here to change it.">Show</button>
          <button className="btn xs ghost" onClick={() => setFromOn(false)} title="Start from the top again">✕</button>
        </div>
      )}

      <StockCard units={units} prefs={prefs} setPrefs={setPrefs} open={prefs.openTool === "stock"} onToggle={() => setPrefs({ openTool: prefs.openTool === "stock" ? null : "stock" })} />

      <JobExtras
        jobState={st}
        active={active}
        noHome={!!m.safety?.no_home}
        onResume={(line) => { setFromOn(true); setFromLine(line); jobActions.showLine?.(line); }}
        lead={
          a && !active ? (
            <>
              <button className="btn sm" disabled={!canStart} onClick={() => act("Check job", api.jobCheck)} title="Runs the whole file through the controller's check mode. Nothing moves; errors are reported.">
                Check
              </button>
              {!origin && traceTool && (
                <div className="split-btn trace-btn">
                  <button className="btn sm" disabled={!canStart} onClick={trace} title={`${TRACE_KINDS.find((k) => k.id === kind)!.hint} Spindle off, hovering above the stock. The lap is shown in orange and you confirm before it moves.`}>
                    Trace <small>{kind}</small>
                  </button>
                  <Menu className="btn sm" align="right" title="What the trace follows" aria-label="What the trace follows" label={<span className="caret">▼</span>}>
                    {(close) => (
                      <>
                        {TRACE_KINDS.map((k) => (
                          <MenuItem key={k.id} checked={kind === k.id} disabled={k.id === "stock" && !box} title={k.id === "stock" && !box ? "Set the stock size first (Stock, below)" : k.hint} onClick={() => { close(); setKind(k.id); }}>
                            {k.menu}
                          </MenuItem>
                        ))}
                        <div className="menu-sep" />
                        <MenuItem onClick={() => { close(); setPrefs({ rightTab: "tools", openTool: "perimeter" }); }}>Height, speed and clearance…</MenuItem>
                        {dryTool && (
                          <MenuItem onClick={() => { close(); dryRun(); }} title="Makes a copy of the whole job that hovers above Z0 with the spindle off, every move of it, and loads it. Start runs it; Back to job brings the real one back.">
                            Whole job as a dry run…
                          </MenuItem>
                        )}
                      </>
                    )}
                  </Menu>
                </div>
              )}
              <button className="btn sm" onClick={() => jobActions.moveJob?.()} title="Slide the job in X and Y in the 3D view, for example to miss a screw">
                Move job
              </button>
            </>
          ) : null
        }
      />

      {a && <LiveAdjust m={m} analysis={a} units={units} stockTop={stockTop} />}
    </section>
    {tab === "tools" && toolsPane}
    </div>

    <div className="panel job-foot">
      {a && (
        <>
          <div className="progress" aria-label="Job progress">
            <div style={{ width: `${pct}%` }} className={st === "error_paused" ? "bad" : st === "tool_change" || paused ? "hold" : ""} />
          </div>
          <div className="row progress-meta mono">
            <span>
              {fmtInt(job.acked)} / {fmtInt(total)} · {pct.toFixed(1)}%
            </span>
            <span className="grow" />
            <span title="elapsed / remaining">
              {fmtDuration(job.elapsed_ms)}
              {job.remaining_ms !== null && active ? ` · ${fmtDuration(job.remaining_ms)} left` : ""}
            </span>
          </div>
        </>
      )}

      <div className="job-buttons">
        {(active && !running) || manualHeld ? (
          <button key="resume" className="btn go big" disabled={manualMoving || k.state === "Home"} onClick={() => act("Resume", api.jobResume)} title={manualHeld ? "Carry on with the paused move" : undefined}>
            {st === "error_paused" && !manualHeld ? "Skip & resume" : "Resume"}
          </button>
        ) : (
          <button key="start" className="btn go big" disabled={!canStart} onClick={start}>Start</button>
        )}
        <button
          className="btn warn big"
          disabled={!running && !manualMoving}
          onClick={() => act("Pause", api.jobPause)}
          title={manualMoving ? "Pause this move (feed hold). Resume carries on." : undefined}
        >
          Pause
        </button>
        <button
          className="btn danger big"
          disabled={!stopButton(k)}
          onClick={() => stopJob(m)}
          title={manualMoving || manualHeld ? `Stop this move and cancel the rest of it. Position is kept.${active ? " The job stays until you end it." : ""}` : undefined}
        >
          Stop
        </button>
      </div>

    </div>
    </>
  );
}

/** Save the loaded job's G-code (as it will run: a leveled copy is what's loaded) to a file. */
async function saveJobCopy() {
  try {
    const j = await call<{ name: string; text: string }>("job_text");
    const bytes = new TextEncoder().encode(j.text);
    if (isTauri) {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const path = await save({ title: `Save ${j.name}`, defaultPath: j.name, filters: [{ name: "G-code", extensions: ["nc", "gcode", "ngc", "tap"] }] });
      if (!path) return;
      let bin = "";
      for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
      await callDesktop("project_file_save", { path, b64: btoa(bin) });
      store.toast("info", `Saved ${path}`);
    } else {
      const a = document.createElement("a");
      a.href = URL.createObjectURL(new Blob([bytes], { type: "text/plain" }));
      a.download = j.name;
      a.click();
      setTimeout(() => URL.revokeObjectURL(a.href), 1000);
    }
  } catch (e) {
    store.toast("error", `Save G-code: ${errText(e)}`);
  }
}
