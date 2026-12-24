//! Faster retracts ("retract tuner").
//!
//! Rewrites the slow air moves in Carbide Create style G-code: retracts up to the file's
//! safe height are lowered to a new, smaller retract height, and plunges that start from the
//! old safe height rapid down to just above the stock before feeding. Retracts before a tool
//! change, a pause or the end of the program stay at full height.
//!
//! All heights here are in the file's own units (inches or mm). The tool registry converts
//! from mm.
//!
//! Lowering a retract is only safe when it is known how high the stock is and what every Z in
//! the file means. A file that moves in relative steps, changes its units or its zero part way,
//! has been leveled to a height map, or cuts above Z0 without saying where the stock ends is
//! refused instead of guessed at.

use crate::util::{round6, split_comment, to_fixed, words, Word};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

const EPS: f64 = 1e-4;

static STOCK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\(stockMax:\s*[-0-9.]+\w*,\s*[-0-9.]+\w*,\s*([-0-9.]+)\s*(in|mm)?").unwrap());

struct Parsed<'a> {
    raw: &'a str,
    words: Vec<Word>,
}

fn parse_line(raw: &str) -> Parsed<'_> {
    let (code, _) = split_comment(raw);
    // Spaces inside a line mean nothing to the controller: "X 1 0" is X10.
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let words = if code.starts_with('$') { vec![] } else { words(&code) };
    Parsed { raw, words }
}

/// What the tool found in a file (see [`inspect`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetractInfo {
    /// Highest Z in work coordinates (the file's safe height), file units.
    pub max_z: Option<f64>,
    pub incremental: bool,
    /// Number of lines in arc (G2/G3) modal state.
    pub arcs: u32,
    /// `"in"` or `"mm"` (`"mm"` if the file doesn't say, like the controller).
    pub units: String,
    /// Stock top from a Carbide Create `(stockMax: ...)` comment, file units.
    pub stock_top: Option<f64>,
    /// The highest level the file cuts at, when that is above Z0 (file units).
    pub cut_top: Option<f64>,
}

struct LineInfo<'a> {
    p: Parsed<'a>,
    /// Goes to a machine position (G53) or the stored home position (G28, G30): its Z is not a
    /// height above the work zero.
    elsewhere: bool,
    motion_word: Option<&'static str>,
    modal: &'static str,
    has_xy: bool,
    z_val: Option<f64>,
    z_before: Option<f64>,
    mcode: Option<i64>,
    /// Nothing on the line but a G0 or G1, a G90, a line number, a feed and a Z. Any other word
    /// (M5, S18000, G54) would be lost if the line were written anew.
    plain: bool,
    is_motion: bool,
}

struct Analyzed<'a> {
    info: Vec<LineInfo<'a>>,
    max_z: f64,
    /// The file makes a move in relative steps (G91) somewhere.
    incremental: bool,
    arcs: u32,
    units: &'static str,
    stock_top: Option<f64>,
    /// The highest level the file cuts at, when that is above Z0.
    cut_top: Option<f64>,
    /// What else makes the heights in this file uncertain.
    unsure: Option<String>,
}

impl Analyzed<'_> {
    /// Why the retracts in this file can't be changed, if they can't.
    fn refusal(&self) -> Option<String> {
        if self.incremental {
            return Some("This file uses incremental mode (G91). The tool only handles absolute (G90) files, so nothing was changed.".into());
        }
        self.unsure.clone()
    }

    /// The top of the stock: as given, or as the file says, but never below a level it cuts at.
    fn top_of_stock(&self, given: Option<f64>) -> Result<Option<f64>, String> {
        match (given.or(self.stock_top), self.cut_top) {
            (Some(t), c) => Ok(Some(t.max(c.unwrap_or(f64::NEG_INFINITY)))),
            (None, Some(c)) => Err(format!(
                "This file cuts at {} {} above Z0, so its Z0 is not the top of the stock, and it doesn't say how high the stock is. Lower retracts could run into it, so nothing was changed. Type how high the stock is above Z0 and try again.",
                fmt(c),
                self.units
            )),
            (None, None) => Ok(None),
        }
    }
}

