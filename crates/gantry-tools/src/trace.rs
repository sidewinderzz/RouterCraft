//! Trace dry run.
//!
//! Turns a 2.5D G-code program into a safe "trace" dry run: the same XY path, with the tool
//! hovering above Z0 and the spindle never turned on. Run it to check the job sits where you
//! think on the stock and clears the clamps before you cut for real.
//!
//! What it does to the program:
//!  - Every Z below the hover height is raised to the hover height, so plunges, ramps and
//!    depth passes all happen in the air. Retracts that already go higher (clamp clearance)
//!    are kept unless you turn that off.
//!  - M3/M4 (spindle on), S speeds, M7/M8 (coolant or vacuum relay), M6/T tool changes and
//!    G4 dwells are removed. M5 and M9 are added at the top.
//!  - Feeds are kept, scaled, or replaced with one fixed trace feed.
//!  - G53/G28/G30 safe moves pass through untouched.
//!  - Arcs in the XZ or YZ planes (G18/G19) can't be flattened, so they become straight
//!    moves to the same end point. Probing and canned cycles are removed.
//!
//! The tool always goes up to the hover height before its first XY move.
//!
//! `G92` / `G10` lines are passed through as written (spindle words removed): their axis words
//! are not a move.

use crate::util::{js_num, split_comment, to_fixed, words, Word};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// How cutting feeds are written in the trace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum FeedMode {
    /// Same feeds as the file.
    Keep,
    /// Every F word multiplied by `factor`.
    Scale { factor: f64 },
    /// One fixed feed for all cutting moves, inches per minute.
    Fixed { ipm: f64 },
}

/// Options for [`make_trace`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceOptions {
    /// Height above Z0, in inches.
    pub hover_in: f64,
    pub feed: FeedMode,
    /// Keep retracts that go higher than the hover height (clamp clearance). Default true.
    #[serde(default = "yes")]
    pub keep_higher_retracts: bool,
    /// Name of the source file, written into the header.
    #[serde(default)]
    pub source_name: Option<String>,
}

fn yes() -> bool {
    true
}

/// Counters for what the trace changed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TraceStats {
    pub z_raised: u32,
    pub lines_dropped: u32,
    pub spindle_removed: u32,
    pub tool_changes_removed: u32,
    pub dwells_removed: u32,
}

/// Result of [`make_trace`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceResult {
    pub text: String,
    pub warnings: Vec<String>,
    /// Units the trace ended up in, "in" or "mm".
    pub units: String,
    pub stats: TraceStats,
}

#[derive(Clone, Copy, PartialEq)]
enum U {
    In,
    Mm,
}

fn num(v: f64, units: U) -> String {
    let s = to_fixed(v, if units == U::In { 4 } else { 3 });
    if s == "-0.0000" || s == "-0.000" {
        s[1..].to_string()
    } else {
        s
    }
}

static STOCK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\(stockMax:\s*[-0-9.]+\s*(in|mm)?\s*,\s*[-0-9.]+\s*(?:in|mm)?\s*,\s*([-0-9.]+)\s*(in|mm)?\s*\)").unwrap()
});

/// Split like JavaScript's `text.split(/\r?\n/)` (keeps a trailing empty line).
pub(crate) fn split_lines_js(text: &str) -> Vec<&str> {
    let mut v: Vec<&str> = text.split('\n').collect();
    let n = v.len();
    for (i, l) in v.iter_mut().enumerate() {
        if i + 1 < n {
            *l = l.strip_suffix('\r').unwrap_or(l);
        }
    }
    v
}

fn is_spindle_word(w: &Word) -> bool {
    (w.letter == 'M' && [3.0, 4.0, 6.0, 7.0, 8.0].contains(&w.value)) || w.letter == 'S' || w.letter == 'T'
}

fn join(parts: &[String], comment: &str) -> String {
    let code = parts.join(" ");
    if comment.is_empty() {
        code
    } else if code.is_empty() {
        comment.to_string()
    } else {
        format!("{code} {comment}")
    }
}

fn rebuild(ws: &[&Word], comment: &str) -> String {
    let parts: Vec<String> = ws.iter().map(|w| w.joined()).collect();
    join(&parts, comment)
}

