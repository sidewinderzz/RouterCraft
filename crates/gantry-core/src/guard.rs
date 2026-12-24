//! Travel guard: every line RouterCraft sends is checked against the machine's travel before it
//! goes out, so no macro, plug-in, job or typed command can drive an axis into its end stop.
//!
//! The guard follows GRBL's modal state (units, G90/G91, plane, work offsets) from the lines
//! it lets through, and the machine position they command. On a stock GRBL 1.1 controller machine
//! coordinates run from `-$13x` to `0` on each axis (0 = where homing leaves it).
//!
//! What happens to a line:
//! - inside the envelope: sent as is;
//! - a straight Z-only move up past the top: capped just below the top (always safe: it only
//!   goes less high);
//! - a probe move (G38.x) past the end of travel: shortened to fit (a probe stops on contact
//!   anyway, and GRBL would alarm on it with soft limits on);
//! - anything else past the end of travel: blocked, with a plain reason;
//! - when the guard can't know where a move ends (after a probe, a jog, an offset change),
//!   the caller waits until the machine is idle and calls [`Guard::sync`] from the status report.

use crate::job::words;

/// Machine-coordinate travel, mm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Envelope {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Envelope {
    /// From `$130..$132` (stock GRBL: machine coordinates run -travel..0).
    pub fn from_travel(t: [f64; 3]) -> Envelope {
        Envelope { min: [-t[0], -t[1], -t[2]], max: [0.0; 3] }
    }

}

/// How far below the top a capped Z move stops, mm.
pub const TOP_MARGIN: f64 = 1.0;
/// How far inside the end of travel a shortened probe move stops, mm.
pub const PROBE_MARGIN: f64 = 0.5;
const EPS: f64 = 0.001;

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Send the line as is.
    Ok,
    /// Send this line instead (the note says what changed).
    Rewrite { line: String, note: String },
    /// Don't send it.
    Block(String),
    /// Position or offsets unknown: wait until the machine is idle, `sync`, and ask again.
    NeedSync,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Motion {
    Rapid,
    Feed,
    ArcCw,
    ArcCcw,
    Probe,
    Cancel,
}

#[derive(Debug, Clone)]
pub struct Guard {
    inches: bool,
    incremental: bool,
    motion: Motion,
    /// 17, 18 or 19.
    plane: u8,
    /// Active work coordinate system, 0..=5 for G54..G59.
    wcs: usize,
    /// Commanded machine position per axis (mm), if known.
    pos: [Option<f64>; 3],
    /// Total work offset (work = machine - wco), if known.
    wco: Option<[f64; 3]>,
    /// G54..G59 offsets, G92 offset and tool length offset from `$#`, if known.
    table: Option<Table>,
    /// The BitSetter: nothing may go down there except the measurement itself.
    pub keepout: Option<Keepout>,
    /// The block being checked is the BitSetter measurement: `keepout` doesn't apply.
    pub keepout_exempt: bool,
    /// A job is starting (or carrying on after a tool change) from wherever the spindle was
    /// left. Until it has moved in X/Y, a Z-only move down is skipped: Z stays up for the
    /// trip over. See `hold_z`.
    pub hold_z_until_xy: bool,
}

/// A spot the tool must not be lowered onto (machine mm).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Keepout {
    pub x: f64,
    pub y: f64,
    /// Half the side of the square around it.
    pub half: f64,
    /// Going down is fine as long as it ends at or above this machine Z.
    pub z_min: f64,
}

impl Keepout {
    fn over(&self, x: f64, y: f64) -> bool {
        (x - self.x).abs() <= self.half && (y - self.y).abs() <= self.half
    }
}

pub const BITSETTER_BLOCK: &str = "down onto the BitSetter. The spindle is over it: move it over the stock first";
/// Note for a Z move skipped by `hold_z_until_xy`.
pub const HELD_Z: &str = "skipped: it goes down before the first move over in X/Y. Z stays up until the bit is over its start point";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Table {
    pub wcs: [[f64; 3]; 6],
    pub g92: [f64; 3],
    pub tlo: f64,
    pub g28: [f64; 3],
    pub g30: [f64; 3],
}

impl Default for Guard {
    fn default() -> Self {
        Guard { inches: false, incremental: false, motion: Motion::Rapid, plane: 17, wcs: 0, pos: [None; 3], wco: None, table: None, keepout: None, keepout_exempt: false, hold_z_until_xy: false }
    }
}

const AXES: [char; 3] = ['X', 'Y', 'Z'];

fn axis_name(i: usize) -> char {
    AXES[i]
}

/// What going past `limit` on axis `i` means, in plain words.
fn where_past(i: usize, high: bool) -> &'static str {
    match (i, high) {
        (0, true) => "past the right end of X travel",
        (0, false) => "past the left end of X travel",
        (1, true) => "past the back end of Y travel",
        (1, false) => "past the front end of Y travel",
        (2, true) => "above the top of Z travel",
        _ => "below the bottom of Z travel",
    }
}

fn fmt(v: f64, inches: bool) -> String {
    let s = if inches { format!("{v:.4}") } else { format!("{v:.3}") };
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" || s.is_empty() {
        "0".into()
    } else {
        s
    }
}

/// Parsed words of one line.
struct Block {
    ws: Vec<(char, String)>,
    g: Vec<f64>,
    axis: [Option<f64>; 3],
    ijk: [Option<f64>; 3],
    r: Option<f64>,
    l: Option<f64>,
    p: Option<f64>,
}

