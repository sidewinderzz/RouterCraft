//! Job time estimate that follows GRBL's planner: per-axis top speeds (`$110-$112`),
//! per-axis acceleration (`$120-$122`), junction deviation (`$11`) and the 15-block
//! look-ahead. Gives the total and the time at the end of every source line, so the
//! streamer can show the time left from the line it is on.
//!
//! Not counted: tool-change and M0 pauses, and moves in machine coordinates (G53).

use crate::gcode::{Analysis, KIND_RAPID};
use serde::{Deserialize, Serialize};

/// Speeds and accelerations of the machine (from the firmware settings).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Kinematics {
    /// `$110-$112`, mm/min.
    pub max_rate: [f64; 3],
    /// `$120-$122`, mm/s².
    pub accel: [f64; 3],
    /// `$11`, mm.
    pub junction_dev: f64,
}

impl Default for Kinematics {
    /// Used until the real settings have been read from the machine.
    fn default() -> Self {
        Kinematics { max_rate: [5000.0, 5000.0, 1000.0], accel: [400.0, 400.0, 270.0], junction_dev: 0.01 }
    }
}

impl Kinematics {
    /// Read `$110..$122` and `$11` from a settings map (`"$110" -> "5000.000"`). Missing or
    /// bad values keep the default.
    pub fn from_settings<'a>(get: impl Fn(&str) -> Option<&'a str>) -> Self {
        let mut k = Kinematics::default();
        let num = |key: &str| get(key).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| *v > 0.0);
        for i in 0..3 {
            if let Some(v) = num(&format!("${}", 110 + i)) {
                k.max_rate[i] = v;
            }
            if let Some(v) = num(&format!("${}", 120 + i)) {
                k.accel[i] = v;
            }
        }
        if let Some(v) = num("$11") {
            k.junction_dev = v;
        }
        k
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Estimate {
    pub total_ms: u64,
    /// `at_line_ms[n]` = time from the start of the file to the end of source line `n`
    /// (1-based; index 0 is 0).
    pub at_line_ms: Vec<u32>,
}

impl Estimate {
    /// Estimated time left after source line `line` has run.
    pub fn remaining_after(&self, line: usize) -> u64 {
        let done = self.at_line_ms.get(line.min(self.at_line_ms.len().saturating_sub(1))).copied().unwrap_or(0) as u64;
        self.total_ms.saturating_sub(done)
    }
    /// Estimated time between the ends of two source lines.
    pub fn between(&self, from: usize, to: usize) -> u64 {
        self.remaining_after(from).saturating_sub(self.remaining_after(to))
    }
}

/// GRBL keeps at most this many moves planned ahead.
const LOOKAHEAD: usize = 15;

struct Block {
    len: f64,
    /// Cruise speed, mm/s.
    v: f64,
    /// Acceleration along the move, mm/s².
    a: f64,
    /// Highest speed allowed at the start of the move (corner with the one before), mm/s.
    v_in_max: f64,
    line: u32,
}

