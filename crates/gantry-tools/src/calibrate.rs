//! Guided machine calibration (gSender-style wizards), pure maths and G-code only.
//!
//! - **RouterCraft squaring**: the machine marks the four corners of a rectangle, the user measures
//!   both diagonals, and [`solve_square`] says how far out of square the gantry is and which
//!   end to move by how much.
//! - **Steps per mm**: the machine moves one axis a set distance, the user measures how far it
//!   really went, and [`solve_steps`] works out the new `$100`/`$101`/`$102`.
//!
//! Machine coordinates: +X is right, +Y is toward the back, +Z is up. `range` is the lowest and
//! highest machine position of each axis (`-$13x` to `0` on most machines; infinite when the
//! machine can't home and nobody knows). Everything here is millimetres.

use serde::{Deserialize, Serialize};

/// Keep this far inside the end of travel when planning moves, mm.
pub const TRAVEL_MARGIN: f64 = 2.0;

fn fmt(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" { "0".into() } else { s }
}

// ------------------------------------------------------------------------------------------
// Squaring

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SquarePlan {
    /// Rectangle width along X, mm.
    pub width: f64,
    /// Rectangle depth along Y, mm.
    pub height: f64,
    /// How deep each mark goes below where the bit starts, mm (0 = just touch, e.g. a pen).
    pub depth: f64,
    /// How high the bit lifts between marks, mm above the start height.
    pub lift: f64,
    /// Plunge feed, mm/min.
    pub plunge_feed: f64,
    /// Turn the spindle on for the marks (M3). Off: use a V-bit, pen or scribe.
    pub spindle: bool,
    pub rpm: f64,
}

impl Default for SquarePlan {
    fn default() -> Self {
        SquarePlan { width: 400.0, height: 400.0, depth: 0.5, lift: 5.0, plunge_feed: 300.0, spindle: false, rpm: 12000.0 }
    }
}

