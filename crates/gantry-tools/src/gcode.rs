//! G-code interpreter and job analyzer.
//!
//! [`analyze`] walks a whole program with a GRBL-like modal state machine and returns an
//! [`Analysis`]: bounds, time estimate, feeds, tools, warnings and a flattened list of 3D
//! segments (work coordinates, millimetres) for the viewer and the material simulation.
//!
//! [`clean_line`] is the line cleaner the streamer uses before sending a line to GRBL.
//!
//! Positions the program can't know are tracked as unknown instead of guessed: a `G53`
//! (machine coordinates) or `G28`/`G30` move, a probe move, `G92.1`, a change to another work
//! offset, and the start of the program. Moves that start from an unknown position are not
//! drawn; the next fully known move is. This keeps phantom moves (e.g. a rapid "from 0,0,0" at
//! Z0 across the clamps) out of the drawing and out of the screw check.

use crate::util::{split_comment, words, Word};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Segment kinds in [`Analysis::kinds`].
pub const KIND_RAPID: u8 = 0;
/// Straight feed move (G1).
pub const KIND_FEED: u8 = 1;
/// One chord of an arc (G2/G3).
pub const KIND_ARC: u8 = 2;

/// Arcs are split into chords the way GRBL splits them: no chord strays more than this far
/// from the true arc (GRBL's `$12`, default 0.002 mm), so the simulated path is the path the
/// machine really moves.
pub const ARC_TOLERANCE_MM: f64 = 0.002;

/// Longest line GRBL takes (characters after cleaning; its buffer of 80 ends with a zero).
pub const GRBL_MAX_LINE: usize = 79;

/// From this many segments on, arcs are drawn a little coarser (0.02 mm, then 0.2 mm), so a
/// long 3D carve full of arcs doesn't fill the computer's memory.
const FINE_SEGS: usize = 1_500_000;
/// Segments past this are left out of the drawing. Time, size and warnings still count them.
const MAX_SEGS: usize = 4_000_000;
/// No router's work coordinates come near this (100 m).
const FAR_MM: f64 = 100_000.0;

/// Axis-aligned box in work coordinates (mm).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

/// An `M6` in the program. Extra to the documented `Analysis` JSON (additive): lets the UI
/// mark tool changes and the material simulation switch bits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolChange {
    /// 1-based source line of the M6.
    pub line: u32,
    /// Tool number from the T word on that line or earlier, if any.
    pub tool: Option<u32>,
    /// Index of the first segment after the tool change.
    pub seg: u32,
}

/// A bit the program cuts with: the one it starts with, then one for each tool change. The
/// sender's bit prompts read these to name the bit and give the router speed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BitUse {
    /// 1-based source line: the M6, or where the file first names a tool or a speed.
    pub line: u32,
    pub tool: Option<u32>,
    /// What the file calls the bit: the comment beside its tool change or just above it.
    pub name: Option<String>,
    /// Spindle speed the file asks for with this bit (the first S word after it), rpm.
    pub rpm: Option<f64>,
    /// The file says M6 here, so the job pauses for the change.
    pub m6: bool,
    /// Index of the first segment cut with this bit.
    pub seg: u32,
}

/// The bit a comment names, if it names one: "(Tool 201: #201 1/4 in flat end mill 6.350 mm
/// flat end mill)" -> "#201 1/4 in flat end mill", "(T101 1/8 ball nose)" as it is. `strict`
/// (for a comment that isn't next to a tool change) wants a tool number or the word tool or bit.
pub fn bit_comment(comment: &str, strict: bool) -> Option<String> {
    use std::sync::OnceLock;
    static ANY: OnceLock<regex::Regex> = OnceLock::new();
    static STRICT: OnceLock<regex::Regex> = OnceLock::new();
    static LEAD: OnceLock<regex::Regex> = OnceLock::new();
    static TAIL: OnceLock<regex::Regex> = OnceLock::new();
    let s = comment.trim().trim_start_matches(['(', ';']).trim_end_matches(')').split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() || s.len() > 120 {
        return None;
    }
    let low = s.to_ascii_lowercase();
    if low.starts_with("toolpath") || low.starts_with("stock") {
        return None;
    }
    let any = ANY.get_or_init(|| regex::Regex::new(r"(?i)\b(tool|bit|end ?mill|ball|v-?bit|downcut|upcut|compression|flute|flat|engrav|chamfer|surfac)").unwrap());
    let strong = STRICT.get_or_init(|| regex::Regex::new(r"(?i)\b(t\s?\d+|tool|bit|end ?mill|ball ?nose|v-?bit)\b").unwrap());
    if !(if strict { strong.is_match(&s) } else { any.is_match(&s) }) {
        return None;
    }
    // "Tool 201: name" -> "name"; RouterCraft CAM's "name 6.350 mm flat end mill" -> "name".
    let lead = LEAD.get_or_init(|| regex::Regex::new(r"(?i)^tool\s*\d+\s*[:\-]\s*").unwrap());
    let tail = TAIL.get_or_init(|| regex::Regex::new(r"^(.*\S)\s+\d+(\.\d+)? mm (flat end mill|ball end mill|\d+° V-bit|tool type \d+)$").unwrap());
    let s = lead.replace(&s, "").into_owned();
    let s = tail.captures(&s).map(|c| c[1].to_string()).unwrap_or(s);
    (!s.is_empty()).then_some(s)
}

/// Result of [`analyze`]. Serializes to the `Analysis` JSON the screen gets (`ui/src/api/types.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Analysis {
    pub name: String,
    /// Number of source lines.
    pub lines: usize,
    /// Work-coordinate bounds of cutting moves (feeds and arcs), mm. `None` if nothing cuts.
    pub bounds: Option<Bounds>,
    /// Units the file is written in: `"mm"` or `"in"`.
    pub units: String,
    /// Estimated run time (feeds + rapids + dwells, no acceleration), milliseconds.
    pub est_ms: u64,
    /// Lowest and highest feed in the file, mm/min (`[0, 0]` if none).
    pub feeds: [f64; 2],
    /// Tool numbers in the order they first appear.
    pub tools: Vec<u32>,
    pub warnings: Vec<String>,
    /// Flattened segments `[x0,y0,z0,x1,y1,z1, ...]`, work coordinates, mm.
    pub segs: Vec<f32>,
    /// Per segment: 0 rapid, 1 feed, 2 arc piece.
    pub kinds: Vec<u8>,
    /// Per segment: 1-based source line.
    pub line_of_seg: Vec<u32>,
    /// Tool changes (M6).
    #[serde(default)]
    pub tool_changes: Vec<ToolChange>,
    /// The bits the program cuts with, in order: the first one, then one per tool change.
    #[serde(default)]
    pub bits: Vec<BitUse>,
    /// Stock box written in the file (Carbide Create / RouterCraft CAM `(stockMin:)` and
    /// `(stockMax:)` comments), work coordinates, mm. `None` for plain G-code.
    #[serde(default)]
    pub stock: Option<FileStock>,
    /// Per segment: programmed feed in mm/min (0 for rapids). Used by the time estimator
    /// (`estimate.rs`); not sent to the UI.
    #[serde(skip)]
    pub seg_feed: Vec<f32>,
    /// Dwells (G4): 1-based source line and seconds. Not sent to the UI.
    #[serde(skip)]
    pub dwells: Vec<(u32, f64)>,
    /// Where the program ends, work coordinates, mm. `None` for an axis whose place only the
    /// machine knows. Not sent to the UI.
    #[serde(skip)]
    pub end: [Option<f64>; 3],
}

