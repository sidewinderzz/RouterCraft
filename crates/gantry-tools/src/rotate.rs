//! Square to stock (stock rotate).
//!
//! Turns a program around X0 Y0 to match stock that sits at an angle. The angle comes from
//! two probed corners ([`angle_from_corner`]).
//!
//! Lines that start with `$` (GRBL system commands, `$J=` jogs) are passed through unchanged.

use crate::util::{parse_js_float, to_fixed, words, Word};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

const DEG: f64 = std::f64::consts::PI / 180.0;

/// Angle measured from a second corner (see [`angle_from_corner`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CornerAngle {
    /// Degrees, counter-clockwise positive seen from above.
    pub angle: f64,
    /// `"front (X)"` or `"left (Y)"`.
    pub edge: String,
    /// Distance between the corners (same units as the input).
    pub length: f64,
}

/// Angle of the stock from two probed corners, in work coordinates with corner 1 at X0 Y0
/// and corner 2 at (`x`, `y`). Corner 2 along the front edge (mostly +X) or the left edge
/// (mostly +Y) both work. Positive = counter-clockwise seen from above (front edge rises to
/// the right).
pub fn angle_from_corner(x: f64, y: f64) -> CornerAngle {
    if x.abs() >= y.abs() {
        let a = y.atan2(x.abs()) / DEG;
        return CornerAngle { angle: if x >= 0.0 { a } else { -a }, edge: "front (X)".into(), length: x.hypot(y) };
    }
    let a = (-x).atan2(y.abs()) / DEG;
    CornerAngle { angle: if y >= 0.0 { a } else { -a }, edge: "left (Y)".into(), length: x.hypot(y) }
}

/// Angle from two points (corner 1 and corner 2, same coordinate system).
pub fn angle_from_points(a: [f64; 2], b: [f64; 2]) -> CornerAngle {
    angle_from_corner(b[0] - a[0], b[1] - a[1])
}

/// Rotate (x, y) by the angle whose cosine and sine are `c` and `s`.
pub fn rot(x: f64, y: f64, c: f64, s: f64) -> (f64, f64) {
    (x * c - y * s, x * s + y * c)
}

/// Fixed decimals with trailing zeros removed; `-0` -> `0`.
fn fmt(v: f64, dp: usize) -> String {
    let mut t = to_fixed(v, dp);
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

static PAREN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\([^)]*\)").unwrap());
static SEMI_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r";.*$").unwrap());
static SPACED_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z][-+.0-9]+\s+[A-Za-z][-+.0-9]").unwrap());
static COMPACT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z][-+.0-9]+[A-Za-z][-+.0-9]").unwrap());
static SPACED_CODE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z][-+.0-9]+\s+[A-Za-z]").unwrap());
static STOCK_MIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\(stockMin:\s*([-0-9.]+)\w*,\s*([-0-9.]+)").unwrap());

struct Split {
    words: Vec<Word>,
    comments: String,
    code: String,
    has_percent: bool,
}

// Split a line into code words and comments, keeping the comment text to put back.
fn split_line(raw: &str) -> Split {
    let mut comments = String::new();
    let code = PAREN_RE.replace_all(raw, |c: &regex::Captures| {
        comments.push_str(&c[0]);
        " "
    });
    let code = SEMI_RE
        .replace(&code, |c: &regex::Captures| {
            comments.push_str(&c[0]);
            ""
        })
        .into_owned();
    Split { words: words(&code), comments, code, has_percent: raw.trim_start().starts_with('%') }
}

/// Options for [`rotate`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RotateOptions {
    /// Degrees, counter-clockwise positive.
    pub angle: f64,
    /// Decimals for rewritten numbers; default 3 for mm files, 4 for inches.
    #[serde(default)]
    pub decimals: Option<usize>,
}

/// XY extent (file units). Infinite when empty (serialized as null).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct XyBounds {
    pub min_x: f64,
    pub max_x: f64,
    pub min_y: f64,
    pub max_y: f64,
}