fn parse(line: &str) -> Option<Block> {
    let ws = words(line);
    let mut b = Block { ws: vec![], g: vec![], axis: [None; 3], ijk: [None; 3], r: None, l: None, p: None };
    for (c, t) in &ws {
        let v: f64 = t.parse().ok()?;
        match c {
            'G' => b.g.push((v * 10.0).round() / 10.0),
            'X' => b.axis[0] = Some(v),
            'Y' => b.axis[1] = Some(v),
            'Z' => b.axis[2] = Some(v),
            'I' => b.ijk[0] = Some(v),
            'J' => b.ijk[1] = Some(v),
            'K' => b.ijk[2] = Some(v),
            'R' => b.r = Some(v),
            'L' => b.l = Some(v),
            'P' => b.p = Some(v),
            _ => {}
        }
    }
    b.ws = ws;
    Some(b)
}

impl Guard {
    /// After a reset: GRBL's power-up modal state, position unknown.
    pub fn reset(&mut self) {
        *self = Guard { table: self.table, keepout: self.keepout, ..Guard::default() };
    }

    /// Take position and work offset from an idle status report.
    pub fn sync(&mut self, mpos: [f64; 3], wco: [f64; 3]) {
        self.pos = [Some(mpos[0]), Some(mpos[1]), Some(mpos[2])];
        self.wco = Some(wco);
    }

    /// Position is no longer known (a jog, homing, a probe).
    pub fn lose_position(&mut self) {
        self.pos = [None; 3];
    }

    /// The active work offset: 1 for G54 ... 6 for G59.
    pub fn wcs_number(&self) -> usize {
        self.wcs + 1
    }

    /// Machine position after the lines so far, `None` for an axis it lost track of.
    pub fn position(&self) -> [Option<f64>; 3] {
        self.pos
    }

    pub fn position_known(&self) -> bool {
        self.pos.iter().all(Option::is_some) && self.wco.is_some()
    }

    /// The offsets table from `$#` (mm).
    pub fn set_table(&mut self, t: Option<Table>) {
        self.table = t;
    }

    /// Modal state from a `$G` report (`G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0`).
    pub fn set_modal(&mut self, gc: &str) {
        for w in gc.split_whitespace() {
            match w {
                "G0" => self.motion = Motion::Rapid,
                "G1" => self.motion = Motion::Feed,
                "G2" => self.motion = Motion::ArcCw,
                "G3" => self.motion = Motion::ArcCcw,
                "G38.2" | "G38.3" | "G38.4" | "G38.5" => self.motion = Motion::Probe,
                "G80" => self.motion = Motion::Cancel,
                "G17" => self.plane = 17,
                "G18" => self.plane = 18,
                "G19" => self.plane = 19,
                "G20" => self.inches = true,
                "G21" => self.inches = false,
                "G90" => self.incremental = false,
                "G91" => self.incremental = true,
                _ => {
                    if let Some(n) = w.strip_prefix("G5").and_then(|d| d.parse::<usize>().ok()) {
                        if (4..=9).contains(&n) {
                            self.wcs = n - 4;
                        }
                    }
                }
            }
        }
    }

    /// Follow a line whose end point can't be worked out: take its modes (units, G90/G91,
    /// plane, work offset) and forget the position.
    pub fn assume(&mut self, line: &str) {
        self.lose_position();
        if line.starts_with('$') {
            return;
        }
        let Some(b) = parse(line) else { return };
        self.take_modes(&b);
        if b.axis[0].is_some() || b.axis[1].is_some() {
            self.hold_z_until_xy = false;
        }
        if ends_program(line) {
            self.program_end();
        }
    }

    /// Follow a line that is sent without being checked (the travel guard is off), so the
    /// position and the modes stay known.
    pub fn follow(&mut self, line: &str) {
        let keep = self.keepout.take();
        self.hold_z_until_xy = false;
        let huge = Envelope { min: [-1e12; 3], max: [1e12; 3] };
        if self.evaluate(line, &huge, false) != Verdict::Ok {
            self.assume(line);
        }
        self.keepout = keep;
    }

    /// Would this line feed (G1/G2/G3) to below work Z0, into the stock? None: the position
    /// isn't known, so it can't be said.
    pub fn feeds_below_zero(&self, line: &str) -> Option<bool> {
        if line.starts_with('$') || !Guard::moves(line) {
            return Some(false);
        }
        let mut g = self.clone();
        g.keepout = None;
        let huge = Envelope { min: [-1e12; 3], max: [1e12; 3] };
        match g.evaluate(line, &huge, false) {
            Verdict::NeedSync => return None,
            Verdict::Block(_) => return Some(false), // a G28/G30 trip: a rapid, not a cut
            _ => {}
        }
        if !matches!(g.motion, Motion::Feed | Motion::ArcCw | Motion::ArcCcw) {
            return Some(false);
        }
        let (Some(z), Some(w)) = (g.pos[2], g.wco) else { return None };
        Some(z - w[2] < -0.001)
    }

    /// Does this line move the machine (so it needs a homed machine)?
    pub fn moves(line: &str) -> bool {
        if line.starts_with("$H") || line.starts_with("$J=") {
            return true;
        }
        if line.starts_with('$') {
            return false;
        }
        let Some(b) = parse(line) else { return false };
        let offsets_only = b.g.iter().any(|g| [10.0, 92.0, 28.1, 30.1, 43.1].contains(g));
        let goes_home = b.g.iter().any(|g| *g == 28.0 || *g == 30.0);
        goes_home || (!offsets_only && b.axis.iter().any(Option::is_some))
    }

    fn scale(&self) -> f64 {
        if self.inches {
            25.4
        } else {
            1.0
        }
    }