/// Stock box from the file's comments, work mm (same shape as the UI's stock box).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FileStock {
    pub x0: f64,
    pub y0: f64,
    pub width: f64,
    pub depth: f64,
    pub top: f64,
    pub bottom: f64,
}

impl Analysis {
    /// Number of segments.
    pub fn seg_count(&self) -> usize {
        self.kinds.len()
    }

    /// Start and end point of segment `i`.
    pub fn seg(&self, i: usize) -> ([f64; 3], [f64; 3]) {
        let o = i * 6;
        let s = &self.segs[o..o + 6];
        ([s[0] as f64, s[1] as f64, s[2] as f64], [s[3] as f64, s[4] as f64, s[5] as f64])
    }

    /// Index of the first segment drawn from source line `line` (1-based) or later.
    pub fn seg_for_line(&self, line: u32) -> usize {
        self.line_of_seg.partition_point(|&l| l < line)
    }
}

/// The part of a line that GRBL acts on: comments `( )` and `;` removed, all whitespace removed
/// ("X 1 0" is X10 to GRBL), upper-cased. Returns `None` for lines with nothing to send: blank,
/// comment only, or a program mark (`%`).
///
/// Also drops every character GRBL would take as a command the moment it arrives, instead of as
/// part of the line: `!` (feed hold), `~` (cycle start), `?`, control characters, and anything
/// outside plain ASCII. A curly quote or a long dash pasted into a file is three bytes, and one
/// of them can be "feed override +1%" or "spindle stop".
pub fn clean_line(line: &str) -> Option<String> {
    let mut out = String::with_capacity(line.len());
    let mut depth = 0u32;
    for ch in line.chars() {
        match ch {
            ';' if depth == 0 => break,
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            c if !c.is_ascii_graphic() || matches!(c, '!' | '~' | '?') => {}
            c => out.push(c.to_ascii_uppercase()),
        }
    }
    (!out.is_empty() && !out.starts_with('%')).then_some(out)
}

/// Motion modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Motion {
    Rapid,
    Linear,
    ArcCw,
    ArcCcw,
    /// G38.x probe (modal in GRBL) or after G80: no drawn motion.
    None,
}

/// Modal state of the interpreter: what earlier lines still mean for the next one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModalState {
    pub motion: Motion,
    /// 17, 18 or 19.
    pub plane: u8,
    /// true for G20 (inches).
    pub inches: bool,
    /// true for G90.
    pub absolute: bool,
    /// true for G90.1 (absolute arc centres). GRBL itself only supports G91.1.
    pub arc_absolute: bool,
    /// true for G93 inverse-time feed.
    pub inverse_time: bool,
    /// The last F word: mm/min, whatever units it was written in (1/min in G93).
    pub feed: f64,
    /// Last T word.
    pub tool: Option<u32>,
    /// 54 to 59.
    pub wcs: u8,
}

impl Default for ModalState {
    fn default() -> Self {
        ModalState {
            motion: Motion::Rapid,
            plane: 17,
            inches: false,
            absolute: true,
            arc_absolute: false,
            inverse_time: false,
            feed: 0.0,
            tool: None,
            wcs: 54,
        }
    }
}

/// Short number: fixed decimals with trailing zeros removed.
pub(crate) fn fmt_num(v: f64, dp: usize) -> String {
    let mut t = format!("{:.*}", dp, v);
    if t.contains('.') {
        while t.ends_with('0') {
            t.pop();
        }
        if t.ends_with('.') {
            t.pop();
        }
    }
    if t == "-0" {
        t = "0".into();
    }
    t
}

/// Collects warnings, keeping the first line each kind was seen on and a count.
#[derive(Default)]
struct Warn {
    order: Vec<String>,
    seen: BTreeMap<String, (u32, u32)>,
}

impl Warn {
    fn add(&mut self, key: &str, line: u32) {
        let e = self.seen.entry(key.to_string()).or_insert_with(|| {
            self.order.push(key.to_string());
            (line, 0)
        });
        e.1 += 1;
    }
    fn finish(self) -> Vec<String> {
        self.order
            .into_iter()
            .map(|k| {
                let (line, n) = self.seen[&k];
                if line == 0 {
                    k
                } else if n > 1 {
                    format!("{k} (line {line} and {} more)", n - 1)
                } else {
                    format!("{k} (line {line})")
                }
            })
            .collect()
    }
}

/// Segment sink plus statistics.
struct Out {
    segs: Vec<f32>,
    kinds: Vec<u8>,
    line_of_seg: Vec<u32>,
    min: [f64; 3],
    max: [f64; 3],
    seconds: f64,
    feed: Vec<f32>,
    cur_feed: f32,
    dwells: Vec<(u32, f64)>,
    /// Line of the first move left out because of [`MAX_SEGS`].
    cut_at: Option<u32>,
}

impl Out {
    fn full(&self) -> bool {
        self.kinds.len() >= MAX_SEGS
    }
    fn push(&mut self, a: [f64; 3], b: [f64; 3], kind: u8, line: u32) {
        if self.full() {
            self.cut_at.get_or_insert(line);
        } else {
            self.segs.extend([a[0] as f32, a[1] as f32, a[2] as f32, b[0] as f32, b[1] as f32, b[2] as f32]);
            self.kinds.push(kind);
            self.line_of_seg.push(line);
            self.feed.push(if kind == KIND_RAPID { 0.0 } else { self.cur_feed });
        }
        if kind != KIND_RAPID {
            for p in [a, b] {
                for k in 0..3 {
                    self.min[k] = self.min[k].min(p[k]);
                    self.max[k] = self.max[k].max(p[k]);
                }
            }
        }
    }
}

/// The interpreter: modal state plus the current position (work coordinates, mm, `None`
/// where unknown).
#[derive(Debug, Clone, Default)]
pub struct Interpreter {
    pub state: ModalState,
    pub pos: [Option<f64>; 3],
    /// Units seen first (for `Analysis::units`).
    first_units: Option<bool>,
}


