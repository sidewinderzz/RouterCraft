//! The machine thread: owns the USB link, polls status, and streams lines safely.
//!
//! Everything that talks to GRBL goes through this one thread, so there is exactly one place
//! that counts bytes in GRBL's receive buffer. The rules are in docs/ARCHITECTURE.md,
//! "Sending G-code".

use crate::codes::{alarm_text, error_text, loses_position, needs_reset};
use crate::events::{console, toast, Event, JobEvent, Sink};
use crate::guard::{needs_home_corner, Envelope, Guard, Keepout, Table, Verdict, NO_HOME, NO_HOME_LIFT};
use crate::job::{
    clear_height, coolant_at, go_back_lines, height_at, inches_at, leans_on_motion, leans_on_position, modes_line, motion_at, opening_line, prepare, resume_preamble, saves, spindle_at,
    split_offset, states_motion, stop_line, wcs_at, zero_shift, JobLine, Special,
};
use crate::live::Filters;
use crate::protocol::{grbl_version, parse_line, rt, Response};
use crate::transport::Transport;
use gantry_cam::counted;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// Tunables. Defaults are right for GRBL 1.1 on a Shapeoko.
#[derive(Debug, Clone)]
pub struct MachineConfig {
    /// Bytes of GRBL's 128-byte serial buffer we allow ourselves to fill.
    pub rx_buffer: usize,
    pub poll_idle: Duration,
    pub poll_running: Duration,
    /// Machine Z (mm) to lift to before XY moves we generate (go to zero, resume from line).
    pub safe_z_machine: f64,
    /// How long to wait for the controller to say hello after opening the port.
    pub connect_timeout: Duration,
    /// Deadman for held (continuous) jogs: with no `jog_alive` from the UI for this long, the
    /// jog is cancelled. A lost key-up, a frozen window or a dropped call can't run the machine on.
    pub jog_deadman: Duration,
    /// Keep this far (mm, default 1) inside the far end of travel (`-$13x`) on every axis. `$130..$132`
    /// can say more travel than the frame really has (a Shapeoko 5 Pro hit the X- end at
    /// MPos -1249.3 with $130=1250), and GRBL's own soft limits trust the same numbers.
    pub far_margin: f64,
}

/// Default for `MachineConfig::far_margin`, mm.
pub const FAR_MARGIN: f64 = 1.0;

/// How long the spindle gets to come back up to speed before a paused cut carries on.
const SPINDLE_RESTART: Duration = Duration::from_secs(4);

impl Default for MachineConfig {
    fn default() -> Self {
        Self {
            rx_buffer: 127,
            poll_idle: Duration::from_millis(200),
            poll_running: Duration::from_millis(100),
            safe_z_machine: -3.0,
            connect_timeout: Duration::from_secs(6),
            jog_deadman: Duration::from_millis(300),
            far_margin: FAR_MARGIN,
        }
    }
}

/// Start of the error text for a USB link that died (the API reconnects on it).
pub const LOST_USB: &str = "Lost the USB connection";
/// Why a controller with an old GRBL isn't connected. It would take the bytes that stop a jog or
/// change the feed for text, and it has no jog commands at all.
const TOO_OLD: &str = "RouterCraft needs GRBL 1.1 or newer, because older versions jog and report in another way. Put GRBL 1.1 on the controller first.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    None,
    Loaded,
    Running,
    Paused,
    Hold,
    ToolChange,
    ErrorPaused,
    Done,
    Stopped,
}

impl JobState {
    pub fn as_str(self) -> &'static str {
        match self {
            JobState::None => "none",
            JobState::Loaded => "loaded",
            JobState::Running => "running",
            JobState::Paused => "paused",
            JobState::Hold => "hold",
            JobState::ToolChange => "tool_change",
            JobState::ErrorPaused => "error_paused",
            JobState::Done => "done",
            JobState::Stopped => "stopped",
        }
    }
    /// A job is "active" from start until it is done/stopped. Most manual commands are refused then.
    pub fn active(self) -> bool {
        matches!(self, JobState::Running | JobState::Paused | JobState::Hold | JobState::ToolChange | JobState::ErrorPaused)
    }
}

/// The last resting place RouterCraft saw, kept on disk so a restart doesn't force a re-home.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct SavedPos {
    port: String,
    mpos: [f64; 3],
    homed: bool,
    at_ms: u64,
    /// Work offset in use at that spot (mm), to check the zero after a re-home.
    #[serde(default)]
    wco: Option<[f64; 3]>,
    /// Position lost to a controller restart and not yet recovered (survives a RouterCraft restart).
    #[serde(default)]
    lost: Option<Recover>,
}

/// Where the machine was when the controller restarted and forgot its position.
///
/// GRBL 1.1 has no command to set its machine position, so the way back is homing: the work
/// zero (G54..G59) is kept in the controller's EEPROM through any reset, so once homed every
/// coordinate is exactly what it was. This is what the UI shows while that happens.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Recover {
    /// Last machine position seen while homed (mm).
    pub mpos: [f64; 3],
    /// Work offset at that moment (mm).
    pub wco: Option<[f64; 3]>,
    /// It was moving (so the real spot may differ a little from `mpos`).
    pub moving: bool,
    /// The job that was running, and the last source line the controller had accepted.
    pub job: Option<String>,
    pub line: Option<usize>,
    pub at_ms: u64,
}

impl SavedPos {
    fn load(path: &Path) -> Option<SavedPos> {
        serde_json::from_str(&crate::files::read_text(path).ok()?).ok()
    }
    fn save(&self, path: &Path) {
        let (path, text) = (path.to_path_buf(), serde_json::to_string(self).unwrap_or_default());
        crate::files::later(move || {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = crate::files::save_fast(&path, text);
        });
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// What the UI and API can read without asking the thread.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub connected: bool,
    pub port: Option<String>,
    pub state: String,
    pub mpos: [f64; 3],
    pub wco: [f64; 3],
    pub settings: BTreeMap<String, String>,
    pub job_state: JobState,
    pub job_name: Option<String>,
    pub job_acked_src: usize,
    pub block_running: bool,
    pub last_probe: Option<([f64; 3], bool)>,
    /// Counts finished macro/tool blocks, and whether the last one ran to the end without error.
    pub blocks_done: u64,
    pub last_block_ok: bool,
    /// Homed since connecting (position can be trusted).
    pub homed: bool,
    /// Input pins GRBL reports as active right now ("P" = probe / BitSetter, "XYZ" = limits).
    pub pins: String,
    /// When the probe input was last closed with nothing moving: someone held the touch plate to
    /// the bit, so the clip and the wire work. Forgotten when a job starts (the next probe is
    /// with another bit) and when the connection ends.
    pub probe_seen: Option<Instant>,
    /// Travel RouterCraft keeps moves inside, per axis (mm): `$130..$132`, cut down to the
    /// user's measured "real travel" where that is shorter. `None` until `$13x` is read.
    pub travel: [Option<f64>; 3],
    /// The same travel as machine positions, lowest and highest: `-travel..0` on stock GRBL.
    pub range: [Option<[f64; 2]>; 3],
    /// Axes that home at their low end (left, front): the bits of `$23`.
    pub home_low: [bool; 3],
    /// Homing is off in the controller, so machine positions mean nothing: see
    /// `Guard::without_homing`.
    pub no_home: bool,
    /// Axes whose zero has to be set again (see `Worker::watch_for_restart`).
    pub zero_stale: [bool; 3],
    /// How long machine positions go on meaning what they mean now (see `Worker::place`).
    pub place: Option<String>,
}

impl Snapshot {
    /// Is a spot on the table that was noted down with this `place` still at the same machine
    /// position?
    pub fn knows(&self, place: Option<&str>) -> bool {
        match place {
            None => !self.no_home,
            here => here == self.place.as_deref(),
        }
    }
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            connected: false,
            port: None,
            state: "Disconnected".into(),
            mpos: [0.0; 3],
            wco: [0.0; 3],
            settings: BTreeMap::new(),
            job_state: JobState::None,
            job_name: None,
            job_acked_src: 0,
            block_running: false,
            last_probe: None,
            blocks_done: 0,
            last_block_ok: false,
            homed: false,
            pins: String::new(),
            probe_seen: None,
            travel: [None; 3],
            range: [None; 3],
            home_low: [false; 3],
            no_home: false,
            zero_stale: [false; 3],
            place: None,
        }
    }
}

/// Settings for the checks every move goes through (see `Machine::set_guard_options`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuardOptions {
    /// Check every move against the machine's travel.
    pub on: bool,
    /// Refuse moves (not jogs) until the machine has homed.
    pub require_home: bool,
    /// The travel the frame really has per axis (mm, measured by the user), where that is
    /// shorter than `$130..$132`: those are often a round number past the real end of the rails.
    pub real_travel: [Option<f64>; 3],
    /// For a controller with homing off: the user puts the machine at its home corner by hand
    /// before switching it on, so machine positions are right after all.
    pub zero_by_hand: bool,
    /// Pressing the BitSetter (the probe input) while a job runs pauses it.
    pub probe_pauses: bool,
}

impl Default for GuardOptions {
    fn default() -> Self {
        GuardOptions { on: true, require_home: true, real_travel: [None; 3], zero_by_hand: false, probe_pauses: true }
    }
}

/// Who sent a numbered jog or jog stop. Each numbers its jogs on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JogSource {
    /// The desktop window (or anything else calling the API directly).
    Desktop = 0,
    /// The phone pendant.
    Pendant = 1,
}

enum Op {
    Connect(Box<dyn Transport>),
    RecoverDismiss,
    PosFile(PathBuf),
    BitReady(bool),
    ChangePark(Option<[f64; 3]>),
    Disconnect,
    Line(String),
    Lines(Vec<String>, String, bool),
    SetKeepout(Option<Keepout>),
    Realtime(u8),
    Jog { x: Option<f64>, y: Option<f64>, z: Option<f64>, feed: f64, continuous: bool, replace: bool, seq: Option<u64>, src: JogSource },
    SetJogFloor(Option<JogFloor>),
    JogFloorOk,
    JogLine(String),
    JogStop { seq: Option<u64>, src: JogSource },
    FreeToJog,
    JogAlive { seq: Option<u64> },
    LoadJob { name: String, lines: Vec<JobLine>, est_ms: Option<u64> },
    Unload,
    Start { from_line: Option<usize>, check: bool },
    Pause { spindle_off: bool },
    Halt,
    StopMovesFirst,
    Resume,
    Stop,
    SetGuard(GuardOptions),
    SetEstimate(Arc<gantry_tools::estimate::Estimate>),
}

struct Cmd {
    op: Op,
    reply: Sender<Result<(), String>>,
}

/// The stock-top floor for jogging Z down (work coordinates). Down jogs stop at `z` while the
/// tool is over `area` (x0, y0, x1, y1; `None` = anywhere). Going lower needs `jog_floor_ok`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JogFloor {
    pub z: f64,
    pub area: Option<[f64; 4]>,
}

/// Error text that starts this way means "a down jog hit the stock-top floor": the UI asks
/// the user and calls `jog_floor_ok` if they say yes.
pub const JOG_FLOOR_ERR: &str = "BELOW_STOCK_TOP:";

/// How long a "yes, go below the stock top" lasts.
const FLOOR_OK_FOR: Duration = Duration::from_secs(60);

/// Handle to the machine thread. Cheap to clone.
#[derive(Clone)]
pub struct Machine {
    tx: Sender<Cmd>,
    shared: Arc<Mutex<Snapshot>>,
    filters: Filters,
    fast_status: Arc<std::sync::atomic::AtomicBool>,
}

impl Machine {
    pub fn spawn(config: MachineConfig, sink: Sink) -> Machine {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Snapshot::default()));
        let worker_shared = shared.clone();
        let filters: Filters = Default::default();
        let worker_filters = filters.clone();
        let fast_status: Arc<std::sync::atomic::AtomicBool> = Default::default();
        let worker_fast = fast_status.clone();
        thread::Builder::new()
            .name("gantry-machine".into())
            .spawn(move || {
                let mut w = Worker::new(config, sink, worker_shared);
                w.filters = worker_filters;
                w.fast_status = worker_fast;
                w.run(rx)
            })
            .expect("spawn machine thread");
        Machine { tx, shared, filters, fast_status }
    }

    /// Ask for status about 25 times a second while standing still, so a short press on the
    /// probe input (a tap on the BitSetter) is seen. Switch it off again afterwards.
    pub fn set_fast_status(&self, on: bool) {
        self.fast_status.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    fn ask(&self, op: Op) -> Result<(), String> {
        let (reply, rx) = mpsc::channel();
        self.tx.send(Cmd { op, reply }).map_err(|_| "machine thread stopped".to_string())?;
        rx.recv_timeout(Duration::from_secs(10)).map_err(|_| "machine thread did not answer".to_string())?
    }

    /// Ask for something that has to wait for the last command. When that is only just finishing
    /// (its answer is still on the way), this waits up to a second for it instead of making the
    /// user press the button again.
    fn ask_soon(&self, op: impl Fn() -> Op) -> Result<(), String> {
        let until = Instant::now() + Duration::from_millis(1200);
        loop {
            match self.ask(op()) {
                Err(e) if (e == BUSY || e == STILL_BUSY) && Instant::now() < until => thread::sleep(Duration::from_millis(40)),
                r => return r,
            }
        }
    }

    /// Live filters applied to job lines as they are sent (shared with the API).
    pub fn filters(&self) -> &Filters {
        &self.filters
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.lock().unwrap().clone()
    }

    pub fn connect(&self, t: Box<dyn Transport>) -> Result<(), String> {
        self.ask(Op::Connect(t))
    }
    pub fn disconnect(&self) -> Result<(), String> {
        self.ask(Op::Disconnect)
    }
    /// Send one MDI line or `$` command.
    pub fn send_line(&self, line: &str) -> Result<(), String> {
        self.ask(Op::Line(line.to_string()))
    }
    /// Run a block of lines (macro, tool output) one at a time, stopping at the first error.
    pub fn send_lines(&self, lines: Vec<String>, label: &str) -> Result<(), String> {
        self.ask(Op::Lines(lines, label.to_string(), false))
    }
    /// The BitSetter measurement: the one block allowed to lower the tool onto the BitSetter.
    pub fn send_bitsetter_lines(&self, lines: Vec<String>, label: &str) -> Result<(), String> {
        self.ask(Op::Lines(lines, label.to_string(), true))
    }
    /// Where the BitSetter is, so nothing else is lowered onto it.
    pub fn set_keepout(&self, k: Option<Keepout>) -> Result<(), String> {
        self.ask(Op::SetKeepout(k))
    }
    pub fn realtime(&self, byte: u8) -> Result<(), String> {
        self.ask(Op::Realtime(byte))
    }
    /// Relative jog in mm. `continuous` jogs to the travel limit; stop it with `jog_stop`.
    /// A held jog must be kept alive with `jog_alive` (see `MachineConfig::jog_deadman`).
    pub fn jog(&self, x: Option<f64>, y: Option<f64>, z: Option<f64>, feed: f64, continuous: bool) -> Result<(), String> {
        self.ask(Op::Jog { x, y, z, feed, continuous, replace: false, seq: None, src: JogSource::Desktop })
    }
    /// A jog stamped with the UI's sequence number. Calls from the desktop window run on a thread
    /// pool and can arrive out of order; a jog numbered at or below the last stop is dropped, so a
    /// quick press-and-release can never become "stop, then jog to the end of travel".
    pub fn jog_seq(&self, x: Option<f64>, y: Option<f64>, z: Option<f64>, feed: f64, continuous: bool, replace: bool, seq: Option<u64>) -> Result<(), String> {
        self.jog_seq_from(JogSource::Desktop, x, y, z, feed, continuous, replace, seq)
    }
    /// `jog_seq` for a given sender. Each sender numbers its own jogs (from its own clock), so a
    /// stop from one never drops a jog from another.
    #[allow(clippy::too_many_arguments)]
    pub fn jog_seq_from(&self, src: JogSource, x: Option<f64>, y: Option<f64>, z: Option<f64>, feed: f64, continuous: bool, replace: bool, seq: Option<u64>) -> Result<(), String> {
        self.ask(Op::Jog { x, y, z, feed, continuous, replace, seq, src })
    }
    /// Set or clear the stock-top floor for Z down jogs.
    pub fn set_jog_floor(&self, floor: Option<JogFloor>) -> Result<(), String> {
        self.ask(Op::SetJogFloor(floor))
    }
    /// The user said yes: allow down jogs past the floor for a minute.
    pub fn jog_floor_ok(&self) -> Result<(), String> {
        self.ask(Op::JogFloorOk)
    }
    /// "The key or button is still held." Keeps a held jog going for another `jog_deadman`.
    pub fn jog_alive(&self, seq: Option<u64>) -> Result<(), String> {
        self.ask(Op::JogAlive { seq })
    }
    /// Cancel the jog in progress and start this one in its place, as one step, so the two can
    /// never arrive out of order. Used to change the speed of a held jog.
    pub fn jog_replace(&self, x: Option<f64>, y: Option<f64>, z: Option<f64>, feed: f64) -> Result<(), String> {
        self.ask(Op::Jog { x, y, z, feed, continuous: true, replace: true, seq: None, src: JogSource::Desktop })
    }
    /// A raw `$J=` line (absolute jogs).
    pub fn jog_line(&self, line: &str) -> Result<(), String> {
        self.ask(Op::JogLine(line.to_string()))
    }
    /// Cancel every jog: the one moving, any not sent yet, and (by sequence) any still on its way.
    pub fn jog_stop(&self) -> Result<(), String> {
        self.ask(Op::JogStop { seq: None, src: JogSource::Desktop })
    }
    pub fn jog_stop_seq(&self, seq: Option<u64>) -> Result<(), String> {
        self.jog_stop_seq_from(JogSource::Desktop, seq)
    }
    /// Stops every jog, whoever sent it; `seq` only drops later-arriving jogs from the same sender.
    pub fn jog_stop_seq_from(&self, src: JogSource, seq: Option<u64>) -> Result<(), String> {
        self.ask(Op::JogStop { seq, src })
    }
    /// Load a job from file text. Fails if any line is too long for GRBL.
    pub fn load_job(&self, name: &str, text: &str, est_ms: Option<u64>) -> Result<(), String> {
        let lines = prepare(text)?;
        if lines.is_empty() {
            return Err("The file has no G-code in it.".into());
        }
        self.ask(Op::LoadJob { name: name.to_string(), lines, est_ms })
    }
    pub fn unload(&self) -> Result<(), String> {
        self.ask(Op::Unload)
    }
    pub fn start(&self, from_line: Option<usize>) -> Result<(), String> {
        self.ask_soon(|| Op::Start { from_line, check: false })
    }
    /// Run the job in GRBL check mode ($C): parsed, nothing moves.
    pub fn check(&self) -> Result<(), String> {
        self.ask_soon(|| Op::Start { from_line: None, check: true })
    }
    pub fn pause(&self) -> Result<(), String> {
        self.ask(Op::Pause { spindle_off: false })
    }
    /// Pause and turn the spindle off once the machine has stopped. Resume starts the spindle,
    /// waits for it to come up to speed, then carries on.
    pub fn pause_spindle_off(&self) -> Result<(), String> {
        self.ask(Op::Pause { spindle_off: true })
    }
    /// A paused job, stopped still: free the controller so the machine can be jogged. GRBL can't
    /// jog during a feed hold, so it is reset out of it (no motion, so no position is lost), the
    /// router goes off, and Resume lifts, goes back over the move the bit was on, starts the
    /// router, plunges and carries on.
    pub fn free_to_jog(&self) -> Result<(), String> {
        self.ask(Op::FreeToJog)
    }
    pub fn resume(&self) -> Result<(), String> {
        self.ask_soon(|| Op::Resume)
    }
    /// The bit in the spindle has just been confirmed (or measured) for the next job start, so a
    /// tool change at the very top of the file, before anything has moved, needs no second pause.
    pub fn set_bit_ready(&self, ready: bool) -> Result<(), String> {
        self.ask(Op::BitReady(ready))
    }
    /// Where the spindle goes by itself when a job stops for a bit change (machine X, Y and
    /// the Z to travel at, mm), or `None` to stay where the cut ended.
    pub fn set_change_park(&self, at: Option<[f64; 3]>) -> Result<(), String> {
        self.ask(Op::ChangePark(at))
    }
    /// Where to keep the last known machine position between sessions.
    pub fn set_position_file(&self, path: PathBuf) -> Result<(), String> {
        crate::files::settle();
        self.ask(Op::PosFile(path))
    }
    /// Forget a position lost to a controller restart (the user is done recovering).
    pub fn recover_dismiss(&self) -> Result<(), String> {
        self.ask(Op::RecoverDismiss)
    }
    /// Turn the travel guard on/off, and whether moves need a homed machine.
    pub fn set_guard(&self, on: bool, require_home: bool) -> Result<(), String> {
        self.set_guard_options(GuardOptions { on, require_home, ..GuardOptions::default() })
    }
    pub fn set_guard_options(&self, o: GuardOptions) -> Result<(), String> {
        self.ask(Op::SetGuard(o))
    }
    pub fn stop(&self) -> Result<(), String> {
        self.ask(Op::Stop)
    }
    /// Stop moving but keep the job. A running job is paused with the router off. At a bit
    /// change, or in a pause freed for jogging, the job stands still already and what moves is
    /// a move of the user's own (a measurement, a macro): that ends and the job keeps waiting.
    /// With no job, whatever moves is stopped.
    pub fn halt(&self) -> Result<(), String> {
        self.ask(Op::Halt)
    }
    /// A Stop button that doesn't ask: ends the job, unless a move of the user's own is running
    /// while the job waits at a bit change (or in a pause freed for jogging). Then only that move
    /// ends, and a second press ends the job.
    pub fn stop_moves_first(&self) -> Result<(), String> {
        self.ask(Op::StopMovesFirst)
    }
    /// Per-line time estimate for the loaded job (drives "time left").
    pub fn set_estimate(&self, est: Arc<gantry_tools::estimate::Estimate>) -> Result<(), String> {
        self.ask(Op::SetEstimate(est))
    }
}

// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Origin {
    Mdi,
    Internal,
    Block,
    Jog,
    Preamble,
    Job(usize), // index into job lines
}

struct InFlight {
    len: usize,
    origin: Origin,
    text: String,
    /// When it was written to the port.
    at: Instant,
    /// Already sent once before and its answer never came (see `lost_ack`).
    retried: bool,
    /// A cycle start was sent to get this line read (see `stall_release`).
    nudged: Option<Instant>,
}

struct JobRun {
    name: String,
    lines: Vec<JobLine>,
    next: usize,
    acked: usize,
    acked_src: usize,
    state: JobState,
    preamble: VecDeque<String>,
    check: bool,
    check_errors: Vec<(usize, u32)>,
    /// Lines a check didn't send because the controller would have saved them.
    check_left_out: usize,
    started: Option<Instant>,
    finished: Option<Instant>,
    est_ms: Option<u64>,
    /// Planner-accurate estimate with the time at each source line.
    est: Option<Arc<gantry_tools::estimate::Estimate>>,
    /// Source line the run started from, and time spent actually running (not paused).
    start_src: usize,
    run_ms: f64,
    run_mark: Instant,
    message: Option<String>,
    error_line: Option<usize>,
    tool: Option<u32>,
    stop_requested: Option<Instant>,
    /// Lines the travel guard changed (capped retracts, shortened probes).
    guard_notes: u32,
    /// The next job line after the travel guard rewrote it, waiting for buffer room.
    gated: Option<String>,
    /// Ignore "Hold" in status reports until then (a resume takes a moment to show up).
    hold_check_after: Instant,
    /// Turn the spindle off as soon as the hold has finished decelerating.
    park_spindle: bool,
    /// The spindle was turned off by a pause and must be started again before resuming.
    spindle_parked: bool,
    /// Spindle restarting: send the cycle start at this time.
    resume_at: Option<Instant>,
    /// The user has said the router is running (it is switched by hand, or the file never
    /// turns it on). Asked again after each bit change.
    router_ok: bool,
    /// Paused because the next line cuts and the router was never turned on.
    router_wait: bool,
    /// Paused, then freed for jogging: GRBL was reset out of its feed hold (it can't jog in
    /// Hold), the router is off, and `preamble` + `next` restart the cut where the bit stopped.
    free: bool,
    /// Waiting at a bit change, and RouterCraft reset the controller to stop a move of the user's own.
    was_reset: bool,
    /// The file's own motion mode (G1, say) at the point it was interrupted by moves RouterCraft
    /// made itself: the trip to the front for a bit change, a measurement, the restart moves.
    /// Those leave the controller in G0 or G1 whatever the file was in, so the next job line
    /// that names only axes gets this word put in front of it. Cleared by the first job line
    /// sent with a motion word.
    restate_motion: Option<&'static str>,
    /// Check mode: the controller has said it is in it. No line goes out before that, or a
    /// refused `$C` would turn the check into the real thing.
    check_on: bool,
    /// How high above the work zero a lift goes on a machine that can't home, mm.
    clear: f64,
    /// The work offset (1 = G54) this run started in. A file that names its own changes it.
    wcs: usize,
    /// Where the file left the bit when it asked for a bit change, work mm.
    left_at: Option<[f64; 3]>,
}

impl JobRun {
    /// The job stands still and the machine is the user's: at a bit change, or paused and freed
    /// for jogging. What moves then is a move of the user's own.
    fn waiting(&self) -> bool {
        self.state == JobState::ToolChange || self.free
    }
}

struct Status {
    state: String,
    sub_state: Option<u32>,
    mpos: [f64; 3],
    wco: [f64; 3],
    feed: f64,
    spindle: f64,
    ov: [u32; 3],
    pins: String,
    buffer: Option<[u32; 2]>,
    at: Instant,
}

struct Worker {
    cfg: MachineConfig,
    sink: Sink,
    shared: Arc<Mutex<Snapshot>>,
    link: Option<Box<dyn Transport>>,
    port_name: Option<String>,
    connecting: Option<Instant>,
    reset_sent_on_connect: bool,
    /// Bytes received since the port opened, to say why a connect failed.
    rx_connect: usize,
    connected: bool,
    firmware: Option<String>,
    partial: Vec<u8>,
    inflight: VecDeque<InFlight>,
    inflight_bytes: usize,
    queue: VecDeque<(String, Origin)>,
    /// `$$`/`$#`/`$G` queries to send once the machine is idle (GRBL refuses some while moving).
    refresh: Vec<&'static str>,
    /// The work offset (1 = G54 ... 6 = G59) the user is working in: what the controller was in
    /// when it connected, then what was picked in the app or typed. A reset and the end of a
    /// program (M2, M30) put the controller back in G54 by itself; see `wcs_owed`.
    wcs_pick: Option<usize>,
    block: Option<(VecDeque<String>, String)>,
    /// The running block is the BitSetter measurement (see `Guard::keepout`).
    block_over_bitsetter: bool,
    /// The last spindle command sent was M3/M4 (off after M5, the end of a program, a reset).
    spindle_cmd: bool,
    /// When an M5 (or end of program) was last sent: a USB drop just after it is the router's
    /// switch-off noise, not the file.
    spindle_off_at: Option<Instant>,
    job: Option<JobRun>,
    status: Status,
    last_ack_at: Instant,
    /// When the last jog line was acknowledged (G-code is refused by GRBL while jogging).
    last_jog_ack: Instant,
    last_poll: Instant,
    quiet_until: Instant,
    settings: BTreeMap<String, String>,
    offsets: BTreeMap<String, serde_json::Value>,
    in_offsets_dump: bool,
    last_job_event: Instant,
    inches: bool,
    guard: Guard,
    guard_on: bool,
    require_home: bool,
    /// User-measured travel per axis (mm); see `GuardOptions`.
    real_travel: [Option<f64>; 3],
    zero_by_hand: bool,
    probe_pauses: bool,
    /// The controller was built to call the home switch 0 on every axis (the Z in `$I`'s OPT
    /// list), so axes that home at their low end count up from there.
    origin_at_home: bool,
    /// Axes whose work zero stopped being right: the controller restarted and this machine
    /// can't home to get its position back. Cleared by setting that axis' zero again.
    zero_stale: [bool; 3],
    /// Times the controller lost its position since RouterCraft started.
    restarts: u64,
    /// When a feed hold was last sent (None once it was let go or reset).
    hold_sent_at: Option<Instant>,
    /// Resume was pressed before the machine had come to rest: the cycle start still to send.
    release_owed: Option<Instant>,
    /// When the last line that can move the machine was answered.
    last_move_ack: Instant,
    /// `$$` has been answered since connecting.
    settings_read: bool,
    /// Most free planner blocks the controller ever reported: what "nothing queued" looks like.
    plan_free_max: u32,
    /// Machine position from the last report since connecting.
    last_mpos: Option<[f64; 3]>,
    /// The controller came up at 0,0,0; its work offset is still to come.
    woke_at_zero: bool,
    homed: bool,
    /// Where the last known position is kept between sessions (see `position_memory`).
    pos_file: Option<PathBuf>,
    bit_ready: bool,
    change_park: Option<[f64; 3]>,
    saved: Option<SavedPos>,
    restore_check: bool,
    reset_check: bool,
    woke: bool,
    /// The last spot seen while homed and not in alarm, kept to describe a lost position.
    last_homed: Option<Recover>,
    /// Position was lost to a controller restart; cleared when the user dismisses it.
    recover: Option<Recover>,
    /// A jog cancel was sent and the machine hasn't reported coming to rest yet. GRBL throws
    /// away any jog it receives while it is still stopping, so the next jog waits for this.
    jog_cancel_at: Option<Instant>,
    /// "Stop everything" with no job running: a feed hold is out, reset once it has stopped.
    halt_at: Option<Instant>,
    /// The reset that ended such a stop went out; the controller's greeting follows.
    halt_reset: Option<Instant>,
    /// Where stacked step jogs will end (machine mm).
    jog_target: Option<[f64; 3]>,
    /// The held jog in progress: its sequence number and when the UI last said it's still held.
    jog_hold: Option<(u64, Instant, Instant)>,
    /// Highest sequence number a jog stop has covered, per sender (`JogSource`). Jogs from that
    /// sender numbered at or below it are dropped. Kept apart because the desktop window and the
    /// phone each count from their own clock: one shared number let a phone's stop (counted from
    /// a later page load) drop every desktop held jog after it.
    jog_stop_seq: [u64; 2],
    /// Answers given up on this session (`lost_ack`).
    lost_acks: u64,
    /// A line being sent again because its first answer never came.
    retry_line: Option<String>,
    /// A jog cancel is waiting for the line in flight to be answered (`send_jog_cancel`).
    cancel_owed: bool,
    /// When 0x85 was last written.
    cancel_rt_at: Instant,
    /// The probe input was active in the last status report (for the BitSetter-press pause).
    probe_pin_was: bool,
    /// A jog stop is being enforced: until the machine is at rest with no jog in flight, any
    /// status report that says Jog gets another cancel. Covers a `$J` that GRBL hadn't parsed
    /// yet when the first cancel arrived (GRBL ignores 0x85 unless it is already jogging).
    jog_enforce: Option<Instant>,
    /// The latest status report said Jog when the last cancel went out, so GRBL certainly
    /// acted on it. See `send_jog_cancel`.
    cancel_sure: bool,
    /// Most free bytes GRBL has reported for its receive buffer (`Bf:`), i.e. its size.
    rx_free_max: u32,
    /// Times the controller was found in a hidden hold and released (`stall_release`).
    stalls: u64,
    /// Step jogs accepted since the machine was last at rest (GRBL's planner hides how many are
    /// still to run once they're acknowledged), and when the last one was accepted.
    steps_ahead: usize,
    last_step_at: Instant,
    /// Since when status reports have said Idle without a break (None: not Idle).
    idle_since: Option<Instant>,
    /// Reports since `$H` went out that say something else than Home (see `on_status`).
    home_denied: u32,
    /// A limit stopped the machine: the controller hears nothing until it is reset.
    locked: bool,
    /// The `$X` or `$H` that the user asked for then, to go out once it is back, and when.
    after_reset: Option<(Instant, String)>,
    /// The last alarm was a soft limit, which stops in good order and keeps the position.
    soft_limited: bool,
    jog_floor: Option<JogFloor>,
    floor_ok_until: Option<Instant>,
    fast_status: Arc<std::sync::atomic::AtomicBool>,
    filters: Filters,
}

/// Step jogs allowed to wait in line or in GRBL's planner. More taps than this are refused, so a
/// burst of key presses can't keep the machine moving long after the keys are let go.
const MAX_STACKED_JOGS: usize = 4;
/// A jog line with no `ok` this long after it was sent, while the machine has been Idle for
/// `LOST_ACK_IDLE` (since before it was sent), lost its answer. See `lost_jog_ack`.
/// G4 dwell: GRBL answers only after the wait, and reports Idle meanwhile.
fn is_dwell(line: &str) -> bool {
    let u = line.to_ascii_uppercase();
    let b = u.as_bytes();
    (0..b.len()).any(|i| b[i] == b'G' && b.get(i + 1) == Some(&b'4') && !b.get(i + 2).is_some_and(|c| c.is_ascii_digit() || *c == b'.'))
}
/// Can this line move the machine? (Everything but `$` queries and settings.)
fn can_move(line: &str) -> bool {
    !line.starts_with('$') || line.starts_with("$J=") || line.starts_with("$H")
}

/// The work offset (1 = G54 ... 6 = G59) a line selects, if it does.
fn picks_wcs(line: &str) -> Option<usize> {
    if line.starts_with('$') {
        return None;
    }
    crate::job::words(line).iter().rev().filter(|(c, _)| *c == 'G').find_map(|(_, t)| match t.parse::<f64>() {
        Ok(v) if v.fract() == 0.0 && (54.0..=59.0).contains(&v) => Some(v as usize - 53),
        _ => None,
    })
}

/// A line without its axis words and G53: what is left are the modes and M codes on it.
fn strip_axes(line: &str) -> String {
    crate::job::words(line).iter().filter(|(c, t)| !matches!(c, 'X' | 'Y' | 'Z') && !(*c == 'G' && t.parse() == Ok(53.0))).map(|(c, t)| format!("{c}{t}")).collect()
}
const LOST_ACK_AFTER: Duration = Duration::from_millis(1500);
/// A cancelled jog still reported as moving after this long gets another cancel. Far longer
/// than any jog takes to slow down.
const CANCEL_OVERDUE: Duration = Duration::from_millis(600);
const LOST_ACK_IDLE: Duration = Duration::from_millis(1000);
const HOLD_MSG: &str = "The machine is on hold (the pause button on the machine, or a feed hold). Press Resume to release it.";

/// What the travel guard says about the next line to send.
enum Gate {
    Send(String),
    /// Nothing to send (e.g. a Z lift that's already at the top).
    Skip(String),
    Block(String),
    /// Wait until the machine is idle so the position can be read back.
    Wait,
}

/// `Op::Start` while a command is still on its way (see `Machine::start`).
const BUSY: &str = "Wait for the current command to finish.";
/// `Op::Resume` while the user's own move is still running (see `Machine::resume`).
const STILL_BUSY: &str = "The machine is still busy with the last command. Wait until it stands still, then press Resume.";
const STOPPING: &str = "The machine is still stopping. Try again in a moment.";
/// Longest thing GRBL ever says on one line is well under this. More without a line end is noise.
const MAX_PARTIAL: usize = 4096;
/// Why a line was not sent, as a sentence. The travel guard's reasons go after "would go"
/// ("past the left end of X"), unless they are whole sentences themselves.
fn refusal(line: &str, reason: &str) -> String {
    let reason = reason.trim_end_matches('.');
    if reason.starts_with(char::is_uppercase) {
        format!("{line}. {reason}.")
    } else {
        format!("{line} would go {reason}.")
    }
}

const HOME_FIRST: &str = "Home the machine first (the Home button). Until it homes, RouterCraft doesn't know where it is, so it can't keep moves inside travel. Jogging still works.";

impl Worker {
    fn new(cfg: MachineConfig, sink: Sink, shared: Arc<Mutex<Snapshot>>) -> Self {
        let now = Instant::now();
        Self {
            cfg,
            sink,
            shared,
            link: None,
            port_name: None,
            connecting: None,
            reset_sent_on_connect: false,
            rx_connect: 0,
            connected: false,
            firmware: None,
            partial: Vec::new(),
            inflight: VecDeque::new(),
            inflight_bytes: 0,
            queue: VecDeque::new(),
            refresh: Vec::new(),
            wcs_pick: None,
            block: None,
            block_over_bitsetter: false,
            spindle_cmd: false,
            spindle_off_at: None,
            job: None,
            status: Status {
                state: "Disconnected".into(),
                sub_state: None,
                mpos: [0.0; 3],
                wco: [0.0; 3],
                feed: 0.0,
                spindle: 0.0,
                ov: [100, 100, 100],
                pins: String::new(),
                buffer: None,
                at: now,
            },
            last_ack_at: now,
            last_jog_ack: now,
            last_poll: now,
            quiet_until: now,
            settings: BTreeMap::new(),
            offsets: BTreeMap::new(),
            in_offsets_dump: false,
            last_job_event: now,
            inches: false,
            guard: Guard::default(),
            guard_on: true,
            require_home: true,
            real_travel: [None; 3],
            zero_by_hand: false,
            probe_pauses: true,
            origin_at_home: false,
            zero_stale: [false; 3],
            restarts: 0,
            hold_sent_at: None,
            release_owed: None,
            last_move_ack: now,
            settings_read: false,
            plan_free_max: 0,
            last_mpos: None,
            woke_at_zero: false,
            homed: false,
            pos_file: None,
            bit_ready: false,
            change_park: None,
            saved: None,
            restore_check: false,
            reset_check: false,
            woke: false,
            last_homed: None,
            recover: None,
            jog_cancel_at: None,
            halt_at: None,
            halt_reset: None,
            jog_target: None,
            jog_hold: None,
            jog_stop_seq: [0; 2],
            lost_acks: 0,
            retry_line: None,
            cancel_owed: false,
            cancel_rt_at: now,
            probe_pin_was: false,
            jog_enforce: None,
            cancel_sure: false,
            rx_free_max: 0,
            stalls: 0,
            steps_ahead: 0,
            last_step_at: now,
            idle_since: None,
            home_denied: 0,
            locked: false,
            after_reset: None,
            soft_limited: false,
            jog_floor: None,
            floor_ok_until: None,
            fast_status: Default::default(),
            filters: Default::default(),
        }
    }