struct Warnings(Vec<String>);
impl Warnings {
    fn add(&mut self, s: impl Into<String>) {
        let s = s.into();
        if !self.0.contains(&s) {
            self.0.push(s);
        }
    }
}

/// Make the trace dry run of `source`.
pub fn make_trace(source: &str, opts: &TraceOptions) -> TraceResult {
    let keep_higher = opts.keep_higher_retracts;
    let eol = if source.contains("\r\n") { "\r\n" } else { "\n" };
    let lines = split_lines_js(source);
    let mut out: Vec<String> = Vec::new();
    let mut warnings = Warnings(Vec::new());
    let mut stats = TraceStats::default();

    // Interpreter state for the original program (in its own units).
    let mut units: Option<U> = None;
    let mut absolute = true;
    let mut motion: i32 = 0; // modal motion the file thinks it is in
    let mut plane = 17;
    let mut orig_z: Option<f64> = None; // where the original program has Z
    let mut out_z: Option<f64> = None; // where the trace has Z
    let mut z_safe = false; // trace Z is known to be at a safe height
    let mut out_motion: Option<i32> = None; // modal motion in the output
    let mut feed_set = false; // fixed feed has been written for the current units
    let mut cur_x: Option<f64> = None;
    let mut cur_y: Option<f64> = None;

    let hover = |units: Option<U>| if units == Some(U::Mm) { opts.hover_in * 25.4 } else { opts.hover_in };
    let u = |units: Option<U>| units.unwrap_or(U::Mm);
    let fixed_feed = |units: Option<U>| match opts.feed {
        FeedMode::Fixed { ipm } => {
            if u(units) == U::Mm {
                ipm * 25.4
            } else {
                ipm
            }
        }
        _ => 0.0,
    };

    // Stock note from Carbide Create: if the stock top is above Z0, Z0 is the bottom of the stock.
    if let Some(c) = STOCK_RE.captures(source) {
        let top = crate::util::parse_js_float(&c[2]);
        let unit = c.get(3).or(c.get(1)).map(|m| m.as_str().to_lowercase()).unwrap_or_else(|| "in".into());
        let top_in = if unit == "mm" { top / 25.4 } else { top };
        if top_in > 0.0005 {
            let msg = format!(
                "This file zeroes Z on the bottom of the stock (stock top is {} in above Z0).",
                to_fixed(top_in, 3)
            );
            warnings.add(if top_in + 0.1 >= opts.hover_in {
                format!(
                    "{msg} A {} in hover would be inside or right on the stock. Raise the hover height above {} in.",
                    js_num(opts.hover_in),
                    to_fixed(top_in + 0.25, 2)
                )
            } else {
                format!("{msg} The hover clears the top by {} in.", to_fixed(opts.hover_in - top_in, 3))
            });
        }
    }

    let src_name = opts.source_name.as_deref().filter(|s| !s.is_empty());
    out.push(format!(
        "(TRACE DRY RUN{})",
        src_name.map(|n| format!(" of {}", n.replace(['(', ')'], ""))).unwrap_or_default()
    ));
    out.push(format!(
        "(Spindle stays OFF. Tool hovers {} in above Z0. This file does not cut.)",
        js_num(opts.hover_in)
    ));
    out.push(match opts.feed {
        FeedMode::Fixed { ipm } => format!("(All cutting moves run at {} in/min.)", js_num(ipm)),
        FeedMode::Scale { factor } => format!("(Cutting feeds are {}x the original.)", js_num(factor)),
        FeedMode::Keep => "(Cutting feeds are the same as the original.)".into(),
    });
    out.push("M5".into());
    out.push("M9".into());

    for raw in lines {
        let (code, comment) = split_comment(raw);
        if code.is_empty() {
            // Blank or comment-only line.
            out.push(raw.trim_end().to_string());
            continue;
        }
        if code == "%" {
            out.push(code);
            continue;
        }
        if code.starts_with('$') {
            // grbl system command ($H, $X, $J=...). Jogs could move Z, so drop $J and keep the rest.
            if code.len() >= 3 && code[..3].eq_ignore_ascii_case("$J=") {
                warnings.add("Removed $J jog commands from the file.");
                stats.lines_dropped += 1;
                continue;
            }
            out.push(raw.trim_end().to_string());
            continue;
        }

        let ws = words(&code);
        let gs: Vec<f64> = ws.iter().filter(|w| w.letter == 'G').map(|w| w.value).collect();
        let ms: Vec<f64> = ws.iter().filter(|w| w.letter == 'M').map(|w| w.value).collect();
        let has = |g: f64| gs.iter().any(|v| (v - g).abs() < 1e-6);
        let is_motion = |v: f64| v == 0.0 || v == 1.0 || v == 2.0 || v == 3.0;

        // Lines we drop outright.
        if gs.iter().any(|&g| (38.0..39.0).contains(&g)) {
            warnings.add("Removed probing moves (G38). Probe before running the trace, not during it.");
            stats.lines_dropped += 1;
            continue;
        }
        if gs.iter().any(|&g| (80.5..90.0).contains(&g)) {
            warnings.add("Removed canned drilling cycles (G81-G89). grbl doesn't run them anyway.");
            stats.lines_dropped += 1;
            continue;
        }
        if has(4.0) {
            stats.dwells_removed += 1;
            stats.lines_dropped += 1;
            continue;
        }

        // Modal state changes that don't move.
        let set_units = |next: U, units: &mut Option<U>, orig_z: &mut Option<f64>, out_z: &mut Option<f64>, feed_set: &mut bool| {
            if let Some(cur) = *units {
                if cur != next {
                    let k = if next == U::Mm { 25.4 } else { 1.0 / 25.4 };
                    if let Some(z) = orig_z.as_mut() {
                        *z *= k;
                    }
                    if let Some(z) = out_z.as_mut() {
                        *z *= k;
                    }
                }
            }
            if *units != Some(next) {
                *feed_set = false;
            }
            *units = Some(next);
        };
        if has(20.0) {
            set_units(U::In, &mut units, &mut orig_z, &mut out_z, &mut feed_set);
        }
        if has(21.0) {
            set_units(U::Mm, &mut units, &mut orig_z, &mut out_z, &mut feed_set);
        }
        if has(90.0) {
            absolute = true;
        }
        if has(91.0) {
            absolute = false;
        }
        if has(17.0) {
            plane = 17;
        }
        if has(18.0) {
            plane = 18;
        }
        if has(19.0) {
            plane = 19;
        }

        let go_hover = |out: &mut Vec<String>, units: Option<U>, absolute: bool| -> f64 {
            let h = hover(units);
            if !absolute {
                out.push("G90".into());
            }
            out.push(format!("G0 Z{}", num(h, u(units))));
            if !absolute {
                out.push("G91".into());
            }
            h
        };

        // Machine-coordinate and return-home moves: pass through. They're the file's own safe moves.
        if has(53.0) || has(28.0) || has(30.0) {
            if ws.iter().any(|w| w.letter == 'Z') || has(28.0) || has(30.0) {
                orig_z = None;
                out_z = None;
                z_safe = true; // the file is moving to a machine-safe height
            }
            if ws.iter().any(|w| w.letter == 'X' || w.letter == 'Y') || has(28.0) || has(30.0) {
                if !z_safe {
                    out_z = Some(go_hover(&mut out, units, absolute));
                    out_motion = Some(0);
                    z_safe = true;
                }
                cur_x = None;
                cur_y = None;
            }
            if let Some(g) = gs.iter().copied().find(|&v| is_motion(v)) {
                motion = g as i32;
                out_motion = Some(g as i32);
            }
            let kept: Vec<&Word> = ws.iter().filter(|w| !is_spindle_word(w)).collect();
            out.push(rebuild(&kept, &comment));
            continue;
        }
        if has(92.0) || (has(10.0) && ws.iter().any(|w| w.letter == 'L')) {
            warnings.add("The file sets its own work offsets (G92 or G10). Check the trace carefully; offsets set mid-file can land at a different height in the trace.");
            // Fix vs. the original: offsets are not moves; pass the line through.
            let kept: Vec<&Word> = ws.iter().filter(|w| !is_spindle_word(w)).collect();
            out.push(rebuild(&kept, &comment));
            continue;
        }

        // Spindle, coolant, tool change words.
        let mut kept: Vec<&Word> = Vec::new();
        for w in &ws {
            if w.letter == 'M' && (w.value == 3.0 || w.value == 4.0) {
                stats.spindle_removed += 1;
                continue;
            }
            if w.letter == 'M' && (w.value == 7.0 || w.value == 8.0) {
                continue;
            }
            if w.letter == 'M' && w.value == 6.0 {
                stats.tool_changes_removed += 1;
                continue;
            }
            if w.letter == 'S' || w.letter == 'T' {
                continue;
            }
            kept.push(w);
        }
        if ms.contains(&6.0) {
            warnings.add("Tool changes (M6) were removed. The trace runs every toolpath with whatever bit is in the spindle.");
        }

        // Motion.
        let g_motion = gs.iter().copied().find(|&v| is_motion(v));
        if let Some(g) = g_motion {
            motion = g as i32;
        }
        let axis: Vec<&Word> = kept.iter().copied().filter(|w| "XYZIJKR".contains(w.letter)).collect();
        let has_xy = axis.iter().any(|w| w.letter == 'X' || w.letter == 'Y');
        let z_word = axis.iter().find(|w| w.letter == 'Z').copied();
        let other: Vec<&Word> = kept.iter().copied().filter(|w| !"XYZIJKRGF".contains(w.letter)).collect();
        let non_motion_g: Vec<&Word> = kept.iter().copied().filter(|w| w.letter == 'G' && !is_motion(w.value)).collect();
        let f_word = kept.iter().find(|w| w.letter == 'F').copied();

        if units.is_none() && !axis.is_empty() {
            warnings.add("The file doesn't say G20 or G21 before its first move. Assumed millimeters (grbl's power-on default).");
            units = Some(U::Mm);
        }

        // Feed handling.
        let f_out: Option<String> = match (&opts.feed, f_word) {
            (FeedMode::Keep, Some(f)) => Some(f.text.clone()),
            (FeedMode::Scale { factor }, Some(f)) => Some(to_fixed(f.value * factor, 1)),
            _ => None,
        };

        let mut parts: Vec<String> = non_motion_g.iter().map(|w| format!("G{}", w.text)).collect();

        if axis.is_empty() {
            // No movement on this line: modal changes, M codes, a bare F.
            if g_motion.is_some() && other.is_empty() && non_motion_g.is_empty() && f_out.is_none() && comment.is_empty() {
                // A bare "G1" or "G0" does nothing visible; leave the output modal alone.
                stats.lines_dropped += 1;
                continue;
            }
            if let Some(f) = &f_out {
                parts.push(format!("F{f}"));
            }
            for w in &other {
                parts.push(w.joined());
            }
            if parts.is_empty() {
                if !comment.is_empty() {
                    out.push(comment);
                } else {
                    stats.lines_dropped += 1;
                }
                continue;
            }
            out.push(join(&parts, &comment));
            continue;
        }

        // Make sure the tool is up before the first XY move.
        if has_xy && !z_safe {
            out_z = Some(go_hover(&mut out, units, absolute));
            out_motion = Some(0);
            z_safe = true;
        }

        // Work out Z.
        let mut emit_z: Option<String> = None;
        if let Some(zw) = z_word {
            let target: Option<f64> = if absolute { Some(zw.value) } else { orig_z.map(|z| z + zw.value) };
            if target.is_none() {
                warnings.add("Relative Z moves (G91) before the height is known. The trace keeps the tool at the hover height for those.");
            }
            let h = hover(units);
            let want = match target {
                None => h,
                Some(t) if keep_higher => t.max(h),
                Some(_) => h,
            };
            if let Some(t) = target {
                if t < h - 1e-9 {
                    stats.z_raised += 1;
                }
            }
            orig_z = target;
            if out_z.map(|oz| (want - oz).abs() > 1e-6).unwrap_or(true) {
                if absolute {
                    emit_z = Some(num(want, u(units)));
                } else if let Some(oz) = out_z {
                    emit_z = Some(num(want - oz, u(units)));
                } else {
                    out.push("G90".into());
                    out.push(format!("G0 Z{}", num(want, u(units))));
                    out.push("G91".into());
                    out_motion = Some(0);
                }
                out_z = Some(want);
                z_safe = true;
            }
        }

        // Decide the output motion for this move.
        let mut m = motion;
        let mut arc_words: Vec<&Word> = axis.iter().copied().filter(|w| "IJKR".contains(w.letter)).collect();
        if (m == 2 || m == 3) && plane != 17 {
            warnings.add("Arcs in the XZ/YZ planes (G18/G19) became straight moves to the same end point.");
            m = 1;
            arc_words.clear();
        }
        if m == 2 || m == 3 {
            arc_words.retain(|w| w.letter != 'K');
        }
        let mut xy: Vec<Word> = axis.iter().filter(|w| w.letter == 'X' || w.letter == 'Y').map(|w| (*w).clone()).collect();
        if xy.is_empty() && emit_z.is_none() && (m == 0 || m == 1) {
            // A Z-only move that is now a no-op (plunge, step down, retract to the hover height).
            if let Some(f) = &f_out {
                // Keep the feed so later moves still run at the right speed.
                parts.push(format!("F{f}"));
            }
            for w in &other {
                parts.push(w.joined());
            }
            if !parts.is_empty() {
                out.push(join(&parts, &comment));
            } else if !comment.is_empty() {
                out.push(comment);
            } else {
                stats.lines_dropped += 1;
            }
            continue;
        }
        if (m == 2 || m == 3) && xy.is_empty() {
            // A helix with no XY end point (full circles down a hole). Once flattened, grbl still
            // needs an in-plane end point, so give it the current position.
            if !absolute {
                xy.push(Word { letter: 'X', text: "0".into(), value: 0.0 });
            } else if let Some(cx) = cur_x {
                xy.push(Word { letter: 'X', text: num(cx, u(units)), value: cx });
            } else {
                warnings.add("A full-circle helix came before any XY position was known, so it was skipped.");
                stats.lines_dropped += 1;
                continue;
            }
        }
        for w in &axis {
            if w.letter == 'X' {
                cur_x = if absolute { Some(w.value) } else { cur_x.map(|x| x + w.value) };
            }
            if w.letter == 'Y' {
                cur_y = if absolute { Some(w.value) } else { cur_y.map(|y| y + w.value) };
            }
        }
        let _ = cur_y;

        if Some(m) != out_motion || g_motion.is_some() {
            parts.push(format!("G{m}"));
        }
        out_motion = Some(m);
        for w in &xy {
            parts.push(w.joined());
        }
        if let Some(z) = &emit_z {
            parts.push(format!("Z{z}"));
        }
        for w in &arc_words {
            parts.push(w.joined());
        }

        if matches!(opts.feed, FeedMode::Fixed { .. }) && m != 0 && !feed_set {
            parts.push(format!("F{}", to_fixed(fixed_feed(units), 1)));
            feed_set = true;
        } else if let Some(f) = &f_out {
            parts.push(format!("F{f}"));
        }
        for w in &other {
            parts.push(w.joined());
        }
        out.push(join(&parts, &comment));
    }

    let mut text = out.join(eol);
    text.push_str(eol);
    TraceResult {
        text,
        warnings: warnings.0,
        units: if u(units) == U::In { "in".into() } else { "mm".into() },
        stats,
    }
}