const SUPPORTED_LETTERS: &str = "FGIJKLMNPRSTXYZ";

fn g_eq(v: f64, g: f64) -> bool {
    (v - g).abs() < 1e-6
}

impl Interpreter {
    pub fn new() -> Self {
        Self::default()
    }

    fn scale(&self) -> f64 {
        if self.state.inches {
            25.4
        } else {
            1.0
        }
    }

    /// Execute the words of one line (1-based `line`). Segments go to `out`.
    fn exec(&mut self, ws: &[Word], line: u32, out: &mut Out, warn: &mut Warn, rapid_mm_min: f64) {
        let mut gs: Vec<f64> = Vec::new();
        let mut ms: Vec<f64> = Vec::new();
        let mut val: BTreeMap<char, f64> = BTreeMap::new();
        for w in ws {
            match w.letter {
                'G' => gs.push(w.value),
                'M' => ms.push(w.value),
                l => {
                    if !SUPPORTED_LETTERS.contains(l) {
                        let msg = if "ABC".contains(l) {
                            format!("{l} words are for a rotary axis; a GRBL router has X, Y and Z only and will stop with an error")
                        } else {
                            format!("{l} words are not supported by GRBL and will cause an error")
                        };
                        warn.add(&msg, line);
                    }
                    val.insert(l, w.value);
                }
            }
        }

        // --- non-motion words, in GRBL's order of execution ---
        for &g in &gs {
            if g_eq(g, 93.0) {
                self.state.inverse_time = true;
                warn.add("Inverse-time feed (G93): the time estimate is rough", line);
            } else if g_eq(g, 94.0) {
                if self.state.inverse_time {
                    // GRBL wants a fresh F word after G93.
                    self.state.feed = 0.0;
                }
                self.state.inverse_time = false;
            } else if g_eq(g, 20.0) || g_eq(g, 21.0) {
                // The units count for the whole line, words before the G20 included.
                self.state.inches = g_eq(g, 20.0);
                self.first_units.get_or_insert(self.state.inches);
            }
        }
        let sc = self.scale();
        if let Some(&f) = val.get(&'F') {
            self.state.feed = if self.state.inverse_time { f } else { f * sc };
        }
        if let Some(&t) = val.get(&'T') {
            if t >= 0.0 {
                self.state.tool = Some(t.round() as u32);
            }
        }
        let mut ends = false;
        for &m in &ms {
            match m.round() as i64 {
                _ if (m - m.round()).abs() > 1e-6 => {
                    warn.add(&format!("M{} is not supported by GRBL", crate::util::js_num(m)), line)
                }
                2 | 30 => ends = true,
                0 | 1 | 3..=9 | 56 => {}
                other => warn.add(&format!("M{other} is not supported by GRBL"), line),
            }
        }

        let mut motion_word: Option<Motion> = None;
        let mut non_modal: Option<f64> = None;
        let mut probe = false;
        for &g in &gs {
            // G number in tenths, so G38.2 is 382 and G1 is 10.
            let code = (g * 10.0).round() as i64;
            match code {
                0 => motion_word = Some(Motion::Rapid),
                10 => motion_word = Some(Motion::Linear),
                20 => motion_word = Some(Motion::ArcCw),
                30 => motion_word = Some(Motion::ArcCcw),
                382..=385 => {
                    motion_word = Some(Motion::None);
                    probe = true;
                }
                800 => motion_word = Some(Motion::None),
                170 => self.state.plane = 17,
                180 => self.state.plane = 18,
                190 => self.state.plane = 19,
                200 | 210 => {} // done above
                900 => self.state.absolute = true,
                910 => self.state.absolute = false,
                901 => {
                    self.state.arc_absolute = true;
                    warn.add("G90.1 (absolute arc centers) is not supported by GRBL", line);
                }
                911 => self.state.arc_absolute = false,
                540 | 550 | 560 | 570 | 580 | 590 => self.use_offset((code / 10) as u8, line, warn),
                40 => {
                    if let Some(&p) = val.get(&'P') {
                        out.seconds += p.max(0.0);
                        out.dwells.push((line, p.max(0.0)));
                    }
                }
                100 | 280 | 300 | 530 | 920 | 921 | 281 | 301 => non_modal = Some(code as f64 / 10.0),
                431 => warn.add("G43.1 tool length offset changes Z mid-file; the drawing ignores it", line),
                400 | 490 | 610 | 930 | 940 => {}
                410 | 420 => warn.add("Cutter compensation (G41/G42) is not supported by GRBL", line),
                730..=890 => warn.add("Canned cycles (G73/G81-G89) are not supported by GRBL", line),
                _ => warn.add(&format!("G{} is not supported by GRBL", crate::util::js_num(code as f64 / 10.0)), line),
            }
        }
        if probe {
            warn.add("Probe moves (G38.x) are not drawn", line);
        }
        if let Some(m) = motion_word {
            self.state.motion = m;
        }
        self.move_axes(&val, non_modal, probe, line, out, warn, rapid_mm_min);
        if ends {
            // The end of a program puts these modes back; units, feed and tool stay.
            self.state.motion = Motion::Linear;
            self.state.plane = 17;
            self.state.absolute = true;
            self.state.inverse_time = false;
            self.use_offset(54, line, warn);
        }
    }

    /// Switch to another work offset. How far apart two offsets are is only known to the machine.
    fn use_offset(&mut self, wcs: u8, line: u32, warn: &mut Warn) {
        if self.state.wcs != wcs {
            self.state.wcs = wcs;
            if self.pos.iter().any(Option::is_some) {
                warn.add("The file uses more than one work offset (G54 to G59); each part is drawn from its own zero, so they can overlap in the picture", line);
            }
            self.pos = [None; 3];
        }
    }

