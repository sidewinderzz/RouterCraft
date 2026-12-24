//! Probing G-code generators: Z with a touch plate, XYZ on a corner touch plate, and the
//! BitSetter tool length sequences.
//!
//! # Design
//!
//! Every generator returns plain GRBL G-code (`Vec<String>`), sent as one block through
//! the normal safe streamer (`send_lines`). No macro language and no host-side maths in the
//! middle of a sequence:
//!
//! - **Touch plates**: right after the slow touch, `G10 L20 P0 <axis><value>` tells GRBL
//!   "the current position is `<value>` in the active work coordinate system". GRBL does
//!   the subtraction itself, using the exact position where the probe stopped.
//! - **BitSetter**: the only number that needs remembering is the machine Z where the
//!   *reference* tool touched the BitSetter ([`BitSetterState::reference_mz`]). For a new
//!   tool the generator needs the current work offset Z (`wco_z`, from GRBL status), which
//!   does not change during the sequence, so the `G10 L20` value is computed *before* the
//!   sequence starts:
//!
//!   ```text
//!   new_wco_z = wco_z + (new_touch_mz - reference_mz)          (shift zero by the length difference)
//!   G10 L20 P0 Z v  at new_touch_mz  =>  new_wco_z = new_touch_mz - v
//!   => v = reference_mz - wco_z                                 (known before probing)
//!   ```
//!
//!   After each BitSetter sequence the core stores the Z of the last `[PRB:x,y,z:1]`
//!   report (machine coordinates) with [`BitSetterState::record`], so the next tool change
//!   compares against the tool that is in the spindle now (and whose zero is current).
//!
//! A multi-step plan (`Send` / `ComputeFromPrb` steps) was considered and not needed: the
//! sequences above are complete G-code blocks, so a failed touch simply ends in a GRBL
//! alarm (`ALARM:4`/`ALARM:5`) that stops the block, with nothing half-computed on the host.
//!
//! All distances are millimetres and feeds mm/min. Every sequence starts with `M5` (spindle
//! off) and `G21`, and ends in `G90`; to give the user back their own units/distance mode,
//! append [`restore_from_gc`] of the `$G` report taken before running.

use crate::gcode::fmt_num;
use serde::{Deserialize, Serialize};

fn n(v: f64) -> String {
    fmt_num(v, 3)
}

/// Z probe with a touch plate lying on the stock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ZProbe {
    /// Plate thickness (mm). BitZero V2: 15.5.
    pub plate_mm: f64,
    /// How far down to look for the plate.
    pub travel: f64,
    /// Fast (first) probe feed, mm/min.
    pub fast: f64,
    /// Slow (second, measuring) probe feed, mm/min.
    pub slow: f64,
    /// Back-off between the fast and the slow touch.
    pub backoff: f64,
    /// Lift above the plate at the end.
    pub retract: f64,
}

impl Default for ZProbe {
    /// A BitZero V2 lying flat on the stock.
    fn default() -> Self {
        ZProbe { plate_mm: 15.5, travel: 20.0, fast: Z_FAST, slow: 50.0, backoff: 2.0, retract: 10.0 }
    }
}

/// First touch down onto a BitZero or touch plate (mm/min). Gentle, so the bit doesn't knock
/// the aluminum (400 was too hard); the reading comes from the slow second touch.
pub const Z_FAST: f64 = 150.0;
/// Depth of the BitZero V2 bore below its square top (3/8 in, measured).
pub const BORE_DEPTH: f64 = 9.525;

fn check_pos(name: &str, v: f64) -> Result<(), String> {
    if v.is_finite() && v > 0.0 {
        Ok(())
    } else {
        Err(format!("{name} must be a positive number (got {v})"))
    }
}

/// Probe Z on a plate and set Z zero to the top of the stock. Start with the bit within
/// `travel` above the plate, router off.
pub fn z_probe(p: &ZProbe) -> Result<Vec<String>, String> {
    check_pos("Probe distance", p.travel)?;
    check_pos("Fast probe feed", p.fast)?;
    check_pos("Slow probe feed", p.slow)?;
    check_pos("Back-off", p.backoff)?;
    if !(p.plate_mm.is_finite() && p.plate_mm >= 0.0) {
        return Err("Plate thickness must be 0 or more".into());
    }
    let mut g = vec!["M5".to_string(), "G21 G91".to_string()];
    g.extend(touch('Z', -1.0, p.travel, p.backoff, p.fast, p.slow));
    g.push(format!("G10 L20 P0 Z{}", n(p.plate_mm)));
    g.push(format!("G0 Z{}", n(p.retract.max(0.0))));
    g.push("G90".into());
    Ok(g)
}

/// Fast touch, back off, slow touch, settle. Relative (G91) moves along one axis.
/// `dir` is -1 or +1.
fn touch(axis: char, dir: f64, travel: f64, backoff: f64, fast: f64, slow: f64) -> Vec<String> {
    vec![
        format!("G38.2 {axis}{} F{}", n(dir * travel), n(fast)),
        format!("G0 {axis}{}", n(-dir * backoff)),
        format!("G38.2 {axis}{} F{}", n(dir * (backoff + 3.0)), n(slow)),
        "G4 P0.1".into(),
    ]
}