impl XyBounds {
    fn empty() -> Self {
        XyBounds { min_x: f64::INFINITY, max_x: f64::NEG_INFINITY, min_y: f64::INFINITY, max_y: f64::NEG_INFINITY }
    }
    fn grow(&mut self, x: f64, y: f64) {
        self.min_x = self.min_x.min(x);
        self.max_x = self.max_x.max(x);
        self.min_y = self.min_y.min(y);
        self.max_y = self.max_y.max(y);
    }
}

/// Result of [`rotate`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RotateResult {
    pub text: String,
    /// Lines rewritten.
    pub changed: u32,
    /// Arcs whose centre offsets were rotated.
    pub arcs: u32,
    pub units: Option<String>,
    /// Extent of absolute moves before and after rotating.
    pub before: XyBounds,
    pub after: XyBounds,
    /// Original XY moves `[x0, y0, x1, y1, is_rapid]`, for a preview.
    pub paths: Vec<(f64, f64, f64, f64, bool)>,
    pub warnings: Vec<String>,
    pub angle: f64,
}

/// Rotate the program about X0 Y0.
pub fn rotate(text: &str, opts: &RotateOptions) -> RotateResult {
    let angle = if opts.angle.is_finite() { opts.angle } else { 0.0 };
    let (c, s) = ((angle * DEG).cos(), (angle * DEG).sin());
    let lines = crate::trace::split_lines_js(text);
    // Match the file's style: "G1X1Y2" (Carbide Create) or "G1 X1 Y2".
    let (mut spaced, mut compact) = (0, 0);
    for l in &lines {
        if SPACED_RE.is_match(l) {
            spaced += 1;
        } else if COMPACT_RE.is_match(l) {
            compact += 1;
        }
    }
    let file_sep = if compact > spaced { "" } else { " " };
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut warnings: Vec<String> = Vec::new();
    let mut warn = |w: String| {
        if !warnings.contains(&w) {
            warnings.push(w);
        }
    };
    let mut motion: Option<f64> = None;
    let mut incremental = false;
    let mut plane = 17;
    let mut units: Option<&str> = None;
    let (mut x, mut y): (Option<f64>, Option<f64>) = (None, None); // position in the ORIGINAL program
    let (mut changed, mut arcs, mut inc_moves) = (0u32, 0u32, 0u32);
    let mut before = XyBounds::empty();
    let mut after = XyBounds::empty();
    let mut paths = Vec::new();

    for (n, raw) in lines.iter().enumerate() {
        let p = split_line(raw);
        if p.words.is_empty() || p.has_percent {
            out.push(raw.to_string());
            continue;
        }
        if p.code.trim_start().starts_with('$') {
            // System commands and jogs are not part of the job's path.
            out.push(raw.to_string());
            continue;
        }

        let mut non_modal: Option<f64> = None;
        let mut line_motion: Option<f64> = None;
        for w in p.words.iter().filter(|w| w.letter == 'G') {
            let g = (w.value * 10.0).round() / 10.0;
            if [0.0, 1.0, 2.0, 3.0, 38.2, 38.3, 38.4, 38.5, 80.0].contains(&g) {
                line_motion = Some(g);
            } else if g == 90.0 {
                incremental = false;
            } else if g == 91.0 {
                incremental = true;
            } else if g == 17.0 || g == 18.0 || g == 19.0 {
                plane = g as i32;
            } else if g == 20.0 {
                units = Some("in");
            } else if g == 21.0 {
                units = Some("mm");
            } else if [4.0, 10.0, 28.0, 30.0, 53.0, 92.0, 28.1, 30.1, 92.1].contains(&g) {
                non_modal = Some(g);
            }
        }
        if line_motion.is_some() {
            motion = line_motion;
        }
        let get = |l: char| p.words.iter().find(|w| w.letter == l).map(|w| w.value);
        let (wx, wy, wi, wj) = (get('X'), get('Y'), get('I'), get('J'));
        let has_xy = wx.is_some() || wy.is_some();
        let line_no = n + 1;

        if let Some(nm) = non_modal {
            // G53 machine moves, G28/G30 homes, G10/G92 offsets, G4 dwell: never rotated.
            let g = crate::util::js_num(nm);
            if (nm == 10.0 || nm == 92.0) && has_xy {
                warn(format!("Line {line_no} changes a work offset (G{g}). It was left alone; check it by hand."));
            }
            if (nm == 28.0 || nm == 30.0) && has_xy {
                warn(format!("Line {line_no} uses G{g} with X/Y. It was left alone."));
            }
            out.push(raw.to_string());
            continue;
        }

        let is_arc = motion == Some(2.0) || motion == Some(3.0);
        if is_arc && plane != 17 && (has_xy || wi.is_some() || wj.is_some()) {
            warn(format!(
                "Line {line_no} is an arc in the G{plane} plane. Arcs that stand up off the table cannot be rotated this way; the output will not match."
            ));
        }
        if motion.is_some_and(|m| m >= 38.0) && has_xy {
            warn(format!("Line {line_no} is a probing or canned move with X/Y. It was rotated like a normal move."));
        }

        let needs_rot = has_xy || (is_arc && plane == 17 && (wi.is_some() || wj.is_some()));
        if !needs_rot || motion.is_none() {
            if has_xy && motion.is_none() {
                warn(format!("Line {line_no} has X/Y before any G0/G1, so it was left alone."));
            }
            out.push(raw.to_string());
            continue;
        }

        let z0 = |v: Option<f64>| v.filter(|v| !v.is_nan()).unwrap_or(0.0); // JS `v || 0`
        let (nx, ny);
        let (ox, oy) = (x, y);
        if incremental {
            (nx, ny) = rot(z0(wx), z0(wy), c, s);
            inc_moves += 1;
            x = x.map(|v| v + z0(wx));
            y = y.map(|v| v + z0(wy));
        } else {
            if (wx.is_none() && x.is_none()) || (wy.is_none() && y.is_none()) {
                warn(format!(
                    "Line {line_no} moves only one of X/Y before the other was ever set. The missing one was taken as 0."
                ));
            }
            let ax = wx.or(x).unwrap_or(0.0);
            let ay = wy.or(y).unwrap_or(0.0);
            x = Some(ax);
            y = Some(ay);
            (nx, ny) = rot(ax, ay, c, s);
            before.grow(ax, ay);
            after.grow(nx, ny);
            if let (Some(ox), Some(oy)) = (ox, oy) {
                paths.push((ox, oy, ax, ay, motion == Some(0.0)));
            }
        }

        let mut ij: Option<(f64, f64)> = None;
        if is_arc && plane == 17 && (wi.is_some() || wj.is_some()) {
            ij = Some(rot(z0(wi), z0(wj), c, s));
            arcs += 1;
        }

        let dp = opts.decimals.unwrap_or(if units == Some("mm") { 3 } else { 4 });
        // Rebuild the line: original words in order, X/Y/I/J replaced, both X and Y always written.
        let mut parts: Vec<String> = Vec::new();
        let (mut placed_xy, mut placed_ij) = (false, false);
        for w in &p.words {
            match w.letter {
                'X' | 'Y' => {
                    if !placed_xy {
                        parts.push(format!("X{}", fmt(nx, dp)));
                        parts.push(format!("Y{}", fmt(ny, dp)));
                        placed_xy = true;
                    }
                }
                'I' | 'J' => {
                    if let (false, Some((ni, nj))) = (placed_ij, ij) {
                        parts.push(format!("I{}", fmt(ni, dp)));
                        parts.push(format!("J{}", fmt(nj, dp)));
                        placed_ij = true;
                    }
                }
                _ => parts.push(w.joined()),
            }
        }
        // An arc with only I/J (full circle) ends where it starts, so it needs no X/Y.
        let indent: String = raw.chars().take_while(|c| c.is_whitespace()).collect();
        let sep = if p.words.len() < 2 {
            file_sep
        } else if SPACED_CODE_RE.is_match(&p.code) {
            " "
        } else {
            ""
        };
        let comments = if p.comments.is_empty() { String::new() } else { format!(" {}", p.comments) };
        out.push(format!("{indent}{}{comments}", parts.join(sep)));
        changed += 1;
    }

    if changed == 0 {
        warn("No X/Y moves were found to rotate.".into());
    }
    // Carbide Create writes the stock box; the pivot is X0 Y0, so it must be the front-left corner.
    if let Some(m) = lines.iter().find_map(|l| STOCK_MIN_RE.captures(l)) {
        if parse_js_float(&m[1]).abs() > 1e-6 || parse_js_float(&m[2]).abs() > 1e-6 {
            warn(format!(
                "This job's X0 Y0 is not the front-left corner of the stock (stockMin is {}, {}). The file turns around X0 Y0, so set the job origin to the lower-left corner in Carbide Create, or the cut will land in the wrong place.",
                &m[1], &m[2]
            ));
        }
    }
    if inc_moves > 0 {
        warn(format!(
            "{inc_moves} moves use incremental mode (G91). They were rotated too, but they are not in the preview; check the result in the 3D view."
        ));
    }
    RotateResult {
        text: out.join("\n"),
        changed,
        arcs,
        units: units.map(String::from),
        before,
        after,
        paths,
        warnings,
        angle,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corner_angles() {
        let a = angle_from_corner(100.0, 2.0);
        assert!((a.angle - 1.1457628381751035).abs() < 1e-12);
        assert_eq!(a.edge, "front (X)");
        let b = angle_from_corner(3.0, 200.0);
        assert!((b.angle + 0.8593722436446808).abs() < 1e-12);
        assert_eq!(b.edge, "left (Y)");
        assert_eq!(angle_from_corner(0.0, 0.0).angle, 0.0);
        let p = angle_from_points([10.0, 10.0], [110.0, 12.0]);
        assert!((p.angle - a.angle).abs() < 1e-12);
    }

    #[test]
    fn rotates_90_degrees() {
        let r = rotate("G21\nG0 X10 Y0\nG1X5Y5F100 (c)\nG2 X0 Y10 I-5 J0\n", &RotateOptions { angle: 90.0, decimals: None });
        let l: Vec<&str> = r.text.lines().collect();
        assert_eq!(l[1], "G0 X0 Y10");
        assert_eq!(l[2], "G1X-5Y5F100 (c)");
        assert_eq!(l[3], "G2 X-10 Y0 I0 J-5");
        assert_eq!(r.changed, 3);
        assert_eq!(r.arcs, 1);
        assert_eq!(r.units.as_deref(), Some("mm"));
    }

    #[test]
    fn jogs_and_offsets_untouched() {
        let r = rotate("G21\n$J=G91 X1 F100\nG92 X0 Y0\nG0 X1 Y0\n", &RotateOptions { angle: 10.0, decimals: None });
        let l: Vec<&str> = r.text.lines().collect();
        assert_eq!(l[1], "$J=G91 X1 F100");
        assert_eq!(l[2], "G92 X0 Y0");
        assert!(r.warnings[0].contains("work offset (G92)"));
    }

    #[test]
    fn stock_min_warning_and_nothing_to_do() {
        let r = rotate("(stockMin:1.0in, 0.000in, -0.5in)\nG20\n", &RotateOptions { angle: 1.0, decimals: None });
        assert_eq!(r.warnings[0], "No X/Y moves were found to rotate.");
        assert!(r.warnings[1].contains("stockMin is 1.0, 0.000"));
        let j = serde_json::to_value(&r).unwrap();
        assert!(j["before"]["min_x"].is_null());
    }
}
