//! A small G-code writer that remembers where the tool is, so it can skip repeated words and
//! do safe travel moves (lift, move over, come back down).

use crate::c2d::Tool;
use crate::geom::P;
use std::fmt::Write;

pub struct Writer {
    pub text: String,
    /// Current position in design coordinates (mm; Z 0 = top of stock).
    pos: [Option<f64>; 3],
    motion: i32,
    feed: f64,
    /// Safe height above the stock top for moves between cuts.
    pub safe_z: f64,
    /// Added to design X/Y/Z to get the numbers written (moves the program zero).
    pub shift: [f64; 3],
    /// The bit in the collet.
    pub tool: Option<Tool>,
    /// Every bit used so far with the T number it got in the file. Two different bits never
    /// share a number: without that there is no bit change between them, and the second one's
    /// cuts would be made with the first one.
    numbers: Vec<(Tool, i64)>,
    /// Numbers a bit that needs a new one must stay away from (the job's other bits).
    pub taken: Vec<i64>,
    /// What was said about bits that got another number than their own.
    pub notes: Vec<String>,
    pub rpm: f64,
    pub cut_mm: f64,
    /// The lowest point cut so far (design coordinates). Set it to 0 to start again.
    pub lowest: f64,
    /// Z is at the top of machine travel (`G53 G0 Z-5`) and hasn't come down since.
    at_top: bool,
}

