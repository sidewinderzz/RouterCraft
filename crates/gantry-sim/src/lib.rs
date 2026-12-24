//! A GRBL 1.1h simulator that plugs into RouterCraft as a [`gantry_core::Transport`].
//!
//! [`SimTransport`] behaves like a Shapeoko running GRBL 1.1h on the other end of a USB
//! serial link, closely enough to catch the mistakes a G-code sender can make:
//!
//! - the 128-byte RX buffer, with overflows counted in [`SimStats`] (a correct
//!   character-counting sender never causes one),
//! - the 15-block planner, so `ok`s for motion lines arrive late while it is full,
//! - realtime bytes acted on immediately, even in the middle of a line,
//! - status reports with the `WCO:`/`Ov:` cadence, feed hold/resume, soft reset, jogging,
//!   alarm lock, homing, probing, overrides, soft limits and GRBL's error codes,
//! - fault injection: an `error:20` on a chosen line, or a disconnect after N lines.
//!
//! Motion runs in simulated time: constant velocity at the commanded feed (rapids at the
//! `$110..$112` max rates), scaled by [`SimOptions::speed`]. See `docs/ARCHITECTURE.md`
//! ("The simulator") for what it copies and `machine.rs` for how a line flows through the controller.
//!
//! ```no_run
//! use std::time::Duration;
//! use gantry_core::Transport;
//! use gantry_sim::{SimOptions, SimTransport};
//!
//! let mut sim = SimTransport::new(SimOptions { speed: 50.0, ..SimOptions::default() });
//! let stats = sim.stats_handle(); // keep this; the transport moves to the machine thread
//! sim.write_all(b"$X\n").unwrap();
//! let mut buf = [0u8; 256];
//! let n = sim.read(&mut buf, Duration::from_millis(100)).unwrap();
//! assert_eq!(stats.get().rx_overflows, 0);
//! # let _ = n;
//! ```

mod gcode;
mod machine;
mod motion;
mod settings;

use std::io;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gantry_core::Transport;

pub use machine::{PLANNER_BLOCKS, RX_BUFFER_SIZE};

use machine::Sim;

/// How the simulated machine is set up.
/// A BitZero for the simulator: a square plate with a bore on one corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SimBitZero {
    /// Bore centre, machine X/Y.
    pub center: [f64; 2],
    /// Bore radius minus the bit radius (where the bit's axis stops against the wall).
    pub bore_r: f64,
    /// Machine Z of the plate top.
    pub top_z: f64,
    /// Direction from the bore toward the square top (+1/-1 per axis).
    pub inward: [f64; 2],
}

