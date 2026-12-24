// The settings: what there is, what a new install starts with, what may stand in a saved file,
// and how one screen keeps in step with prefs.json and with other screens. Plain code without
// React or browser calls, so tests/settings.test.ts can run it. The hook is in prefs.ts.
import type { BedSize } from "./bed.ts";
import type { Units } from "./format.ts";
import { DEFAULT_STOCK, PAINT_LAYOUTS, WOODS, type StockPrefs } from "./stock.ts";

export type JogPreset = { xy: number[]; z: number[]; feeds: number[] };
export type ColorMode = "depth" | "type";
/** The plate a probe touches. The BitZero V2 also finds a corner, with the bore in its middle. */
export type TouchPlate = "bitzero" | "flat" | "none";

export type Prefs = {
  units: Units;
  /** Machine setup has been answered */
  machineSetup: boolean;
  /** which machine it is (machines.ts), and its name in words */
  machine: string;
  machineName: string;
  /** a BitSetter, or another tool length sensor that stays in one place */
  bitSetter: boolean;
  /** where it is, machine mm; null = not shown to RouterCraft yet */
  bitsetterX: number | null;
  bitsetterY: number | null;
  touchPlate: TouchPlate;
  /** have the plate touched to the bit before a probe, to see that the controller notices */
  probeCheck: boolean;
  /** how high Z goes for trips over the bed, machine mm */
  safeZMachine: number;
  /** a machine that can't home: machine zero is set by hand at every start */
  machineZeroByHand: boolean;
  rapidRate: number; // mm/min, for estimates
  /** the machine's travel, for the 3D view. What the controller last said, or typed (`bedByHand`) */
  envelope: BedSize;
  bedByHand: boolean;
  bitDiaMm: number;
  headDiaMm: number;
  extraMm: number;
  bitType: "flat" | "ball" | "v";
  c2dFolder: string;
  colorMode: ColorMode;
  showRapids: boolean;
  /** draw the cutting moves */
  showCuts: boolean;
  followTool: boolean;
  /** the 3D Shapeoko 5 Pro drawn around the bed, moving with the machine */
  machineLook: "off" | "ghost" | "solid";
  showStock: boolean;
  /** cut stock coloured by depth instead of wood and paint */
  stockDepthColors: boolean;
  keyboardJog: boolean;
  /** Z down jogs stop at the stock top while over the stock; going lower asks first */
  jogFloor: boolean;
  /** shortest time between two jog steps (taps), ms */
  jogTapMs: number;
  consoleFilter: boolean; // hide ok / status noise
  baud: number;
  lastPort: string;
  /** step and feed presets, in display units */
  jogPresets: Record<Units, JogPreset>;
  /** selected step/feed per unit system, display units */
  jogSel: Record<Units, { xy: number; z: number; feed: number }>;
  /** last used values for each tool's inputs */
  toolInputs: Record<string, Record<string, unknown>>;
  openTool: string | null;
  /** travel guard: check every move against the machine's travel */
  guard: boolean;
  /** block moves until the machine has homed */
  guardRequireHome: boolean;
  /** travel the frame really has, mm per axis (0 = trust $130-$132). Jogs and moves stop here when it is shorter */
  realTravel: { x: number; y: number; z: number };
  /** reopen the port by itself after the USB link drops */
  autoReconnect: boolean;
  /** stock size and position (Stock setup) */
  stock: StockPrefs;
  /** layout: side panels and console folded away to give the 3D view the room */
  hideLeft: boolean;
  hideRight: boolean;
  /** true = the console is one line (last reply and the command box); false = opened up */
  hideConsole: boolean;
  /** the console is put away completely (Show menu in the 3D view brings it back) */
  consoleOff: boolean;
  /** which tab the right panel shows */
  rightTab: "job" | "tools";
  /** the desktop program looks for a new version once a day (only where its updater asks, see `UpdateState.daily`) */
  updateCheck: boolean;
  /** the look (theme.ts) */
  theme: string;
  /** theme colour picked in View > Theme; null = the theme's own */
  accent: string | null;
  /** which version of RouterCraft's settings these are; the backend upgrades older ones (setup.rs) */
  layoutV: number;
  /** Dragged sizes in px; null = automatic for the window size. */
  leftW: number | null;
  rightW: number | null;
  consoleH: number | null;
  /** Bit check when a job starts: ask, always measure on the BitSetter, or never ask. */
  bitCheck: "ask" | "always" | "off";
  /** The router in the mount: bit prompts give its speed-dial setting for the job's rpm. */
  router: "carbide" | "makita" | "none";
  /** A job that stops for a bit change brings the spindle to the front by itself (homed machines). */
  bitChangeFront: boolean;
  /** CAM: the finish pass along a wall goes round once at full depth (off = at every depth step). */
  finishOnce: boolean;
  /** BitSetter: feed of the first, fast pass down (mm/min). It is a probe move, so it stops on contact. */
  bitsetterSeekFeed: number;
  /** BitSetter: how far above the button the fast pass starts (mm); 0 = slow all the way. */
  bitsetterApproachMm: number;
  /** Touch plate: feed of the first touch (mm/min). The bit meets the plate at this speed. */
  bitzeroTouchFeed: number;
  /** Touch plate: how far its top sits above the stock top, lying flat and hooked over a corner (mm).
   *  Probe Z, Probe XYZ and the height map use them. */
  plateFlatMm: number;
  plateCornerMm: number;
  bitsetterFirstReturn: boolean;
  bitsetterNewReturn: boolean;
  /** Keyboard shortcuts: action -> KeyboardEvent.key ("" = none). */
  keys: Record<ShortcutAction, string>;
  /** Names of the macros that also show in the 3D view's right-click menu. */
  menuMacros: string[];
  /** Saved spots for the spot shortcuts, machine XY in mm. */
  spots: (Spot | null)[];
  /** AI assistant: Claude Code on this PC ("cli"), the API key ("api"), or Claude Code when found ("auto"). */
  agentBackend: "auto" | "cli" | "claude" | "codex" | "gemini" | "api";
  /** AI assistant model ("" = the default: Claude Code's own, or Opus for the API key). */
  agentModel: string;
  /** Where claude.exe is, when RouterCraft can't find it ("" = look for it). */
  agentClaudePath: string;
  /** Codex CLI / Gemini CLI paths typed by hand ("" = find them). */
  agentCodexPath: string;
  agentGeminiPath: string;
};

