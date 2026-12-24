//! Integration tests: talk to the simulator only through `gantry_core::Transport`, with the
//! real worker thread and wall-clock time, the way RouterCraft's machine thread will.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use gantry_core::Transport;
use gantry_sim::{SimOptions, SimStatsHandle, SimTransport, PLANNER_BLOCKS, RX_BUFFER_SIZE};

const TIMEOUT: Duration = Duration::from_secs(5);

/// A minimal host: splits output into lines and keeps lines it was not looking for.
struct Host {
    t: SimTransport,
    stats: SimStatsHandle,
    partial: Vec<u8>,
    lines: VecDeque<String>,
}

impl Host {
    fn new(opts: SimOptions) -> Self {
        let t = SimTransport::new(opts);
        let stats = t.stats_handle();
        Host {
            t,
            stats,
            partial: Vec::new(),
            lines: VecDeque::new(),
        }
    }

    /// Fast, homing disabled, already Idle with the banner consumed.
    fn idle(speed: f64) -> Self {
        let mut h = Host::new(SimOptions {
            speed,
            homing_enabled: false,
            ..SimOptions::default()
        });
        h.expect_line(|l| l.starts_with("Grbl 1.1h"));
        h
    }

    /// Read once (up to `timeout`) and split complete lines into the queue.
    fn poll(&mut self, timeout: Duration) {
        let mut buf = [0u8; 512];
        let n = self.t.read(&mut buf, timeout).expect("link up");
        self.partial.extend_from_slice(&buf[..n]);
        while let Some(i) = self.partial.windows(2).position(|w| w == b"\r\n") {
            let line: Vec<u8> = self.partial.drain(..i + 2).collect();
            let line = String::from_utf8(line[..i].to_vec()).unwrap();
            if !line.is_empty() {
                self.lines.push_back(line);
            }
        }
    }

    /// Next line (queued or newly read), or None after `timeout`.
    fn next_line(&mut self, timeout: Duration) -> Option<String> {
        let end = Instant::now() + timeout;
        loop {
            if let Some(l) = self.lines.pop_front() {
                return Some(l);
            }
            let now = Instant::now();
            if now >= end {
                return None;
            }
            self.poll(end - now);
        }
    }

    /// Wait for a line matching `pred`; other lines stay queued. Panics on timeout.
    fn expect_line(&mut self, pred: impl Fn(&str) -> bool) -> String {
        let end = Instant::now() + TIMEOUT;
        loop {
            if let Some(i) = self.lines.iter().position(|l| pred(l)) {
                return self.lines.remove(i).unwrap();
            }
            assert!(
                Instant::now() < end,
                "line not found; queued: {:?}",
                self.lines
            );
            self.poll(Duration::from_millis(20));
        }
    }

    fn write(&mut self, data: &[u8]) {
        self.t.write_all(data).expect("write");
    }

    /// Send one line and collect everything up to its `ok`/`error:`.
    fn cmd(&mut self, line: &str) -> Vec<String> {
        self.write(format!("{line}\n").as_bytes());
        let mut out = Vec::new();
        loop {
            let l = self
                .next_line(TIMEOUT)
                .unwrap_or_else(|| panic!("no answer to {line}: {out:?}"));
            if l.starts_with('<') {
                continue; // a status report requested elsewhere
            }
            let done = l == "ok" || l.starts_with("error:");
            out.push(l);
            if done {
                return out;
            }
        }
    }

    /// Ask for a status report and parse it.
    fn status(&mut self) -> Status {
        self.write(b"?");
        Status::parse(&self.expect_line(|l| l.starts_with('<')))
    }

