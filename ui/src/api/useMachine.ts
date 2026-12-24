// Machine state store fed by the backend event stream, exposed to React through useMachine().
// Events are applied immediately but React is notified at most once per animation frame, so a
// burst of console lines while streaming doesn't re-render the app hundreds of times.
import { useSyncExternalStore } from "react";
import { jobUnderWay } from "../keys";
import { api, errText, transport, type LinkState } from "./backend";
import type {
  Analysis, AlarmEvent, C2dEvent, ConnectionEvent, ConsoleKind, GantryEvent, JobEvent, ModalEvent, Offsets, ProbeEvent, BoreEvent,
  SafetyEvent, StatusEvent, ToastLevel,
} from "./types";

export type ConsoleLine = { id: number; kind: ConsoleKind; text: string; t: number };
export type Toast = { id: number; level: ToastLevel; text: string };
export type Connection = Omit<ConnectionEvent, "type">;
export type Job = Omit<JobEvent, "type">;

export type MachineSnapshot = {
  link: LinkState;
  connection: Connection;
  status: StatusEvent | null;
  job: Job;
  analysis: Analysis | null;
  /** bumps whenever a new analysis is loaded, so views can reset */
  analysisRev: number;
  console: ConsoleLine[];
  settings: Record<string, string>;
  offsets: Offsets;
  modal: ModalEvent | null;
  safety: Omit<SafetyEvent, "type"> | null;
  alarm: AlarmEvent | null;
  probe: ProbeEvent | null;
  /** last XY-only bore probe; `n` counts them so a repeat on the same spot still shows */
  bore: (BoreEvent & { n: number }) | null;
  c2d: C2dEvent | null;
  toasts: Toast[];
};

const CONSOLE_CAP = 1000;

const EMPTY_JOB: Job = {
  state: "none", name: null, total: 0, sent: 0, acked: 0, elapsed_ms: 0, remaining_ms: null, message: null, error_line: null,
};

class MachineStore {
  private s: MachineSnapshot = {
    link: transport.link(),
    connection: { state: "disconnected", port: null, firmware: null, error: null },
    status: null,
    job: EMPTY_JOB,
    analysis: null,
    analysisRev: 0,
    console: [],
    settings: {},
    offsets: {},
    modal: null,
    safety: null,
    alarm: null,
    probe: null,
    bore: null,
    c2d: null,
    toasts: [],
  };
  private listeners = new Set<() => void>();
  private raf = 0;
  private lineId = 1;
  private toastId = 1;

  constructor() {
    transport.onEvent((e) => this.apply(e));
    transport.onLink((l) => {
      const was = this.s.link;
      this.patch({ link: l });
      // "late" is a gap on a link that stayed up: nothing was missed.
      if (l === "open" && was !== "late") this.init();
      if (l === "closed") this.patch({ connection: { ...this.s.connection, state: "disconnected" }, status: null });
    });
    this.init();
  }

  get = () => this.s;
  subscribe = (l: () => void) => {
    this.listeners.add(l);
    return () => void this.listeners.delete(l);
  };

  private notify() {
    if (this.raf) return;
    const run = () => {
      this.raf = 0;
      for (const l of [...this.listeners]) l();
    };
    // rAF doesn't run in background tabs; fall back to a timer so state still flows.
    this.raf = document.hidden ? window.setTimeout(run, 50) : requestAnimationFrame(run);
  }
  private patch(p: Partial<MachineSnapshot>) {
    this.s = { ...this.s, ...p };
    this.notify();
  }

  private async init() {
    try {
      const st = await api.getState();
      if (st) {
        const p: Partial<MachineSnapshot> = {};
        if (st.connection) p.connection = st.connection;
        if (st.status) p.status = { type: "status", ...st.status };
        if (st.job) p.job = st.job;
        if (st.settings) p.settings = st.settings.values;
        if (st.offsets) p.offsets = st.offsets;
        if (st.modal) p.modal = { type: "modal", ...st.modal };
        if (st.safety) p.safety = st.safety;
        this.patch(p);
      }
    } catch {
      /* get_state is optional; events fill in the rest */
    }
    try {
      const a = await api.getJob();
      if (a) this.patch({ analysis: a, analysisRev: this.s.analysisRev + 1 });
    } catch {
      /* backend not up yet */
    }
  }

  private afterConnect() {
    // Rust normally reads $$, $# and $G on connect. Ask once if nothing arrived.
    window.setTimeout(async () => {
      if (this.s.connection.state !== "connected") return;
      try {
        if (!Object.keys(this.s.settings).length) await api.refresh("settings");
        if (!this.s.offsets.G54) await api.refresh("offsets");
        if (!this.s.modal) await api.refresh("modal");
      } catch {
        /* machine may be busy or in alarm */
      }
    }, 1500);
  }

