//! G-code syntax: cleaning a received line and splitting it into words and modal groups.
//!
//! This module knows nothing about machine state. It answers "is this line well formed, and
//! which commands and values does it contain?", returning GRBL status codes on failure.
//! The meaning of the words (targets, offsets, arcs) is worked out in `machine.rs`.

/// Millimetres per inch (G20).
pub(crate) const MM_PER_INCH: f64 = 25.4;

/// GRBL 1.1 status codes (`error:N`) that the simulator produces.
pub(crate) mod err {
    pub const EXPECTED_COMMAND_LETTER: u8 = 1;
    pub const BAD_NUMBER_FORMAT: u8 = 2;
    pub const INVALID_STATEMENT: u8 = 3;
    pub const NEGATIVE_VALUE: u8 = 4;
    /// `$H` while homing is disabled (`$22=0`).
    pub const SETTING_DISABLED: u8 = 5;
    /// `$` command that needs Idle (or Alarm).
    pub const IDLE_ERROR: u8 = 8;
    /// G-code while in Alarm or Jog.
    pub const SYSTEM_GC_LOCK: u8 = 9;
    pub const SOFT_LIMIT_ERROR: u8 = 10;
    /// Line longer than GRBL's 80-byte line buffer.
    pub const OVERFLOW: u8 = 11;
    pub const TRAVEL_EXCEEDED: u8 = 15;
    pub const INVALID_JOG_COMMAND: u8 = 16;
    pub const UNSUPPORTED_COMMAND: u8 = 20;
    pub const MODAL_GROUP_VIOLATION: u8 = 21;
    pub const UNDEFINED_FEED_RATE: u8 = 22;
    pub const COMMAND_VALUE_NOT_INTEGER: u8 = 23;
    pub const AXIS_COMMAND_CONFLICT: u8 = 24;
    pub const WORD_REPEATED: u8 = 25;
    pub const NO_AXIS_WORDS: u8 = 26;
    pub const VALUE_WORD_MISSING: u8 = 28;
    pub const UNSUPPORTED_COORD_SYS: u8 = 29;
    pub const G53_INVALID_MOTION_MODE: u8 = 30;
    pub const AXIS_WORDS_EXIST: u8 = 31;
    pub const NO_AXIS_WORDS_IN_PLANE: u8 = 32;
    pub const INVALID_TARGET: u8 = 33;
    pub const ARC_RADIUS_ERROR: u8 = 34;
    pub const NO_OFFSETS_IN_PLANE: u8 = 35;
    pub const UNUSED_WORDS: u8 = 36;
    pub const G43_DYNAMIC_AXIS_ERROR: u8 = 37;
}

/// Motion modal group (G0, G1, G2, G3, G38.x, G80).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Motion {
    Rapid,
    Linear,
    ArcCw,
    ArcCcw,
    Probe(ProbeKind),
    Cancel,
}

impl Motion {
    pub(crate) fn gcode(self) -> &'static str {
        match self {
            Motion::Rapid => "G0",
            Motion::Linear => "G1",
            Motion::ArcCw => "G2",
            Motion::ArcCcw => "G3",
            Motion::Probe(k) => k.gcode(),
            Motion::Cancel => "G80",
        }
    }
}

/// The four G38 probing variants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProbeKind {
    /// G38.2: toward the workpiece, alarm if no contact.
    Toward,
    /// G38.3: toward, no alarm if no contact.
    TowardNoError,
    /// G38.4: away, stop when contact is lost, alarm if it never is.
    Away,
    /// G38.5: away, no alarm.
    AwayNoError,
}

impl ProbeKind {
    pub(crate) fn toward(self) -> bool {
        matches!(self, ProbeKind::Toward | ProbeKind::TowardNoError)
    }
    pub(crate) fn alarms_on_failure(self) -> bool {
        matches!(self, ProbeKind::Toward | ProbeKind::Away)
    }
    fn gcode(self) -> &'static str {
        match self {
            ProbeKind::Toward => "G38.2",
            ProbeKind::TowardNoError => "G38.3",
            ProbeKind::Away => "G38.4",
            ProbeKind::AwayNoError => "G38.5",
        }
    }
}

/// Non-modal group 0 commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NonModal {
    /// G4 Pseconds
    Dwell,
    /// G10 L2/L20 Pn
    SetCoord,
    /// G28
    GoHome28,
    /// G28.1
    SetHome28,
    /// G30
    GoHome30,
    /// G30.1
    SetHome30,
    /// G53: this line's target is in machine coordinates.
    MachineCoords,
    /// G92
    SetG92,
    /// G92.1
    ClearG92,
}

