//! The simulated controller: GRBL's serial RX buffer, protocol loop, G-code interpreter,
//! planner and stepper, advanced in simulated time.
//!
//! [`Sim`] is single threaded and deterministic. `lib.rs` drives it from a worker thread
//! using the wall clock; the unit tests at the bottom drive it directly with
//! [`Sim::advance`] and [`Sim::pump`].
//!
//! # How a line flows through
//!
//! 1. [`Sim::receive`] gets bytes from the host. Realtime bytes (`?`, `!`, `~`, 0x18, and
//!    everything >= 0x80) are acted on at once, even in the middle of a line. Other bytes go
//!    into the 128-byte RX buffer; a byte that does not fit is dropped and counted as an
//!    overflow (a correct sender never causes one).
//! 2. [`Sim::pump`] takes one complete line out of the RX buffer, the way GRBL's protocol
//!    loop does, and interprets it. Errors are answered immediately (`error:N`) and change
//!    nothing. A valid line becomes a short list of [`Action`]s (sync, move, dwell, ...) and
//!    the line's `ok` is owed until all of them have run.
//! 3. Actions run in order. A move waits for a free planner slot (that is what delays the
//!    `ok` while the 15-block planner is full); a sync waits for the planner to drain
//!    (spindle, coolant, dwell, M0, probing). While a line is still running no further line
//!    is read from the RX buffer, exactly like GRBL blocking inside `plan_buffer_line`.
//! 4. [`Sim::advance`] moves the machine along the front planner block at the block's rate
//!    times the active override, and finishes timed work (homing, dwell).

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::gcode::{
    self, err, Coolant, Motion, NonModal, Plane, ProbeKind, Spindle, Stop, ToolOffset, Words,
    MM_PER_INCH,
};
use crate::motion::{arc_points, lerp, BlockKind, MotionBlock, ProbeRegion};
use crate::settings::Settings;
use crate::{SimOptions, StatsInner};

/// GRBL's serial receive buffer size, bytes.
pub const RX_BUFFER_SIZE: usize = 128;
/// Planner blocks GRBL reports as available when empty (`Bf:15,...`).
pub const PLANNER_BLOCKS: usize = 15;
/// Longest line GRBL accepts after cleaning (its line buffer is 80 bytes with terminator).
const MAX_LINE_LEN: usize = 79;
/// Feed and spindle overrides are clamped to this range, percent.
const OVERRIDE_RANGE: (u32, u32) = (10, 200);
/// After a report that includes `WCO:`, this many reports go without it.
const WCO_REFRESH: u32 = 9;
/// After a report that includes `Ov:`, this many reports go without it.
const OV_REFRESH: u32 = 19;

const BANNER: &str = "\r\nGrbl 1.1h ['$' for help]\r\n";
const MSG_ALARM_LOCK: &str = "[MSG:'$H'|'$X' to unlock]";

/// Machine state as shown in a status report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Idle,
    Run,
    Hold,
    Jog,
    Alarm,
    Home,
    Check,
    Door,
}

impl State {
    fn report_name(self) -> &'static str {
        match self {
            State::Idle => "Idle",
            State::Run => "Run",
            State::Hold => "Hold:0", // see `status_report` for a hold that is still slowing down
            State::Jog => "Jog",
            State::Alarm => "Alarm",
            State::Home => "Home",
            State::Check => "Check",
            State::Door => "Door:0",
        }
    }
}

/// GRBL's `gc_state`: the interpreter's modal state, its idea of position (the end of the
/// last planned move, which runs ahead of the real machine), and the offsets.
#[derive(Clone, Debug)]
struct Parser {
    motion: Motion,
    plane: Plane,
    inches: bool,
    incremental: bool,
    inverse_time: bool,
    /// Active work coordinate system, 0..5 = G54..G59.
    wcs: usize,
    spindle: Spindle,
    spindle_speed: f64,
    mist: bool,
    flood: bool,
    /// mm/min in G94; the inverse-time value in G93.
    feed: f64,
    tool: u32,
    /// Machine coordinates, mm.
    pos: [f64; 3],
    g92: [f64; 3],
    /// G43.1 dynamic tool length offset (Z), mm.
    tlo: f64,
    /// G54..G59 offsets: kept across soft reset (GRBL stores them in EEPROM).
    coords: [[f64; 3]; 6],
    /// G28 / G30 stored positions, machine coordinates (EEPROM).
    g28: [f64; 3],
    g30: [f64; 3],
}

impl Parser {
    fn new(pos: [f64; 3]) -> Self {
        Parser {
            motion: Motion::Rapid,
            plane: Plane::XY,
            inches: false,
            incremental: false,
            inverse_time: false,
            wcs: 0,
            spindle: Spindle::Off,
            spindle_speed: 0.0,
            mist: false,
            flood: false,
            feed: 0.0,
            tool: 0,
            pos,
            g92: [0.0; 3],
            tlo: 0.0,
            coords: [[0.0; 3]; 6],
            g28: [0.0; 3],
            g30: [0.0; 3],
        }
    }

    /// Soft reset: modal state back to defaults and G92/TLO cleared, stored offsets kept.
    fn reset(&mut self, pos: [f64; 3]) {
        let mut fresh = Parser::new(pos);
        fresh.coords = self.coords;
        fresh.g28 = self.g28;
        fresh.g30 = self.g30;
        *self = fresh;
    }

    /// Work coordinate offset: active WCS + G92 + tool length offset.
    fn wco(&self) -> [f64; 3] {
        let c = self.coords[self.wcs];
        [
            c[0] + self.g92[0],
            c[1] + self.g92[1],
            c[2] + self.g92[2] + self.tlo,
        ]
    }

    /// Target of a move in machine coordinates. Axes without a word stay where they are.
    fn target(&self, axes: &[Option<f64>; 3], machine_coords: bool) -> [f64; 3] {
        let scale = if self.inches { MM_PER_INCH } else { 1.0 };
        let wco = self.wco();
        let mut t = self.pos;
        for a in 0..3 {
            if let Some(v) = axes[a] {
                let v = v * scale;
                t[a] = if machine_coords {
                    v
                } else if self.incremental {
                    self.pos[a] + v
                } else {
                    v + wco[a]
                };
            }
        }
        t
    }
}

/// One step of executing an accepted line. See the module docs.
#[derive(Debug)]
enum Action {
    /// Wait until the planner is empty (GRBL's `protocol_buffer_synchronize`).
    Sync,
    /// Queue a block; waits for a free planner slot.
    Move(MotionBlock),
    Dwell(f64),
    Spindle(Spindle, f64),
    Coolant {
        mist: bool,
        flood: bool,
    },
    /// The work offset in use changes. GRBL comes to rest first (`Sync`), so the work position
    /// it reports is always the one the move under way was planned with.
    Offsets([f64; 3]),
    /// Save to EEPROM: the serial interrupt is off meanwhile, so what arrives is lost.
    Write,
    Probe {
        kind: ProbeKind,
        target: [f64; 3],
        rate: f64,
    },
    /// M0: feed hold until cycle start.
    Pause,
    Home,
    /// Print a line such as `[MSG:Pgm End]`.
    Say(String),
    ResetOverrides,
}

/// Long-running work that blocks the protocol loop (and the owed `ok`) until it finishes.
#[derive(Debug)]
enum Busy {
    Home {
        from: [f64; 3],
        to: [f64; 3],
        elapsed: f64,
        total: f64,
    },
    Dwell {
        remaining: f64,
    },
    Write {
        remaining: f64,
    },
    Probe {
        kind: ProbeKind,
        found: bool,
    },
    Pause,
}