fn analyze_lines(text: &str) -> Analyzed<'_> {
    let lines = crate::trace::split_lines_js(text);
    let mut modal = "G0";
    let mut units = "mm";
    let mut wcs = 54;
    let mut z: Option<f64> = None;
    let mut max_z = f64::NEG_INFINITY;
    // The two highest levels fed across at. The very highest may be the safe height itself: some
    // programs make every move with G1.
    let mut levels = [f64::NEG_INFINITY; 2];
    let mut relative = false;
    let mut incremental = false;
    let mut moved = false;
    let mut unsure: Option<String> = None;
    let mut arcs = 0;
    let mut info = Vec::with_capacity(lines.len());
    for (i, raw) in lines.iter().enumerate() {
        let p = parse_line(raw);
        let (mut elsewhere, mut motion_word, mut has_xy, mut z_val, mut mcode) = (false, None, false, None, None);
        let (mut plain, mut home, mut probe, mut offset) = (true, false, false, false);
        let mut changes: Option<&str> = None;
        for w in &p.words {
            match w.letter {
                // G number in tenths: G38.2 is 382.
                'G' => match (w.value * 10.0).round() as i64 {
                    0 => motion_word = Some("G0"),
                    10 => motion_word = Some("G1"),
                    20 => (motion_word, plain) = (Some("G2"), false),
                    30 => (motion_word, plain) = (Some("G3"), false),
                    382..=385 => (motion_word, probe, plain) = (Some("G38"), true, false),
                    800 => (motion_word, plain) = (Some("G80"), false),
                    900 => relative = false,
                    910 => (relative, plain) = (true, false),
                    530 => (elsewhere, plain) = (true, false),
                    280 | 300 => (elsewhere, home, plain) = (true, true, false),
                    g @ (200 | 210) => {
                        let u = if g == 200 { "in" } else { "mm" };
                        if u != units {
                            units = u;
                            changes = Some("units");
                        }
                        plain = false;
                    }
                    g @ (540 | 550 | 560 | 570 | 580 | 590) => {
                        if g != wcs * 10 {
                            wcs = g / 10;
                            changes = Some("zero");
                        }
                        plain = false;
                    }
                    100 | 431 | 490 | 920 | 921 => {
                        (offset, changes, plain) = (true, Some("zero"), false);
                    }
                    _ => plain = false,
                },
                'M' => (mcode, plain) = (Some(js_round(w.value)), false),
                'X' | 'Y' => has_xy = true,
                'Z' => z_val = Some(w.value),
                'F' | 'N' => {}
                _ => plain = false,
            }
        }
        if offset {
            // "G92 Z0" names a height, it doesn't go to one.
            (has_xy, z_val) = (false, None);
        }
        if let (Some(what), true) = (changes, moved) {
            unsure.get_or_insert_with(|| {
                format!("This file changes its {what} part way (line {}), so its heights don't all mean the same. Nothing was changed.", i + 1)
            });
        }
        if let Some(m) = motion_word {
            modal = m;
        }
        if modal == "G2" || modal == "G3" {
            arcs += 1;
        }
        let is_motion = has_xy || z_val.is_some() || home;
        moved |= is_motion;
        incremental |= relative && is_motion && !elsewhere;
        let before = z;
        if elsewhere || probe {
            // A machine position, or wherever the probe touched. A bare G28 moves every axis.
            if z_val.is_some() || (home && !has_xy) {
                z = None;
            }
        } else if let Some(zv) = z_val {
            z = Some(zv);
            if zv > max_z {
                max_z = zv;
            }
        }
        if has_xy && !elsewhere && matches!(modal, "G1" | "G2" | "G3") {
            // How low this cut goes. One that stays above Z0 means the stock may reach above it.
            let low = z.map_or(f64::NEG_INFINITY, |v| v.min(before.unwrap_or(v)));
            if low > levels[0] + EPS {
                levels = [low, levels[0]];
            } else if low > levels[1] && low < levels[0] - EPS {
                levels[1] = low;
            }
        }
        info.push(LineInfo { p, elsewhere, motion_word, modal, has_xy, z_val, z_before: before, mcode, plain, is_motion });
    }
    if crate::autolevel::is_leveled(text) {
        unsure = Some("This job has been leveled with a height map. Change the retracts in the original file, then level it again.".into());
    }
    let stock_top = lines.iter().find_map(|l| STOCK_RE.captures(l)).map(|c| {
        let v = crate::util::parse_js_float(&c[1]);
        // Said in the comment's own units; without any, in the file's.
        match (c.get(2).map(|m| m.as_str().to_ascii_lowercase()).as_deref(), units) {
            (Some("in"), "mm") => round6(v * 25.4),
            (Some("mm"), "in") => round6(v / 25.4),
            _ => v,
        }
    });
    let cut_top = levels.into_iter().find(|l| *l < max_z - EPS).filter(|l| *l > EPS);
    Analyzed { max_z, incremental, arcs, units, stock_top: stock_top.filter(|v| v.is_finite()), cut_top, unsure, info }
}