    /// One line on a controller with homing off. Machine positions there count from wherever the
    /// spindle sat at power-on, so "G53 G0 Z-5", a lift to near the top on a homed machine, can
    /// be a rapid into the stock. Such a line becomes a real lift: up to `clear` (mm above work
    /// Z0) and never down. Anything aimed at the home corner is refused.
    pub fn without_homing(&self, line: &str, clear: f64) -> Verdict {
        if needs_home_corner(line) {
            return Verdict::Block(NO_HOME.into());
        }
        if line.starts_with('$') {
            return Verdict::Ok;
        }
        let Some(b) = parse(line) else { return Verdict::Ok };
        if !b.g.contains(&53.0) || b.axis[2].is_none() {
            return Verdict::Ok;
        }
        let (Some(z), Some(wco)) = (self.pos[2], self.wco) else { return Verdict::NeedSync };
        let to = wco[2] + clear;
        if to <= z + EPS {
            return Verdict::Rewrite { line: String::new(), note: "skipped: this machine can't home, and the bit is already clear of the work".into() };
        }
        let mut g = self.clone();
        for v in &b.g {
            match *v {
                20.0 => g.inches = true,
                21.0 => g.inches = false,
                _ => {}
            }
        }
        let mut ws = b.ws.clone();
        set_word(&mut ws, 'Z', fmt(to / g.scale(), g.inches));
        Verdict::Rewrite {
            line: join(&ws),
            note: format!("this machine can't home, so the lift goes to {clear:.1} mm above the work zero instead"),
        }
    }

    /// Check a raw `$J=` jog. Jogs don't change the modal state. Relative jogs need the
    /// position, so pass the machine position the jog starts from.
    pub fn check_jog(&self, line: &str, from: [f64; 3], wco: [f64; 3], env: &Envelope) -> Verdict {
        let Some(body) = line.strip_prefix("$J=") else { return Verdict::Ok };
        let mut g = self.clone();
        g.sync(from, wco);
        g.motion = Motion::Feed;
        match g.check(body, env) {
            Verdict::Rewrite { .. } => {
                // Jogs are never rewritten: a jog past the end is refused.
                let mut g = self.clone();
                g.sync(from, wco);
                match g.evaluate(body, env, false) {
                    Verdict::Ok => Verdict::Ok,
                    v => v,
                }
            }
            v => v,
        }
    }

    /// Check one cleaned line. On `Ok`/`Rewrite` the guard's state moves on as if it was sent.
    pub fn check(&mut self, line: &str, env: &Envelope) -> Verdict {
        self.evaluate(line, env, true)
    }

    fn evaluate(&mut self, line: &str, env: &Envelope, allow_rewrite: bool) -> Verdict {
        let v = self.evaluate_moves(line, env, allow_rewrite);
        if matches!(v, Verdict::Ok | Verdict::Rewrite { .. }) && ends_program(line) {
            self.program_end();
        }
        v
    }

    /// M2/M30: GRBL goes back to G1 G17 G54 G90 for whatever is sent next.
    fn program_end(&mut self) {
        self.motion = Motion::Feed;
        self.plane = 17;
        self.incremental = false;
        if self.wcs != 0 {
            self.wcs = 0;
            self.wco = self.table.map(|t| {
                let o = t.wcs[0];
                [o[0] + t.g92[0], o[1] + t.g92[1], o[2] + t.g92[2] + t.tlo]
            });
        }
    }

    /// Take over the modes a line sets, in GRBL's order of execution. Returns its one-off
    /// command (G4, G10, G28 ...), if any, and whether it says G53.
    fn take_modes(&mut self, b: &Block) -> (Option<f64>, bool) {
        let mut non_modal: Option<f64> = None;
        let mut g53 = false;
        let mut motion_given = None;
        for &g in &b.g {
            match g {
                20.0 => self.inches = true,
                21.0 => self.inches = false,
                90.0 => self.incremental = false,
                91.0 => self.incremental = true,
                17.0 => self.plane = 17,
                18.0 => self.plane = 18,
                19.0 => self.plane = 19,
                0.0 => motion_given = Some(Motion::Rapid),
                1.0 => motion_given = Some(Motion::Feed),
                2.0 => motion_given = Some(Motion::ArcCw),
                3.0 => motion_given = Some(Motion::ArcCcw),
                38.2 | 38.3 | 38.4 | 38.5 => motion_given = Some(Motion::Probe),
                80.0 => motion_given = Some(Motion::Cancel),
                53.0 => g53 = true,
                4.0 | 10.0 | 28.0 | 28.1 | 30.0 | 30.1 | 92.0 | 92.1 => non_modal = Some(g),
                43.1 | 49.0 => {
                    self.wco = None;
                    if let Some(t) = self.table.as_mut() {
                        t.tlo = if g == 49.0 { 0.0 } else { b.axis[2].unwrap_or(0.0) * if self.inches { 25.4 } else { 1.0 } };
                    }
                }
                54.0..=59.0 if g.fract() == 0.0 => {
                    let n = (g as usize) - 54;
                    if n != self.wcs {
                        self.wcs = n;
                        self.wco = self.table.map(|t| {
                            let o = t.wcs[n];
                            [o[0] + t.g92[0], o[1] + t.g92[1], o[2] + t.g92[2] + t.tlo]
                        });
                    }
                }
                _ => {}
            }
        }
        if let Some(m) = motion_given {
            self.motion = m;
        }
        (non_modal, g53)
    }