/// The simulated GRBL controller.
pub(crate) struct Sim {
    opts: SimOptions,
    settings: Settings,
    parser: Parser,
    /// Actual machine position, mm.
    mpos: [f64; 3],
    /// Work offset in use, as reported (the parser's can run ahead of it).
    wco: [f64; 3],
    rx: VecDeque<u8>,
    out: Vec<u8>,
    planner: VecDeque<MotionBlock>,
    /// Remaining actions of the line being executed.
    actions: VecDeque<Action>,
    /// The line being executed still needs its `ok`.
    owe_ok: bool,
    busy: Option<Busy>,
    /// Feed hold (from `!` or M0): motion is frozen, lines are still planned.
    hold: bool,
    /// Seconds this hold still needs to come to rest (`SimOptions::hold_decel`).
    hold_left: f64,
    /// Safety door (0x84): like a hold, shown as `Door:0`, spindle stopped.
    door: bool,
    alarm: bool,
    /// Critical alarm (soft limit): nothing but status and soft reset is processed.
    needs_reset: bool,
    /// `$C` check mode.
    check: bool,
    /// Actual spindle/coolant outputs (the parser's modal state can run ahead of them).
    spindle: Spindle,
    spindle_speed: f64,
    mist: bool,
    flood: bool,
    /// Overrides, percent: feed, rapid, spindle.
    ov: [u32; 3],
    prb: [f64; 3],
    prb_ok: bool,
    /// Status reports left until `WCO:` / `Ov:` are included again.
    wco_countdown: u32,
    ov_countdown: u32,
    last_wco: Option<[f64; 3]>,
    last_ov: Option<String>,
    /// G-code (non-`$`) lines read so far, for `error_on_line`.
    gcode_lines: usize,
    /// `$J=` lines read so far, for `drop_ok_on_jog`.
    jog_lines: usize,
    /// The next `ok` is swallowed (`drop_ok_on_jog`).
    swallow_ok: bool,
    /// A `?` came in while homing: answered when homing ends.
    report_owed: bool,
    /// A cancelled jog is still slowing down for this many more seconds (reported as Jog).
    cancel_decel: f64,
    /// Seconds since the last jog motion ended (None: none yet, or one is running).
    since_jog_end: Option<f64>,
    /// Jog motions that have ended, for `stall_after_jog`.
    jogs_ended: usize,
    /// Hidden hold: reports Idle, reads no lines. See `SimOptions::jog_cancel_stall_window`.
    stalled: bool,
    disconnected: bool,
    stats: Arc<StatsInner>,
}

impl Sim {
    /// Power up: print the banner and, with homing enabled, lock in Alarm.
    pub(crate) fn new(opts: SimOptions, stats: Arc<StatsInner>) -> Self {
        let settings = Settings::defaults(&opts);
        let mut sim = Sim {
            settings,
            parser: Parser::new([0.0; 3]),
            mpos: [0.0; 3],
            wco: [0.0; 3],
            rx: VecDeque::with_capacity(RX_BUFFER_SIZE),
            out: Vec::new(),
            planner: VecDeque::with_capacity(PLANNER_BLOCKS),
            actions: VecDeque::new(),
            owe_ok: false,
            busy: None,
            hold: false,
            hold_left: 0.0,
            door: false,
            alarm: false,
            needs_reset: false,
            check: false,
            spindle: Spindle::Off,
            spindle_speed: 0.0,
            mist: false,
            flood: false,
            ov: [100; 3],
            prb: [0.0; 3],
            prb_ok: false,
            wco_countdown: 0,
            ov_countdown: 0,
            last_wco: None,
            last_ov: None,
            gcode_lines: 0,
            jog_lines: 0,
            swallow_ok: false,
            report_owed: false,
            cancel_decel: 0.0,
            since_jog_end: None,
            jogs_ended: 0,
            stalled: false,
            disconnected: false,
            stats,
            opts,
        };
        sim.parser.coords[0] = sim.opts.g54;
        sim.wco = sim.parser.wco();
        // GRBL's HOMING_INIT_LOCK: power up in Alarm when homing is enabled.
        sim.alarm = sim.settings.homing_enabled();
        sim.print_banner();
        sim
    }

    // ----------------------------------------------------------------------------------
    // Host side: bytes in, bytes out
    // ----------------------------------------------------------------------------------