/// Which lines come before a tool change, a pause or the end rather than before the next cut:
/// a retract there stays at full height.
fn before_a_stop(a: &Analyzed) -> Vec<bool> {
    let mut keep_high = vec![false; a.info.len()];
    let mut pending = true; // the end of the file counts
    for (i, it) in a.info.iter().enumerate().rev() {
        if matches!(it.mcode, Some(6 | 0 | 1 | 2 | 30)) {
            pending = true;
        } else if it.is_motion
            && !it.elsewhere
            && !(it.z_val.is_some_and(|z| (z - a.max_z).abs() < EPS) && !it.has_xy)
            && !(it.has_xy && it.z_val.is_none_or(|z| z == 0.0) && it.modal == "G0")
        {
            pending = false;
        }
        keep_high[i] = pending;
    }
    keep_high
}

/// JavaScript `Math.round` (halves round up).
fn js_round(v: f64) -> i64 {
    (v + 0.5).floor() as i64
}

/// Look at a file without changing it: its safe height, units and stock top.
pub fn inspect(text: &str) -> RetractInfo {
    let a = analyze_lines(text);
    RetractInfo {
        max_z: a.max_z.is_finite().then_some(a.max_z),
        incremental: a.incremental,
        arcs: a.arcs,
        units: a.units.into(),
        stock_top: a.stock_top,
        cut_top: a.cut_top,
    }
}

/// `0.3` -> `"0.3"`, `1` -> `"1.0"`: 4 decimals, trailing zeros removed, at least one kept.
pub fn fmt(v: f64) -> String {
    let mut s = to_fixed(v, 4);
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
    }
    if s.ends_with('.') {
        s.push('0');
    }
    s
}

/// Options for [`rewrite`]; heights in file units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetractOptions {
    /// New retract (safe) height above Z0.
    pub retract: f64,
    /// Rapid down to this far above the stock (or the cut depth) before feeding.
    pub clearance: f64,
    /// Stock top; defaults to the `(stockMax:)` comment, else 0.
    #[serde(default)]
    pub stock_top: Option<f64>,
    /// Z rapid rate (file units per minute) for the time saving estimate; default 2000 mm/min
    /// or 80 in/min.
    #[serde(default)]
    pub z_rapid: Option<f64>,
}

/// What [`rewrite`] changed. Air times are in minutes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RetractStats {
    pub retracts: u32,
    pub plunges: u32,
    pub kept_high: u32,
    pub old_air: f64,
    pub new_air: f64,
}

impl RetractStats {
    /// Estimated air time saved, seconds.
    pub fn saved_seconds(&self) -> f64 {
        (self.old_air - self.new_air) * 60.0
    }
}

/// Result of [`rewrite`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetractResult {
    pub text: String,
    pub stats: RetractStats,
    pub warnings: Vec<String>,
    /// The file's original safe height.
    pub orig: f64,
    pub stock_top: f64,
    pub units: String,
}