export type ShortcutAction = "stop" | "pause" | "home" | "spot1" | "spot2" | "spot3" | "start" | "resume";
export type Spot = { name: string; x: number; y: number };
export const DEFAULT_KEYS: Record<ShortcutAction, string> = { stop: "Escape", pause: " ", home: "F1", spot1: "F2", spot2: "F3", spot3: "F4", start: "F5", resume: "F6" };

/** BitZero V2 heights: lying flat on the stock, hooked over a corner. */
export const BITZERO = { plateFlatMm: 15.5, plateCornerMm: 13 };

/** A new install. The backend falls back to the same values for anything not saved yet. */
export const DEFAULT_PREFS: Prefs = {
  units: "mm",
  machineSetup: false,
  machine: "",
  machineName: "",
  bitSetter: false,
  bitsetterX: null,
  bitsetterY: null,
  touchPlate: "none",
  probeCheck: true,
  safeZMachine: -3,
  machineZeroByHand: false,
  rapidRate: 5000,
  envelope: { width: 800, depth: 800, height: 100 },
  bedByHand: false,
  bitDiaMm: 6.35,
  headDiaMm: 10.2,
  extraMm: 3.2,
  bitType: "flat",
  c2dFolder: "",
  colorMode: "depth",
  showRapids: true,
  showCuts: true,
  followTool: false,
  machineLook: "off",
  showStock: false,
  stockDepthColors: false,
  keyboardJog: false,
  jogFloor: true,
  jogTapMs: 150,
  consoleFilter: true,
  baud: 115200,
  lastPort: "",
  jogPresets: {
    mm: { xy: [0.1, 1, 5, 10, 50], z: [0.05, 0.1, 1, 5, 10], feeds: [500, 1000, 3000, 6000] },
    in: { xy: [0.001, 0.01, 0.1, 0.5, 2], z: [0.001, 0.005, 0.04, 0.2, 0.5], feeds: [20, 40, 120, 240] },
  },
  jogSel: { mm: { xy: 10, z: 1, feed: 3000 }, in: { xy: 0.5, z: 0.04, feed: 120 } },
  toolInputs: {},
  guard: true,
  guardRequireHome: true,
  realTravel: { x: 0, y: 0, z: 0 },
  autoReconnect: true,
  stock: DEFAULT_STOCK,
  openTool: null,
  hideLeft: false,
  hideRight: false,
  hideConsole: true,
  consoleOff: false,
  updateCheck: true,
  rightTab: "job",
  theme: "gantry",
  accent: null,
  layoutV: 6,
  leftW: null,
  rightW: null,
  consoleH: null,
  bitCheck: "ask",
  router: "none",
  bitChangeFront: true,
  finishOnce: true,
  bitsetterSeekFeed: 800,
  bitsetterApproachMm: 25.4,
  bitzeroTouchFeed: 150,
  ...BITZERO,
  bitsetterFirstReturn: true,
  bitsetterNewReturn: false,
  keys: DEFAULT_KEYS,
  menuMacros: ["Park back"],
  spots: [null, null, null],
  agentBackend: "auto",
  agentModel: "",
  agentClaudePath: "",
  agentCodexPath: "",
  agentGeminiPath: "",
};