    /// Bytes from the host. Realtime bytes act immediately; the rest enter the RX buffer.
    pub(crate) fn receive(&mut self, data: &[u8]) -> io::Result<()> {
        if self.disconnected {
            return Err(disconnected_error());
        }
        for &b in data {
            if matches!(self.busy, Some(Busy::Write { .. })) {
                if !is_realtime(b) {
                    self.stats.deaf_bytes.fetch_add(1, Ordering::Relaxed);
                }
                continue;
            }
            if is_realtime(b) {
                self.realtime(b);
                continue;
            }
            if self.rx.len() >= RX_BUFFER_SIZE {
                // Real GRBL silently loses the byte; the sender's character counting is broken.
                self.stats.rx_overflows.fetch_add(1, Ordering::Relaxed);
            } else {
                self.rx.push_back(b);
                self.stats
                    .max_rx_used
                    .fetch_max(self.rx.len(), Ordering::Relaxed);
            }
            if b == b'\n' {
                let lines = self.stats.lines_received.fetch_add(1, Ordering::Relaxed) + 1;
                if self
                    .opts
                    .disconnect_after_lines
                    .is_some_and(|n| lines as usize >= n)
                {
                    self.disconnected = true;
                    self.out.clear();
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Move pending output into `buf`; returns the byte count.
    pub(crate) fn take_output(&mut self, buf: &mut [u8]) -> usize {
        let n = buf.len().min(self.out.len());
        buf[..n].copy_from_slice(&self.out[..n]);
        self.out.drain(..n);
        n
    }

    pub(crate) fn has_output(&self) -> bool {
        !self.out.is_empty()
    }

    pub(crate) fn is_disconnected(&self) -> bool {
        self.disconnected
    }

    /// True while anything is in progress, so the driver should tick often.
    pub(crate) fn is_active(&self) -> bool {
        !self.planner.is_empty()
            || self.busy.is_some()
            || !self.actions.is_empty()
            || self.owe_ok
            || self.cancel_decel > 0.0
            || self.hold_left > 0.0
            || (!self.needs_reset && !self.stalled && self.rx.contains(&b'\n'))
    }

    // ----------------------------------------------------------------------------------
    // Time
    // ----------------------------------------------------------------------------------

    /// Advance simulated time by `dt` seconds: move the machine, run timers.
    pub(crate) fn advance(&mut self, dt: f64) {
        if self.disconnected || dt <= 0.0 {
            return;
        }
        if self.stats.limit_hit.swap(false, Ordering::Relaxed) {
            self.busy = None;
            self.limit_alarm(1);
        }
        match &mut self.busy {
            Some(Busy::Home {
                from,
                to,
                elapsed,
                total,
            }) => {
                *elapsed += dt;
                let f = (*elapsed / *total).min(1.0);
                self.mpos = lerp(*from, *to, f);
                if f >= 1.0 {
                    if std::mem::take(&mut self.report_owed) {
                        let report = self.status_report(); // still says Home
                        self.say(&report);
                    }
                    self.busy = None;
                    self.alarm = false;
                    self.parser.pos = self.mpos;
                }
            }
            Some(Busy::Dwell { remaining } | Busy::Write { remaining }) => {
                *remaining -= dt;
                if *remaining <= 0.0 {
                    self.busy = None;
                }
            }
            _ => {}
        }
        if let Some(t) = self.since_jog_end.as_mut() {
            *t += dt;
        }
        if self.cancel_decel > 0.0 {
            self.cancel_decel -= dt;
            if self.cancel_decel <= 0.0 {
                self.cancel_decel = 0.0;
                self.jog_ended();
            }
        }
        let slowing = self.hold && self.hold_left > 0.0;
        if self.door || (self.hold && !slowing) {
            return;
        }
        let mut dt = dt;
        let mut ease = 1.0;
        if slowing {
            // Slowing down evenly: over this step, the average of the speed before and after.
            dt = dt.min(self.hold_left);
            ease = ((self.hold_left - dt / 2.0) / self.opts.hold_decel).max(1e-6);
            self.hold_left -= dt;
        }
        while dt > 0.0 {
            let Some(front) = self.planner.front() else {
                break;
            };
            let speed = self.effective_rate(front).max(1e-3) / 60.0 * ease; // mm/s
            let block = self.planner.front_mut().expect("front exists");
            let need = (block.length() - block.done) / speed;
            if need <= dt {
                dt -= need;
                self.mpos = block.end();
                let was_jog = block.kind == BlockKind::Jog;
                self.planner.pop_front();
                if was_jog && self.planner.is_empty() {
                    self.jog_ended();
                }
            } else {
                block.done += speed * dt;
                self.mpos = block.position_at(block.done);
                dt = 0.0;
            }
        }
    }

    /// A jog motion has come to rest (ran out, or finished slowing down after a cancel).
    fn jog_ended(&mut self) {
        self.since_jog_end = Some(0.0);
        self.jogs_ended += 1;
        if self.opts.stall_after_jog == Some(self.jogs_ended) {
            self.stalled = true;
        }
    }

    /// Rate the block actually runs at right now, mm/min (overrides applied).
    fn effective_rate(&self, b: &MotionBlock) -> f64 {
        let pct = match b.kind {
            BlockKind::Rapid => self.ov[1],
            BlockKind::Feed | BlockKind::Probe => self.ov[0],
            BlockKind::Jog => 100,
        };
        (b.rate * pct as f64 / 100.0).min(b.max_rate)
    }

    // ----------------------------------------------------------------------------------
    // Protocol loop
    // ----------------------------------------------------------------------------------

    /// Run the current line's actions and read further lines while possible.
    pub(crate) fn pump(&mut self) {
        if self.disconnected {
            return;
        }
        loop {
            self.run_actions();
            if self.owe_ok || self.busy.is_some() || self.needs_reset || self.stalled || self.cancel_decel > 0.0 {
                return;
            }
            let Some(nl) = self.rx.iter().position(|&b| b == b'\n') else {
                return;
            };
            let raw: Vec<u8> = self.rx.drain(..=nl).collect();
            let line = gcode::clean_line(&raw[..raw.len() - 1]);
            self.execute_line(&line);
        }
    }

    /// Execute queued actions in order until one has to wait. Sends the owed `ok` when the
    /// last one is done.
    fn run_actions(&mut self) {
        loop {
            self.finish_probe_if_done();
            if self.busy.is_some() {
                return;
            }
            let Some(action) = self.actions.front() else {
                if self.owe_ok {
                    self.owe_ok = false;
                    self.say("ok");
                }
                return;
            };
            match action {
                Action::Sync if !self.planner.is_empty() => return,
                Action::Move(_) if self.planner.len() >= PLANNER_BLOCKS => return,
                _ => {}
            }
            let action = self.actions.pop_front().expect("front exists");
            match action {
                Action::Sync => {}
                Action::Move(block) => {
                    if !self.check {
                        self.planner.push_back(block);
                    }
                }
                Action::Dwell(secs) => {
                    if !self.check && secs > 0.0 {
                        self.busy = Some(Busy::Dwell { remaining: secs });
                    }
                }
                Action::Spindle(state, speed) => {
                    if !self.check {
                        self.spindle = state;
                        self.spindle_speed = speed;
                    }
                }
                Action::Coolant { mist, flood } => {
                    if !self.check {
                        self.mist = mist;
                        self.flood = flood;
                    }
                }
                Action::Offsets(wco) => self.wco = wco,
                Action::Write => {
                    if self.opts.memory_write > 0.0 {
                        self.busy = Some(Busy::Write { remaining: self.opts.memory_write });
                    }
                }
                Action::Probe { kind, target, rate } => {
                    if !self.check {
                        self.start_probe(kind, target, rate);
                    }
                }
                Action::Pause => {
                    if !self.check {
                        self.hold = true;
                        self.busy = Some(Busy::Pause);
                    }
                }
                Action::Home => {
                    let total = self.opts.homing_secs.max(1e-3);
                    self.busy = Some(Busy::Home {
                        from: self.mpos,
                        to: self.settings.homed_at(),
                        elapsed: 0.0,
                        total,
                    });
                    self.alarm = false;
                }
                Action::Say(text) => self.say(&text),
                Action::ResetOverrides => self.ov = [100; 3],
            }
        }
    }

    /// One complete, cleaned line from the RX buffer.
    fn execute_line(&mut self, line: &str) {
        if line.is_empty() {
            // GRBL acks empty and comment-only lines "for syncing purposes".
            self.say("ok");
            return;
        }
        if line.len() > MAX_LINE_LEN {
            self.say_error(err::OVERFLOW);
            return;
        }
        if self.opts.drop_line.as_deref() == Some(line) {
            self.opts.drop_line = None; // fault injection: swallowed whole
            return;
        }
        if let Some(cmd) = line.strip_prefix('$') {
            if cmd.starts_with("J=") {
                self.jog_lines += 1;
                if self.opts.drop_ok_on_jog == Some(self.jog_lines) {
                    self.swallow_ok = true; // fault injection
                }
            }
            self.system_command(cmd);
            return;
        }
        self.gcode_lines += 1;
        if self.opts.error_on_line == Some(self.gcode_lines) {
            self.say_error(err::UNSUPPORTED_COMMAND); // fault injection
            return;
        }
        if matches!(self.state(), State::Alarm | State::Jog) {
            self.say_error(err::SYSTEM_GC_LOCK);
            return;
        }
        match self.interpret(line) {
            Err(code) => self.say_error(code),
            Ok((parser, actions)) => {
                if self.settings.soft_limits() && !self.within_travel(&actions) {
                    self.limit_alarm(2);
                    return;
                }
                self.parser = parser;
                self.actions.extend(actions);
                self.owe_ok = true;
                self.run_actions();
            }
        }
    }

    /// Do all moves and probe targets of a line stay inside the machine envelope?
    fn within_travel(&self, actions: &[Action]) -> bool {
        actions.iter().all(|a| match a {
            Action::Move(b) => b.points().iter().all(|p| self.settings.within_travel(*p)),
            Action::Probe { target, .. } => self.settings.within_travel(*target),
            _ => true,
        })
    }

    // ----------------------------------------------------------------------------------
    // G-code interpreter
    // ----------------------------------------------------------------------------------

    /// Check a G-code line against the current state and work out what it does, without
    /// changing anything. Returns the new parser state and the actions to run, or the GRBL
    /// error code. The steps follow GRBL's order of execution.
    fn interpret(&self, line: &str) -> Result<(Parser, Vec<Action>), u8> {
        let b = gcode::parse_block(line)?;
        let w = &b.words;
        let mut p = self.parser.clone();
        let mut acts = Vec::new();

        // Modal state that affects how this block's values are read.
        if let Some(v) = b.inches {
            p.inches = v;
        }
        if let Some(v) = b.incremental {
            p.incremental = v;
        }
        if let Some(v) = b.plane {
            p.plane = v;
        }
        if let Some(v) = b.wcs {
            p.wcs = v;
        }
        if let Some(v) = b.inverse_time {
            if v && !p.inverse_time {
                p.feed = 0.0; // entering G93: the old feed means nothing
            }
            p.inverse_time = v;
        }
        let scale = if p.inches { MM_PER_INCH } else { 1.0 };
        let motion = b.motion.unwrap_or(p.motion);
        let has_axes = w.has_axes();

        // Which command owns the axis words (GRBL's "axis command").
        let nonmodal_axes = matches!(
            b.non_modal,
            Some(NonModal::SetCoord | NonModal::GoHome28 | NonModal::GoHome30 | NonModal::SetG92)
        );
        let tlo_axes = b.tool_offset == Some(ToolOffset::Dynamic);
        if (nonmodal_axes || tlo_axes) && has_axes && b.motion.is_some() {
            return Err(err::AXIS_COMMAND_CONFLICT);
        }
        let motion_axes = has_axes && !nonmodal_axes && !tlo_axes;
        if motion_axes && motion == Motion::Cancel {
            return Err(err::AXIS_WORDS_EXIST);
        }
        if b.non_modal == Some(NonModal::MachineCoords)
            && !matches!(motion, Motion::Rapid | Motion::Linear)
        {
            return Err(err::G53_INVALID_MOTION_MODE);
        }
        let mut used_p = false;
        let mut used_l = false;
        let mut used_arc = false;

        // Feed rate. G1/G2/G3/G38 need one; in G93 it must be on every motion line.
        if let Some(f) = w.f {
            p.feed = if p.inverse_time { f } else { f * scale };
        }
        let feed_motion = motion_axes && !matches!(motion, Motion::Rapid);
        if feed_motion && (p.feed <= 0.0 || (p.inverse_time && w.f.is_none())) {
            return Err(err::UNDEFINED_FEED_RATE);
        }

        // Spindle speed, tool, spindle and coolant (these wait for the planner to drain).
        let mut spindle_changed = false;
        if let Some(s) = w.s {
            if s != p.spindle_speed {
                p.spindle_speed = s;
                spindle_changed = p.spindle != Spindle::Off;
            }
        }
        if let Some(t) = w.t {
            p.tool = t as u32; // T is accepted and otherwise ignored
        }
        if let Some(sp) = b.spindle {
            if sp != p.spindle {
                p.spindle = sp;
                spindle_changed = true;
            }
        }
        if spindle_changed {
            let (lo, hi) = self.settings.spindle_range();
            let rpm = if p.spindle == Spindle::Off {
                0.0
            } else {
                p.spindle_speed.clamp(lo, hi)
            };
            acts.push(Action::Sync);
            acts.push(Action::Spindle(p.spindle, rpm));
        }
        if let Some(c) = b.coolant {
            let (mist, flood) = match c {
                Coolant::Mist => (true, p.flood),
                Coolant::Flood => (p.mist, true),
                Coolant::Off => (false, false),
            };
            if (mist, flood) != (p.mist, p.flood) {
                p.mist = mist;
                p.flood = flood;
                acts.push(Action::Sync);
                acts.push(Action::Coolant { mist, flood });
            }
        }

        // Dwell.
        if b.non_modal == Some(NonModal::Dwell) {
            let secs = w.p.ok_or(err::VALUE_WORD_MISSING)?;
            if secs < 0.0 {
                return Err(err::NEGATIVE_VALUE);
            }
            used_p = true;
            acts.push(Action::Sync);
            acts.push(Action::Dwell(secs));
        }

        // Tool length offset.
        match b.tool_offset {
            Some(ToolOffset::Dynamic) => {
                let z = w.axes[2].ok_or(err::G43_DYNAMIC_AXIS_ERROR)?;
                if w.axes[0].is_some() || w.axes[1].is_some() {
                    return Err(err::G43_DYNAMIC_AXIS_ERROR);
                }
                p.tlo = z * scale;
            }
            Some(ToolOffset::Cancel) => p.tlo = 0.0,
            None => {}
        }

        // Non-modal commands: coordinate data and go-home moves.
        let max_rates = self.settings.max_rate();
        match b.non_modal {
            Some(NonModal::SetCoord) => {
                let l = w.l.ok_or(err::VALUE_WORD_MISSING)?;
                let pn = w.p.ok_or(err::VALUE_WORD_MISSING)?;
                used_p = true;
                used_l = true;
                if pn.fract() != 0.0 || pn < 0.0 || l.fract() != 0.0 {
                    return Err(err::COMMAND_VALUE_NOT_INTEGER);
                }
                if pn > 6.0 {
                    return Err(err::UNSUPPORTED_COORD_SYS);
                }
                if !has_axes {
                    return Err(err::NO_AXIS_WORDS);
                }
                let idx = if pn == 0.0 { p.wcs } else { pn as usize - 1 };
                let tlo = [0.0, 0.0, p.tlo];
                for (a, v) in w.axes.iter().enumerate() {
                    if let Some(v) = *v {
                        p.coords[idx][a] = match l as u32 {
                            // L2: the offset itself.
                            2 => v * scale,
                            // L20: offset such that the current position reads as `v`.
                            20 => p.pos[a] - p.g92[a] - tlo[a] - v * scale,
                            _ => return Err(err::UNSUPPORTED_COMMAND),
                        };
                    }
                }
            }
            Some(NonModal::SetHome28) => p.g28 = p.pos,
            Some(NonModal::SetHome30) => p.g30 = p.pos,
            Some(NonModal::SetG92) => {
                if !has_axes {
                    return Err(err::NO_AXIS_WORDS);
                }
                let tlo = [0.0, 0.0, p.tlo];
                for (a, v) in w.axes.iter().enumerate() {
                    if let Some(v) = *v {
                        p.g92[a] = p.pos[a] - p.coords[p.wcs][a] - tlo[a] - v * scale;
                    }
                }
            }
            Some(NonModal::ClearG92) => p.g92 = [0.0; 3],
            Some(go @ (NonModal::GoHome28 | NonModal::GoHome30)) => {
                let mut home = if go == NonModal::GoHome28 {
                    p.g28
                } else {
                    p.g30
                };
                if has_axes {
                    // Rapid to the intermediate point, then home only the axes named.
                    let mid = p.target(&w.axes, false);
                    for a in 0..3 {
                        if w.axes[a].is_none() {
                            home[a] = mid[a];
                        }
                    }
                    acts.extend(
                        MotionBlock::line(p.pos, mid, BlockKind::Rapid, f64::INFINITY, max_rates)
                            .map(Action::Move),
                    );
                    p.pos = mid;
                }
                acts.extend(
                    MotionBlock::line(p.pos, home, BlockKind::Rapid, f64::INFINITY, max_rates)
                        .map(Action::Move),
                );
                p.pos = home;
            }
            Some(NonModal::Dwell | NonModal::MachineCoords) | None => {}
        }

        // Come to rest before the offset changes or the memory is written (GRBL's
        // FORCE_BUFFER_SYNC_DURING_WCO_CHANGE and FORCE_BUFFER_SYNC_DURING_EEPROM_WRITE).
        let writes = matches!(b.non_modal, Some(NonModal::SetCoord | NonModal::SetHome28 | NonModal::SetHome30));
        if writes || p.wco() != self.parser.wco() {
            acts.push(Action::Sync);
            if writes {
                acts.push(Action::Write);
            }
            acts.push(Action::Offsets(p.wco()));
        }

        // Motion.
        if let Some(m) = b.motion {
            p.motion = m;
        }
        if motion_axes {
            let machine = b.non_modal == Some(NonModal::MachineCoords);
            let target = p.target(&w.axes, machine);
            match motion {
                Motion::Rapid => {
                    acts.extend(
                        MotionBlock::line(
                            p.pos,
                            target,
                            BlockKind::Rapid,
                            f64::INFINITY,
                            max_rates,
                        )
                        .map(Action::Move),
                    );
                }
                Motion::Linear => {
                    let rate = feed_rate(&p, crate::motion::dist(p.pos, target));
                    acts.extend(
                        MotionBlock::line(p.pos, target, BlockKind::Feed, rate, max_rates)
                            .map(Action::Move),
                    );
                }
                Motion::ArcCw | Motion::ArcCcw => {
                    used_arc = true;
                    let pts = self.arc(&p, w, target, motion == Motion::ArcCw)?;
                    let len: f64 = pts
                        .windows(2)
                        .map(|s| crate::motion::dist(s[0], s[1]))
                        .sum();
                    let rate = feed_rate(&p, len);
                    // Arcs move several axes in changing directions; use the slowest limit.
                    let max_rate = max_rates.iter().copied().fold(f64::INFINITY, f64::min);
                    acts.extend(
                        MotionBlock::new(pts, BlockKind::Feed, rate, max_rate).map(Action::Move),
                    );
                }
                Motion::Probe(kind) => {
                    if crate::motion::dist(p.pos, target) < 1e-9 {
                        return Err(err::INVALID_TARGET);
                    }
                    acts.push(Action::Sync);
                    acts.push(Action::Probe {
                        kind,
                        target,
                        rate: p.feed,
                    });
                }
                Motion::Cancel => unreachable!("rejected above"),
            }
            p.pos = target;
        }

        // Program flow, after everything else on the line.
        match b.stop {
            Some(Stop::Pause) => {
                acts.push(Action::Sync);
                acts.push(Action::Pause);
            }
            Some(Stop::OptionalPause) | None => {} // M1 is ignored, as in stock GRBL
            Some(Stop::End) => {
                // M2/M30: GRBL restores these modes and stops spindle and coolant.
                p.motion = Motion::Linear;
                p.plane = Plane::XY;
                p.incremental = false;
                p.inverse_time = false;
                p.wcs = 0;
                p.spindle = Spindle::Off;
                p.mist = false;
                p.flood = false;
                acts.push(Action::Sync);
                acts.push(Action::Offsets(p.wco()));
                acts.push(Action::Spindle(Spindle::Off, 0.0));
                acts.push(Action::Coolant {
                    mist: false,
                    flood: false,
                });
                acts.push(Action::ResetOverrides);
                acts.push(Action::Say("[MSG:Pgm End]".into()));
            }
        }

        // Words nobody used are an error.
        let arc_words = w.r.is_some() || w.ijk.iter().any(Option::is_some);
        if (arc_words && !used_arc) || (w.p.is_some() && !used_p) || (w.l.is_some() && !used_l) {
            return Err(err::UNUSED_WORDS);
        }
        Ok((p, acts))
    }

    /// Points of a G2/G3 arc (GRBL's IJK and R formats), or the GRBL error.
    fn arc(
        &self,
        p: &Parser,
        w: &Words,
        target: [f64; 3],
        clockwise: bool,
    ) -> Result<Vec<[f64; 3]>, u8> {
        let scale = if p.inches { MM_PER_INCH } else { 1.0 };
        let (a0, a1, al) = p.plane.axes();
        if w.axes[a0].is_none() && w.axes[a1].is_none() {
            return Err(err::NO_AXIS_WORDS_IN_PLANE);
        }
        let start = p.pos;
        let x = target[a0] - start[a0];
        let y = target[a1] - start[a1];
        let (offset, radius) = if let Some(r) = w.r {
            if w.ijk.iter().any(Option::is_some) {
                return Err(err::UNUSED_WORDS);
            }
            if x.abs() < 1e-9 && y.abs() < 1e-9 {
                return Err(err::INVALID_TARGET);
            }
            let mut r = r * scale;
            let h2 = 4.0 * r * r - x * x - y * y;
            if h2 < 0.0 {
                return Err(err::ARC_RADIUS_ERROR);
            }
            // Centre lies on the perpendicular bisector; sign picks the side (GRBL's math).
            let mut h = -h2.sqrt() / x.hypot(y);
            if !clockwise {
                h = -h;
            }
            if r < 0.0 {
                h = -h;
                r = -r;
            }
            ((0.5 * (x - y * h), 0.5 * (y + x * h)), r)
        } else {
            let (i0, i1) = (w.ijk[a0], w.ijk[a1]);
            if i0.is_none() && i1.is_none() {
                return Err(err::NO_OFFSETS_IN_PLANE);
            }
            if w.ijk[al].is_some() {
                return Err(err::UNUSED_WORDS);
            }
            let o = (i0.unwrap_or(0.0) * scale, i1.unwrap_or(0.0) * scale);
            let r = o.0.hypot(o.1);
            let target_r = (x - o.0).hypot(y - o.1);
            let delta = (target_r - r).abs();
            if delta > 0.005 && (delta > 0.5 || delta > 0.001 * r) {
                return Err(err::INVALID_TARGET);
            }
            (o, r)
        };
        Ok(arc_points(
            start,
            target,
            (a0, a1, al),
            offset,
            radius,
            clockwise,
            self.settings.arc_tolerance(),
        ))
    }

    // ----------------------------------------------------------------------------------
    // Probing
    // ----------------------------------------------------------------------------------

    fn probe_region(&self) -> ProbeRegion {
        ProbeRegion {
            z_top: self.opts.probe_z_machine,
            x_min: self.opts.probe_x_min_machine,
            y_min: self.opts.probe_y_min_machine,
            bitzero: self.opts.bitzero,
        }
    }

    /// Begin a G38.x move (the planner is empty here: the line synced first).
    fn start_probe(&mut self, kind: ProbeKind, target: [f64; 3], rate: f64) {
        let region = self.probe_region();
        if region.contact(self.mpos) == kind.toward() {
            // Toward needs an open probe at the start; away needs a closed one.
            self.alarm_now(4);
            self.actions.clear();
            return;
        }
        let (stop, found) = region.probe_stop(self.mpos, target, kind.toward());
        let max_rates = self.settings.max_rate();
        if let Some(block) = MotionBlock::line(self.mpos, stop, BlockKind::Probe, rate, max_rates) {
            self.planner.push_back(block);
        }
        self.busy = Some(Busy::Probe { kind, found });
    }

    /// When the probe move is over, report `[PRB:...]` (and `ALARM:5` on a failed G38.2/.4).
    fn finish_probe_if_done(&mut self) {
        let Some(Busy::Probe { kind, found }) = self.busy else {
            return;
        };
        if !self.planner.is_empty() {
            return;
        }
        self.busy = None;
        self.parser.pos = self.mpos;
        self.prb_ok = found;
        if found || !kind.alarms_on_failure() {
            self.prb = self.mpos;
        } else {
            self.alarm_now(5);
            self.actions.clear();
        }
        let line = format!("[PRB:{}:{}]", self.fmt_xyz(self.prb), u8::from(self.prb_ok));
        self.say(&line);
    }

    // ----------------------------------------------------------------------------------
    // `$` system commands
    // ----------------------------------------------------------------------------------

    fn system_command(&mut self, cmd: &str) {
        let state = self.state();
        if let Some(jog) = cmd.strip_prefix("J=") {
            return self.jog(jog);
        }
        match cmd {
            "" => {
                self.say("[HLP:$$ $# $G $I $N $x=val $Nx=line $J=line $SLP $C $X $H ~ ! ? ctrl-x]");
                self.say("ok");
            }
            "$" => {
                if matches!(state, State::Run | State::Hold) {
                    return self.say_error(err::IDLE_ERROR);
                }
                let dump = self.settings.dump();
                self.out.extend_from_slice(dump.as_bytes());
                self.say("ok");
            }
            "G" => {
                let gc = self.modal_report();
                self.say(&gc);
                self.say("ok");
            }
            "C" => {
                if self.check {
                    // Leaving check mode soft-resets, as GRBL does (banner after the ok).
                    self.say("[MSG:Disabled]");
                    self.say("ok");
                    self.soft_reset();
                } else if state != State::Idle {
                    self.say_error(err::IDLE_ERROR);
                } else {
                    self.check = true;
                    self.say("[MSG:Enabled]");
                    self.say("ok");
                }
            }
            "X" => {
                if self.alarm {
                    self.alarm = false;
                    self.say("[MSG:Caution: Unlocked]");
                }
                self.say("ok");
            }
            _ if matches!(cmd.as_bytes()[0], b'$' | b'G' | b'C' | b'X') => {
                self.say_error(err::INVALID_STATEMENT)
            }
            // Everything below needs Idle or Alarm.
            _ if !matches!(state, State::Idle | State::Alarm) => self.say_error(err::IDLE_ERROR),
            "#" => {
                let report = self.offsets_report();
                self.out.extend_from_slice(report.as_bytes());
                self.say("ok");
            }
            "H" => {
                if !self.settings.homing_enabled() {
                    return self.say_error(err::SETTING_DISABLED);
                }
                self.actions.push_back(Action::Home);
                self.owe_ok = true;
                self.run_actions();
            }
            "I" => {
                self.say("[VER:1.1h.20190825:]");
                let zero = if self.opts.origin_at_home { "Z" } else { "" };
                self.say(&format!("[OPT:V{zero}L,15,128]"));
                self.say("ok");
            }
            "N" => {
                self.say("$N0=");
                self.say("$N1=");
                self.say("ok");
            }
            "RST=$" | "RST=#" | "RST=*" => {
                if cmd != "RST=#" {
                    self.settings = Settings::defaults(&self.opts);
                }
                if cmd != "RST=$" {
                    self.parser.coords = [[0.0; 3]; 6];
                    self.parser.g28 = [0.0; 3];
                    self.parser.g30 = [0.0; 3];
                    self.wco = self.parser.wco();
                }
                self.say("ok");
            }
            // Accepted and not simulated: sleep, build info, startup lines.
            "SLP" => self.say("ok"),
            _ if cmd.starts_with("I=") || cmd.starts_with("N0=") || cmd.starts_with("N1=") => {
                self.say("ok")
            }
            _ => match parse_setting(cmd).and_then(|(n, v)| self.settings.set(n, v)) {
                Ok(()) => self.say("ok"),
                Err(code) => self.say_error(code),
            },
        }
    }

    /// `$J=...`: a jog. Only G20/G21, G90/G91, G53, axis words and F are allowed.
    fn jog(&mut self, body: &str) {
        if !matches!(self.state(), State::Idle | State::Jog) {
            return self.say_error(err::IDLE_ERROR);
        }
        let block = match gcode::parse_block(body) {
            Ok(b) => b,
            Err(code) => return self.say_error(code),
        };
        if !block.is_valid_jog() {
            return self.say_error(err::INVALID_JOG_COMMAND);
        }
        let Some(f) = block.words.f else {
            return self.say_error(err::UNDEFINED_FEED_RATE);
        };
        // Units and distance mode apply to this jog only.
        let mut p = self.parser.clone();
        p.inches = block.inches.unwrap_or(p.inches);
        p.incremental = block.incremental.unwrap_or(p.incremental);
        let rate = f * if p.inches { MM_PER_INCH } else { 1.0 };
        let target = p.target(
            &block.words.axes,
            block.non_modal == Some(NonModal::MachineCoords),
        );
        if self.settings.soft_limits() && !self.settings.within_travel(target) {
            return self.say_error(err::TRAVEL_EXCEEDED);
        }
        let max_rates = self.settings.max_rate();
        if let Some(b) = MotionBlock::line(self.parser.pos, target, BlockKind::Jog, rate, max_rates)
        {
            self.actions.push_back(Action::Move(b));
        }
        self.parser.pos = target;
        self.owe_ok = true;
        self.run_actions();
    }

    // ----------------------------------------------------------------------------------
    // Realtime commands
    // ----------------------------------------------------------------------------------

    fn realtime(&mut self, b: u8) {
        match b {
            b'?' if !self.opts.always_reports && (self.needs_reset || self.state() == State::Home) => self.report_owed = true,
            b'?' => {
                let report = self.status_report();
                self.say(&report);
            }
            b'!' => self.feed_hold(),
            b'~' => self.cycle_start(),
            0x18 => self.soft_reset(),
            0x84 => {
                if !self.alarm {
                    self.door = true;
                }
            }
            0x85 => {
                if self.opts.jog_cancel_flushes_rx {
                    self.rx.clear();
                }
                self.jog_cancel()
            }
            0x90..=0x9D => self.override_command(b),
            // Spindle stop override: only in a hold, toggles the spindle output.
            0x9E if self.hold && !self.alarm && self.parser.spindle != Spindle::Off => {
                self.spindle = if self.spindle == Spindle::Off { self.parser.spindle } else { Spindle::Off };
            }
            0xA0 if !self.alarm => self.flood = !self.flood,
            0xA1 if !self.alarm => self.mist = !self.mist,
            _ => {} // other extended codes are ignored, as GRBL does
        }
    }

    fn feed_hold(&mut self) {
        match self.state() {
            // A hold during a jog cancels it (GRBL 1.1 behaviour).
            State::Jog => self.jog_cancel(),
            // Idle -> Hold:0 too; GRBL does this and `~` returns to Idle.
            s @ (State::Run | State::Idle) => {
                self.hold = true;
                self.hold_left = if s == State::Run { self.opts.hold_decel } else { 0.0 };
            }
            _ => {}
        }
    }

    fn cycle_start(&mut self) {
        if self.alarm {
            return;
        }
        self.stalled = false;
        self.door = false;
        // GRBL takes a cycle start only once the hold is complete.
        if self.hold && self.hold_left <= 0.0 {
            self.hold = false;
            // A spindle stopped by the override comes back on with the cycle start.
            if self.spindle == Spindle::Off && self.parser.spindle != Spindle::Off {
                self.spindle = self.parser.spindle;
            }
            if matches!(self.busy, Some(Busy::Pause)) {
                self.busy = None; // M0 is over; its ok follows
            }
        }
    }

    /// 0x85: stop a jog and drop its remaining blocks. Back to Idle.
    fn jog_cancel(&mut self) {
        if self.state() == State::Jog {
            if self.cancel_decel > 0.0 {
                return; // already stopping
            }
            self.planner.clear();
            self.parser.pos = self.mpos;
            if self.opts.jog_cancel_decel > 0.0 {
                self.cancel_decel = self.opts.jog_cancel_decel;
            } else {
                self.jog_ended();
            }
        } else if self.state() == State::Idle && self.since_jog_end.is_some_and(|t| t < self.opts.jog_cancel_stall_window) {
            // GRBL's race: the cancel was let through because a jog was still running when it
            // arrived, but the jog has ended by the time it is acted on. Idle plus a motion
            // cancel leaves the controller suspended with nothing to show for it.
            self.stalled = true;
        }
    }

    fn override_command(&mut self, b: u8) {
        let (lo, hi) = OVERRIDE_RANGE;
        let step = |v: u32, d: i32| ((v as i32 + d).clamp(lo as i32, hi as i32)) as u32;
        let [feed, rapid, spindle] = &mut self.ov;
        match b {
            0x90 => *feed = 100,
            0x91 => *feed = step(*feed, 10),
            0x92 => *feed = step(*feed, -10),
            0x93 => *feed = step(*feed, 1),
            0x94 => *feed = step(*feed, -1),
            0x95 => *rapid = 100,
            0x96 => *rapid = 50,
            0x97 => *rapid = 25,
            0x99 => *spindle = 100,
            0x9A => *spindle = step(*spindle, 10),
            0x9B => *spindle = step(*spindle, -10),
            0x9C => *spindle = step(*spindle, 1),
            0x9D => *spindle = step(*spindle, -1),
            _ => {}
        }
    }

    /// 0x18 (and leaving check mode): flush everything and restart the protocol loop.
    /// Position is kept unless the machine was moving, which raises ALARM:3 (6 if homing).
    fn soft_reset(&mut self) {
        let state = self.state();
        let moving = matches!(state, State::Run | State::Jog | State::Home) || self.hold_left > 0.0;
        self.planner.clear();
        self.actions.clear();
        self.owe_ok = false;
        self.busy = None;
        self.rx.clear();
        self.stalled = false;
        self.cancel_decel = 0.0;
        self.hold = false;
        self.hold_left = 0.0;
        self.door = false;
        self.check = false;
        self.needs_reset = false;
        self.report_owed = false;
        if moving {
            self.alarm_now(if state == State::Home { 6 } else { 3 });
        }
        self.spindle = Spindle::Off;
        self.spindle_speed = 0.0;
        self.mist = false;
        self.flood = false;
        self.ov = [100; 3];
        self.parser.reset(self.mpos);
        self.wco = self.parser.wco();
        self.wco_countdown = 0;
        self.ov_countdown = 0;
        self.last_wco = None;
        self.last_ov = None;
        self.print_banner();
    }

    // ----------------------------------------------------------------------------------
    // Alarms
    // ----------------------------------------------------------------------------------

    /// Enter Alarm and print `ALARM:code`.
    fn alarm_now(&mut self, code: u8) {
        self.alarm = true;
        self.hold = false;
        self.hold_left = 0.0;
        self.say(&format!("ALARM:{code}"));
    }

    /// A move would leave the envelope (ALARM:2) or hit a limit switch (ALARM:1): stop, flush, and
    /// ignore everything until a soft reset (GRBL's critical-event lock).
    fn limit_alarm(&mut self, code: u8) {
        self.planner.clear();
        self.actions.clear();
        self.owe_ok = false;
        self.parser.pos = self.mpos;
        self.spindle = Spindle::Off;
        self.mist = false;
        self.flood = false;
        self.alarm_now(code);
        self.needs_reset = true;
        self.say("[MSG:Reset to continue]");
    }

    // ----------------------------------------------------------------------------------
    // Reports
    // ----------------------------------------------------------------------------------

    pub(crate) fn state(&self) -> State {
        if self.alarm {
            State::Alarm
        } else if matches!(self.busy, Some(Busy::Home { .. })) {
            State::Home
        } else if self.door {
            State::Door
        } else if self.hold {
            State::Hold
        } else if self.check {
            State::Check
        } else if self.cancel_decel > 0.0 {
            State::Jog
        } else if let Some(b) = self.planner.front() {
            if b.kind == BlockKind::Jog {
                State::Jog
            } else {
                State::Run
            }
        } else if matches!(self.busy, Some(Busy::Probe { .. })) {
            State::Run
        } else {
            State::Idle
        }
    }

    /// `<Idle|MPos:...|Bf:..|FS:..|Pn:P|WCO:..|Ov:..|A:..>`
    fn status_report(&mut self) -> String {
        let state = self.state();
        let wco = self.wco;
        let name = if state == State::Hold && self.hold_left > 0.0 { "Hold:1" } else { state.report_name() };
        let mut s = format!("<{name}|");
        if self.settings.report_mpos() {
            s += &format!("MPos:{}", self.fmt_xyz(self.mpos));
        } else {
            let w = [
                self.mpos[0] - wco[0],
                self.mpos[1] - wco[1],
                self.mpos[2] - wco[2],
            ];
            s += &format!("WPos:{}", self.fmt_xyz(w));
        }
        if self.settings.report_buffer() {
            s += &format!(
                "|Bf:{},{}",
                PLANNER_BLOCKS - self.planner.len(),
                RX_BUFFER_SIZE - self.rx.len()
            );
        }
        let feed = match (state, self.planner.front()) {
            (State::Run | State::Jog, Some(b)) => self.effective_rate(b),
            _ => 0.0,
        };
        s += &format!(
            "|FS:{},{}",
            self.fmt_rate(feed),
            self.live_spindle().round() as i64
        );
        if self.probe_region().contact(self.mpos) || self.stats.probe_pressed.load(std::sync::atomic::Ordering::Relaxed) {
            s += "|Pn:P";
        }
        // WCO: every 10th report, and whenever it changed.
        if self.wco_countdown == 0 || self.last_wco != Some(wco) {
            s += &format!("|WCO:{}", self.fmt_xyz(wco));
            self.wco_countdown = WCO_REFRESH;
            self.last_wco = Some(wco);
        } else {
            self.wco_countdown -= 1;
        }
        // Ov (+ A: accessories): every 20th report, and whenever they changed.
        let mut ov = format!("|Ov:{},{},{}", self.ov[0], self.ov[1], self.ov[2]);
        let mut acc = String::new();
        match self.spindle {
            Spindle::Cw => acc.push('S'),
            Spindle::Ccw => acc.push('C'),
            Spindle::Off => {}
        }
        if self.flood {
            acc.push('F');
        }
        if self.mist {
            acc.push('M');
        }
        if !acc.is_empty() {
            ov += &format!("|A:{acc}");
        }
        if self.ov_countdown == 0 || self.last_ov.as_deref() != Some(ov.as_str()) {
            s += &ov;
            self.ov_countdown = OV_REFRESH;
            self.last_ov = Some(ov);
        } else {
            self.ov_countdown -= 1;
        }
        s.push('>');
        s
    }

    /// Spindle RPM with override, 0 when off or the door is open.
    fn live_spindle(&self) -> f64 {
        if self.spindle == Spindle::Off || self.door {
            return 0.0;
        }
        let (lo, hi) = self.settings.spindle_range();
        (self.spindle_speed * self.ov[2] as f64 / 100.0).clamp(lo, hi)
    }

    /// `[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]`
    fn modal_report(&self) -> String {
        let p = &self.parser;
        let mut parts: Vec<String> = vec![
            p.motion.gcode().into(),
            format!("G{}", 54 + p.wcs),
            p.plane.gcode().into(),
            if p.inches { "G20" } else { "G21" }.into(),
            if p.incremental { "G91" } else { "G90" }.into(),
            if p.inverse_time { "G93" } else { "G94" }.into(),
            match p.spindle {
                Spindle::Cw => "M3",
                Spindle::Ccw => "M4",
                Spindle::Off => "M5",
            }
            .into(),
        ];
        if p.mist {
            parts.push("M7".into());
        }
        if p.flood {
            parts.push("M8".into());
        }
        if !p.mist && !p.flood {
            parts.push("M9".into());
        }
        parts.push(format!("T{}", p.tool));
        let feed = if p.inverse_time {
            format!("{}", p.feed.round())
        } else {
            self.fmt_rate(p.feed)
        };
        parts.push(format!("F{feed}"));
        parts.push(format!("S{}", p.spindle_speed.round() as i64));
        format!("[GC:{}]", parts.join(" "))
    }

    /// `$#` lines (without the final `ok`).
    fn offsets_report(&self) -> String {
        let p = &self.parser;
        let mut out = String::new();
        for (i, c) in p.coords.iter().enumerate() {
            out += &format!("[G{}:{}]\r\n", 54 + i, self.fmt_xyz(*c));
        }
        out += &format!("[G28:{}]\r\n", self.fmt_xyz(p.g28));
        out += &format!("[G30:{}]\r\n", self.fmt_xyz(p.g30));
        out += &format!("[G92:{}]\r\n", self.fmt_xyz(p.g92));
        out += &format!("[TLO:{}]\r\n", self.fmt_coord(p.tlo));
        out += &format!(
            "[PRB:{}:{}]\r\n",
            self.fmt_xyz(self.prb),
            u8::from(self.prb_ok)
        );
        out
    }

    fn print_banner(&mut self) {
        self.out.extend_from_slice(BANNER.as_bytes());
        if self.alarm {
            self.say(MSG_ALARM_LOCK);
        }
    }

    fn say(&mut self, line: &str) {
        if line == "ok" && self.swallow_ok {
            self.swallow_ok = false;
            return;
        }
        self.out.extend_from_slice(line.as_bytes());
        self.out.extend_from_slice(b"\r\n");
    }

    fn say_error(&mut self, code: u8) {
        self.say(&format!("error:{code}"));
    }

    /// A coordinate in report units ($13): mm with 3 decimals or inches with 4.
    fn fmt_coord(&self, mm: f64) -> String {
        let s = if self.settings.report_inches() {
            format!("{:.4}", mm / MM_PER_INCH)
        } else {
            format!("{mm:.3}")
        };
        // Never print "-0.000".
        if s.trim_start_matches('-')
            .chars()
            .all(|c| c == '0' || c == '.')
        {
            s.trim_start_matches('-').to_string()
        } else {
            s
        }
    }

    fn fmt_xyz(&self, p: [f64; 3]) -> String {
        format!(
            "{},{},{}",
            self.fmt_coord(p[0]),
            self.fmt_coord(p[1]),
            self.fmt_coord(p[2])
        )
    }

    /// A feed rate in report units: whole mm/min, or inch/min with one decimal.
    fn fmt_rate(&self, mm_min: f64) -> String {
        if self.settings.report_inches() {
            format!("{:.1}", mm_min / MM_PER_INCH)
        } else {
            format!("{}", mm_min.round() as i64)
        }
    }
}

/// Feed for a move of `len` mm: the modal feed, or from the inverse time in G93.
fn feed_rate(p: &Parser, len: f64) -> f64 {
    if p.inverse_time {
        p.feed * len
    } else {
        p.feed
    }
}

/// `n=value` from a `$n=value` line.
fn parse_setting(cmd: &str) -> Result<(u16, f64), u8> {
    let (n, v) = cmd.split_once('=').ok_or(err::INVALID_STATEMENT)?;
    let n: u16 = n.parse().map_err(|_| err::BAD_NUMBER_FORMAT)?;
    let v: f64 = v.parse().map_err(|_| err::BAD_NUMBER_FORMAT)?;
    Ok((n, v))
}

/// GRBL's realtime characters: handled on receipt, never stored in the RX buffer.
fn is_realtime(b: u8) -> bool {
    matches!(b, b'?' | b'!' | b'~' | 0x18) || b >= 0x80
}

pub(crate) fn disconnected_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "simulator disconnected (fault injection)",
    )
}

// ======================================================================================
// Deterministic tests: drive the state machine directly with simulated time.
// ======================================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Test harness around a `Sim` with manual time.
    struct Bench {
        sim: Sim,
        lines: VecDeque<String>,
        partial: String,
    }

    impl Bench {
        fn new(opts: SimOptions) -> Self {
            let sim = Sim::new(opts, Arc::new(StatsInner::default()));
            let mut b = Bench {
                sim,
                lines: VecDeque::new(),
                partial: String::new(),
            };
            b.collect();
            b.lines.clear(); // banner
            b
        }

        /// Unlocked and idle at machine (0,0,0).
        fn unlocked() -> Self {
            let mut b = Bench::new(SimOptions {
                homing_enabled: false,
                ..SimOptions::default()
            });
            b.lines.clear();
            b
        }

        fn collect(&mut self) {
            let mut buf = [0u8; 4096];
            loop {
                let n = self.sim.take_output(&mut buf);
                if n == 0 {
                    break;
                }
                self.partial
                    .push_str(std::str::from_utf8(&buf[..n]).unwrap());
            }
            while let Some(i) = self.partial.find("\r\n") {
                let line: String = self.partial.drain(..i + 2).collect();
                let line = line.trim_end().to_string();
                if !line.is_empty() {
                    self.lines.push_back(line);
                }
            }
        }

        fn send(&mut self, text: &str) {
            self.sim.receive(text.as_bytes()).unwrap();
            self.sim.pump();
            self.collect();
        }

        /// Send one line, run time until it is answered; return all output lines.
        fn cmd(&mut self, line: &str) -> Vec<String> {
            self.send(&format!("{line}\n"));
            let mut out = Vec::new();
            for _ in 0..100_000 {
                while let Some(l) = self.lines.pop_front() {
                    let done = l == "ok" || l.starts_with("error:");
                    out.push(l);
                    if done {
                        return out;
                    }
                }
                self.run(0.01);
            }
            panic!("no response to {line}: {out:?}");
        }

        fn run(&mut self, secs: f64) {
            let mut t = secs;
            while t > 0.0 {
                let d = t.min(0.01);
                self.sim.advance(d);
                self.sim.pump();
                t -= d;
            }
            self.collect();
        }

        fn run_until_idle(&mut self) {
            for _ in 0..100_000 {
                if self.sim.state() == State::Idle && !self.sim.is_active() {
                    return;
                }
                self.run(0.01);
            }
            panic!("never idle");
        }

        fn status(&mut self) -> String {
            self.sim.receive(b"?").unwrap();
            self.collect();
            let i = self
                .lines
                .iter()
                .position(|l| l.starts_with('<'))
                .expect("status");
            self.lines.remove(i).unwrap()
        }
    }

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        crate::motion::dist(a, b) < 1e-3
    }