/// Rewrite the file with lower retracts. `Err` carries a message for the user.
pub fn rewrite(text: &str, opts: &RetractOptions) -> Result<RetractResult, String> {
    let a = analyze_lines(text);
    let mut warnings = Vec::new();
    if let Some(why) = a.refusal() {
        return Err(why);
    }
    let orig = a.max_z;
    if !orig.is_finite() {
        return Err("No Z moves were found in this file.".into());
    }
    let known_top = a.top_of_stock(opts.stock_top)?;
    if known_top.is_none() {
        warnings.push("The file doesn't say where the top of the stock is, so Z0 is taken as the top. If your Z0 is the table or the bottom of the stock, don't run the result.".into());
    }
    let stock_top = known_top.unwrap_or(0.0);
    let min_retract = stock_top + if a.units == "mm" { 0.5 } else { 0.02 };
    if opts.retract < min_retract {
        return Err(format!(
            "Retract height must be at least {} {} (just above the top of the stock).",
            fmt(min_retract),
            a.units
        ));
    }
    if opts.retract > orig + EPS {
        return Err(format!("The file already retracts to {} {}. Pick a lower number to save time.", fmt(orig), a.units));
    }
    let clear = opts.clearance.max(0.0);

    let n = a.info.len();
    let keep_high = before_a_stop(&a);
    let mut out: Vec<String> = Vec::with_capacity(n + 1);
    let mut emitted_modal = "G0";
    let mut em_z: Option<f64> = None; // where the machine really is after our edits
    let mut stats = RetractStats::default();
    let zr = opts.z_rapid.filter(|v| *v != 0.0 && !v.is_nan()).unwrap_or(if a.units == "mm" { 2000.0 } else { 80.0 });
    let mut feed: Option<f64> = None;
    let or_zr = |f: Option<f64>| f.filter(|v| *v != 0.0 && !v.is_nan()).unwrap_or(zr);

    for i in 0..n {
        let it = &a.info[i];
        for w in &it.p.words {
            if w.letter == 'F' {
                feed = Some(w.value);
            }
        }
        let orig_modal = it.modal;
        let pure_z = it.z_val.is_some() && !it.has_xy && it.plain;
        let orig_from = it.z_before;

        if pure_z {
            let zv = it.z_val.unwrap();
            if (zv - orig).abs() < EPS && orig_from.is_none_or(|f| zv > f) {
                // A retract up to the old safe height.
                let target = if keep_high[i] { orig } else { opts.retract };
                if keep_high[i] {
                    stats.kept_high += 1;
                } else {
                    stats.retracts += 1;
                }
                if let Some(from) = orig_from {
                    stats.old_air += (orig - from) / if it.modal == "G0" { zr } else { or_zr(feed) };
                    stats.new_air += (target - em_z.unwrap_or(from)).max(0.0) / zr;
                }
                // A feed on the line still counts for the cuts after it.
                let f: String = it.p.words.iter().filter(|w| w.letter == 'F').map(|w| w.joined()).collect();
                let abs = if it.p.words.iter().any(|w| w.letter == 'G' && w.value == 90.0) { "G90" } else { "" };
                out.push(format!("{abs}G0Z{}{f}", fmt(target)));
                emitted_modal = "G0";
                em_z = Some(target);
                continue;
            }
            if it.modal == "G1" && orig_from.is_some_and(|f| (f - orig).abs() < EPS && zv < f) {
                // A feed-rate plunge starting from the old safe height: rapid most of the way.
                let from = orig_from.unwrap();
                let start_z = em_z.unwrap_or(from);
                let bottom = zv.max(stock_top);
                let rapid_to = bottom + clear;
                let f = or_zr(feed);
                stats.old_air += (from - bottom) / f;
                if rapid_to < start_z - EPS && rapid_to > zv + EPS {
                    out.push(format!("G0Z{}", fmt(rapid_to)));
                    let words: Vec<String> = it
                        .p
                        .words
                        .iter()
                        .filter(|w| !(w.letter == 'G' && js_round(w.value) == 1))
                        .map(|w| if w.letter == 'Z' { format!("Z{}", fmt(w.value)) } else { w.joined() })
                        .collect();
                    out.push(format!("G1{}", words.join("")));
                    stats.new_air += (start_z - rapid_to) / zr + (rapid_to - bottom).max(0.0) / f;
                    stats.plunges += 1;
                } else {
                    out.push(with_modal(it, emitted_modal, orig_modal));
                    stats.new_air += (start_z - bottom).max(0.0) / f;
                }
                emitted_modal = "G1";
                em_z = Some(zv);
                continue;
            }
        }

        if it.is_motion {
            out.push(with_modal(it, emitted_modal, orig_modal));
            emitted_modal = orig_modal;
            if it.elsewhere || it.modal == "G38" {
                if it.z_val.is_some() || !it.has_xy {
                    em_z = None;
                }
            } else if let Some(zv) = it.z_val {
                em_z = Some(zv);
            }
            if it.has_xy && it.z_val.is_none() && it.modal != "G0" {
                if let (Some(e), Some(f)) = (em_z, orig_from) {
                    if (e - f).abs() > EPS {
                        warnings.push(format!(
                            "Line {}: a cutting move started at a changed height. Check this file before running it.",
                            i + 1
                        ));
                    }
                }
            }
        } else {
            out.push(it.p.raw.to_string());
        }
    }

    if a.arcs > 0 {
        warnings.push("This file has arc moves (G2/G3). They were left as-is, but check the result in the 3D view before cutting.".into());
    }
    let header = format!(
        "(Retract tuner: safe Z {} -> {} {}, rapid to {} above stock before plunging)",
        fmt(orig),
        fmt(opts.retract),
        a.units,
        fmt(clear)
    );
    let mut text = header;
    for l in &out {
        text.push('\n');
        text.push_str(l);
    }
    Ok(RetractResult { text, stats, warnings, orig, stock_top, units: a.units.into() })
}