    /// What the axis words of a line do, once its modes are set.
    #[allow(clippy::too_many_arguments)]
    fn move_axes(&mut self, val: &BTreeMap<char, f64>, non_modal: Option<f64>, probe: bool, line: u32, out: &mut Out, warn: &mut Warn, rapid_mm_min: f64) {
        let sc = self.scale();
        let axis = |l: char| val.get(&l).copied();
        let (wx, wy, wz) = (axis('X'), axis('Y'), axis('Z'));
        let has_axis = wx.is_some() || wy.is_some() || wz.is_some();

        // --- non-modal commands that take the axis words ---
        if let Some(nm) = non_modal {
            if nm == 53.0 {
                if has_axis {
                    // Z going up to the top, as at every bit change, is nothing to look out for.
                    let lift = wx.is_none() && wy.is_none() && wz.is_some_and(|z| (-10.0..=0.0).contains(&(z * sc)));
                    if !lift {
                        warn.add("Machine-coordinate moves (G53) are not drawn", line);
                    }
                    // Unknown distance, so not timed either.
                    self.unknown_axes(wx, wy, wz);
                }
                return;
            }
            if nm == 28.0 || nm == 30.0 {
                warn.add("Return-to-home moves (G28/G30) are not drawn", line);
                // Only the axes it names go home; a bare G28 sends them all.
                if has_axis {
                    self.unknown_axes(wx, wy, wz);
                } else {
                    self.pos = [None; 3];
                }
                return;
            }
            if nm == 92.0 || nm == 10.0 {
                // G92 / G10 L20 on the current offset: the current position gets the given value.
                let current = val.get(&'P').is_some_and(|p| g_eq(*p, 0.0) || g_eq(53.0 + p, self.state.wcs as f64));
                let l = |n: f64| nm == 10.0 && current && val.get(&'L').is_some_and(|l| g_eq(*l, n));
                if nm == 92.0 || l(20.0) {
                    warn.add("The file changes its own work offsets (G92/G10); positions after it are drawn in the new offsets", line);
                    for (k, w) in [wx, wy, wz].into_iter().enumerate() {
                        if let Some(v) = w {
                            self.pos[k] = Some(v * sc);
                        }
                    }
                } else {
                    warn.add("The file writes work offsets (G10)", line);
                    if l(2.0) {
                        // The zero in use moved by an amount only the machine knows.
                        self.unknown_axes(wx, wy, wz);
                    }
                }
                return;
            }
            if nm == 92.1 {
                warn.add("G92.1 clears offsets; the position after it is unknown and not drawn", line);
                self.pos = [None; 3];
                return;
            }
            return; // G28.1 / G30.1 store positions only
        }

        if probe {
            self.unknown_axes(wx, wy, wz);
            return;
        }

        let motion = self.state.motion;
        let arc_offsets = val.contains_key(&'I') || val.contains_key(&'J') || val.contains_key(&'K') || val.contains_key(&'R');
        let is_arc = matches!(motion, Motion::ArcCw | Motion::ArcCcw);
        if motion == Motion::None || !(has_axis || (is_arc && arc_offsets)) {
            return;
        }
        if is_arc && !has_axis {
            warn.add("Full-circle arc with no end point: GRBL rejects this (error:26)", line);
        }

        // Target (unknown stays unknown, except an absolute word makes it known).
        let target = |w: Option<f64>, cur: Option<f64>, abs: bool| -> Option<f64> {
            match w {
                None => cur,
                Some(v) if abs => Some(v * sc),
                Some(v) => cur.map(|c| c + v * sc),
            }
        };
        let abs = self.state.absolute;
        let mut t = [target(wx, self.pos[0], abs), target(wy, self.pos[1], abs), target(wz, self.pos[2], abs)];
        for v in &mut t {
            // Not "v > far": NaN has to fail too.
            if v.is_some_and(|p| !(p.abs() <= FAR_MM)) {
                warn.add("A move goes further than any machine reaches; check the numbers", line);
                *v = None;
            }
        }

        let start = self.pos;
        self.pos = t;
        let (Some(sx), Some(sy), Some(sz)) = (start[0], start[1], start[2]) else { return };
        let (Some(ex), Some(ey), Some(ez)) = (t[0], t[1], t[2]) else { return };
        let a = [sx, sy, sz];
        let b = [ex, ey, ez];

        let feed_mm = self.state.feed;
        out.cur_feed = feed_mm as f32;
        if motion != Motion::Rapid && !self.state.inverse_time && feed_mm <= 0.0 {
            warn.add("Feed move before any F word: GRBL rejects it (error:22)", line);
        }
        match motion {
            Motion::Rapid => {
                out.seconds += dist(a, b) / rapid_mm_min.max(1.0) * 60.0;
                out.push(a, b, KIND_RAPID, line);
            }
            Motion::Linear => {
                out.seconds += self.move_seconds(dist(a, b), feed_mm);
                out.push(a, b, KIND_FEED, line);
            }
            Motion::ArcCw | Motion::ArcCcw => {
                let cw = motion == Motion::ArcCw;
                let (axes, offw): ([usize; 3], [char; 2]) = match self.state.plane {
                    18 => ([2, 0, 1], ['K', 'I']),
                    19 => ([1, 2, 0], ['J', 'K']),
                    _ => ([0, 1, 2], ['I', 'J']),
                };
                let (su, sv, sw) = (a[axes[0]], a[axes[1]], a[axes[2]]);
                let (eu, ev, ew) = (b[axes[0]], b[axes[1]], b[axes[2]]);
                let (cu, cv);
                if let Some(&r0) = val.get(&'R') {
                    // Same construction GRBL uses (gcode.c).
                    let r = r0 * sc;
                    let (du, dv) = (eu - su, ev - sv);
                    let d = du.hypot(dv);
                    if d == 0.0 {
                        warn.add("R-format arc with the same start and end point: GRBL rejects it", line);
                        return;
                    }
                    if 4.0 * r * r - d * d < -1e-6 * d * d.max(1.0) {
                        warn.add("Arc radius too small for its end point (GRBL error:33)", line);
                    }
                    let mut h = -(4.0 * r * r - d * d).max(0.0).sqrt() / d;
                    if !cw {
                        h = -h;
                    }
                    if r < 0.0 {
                        h = -h;
                    }
                    cu = su + 0.5 * (du - dv * h);
                    cv = sv + 0.5 * (dv + du * h);
                } else {
                    let iu = val.get(&offw[0]).copied().unwrap_or(0.0) * sc;
                    let iv = val.get(&offw[1]).copied().unwrap_or(0.0) * sc;
                    cu = if self.state.arc_absolute { iu } else { su + iu };
                    cv = if self.state.arc_absolute { iv } else { sv + iv };
                }
                let r = (su - cu).hypot(sv - cv);
                let r_end = (eu - cu).hypot(ev - cv);
                if (r - r_end).abs() > 0.5f64.max(r * 0.001) && (r - r_end).abs() > 0.005 {
                    warn.add("Arc end point is not on the arc (GRBL error:33)", line);
                }
                // Sweep and chord count exactly as GRBL works them out (motion_control.c mc_arc).
                let (r0u, r0v) = (su - cu, sv - cv);
                let (rtu, rtv) = (eu - cu, ev - cv);
                let tau = std::f64::consts::TAU;
                let mut sweep = (r0u * rtv - r0v * rtu).atan2(r0u * rtu + r0v * rtv);
                const EPS: f64 = 5e-7;
                if cw {
                    if sweep >= -EPS {
                        sweep -= tau;
                    }
                } else if sweep <= EPS {
                    sweep += tau;
                }
                let a0 = r0v.atan2(r0u);
                let len = (sweep.abs() * r).hypot(ew - sw);
                out.seconds += self.move_seconds(len, feed_mm);
                let tol = match out.kinds.len() {
                    n if n < FINE_SEGS => ARC_TOLERANCE_MM,
                    n if n < 2 * FINE_SEGS => 0.02,
                    _ => 0.2,
                };
                let steps = if 2.0 * r > tol { ((0.5 * sweep.abs() * r) / (tol * (2.0 * r - tol)).sqrt()).floor() } else { 0.0 };
                let steps = (steps as usize).clamp(1, if out.full() { 72 } else { 100_000 });
                let mut prev = a;
                for s in 1..=steps {
                    let f = s as f64 / steps as f64;
                    let ang = a0 + sweep * f;
                    let mut p = [0.0; 3];
                    p[axes[0]] = if s == steps { eu } else { cu + r * ang.cos() };
                    p[axes[1]] = if s == steps { ev } else { cv + r * ang.sin() };
                    p[axes[2]] = sw + (ew - sw) * f;
                    out.push(prev, p, KIND_ARC, line);
                    prev = p;
                }
            }
            Motion::None => {}
        }
    }