    fn emit(&self, e: Event) {
        (self.sink)(e);
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        let mut buf = [0u8; 1024];
        loop {
            // 1. Commands from the UI. Wait briefly when not connected so we don't spin.
            let wait = if self.link.is_some() { Duration::from_millis(0) } else { Duration::from_millis(50) };
            match rx.recv_timeout(wait) {
                Ok(cmd) => {
                    let r = self.handle(cmd.op);
                    let _ = cmd.reply.send(r);
                    while let Ok(cmd) = rx.try_recv() {
                        let r = self.handle(cmd.op);
                        let _ = cmd.reply.send(r);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.drop_link(None);
                    return;
                }
            }
            if self.link.is_none() {
                continue;
            }

            // 2. Read whatever the controller sent.
            let n = match self.link.as_mut().unwrap().read(&mut buf, Duration::from_millis(5)) {
                Ok(n) => n,
                Err(e) => {
                    self.drop_link(Some(format!("{LOST_USB}: {e}")));
                    continue;
                }
            };
            self.take_in(&buf[..n]);

            // 3. Connection handshake timeouts.
            if let Some(t0) = self.connecting {
                let el = t0.elapsed();
                if el > Duration::from_millis(700) && !self.woke && self.rx_connect == 0 {
                    // Silent with DTR low: this board wants DTR before it talks.
                    self.woke = true;
                    if let Some(l) = self.link.as_mut() {
                        l.wake();
                    }
                }
                if el > Duration::from_millis(1500) && !self.reset_sent_on_connect {
                    // No hello yet: some boards don't reset when the port opens. Ask for one.
                    self.reset_sent_on_connect = true;
                    self.write_rt(rt::SOFT_RESET);
                }
                if el > self.cfg.connect_timeout {
                    let port = self.port_name.clone().unwrap_or_default();
                    let why = if self.rx_connect == 0 {
                        format!("{port} opened, but nothing answered. It is probably not your machine's port, or the machine is switched off. Pick another port, or power the machine on and try again.")
                    } else {
                        format!("{port} sent {} bytes that aren't GRBL. Either the baud rate is wrong (nearly every GRBL board uses 115200) or this is some other device.", self.rx_connect)
                    };
                    self.drop_link(Some(why));
                    continue;
                }
            }

            // 4. Status polling.
            let running = self.job.as_ref().map(|j| j.state.active()).unwrap_or(false);
            let every = if self.jog_cancel_at.is_some() || self.stopping() || self.release_owed.is_some() {
                // Find out quickly when a cancelled jog (or a stop) has come to rest.
                Duration::from_millis(40).min(self.cfg.poll_idle)
            } else if self.fast_status.load(std::sync::atomic::Ordering::Relaxed) {
                Duration::from_millis(40).min(self.cfg.poll_idle)
            } else if running {
                self.cfg.poll_running
            } else {
                self.cfg.poll_idle
            };
            if self.last_poll.elapsed() >= every {
                self.last_poll = Instant::now();
                self.write_rt(rt::STATUS);
            }

            // 5. Job bookkeeping and sending.
            if let Some(t) = self.halt_at {
                if self.stop_done(t) {
                    self.halt_at = None;
                    self.inflight.clear();
                    self.inflight_bytes = 0;
                    self.write_rt(rt::SOFT_RESET);
                    self.halt_reset = Some(Instant::now());
                    self.quiet_until = Instant::now() + Duration::from_millis(300);
                    self.emit(console("info", "Stopped (feed hold, then reset). Position is kept."));
                }
            }
            self.jog_watch();
            self.release_watch();
            self.job_tick();
            self.pump();
            if self.job.as_ref().map(|j| j.state == JobState::Running).unwrap_or(false)
                && self.last_job_event.elapsed() > Duration::from_millis(150)
            {
                self.emit_job();
            }
        }
    }

    /// Bytes from the controller: every whole line in them is handled.
    fn take_in(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.connecting.is_some() {
            self.rx_connect += bytes.len();
        }
        self.partial.extend_from_slice(bytes);
        while let Some(pos) = self.partial.iter().position(|&b| b == b'\n') {
            let raw: Vec<u8> = self.partial.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&raw).trim().to_string();
            if !line.is_empty() {
                self.on_line(&line);
            }
            if self.link.is_none() {
                self.partial.clear(); // it was refused, and the rest is from the same controller
            }
        }
        if self.partial.len() > MAX_PARTIAL {
            self.partial.clear();
        }
    }

    /// A stop is under way: the feed hold is out and the reset that clears what GRBL still has
    /// queued follows when the machine has come to rest. Nothing else may be sent in between:
    /// the reset would throw it away, and the lines after it would run without it.
    fn stopping(&self) -> bool {
        self.halt_at.is_some() || self.job.as_ref().is_some_and(|j| j.stop_requested.is_some())
    }

    /// Has the machine come to rest since the feed hold at `t`? Only a report asked for after
    /// that counts: the one before it can say Idle about a machine that has started moving since.
    fn at_rest_since(&self, t: Instant) -> bool {
        let still = match self.status.state.as_str() {
            "Hold" => self.status.sub_state == Some(0),
            "Idle" | "Alarm" | "Check" => true,
            _ => false,
        };
        still && self.status.at > t + Duration::from_millis(30)
    }

    /// Time for the reset that ends a stop: the machine is at rest, or there is no use waiting
    /// any longer. A heavy machine with gentle acceleration can take seconds to slow down, and a
    /// reset before it has is ALARM 3 and a lost position, so a controller that keeps saying it
    /// is still slowing down (Hold:1) gets that time.
    fn stop_done(&self, t: Instant) -> bool {
        let slowing = self.status.state == "Hold" && self.status.sub_state == Some(1) && self.status.at.elapsed() < Duration::from_millis(500);
        self.at_rest_since(t) || t.elapsed() > Duration::from_millis(if slowing { 8000 } else { 1500 })
    }

    /// Let go of a hold. The controller only takes a cycle start once the machine has come to
    /// rest, so one pressed before that is kept until then (see `release_watch`).
    fn release_hold(&mut self) {
        let slowing = match self.hold_sent_at {
            Some(t) => !self.at_rest_since(t),
            None => self.status.state == "Hold" && self.status.sub_state == Some(1),
        };
        if slowing {
            self.release_owed = Some(Instant::now());
        } else {
            self.write_rt(rt::CYCLE_START);
        }
    }

    /// Send the cycle start that was pressed too early, once the machine is at rest.
    fn release_watch(&mut self) {
        let Some(owed) = self.release_owed else { return };
        let since = self.hold_sent_at.unwrap_or(owed);
        if self.at_rest_since(since) || owed.elapsed() > Duration::from_secs(10) {
            self.write_rt(rt::CYCLE_START);
            if let Some(j) = &mut self.job {
                j.hold_check_after = Instant::now() + Duration::from_millis(400);
            }
        }
    }

    /// Something that can move the machine has been sent and isn't answered yet.
    fn moves_in_flight(&self) -> bool {
        self.inflight.iter().any(|f| can_move(&f.text))
    }

    /// The machine may be moving although the last report says Idle: that report is older than
    /// the last move that was sent.
    fn may_be_moving(&self) -> bool {
        self.moves_in_flight() || self.status.at <= self.last_move_ack + Duration::from_millis(30)
    }

    /// The controller says Idle, and means it. A report can slip in between the "ok" for a line
    /// and the start of its move: Idle, with a block waiting in the planner.
    fn at_idle(&self) -> bool {
        let waiting = self.status.buffer.is_some_and(|b| b[0] < self.plan_free_max) && self.idle_since.is_some_and(|t| t.elapsed() < Duration::from_millis(500));
        self.status.state == "Idle" && !waiting
    }

    /// Before the port closes: GRBL carries on with everything in its buffer when the cable or
    /// the program goes away, with nobody left to stop it. So bring it to rest first.
    fn stop_before_close(&mut self) {
        let job_on = self.job.as_ref().is_some_and(|j| j.state.active());
        let moving = !matches!(self.status.state.as_str(), "Idle" | "Alarm" | "Check" | "Sleep" | "Disconnected");
        if !self.connected || !(job_on || moving || !self.inflight.is_empty() || self.stopping()) {
            return;
        }
        self.queue.clear();
        let t = Instant::now();
        // Homing can't be held; a reset ends it.
        if self.status.state != "Home" {
            let mut buf = [0u8; 1024];
            let mut asked = t - Duration::from_secs(1);
            let mut cancelled = asked;
            if self.status.state != "Jog" {
                self.write_rt(rt::FEED_HOLD);
            }
            while self.link.is_some() && !self.stop_done(t) {
                // A jog takes a cancel, not a hold; one still in the buffer starts after it.
                if self.status.state == "Jog" && cancelled.elapsed() > Duration::from_millis(150) {
                    cancelled = Instant::now();
                    self.write_rt(rt::JOG_CANCEL);
                }
                if asked.elapsed() > Duration::from_millis(50) {
                    asked = Instant::now();
                    self.write_rt(rt::STATUS);
                }
                let Some(l) = self.link.as_mut() else { break };
                match l.read(&mut buf, Duration::from_millis(5)) {
                    Ok(n) => self.take_in(&buf[..n]),
                    Err(_) => break,
                }
            }
        }
        self.write_rt(rt::SOFT_RESET);
        // Give the reset time to leave before the port goes away.
        thread::sleep(Duration::from_millis(60));
        self.emit(console("info", "Disconnecting: the machine was stopped first (feed hold, then reset)."));
    }

    // ----- commands ---------------------------------------------------------------------------

    fn handle(&mut self, op: Op) -> Result<(), String> {
        match op {
            Op::Connect(t) => {
                if self.link.is_some() {
                    self.stop_before_close();
                    self.drop_link(None);
                }
                let name = t.name();
                self.link = Some(t);
                self.port_name = Some(name.clone());
                self.connecting = Some(Instant::now());
                self.reset_sent_on_connect = false;
                self.woke = false;
                self.restore_check = true;
                self.reset_check = false;
                self.rx_connect = 0;
                self.rx_free_max = 0;
                self.connected = false;
                self.homed = false;
                (self.locked, self.after_reset, self.soft_limited) = (false, None, false);
                self.spindle_cmd = false;
                self.guard.reset();
                self.guard.set_table(None);
                self.wcs_pick = None;
                self.partial.clear();
                // Another machine may be on this port than last time: forget the old one's.
                self.settings.clear();
                self.settings_read = false;
                self.offsets.clear();
                self.in_offsets_dump = false;
                self.inches = false;
                self.origin_at_home = false;
                self.zero_stale = [false; 3];
                self.last_mpos = None;
                self.woke_at_zero = false;
                self.plan_free_max = 0;
                self.hold_sent_at = None;
                self.release_owed = None;
                self.halt_at = None;
                self.clear_flight();
                self.emit(Event::Connection { state: "connecting", port: Some(name), firmware: None, error: None });
                self.sync_shared();
                Ok(())
            }
            Op::Disconnect => {
                self.stop_before_close();
                self.drop_link(None);
                Ok(())
            }
            Op::Realtime(b) => {
                self.need_link()?;
                if b == rt::SOFT_RESET {
                    if let Some(j) = &mut self.job {
                        if j.state.active() {
                            j.state = JobState::Stopped;
                            j.message = Some("Stopped by reset.".into());
                            j.finished = Some(Instant::now());
                        }
                    }
                }
                if b == rt::JOG_CANCEL {
                    self.cancel_jogs();
                    return Ok(());
                }
                self.write_rt(b);
                if b == rt::SOFT_RESET {
                    // What was sent before it is gone, and so is anything sent before the
                    // controller is back.
                    self.halt_at = None;
                    self.after_reset = None;
                    self.queue.clear();
                    self.block_ended(false);
                    self.quiet_until = Instant::now() + Duration::from_millis(300);
                    self.sync_shared();
                }
                Ok(())
            }
            Op::Line(line) => {
                // GRBL's instant commands, typed on their own.
                match line.trim() {
                    "?" => return self.handle(Op::Realtime(rt::STATUS)),
                    "!" => return self.handle(Op::Pause { spindle_off: false }),
                    "~" => return self.handle(Op::Resume),
                    _ => {}
                }
                let Some(clean) = crate::job::clean_line(&line) else { return Ok(()) };
                if self.locked && (clean == "$X" || clean.starts_with("$H")) {
                    self.handle(Op::Realtime(rt::SOFT_RESET))?;
                    self.after_reset = Some((Instant::now(), clean));
                    return Ok(());
                }
                self.need_ready("send commands")?;
                if clean.len() > crate::job::MAX_LINE {
                    return Err(format!("Line is longer than GRBL's {} character limit.", crate::job::MAX_LINE));
                }
                if clean.starts_with("$J=") {
                    self.need_jog()?;
                    self.check_raw_jog(&clean)?;
                    self.queue.push_back((clean, Origin::Jog));
                    return Ok(());
                }
                if self.guard_active() && self.require_home && !self.homed && Guard::moves(&clean) && !clean.starts_with("$H") {
                    return Err(HOME_FIRST.into());
                }
                // Keep `$` commands as typed apart from case of the letter after $ (e.g. $J=).
                self.queue.extend(split_offset(clean).into_iter().map(|l| (l, Origin::Mdi)));
                Ok(())
            }
            Op::RecoverDismiss => {
                self.recovered();
                Ok(())
            }
            Op::SetKeepout(k) => {
                self.guard.keepout = k;
                Ok(())
            }
            Op::Lines(lines, label, over_bitsetter) => {
                self.need_ready("run a macro")?;
                if self.block.is_some() {
                    return Err("Another macro is still running.".into());
                }
                let mut q = VecDeque::new();
                for l in &lines {
                    if let Some(c) = crate::job::clean_line(l) {
                        if c.len() > crate::job::MAX_LINE {
                            return Err(format!("Line too long for GRBL: {c}"));
                        }
                        q.extend(split_offset(c));
                    }
                }
                if q.is_empty() {
                    return Ok(());
                }
                if self.guard_active() && self.require_home && !self.homed && q.iter().any(|l| Guard::moves(l) && !l.starts_with("$H")) {
                    return Err(HOME_FIRST.into());
                }
                self.emit(console("info", format!("Running {label} ({})", counted(q.len(), "line"))));
                self.block = Some((q, label));
                self.block_over_bitsetter = over_bitsetter;
                self.sync_shared();
                Ok(())
            }
            Op::Jog { x, y, z, feed, continuous, replace, seq, src } => {
                if let Some(s) = seq {
                    if s <= self.jog_stop_seq[src as usize] {
                        // Its release already arrived: this press is over. Never start it.
                        self.emit(console("info", "Jog dropped: the key or button was already let go."));
                        return Ok(());
                    }
                }
                self.need_jog()?;
                let jog_busy = self.status.state == "Jog" || self.inflight.iter().any(|f| f.origin == Origin::Jog);
                if continuous || replace {
                    // A held jog takes over from any other jog: drop jogs not sent yet, stop the
                    // one that is moving, and let the new one go once the machine has stopped.
                    self.queue.retain(|q| q.1 != Origin::Jog);
                    if replace || jog_busy {
                        self.send_jog_cancel();
                    }
                } else {
                    if self.steps_ahead >= MAX_STACKED_JOGS || self.jog_hold.is_some() {
                        return Err("Jog steps are coming faster than the machine can move. Let it catch up.".into());
                    }
                    self.steps_ahead += 1;
                    self.last_step_at = Instant::now();
                }
                let floor = self.floor_for_jog(x, y, z)?;
                let line = self.jog_command_floor(x, y, z, feed, continuous, floor)?;
                self.queue.push_back((line, Origin::Jog));
                self.jog_enforce = None;
                if continuous || replace {
                    self.jog_hold = Some((seq.unwrap_or(0), Instant::now(), Instant::now()));
                }
                Ok(())
            }
            Op::SetJogFloor(f) => {
                self.jog_floor = f;
                Ok(())
            }
            Op::JogFloorOk => {
                self.floor_ok_until = Some(Instant::now() + FLOOR_OK_FOR);
                Ok(())
            }
            Op::JogStop { seq, src } => {
                self.need_link()?;
                if let Some(s) = seq {
                    let last = &mut self.jog_stop_seq[src as usize];
                    *last = (*last).max(s);
                }
                self.cancel_jogs();
                Ok(())
            }
            Op::FreeToJog => {
                self.need_link()?;
                let still = self.status.state == "Hold" && self.status.sub_state == Some(0);
                let (mpos, wco, safe_z) = (self.status.mpos, self.status.wco, self.cfg.safe_z_machine);
                let j = self.job.as_mut().ok_or("No job loaded.")?;
                if j.free {
                    return Ok(());
                }
                if !matches!(j.state, JobState::Paused | JobState::Hold) || j.check {
                    return Err("Pause the job first.".into());
                }
                if j.resume_at.is_some() {
                    return Err("The router is starting up to carry on. Pause again first.".into());
                }
                if !still {
                    return Err("The machine is still stopping. Try again in a moment.".into());
                }
                let wpos = [mpos[0] - wco[0], mpos[1] - wco[1], mpos[2] - wco[2]];
                // Only lines GRBL accepted can have run; the bit is on one of them.
                let idx = stop_line(&j.lines, j.acked.min(j.lines.len()), wpos);
                let restart = resume_preamble(&j.lines, idx, safe_z, j.wcs).map_err(|e| format!("This job can't be freed for jogging: {e}. Resume or Stop."))?;
                j.preamble = VecDeque::from(restart);
                j.next = idx;
                j.acked = idx;
                j.acked_src = j.lines.get(idx.saturating_sub(1)).map(|l| l.src).unwrap_or(0);
                j.gated = None;
                j.free = true;
                j.state = JobState::Paused;
                j.park_spindle = false;
                j.spindle_parked = false;
                let src = j.lines.get(idx).map(|l| l.src).unwrap_or(0);
                j.message = Some(format!(
                    "Paused, router off, free to jog. Resume lifts Z, goes back over line {src}, starts the router and carries on."
                ));
                self.block = None;
                self.queue.clear();
                self.inflight.clear();
                self.inflight_bytes = 0;
                self.write_rt(rt::SOFT_RESET);
                self.quiet_until = Instant::now() + Duration::from_millis(300);
                self.emit(console("info", format!("Job paused and freed for jogging (reset out of the feed hold). It will restart from line {src}.")));
                self.emit_job();
                Ok(())
            }
            Op::JogAlive { seq } => {
                if let Some((h, t, _)) = self.jog_hold.as_mut() {
                    if seq.map(|s| s == *h).unwrap_or(true) {
                        *t = Instant::now();
                    }
                }
                Ok(())
            }
            Op::JogLine(line) => {
                self.need_jog()?;
                let Some(clean) = crate::job::clean_line(&line) else { return Ok(()) };
                if !clean.starts_with("$J=") {
                    return Err("Not a jog command.".into());
                }
                self.check_raw_jog(&clean)?;
                self.queue.push_back((clean, Origin::Jog));
                Ok(())
            }
            Op::LoadJob { name, lines, est_ms } => {
                if self.job.as_ref().map(|j| j.state.active()).unwrap_or(false) {
                    return Err("Stop the running job before loading another file.".into());
                }
                self.leave_job();
                let clear = clear_height(&lines);
                self.job = Some(JobRun {
                    name,
                    lines,
                    next: 0,
                    acked: 0,
                    acked_src: 0,
                    state: JobState::Loaded,
                    preamble: VecDeque::new(),
                    check: false,
                    check_errors: vec![],
                    check_left_out: 0,
                    started: None,
                    finished: None,
                    est_ms,
                    est: None,
                    start_src: 0,
                    run_ms: 0.0,
                    run_mark: Instant::now(),
                    message: None,
                    error_line: None,
                    tool: None,
                    stop_requested: None,
                    guard_notes: 0,
                    gated: None,
                    hold_check_after: Instant::now(),
                    park_spindle: false,
                    spindle_parked: false,
                    resume_at: None,
                    router_ok: false,
                    router_wait: false,
                    free: false,
                    was_reset: false,
                    restate_motion: None,
                    check_on: false,
                    clear,
                    wcs: 1,
                    left_at: None,
                });
                self.emit_job();
                Ok(())
            }
            Op::Unload => {
                if self.job.as_ref().map(|j| j.state.active()).unwrap_or(false) {
                    return Err("Stop the job first.".into());
                }
                self.leave_job();
                self.job = None;
                self.emit_job();
                Ok(())
            }
            Op::Start { from_line, check } => self.start_job(from_line, check),
            Op::Pause { spindle_off } => {
                // At a bit change, or paused and freed to jog, the job itself stands still and
                // what moves is a move of the user's own.
                let job_on = self.job.as_ref().is_some_and(|j| j.state.active() && !j.waiting());
                if !job_on {
                    // No job: pause whatever manual move is running (Move here, Go to, a macro).
                    // A feed hold decelerates without losing position; Resume (`~`) carries on,
                    // Stop resets out of the hold. A jog can't be held, so it is cancelled.
                    self.need_link()?;
                    let jog = self.inflight.iter().any(|f| f.origin == Origin::Jog) || self.last_jog_ack >= self.status.at;
                    return match self.status.state.as_str() {
                        s if s == "Run" || (s == "Idle" && !jog && self.may_be_moving()) => {
                            self.write_rt(rt::FEED_HOLD);
                            self.emit(console("info", "Paused the move (feed hold). Resume carries on, Stop cancels it."));
                            Ok(())
                        }
                        s if s == "Jog" || (s == "Idle" && jog) => {
                            self.cancel_jogs();
                            Ok(())
                        }
                        "Hold" => Ok(()),
                        _ if self.job.is_none() => Err("Nothing is moving.".into()),
                        _ => Err("The job isn't running.".into()),
                    };
                }
                let j = self.job.as_mut().ok_or("No job loaded.")?;
                let held = matches!(j.state, JobState::Paused | JobState::Hold);
                if j.state != JobState::Running && !(spindle_off && (held || j.state == JobState::ErrorPaused)) {
                    return Err("The job isn't running.".into());
                }
                if j.router_wait {
                    // It stands still above the stock with the router off, waiting for the user
                    // to switch it on by hand. Resume must go on meaning "it is on now".
                    return Ok(());
                }
                if j.state == JobState::ErrorPaused {
                    // A line was refused. The message about it stays, and so does what Resume
                    // does with that line; only the router goes off.
                    if !j.spindle_parked && !j.park_spindle {
                        j.park_spindle = true;
                        j.message = Some(format!("{} The router is off; Resume starts it again.", j.message.as_deref().unwrap_or("Paused.")));
                        // The router can only be stopped this way while GRBL is in a hold.
                        self.write_rt(rt::FEED_HOLD);
                        self.emit_job();
                    }
                    return Ok(());
                }
                j.state = JobState::Paused;
                // A resume that was still waiting for the spindle is called off.
                let was_restarting = j.resume_at.take().is_some();
                if spindle_off {
                    if !j.spindle_parked || was_restarting {
                        j.park_spindle = true;
                        j.spindle_parked = false;
                    }
                    j.message = Some("Paused, router off. Press Resume to start the router and carry on. Jogging first is fine: Resume brings the bit back.".into());
                } else {
                    if was_restarting {
                        // The spindle is already running again.
                        j.spindle_parked = false;
                    }
                    j.message = Some("Paused (feed hold). Press Resume to continue. To move the machine first, just jog: the router goes off and Resume brings the bit back.".into());
                }
                if !held || was_restarting {
                    self.write_rt(rt::FEED_HOLD);
                }
                self.emit_job();
                Ok(())
            }
            Op::Resume => {
                let job_held = self.job.as_ref().is_some_and(|j| {
                    matches!(j.state, JobState::Paused | JobState::Hold | JobState::ErrorPaused | JobState::ToolChange)
                });
                if !job_held {
                    // No job to carry on: a hold from the pause button on the machine (or a `!`)
                    // with nothing running. GRBL stays in Hold until it gets a cycle start.
                    self.need_link()?;
                    let held = matches!(self.status.state.as_str(), "Hold" | "Door") || self.hold_sent_at.is_some_and(|t| !self.at_rest_since(t));
                    return match self.status.state.as_str() {
                        _ if held => {
                            self.release_hold();
                            self.emit(console("info", "Released the hold (cycle start)."));
                            Ok(())
                        }
                        _ if self.job.is_none() => Err("No job loaded.".into()),
                        _ => Err("Nothing to resume.".into()),
                    };
                }
                if self.job.as_ref().is_some_and(JobRun::waiting) {
                    // Moves of the user's own (a measurement, a macro, the trip to the front) may
                    // still be running or waiting their turn. The job's lines would go out ahead
                    // of the ones waiting, so a cut could start before the new bit's Z is set.
                    self.need_link()?;
                    if matches!(self.status.state.as_str(), "Hold" | "Door") {
                        self.release_hold();
                        self.emit(console("info", "Released the hold (cycle start). Press Resume again to carry on with the job."));
                        return Ok(());
                    }
                    if self.busy_with_manual_moves() {
                        return Err(STILL_BUSY.into());
                    }
                }
                let j = self.job.as_mut().unwrap();
                match j.state {
                    JobState::Paused | JobState::Hold | JobState::ErrorPaused | JobState::ToolChange => {
                        let was_tool = j.state == JobState::ToolChange;
                        let was_free = std::mem::take(&mut j.free);
                        let mut note = None;
                        if was_tool || was_free {
                            // The spindle may have been jogged anywhere (or be over the BitSetter).
                            self.guard.lose_position();
                            self.guard.hold_z_until_xy = true;
                            // And RouterCraft's own moves in between left the controller in G0 (or
                            // G1, or a probe): say the file's motion mode again on the next
                            // line that leans on it, or "X20Y20Z-1" after a G1 would be a rapid.
                            j.restate_motion = motion_at(&j.lines, j.next);
                        }
                        j.state = JobState::Running;
                        j.message = None;
                        j.tool = None;
                        j.hold_check_after = Instant::now() + Duration::from_millis(400);
                        j.park_spindle = false;
                        let router_wait = std::mem::take(&mut j.router_wait);
                        let was_reset = std::mem::take(&mut j.was_reset);
                        if was_tool {
                            // A measurement or the bit change turned the router off (M5). The
                            // file only says M3 once, so say it again before cutting carries on.
                            let again = if self.spindle_cmd { vec![] } else { spindle_at(&j.lines, j.next) };
                            if !again.is_empty() {
                                note = Some(format!("Router back on ({}) after the bit change.", again[0]));
                            }
                            let (mpos, wco) = (self.status.mpos, self.status.wco);
                            let left = j.left_at.take().filter(|at| (0..2).any(|i| (at[i] - (mpos[i] - wco[i])).abs() > 0.01));
                            match left.filter(|_| leans_on_position(&j.lines, j.next)) {
                                // The spindle has been moved since, and the file goes on as if it
                                // were still where it was.
                                Some(at) => j.preamble.extend(go_back_lines(&j.lines, j.next, j.wcs, self.cfg.safe_z_machine, at)),
                                None => {
                                    j.preamble.push_back(modes_line(&j.lines, j.next, j.wcs));
                                    j.preamble.extend(again);
                                }
                            }
                            if was_reset {
                                // Stopping a move of the user's own reset the controller, which
                                // turned the coolant (or the dust collector on it) off too.
                                j.preamble.extend(coolant_at(&j.lines, j.next));
                            }
                        }
                        if was_free {
                            // The restart lines (lift, router on, back over the spot, plunge)
                            // are in `preamble`; nothing is held, so no cycle start.
                            if router_wait {
                                j.router_ok = true;
                            }
                        } else if router_wait {
                            j.router_ok = true;
                        } else if j.spindle_parked && !was_tool {
                            // Spindle first, then the cut once it is up to speed.
                            j.spindle_parked = false;
                            j.resume_at = Some(Instant::now() + SPINDLE_RESTART);
                            j.hold_check_after = Instant::now() + SPINDLE_RESTART + Duration::from_millis(400);
                            j.message = Some(format!("Router starting. Cutting carries on in {} seconds.", SPINDLE_RESTART.as_secs()));
                            self.write_rt(rt::SPINDLE_STOP);
                        } else if !was_tool {
                            self.release_hold();
                        }
                        if let Some(n) = note {
                            self.emit(console("info", n));
                        }
                        self.emit_job();
                        Ok(())
                    }
                    _ => Err("Nothing to resume.".into()),
                }
            }
            Op::SetEstimate(est) => {
                if let Some(j) = self.job.as_mut() {
                    j.est_ms = Some(est.total_ms);
                    j.est = Some(est);
                    self.emit_job();
                }
                Ok(())
            }
            Op::BitReady(b) => {
                self.bit_ready = b;
                Ok(())
            }
            Op::ChangePark(at) => {
                self.change_park = at;
                Ok(())
            }
            Op::PosFile(path) => {
                self.pos_file = Some(path);
                Ok(())
            }
            Op::SetGuard(o) => {
                let real_travel = o.real_travel.map(|t| t.filter(|v| v.is_finite() && *v > 0.0));
                let now = (o.on, o.require_home, real_travel, o.zero_by_hand);
                self.probe_pauses = o.probe_pauses;
                if now == (self.guard_on, self.require_home, self.real_travel, self.zero_by_hand) {
                    // Every saved preference comes through here. Nothing changed for the guard, so
                    // a running job must not stop to look up its position again.
                    return Ok(());
                }
                (self.guard_on, self.require_home, self.real_travel, self.zero_by_hand) = now;
                self.sync_shared();
                self.guard.lose_position();
                self.emit_safety();
                Ok(())
            }
            Op::Halt => {
                self.need_link()?;
                match self.job.as_ref().filter(|j| j.state.active()) {
                    // Nothing moves in check mode: end the check.
                    Some(j) if j.check => self.handle(Op::Stop),
                    Some(j) if !j.waiting() => self.handle(Op::Pause { spindle_off: true }),
                    _ => {
                        self.stop_moves();
                        Ok(())
                    }
                }
            }
            Op::StopMovesFirst => {
                let beside = self.job.as_ref().is_some_and(|j| j.state.active() && j.waiting()) && self.busy_with_manual_moves();
                self.handle(if beside { Op::Halt } else { Op::Stop })
            }
            Op::Stop => {
                self.need_link()?;
                // A loaded job that isn't running (not started, done, stopped) doesn't count: a
                // manual move (Move here, a macro) is stopped the same way as with no job at all.
                let Some(j) = self.job.as_mut().filter(|j| j.state.active()) else {
                    self.stop_moves();
                    return Ok(());
                };
                j.state = JobState::Stopped;
                j.message = Some("Stopping…".into());
                j.finished = Some(Instant::now());
                j.stop_requested = Some(Instant::now());
                j.resume_at = None;
                j.park_spindle = false;
                self.block_ended(false);
                self.queue.clear();
                // Decelerate first so position isn't lost, then reset once stopped (job_tick).
                self.write_rt(rt::FEED_HOLD);
                self.emit_job();
                Ok(())
            }
        }
    }

