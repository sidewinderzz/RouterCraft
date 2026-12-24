//! Three separate pieces of code follow a G-code program: the analyzer (what the screen draws
//! and checks), the travel guard (what may be sent) and the simulated controller (what the
//! machine does). Random programs go through all three, and they have to agree on where the bit
//! ends up. An axis the first two say they don't know is fine; a wrong place is not.

use gantry_core::guard::{Envelope, Guard, Table, Verdict};
use gantry_core::Transport;
use gantry_sim::{SimOptions, SimTransport};
use gantry_tools::gcode::{analyze, clean_line};
use std::time::{Duration, Instant};

/// Small repeatable random numbers.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len() as u64) as usize]
    }
}

struct Controller {
    t: SimTransport,
    text: String,
}

impl Controller {
    fn new() -> Self {
        let mut c = Controller {
            // Far from every limit, homing and soft limits off: only the arithmetic matters here.
            t: SimTransport::new(SimOptions { speed: 2000.0, homing_enabled: false, ..Default::default() }),
            text: String::new(),
        };
        c.until("Grbl");
        c.send("$10=0"); // report work positions
        for line in ["G10 L2 P1 X-600 Y-500 Z-70", "G10 L2 P2 X-300 Y-420 Z-60", "G10 L2 P3 X-450 Y-610 Z-75"] {
            assert_eq!(c.send(line), "ok");
        }
        c
    }
    /// Read until a line that starts with `want` (or an error); returns it.
    fn until(&mut self, want: &str) -> String {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            while let Some(i) = self.text.find("\r\n") {
                let line = self.text[..i].to_string();
                self.text.drain(..i + 2);
                if line.starts_with(want) || line.starts_with("error") || line.starts_with("ALARM") {
                    return line;
                }
            }
            assert!(Instant::now() < end, "no {want:?} from the simulator, only {:?}", self.text);
            let mut buf = [0u8; 512];
            let n = self.t.read(&mut buf, Duration::from_millis(20)).unwrap();
            self.text.push_str(std::str::from_utf8(&buf[..n]).unwrap());
        }
    }
    fn send(&mut self, line: &str) -> String {
        self.t.write_all(format!("{line}\n").as_bytes()).unwrap();
        self.until("ok")
    }
    /// The offsets table, from `$#` (which GRBL only answers standing still).
    fn offsets(&mut self) -> Table {
        self.place();
        let mut t = Table { wcs: [[0.0; 3]; 6], g28: [0.0; 3], g30: [0.0; 3], g92: [0.0; 3], tlo: 0.0 };
        self.t.write_all(b"$#\n").unwrap();
        loop {
            let l = self.until("");
            if l == "ok" {
                return t;
            }
            let Some((k, v)) = l.trim_matches(['[', ']']).split_once(':') else { continue };
            let n: Vec<f64> = v.split(',').filter_map(|x| x.parse().ok()).collect();
            match k {
                "TLO" => t.tlo = n[0],
                "G28" => t.g28 = [n[0], n[1], n[2]],
                "G30" => t.g30 = [n[0], n[1], n[2]],
                "G92" => t.g92 = [n[0], n[1], n[2]],
                "G54" | "G55" | "G56" | "G57" | "G58" | "G59" => t.wcs[k[2..].parse::<usize>().unwrap() - 4] = [n[0], n[1], n[2]],
                _ => {}
            }
        }
    }
    /// Work position and work offset once everything has run.
    fn place(&mut self) -> ([f64; 3], [f64; 3]) {
        self.send("G4 P0");
        let end = Instant::now() + Duration::from_secs(10);
        let (mut pos, mut wco, mut last) = (None, None, String::new());
        while pos.is_none() || wco.is_none() {
            assert!(Instant::now() < end, "never came to rest with an offset: {last}");
            self.t.write_all(b"?").unwrap();
            let s = self.until("<");
            last.clone_from(&s);
            if !s.starts_with("<Idle") {
                pos = None;
                continue;
            }
            let field = |k: &str| -> Option<[f64; 3]> {
                let v = s.trim_end_matches('>').split('|').find_map(|f| f.strip_prefix(k))?;
                let n: Vec<f64> = v.split(',').map(|x| x.parse().unwrap()).collect();
                Some([n[0], n[1], n[2]])
            };
            pos = field("WPos:");
            wco = field("WCO:").or(wco);
        }
        (pos.unwrap(), wco.unwrap())
    }
}