/// Arc plane. `axes()` gives (first, second, linear) axis indices, as GRBL orders them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Plane {
    XY,
    ZX,
    YZ,
}

impl Plane {
    pub(crate) fn axes(self) -> (usize, usize, usize) {
        match self {
            Plane::XY => (0, 1, 2),
            Plane::ZX => (2, 0, 1),
            Plane::YZ => (1, 2, 0),
        }
    }
    pub(crate) fn gcode(self) -> &'static str {
        match self {
            Plane::XY => "G17",
            Plane::ZX => "G18",
            Plane::YZ => "G19",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spindle {
    Off,
    Cw,
    Ccw,
}

/// Program flow: M0, M1, M2/M30.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    Pause,
    OptionalPause,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Coolant {
    Mist,
    Flood,
    Off,
}

/// Tool length offset group: G43.1 Z.. / G49.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolOffset {
    Dynamic,
    Cancel,
}

/// Value words. Axis and offset words are indexed X/Y/Z = 0/1/2 (I/J/K likewise).
#[derive(Clone, Debug, Default)]
pub(crate) struct Words {
    pub axes: [Option<f64>; 3],
    pub ijk: [Option<f64>; 3],
    pub r: Option<f64>,
    pub f: Option<f64>,
    pub s: Option<f64>,
    pub t: Option<f64>,
    pub p: Option<f64>,
    pub l: Option<f64>,
    pub n: Option<f64>,
}

impl Words {
    pub(crate) fn has_axes(&self) -> bool {
        self.axes.iter().any(Option::is_some)
    }
}

/// One parsed line: at most one command per modal group, plus the value words.
#[derive(Clone, Debug, Default)]
pub(crate) struct Block {
    pub motion: Option<Motion>,
    pub non_modal: Option<NonModal>,
    pub plane: Option<Plane>,
    /// G20 (true) / G21 (false).
    pub inches: Option<bool>,
    /// G91 (true) / G90 (false).
    pub incremental: Option<bool>,
    /// G93 (true) / G94 (false).
    pub inverse_time: Option<bool>,
    /// G54..G59 as 0..5.
    pub wcs: Option<usize>,
    pub tool_offset: Option<ToolOffset>,
    /// G91.1 (the only arc distance mode GRBL supports; accepted and ignored).
    pub arc_incremental: Option<()>,
    /// G40 (cutter compensation off; accepted and ignored).
    pub cutter_comp_off: Option<()>,
    /// G61 (exact path; accepted and ignored).
    pub exact_path: Option<()>,
    pub stop: Option<Stop>,
    pub spindle: Option<Spindle>,
    pub coolant: Option<Coolant>,
    pub words: Words,
}

impl Block {
    /// True when the line uses nothing but G20/G21, G90/G91, G53, axis words, F and N:
    /// the only things GRBL allows in a `$J=` jog line.
    pub(crate) fn is_valid_jog(&self) -> bool {
        let w = &self.words;
        self.motion.is_none()
            && matches!(self.non_modal, None | Some(NonModal::MachineCoords))
            && self.plane.is_none()
            && self.inverse_time.is_none()
            && self.wcs.is_none()
            && self.tool_offset.is_none()
            && self.arc_incremental.is_none()
            && self.cutter_comp_off.is_none()
            && self.exact_path.is_none()
            && self.stop.is_none()
            && self.spindle.is_none()
            && self.coolant.is_none()
            && w.ijk.iter().all(Option::is_none)
            && w.r.is_none()
            && w.s.is_none()
            && w.t.is_none()
            && w.p.is_none()
            && w.l.is_none()
    }
}

/// Clean a raw received line the way GRBL's protocol loop does before parsing: drop
/// whitespace and control characters (including `\r`), `(...)` comments, everything after
/// `;`, and block-delete `/`; upper-case letters.
pub(crate) fn clean_line(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_comment = false;
    for &b in raw {
        if in_comment {
            if b == b')' {
                in_comment = false;
            }
            continue;
        }
        match b {
            b'(' => in_comment = true,
            b';' => break,
            b'/' => {}
            0..=b' ' | 0x7f => {}
            _ => out.push(b.to_ascii_uppercase() as char),
        }
    }
    out
}

/// Store `v` in a modal-group slot; a second command from the same group is `error:21`.
fn set_once<T>(slot: &mut Option<T>, v: T) -> Result<(), u8> {
    if slot.is_some() {
        return Err(err::MODAL_GROUP_VIOLATION);
    }
    *slot = Some(v);
    Ok(())
}

/// Store a value word; the same letter twice is `error:25`.
fn set_word(slot: &mut Option<f64>, v: f64) -> Result<(), u8> {
    if slot.is_some() {
        return Err(err::WORD_REPEATED);
    }
    *slot = Some(v);
    Ok(())
}

/// GRBL's `read_float`: optional sign, digits with at most one `.`. At least one digit.
fn read_number(bytes: &[u8], pos: &mut usize) -> Result<f64, u8> {
    let start = *pos;
    let mut i = *pos;
    if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
        i += 1;
    }
    let mut digits = 0;
    let mut dot = false;
    while i < bytes.len() {
        match bytes[i] {
            b'0'..=b'9' => digits += 1,
            b'.' if !dot => dot = true,
            _ => break,
        }
        i += 1;
    }
    if digits == 0 {
        return Err(err::BAD_NUMBER_FORMAT);
    }
    let text = std::str::from_utf8(&bytes[start..i]).map_err(|_| err::BAD_NUMBER_FORMAT)?;
    let v: f64 = text.parse().map_err(|_| err::BAD_NUMBER_FORMAT)?;
    *pos = i;
    Ok(v)
}

