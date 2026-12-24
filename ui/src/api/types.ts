// Wire types for the RouterCraft app API (docs/ARCHITECTURE.md, "Commands and events").
// Everything is millimetres and mm/min unless a field name says otherwise.

export type Vec3 = [number, number, number];

export type ConnState = "disconnected" | "connecting" | "connected";

export type MachineState =
  | "Idle" | "Run" | "Hold" | "Jog" | "Alarm" | "Home" | "Check" | "Door" | "Sleep" | "Tool" | "Disconnected";

export type ConnectionEvent = {
  type: "connection";
  state: ConnState;
  port: string | null;
  firmware: string | null;
  error: string | null;
};

export type StatusEvent = {
  type: "status";
  state: MachineState;
  sub_state: number | null;
  mpos: Vec3;
  wpos: Vec3;
  wco: Vec3;
  feed: number;
  spindle: number;
  ov: Vec3;
  pins: string;
  buffer: [number, number] | null;
};

export type ConsoleKind = "sent" | "recv" | "ok" | "error" | "alarm" | "msg" | "info";
export type ConsoleEvent = { type: "console"; kind: ConsoleKind; text: string };

export type JobState =
  | "none" | "loaded" | "running" | "paused" | "hold" | "tool_change" | "error_paused" | "done" | "stopped";

export type JobEvent = {
  type: "job";
  state: JobState;
  name: string | null;
  total: number;
  sent: number;
  acked: number;
  elapsed_ms: number;
  remaining_ms: number | null;
  message: string | null;
  error_line: number | null;
  /** Source line the job has reached (1-based). */
  src_line?: number;
  /** Tool number while in `tool_change`. */
  tool?: number | null;
  /** Paused job with the controller freed for jogging (Resume goes back to where it stopped). */
  free?: boolean;
  /** Only a check (the controller reads every line, nothing moves), not a real run. */
  check_mode?: boolean;
};

export type SettingsEvent = { type: "settings"; values: Record<string, string> };

export type Offsets = {
  G54?: Vec3; G55?: Vec3; G56?: Vec3; G57?: Vec3; G58?: Vec3; G59?: Vec3;
  G28?: Vec3; G30?: Vec3; G92?: Vec3; TLO?: number; PRB?: Vec3; prb_ok?: boolean;
};
export type OffsetsEvent = { type: "offsets" } & Offsets;

export type ModalEvent = { type: "modal"; text: string; wcs: string; units: string };
export type SafetyEvent = {
  type: "safety";
  homed: boolean;
  homing_enabled: boolean | null;
  /** Homing is off in the controller, so nothing is measured from a home corner. */
  no_home: boolean;
  /** Axes whose zero has to be set again: the controller restarted on a machine that can't home. */
  zero_stale: [boolean, boolean, boolean];
  soft_limits: boolean | null;
  guard: boolean;
  require_home: boolean;
  /** $130-$132, mm */
  travel: Vec3 | null;
  /** the same as machine positions: lowest and highest per axis */
  range: [[number, number], [number, number], [number, number]] | null;
  /** axes that home at their low end (left, front) */
  home_low: [boolean, boolean, boolean];
  /** How long machine positions go on meaning what they mean now: null when they count from the
   *  home switches, else a name for this stretch. See bed.ts `stillThere`. */
  place: string | null;
  /** Position lost to a controller restart (until dismissed). */
  recover?: Recover | null;
};
/** Where the machine was when the controller restarted and forgot its position (mm). */
export type Recover = { mpos: Vec3; wco: Vec3 | null; moving: boolean; job: string | null; line: number | null; at_ms: number };
/** Firmware settings + work offsets saved by fw_backup. */
export type FwBackup = {
  kind: "gantry-firmware-backup";
  version: number;
  saved_unix: number;
  saved: string;
  firmware: string | null;
  settings: Record<string, string>;
  offsets: Partial<Record<"G54" | "G55" | "G56" | "G57" | "G58" | "G59" | "G28" | "G30" | "G92", Vec3>> & { TLO?: number };
};
/** A live filter (rewrites job lines as they are sent). */
export type LiveFilterInfo = {
  id: string;
  name: string;
  summary: string;
  enabled: boolean;
  params: Record<string, unknown>;
  inputs: ToolInput[];
  note?: string | null;
  /** retract: allowed range and the file's own height, mm */
  min?: number;
  max?: number;
  file_height?: number;
};
export type AlarmEvent = { type: "alarm"; code: number; text: string };
export type ProbeEvent = { type: "probe"; pos: Vec3; ok: boolean };
/** XY-only BitZero bore probe (Square to stock): the stock corner in machine mm. No zero changed. */
export type BoreEvent = { type: "bore"; corner: string; centre: [number, number] };
export type ToastLevel = "info" | "warn" | "error";
export type ToastEvent = { type: "toast"; level: ToastLevel; text: string };
export type JobLoadedEvent = { type: "job_loaded"; analysis: Analysis };
/** A line in the AI agent's chat. */
export type AgentEntry = { kind: "user" | "text" | "tool" | "error" | "done" | "changed"; what?: string; text?: string; images?: string[]; cost_usd?: number | null; t?: number };
export type AgentEvent = { type: "agent"; entry: AgentEntry };
/** Settings were changed: by the screen named in `from`, or by the phone pendant (its jog step and speed). */
export type PrefsEvent = { type: "prefs"; patch: Record<string, unknown>; from?: string | null };
/** A CAM job was saved here or on another screen, by a person or the assistant. `stamp` = that version ("" = deleted). */
export type CamSavedEvent = { type: "cam_saved"; file: string; stamp: string };
/** The desktop program closes in a moment: what isn't saved yet has to go now. */
export type ClosingEvent = { type: "closing" };
export type C2dEvent = { type: "c2d"; state: "working" | "done" | "error"; file: string; text: string };