/// XYZ probe with a Carbide-style corner touch plate on the front-left corner of the stock:
/// a flat plate on top of the stock whose lip hooks over the corner, so its left and front
/// faces stand off the stock edges by `offset_x` / `offset_y`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CornerProbe {
    /// Plate thickness: plate top above the stock top (mm).
    pub plate_mm: f64,
    /// Bit diameter (mm). Measure it; the X/Y zero is off by half any error.
    pub bit_dia: f64,
    /// Distance from the plate's left probing face to the stock's left edge (lip thickness).
    pub offset_x: f64,
    /// Distance from the plate's front probing face to the stock's front edge.
    pub offset_y: f64,
    /// Where the bit starts: about this far in from the plate's left and front faces.
    pub start_inset: f64,
    /// How far down to look for the plate top.
    pub z_travel: f64,
    /// Height above the plate for moves around it.
    pub clearance: f64,
    /// How far below the plate top the bit goes to touch its sides.
    pub side_depth: f64,
    pub fast: f64,
    pub slow: f64,
    pub backoff: f64,
    /// Lift at the end, above the plate top.
    pub retract: f64,
}

impl Default for CornerProbe {
    fn default() -> Self {
        CornerProbe {
            plate_mm: 12.7,
            bit_dia: 6.35,
            offset_x: 3.0,
            offset_y: 3.0,
            start_inset: 15.0,
            z_travel: 25.0,
            clearance: 5.0,
            side_depth: 5.0,
            fast: 100.0,
            slow: 50.0,
            backoff: 2.0,
            retract: 10.0,
        }
    }
}

/// Probe Z on the plate top, then the plate's left face (X) and front face (Y), and set
/// X0 Y0 Z0 on the stock's front-left top corner. Start with the bit over the plate, about
/// `start_inset` in from its left and front faces, within `z_travel` above it, router off.
///
/// Moves down beside the plate use `G38.3` (stop on contact, no alarm), so a bit that was
/// started too far in lands on the plate instead of crashing into it; the next `G38.2`
/// then fails safely with `ALARM:4` (probe already triggered).
pub fn xyz_corner(p: &CornerProbe) -> Result<Vec<String>, String> {
    for (name, v) in [
        ("Bit diameter", p.bit_dia),
        ("Start inset", p.start_inset),
        ("Probe distance", p.z_travel),
        ("Clearance", p.clearance),
        ("Side depth", p.side_depth),
        ("Fast probe feed", p.fast),
        ("Slow probe feed", p.slow),
        ("Back-off", p.backoff),
    ] {
        check_pos(name, v)?;
    }
    if !(p.plate_mm.is_finite() && p.plate_mm > 0.0) {
        return Err("Plate thickness must be a positive number".into());
    }
    if p.side_depth >= p.plate_mm {
        return Err(format!(
            "Side depth ({} mm) must be less than the plate thickness ({} mm) so the bit touches the plate's side, not the stock",
            n(p.side_depth),
            n(p.plate_mm)
        ));
    }
    if !(p.offset_x.is_finite() && p.offset_y.is_finite()) {
        return Err("Plate offsets must be numbers".into());
    }
    let r = p.bit_dia / 2.0;
    let out = p.start_inset + r + p.clearance; // move out past the face, with room to spare
    let down = p.clearance + p.side_depth;
    let mut g = vec!["M5".to_string(), "G21 G91".to_string(), "(Z: plate top)".to_string()];
    g.extend(touch('Z', -1.0, p.z_travel, p.backoff, p.fast, p.slow));
    g.push(format!("G10 L20 P0 Z{}", n(p.plate_mm)));
    g.push(format!("G0 Z{}", n(p.clearance)));

    g.push("(X: left face of the plate)".into());
    g.push(format!("G0 X{}", n(-out)));
    g.push(format!("G38.3 Z{} F{}", n(-down), n(p.fast)));
    g.extend(touch('X', 1.0, out, p.backoff, p.fast, p.slow));
    g.push(format!("G10 L20 P0 X{}", n(-(p.offset_x + r))));
    g.push(format!("G0 X{}", n(-p.backoff)));
    g.push(format!("G0 Z{}", n(down)));

    g.push("(Y: front face of the plate)".into());
    // Back over the plate (to about where the bit started in X), then out past the front face.
    g.push(format!("G0 X{}", n(p.backoff + r + p.start_inset)));
    g.push(format!("G0 Y{}", n(-out)));
    g.push(format!("G38.3 Z{} F{}", n(-down), n(p.fast)));
    g.extend(touch('Y', 1.0, out, p.backoff, p.fast, p.slow));
    g.push(format!("G10 L20 P0 Y{}", n(-(p.offset_y + r))));
    g.push(format!("G0 Y{}", n(-p.backoff)));
    g.push(format!("G0 Z{}", n(down + p.retract.max(0.0))));
    g.push("G90".into());
    Ok(g)
}

/// Which corner of the stock a probe block sits on (seen from above, front = toward you).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    #[default]
    FrontLeft,
    FrontRight,
    BackLeft,
    BackRight,
}