    #[test]
    fn g10_l20_and_g92_offsets() {
        let mut b = Bench::unlocked();
        b.cmd("G0 X-100 Y-50 Z-10");
        b.run_until_idle();
        assert_eq!(b.cmd("G10 L20 P0 X0 Y0 Z0"), vec!["ok"]);
        assert!(close(b.sim.parser.coords[0], [-100.0, -50.0, -10.0]));
        // G92 on top: current position becomes X5.
        b.cmd("G92 X5");
        assert!(close(b.sim.parser.wco(), [-105.0, -50.0, -10.0]));
        b.cmd("G92.1");
        // G10 L2 P2 sets G55 directly; selecting it changes the WCO.
        b.cmd("G10 L2 P2 X-1 Y-2 Z-3");
        b.cmd("G55");
        assert!(close(b.sim.parser.wco(), [-1.0, -2.0, -3.0]));
        // Moves are in G55 work coordinates now.
        b.cmd("G0 X0 Y0 Z0");
        b.run_until_idle();
        assert!(close(b.sim.mpos, [-1.0, -2.0, -3.0]));
    }

    #[test]
    fn arcs_end_at_target() {
        let mut b = Bench::unlocked();
        b.cmd("G0 X-50 Y-50");
        b.cmd("G2 X-30 Y-50 I10 J0 F1000");
        b.run_until_idle();
        assert!(close(b.sim.mpos, [-30.0, -50.0, 0.0]));
        b.cmd("G3 X-50 Y-50 R10");
        b.run_until_idle();
        assert!(close(b.sim.mpos, [-50.0, -50.0, 0.0]));
        assert_eq!(b.cmd("G2 X-10 Y-50 R5"), vec!["error:34"]);
        assert_eq!(b.cmd("G2 X-30 Y-50 I3 J0"), vec!["error:33"]);
    }