    /// Stop whatever is moving that isn't a job (a jog, a macro, a probe, a "move here") without
    /// losing position: a reset in the middle of a move would.
    fn stop_moves(&mut self) {
        self.block_ended(false);
        // At a bit change the "router off" may still be waiting its turn: that one must go out.
        let off = self.queue.iter().any(|q| q.1 == Origin::Internal && q.0 == "M5");
        self.queue.clear();
        if off {
            self.queue.push_back(("M5".into(), Origin::Internal));
        }
        if self.halt_at.is_some() {
            return; // already stopping
        }
        // The last report can be a moment old: it still says Idle about a machine that has just
        // been sent its first move.
        let moving = self.may_be_moving();
        let jog = self.inflight.iter().any(|f| f.origin == Origin::Jog) || self.last_jog_ack >= self.status.at;
        match self.status.state.as_str() {
            "Jog" => self.cancel_jogs(),
            "Idle" if jog => self.cancel_jogs(),
            // Homing can't be held; position isn't known yet anyway.
            "Home" => self.write_rt(rt::SOFT_RESET),
            "Idle" | "Alarm" if !moving => {}
            _ if self.inflight.iter().any(|f| f.text.starts_with("$H")) => self.write_rt(rt::SOFT_RESET),
            _ => {
                self.write_rt(rt::FEED_HOLD);
                self.halt_at = Some(Instant::now());
            }
        }
        self.sync_shared();
    }

    fn need_link(&self) -> Result<(), String> {
        if self.link.is_none() || !self.connected {
            return Err("Not connected.".into());
        }
        Ok(())
    }

    /// Manual commands are allowed when no job is active, or during a tool change.
    fn need_ready(&self, what: &str) -> Result<(), String> {
        self.need_link()?;
        if self.stopping() {
            return Err(STOPPING.into());
        }
        if self.locked {
            return Err(format!("Can't {what}: the machine is in alarm. {} it first.", self.way_out()));
        }
        if let Some(j) = &self.job {
            if j.state.active() && !j.waiting() {
                return Err(format!("Can't {what} while a job is running. Pause or stop it first."));
            }
        }
        Ok(())
    }

