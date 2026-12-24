// Transport abstraction: one request call + one event stream, the same JSON everywhere.
//
//  - Tauri desktop app: invoke("call", {cmd, args}) and listen("gantry", ...)
//  - Browser + gantry-dev-server: WebSocket /ws on the server the page came from (auto-reconnect)
//  - Browser with ?mock in the URL: an in-browser fake GRBL machine (src/api/mock)
import { harmless } from "./late.ts";
import type {
  Analysis, FwBackup, GantryEvent, LiveFilterInfo, Macro, Port, RealtimeOp, Screw, StateSnapshot, ToolInfo, ToolResult,
} from "./types";

export type BackendKind = "tauri" | "ws" | "mock";
/** Link between the UI and the Rust core (not the machine). Tauri and mock are always "open".
 *  "late": nothing has come in for a few seconds, so what the screen shows may be old. */
export type LinkState = "connecting" | "open" | "late" | "closed" | "login";

export interface Transport {
  readonly kind: BackendKind;
  readonly url?: string;
  call(cmd: string, args: Record<string, unknown>): Promise<unknown>;
  /** Subscribe to events; returns an unsubscribe function. */
  onEvent(cb: (e: GantryEvent) => void): () => void;
  onLink(cb: (s: LinkState) => void): () => void;
  link(): LinkState;
  /** Log in to a RouterCraft server that asks for a password (link state "login"). */
  login?(password: string): Promise<void>;
}

type Listener<T> = (v: T) => void;
class Emitter<T> {
  private ls = new Set<Listener<T>>();
  on(cb: Listener<T>) {
    this.ls.add(cb);
    return () => void this.ls.delete(cb);
  }
  emit(v: T) {
    for (const l of [...this.ls]) {
      try {
        l(v);
      } catch (err) {
        console.error(err);
      }
    }
  }
}

// ---------------------------------------------------------------- Tauri

class TauriTransport implements Transport {
  readonly kind = "tauri" as const;
  private events = new Emitter<GantryEvent>();
  private ready: Promise<void>;
  private invoke: ((cmd: string, args: Record<string, unknown>) => Promise<unknown>) | null = null;

  constructor() {
    this.ready = (async () => {
      const core = await import("@tauri-apps/api/core");
      const ev = await import("@tauri-apps/api/event");
      this.invoke = core.invoke;
      await ev.listen<GantryEvent>("gantry", (e) => this.events.emit(e.payload));
    })();
  }
  async call(cmd: string, args: Record<string, unknown>) {
    await this.ready;
    try {
      return await this.invoke!("call", { cmd, args });
    } catch (e) {
      throw new Error(typeof e === "string" ? e : (e as Error)?.message ?? String(e));
    }
  }
  onEvent(cb: Listener<GantryEvent>) {
    return this.events.on(cb);
  }
  onLink(_cb: Listener<LinkState>) {
    return () => {};
  }
  link(): LinkState {
    return "open";
  }
}

// ---------------------------------------------------------------- WebSocket (RouterCraft server)

/** The server sends the time every half second. This many seconds without a word: say so, and
 *  don't send anything that could move the machine. */
const LATE_AFTER = 5;
/** The link is dead (Wi-Fi gone, computer asleep): start a new one. */
const DEAD_AFTER = 45;

class WsTransport implements Transport {
  readonly kind = "ws" as const;
  private ws: WebSocket | null = null;
  private nextId = 1;
  private pending = new Map<number, { resolve: (v: unknown) => void; reject: (e: Error) => void; timer: number }>();
  private events = new Emitter<GantryEvent>();
  private links = new Emitter<LinkState>();
  private state: LinkState = "connecting";
  private retry = 500;
  private waiters: (() => void)[] = [];
  /** The time RouterCraft last sent (its own clock, ms). It goes back with every command, so a press
   *  that was stuck on the way is recognised. An older server doesn't send any. */
  private beat: number | undefined;
  /** seconds without a word */
  private quiet = 0;