/** What settings from before Machine setup (`layoutV` below 6) stand for: RouterCraft knew one machine
 *  then. The backend fills these in when it starts (setup.rs has the same list); here they are for
 *  this browser's own copy, so the first picture after the update is right too. */
export const ONE_MACHINE: Partial<Prefs> = {
  machineSetup: true,
  machine: "shapeoko-5-pro",
  machineName: "Shapeoko 5 Pro 4x4",
  bitSetter: true,
  bitsetterX: -0.5,
  bitsetterY: -1219.5,
  touchPlate: "bitzero",
  probeCheck: false,
  router: "carbide",
  machineLook: "ghost",
};

// ---------------------------------------------------------------- reading a saved file

type Obj = Record<string, unknown>;
type Check = (v: unknown) => boolean;
const isObj = (v: unknown): v is Obj => !!v && typeof v === "object" && !Array.isArray(v);
const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
const num: Check = (v) => typeof v === "number" && Number.isFinite(v);
const above: (lo: number) => Check = (lo) => (v) => num(v) && (v as number) > lo;
const atLeast: (lo: number) => Check = (lo) => (v) => num(v) && (v as number) >= lo;
const text: Check = (v) => typeof v === "string";
const orNull = (c: Check): Check => (v) => v === null || c(v);
const oneOf = (...a: unknown[]): Check => (v) => a.includes(v);
const list = (c: Check, min = 0): Check => (v) => Array.isArray(v) && v.length >= min && v.every(c);
const size = above(0);
const stepList = list(above(0), 1);
const paintStep: Check = (v) =>
  v === undefined || v === null ||
  (isObj(v) && text(v.name) && num(v.width) && num(v.depth) &&
    list((r) => isObj(r) && text(r.color) && list(list(list(num, 2), 1))(r.loops))(v.regions));