/// Live retract height: which lines of a file are retracts up to its safe height, so the
/// streamer can rewrite them to a new height just before sending (see gantry-core).
#[derive(Debug, Clone, PartialEq)]
pub struct LiveRetract {
    /// The file's safe height, file units.
    pub orig: f64,
    pub inches: bool,
    stock_top: f64,
    /// The top as the file has it: said in a comment, or the highest level it cuts at.
    file_top: Option<f64>,
    /// 0-based line index -> keep high (before a tool change, pause or the end).
    retracts: std::collections::BTreeMap<usize, bool>,
}

impl LiveRetract {
    /// Does the file show where the top of the stock is? If not, Z0 is taken as the top.
    pub fn top_known(&self) -> bool {
        self.file_top.is_some()
    }
    /// The top of the stock as the app has it (file units). It can raise the floor, never lower
    /// it below what the file itself shows.
    pub fn set_stock_top(&mut self, top: f64) {
        self.stock_top = top.max(self.file_top.unwrap_or(f64::NEG_INFINITY));
    }
    /// Lowest allowed height in file units: a hair above the stock top and above Z0.
    pub fn floor(&self) -> f64 {
        self.stock_top.max(0.0) + if self.inches { 0.02 } else { 0.5 }
    }
    /// Highest allowed height: an inch above the file's own.
    pub fn ceiling(&self) -> f64 {
        self.orig + if self.inches { 1.0 } else { 25.4 }
    }
    /// How many retracts can change.
    pub fn count(&self) -> usize {
        self.retracts.values().filter(|k| !**k).count()
    }
    /// The line to send instead of line `idx` (0-based) for a retract height `h` (file
    /// units, clamped between [`floor`](Self::floor) and [`ceiling`](Self::ceiling)).
    pub fn apply(&self, idx: usize, h: f64) -> Option<String> {
        match self.retracts.get(&idx) {
            Some(false) => Some(format!("G0Z{}", fmt(h.clamp(self.floor(), self.ceiling())))),
            _ => None,
        }
    }
}