  constructor(readonly url: string) {
    this.open();
    window.setInterval(() => {
      if (this.beat === undefined || !this.ws) return;
      this.quiet++;
      if (this.quiet >= DEAD_AFTER) this.drop();
      else if (this.quiet >= LATE_AFTER && this.state === "open") this.setLink("late");
    }, 1000);
  }

  private setLink(s: LinkState) {
    if (s === this.state) return;
    this.state = s;
    this.links.emit(s);
  }

  private open() {
    this.setLink("connecting");
    let ws: WebSocket;
    try {
      ws = new WebSocket(this.url);
    } catch {
      this.scheduleReconnect();
      return;
    }
    this.ws = ws;
    ws.onopen = () => {
      this.retry = 500;
      // Say who we are first. A server with a password answers authed: false until we log in.
      // An older server doesn't know auth_hello and has no password.
      this.rpc("auth_hello", { token: this.savedToken() }).then(
        (r) => ((r as { authed?: boolean } | null)?.authed === false ? this.setLink("login") : this.ready()),
        () => this.ready(),
      );
    };
    ws.onmessage = (m) => {
      this.quiet = 0;
      if (this.state === "late") this.setLink("open");
      let msg: { id?: number; ok?: unknown; err?: string; event?: GantryEvent; beat?: number };
      try {
        msg = JSON.parse(typeof m.data === "string" ? m.data : "");
      } catch {
        return;
      }
      if (typeof msg.beat === "number") {
        this.beat = msg.beat;
        return;
      }
      if (msg.event) {
        this.events.emit(msg.event);
        return;
      }
      if (typeof msg.id === "number") {
        const p = this.pending.get(msg.id);
        if (!p) return;
        this.pending.delete(msg.id);
        window.clearTimeout(p.timer);
        if (msg.err !== undefined) p.reject(new Error(msg.err));
        else p.resolve(msg.ok ?? null);
      }
    };
    ws.onclose = () => this.drop();
    ws.onerror = () => {
      /* onclose follows */
    };
  }

  private drop() {
    const ws = this.ws;
    if (!ws) return;
    ws.onmessage = ws.onclose = ws.onopen = null;
    ws.close();
    this.ws = null;
    this.beat = undefined;
    this.quiet = 0;
    for (const [, p] of this.pending) {
      window.clearTimeout(p.timer);
      p.reject(new Error("Lost the connection to RouterCraft"));
    }
    this.pending.clear();
    this.setLink("closed");
    this.scheduleReconnect();
  }

  private ready() {
    this.setLink("open");
    const w = this.waiters;
    this.waiters = [];
    w.forEach((f) => f());
  }

  private tokenKey() {
    return "gantry.token " + this.url;
  }
  private savedToken(): string | null {
    try {
      return localStorage.getItem(this.tokenKey());
    } catch {
      return null;
    }
  }