/// One program: modes said and left out, both units, both distance modes, three work offsets,
/// arcs in all planes, trips home, offsets set in the file, comments and odd spacing.
fn program(r: &mut Rng) -> Vec<String> {
    let mut out = vec![];
    if r.chance(80) {
        out.push(format!("{} {} G0 X{} Y{} Z{}", r.pick(&["G21", "G20"]), r.pick(&["G90", "G90 G54", "G90 G55"]), r.below(9), r.below(9), r.below(3)));
    }
    if r.chance(80) {
        out.push("F800".into());
    }
    for _ in 0..4 + r.below(14) {
        let mut l = String::new();
        if r.chance(12) {
            l += r.pick(&["G90 ", "G91 "]);
        }
        if r.chance(8) {
            l += r.pick(&["G20 ", "G21 "]);
        }
        if r.chance(6) {
            l += r.pick(&["G54 ", "G55 ", "G56 "]);
        }
        let n = |r: &mut Rng| format!("{}{}.{}", if r.chance(40) { "-" } else { "" }, r.below(6), r.below(1000));
        match r.below(20) {
            0 => l += r.pick(&["G53 G0 Z-5", "G53 G0 X-700 Y-600", "G28", "G28 G91 Z0", "G30 X0 Y0"]),
            1 => l += r.pick(&["G92 X1 Y2", "G92 Z0.5", "G92.1", "G10 L20 P0 X0", "G10 L20 P1 Y3", "G10 L2 P2 X-310", "G10 L20 P2 Z1"]),
            2 => l += r.pick(&["M30", "M2", "M3 S1000", "M5", "T3", "M8"]),
            3 => l += r.pick(&["(a comment X99)", "; X99", "%", "N20", "G17", "G4 P0", "F500", "G94"]),
            4 | 5 => {
                // A wide arc, so any end point is good for it. The plane's own axes both move.
                let (g, a, b) = [("G17", "X", "Y"), ("G18", "X", "Z"), ("G19", "Y", "Z")][r.below(3) as usize];
                l += &format!("{g} {} {a}{} {b}{} R9000 F600", r.pick(&["G2", "G3"]), n(r), n(r));
                l += "\nG1";
            }
            _ => {
                if r.chance(50) {
                    l += r.pick(&["G0 ", "G1 ", "g0 ", "G01", "G00 "]);
                }
                for a in ["X", "Y", "Z"] {
                    if r.chance(50) {
                        l += &format!("{a}{}{} ", if r.chance(10) { " " } else { "" }, n(r));
                    }
                }
                if r.chance(20) {
                    l += "(cut) F900";
                }
            }
        }
        out.extend(l.split('\n').map(str::to_string));
    }
    out
}

/// Take the position and the offsets from the controller, as the machine thread does once the
/// machine stands still.
fn sync(c: &mut Controller, g: &mut Guard) {
    let (w, o) = c.place();
    g.sync([w[0] + o[0], w[1] + o[1], w[2] + o[2]], o);
    g.set_table(Some(c.offsets()));
}

/// Compare the axes `g` says it knows with the controller's machine position.
fn agree(c: &mut Controller, g: &Guard, what: &str) -> usize {
    let (work, off) = c.place();
    let mut known = 0;
    for i in 0..3 {
        if let Some(p) = g.position()[i] {
            known += 1;
            assert!((p - work[i] - off[i]).abs() < 0.02, "axis {i}: {p}, the controller is at {} in {what}", work[i] + off[i]);
        }
    }
    known
}

#[test]
fn screen_guard_and_controller_agree_on_where_a_program_goes() {
    let env = Envelope { min: [-1e6; 3], max: [1e6; 3] };
    let (mut whole, mut drawn, mut checked, mut followed) = (0, 0, 0, 0);
    let mut r = Rng(20261224);
    for k in 0..150 {
        let text = program(&mut r);
        let mut c = Controller::new();
        // One guard checks every line, the other only follows along (the travel guard is off).
        let (mut on, mut off) = (Guard::default(), Guard::default());
        sync(&mut c, &mut on);
        sync(&mut c, &mut off);
        // Like a job: up to the first line the controller refuses.
        let mut ran = 0;
        let mut says = String::new();
        let mut passed = true;
        for l in &text {
            if let Some(clean) = clean_line(l) {
                // As in the machine thread: a line the guard can't check waits until the
                // machine is still and has said where it is.
                let mut v = on.check(&clean, &env);
                if v == Verdict::NeedSync {
                    sync(&mut c, &mut on);
                    v = on.check(&clean, &env);
                }
                // It would not have been sent, so from here on there is nothing to compare.
                passed &= matches!(v, Verdict::Ok);
                says = c.send(&clean);
                if says != "ok" {
                    break;
                }
                off.follow(&clean);
                if clean.contains("G10") || clean.contains("G92") {
                    let t = c.offsets();
                    on.set_table(Some(t));
                    off.set_table(Some(t));
                }
            }
            ran += 1;
        }
        let shown = text[..ran].join("\n");
        let what = |who: &str| format!("program {k}, {who}:\n{shown}");
        let (work, _) = c.place();
        let a = analyze("t.nc", &shown, 5000.0);
        for i in 0..3 {
            if let Some(p) = a.end[i] {
                drawn += 1;
                assert!((p - work[i]).abs() < 0.02, "axis {i}: drawn to {p}, the controller is at {} (stopped with {says:?}) in {}", work[i], what("the screen"));
            }
        }
        if ran < text.len() {
            continue;
        }
        whole += 1;
        // Then one more move, in whatever units, distance mode and offset the program left.
        followed += agree(&mut c, &off, &what("travel guard off"));
        sync(&mut c, &mut off);
        off.follow("G1X1Y2Z1F500");
        if passed {
            checked += agree(&mut c, &on, &what("travel guard on"));
            sync(&mut c, &mut on);
            assert_eq!(on.check("G1X1Y2Z1F500", &env), Verdict::Ok);
        }
        if c.send("G1X1Y2Z1F500") == "ok" {
            assert_eq!(agree(&mut c, &off, &what("one more move, travel guard off")), 3);
            if passed {
                assert_eq!(agree(&mut c, &on, &what("one more move, travel guard on")), 3);
            }
        }
    }
    // Most programs must really have run and been followed, or this test proves nothing.
    let n = format!("{whole} whole programs; axes known: {drawn} to the screen, {checked} to the guard, {followed} with it off");
    assert!(whole > 75 && drawn > 250 && checked > 100 && followed > 100, "{n}");
}