#[derive(Clone, Debug)]
pub struct SimOptions {
    /// Simulated time runs this many times faster than real time (tests use 20..100).
    pub speed: f64,
    /// Initial `$22`. When true the controller starts in Alarm until `$H` or `$X`.
    pub homing_enabled: bool,
    /// Initial `$20` (only takes effect when homing is enabled, as in GRBL).
    pub soft_limits: bool,
    /// `$130..$132`, mm. The machine envelope is `-travel..=0` on each axis.
    pub max_travel: [f64; 3],
    /// G54 as stored in EEPROM at power-up (machine mm): what a real controller still has
    /// after a power cycle.
    pub g54: [f64; 3],
    /// Initial `$23`: a set bit means that axis homes at its low end (1 = X, 2 = Y, 4 = Z).
    pub homing_dir: u8,
    /// The controller was built with HOMING_FORCE_SET_ORIGIN (a `Z` in `$I`'s OPT list): the
    /// home switch is 0 on every axis, and an axis that homes at its low end counts up from it.
    pub origin_at_home: bool,
    /// How long `$H` takes, in simulated seconds.
    pub homing_secs: f64,
    /// Answer `?` at all times, as grblHAL does. GRBL 1.1 is silent while it homes (it answers
    /// once, when homing has ended), and after a limit stopped it, until it is reset.
    pub always_reports: bool,
    /// Machine Z of the probe surface (top of the touch plate). `None`: no surface.
    pub probe_z_machine: Option<f64>,
    /// Machine X of the material's left face, probed moving +X. Material is `x >= this`.
    pub probe_x_min_machine: Option<f64>,
    /// Machine Y of the material's front face, probed moving +Y. Material is `y >= this`.
    pub probe_y_min_machine: Option<f64>,
    /// A BitZero sitting on a stock corner (bore probing), machine coordinates.
    pub bitzero: Option<SimBitZero>,
    /// Fault injection: answer `error:20` to the Nth G-code line (1-based; `$` lines and
    /// blank lines are not counted).
    pub error_on_line: Option<usize>,
    /// Fault injection: drop the link once N lines (newlines) have been received. All later
    /// reads and writes fail with `BrokenPipe`, like a pulled USB cable.
    pub disconnect_after_lines: Option<usize>,
    /// Fault injection: never send the `ok` for the Nth `$J=` jog line (1-based), as if it
    /// was lost on the USB link. The jog itself still runs.
    pub drop_ok_on_jog: Option<usize>,
    /// Fault injection: never answer the first line that reads exactly this (after cleaning),
    /// as if it was lost. The line is not run either.
    pub drop_line: Option<String>,
    /// How long a cancelled jog takes to stop, simulated seconds. The controller reports Jog
    /// and reads no lines until then, as GRBL does while it decelerates.
    pub jog_cancel_decel: f64,
    /// How long a feed hold takes to stop a move, simulated seconds. The controller reports
    /// `Hold:1` until then, ignores a cycle start, and a reset loses the position (ALARM:3).
    pub hold_decel: f64,
    /// GRBL's jog-cancel race. A 0x85 that arrives within this many simulated seconds after a
    /// jog has ended finds the controller Idle and puts it in a hidden hold: it still reports
    /// Idle and answers `?`, but reads no more lines until a cycle start (`~`) or a reset.
    pub jog_cancel_stall_window: f64,
    /// Fault injection: enter that hidden hold as soon as the Nth jog motion ends (1-based).
    pub stall_after_jog: Option<usize>,
    /// How long the controller hears nothing after a command that writes its memory (G10,
    /// G28.1, G30.1), simulated seconds: bytes that arrive meanwhile are lost.
    pub memory_write: f64,
    /// 0x85 also throws away unread input, with no answer, like the controller on the
    /// Shapeoko 5 Pro appears to (grblHAL does this; stock GRBL 1.1 doesn't).
    pub jog_cancel_flushes_rx: bool,
}

impl Default for SimOptions {
    fn default() -> Self {
        SimOptions {
            speed: 1.0,
            homing_enabled: true,
            soft_limits: false,
            max_travel: [1250.0, 1250.0, 150.0],
            g54: [0.0; 3],
            homing_dir: 0,
            origin_at_home: false,
            homing_secs: 2.0,
            always_reports: false,
            probe_z_machine: Some(-80.0),
            probe_x_min_machine: None,
            probe_y_min_machine: None,
            bitzero: None,
            error_on_line: None,
            disconnect_after_lines: None,
            drop_ok_on_jog: None,
            drop_line: None,
            jog_cancel_decel: 0.0,
            hold_decel: 0.0,
            jog_cancel_stall_window: 0.0,
            stall_after_jog: None,
            memory_write: 0.04,
            jog_cancel_flushes_rx: false,
        }
    }
}

/// Counters that tell a test whether the sender behaved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SimStats {
    /// Bytes that arrived while the 128-byte RX buffer was full (and were lost).
    pub rx_overflows: u64,
    /// Bytes of lines that arrived while the controller was writing its memory (and were lost).
    pub deaf_bytes: u64,
    /// Newline-terminated lines received.
    pub lines_received: u64,
    /// Most bytes ever waiting in the RX buffer.
    pub max_rx_used: usize,
}

/// Shared counters behind [`SimStatsHandle`].
#[derive(Debug, Default)]
pub(crate) struct StatsInner {
    pub rx_overflows: AtomicU64,
    pub deaf_bytes: AtomicU64,
    pub lines_received: AtomicU64,
    pub max_rx_used: AtomicUsize,
    /// Someone is pressing the probe input (the BitSetter button) by hand.
    pub probe_pressed: std::sync::atomic::AtomicBool,
    /// A limit switch has just been hit.
    pub limit_hit: std::sync::atomic::AtomicBool,
}

/// A cloneable handle to a simulator's [`SimStats`]. It stays valid after the transport has
/// been moved into another thread (or dropped).
#[derive(Clone, Debug)]
pub struct SimStatsHandle(Arc<StatsInner>);

