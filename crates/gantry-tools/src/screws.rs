//! Screw (and clamp) marks.
//!
//! Screws are points the user jogged to and marked, kept in machine coordinates so they
//! stay put when work zero changes. The collision check looks for any move in the loaded
//! toolpath that brings the bit near a screw below its top.

use crate::gcode::Analysis;
use serde::{Deserialize, Serialize};

/// A marked screw or clamp, machine coordinates (mm). JSON: `{id, label, mx, my, mz, dia?, place?}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Screw {
    pub id: String,
    pub label: String,
    pub mx: f64,
    pub my: f64,
    pub mz: f64,
    /// Keep-out circle diameter (mm). `None`: use the global screw head size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dia: Option<f64>,
    /// How long these coordinates hold, on a machine that wasn't homed when it was marked
    /// (gantry-core's `Snapshot::knows`). `None`: they count from the home switches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
}

/// The first move that comes too close to a screw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub screw_id: String,
    pub label: String,
    /// 1-based source line of the move.
    pub line: u32,
    /// Gap between the bit edge and the screw head edge in XY (0 if they overlap), mm.
    pub distance_mm: f64,
}

/// Screw position in work coordinates (`wco` = machine minus work, as GRBL reports it).
pub fn to_work(s: &Screw, wco: [f64; 3]) -> [f64; 3] {
    [s.mx - wco[0], s.my - wco[1], s.mz - wco[2]]
}

/// Shortest XY distance from point p to the segment a-b.
fn dist_to_segment(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (ax + t * dx - px).hypot(ay + t * dy - py)
}

/// First move that comes too close to each screw. A move counts when its lowest point is
/// below the screw top plus `extra` (clearance) and, in XY, the edge of the bit comes
/// within the screw head radius plus `extra`. Rapids count too: a rapid into a screw is
/// still a crash. Sizes in mm.
pub fn find_hits(a: &Analysis, screws: &[Screw], wco: [f64; 3], bit_dia: f64, head_dia: f64, extra: f64) -> Vec<Hit> {
    let p = &a.segs;
    let mut hits = Vec::new();
    for screw in screws {
        let head_dia = screw.dia.filter(|d| d.is_finite() && *d > 0.0).unwrap_or(head_dia);
        let reach = bit_dia / 2.0 + head_dia / 2.0 + extra;
        let w = to_work(screw, wco);
        let z_limit = w[2] + extra;
        for i in 0..a.seg_count() {
            let o = i * 6;
            let s = |k: usize| p[o + k] as f64;
            if s(2).min(s(5)) >= z_limit {
                continue;
            }
            // Cheap box test before the exact distance.
            if s(0).min(s(3)) > w[0] + reach || s(0).max(s(3)) < w[0] - reach {
                continue;
            }
            if s(1).min(s(4)) > w[1] + reach || s(1).max(s(4)) < w[1] - reach {
                continue;
            }
            let d = dist_to_segment(w[0], w[1], s(0), s(1), s(3), s(4));
            if d < reach {
                hits.push(Hit {
                    screw_id: screw.id.clone(),
                    label: screw.label.clone(),
                    line: a.line_of_seg[i],
                    distance_mm: (d - bit_dia / 2.0 - head_dia / 2.0).max(0.0),
                });
                break;
            }
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gcode::analyze;

    fn screw(id: &str, mx: f64, my: f64, mz: f64) -> Screw {
        Screw { id: id.into(), label: format!("Screw {id}"), mx, my, mz, dia: None, place: None }
    }

    #[test]
    fn hits_first_close_move_only_below_the_top() {
        let g = "G21 G90\nG0 X0 Y0 Z5\nG1 Z-1 F100\nG1 X100\nG1 Y50\nG0 Z5\nG0 X0 Y0\n";
        let a = analyze("j.nc", g, 5000.0);
        let wco = [-500.0, -600.0, -50.0];
        // Screw at work (50, 2, -3): line 4 passes 2 mm away in XY, at Z-1 (below top -3 + 1).
        let s1 = screw("1", -450.0, -598.0, -53.0);
        // Screw at work (50, 25, 0): far from every cutting move.
        let s2 = screw("2", -450.0, -575.0, -50.0);
        // Screw at work (50, 2, -10): head is deep below the cut and the clearance.
        let s3 = screw("3", -450.0, -598.0, -60.0);
        let hits = find_hits(&a, &[s1, s2, s3], wco, 6.35, 10.0, 3.0);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].screw_id, "1");
        assert_eq!(hits[0].line, 4);
        assert_eq!(hits[0].distance_mm, 0.0);
    }

    #[test]
    fn rapid_counts_and_distance() {
        let a = analyze("j.nc", "G21 G90\nG0 X0 Y0 Z-1\nG0 X100 Y0\n", 5000.0);
        let hits = find_hits(&a, &[screw("a", 50.0, 9.0, 0.0)], [0.0; 3], 4.0, 6.0, 5.0);
        assert_eq!(hits[0].line, 3);
        assert!((hits[0].distance_mm - 4.0).abs() < 1e-9);
    }

    #[test]
    fn sign_fixture() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sign.nc")).unwrap();
        let a = analyze("sign.nc", &text, 5000.0);
        let wco = [-1000.0, -1000.0, -80.0];
        // Inside the lettering area, at stock-top height: hit. Off the stock: no hit.
        let b = a.bounds.unwrap();
        let cx = (b.min[0] + b.max[0]) / 2.0;
        let cy = (b.min[1] + b.max[1]) / 2.0;
        let inside = screw("in", cx + wco[0], cy + wco[1], wco[2]);
        let outside = screw("out", b.max[0] + 60.0 + wco[0], cy + wco[1], wco[2]);
        let hits = find_hits(&a, &[inside, outside], wco, 6.35, 10.0, 3.0);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].screw_id, "in");
    }

    #[test]
    fn json_names() {
        let s: Screw = serde_json::from_str(r#"{"id":"1","label":"Screw 1","mx":-10,"my":-20,"mz":-30}"#).unwrap();
        assert_eq!(to_work(&s, [-5.0, -5.0, -5.0]), [-5.0, -15.0, -25.0]);
    }
}