impl SquarePlan {
    /// G-code that marks front-left, front-right, back-right, back-left and comes back above
    /// the first mark. `mpos` is the machine position now (the bit just touching the surface at
    /// the front-left corner).
    pub fn gcode(&self, mpos: [f64; 3], range: [[f64; 2]; 3]) -> Result<Vec<String>, String> {
        let (w, h, d, lift) = (self.width, self.height, self.depth, self.lift);
        if !(w >= 50.0 && h >= 50.0) {
            return Err("Make the square at least 50 mm (2 in) each way. Bigger is more accurate.".into());
        }
        if !(0.0..=3.0).contains(&d) {
            return Err("Mark depth should be between 0 and 3 mm.".into());
        }
        if !(1.0..=50.0).contains(&lift) {
            return Err("Lift between marks should be between 1 and 50 mm.".into());
        }
        let feed = self.plunge_feed.clamp(50.0, 2000.0);
        let room_x = range[0][1] - TRAVEL_MARGIN - mpos[0];
        let room_y = range[1][1] - TRAVEL_MARGIN - mpos[1];
        if w > room_x {
            return Err(format!(
                "Not enough room to the right: the square is {} mm wide but there's only {} mm of travel. Jog further left or make it smaller.",
                fmt(w),
                fmt(room_x.max(0.0).floor())
            ));
        }
        if h > room_y {
            return Err(format!(
                "Not enough room toward the back: the square is {} mm deep but there's only {} mm of travel. Jog further forward or make it smaller.",
                fmt(h),
                fmt(room_y.max(0.0).floor())
            ));
        }
        if mpos[2] + lift > range[2][1] - TRAVEL_MARGIN / 2.0 {
            return Err("The bit is too close to the top of Z travel to lift between marks. Lower Z a little.".into());
        }
        if mpos[2] - d < range[2][0] + TRAVEL_MARGIN / 2.0 {
            return Err("The bit is too close to the bottom of Z travel.".into());
        }
        let mut g = vec!["G21 G91".to_string()];
        if self.spindle {
            g.push(format!("M3 S{}", self.rpm.clamp(1000.0, 30000.0).round()));
            g.push("G4 P4".into());
        }
        let down = format!("G1 Z-{} F{}", fmt(d), fmt(feed));
        let down_from_lift = format!("G1 Z-{} F{}", fmt(d + lift), fmt(feed));
        let up = format!("G0 Z{}", fmt(d + lift));
        // First mark from where the bit sits now.
        g.push(down);
        g.push("G4 P0.5".into());
        g.push(up.clone());
        for step in [format!("G0 X{}", fmt(w)), format!("G0 Y{}", fmt(h)), format!("G0 X-{}", fmt(w))] {
            g.push(step);
            g.push(down_from_lift.clone());
            g.push("G4 P0.5".into());
            g.push(up.clone());
        }
        g.push(format!("G0 Y-{}", fmt(h)));
        // G4 P0 makes GRBL wait for the moves to finish before it answers, so the block only
        // counts as done once the machine has stopped.
        g.push("G4 P0".into());
        if self.spindle {
            g.push("M5".into());
        }
        g.push("G90".into());
        Ok(g)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SquareMeasure {
    /// Front-left mark to back-right mark, mm.
    pub diag_fl_br: f64,
    /// Front-right mark to back-left mark, mm.
    pub diag_fr_bl: f64,
    /// The rectangle as commanded, mm.
    pub width: f64,
    pub height: f64,
    /// Optional measured sides (front edge and left edge), mm. 0 = use the commanded size.
    pub width_measured: f64,
    pub height_measured: f64,
    /// Distance between the two Y rails (left and right ends of the gantry), mm.
    pub gantry_span: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SquareResult {
    /// How far the gantry is out of square, degrees. Positive: the right end is too far back.
    pub angle_deg: f64,
    /// Diagonal difference (front-left/back-right minus front-right/back-left), mm.
    pub diag_diff: f64,
    /// Sideways drift in X for every 1000 mm of Y travel, mm.
    pub drift_per_m: f64,
    /// How far to move the right end of the gantry, mm (always positive; see `direction`).
    pub adjust_mm: f64,
    /// "front" or "back": which way the right end of the gantry has to move. "" when square.
    pub direction: String,
    /// "good", "ok" or "adjust".
    pub verdict: String,
    pub message: String,
    pub warnings: Vec<String>,
}

/// Work out the gantry's squareness from the two diagonals.
///
/// With the X axis at angle `e` to the true perpendicular of the Y rails, a commanded
/// W x H rectangle comes out as a parallelogram whose diagonals satisfy
/// `d1² - d2² = 4 W H sin(e)` (d1 = front-left to back-right). Positive `e` means the right
/// end of the gantry sits further back than the left end.
pub fn solve_square(m: &SquareMeasure) -> Result<SquareResult, String> {
    let (d1, d2) = (m.diag_fl_br, m.diag_fr_bl);
    if !(d1 > 0.0 && d2 > 0.0) {
        return Err("Enter both diagonal measurements.".into());
    }
    let w = if m.width_measured > 0.0 { m.width_measured } else { m.width };
    let h = if m.height_measured > 0.0 { m.height_measured } else { m.height };
    if !(w > 0.0 && h > 0.0) {
        return Err("The square size is missing.".into());
    }
    let expect = (w * w + h * h).sqrt();
    let mut warnings = vec![];
    for (name, d) in [("front-left to back-right", d1), ("front-right to back-left", d2)] {
        if (d - expect).abs() > expect * 0.05 {
            return Err(format!(
                "The {name} diagonal ({} mm) is far from the {} mm expected for a {} x {} mm square. Check the measurement (and that it's in the units shown).",
                fmt(d),
                fmt(expect),
                fmt(w),
                fmt(h)
            ));
        }
    }
    if m.width_measured > 0.0 && (m.width_measured - m.width).abs() > m.width * 0.01 {
        warnings.push(format!(
            "The front edge measured {} mm but the machine moved {} mm. Run the steps-per-mm calibration for X.",
            fmt(m.width_measured),
            fmt(m.width)
        ));
    }
    if m.height_measured > 0.0 && (m.height_measured - m.height).abs() > m.height * 0.01 {
        warnings.push(format!(
            "The left edge measured {} mm but the machine moved {} mm. Run the steps-per-mm calibration for Y.",
            fmt(m.height_measured),
            fmt(m.height)
        ));
    }
    let s = ((d1 * d1 - d2 * d2) / (4.0 * w * h)).clamp(-1.0, 1.0);
    let e = s.asin();
    let span = m.gantry_span;
    if !(span > 0.0) {
        return Err("Enter the gantry span: how far apart the two side rails are.".into());
    }
    let adjust = (span * e.tan()).abs();
    let drift = 1000.0 * s;
    let verdict = if drift.abs() <= 0.25 {
        "good"
    } else if drift.abs() <= 0.5 {
        "ok"
    } else {
        "adjust"
    };
    let direction = if verdict == "good" { "" } else if e > 0.0 { "front" } else { "back" };
    let message = match verdict {
        "good" => format!(
            "Your gantry is square: the diagonals differ by {} mm, under {} mm of drift per meter. Nothing to adjust.",
            fmt((d1 - d2).abs()),
            fmt(drift.abs().max(0.001))
        ),
        _ => format!(
            "Move the right end of the gantry {} mm toward the {} (or the left end the same amount toward the {}). Then run this again to check.",
            fmt(adjust),
            direction,
            if direction == "front" { "back" } else { "front" }
        ),
    };
    Ok(SquareResult {
        angle_deg: e.to_degrees(),
        diag_diff: d1 - d2,
        drift_per_m: drift,
        adjust_mm: adjust,
        direction: direction.into(),
        verdict: verdict.into(),
        message,
        warnings,
    })
}

// ------------------------------------------------------------------------------------------
// Steps per mm

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StepsPlan {
    /// 0 = X, 1 = Y, 2 = Z.
    pub axis: usize,
    /// How far to move, mm (always positive; the direction is picked to fit the travel).
    pub distance: f64,
    pub feed: f64,
}

impl Default for StepsPlan {
    fn default() -> Self {
        StepsPlan { axis: 0, distance: 300.0, feed: 1000.0 }
    }
}

pub const AXES: [char; 3] = ['X', 'Y', 'Z'];

impl StepsPlan {
    /// The move, and the signed distance it covers. X and Y go + (right/back) when there is
    /// room, else -; Z goes down.
    pub fn gcode(&self, mpos: [f64; 3], range: [[f64; 2]; 3]) -> Result<(Vec<String>, f64), String> {
        let a = self.axis;
        if a > 2 {
            return Err("Axis must be X, Y or Z.".into());
        }
        let min_d = if a == 2 { 10.0 } else { 50.0 };
        if !(self.distance >= min_d) {
            return Err(format!("Move at least {min_d} mm. Longer moves give a more accurate result."));
        }
        let lo = range[a][0] + TRAVEL_MARGIN;
        let hi = range[a][1] - TRAVEL_MARGIN;
        let up_room = hi - mpos[a];
        let down_room = mpos[a] - lo;
        let signed = if a == 2 {
            if self.distance > down_room {
                return Err(format!(
                    "Not enough Z travel below the bit: {} mm wanted, {} mm available. Raise Z or move less.",
                    fmt(self.distance),
                    fmt(down_room.max(0.0).floor())
                ));
            }
            -self.distance
        } else if self.distance <= up_room {
            self.distance
        } else if self.distance <= down_room {
            -self.distance
        } else {
            return Err(format!(
                "Not enough {} travel for a {} mm move from here ({} mm one way, {} mm the other). Jog nearer one end or move less.",
                AXES[a],
                fmt(self.distance),
                fmt(up_room.max(0.0).floor()),
                fmt(down_room.max(0.0).floor())
            ));
        };
        let max_feed = if a == 2 { 1000.0 } else { 3000.0 };
        let feed = self.feed.clamp(50.0, max_feed);
        Ok((vec!["G21 G91".into(), format!("G1 {}{} F{}", AXES[a], fmt(signed), fmt(feed)), "G4 P0".into(), "G90".into()], signed))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StepsResult {
    pub axis: usize,
    /// "$100", "$101" or "$102".
    pub key: String,
    pub old: f64,
    pub new: f64,
    /// Percent change from old to new.
    pub change_pct: f64,
    pub message: String,
    pub warnings: Vec<String>,
}

/// Biggest change the wizard will write. Anything bigger is almost always a measuring mistake
/// or a mechanical problem (slipping pulley, loose belt), not a setting.
pub const MAX_CHANGE_PCT: f64 = 10.0;

/// New steps/mm from the old value, the commanded and the measured distance.
pub fn solve_steps(axis: usize, old: f64, commanded: f64, measured: f64) -> Result<StepsResult, String> {
    if axis > 2 {
        return Err("Axis must be X, Y or Z.".into());
    }
    if !(old > 0.0) {
        return Err(format!("Couldn't read the current ${} from the controller. Refresh the settings and try again.", 100 + axis));
    }
    let commanded = commanded.abs();
    let measured = measured.abs();
    if !(commanded > 0.0 && measured > 0.0) {
        return Err("Enter how far the machine actually moved.".into());
    }
    let new = old * commanded / measured;
    let change = (new / old - 1.0) * 100.0;
    if change.abs() > MAX_CHANGE_PCT {
        return Err(format!(
            "That would change ${} by {:.1}%, which is too much to be a calibration error. Check the measurement (and the units). If it really moved {} mm, look for a slipping pulley or loose belt first.",
            100 + axis,
            change,
            fmt(measured)
        ));
    }
    let mut warnings = vec![];
    if change.abs() > 2.0 {
        warnings.push(format!(
            "That's a {:.1}% change, more than usual. Measure again before saving to be sure.",
            change.abs()
        ));
    }
    let new = (new * 1000.0).round() / 1000.0;
    let message = if (measured - commanded).abs() < 0.05 {
        format!("{} moved {} mm for {} mm asked. That's already accurate; no change needed.", AXES[axis], fmt(measured), fmt(commanded))
    } else {
        format!(
            "{} moved {} mm for {} mm asked. ${} goes from {} to {} steps/mm.",
            AXES[axis],
            fmt(measured),
            fmt(commanded),
            100 + axis,
            fmt(old),
            fmt(new)
        )
    };
    Ok(StepsResult { axis, key: format!("${}", 100 + axis), old, new, change_pct: change, message, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRAVEL: [[f64; 2]; 3] = [[-1250.0, 0.0], [-1250.0, 0.0], [-150.0, 0.0]];

    /// Simulate a gantry rotated by `e` (right end back for e > 0) and the marks it would make.
    fn diagonals(w: f64, h: f64, e: f64) -> (f64, f64) {
        let fl = (0.0, 0.0);
        let fr = (w * e.cos(), w * e.sin());
        let br = (fr.0, fr.1 + h);
        let bl = (0.0, h);
        let d = |a: (f64, f64), b: (f64, f64)| ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
        (d(fl, br), d(fr, bl))
    }

    #[test]
    fn square_is_good() {
        let (d1, d2) = diagonals(400.0, 400.0, 0.0);
        let r = solve_square(&SquareMeasure { diag_fl_br: d1, diag_fr_bl: d2, width: 400.0, height: 400.0, gantry_span: 1300.0, ..Default::default() }).unwrap();
        assert_eq!(r.verdict, "good");
        assert!(r.angle_deg.abs() < 1e-9);
        assert_eq!(r.direction, "");
    }

    #[test]
    fn right_end_back_is_detected_with_the_right_amount() {
        // Right end of a 1300 mm gantry sits 1.3 mm back -> e = atan(1.3/1300).
        let e = (1.3f64 / 1300.0).atan();
        let (d1, d2) = diagonals(400.0, 400.0, e);
        assert!(d1 > d2);
        let r = solve_square(&SquareMeasure { diag_fl_br: d1, diag_fr_bl: d2, width: 400.0, height: 400.0, gantry_span: 1300.0, ..Default::default() }).unwrap();
        assert_eq!(r.direction, "front");
        assert_eq!(r.verdict, "adjust");
        assert!((r.adjust_mm - 1.3).abs() < 1e-6, "{}", r.adjust_mm);
        assert!(r.message.contains("1.3 mm toward the front"), "{}", r.message);
    }

    #[test]
    fn right_end_forward_says_back() {
        let e = -(0.8f64 / 1300.0).atan();
        let (d1, d2) = diagonals(500.0, 300.0, e);
        let r = solve_square(&SquareMeasure { diag_fl_br: d1, diag_fr_bl: d2, width: 500.0, height: 300.0, gantry_span: 1300.0, ..Default::default() }).unwrap();
        assert_eq!(r.direction, "back");
        assert!((r.adjust_mm - 0.8).abs() < 1e-6);
    }

    #[test]
    fn the_span_has_to_be_known() {
        let m = SquareMeasure { diag_fl_br: 566.0, diag_fr_bl: 565.0, width: 400.0, height: 400.0, ..Default::default() };
        assert!(solve_square(&m).unwrap_err().contains("gantry span"));
    }

    #[test]
    fn diagonal_typo_is_refused() {
        let err = solve_square(&SquareMeasure { diag_fl_br: 565.7, diag_fr_bl: 656.7, width: 400.0, height: 400.0, ..Default::default() }).unwrap_err();
        assert!(err.contains("far from"), "{err}");
    }

    #[test]
    fn square_plan_marks_four_corners_and_returns() {
        let p = SquarePlan::default();
        let g = p.gcode([-1000.0, -1000.0, -60.0], TRAVEL).unwrap();
        let text = g.join("\n");
        assert!(text.starts_with("G21 G91"));
        assert_eq!(g.iter().filter(|l| l.starts_with("G1 Z-")).count(), 4);
        // Net XY movement is zero; Z ends `lift` above the start.
        let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
        for l in &g {
            for w in l.split_whitespace() {
                let v = |s: &str| s[1..].parse::<f64>().unwrap();
                if l.starts_with("G0") || l.starts_with("G1") {
                    match &w[..1] {
                        "X" => x += v(w),
                        "Y" => y += v(w),
                        "Z" => z += v(w),
                        _ => {}
                    }
                }
            }
        }
        assert!(x.abs() < 1e-9 && y.abs() < 1e-9 && (z - p.lift).abs() < 1e-9, "{x} {y} {z}");
        assert!(!text.contains("M3"));
        assert!(g.iter().all(|l| l.len() < 70));
    }

    #[test]
    fn square_plan_refuses_when_it_wont_fit() {
        let err = SquarePlan::default().gcode([-300.0, -1000.0, -60.0], TRAVEL).unwrap_err();
        assert!(err.contains("right"), "{err}");
        let err = SquarePlan::default().gcode([-1000.0, -100.0, -60.0], TRAVEL).unwrap_err();
        assert!(err.contains("back"), "{err}");
        let err = SquarePlan::default().gcode([-1000.0, -1000.0, -2.0], TRAVEL).unwrap_err();
        assert!(err.contains("top"), "{err}");
    }

    #[test]
    fn steps_plan_picks_a_direction_that_fits() {
        let p = StepsPlan { axis: 0, distance: 300.0, feed: 1000.0 };
        let (g, d) = p.gcode([-1000.0, -500.0, -10.0], TRAVEL).unwrap();
        assert_eq!(d, 300.0);
        assert_eq!(g[1], "G1 X300 F1000");
        let (_, d) = p.gcode([-100.0, -500.0, -10.0], TRAVEL).unwrap();
        assert_eq!(d, -300.0);
        let pz = StepsPlan { axis: 2, distance: 50.0, feed: 300.0 };
        let (g, d) = pz.gcode([-1.0, -1.0, -5.0], TRAVEL).unwrap();
        assert_eq!(d, -50.0);
        assert_eq!(g[1], "G1 Z-50 F300");
        assert!(pz.gcode([-1.0, -1.0, -120.0], TRAVEL).is_err());
        // Axes that count up from the front left corner.
        let up = [[0.0, 400.0], [0.0, 300.0], [-80.0, 0.0]];
        assert_eq!(p.gcode([20.0, 20.0, -10.0], up).unwrap().1, 300.0);
        assert_eq!(p.gcode([350.0, 20.0, -10.0], up).unwrap().1, -300.0);
        assert!(p.gcode([200.0, 20.0, -10.0], up).is_err());
        assert!(SquarePlan { width: 200.0, height: 200.0, ..SquarePlan::default() }.gcode([20.0, 20.0, -20.0], up).is_ok());
        // Nobody knows where the ends are: it goes the way it always would.
        let open = [[f64::NEG_INFINITY, f64::INFINITY]; 3];
        assert_eq!(p.gcode([0.0; 3], open).unwrap().1, 300.0);
        assert_eq!(pz.gcode([0.0; 3], open).unwrap().1, -50.0);
        assert!(SquarePlan::default().gcode([0.0; 3], open).is_ok());
        assert!(StepsPlan { axis: 1, distance: 1300.0, feed: 1000.0 }.gcode([-600.0, -600.0, -5.0], TRAVEL).is_err());
    }

    #[test]
    fn steps_maths() {
        // Asked 300, went 298.5 -> steps go up.
        let r = solve_steps(0, 40.0, 300.0, 298.5).unwrap();
        assert_eq!(r.key, "$100");
        assert!((r.new - 40.201).abs() < 1e-9, "{}", r.new);
        assert!(r.warnings.is_empty());
        // Went too far -> steps go down.
        let r = solve_steps(1, 40.0, -300.0, 301.5).unwrap();
        assert!(r.new < 40.0);
        // Big change: warning; huge change: refused.
        assert!(!solve_steps(2, 200.0, 50.0, 48.5).unwrap().warnings.is_empty());
        assert!(solve_steps(0, 40.0, 300.0, 250.0).is_err());
        assert!(solve_steps(0, 0.0, 300.0, 300.0).is_err());
    }
}
