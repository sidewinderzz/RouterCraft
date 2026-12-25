// MOCK ONLY (?mock in the URL). A fake GRBL 1.1 machine + fake gantry-core behind the same
// call()/event interface, good enough to click through every panel without hardware or Rust.
import { counted } from "../../format";
import { Emitter, type LinkState, type Transport } from "../backend";
import type {
  Recover,
  ConsoleKind, GantryEvent, JobState, Macro, MachineState, Offsets, Screw, ToolResult, Vec3,
} from "../types";
import { analyzeMock, type MockAnalysis } from "./analyze";
import { demoJob } from "./demo";
import * as T from "./tools";

const SPEED = 8; // job runs 8x faster than real time
const LIMITS: [Vec3, Vec3] = [[-1250, -1250, -150], [0, 0, 0]];
const WCS = ["G54", "G55", "G56", "G57", "G58", "G59"] as const;

const DEFAULT_SETTINGS: Record<string, string> = {
  $0: "10", $1: "255", $2: "0", $3: "5", $4: "0", $5: "0", $6: "1", $10: "255", $11: "0.010", $12: "0.002", $13: "0",
  $20: "1", $21: "1", $22: "1", $23: "0", $24: "100.000", $25: "3000.000", $26: "250", $27: "3.000",
  $30: "24000", $31: "0", $32: "0", $100: "200.000", $101: "200.000", $102: "200.000",
  $110: "10000.000", $111: "10000.000", $112: "4000.000", $120: "750.000", $121: "750.000", $122: "500.000",
  $130: "1250.000", $131: "1250.000", $132: "150.000",
};

const DEFAULT_MACROS: Macro[] = [
  { name: "Park back right", gcode: "G53 G0 Z-1\nG53 G0 X-5 Y-5", description: "Raise Z, then park at the back right corner" },
  { name: "Spindle warm-up", gcode: "M3 S10000\nG4 P30\nM3 S18000\nG4 P30\nM5", description: "1 minute warm-up" },
  { name: "Check modes", gcode: "$G\n$#", description: "Print active modes and offsets" },
  { name: "Center probe (gSender)", gcode: "%X0=[posx]\nG91 G38.2 X50 F150\n%X1=[posx]\nG90 G0 X[(X0+X1)/2]", description: "Imported from gSender" },
];

type Move = { to: Vec3; feed: number; kind: "jog" | "move" | "home" | "probe"; after?: () => void };
type Ls = { get<T>(k: string, d: T): T; set(k: string, v: unknown): void };
const ls: Ls = {
  get(k, d) {
    try {
      const v = localStorage.getItem("gantry.mock." + k);
      return v ? JSON.parse(v) : d;
    } catch {
      return d;
    }
  },
  set(k, v) {
    try {
      localStorage.setItem("gantry.mock." + k, JSON.stringify(v));
    } catch {
      /* ignore */
    }
  },
};
const r3 = (v: number) => Math.round(v * 1000) / 1000;
const sub = (a: Vec3, b: Vec3): Vec3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const add = (a: Vec3, b: Vec3): Vec3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
const clampLim = (p: Vec3): Vec3 => p.map((v, i) => Math.min(LIMITS[1][i], Math.max(LIMITS[0][i], v))) as Vec3;

class MockMachine implements Transport {
  readonly kind = "mock" as const;
  private ev = new Emitter<GantryEvent>();

  private conn: "disconnected" | "connecting" | "connected" = "disconnected";
  private port: string | null = null;
  private state: MachineState = "Idle";
  private mpos: Vec3 = [-612.4, -640.1, -12.5];
  private offsets: Record<string, Vec3> = {
    G54: [-1075.4, -1105.4, -95.0], G55: [-600, -600, -80], G56: [0, 0, 0], G57: [0, 0, 0], G58: [0, 0, 0], G59: [0, 0, 0],
    G28: [-5, -5, -1], G30: [-5, -1245, -1], G92: [0, 0, 0],
  };
  private wcs = "G54";
  private absMode = true;
  private ov: Vec3 = [100, 100, 100];
  private spindle = 0;
  private curFeed = 0;
  private checkMode = false;
  private settings = { ...DEFAULT_SETTINGS };
  private moves: Move[] = [];
  private lineQ: { line: string; label?: string }[] = [];
  private blockEnding: string | null = null;
  private prb: Vec3 = [0, 0, 0];

  private job: MockAnalysis | null = null;
  private jobState: JobState = "none";
  private jobT = 0; // simulated job time, ms
  private cum: Float64Array = new Float64Array(0);
  private stops: { t: number; line: number; msg: string; kind: "tool" | "error" }[] = [];
  private nextStop = 0;
  private elapsed = 0;
  private message: string | null = null;
  private errorLine: number | null = null;

  private macros: Macro[] = ls.get("macros", DEFAULT_MACROS);
  private screws: Screw[] = ls.get("screws", [
    { id: "s1", label: "Screw 1", mx: -872.2, my: -1029.2, mz: -93.7 },
    { id: "s2", label: "Screw 2", mx: -1100.8, my: -1130.8, mz: -93.7 },
  ]);
  private ticks = 0;
  private last = performance.now();

  constructor() {
    window.setInterval(() => this.tick(), 50);
    if (new URLSearchParams(location.search).has("demo")) {
      const d = demoJob();
      window.setTimeout(() => this.loadJob(d.name, d.text), 50);
    }
  }