impl Corner {
    pub fn parse(s: &str) -> Option<Corner> {
        Some(match s {
            "front-left" => Corner::FrontLeft,
            "front-right" => Corner::FrontRight,
            "back-left" => Corner::BackLeft,
            "back-right" => Corner::BackRight,
            _ => return None,
        })
    }
    /// Unit direction from the corner into the stock (+X is right, +Y is back).
    pub fn inward(self) -> (f64, f64) {
        match self {
            Corner::FrontLeft => (1.0, 1.0),
            Corner::FrontRight => (-1.0, 1.0),
            Corner::BackLeft => (1.0, -1.0),
            Corner::BackRight => (-1.0, -1.0),
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Corner::FrontLeft => "front-left",
            Corner::FrontRight => "front-right",
            Corner::BackLeft => "back-left",
            Corner::BackRight => "back-right",
        }
    }
}

/// BitZero V2 on a stock corner, bore method: the bore's centre sits on the stock corner. Find
/// the centre by touching both walls in X, then both in Y, then X again on the true centre
/// line; set X0 Y0 there; lift out, move over the square top (which lies toward the inside of
/// the stock) and probe Z.
///
/// The bore part needs the touch positions, so the host runs it step by step
/// ([`bore_step`]); each step is a short block of plain G-code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BoreProbe {
    pub corner: Corner,
    /// How far to look for each wall (mm).
    pub search: f64,
    /// Plate top above the stock top when the BitZero hooks over the corner (mm).
    pub plate_mm: f64,
    /// How far to move from the bore centre over the square top for the Z touch (mm).
    pub over: f64,
    /// Lift out of the bore before moving over the top (mm, from where the bore was probed).
    pub lift: f64,
    pub fast: f64,
    pub slow: f64,
    /// Feed of the first touch down onto the square top (mm/min).
    pub z_fast: f64,
    /// Lift after the final Z touch (mm).
    pub retract: f64,
    /// Work X/Y the probed corner gets. 0, 0 makes the corner X0 Y0; another value keeps the
    /// job's own zero elsewhere on the stock (measure from the back-left corner of a job whose
    /// zero is the front-left one: `zero_y` = stock depth).
    pub zero_x: f64,
    pub zero_y: f64,
}

impl Default for BoreProbe {
    fn default() -> Self {
        // 15 mm search, 13 mm plate on a corner, 15 mm over, F100: tried on a real machine.
        BoreProbe { corner: Corner::FrontLeft, search: 15.0, plate_mm: 13.0, over: 15.0, lift: BORE_DEPTH + 2.5, fast: 100.0, slow: 50.0, z_fast: Z_FAST, retract: 10.0, zero_x: 0.0, zero_y: 0.0 }
    }
}

/// One step of the bore probe. `Touch` steps end in a G38.2 whose `[PRB:]` the host reads.
#[derive(Debug, Clone, PartialEq)]
pub enum BoreStep {
    /// Lines to send; the last one is a probe move on `axis` (0 = X, 1 = Y).
    Touch { axis: usize, lines: Vec<String> },
    /// Lines to send, nothing to read back.
    Move(Vec<String>),
}

impl BoreProbe {
    pub fn validate(&self) -> Result<(), String> {
        for (name, v) in [("Search distance", self.search), ("Plate thickness", self.plate_mm), ("Move over", self.over), ("Lift", self.lift), ("Fast feed", self.fast), ("Slow feed", self.slow), ("First Z touch feed", self.z_fast)] {
            check_pos(name, v)?;
        }
        // The bit can sit no lower than the bottom of the bore, so this much always clears the top.
        if self.lift < BORE_DEPTH + 1.0 {
            return Err(format!("Lift ({} mm) must be at least {} mm: the bore is {} mm deep and the bit has to clear the top.", n(self.lift), n(BORE_DEPTH + 1.0), n(BORE_DEPTH)));
        }
        Ok(())
    }

    /// Touch the low wall (`-search`), then the high wall. Wall positions come back as PRB.
    pub fn walls(&self, axis: usize) -> (BoreStep, BoreStep) {
        let a = if axis == 0 { 'X' } else { 'Y' };
        let low = BoreStep::Touch { axis, lines: vec!["M5".into(), "G21 G91".into(), format!("G38.2 {a}{} F{}", n(-self.search), n(self.fast))] };
        let high = BoreStep::Touch { axis, lines: vec!["G21 G91".into(), format!("G0 {a}1"), format!("G38.2 {a}{} F{}", n(2.0 * self.search), n(self.fast))] };
        (low, high)
    }

    /// Go to the middle of two wall touches (machine coordinates). `wco`: the axis' work offset
    /// on a machine that can't home, which takes no moves to a machine position.
    pub fn centre(&self, axis: usize, low_m: f64, high_m: f64, wco: Option<f64>) -> Result<BoreStep, String> {
        let width = high_m - low_m;
        if !(width > 0.5 && width < 2.0 * self.search + 1.0) {
            return Err(format!("The two {} touches are {:.2} mm apart, which doesn't look like the bore. Check the bit is inside the bore.", if axis == 0 { "X" } else { "Y" }, width));
        }
        let a = if axis == 0 { 'X' } else { 'Y' };
        let mid = (low_m + high_m) / 2.0;
        let go = match wco {
            None => format!("G53 G0 {a}{}", fmt_num(mid, 4)),
            Some(o) => format!("G0 {a}{}", fmt_num(mid - o, 4)),
        };
        Ok(BoreStep::Move(vec!["G21 G90".into(), go]))
    }

