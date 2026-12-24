//! Move job: slide a program sideways in X and Y without changing its shape.
//!
//! Only absolute (G90) X/Y words on normal motion lines change. Left alone: incremental
//! moves (G91), arc centre offsets (I/J are relative to the arc start), machine moves (G53),
//! G28/G30, offset lines (G10/G92), `$` commands and comments.

use crate::util::{to_fixed, words};
use regex::Regex;
use std::sync::LazyLock;

static XY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([XxYy])(\s*)([-+]?(?:[0-9]+\.?[0-9]*|\.[0-9]+))").unwrap());

pub struct ShiftResult {
    pub text: String,
    /// Lines rewritten.
    pub changed: u32,
    pub warnings: Vec<String>,
}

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

/// Split a line into `(text, is_comment)` pieces.
fn pieces(raw: &str) -> Vec<(&str, bool)> {
    let mut out = vec![];
    let mut start = 0;
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b';' => {
                out.push((&raw[start..i], false));
                out.push((&raw[i..], true));
                return out;
            }
            b'(' => {
                let end = raw[i..].find(')').map(|e| i + e + 1).unwrap_or(raw.len());
                out.push((&raw[start..i], false));
                out.push((&raw[i..end], true));
                start = end;
                i = end;
            }
            _ => i += 1,
        }
    }
    out.push((&raw[start..], false));
    out
}

/// Shift the program by (`dx_mm`, `dy_mm`).
pub fn shift(text: &str, dx_mm: f64, dy_mm: f64) -> ShiftResult {
    let mut inches = false;
    let mut incremental = false;
    let mut changed = 0;
    let mut warnings: Vec<String> = vec![];
    let mut inc_xy = 0u32;
    let mut out = String::with_capacity(text.len() + 64);
    for (n, raw) in text.split_inclusive('\n').enumerate() {
        let (body, eol) = match raw.strip_suffix('\n') {
            Some(b) => match b.strip_suffix('\r') {
                Some(b2) => (b2, "\r\n"),
                None => (b, "\n"),
            },
            None => (raw, ""),
        };
        let parts = pieces(body);
        let code: String = parts.iter().filter(|p| !p.1).map(|p| p.0).collect::<Vec<_>>().join(" ");
        let trimmed = code.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('$') || trimmed.starts_with('%') {
            out.push_str(raw);
            continue;
        }
        let ws = words(&code);
        let mut skip = false;
        for w in ws.iter().filter(|w| w.letter == 'G') {
            let g = (w.value * 10.0).round() / 10.0;
            if g == 20.0 {
                inches = true;
            } else if g == 21.0 {
                inches = false;
            } else if g == 90.0 {
                incremental = false;
            } else if g == 91.0 {
                incremental = true;
            } else if [10.0, 28.0, 30.0, 53.0, 92.0, 28.1, 30.1, 92.1].contains(&g) {
                skip = true;
            }
        }
        let has_xy = ws.iter().any(|w| w.letter == 'X' || w.letter == 'Y');
        if !has_xy {
            out.push_str(raw);
            continue;
        }
        if skip {
            if ws.iter().any(|w| w.letter == 'G' && [10.0, 92.0].contains(&w.value)) {
                warnings.push(format!("Line {} changes a work offset. It was left alone; check it by hand.", n + 1));
            }
            out.push_str(raw);
            continue;
        }
        if incremental {
            inc_xy += 1;
            out.push_str(raw);
            continue;
        }
        let (k, dp) = if inches { (1.0 / 25.4, 4) } else { (1.0, 3) };
        for (t, is_comment) in parts {
            if is_comment {
                out.push_str(t);
                continue;
            }
            out.push_str(&XY_RE.replace_all(t, |c: &regex::Captures| {
                let d = if c[1].eq_ignore_ascii_case("x") { dx_mm } else { dy_mm } * k;
                let v: f64 = c[3].parse().unwrap_or(0.0);
                format!("{}{}{}", &c[1], &c[2], fmt(v + d, dp))
            }));
        }
        out.push_str(eol);
        changed += 1;
    }
    if inc_xy > 0 {
        warnings.push(format!("{inc_xy} incremental (G91) moves were left as they are; they follow the moved path."));
    }
    ShiftResult { text: out, changed, warnings }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifts_absolute_xy_only() {
        let src = "(X5 in a comment)\nG90 G21\nG0 X10 Y10 Z5\nG1 Z-1 F100\nG2 X10 Y10 I20 J0 F800\nG1X30\nG53 G0 X-5 Y-5\nG91\nG1 X1\nG90\nG20\nG1 X1 Y1 ; X9\n$H\n";
        let r = shift(src, 25.4, -5.0);
        let l: Vec<&str> = r.text.lines().collect();
        assert_eq!(l[0], "(X5 in a comment)");
        assert_eq!(l[2], "G0 X35.4 Y5 Z5");
        assert_eq!(l[3], "G1 Z-1 F100");
        assert_eq!(l[4], "G2 X35.4 Y5 I20 J0 F800");
        assert_eq!(l[5], "G1X55.4");
        assert_eq!(l[6], "G53 G0 X-5 Y-5");
        assert_eq!(l[8], "G1 X1");
        assert_eq!(l[11], "G1 X2 Y0.8031 ; X9");
        assert_eq!(l[12], "$H");
        assert_eq!(r.changed, 4);
        assert_eq!(r.warnings.len(), 1);
        assert!(r.text.ends_with('\n'));
    }
}