/** What a value has to look like, where "the same type as the default" isn't enough. By path. */
const CHECKS: Record<string, Check> = {
  units: oneOf("mm", "in"),
  bitsetterX: orNull(num),
  bitsetterY: orNull(num),
  touchPlate: oneOf("bitzero", "flat", "none"),
  rapidRate: size,
  "envelope.width": size,
  "envelope.depth": size,
  "envelope.height": size,
  bitDiaMm: size,
  bitType: oneOf("flat", "ball", "v"),
  colorMode: oneOf("depth", "type"),
  machineLook: oneOf("off", "ghost", "solid"),
  jogTapMs: atLeast(0),
  baud: size,
  "jogPresets.mm.xy": stepList, "jogPresets.mm.z": stepList, "jogPresets.mm.feeds": stepList,
  "jogPresets.in.xy": stepList, "jogPresets.in.z": stepList, "jogPresets.in.feeds": stepList,
  "jogSel.mm.xy": size, "jogSel.mm.z": size, "jogSel.mm.feed": size,
  "jogSel.in.xy": size, "jogSel.in.z": size, "jogSel.in.feed": size,
  toolInputs: (v) => isObj(v) && Object.values(v).every(isObj),
  openTool: orNull(text),
  "realTravel.x": atLeast(0), "realTravel.y": atLeast(0), "realTravel.z": atLeast(0),
  "stock.width": size, "stock.depth": size, "stock.thick": size,
  "stock.origin": oneOf("front-left", "front-right", "back-left", "back-right", "center"),
  "stock.zZero": oneOf("top", "bottom"),
  "stock.wood": (v) => WOODS.some(([w]) => w === v),
  "stock.grain": oneOf("x", "y"),
  "stock.paint.layout": (v) => PAINT_LAYOUTS.some(([l]) => l === v),
  "stock.paint.colors": list(text),
  "stock.paint.thick": size,
  rightTab: oneOf("job", "tools"),
  accent: orNull(text),
  leftW: orNull(num), rightW: orNull(num), consoleH: orNull(num),
  bitCheck: oneOf("ask", "always", "off"),
  router: oneOf("carbide", "makita", "none"),
  bitsetterSeekFeed: size,
  bitsetterApproachMm: atLeast(0),
  bitzeroTouchFeed: size,
  plateFlatMm: size, plateCornerMm: size,
  menuMacros: list(text),
  spots: (v) => Array.isArray(v) && v.length === 3 && v.every((s) => s === null || (isObj(s) && text(s.name) && num(s.x) && num(s.y))),
  agentBackend: oneOf("auto", "cli", "claude", "codex", "gemini", "api"),
};

function take(raw: unknown, example: unknown, path: string): unknown {
  const check = CHECKS[path];
  if (check) return check(raw) ? raw : example;
  if (isObj(example)) {
    const r = isObj(raw) ? raw : {};
    return Object.fromEntries(Object.entries(example).map(([k, v]) => [k, take(r[k], v, `${path}.${k}`)]));
  }
  return typeof raw === typeof example && (typeof raw !== "number" || Number.isFinite(raw)) ? raw : example;
}

/** Settings as saved, made whole: a default for what is missing or can't be right (a file edited
 *  by hand, or from another version). Keys this version doesn't know are kept. */
export function merge(raw: unknown): Prefs {
  if (!isObj(raw)) return DEFAULT_PREFS;
  const old = num(raw.layoutV) && (raw.layoutV as number) < DEFAULT_PREFS.layoutV;
  const r: Obj = old ? { ...ONE_MACHINE, ...raw, layoutV: DEFAULT_PREFS.layoutV } : raw;
  const out: Obj = { ...r };
  for (const [k, v] of Object.entries(DEFAULT_PREFS)) out[k] = take(r[k], v, k);
  const paint = (r.stock as { paint?: { step?: unknown } } | undefined)?.paint;
  if (isObj(paint) && paint.step && paintStep(paint.step)) (out as Prefs).stock.paint.step = paint.step as Prefs["stock"]["paint"]["step"];
  return out as Prefs;
}

// ---------------------------------------------------------------- keeping in step

/** How this screen looks and where its panels are: another screen changing these doesn't change
 *  them here. Everything else is about the machine and is the same on every screen. */
export const OWN: ReadonlySet<string> = new Set<keyof Prefs>([
  "units", "colorMode", "showRapids", "showCuts", "followTool", "machineLook", "showStock", "stockDepthColors", "keyboardJog", "consoleFilter",
  "lastPort", "toolInputs", "openTool", "hideLeft", "hideRight", "hideConsole", "consoleOff", "rightTab", "theme", "accent", "leftW", "rightW", "consoleH",
]);

export type PrefsLink = {
  /** the settings in prefs.json ({} when nothing is saved yet) */
  get(): Promise<Obj | null>;
  /** change only these; `from` comes back in the event every screen gets */
  patch(p: Obj, from: string): Promise<unknown>;
  /** this browser's own copy, so the first picture already has the right units and theme */
  keep(text: string): void;
  /** saving didn't work (said once until it works again) */
  failed(e: unknown): void;
};

/**
 * One screen's settings. prefs.json is what counts: it is read when the link opens, and only what
 * was changed here is sent back, so this screen never writes over what another one changed.
 */
