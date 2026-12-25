//! Turning a G-code file into the lines we actually send, and the "start from line" preamble.

pub use gantry_tools::gcode::clean_line;

use crate::guard::NO_HOME_LIFT;
use gantry_cam::counted;

/// Longest line GRBL 1.1 accepts (its line buffer is 80 bytes including the terminator).
pub const MAX_LINE: usize = 79;

/// What a job line needs from the streamer besides being sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Special {
    None,
    /// Tool change (M6). The streamer drains the machine, pauses, and doesn't send the M6 word.
    ToolChange { tool: Option<u32> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobLine {
    /// 1-based line number in the original file.
    pub src: usize,
    /// Cleaned text to send (may be empty for a pure "M6" line, then nothing is sent).
    pub text: String,
    pub special: Special,
}

/// Split a cleaned line into (letter, number text) words. `$` lines are not split.
pub fn words(line: &str) -> Vec<(char, String)> {
    let mut out = Vec::new();
    let b: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_alphabetic() {
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_digit() || b[j] == '.' || b[j] == '-' || b[j] == '+') {
                j += 1;
            }
            out.push((c, b[i + 1..j].iter().collect()));
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn is_code(w: &(char, String), letter: char, n: f64) -> bool {
    w.0 == letter && w.1.parse::<f64>().map(|v| (v - n).abs() < 1e-9).unwrap_or(false)
}

/// Prepare a whole file. Errors list lines that are too long for GRBL.
pub fn prepare(text: &str) -> Result<Vec<JobLine>, String> {
    let mut out = Vec::new();
    let mut too_long = Vec::new();
    // The tool most recently named by a T word, which may be on a line before its M6.
    let mut last_tool: Option<u32> = None;
    for (i, raw) in text.lines().enumerate() {
        let Some(clean) = clean_line(raw) else { continue };
        let ws = words(&clean);
        let mut special = Special::None;
        let mut text = clean.clone();
        if !clean.starts_with('$') {
            let has_t = ws.iter().any(|w| w.0 == 'T');
            let m6 = ws.iter().any(|w| is_code(w, 'M', 6.0));
            if let Some(t) = ws.iter().find(|w| w.0 == 'T').and_then(|w| w.1.parse::<f64>().ok()) {
                last_tool = Some(t as u32);
            }
            if m6 {
                special = Special::ToolChange { tool: last_tool };
            }
            if has_t || m6 {
                // T and M6 are for RouterCraft, not the controller: GRBL has no tool changer, and it
                // stops with error:38 on a tool number over 255 (Carbide Create's library
                // numbers, such as T301). Send whatever else is on the line.
                text = ws
                    .iter()
                    .filter(|w| w.0 != 'T' && !is_code(w, 'M', 6.0))
                    .map(|w| format!("{}{}", w.0, w.1))
                    .collect();
            }
        }
        if text.len() > MAX_LINE {
            too_long.push(i + 1);
        }
        if special != Special::None && text.is_empty() {
            out.push(JobLine { src: i + 1, text, special });
            continue;
        }
        for text in split_offset(text) {
            out.push(JobLine { src: i + 1, text, special: Special::None });
        }
        if special != Special::None {
            // "M5 T2 M6": send "M5" as its own line, then the pause marker.
            out.push(JobLine { src: i + 1, text: String::new(), special });
        }
    }
    if !too_long.is_empty() {
        let list: Vec<String> = too_long.iter().take(5).map(|n| n.to_string()).collect();
        return Err(format!(
            "{} longer than GRBL's limit of {} characters (line {}). Re-post the file with fewer decimals.",
            counted(too_long.len(), "line"),
            MAX_LINE,
            list.join(", ")
        ));
    }
    Ok(out)
}

/// A line that switches to another work offset and moves too ("G55 G0 X0 Y0"), as two lines. The
/// controller does one after the other anyway, and the travel guard can only judge the move
/// once the controller has said where that offset is.
pub fn split_offset(text: String) -> Vec<String> {
    if text.starts_with('$') || !text.contains("G5") {
        return vec![text];
    }
    let picks = |w: &(char, String)| w.0 == 'G' && w.1.parse::<f64>().is_ok_and(|v| v.fract() == 0.0 && (54.0..=59.0).contains(&v));
    let ws = words(&text);
    if !ws.iter().any(picks) || !ws.iter().any(|w| matches!(w.0, 'X' | 'Y' | 'Z')) {
        return vec![text];
    }
    let (offset, rest): (Vec<_>, Vec<_>) = ws.into_iter().partition(picks);
    [offset, rest].iter().map(|p| p.iter().map(|w| format!("{}{}", w.0, w.1)).collect()).collect()
}

/// The spindle state the job has asked for by line `upto` (index, not included): the lines
/// that turn it back on, or nothing if it is off there.
pub fn spindle_at(lines: &[JobLine], upto: usize) -> Vec<String> {
    let mut on: Option<&'static str> = None;
    let mut s_word = 0.0;
    for l in &lines[..upto.min(lines.len())] {
        if l.text.starts_with('$') {
            continue;
        }
        for (c, t) in words(&l.text) {
            let v: f64 = t.parse().unwrap_or(f64::NAN);
            match (c, v) {
                ('S', v) if v.is_finite() => s_word = v,
                ('M', v) if v == 3.0 => on = Some("M3"),
                ('M', v) if v == 4.0 => on = Some("M4"),
                ('M', v) if v == 5.0 || v == 2.0 || v == 30.0 => on = None,
                _ => {}
            }
        }
    }
    match on {
        Some(dir) if s_word > 0.0 => vec![format!("{dir} S{s_word}"), "G4 P3".into()],
        Some(dir) => vec![dir.to_string(), "G4 P3".into()],
        None => vec![],
    }
}

/// Whether the lines before `upto` leave the controller in inches (G20).
pub fn inches_at(lines: &[JobLine], upto: usize) -> bool {
    let mut inch = false;
    for l in &lines[..upto.min(lines.len())] {
        if l.text.starts_with('$') {
            continue;
        }
        for (c, t) in words(&l.text) {
            match (c, t.parse::<f64>().unwrap_or(f64::NAN)) {
                ('G', v) if v == 20.0 => inch = true,
                ('G', v) if v == 21.0 => inch = false,
                _ => {}
            }
        }
    }
    inch
}

/// The motion word on a line, if it has one: G0..G3, a probe or G80. These are GRBL's motion
/// modes, which stay in effect for later lines that name only axes.
fn motion_word(ws: &[(char, String)]) -> Option<&'static str> {
    ws.iter().rev().find_map(|(c, t)| {
        if *c != 'G' {
            return None;
        }
        let v: f64 = t.parse().ok()?;
        Some(match (v * 10.0).round() as i64 {
            0 => "G0",
            10 => "G1",
            20 => "G2",
            30 => "G3",
            382 => "G38.2",
            383 => "G38.3",
            384 => "G38.4",
            385 => "G38.5",
            800 => "G80",
            _ => return None,
        })
    })
}

/// The motion mode the lines before `upto` leave in effect, or None when the file has not
/// named one yet. A `G53 G0` line counts: G53 lasts one line, its G0 does not.
pub fn motion_at(lines: &[JobLine], upto: usize) -> Option<&'static str> {
    lines[..upto.min(lines.len())].iter().rev().filter(|l| !l.text.starts_with('$')).find_map(|l| motion_word(&words(&l.text)))
}