    /// What ends an alarm on this machine.
    fn way_out(&self) -> &'static str {
        if self.no_home() {
            "Unlock"
        } else {
            "Home or unlock"
        }
    }

    /// The loaded job is about to be replaced or put away. A stop of it that is still under way
    /// carries on without it (else GRBL would sit in the hold with the old moves still queued,
    /// and the next Resume would run them), and answers still to come for its lines are not
    /// the next job's.
    fn leave_job(&mut self) {
        if let Some(t) = self.job.as_ref().and_then(|j| j.stop_requested) {
            self.halt_at.get_or_insert(t);
        }
        for f in self.inflight.iter_mut() {
            if matches!(f.origin, Origin::Job(_) | Origin::Preamble) {
                f.origin = Origin::Internal;
            }
        }
    }

    /// Something other than the job is still moving the machine or waiting its turn to.
    /// (`$` queries don't move anything.)
    fn busy_with_manual_moves(&self) -> bool {
        self.block.is_some() || !self.queue.is_empty() || self.may_be_moving() || !self.at_idle()
    }

    /// Stop all jogging: drop queued jogs, forget the hold, cancel the jog that is moving, and
    /// keep watching until the machine is at rest with no jog left in flight.
    fn cancel_jogs(&mut self) {
        self.queue.retain(|q| q.1 != Origin::Jog);
        self.steps_ahead = 0;
        self.jog_hold = None;
        self.jog_enforce = Some(Instant::now());
        self.send_jog_cancel();
    }

    /// Send one jog cancel (0x85), but only when it can do its job and nothing else. Two
    /// separate ways this byte can make the controller go quiet, both seen as "no ok":
    ///
    /// 1. GRBL acts on a cancel only while it is jogging, but checks that the moment the byte
    ///    arrives. A cancel that lands just as a jog ends gets through, is then acted on with
    ///    the machine Idle, and leaves GRBL suspended: still reporting Idle, still answering
    ///    `?`, but never reading another line until a cycle start or a reset. RouterCraft used to
    ///    repeat the cancel every 100 ms while the last report (up to 40 ms old) said Jog, so
    ///    a repeat regularly landed right there. Now: one cancel per stop, never on a timer.
    /// 2. The controller on the Shapeoko 5 Pro may throw away unread input when it gets a
    ///    cancel (grblHAL does; stock GRBL 1.1 doesn't). So a cancel is held back while any
    ///    line is waiting for its answer (GRBL answers a `$J` as soon as it reads it, so that
    ///    is milliseconds), and `jog_watch` sends it then.
    ///
    /// With nothing jogging there is nothing to cancel and nothing is sent. gSender and Carbide
    /// Motion send exactly one cancel per stop.
    fn send_jog_cancel(&mut self) {
        let now = Instant::now();
        self.cancel_sure = false;
        if !self.inflight.is_empty() {
            self.cancel_owed = true;
            // Jogs queued behind this one wait for the stop (see `pump`).
            self.jog_cancel_at = Some(now);
            return;
        }
        if self.status.state == "Jog" || self.last_jog_ack >= self.status.at {
            self.cancel_sure = self.status.state == "Jog";
            self.cancel_rt_at = now;
            self.jog_cancel_at = Some(now);
            self.write_rt(rt::JOG_CANCEL);
        }
    }

    /// The held-jog deadman and the jog-stop enforcer. Runs every loop.
    fn jog_watch(&mut self) {
        self.lost_ack();
        if self.cancel_owed && self.inflight.is_empty() {
            // The jog it was waiting for has been answered, so it's moving (or about to): stop it.
            self.cancel_owed = false;
            self.send_jog_cancel();
        }
        let jog_in_flight = self.inflight.iter().any(|f| f.origin == Origin::Jog) || self.queue.iter().any(|q| q.1 == Origin::Jog);
        if self.steps_ahead > 0 && !jog_in_flight && self.status.at > self.last_step_at && self.status.state != "Jog" {
            self.steps_ahead = 0;
        }
        if let Some((_, alive, started)) = self.jog_hold {
            if !jog_in_flight && self.status.state != "Jog" && self.status.at > started + Duration::from_millis(100) {
                // It ran to its end (travel or stock-top floor) and the machine is at rest.
                self.jog_hold = None;
            } else if alive.elapsed() > self.cfg.jog_deadman {
                let moving = self.status.state == "Jog" || jog_in_flight;
                self.cancel_jogs();
                if moving {
                    let m = "Jog stopped: RouterCraft stopped hearing the key or button being held. Press it again to keep going.";
                    self.emit(console("error", m));
                    self.emit(toast("info", m));
                }
            }
        }
        if let Some(t) = self.jog_enforce {
            let at_rest = self.status.at > t && self.status.state != "Jog" && !jog_in_flight;
            if at_rest || t.elapsed() > Duration::from_secs(3) {
                self.jog_enforce = None;
            } else if self.status.state == "Jog" && self.status.at > t.max(self.cancel_rt_at) {
                // Still jogging in a report from after the last cancel. Cancel again only if
                // that cancel can have missed: it went out before GRBL was known to be jogging,
                // a jog was accepted after it, or the machine has had far longer than it needs
                // to slow down. A cancel that is just taking effect is left alone.
                let fresh_jog = self.last_jog_ack > self.cancel_rt_at;
                let overdue = self.cancel_rt_at.elapsed() > CANCEL_OVERDUE;
                if !self.cancel_sure || fresh_jog || overdue {
                    self.send_jog_cancel();
                }
            }
        }
    }

    /// GRBL answers a line as soon as it has read it (a jog, a setting, a modal change), or
    /// as soon as a move is planned. So a line that is still waiting for its `ok` after the
    /// machine has sat Idle for a while will never get one: the answer was lost on the USB
    /// link, or the controller dropped the line (it can, right after a jog cancel). Left alone,
    /// that one missing `ok` locks every later jog, "Move here" and command out with no sign of
    /// why. So: give up on it, say so, and carry on. A block line that is safe to repeat (not
    /// incremental, not a `$` command) is sent once more; otherwise the block stops.
    /// Job lines are left to the job's own handling.
    fn lost_ack(&mut self) {
        // Homing is over, or never started, and its answer was lost. Whether it found the
        // switches isn't known, so the machine still counts as not homed.
        if self.home_denied >= 25 && self.inflight.front().is_some_and(|f| f.text.starts_with("$H")) {
            let f = self.inflight.pop_front().unwrap();
            self.inflight_bytes = self.inflight_bytes.saturating_sub(f.len);
            self.home_denied = 0;
            self.lost_acks += 1;
            self.last_ack_at = Instant::now();
            self.trace_snapshot("homing was never answered");
            self.emit(console("error", "The controller never answered the homing command, so RouterCraft stopped waiting for it. Home again."));
            return;
        }
        let Some(idle) = self.idle_since else { return };
        let now = Instant::now();
        if now.duration_since(idle) < LOST_ACK_IDLE {
            return;
        }
        let Some(f) = self.inflight.front() else { return };
        // Idle the whole time since it was sent (or since its move ended), confirmed by a
        // report that came in after that.
        let quiet = self.status.at > idle.max(f.at) + LOST_ACK_IDLE;
        let waits_while_idle = is_dwell(&f.text) || f.text.starts_with("$H");
        if matches!(f.origin, Origin::Job(_) | Origin::Preamble) || waits_while_idle || now.duration_since(f.at) < LOST_ACK_AFTER || !quiet {
            return;
        }
        match f.nudged {
            None => {
                if self.stall_release() {
                    return;
                }
            }
            // Released a moment ago: give the line the same time again to be answered.
            Some(t) if now.duration_since(t) < LOST_ACK_AFTER => return,
            Some(_) => {}
        }
        let f = self.inflight.pop_front().unwrap();
        self.inflight_bytes = self.inflight_bytes.saturating_sub(f.len);
        self.lost_acks += 1;
        self.last_ack_at = now;
        self.trace_snapshot("a line was never answered");
        self.drop_waiting_jogs();
        let n = self.lost_acks;
        let tail = format!("Missed answers so far this session: {n}.");
        match f.origin {
            Origin::Jog | Origin::Internal => {
                self.emit(console("error", format!("The controller never answered {} (no \"ok\"), so RouterCraft stopped waiting for it. {tail}", f.text)));
            }
            Origin::Block | Origin::Mdi => {
                let repeatable = !f.retried && !f.text.contains("G91") && !f.text.starts_with('$');
                let label = match f.origin {
                    Origin::Block => self.block.as_ref().map(|b| b.1.clone()).unwrap_or_else(|| "Command".into()),
                    _ => "Command".into(),
                };
                if repeatable && (f.origin == Origin::Mdi || self.block.is_some()) {
                    self.emit(console("error", format!("The controller never answered {} (no \"ok\"). Sending it again. {tail}", f.text)));
                    self.retry_line = Some(f.text.clone());
                    if f.origin == Origin::Block {
                        self.block.as_mut().unwrap().0.push_front(f.text);
                    } else {
                        self.queue.push_front((f.text, Origin::Mdi));
                    }
                } else {
                    if f.origin == Origin::Block {
                        self.block_ended(false);
                        self.sync_shared();
                    }
                    let m = format!("{label} stopped: the controller never answered \"{}\". Try it again. {tail}", f.text);
                    self.emit(console("error", m.clone()));
                    self.emit(toast("error", m));
                }
            }
            Origin::Job(_) | Origin::Preamble => {}
        }
    }

    /// Bytes GRBL says are sitting unread in its receive buffer, from the latest status report.
    /// None when it doesn't report its buffer (`$10` without the buffer bit).
    fn rx_unread(&self) -> Option<u32> {
        let free = self.status.buffer?[1];
        Some(self.rx_free_max.saturating_sub(free))
    }

    /// A line has gone unanswered with the machine Idle. If the controller is sitting on bytes
    /// it hasn't read (or doesn't say), it has stopped reading lines: the hidden hold described
    /// at `send_jog_cancel`. Get it going again and return true. Returns false when its buffer
    /// is empty, which means the line or its answer really was lost.
    ///
    /// A cycle start (`~`) ends the hold and GRBL then reads what it was sent, which is right
    /// for a command. It is wrong for a jog: a jog pressed a couple of seconds ago must not
    /// start now. With a jog waiting, a soft reset clears the hold and throws the waiting lines
    /// away instead. From Idle a reset keeps position and homing.
    fn stall_release(&mut self) -> bool {
        let unread = self.rx_unread();
        if unread == Some(0) {
            return false;
        }
        self.stalls += 1;
        let n = self.stalls;
        let seen = match unread {
            Some(b) => format!("it reports Idle with {b} bytes sitting unread"),
            None => "it reports Idle but isn't answering".to_string(),
        };
        self.trace_snapshot("controller stopped reading lines");
        if self.inflight.iter().any(|f| f.origin == Origin::Jog) {
            self.emit(console("error", format!("The controller stopped reading commands ({seen}). A jog was waiting, so RouterCraft reset the controller instead of letting a late jog start. Position is kept. Jog again. Times this session: {n}.")));
            self.inflight.clear();
            self.inflight_bytes = 0;
            self.queue.retain(|q| q.1 != Origin::Jog);
            self.steps_ahead = 0;
            self.jog_hold = None;
            self.jog_enforce = None;
            self.jog_cancel_at = None;
            self.cancel_owed = false;
            self.write_rt(rt::SOFT_RESET);
            self.quiet_until = Instant::now() + Duration::from_millis(300);
            self.want("$#");
            self.want("$G");
        } else {
            self.emit(console("error", format!("The controller stopped reading commands ({seen}). RouterCraft sent a cycle start to get it going again. Times this session: {n}.")));
            self.drop_waiting_jogs();
            let now = Instant::now();
            for f in self.inflight.iter_mut() {
                f.nudged = Some(now);
            }
            self.write_rt(rt::CYCLE_START);
        }
        true
    }

    /// Jogs still waiting behind something that took seconds are dropped. A machine that moves
    /// long after the button was pressed is a surprise.
    fn drop_waiting_jogs(&mut self) {
        let n = self.queue.len();
        self.queue.retain(|q| q.1 != Origin::Jog);
        if self.queue.len() < n {
            self.steps_ahead = 0;
            self.jog_hold = None;
            self.emit(console("error", "A jog pressed meanwhile was not sent, so it can't start late. Press it again."));
        }
    }

    /// Ask the link to save its recent serial traffic where the user can find it.
    fn trace_snapshot(&mut self, why: &str) {
        let sink = self.sink.clone();
        if let Some(l) = self.link.as_mut() {
            l.snapshot(why, Box::new(move |path| sink(console("info", format!("Saved the last few minutes of serial traffic to {path}")))));
        }
    }

    fn need_jog(&self) -> Result<(), String> {
        self.need_ready("jog")?;
        match self.status.state.as_str() {
            "Idle" | "Jog" => Ok(()),
            "Alarm" => Err(format!("The machine is in alarm. {} it first.", self.way_out())),
            "Hold" => Err(HOLD_MSG.into()),
            "Door" => Err("The safety door input is open. Close it, then press Resume.".into()),
            s => Err(format!("Can't jog while the machine is in {s}.")),
        }
    }

    fn setting(&self, key: &str) -> Option<f64> {
        self.settings.get(key).and_then(|v| v.parse().ok())
    }

    /// The machine Z a down jog must stop at, if the stock-top floor applies to this jog.
    /// Errors with `JOG_FLOOR_ERR` when the tool is already at or below it.
    fn floor_for_jog(&self, x: Option<f64>, y: Option<f64>, z: Option<f64>) -> Result<Option<f64>, String> {
        let Some(f) = self.jog_floor else { return Ok(None) };
        if !z.map(|d| d < 0.0).unwrap_or(false) || x.unwrap_or(0.0) != 0.0 || y.unwrap_or(0.0) != 0.0 {
            return Ok(None);
        }
        if self.floor_ok_until.map(|t| Instant::now() < t).unwrap_or(false) {
            return Ok(None);
        }
        let wco = self.status.wco;
        if wco == [0.0; 3] {
            return Ok(None); // no work zero set: there's no stock top to protect
        }
        let from = self.jog_from();
        let (wx, wy) = (from[0] - wco[0], from[1] - wco[1]);
        if let Some([x0, y0, x1, y1]) = f.area {
            if wx < x0 || wx > x1 || wy < y0 || wy > y1 {
                return Ok(None);
            }
        }
        let floor_m = f.z + wco[2];
        if from[2] <= floor_m + 0.01 {
            return Err(format!(
                "{JOG_FLOOR_ERR} The bit is at the top of the stock (work Z {:.2} mm). Jogging lower would cut into it.",
                from[2] - wco[2]
            ));
        }
        Ok(Some(floor_m))
    }

    fn jog_command_floor(&self, x: Option<f64>, y: Option<f64>, z: Option<f64>, feed: f64, continuous: bool, floor_m: Option<f64>) -> Result<String, String> {
        let line = self.jog_command(x, y, z, feed, continuous)?;
        let Some(fl) = floor_m else { return Ok(line) };
        // Z-only down jog with a floor: rewrite the Z target so it stops on the stock top.
        let from = self.jog_from()[2];
        let fz = |line: &str, absolute: bool| -> String {
            let Some(i) = line.find('Z') else { return line.to_string() };
            let end = line[i + 1..].find(|c: char| c.is_ascii_alphabetic()).map(|e| i + 1 + e).unwrap_or(line.len());
            let v: f64 = line[i + 1..end].parse().unwrap_or(0.0);
            let nv = if absolute { v.max(fl) } else { v.max(fl - from) };
            format!("{}Z{:.3}{}", &line[..i], nv, &line[end..])
        };
        Ok(fz(&line, line.contains("G53")))
    }

    fn jog_command(&self, x: Option<f64>, y: Option<f64>, z: Option<f64>, feed: f64, continuous: bool) -> Result<String, String> {
        if !(feed > 0.0) {
            return Err("Jog feed must be above zero.".into());
        }
        // A held jog runs to just inside the end of travel. Name that spot in machine
        // coordinates rather than as a distance from "here": the position report is a moment
        // old, and when a jog replaces one that is still slowing down, a distance would carry
        // the target past the end of travel and GRBL would refuse it (error:15).
        if continuous {
            let axes: Vec<(char, f64, usize)> = [('X', x, 0usize), ('Y', y, 1), ('Z', z, 2)].into_iter().filter_map(|(a, v, i)| v.filter(|d| *d != 0.0).map(|d| (a, d, i))).collect();
            if !axes.is_empty() && axes.iter().all(|(_, _, i)| self.jog_range(*i).is_some()) {
                let mut parts = vec![];
                for (axis, d, idx) in axes {
                    let [lo, hi] = self.jog_range(idx).unwrap_or_default();
                    let target = if d > 0.0 { hi } else { lo };
                    if (target - self.status.mpos[idx]) * d.signum() < 0.01 {
                        continue;
                    }
                    parts.push(format!("{axis}{target:.3}"));
                }
                if parts.is_empty() {
                    return Err("Already at the end of travel.".into());
                }
                return Ok(format!("$J=G53G90G21{}F{:.0}", parts.join(""), feed));
            }
        }
        let mut parts = vec![];
        for (axis, v, idx) in [('X', x, 0usize), ('Y', y, 1), ('Z', z, 2)] {
            let Some(mut d) = v else { continue };
            if d == 0.0 {
                continue;
            }
            if continuous {
                // Jog to just inside the travel limit.
                let pos = self.status.mpos[idx];
                // Unknown travel: cap at 100 mm so a missed release can't run far.
                let room = match self.jog_range(idx) {
                    Some([_, hi]) if d > 0.0 => (hi - pos).max(0.0),
                    Some([lo, _]) => (pos - lo).max(0.0),
                    None => 100.0,
                };
                if room < 0.01 {
                    continue;
                }
                d = d.signum() * room;
            } else if let (true, Some(env)) = (self.guard_active() && self.homed, self.envelope()) {
                // Step jog: stop at the end of travel instead of running into it.
                let from = self.jog_from()[idx];
                let to = (from + d).clamp(env.min[idx], env.max[idx]);
                d = to - from;
                if d.abs() < 0.01 {
                    continue;
                }
            }
            parts.push(format!("{axis}{d:.3}"));
        }
        if parts.is_empty() {
            return Err("Already at the end of travel.".into());
        }
        Ok(format!("$J=G91G21{}F{:.0}", parts.join(""), feed))
    }

    // ----- travel guard ---------------------------------------------------------------------------

    /// `$22`: on stock GRBL 1 is on. grblHAL uses it as a set of flags, the first of which is on.
    fn homing(&self) -> Option<bool> {
        self.setting("$22").map(|v| (v as i64) & 1 == 1)
    }

    /// Homing is off, so machine positions count from wherever the spindle sat at power-on
    /// (unless the user says they put it in the corner first).
    fn no_home(&self) -> bool {
        self.homing() == Some(false) && !self.zero_by_hand
    }

    /// Does this axis home at its low end (left, front)?
    fn home_low(&self, idx: usize) -> bool {
        self.setting("$23").map(|v| (v as i64) >> idx & 1 == 1).unwrap_or(false)
    }

    /// Does this axis count up from 0 at the home switch, instead of from `-travel` to 0?
    fn counts_up(&self, idx: usize) -> bool {
        // Bit 3 of grblHAL's `$22` is the same choice, made at run time.
        let hal = self.setting("$22").map(|v| (v as i64) & 9 == 9).unwrap_or(false);
        (self.origin_at_home || hal) && self.home_low(idx)
    }

    /// Names the stretch in which machine positions go on meaning what they mean now: this run
    /// of RouterCraft, and the restarts seen in it. `None` when they count from the home switches (or
    /// from the corner the user puts the machine in): then homing brings them back.
    fn place(&self) -> Option<String> {
        static RUN: OnceLock<u64> = OnceLock::new();
        let by_hand = self.zero_by_hand && self.homing() == Some(false);
        (!self.homed && !by_hand).then(|| format!("{}-{}", RUN.get_or_init(now_ms), self.restarts))
    }

    /// An axis' travel as machine positions, lowest and highest.
    fn range(&self, idx: usize) -> Option<[f64; 2]> {
        self.travel(idx).map(|t| if self.counts_up(idx) { [0.0, t] } else { [-t, 0.0] })
    }

    /// Machine travel, when it can be trusted: homing on and `$130..$132` known.
    fn envelope(&self) -> Option<Envelope> {
        if self.homing() != Some(true) && !(self.zero_by_hand && self.homing() == Some(false)) {
            return None;
        }
        let m = self.cfg.far_margin.max(0.0);
        let mut e = Envelope { min: [0.0; 3], max: [0.0; 3] };
        for i in 0..3 {
            let [lo, hi] = self.range(i)?;
            // The margin is at the end without a home switch.
            (e.min[i], e.max[i]) = if self.home_low(i) { (lo, (hi - m).max(lo)) } else { ((lo + m).min(hi), hi) };
        }
        Some(e)
    }

    /// Travel on one axis (mm): `$13x`, or the user's measured travel where that is shorter.
    fn travel(&self, idx: usize) -> Option<f64> {
        let grbl = self.setting(&format!("$13{idx}")).filter(|v| *v > 0.0);
        match (grbl, self.real_travel.get(idx).copied().flatten()) {
            (Some(g), Some(r)) => Some(g.min(r)),
            (g, None) => g,
            // GRBL's travel isn't read yet: don't guess from the user's number alone.
            (None, Some(_)) => None,
        }
    }

    /// Machine positions a held jog may run between: 1 mm inside the home end, the far margin
    /// inside the other. Unhomed, the position is only where the controller happened to power
    /// up, so "the end of travel" means nothing: a held jog then goes at most 100 mm per press
    /// instead of trusting it.
    fn jog_range(&self, idx: usize) -> Option<[f64; 2]> {
        let [lo, hi] = self.range(idx).filter(|_| self.homed)?;
        let far = self.cfg.far_margin.max(1.0);
        Some(if self.home_low(idx) { [lo + 1.0, hi - far] } else { [lo + far, hi - 1.0] })
    }

    fn guard_active(&self) -> bool {
        self.guard_on && self.homing() == Some(true)
    }

    /// Where a new step jog starts: the end of the jogs still running, or the machine position.
    fn jog_from(&self) -> [f64; 3] {
        let jogging = self.status.state == "Jog" || self.inflight.iter().any(|f| f.origin == Origin::Jog) || self.queue.iter().any(|q| q.1 == Origin::Jog);
        match self.jog_target {
            Some(t) if jogging => t,
            _ => self.status.mpos,
        }
    }

    fn check_raw_jog(&self, line: &str) -> Result<(), String> {
        if self.no_home() && needs_home_corner(line) {
            return Err(format!("Jog refused: it goes {NO_HOME}."));
        }
        if !self.guard_active() || !self.homed {
            return Ok(());
        }
        let Some(env) = self.envelope() else { return Ok(()) };
        match self.guard.check_jog(line, self.jog_from(), self.status.wco, &env) {
            Verdict::Block(r) => Err(format!("Jog refused: {r}")),
            _ => Ok(()),
        }
    }

    /// A press of the BitSetter (probe input) pauses a running job, like a pause button within
    /// easy reach. Never while anything probes: then the input is the
    /// measurement itself.
    fn bitsetter_can_pause(&self) -> bool {
        let Some(j) = self.job.as_ref().filter(|_| self.probe_pauses) else { return false };
        if j.state != JobState::Running || j.check || self.block.is_some() {
            return false;
        }
        // A job bent to a height map was probed on foil or conductive stock: the clip may still
        // be on, so the bit touching the work closes the same input. Don't read that as a press.
        if j.name.contains("-leveled") {
            return false;
        }
        if self.inflight.iter().any(|f| f.text.contains("G38")) || self.queue.iter().any(|q| q.0.contains("G38")) {
            return false;
        }
        let lo = j.acked.saturating_sub(5);
        let hi = (j.next + 5).min(j.lines.len());
        !j.lines.get(lo..hi).unwrap_or(&[]).iter().any(|l| l.text.contains("G38"))
    }

    /// Everything sent is done and a status report has come in since: safe to read the position.
    fn settled(&self) -> bool {
        self.inflight.is_empty() && self.status.at > self.last_ack_at && (self.at_idle() || self.status.state == "Alarm")
    }

    /// Run a line past the travel guard just before it is sent.
    fn gate(&mut self, line: &str, origin: Origin) -> Gate {
        if origin == Origin::Jog {
            self.guard.lose_position();
            return Gate::Send(line.to_string());
        }
        if origin == Origin::Internal {
            return Gate::Send(line.to_string());
        }
        if self.no_home() {
            if self.zero_stale[2] && line.contains("G53") && line.contains('Z') {
                return Gate::Block("to a height above the old Z zero, and that isn't right any more: the controller has restarted and this machine can't home. Set Z zero again first".into());
            }
            let clear = self.job.as_ref().map_or(NO_HOME_LIFT, |j| j.clear);
            let mut v = self.guard.without_homing(line, clear);
            if v == Verdict::NeedSync {
                if !self.settled() {
                    if matches!(self.status.state.as_str(), "Hold" | "Door") && self.inflight.is_empty() {
                        return Gate::Block(HOLD_MSG.into());
                    }
                    return Gate::Wait;
                }
                self.guard.sync(self.status.mpos, self.status.wco);
                v = self.guard.without_homing(line, clear);
            }
            match v {
                Verdict::Ok | Verdict::NeedSync => {}
                Verdict::Block(r) => return Gate::Block(r),
                Verdict::Rewrite { line: l, note } if l.is_empty() => {
                    // Its units and motion mode still count for the lines after it.
                    let modes = strip_axes(line);
                    self.guard.follow(&modes);
                    return if modes.is_empty() { Gate::Skip(note) } else { Gate::Send(modes) };
                }
                Verdict::Rewrite { line: l, note } => {
                    self.emit(console("info", format!("{line} -> {l} ({note})")));
                    self.guard.follow(&l);
                    return Gate::Send(l);
                }
            }
        }
        if !self.guard_active() {
            self.guard.follow(line);
            return Gate::Send(line.to_string());
        }
        let Some(env) = self.envelope() else { return Gate::Send(line.to_string()) };
        if self.require_home && !self.homed && Guard::moves(line) && !line.starts_with("$H") {
            return Gate::Block(HOME_FIRST.into());
        }
        self.guard.keepout_exempt = origin == Origin::Block && self.block_over_bitsetter;
        let mut v = self.guard.check(line, &env);
        if v == Verdict::NeedSync {
            if !self.settled() {
                if matches!(self.status.state.as_str(), "Hold" | "Door") && self.inflight.is_empty() {
                    return Gate::Block(HOLD_MSG.into());
                }
                return Gate::Wait;
            }
            self.guard.sync(self.status.mpos, self.status.wco);
            v = self.guard.check(line, &env);
            if v == Verdict::NeedSync {
                return Gate::Block("somewhere RouterCraft can't work out".into());
            }
        }
        match v {
            Verdict::Ok | Verdict::NeedSync => Gate::Send(line.to_string()),
            Verdict::Rewrite { line: l, note } if l.is_empty() => {
                // The move is left out. What else the line says (units, a motion mode, a feed,
                // M3) counts for the lines after it, so that still goes out.
                let rest = strip_axes(line);
                if rest.is_empty() {
                    return Gate::Skip(note);
                }
                self.emit(console("info", format!("{line} {note}.")));
                Gate::Send(rest)
            }
            Verdict::Rewrite { line: l, note } => {
                let quiet = matches!(origin, Origin::Job(_)) && self.job.as_ref().map(|j| j.guard_notes >= 3).unwrap_or(false);
                if let Some(j) = self.job.as_mut().filter(|_| matches!(origin, Origin::Job(_))) {
                    j.guard_notes += 1;
                }
                if !quiet {
                    self.emit(console("info", format!("Travel guard: {line} -> {l} ({note})")));
                }
                Gate::Send(l)
            }
            Verdict::Block(r) => Gate::Block(r),
        }
    }

    /// The two moves that bring the spindle to the bit-change spot (machine mm): straight up,
    /// then across. They are RouterCraft's own lines and skip `gate`, so they are put past the travel
    /// guard here instead, from where the machine has just come to rest: a lift past the top
    /// is capped below it, and if either move would leave the table (a wrong safe height in
    /// Settings, say) neither is made and the bit change happens where the spindle stopped.
    fn park_lines(&mut self, [x, y, z]: [f64; 3], inch: bool) -> Vec<String> {
        let k = if inch { 25.4 } else { 1.0 };
        // Up to the safe height, never down to it (the machine is at rest: `drained`).
        let z = z.max(self.status.mpos[2]);
        let lines = [format!("G53G0Z{:.4}", z / k), format!("G53G0X{:.4}Y{:.4}", x / k, y / k)];
        if !self.guard_active() {
            return lines.into();
        }
        let Some(env) = self.envelope() else { return lines.into() };
        // A copy: the job's own view of where it is and what mode it is in stays untouched.
        let mut g = self.guard.clone();
        g.sync(self.status.mpos, self.status.wco);
        g.set_modal(if inch { "G20" } else { "G21" });
        g.keepout_exempt = false;
        g.hold_z_until_xy = false;
        let mut out = vec![];
        for l in lines {
            match g.check(&l, &env) {
                Verdict::Ok => out.push(l),
                Verdict::Rewrite { line, .. } if line.is_empty() => {}
                Verdict::Rewrite { line, note } => {
                    self.emit(console("info", format!("Travel guard: {l} -> {line} ({note})")));
                    out.push(line);
                }
                Verdict::Block(r) => {
                    self.emit(console("error", format!("Not moving to the front for the bit change: {} Check the safe Z height in Settings.", refusal(&l, &r))));
                    return vec![];
                }
                Verdict::NeedSync => {
                    self.emit(console("error", format!("Not moving to the front for the bit change: RouterCraft can't work out where {l} would end.")));
                    return vec![];
                }
            }
        }
        out
    }

    /// Is this job line a cut into the stock while the router is off? None: can't tell yet
    /// (the machine is still moving), ask again.
    fn cuts_with_router_off(&mut self, line: &str) -> Option<bool> {
        if !Guard::moves(line) {
            return Some(false);
        }
        if !self.guard.position_known() {
            if !self.settled() {
                return None;
            }
            self.guard.sync(self.status.mpos, self.status.wco);
        }
        self.guard.feeds_below_zero(line)
    }

    fn emit_safety(&self) {
        let flag = |k: &str| self.settings.get(k).map(|v| v.trim() == "1");
        // Only news for a machine that can't home: on any other, homing puts the zero right.
        let zero_stale = if self.no_home() { self.zero_stale } else { [false; 3] };
        let travel = match (self.travel(0), self.travel(1), self.travel(2)) {
            (Some(x), Some(y), Some(z)) => Some([x, y, z]),
            _ => None,
        };
        self.emit(Event::Safety {
            homed: self.homed,
            homing_enabled: self.homing(),
            no_home: self.no_home(),
            zero_stale,
            soft_limits: flag("$20"),
            guard: self.guard_on,
            require_home: self.require_home,
            travel,
            range: match [0, 1, 2].map(|i| self.range(i)) {
                [Some(x), Some(y), Some(z)] => Some([x, y, z]),
                _ => None,
            },
            home_low: [0, 1, 2].map(|i| self.home_low(i)),
            place: self.place(),
            recover: self.recover.clone(),
        });
        let mut sh = self.shared.lock().unwrap();
        (sh.homed, sh.zero_stale, sh.place) = (self.homed, zero_stale, self.place());
    }

    /// Check a whole job before it starts. Err lists the first lines that would go past travel.
    fn preflight(&self, from: usize) -> Result<usize, String> {
        let (Some(env), true) = (self.envelope(), self.guard_active()) else { return Ok(0) };
        let Some(j) = self.job.as_ref() else { return Ok(0) };
        let mut g = self.guard.clone();
        g.sync(self.status.mpos, self.status.wco);
        g.keepout_exempt = false;
        g.hold_z_until_xy = true;
        let mut bad = vec![];
        let mut capped = 0;
        let lines = j.preamble.iter().map(|p| (0usize, p.as_str())).chain(j.lines[from..].iter().map(|l| (l.src, l.text.as_str())));
        for (src, text) in lines {
            if text.is_empty() {
                continue;
            }
            match g.check(text, &env) {
                Verdict::Ok => {}
                Verdict::Rewrite { line, .. } if line.is_empty() => {}
                Verdict::Rewrite { .. } => capped += 1,
                Verdict::NeedSync => g.assume(text),
                Verdict::Block(r) => {
                    let what = if src > 0 { format!("line {src} ({text})") } else { format!("the restart move ({text})") };
                    bad.push(refusal(&what, &r).trim_end_matches('.').to_string());
                    g.assume(text);
                    if bad.len() >= 3 {
                        break;
                    }
                }
            }
        }
        if !bad.is_empty() {
            return Err(format!(
                "Not started: {}. Check the zero position, or the file. (Moves are checked against the machine's travel in $130-$132.)",
                bad.join("; ")
            ));
        }
        Ok(capped)
    }

    fn start_job(&mut self, from_line: Option<usize>, check: bool) -> Result<(), String> {
        self.need_link()?;
        if self.stopping() {
            return Err(STOPPING.into());
        }
        if self.block.is_some() || !self.queue.is_empty() || !self.inflight.is_empty() || self.reading_settings() {
            return Err(BUSY.into());
        }
        if self.status.state != "Idle" {
            return Err(format!("The machine must be Idle to start (it is {}).", self.status.state));
        }
        let safe_z = self.cfg.safe_z_machine;
        let no_home = self.no_home();
        let wcs = self.wcs_pick.unwrap_or(self.guard.wcs_number());
        let stale: Vec<&str> = ["X", "Y", "Z"].into_iter().zip(self.zero_stale).filter(|(_, s)| *s).map(|(a, _)| a).collect();
        let j = self.job.as_mut().ok_or("No job loaded.")?;
        if j.state.active() {
            return Err("The job is already running.".into());
        }
        let start_idx = match from_line {
            Some(n) if n > 1 => j.lines.iter().position(|l| l.src >= n).ok_or("That line is past the end of the file.")?,
            _ => 0,
        };
        if no_home && !check {
            if !stale.is_empty() {
                return Err(format!(
                    "Not started: the controller has restarted, and this machine can't home, so the old zero is not where it was. Set the {} zero again, then start.",
                    stale.join(", ")
                ));
            }
            if let Some(l) = j.lines[start_idx..].iter().find(|l| needs_home_corner(&l.text)) {
                return Err(format!(
                    "Not started: line {} ({}) goes {NO_HOME}. Take the line out of the file (in Fusion, set the post's safe retracts to Clearance height), or switch homing on if the machine has home switches.",
                    l.src, l.text
                ));
            }
        }
        j.preamble = if check {
            std::iter::once("$C".to_string()).chain(opening_line(&j.lines, wcs)).collect()
        } else if start_idx > 0 {
            VecDeque::from(resume_preamble(&j.lines, start_idx, safe_z, wcs).map_err(|e| format!("Not started: {e}."))?)
        } else {
            opening_line(&j.lines, wcs).into_iter().collect()
        };
        j.wcs = wcs;
        j.left_at = None;
        j.next = start_idx;
        j.acked = start_idx;
        j.acked_src = j.lines.get(start_idx.saturating_sub(1)).map(|l| l.src).unwrap_or(0);
        j.start_src = if start_idx > 0 { j.acked_src } else { 0 };
        j.run_ms = 0.0;
        j.run_mark = Instant::now();
        j.state = JobState::Running;
        j.check = check;
        j.check_errors.clear();
        j.check_left_out = 0;
        j.started = Some(Instant::now());
        j.finished = None;
        j.message = None;
        j.error_line = None;
        j.tool = None;
        j.stop_requested = None;
        j.park_spindle = false;
        j.spindle_parked = false;
        j.resume_at = None;
        j.router_ok = false;
        j.router_wait = false;
        j.free = false;
        // The restart lines end in a G1. A file that says "G0" once and then only names axes
        // would carry on in that instead.
        j.restate_motion = if start_idx > 0 { motion_at(&j.lines, start_idx) } else { None };
        j.check_on = false;
        j.hold_check_after = Instant::now() + Duration::from_millis(400);
        let name = j.name.clone();
        if !check {
            if self.guard_active() && self.require_home && !self.homed {
                let j = self.job.as_mut().unwrap();
                j.state = JobState::Loaded;
                j.started = None;
                return Err(HOME_FIRST.into());
            }
            match self.preflight(start_idx) {
                Ok(0) => {}
                Ok(n) => self.emit(console("info", format!("Travel guard: {} in {name} above the top of Z travel will be capped just below it.", counted(n, "move")))),
                Err(e) => {
                    let j = self.job.as_mut().unwrap();
                    j.state = JobState::Loaded;
                    j.started = None;
                    return Err(e);
                }
            }
            self.guard.sync(self.status.mpos, self.status.wco);
            self.guard.hold_z_until_xy = true;
        }
        for f in self.filters.lock().unwrap().iter_mut() {
            f.reset();
        }
        if self.homed && !check {
            self.recovered();
        }
        if !check {
            self.shared.lock().unwrap().probe_seen = None;
        }
        let j = self.job.as_mut().unwrap();
        j.guard_notes = 0;
        j.gated = None;
        let msg = if check {
            format!("Checking {} in GRBL check mode (nothing moves)", j.name)
        } else if start_idx > 0 {
            format!("Starting {} from line {}", j.name, j.lines[start_idx].src)
        } else {
            format!("Starting {}", j.name)
        };
        self.emit(console("info", msg));
        self.emit_job();
        Ok(())
    }

    // ----- link I/O -----------------------------------------------------------------------------

    fn write_rt(&mut self, b: u8) {
        match b {
            rt::FEED_HOLD => (self.hold_sent_at, self.release_owed) = (Some(Instant::now()), None),
            rt::CYCLE_START | rt::SOFT_RESET => (self.hold_sent_at, self.release_owed) = (None, None),
            _ => {}
        }
        if let Some(l) = self.link.as_mut() {
            if let Err(e) = l.write_all(&[b]) {
                self.drop_link(Some(format!("{LOST_USB}: {e}")));
            }
        }
    }

    fn send(&mut self, text: String, origin: Origin) {
        if origin == Origin::Jog {
            self.note_jog(&text);
        }
        if !text.starts_with('$') {
            for (c, t) in crate::job::words(&text) {
                if c == 'M' {
                    match t.parse::<f64>() {
                        Ok(v) if v == 3.0 || v == 4.0 => self.spindle_cmd = true,
                        Ok(v) if v == 5.0 || v == 2.0 || v == 30.0 => {
                            if v == 5.0 || self.spindle_cmd {
                                self.spindle_off_at = Some(Instant::now());
                            }
                            self.spindle_cmd = false
                        }
                        _ => {}
                    }
                }
            }
        }
        let len = text.len() + 1;
        let mut data = text.clone().into_bytes();
        data.push(b'\n');
        let quiet = matches!(origin, Origin::Job(_) | Origin::Internal);
        if !quiet {
            self.emit(console("sent", text.clone()));
        }
        let retried = self.retry_line.as_ref() == Some(&text);
        if retried {
            self.retry_line = None;
        }
        if text.starts_with("$H") {
            self.home_denied = 0;
            self.status.state = "Home".into();
            self.status.sub_state = None;
            self.idle_since = None;
            self.emit_status();
            self.sync_shared();
        }
        self.inflight.push_back(InFlight { len, origin, text, at: Instant::now(), retried, nudged: None });
        self.inflight_bytes += len;
        if let Some(l) = self.link.as_mut() {
            if let Err(e) = l.write_all(&data) {
                self.drop_link(Some(format!("{LOST_USB}: {e}")));
            }
        }
    }

    /// Remember where a relative step jog ends, so the next step is clamped from there.
    fn note_jog(&mut self, text: &str) {
        let mut t = self.jog_from();
        let body = text.trim_start_matches("$J=");
        if !body.contains("G91") || body.contains("G53") {
            self.jog_target = None;
            return;
        }
        let k = if body.contains("G20") { 25.4 } else { 1.0 };
        for (c, v) in crate::job::words(body) {
            let i = match c {
                'X' => 0,
                'Y' => 1,
                'Z' => 2,
                _ => continue,
            };
            if let Ok(v) = v.parse::<f64>() {
                t[i] += v * k;
            }
        }
        self.jog_target = Some(t);
    }

    fn room(&self) -> usize {
        self.cfg.rx_buffer.saturating_sub(self.inflight_bytes)
    }

    fn clear_flight(&mut self) {
        self.inflight.clear();
        self.inflight_bytes = 0;
        self.queue.clear();
        self.refresh.clear();
        self.block_ended(false);
    }

    fn drop_link(&mut self, error: Option<String>) {
        let had = self.link.is_some();
        self.link = None;
        self.connected = false;
        self.connecting = None;
        self.jog_hold = None;
        self.jog_enforce = None;
        self.cancel_owed = false;
        self.halt_at = None;
        if let Some(j) = &mut self.job {
            j.stop_requested = None;
        }
        self.clear_flight();
        // A drop within a few seconds of the router switching off is electrical noise from the
        // router/relay (seen: M5 answered, USB gone 100 ms later), not something RouterCraft sent.
        let router_just_off = self.spindle_off_at.map(|t| t.elapsed() < Duration::from_secs(5)).unwrap_or(false);
        let mut error = error;
        if let (Some(e), true) = (&error, router_just_off && had) {
            error = Some(format!(
                "{e} It dropped right as the router switched off: that is electrical noise from the router, not the job file. Replug the USB, then Connect and Home."
            ));
        }
        if let Some(j) = &mut self.job {
            if j.state.active() {
                // Every line was sent and the router was already turned off by the file: the
                // cutting is finished, only the last lift/M2 was still in progress.
                let all_sent = j.preamble.is_empty() && j.next >= j.lines.len() && j.gated.is_none();
                if all_sent && !j.check && !self.spindle_cmd && j.state == JobState::Running {
                    let el = j.started.map(|s| s.elapsed().as_secs()).unwrap_or(0);
                    j.state = JobState::Done;
                    j.message = Some(format!(
                        "Job finished in {}m {:02}s (all cutting done; the USB connection dropped during the final lift).",
                        el / 60,
                        el % 60
                    ));
                } else {
                    j.state = JobState::Stopped;
                    j.message = Some("Stopped: the connection to the machine was lost.".into());
                }
                j.finished = Some(Instant::now());
            }
        }
        self.spindle_off_at = None;
        self.status.state = "Disconnected".into();
        self.shared.lock().unwrap().probe_seen = None;
        if had {
            if let Some(e) = &error {
                self.emit(console("error", e.clone()));
                self.emit(toast("error", e.clone()));
            }
            self.emit(Event::Connection { state: "disconnected", port: self.port_name.clone(), firmware: None, error });
            self.emit_status();
            if self.job.is_some() {
                self.emit_job();
            }
        }
        self.sync_shared();
    }

    /// Sends what fits: job lines (character counting), or one manual line at a time.
    fn pump(&mut self) {
        if !self.connected || Instant::now() < self.quiet_until || self.stopping() || self.locked {
            return;
        }
        // Job streaming.
        let job_running = self.job.as_ref().map(|j| j.state == JobState::Running && j.stop_requested.is_none()).unwrap_or(false);
        if job_running {
            loop {
                let room = self.room();
                // The restart lines go out one at a time, and the job only after the last of
                // them was taken: a refused lift must not be followed by the move it was for.
                if self.inflight.iter().any(|f| f.origin == Origin::Preamble) {
                    break;
                }
                // Nothing follows a line that saves a zero until it is answered: the controller
                // may not hear it (see `saves`).
                if self.inflight.back().is_some_and(|f| saves(&f.text)) {
                    break;
                }
                let j = self.job.as_mut().unwrap();
                if let Some(p) = j.preamble.front().cloned() {
                    if p.len() + 1 > room {
                        break;
                    }
                    if j.check {
                        j.preamble.pop_front();
                        self.send(p, Origin::Preamble);
                        continue;
                    }
                    match self.gate(&p, Origin::Preamble) {
                        Gate::Wait => break,
                        Gate::Send(l) => {
                            self.job.as_mut().unwrap().preamble.pop_front();
                            self.send(l, Origin::Preamble);
                        }
                        Gate::Skip(_) => {
                            self.job.as_mut().unwrap().preamble.pop_front();
                        }
                        Gate::Block(r) => {
                            let j = self.job.as_mut().unwrap();
                            j.preamble.clear();
                            j.state = JobState::Stopped;
                            j.finished = Some(Instant::now());
                            j.message = Some(format!("Stopped before the restart move: {}", refusal(&p, &r)));
                            let m = j.message.clone().unwrap();
                            self.emit(console("error", m.clone()));
                            self.emit(toast("error", m));
                            self.emit_job();
                            return;
                        }
                    }
                    continue;
                }
                if j.check && !j.check_on {
                    // Checking: not one line of the job goes out until the controller itself
                    // says it is in check mode, where nothing moves.
                    if !self.inflight.is_empty() || self.status.at <= self.last_ack_at {
                        break;
                    }
                    let on = self.status.state == "Check";
                    let j = self.job.as_mut().unwrap();
                    if on {
                        j.check_on = true;
                        continue;
                    }
                    j.state = JobState::Stopped;
                    j.finished = Some(Instant::now());
                    let m = format!("Check not started: the controller didn't go into check mode (it says {}).", self.status.state);
                    j.message = Some(m.clone());
                    self.emit(console("error", m.clone()));
                    self.emit(toast("error", m));
                    self.emit_job();
                    return;
                }
                if j.next >= j.lines.len() {
                    break;
                }
                let idx = j.next;
                let line = j.lines[idx].clone();
                if let Special::ToolChange { tool } = line.special {
                    // A tool change at the top of the file, before any move: the bit was already
                    // confirmed when Start was pressed, so don't stop to ask again.
                    let at_top = self.bit_ready && j.lines[..idx].iter().all(|l| !l.text.chars().any(|c| matches!(c, 'X' | 'Y')));
                    if j.check {
                        // Nothing to change in check mode; send the rest of the line.
                    } else if at_top {
                        j.next += 1;
                        j.acked += 1;
                        j.acked_src = line.src;
                        j.tool = tool;
                        let msg = match tool {
                            Some(t) => format!("Tool T{t} at the start of the job: using the bit that is in the spindle."),
                            None => "Tool change at the start of the job: using the bit that is in the spindle.".into(),
                        };
                        self.emit(console("info", msg));
                        continue;
                    } else {
                        // Let everything before the M6 finish, then pause for the user.
                        if !self.drained() {
                            break;
                        }
                        let j = self.job.as_mut().unwrap();
                        j.next += 1;
                        j.acked += 1;
                        j.acked_src = line.src;
                        j.state = JobState::ToolChange;
                        j.tool = tool;
                        j.router_ok = false;
                        j.message = Some(match tool {
                            Some(t) => format!("Bit change: put in T{t}."),
                            None => "Bit change.".into(),
                        });
                        // Bring the spindle to where the bit is easy to reach. Machine
                        // coordinates in the file's own units, so units and offsets stay as the
                        // file left them. The motion mode does not (these are G0): Resume says
                        // the file's own again, see `restate_motion`.
                        let inch = inches_at(&j.lines, idx);
                        let (at, wco) = (self.status.mpos, self.status.wco);
                        // Started right at this change, the bit was never brought down to where
                        // the file has it, so the height comes from the file.
                        let file_z = (j.start_src > 0 && !j.lines[..idx].iter().any(|l| l.src > j.start_src)).then(|| height_at(&j.lines, idx)).flatten();
                        j.left_at = Some([at[0] - wco[0], at[1] - wco[1], file_z.unwrap_or(at[2] - wco[2])]);
                        let park = self.change_park.filter(|_| self.homed).map(|at| self.park_lines(at, inch)).unwrap_or_default();
                        let j = self.job.as_mut().unwrap();
                        let msg = j.message.clone().unwrap();
                        self.emit(console("info", msg.clone()));
                        self.emit(toast("warn", msg));
                        if self.spindle_cmd {
                            // The file left the router running into the bit change.
                            self.queue.push_back(("M5".into(), Origin::Internal));
                            self.emit(console("info", "Router off (M5) for the bit change. It is started again on Resume."));
                        }
                        for l in park {
                            self.queue.push_back((l, Origin::Internal));
                        }
                        self.emit_job();
                        return;
                    }
                }
                if line.text.is_empty() {
                    j.next += 1;
                    j.acked += 1;
                    continue;
                }
                if let Some(t) = j.gated.clone() {
                    if t.len() + 1 > room {
                        break;
                    }
                    j.gated = None;
                    j.next += 1;
                    self.send(t, Origin::Job(idx));
                    continue;
                }
                if line.text.len() + 1 > room {
                    break;
                }
                if j.check && saves(&line.text) {
                    j.next += 1;
                    j.acked += 1;
                    j.acked_src = line.src;
                    j.check_left_out += 1;
                    self.emit(console("info", format!("Line {} ({}) left out of the check: the controller would save it for real.", line.src, line.text)));
                    continue;
                }
                if j.check {
                    j.next += 1;
                    self.send(line.text, Origin::Job(idx));
                    continue;
                }
                let (mut text, notes) = crate::live::apply_all(&self.filters, line.src, &line.text);
                for n in notes {
                    self.emit(console("error", n));
                }
                if let Some(word) = self.job.as_ref().unwrap().restate_motion.filter(|_| leans_on_motion(&text)) {
                    text = format!("{word}{text}");
                }
                if saves(&text) && !self.drained() {
                    // Only once the moves before it are done, so that a Stop during those leaves
                    // the saved zero alone.
                    break;
                }
                if !self.spindle_cmd && !self.job.as_ref().unwrap().router_ok {
                    match self.cuts_with_router_off(&text) {
                        None => break,
                        Some(false) => {}
                        Some(true) => {
                            // Let the moves before it finish, then stop above the stock.
                            if !self.drained() {
                                break;
                            }
                            let j = self.job.as_mut().unwrap();
                            j.state = JobState::Paused;
                            j.router_wait = true;
                            j.message = Some(format!(
                                "Paused above the stock: the router has not been turned on (no M3 before line {}). Turn the router on, then press Resume to cut. Stop ends the job.",
                                line.src
                            ));
                            let m = j.message.clone().unwrap();
                            self.emit(console("error", m.clone()));
                            self.emit(toast("error", m));
                            self.emit_job();
                            return;
                        }
                    }
                }
                match self.gate(&text, Origin::Job(idx)) {
                    Gate::Wait => break,
                    Gate::Send(text) => {
                        if states_motion(&text) {
                            // The controller is back in a motion mode the file chose.
                            self.job.as_mut().unwrap().restate_motion = None;
                        }
                        if text.len() + 1 > self.room() {
                            // Rewritten and longer: the guard has moved on, so keep this text.
                            self.job.as_mut().unwrap().gated = Some(text);
                            break;
                        }
                        self.job.as_mut().unwrap().next += 1;
                        self.send(text, Origin::Job(idx));
                    }
                    Gate::Skip(note) => {
                        if note == crate::guard::HELD_Z {
                            self.emit(console("info", format!("Line {} ({}) {note}.", line.src, line.text)));
                        }
                        let j = self.job.as_mut().unwrap();
                        j.next += 1;
                        j.acked += 1;
                        j.acked_src = line.src;
                    }
                    Gate::Block(r) => {
                        let j = self.job.as_mut().unwrap();
                        // Not sent. Resume skips it; Stop ends the job.
                        j.next += 1;
                        j.acked += 1;
                        j.acked_src = line.src;
                        j.state = JobState::ErrorPaused;
                        j.error_line = Some(line.src);
                        j.message = Some(format!(
                            "Paused: {} It was not sent. Resume skips it, Stop ends the job.",
                            refusal(&format!("line {} ({})", line.src, line.text), &r)
                        ));
                        let m = j.message.clone().unwrap();
                        self.emit(console("error", m.clone()));
                        self.emit(toast("error", m));
                        self.emit_job();
                        return;
                    }
                }
            }
            return;
        }
        if self.job.as_ref().is_some_and(|j| j.state.active() && !j.waiting()) {
            return; // paused/hold/error: send nothing
        }
        // The controller fell back to G54 by itself: back to the work offset in use before
        // anything else that could move or set a zero.
        if let Some(n) = self.wcs_owed() {
            let ready = self.inflight.is_empty() && self.status.at > self.last_ack_at && matches!(self.status.state.as_str(), "Idle" | "Check");
            if ready && !self.reading_settings() {
                let line = format!("G{}", 53 + n);
                self.guard.follow(&line);
                self.send(line, Origin::Internal);
                self.want("$#");
                self.want("$G");
                return;
            }
            let next = self.queue.front().map(|q| &q.0).or_else(|| self.block.as_ref().and_then(|b| b.0.front()));
            if next.is_some_and(|l| !l.starts_with('$')) {
                return;
            }
        }
        // Manual lines, macros: one at a time (send-response), so an error stops what follows.
        if !self.inflight.is_empty() {
            // Jogs may stack up (GRBL plans them) so the machine moves smoothly.
            let only_jogs = self.inflight.iter().all(|f| f.origin == Origin::Jog);
            let next_is_jog = self.queue.front().map(|q| q.1 == Origin::Jog).unwrap_or(false);
            if !(only_jogs && next_is_jog) {
                return;
            }
        }
        if let Some(t) = self.jog_cancel_at {
            let stopped = self.status.at > t && self.status.state != "Jog";
            if stopped || t.elapsed() > Duration::from_millis(1500) {
                self.jog_cancel_at = None;
            } else if self.queue.front().map(|q| q.1 == Origin::Jog).unwrap_or(false) {
                return;
            }
        }
        if self.cancel_owed && self.queue.front().map(|q| q.1 == Origin::Jog).unwrap_or(false) {
            return; // the cancel that's waiting would stop this jog too
        }
        // GRBL refuses G-code while a jog is still moving: wait until it has finished. And after
        // a jog cancel, wait for a status report taken after it (see `send_jog_cancel`).
        let jogging = self.status.state == "Jog" || self.status.at <= self.last_jog_ack || self.status.at <= self.cancel_rt_at + Duration::from_millis(30);
        let next_is_jog = self.queue.front().map(|q| q.1 == Origin::Jog).unwrap_or(false);
        if jogging && !next_is_jog && (self.queue.front().is_some() || self.block.is_some()) {
            return;
        }
        // Right after connecting, the controller's settings come first: until `$22` and
        // `$130-$132` are in, no move can be checked.
        if self.reading_settings() {
            let idle = matches!(self.status.state.as_str(), "Idle" | "Alarm") && self.status.at > self.last_ack_at;
            if idle && self.inflight.is_empty() {
                self.refresh.retain(|q| *q != "$$");
                self.send("$$".into(), Origin::Internal);
            }
            return;
        }
        // A new zero is saved only once the machine stands still (see `saves`).
        let next = self.queue.front().map(|q| &q.0).or_else(|| self.block.as_ref().and_then(|b| b.0.front()));
        if next.is_some_and(|l| saves(l)) && !self.settled() && self.status.state != "Check" {
            return;
        }
        if let Some((line, origin)) = self.queue.front().cloned() {
            if line.len() + 1 <= self.room() {
                match self.gate(&line, origin) {
                    Gate::Wait => {}
                    Gate::Send(l) => {
                        self.queue.pop_front();
                        self.send(l, origin);
                    }
                    Gate::Skip(note) => {
                        self.queue.pop_front();
                        self.emit(console("info", format!("{line}: {note}")));
                    }
                    Gate::Block(r) => {
                        self.queue.pop_front();
                        let m = format!("Not sent: {}", refusal(&line, &r));
                        self.emit(console("error", m.clone()));
                        self.emit(toast("error", m));
                    }
                }
            }
            return;
        }
        if self.block.is_none() {
            // Status queries last, and only while the machine is idle.
            let idle = matches!(self.status.state.as_str(), "Idle" | "Alarm") && self.status.at > self.last_ack_at;
            if idle && self.inflight.is_empty() && !self.refresh.is_empty() {
                let q = self.refresh.remove(0);
                self.send(q.to_string(), Origin::Internal);
            }
            return;
        }
        if let Some((q, _)) = self.block.as_ref() {
            if let Some(line) = q.front().cloned() {
                match self.gate(&line, Origin::Block) {
                    Gate::Wait => {}
                    Gate::Send(l) => {
                        self.block.as_mut().unwrap().0.pop_front();
                        self.send(l, Origin::Block);
                    }
                    Gate::Skip(note) => {
                        self.block.as_mut().unwrap().0.pop_front();
                        self.emit(console("info", format!("{line}: {note}")));
                    }
                    Gate::Block(r) => {
                        let label = self.block.as_ref().map(|b| b.1.clone()).unwrap_or_default();
                        self.block_ended(false);
                        let m = if r == HOME_FIRST || r == HOLD_MSG { format!("{label} not run. {r}") } else { format!("{label} stopped before {}", refusal(&format!("\"{line}\""), &r)) };
                        self.emit(console("error", m.clone()));
                        self.emit(toast("error", m));
                        self.sync_shared();
                    }
                }
            } else {
                let label = self.block.as_ref().unwrap().1.clone();
                self.block = None;
                self.block_ended(true);
                self.emit(console("info", format!("{label} finished")));
                self.sync_shared();
            }
        }
    }

    /// The work offset the controller should be in and isn't: a reset or the end of a program
    /// put it back in G54 while the user works in another one (or, for a job that waits after a
    /// reset, while the job runs in another one). Without this, the next Start or Set zero would use
    /// the wrong zero while the screen still names the right one. None while a job is running:
    /// then it is up to the file.
    fn wcs_owed(&self) -> Option<usize> {
        let n = match self.job.as_ref().filter(|j| j.state.active()) {
            Some(j) if j.free || j.was_reset => wcs_at(&j.lines, j.next, j.wcs),
            Some(_) => return None,
            None => self.wcs_pick?,
        };
        (self.guard.wcs_number() != n).then_some(n)
    }

    /// Just connected: the controller's settings have been asked for and are not in yet.
    fn reading_settings(&self) -> bool {
        !self.settings_read && (self.refresh.contains(&"$$") || self.inflight.iter().any(|f| f.text == "$$"))
    }

    /// Everything sent has been acknowledged and the machine reports Idle since then.
    fn drained(&self) -> bool {
        self.inflight.is_empty() && self.status.at > self.last_ack_at && self.at_idle()
    }

    fn job_tick(&mut self) {
        let drained = self.drained();
        let state_now = self.status.state.clone();
        let stop_done = self.job.as_ref().and_then(|j| j.stop_requested).is_some_and(|t| self.stop_done(t));
        let Some(j) = self.job.as_mut() else { return };

        // Stop sequence: wait for the hold to finish decelerating, then reset.
        if j.stop_requested.is_some() {
            if stop_done {
                j.stop_requested = None;
                j.message = Some("Stopped.".into());
                self.inflight.clear();
                self.inflight_bytes = 0;
                self.write_rt(rt::SOFT_RESET);
                self.quiet_until = Instant::now() + Duration::from_millis(300);
                self.emit(console("info", "Job stopped (feed hold, then reset)."));
                self.emit_job();
            }
            return;
        }

        // Pause with the router off: the spindle may only be stopped once the hold is complete.
        if j.park_spindle && matches!(j.state, JobState::Paused | JobState::Hold | JobState::ErrorPaused) && state_now == "Hold" && self.status.sub_state == Some(0) {
            j.park_spindle = false;
            j.spindle_parked = true;
            self.write_rt(rt::SPINDLE_STOP);
            self.emit(console("info", "Paused: router off."));
            return;
        }
        if let Some(t) = j.resume_at {
            if Instant::now() >= t {
                j.resume_at = None;
                j.message = None;
                j.hold_check_after = Instant::now() + Duration::from_millis(400);
                self.write_rt(rt::CYCLE_START);
                self.emit_job();
            }
            return;
        }

        match j.state {
            JobState::Running => {
                // Machine paused itself (M0, hold button, door): show it as a hold.
                if matches!(state_now.as_str(), "Hold" | "Door") && !j.check && self.release_owed.is_none() && self.status.at > j.hold_check_after {
                    j.state = JobState::Hold;
                    if self.status.pins.contains('H') {
                        // The controller's own hold input tripped (Pn:H); RouterCraft sent nothing.
                        let msg = "The controller's hold input tripped by itself (RouterCraft did not pause). This usually happens a few seconds after the router turns on: check the router switch, the BitRunner and its cords, or electrical noise. Press Resume to continue, Stop to end.";
                        j.message = Some(msg.into());
                        self.emit(console("warn", msg.to_string()));
                        self.emit(toast("warn", msg.to_string()));
                    } else {
                        j.message = Some("The machine paused (M0 or the hold button). Press Resume to continue.".into());
                    }
                    self.emit_job();
                    return;
                }
                let done_sending = j.preamble.is_empty() && j.next >= j.lines.len();
                let idle_ok = if j.check { self.inflight.is_empty() && self.status.at > self.last_ack_at } else { drained };
                if done_sending && idle_ok {
                    j.state = JobState::Done;
                    j.finished = Some(Instant::now());
                    let el = j.started.map(|s| s.elapsed().as_secs()).unwrap_or(0);
                    let msg = if j.check {
                        let mut m = if j.check_errors.is_empty() {
                            "Check passed: GRBL accepted every line.".to_string()
                        } else {
                            let list: Vec<String> = j.check_errors.iter().take(8).map(|(l, c)| format!("line {l} (error:{c})")).collect();
                            format!("Check found {}: {}", counted(j.check_errors.len(), "problem"), list.join(", "))
                        };
                        if j.check_left_out > 0 {
                            m += &format!(" Left out: {} setting a saved zero, or the check would have changed yours.", counted(j.check_left_out, "line"));
                        }
                        m
                    } else {
                        format!("Job finished in {}m {:02}s.", el / 60, el % 60)
                    };
                    j.message = Some(msg.clone());
                    let was_check = j.check;
                    let ok = !was_check || j.check_errors.is_empty();
                    // The file may have ended in modes or a work offset of its own.
                    self.want("$#");
                    self.want("$G");
                    self.emit(console("info", msg.clone()));
                    self.emit(toast(if ok { "info" } else { "warn" }, msg));
                    if was_check {
                        // Leave check mode (GRBL resets itself when it does).
                        self.queue.push_back(("$C".into(), Origin::Internal));
                    }
                    self.emit_job();
                }
            }
            JobState::Hold => {
                if state_now == "Run" || (state_now == "Idle" && self.status.at > j.hold_check_after) {
                    j.state = JobState::Running;
                    j.message = None;
                    self.emit_job();
                }
            }
            _ => {}
        }
    }

    // ----- incoming lines -----------------------------------------------------------------------

    fn on_line(&mut self, line: &str) {
        let resp = parse_line(line);
        match resp {
            Response::Ok => self.on_ack(None),
            Response::Error(code) => self.on_ack(Some(code)),
            Response::Status(s) => self.on_status(s),
            Response::Welcome(text) => {
                self.emit(console("recv", text.clone()));
                if let Some((a, b)) = grbl_version(&text).filter(|v| *v < (1, 1)) {
                    self.drop_link(Some(format!("This controller runs GRBL {a}.{b}. {TOO_OLD}")));
                    return;
                }
                self.inflight.clear();
                self.inflight_bytes = 0;
                self.queue.retain(|q| q.1 == Origin::Internal);
                self.block_ended(false);
                self.quiet_until = Instant::now() + Duration::from_millis(300);
                self.locked = false;
                // Never later than this: homing must not start long after the press.
                if let Some((_, line)) = self.after_reset.take().filter(|(t, _)| t.elapsed() < Duration::from_secs(5)) {
                    self.queue.push_back((line, Origin::Mdi));
                }
                // RouterCraft's own reset, at the end of stopping a move of the user's own.
                let ours = self.halt_reset.take().is_some_and(|t| t.elapsed() < Duration::from_secs(5));
                if let Some(j) = self.job.as_mut().filter(|j| j.state.active() && j.stop_requested.is_none() && !j.free) {
                    let shifted = zero_shift(&j.lines, j.next);
                    if ours && j.state == JobState::ToolChange && shifted.is_none() {
                        // The job waits at a bit change and carries on from there: Resume says
                        // its modes, router and coolant again.
                        j.was_reset = true;
                    } else {
                        j.state = JobState::Stopped;
                        j.finished = Some(Instant::now());
                        let m = match shifted.filter(|_| ours) {
                            // A zero set with G92 (or a tool length offset) is gone after a reset.
                            Some((src, text)) => format!("The job can't carry on after that stop: line {src} ({text}) set a zero that stopping the move cleared. Start it from the top."),
                            None => "The controller reset. The job was stopped.".to_string(),
                        };
                        j.message = Some(if ours { m.clone() } else { "Stopped: the controller reset.".into() });
                        self.emit(toast("error", m));
                    }
                }
                self.guard.reset();
                self.spindle_cmd = false;
                self.reset_check = true;
                self.firmware = Some(text.clone());
                if self.connecting.take().is_some() || !self.connected {
                    self.connected = true;
                    self.emit(Event::Connection {
                        state: "connected",
                        port: self.port_name.clone(),
                        firmware: Some(text),
                        error: None,
                    });
                    for q in ["$$", "$#", "$G"] {
                        self.want(q);
                    }
                } else {
                    // Its modes are back to what it starts with; the screen should say so.
                    self.want("$G");
                }
                if self.job.is_some() {
                    self.emit_job();
                }
                self.sync_shared();
            }
            Response::Alarm(code) => {
                let text = alarm_text(code, !self.no_home());
                self.emit(console("alarm", format!("ALARM:{code} {text}")));
                self.emit(Event::Alarm { code, text: text.clone() });
                self.guard.lose_position();
                self.locked = needs_reset(code);
                self.soft_limited = code == 2;
                if loses_position(code) && self.homed {
                    self.homed = false;
                    self.emit_safety();
                }
                // GRBL 1.1 says nothing more after a limit, so its last report (Run, say) would
                // stand on the screen, with no way out offered.
                self.status.state = "Alarm".into();
                self.status.sub_state = None;
                self.status.at = Instant::now();
                self.idle_since = None;
                self.sync_shared();
                self.emit_status();
                // GRBL flushes its buffers on alarm.
                self.inflight.clear();
                self.inflight_bytes = 0;
                self.queue.clear();
                self.block_ended(false);
                if let Some(j) = &mut self.job {
                    if j.state.active() {
                        j.state = JobState::Stopped;
                        j.message = Some(format!("Stopped by ALARM:{code}. {text}"));
                        j.finished = Some(Instant::now());
                        j.stop_requested = None;
                        self.emit_job();
                    }
                }
                self.sync_shared();
            }
            Response::Msg(m) => {
                self.locked |= m == "Reset to continue";
                self.emit(console("msg", m))
            }
            Response::Modal(text) => {
                let wcs = text.split(' ').find(|w| w.starts_with("G5") && w.len() == 3).unwrap_or("G54").to_string();
                let units = if text.split(' ').any(|w| w == "G20") { "G20" } else { "G21" }.to_string();
                self.emit(console("recv", format!("[GC:{text}]")));
                self.guard.set_modal(&text);
                self.wcs_pick.get_or_insert(self.guard.wcs_number());
                self.emit(Event::Modal { text, wcs, units });
            }
            Response::Probe(pos, ok) => {
                let pos = self.to_mm3(pos);
                if self.in_offsets_dump {
                    self.offsets.insert("PRB".into(), serde_json::json!(pos));
                    self.offsets.insert("prb_ok".into(), serde_json::json!(ok));
                    self.in_offsets_dump = false;
                    self.guard.set_table(self.offset_table());
                    self.emit(Event::Offsets { values: self.offsets.clone() });
                } else {
                    self.emit(console("recv", line.to_string()));
                    self.emit(Event::Probe { pos, ok });
                }
                self.shared.lock().unwrap().last_probe = Some((pos, ok));
            }
            Response::Offset(key, vals) => {
                self.in_offsets_dump = true;
                let vals: Vec<f64> = vals.into_iter().map(|v| if self.inches { v * 25.4 } else { v }).collect();
                let v = if key == "TLO" { serde_json::json!(vals.first().copied().unwrap_or(0.0)) } else { serde_json::json!(vals) };
                self.offsets.insert(key, v);
            }
            Response::Setting(k, v) => {
                if k == "$13" {
                    self.inches = v.trim() == "1";
                }
                self.settings.insert(k, v);
            }
            Response::Bracket(k, v) => {
                if k == "OPT" && v.split(',').next().is_some_and(|o| o.contains('Z')) && !self.origin_at_home {
                    self.origin_at_home = true;
                    self.guard.lose_position();
                    self.emit_safety();
                    self.sync_shared();
                }
                self.emit(console("recv", format!("[{k}:{v}]")))
            }
            Response::Other(t) => self.emit(console("recv", t)),
        }
    }

    fn on_ack(&mut self, error: Option<u32>) {
        self.last_ack_at = Instant::now();
        if self.inflight.front().is_some_and(|f| can_move(&f.text)) {
            self.last_move_ack = self.last_ack_at;
        }
        let Some(f) = self.inflight.pop_front() else {
            return; // stray ack after a reset: nothing to free
        };
        self.inflight_bytes = self.inflight_bytes.saturating_sub(f.len);
        if f.nudged.is_some() {
            self.emit(console("info", format!("The controller is reading commands again: {} was answered.", f.text)));
        }
        if f.text == "$$" {
            self.settings_read = true;
            if (0..3).any(|i| self.home_low(i)) && !self.origin_at_home {
                // Some axis homes at its low end. How this controller counts there is in `$I`.
                self.want("$I");
            }
            self.emit(Event::Settings { values: self.settings.clone() });
            self.emit_safety();
            self.sync_shared();
        }
        if error.is_none() {
            self.zero_was_set(&f.text);
        }
        if error.is_none() && f.text.starts_with("$H") {
            self.homed = true;
            self.guard.lose_position();
            self.emit_safety();
        }
        if let Some(code) = error {
            let why = error_text(code);
            match f.origin {
                Origin::Job(idx) => {
                    let Some(j) = self.job.as_mut() else { return };
                    let src = j.lines.get(idx).map(|l| l.src).unwrap_or(0);
                    j.acked += 1;
                    j.acked_src = src;
                    if j.check {
                        j.check_errors.push((src, code));
                        self.emit(console("error", format!("line {src}: {} -> error:{code} {why}", f.text)));
                    } else if j.stop_requested.is_none() && j.state.active() {
                        // Stop feeding GRBL and hold the machine until the user decides.
                        self.write_rt(rt::FEED_HOLD);
                        let j = self.job.as_mut().unwrap();
                        j.state = JobState::ErrorPaused;
                        j.error_line = Some(src);
                        j.message = Some(format!(
                            "Paused: GRBL rejected line {src} ({}): error:{code} {why} Resume skips that line, Stop ends the job.",
                            f.text
                        ));
                        let m = j.message.clone().unwrap();
                        self.emit(console("error", m.clone()));
                        self.emit(toast("error", m));
                        self.emit_job();
                    }
                }
                Origin::Block => {
                    let label = self.block.as_ref().map(|b| b.1.clone()).unwrap_or_default();
                    self.block_ended(false);
                    self.emit(console("error", format!("{} -> error:{code} {why}", f.text)));
                    self.emit(toast("error", format!("{label} stopped at \"{}\": {why}", f.text)));
                    self.sync_shared();
                }
                Origin::Preamble => {
                    // One of the lines that put the bit back over its place (or switch check
                    // mode on) was refused. Carrying on without it could cut in the wrong
                    // place, so the job ends here.
                    let mut hold = false;
                    if let Some(j) = self.job.as_mut().filter(|j| j.state.active() && j.stop_requested.is_none()) {
                        j.preamble.clear();
                        j.state = JobState::Stopped;
                        j.finished = Some(Instant::now());
                        let m = if j.check {
                            format!("Check not started: the controller refused check mode (error:{code} {why})")
                        } else {
                            hold = true;
                            j.stop_requested = Some(Instant::now());
                            format!("Stopped before cutting: the controller refused \"{}\" (error:{code} {why})", f.text)
                        };
                        j.message = Some(m.clone());
                        self.emit(toast("error", m));
                    }
                    if hold {
                        self.write_rt(rt::FEED_HOLD);
                    }
                    self.emit(console("error", format!("{} -> error:{code} {why}", f.text)));
                    self.emit_job();
                }
                Origin::Jog if code == 15 && !self.homed => {
                    self.emit(console("error", format!("{} -> error:{code} {why}", f.text)));
                    let m = "Jog refused: the controller restarted and thinks it is sitting at home, so it won't jog toward home. Press Home: it raises Z first, finds the corner, and your work zero comes back exactly.";
                    self.emit(toast("error", m));
                }
                _ => {
                    self.emit(console("error", format!("{} -> error:{code} {why}", f.text)));
                    if f.origin != Origin::Internal {
                        self.emit(toast("error", format!("{}: {why}", f.text)));
                    }
                }
            }
            return;
        }
        match f.origin {
            Origin::Jog => self.last_jog_ack = Instant::now(),
            Origin::Job(idx) => {
                if let Some(j) = self.job.as_mut() {
                    j.acked += 1;
                    j.acked_src = j.lines.get(idx).map(|l| l.src).unwrap_or(j.acked_src);
                }
            }
            Origin::Mdi | Origin::Block => {
                self.emit(console("ok", format!("{} ok", f.text)));
                // After commands that change offsets/modes, refresh what the UI shows.
                let t = &f.text;
                if let Some(n) = picks_wcs(t) {
                    self.wcs_pick = Some(n);
                }
                if t.starts_with("G10") || t.starts_with("G92") || t.contains("G5") || t.starts_with("$H") || t.starts_with("G28.1") || t.starts_with("G30.1") {
                    self.want("$#");
                    self.want("$G");
                }
                if t.starts_with('$') && t.contains('=') && !t.starts_with("$J=") {
                    self.want("$$");
                }
            }
            _ => {}
        }
    }

    /// G54..G59, G92, TLO, G28, G30 from the last `$#` (mm).
    fn offset_table(&self) -> Option<Table> {
        let v3 = |k: &str| -> Option<[f64; 3]> {
            let a = self.offsets.get(k)?.as_array()?;
            Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
        };
        let mut wcs = [[0.0; 3]; 6];
        for (i, k) in ["G54", "G55", "G56", "G57", "G58", "G59"].iter().enumerate() {
            wcs[i] = v3(k)?;
        }
        Some(Table {
            wcs,
            g92: v3("G92")?,
            tlo: self.offsets.get("TLO").and_then(|v| v.as_f64()).unwrap_or(0.0),
            g28: v3("G28")?,
            g30: v3("G30")?,
        })
    }

    fn to_mm3(&self, v: [f64; 3]) -> [f64; 3] {
        if self.inches {
            [v[0] * 25.4, v[1] * 25.4, v[2] * 25.4]
        } else {
            v
        }
    }

    fn on_status(&mut self, s: crate::protocol::StatusReport) {
        if self.connecting.is_some() {
            if s.state.contains(',') {
                // "<Idle,MPos:...": how GRBL 0.9 says it.
                self.drop_link(Some(format!("This controller answers like GRBL 0.9. {TOO_OLD}")));
                return;
            }
            // Some controllers don't print a banner on open; a status report is proof of life.
            self.connecting = None;
            self.connected = true;
            self.emit(Event::Connection { state: "connected", port: self.port_name.clone(), firmware: self.firmware.clone(), error: None });
            for q in ["$$", "$#", "$G"] {
                self.want(q);
            }
        }
        if let Some(w) = s.wco {
            self.status.wco = self.to_mm3(w);
        }
        if let Some(m) = s.mpos {
            self.status.mpos = self.to_mm3(m);
        } else if let Some(w) = s.wpos {
            let w = self.to_mm3(w);
            let c = self.status.wco;
            self.status.mpos = [w[0] + c[0], w[1] + c[1], w[2] + c[2]];
        }
        if let Some(f) = s.feed {
            self.status.feed = if self.inches { f * 25.4 } else { f };
        }
        if let Some(sp) = s.spindle {
            self.status.spindle = sp;
        }
        if let Some(o) = s.ov {
            self.status.ov = o;
        }
        self.watch_for_restart(s.wco.is_some());
        self.status.pins = s.pins.unwrap_or_default();
        let probe_now = self.status.pins.contains('P');
        let pressed = probe_now && !self.probe_pin_was;
        self.probe_pin_was = probe_now;
        if pressed && self.bitsetter_can_pause() && self.handle(Op::Pause { spindle_off: false }).is_ok() {
            let m = "Paused: the BitSetter button was pressed. Press Resume to carry on.";
            self.emit(console("info", m));
            self.emit(toast("info", m));
        }
        let by_hand = probe_now && s.state == "Idle" && self.block.is_none() && self.inflight.is_empty() && self.queue.is_empty();
        self.status.buffer = s.buffer;
        if let Some(b) = s.buffer {
            self.rx_free_max = self.rx_free_max.max(b[1]);
            self.plan_free_max = self.plan_free_max.max(b[0]);
        }
        // GRBL 1.1 answers no questions while it homes. Its last answer, Alarm or Idle, would
        // stand on the screen the whole time, and take the Stop button away: so the state is
        // Home from the moment `$H` goes out (see `send`). An answer that was already on its way
        // then doesn't change that. A run of them does: it isn't homing (any more).
        let homing = self.inflight.iter().any(|f| f.text.starts_with("$H"));
        self.home_denied = if homing && s.state != "Home" { self.home_denied + 1 } else { 0 };
        self.status.state = if homing && self.home_denied < 4 { "Home".into() } else { s.state };
        self.status.sub_state = s.sub_state;
        self.status.at = Instant::now();
        if self.status.state == "Idle" {
            self.idle_since.get_or_insert(self.status.at);
        } else {
            self.idle_since = None;
        }
        self.emit_status();
        {
            let mut sh = self.shared.lock().unwrap();
            sh.state = self.status.state.clone();
            sh.mpos = self.status.mpos;
            sh.wco = self.status.wco;
            sh.pins.clone_from(&self.status.pins);
            if by_hand {
                sh.probe_seen = Some(self.status.at);
            }
        }
        self.position_memory();
    }

    /// A controller that restarts (switched off and on, or the USB port opened, on many boards)
    /// says it is at 0,0,0 wherever the bit stands, while the work zero is kept in its memory.
    /// Homing puts the two back together. A machine that can't home has to have its zero set
    /// again, axis by axis, before a job may start: see `start_job`.
    fn watch_for_restart(&mut self, wco_known: bool) {
        let at0 = |p: [f64; 3]| p.iter().all(|v| v.abs() < 0.001);
        let before = self.last_mpos.replace(self.status.mpos);
        if self.reset_check || before.is_none() {
            // At 0,0,0 before and after: wherever that is, it is still the same spot.
            self.woke_at_zero = at0(self.status.mpos) && !before.is_some_and(at0);
            if let (true, Some(j)) = (self.woke_at_zero, self.job.as_mut().filter(|j| j.state.active())) {
                // Paused and freed to jog, say: there is no way back to the cut from here.
                j.state = JobState::Stopped;
                j.free = false;
                j.finished = Some(Instant::now());
                let m = "Stopped: the controller restarted and lost its position.";
                j.message = Some(m.into());
                self.emit(toast("error", m));
                self.emit_job();
            }
        }
        if self.woke_at_zero && wco_known {
            self.woke_at_zero = false;
            self.restarts += 1;
            self.sync_shared();
            self.zero_stale = self.status.wco.map(|v| v.abs() > 0.0005);
            self.emit_safety();
        }
    }

    /// Setting a zero makes that axis right again (see `watch_for_restart`). After a restart and
    /// homing, a new X or Y zero also means that the user has moved on from the old place.
    fn zero_was_set(&mut self, line: &str) {
        let shown = self.homed && self.recover.is_some();
        if (self.zero_stale == [false; 3] && !shown) || line.starts_with('$') {
            return;
        }
        let ws = crate::job::words(line);
        let num = |l: char| ws.iter().filter(move |w| w.0 == l).filter_map(|w| w.1.parse::<f64>().ok());
        let p = num('P').next().unwrap_or(0.0);
        let offset = num('G').any(|g| g == 92.0) || (num('G').any(|g| g == 10.0) && num('L').any(|l| l == 2.0 || l == 20.0) && (p == 0.0 || p == self.guard.wcs_number() as f64));
        if !offset {
            return;
        }
        let was = self.zero_stale;
        for (i, a) in ['X', 'Y', 'Z'].into_iter().enumerate() {
            if num(a).next().is_some() {
                self.zero_stale[i] = false;
            }
        }
        if shown && (num('X').next().is_some() || num('Y').next().is_some()) {
            self.recovered();
        } else if was != self.zero_stale {
            self.emit_safety();
        }
    }

    /// The place from before a controller restart is of no more use.
    fn recovered(&mut self) {
        if self.recover.take().is_some() {
            self.save_position();
            self.emit_safety();
        }
    }

    /// Keeps "homed" honest across resets and across sessions.
    ///
    /// GRBL keeps its machine position for as long as it isn't hardware-reset or powered off,
    /// and a soft reset from Idle keeps it too. So if RouterCraft reconnects and the controller is
    /// Idle at exactly the position RouterCraft last saw while homed, nothing was lost and there is
    /// no need to home again. A controller that did restart comes up locked (Alarm) at 0,0,0,
    /// never matches, and has to home: GRBL 1.1 has no command to set a machine position.
    fn position_memory(&mut self) {
        let near = |a: [f64; 3], b: [f64; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 0.02);
        let state = self.status.state.split(':').next().unwrap_or("").to_string();
        let mpos = self.status.mpos;
        if self.reset_check {
            self.reset_check = false;
            // It stays in Alarm through the reset after a soft limit, and still knows where it is.
            let kept = std::mem::take(&mut self.soft_limited) && !near(mpos, [0.0; 3]);
            if state == "Alarm" && self.homed && !kept {
                self.homed = false;
                self.emit_safety();
                self.sync_shared();
            }
        }
        if self.restore_check && self.connected {
            self.saved = self.pos_file.as_ref().and_then(|f| SavedPos::load(f));
            let ok = self.saved.as_ref().is_some_and(|s| {
                s.homed
                    && state == "Idle"
                    && Some(&s.port) == self.port_name.as_ref()
                    && now_ms().saturating_sub(s.at_ms) < 24 * 3600 * 1000
                    && near(s.mpos, mpos)
                    && !near(mpos, [0.0; 3])
            });
            // No match can also mean the numbers are inches. `$13` tells, a moment from now.
            self.restore_check = !ok && self.reading_settings();
            if self.restore_check {
                return;
            }
            if ok && !self.homed {
                self.homed = true;
                self.guard.lose_position();
                self.emit(console("info", "The controller kept its position from last time, so there is no need to home again.".to_string()));
                self.emit_safety();
                self.sync_shared();
            } else if !ok && !self.homed && self.last_homed.is_none() && self.recover.is_none() {
                // Fresh start of RouterCraft: describe where the machine was last time, if recent.
                let week = 7 * 24 * 3600 * 1000;
                self.recover = self.saved.as_ref().and_then(|s| {
                    if Some(&s.port) != self.port_name.as_ref() || now_ms().saturating_sub(s.at_ms) > week {
                        return None;
                    }
                    s.lost.clone().or_else(|| {
                        s.homed.then(|| Recover { mpos: s.mpos, wco: s.wco, moving: false, job: None, line: None, at_ms: s.at_ms })
                    })
                });
                if self.recover.is_some() {
                    self.recover_announce();
                }
            }
        }
        // Remember the last good spot while homed; the moment "homed" is lost, that becomes
        // the position to recover.
        if self.homed && state != "Alarm" && self.connected {
            let job = self.job.as_ref().filter(|j| j.state.active() && !j.check);
            let r = Recover {
                mpos,
                wco: Some(self.status.wco),
                moving: state != "Idle" || job.is_some(),
                job: job.map(|j| j.name.clone()),
                line: job.map(|j| j.acked_src),
                at_ms: now_ms(),
            };
            self.last_homed = Some(r);
        } else if !self.homed {
            if let Some(r) = self.last_homed.take() {
                if !near(r.mpos, [0.0; 3]) || r.job.is_some() {
                    self.recover = Some(r);
                    self.recover_announce();
                }
            }
        }
        if !self.connected || self.pos_file.is_none() {
            return;
        }
        // Save when the machine comes to rest somewhere new, or the moment position is lost.
        let changed = match &self.saved {
            Some(s) => {
                s.homed != self.homed
                    || s.lost != self.recover
                    || (state == "Idle" && (0..3).any(|i| (s.mpos[i] - mpos[i]).abs() > 0.001))
            }
            None => state == "Idle",
        };
        if changed && (state == "Idle" || !self.homed) {
            self.save_position();
        }
    }

    fn save_position(&mut self) {
        let Some(f) = self.pos_file.clone() else { return };
        let s = SavedPos {
            port: self.port_name.clone().unwrap_or_default(),
            mpos: self.status.mpos,
            homed: self.homed,
            at_ms: now_ms(),
            wco: Some(self.status.wco),
            lost: self.recover.clone(),
        };
        s.save(&f);
        self.saved = Some(s);
    }

    fn recover_announce(&mut self) {
        if let Some(r) = &self.recover {
            let at = format!("X{:.2} Y{:.2} Z{:.2}", r.mpos[0], r.mpos[1], r.mpos[2]);
            let m = match (&r.job, r.line) {
                (Some(j), Some(l)) => format!("The controller restarted and lost its position during {j} (near line {l}). Last machine position {at} mm. Home to get it back; your work zero is kept."),
                _ => format!("The controller restarted and lost its position. Last machine position {at} mm. Home to get it back; your work zero is kept."),
            };
            self.emit(console("info", m));
        }
        self.emit_safety();
    }

    fn emit_status(&self) {
        let s = &self.status;
        let wpos = [s.mpos[0] - s.wco[0], s.mpos[1] - s.wco[1], s.mpos[2] - s.wco[2]];
        self.emit(Event::Status {
            state: s.state.clone(),
            sub_state: s.sub_state,
            mpos: s.mpos,
            wpos,
            wco: s.wco,
            feed: s.feed,
            spindle: s.spindle,
            ov: s.ov,
            pins: s.pins.clone(),
            buffer: s.buffer,
        });
    }

    fn emit_job(&mut self) {
        self.last_job_event = Instant::now();
        if let Some(j) = self.job.as_mut() {
            if j.state == JobState::Running {
                j.run_ms += j.run_mark.elapsed().as_secs_f64() * 1000.0;
            }
            j.run_mark = Instant::now();
        }
        let ev = match &self.job {
            None => JobEvent {
                state: "none",
                name: None,
                total: 0,
                sent: 0,
                acked: 0,
                elapsed_ms: 0,
                remaining_ms: None,
                message: None,
                error_line: None,
                src_line: 0,
                tool: None,
                check_mode: false,
                free: false,
            },
            Some(j) => {
                let elapsed = match (j.started, j.finished) {
                    (Some(s), Some(f)) => f.duration_since(s),
                    (Some(s), None) => s.elapsed(),
                    _ => Duration::ZERO,
                };
                let total = j.lines.len();
                let frac = if total > 0 { j.acked as f64 / total as f64 } else { 0.0 };
                let remaining = if let (Some(est), false) = (&j.est, j.check) {
                    if j.state.active() {
                        // Time left by the planner estimate from the line we're on, nudged by
                        // how this run has gone so far (feed override, slow corners).
                        let left = est.remaining_after(j.acked_src) as f64;
                        let done = est.between(j.start_src, j.acked_src) as f64;
                        let k = if done > 20_000.0 && j.run_ms > 0.0 { (j.run_ms / done).clamp(0.6, 2.5) } else { 1.0 };
                        Some((left * k) as u64)
                    } else if j.state == JobState::Loaded {
                        Some(est.total_ms)
                    } else {
                        None
                    }
                } else if j.state.active() {
                    if frac > 0.05 {
                        Some((elapsed.as_millis() as f64 * (1.0 - frac) / frac) as u64)
                    } else {
                        j.est_ms.map(|e| (e as f64 * (1.0 - frac)) as u64)
                    }
                } else if j.state == JobState::Loaded {
                    j.est_ms
                } else {
                    None
                };
                JobEvent {
                    state: j.state.as_str(),
                    name: Some(j.name.clone()),
                    total,
                    sent: j.next,
                    acked: j.acked,
                    elapsed_ms: elapsed.as_millis() as u64,
                    remaining_ms: remaining,
                    message: j.message.clone(),
                    error_line: j.error_line,
                    src_line: j.acked_src,
                    tool: j.tool,
                    check_mode: j.check,
                    free: j.free,
                }
            }
        };
        self.emit(Event::Job(ev));
        self.sync_shared();
    }

    fn want(&mut self, q: &'static str) {
        if !self.refresh.contains(&q) {
            self.refresh.push(q);
        }
    }

    /// A macro/tool block ended (ok = ran every line without error).
    fn block_ended(&mut self, ok: bool) {
        if self.block.take().is_some() || ok {
            let mut sh = self.shared.lock().unwrap();
            sh.blocks_done += 1;
            sh.last_block_ok = ok;
        }
    }

    fn sync_shared(&self) {
        let mut sh = self.shared.lock().unwrap();
        sh.connected = self.connected;
        sh.port = self.port_name.clone();
        sh.state = self.status.state.clone();
        sh.settings = self.settings.clone();
        sh.travel = [self.travel(0), self.travel(1), self.travel(2)];
        sh.range = [0, 1, 2].map(|i| self.range(i));
        sh.home_low = [0, 1, 2].map(|i| self.home_low(i));
        sh.no_home = self.no_home();
        sh.place = self.place();
        sh.job_state = self.job.as_ref().map(|j| j.state).unwrap_or(JobState::None);
        sh.job_name = self.job.as_ref().map(|j| j.name.clone());
        sh.job_acked_src = self.job.as_ref().map(|j| j.acked_src).unwrap_or(0);
        sh.block_running = self.block.is_some();
    }
}