    fn evaluate_moves(&mut self, line: &str, env: &Envelope, allow_rewrite: bool) -> Verdict {
        if line.starts_with('$') {
            if line.starts_with("$H") {
                self.lose_position();
            } else if line.starts_with("$J=") {
                self.lose_position();
            } else if line.starts_with("$RST") {
                self.wco = None;
                self.table = None;
            }
            return Verdict::Ok;
        }
        let Some(b) = parse(line) else { return Verdict::Ok };
        let mut next = self.clone();
        let (non_modal, g53) = next.take_modes(&b);
        let k = next.scale();
        let has_axis = b.axis.iter().any(Option::is_some);

        match non_modal {
            Some(g) if g == 10.0 || g == 92.0 || g == 92.1 => {
                // Offsets change, nothing moves. Work out the new offset at the next sync.
                let touches_active = g != 10.0 || matches!(b.p, Some(p) if p == 0.0 || p as usize == next.wcs + 1);
                if touches_active {
                    next.wco = None;
                }
                next.table = None;
                *self = next;
                return Verdict::Ok;
            }
            Some(g) if g == 28.1 || g == 30.1 || g == 4.0 => {
                if g != 4.0 {
                    next.table = None;
                }
                *self = next;
                return Verdict::Ok;
            }
            Some(g) if g == 28.0 || g == 30.0 => {
                // Optional intermediate point (in the current mode), then the stored position.
                if has_axis {
                    let mut target = next.pos;
                    for i in 0..3 {
                        if let Some(v) = b.axis[i] {
                            target[i] = match self.axis_target(&next, i, v * k, g53) {
                                Some(t) => Some(t),
                                None => return Verdict::NeedSync,
                            };
                        }
                    }
                    if let Some(r) = out_of(env, &target, &b.axis) {
                        return Verdict::Block(r);
                    }
                }
                let Some(t) = next.table else {
                    return Verdict::Block(format!(
                        "RouterCraft doesn't know the stored G{} position yet, so it can't check this move.",
                        g as u32
                    ));
                };
                let stored = if g == 28.0 { t.g28 } else { t.g30 };
                let all = [Some(stored[0]), Some(stored[1]), Some(stored[2])];
                if let Some(r) = out_of(env, &all, &[Some(0.0); 3]) {
                    return Verdict::Block(format!("The stored G{} position is {r}", g as u32));
                }
                next.lose_position();
                *self = next;
                return Verdict::Ok;
            }
            _ => {}
        }

        if !has_axis || next.motion == Motion::Cancel {
            *self = next;
            return Verdict::Ok;
        }

        // Target, machine mm.
        let mut target = next.pos;
        for i in 0..3 {
            if let Some(v) = b.axis[i] {
                match self.axis_target(&next, i, v * k, g53) {
                    Some(t) => target[i] = Some(t),
                    None => return Verdict::NeedSync,
                }
            }
        }

        let z_word = b.axis[2].is_some();
        let xy_word = b.axis[0].is_some() || b.axis[1].is_some();
        if z_word && !xy_word && !g53 && next.hold_z_until_xy && matches!(next.motion, Motion::Rapid | Motion::Feed) {
            // A job's opening "go to clearance height" is written for a spindle already over
            // the stock. From the top of travel (or over the BitSetter) it is a plunge at
            // whatever spot the spindle was left. Stay up; the next Z move after X/Y runs.
            let (Some(fz), Some(tz)) = (next.pos[2], target[2]) else { return Verdict::NeedSync };
            if tz < fz - EPS {
                if !allow_rewrite {
                    return Verdict::Ok;
                }
                *self = next;
                return Verdict::Rewrite { line: String::new(), note: HELD_Z.into() };
            }
        }
        if let (Some(k), false) = (next.keepout, next.keepout_exempt) {
            // Ending low over the BitSetter, whether by coming down or by sliding in sideways.
            // Going up there is always fine.
            let (Some(tx), Some(ty)) = (target[0], target[1]) else { return Verdict::NeedSync };
            if k.over(tx, ty) {
                let (Some(tz), Some(fz)) = (target[2], next.pos[2]) else { return Verdict::NeedSync };
                if tz < k.z_min - EPS && tz <= fz + EPS {
                    return Verdict::Block(BITSETTER_BLOCK.into());
                }
            }
        }
        if xy_word {
            next.hold_z_until_xy = false;
        }

        match next.motion {
            Motion::Probe => {
                let mut clamped = b.ws.clone();
                let mut notes = vec![];
                for i in 0..3 {
                    let (Some(_), Some(t)) = (b.axis[i], target[i]) else { continue };
                    let (lo, hi) = (env.min[i] + PROBE_MARGIN, env.max[i] - PROBE_MARGIN);
                    if t < env.min[i] - EPS || t > env.max[i] + EPS {
                        let c = t.clamp(lo, hi);
                        let shown = if g53 {
                            c
                        } else if next.incremental {
                            match next.pos[i] {
                                Some(p) => c - p,
                                None => return Verdict::NeedSync,
                            }
                        } else {
                            match next.wco {
                                Some(w) => c - w[i],
                                None => return Verdict::NeedSync,
                            }
                        };
                        set_word(&mut clamped, axis_name(i), fmt(shown / k, next.inches));
                        notes.push(format!("{} probe shortened to stay inside travel", axis_name(i)));
                    }
                }
                next.lose_position();
                *self = next;
                if notes.is_empty() || !allow_rewrite {
                    if !notes.is_empty() {
                        return Verdict::Block(notes.join(", "));
                    }
                    return Verdict::Ok;
                }
                Verdict::Rewrite { line: join(&clamped), note: notes.join(", ") }
            }
            Motion::Rapid | Motion::Feed => {
                if let Some(reason) = out_of(env, &target, &b.axis) {
                    // A straight move up in Z only: cap it below the top instead.
                    let z_only = b.axis[0].is_none() && b.axis[1].is_none() && b.axis[2].is_some();
                    let tz = target[2].unwrap_or(0.0);
                    if allow_rewrite && z_only && tz > env.max[2] {
                        let c = env.max[2] - TOP_MARGIN;
                        let from = next.pos[2];
                        if from.is_some_and(|f| f >= c) {
                            // Already at or above the cap: just don't move.
                            next.pos[2] = from;
                            *self = next;
                            return Verdict::Rewrite {
                                line: String::new(),
                                note: "Z move up skipped: already at the top of travel".into(),
                            };
                        }
                        let shown = if g53 {
                            c
                        } else if next.incremental {
                            match from {
                                Some(p) => c - p,
                                None => return Verdict::NeedSync,
                            }
                        } else {
                            match next.wco {
                                Some(w) => c - w[2],
                                None => return Verdict::NeedSync,
                            }
                        };
                        let mut ws = b.ws.clone();
                        set_word(&mut ws, 'Z', fmt(shown / k, next.inches));
                        next.pos = target;
                        next.pos[2] = Some(c);
                        *self = next;
                        return Verdict::Rewrite {
                            line: join(&ws),
                            note: format!("Z capped {} mm below the top of travel (it asked to go {:.1} mm past it)", TOP_MARGIN, tz - env.max[2]),
                        };
                    }
                    return Verdict::Block(reason);
                }
                next.pos = target;
                *self = next;
                Verdict::Ok
            }
            Motion::ArcCw | Motion::ArcCcw => {
                let (a0, a1, lin) = match next.plane {
                    18 => (2usize, 0usize, 1usize),
                    19 => (1, 2, 0),
                    _ => (0, 1, 2),
                };
                let (Some(sa), Some(sb)) = (next.pos[a0], next.pos[a1]) else { return Verdict::NeedSync };
                let (Some(ea), Some(eb)) = (target[a0], target[a1]) else { return Verdict::NeedSync };
                let cw = next.motion == Motion::ArcCw;
                let center = if let Some(r) = b.r {
                    match r_center(sa, sb, ea, eb, r * k, cw) {
                        Some(c) => c,
                        None => return Verdict::Ok, // GRBL will reject it (error:33)
                    }
                } else {
                    (sa + b.ijk[a0].unwrap_or(0.0) * k, sb + b.ijk[a1].unwrap_or(0.0) * k)
                };
                let (lo, hi) = arc_bounds((sa, sb), (ea, eb), center, cw, b.r.is_none());
                let mut probe_pts = vec![];
                let mut p = target;
                p[a0] = Some(lo.0);
                p[a1] = Some(lo.1);
                probe_pts.push(p);
                let mut p = target;
                p[a0] = Some(hi.0);
                p[a1] = Some(hi.1);
                probe_pts.push(p);
                let all = [Some(0.0); 3];
                let mut mask = [None; 3];
                mask[a0] = Some(0.0);
                mask[a1] = Some(0.0);
                if b.axis[lin].is_some() {
                    mask[lin] = Some(0.0);
                }
                let _ = all;
                for pt in probe_pts.iter().chain(std::iter::once(&target)) {
                    if let Some(r) = out_of(env, pt, &mask) {
                        return Verdict::Block(format!("This arc goes {r}"));
                    }
                }
                next.pos = target;
                *self = next;
                Verdict::Ok
            }
            Motion::Cancel => {
                *self = next;
                Verdict::Ok
            }
        }
    }