impl SimStatsHandle {
    /// Press (true) or let go of (false) the probe input by hand, like a finger on the BitSetter.
    pub fn press_probe(&self, on: bool) {
        self.0.probe_pressed.store(on, Ordering::Relaxed);
    }
    /// Run into a limit switch, with hard limits on ($21=1): the machine stops dead.
    pub fn hit_limit(&self) {
        self.0.limit_hit.store(true, Ordering::Relaxed);
    }
    pub fn get(&self) -> SimStats {
        SimStats {
            rx_overflows: self.0.rx_overflows.load(Ordering::Relaxed),
            deaf_bytes: self.0.deaf_bytes.load(Ordering::Relaxed),
            lines_received: self.0.lines_received.load(Ordering::Relaxed),
            max_rx_used: self.0.max_rx_used.load(Ordering::Relaxed),
        }
    }
}

/// State shared between the transport and its worker thread.
struct Shared {
    core: Mutex<Core>,
    /// Signalled when output appears (wakes `read`) and when input arrives (wakes the worker).
    cv: Condvar,
}

struct Core {
    sim: Sim,
    /// Wall-clock time up to which the simulation has been advanced.
    last: Instant,
    speed: f64,
    shutdown: bool,
}

impl Core {
    /// Bring the simulation up to the current wall-clock time and process input.
    fn tick(&mut self) {
        // Advance in small slices so lines waiting for planner space are planned between
        // slices, instead of the planner draining during one long jump.
        const SLICE: f64 = 0.02; // simulated seconds
        let now = Instant::now();
        let mut dt = now.duration_since(self.last).as_secs_f64() * self.speed;
        self.last = now;
        loop {
            let d = dt.min(SLICE);
            self.sim.advance(d);
            self.sim.pump();
            dt -= d;
            if dt <= 0.0 {
                break;
            }
        }
    }
}

/// The simulator as a [`Transport`]. A worker thread advances simulated time; dropping the
/// transport stops it.
pub struct SimTransport {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    stats: SimStatsHandle,
}

impl SimTransport {
    /// Power up a simulated controller. The startup banner is ready to read immediately.
    pub fn new(opts: SimOptions) -> Self {
        let stats = Arc::new(StatsInner::default());
        let speed = if opts.speed > 0.0 { opts.speed } else { 1.0 };
        let core = Core {
            sim: Sim::new(opts, stats.clone()),
            last: Instant::now(),
            speed,
            shutdown: false,
        };
        let shared = Arc::new(Shared {
            core: Mutex::new(core),
            cv: Condvar::new(),
        });
        let worker = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("gantry-sim".into())
                .spawn(move || worker(&shared))
                .expect("spawn simulator thread")
        };
        SimTransport {
            shared,
            worker: Some(worker),
            stats: SimStatsHandle(stats),
        }
    }

    /// Current counters.
    pub fn stats(&self) -> SimStats {
        self.stats.get()
    }

    /// A handle to the counters that outlives moving the transport elsewhere.
    pub fn stats_handle(&self) -> SimStatsHandle {
        self.stats.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Core> {
        self.shared.core.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Worker loop: tick often while something is happening, rarely when idle. Writes wake it.
fn worker(shared: &Shared) {
    let mut core = shared.core.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if core.shutdown {
            return;
        }
        core.tick();
        if core.sim.has_output() || core.sim.is_disconnected() {
            shared.cv.notify_all();
        }
        let wait = if core.sim.is_active() {
            Duration::from_millis(1)
        } else {
            Duration::from_millis(20)
        };
        core = shared
            .cv
            .wait_timeout(core, wait)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

impl Transport for SimTransport {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let deadline = Instant::now() + timeout;
        let mut core = self.lock();
        loop {
            if core.sim.is_disconnected() {
                return Err(machine::disconnected_error());
            }
            if core.sim.has_output() {
                return Ok(core.sim.take_output(buf));
            }
            let now = Instant::now();
            if now >= deadline || buf.is_empty() {
                return Ok(0);
            }
            core = self
                .shared
                .cv
                .wait_timeout(core, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        let mut core = self.lock();
        // Catch up first so realtime bytes (status, hold) see the current position.
        core.tick();
        let result = core.sim.receive(data);
        core.sim.pump();
        drop(core);
        self.shared.cv.notify_all();
        result
    }

    fn name(&self) -> String {
        "Simulator".into()
    }
}

impl Drop for SimTransport {
    fn drop(&mut self) {
        self.lock().shutdown = true;
        self.shared.cv.notify_all();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