pub fn estimate(an: &Analysis, k: &Kinematics) -> Estimate {
    let n = an.seg_count();
    let mut blocks: Vec<Block> = Vec::with_capacity(n);
    let mut prev_u: Option<([f64; 3], [f64; 3])> = None; // unit vector and end point of the last block
    for i in 0..n {
        let (p0, p1) = an.seg(i);
        let d = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if len < 1e-6 {
            continue;
        }
        let u = [d[0] / len, d[1] / len, d[2] / len];
        let mut vmax = f64::INFINITY;
        let mut a = f64::INFINITY;
        for ax in 0..3 {
            let c = u[ax].abs();
            if c > 1e-9 {
                vmax = vmax.min(k.max_rate[ax] / 60.0 / c);
                a = a.min(k.accel[ax] / c);
            }
        }
        let feed = an.seg_feed.get(i).copied().unwrap_or(0.0) as f64 / 60.0;
        let v = if an.kinds[i] == KIND_RAPID || feed <= 0.0 { vmax } else { feed.min(vmax) };
        // Corner speed, the way GRBL's planner works it out.
        let mut v_in_max = 0.0;
        if let (Some((pu, pend)), Some(pb)) = (prev_u, blocks.last()) {
            let joined = (pend[0] - p0[0]).abs() + (pend[1] - p0[1]).abs() + (pend[2] - p0[2]).abs() < 1e-3;
            if joined {
                let cos = -(pu[0] * u[0] + pu[1] * u[1] + pu[2] * u[2]);
                v_in_max = if cos > 0.999_999 {
                    0.0
                } else if cos < -0.999_999 {
                    f64::INFINITY
                } else {
                    let s = (0.5 * (1.0 - cos)).sqrt();
                    (a.min(pb.a) * k.junction_dev * s / (1.0 - s)).sqrt()
                };
                v_in_max = v_in_max.min(v).min(pb.v);
            }
        }
        blocks.push(Block { len, v, a, v_in_max, line: an.line_of_seg[i] });
        prev_u = Some((u, p1));
    }

    // Entry speed of each block: limited by the corner, by having to be able to stop within
    // the look-ahead window, and by what the block before can accelerate to.
    let m = blocks.len();
    let mut v_in = vec![0.0f64; m + 1];
    for i in 1..m {
        let end = (i + LOOKAHEAD).min(m);
        let mut v = 0.0f64; // the last planned block always ends at a stop
        for j in (i..end).rev() {
            let b = &blocks[j];
            v = (v * v + 2.0 * b.a * b.len).sqrt().min(b.v_in_max).min(b.v);
        }
        let pb = &blocks[i - 1];
        let reach = (v_in[i - 1] * v_in[i - 1] + 2.0 * pb.a * pb.len).sqrt();
        v_in[i] = v.min(reach);
    }

    let lines = an.lines.max(an.line_of_seg.last().copied().unwrap_or(0) as usize);
    let mut per_line = vec![0.0f64; lines + 2];
    for (i, b) in blocks.iter().enumerate() {
        let (v0, v1) = (v_in[i].min(b.v), v_in[i + 1].min(b.v));
        let d_acc = (b.v * b.v - v0 * v0) / (2.0 * b.a);
        let d_dec = (b.v * b.v - v1 * v1) / (2.0 * b.a);
        let t = if d_acc + d_dec <= b.len {
            (b.v - v0) / b.a + (b.v - v1) / b.a + (b.len - d_acc - d_dec) / b.v
        } else {
            let vp = ((2.0 * b.a * b.len + v0 * v0 + v1 * v1) / 2.0).sqrt().max(v0).max(v1);
            (vp - v0) / b.a + (vp - v1) / b.a
        };
        per_line[(b.line as usize).min(lines + 1)] += t;
    }
    for &(line, secs) in &an.dwells {
        per_line[(line as usize).min(lines + 1)] += secs;
    }
    let mut at_line_ms = Vec::with_capacity(lines + 1);
    let mut acc = 0.0;
    for t in per_line.iter().take(lines + 1) {
        acc += t;
        at_line_ms.push((acc * 1000.0).min(u32::MAX as f64) as u32);
    }
    Estimate { total_ms: (acc * 1000.0).round() as u64, at_line_ms }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gcode::analyze;

    fn k() -> Kinematics {
        Kinematics { max_rate: [5000.0, 5000.0, 1000.0], accel: [400.0, 400.0, 270.0], junction_dev: 0.01 }
    }

    #[test]
    fn one_long_move_is_a_trapezoid() {
        // 1000 mm at 3000 mm/min = 50 mm/s, accel 400: ramps take 0.125 s each over 3.125 mm.
        let a = analyze("t", "G21 G90\nG0 X0 Y0 Z0\nG1 X1000 F3000", 5000.0);
        let e = estimate(&a, &k());
        let want = 0.125 * 2.0 + (1000.0 - 6.25) / 50.0;
        assert!((e.total_ms as f64 / 1000.0 - want).abs() < 0.01, "{}", e.total_ms);
    }

    #[test]
    fn short_moves_never_reach_feed() {
        // 200 back-and-forth 1 mm moves: each is a stop-to-stop triangle, 2*sqrt(1/400) = 0.1 s.
        let mut g = String::from("G21 G90\nG0 X0 Y0 Z0\nG1 X0 F6000\n");
        for i in 0..200 {
            g.push_str(if i % 2 == 0 { "G1 X1\n" } else { "G1 X0\n" });
        }
        let a = analyze("t", &g, 5000.0);
        let e = estimate(&a, &k());
        assert!((e.total_ms as f64 / 1000.0 - 20.0).abs() < 0.2, "{}", e.total_ms);
        // The naive estimate (distance / feed) says 2 s.
        assert!(a.est_ms < 2100);
    }

    #[test]
    fn straight_run_of_small_moves_keeps_speed() {
        let mut g = String::from("G21 G90\nG0 X0 Y0 Z0\nF3000\n");
        for i in 1..=1000 {
            g.push_str(&format!("G1 X{}\n", i));
        }
        let a = analyze("t", &g, 5000.0);
        let e = estimate(&a, &k());
        let want = 0.25 + (1000.0 - 6.25) / 50.0;
        assert!((e.total_ms as f64 / 1000.0 - want).abs() < 0.3, "{}", e.total_ms);
    }

    #[test]
    fn z_is_slower_and_lines_add_up() {
        let a = analyze("t", "G21 G90\nG0 X0 Y0 Z0\nG0 Z50\nG4 P2\nG0 X100", 5000.0);
        let e = estimate(&a, &k());
        // Z rapid capped at 1000 mm/min: 50 mm takes about 3 s + ramps.
        let z = e.between(2, 3) as f64 / 1000.0;
        assert!(z > 3.0 && z < 3.2, "{z}");
        assert_eq!(e.between(3, 4), 2000);
        assert_eq!(e.remaining_after(0), e.total_ms);
        assert_eq!(e.remaining_after(5), 0);
        assert!(e.at_line_ms.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn reads_settings() {
        let m: std::collections::BTreeMap<String, String> =
            [("$110", "10000.000"), ("$122", "500"), ("$11", "0.020")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let k = Kinematics::from_settings(|key| m.get(key).map(|s| s.as_str()));
        assert_eq!(k.max_rate[0], 10000.0);
        assert_eq!(k.accel[2], 500.0);
        assert_eq!(k.junction_dev, 0.02);
        assert_eq!(k.max_rate[1], 5000.0);
    }
}