  // ------------------------------------------------------------ transport
  onEvent(cb: (e: GantryEvent) => void) {
    return this.ev.on(cb);
  }
  onLink() {
    return () => {};
  }
  link(): LinkState {
    return "open";
  }
  async call(cmd: string, args: Record<string, unknown>): Promise<unknown> {
    await new Promise((r) => setTimeout(r, 15));
    const h = (this as unknown as Record<string, (a: Record<string, unknown>) => unknown>)["cmd_" + cmd];
    if (!h) throw new Error(cmd.startsWith("cam_") ? "The made-up machine can't do CAM. Run gantry-dev-server and open this page without ?mock." : `Unknown command: ${cmd}`);
    return h.call(this, args ?? {});
  }

  private emit(e: GantryEvent) {
    this.ev.emit(e);
  }
  private log(kind: ConsoleKind, text: string) {
    this.emit({ type: "console", kind, text });
  }
  private toast(level: "info" | "warn" | "error", text: string) {
    this.emit({ type: "toast", level, text });
  }
  private get wco(): Vec3 {
    return add(this.offsets[this.wcs], this.offsets.G92);
  }
  private requireConn() {
    if (this.conn !== "connected") throw new Error("Not connected");
  }
  private jobActive() {
    return ["running", "paused", "hold", "tool_change", "error_paused"].includes(this.jobState);
  }
  private requireFree() {
    this.requireConn();
    if (this.jobActive()) throw new Error("A job is running");
  }