    /// At the bore centre: set X0 Y0, lift out, move over the square top, probe Z, set Z.
    pub fn finish(&self) -> Vec<String> {
        let (dx, dy) = self.corner.inward();
        let mut g = vec![
            "G21 G90".to_string(),
            format!("G10 L20 P0 X{} Y{}", n(self.zero_x), n(self.zero_y)),
            "G91".to_string(),
            format!("G0 Z{}", n(self.lift)),
            format!("G0 X{} Y{}", n(dx * self.over), n(dy * self.over)),
        ];
        g.extend(touch('Z', -1.0, self.lift + 5.0, 2.0, self.z_fast, self.slow));
        g.push(format!("G10 L20 P0 Z{}", n(self.plate_mm)));
        g.push(format!("G0 Z{}", n(self.retract.max(0.0))));
        g.push("G90".into());
        g
    }

    /// XY only (Square to stock): after the walls, lift straight out of the bore. No zero
    /// changes; the bore centre (the stock corner) is read from where the bit stands.
    pub fn lift_out(&self) -> Vec<String> {
        vec!["G21 G91".into(), format!("G0 Z{}", n(self.lift)), "G90".into()]
    }

    /// The XY-only routine, as commented G-code for the confirm dialog.
    pub fn preview_xy(&self) -> String {
        let mut s = vec![
            format!("(BitZero bore probe, X and Y only, {} corner. No zero changes.)", self.corner.label()),
            format!("(1. X: touch the left wall, up to {} mm, then the right wall, go to the middle)", n(self.search)),
            "(2. Y: touch the front wall, then the back wall, go to the middle)".to_string(),
            "(3. X again on the true center line)".to_string(),
            "(4. Remember the bore center = this stock corner, then lift out of the bore)".to_string(),
        ];
        s.extend(self.lift_out());
        s.join("\n")
    }

    /// What the routine does, as commented G-code for the confirm dialog.
    pub fn preview(&self) -> String {
        let (dx, dy) = self.corner.inward();
        let mut s = vec![
            format!("(BitZero bore probe, {} corner)", self.corner.label()),
            format!("(1. X: touch the left wall, up to {} mm, then the right wall, go to the middle)", n(self.search)),
            "(2. Y: touch the front wall, then the back wall, go to the middle)".to_string(),
            "(3. X again on the true center line)".to_string(),
        ];
        s.extend(self.finish());
        s.push(format!("(Z touch is {} mm {} and {} mm {} of the bore center, on the square top)", n(self.over), if dx > 0.0 { "right" } else { "left" }, n(self.over), if dy > 0.0 { "back" } else { "front" }));
        s.join("\n")
    }
}

/// Where the BitSetter is and how to probe it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BitSetterConfig {
    /// BitSetter position (X, Y), machine coordinates. `None` until it has been set up.
    pub at: Option<[f64; 2]>,
    /// Safe Z for travel, machine coordinates.
    pub safe_z_machine: f64,
    /// How far below the safe height to look for the BitSetter button.
    pub travel: f64,
    pub fast: f64,
    pub slow: f64,
    pub backoff: f64,
    /// Machine Z to go down to quickly before probing (above where the last bit touched), or
    /// `None` to probe at the `fast` feed all the way from safe Z.
    pub approach_mz: Option<f64>,
    /// Feed of that quick trip down.
    pub approach_feed: f64,
    /// Lowest and highest machine X the spindle may wait at, when known.
    pub x_range: Option<[f64; 2]>,
}

impl Default for BitSetterConfig {
    fn default() -> Self {
        BitSetterConfig { at: None, safe_z_machine: -3.0, travel: 150.0, fast: 800.0, slow: 50.0, backoff: 2.0, approach_mz: None, approach_feed: 1000.0, x_range: None }
    }
}

/// The fastest feed (mm/min) at which a bit that meets the button stops within its spring
/// travel, given the Z acceleration (`$122`, mm/s²).
pub fn button_feed(accel: f64) -> f64 {
    const GIVE_MM: f64 = 1.5;
    60.0 * (2.0 * accel.max(0.0) * GIVE_MM).sqrt()
}

/// Said when the BitSetter is asked for before anyone told RouterCraft where it is.
pub const BITSETTER_UNSET: &str = "RouterCraft doesn't know where the BitSetter is yet. Home the machine, jog the bit to right above its button and press Set BitSetter position in Settings.";

/// What the BitSetter remembers between tool changes. The core persists this (e.g. in its
/// state file) and clears it when the machine is re-homed only if homing is not repeatable.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BitSetterState {
    /// Machine Z where the tool now in the spindle touched the BitSetter (mm), if measured.
    pub reference_mz: Option<f64>,
    /// Tool number of that tool, if known.
    #[serde(default)]
    pub tool: Option<u32>,
    /// Work offset Z (machine Z of Z zero) right after that measurement. If it is different
    /// later, Z zero was set again since the bit was measured.
    #[serde(default)]
    pub wco_z: Option<f64>,
}

/// What a "measure bit" should do, given the last measurement and the current work offset Z.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitPlan {
    /// Nothing measured yet: remember this bit; Z zero is not changed.
    Reference,
    /// Z zero untouched since the last measurement: move it by the length difference.
    Shift,
    /// Z zero was set again since the last measurement. Only the user knows whether that was
    /// done with the bit now in the spindle (then: reference) or before a bit change (shift).
    Ask,
}

