//! Small helpers shared by the G-code modules.
//!
//! Several modules are ports of JavaScript tools. To keep their output byte-for-byte the
//! same as the originals, number formatting follows JavaScript's `toFixed` and
//! `String(number)` rules here instead of Rust's defaults.

use regex::Regex;
use std::sync::LazyLock;

/// One `letter + number` word from a G-code line, e.g. `X-1.25`.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    /// Upper-case letter.
    pub letter: char,
    /// The number exactly as written (`"-1.25"`, `"01"`, `".5"`).
    pub text: String,
    /// The parsed value.
    pub value: f64,
}

impl Word {
    /// `X-1.25`: letter and original number text.
    pub fn joined(&self) -> String {
        format!("{}{}", self.letter, self.text)
    }
}

/// `([A-Za-z])\s*([-+]?(?:\d+\.?\d*|\.\d+))` - the word pattern the JS tools and the
/// analyzer use. Letters are upper-cased.
static WORD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([A-Za-z])[ \t\n\x0B\f\r]*([-+]?(?:[0-9]+\.?[0-9]*|\.[0-9]+))").unwrap());

/// Split code into words (letter + number). Anything that isn't a word is skipped.
pub fn words(code: &str) -> Vec<Word> {
    WORD_RE
        .captures_iter(code)
        .map(|c| {
            let text = c[2].to_string();
            Word {
                letter: c[1].chars().next().unwrap().to_ascii_uppercase(),
                value: parse_js_float(&text),
                text,
            }
        })
        .collect()
}

/// `parseFloat` for the number forms the word regexes accept (`1.`, `.5`, `+2`).
pub fn parse_js_float(s: &str) -> f64 {
    let t = s.strip_prefix('+').unwrap_or(s);
    let t = t.strip_suffix('.').unwrap_or(t);
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// Split a line into code and comment the way the trace tool and the analyzer do:
/// `( ... )` comments (nesting tolerated) and everything from a `;` outside parentheses.
/// Both parts are trimmed.
pub fn split_comment(line: &str) -> (String, String) {
    let mut code = String::with_capacity(line.len());
    let mut comment = String::new();
    let mut depth: i32 = 0;
    for (i, ch) in line.char_indices() {
        if ch == ';' && depth == 0 {
            comment.push_str(&line[i..]);
            break;
        }
        if ch == '(' {
            depth += 1;
        }
        if depth > 0 {
            comment.push(ch);
        } else {
            code.push(ch);
        }
        if ch == ')' {
            depth = (depth - 1).max(0);
        }
    }
    (code.trim().to_string(), comment.trim().to_string())
}

/// JavaScript `Number.prototype.toFixed(dp)`.
///
/// Rust's `{:.N}` and JS agree except on exact ties (`0.125` to 2 places), where JS
/// rounds away from zero and Rust rounds to even. Ties are detected on the exact
/// decimal expansion of the double.
pub fn to_fixed(v: f64, dp: usize) -> String {
    if !v.is_finite() {
        return if v.is_nan() { "NaN".into() } else if v > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    let wide = format!("{:.*}", dp + 30, v.abs());
    let dot = wide.find('.').unwrap();
    let tail = &wide[dot + 1 + dp..];
    let is_tie = tail.starts_with('5') && tail[1..].bytes().all(|b| b == b'0');
    if !is_tie {
        return format!("{:.*}", dp, v);
    }
    // Round the magnitude up by one unit in the last place.
    let kept = &wide[..dot + 1 + dp];
    let mut digits: Vec<u8> = kept.bytes().filter(|b| *b != b'.').collect();
    let mut i = digits.len();
    loop {
        if i == 0 {
            digits.insert(0, b'1');
            break;
        }
        i -= 1;
        if digits[i] == b'9' {
            digits[i] = b'0';
        } else {
            digits[i] += 1;
            break;
        }
    }
    let int_len = digits.len() - dp;
    let mut s = String::new();
    if v < 0.0 {
        s.push('-');
    }
    s.push_str(std::str::from_utf8(&digits[..int_len]).unwrap());
    if dp > 0 {
        s.push('.');
        s.push_str(std::str::from_utf8(&digits[int_len..]).unwrap());
    }
    s
}

/// JavaScript `String(number)` for ordinary values (shortest round-trip form, `-0` -> `0`).
pub fn js_num(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if v.is_nan() {
        return "NaN".into();
    }
    format!("{}", v)
}

/// Round to 6 decimals; used when converting user inputs between mm and inches so that
/// `12.7 mm` becomes exactly `0.5 in`.
pub fn round6(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_fixed_matches_js() {
        assert_eq!(to_fixed(0.125, 2), "0.13");
        assert_eq!(to_fixed(-0.125, 2), "-0.13");
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(1.005, 2), "1.00"); // 1.005 is really 1.00499999...
        assert_eq!(to_fixed(9.995, 2), "9.99");
        assert_eq!(to_fixed(9.9995, 4), "9.9995");
        assert_eq!(to_fixed(99.5, 0), "100");
        assert_eq!(to_fixed(-0.00001, 3), "-0.000");
        assert_eq!(to_fixed(12.25, 1), "12.3");
        assert_eq!(to_fixed(3.0, 4), "3.0000");
    }

    #[test]
    fn js_numbers() {
        assert_eq!(js_num(0.5), "0.5");
        assert_eq!(js_num(1.0), "1");
        assert_eq!(js_num(-0.0), "0");
        assert_eq!(js_num(150.0), "150");
    }

    #[test]
    fn word_scan() {
        let w = words("G53G0Z-0.197 x1. y.5 M6T301");
        let s: Vec<String> = w.iter().map(|w| w.joined()).collect();
        assert_eq!(s, ["G53", "G0", "Z-0.197", "X1.", "Y.5", "M6", "T301"]);
        assert_eq!(w[3].value, 1.0);
    }

    #[test]
    fn comments() {
        assert_eq!(split_comment("G0 X1 (move) Y2 ; end"), ("G0 X1  Y2".into(), "(move); end".into()));
        assert_eq!(split_comment("(only)"), ("".into(), "(only)".into()));
    }
}