    #[test]
    fn inch_and_incremental_modes() {
        let mut b = Bench::unlocked();
        b.cmd("G20 G91 G0 X-1");
        b.run_until_idle();
        assert!(close(b.sim.mpos, [-25.4, 0.0, 0.0]));
        b.cmd("G0 X-1");
        b.run_until_idle();
        assert!(close(b.sim.mpos, [-50.8, 0.0, 0.0]));
        b.cmd("G21 G90 G53 G0 X-5");
        b.run_until_idle();
        assert!(close(b.sim.mpos, [-5.0, 0.0, 0.0]));
    }

    #[test]
    fn g28_goes_home_through_intermediate_point() {
        let mut b = Bench::unlocked();
        b.cmd("G0 X-10 Y-20 Z-5");
        b.cmd("G28.1");
        b.cmd("G0 X-100 Y-100 Z-50");
        b.run_until_idle();
        // Intermediate Z-1, then only Z goes to the stored position.
        b.cmd("G28 Z-1");
        b.run_until_idle();
        assert!(close(b.sim.mpos, [-100.0, -100.0, -5.0]));
        b.cmd("G28");
        b.run_until_idle();
        assert!(close(b.sim.mpos, [-10.0, -20.0, -5.0]));
    }

    #[test]
    fn modal_report_tracks_state() {
        let mut b = Bench::unlocked();
        assert_eq!(b.cmd("$G")[0], "[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]");
        b.cmd("G1 G55 G91 F500 S12000 M3 M8 T2");
        assert_eq!(
            b.cmd("$G")[0],
            "[GC:G1 G55 G17 G21 G91 G94 M3 M8 T2 F500 S12000]"
        );
        let r = b.cmd("M30");
        assert_eq!(r, vec!["[MSG:Pgm End]", "ok"]);
        assert_eq!(
            b.cmd("$G")[0],
            "[GC:G1 G54 G17 G21 G90 G94 M5 M9 T2 F500 S12000]"
        );
    }