/// Parse a cleaned line (see [`clean_line`]) into a [`Block`].
pub(crate) fn parse_block(line: &str) -> Result<Block, u8> {
    let bytes = line.as_bytes();
    let mut b = Block::default();
    let mut i = 0;
    while i < bytes.len() {
        let letter = bytes[i];
        if !letter.is_ascii_uppercase() {
            return Err(err::EXPECTED_COMMAND_LETTER);
        }
        i += 1;
        let value = read_number(bytes, &mut i)?;
        match letter {
            b'G' => parse_g(&mut b, value)?,
            b'M' => parse_m(&mut b, value)?,
            b'X' => set_word(&mut b.words.axes[0], value)?,
            b'Y' => set_word(&mut b.words.axes[1], value)?,
            b'Z' => set_word(&mut b.words.axes[2], value)?,
            b'I' => set_word(&mut b.words.ijk[0], value)?,
            b'J' => set_word(&mut b.words.ijk[1], value)?,
            b'K' => set_word(&mut b.words.ijk[2], value)?,
            b'R' => set_word(&mut b.words.r, value)?,
            b'F' => set_word(&mut b.words.f, value)?,
            b'S' => set_word(&mut b.words.s, value)?,
            b'T' => set_word(&mut b.words.t, value)?,
            b'P' => set_word(&mut b.words.p, value)?,
            b'L' => set_word(&mut b.words.l, value)?,
            b'N' => set_word(&mut b.words.n, value)?,
            _ => return Err(err::UNSUPPORTED_COMMAND),
        }
    }
    let w = &b.words;
    if [w.f, w.s, w.t, w.n].iter().flatten().any(|v| *v < 0.0) {
        return Err(err::NEGATIVE_VALUE);
    }
    if w.t.is_some_and(|t| t.fract() != 0.0) {
        return Err(err::COMMAND_VALUE_NOT_INTEGER);
    }
    Ok(b)
}

fn parse_g(b: &mut Block, value: f64) -> Result<(), u8> {
    // G codes are identified by value * 10 so G38.2 -> 382, G28.1 -> 281.
    let tenths = (value * 10.0).round();
    if (value * 10.0 - tenths).abs() > 1e-6 || tenths < 0.0 {
        return Err(err::UNSUPPORTED_COMMAND);
    }
    match tenths as u32 {
        0 => set_once(&mut b.motion, Motion::Rapid),
        10 => set_once(&mut b.motion, Motion::Linear),
        20 => set_once(&mut b.motion, Motion::ArcCw),
        30 => set_once(&mut b.motion, Motion::ArcCcw),
        382 => set_once(&mut b.motion, Motion::Probe(ProbeKind::Toward)),
        383 => set_once(&mut b.motion, Motion::Probe(ProbeKind::TowardNoError)),
        384 => set_once(&mut b.motion, Motion::Probe(ProbeKind::Away)),
        385 => set_once(&mut b.motion, Motion::Probe(ProbeKind::AwayNoError)),
        800 => set_once(&mut b.motion, Motion::Cancel),
        40 => set_once(&mut b.non_modal, NonModal::Dwell),
        100 => set_once(&mut b.non_modal, NonModal::SetCoord),
        280 => set_once(&mut b.non_modal, NonModal::GoHome28),
        281 => set_once(&mut b.non_modal, NonModal::SetHome28),
        300 => set_once(&mut b.non_modal, NonModal::GoHome30),
        301 => set_once(&mut b.non_modal, NonModal::SetHome30),
        530 => set_once(&mut b.non_modal, NonModal::MachineCoords),
        920 => set_once(&mut b.non_modal, NonModal::SetG92),
        921 => set_once(&mut b.non_modal, NonModal::ClearG92),
        170 => set_once(&mut b.plane, Plane::XY),
        180 => set_once(&mut b.plane, Plane::ZX),
        190 => set_once(&mut b.plane, Plane::YZ),
        200 => set_once(&mut b.inches, true),
        210 => set_once(&mut b.inches, false),
        900 => set_once(&mut b.incremental, false),
        910 => set_once(&mut b.incremental, true),
        911 => set_once(&mut b.arc_incremental, ()),
        930 => set_once(&mut b.inverse_time, true),
        940 => set_once(&mut b.inverse_time, false),
        400 => set_once(&mut b.cutter_comp_off, ()),
        431 => set_once(&mut b.tool_offset, ToolOffset::Dynamic),
        490 => set_once(&mut b.tool_offset, ToolOffset::Cancel),
        540 | 550 | 560 | 570 | 580 | 590 => set_once(&mut b.wcs, (tenths as usize - 540) / 10),
        610 => set_once(&mut b.exact_path, ()),
        _ => Err(err::UNSUPPORTED_COMMAND),
    }
}