  apply(e: GantryEvent) {
    switch (e.type) {
      case "connection": {
        const { type: _t, ...c } = e;
        const was = this.s.connection.state;
        // Another machine may be on the port now: nothing from the last one carries over.
        const fresh = c.state === "connecting" ? { settings: {}, offsets: {}, modal: null, safety: null, probe: null, bore: null } : {};
        this.patch({ connection: c, ...(c.state !== "connected" ? { status: null, alarm: null } : {}), ...fresh });
        if (c.error) this.toast("error", c.error);
        if (c.state === "connected" && was !== "connected") this.afterConnect();
        break;
      }
      case "status":
        this.patch({ status: e, ...(e.state !== "Alarm" && this.s.alarm ? { alarm: null } : {}) });
        break;
      case "console": {
        const line = { id: this.lineId++, kind: e.kind, text: e.text, t: Date.now() };
        const c = this.s.console.length >= CONSOLE_CAP ? this.s.console.slice(-CONSOLE_CAP + 1) : this.s.console.slice();
        c.push(line);
        this.patch({ console: c });
        break;
      }
      case "job": {
        const { type: _t, ...j } = e;
        this.patch({ job: j, ...(j.state === "none" ? { analysis: null, analysisRev: this.s.analysisRev + 1 } : {}) });
        break;
      }
      case "settings":
        this.patch({ settings: { ...this.s.settings, ...e.values } });
        break;
      case "offsets": {
        const { type: _t, ...o } = e;
        this.patch({ offsets: { ...this.s.offsets, ...o } });
        break;
      }
      case "modal":
        this.patch({ modal: e });
        break;
      case "safety": {
        const { type: _t, ...sf } = e;
        this.patch({ safety: sf });
        break;
      }
      case "alarm":
        this.patch({ alarm: e });
        break;
      case "probe":
        this.patch({ probe: e });
        if (!e.ok) this.toast("warn", "Probe did not touch anything");
        break;
      case "bore":
        this.patch({ bore: { ...e, n: (this.s.bore?.n ?? 0) + 1 } });
        break;
      case "toast":
        this.toast(e.level, e.text);
        break;
      case "job_loaded":
        this.patch({ analysis: e.analysis, analysisRev: this.s.analysisRev + 1 });
        break;
      case "c2d":
        this.patch({ c2d: e });
        if (e.state === "error") this.toast("error", `${e.file}: ${e.text}`);
        else if (e.state === "done") this.toast("info", `${e.file}: ${e.text}`);
        break;
    }
  }

  toast(level: ToastLevel, text: string) {
    const id = this.toastId++;
    this.patch({ toasts: [...this.s.toasts.filter((t) => t.text !== text), { id, level, text }].slice(-5) });
    window.setTimeout(() => this.dismiss(id), level === "error" ? 9000 : 5000);
  }
  dismiss(id: number) {
    if (this.s.toasts.some((t) => t.id === id)) this.patch({ toasts: this.s.toasts.filter((t) => t.id !== id) });
  }
  clearConsole() {
    this.patch({ console: [] });
  }
  setAnalysis(a: Analysis | null) {
    this.patch({ analysis: a, analysisRev: this.s.analysisRev + 1 });
  }
  localLog(kind: ConsoleKind, text: string) {
    this.apply({ type: "console", kind, text });
  }
}

export const store = new MachineStore();

/** Run a backend call; failures become an error toast. Resolves to the result or undefined. */
export async function act<T>(label: string, fn: () => Promise<T>): Promise<T | undefined> {
  try {
    return await fn();
  } catch (e) {
    store.toast("error", `${label}: ${errText(e)}`);
    return undefined;
  }
}

export type MachineHandle = MachineSnapshot & {
  /** RouterCraft itself can be reached */
  linkUp: boolean;
  connected: boolean;
  /** what the controller says it is doing; "Disconnected" without a machine, "Waiting" until its first report */
  state: string;
  idle: boolean;
  jobActive: boolean;
  act: typeof act;
  toast: (level: ToastLevel, text: string) => void;
  dismiss: (id: number) => void;
  clearConsole: () => void;
};

export function useMachine(): MachineHandle {
  const s = useSyncExternalStore(store.subscribe, store.get);
  const linkUp = s.link === "open" || s.link === "late";
  const connected = s.connection.state === "connected" && linkUp;
  const state = connected ? (s.status?.state ?? "Waiting") : "Disconnected";
  const jobActive = jobUnderWay(s.job.state);
  return {
    ...s,
    linkUp,
    connected,
    state,
    idle: connected && state === "Idle",
    jobActive,
    act,
    toast: (l, t) => store.toast(l, t),
    dismiss: (id) => store.dismiss(id),
    clearConsole: () => store.clearConsole(),
  };
}