impl BitSetterState {
    pub fn plan(&self, wco_z: f64) -> BitPlan {
        match (self.reference_mz, self.wco_z) {
            (None, _) => BitPlan::Reference,
            (Some(_), Some(w)) if (w - wco_z).abs() <= 0.002 => BitPlan::Shift,
            _ => BitPlan::Ask,
        }
    }

    /// Store the touch from the last `[PRB:x,y,z:1]` report (machine Z) after a BitSetter
    /// sequence (first or new tool) has finished.
    pub fn record(&mut self, prb_z_machine: f64, tool: Option<u32>) {
        self.reference_mz = Some(prb_z_machine);
        self.tool = tool;
    }

    /// Forget the reference (e.g. after a firmware reset that lost position).
    pub fn clear(&mut self) {
        self.reference_mz = None;
        self.wco_z = None;
        self.tool = None;
    }
}

fn bitsetter_measure(c: &BitSetterConfig) -> Result<Vec<String>, String> {
    let [x, y] = c.at.ok_or(BITSETTER_UNSET)?;
    check_pos("Probe distance", c.travel)?;
    check_pos("Fast probe feed", c.fast)?;
    check_pos("Slow probe feed", c.slow)?;
    check_pos("Back-off", c.backoff)?;
    check_pos("Approach feed", c.approach_feed)?;
    if !(x.is_finite() && y.is_finite() && c.safe_z_machine.is_finite()) || c.safe_z_machine > 0.0 {
        return Err("BitSetter position and safe Z must be machine coordinates (safe Z at or below 0)".into());
    }
    let mut g = vec![
        "M5".to_string(),
        "G21 G90".to_string(),
        format!("G53 G0 Z{}", n(c.safe_z_machine)),
        format!("G53 G0 X{} Y{}", n(x), n(y)),
        "G91".to_string(),
    ];
    let mut above = c.travel;
    // Quickly most of the way, to a set height above where the last bit tripped the button.
    // This is a probe move too: a bit that sticks out much further than the last one stops on
    // the button instead of driving into it. Then a short lift, so the button is free again.
    if let Some(z) = c.approach_mz.filter(|z| z.is_finite() && *z < c.safe_z_machine - BITSETTER_LIFT - 1.0) {
        let down = c.safe_z_machine - z;
        g.push(format!("G38.3 Z{} F{}", n(-down), n(c.approach_feed)));
        g.push(format!("G0 Z{}", n(BITSETTER_LIFT)));
        above -= down - BITSETTER_LIFT;
    }
    if above <= 0.0 {
        return Err("The last bit was measured lower than Z can go now. Measure again after homing.".into());
    }
    g.extend(touch('Z', -1.0, above, c.backoff, c.fast, c.slow));
    Ok(g)
}

fn bitsetter_leave(c: &BitSetterConfig, g: &mut Vec<String>, return_to: Option<[f64; 2]>) {
    g.push("G90".into());
    g.push(format!("G53 G0 Z{}", n(c.safe_z_machine)));
    if let Some([x, y]) = return_to {
        g.push(format!("G53 G0 X{} Y{}", n(x), n(y)));
    } else {
        // Staying put: still step off the BitSetter, to whichever side there is room, so a
        // later "Go to Z0" or a plunge can't come down onto it.
        let x = c.at.map_or(0.0, |p| p[0]);
        let fits = |to: f64| c.x_range.is_none_or(|[lo, hi]| to >= lo + 1.0 && to <= hi);
        if let Some(to) = [x - BITSETTER_STEP_OFF, x + BITSETTER_STEP_OFF].into_iter().find(|to| fits(*to)) {
            g.push(format!("G53 G0 X{}", n(to)));
        }
    }
}

/// How far beside the BitSetter the spindle waits after a measurement that doesn't go back (mm).
pub const BITSETTER_STEP_OFF: f64 = 40.0;
/// Lift after the quick trip down to the BitSetter (mm): more than the button's spring travel.
const BITSETTER_LIFT: f64 = 5.0;

/// Measure the first (reference) tool on the BitSetter. Work zero is not changed. When it
/// finishes, call [`BitSetterState::record`] with the last PRB Z. `return_to` is the machine
/// XY to go back to afterwards (where the user was), at safe Z.
pub fn bitsetter_first(c: &BitSetterConfig, return_to: Option<[f64; 2]>) -> Result<Vec<String>, String> {
    let mut g = bitsetter_measure(c)?;
    bitsetter_leave(c, &mut g, return_to);
    Ok(g)
}

/// Measure a new tool and shift Z zero by its length difference from the reference tool, so
/// it cuts at the same depth. `wco_z` is the current work offset Z from GRBL status
/// (machine Z minus work Z). Afterwards call [`BitSetterState::record`] with the last PRB Z:
/// the new tool becomes the reference for the next change.
pub fn bitsetter_new(c: &BitSetterConfig, state: &BitSetterState, wco_z: f64, return_to: Option<[f64; 2]>) -> Result<Vec<String>, String> {
    let Some(ref_mz) = state.reference_mz else {
        return Err("No bit has been measured yet, so Z zero can't be carried over to this one. Zero Z with this bit, then measure it.".into());
    };
    if !wco_z.is_finite() {
        return Err("Work offset is unknown; connect and refresh status first".into());
    }
    let mut g = bitsetter_measure(c)?;
    // At the touch, set work Z so that the new zero sits (new - reference) above/below the old one.
    g.push(format!("G10 L20 P0 Z{}", fmt_num(ref_mz - wco_z, 4)));
    bitsetter_leave(c, &mut g, return_to);
    Ok(g)
}