export type GantryEvent =
  | ConnectionEvent | StatusEvent | ConsoleEvent | JobEvent | SettingsEvent | OffsetsEvent
  | ModalEvent | AlarmEvent | ProbeEvent | BoreEvent | ToastEvent | JobLoadedEvent | C2dEvent | SafetyEvent | AgentEvent | PrefsEvent | CamSavedEvent | ClosingEvent;

export type Port = { name: string; desc?: string };

export type Macro = { name: string; gcode: string; description?: string };

/** A marked screw or clamp, machine coordinates in mm (top of the head). `place`: the safety
 *  event's, when it was marked. */
export type Screw = { id: string; label: string; mx: number; my: number; mz: number; /** keep-out circle diameter, mm */ dia?: number; place?: string | null };

export type Bounds = { min: Vec3; max: Vec3 };

/** A bit the program cuts with: the one it starts with, then one per tool change (M6). */
export type BitUse = {
  /** source line of the M6, or where the file first names a tool or a speed */
  line: number;
  tool: number | null;
  /** what the file calls the bit (a comment at its tool change) */
  name: string | null;
  /** spindle speed the file asks for with this bit */
  rpm: number | null;
  /** the file says M6 here, so the job pauses for the change */
  m6: boolean;
  seg: number;
};

export type Analysis = {
  name: string;
  /** What the CAM had to say about a job it made: a toolpath it couldn't make, a low retract. */
  notes?: string[];
  lines: number;
  bounds: Bounds | null;
  units: "mm" | "in";
  est_ms: number;
  feeds: [number, number];
  tools: number[];
  warnings: string[];
  segs: number[];
  kinds: number[];
  line_of_seg: number[];
  bits?: BitUse[];
  /** stock box the file states (RouterCraft CAM / Carbide Create comments), work mm */
  stock?: { x0: number; y0: number; width: number; depth: number; top: number; bottom: number } | null;
};

export type ToolInputType = "number" | "text" | "bool" | "select" | "position";
export type ToolInput = {
  id: string;
  label: string;
  type: ToolInputType;
  default?: unknown;
  /** "mm" lengths and "mm/min" feeds are stored in mm and shown in the user's units; "in" really is inches */
  unit?: "mm" | "in" | "mm/min";
  options?: string[];
  help?: string;
};

export type ToolKind = "transform" | "generate" | "check";
export type ToolInfo = {
  id: string;
  name: string;
  summary: string;
  builtin: boolean;
  kind: ToolKind;
  inputs: ToolInput[];
};

export type ToolResult = {
  message?: string;
  warnings: string[];
  job?: Analysis;
  gcode?: string;
  data?: unknown;
};

export type ScrewHit = { screw_id: string; line: number };

/** A bit as the cut simulation uses it (see cutsim.rs bit_json). */
export type CutBit = {
  /** T number, or null for moves before any tool change (cut with the Settings bit) */
  tool: number | null;
  name?: string | null;
  cutter: { type: "flat" | "ball" | "v" | "bull" | "taper_ball"; diameter: number; angle?: number; tip?: number; corner?: number };
  describe: string;
  /** where its shape came from */
  source: "library" | "file" | "settings";
  radius: number;
  /** the cutting end's side, tip first: [distance from the axis, height above the tip] (mm) */
  outline: [number, number][];
};
/** The measured surface a leveled job was made from (Gantry level map comments), work mm. */
export type LevelMap = { x0: number; y0: number; dx: number; dy: number; nx: number; ny: number; z: number[]; ref: number };
/** Cut stock: depth below the uncut top at every node of a grid over the part the job reaches (work mm). */
export type CutGrid = {
  nx: number; ny: number; x0: number; y0: number; res: number;
  /** uncut top (before leveling), bottom, highest uncut top */
  top: number; bottom: number; topMax: number;
  /** mm per depth step */
  scale: number;
  /** the whole board, drawn around the grid */
  stock?: { x0: number; y0: number; width: number; depth: number; top: number; bottom: number };
  level: LevelMap | null;
  /** depth below the uncut top, in steps of `scale`, row by row (nx per row) */
  depth: Uint16Array<ArrayBuffer>;
  bits: CutBit[];
  /** [first segment, end, tool] for each stretch cut by one bit */
  runs: [number, number, number | null][];
};
/** Grid rectangle [i0, i1) x [j0, j1). */
export type GridRect = { i0: number; j0: number; i1: number; j1: number };

/** Everything a screen needs when it opens (get_state). */
export type StateSnapshot = {
  connection?: Omit<ConnectionEvent, "type">;
  status?: Omit<StatusEvent, "type">;
  job?: Omit<JobEvent, "type">;
  settings?: Omit<SettingsEvent, "type">;
  offsets?: Offsets;
  modal?: Omit<ModalEvent, "type">;
  safety?: Omit<SafetyEvent, "type">;
};

export type RealtimeOp =
  | "status" | "feed_hold" | "cycle_start" | "reset" | "jog_cancel"
  | "feed_100" | "feed_plus10" | "feed_minus10" | "feed_plus1" | "feed_minus1"
  | "rapid_100" | "rapid_50" | "rapid_25"
  | "spindle_100" | "spindle_plus10" | "spindle_minus10" | "spindle_plus1" | "spindle_minus1";