    /// Machine target for one axis word (already in mm).
    fn axis_target(&self, next: &Guard, i: usize, v_mm: f64, g53: bool) -> Option<f64> {
        if g53 {
            Some(v_mm)
        } else if next.incremental {
            next.pos[i].map(|p| p + v_mm)
        } else {
            next.wco.map(|w| v_mm + w[i])
        }
    }
}

/// Is the first move in these lines a probe toward the work (G38.2 or G38.3)?
pub fn probes_first(lines: &[String]) -> bool {
    lines.iter().filter_map(|l| crate::job::clean_line(l)).find(|l| Guard::moves(l)).and_then(|l| parse(&l)).is_some_and(|b| b.g.iter().any(|g| *g == 38.2 || *g == 38.3))
}

/// Does this line end the program (M2 or M30)?
fn ends_program(line: &str) -> bool {
    !line.starts_with('$') && words(line).iter().any(|(c, t)| *c == 'M' && t.parse::<f64>().is_ok_and(|v| v == 2.0 || v == 30.0))
}

/// Why a line that names a machine position can't run on a controller with homing off.
pub const NO_HOME: &str = "to a spot measured from the home corner. Homing is off on this controller ($22=0), so nothing knows where that is";

/// How high above work Z0 a lift goes on a machine that can't home when no job is loaded, and how
/// far above the highest Z of a job that never lifts by itself, mm.
pub const NO_HOME_LIFT: f64 = 10.0;

/// Does this line go to a place counted from the home corner in X or Y, or to a stored G28/G30
/// spot? On a machine that can't home that place is unknown. (A Z-only `G53` lift is handled
/// apart, see [`Guard::without_homing`].)
pub fn needs_home_corner(line: &str) -> bool {
    if line.starts_with("$J=") {
        return line.contains("G53");
    }
    if line.starts_with('$') {
        return false;
    }
    let Some(b) = parse(line) else { return false };
    if b.g.iter().any(|g| *g == 28.0 || *g == 30.0) {
        return true;
    }
    b.g.contains(&53.0) && (b.axis[0].is_some() || b.axis[1].is_some())
}

/// First axis (of those given in `mask`) outside the envelope, as a reason.
fn out_of(env: &Envelope, target: &[Option<f64>; 3], mask: &[Option<f64>; 3]) -> Option<String> {
    for i in 0..3 {
        if mask[i].is_none() {
            continue;
        }
        let Some(t) = target[i] else { continue };
        if t > env.max[i] + EPS {
            return Some(format!(
                "{} {:.1} mm {} (machine {} {:.1}, limit {:.1})",
                axis_name(i),
                t - env.max[i],
                where_past(i, true),
                axis_name(i),
                t,
                env.max[i]
            ));
        }
        if t < env.min[i] - EPS {
            return Some(format!(
                "{} {:.1} mm {} (machine {} {:.1}, limit {:.1})",
                axis_name(i),
                env.min[i] - t,
                where_past(i, false),
                axis_name(i),
                t,
                env.min[i]
            ));
        }
    }
    None
}