    #[test]
    fn error_codes() {
        let mut b = Bench::unlocked();
        let cases = [
            ("M6", "error:20"),
            ("G1 X-1", "error:22"),
            ("G0 X1 X2", "error:25"),
            ("G0 G1", "error:21"),
            ("G4", "error:28"),
            ("G10 L2 P7 X0", "error:29"),
            ("G10 L2 P1", "error:26"),
            ("G92", "error:26"),
            ("G0 X-1 R5", "error:36"),
            ("G2 X-1 Y-1 F100", "error:35"),
            ("Q5", "error:20"),
            ("G1X1.2.3", "error:1"),
            ("G80 X-1", "error:31"),
            ("G53 G2 X-1 I1", "error:30"),
        ];
        for (line, want) in cases {
            let got = b.cmd(line);
            assert_eq!(got.last().unwrap(), want, "{line}");
        }
        let long = format!("G0X-{}", "1".repeat(80));
        assert_eq!(b.cmd(&long), vec!["error:11"]);
        // Errors never move or change modal state.
        assert_eq!(b.sim.mpos, [0.0; 3]);
        assert_eq!(b.sim.parser.motion, Motion::Rapid);
    }

    #[test]
    fn dwell_delays_ok() {
        let mut b = Bench::unlocked();
        b.send("G4 P2\n");
        b.run(1.0);
        assert!(b.lines.is_empty(), "ok must wait for the dwell");
        b.run(1.1);
        assert_eq!(b.lines.pop_front().as_deref(), Some("ok"));
    }