    fn wait_state(&mut self, state: &str) -> Status {
        let end = Instant::now() + TIMEOUT;
        loop {
            let s = self.status();
            if s.state == state {
                return s;
            }
            assert!(
                Instant::now() < end,
                "never reached {state}, last {}",
                s.raw
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[derive(Debug)]
struct Status {
    raw: String,
    state: String,
    mpos: [f64; 3],
    wco: Option<[f64; 3]>,
    bf: (usize, usize),
}

impl Status {
    fn parse(raw: &str) -> Status {
        let body = raw.trim_start_matches('<').trim_end_matches('>');
        let mut fields = body.split('|');
        let state = fields.next().unwrap().to_string();
        let xyz = |v: &str| {
            let n: Vec<f64> = v.split(',').map(|x| x.parse().unwrap()).collect();
            [n[0], n[1], n[2]]
        };
        let (mut mpos, mut wco, mut bf) = ([0.0; 3], None, (0, 0));
        for f in fields {
            let (k, v) = f.split_once(':').unwrap();
            match k {
                "MPos" => mpos = xyz(v),
                "WCO" => wco = Some(xyz(v)),
                "Bf" => {
                    let (a, b) = v.split_once(',').unwrap();
                    bf = (a.parse().unwrap(), b.parse().unwrap());
                }
                _ => {}
            }
        }
        Status {
            raw: raw.to_string(),
            state,
            mpos,
            wco,
            bf,
        }
    }
}

fn approx(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn startup_banner_then_alarm_lock() {
    let mut h = Host::new(SimOptions {
        speed: 50.0,
        ..SimOptions::default()
    });
    assert_eq!(
        h.next_line(TIMEOUT).as_deref(),
        Some("Grbl 1.1h ['$' for help]")
    );
    assert_eq!(
        h.next_line(TIMEOUT).as_deref(),
        Some("[MSG:'$H'|'$X' to unlock]")
    );
    assert_eq!(h.status().state, "Alarm");
    assert_eq!(h.t.name(), "Simulator");
    // G-code is locked out; $ commands still work.
    assert_eq!(h.cmd("G0 X-1"), vec!["error:9"]);
    assert_eq!(h.cmd("$J=G91 X-1 F100"), vec!["error:8"]);
    assert_eq!(
        h.cmd("$I"),
        vec!["[VER:1.1h.20190825:]", "[OPT:VL,15,128]", "ok"]
    );
}

#[test]
fn unlock_with_x() {
    let mut h = Host::new(SimOptions {
        speed: 50.0,
        ..SimOptions::default()
    });
    h.expect_line(|l| l.contains("unlock"));
    h.lines.clear(); // the banner
    assert_eq!(h.cmd("$X"), vec!["[MSG:Caution: Unlocked]", "ok"]);
    assert_eq!(h.status().state, "Idle");
    assert_eq!(h.cmd("G0 X-1"), vec!["ok"]);
}

#[test]
fn homing_unlocks_and_ends_at_pulloff() {
    let mut h = Host::new(SimOptions {
        speed: 50.0,
        ..SimOptions::default()
    });
    h.expect_line(|l| l.contains("unlock"));
    let t = std::time::Instant::now();
    h.write(b"$H\n");
    // Homing takes 2 s simulated = 40 ms here. GRBL has no time for questions until it is done:
    // the one answer still says Home, and comes together with the "ok".
    assert_eq!(h.status().state, "Home");
    assert!(t.elapsed().as_millis() >= 35, "answered while homing");
    assert_eq!(h.expect_line(|l| l == "ok" || l.starts_with("error")), "ok");
    let s = h.status();
    assert_eq!(s.state, "Idle");
    assert_eq!(s.mpos, [-1.0, -1.0, -1.0]);
}

#[test]
fn settings_dump_is_parseable() {
    let mut h = Host::idle(50.0);
    let out = h.cmd("$$");
    assert_eq!(out.last().unwrap(), "ok");
    let mut keys = Vec::new();
    for line in &out[..out.len() - 1] {
        let (k, v) = line
            .split_once('=')
            .unwrap_or_else(|| panic!("bad line {line}"));
        let n: u32 = k.strip_prefix('$').unwrap().parse().unwrap();
        let _: f64 = v.parse().unwrap_or_else(|_| panic!("bad value {line}"));
        keys.push(n);
    }
    for want in [
        0, 1, 2, 3, 4, 5, 6, 10, 11, 12, 13, 20, 21, 22, 23, 24, 25, 26, 27, 30, 31, 32, 100, 101,
        102, 110, 111, 112, 120, 121, 122, 130, 131, 132,
    ] {
        assert!(keys.contains(&want), "missing ${want}");
    }
    // Writing a setting shows up in the next dump.
    assert_eq!(h.cmd("$110=4000"), vec!["ok"]);
    assert!(h.cmd("$$").contains(&"$110=4000.000".to_string()));
    assert_eq!(h.cmd("$999=1"), vec!["error:3"]);
}

#[test]
fn offsets_and_modal_reports() {
    let mut h = Host::idle(50.0);
    let out = h.cmd("$#");
    assert_eq!(out[0], "[G54:0.000,0.000,0.000]");
    assert_eq!(out[5], "[G59:0.000,0.000,0.000]");
    assert_eq!(
        &out[6..],
        [
            "[G28:0.000,0.000,0.000]",
            "[G30:0.000,0.000,0.000]",
            "[G92:0.000,0.000,0.000]",
            "[TLO:0.000]",
            "[PRB:0.000,0.000,0.000:0]",
            "ok"
        ]
    );
    assert_eq!(
        h.cmd("$G"),
        vec!["[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]", "ok"]
    );
}

/// A sender doing naive character counting (sum of unacked line lengths <= 127) must never
/// overflow, and every line must get exactly one ok.
#[test]
fn character_counting_stream_never_overflows() {
    let mut h = Host::idle(100.0);
    let program: Vec<String> = (0..200)
        .map(|i| {
            let x = -((i % 20) as f64) * 2.5 - 1.0;
            let y = -((i / 20) as f64) * 3.0 - 1.0;
            format!("G1 X{x:.3} Y{y:.3} F{}", 3000 + (i % 7) * 100)
        })
        .collect();
    let mut inflight: VecDeque<usize> = VecDeque::new();
    let mut used = 0;
    let mut next = 0;
    let mut oks = 0;
    let mut saw_full_planner = false;
    let end = Instant::now() + Duration::from_secs(20);
    while oks < program.len() {
        assert!(Instant::now() < end, "stream stalled at {oks} oks");
        // Send as much as fits.
        while next < program.len() && used + program[next].len() < RX_BUFFER_SIZE - 1 {
            let line = format!("{}\n", program[next]);
            h.write(line.as_bytes());
            used += line.len();
            inflight.push_back(line.len());
            next += 1;
        }
        if next % 10 == 0 {
            saw_full_planner |= h.status().bf.0 == 0;
        }
        match h.next_line(Duration::from_millis(200)) {
            Some(l) if l == "ok" => {
                oks += 1;
                used -= inflight.pop_front().expect("ok without a line");
            }
            Some(l) if l.starts_with('<') => {}
            Some(l) => panic!("unexpected {l}"),
            None => {}
        }
    }
    let stats = h.stats.get();
    assert_eq!(stats.rx_overflows, 0);
    assert_eq!(stats.lines_received, 200);
    assert!(stats.max_rx_used < RX_BUFFER_SIZE);
    assert!(
        stats.max_rx_used > 60,
        "the buffer was actually used: {}",
        stats.max_rx_used
    );
    assert!(
        saw_full_planner,
        "planner should have filled up (delayed oks)"
    );
    // No stray oks later.
    let s = h.wait_state("Idle");
    assert_eq!(s.bf, (PLANNER_BLOCKS, RX_BUFFER_SIZE));
    assert!(h.lines.iter().all(|l| l != "ok"));
}

#[test]
fn blasting_300_bytes_overflows() {
    let mut h = Host::idle(20.0);
    let mut data = Vec::new();
    while data.len() < 300 {
        data.extend_from_slice(b"G1 X-10 Y-10 F100\n");
    }
    h.write(&data);
    let stats = h.stats.get();
    assert!(stats.rx_overflows > 0, "{stats:?}");
    assert_eq!(stats.max_rx_used, RX_BUFFER_SIZE);
}

#[test]
fn feed_hold_freezes_and_resume_continues() {
    let mut h = Host::idle(20.0);
    // 100 mm at 300 mm/min x20 = 1 s of wall time.
    assert_eq!(h.cmd("G1 X-100 F300"), vec!["ok"]);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(h.status().state, "Run");
    h.write(b"!");
    let held = h.status();
    assert_eq!(held.state, "Hold:0");
    std::thread::sleep(Duration::from_millis(150));
    let later = h.status();
    assert_eq!(later.state, "Hold:0");
    assert_eq!(held.mpos, later.mpos, "no motion during hold");
    assert!(held.mpos[0] < -1.0 && held.mpos[0] > -99.0);
    h.write(b"~");
    let s = h.status();
    assert_eq!(s.state, "Run");
    std::thread::sleep(Duration::from_millis(50));
    assert!(h.status().mpos[0] < later.mpos[0], "moving again");
    let s = h.wait_state("Idle");
    assert!(approx(s.mpos[0], -100.0));
}

#[test]
fn realtime_bytes_work_mid_line() {
    let mut h = Host::idle(50.0);
    // A status request in the middle of a line is answered at once and not part of the line.
    h.write(b"G0 X-");
    h.write(b"?");
    let st = h.expect_line(|l| l.starts_with('<'));
    assert!(st.contains("|Bf:15,123|"), "5 bytes waiting in RX: {st}");
    h.write(b"5\n");
    assert_eq!(h.expect_line(|l| l == "ok" || l.starts_with("error")), "ok");
    assert!(approx(h.wait_state("Idle").mpos[0], -5.0));
}

#[test]
fn soft_reset_flushes_and_alarms_when_moving() {
    let mut h = Host::idle(20.0);
    // Queue more than the planner holds so some lines wait in the RX buffer.
    // Fill the 15-block planner (each block takes ~1 s of wall time), then queue three more
    // lines that must wait: one blocked on planner space, two still in the RX buffer.
    for i in 1..=PLANNER_BLOCKS {
        assert_eq!(h.cmd(&format!("G1 X-{} F300", i * 100)), vec!["ok"]);
    }
    h.write(b"G1 X-1 F300\nG1 X-2 F300\nG1 X-3 F300\n");
    std::thread::sleep(Duration::from_millis(30));
    let busy = h.status();
    assert_eq!(busy.state, "Run");
    assert_eq!(busy.bf.0, 0, "planner full: {}", busy.raw);
    assert!(
        busy.bf.1 < RX_BUFFER_SIZE,
        "lines waiting in RX: {}",
        busy.raw
    );
    h.write(&[0x18]);
    h.expect_line(|l| l.starts_with("Grbl 1.1h"));
    h.expect_line(|l| l.contains("unlock"));
    let before: Vec<String> = h.lines.drain(..).collect();
    assert_eq!(before, vec!["ALARM:3"], "the waiting lines are never acked");
    let s = h.status();
    assert_eq!(s.state, "Alarm");
    assert_eq!(
        s.bf,
        (PLANNER_BLOCKS, RX_BUFFER_SIZE),
        "planner and RX flushed"
    );
    // Nothing that was queued runs or gets acked afterwards.
    std::thread::sleep(Duration::from_millis(100));
    h.poll(Duration::from_millis(10));
    assert!(h.lines.iter().all(|l| l != "ok"), "{:?}", h.lines);
    assert_eq!(h.status().mpos, s.mpos);

    // Reset while idle keeps the position and does not alarm.
    h.cmd("$X");
    h.write(&[0x18]);
    h.expect_line(|l| l.starts_with("Grbl 1.1h"));
    let s2 = h.status();
    assert_eq!(s2.state, "Idle");
    assert_eq!(s2.mpos, s.mpos);
}

#[test]
fn jog_then_cancel() {
    let mut h = Host::idle(20.0);
    assert_eq!(h.cmd("$J=G91 X-500 F1000"), vec!["ok"]);
    std::thread::sleep(Duration::from_millis(50));
    let s = h.status();
    assert_eq!(s.state, "Jog");
    // G-code is refused while jogging.
    assert_eq!(h.cmd("G0 X0"), vec!["error:9"]);
    h.write(&[0x85]);
    let a = h.status();
    assert_eq!(a.state, "Idle");
    assert!(a.mpos[0] < 0.0 && a.mpos[0] > -500.0);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(h.status().mpos, a.mpos, "stopped");
    // Invalid jogs.
    assert_eq!(h.cmd("$J=G91 X-1"), vec!["error:22"]);
    assert_eq!(h.cmd("$J=G1 X-1 F100"), vec!["error:16"]);
    // Absolute machine jog lands exactly.
    h.cmd("$J=G90 G53 X-10 Y-20 F5000");
    let s = h.wait_state("Idle");
    assert!(approx(s.mpos[0], -10.0) && approx(s.mpos[1], -20.0));
}

#[test]
fn g10_l20_zeroes_work_position_and_reports_wco() {
    let mut h = Host::idle(50.0);
    h.cmd("G0 X-100 Y-200 Z-30");
    h.wait_state("Idle");
    // Use up the "first report has WCO" so we see it appear because it changed.
    h.status();
    let no_wco = h.status();
    assert!(no_wco.wco.is_none(), "{}", no_wco.raw);
    assert_eq!(h.cmd("G10 L20 P0 X0 Y0 Z0"), vec!["ok"]);
    let s = h.status();
    let wco = s.wco.expect("WCO appears when it changed");
    assert_eq!(wco, [-100.0, -200.0, -30.0]);
    let wpos: Vec<f64> = (0..3).map(|a| s.mpos[a] - wco[a]).collect();
    assert_eq!(wpos, vec![0.0, 0.0, 0.0]);
    assert_eq!(h.cmd("$#")[0], "[G54:-100.000,-200.000,-30.000]");
    // Work moves are now relative to the new zero.
    h.cmd("G0 X10");
    assert!(approx(h.wait_state("Idle").mpos[0], -90.0));
}

#[test]
fn probing_reports_prb() {
    let mut h = Host::idle(50.0);
    h.cmd("G0 Z-60");
    h.wait_state("Idle");
    let out = h.cmd("G38.2 Z-100 F300");
    assert_eq!(out, vec!["[PRB:0.000,0.000,-80.000:1]", "ok"]);
    let s = h.status();
    assert!(approx(s.mpos[2], -80.0));
    assert!(s.raw.contains("|Pn:P"));
    assert_eq!(h.cmd("$#")[10], "[PRB:0.000,0.000,-80.000:1]");
    // Back off, then a probe that misses: ALARM:5 and the lock.
    h.cmd("G0 Z-60");
    h.wait_state("Idle");
    let out = h.cmd("G38.2 Z-70 F300");
    assert_eq!(out, vec!["ALARM:5", "[PRB:0.000,0.000,-80.000:0]", "ok"]);
    assert_eq!(h.status().state, "Alarm");
    assert_eq!(h.cmd("G0 Z-60"), vec!["error:9"]);
}

#[test]
fn error_injection_on_nth_gcode_line() {
    let mut h = Host::new(SimOptions {
        speed: 50.0,
        homing_enabled: false,
        error_on_line: Some(3),
        ..SimOptions::default()
    });
    h.expect_line(|l| l.starts_with("Grbl"));
    assert_eq!(h.cmd("G21"), vec!["ok"]);
    assert_eq!(h.cmd("$G").last().unwrap(), "ok"); // $ lines are not counted
    assert_eq!(h.cmd("G90"), vec!["ok"]);
    assert_eq!(h.cmd("G0 X-1"), vec!["error:20"]);
    assert_eq!(h.cmd("G0 X-1"), vec!["ok"]);
}

#[test]
fn disconnect_injection() {
    let mut h = Host::new(SimOptions {
        speed: 50.0,
        homing_enabled: false,
        disconnect_after_lines: Some(2),
        ..SimOptions::default()
    });
    h.expect_line(|l| l.starts_with("Grbl"));
    assert_eq!(h.cmd("G21"), vec!["ok"]);
    h.write(b"G90\n");
    let mut buf = [0u8; 64];
    assert!(h.t.read(&mut buf, Duration::from_millis(50)).is_err());
    assert!(h.t.write_all(b"?").is_err());
}

#[test]
fn m6_and_other_errors() {
    let mut h = Host::idle(50.0);
    assert_eq!(h.cmd("M6 T2"), vec!["error:20"]);
    assert_eq!(h.cmd("G1 X-5"), vec!["error:22"]);
    assert_eq!(h.cmd("G0 X-1 X-2"), vec!["error:25"]);
    assert_eq!(h.cmd("$H"), vec!["error:5"], "homing disabled");
    assert_eq!(h.status().mpos, [0.0; 3]);
}

#[test]
fn read_times_out_with_zero() {
    let mut h = Host::idle(50.0);
    let mut buf = [0u8; 64];
    let start = Instant::now();
    assert_eq!(h.t.read(&mut buf, Duration::from_millis(30)).unwrap(), 0);
    let took = start.elapsed();
    assert!(
        took >= Duration::from_millis(25) && took < Duration::from_millis(500),
        "{took:?}"
    );
}

#[test]
fn status_cadence_and_overrides() {
    let mut h = Host::idle(50.0);
    let first = h.status();
    assert!(
        first.raw.contains("|WCO:") && first.raw.contains("|Ov:100,100,100"),
        "{}",
        first.raw
    );
    assert!(first
        .raw
        .starts_with("<Idle|MPos:0.000,0.000,0.000|Bf:15,128|FS:0,0|"));
    let second = h.status();
    assert!(
        !second.raw.contains("WCO") && !second.raw.contains("Ov"),
        "{}",
        second.raw
    );
    h.write(&[0x91]);
    assert!(h.status().raw.contains("|Ov:110,100,100"));
    h.cmd("M3 S10000");
    h.write(&[0x96, 0x9B]);
    let s = h.status();
    assert!(s.raw.contains("|FS:0,9000|"), "{}", s.raw);
    assert!(s.raw.contains("|Ov:110,50,90|A:S"), "{}", s.raw);
}

#[test]
fn feed_hold_from_idle_and_m0_pause() {
    let mut h = Host::idle(50.0);
    h.write(b"!");
    assert_eq!(h.status().state, "Hold:0");
    h.write(b"~");
    assert_eq!(h.status().state, "Idle");
    h.write(b"G0 X-2\nM0\nG0 X-4\n");
    assert_eq!(h.expect_line(|l| l == "ok"), "ok");
    assert_eq!(h.wait_state("Hold:0").state, "Hold:0");
    std::thread::sleep(Duration::from_millis(50));
    h.poll(Duration::from_millis(5));
    assert!(
        h.lines.iter().all(|l| l != "ok"),
        "M0 has not been acked yet"
    );
    h.write(b"~");
    h.expect_line(|l| l == "ok");
    h.expect_line(|l| l == "ok");
    assert!(approx(h.wait_state("Idle").mpos[0], -4.0));
}