fn set_word(ws: &mut Vec<(char, String)>, letter: char, value: String) {
    if let Some(w) = ws.iter_mut().find(|w| w.0 == letter) {
        w.1 = value;
    }
}

fn join(ws: &[(char, String)]) -> String {
    ws.iter().map(|(c, t)| format!("{c}{t}")).collect()
}

/// Centre of an R-format arc (GRBL's formula). Negative R = the long way round.
fn r_center(sa: f64, sb: f64, ea: f64, eb: f64, r: f64, cw: bool) -> Option<(f64, f64)> {
    let x = ea - sa;
    let y = eb - sb;
    let mut h_x2_div_d = 4.0 * r * r - x * x - y * y;
    if h_x2_div_d < 0.0 {
        return None;
    }
    let d = x.hypot(y);
    if d == 0.0 {
        return None;
    }
    h_x2_div_d = -h_x2_div_d.sqrt() / d;
    if !cw {
        h_x2_div_d = -h_x2_div_d;
    }
    if r < 0.0 {
        h_x2_div_d = -h_x2_div_d;
    }
    let i = 0.5 * (x - y * h_x2_div_d);
    let j = 0.5 * (y + x * h_x2_div_d);
    Some((sa + i, sb + j))
}

/// Bounding box of an arc in its plane.
fn arc_bounds(s: (f64, f64), e: (f64, f64), c: (f64, f64), cw: bool, ijk: bool) -> ((f64, f64), (f64, f64)) {
    use std::f64::consts::{PI, TAU};
    let r = (s.0 - c.0).hypot(s.1 - c.1);
    let a_s = (s.1 - c.1).atan2(s.0 - c.0);
    let a_e = (e.1 - c.1).atan2(e.0 - c.0);
    // Sweep from start to end in the arc's direction.
    let mut sweep = if cw { a_s - a_e } else { a_e - a_s };
    if sweep <= 1e-9 {
        sweep += TAU;
    }
    let full = ijk && (s.0 - e.0).abs() < 1e-6 && (s.1 - e.1).abs() < 1e-6;
    let mut lo = (s.0.min(e.0), s.1.min(e.1));
    let mut hi = (s.0.max(e.0), s.1.max(e.1));
    for q in 0..4 {
        let ang = q as f64 * PI / 2.0;
        let mut d = if cw { a_s - ang } else { ang - a_s };
        d = d.rem_euclid(TAU);
        if full || d < sweep {
            let p = (c.0 + r * ang.cos(), c.1 + r * ang.sin());
            lo = (lo.0.min(p.0), lo.1.min(p.1));
            hi = (hi.0.max(p.0), hi.1.max(p.1));
        }
    }
    (lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Envelope {
        Envelope::from_travel([1250.0, 1250.0, 150.0])
    }

    /// Homed, at machine (-600, -600, -10), work zero at machine (-1000, -1100, -100).
    fn at() -> Guard {
        let mut g = Guard::default();
        g.sync([-600.0, -600.0, -10.0], [-1000.0, -1100.0, -100.0]);
        g
    }

    #[test]
    fn inside_moves_pass() {
        let mut g = at();
        assert_eq!(g.check("G0X10Y10", &env()), Verdict::Ok);
        assert_eq!(g.check("G1Z-5F300", &env()), Verdict::Ok);
        assert_eq!(g.check("G53G0Z-3", &env()), Verdict::Ok);
        assert_eq!(g.check("G53G0X-0.5Y-1219.5", &env()), Verdict::Ok);
    }

    #[test]
    fn z_up_past_top_is_capped() {
        // Work Z0 is 100 mm below the top: "Z0 + 1in" is fine, Z150 is not.
        let mut g = at();
        assert_eq!(g.check("G21G90", &env()), Verdict::Ok);
        assert_eq!(g.check("G1Z25.4F300", &env()), Verdict::Ok);
        match g.check("G0Z150", &env()) {
            Verdict::Rewrite { line, .. } => assert_eq!(line, "G0Z99"),
            v => panic!("{v:?}"),
        }
        // Relative lift from near the top.
        let mut g = Guard::default();
        g.sync([0.0, 0.0, -5.0], [0.0, 0.0, -50.0]);
        match g.check("G91G0Z10", &env()) {
            Verdict::Rewrite { line, .. } => assert_eq!(line, "G91G0Z4"),
            v => panic!("{v:?}"),
        }
        // Inches.
        let mut g = Guard::default();
        g.sync([0.0, 0.0, -10.0], [0.0, 0.0, -20.0]);
        match g.check("G20G0Z1", &env()) {
            Verdict::Rewrite { line, .. } => assert_eq!(line, "G20G0Z0.748"),
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn xy_or_down_past_limits_is_blocked() {
        let mut g = at();
        match g.check("G53G0X-1300", &env()) {
            Verdict::Block(r) => assert!(r.contains("left end of X"), "{r}"),
            v => panic!("{v:?}"),
        }
        match g.check("G0X10Z120", &env()) {
            Verdict::Block(r) => assert!(r.contains("top of Z"), "{r}"),
            v => panic!("{v:?}"),
        }
        match g.check("G1Z-60F100", &env()) {
            Verdict::Block(r) => assert!(r.contains("bottom of Z"), "{r}"),
            v => panic!("{v:?}"),
        }
        // A blocked line doesn't move the guard on.
        assert_eq!(g.check("G0X0Y0", &env()), Verdict::Ok);
    }

    #[test]
    fn probe_is_shortened() {
        // BitSetter: 150 mm probe from machine Z -3 on a 150 mm Z.
        let mut g = Guard::default();
        g.sync([-0.5, -1219.5, -3.0], [0.0; 3]);
        g.check("G91", &env());
        match g.check("G38.2Z-150F300", &env()) {
            Verdict::Rewrite { line, .. } => assert_eq!(line, "G38.2Z-146.5F300"),
            v => panic!("{v:?}"),
        }
        // After a probe the position is unknown: relative moves wait for a sync.
        assert_eq!(g.check("G0Z2", &env()), Verdict::NeedSync);
        g.sync([-0.5, -1219.5, -120.0], [0.0; 3]);
        assert_eq!(g.check("G0Z2", &env()), Verdict::Ok);
    }

    #[test]
    fn offsets_change_needs_sync() {
        let mut g = at();
        assert_eq!(g.check("G10L20P0Z15.5", &env()), Verdict::Ok);
        assert_eq!(g.check("G90G0Z10", &env()), Verdict::NeedSync);
        // Other WCS doesn't matter.
        let mut g = at();
        assert_eq!(g.check("G10L2P3X0Y0", &env()), Verdict::Ok);
        assert_eq!(g.check("G0X0", &env()), Verdict::Ok);
    }

    #[test]
    fn arcs_check_their_bulge() {
        // Start at machine X -5 (5 mm from the right end), CCW half circle of radius 10 to
        // the right would bulge 5 mm past X 0.
        let mut g = Guard::default();
        g.sync([-5.0, -600.0, -10.0], [0.0, 0.0, 0.0]);
        g.check("G90", &env());
        match g.check("G3X-5Y-580I0J10", &env()) {
            Verdict::Block(r) => assert!(r.contains("right end of X"), "{r}"),
            v => panic!("{v:?}"),
        }
        // The other way round stays inside.
        assert_eq!(g.check("G2X-5Y-580I0J10", &env()), Verdict::Ok);
    }

    #[test]
    fn jogs_are_refused_not_rewritten() {
        let g = at();
        assert!(matches!(g.check_jog("$J=G91G21Z50F1000", [-600.0, -600.0, -10.0], [0.0; 3], &env()), Verdict::Block(_)));
        assert_eq!(g.check_jog("$J=G91G21Z5F1000", [-600.0, -600.0, -10.0], [0.0; 3], &env()), Verdict::Ok);
        assert_eq!(g.check_jog("$J=G53X-10Y-10F1000", [-600.0, -600.0, -10.0], [0.0; 3], &env()), Verdict::Ok);
    }

    #[test]
    fn modes_stay_known_when_the_position_is_not() {
        // The travel guard is off and nothing has said where the machine is yet.
        let mut g = Guard::default();
        g.follow("G20G91G55G1X1F20");
        assert!(g.inches && g.incremental && g.wcs == 1 && g.motion == Motion::Feed);
        assert_eq!(g.position(), [None; 3]);
        // A trip to a stored spot nobody has read: its G90 still counts for the next line, and
        // the machine isn't where it was.
        g.sync([-100.0, -100.0, -10.0], [-200.0, -200.0, -20.0]);
        g.follow("G28G90Z0");
        assert!(!g.incremental);
        assert_eq!(g.position(), [None; 3]);
        assert_eq!(g.feeds_below_zero("G28Z0"), Some(false));
    }

    #[test]
    fn program_end_puts_the_modes_back() {
        let mut g = at();
        g.set_table(Some(Table { wcs: [[-1000.0, -1100.0, -100.0], [-500.0, -500.0, -50.0], [0.0; 3], [0.0; 3], [0.0; 3], [0.0; 3]], g92: [0.0; 3], tlo: 0.0, g28: [0.0; 3], g30: [0.0; 3] }));
        assert_eq!(g.check("G55G91G18", &env()), Verdict::Ok);
        assert_eq!(g.check("M30", &env()), Verdict::Ok);
        // Back in G54 and absolute: X10 is machine -990, not 10 past where it was.
        assert_eq!(g.check("X10Y10", &env()), Verdict::Ok);
        assert_eq!(g.pos, [Some(-990.0), Some(-1090.0), Some(-10.0)]);
        assert_eq!((g.motion, g.plane, g.wcs), (Motion::Feed, 17, 0));
    }

    #[test]
    fn a_machine_that_cannot_home_lifts_and_never_plunges() {
        // Switched on with the bit 20 mm above the stock: machine Z0 is there, work Z0 at -20.
        let mut g = Guard::default();
        g.sync([0.0, 0.0, -19.0], [5.0, 5.0, -20.0]);
        // The bit is 1 mm above the stock; "G53 Z-5" must not matter, 12.7 mm clear does.
        assert_eq!(
            g.without_homing("G53G0Z-5", 12.7),
            Verdict::Rewrite { line: "G53G0Z-7.3".into(), note: "this machine can't home, so the lift goes to 12.7 mm above the work zero instead".into() }
        );
        match g.without_homing("G20G53G0Z-0.2", 12.7) {
            Verdict::Rewrite { line, .. } => assert_eq!(line, "G20G53G0Z-0.2874"),
            v => panic!("{v:?}"),
        }
        // Already higher than that: stay, never go down.
        g.sync([0.0, 0.0, 0.0], [5.0, 5.0, -20.0]);
        assert!(matches!(g.without_homing("G53G0Z-5", 12.7), Verdict::Rewrite { line, .. } if line.is_empty()));
        // Spots counted from the home corner are refused; ordinary work moves are left alone.
        for l in ["G53G0X-1Y-1", "G53G0Y-3", "G28", "G91G28Z0", "G30X1", "$J=G53X-10F500", "G53G0X0Z-5"] {
            assert!(matches!(g.without_homing(l, 12.7), Verdict::Block(_)), "{l}");
        }
        for l in ["G0X0Y0", "G1Z-1F300", "G28.1", "G10L20P1Z0", "$H", "M3S1000", "$J=G91X1F500", "G38.2Z-10F50"] {
            assert_eq!(g.without_homing(l, 12.7), Verdict::Ok, "{l}");
        }
        // Not known where the bit is: ask for a look first.
        g.lose_position();
        assert_eq!(g.without_homing("G53G0Z-5", 12.7), Verdict::NeedSync);
    }

    #[test]
    fn axes_that_count_up_from_home() {
        let e = Envelope { min: [0.0, 0.0, -80.0], max: [400.0, 300.0, 0.0] };
        let mut g = Guard::default();
        g.sync([10.0, 10.0, -5.0], [0.0; 3]);
        assert_eq!(g.check("G53G0X390Y290", &e), Verdict::Ok);
        assert!(matches!(g.check("G53G0X-1", &e), Verdict::Block(r) if r.contains("left end")));
        assert!(matches!(g.check("G53G0X401", &e), Verdict::Block(r) if r.contains("right end")));
        assert_eq!(g.check("G53G0Z-3", &e), Verdict::Ok);
    }

    #[test]
    fn a_block_that_probes_before_anything_else() {
        let block = |t: &str| probes_first(&t.lines().map(String::from).collect::<Vec<_>>());
        assert!(block("M5\nG21 G91\n(Z: plate top)\nG38.2 Z-20 F150\nG0 Z2"));
        assert!(!block("G91\nG0 Z5\nG38.2 Z-20 F150"));
        assert!(!block("G91\nG38.4 Z5 F50\nG38.2 Z-20 F150"));
        assert!(!block("M5"));
    }

    #[test]
    fn moves_detection() {
        assert!(Guard::moves("G0X1"));
        assert!(Guard::moves("$H"));
        assert!(!Guard::moves("G10L20P0Z0"));
        assert!(!Guard::moves("$X"));
        assert!(!Guard::moves("M5"));
        assert!(Guard::moves("G28"));
    }
}

#[cfg(test)]
mod bitsetter_tests {
    use super::*;

    fn env() -> Envelope {
        Envelope::from_travel([1250.0, 1250.0, 150.0])
    }
    const K: Keepout = Keepout { x: -0.5, y: -1219.5, half: 30.0, z_min: -18.0 };

    /// Over the BitSetter at the safe height, work Z0 at machine -135.749 (numbers from a real job).
    fn over() -> Guard {
        let mut g = Guard::default();
        g.sync([-0.5, -1219.5, -3.0], [-900.0, -1100.0, -135.749]);
        g.keepout = Some(K);
        g
    }

    #[test]
    fn job_start_holds_z_up_until_xy() {
        let mut g = over();
        g.hold_z_until_xy = true;
        assert_eq!(g.check("G90 G94 G17 G21", &env()), Verdict::Ok);
        assert_eq!(g.check("G53 G0 Z-5", &env()), Verdict::Ok);
        assert_eq!(g.check("G0Z1.27", &env()), Verdict::Rewrite { line: String::new(), note: HELD_Z.into() });
        assert_eq!(g.check("G0Z1.27", &env()), Verdict::Rewrite { line: String::new(), note: HELD_Z.into() });
        assert_eq!(g.check("X124.325Y273.55", &env()), Verdict::Ok);
        // Over the start point: now it may come down.
        assert_eq!(g.check("Z1", &env()), Verdict::Ok);
        assert_eq!(g.check("G1Z-3F300", &env()), Verdict::Ok);
        assert_eq!(g.check("G0Z1.27", &env()), Verdict::Ok);
    }

    #[test]
    fn a_lift_before_xy_still_runs() {
        // Started low over the stock: the opening move to the clearance height goes up. Keep it.
        let mut g = Guard::default();
        g.sync([-600.0, -600.0, -134.0], [-900.0, -1100.0, -135.749]);
        g.hold_z_until_xy = true;
        assert_eq!(g.check("G0Z5", &env()), Verdict::Ok);
    }

    #[test]
    fn keepout_blocks_low_and_sideways_but_not_up_or_elsewhere() {
        let mut g = over();
        assert!(matches!(g.check("G0Z1.27", &env()), Verdict::Block(r) if r.contains("BitSetter")));
        assert!(matches!(g.check("G53G0Z-60", &env()), Verdict::Block(_)));
        assert!(matches!(g.check("G91G1Z-40F300", &env()), Verdict::Block(_)));
        assert!(matches!(g.check("G38.2Z-80F100", &env()), Verdict::Block(_)));
        // A small move at the top, and moving away, are fine.
        let mut g = over();
        assert_eq!(g.check("G53G0Z-5", &env()), Verdict::Ok);
        assert_eq!(g.check("G53G0X-300", &env()), Verdict::Ok);
        assert_eq!(g.check("G53G0Z-100", &env()), Verdict::Ok);
        // Low, sliding in from the side: no.
        assert!(matches!(g.check("G53G0X-10", &env()), Verdict::Block(_)));
        // The measurement is exempt, and so is climbing out from down there.
        let mut g = over();
        g.keepout_exempt = true;
        assert_eq!(g.check("G53G0Z-82.463", &env()), Verdict::Ok);
        g.keepout_exempt = false;
        assert_eq!(g.check("G53G0Z-40", &env()), Verdict::Ok);
        assert_eq!(g.check("G53G0Z-3", &env()), Verdict::Ok);
        // Position unknown: wait for it instead of guessing.
        let mut g = over();
        g.lose_position();
        assert_eq!(g.check("G0Z1.27", &env()), Verdict::NeedSync);
    }
}