/// Find the retracts in a file for [`LiveRetract`].
pub fn live_plan(text: &str) -> Result<LiveRetract, String> {
    let a = analyze_lines(text);
    if let Some(why) = a.refusal() {
        return Err(why);
    }
    let orig = a.max_z;
    if !orig.is_finite() {
        return Err("No Z moves were found in this file.".into());
    }
    let file_top = a.top_of_stock(None)?;
    let keep_high = before_a_stop(&a);
    let mut retracts = std::collections::BTreeMap::new();
    for (i, it) in a.info.iter().enumerate() {
        // Only plain rapids. A retract made at feed (G1) leaves the controller in G1 for the
        // lines after it; written as a G0 it would turn a bare "Z-3" after it into a rapid
        // plunge.
        let words = it.p.words.iter().all(|w| matches!(w.letter, 'N' | 'Z') || (w.letter == 'G' && w.value == 0.0));
        if !(words && it.modal == "G0" && !it.has_xy) {
            continue;
        }
        if let Some(zv) = it.z_val.filter(|z| (z - orig).abs() < EPS) {
            if it.z_before.is_some_and(|f| zv > f) {
                retracts.insert(i, keep_high[i]);
            }
        }
    }
    Ok(LiveRetract { orig, inches: a.units == "in", stock_top: file_top.unwrap_or(0.0), file_top, retracts })
}