    #[test]
    fn soft_limits_alarm_and_lock() {
        let mut b = Bench::new(SimOptions {
            soft_limits: true,
            ..SimOptions::default()
        });
        b.cmd("$X");
        assert_eq!(b.cmd("$J=G91 X10 F1000"), vec!["error:15"]);
        b.send("G0 X5\n");
        assert_eq!(b.lines.pop_front().as_deref(), Some("ALARM:2"));
        assert_eq!(
            b.lines.pop_front().as_deref(),
            Some("[MSG:Reset to continue]")
        );
        // Locked: lines are not even read until reset, and `?` is not answered.
        b.send("$X\n?");
        b.run(0.1);
        assert!(b.lines.is_empty());
        b.send("\x18");
        assert!(b.lines.iter().any(|l| l.starts_with("Grbl 1.1h")));
        assert!(b.lines.iter().any(|l| l == MSG_ALARM_LOCK));
        assert!(b.status().starts_with("<Alarm|MPos:0.000,0.000,0.000"));
        // grblHAL goes on reporting.
        let mut b = Bench::new(SimOptions { soft_limits: true, always_reports: true, ..SimOptions::default() });
        b.cmd("$X");
        b.send("G0 X5\n");
        assert!(b.status().starts_with("<Alarm|"));
    }