/// Units and distance mode from a `$G` report, as one line to send after a probe sequence,
/// e.g. `"[GC:G0 G54 G17 G20 G91 G94 M5 M9 T0 F0 S0]"` -> `"G20 G91"`.
pub fn restore_from_gc(gc: &str) -> Option<String> {
    let units = gc.split(|c: char| !c.is_ascii_alphanumeric() && c != '.').find(|w| *w == "G20" || *w == "G21")?;
    let dist = gc.split(|c: char| !c.is_ascii_alphanumeric() && c != '.').find(|w| *w == "G90" || *w == "G91")?;
    Some(format!("{units} {dist}"))
}

/// Parse a GRBL probe report `[PRB:x,y,z:ok]` into machine position and success flag.
pub fn parse_prb(line: &str) -> Option<([f64; 3], bool)> {
    let body = line.trim().strip_prefix("[PRB:")?.strip_suffix(']')?;
    let (xyz, ok) = body.rsplit_once(':')?;
    let v: Vec<f64> = xyz.split(',').map(|s| s.trim().parse::<f64>()).collect::<Result<_, _>>().ok()?;
    if v.len() < 3 {
        return None;
    }
    Some(([v[0], v[1], v[2]], ok.trim() == "1"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tiny GRBL-ish executor for the subset these sequences use, with a probe target that
    /// is a box: G38.x stops when the bit (a point, or the edge of a cylinder for X/Y) meets
    /// the box. Tracks machine position and WCO, and applies G10 L20 like GRBL.
    struct Sim {
        m: [f64; 3],
        wco: [f64; 3],
        rel: bool,
        /// (min, max) machine-coordinate boxes that close the probe circuit.
        boxes: Vec<([f64; 3], [f64; 3])>,
        bit_r: f64,
        prb: Option<[f64; 3]>,
    }

    impl Sim {
        fn touching(&self, p: [f64; 3]) -> bool {
            self.boxes.iter().any(|(lo, hi)| {
                let dx = (lo[0] - p[0]).max(p[0] - hi[0]).max(0.0);
                let dy = (lo[1] - p[1]).max(p[1] - hi[1]).max(0.0);
                dx.hypot(dy) <= self.bit_r + 1e-9 && p[2] <= hi[2] + 1e-9 && p[2] >= lo[2] - 50.0
            })
        }
        fn run(&mut self, lines: &[String]) -> Result<(), String> {
            for l in lines {
                if l.starts_with('(') {
                    continue;
                }
                let w = crate::util::words(l);
                let g: Vec<f64> = w.iter().filter(|w| w.letter == 'G').map(|w| w.value).collect();
                let get = |c: char| w.iter().find(|w| w.letter == c).map(|w| w.value);
                if g.contains(&91.0) {
                    self.rel = true;
                }
                if g.contains(&90.0) {
                    self.rel = false;
                }
                let axes = [get('X'), get('Y'), get('Z')];
                if g.contains(&10.0) {
                    for k in 0..3 {
                        if let Some(v) = axes[k] {
                            self.wco[k] = self.m[k] - v;
                        }
                    }
                    continue;
                }
                let g53 = g.contains(&53.0);
                let mut t = self.m;
                for k in 0..3 {
                    if let Some(v) = axes[k] {
                        t[k] = if g53 { v } else if self.rel { self.m[k] + v } else { v + self.wco[k] };
                    }
                }
                let probe = g.iter().any(|v| (38.0..39.0).contains(v));
                if probe {
                    if self.touching(self.m) {
                        return Err("ALARM:4".into());
                    }
                    let steps = 20000;
                    let start = self.m;
                    let mut hit = false;
                    for s in 1..=steps {
                        let f = s as f64 / steps as f64;
                        let p = [0, 1, 2].map(|k| start[k] + (t[k] - start[k]) * f);
                        if self.touching(p) {
                            self.m = p;
                            hit = true;
                            break;
                        }
                    }
                    if hit {
                        self.prb = Some(self.m);
                    } else {
                        self.m = t;
                        if g.contains(&38.2) {
                            return Err("ALARM:5".into());
                        }
                    }
                } else if axes.iter().any(|a| a.is_some()) {
                    // Moves must not run into anything.
                    for s in 1..=200 {
                        let f = s as f64 / 200.0;
                        let p = [0, 1, 2].map(|k| self.m[k] + (t[k] - self.m[k]) * f);
                        assert!(!self.touching(p) || self.touching(self.m), "crash on {l}");
                    }
                    self.m = t;
                }
            }
            Ok(())
        }
        fn work(&self) -> [f64; 3] {
            [0, 1, 2].map(|k| self.m[k] - self.wco[k])
        }
    }

    #[test]
    fn z_probe_sets_zero_on_stock_top() {
        let g = z_probe(&ZProbe::default()).unwrap();
        assert_eq!(g[0], "M5");
        assert!(g.contains(&"G10 L20 P0 Z15.5".to_string()));
        // Plate top at machine Z -60 (stock top -75.5). Start 12 mm above it.
        let mut s = Sim { m: [-500.0, -500.0, -48.0], wco: [0.0; 3], rel: false, boxes: vec![([-600.0, -600.0, -75.5], [-400.0, -400.0, -60.0])], bit_r: 0.0, prb: None };
        s.run(&g).unwrap();
        assert!((s.wco[2] - -75.5).abs() < 0.01, "{:?}", s.wco);
        assert!((s.work()[2] - (15.5 + 10.0)).abs() < 0.01);
        assert!(!s.rel);
    }

    #[test]
    fn z_probe_no_plate_alarms() {
        let mut s = Sim { m: [0.0, 0.0, -10.0], wco: [0.0; 3], rel: false, boxes: vec![], bit_r: 0.0, prb: None };
        assert_eq!(s.run(&z_probe(&ZProbe::default()).unwrap()), Err("ALARM:5".into()));
    }

    fn corner_sim(start_inset: f64) -> (Sim, CornerProbe) {
        let p = CornerProbe { offset_x: 4.0, offset_y: 3.0, ..CornerProbe::default() };
        // Stock corner at machine (-800, -900), top at Z -70. Plate faces stand off the
        // edges by the offsets; plate top at -70 + 12.7. The plate extends 60 mm in.
        let fx = -800.0 - p.offset_x;
        let fy = -900.0 - p.offset_y;
        let plate = ([fx, fy, -70.0 - 5.0], [fx + 60.0, fy + 60.0, -70.0 + p.plate_mm]);
        let stock = ([-800.0, -900.0, -120.0], [-400.0, -500.0, -70.0]);
        let r = p.bit_dia / 2.0;
        let sim = Sim { m: [fx + start_inset, fy + start_inset, -50.0], wco: [0.0; 3], rel: false, boxes: vec![plate, stock], bit_r: r, prb: None };
        (sim, p)
    }

    #[test]
    fn corner_probe_finds_the_stock_corner() {
        let (mut s, p) = corner_sim(15.0);
        let g = xyz_corner(&p).unwrap();
        s.run(&g).unwrap();
        // Work zero should now be the stock corner, top.
        assert!((s.wco[0] - -800.0).abs() < 0.02, "{:?}", s.wco);
        assert!((s.wco[1] - -900.0).abs() < 0.02, "{:?}", s.wco);
        assert!((s.wco[2] - -70.0).abs() < 0.02, "{:?}", s.wco);
        // Ends above the plate.
        assert!(s.work()[2] > p.plate_mm);
    }

    #[test]
    fn corner_probe_started_too_far_in_fails_safely() {
        let (mut s, p) = corner_sim(45.0);
        let r = s.run(&xyz_corner(&p).unwrap());
        assert_eq!(r, Err("ALARM:4".into()));
    }

    #[test]
    fn corner_probe_validates() {
        let p = CornerProbe { side_depth: 20.0, ..CornerProbe::default() };
        assert!(xyz_corner(&p).unwrap_err().contains("Side depth"));
        let p = CornerProbe { bit_dia: 0.0, ..CornerProbe::default() };
        assert!(xyz_corner(&p).is_err());
    }

    #[test]
    fn bitsetter_first_then_new_tool_keeps_depth() {
        assert_eq!(bitsetter_first(&BitSetterConfig::default(), None).unwrap_err(), BITSETTER_UNSET);
        let c = BitSetterConfig { at: Some([-0.5, -1219.5]), ..BitSetterConfig::default() };
        let button_top = -110.0; // machine Z of the BitSetter button
        let button = ([-5.5, -1224.5, -130.0], [4.5, -1214.5, button_top]);
        // Tool 1: tip reaches 0 below the spindle reference. Machine Z is the spindle
        // reference; tool length L shifts the tip by -L. Model as boxes raised by L.
        let run = |len: f64, wco: [f64; 3], g: &[String]| {
            let shifted = ([button.0[0], button.0[1], button.0[2] + len], [button.1[0], button.1[1], button.1[2] + len]);
            let mut s = Sim { m: [-300.0, -400.0, -20.0], wco, rel: false, boxes: vec![shifted], bit_r: 0.0, prb: None };
            s.run(g).unwrap();
            s
        };
        let mut state = BitSetterState::default();
        assert!(bitsetter_new(&c, &state, 0.0, None).is_err());

        // First tool (length 30). User had zeroed Z on the stock: wco z = -60.
        let first = bitsetter_first(&c, Some([-300.0, -400.0])).unwrap();
        assert_eq!(&first[2..4], ["G53 G0 Z-3", "G53 G0 X-0.5 Y-1219.5"]);
        let s1 = run(30.0, [-100.0, -100.0, -60.0], &first);
        assert_eq!(s1.wco[2], -60.0, "first tool does not change zero");
        assert_eq!([s1.m[0], s1.m[1]], [-300.0, -400.0], "returns to where it was");
        state.record(s1.prb.unwrap()[2], Some(1));

        // Second tool is 12.5 mm longer: its tip touches 12.5 mm higher, and zero must move up
        // by the same amount so it cuts at the same depth.
        let g = bitsetter_new(&c, &state, -60.0, None).unwrap();
        let s2 = run(42.5, [-100.0, -100.0, -60.0], &g);
        assert!((s2.wco[2] - (-60.0 + 12.5)).abs() < 0.02, "{:?}", s2.wco);
        state.record(s2.prb.unwrap()[2], Some(2));

        // With a fast approach it goes to 1 in above the last touch first, and gets the same answer.
        let quick = BitSetterConfig { approach_mz: Some(state.reference_mz.unwrap() + 25.4), ..c.clone() };
        let gq = bitsetter_new(&quick, &BitSetterState { reference_mz: Some(s1.prb.unwrap()[2]), ..state.clone() }, -60.0, None).unwrap();
        assert_eq!((gq[5].as_str(), gq[6].as_str()), ("G38.3 Z-39.1 F1000", "G0 Z5"), "{gq:?}");
        let sq = run(42.5, [-100.0, -100.0, -60.0], &gq);
        assert!((sq.wco[2] - (-60.0 + 12.5)).abs() < 0.02, "{:?}", sq.wco);
        // A bit 40 mm longer than the last one meets the button on the way down: it stops there
        // (a rapid would crash, and `Sim` panics on that) and is measured all the same.
        let sl = run(82.5, [-100.0, -100.0, -60.0], &gq);
        assert!((sl.wco[2] - (-60.0 + 52.5)).abs() < 0.02, "{:?}", sl.wco);
        // It waits beside the BitSetter, on the side that has room.
        let waits = |range| bitsetter_first(&BitSetterConfig { x_range: range, ..c.clone() }, None).unwrap().pop().unwrap();
        assert_eq!(waits(None), "G53 G0 X-40.5");
        assert_eq!(waits(Some([-1250.0, 0.0])), "G53 G0 X-40.5");
        assert_eq!(waits(Some([-1.0, 800.0])), "G53 G0 X39.5");
        // An approach at or above safe Z is ignored.
        let high = BitSetterConfig { approach_mz: Some(-2.0), ..c.clone() };
        assert_eq!(bitsetter_first(&high, None).unwrap()[5], "G38.2 Z-150 F800");

        // Third tool, after the user re-zeroed Z on the stock with tool 2 (wco -47.0): shorter by 5.
        let g = bitsetter_new(&c, &state, -47.0, None).unwrap();
        let s3 = run(37.5, [-100.0, -100.0, -47.0], &g);
        assert!((s3.wco[2] - (-47.0 - 5.0)).abs() < 0.02, "{:?}", s3.wco);
    }

    #[test]
    fn bore_probe_steps() {
        let shifted = BoreProbe { corner: Corner::BackLeft, zero_x: 0.0, zero_y: 304.8, ..BoreProbe::default() };
        assert!(shifted.finish().iter().any(|l| l == "G10 L20 P0 X0 Y304.8"), "{:?}", shifted.finish());
        assert!(BoreProbe::default().finish().iter().any(|l| l == "G10 L20 P0 X0 Y0"));
        let p = BoreProbe { corner: Corner::BackRight, ..BoreProbe::default() };
        p.validate().unwrap();
        let (lo, hi) = p.walls(0);
        assert_eq!(lo, BoreStep::Touch { axis: 0, lines: vec!["M5".into(), "G21 G91".into(), "G38.2 X-15 F100".into()] });
        assert!(matches!(hi, BoreStep::Touch { axis: 0, ref lines } if lines[2] == "G38.2 X30 F100"));
        assert_eq!(p.centre(1, -110.0, -100.0, None).unwrap(), BoreStep::Move(vec!["G21 G90".into(), "G53 G0 Y-105".into()]));
        assert_eq!(p.centre(1, -110.0, -100.0, Some(-80.0)).unwrap(), BoreStep::Move(vec!["G21 G90".into(), "G0 Y-25".into()]));
        assert!(p.centre(0, -100.0, -100.1, None).is_err());
        let f = p.finish();
        assert!(f.contains(&"G0 X-15 Y-15".to_string()), "{f:?}");
        assert!(f.contains(&"G10 L20 P0 Z13".to_string()));
        assert!(f.contains(&"G0 Z12.025".to_string()), "lifts just clear of the 3/8 in bore: {f:?}");
        assert!(BoreProbe { lift: 10.0, ..BoreProbe::default() }.validate().is_err());
    }

    #[test]
    fn gc_and_prb_parsing() {
        assert_eq!(restore_from_gc("[GC:G0 G54 G17 G20 G91 G94 M5 M9 T0 F0 S0]").as_deref(), Some("G20 G91"));
        assert_eq!(restore_from_gc("nothing"), None);
        assert_eq!(parse_prb("[PRB:-0.500,-1219.500,-81.234:1]"), Some(([-0.5, -1219.5, -81.234], true)));
        assert!(!parse_prb("[PRB:0,0,0:0]").unwrap().1);
        assert_eq!(parse_prb("ok"), None);
    }

    #[test]
    fn state_json_round_trip() {
        let mut s = BitSetterState::default();
        s.record(-81.25, Some(3));
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(j, r#"{"reference_mz":-81.25,"tool":3,"wco_z":null}"#);
        let back: BitSetterState = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
        // The harder the Z axis can brake, the faster it may come down on the button.
        assert!((button_feed(270.0) - 1707.6).abs() < 0.1 && button_feed(10.0) < 330.0);
    }
}