fn with_modal(it: &LineInfo, emitted_modal: &str, orig_modal: &str) -> String {
    if it.motion_word.is_none() && emitted_modal != orig_modal {
        format!("{}{}", orig_modal, it.p.raw.trim())
    } else {
        it.p.raw.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: &str = "(stockMax:4.0in, 4.0in, 0.0in)\nG90\nG20\nG0Z0.3\nG0X1Y1\nG1Z-0.1F12\nX2F40\nG0Z0.3\nG0X3Y3\nG1Z-0.1F12\nX4F40\nG0Z0.3\nM5\nM30\n";

    #[test]
    fn live_plan_finds_retracts() {
        let p = live_plan(SMALL).unwrap();
        assert_eq!(p.orig, 0.3);
        assert!(p.inches);
        // Line indexes: 0 stockMax, 1 G90, 2 G20, 3 G0Z0.3 (no start height: left alone),
        // 7 G0Z0.3 (retract), 11 G0Z0.3 (before M5: stays high).
        assert_eq!(p.count(), 1);
        assert_eq!(p.apply(7, 0.1).as_deref(), Some("G0Z0.1"));
        assert_eq!(p.apply(11, 0.1), None);
        assert_eq!(p.apply(3, 0.1), None);
        // Never at or below the stock top / Z0.
        assert_eq!(p.apply(7, -0.5).as_deref(), Some("G0Z0.02"));
        assert_eq!(p.apply(7, 9.0).as_deref(), Some("G0Z1.3"));
    }

    #[test]
    fn lowers_retracts_and_speeds_plunges() {
        let r = rewrite(SMALL, &RetractOptions { retract: 0.1, clearance: 0.02, stock_top: None, z_rapid: None }).unwrap();
        let lines: Vec<&str> = r.text.lines().collect();
        assert_eq!(lines[0], "(Retract tuner: safe Z 0.3 -> 0.1 in, rapid to 0.02 above stock before plunging)");
        // First G0Z0.3 has no known start height: it's a retract to orig, kept low.
        assert!(r.text.contains("\nG0Z0.02\nG1Z-0.1F12\n"), "{}", r.text);
        assert_eq!(r.stats.plunges, 2);
        assert_eq!(r.stats.kept_high, 1, "last retract before M5/M30 stays high");
        assert!(r.text.contains("\nG0Z0.3\nM5"));
        assert!(r.stats.saved_seconds() > 0.0);
        assert_eq!(r.units, "in");
    }

    #[test]
    fn errors() {
        let o = |retract| RetractOptions { retract, clearance: 0.02, stock_top: None, z_rapid: None };
        assert!(rewrite("G91\nG0Z1\n", &o(0.1)).unwrap_err().contains("incremental"));
        assert!(rewrite("G0X1\n", &o(0.1)).unwrap_err().contains("No Z moves"));
        assert_eq!(rewrite(SMALL, &o(0.01)).unwrap_err(), "Retract height must be at least 0.02 in (just above the top of the stock).");
        assert_eq!(rewrite(SMALL, &o(0.5)).unwrap_err(), "The file already retracts to 0.3 in. Pick a lower number to save time.");
    }

    fn opts(retract: f64) -> RetractOptions {
        RetractOptions { retract, clearance: 0.5, stock_top: None, z_rapid: None }
    }

    #[test]
    fn a_retract_made_at_feed_never_turns_the_next_plunge_into_a_rapid() {
        // This file retracts with G1 and then only names axes: "Z-3" is a G1 plunge.
        let text = "(stockMax:100mm, 100mm, 0mm)\nG21 G90\nG0 Z5\nG0 X0 Y0\nG1 Z-3 F300\nX50 F2000\nZ5\nX0\nZ-3\nX50\nZ5\nM30\n";
        assert_eq!(live_plan(text).unwrap().count(), 0);
        let r = rewrite(text, &opts(2.0)).unwrap();
        for l in r.text.lines().filter(|l| l.contains("Z-3")) {
            assert!(l.starts_with("G1"), "{}", r.text);
        }
        // The moves over, made at feed at the retract height, stay at feed.
        assert!(r.text.contains("\nG0Z2.0\nG1X0\n"), "{}", r.text);
    }

    #[test]
    fn nothing_else_on_a_retract_line_is_lost() {
        let text = "(stockMax:100mm, 100mm, 0mm)\nG21 G90\nG0 Z5\nG0 X0 Y0\nG1 Z-1 F300\nX5 F900\nG0 Z5 M5\nG0 X9\nG1 Z-1\nX5\nG0 Z5 F150\nG0 X9\nG1 Z-1\nX2\nG0 Z5\nM30\n";
        let p = live_plan(text).unwrap();
        assert_eq!((p.apply(6, 2.0), p.apply(10, 2.0)), (None, None));
        let r = rewrite(text, &opts(2.0)).unwrap();
        assert!(r.text.contains("\nG0 Z5 M5\n"), "{}", r.text);
        assert!(r.text.contains("\nG0Z2.0F150\n"), "the feed set on the retract is what the next plunge runs at: {}", r.text);
    }

    #[test]
    fn stock_above_zero_is_never_run_into() {
        // Zero on the table, 18 mm board, no stock comment: it cuts at Z15, Z10...
        let table = "G21 G90\nG0 Z25\nG0 X0 Y0\nG1 Z15 F300\nX50 F2000\nG0 Z25\nG0 X0\nG1 Z10 F300\nX50\nG0 Z25\nM30\n";
        assert!(rewrite(table, &opts(2.0)).unwrap_err().contains("not the top of the stock"));
        assert!(live_plan(table).unwrap_err().contains("not the top of the stock"));
        // Told how high the stock is, it stays above that.
        let r = rewrite(table, &RetractOptions { stock_top: Some(18.0), ..opts(20.0) }).unwrap();
        assert!(r.text.contains("\nG0Z20.0\n") && r.text.contains("\nG0Z18.5\nG1Z10.0F300\n"), "{}", r.text);
        assert!(rewrite(table, &RetractOptions { stock_top: Some(18.0), ..opts(18.2) }).is_err());
        // The same file with the comment RouterCraft and Carbide Create write.
        let said = format!("(stockMin:0.000mm, 0.000mm, 0.000mm)\n(stockMax:100.000mm, 100.000mm, 18.000mm)\n{table}");
        let mut p = live_plan(&said).unwrap();
        assert_eq!((p.floor(), p.top_known()), (18.5, true));
        // The app's Stock setup can raise that, not lower it.
        p.set_stock_top(0.0);
        assert_eq!(p.floor(), 18.5);
        p.set_stock_top(20.0);
        assert_eq!(p.floor(), 20.5);
        assert!(rewrite(&said, &opts(2.0)).unwrap_err().contains("18.5 mm"));
        // Zero on top and nothing said: it works, and says what it took for granted.
        let top = "G21 G90\nG0 Z5\nG0 X0 Y0\nG1 Z-1 F300\nX50 F2000\nG0 Z5\nG0 X0\nG1 Z-2 F300\nX50\nG0 Z5\nM30\n";
        let r = rewrite(top, &opts(2.0)).unwrap();
        assert!(r.warnings[0].contains("Z0 is taken as the top"), "{:?}", r.warnings);
    }

    #[test]
    fn a_stock_comment_in_the_other_units_is_converted() {
        let text = "(stockMax:4.0in, 4.0in, 0.5in)\nG21 G90\nG0 Z20\nG0 X0 Y0\nG1 Z10 F300\nX50\nG0 Z20\nG0 X0\nG1 Z9\nX50\nG0 Z20\n";
        assert_eq!(inspect(text).stock_top, Some(12.7));
        assert_eq!(live_plan(text).unwrap().floor(), 13.2);
        let text = "(stockMax:100mm, 100mm, 25.4mm)\nG20 G90\nG0 Z2\nG0 X0 Y0\nG1 Z-1 F30\n";
        assert_eq!(inspect(text).stock_top, Some(1.0));
        // A file that doesn't say its units is in millimetres, like the controller.
        assert_eq!(inspect("G0 Z5\nG0 X1\n").units, "mm");
    }

    #[test]
    fn files_whose_heights_are_not_certain_are_refused() {
        let body = "G0 Z5\nG0 X0 Y0\nG1 Z-1 F300\nX50\nG0 Z5\nG0 X0\nG1 Z-2\nX50\nG0 Z5\n";
        let why = |t: String| (rewrite(&t, &opts(2.0)).unwrap_err(), live_plan(&t).unwrap_err());
        for (extra, says) in [
            ("G91\nG1 X1\nG90\n", "incremental"),
            ("G20\nG0 Z1\nG21\n", "units part way (line 11)"),
            ("G92 Z0\n", "zero part way"),
            ("G10 L20 P1 Z3\n", "zero part way"),
            ("G55\n", "zero part way"),
            ("G43.1 Z2\n", "zero part way"),
        ] {
            let (a, b) = why(format!("G21 G90 G54\n{body}{extra}{body}"));
            assert!(a.contains(says) && b.contains(says), "{extra:?}: {a} / {b}");
        }
        let (a, _) = why(format!("(Gantry level map: x0=0 y0=0 dx=1 dy=1 nx=2 ny=2 ref=0)\nG21 G90\n{body}"));
        assert!(a.contains("leveled"), "{a}");
        // Said once at the top, all of those are fine; so is a trip home in relative mode.
        assert!(rewrite(&format!("G20\nG21 G90 G55\nG92 X0 Y0\n{body}G28 G91 Z0\nG90\n{body}"), &opts(2.0)).is_ok());
    }

    #[test]
    fn a_trip_home_is_not_a_height() {
        // G28's Z is a waypoint and G53's a machine position. Neither is the safe height, and
        // where the bit is after them isn't known.
        let text = "(stockMax:100mm, 100mm, 0mm)\nG21 G90\nG28 G91 Z40\nG90\nG0 X0 Y0\nG0 Z5\nG1 Z-1 F300\nX50\nG0 Z5\nG0 X0\nG1 Z-2\nX50\nG53 G0 Z60\nG0 X0 Y0\nG0 Z5\nG1 Z-1\nX9\nG0 Z5\nM30\n";
        let p = live_plan(text).unwrap();
        assert_eq!(p.orig, 5.0);
        assert_eq!(p.count(), 1);
        assert!(p.apply(8, 2.0).is_some());
    }

    #[test]
    fn fmt_like_js() {
        assert_eq!(fmt(0.3), "0.3");
        assert_eq!(fmt(1.0), "1.0");
        assert_eq!(fmt(10.0), "10.0");
        assert_eq!(fmt(-0.12345), "-0.1235");
        assert_eq!(fmt(0.02), "0.02");
    }

    #[test]
    fn inspect_reports() {
        let i = inspect(SMALL);
        assert_eq!(i.max_z, Some(0.3));
        assert_eq!(i.units, "in");
        assert_eq!(i.stock_top, Some(0.0));
        assert!(!i.incremental);
    }
}