fn f4(v: f64) -> String {
    let s = format!("{:.4}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" || s.is_empty() {
        "0".into()
    } else {
        s
    }
}

/// Text that is safe inside one G-code comment. A bracket would end the comment early and a
/// line break would start a line of code, so a toolpath's name could move the machine.
pub fn comment_text(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '(' => '[',
            ')' => ']',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl Writer {
    pub fn new(safe_z: f64, shift: [f64; 3]) -> Writer {
        Writer { text: String::new(), pos: [None; 3], motion: -1, feed: -1.0, safe_z, shift, tool: None, numbers: vec![], taken: vec![], notes: vec![], rpm: 0.0, cut_mm: 0.0, lowest: 0.0, at_top: false }
    }

    pub fn line(&mut self, s: &str) {
        self.text.push_str(s);
        self.text.push('\n');
    }

    pub fn comment(&mut self, s: &str) {
        self.line(&format!("({})", comment_text(s)));
    }

    fn mv(&mut self, g: i32, x: Option<f64>, y: Option<f64>, z: Option<f64>, f: Option<f64>) {
        let mut s = String::new();
        let mut any = false;
        let axes = [x, y, z];
        let mut moved = [false; 3];
        for i in 0..3 {
            if let Some(v) = axes[i] {
                let out = f4(v + self.shift[i]);
                let same = self.pos[i].map(|p| f4(p + self.shift[i]) == out).unwrap_or(false);
                if !same {
                    let _ = write!(s, "{}{}", ["X", "Y", "Z"][i], out);
                    moved[i] = true;
                    any = true;
                }
            }
        }
        if !any {
            return;
        }
        if g == 1 {
            let d: f64 = (0..3)
                .map(|i| match (axes[i], self.pos[i]) {
                    (Some(a), Some(b)) => (a - b) * (a - b),
                    _ => 0.0,
                })
                .sum::<f64>()
                .sqrt();
            self.cut_mm += d;
        }
        for i in 0..3 {
            if moved[i] {
                self.pos[i] = axes[i];
            }
        }
        if moved[2] {
            self.at_top = false;
            self.lowest = self.lowest.min(self.pos[2].unwrap_or(0.0));
        }
        let mut head = String::new();
        if g != self.motion {
            let _ = write!(head, "G{g}");
            self.motion = g;
        }
        if let (1, Some(f)) = (g, f) {
            if (f - self.feed).abs() > 0.05 {
                let _ = write!(s, "F{}", f4(f.max(1.0)));
                self.feed = f;
            }
        }
        self.line(&format!("{head}{s}"));
    }

    pub fn here(&self) -> Option<[f64; 3]> {
        Some([self.pos[0]?, self.pos[1]?, self.pos[2]?])
    }

    /// Z all the way up, in machine coordinates. The only safe "up" when the program can't know
    /// where the spindle is: at the start, and after a tool change.
    pub fn top(&mut self) {
        if !self.at_top {
            self.line("G53 G0 Z-5");
            self.at_top = true;
            self.motion = -1;
            self.pos[2] = None;
        }
    }

    /// The lines written since some point were thrown away: put the tool back to what it was
    /// then and assume nothing about position, so the next move starts from the top.
    pub fn forget(&mut self, tool: Option<Tool>, rpm: f64) {
        self.tool = tool;
        self.rpm = rpm;
        self.pos = [None; 3];
        self.at_top = false;
        self.motion = -1;
        self.feed = -1.0;
    }

    /// Lift to the safe height above the stock for a move between cuts. When the height isn't
    /// known (program start, after a tool change) the safe height could be far *below* the
    /// spindle, and the spindle could be anywhere, the BitSetter included. Going "to the safe
    /// height" there is a plunge (it once drove a bit into the BitSetter). So then: all
    /// the way up instead, and the first Z move down comes after the X/Y move.
    pub fn retract(&mut self) {
        let z = self.safe_z;
        match self.pos[2] {
            None => self.top(),
            Some(p) if p < z - 1e-6 => self.mv(0, None, None, Some(z), None),
            Some(_) => {}
        }
    }

    /// Go to `p` (x, y, z) from wherever the tool is: lift to safe height, move over, rapid down
    /// to `clear_z`, then feed down to the cut depth at the plunge rate.
    pub fn travel(&mut self, p: [f64; 3], clear_z: f64, plunge: f64) {
        if let Some(h) = self.here() {
            if (h[0] - p[0]).hypot(h[1] - p[1]) < 1e-4 {
                if h[2] > p[2] {
                    self.mv(1, None, None, Some(p[2]), Some(plunge));
                } else if h[2] < p[2] {
                    self.mv(0, None, None, Some(p[2]), None);
                }
                return;
            }
        }
        self.retract();
        self.mv(0, Some(p[0]), Some(p[1]), None, None);
        let clear = clear_z.min(self.safe_z);
        if clear > p[2] + 1e-6 {
            self.mv(0, None, None, Some(clear), None);
            self.mv(1, None, None, Some(p[2]), Some(plunge));
        } else {
            self.mv(0, None, None, Some(p[2]), None);
        }
    }

    pub fn cut(&mut self, p: [f64; 3], feed: f64, plunge: f64) {
        // Straight down is a plunge. "Straight" means to the precision the G-code is written in:
        // a position that prints the same isn't updated, so it can sit a hair off the target, and
        // a tab's edge is two points a hair apart. Both went down at the cutting feed before.
        let f = match self.here() {
            Some(h) if (h[0] - p[0]).hypot(h[1] - p[1]) < 1e-3 && p[2] < h[2] => plunge,
            _ => feed,
        };
        self.mv(1, Some(p[0]), Some(p[1]), Some(p[2]), Some(f));
    }

    /// Straight down (or up) at rapid speed in a hole this toolpath has already cut: only for
    /// places known to be empty, such as going back down a drilled hole after a peck.
    pub fn rapid_z(&mut self, z: f64) {
        self.mv(0, None, None, Some(z), None);
    }

    /// One arc (G2 clockwise, G3 counter-clockwise) from where the tool is to `p`, around
    /// `centre`. Z may change along the way (a helix).
    fn arc(&mut self, cw: bool, p: [f64; 3], centre: P, len: f64, feed: f64) {
        let Some(h) = self.here() else { return self.cut(p, feed, feed) };
        let g = if cw { 2 } else { 3 };
        let mut s = format!("G{g}X{}Y{}", f4(p[0] + self.shift[0]), f4(p[1] + self.shift[1]));
        if f4(p[2] + self.shift[2]) != f4(h[2] + self.shift[2]) {
            let _ = write!(s, "Z{}", f4(p[2] + self.shift[2]));
        }
        let _ = write!(s, "I{}J{}", f4(centre[0] - h[0]), f4(centre[1] - h[1]));
        if (feed - self.feed).abs() > 0.05 {
            let _ = write!(s, "F{}", f4(feed.max(1.0)));
            self.feed = feed;
        }
        self.motion = g;
        self.cut_mm += len.hypot(p[2] - h[2]);
        self.pos = [Some(p[0]), Some(p[1]), Some(p[2])];
        self.lowest = self.lowest.min(p[2]);
        self.line(&s);
    }

    /// Cut along `pts` from where the tool is. Runs of points that lie on a circle go out as
    /// one arc (G2/G3) instead of many short lines. A curve drawn as hundreds of tiny lines
    /// makes the controller run out of queued moves at speed, and the machine stutters.
    pub fn cut_path(&mut self, pts: &[[f64; 3]], feed: f64, plunge: f64) {
        self.path(pts, feed, plunge, false);
    }

    /// [`Writer::cut_path`] for a pass that ramps down into the material: every move that goes
    /// down is slowed so the bit never sinks faster than the plunge rate. A shallow ramp (2 or
    /// 3 degrees) still runs at the full feed; a steep one (20, 45 degrees) is close to a
    /// plunge and is fed like one.
    pub fn ramp_path(&mut self, pts: &[[f64; 3]], feed: f64, plunge: f64) {
        self.path(pts, feed, plunge, true);
    }

    fn path(&mut self, pts: &[[f64; 3]], feed: f64, plunge: f64, slow_descent: bool) {
        let down = |len: f64, drop: f64| if slow_descent { descent_feed(feed, plunge, len, drop) } else { feed };
        let Some(h) = self.here() else {
            for p in pts {
                self.cut(*p, feed, plunge);
            }
            return;
        };
        let mut all = Vec::with_capacity(pts.len() + 1);
        all.push(h);
        all.extend_from_slice(pts);
        let mut i = 0;
        while i + 1 < all.len() {
            let mut best: Option<(usize, ArcFit)> = None;
            let mut j = i + 3;
            while j < all.len() {
                match fit_arc(&all[i..=j]) {
                    Some(a) => best = Some((j, a)),
                    None => break,
                }
                j += 1;
            }
            match best {
                Some((j, a)) => {
                    self.arc(a.cw, all[j], a.centre, a.len, down(a.len, all[i][2] - all[j][2]));
                    i = j;
                }
                None => {
                    let (p, q) = (all[i], all[i + 1]);
                    self.cut(q, down((q[0] - p[0]).hypot(q[1] - p[1]), p[2] - q[2]), plunge);
                    i += 1;
                }
            }
        }
    }

    pub fn cut_xy(&mut self, p: P, z: f64, feed: f64, plunge: f64) {
        self.cut([p[0], p[1], z], feed, plunge);
    }

    /// The T number this bit goes by in the file: its own, or the first free one when another
    /// bit already has it.
    fn number_for(&mut self, tool: &Tool) -> i64 {
        if let Some((_, n)) = self.numbers.iter().find(|(t, _)| t.same_bit(tool)) {
            return *n;
        }
        let used = |me: &Writer, n: i64| me.numbers.iter().any(|(_, m)| *m == n);
        let mut n = tool.number;
        if used(self, n) {
            n = 1;
            while used(self, n) || self.taken.contains(&n) {
                n += 1;
            }
            self.notes.push(format!("Two different bits in this job have the number T{}. The {} is T{n} in this G-code, so the job stops for the change.", tool.number, tool.describe()));
        }
        self.numbers.push((tool.clone(), n));
        n
    }

    /// Every bit used so far with its T number in this file, in order of first use.
    pub fn bits(&self) -> Vec<(i64, Tool)> {
        self.numbers.iter().map(|(t, n)| (*n, t.clone())).collect()
    }

    /// Change tool if needed (M6 makes RouterCraft pause for the change) and set the spindle.
    pub fn use_tool(&mut self, tool: &Tool, rpm: f64) {
        if !self.tool.as_ref().is_some_and(|t| t.same_bit(tool)) {
            let number = self.number_for(tool);
            self.retract();
            if self.tool.is_some() {
                self.line("M5");
            }
            self.comment(&format!("Tool {number}: {}", tool.describe()));
            self.line(&format!("T{number} M6"));
            self.tool = Some(tool.clone());
            self.rpm = 0.0;
            self.motion = -1;
            self.pos = [None; 3];
            // Jogging and measuring are allowed during the change: assume nothing.
            self.at_top = false;
        }
        // A tool saved with no speed must still start the router: a cut without M3 drags the
        // stock out of the clamps.
        let rpm = if rpm > 0.5 { rpm } else { 18000.0 };
        if (rpm - self.rpm).abs() > 0.5 {
            self.line(&format!("M3 S{}", rpm.round() as i64));
            self.line("G4 P2");
            self.rpm = rpm;
        }
    }
}

/// The feed for a move that covers `len` mm sideways while going down `drop` mm, so its
/// downward speed stays at or under the plunge rate. Never above `feed`.
pub fn descent_feed(feed: f64, plunge: f64, len: f64, drop: f64) -> f64 {
    if drop > 1e-6 && plunge > 0.0 && plunge < feed {
        feed.min(plunge * len.hypot(drop) / drop)
    } else {
        feed
    }
}

struct ArcFit {
    centre: P,
    cw: bool,
    /// Length in the XY plane.
    len: f64,
}

/// How far a point of the path may sit from the fitted arc (mm).
const ARC_TOL: f64 = 0.005;

/// The arc through `pts` (first to last), if they all lie on one: at least 4 points, every
/// point within `ARC_TOL` of the circle, turning one way, under three quarters of a turn, and
/// with Z changing evenly along it (or not at all).
fn fit_arc(pts: &[[f64; 3]]) -> Option<ArcFit> {
    let n = pts.len();
    if n < 4 {
        return None;
    }
    let (a, b, c) = (pts[0], pts[n / 2], pts[n - 1]);
    // Circumcentre of a, b, c.
    let d = 2.0 * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
    if d.abs() < 1e-9 {
        return None;
    }
    let (a2, b2, c2) = (a[0] * a[0] + a[1] * a[1], b[0] * b[0] + b[1] * b[1], c[0] * c[0] + c[1] * c[1]);
    let cx = (a2 * (b[1] - c[1]) + b2 * (c[1] - a[1]) + c2 * (a[1] - b[1])) / d;
    let cy = (a2 * (c[0] - b[0]) + b2 * (a[0] - c[0]) + c2 * (b[0] - a[0])) / d;
    let r = (a[0] - cx).hypot(a[1] - cy);
    if !(0.2..=5000.0).contains(&r) {
        return None;
    }
    let ang = |p: &[f64; 3]| (p[1] - cy).atan2(p[0] - cx);
    let mut sweep = 0.0f64;
    let mut cum = vec![0.0f64];
    for w in pts.windows(2) {
        if ((w[1][0] - cx).hypot(w[1][1] - cy) - r).abs() > ARC_TOL {
            return None;
        }
        let mut da = ang(&w[1]) - ang(&w[0]);
        if da > std::f64::consts::PI {
            da -= std::f64::consts::TAU;
        } else if da < -std::f64::consts::PI {
            da += std::f64::consts::TAU;
        }
        // Each step turns the same way, and by a small enough angle that the chord stays
        // close to the arc.
        if da.abs() < 1e-9 || da.abs() > 0.8 || (sweep != 0.0 && da.signum() != sweep.signum()) {
            return None;
        }
        if r * (1.0 - (da / 2.0).cos()) > 4.0 * ARC_TOL {
            return None;
        }
        sweep += da;
        cum.push(sweep.abs() * r);
    }
    if sweep.abs() > 1.5 * std::f64::consts::PI {
        return None;
    }
    let total = *cum.last().unwrap();
    let (z0, z1) = (pts[0][2], pts[n - 1][2]);
    for (p, s) in pts.iter().zip(&cum) {
        if (p[2] - (z0 + (z1 - z0) * s / total)).abs() > 0.002 {
            return None;
        }
    }
    Some(ArcFit { centre: [cx, cy], cw: sweep < 0.0, len: total })
}
