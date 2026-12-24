//! Events pushed from Rust to the UI. They are listed in docs/ARCHITECTURE.md, "Events".

use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Connection {
        state: &'static str, // disconnected | connecting | connected
        port: Option<String>,
        firmware: Option<String>,
        error: Option<String>,
    },
    Status {
        state: String,
        sub_state: Option<u32>,
        mpos: [f64; 3],
        wpos: [f64; 3],
        wco: [f64; 3],
        feed: f64,
        spindle: f64,
        ov: [u32; 3],
        pins: String,
        buffer: Option<[u32; 2]>,
    },
    Console {
        kind: &'static str, // sent | recv | ok | error | alarm | msg | info
        text: String,
    },
    Job(JobEvent),
    Settings {
        values: BTreeMap<String, String>,
    },
    Offsets {
        #[serde(flatten)]
        values: BTreeMap<String, serde_json::Value>,
    },
    Modal {
        text: String,
        wcs: String,
        units: String,
    },
    /// Travel guard and firmware safety settings (soft limits, homing).
    Safety {
        homed: bool,
        homing_enabled: Option<bool>,
        /// Homing is off, so nothing is measured from the home corner: lifts go to a height
        /// above the work instead, and "go to the front" and the like are refused.
        no_home: bool,
        /// Axes whose zero has to be set again: the controller restarted on a machine that
        /// can't home.
        zero_stale: [bool; 3],
        soft_limits: Option<bool>,
        guard: bool,
        require_home: bool,
        /// `$130..$132`, mm.
        travel: Option<[f64; 3]>,
        /// The same as machine positions, lowest and highest per axis.
        range: Option<[[f64; 2]; 3]>,
        /// Axes that home at their low end (left, front).
        home_low: [bool; 3],
        /// How long machine positions go on meaning what they mean now: `None` when they count
        /// from the home switches, else a name for this stretch (see `Snapshot::knows`).
        place: Option<String>,
        /// Position lost to a controller restart: where it was. None once dismissed.
        recover: Option<crate::machine::Recover>,
    },
    Alarm {
        code: u32,
        text: String,
    },
    Probe {
        pos: [f64; 3],
        ok: bool,
    },
    Toast {
        level: &'static str, // info | warn | error
        text: String,
    },
    /// XY-only BitZero bore probe (Square to stock): the bore centre, which is the stock
    /// corner, in machine coordinates. No zero was changed.
    Bore {
        corner: &'static str,
        centre: [f64; 2],
    },
    JobLoaded {
        analysis: serde_json::Value,
    },
    /// A line in the AI agent's chat (see agent/).
    Agent {
        entry: serde_json::Value,
    },
    /// Settings that were changed: by the phone (its jog step and speed) or by a screen. Every
    /// other screen takes `patch` into its own; `from` is the screen that made the change.
    Prefs {
        patch: serde_json::Value,
        from: Option<String>,
    },
    /// A saved CAM job changed: a screen or the assistant saved it (`stamp` is its new version),
    /// or it was deleted (`stamp` is empty). See camjobs.rs.
    CamSaved {
        file: String,
        stamp: String,
    },
    /// The desktop program closes in a moment: the screen sends what it hasn't saved yet.
    Closing,
    C2d {
        state: &'static str,
        file: String,
        text: String,
    },
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct JobEvent {
    pub state: &'static str,
    pub name: Option<String>,
    pub total: usize,
    pub sent: usize,
    pub acked: usize,
    pub elapsed_ms: u64,
    pub remaining_ms: Option<u64>,
    pub message: Option<String>,
    pub error_line: Option<usize>,
    /// 1-based source line of the last acknowledged job line (for the viewer's progress).
    pub src_line: usize,
    /// Tool number while in `tool_change`.
    pub tool: Option<u32>,
    pub check_mode: bool,
    /// Paused job with the controller freed for jogging (`Machine::free_to_jog`).
    #[serde(default)]
    pub free: bool,
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

pub fn console(kind: &'static str, text: impl Into<String>) -> Event {
    Event::Console { kind, text: text.into() }
}

pub fn toast(level: &'static str, text: impl Into<String>) -> Event {
    Event::Toast { level, text: text.into() }
}