/// Does this line name a motion mode itself?
pub fn states_motion(text: &str) -> bool {
    !text.starts_with('$') && motion_word(&words(text)).is_some()
}

/// Does this line move an axis while relying on the motion mode an earlier line set ("X20Y20"
/// after a "G1")? Lines whose axis words belong to something else (G10, G28, G30, G92, G43.1)
/// don't.
pub fn leans_on_motion(text: &str) -> bool {
    if text.starts_with('$') {
        return false;
    }
    let ws = words(text);
    let axis = ws.iter().any(|(c, _)| matches!(c, 'X' | 'Y' | 'Z'));
    let own = ws.iter().any(|(c, t)| {
        *c == 'G' && t.parse::<f64>().is_ok_and(|v| matches!((v * 10.0).round() as i64, 100 | 280 | 281 | 300 | 301 | 920 | 921 | 431))
    });
    axis && !own && motion_word(&ws).is_none()
}

/// Does the controller save something on this line (a work zero with G10, the G28 or G30 spot)?
///
/// GRBL's own notes ask senders to treat these lines with care. An AVR board turns its serial
/// port off while it writes, so whatever arrives meanwhile is lost. A reset doesn't call the
/// write off: a zero that was waiting for a move to finish is saved although the move was
/// stopped. And check mode saves for real.
pub fn saves(text: &str) -> bool {
    !text.starts_with('$')
        && (text.contains('L') || text.contains(".1"))
        && words(text).iter().any(|(c, t)| *c == 'G' && t.parse::<f64>().is_ok_and(|v| matches!((v * 10.0).round() as i64, 100 | 281 | 301)))
}

/// How high above the work zero (mm) a lift to a machine height (`G53`) goes with this file
/// loaded on a machine that can't home: as high as the file itself goes, when it shows that this
/// is clear by moving around up there. A file that leaves its lifts to `G53` names only cutting
/// depths and the heights it plunges from. Those say nothing about clamps, and can be down in
/// the stock (below the zero, or above it when the zero is on the table). Then it is
/// [`NO_HOME_LIFT`] above the highest of them, or above the zero if that is higher.
pub fn clear_height(lines: &[JobLine]) -> f64 {
    let (mut k, mut rel, mut rapid) = (1.0, false, false);
    // Where the file has put the bit, and whether it got there by feeding down.
    let (mut z, mut sunk): (Option<f64>, bool) = (None, false);
    // The highest Z it goes to, the highest it cuts at or plunges from, and the highest it moves
    // around at.
    let (mut top, mut cut, mut lift) = (0.0_f64, 0.0_f64, 0.0_f64);
    for l in lines {
        if l.text.starts_with('$') {
            continue;
        }
        let ws = words(&l.text);
        let axis = |c: char| ws.iter().find(|w| w.0 == c).and_then(|w| w.1.parse::<f64>().ok()).filter(|v| v.is_finite());
        let mut own = false;
        for (c, t) in &ws {
            let v: f64 = t.parse().unwrap_or(f64::NAN);
            if *c != 'G' || !v.is_finite() {
                continue;
            }
            match (v * 10.0).round() as i64 {
                0 => rapid = true,
                10 | 20 | 30 => rapid = false,
                200 => k = 25.4,
                210 => k = 1.0,
                900 => rel = false,
                910 => rel = true,
                // Another zero: the same place has another number from here on.
                540 | 550 | 560 | 570 | 580 | 590 => z = None,
                // The Z on these lines is a machine position, an offset or a probe limit.
                100 | 280 | 281 | 300 | 301 | 382..=385 | 431 | 490 | 530 | 920 | 921 => (own, z) = (true, None),
                _ => {}
            }
        }
        let xy = axis('X').is_some() || axis('Y').is_some();
        if own || !(xy || axis('Z').is_some()) {
            continue;
        }
        let was = z;
        if let Some(v) = axis('Z') {
            z = if rel { z.map(|z| z + v * k) } else { Some(v * k) };
        }
        let Some(to) = z else { continue };
        top = top.max(to);
        // From a height only the machine knows, it comes down.
        let from = was.unwrap_or(f64::MAX);
        let (up, down) = (to > from + 1e-6, to < from - 1e-6);
        if !rapid && (xy || down) {
            cut = cut.max(to).max(was.unwrap_or(to));
        }
        if rapid && (up || (xy && !down && !sunk)) {
            lift = lift.max(to);
        }
        if up || down {
            sunk = down && !rapid;
        }
    }
    if lift > 0.0 && lift >= cut - 1e-6 {
        top
    } else {
        top + NO_HOME_LIFT
    }
}