export class PrefsSync {
  readonly id = Math.random().toString(36).slice(2);
  prefs: Prefs;
  /** prefs.json has been read: these are the real settings, not this browser's memory of them */
  loaded = false;
  private link: PrefsLink;
  private subs = new Set<() => void>();
  /** changed here and not saved yet */
  private changed = new Set<string>();
  /** not in prefs.json yet, or not usable there: goes along with the next change */
  private missing = new Set<string>();
  /** on its way to prefs.json, as text */
  private sending = new Map<string, string>();
  private timer: ReturnType<typeof setTimeout> | undefined;
  private told = false;
  private asked = 0;

  constructor(link: PrefsLink, cached: unknown) {
    this.link = link;
    this.prefs = merge(cached);
  }

  subscribe = (f: () => void) => {
    this.subs.add(f);
    return () => void this.subs.delete(f);
  };

  /** Read prefs.json, again and again until it works. Called at start and whenever the link opens. */
  load = async (wait = 2000): Promise<void> => {
    const n = ++this.asked;
    let raw: Obj;
    try {
      raw = (await this.link.get()) ?? {};
    } catch {
      if (n === this.asked) setTimeout(() => n === this.asked && void this.load(Math.min(wait * 2, 30_000)), wait);
      return;
    }
    if (n !== this.asked) return;
    const next = merge(raw) as unknown as Obj;
    this.missing = new Set(Object.keys(next).filter((k) => !same(raw[k], next[k])));
    const mine = this.prefs as unknown as Obj;
    for (const k of Object.keys(mine)) if (this.changed.has(k) || (this.loaded && OWN.has(k))) next[k] = mine[k];
    this.loaded = true;
    this.set(next);
    if (this.changed.size) this.saveSoon(0);
  };

  update = (patch: Partial<Prefs> | ((p: Prefs) => Partial<Prefs>)) => {
    const p = (typeof patch === "function" ? patch(this.prefs) : patch) as Obj;
    const mine = this.prefs as unknown as Obj;
    const news = Object.keys(p).filter((k) => !same(p[k], mine[k]));
    if (!news.length) return;
    for (const k of news) this.changed.add(k);
    this.set({ ...mine, ...p });
    this.saveSoon(400);
  };

  /** Settings were saved by this screen, another one, or the phone. */
  onSaved = (patch: Obj, from: string | null | undefined) => {
    if (from === this.id) return this.arrived(Object.keys(patch));
    if (!this.loaded) return;
    const good = merge({ layoutV: DEFAULT_PREFS.layoutV, ...patch }) as unknown as Obj;
    const next: Obj = { ...(this.prefs as unknown as Obj) };
    for (const k of Object.keys(patch)) {
      this.missing.delete(k);
      if (!OWN.has(k) && !this.changed.has(k)) next[k] = good[k];
    }
    this.set(next);
  };

  /** Send what is still waiting now (the page is closing). */
  flush = () => {
    if (this.timer !== undefined) this.saveSoon(0);
  };

  private set(p: Obj) {
    this.prefs = p as unknown as Prefs;
    this.link.keep(JSON.stringify(p));
    for (const f of [...this.subs]) f();
  }

  private saveSoon(ms: number) {
    if (this.timer !== undefined) clearTimeout(this.timer);
    this.timer = undefined;
    if (ms > 0) this.timer = setTimeout(() => void this.save(), ms);
    else void this.save();
  }

  /** These reached prefs.json. What was changed again meanwhile still has to go. */
  private arrived(keys: string[]) {
    const mine = this.prefs as unknown as Obj;
    for (const k of keys) {
      if (this.sending.has(k) && this.sending.get(k) === JSON.stringify(mine[k])) this.changed.delete(k);
      this.sending.delete(k);
      this.missing.delete(k);
    }
  }

  private async save() {
    this.timer = undefined;
    if (!this.loaded || !this.changed.size) return;
    if (this.sending.size) return this.saveSoon(200);
    const mine = this.prefs as unknown as Obj;
    const patch = Object.fromEntries([...this.changed, ...this.missing].map((k) => [k, mine[k]]));
    for (const k of Object.keys(patch)) this.sending.set(k, JSON.stringify(patch[k]));
    try {
      await this.link.patch(patch, this.id);
      this.arrived([...this.sending.keys()]);
      this.told = false;
      if (this.changed.size) this.saveSoon(400);
    } catch (e) {
      this.sending.clear();
      if (!this.told) this.link.failed(e);
      this.told = true;
      this.saveSoon(5000);
    }
  }
}