  // ------------------------------------------------------------ commands
  cmd_list_ports() {
    return [{ name: "COM3", desc: "USB Serial Device (Carbide Motion)" }, { name: "COM4", desc: "Bluetooth link" }, { name: "SIMULATOR", desc: "Built-in GRBL simulator" }];
  }
  cmd_connect(a: Record<string, unknown>) {
    if (a.port === "COM4") throw new Error("COM4: Access is denied. Is another program using the port?");
    this.conn = "connecting";
    this.port = String(a.port);
    this.emitConn();
    window.setTimeout(() => {
      this.conn = "connected";
      this.state = "Alarm";
      this.homed = false;
      this.emitConn();
      this.log("recv", "Grbl 1.1h ['$' for help]");
      this.log("msg", "[MSG:'$H'|'$X' to unlock]");
      this.emitSettings();
      this.emitOffsets();
      this.emitModal();
      this.emitStatus();
    }, 400);
    return null;
  }
  cmd_disconnect() {
    if (this.jobActive()) this.endJob("stopped", "Disconnected");
    this.conn = "disconnected";
    this.port = null;
    this.moves = [];
    this.emitConn();
    this.emit({ ...this.statusObj(), state: "Disconnected" });
    return null;
  }
  cmd_send_line(a: Record<string, unknown>) {
    this.requireFree();
    this.lineQ.push({ line: String(a.line) });
    return null;
  }
  cmd_send_lines(a: Record<string, unknown>) {
    this.requireFree();
    const lines = (a.lines as string[]).filter((l) => l.trim());
    this.log("info", `Running ${a.label ?? "block"} (${counted(lines.length, "line")})`);
    for (const l of lines) this.lineQ.push({ line: l, label: String(a.label ?? "") });
    return null;
  }
  cmd_move_machine_xy(a: Record<string, unknown>) {
    const [x, y] = a.home ? [-5, -5] : [Number(a.x), Number(a.y)];
    return this.cmd_send_lines({ lines: ["G21G90", "G53G0Z-3", `G53G0X${x}Y${y}`], label: String(a.label ?? "Go to spot") });
  }
  cmd_realtime(a: Record<string, unknown>) {
    this.requireConn();
    const op = String(a.op);
    const ov = this.ov;
    const clamp = (v: number) => Math.max(10, Math.min(200, v));
    const map: Record<string, () => void> = {
      feed_100: () => (ov[0] = 100), feed_plus10: () => (ov[0] = clamp(ov[0] + 10)), feed_minus10: () => (ov[0] = clamp(ov[0] - 10)),
      feed_plus1: () => (ov[0] = clamp(ov[0] + 1)), feed_minus1: () => (ov[0] = clamp(ov[0] - 1)),
      rapid_100: () => (ov[1] = 100), rapid_50: () => (ov[1] = 50), rapid_25: () => (ov[1] = 25),
      spindle_100: () => (ov[2] = 100), spindle_plus10: () => (ov[2] = clamp(ov[2] + 10)), spindle_minus10: () => (ov[2] = clamp(ov[2] - 10)),
      spindle_plus1: () => (ov[2] = clamp(ov[2] + 1)), spindle_minus1: () => (ov[2] = clamp(ov[2] - 1)),
      feed_hold: () => this.jobActive() ? this.cmd_job_pause() : (this.moves = [], this.state = "Hold"),
      cycle_start: () => this.jobActive() ? this.cmd_job_resume() : this.state === "Hold" && (this.state = "Idle"),
      reset: () => this.softReset(),
      jog_cancel: () => this.cmd_jog_stop(),
      status: () => this.emitStatus(),
    };
    map[op]?.();
    return null;
  }
  private softReset() {
    const moving = this.moves.length > 0;
    this.moves = [];
    this.lineQ = [];
    this.spindle = 0;
    if (this.jobActive()) this.endJob("stopped", "Stopped by soft reset");
    this.log("recv", "Grbl 1.1h ['$' for help]");
    if (moving) this.alarm(3);
    else if (this.state !== "Alarm") this.state = "Idle";
  }
  cmd_home() {
    this.requireFree();
    this.lineQ.push({ line: "$H" });
    return null;
  }
  cmd_unlock() {
    this.requireConn();
    this.lineQ.unshift({ line: "$X" });
    return null;
  }
  cmd_jog(a: Record<string, unknown>) {
    this.requireConn();
    if (this.jobState === "running") throw new Error("Can't jog while a job is running");
    if (this.state === "Alarm") throw new Error("Machine is in alarm. Home or unlock first.");
    if (this.state === "Hold") throw new Error("The machine is on hold. Press Resume to release it.");
    const d: Vec3 = [Number(a.x ?? 0), Number(a.y ?? 0), Number(a.z ?? 0)];
    const feed = Number(a.feed) || 1000;
    const from = this.moves.length ? this.moves[this.moves.length - 1].to : this.mpos;
    let to: Vec3;
    if (a.continuous) to = clampLim(from.map((v, i) => (d[i] > 0 ? LIMITS[1][i] - 0.5 : d[i] < 0 ? LIMITS[0][i] + 0.5 : v)) as Vec3);
    else {
      to = add(from, d);
      if (this.settings.$20 === "1" && to.some((v, i) => v < LIMITS[0][i] || v > LIMITS[1][i])) {
        this.log("sent", `$J=G91 G21 X${d[0]} Y${d[1]} Z${d[2]} F${feed}`);
        this.log("error", "error:15 (Jog target exceeds machine travel)");
        throw new Error("Jog target exceeds machine travel");
      }
    }
    this.log("sent", a.continuous ? `$J=G91 G21 ${d[0] ? "X" + Math.sign(d[0]) * 9999 : ""}${d[1] ? "Y" + Math.sign(d[1]) * 9999 : ""}${d[2] ? "Z" + Math.sign(d[2]) * 9999 : ""} F${feed} (hold)` : `$J=G91 G21 X${d[0]} Y${d[1]} Z${d[2]} F${feed}`);
    this.moves.push({ to, feed, kind: "jog" });
    return null;
  }
  cmd_jog_floor() {
    return null;
  }
  cmd_jog_floor_ok() {
    return null;
  }
  cmd_jog_alive() {
    return null;
  }
  cmd_jog_stop() {
    if (this.moves.some((m) => m.kind === "jog")) {
      this.moves = this.moves.filter((m) => m.kind !== "jog");
      this.log("info", "Jog cancel (0x85)");
    }
    return null;
  }
  cmd_jog_to(a: Record<string, unknown>) {
    this.requireFree();
    const base = a.machine ? [0, 0, 0] : this.wco;
    const cur = this.mpos;
    const to: Vec3 = [0, 1, 2].map((i) => (a[["x", "y", "z"][i]] === undefined ? cur[i] : Number(a[["x", "y", "z"][i]]) + base[i])) as Vec3;
    this.moves.push({ to: clampLim(to), feed: Number(a.feed) || 3000, kind: "jog" });
    return null;
  }
  cmd_set_zero(a: Record<string, unknown>) {
    this.requireFree();
    const axes = String(a.axes);
    const v = (a.value ?? {}) as { x?: number; y?: number; z?: number };
    const words = [...axes].map((ax) => `${ax}${(v as Record<string, number>)[ax.toLowerCase()] ?? 0}`).join(" ");
    this.lineQ.push({ line: `G10 L20 P0 ${words}` });
    return null;
  }
  cmd_goto_zero(a: Record<string, unknown>) {
    this.requireFree();
    const w = this.wco;
    this.log("sent", "G53 G0 Z-3");
    this.moves.push({ to: [this.mpos[0], this.mpos[1], -3], feed: 4000, kind: "move" });
    this.log("sent", "G0 X0 Y0");
    this.moves.push({ to: [w[0], w[1], -3], feed: 8000, kind: "move" });
    if (a.axes === "XYZ") {
      this.log("sent", "G0 Z0");
      this.moves.push({ to: [w[0], w[1], w[2]], feed: 3000, kind: "move" });
    }
    return null;
  }
  cmd_move_xy(a: Record<string, unknown>) {
    this.requireFree();
    const w = this.wco;
    this.log("sent", "G53 G0 Z-3");
    this.moves.push({ to: [this.mpos[0], this.mpos[1], -3], feed: 4000, kind: "move" });
    this.log("sent", `G0 X${a.x} Y${a.y}`);
    this.moves.push({ to: clampLim([Number(a.x) + w[0], Number(a.y) + w[1], -3]), feed: 8000, kind: "move" });
    return null;
  }
  cmd_set_wcs(a: Record<string, unknown>) {
    this.requireFree();
    this.lineQ.push({ line: String(a.wcs) });
    return null;
  }
  cmd_refresh(a: Record<string, unknown>) {
    this.requireFree();
    const map: Record<string, string> = { settings: "$$", offsets: "$#", modal: "$G", info: "$I" };
    this.lineQ.push({ line: map[String(a.what)] ?? "$I" });
    return null;
  }
  cmd_set_setting(a: Record<string, unknown>) {
    this.requireFree();
    this.lineQ.push({ line: `${a.key}=${a.value}` });
    return null;
  }
  cmd_load_job(a: Record<string, unknown>) {
    if (this.jobActive()) throw new Error("Stop the running job first");
    return this.loadJob(String(a.name), String(a.text));
  }
  cmd_open_path() {
    throw new Error("Opening files by path needs the desktop app (mock mode)");
  }
  cmd_c2d_extract() {
    throw new Error("Carbide Create files need the real RouterCraft backend (mock mode)");
  }
  cmd_c2d_open_bytes() {
    throw new Error("Carbide Create files need the real RouterCraft backend (mock mode)");
  }
  cmd_c2d_watch(a: Record<string, unknown>) {
    if (a.folder) this.toast("info", `Watching ${a.folder} for new .c2d files (mock: nothing will arrive)`);
    return null;
  }
  private loadJob(name: string, text: string) {
    const an = analyzeMock(name, text);
    this.setJob(an);
    return this.publicAnalysis(an);
  }
  private publicAnalysis(a: MockAnalysis) {
    const { segFeed: _f, text: _t, ...rest } = a;
    return rest;
  }
  private setJob(an: MockAnalysis) {
    this.job = an;
    this.jobState = "loaded";
    this.jobT = 0;
    this.elapsed = 0;
    this.message = null;
    this.errorLine = null;
    this.emit({ type: "job_loaded", analysis: this.publicAnalysis(an) });
    this.emitJob();
  }
  cmd_get_job() {
    return this.job ? this.publicAnalysis(this.job) : null;
  }
  cmd_get_state() {
    return {
      connection: { state: this.conn, port: this.port, firmware: this.conn === "connected" ? "Grbl 1.1h" : null, error: null },
      status: this.conn === "connected" ? this.statusObj() : undefined,
      job: this.jobObj(),
      settings: this.conn === "connected" ? { values: this.settings } : undefined,
      offsets: this.conn === "connected" ? this.offsetsObj() : undefined,
    };
  }
  cmd_job_start(a: Record<string, unknown>) {
    this.requireConn();
    if (!this.job) throw new Error("No job loaded");
    if (this.state !== "Idle") throw new Error(`Machine must be Idle to start (it is ${this.state})`);
    if (this.jobActive()) throw new Error("Job already running");
    const hits = this.lastHits;
    if (hits > 0 && !a.confirm_hits) throw new Error("The job runs into marked screws. Confirm to start anyway.");
    const job = this.job;
    const n = job.kinds.length;
    this.cum = new Float64Array(n + 1);
    for (let i = 0; i < n; i++) {
      const o = i * 6;
      const d = Math.hypot(job.segs[o + 3] - job.segs[o], job.segs[o + 4] - job.segs[o + 1], job.segs[o + 5] - job.segs[o + 2]);
      this.cum[i + 1] = this.cum[i] + (d / job.segFeed[i]) * 60000;
    }
    this.stops = [];
    job.text.split(/\r?\n/).forEach((l, i) => {
      const line = i + 1;
      const tm = /M0?6\b/i.test(l) && /T\s*(\d+)/i.exec(l);
      const err = /\(MOCK ERROR\)/i.test(l);
      if (!tm && !err) return;
      const idx = job.line_of_seg.findIndex((s) => s > line);
      const t = idx < 0 ? this.cum[n] : this.cum[idx];
      if (tm) this.stops.push({ t, line, kind: "tool", msg: `Change to tool T${tm[1]}, then press Resume` });
      else this.stops.push({ t, line, kind: "error", msg: `Paused: error:20 on line ${line} (${l.trim()})` });
    });
    const from = Number(a.from_line ?? 1);
    let startT = 0;
    if (from > 1) {
      const idx = job.line_of_seg.findIndex((s) => s >= from);
      startT = idx < 0 ? this.cum[n] : this.cum[idx];
      this.log("info", `Starting from line ${from}: restoring modal state, moving to start at safe Z`);
    }
    this.nextStop = this.stops.findIndex((s) => s.t > startT);
    if (this.nextStop < 0) this.nextStop = this.stops.length;
    this.jobT = startT;
    this.elapsed = 0;
    this.message = null;
    this.errorLine = null;
    this.jobState = "running";
    this.state = "Run";
    this.spindle = 18000;
    this.log("info", `Job started: ${job.name}`);
    this.emitJob();
    return null;
  }
  private lastHits = 0;
  cmd_job_pause() {
    if (this.jobState !== "running") return null;
    this.jobState = "paused";
    this.state = "Hold";
    this.log("info", "Feed hold");
    this.emitJob();
    return null;
  }
  /** Stop moving, keep the job (see Machine::halt). */
  cmd_halt() {
    this.requireConn();
    if (this.jobState === "running" || (this.jobState === "paused" && !this.free)) {
      this.cmd_job_pause();
      this.spindle = 0;
      this.message = "Paused, router off. Press Resume to start the router and carry on. Jogging first is fine: Resume brings the bit back.";
      this.emitJob();
      return null;
    }
    this.moves = [];
    if (["Run", "Jog", "Hold"].includes(this.state)) this.state = "Idle";
    return null;
  }
  private free = false;
  cmd_job_free_to_jog() {
    if (this.jobState !== "paused") throw new Error("Pause the job first.");
    if (this.free) return null;
    this.free = true;
    this.spindle = 0;
    this.state = "Idle";
    this.message = "Paused, router off, free to jog. Resume lifts Z, goes back over where it stopped, starts the router and carries on.";
    this.log("info", "Job paused and freed for jogging (reset out of the feed hold).");
    this.emitJob();
    return null;
  }
  cmd_job_resume() {
    this.free = false;
    if (!["paused", "hold", "tool_change", "error_paused"].includes(this.jobState)) return null;
    if (this.jobState === "error_paused") this.log("info", `Skipping line ${this.errorLine}`);
    this.jobState = "running";
    this.state = "Run";
    this.message = null;
    this.errorLine = null;
    this.emitJob();
    return null;
  }
  cmd_job_stop() {
    if (!this.jobActive()) return this.cmd_halt();
    this.endJob("stopped", "Stopped by user");
    this.log("info", "Job stopped: feed hold, soft reset");
    return null;
  }
  cmd_job_unload() {
    if (this.jobActive()) throw new Error("Stop the job first");
    this.job = null;
    this.jobState = "none";
    this.emitJob();
    return null;
  }
  cmd_job_check() {
    this.requireFree();
    if (!this.job) throw new Error("No job loaded");
    this.state = "Check";
    this.log("sent", "$C");
    this.log("msg", "[MSG:Enabled]");
    const n = this.job.lines;
    window.setTimeout(() => {
      this.log("sent", "$C");
      this.log("msg", "[MSG:Disabled]");
      this.state = "Idle";
      this.log("info", `Check finished: ${n.toLocaleString()} lines, no errors`);
      this.toast("info", `GRBL check mode: no errors in ${n.toLocaleString()} lines`);
    }, 1500);
    return null;
  }
  private endJob(state: JobState, msg: string | null) {
    this.jobState = state;
    this.message = msg;
    this.state = this.state === "Alarm" ? "Alarm" : "Idle";
    this.spindle = 0;
    this.curFeed = 0;
    this.emitJob();
  }