    #[test]
    fn check_mode_parses_without_moving() {
        let mut b = Bench::unlocked();
        assert_eq!(b.cmd("$C"), vec!["[MSG:Enabled]", "ok"]);
        assert!(b.status().starts_with("<Check|"));
        assert_eq!(b.cmd("G1 X-50 F100"), vec!["ok"]);
        assert_eq!(b.cmd("M6"), vec!["error:20"]);
        assert_eq!(b.sim.mpos, [0.0; 3]);
        let r = b.cmd("$C");
        assert_eq!(r, vec!["[MSG:Disabled]", "ok"]);
        assert!(
            b.lines.iter().any(|l| l.starts_with("Grbl 1.1h")),
            "leaving check mode resets"
        );
        assert!(b.status().starts_with("<Idle|"));
    }

    #[test]
    fn probe_away_and_no_contact() {
        let mut b = Bench::unlocked();
        b.cmd("G0 Z-70");
        b.run_until_idle();
        // G38.3 that never reaches the plate at -80: no alarm, PRB with :0.
        let r = b.cmd("G38.3 Z-75 F200");
        assert_eq!(r, vec!["[PRB:0.000,0.000,-75.000:0]", "ok"]);
        // Touch, then G38.4 back off until released.
        let r = b.cmd("G38.2 Z-100 F200");
        assert_eq!(r, vec!["[PRB:0.000,0.000,-80.000:1]", "ok"]);
        assert!(b.status().contains("|Pn:P"));
        let r = b.cmd("G38.4 Z-70 F100");
        assert!(
            r[0].starts_with("[PRB:0.000,0.000,-79.99") && r[0].ends_with(":1]"),
            "{r:?}"
        );
        assert!(!b.status().contains("Pn:P"));
        // G38.2 while already touching: ALARM:4.
        b.cmd("G38.2 Z-100 F200");
        let r = b.cmd("G38.2 Z-100 F200");
        assert_eq!(r, vec!["ALARM:4", "ok"]);
    }

    #[test]
    fn m0_pauses_until_cycle_start() {
        let mut b = Bench::unlocked();
        b.send("G1 X-1 F600\nM0\nG0 X0\n");
        b.run(0.5);
        assert_eq!(b.lines.pop_front().as_deref(), Some("ok"));
        assert!(b.lines.is_empty(), "M0 holds its ok");
        assert!(b.status().starts_with("<Hold:0|"));
        b.send("~");
        b.run(0.5);
        assert_eq!(Vec::from(b.lines.clone()), vec!["ok", "ok"]);
    }

    #[test]
    fn feed_override_bytes() {
        let mut b = Bench::unlocked();
        b.status();
        b.send("G1 X-100 F600\n");
        b.run(0.1);
        b.sim.receive(&[0x91, 0x91]).unwrap();
        let s = b.status();
        assert!(s.contains("|FS:720,0"), "{s}");
        assert!(
            s.contains("|Ov:120,100,100"),
            "Ov appears when it changed: {s}"
        );
        // 60 mm/min more = 1 mm/s faster.
        let x0 = b.sim.mpos[0];
        b.run(1.0);
        assert!(
            (b.sim.mpos[0] - x0 + 12.0).abs() < 0.05,
            "moved {}",
            b.sim.mpos[0] - x0
        );
        for _ in 0..30 {
            b.sim.receive(&[0x91]).unwrap();
        }
        assert_eq!(b.sim.ov[0], 200);
        b.sim.receive(&[0x90, 0x97, 0x9B]).unwrap();
        assert_eq!(b.sim.ov, [100, 25, 90]);
    }

    #[test]
    fn wco_and_ov_cadence() {
        let mut b = Bench::unlocked();
        let reports: Vec<String> = (0..21).map(|_| b.status()).collect();
        let wco: Vec<usize> = (0..21).filter(|&i| reports[i].contains("WCO:")).collect();
        let ov: Vec<usize> = (0..21).filter(|&i| reports[i].contains("Ov:")).collect();
        assert_eq!(wco, vec![0, 10, 20]);
        assert_eq!(ov, vec![0, 20]);
        b.cmd("G92 X1");
        assert!(b.status().contains("WCO:-1.000,0.000,0.000"));
    }
}