  /** Sends on the open socket whatever the link state (for the login handshake). */
  private rpc(cmd: string, args: Record<string, unknown>, timeoutMs = 10000) {
    const ws = this.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) return Promise.reject(new Error("Not connected to the RouterCraft server"));
    const id = this.nextId++;
    return new Promise<unknown>((resolve, reject) => {
      const timer = window.setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${cmd}: no reply from the RouterCraft server`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      ws.send(JSON.stringify({ id, cmd, args, beat: this.beat }));
    });
  }

  async login(password: string) {
    const r = (await this.rpc("auth_login", { password })) as { token?: string } | null;
    if (r?.token) {
      try {
        localStorage.setItem(this.tokenKey(), r.token);
      } catch {
        /* the session still works until the page closes */
      }
    }
    this.ready();
  }

  private scheduleReconnect() {
    window.setTimeout(() => this.open(), this.retry);
    this.retry = Math.min(this.retry * 2, 5000);
  }

  private whenOpen(timeoutMs: number) {
    if (this.state === "open" || this.state === "late") return Promise.resolve();
    return new Promise<void>((resolve, reject) => {
      const why = this.state === "login" ? "Log in to the RouterCraft server first" : `No connection to RouterCraft (${this.url})`;
      const t = window.setTimeout(() => reject(new Error(why)), timeoutMs);
      this.waiters.push(() => {
        window.clearTimeout(t);
        resolve();
      });
    });
  }

  async call(cmd: string, args: Record<string, unknown>) {
    // Stopping, reading and saving may wait for the link to come back. A move may not: by then
    // somebody could be standing at the machine.
    if (this.state !== "open" && !harmless(cmd, args)) {
      throw new Error(this.state === "late" ? "Nothing has come in from RouterCraft for a few seconds, so this was not sent" : "Not connected to RouterCraft, so this was not sent");
    }
    await this.whenOpen(3000);
    // Generous timeout: big files can take a while.
    return this.rpc(cmd, args, 120000);
  }
  onEvent(cb: Listener<GantryEvent>) {
    return this.events.on(cb);
  }
  onLink(cb: Listener<LinkState>) {
    return this.links.on(cb);
  }
  link() {
    return this.state;
  }
}

// ---------------------------------------------------------------- selection

export const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
const params = new URLSearchParams(typeof location !== "undefined" ? location.search : "");
export const isMock = !isTauri && params.has("mock");

// The desktop app can drive a RouterCraft server on the network (a Raspberry Pi on the machine)
// instead of its own USB port. The choice is kept per PC.
const REMOTE_KEY = "gantry.remote";
function readRemote(): string | null {
  try {
    return (isTauri && localStorage.getItem(REMOTE_KEY)) || null;
  } catch {
    return null;
  }
}
/** Host (and port) of the RouterCraft server this desktop app drives, or null for this PC's USB. */
export const remoteHost = readRemote();
/** Files are picked and read on this PC by the backend itself (desktop app on its own USB). */
export const localFiles = isTauri && !remoteHost;
/** Switch the desktop app to a RouterCraft server on the network (or back with null); reloads. */
export function setRemoteHost(host: string | null) {
  try {
    if (host) localStorage.setItem(REMOTE_KEY, host);
    else localStorage.removeItem(REMOTE_KEY);
  } catch {
    /* no storage: nothing to switch */
  }
  location.reload();
}
/** "routercraft.local" -> "routercraft.local:8095"; keeps a port that is given. */
export function serverAddress(host: string) {
  const h = host.trim().replace(/^[a-z]+:\/\//i, "").replace(/\/.*$/, "");
  return /:\d+$/.test(h) ? h : `${h}:8095`;
}

function makeTransport(): Transport {
  if (remoteHost) return new WsTransport(`ws://${serverAddress(remoteHost)}/ws`);
  if (isTauri) return new TauriTransport();
  if (isMock) return new LazyMock();
  // While RouterCraft is worked on, Vite serves the page and gantry-dev-server runs beside it.
  if (import.meta.env.DEV) return new WsTransport(`ws://${params.get("ws") ?? `${location.hostname || "localhost"}:8095`}/ws`);
  return new WsTransport(`${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/ws`);
}

/** Loads the mock lazily so it is not in the code path of the real app. */
class LazyMock implements Transport {
  readonly kind = "mock" as const;
  private inner: Promise<Transport>;
  private events = new Emitter<GantryEvent>();
  constructor() {
    this.inner = import("./mock/mock").then((m) => {
      const t = m.createMockTransport();
      t.onEvent((e) => this.events.emit(e));
      return t;
    });
  }
  async call(cmd: string, args: Record<string, unknown>) {
    return (await this.inner).call(cmd, args);
  }
  onEvent(cb: Listener<GantryEvent>) {
    return this.events.on(cb);
  }
  onLink() {
    return () => {};
  }
  link(): LinkState {
    return "open";
  }
}

export const transport: Transport = makeTransport();
export { Emitter };

// ---------------------------------------------------------------- typed commands

const c = <T = null>(cmd: string, args: Record<string, unknown> = {}) => transport.call(cmd, args) as Promise<T>;
/** Raw command call, for panels that own their commands (job log, tool library, resume). */
export const call = c;

/** The desktop program this window belongs to, also while it drives a server on the network. */
const desktop = transport instanceof TauriTransport ? transport : isTauri ? new TauriTransport() : null;
/** A command only the desktop program answers: updates, files and links of this PC. */
export const callDesktop = <T = null>(cmd: string, args: Record<string, unknown> = {}) =>
  desktop ? (desktop.call(cmd, args) as Promise<T>) : Promise.reject<T>(new Error("Only the desktop app can do this"));
/** Opens a web page in the user's own browser. */
export async function openLink(url: string) {
  if (desktop) await callDesktop("open_link", { url });
  else window.open(url, "_blank", "noopener,noreferrer");
}

export type JogArgs = { x?: number; y?: number; z?: number; feed: number; continuous?: boolean; seq?: number };

export const api = {
  listPorts: () => c<Port[]>("list_ports"),
  connect: (port: string, baud: number) => c("connect", { port, baud }),
  disconnect: () => c("disconnect"),
  sendLine: (line: string) => c("send_line", { line }),
  sendLines: (lines: string[], label: string) => c("send_lines", { lines, label }),
  realtime: (op: RealtimeOp) => c("realtime", { op }),
  home: () => c("home"),
  unlock: () => c("unlock"),
  jog: (a: JogArgs) => c("jog", a),
  /** Stop every jog. `seq` also drops any jog numbered at or below it that is still on its way. */
  jogStop: (seq?: number) => c("jog_stop", seq === undefined ? {} : { seq }),
  /** A held jog is still held (backend deadman). */
  jogAlive: (seq: number) => c("jog_alive", { seq }),
  moveXy: (x: number, y: number) => c("move_xy", { x, y }),
  jogTo: (a: { x?: number; y?: number; z?: number; feed: number; machine?: boolean }) => c("jog_to", a),
  setZero: (axes: "X" | "Y" | "Z" | "XY" | "XYZ", value?: { x?: number; y?: number; z?: number }) =>
    c("set_zero", value ? { axes, value } : { axes }),
  gotoZero: (axes: "XY" | "XYZ") => c("goto_zero", { axes }),
  setWcs: (wcs: string) => c("set_wcs", { wcs }),
  refresh: (what: "settings" | "offsets" | "modal" | "info") => c("refresh", { what }),
  setSetting: (key: string, value: string) => c("set_setting", { key, value }),
  liveList: () => c<LiveFilterInfo[]>("live_list"),
  liveSet: (id: string, enabled?: boolean, params?: Record<string, unknown>) => c<LiveFilterInfo[]>("live_set", { id, enabled, params }),
  fwBackup: () => c<{ name: string; path: string; backup: FwBackup }>("fw_backup"),
  fwBackups: () => c<{ folder: string; names: string[] }>("fw_backups"),
  fwBackupGet: (name: string) => c<FwBackup>("fw_backup_get", { name }),
  loadJob: (name: string, text: string) => c<Analysis>("load_job", { name, text }),
  openPath: (path: string) => c<Analysis>("open_path", { path }),
  jobStart: (opts: { from_line?: number; confirm_hits?: boolean; confirm_laser?: boolean; bit_ready?: boolean } = {}) => c("job_start", opts),
  jobPause: (spindle_off = false) => c("job_pause", { spindle_off }),
  jobResume: () => c("job_resume"),
  /** Paused job: router off and the controller out of its feed hold so it can jog. */
  jobFreeToJog: () => c("job_free_to_jog"),
  jobStop: () => c("job_stop"),
  /** Stop moving, keep the job: pauses a running one with the router off. At a bit change it only ends the user's own move. */
  halt: () => c("halt"),
  jobUnload: () => c("job_unload"),
  jobCheck: () => c("job_check"),
  getJob: () => c<Analysis | null>("get_job"),
  getState: () => c<StateSnapshot>("get_state"),
  macrosList: () => c<Macro[]>("macros_list"),
  macrosSave: (macros: Macro[]) => c("macros_save", { macros }),
  macroRun: (name: string) => c("macro_run", { name }),
  macrosImport: (src: { json: string } | { path: string }) => c<Macro[]>("macros_import", src),
  prefsGet: () => c<Record<string, unknown> | null>("prefs_get"),
  /** Change only these settings. `from` comes back in the "prefs" event every screen gets. */
  prefsPatch: (patch: Record<string, unknown>, from: string) => c("prefs_patch", { patch, from }),
  toolsList: () => c<ToolInfo[]>("tools_list"),
  toolRun: (id: string, inputs: Record<string, unknown>) => c<ToolResult>("tool_run", { id, inputs }),
  screwsList: () => c<Screw[]>("screws_list"),
  screwsSet: (screws: Screw[]) => c<Screw[]>("screws_set", { screws }),
  c2dExtract: (path: string) => c<Analysis>("c2d_extract", { path }),
  c2dOpenBytes: (name: string, b64: string) => c<Analysis>("c2d_open_bytes", { name, b64 }),
  c2dWatch: (folder: string | null) => c("c2d_watch", { folder }),
  // Calibration wizards (gantry-core/src/calibrate.rs)
  calibStatus: () => c<{ state: string; connected: boolean; homed: boolean; no_home: boolean; block_running: boolean; blocks_done: number; last_block_ok: boolean; steps: (number | null)[]; travel: (number | null)[] }>("calib_status"),
  calibSquareRun: (a: Record<string, unknown>) => c<{ lines: string[] }>("calib_square_run", a),
  calibSquareSolve: (a: Record<string, unknown>) => c<{ angle_deg: number; diag_diff: number; drift_per_m: number; adjust_mm: number; direction: string; verdict: string; message: string; warnings: string[] }>("calib_square_solve", a),
  calibStepsRun: (a: Record<string, unknown>) => c<{ lines: string[]; distance: number }>("calib_steps_run", a),
  calibStepsSolve: (a: { axis: number; commanded: number; measured: number }) => c<{ key: string; old: number; new: number; change_pct: number; message: string; warnings: string[] }>("calib_steps_solve", a),
  calibStepsApply: (a: { axis: number; value: number }) => c<{ backup: string; key: string; value: number; old: number }>("calib_steps_apply", a),
  calibMove: (a: { axis: number; by: number; feed: number }) => c("calib_move", a),
};

export type HeightmapResult = ToolResult & { data?: import("../viewer/heightmap").HeightmapWire };

export const errText = (e: unknown) => (e instanceof Error ? e.message : typeof e === "string" ? e : String(e));

/** The built-in updater's state (Tauri only), from `update_poll`. */
export type UpdateState = {
  /** off | idle | checking | waiting | building | offer | loading | ready | error */
  state: string;
  message: string;
  /** The new version: its number, or a short commit. */
  commit: string;
  subject: string;
  busy: boolean;
  checkedMs: number;
  /** what the button of a ready update says ("Restart to update") */
  action: string;
  /** the button closes RouterCraft and opens it again, so it waits until the machine is done */
  restarts: boolean;
  /** how this build gets its updates, in a sentence */
  about: string;
  /** set when this build looks for a new version by itself once a day: whether it does now (the
   *  setting `updateCheck`) */
  daily?: boolean;
  /** a newer version that waits for the user to say so */
  offer?: UpdateOffer | null;
};

/** `update_download`, `_cancel`, `_later` and `_skip` answer the window about it with a new `UpdateState`. */
export type UpdateOffer = {
  version: string;
  /** the one that is running */
  mine: string;
  /** what is new in it, in Markdown */
  notes: string;
  /** where it can be had by hand */
  page: string;
  /** bytes of the download, and how many are here. 0: this program can't be updated from inside */
  size: number;
  came: number;
  /** installs the downloaded package, where only the system may do that */
  command: string | null;
  /** why the last download came to nothing */
  problem: string;
  /** the user said later, or skip it */
  quiet: boolean;
};