/// Trace every distinct cutting path only once.
///
/// In a trace all depths sit at the hover height, so each extra depth pass of a contour or
/// pocket repeats exactly the same XY path. This drops those repeats. A "path" is a run of
/// feed moves (G1/G2/G3) that move in X or Y, between rapids, Z moves or anything else. A path
/// is a repeat when it starts at the same spot and has the same moves as one already kept
/// (Z and F words ignored). If a dropped path did not end where it began, one straight move
/// at hover height takes the tool to where it would have ended, so the rest still lines up.
///
/// Returns the new text and how many repeats were dropped. Programs that use G91 are returned
/// unchanged: positions can't be followed by reading the text alone.
pub fn each_path_once(text: &str) -> (String, u32) {
    use std::collections::HashSet;

    struct L<'a> {
        raw: &'a str,
        /// Motion mode this line runs in, if it is a plain move (0, 1, 2 or 3).
        motion: Option<u8>,
        has_g: bool,
        xy: [Option<f64>; 2],
        moves_xy: bool,
        other: bool,
        /// Changes where the tool or the coordinate system is in a way this pass can't follow.
        resets: bool,
        key: String,
    }

    fn code(line: &str) -> String {
        let mut out = String::new();
        let mut depth = 0;
        for c in line.chars() {
            match c {
                '(' => depth += 1,
                ')' if depth > 0 => depth -= 1,
                ';' if depth == 0 => break,
                c if depth == 0 && !c.is_whitespace() => out.push(c.to_ascii_uppercase()),
                _ => {}
            }
        }
        out
    }
    fn words(code: &str) -> Vec<(char, f64, &str)> {
        let b = code.as_bytes();
        let mut v = vec![];
        let mut i = 0;
        while i < b.len() {
            let c = b[i] as char;
            let st = i;
            i += 1;
            while i < b.len() && !(b[i] as char).is_ascii_alphabetic() {
                i += 1;
            }
            if c.is_ascii_alphabetic() {
                if let Ok(n) = code[st + 1..i].parse::<f64>() {
                    v.push((c, n, &code[st..i]));
                }
            }
        }
        v
    }

    let mut modal: Option<u8> = None;
    let mut relative = false;
    let lines: Vec<L> = text
        .lines()
        .map(|raw| {
            let c = code(raw);
            let ws = words(&c);
            let mut l = L { raw, motion: None, has_g: false, xy: [None; 2], moves_xy: false, other: false, resets: false, key: String::new() };
            let mut this: Option<u8> = None;
            let mut axis = false;
            for (ch, n, txt) in &ws {
                match ch {
                    'G' => {
                        let g = (*n * 10.0).round() as i32;
                        match g {
                            0 | 10 | 20 | 30 => this = Some((g / 10) as u8),
                            910 => relative = true,
                            900 | 170 | 940 => {}
                            100 | 280 | 300 | 530 | 920 | 200 | 210 | 540..=590 => {
                                l.other = true;
                                l.resets = true;
                            }
                            _ => l.other = true,
                        }
                    }
                    'X' => {
                        l.xy[0] = Some(*n);
                        axis = true;
                    }
                    'Y' => {
                        l.xy[1] = Some(*n);
                        axis = true;
                    }
                    'Z' | 'I' | 'J' | 'K' | 'R' => axis = true,
                    'F' | 'N' => {}
                    _ => l.other = true,
                }
                if !matches!(ch, 'Z' | 'F' | 'N' | 'G') {
                    l.key.push_str(txt);
                    l.key.push(' ');
                }
            }
            if let Some(g) = this {
                modal = Some(g);
                l.has_g = true;
            }
            if axis && !l.other {
                l.motion = modal;
                l.moves_xy = l.xy[0].is_some() || l.xy[1].is_some();
                if let Some(g) = l.motion {
                    l.key = format!("G{g} {}", l.key);
                }
            }
            l
        })
        .collect();
    if relative {
        return (text.to_string(), 0);
    }

    let is_cut = |l: &L| matches!(l.motion, Some(1..=3)) && l.moves_xy;
    let near = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4;
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut seen: HashSet<String> = HashSet::new();
    let mut pos: [Option<f64>; 2] = [None; 2];
    let mut dropped = 0u32;
    // After a dropped path, the next move that leans on the modal motion gets it spelled out.
    let mut restore: Option<u8> = None;
    let mut i = 0;
    while i < lines.len() {
        if !is_cut(&lines[i]) {
            let l = &lines[i];
            if l.resets {
                pos = [None; 2];
                seen.clear();
            }
            for a in 0..2 {
                if l.motion.is_some() {
                    if let Some(v) = l.xy[a] {
                        pos[a] = Some(v);
                    }
                }
            }
            match (restore, l.motion) {
                (Some(g), Some(_)) if !l.has_g => {
                    out.push(format!("G{g} {}", l.raw.trim_start()));
                    restore = None;
                }
                (_, Some(_)) => {
                    out.push(l.raw.to_string());
                    restore = None;
                }
                _ => out.push(l.raw.to_string()),
            }
            i += 1;
            continue;
        }
        // A run of cutting moves. Blank lines and comments inside it stay with it.
        let start = pos;
        let mut j = i;
        let mut end = pos;
        let mut key = String::new();
        let mut last = i;
        while j < lines.len() {
            let l = &lines[j];
            let passive = l.motion.is_none() && !l.other && l.key.is_empty();
            if is_cut(l) {
                for a in 0..2 {
                    if let Some(v) = l.xy[a] {
                        end[a] = Some(v);
                    }
                }
                key.push_str(&l.key);
                key.push('|');
                last = j;
            } else if !passive {
                break;
            }
            j += 1;
        }
        let j = last + 1;
        let known = start[0].is_some() && start[1].is_some();
        let full = if known { format!("{:.4},{:.4}>{key}", start[0].unwrap(), start[1].unwrap()) } else { String::new() };
        if known && !seen.insert(full) {
            dropped += 1;
            let (s, e) = ([start[0].unwrap(), start[1].unwrap()], [end[0].unwrap(), end[1].unwrap()]);
            let m_end = lines[last].motion.unwrap_or(1);
            if !near(s, e) {
                out.push(format!("G1 X{} Y{}", trim_num(e[0]), trim_num(e[1])));
                restore = (m_end != 1).then_some(m_end);
            } else {
                restore = Some(m_end);
            }
        } else {
            for (n, l) in lines[i..j].iter().enumerate() {
                match (restore, n) {
                    (Some(g), 0) if !l.has_g => out.push(format!("G{g} {}", l.raw.trim_start())),
                    _ => out.push(l.raw.to_string()),
                }
            }
            restore = None;
        }
        pos = end;
        i = j;
    }
    let mut t = out.join("\n");
    if text.ends_with('\n') {
        t.push('\n');
    }
    (t, dropped)
}