    fn move_seconds(&self, len_mm: f64, feed_mm: f64) -> f64 {
        if self.state.inverse_time {
            if self.state.feed > 0.0 {
                60.0 / self.state.feed
            } else {
                0.0
            }
        } else if feed_mm > 0.0 {
            len_mm / feed_mm * 60.0
        } else {
            0.0
        }
    }

    fn unknown_axes(&mut self, wx: Option<f64>, wy: Option<f64>, wz: Option<f64>) {
        for (k, w) in [wx, wy, wz].into_iter().enumerate() {
            if w.is_some() {
                self.pos[k] = None;
            }
        }
    }
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt()
}

/// Split text into lines (`\n` or `\r\n`), without a trailing empty line.
pub(crate) fn source_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
}

/// Analyze a whole program. `rapid_mm_min` is the rapid rate used for the time estimate
/// (e.g. GRBL `$110`, 5000 on a Shapeoko 5 Pro).
pub fn analyze(name: &str, text: &str, rapid_mm_min: f64) -> Analysis {
    let mut it = Interpreter::new();
    let mut warn = Warn::default();
    let mut out = Out {
        segs: Vec::new(),
        kinds: Vec::new(),
        line_of_seg: Vec::new(),
        min: [f64::INFINITY; 3],
        max: [f64::NEG_INFINITY; 3],
        seconds: 0.0,
        feed: Vec::new(),
        cur_feed: 0.0,
        dwells: Vec::new(),
        cut_at: None,
    };
    let mut lines = 0usize;
    let mut tools: Vec<u32> = Vec::new();
    let mut tool_changes = Vec::new();
    let mut bits: Vec<BitUse> = Vec::new();
    // The last comment that reads like a bit's name (and its line), and the first one in the
    // file's heading that surely is one.
    let mut note: Option<(u32, String)> = None;
    let mut head_note: Option<String> = None;
    let (mut fmin, mut fmax) = (f64::INFINITY, 0.0f64);
    let mut long_lines: Vec<u32> = Vec::new();
    let mut warned_units = false;

    for (i, raw) in source_lines(text).enumerate() {
        lines += 1;
        let line = (i + 1) as u32;
        let clean = clean_line(raw).unwrap_or_default();
        if clean.len() > GRBL_MAX_LINE {
            long_lines.push(line);
        }
        let ws = if clean.starts_with('$') { vec![] } else { words(&clean) };
        let before_segs = out.kinds.len();
        it.exec(&ws, line, &mut out, &mut warn, rapid_mm_min);
        if !warned_units && it.first_units.is_none() && out.kinds.len() > before_segs {
            warned_units = true;
            warn.add("The file doesn't say G20 or G21 before its first move; assumed millimeters", line);
        }

        // Feed, tools and tool changes (read straight from the words).
        let (_, comment) = split_comment(raw);
        if !comment.is_empty() {
            if let Some(n) = bit_comment(&comment, false) {
                note = Some((line, n));
            }
            if head_note.is_none() && line <= 60 {
                head_note = bit_comment(&comment, true);
            }
        }
        let seg = out.kinds.len() as u32;
        let near = |note: &Option<(u32, String)>| note.as_ref().filter(|(l, _)| line - *l <= 3).map(|(_, n)| n.clone());
        for w in &ws {
            // The bit the file starts with, when it names a tool or a speed before any M6.
            if matches!(w.letter, 'T' | 'S') && w.value >= 0.0 && bits.is_empty() && (w.letter == 'T' || w.value > 0.0) {
                bits.push(BitUse { line, tool: it.state.tool, name: near(&note).or_else(|| head_note.clone()), rpm: None, m6: false, seg });
            }
            match w.letter {
                'S' if w.value > 0.0 => {
                    if let Some(b) = bits.last_mut().filter(|b| b.rpm.is_none()) {
                        b.rpm = Some(w.value);
                    }
                }
                'M' if g_eq(w.value, 6.0) => match bits.last_mut() {
                    // "T201 M6" at the top: the same bit the file started with.
                    Some(b) if !b.m6 && b.seg == seg && b.rpm.is_none() => {
                        b.m6 = true;
                        b.line = line;
                        b.tool = it.state.tool;
                        b.name = near(&note).or(b.name.take());
                    }
                    _ => bits.push(BitUse { line, tool: it.state.tool, name: near(&note), rpm: None, m6: true, seg }),
                },
                _ => {}
            }
            match w.letter {
                'F' if w.value > 0.0 && !it.state.inverse_time => {
                    let f = w.value * if it.state.inches { 25.4 } else { 1.0 };
                    fmin = fmin.min(f);
                    fmax = fmax.max(f);
                }
                'T' if w.value >= 0.0 => {
                    let t = w.value.round() as u32;
                    if !tools.contains(&t) {
                        tools.push(t);
                    }
                }
                'M' if g_eq(w.value, 6.0) => tool_changes.push(ToolChange { line, tool: it.state.tool, seg: out.kinds.len() as u32 }),
                _ => {}
            }
        }
    }
    let mut warnings = warn.finish();
    if let Some(l) = out.cut_at {
        warnings.push(format!("This file has more moves than RouterCraft can draw. The picture stops at line {l}; the size and the time count the whole file."));
    }
    if !long_lines.is_empty() {
        warnings.push(format!(
            "{} line{} longer than {GRBL_MAX_LINE} characters after cleaning; GRBL will refuse {} (first: line {})",
            long_lines.len(),
            if long_lines.len() == 1 { " is" } else { "s are" },
            if long_lines.len() == 1 { "it" } else { "them" },
            long_lines[0]
        ));
    }

    // A file that names its bit only in a heading comment (no T, S or M6).
    if bits.is_empty() {
        if let Some(n) = head_note {
            bits.push(BitUse { line: 1, tool: None, name: Some(n), rpm: None, m6: false, seg: 0 });
        }
    }
    let bounds = if out.min[0].is_finite() { Some(Bounds { min: out.min, max: out.max }) } else { None };
    Analysis {
        name: name.to_string(),
        lines,
        bounds,
        units: if it.first_units == Some(true) { "in".into() } else { "mm".into() },
        est_ms: (out.seconds * 1000.0).round() as u64,
        feeds: if fmax > 0.0 { [fmin, fmax] } else { [0.0, 0.0] },
        tools,
        warnings,
        segs: out.segs,
        kinds: out.kinds,
        line_of_seg: out.line_of_seg,
        tool_changes,
        bits,
        stock: crate::heightmap::StockSpec::from_carbide_comments(text, 1.0)
            .filter(|s| s.width > 0.0 && s.depth > 0.0)
            .map(|s| FileStock { x0: s.x0, y0: s.y0, width: s.width, depth: s.depth, top: s.top, bottom: s.bottom }),
        seg_feed: out.feed,
        dwells: out.dwells,
        end: it.pos,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn clean_line_rules() {
        assert_eq!(clean_line("g1 x1.5 (cut) y2 ; done").as_deref(), Some("G1X1.5Y2"));
        assert_eq!(clean_line("   "), None);
        assert_eq!(clean_line("(only a comment)"), None);
        assert_eq!(clean_line("%"), None);
        assert_eq!(clean_line("%wait"), None);
        assert_eq!(clean_line("$j=g91 x1 f100").as_deref(), Some("$J=G91X1F100"));
        assert_eq!(clean_line("G0 X1\r").as_deref(), Some("G0X1"));
        // Characters GRBL would act on the moment they arrive never go out.
        assert_eq!(clean_line("G1 X1! ~Y2 ?\u{91} \u{2013}Z3").as_deref(), Some("G1X1Y2Z3"));
    }

    #[test]
    fn a_line_is_read_the_way_the_controller_reads_it() {
        // Units count for the whole line, wherever the G20 stands.
        let a = analyze("u.nc", "G20 G90 G0 X0 Y0 Z1\nG1 X1 F10\n", 5000.0);
        assert!(approx(a.bounds.unwrap().max[0], 25.4, 1e-4) && approx(a.bounds.unwrap().max[2], 25.4, 1e-4));
        let a = analyze("u.nc", "G21 G90 G0 X0 Y0 Z1\nX1 G20 G1 F10\n", 5000.0);
        assert!(approx(a.bounds.unwrap().max[0], 25.4, 1e-4));
        // A feed keeps its speed when the units change after it: 1000 mm/min, not 25,400.
        let a = analyze("f.nc", "G21 G90 G0 X0 Y0 Z0\nF1000\nG20\nG1 X10\n", 5000.0);
        assert!(approx(a.est_ms as f64, 254.0 / 1000.0 * 60_000.0, 2.0), "{}", a.est_ms);
        // Spaces inside a number are not there for GRBL.
        let a = analyze("s.nc", "G21 G90 G0 X0 Y0 Z0\nG1 X 1 0 F 1 00\n", 5000.0);
        assert!(approx(a.bounds.unwrap().max[0], 10.0, 1e-6) && a.feeds == [100.0, 100.0]);
        // After G93 the feed has to be said again.
        let a = analyze("g.nc", "G21 G90 G0 X0 Y0 Z0\nG93 G1 X1 F2\nG94 G1 X2\n", 5000.0);
        assert!(a.warnings.iter().any(|w| w.contains("error:22")), "{:?}", a.warnings);
    }

    #[test]
    fn positions_only_the_machine_knows_are_not_guessed() {
        // From a spot in G54 to one in G55: that rapid's length isn't in the file.
        let g = "G21 G90 G54\nG0 X0 Y0 Z5\nG1 Z-1 F100\nG0 Z5\nG55\nG0 X0 Y0\nG0 Z5\nG1 Z-1\n";
        let a = analyze("w.nc", g, 5000.0);
        assert_eq!(a.line_of_seg, vec![3, 4, 8]);
        assert!(a.warnings.iter().any(|w| w.contains("more than one work offset")), "{:?}", a.warnings);
        // One offset for the whole file is nothing special, said once or on every line.
        let a = analyze("w.nc", "G21 G90 G55\nG55 G0 X0 Y0 Z5\nG55 G1 Z-1 F100\n", 5000.0);
        assert!(a.warnings.is_empty() && a.seg_count() == 1, "{:?}", a.warnings);
        // The zero in use is written over: the same. Another one isn't.
        for (g10, drawn) in [("G10 L2 P1 X5", 1), ("G10 L2 P0 X5", 1), ("G10 L2 P2 X5", 2)] {
            assert_eq!(analyze("w.nc", &format!("G21 G90 G0 X0 Y0 Z5\nG1 Z-1 F100\n{g10}\nG1 Y5\n"), 5000.0).seg_count(), drawn, "{g10}");
        }
        // G28 Z0 sends only Z home. X and Y stay known, so the drawing goes on after one lift.
        let a = analyze("h.nc", "G21 G90 G0 X7 Y8 Z5\nG28 G91 Z0\nG90\nG0 Z5\nG1 Z-1 F100\n", 5000.0);
        assert_eq!((a.line_of_seg.clone(), a.seg(0).0), (vec![5], [7.0, 8.0, 5.0]));
    }

    #[test]
    fn the_end_of_a_program_puts_the_modes_back() {
        // Two programs in one file: the second starts in G90, G1 and G54, whatever the first left.
        let g = "G21 G90 G0 X0 Y0 Z5\nG91 G0 X10\nM30\nX3 Y0 F100\nX4\n";
        let a = analyze("m.nc", g, 5000.0);
        let (p, q) = a.seg(a.seg_count() - 1);
        assert_eq!((p[0], q[0], a.kinds.last().copied()), (3.0, 4.0, Some(KIND_FEED)));
    }

    #[test]
    fn impossible_numbers_do_no_harm() {
        let far = format!("G21 G90 G0 X0 Y0 Z0\nG1 X{} F100\nG1 X5\nG1 Y5\n", "9".repeat(60));
        let a = analyze("far.nc", &far, 5000.0);
        assert!(a.segs.iter().all(|v| v.is_finite()));
        assert_eq!(a.bounds.unwrap().max, [5.0, 5.0, 0.0]);
        assert!(a.warnings.iter().any(|w| w.contains("further than any machine")), "{:?}", a.warnings);
    }

    #[test]
    fn a_file_with_too_many_moves_is_cut_short_not_out_of_memory() {
        // Each of these circles is about 2,700 chords; at full detail this is 27 million.
        let g = format!("G21 G90 G0 X0 Y0 Z0\nF1000\n{}G1 X77\n", "G2 X0 Y0 I3000 J0\n".repeat(10_000));
        let a = analyze("big.nc", &g, 5000.0);
        assert!(a.seg_count() <= MAX_SEGS, "{}", a.seg_count());
        assert!(a.warnings.iter().any(|w| w.contains("more moves than RouterCraft can draw")), "{:?}", a.warnings);
        assert!(a.bounds.unwrap().max[0] > 5999.0);
    }

    #[test]
    fn simple_square_bounds_and_time() {
        let g = "G21 G90\nG0 X0 Y0 Z5\nG1 Z-1 F600\nG1 X10\nG1 Y10\nG1 X0\nG1 Y0\nG0 Z5\n";
        let a = analyze("sq.nc", g, 6000.0);
        assert_eq!(a.lines, 8);
        assert_eq!(a.units, "mm");
        let b = a.bounds.unwrap();
        assert_eq!(b.min, [0.0, 0.0, -1.0]);
        assert_eq!(b.max, [10.0, 10.0, 5.0]);
        // First G0 starts from an unknown position: not drawn. Then 6 drawn moves.
        assert_eq!(a.kinds, vec![1, 1, 1, 1, 1, 0]);
        assert_eq!(a.line_of_seg, vec![3, 4, 5, 6, 7, 8]);
        // 6 mm plunge + 40 mm at 600 mm/min = 4.6 s, plus 6 mm rapid at 6000 = 0.06 s.
        assert!(approx(a.est_ms as f64, 4660.0, 2.0), "{}", a.est_ms);
        assert_eq!(a.feeds, [600.0, 600.0]);
        assert!(a.warnings.is_empty(), "{:?}", a.warnings);
    }

    #[test]
    fn inches_are_converted() {
        let a = analyze("i.nc", "G20 G90\nG0 X0 Y0 Z0.1\nG1 X1 F10\n", 5000.0);
        assert_eq!(a.units, "in");
        let b = a.bounds.unwrap();
        assert!(approx(b.max[0], 25.4, 1e-9));
        assert_eq!(a.feeds, [254.0, 254.0]);
    }

    #[test]
    fn arcs_ijk_and_r() {
        // Quarter circle CCW from (10,0) to (0,10) around the origin.
        let a = analyze("a.nc", "G21 G90 G0 X10 Y0 Z0\nG3 X0 Y10 I-10 J0 F100\n", 5000.0);
        assert!(a.kinds.iter().skip(1).all(|&k| k == KIND_ARC));
        let n = a.seg_count();
        assert!(n > 10);
        for i in 1..n {
            let (p, q) = a.seg(i);
            assert!(approx(p[0].hypot(p[1]), 10.0, 1e-4));
            assert!(approx(q[0].hypot(q[1]), 10.0, 1e-4));
        }
        let (_, end) = a.seg(n - 1);
        assert!(approx(end[0], 0.0, 1e-5) && approx(end[1], 10.0, 1e-5));
        // Same arc with R.
        let r = analyze("r.nc", "G21 G90 G0 X10 Y0 Z0\nG3 X0 Y10 R10 F100\n", 5000.0);
        assert_eq!(r.seg_count(), n);
        for i in 1..n {
            let (p, _) = r.seg(i);
            assert!(approx(p[0].hypot(p[1]), 10.0, 1e-3));
            assert!(p[0] >= -1e-4 && p[1] >= -1e-4, "short way round");
        }
        // Negative R = the long way round (270 degrees).
        let l = analyze("l.nc", "G21 G90 G0 X10 Y0 Z0\nG3 X0 Y10 R-10 F100\n", 5000.0);
        assert!(l.seg_count() > 2 * n);
        // Time: quarter of 2*pi*10 at 100 mm/min.
        let quarter = std::f64::consts::PI * 5.0 / 100.0 * 60_000.0;
        assert!(approx(a.est_ms as f64, quarter, 2.0), "{} vs {}", a.est_ms, quarter);
    }

    #[test]
    fn cw_full_circle_and_helix() {
        let a = analyze("c.nc", "G21 G90 G0 X0 Y0 Z0\nG2 X0 Y0 I5 J0 Z-2 F100\n", 5000.0);
        let b = a.bounds.unwrap();
        // Chords end on the arc at GRBL's spacing; GRBL rounds the chord count down, so the far
        // point can miss by a hair more than $12 (0.002 mm).
        assert!(approx(b.max[0], 10.0, ARC_TOLERANCE_MM * 1.05) && approx(b.min[2], -2.0, 1e-9));
        assert!(approx(b.min[1], -5.0, 1e-2) && approx(b.max[1], 5.0, 1e-2));
        // CW from (0,0) around (5,0): first chord goes up (+Y).
        let (_, q) = a.seg(0);
        assert!(q[1] > 0.0);
    }

    #[test]
    fn arc_absolute_centres() {
        let a = analyze("c.nc", "G21 G90 G90.1 G0 X10 Y0 Z0\nG3 X0 Y10 I0 J0 F100\n", 5000.0);
        let (p, _) = a.seg(a.seg_count() / 2);
        assert!(approx(p[0].hypot(p[1]), 10.0, 1e-3));
        assert!(a.warnings.iter().any(|w| w.contains("G90.1")));
    }

    #[test]
    fn g18_arc_plane() {
        // XZ plane: from (0,0,0) to (10,0,0) around (5,0,0) CW -> passes through z = +-5.
        let a = analyze("p.nc", "G21 G90 G0 X0 Y0 Z0\nG18 G2 X10 Z0 I5 K0 F100\n", 5000.0);
        let b = a.bounds.unwrap();
        assert!(approx(b.max[2] - b.min[2], 5.0, 1e-2));
        assert!(approx(b.min[1], 0.0, 1e-9) && approx(b.max[1], 0.0, 1e-9));
    }

    #[test]
    fn incremental_and_unknowns() {
        let g = "G21\nG53 G0 Z-5\nG90 G0 X10 Y10\nG0 Z2\nG1 Z-1 F100\nG91 G1 X5 Y5\nG90\nG28\nG1 X0 Y0 Z0\nG0 X1 Y1 Z1\n";
        let a = analyze("u.nc", g, 5000.0);
        // Drawn: plunge (line 5), incremental move (line 6), last rapid (line 10).
        assert_eq!(a.line_of_seg, vec![5, 6, 10]);
        let (_, q) = a.seg(1);
        assert_eq!(q, [15.0, 15.0, -1.0]);
        assert!(a.warnings.iter().any(|w| w.contains("G28")));
        // A lift to the top is on every bit change and says nothing. Anything else does.
        let g53 = |l: &str| analyze("u.nc", l, 5000.0).warnings.iter().any(|w| w.contains("G53"));
        assert!(!a.warnings.iter().any(|w| w.contains("G53")) && !g53("G20 G53 G0 Z-0.2"));
        assert!(g53("G53 G0 Z-60") && g53("G53 G0 X-10 Z-3") && g53("G20 G53 G0 Z-3") && g53("G53 G0 Z5"));
    }

    #[test]
    fn warnings_unsupported_and_long_lines() {
        let long = format!("G1 X1 ({}) Y{}", "c".repeat(200), "1".repeat(85));
        let g = format!("G21 G90 G0 X0 Y0 Z0\nG41 D1\nM7\nM50\nG1 X1 F100 A3\n{long}\nG81 X1 Y1 Z-1 R1\n");
        let a = analyze("w.nc", &g, 5000.0);
        let all = a.warnings.join("\n");
        assert!(all.contains("Cutter compensation"), "{all}");
        assert!(all.contains("D words are not supported"), "{all}");
        assert!(all.contains("M50 is not supported"), "{all}");
        assert!(all.contains("A words"), "{all}");
        assert!(all.contains("1 line is longer than 79"), "{all}");
        assert!(all.contains("Canned cycles"), "{all}");
        assert!(!all.contains("M7"), "{all}");
    }

    #[test]
    fn feed_missing_and_units_missing() {
        let a = analyze("f.nc", "G0 X0 Y0 Z0\nG1 X5\n", 5000.0);
        let all = a.warnings.join("\n");
        assert!(all.contains("error:22"), "{all}");
        assert!(all.contains("G20 or G21"), "{all}");
    }

    #[test]
    fn bits_are_named_with_their_speed() {
        // RouterCraft CAM's own output: a named bit at the top, another at a tool change.
        let g = "(RouterCraft CAM)\nG90 G94 G17 G21\nG53 G0 Z-5\n(Tool 201: #201 1/4 in flat end mill 6.350 mm flat end mill)\nT201 M6\nM3 S18000\nG4 P2\n(Toolpath: Pocket [pocket])\nG0 X1 Y1\nG1 Z-1 F300\nX5\nG53 G0 Z-5\nM5\n(Tool 301: #301 90 deg V 12.700 mm 90° V-bit)\nT301 M6\nM3 S16000\nG0 X2 Y2\nG1 Z-1\nM5\nM2\n";
        let a = analyze("t.nc", g, 5000.0);
        assert_eq!(a.bits.len(), 2, "{:?}", a.bits);
        assert_eq!(a.bits[0], BitUse { line: 5, tool: Some(201), name: Some("#201 1/4 in flat end mill".into()), rpm: Some(18000.0), m6: true, seg: 0 });
        assert_eq!((a.bits[1].line, a.bits[1].tool, a.bits[1].name.as_deref(), a.bits[1].rpm, a.bits[1].m6), (15, Some(301), Some("#301 90 deg V"), Some(16000.0), true));
        assert!(a.bits[1].seg > 0);
        // A file written by hand or by an AI: the bit in a heading comment, a T word, no M6.
        let a = analyze("t.nc", "(T101 1/8 ball nose)\n(a grid)\nG21 G90\nT101\nM3 S20000\nG0 X0 Y0\nG1 Z-1 F200\n", 5000.0);
        assert_eq!(a.bits, vec![BitUse { line: 4, tool: Some(101), name: Some("T101 1/8 ball nose".into()), rpm: Some(20000.0), m6: false, seg: 0 }]);
        // No tool at all, only a speed: still one entry, so the speed can be shown.
        let a = analyze("t.nc", "G21\nM3 S12000\nG1 X5 F100\n", 5000.0);
        assert_eq!((a.bits.len(), a.bits[0].rpm, a.bits[0].tool, a.bits[0].name.clone()), (1, Some(12000.0), None, None));
        // Nothing about a bit anywhere.
        assert!(analyze("t.nc", "(Toolpath: flatten the top)\nG1 X5 F100\n", 5000.0).bits.is_empty());
        assert_eq!(bit_comment("(Toolpath: Pocket 1 [pocket])", false), None);
        assert_eq!(bit_comment("(make it a bit deeper)", true).as_deref(), Some("make it a bit deeper"));
        assert_eq!(bit_comment("(flatten the top)", true), None);
    }

    #[test]
    fn tools_and_tool_changes() {
        let g = "G21 G90 G0 X0 Y0 Z5\nT1 M6\nG1 Z-1 F100\nT4\nM6\nG1 X2\nT1 M6\n";
        let a = analyze("t.nc", g, 5000.0);
        assert_eq!(a.tools, vec![1, 4]);
        assert_eq!(a.tool_changes.len(), 3);
        assert_eq!(a.tool_changes[1], ToolChange { line: 5, tool: Some(4), seg: 1 });
    }

    #[test]
    fn g92_rebases_position() {
        let a = analyze("o.nc", "G21 G90 G0 X10 Y10 Z5\nG92 X0 Y0\nG0 X1 Y1\n", 5000.0);
        let (p, q) = a.seg(0);
        assert_eq!(p, [0.0, 0.0, 5.0]);
        assert_eq!(q, [1.0, 1.0, 5.0]);
    }

    #[test]
    fn dwell_counts_in_time() {
        let a = analyze("d.nc", "G4 P2.5\n", 5000.0);
        assert_eq!(a.est_ms, 2500);
    }

    #[test]
    fn seg_for_line_lookup() {
        let a = analyze("s.nc", "G21 G90 G0 X0 Y0 Z0\nG1 X1 F100\nG1 X2\n(c)\nG1 X3\n", 5000.0);
        assert_eq!(a.seg_for_line(1), 0);
        assert_eq!(a.seg_for_line(3), 1);
        assert_eq!(a.seg_for_line(4), 2);
        assert_eq!(a.seg_for_line(99), 3);
    }

    #[test]
    fn json_shape() {
        let a = analyze("j.nc", "G21 G90 G0 X0 Y0 Z0\nG1 X1 F100\n", 5000.0);
        let v = serde_json::to_value(&a).unwrap();
        for k in ["name", "lines", "bounds", "units", "est_ms", "feeds", "tools", "warnings", "segs", "kinds", "line_of_seg"] {
            assert!(v.get(k).is_some(), "missing {k}");
        }
        assert_eq!(v["bounds"]["min"], serde_json::json!([0.0, 0.0, 0.0]));
        let empty = analyze("e.nc", "", 5000.0);
        assert_eq!(serde_json::to_value(&empty).unwrap()["bounds"], serde_json::Value::Null);
    }
}