  cmd_macros_list() {
    return this.macros;
  }
  cmd_macros_save(a: Record<string, unknown>) {
    this.macros = a.macros as Macro[];
    ls.set("macros", this.macros);
    return null;
  }
  cmd_macro_run(a: Record<string, unknown>) {
    const m = this.macros.find((x) => x.name === a.name);
    if (!m) throw new Error(`No macro named ${a.name}`);
    if (/^\s*%/m.test(m.gcode) || /\[[^\]]*\]/.test(m.gcode)) throw new Error(`Macro "${m.name}" uses gSender-only syntax (% lines or [expressions]) that GRBL can't run`);
    return this.cmd_send_lines({ lines: m.gcode.split(/\r?\n/), label: `macro ${m.name}` });
  }
  cmd_macros_import(a: Record<string, unknown>) {
    if (!a.json) throw new Error("Importing by path needs the desktop app");
    let data: unknown;
    try {
      data = JSON.parse(String(a.json));
    } catch {
      throw new Error("That file is not valid JSON");
    }
    const arr = Array.isArray(data) ? data : ((data as { macros?: unknown[] }).macros ?? []);
    const got: Macro[] = (arr as Record<string, unknown>[])
      .map((m) => ({ name: String(m.name ?? "Macro"), gcode: String(m.content ?? m.gcode ?? m.commands ?? ""), description: m.description ? String(m.description) : undefined }))
      .filter((m) => m.gcode);
    if (!got.length) throw new Error("No macros found in that file");
    this.macros = [...this.macros.filter((m) => !got.some((g) => g.name === m.name)), ...got];
    ls.set("macros", this.macros);
    return this.macros;
  }
  /** `?mock&new` starts like a new install, with Machine setup. */
  cmd_prefs_get() {
    return new URLSearchParams(location.search).has("new") && !this.setUp ? {} : ls.get("prefs", { layoutV: 5 });
  }
  private setUp = false;
  cmd_prefs_patch(a: Record<string, unknown>) {
    ls.set("prefs", { ...(this.cmd_prefs_get() as object), ...(a.patch as object) });
    this.setUp = true;
    this.emit({ type: "prefs", patch: a.patch as Record<string, unknown>, from: String(a.from) });
    return null;
  }
  cmd_tools_list() {
    return T.MOCK_TOOLS;
  }
  cmd_screws_list() {
    return this.screws;
  }
  cmd_screws_set(a: Record<string, unknown>) {
    this.screws = a.screws as Screw[];
    ls.set("screws", this.screws);
    return this.screws;
  }
  cmd_tool_run(a: Record<string, unknown>): ToolResult {
    const id = String(a.id);
    const inputs = (a.inputs ?? {}) as Record<string, unknown>;
    const needJob = () => {
      if (!this.job) throw new Error("Open a G-code file first");
      return this.job;
    };
    switch (id) {
      case "trace": {
        const j = T.traceJob(needJob(), inputs);
        this.setJob(j);
        return { message: `Loaded ${j.name}: spindle off, hovering ${inputs.hover_in ?? 0.5} in above Z0.`, warnings: [], job: this.publicAnalysis(j) };
      }
      case "perimeter": {
        const { gcode, outline, loops, kind } = T.perimeterLap(needJob(), inputs);
        const what = kind === "stock" ? "One lap around the edge of the stock" : kind === "parts" ? `One lap around each of ${loops.length} parts` : "One lap around the cut area";
        return { message: `${what} (mock: straight-sided laps). Spindle off. Watch for clamps as it goes.`, warnings: [], gcode, data: { outline, loops, kind } };
      }
      case "retract": {
        const { a: j, message } = T.retractJob(needJob(), inputs);
        this.setJob(j);
        return { message, warnings: [], job: this.publicAnalysis(j) };
      }
      case "rotate": {
        const { a: j, angle } = T.rotateJob(needJob(), inputs);
        this.setJob(j);
        return { message: `Turned the job ${angle.toFixed(3)}° about X0 Y0.`, warnings: Math.abs(angle) > 10 ? ["That is a big angle. Check the marks."] : [], job: this.publicAnalysis(j), data: { angle } };
      }
      case "surfacing":
        return { message: "Surfacing program ready", warnings: [], gcode: T.surfacing(inputs) };
      case "dup_check":
        return { message: "Checked", warnings: T.sanityCheck(needJob(), inputs) };
      case "bitsetter_measure":
        return { warnings: [], message: "Measures this bit on the BitSetter.", gcode: T.probeGcode("bitsetter_first", inputs), data: { plan: "reference" } };
      case "probe_xyz":
        if (inputs.xy_only) {
          // Mock: the corner is wherever the bit stands, a little off; no zero changes.
          if (!inputs.go) return { warnings: [], message: `BitZero on the ${String(inputs.corner)} corner, bit in the bore. X and Y only, no zero changes.`, gcode: "(XY only)\nG21 G91\nG0 Z12\nG90", data: { routine: "bore" } };
          const c: [number, number] = [this.mpos[0] + 0.37, this.mpos[1] - 0.21];
          window.setTimeout(() => {
            this.emit({ type: "bore", corner: String(inputs.corner), centre: c });
            this.toast("info", `XY probe: found the ${String(inputs.corner)} corner. Zero was not changed.`);
          }, 600);
          return { warnings: [], message: "Probing…" };
        }
        return { warnings: [], gcode: T.probeGcode(id, inputs) };
      case "probe_z": case "bitsetter_first": case "bitsetter_new":
        return { warnings: [], gcode: T.probeGcode(id, inputs) };
      case "screw_check": {
        if (!this.job) return { warnings: [], data: { hits: [] } };
        const r = T.screwCheck(this.job, this.screws, this.wco, inputs);
        this.lastHits = r.hits.length;
        return { warnings: r.warnings, data: { hits: r.hits } };
      }
      case "heightmap":
        return { warnings: [], data: T.heightmap(needJob(), inputs) };
    }
    throw new Error(`Unknown tool ${id}`);
  }

  // ------------------------------------------------------------ MDI interpreter
  private alarm(code: 2 | 3) {
    this.state = "Alarm";
    this.moves = [];
    this.lineQ = [];
    this.log("alarm", `ALARM:${code}`);
    this.emit({ type: "alarm", code, text: code === 2 ? "Soft limit: the move would have gone past the machine's travel. The position is still right, so you can unlock and carry on." : "The controller was reset while the machine was moving. The position may be off now, so home the machine again." });
    if (this.jobActive()) this.endJob("stopped", `Alarm ${code}`);
  }
  private exec(line: string) {
    const raw = line.trim();
    const up = raw.replace(/\(.*?\)|;.*$/g, "").replace(/\s+/g, " ").toUpperCase().trim();
    if (!up) return;
    this.log("sent", raw);
    const ok = () => this.log("ok", "ok");
    if (up === "$$") {
      for (const [k, v] of Object.entries(this.settings)) this.log("recv", `${k}=${v}`);
      ok();
      this.emitSettings();
      return;
    }
    if (up === "$#") {
      for (const [k, v] of Object.entries(this.offsets)) this.log("recv", `[${k}:${v.map((x) => x.toFixed(3)).join(",")}]`);
      this.log("recv", "[TLO:0.000]");
      this.log("recv", `[PRB:${this.prb.map((x) => x.toFixed(3)).join(",")}:1]`);
      ok();
      this.emitOffsets();
      return;
    }
    if (up === "$G") {
      this.log("recv", `[GC:${this.modalText()}]`);
      ok();
      this.emitModal();
      return;
    }
    if (up === "$I") {
      this.log("recv", "[VER:1.1h.20190825:]");
      this.log("recv", "[OPT:VL,15,128]");
      return ok();
    }
    if (up === "$X") {
      if (this.state === "Alarm") this.state = "Idle";
      this.log("msg", "[MSG:Caution: Unlocked]");
      return ok();
    }
    if (up === "$H") {
      this.state = "Home";
      this.moves.push({ to: [this.mpos[0], this.mpos[1], -1], feed: 3000, kind: "home" });
      this.moves.push({
        to: [-1, -1, -1], feed: 9000, kind: "home",
        after: () => {
          this.state = "Idle";
          this.homed = true;
          this.emitSafety();
          ok();
        },
      });
      return;
    }
    if (up === "$C") {
      this.checkMode = !this.checkMode;
      this.state = this.checkMode ? "Check" : "Idle";
      this.log("msg", `[MSG:${this.checkMode ? "Enabled" : "Disabled"}]`);
      return ok();
    }
    const set = /^\$(\d+)=(.*)$/.exec(up);
    if (set) {
      this.settings["$" + set[1]] = set[2];
      ok();
      this.emitSettings();
      return;
    }
    if (up.startsWith("$")) return ok();
    if (this.state === "Alarm") {
      this.log("error", "error:9 (G-code locked out during alarm)");
      return;
    }
    if (/^[%\[]|\[/.test(up)) {
      this.log("error", "error:20 (Unsupported or invalid g-code command)");
      return;
    }
    const w: Record<string, number> = {};
    const gs: number[] = [];
    const ms: number[] = [];
    for (const m of up.matchAll(/([A-Z])\s*([-+]?(?:\d+\.?\d*|\.\d+))/g)) {
      const v = parseFloat(m[2]);
      if (m[1] === "G") gs.push(v);
      else if (m[1] === "M") ms.push(v);
      else w[m[1]] = v;
    }
    const has = (k: string) => w[k] !== undefined;
    if (gs.includes(10)) {
      const p = w.P ?? 0;
      const key = p === 0 ? this.wcs : WCS[p - 1];
      const cur = this.offsets[key];
      const nv = [...cur] as Vec3;
      ["X", "Y", "Z"].forEach((k, i) => {
        if (!has(k)) return;
        nv[i] = w.L === 20 ? this.mpos[i] - this.offsets.G92[i] - w[k] : w[k];
      });
      this.offsets[key] = nv.map(r3) as Vec3;
      ok();
      this.emitOffsets();
      return;
    }
    for (const g of gs) {
      const n = WCS.indexOf(`G${g}` as (typeof WCS)[number]);
      if (n >= 0) {
        this.wcs = WCS[n];
        this.emitModal();
      }
      if (g === 90) this.absMode = true;
      if (g === 91) this.absMode = false;
    }
    if (ms.includes(3) || ms.includes(4)) this.spindle = w.S ?? 18000;
    if (ms.includes(5)) this.spindle = 0;
    if (gs.includes(4)) return ok();
    const probe = gs.find((g) => g >= 38 && g < 39);
    const axes = ["X", "Y", "Z"].some(has);
    if (axes) {
      const machine = gs.includes(53);
      const from = this.moves.length ? this.moves[this.moves.length - 1].to : this.mpos;
      const base = machine ? [0, 0, 0] : this.wco;
      const to = [0, 1, 2].map((i) => {
        const k = "XYZ"[i];
        if (!has(k)) return from[i];
        return this.absMode || machine ? w[k] + base[i] : from[i] + w[k];
      }) as Vec3;
      const feed = gs.includes(0) ? 5000 : (w.F ?? 1000);
      if (probe !== undefined) {
        const hit = from.map((v, i) => v + (to[i] - v) * 0.6) as Vec3;
        this.moves.push({
          to: hit, feed, kind: "probe",
          after: () => {
            this.prb = hit.map(r3) as Vec3;
            this.log("recv", `[PRB:${this.prb.map((x) => x.toFixed(3)).join(",")}:1]`);
            this.emit({ type: "probe", pos: this.prb, ok: true });
            ok();
          },
        });
        return;
      }
      if (this.settings.$20 === "1" && to.some((v, i) => v < LIMITS[0][i] - 1e-6 || v > LIMITS[1][i] + 1e-6)) return this.alarm(2);
      this.moves.push({ to, feed, kind: "move", after: ok });
      return;
    }
    ok();
  }
  private modalText() {
    return `G0 ${this.wcs} G17 G21 ${this.absMode ? "G90" : "G91"} G94 ${this.spindle ? "M3" : "M5"} M9 T0 F0 S${this.spindle}`;
  }

  // ------------------------------------------------------------ simulation loop
  private tick() {
    const now = performance.now();
    const dt = Math.min(200, now - this.last);
    this.last = now;
    this.ticks++;
    if (this.conn !== "connected") return;

    if (this.jobState === "running") this.advanceJob(dt);
    else this.advanceMoves(dt);

    if (!this.moves.length && this.lineQ.length && this.jobState !== "running" && this.state !== "Home") {
      const next = this.lineQ.shift()!;
      this.exec(next.line);
      // Like the real core: say so when the last line of a labelled block has been run.
      if (next.label && !this.lineQ.some((q) => q.label === next.label)) this.blockEnding = next.label;
    }
    if (this.blockEnding && !this.moves.length && !this.lineQ.length) {
      this.log("info", `${this.blockEnding} finished`);
      this.blockEnding = null;
    }
    if (!this.moves.length && (this.state === "Jog" || (this.state === "Run" && !this.jobActive()))) {
      this.state = "Idle";
      this.curFeed = 0;
    }
    if (this.ticks % 4 === 0) {
      this.emitStatus();
      if (this.jobState === "running") this.emitJob();
    }
  }
  private advanceMoves(dt: number) {
    let budget = dt;
    while (this.moves.length && budget > 0) {
      const m = this.moves[0];
      if (m.kind === "jog") this.state = "Jog";
      else if (m.kind === "move" || m.kind === "probe") this.state = this.state === "Alarm" ? "Alarm" : "Run";
      const d = sub(m.to, this.mpos);
      const dist = Math.hypot(...d);
      const rapid = m.kind === "move" && m.feed >= 5000;
      const feed = m.feed * (rapid ? this.ov[1] / 100 : this.ov[0] / 100);
      const step = (feed / 60000) * budget;
      this.curFeed = m.feed;
      if (dist <= step) {
        this.mpos = [...m.to] as Vec3;
        budget -= (dist / feed) * 60000;
        this.moves.shift();
        m.after?.();
      } else {
        this.mpos = add(this.mpos, d.map((v) => (v / dist) * step) as Vec3);
        budget = 0;
      }
    }
  }
  private advanceJob(dt: number) {
    const job = this.job!;
    this.elapsed += dt;
    const n = job.kinds.length;
    let t = this.jobT + dt * SPEED * (this.ov[0] / 100);
    const stop = this.stops[this.nextStop];
    if (stop && t >= stop.t) {
      t = stop.t;
      this.nextStop++;
      this.jobT = t;
      this.placeAt(t);
      this.jobState = stop.kind === "tool" ? "tool_change" : "error_paused";
      this.state = stop.kind === "tool" ? "Idle" : "Hold";
      this.message = stop.msg;
      this.errorLine = stop.kind === "error" ? stop.line : null;
      if (stop.kind === "tool") this.spindle = 0;
      this.log(stop.kind === "tool" ? "info" : "error", stop.msg);
      this.emitJob();
      return;
    }
    if (t >= this.cum[n]) {
      this.jobT = this.cum[n];
      this.placeAt(this.jobT);
      this.endJob("done", `Finished in ${Math.round(this.elapsed / 1000)} s`);
      this.log("info", `Job done: ${job.name}`);
      this.toast("info", `Job finished: ${job.name}`);
      return;
    }
    this.jobT = t;
    if (this.state !== "Run") {
      this.state = "Run";
      this.spindle = 18000;
    }
    this.placeAt(t);
  }
  private segAt(t: number) {
    let lo = 0, hi = this.job!.kinds.length - 1;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (this.cum[mid + 1] <= t) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  }
  private placeAt(t: number) {
    const job = this.job!;
    if (!job.kinds.length) return;
    const i = this.segAt(t);
    const span = this.cum[i + 1] - this.cum[i] || 1;
    const f = Math.max(0, Math.min(1, (t - this.cum[i]) / span));
    const o = i * 6, s = job.segs;
    const w: Vec3 = [s[o] + (s[o + 3] - s[o]) * f, s[o + 1] + (s[o + 4] - s[o + 1]) * f, s[o + 2] + (s[o + 5] - s[o + 2]) * f];
    this.mpos = add(w, this.wco);
    this.curFeed = job.segFeed[i];
  }

  // ------------------------------------------------------------ events
  private statusObj() {
    const wco = this.wco;
    return {
      type: "status" as const,
      state: this.state,
      sub_state: this.state === "Hold" ? 0 : null,
      mpos: this.mpos.map(r3) as Vec3,
      wpos: sub(this.mpos, wco).map(r3) as Vec3,
      wco: wco.map(r3) as Vec3,
      feed: this.state === "Idle" || this.state === "Alarm" || this.state === "Hold" ? 0 : Math.round(this.curFeed * (this.ov[0] / 100)),
      spindle: Math.round(this.spindle * (this.ov[2] / 100)),
      ov: [...this.ov] as Vec3,
      pins: this.moves[0]?.kind === "probe" ? "P" : "",
      buffer: [15 - Math.min(15, this.moves.length), 128] as [number, number],
    };
  }
  private emitStatus() {
    if (this.conn === "connected") this.emit(this.statusObj());
  }
  private emitConn() {
    this.emit({ type: "connection", state: this.conn, port: this.port, firmware: this.conn === "connected" ? "Grbl 1.1h" : null, error: null });
  }
  private emitSettings() {
    this.emit({ type: "settings", values: { ...this.settings } });
    this.emitSafety();
  }
  private homed = false;
  private emitSafety() {
    const s = this.settings as Record<string, string>;
    const travel: Vec3 = [Number(s.$130), Number(s.$131), Number(s.$132)];
    this.emit({
      type: "safety", homed: this.homed, homing_enabled: s.$22 === "1", no_home: s.$22 !== "1", zero_stale: [false, false, false],
      soft_limits: s.$20 === "1", guard: true, require_home: true,
      travel, range: [[-travel[0], 0], [-travel[1], 0], [-travel[2], 0]], home_low: [false, false, false],
      place: this.homed ? null : "mock",
      recover: this.recover,
    });
  }
  /** `?mock&lost` starts as if the controller had restarted mid-job last time. */
  private recover: Recover | null =
    typeof location !== "undefined" && location.search.includes("lost")
      ? { mpos: [-812.3, -887.6, -80.2], wco: [-1075.4, -1105.4, -95.0], moving: true, job: "oak-tray.nc", line: 1834, at_ms: Date.now() }
      : null;
  cmd_recover_dismiss() {
    this.recover = null;
    this.emitSafety();
    return null;
  }
  private live = { enabled: false, height: 7.62 };
  cmd_live_list() {
    if (!this.cmd_get_job()) return [];
    return [{
      id: "retract", name: "Retract height", summary: "Lower (or raise) the retracts between cuts while the job runs.",
      enabled: this.live.enabled, params: { height: this.live.height },
      inputs: [{ id: "height", label: "Retract height above Z0", type: "number", unit: "mm", default: 7.62 }],
      min: 0.5, max: 33.02, file_height: 7.62, note: "The file retracts to 0.3 in (mock).",
    }];
  }
  cmd_live_set(a: Record<string, unknown>) {
    if (typeof a.enabled === "boolean") this.live.enabled = a.enabled;
    const h = (a.params as { height?: number } | undefined)?.height;
    if (typeof h === "number") this.live.height = Math.min(33.02, Math.max(0.5, h));
    return this.cmd_live_list();
  }
  private backups: Record<string, unknown> = {};
  cmd_fw_backup() {
    const name = `firmware-${new Date().toISOString().replace(/[-:]/g, "").slice(0, 15).replace("T", "-")}.json`;
    const backup = { kind: "gantry-firmware-backup", version: 1, saved_unix: Math.floor(Date.now() / 1000), saved: new Date().toISOString().slice(0, 16).replace("T", " ") + " UTC", firmware: "Grbl 1.1h", settings: { ...this.settings }, offsets: { ...this.offsets } };
    this.backups[name] = backup;
    return { name, path: `mock/${name}`, backup };
  }
  cmd_fw_backups() {
    return { folder: "mock", names: Object.keys(this.backups).sort().reverse() };
  }
  cmd_fw_backup_get(a: Record<string, unknown>) {
    const b = this.backups[String(a.name)];
    if (!b) throw new Error("No such backup");
    return b;
  }
  private offsetsObj(): Offsets {
    return { ...(this.offsets as Offsets), TLO: 0, PRB: this.prb, prb_ok: true };
  }
  private emitOffsets() {
    this.emit({ type: "offsets", ...this.offsetsObj() });
  }
  private emitModal() {
    this.emit({ type: "modal", text: this.modalText(), wcs: this.wcs, units: "G21" });
  }
  private jobObj() {
    const job = this.job;
    const total = job?.lines ?? 0;
    let acked = 0;
    if (job && this.jobState !== "loaded" && this.jobState !== "none" && job.kinds.length) {
      acked = this.jobState === "done" ? total : job.line_of_seg[this.segAt(this.jobT)] - 1;
    }
    const totalT = this.cum.length ? this.cum[this.cum.length - 1] : (job?.est_ms ?? 0);
    const running = this.jobActive();
    return {
      state: this.jobState,
      name: job?.name ?? null,
      total,
      sent: Math.min(total, acked + (running ? 14 : 0)),
      acked,
      elapsed_ms: Math.round(this.elapsed),
      remaining_ms: running ? Math.round((totalT - this.jobT) / SPEED) : null,
      message: this.message,
      error_line: this.errorLine,
      free: this.free,
    };
  }
  private emitJob() {
    this.emit({ type: "job", ...this.jobObj() });
  }
}

export function createMockTransport(): Transport {
  return new MockMachine();
}