/// What a file has told the controller by some line: the modes in effect and where it has sent
/// the bit. Lengths and feeds in mm.
#[derive(Debug, Clone)]
struct Modal {
    inch: bool,
    rel: bool,
    inverse_time: bool,
    /// 1 = G54 ... 6 = G59.
    wcs: usize,
    plane: &'static str,
    feed: Option<f64>,
    /// Feed of the last straight plunge (a G1 down in Z alone).
    plunge: Option<f64>,
    spindle: Option<(&'static str, f64)>, // M3/M4 + S
    coolant: Vec<&'static str>,
    /// Work position, where the file alone tells it. A `G53` or `G28` move makes it unknown.
    pos: [Option<f64>; 3],
    /// The bit has been moved in X or Y at all.
    moved: bool,
    feeding: bool,
    /// The first line that moved the file's own zero (G92, G10, a tool length offset).
    shifted: Option<(usize, String)>,
}

impl Modal {
    /// File units per mm, inverted: 25.4 in inches.
    fn unit(&self) -> f64 {
        if self.inch {
            25.4
        } else {
            1.0
        }
    }
    /// The modes on one line, none of which moves anything.
    fn modes(&self, rel: bool) -> String {
        format!(
            "{}{}{}G{}{}",
            if self.inch { "G20" } else { "G21" },
            if rel { "G91" } else { "G90" },
            if self.inverse_time { "G93" } else { "G94" },
            53 + self.wcs,
            self.plane
        )
    }
    /// Feed (mm/min) for going back down to depth: half the cutting feed, or the file's own
    /// plunge feed when that is slower. Half of a very slow feed would take minutes from the top,
    /// so it is 25.4 at least, but never faster than the file goes itself.
    fn down_feed(&self) -> f64 {
        // With G93 the F is moves per minute, which says nothing about a feed.
        let half = match self.feed {
            Some(_) if self.inverse_time => 0.0,
            f => f.filter(|f| *f > 0.0).unwrap_or(500.0) / 2.0,
        };
        let own = [self.feed.filter(|_| !self.inverse_time), self.plunge].into_iter().flatten().filter(|f| *f > 0.0);
        own.fold(half.max(25.4), f64::min)
    }
}

/// Follow a file up to `from` (index into `lines`, not included). `wcs` is the work offset (1 =
/// G54) it started in; a file that names its own replaces it.
fn state_at(lines: &[JobLine], from: usize, wcs: usize) -> Modal {
    let mut m = Modal {
        inch: false,
        rel: false,
        inverse_time: false,
        wcs: wcs.clamp(1, 6),
        plane: "G17",
        feed: None,
        plunge: None,
        spindle: None,
        coolant: vec![],
        pos: [None; 3],
        moved: false,
        feeding: false,
        shifted: None,
    };
    let mut s_word = 0.0;
    for l in &lines[..from.min(lines.len())] {
        if l.text.starts_with('$') {
            continue;
        }
        let ws = words(&l.text);
        let axis = |c: char| ws.iter().find(|w| w.0 == c).and_then(|w| w.1.parse::<f64>().ok());
        let mut own = false; // the axis words are not a move in work coordinates
        let mut lost = [false; 3];
        // The whole line's units and modes first: GRBL applies them to every number on it.
        for (c, t) in &ws {
            let v: f64 = t.parse().unwrap_or(f64::NAN);
            if *c != 'G' || !v.is_finite() {
                continue;
            }
            match (v * 10.0).round() as i64 {
                200 => m.inch = true,
                210 => m.inch = false,
                900 => m.rel = false,
                910 => m.rel = true,
                // The F of one mode means nothing in the other: GRBL wants a new one.
                930 | 940 => {
                    let inverse = v == 93.0;
                    if inverse != m.inverse_time {
                        (m.inverse_time, m.feed) = (inverse, None);
                    }
                }
                170 => m.plane = "G17",
                180 => m.plane = "G18",
                190 => m.plane = "G19",
                // To a machine position: where that is in the file's own coordinates depends on
                // the zero, so those axes are unknown until the file names them again. A lift
                // before a trip over ("G53 G0 Z-5") must not count as "still down in the cut".
                530 => {
                    own = true;
                    for (i, a) in ['X', 'Y', 'Z'].into_iter().enumerate() {
                        lost[i] |= axis(a).is_some();
                    }
                }
                n @ (540 | 550 | 560 | 570 | 580 | 590) => {
                    let to = (n / 10 - 53) as usize;
                    if to != m.wcs {
                        // The same place has other numbers from here on.
                        m.wcs = to;
                        lost = [true; 3];
                    }
                }
                0 => m.feeding = false,
                10 | 20 | 30 => m.feeding = true,
                382..=385 => {
                    own = true;
                    for (i, a) in ['X', 'Y', 'Z'].into_iter().enumerate() {
                        lost[i] |= axis(a).is_some();
                    }
                }
                280 | 300 => {
                    // "G28 Z0" sends only Z home; a bare G28 sends them all.
                    own = true;
                    let named = [axis('X').is_some(), axis('Y').is_some(), axis('Z').is_some()];
                    let all = named == [false; 3];
                    for i in 0..3 {
                        lost[i] |= all || named[i];
                    }
                }
                281 | 301 => own = true,
                100 | 431 | 490 | 920 | 921 => {
                    own = true;
                    // G49 and G92.1 only clear what an earlier line set.
                    if m.shifted.is_none() && !matches!((v * 10.0).round() as i64, 490 | 921) {
                        m.shifted = Some((l.src, l.text.clone()));
                    }
                }
                _ => {}
            }
        }
        let k = m.unit();
        for (c, t) in &ws {
            let v: f64 = t.parse().unwrap_or(f64::NAN);
            match (*c, v) {
                ('F', v) if v.is_finite() => m.feed = Some(if m.inverse_time { v } else { v * k }),
                ('S', v) if v.is_finite() => s_word = v,
                ('M', v) if v == 3.0 => m.spindle = Some(("M3", s_word)),
                ('M', v) if v == 4.0 => m.spindle = Some(("M4", s_word)),
                ('M', v) if v == 5.0 => m.spindle = None,
                ('M', v) if v == 7.0 && !m.coolant.contains(&"M7") => m.coolant.push("M7"),
                ('M', v) if v == 8.0 && !m.coolant.contains(&"M8") => m.coolant.push("M8"),
                ('M', v) if v == 9.0 => m.coolant.clear(),
                ('M', v) if v == 2.0 || v == 30.0 => {
                    // The end of a program puts GRBL back to these.
                    (m.rel, m.inverse_time, m.plane, m.spindle, m.feeding) = (false, false, "G17", None, true);
                    m.coolant.clear();
                    if m.wcs != 1 {
                        (m.wcs, lost) = (1, [true; 3]);
                    }
                }
                _ => {}
            }
        }
        if let Some(sp) = m.spindle.as_mut() {
            sp.1 = s_word; // "M3 S18000": the speed can come after the M3 on the same line
        }
        for i in 0..3 {
            if lost[i] {
                m.pos[i] = None;
            }
        }
        m.moved |= lost[0] || lost[1];
        if own {
            continue;
        }
        let was = m.pos[2];
        for (c, i) in [('X', 0), ('Y', 1), ('Z', 2)] {
            if let Some(v) = axis(c) {
                m.pos[i] = if m.rel { m.pos[i].map(|p| p + v * k) } else { Some(v * k) };
                m.moved |= i < 2;
            }
        }
        let down = matches!((was, m.pos[2]), (Some(a), Some(b)) if b < a - 1e-9);
        if m.feeding && down && axis('X').is_none() && axis('Y').is_none() && !m.inverse_time {
            m.plunge = m.feed;
        }
    }
    m
}

/// Does the file, from line `from` on, count on the bit being where the lines before left it?
/// It doesn't when its next move sideways is a rapid that names both X and Y. It does when it
/// carries on with a cut, a relative move, or a move in X or Y alone.
pub fn leans_on_position(lines: &[JobLine], from: usize) -> bool {
    let at = from.min(lines.len());
    let mut rel = state_at(lines, at, 1).rel;
    let mut motion = motion_at(lines, at).unwrap_or("G0");
    for l in &lines[at..] {
        if l.text.starts_with('$') {
            continue;
        }
        let ws = words(&l.text);
        let mut own = false;
        for (c, t) in &ws {
            match (c, (t.parse::<f64>().unwrap_or(f64::NAN) * 10.0).round() as i64) {
                ('G', 900) => rel = false,
                ('G', 910) => rel = true,
                ('G', 100 | 280 | 281 | 300 | 301 | 431 | 490 | 530 | 920 | 921) => own = true,
                _ => {}
            }
        }
        motion = motion_word(&ws).unwrap_or(motion);
        let has = |a: char| ws.iter().any(|w| w.0 == a);
        let (x, y, z) = (has('X'), has('Y'), has('Z'));
        if own {
            // Off to a machine or stored position (a bare G28 sends every axis there), or a new
            // zero for the place it is at.
            let home = ws.iter().any(|(c, t)| *c == 'G' && matches!(t.parse::<f64>(), Ok(v) if v == 28.0 || v == 30.0));
            if (x && y) || (home && !(x || y || z)) {
                return false;
            }
            continue;
        }
        if !(x || y || z) {
            continue;
        }
        if rel || motion != "G0" {
            return true;
        }
        if x || y {
            return !(x && y);
        }
    }
    false
}

/// What a file leaves unsaid before its first move: units, distance and feed mode, plane and
/// work offset. A controller runs such a file in whatever was left over from before (a macro
/// that ended in G91, a line typed in inches). RouterCraft draws and checks it as millimetres,
/// absolute, in the work offset picked in the app (`wcs`, 1 = G54), so that is what the
/// controller is told first. `None` when the file says it all itself.
pub fn opening_line(lines: &[JobLine], wcs: usize) -> Option<String> {
    let (mut units, mut dist, mut feed, mut plane, mut offset) = (false, false, false, false, false);
    for l in lines {
        if l.text.starts_with('$') {
            continue;
        }
        let ws = words(&l.text);
        for (c, t) in &ws {
            match (c, (t.parse::<f64>().unwrap_or(f64::NAN) * 10.0).round() as i64) {
                ('G', 200 | 210) => units = true,
                ('G', 900 | 910) => dist = true,
                ('G', 930 | 940) => feed = true,
                ('G', 170 | 180 | 190) => plane = true,
                ('G', 540 | 550 | 560 | 570 | 580 | 590) => offset = true,
                _ => {}
            }
        }
        // Modes on the first moving line count for that line too.
        if ws.iter().any(|(c, t)| matches!(c, 'X' | 'Y' | 'Z') || (*c == 'G' && matches!(t.parse::<f64>(), Ok(v) if v == 28.0 || v == 30.0))) {
            break;
        }
    }
    let mut out = String::new();
    for (said, word) in [(units, "G21"), (dist, "G90"), (feed, "G94"), (plane, "G17")] {
        if !said {
            out.push_str(word);
        }
    }
    if !offset {
        out.push_str(&format!("G{}", 53 + wcs.clamp(1, 6)));
    }
    (!out.is_empty()).then_some(out)
}

/// The modes and feed the file has set by line `upto`, on one line that moves nothing. Said
/// again before a job carries on after a bit change: what ran in between (a measurement, a
/// macro, a typed line) may have left others.
pub fn modes_line(lines: &[JobLine], upto: usize, wcs: usize) -> String {
    let m = state_at(lines, upto, wcs);
    match m.feed.filter(|f| *f > 0.0 && !m.inverse_time) {
        Some(f) => format!("{}F{:.3}", m.modes(m.rel), f / m.unit()),
        None => m.modes(m.rel),
    }
}

/// The coolant the file has turned on by line `upto` (M7, M8).
pub fn coolant_at(lines: &[JobLine], upto: usize) -> Vec<String> {
    state_at(lines, upto, 1).coolant.iter().map(|c| c.to_string()).collect()
}

/// The first line before `upto` that moved the file's own zero (G92, G10, a tool length
/// offset): its number and text. A reset of the controller clears some of those.
pub fn zero_shift(lines: &[JobLine], upto: usize) -> Option<(usize, String)> {
    state_at(lines, upto, 1).shifted
}

/// The work offset (1 = G54) the file is in by line `upto`.
pub fn wcs_at(lines: &[JobLine], upto: usize, wcs: usize) -> usize {
    state_at(lines, upto, wcs).wcs
}

/// After a bit change, for a file that carries on from where the bit was (see
/// [`leans_on_position`]): up, back over that spot, router on, down to the height it was at,
/// and the file's own modes again. `at` is where it was in work mm: a new bit's zero has moved
/// along with that, and a machine that can't home knows no other place.
pub fn go_back_lines(lines: &[JobLine], upto: usize, wcs: usize, safe_z_machine: f64, at: [f64; 3]) -> Vec<String> {
    let m = state_at(lines, upto, wcs);
    let k = m.unit();
    let mut out = vec![
        m.modes(false).replace("G93", "G94"),
        format!("G53G0Z{:.4}", safe_z_machine / k),
        format!("G0X{:.4}Y{:.4}", at[0] / k, at[1] / k),
    ];
    out.extend(spindle_at(lines, upto).into_iter().map(|l| l.replace(' ', "")));
    out.push(format!("G1Z{:.4}F{:.3}", at[2] / k, m.down_feed() / k));
    out.push(modes_line(lines, upto, wcs));
    out
}

/// The line the job starts with is a bit change.
fn starts_with_change(lines: &[JobLine], from: usize) -> bool {
    matches!(lines.get(from), Some(JobLine { special: Special::ToolChange { .. }, .. }))
}

/// Work Z (mm) the file has the bit at when it gets to `idx`, if it says so.
pub fn height_at(lines: &[JobLine], idx: usize) -> Option<f64> {
    state_at(lines, idx, 1).pos[2]
}

/// Lines to send before starting at `from` (index into `lines`, 0-based) so the machine is in
/// the same state it would have been: units, distance mode, WCS, plane, spindle, coolant;
/// then a safe move: Z up in machine coords, XY to the last position, Z down at feed. `wcs` is
/// the work offset (1 = G54) the job runs in unless it names one itself.
///
/// Refused when the file has shifted its own zero by then (G92, G10, a tool length offset):
/// a reset clears some of those and a restart would not know them, so the cut would land in the
/// wrong place. Refused too when the lines from there on count on a position only the machine
/// knew (relative moves, a trip home).
///
/// A start right at a bit change waits for that bit before anything else, so the router stays
/// off and Z stays up: a longer bit than the last one may be in already.
pub fn resume_preamble(lines: &[JobLine], from: usize, safe_z_machine: f64, wcs: usize) -> Result<Vec<String>, String> {
    let m = state_at(lines, from, wcs);
    if let Some((src, text)) = &m.shifted {
        return Err(format!("line {src} ({text}) changes the zero from inside the file, so the job can't be picked up after it. Start it from the top"));
    }
    let known = m.pos[0].is_some() && m.pos[1].is_some();
    if m.moved && !known && leans_on_position(lines, from) {
        let src = lines.get(from).map(|l| l.src).unwrap_or(0);
        return Err(format!("line {src} carries on from where the bit was, and the file alone doesn't tell where that is (relative moves, or a trip home, come before it). Start it from the top"));
    }
    let k = m.unit();
    let change = starts_with_change(lines, from);
    let mut out = vec![m.modes(false).replace("G93", "G94")];
    // G53 values are in the active units.
    out.push(format!("G53G0Z{:.4}", safe_z_machine / k));
    if let Some((dir, s)) = m.spindle.filter(|_| !change) {
        out.push(format!("{dir}S{s}"));
        out.push("G4P3".into()); // let the spindle come up to speed
    }
    for c in &m.coolant {
        out.push((*c).into());
    }
    if let (Some(x), Some(y)) = (m.pos[0], m.pos[1]) {
        out.push(format!("G0X{:.4}Y{:.4}", x / k, y / k));
        if let Some(z) = m.pos[2].filter(|_| !change) {
            out.push(format!("G1Z{:.4}F{:.3}", z / k, m.down_feed() / k));
        }
    }
    if m.inverse_time {
        out.push("G93".into());
    } else {
        out.push(format!("F{:.3}", m.feed.unwrap_or(500.0) / k));
    }
    if m.rel {
        out.push("G91".into());
    }
    Ok(out)
}

/// The job line the bit was on when a paused job stopped at work position `wpos` (mm), found
/// among the lines before `upto` (everything GRBL had accepted; up to ~15 of them were still
/// queued and never ran). Restarting from the start of that line recuts at most one move.
/// Falls back to an X/Y match (earliest, so nothing uncut is skipped), then to 16 lines back.
/// Never goes back past a bit change: the job waited there until everything before it was done,
/// and that was another bit's work.
pub fn stop_line(lines: &[JobLine], upto: usize, wpos: [f64; 3]) -> usize {
    let upto = upto.min(lines.len());
    let first = lines[..upto].iter().rposition(|l| matches!(l.special, Special::ToolChange { .. })).map_or(0, |i| i + 1);
    let lo = upto.saturating_sub(80).max(first);
    let mut inch = false;
    let mut rel = false;
    let mut motion = 0u8;
    let mut pos = [0.0f64; 3];
    // (line index, start, end) for every move in the window; arcs as short chords.
    let mut segs: Vec<(usize, [f64; 3], [f64; 3])> = vec![];
    for (i, l) in lines[..upto].iter().enumerate() {
        if l.text.is_empty() || l.text.starts_with('$') {
            continue;
        }
        let ws = words(&l.text);
        let mut g53 = false;
        let (mut ij, mut tgt, mut moved) = ([0.0f64; 2], pos, false);
        for (c, t) in &ws {
            let v: f64 = t.parse().unwrap_or(f64::NAN);
            match c {
                'G' if v == 20.0 => inch = true,
                'G' if v == 21.0 => inch = false,
                'G' if v == 90.0 => rel = false,
                'G' if v == 91.0 => rel = true,
                'G' if v == 53.0 => g53 = true,
                'G' if v == 0.0 => motion = 0,
                'G' if v == 1.0 => motion = 1,
                'G' if v == 2.0 => motion = 2,
                'G' if v == 3.0 => motion = 3,
                _ => {}
            }
        }
        let k = if inch { 25.4 } else { 1.0 };
        for (c, t) in &ws {
            let Ok(v) = t.parse::<f64>() else { continue };
            let ax = match c {
                'X' => 0,
                'Y' => 1,
                'Z' => 2,
                'I' => {
                    ij[0] = v * k;
                    continue;
                }
                'J' => {
                    ij[1] = v * k;
                    continue;
                }
                _ => continue,
            };
            tgt[ax] = if rel { pos[ax] + v * k } else { v * k };
            moved = true;
        }
        if !moved || g53 {
            continue;
        }
        if i >= lo {
            if motion >= 2 {
                // Arc in the XY plane: sample it so a stop mid-arc is found.
                let c = [pos[0] + ij[0], pos[1] + ij[1]];
                let r = (pos[0] - c[0]).hypot(pos[1] - c[1]);
                let a0 = (pos[1] - c[1]).atan2(pos[0] - c[0]);
                let mut a1 = (tgt[1] - c[1]).atan2(tgt[0] - c[0]);
                let cw = motion == 2;
                if cw && a1 >= a0 - 1e-9 {
                    a1 -= std::f64::consts::TAU;
                }
                if !cw && a1 <= a0 + 1e-9 {
                    a1 += std::f64::consts::TAU;
                }
                let n = 24;
                let mut prev = pos;
                for s in 1..=n {
                    let f = s as f64 / n as f64;
                    let a = a0 + (a1 - a0) * f;
                    let p = if s == n { tgt } else { [c[0] + r * a.cos(), c[1] + r * a.sin(), pos[2] + (tgt[2] - pos[2]) * f] };
                    segs.push((i, prev, p));
                    prev = p;
                }
            } else {
                segs.push((i, pos, tgt));
            }
        }
        pos = tgt;
    }
    let dist = |a: [f64; 3], b: [f64; 3], p: [f64; 3], dims: usize| {
        let ab: Vec<f64> = (0..dims).map(|d| b[d] - a[d]).collect();
        let ap: Vec<f64> = (0..dims).map(|d| p[d] - a[d]).collect();
        let l2: f64 = ab.iter().map(|v| v * v).sum();
        let t = if l2 > 0.0 { (ap.iter().zip(&ab).map(|(x, y)| x * y).sum::<f64>() / l2).clamp(0.0, 1.0) } else { 0.0 };
        ap.iter().zip(&ab).map(|(x, y)| (x - y * t).powi(2)).sum::<f64>().sqrt()
    };
    // Later lines win ties (the same path cut twice: the bit was on the later pass).
    let mut best: Option<(f64, usize)> = None;
    for (i, a, b) in &segs {
        let d = dist(*a, *b, wpos, 3);
        if best.map(|(bd, _)| d <= bd + 1e-6).unwrap_or(true) {
            best = Some((d, *i));
        }
    }
    if let Some((d, i)) = best {
        if d < 0.5 {
            return i;
        }
    }
    if let Some((_, i, _)) = segs.iter().find(|(_, a, b)| dist(*a, *b, wpos, 2) < 0.5).map(|(i, a, b)| ((), *i, (a, b))) {
        return i;
    }
    upto.saturating_sub(16).max(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_that_switches_offset_and_moves_goes_out_in_two() {
        let split = |l: &str| split_offset(l.to_string());
        assert_eq!(split("G55G0X0Y0"), ["G55", "G0X0Y0"]);
        assert_eq!(split("N10G90G54X1.5F600"), ["G54", "N10G90X1.5F600"]);
        for whole in ["G55", "G90G54G17", "G53G0Z-5", "G0X55Y5", "G1X5", "$J=G53X5F100", "G10L2P2X5"] {
            assert_eq!(split(whole), [whole], "nothing to split in {whole}");
        }
        let j = prepare("G21\nT2 M6 G55 X1\nG0 X0").unwrap();
        let sent: Vec<_> = j.iter().map(|l| (l.src, l.text.as_str())).collect();
        assert_eq!(sent, [(1, "G21"), (2, "G55"), (2, "X1"), (2, ""), (3, "G0X0")], "still line 2 of the file");
    }

    #[test]
    fn motion_mode_in_effect_and_lines_that_lean_on_it() {
        let j = prepare("G21 G90\nG0 X0 Y0\nG1 Z-1 F300\nX10\nG53 G0 Z-5\nG2 X0 Y10 I-5 J0\nG4 P1\nM3 S18000\nG38.2 Z-10 F50\n").unwrap();
        let at = |src: usize| motion_at(&j, j.iter().position(|l| l.src == src).unwrap());
        assert_eq!(at(1), None, "nothing said yet");
        assert_eq!(at(2), None, "G21 G90 name no motion");
        assert_eq!(at(3), Some("G0"));
        assert_eq!(at(5), Some("G1"), "X10 carries on in G1");
        assert_eq!(at(6), Some("G0"), "G53 lasts one line, its G0 stays");
        assert_eq!(at(8), Some("G2"), "a dwell and M3 change nothing");
        assert_eq!(motion_at(&j, j.len()), Some("G38.2"));

        for l in ["X20Y20Z-1", "Z5", "X1.5F900", "G53Z-5", "G91X1"] {
            assert!(leans_on_motion(l), "{l}");
            assert!(!states_motion(l), "{l}");
        }
        for l in ["G1X20", "G0Z5", "G53G0Z-5", "G2X1Y1I1J0", "G38.2Z-10F50", "G80", "G01X2", "G00X2"] {
            assert!(!leans_on_motion(l), "{l}");
            assert!(states_motion(l), "{l}");
        }
        // Axis words that belong to something else, and lines with no axis at all.
        for l in ["G10L20P1X0Y0Z0", "G92X0Y0", "G28Z0", "G30.1", "G43.1Z1.5", "M3S18000", "G4P3", "F900", "G21", "$H", "$J=G91X1F100"] {
            assert!(!leans_on_motion(l), "{l}");
            assert!(!states_motion(l), "{l}");
        }
    }

    #[test]
    fn stop_line_finds_the_move_in_progress() {
        let j = prepare("G21 G90\nG0 Z5\nG0 X0 Y0\nG1 Z-1 F300\nG1 X10 F800\nG1 Y10\nG2 X0 Y10 I-5 J0\nG1 Y0\nG0 Z5\nG0 X50\n").unwrap();
        let idx = |src: usize| j.iter().position(|l| l.src == src).unwrap();
        // Halfway along "G1 Y10" (line 6), with every line accepted.
        assert_eq!(j[stop_line(&j, j.len(), [10.0, 4.0, -1.0])].src, 6);
        // On the arc (line 7): clockwise from (10,10) to (0,10) about (5,10) passes (5,5).
        assert_eq!(j[stop_line(&j, j.len(), [5.0, 5.0, -1.0])].src, 7);
        // Partway down the plunge (line 4).
        assert_eq!(j[stop_line(&j, idx(9), [0.0, 0.0, 0.0])].src, 4);
    }

    #[test]
    fn stop_line_never_goes_back_past_a_bit_change() {
        // The second bit goes over the same square as the first.
        let j = prepare("G21 G90\nG0 X0 Y0\nG1 Z-1 F300\nG1 X10 F800\nT102 M6\nM3 S18000\nG0 X0 Y0\nG1 Z-1 F300\nG1 Y20 F800\nG1 X10\n").unwrap();
        let src = |upto: usize, p: [f64; 3]| j[stop_line(&j, upto, p)].src;
        // On its way back from the front, nowhere near a path: the first line after the change.
        assert_eq!(src(j.len(), [300.0, -90.0, 40.0]), 6);
        // On a spot of the first bit's cut: the second bit's trip over it.
        assert_eq!(src(j.len(), [7.0, 0.0, -1.0]), 7);
        assert_eq!(src(j.len(), [0.0, 12.0, -1.0]), 9);
        // Before the change is reached, the first bit's lines count as ever.
        assert_eq!(src(4, [7.0, 0.0, -1.0]), 4);
    }

    #[test]
    fn cleaning() {
        assert_eq!(clean_line("g0 x1.5 (comment) y2 ; tail").as_deref(), Some("G0X1.5Y2"));
        assert_eq!(clean_line("(only comment)"), None);
        assert_eq!(clean_line("   "), None);
        assert_eq!(clean_line("%"), None);
        assert_eq!(clean_line("$H").as_deref(), Some("$H"));
    }

    #[test]
    fn tool_change_detected() {
        let j = prepare("G21\nT2 M6\nM06 T3\nM60\nG0 X1").unwrap();
        assert_eq!(j[1].special, Special::ToolChange { tool: Some(2) });
        assert_eq!(j[1].text, "", "neither T nor M6 goes to the controller");
        assert_eq!(j[2].special, Special::ToolChange { tool: Some(3) });
        assert_eq!(j[3].special, Special::None); // M60 is not M6
        assert_eq!(j[4].src, 5);
    }

    #[test]
    fn big_tool_numbers_never_reach_grbl() {
        // Carbide Create: the tool is named on its own line, the change comes later.
        let j = prepare("G90\nT301\nS18000 M3\nM6\nG0 X1 T12").unwrap();
        assert!(j.iter().all(|l| !l.text.contains('T')), "{:?}", j.iter().map(|l| &l.text).collect::<Vec<_>>());
        assert_eq!(j[1].text, "");
        assert_eq!(j[3].special, Special::ToolChange { tool: Some(301) });
        assert_eq!(j[4].text, "G0X1");
    }

    #[test]
    fn too_long_refused() {
        let long = format!("G1 X{}", "1".repeat(90));
        assert!(prepare(&long).is_err());
    }

    #[test]
    fn preamble() {
        let j = prepare("G20 G90\nG54\nM3 S18000\nG0 X1 Y2\nG1 Z-0.1 F30\nG1 X3\nG1 X4").unwrap();
        let p = resume_preamble(&j, 6, -5.0, 1).unwrap();
        assert_eq!(p[0], "G20G90G94G54G17");
        assert!(p.contains(&"M3S18000".to_string()));
        assert!(p.contains(&"G0X3.0000Y2.0000".to_string()));
        assert!(p.contains(&"G1Z-0.1000F15.000".to_string()));
        assert!(p.iter().any(|l| l.starts_with("G53G0Z-0.19")));
    }

    #[test]
    fn preamble_goes_back_down_no_faster_than_the_file_plunges() {
        // Cuts at 2000, plunges at 300: half the cutting feed would be a 1000 mm/min plunge.
        let j = prepare("G21 G90\nM3 S18000\nG0 X0 Y0 Z5\nG1 Z-3 F300\nG1 X50 F2000\nY10\n").unwrap();
        let p = resume_preamble(&j, 6, -5.0, 1).unwrap();
        assert!(p.contains(&"G1Z-3.0000F300.000".to_string()), "{p:?}");
        assert_eq!(p.last().unwrap(), "F2000.000");
    }

    #[test]
    fn preamble_goes_down_as_slowly_as_a_slow_file_does() {
        let down = |t: &str, from: usize| {
            let p = resume_preamble(&prepare(t).unwrap(), from, -5.0, 1).unwrap();
            p.iter().find(|l| l.starts_with("G1Z")).cloned().unwrap_or_else(|| panic!("{p:?}"))
        };
        // Plunges at 10 mm/min. A ramp at 10 with no straight plunge. The same in inches.
        assert_eq!(down("G21 G90\nG0 X0 Y0 Z1\nG1 Z-1 F10\nG1 X50 F40\nY10\n", 5), "G1Z-1.0000F10.000");
        assert_eq!(down("G21 G90\nG0 X0 Y0 Z1\nG1 X5 Z-1 F10\nX50\nY10\n", 5), "G1Z-1.0000F10.000");
        assert_eq!(down("G20 G90\nG0 X0 Y0 Z0.1\nG1 Z-0.1 F0.5\nG1 X5 F2\nY1\n", 5), "G1Z-0.1000F0.500");
        // Half of a slow cutting feed would take minutes from the top, and the file goes faster.
        assert_eq!(down("G21 G90\nG0 X0 Y0 Z1\nG1 X5 Z-1 F40\nX50\nY10\n", 5), "G1Z-1.0000F25.400");
        // F is moves per minute with G93, and 0 is no feed at all.
        assert_eq!(down("G21 G90 G93\nG0 X0 Y0 Z1\nG1 X5 Z-1 F2\nX50 F2\nY10 F2\n", 5), "G1Z-1.0000F25.400");
        assert_eq!(down("G21 G90 G93\nG0 X0 Y0 Z1\nG1 X5 Z-1 F2\nG94\nX50 F900\n", 4), "G1Z-1.0000F250.000");
        assert_eq!(down("G21 G90 F0\nG0 X0 Y0 Z-1\nG1 X5 F900\n", 2), "G1Z-1.0000F250.000");
    }

    #[test]
    fn a_start_at_a_bit_change_stays_up_with_the_router_off() {
        let j = prepare("G21 G90\nM3 S18000 M8\nG0 X0 Y0\nG1 Z-1 F600\nG1 X20 F1500\nT102 M6\nM3 S20000\nG1 X30\n").unwrap();
        // One line earlier it is an ordinary restart.
        let p = resume_preamble(&j, 4, -5.0, 1).unwrap();
        assert!(p.contains(&"M3S18000".to_string()) && p.iter().any(|l| l.starts_with("G1Z-1")), "{p:?}");
        let p = resume_preamble(&j, 5, -5.0, 1).unwrap();
        assert_eq!(p, ["G21G90G94G54G17", "G53G0Z-5.0000", "M8", "G0X20.0000Y0.0000", "F1500.000"]);
        assert_eq!(height_at(&j, 5), Some(-1.0));
    }

    #[test]
    fn preamble_survives_a_change_of_units() {
        // Millimetres first, inches later: Y was last named in mm.
        let j = prepare("G21 G90\nG0 X10 Y50.8 Z5\nG20\nG1 Z-0.1 F20\nG1 X4\nX5\n").unwrap();
        let p = resume_preamble(&j, 5, -5.0, 1).unwrap();
        assert!(p[0].starts_with("G20"));
        assert!(p.contains(&"G0X4.0000Y2.0000".to_string()), "{p:?}");
    }

    #[test]
    fn preamble_refuses_a_file_that_moved_its_own_zero() {
        for shift in ["G92 X0 Y0", "G10 L20 P1 Z0", "G43.1 Z2"] {
            let j = prepare(&format!("G21 G90\nG0 X10 Y10\n{shift}\nG1 X20 F500\nX30\n")).unwrap();
            assert!(resume_preamble(&j, 4, -5.0, 1).unwrap_err().contains("line 3"), "{shift}");
            // Before that line nothing has shifted yet.
            assert!(resume_preamble(&j, 2, -5.0, 1).is_ok());
        }
    }

    #[test]
    fn a_restart_after_a_lift_stays_up() {
        // The file lifts to a machine height, then rapids over to the next pocket. Going back
        // down to the last depth first would drag the bit through the stock at rapid speed.
        for lift in ["G53 G0 Z-5", "G28 G91 Z0"] {
            let j = prepare(&format!("G21 G90\nM3 S18000\nG0 X0 Y0 Z5\nG1 Z-3 F300\nG1 X50 F2000\n{lift}\nG90\nG0 X100 Y100\nG0 Z2\nG1 Z-3 F300\n")).unwrap();
            let p = resume_preamble(&j, 7, -5.0, 1).unwrap();
            assert!(p.contains(&"G0X50.0000Y0.0000".to_string()), "{p:?}");
            assert!(!p.iter().any(|l| l.starts_with("G1")), "went back down after {lift}: {p:?}");
            // From a line inside the cut it still goes down to where the bit was.
            let p = resume_preamble(&j, 4, -5.0, 1).unwrap();
            assert!(p.contains(&"G1Z-3.0000F150.000".to_string()), "{p:?}");
        }
    }

    #[test]
    fn a_restart_runs_in_the_work_offset_that_was_picked() {
        let j = prepare("G21 G90\nG0 X0 Y0 Z5\nG1 Z-1 F300\nX10\nX20\n").unwrap();
        assert_eq!(resume_preamble(&j, 4, -5.0, 2).unwrap()[0], "G21G90G94G55G17");
        // Unless the file names its own.
        let j = prepare("G21 G90 G54\nG0 X0 Y0 Z5\nG1 Z-1 F300\nX10\nX20\n").unwrap();
        assert_eq!(resume_preamble(&j, 4, -5.0, 2).unwrap()[0], "G21G90G94G54G17");
        // A change of offset part way: the numbers from before it mean another place.
        let j = prepare("G21 G90\nG0 X0 Y0 Z5\nG55\nG0 Z5\nX10 Y10\n").unwrap();
        let p = resume_preamble(&j, 4, -5.0, 1).unwrap();
        assert!(p[0].contains("G55") && !p.iter().any(|l| l.starts_with("G0X") || l.starts_with("G1")), "{p:?}");
    }

    #[test]
    fn a_restart_is_refused_where_only_the_machine_knew_the_place() {
        let j = prepare("G21\nG91\nG0 X10 Y10\nG1 Z-1 F300\nX5\nY5\n").unwrap();
        let e = resume_preamble(&j, 4, -5.0, 1).unwrap_err();
        assert!(e.contains("line 5") && e.contains("carries on from where the bit was"), "{e}");
        // Before anything has moved there is nothing to know.
        assert!(resume_preamble(&j, 2, -5.0, 1).is_ok());
        // After a trip home the next line says where to go, so that is fine; one that only
        // names X is not.
        let j = prepare("G21 G90\nG0 X10 Y10\nG28\nG0 X5 Y5\nG1 Z-1 F300\n").unwrap();
        assert!(resume_preamble(&j, 3, -5.0, 1).is_ok());
        let j = prepare("G21 G90\nG0 X10 Y10\nG28\nG0 X5\nG1 Z-1 F300\n").unwrap();
        assert!(resume_preamble(&j, 3, -5.0, 1).is_err());
    }

    #[test]
    fn what_a_file_leaves_unsaid_is_said_first() {
        let open = |t: &str, wcs| opening_line(&prepare(t).unwrap(), wcs);
        assert_eq!(open("G0 X1 Y1\nG20 G91\n", 1).as_deref(), Some("G21G90G94G17G54"));
        assert_eq!(open("G21\nG90 G0 X1 Y1\n", 3).as_deref(), Some("G94G17G56"));
        assert_eq!(open("G20 G90 G94\nG17 G55\nG0 X1\n", 3), None);
        // Lines about other things don't end the search, and nor do settings.
        assert_eq!(open("$10=0\nM3 S1000\nG4 P1\nG20\nG0 Z1\n", 1).as_deref(), Some("G90G94G17G54"));
    }

    #[test]
    fn a_file_that_goes_on_from_where_it_was() {
        let leans = |t: &str| {
            let j = prepare(&format!("G21 G90\nG1 X5 Y5 F100\n{t}")).unwrap();
            leans_on_position(&j, 2)
        };
        assert!(!leans("M3 S1\nG0 Z5\nG0 X1 Y1\nG1 Z-1\n"));
        assert!(!leans("G53 G0 Z-5\nG0 X1 Y1\n"));
        assert!(!leans("M5\nM30\n"));
        assert!(leans("G0 X1\nG1 Z-1\n"));
        assert!(leans("G1 Z-1\n"));
        assert!(leans("X7 Y7\n"), "still in G1: that is a cut from where it was");
        assert!(leans("G91\nG0 X1 Y1\n"));
        assert!(leans("G2 X1 Y1 I1 J0\n"));
    }

    #[test]
    fn the_modes_said_again_after_a_bit_change() {
        let j = prepare("G20 G90\nG18\nG0 X1 Y1\nG1 Z-0.1 F30\nM6\nG0 X2 Y2\n").unwrap();
        assert_eq!(modes_line(&j, 4, 2), "G20G90G94G55G18F30.000");
        let j = prepare("G21\nG91\nM6\n").unwrap();
        assert_eq!(modes_line(&j, 2, 1), "G21G91G94G54G17");
        let j = prepare("G93\nG1 X1 F2\nM6\n").unwrap();
        assert_eq!(modes_line(&j, 2, 1), "G21G90G93G54G17");
        // Everything that goes out has to fit in a line.
        assert!(go_back_lines(&j, 2, 1, -5.0, [-1231.8765, -1231.8765, 12.3456]).iter().all(|l| l.len() <= MAX_LINE));
        // The way back is in work positions: also right for a zero set again with the new bit,
        // and all that a machine without home switches knows.
        let j = prepare("G20 G90\nM3 S18000\nG0 X1 Y2\nG1 Z-0.1 F30\nM6\nG1 X2\n").unwrap();
        assert_eq!(go_back_lines(&j, 5, 1, -5.0, [25.4, 50.8, -2.54]), ["G20G90G94G54G17", "G53G0Z-0.1969", "G0X1.0000Y2.0000", "M3S18000", "G4P3", "G1Z-0.1000F15.000", "G20G90G94G54G17F30.000"]);
    }

    #[test]
    fn how_high_a_lift_goes_on_a_machine_that_cannot_home() {
        let clear = |t: &str| (clear_height(&prepare(t).unwrap()) * 1e6).round() / 1e6;
        // The file moves around up there itself: like RouterCraft's own CAM, in inches, lifts done
        // with a feed, trips over done with a feed, lifts in G91.
        assert_eq!(clear("G21 G90\nG53 G0 Z-5\nG0 X10 Y10\nG0 Z12.7\nG1 Z-3 F300\nX50\nG0 Z12.7\nG53 G0 Z-5\n"), 12.7);
        assert_eq!(clear("G20 G90\nG0 Z0.5\nX1 Y1\nG1 Z-0.1 F20\nX2\nM30\n"), 12.7);
        assert_eq!(clear("G21 G90\nG0 Z5\nX1\nG1 Z-1 F200\nX20\nZ8 F900\nG0 X40\n"), 8.0);
        assert_eq!(clear("G21 G90\nG0 X0 Y0\nZ15\nZ5\nG1 Z1 F300\nZ-1\nX20\nZ5\nX40\nZ-1\nX60\nG0 Z15\n"), 15.0);
        assert_eq!(clear("G21 G90\nG0 Z5\nX1\nG1 Z-1 F200\nG91\nG0 Z10\nX5\n"), 9.0);
        // Nothing but cutting depths, with trips over in between at a height only G53 knows, or
        // a rapid along the bottom of a pocket.
        assert_eq!(clear("G21 G90\nG53 G0 Z-5\nG0 X10\nG1 Z-1 F300\nX50 F900\nG53 G0 Z-5\nG0 X10\nG1 Z-2 F300\nG0 X50\n"), 10.0);
        // A rapid down to just above the stock is no height to move around at.
        assert_eq!(clear("G21 G90\nG53 G0 Z-5\nG0 X10\nZ1\nG1 Z-1 F300\nX50\nG53 G0 Z-5\nG0 X0\n"), 11.0);
        // The zero is on the table: the depths are above it and still in an 18 mm board.
        assert_eq!(clear("G21 G90\nG53 G0 Z-5\nG0 X10\nG1 Z15 F300\nX50 F900\nG0 X10\nG1 Z12 F300\nX50\nG53 G0 Z-5\nG0 X0\n"), 25.0);
        // The same with holes: up a bit in the hole to clear the chips is not out of it.
        assert_eq!(clear("G21 G90\nG53 G0 Z-5\nG0 X10\nZ19\nG1 Z14 F300\nG0 Z15\nG1 Z9\nG53 G0 Z-5\nG0 X0\n"), 29.0);
        // It never says where it is.
        assert_eq!(clear("G21 G91\nG0 Z5\nG1 Z-8 F100\n"), 10.0);
        assert_eq!(clear("G21 G90\nG28 G91 Z0\nG90\nG1 X5 F100\n"), 10.0);
        assert_eq!(clear("G21 G90\nG0 X10\nM3 S1000\nG1 X50 F900\n"), 10.0);
    }

    #[test]
    fn nothing_that_grbl_acts_on_at_once_is_sent_inside_a_line() {
        // A long dash is E2 80 93 in UTF-8: 0x93 is "feed override +1%". A closing quote ends in
        // 0x9D (spindle -1%), and "!" is a feed hold.
        assert_eq!(clean_line("G1 X10 \u{2013} Y5\u{201d}").as_deref(), Some("G1X10Y5"));
        assert_eq!(clean_line("\u{feff}G21").as_deref(), Some("G21"));
        assert_eq!(clean_line("G0 X1!~? \u{18}").as_deref(), Some("G0X1"));
        assert_eq!(clean_line("\u{2013}\u{2013}"), None);
        for l in prepare("G21\nG1 X1 \u{201c}hi\u{201d} F100\n").unwrap() {
            assert!(l.text.is_ascii());
        }
    }
}