fn parse_m(b: &mut Block, value: f64) -> Result<(), u8> {
    if value.fract() != 0.0 || value < 0.0 {
        return Err(err::COMMAND_VALUE_NOT_INTEGER);
    }
    match value as u32 {
        0 => set_once(&mut b.stop, Stop::Pause),
        1 => set_once(&mut b.stop, Stop::OptionalPause),
        2 | 30 => set_once(&mut b.stop, Stop::End),
        3 => set_once(&mut b.spindle, Spindle::Cw),
        4 => set_once(&mut b.spindle, Spindle::Ccw),
        5 => set_once(&mut b.spindle, Spindle::Off),
        7 => set_once(&mut b.coolant, Coolant::Mist),
        8 => set_once(&mut b.coolant, Coolant::Flood),
        9 => set_once(&mut b.coolant, Coolant::Off),
        // M6 (tool change) is not supported by stock GRBL; a sender must handle it itself.
        _ => Err(err::UNSUPPORTED_COMMAND),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_comments_whitespace_and_case() {
        assert_eq!(clean_line(b"g1 x10 (move) y2 ; done\r"), "G1X10Y2");
        assert_eq!(clean_line(b"  (only a comment)  "), "");
        assert_eq!(clean_line(b"/G0 X1"), "G0X1");
    }

    #[test]
    fn parses_words_and_groups() {
        let b = parse_block("G1G91X-1.5Y.5F300").unwrap();
        assert_eq!(b.motion, Some(Motion::Linear));
        assert_eq!(b.incremental, Some(true));
        assert_eq!(b.words.axes, [Some(-1.5), Some(0.5), None]);
        assert_eq!(b.words.f, Some(300.0));
        let b = parse_block("G38.2Z-50F100").unwrap();
        assert_eq!(b.motion, Some(Motion::Probe(ProbeKind::Toward)));
        let b = parse_block("G10L20P0X0").unwrap();
        assert_eq!(b.non_modal, Some(NonModal::SetCoord));
        assert_eq!(b.words.l, Some(20.0));
        assert_eq!(parse_block("G55").unwrap().wcs, Some(1));
    }

    #[test]
    fn syntax_errors() {
        assert_eq!(
            parse_block("G0G1X1").unwrap_err(),
            err::MODAL_GROUP_VIOLATION
        );
        assert_eq!(parse_block("X1X2").unwrap_err(), err::WORD_REPEATED);
        assert_eq!(parse_block("G1X").unwrap_err(), err::BAD_NUMBER_FORMAT);
        assert_eq!(
            parse_block("G1X1.2.3").unwrap_err(),
            err::EXPECTED_COMMAND_LETTER
        );
        assert_eq!(parse_block("M6").unwrap_err(), err::UNSUPPORTED_COMMAND);
        assert_eq!(parse_block("G1A5").unwrap_err(), err::UNSUPPORTED_COMMAND);
        assert_eq!(parse_block("G7").unwrap_err(), err::UNSUPPORTED_COMMAND);
        assert_eq!(parse_block("F-5").unwrap_err(), err::NEGATIVE_VALUE);
        assert_eq!(parse_block("%").unwrap_err(), err::EXPECTED_COMMAND_LETTER);
    }
}