fn trim_num(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

#[cfg(test)]
mod once_tests {
    use super::each_path_once;

    #[test]
    fn repeated_depth_passes_collapse_to_one() {
        // A square cut at three depths (already raised to hover by the trace), then a slot
        // cut back and forth twice, then a different square.
        let src = "G90 G21\nG0 X0 Y0\nG1 Z5 F300\nG1 X10 F900\nY10\nX0\nY0\nG1 Z5\nG1 X10\nY10\nX0\nY0\nZ5\nX10\nY10\nX0\nY0\nG0 Z20\nG0 X50 Y0\nG1 Z5\nG1 X60\nZ5\nX50\nZ5\nX60\nZ5\nX50\nG0 Z20\nG0 X0 Y0\nG1 Z5\nG1 X20\nY20\nX0\nY0\nM30\n";
        let (out, dropped) = each_path_once(src);
        // Square: 2 repeats. Slot: out, back, then out and back again are repeats (2).
        assert_eq!(dropped, 4);
        assert_eq!(out.matches("X10").count(), 1);
        // The slot's dropped passes still leave the tool where the file expects it.
        assert!(out.contains("G1 X60 Y0\nZ5\nG1 X50 Y0"), "{out}");
        // The bigger square is a different path and is kept.
        assert!(out.contains("G1 X20\nY20\nX0\nY0"));
        assert!(out.ends_with("M30\n"));
    }

    #[test]
    fn arcs_keep_their_motion_word_after_a_dropped_path() {
        let src = "G90\nG0 X10 Y0\nG2 X10 Y0 I-10 J0 F500\nG1 Z5\nG2 X10 Y0 I-10 J0\nG1 Z5\nG2 X10 Y0 I-10 J0\nX-10 Y0 I-10 J0\nG0 Z20\n";
        let (out, dropped) = each_path_once(src);
        assert_eq!(dropped, 1);
        // The third pass differs (it goes on to a half circle), so it is kept whole.
        assert!(out.contains("G2 X10 Y0 I-10 J0\nX-10 Y0 I-10 J0"), "{out}");
    }

    #[test]
    fn relative_programs_are_left_alone() {
        let src = "G91\nG1 X10\nG1 X10\n";
        assert_eq!(each_path_once(src), (src.to_string(), 0));
    }
}

/// `"part.nc"` -> `"part-trace.nc"`.
pub fn trace_name(name: &str) -> String {
    suffix_name(name, "-trace")
}

/// Insert `suffix` before the extension: `("part.nc", "-fast")` -> `"part-fast.nc"`.
pub fn suffix_name(name: &str, suffix: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{}{}{}", &name[..i], suffix, &name[i..]),
        _ => format!("{name}{suffix}.nc"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(hover_in: f64, feed: FeedMode) -> TraceOptions {
        TraceOptions { hover_in, feed, keep_higher_retracts: true, source_name: None }
    }

    #[test]
    fn raises_plunges_and_removes_spindle() {
        let src = "G20 G90\nM3 S18000\nG0 X1 Y1\nG0 Z0.2\nG1 Z-0.1 F10\nG1 X2 F40\nG0 Z0.8\nM5\n";
        let r = make_trace(src, &opts(0.5, FeedMode::Keep));
        let body: Vec<&str> = r.text.lines().skip(5).collect();
        assert_eq!(body, ["G20 G90", "G0 Z0.5000", "G0 X1 Y1", "F10", "G1 X2 F40", "G0 Z0.8000", "M5", ""]);
        assert_eq!(r.stats.spindle_removed, 1);
        assert_eq!(r.stats.z_raised, 2);
        assert_eq!(r.units, "in");
        assert!(r.text.ends_with('\n'));
    }

    #[test]
    fn keep_higher_off_flattens_retracts() {
        let src = "G21 G90\nG0 X1 Y1\nG0 Z20\nG1 X5 F100\n";
        let mut o = opts(0.5, FeedMode::Fixed { ipm: 100.0 });
        o.keep_higher_retracts = false;
        let r = make_trace(src, &o);
        assert!(r.text.contains("G0 Z12.700"));
        assert!(!r.text.contains("Z20"));
        assert!(r.text.contains("G1 X5 F2540.0"));
    }

    #[test]
    fn stock_bottom_warning() {
        let src = "(stockMax:4.0in, 4.0in, 0.75in)\nG20\nG0 X0 Y0\n";
        let r = make_trace(src, &opts(0.5, FeedMode::Keep));
        assert!(r.warnings[0].contains("inside or right on the stock. Raise the hover height above 1.00 in."));
        let r = make_trace(src, &opts(2.0, FeedMode::Keep));
        assert!(r.warnings[0].contains("The hover clears the top by 1.250 in."));
    }

    #[test]
    fn offsets_pass_through() {
        let src = "G21 G90\nG0 X1 Y1 Z5\nG2 X2 Y1 I0.5 J0 F100\nG92 X0 Y0\nG10 L20 P1 X0 S100\n";
        let r = make_trace(src, &opts(0.5, FeedMode::Keep));
        assert!(r.text.contains("\nG92 X0 Y0\n"), "{}", r.text);
        assert!(r.text.contains("\nG10 L20 P1 X0\n"), "{}", r.text);
    }

    #[test]
    fn names() {
        assert_eq!(trace_name("part.nc"), "part-trace.nc");
        assert_eq!(trace_name("part"), "part-trace.nc");
        assert_eq!(trace_name(".hidden"), ".hidden-trace.nc");
        assert_eq!(suffix_name("a.b.gcode", "-rot"), "a.b-rot.gcode");
    }

    #[test]
    fn options_json() {
        let o: TraceOptions = serde_json::from_value(serde_json::json!({
            "hover_in": 0.5, "feed": { "mode": "fixed", "ipm": 150 }
        }))
        .unwrap();
        assert!(o.keep_higher_retracts);
        assert_eq!(o.feed, FeedMode::Fixed { ipm: 150.0 });
    }
}
