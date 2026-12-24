//! What the end-to-end tests share: gantry-core's machine thread wired to the simulator.
#![allow(dead_code)]

use gantry_core::events::JobEvent;
use gantry_core::{Event, Machine, MachineConfig, Transport};
use gantry_sim::{SimOptions, SimTransport};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Rig {
    pub m: Machine,
    pub events: Arc<Mutex<Vec<Event>>>,
    pub stats: gantry_sim::SimStatsHandle,
    /// Status reports received so far.
    pub reports: Arc<std::sync::atomic::AtomicUsize>,
}

/// Sees every line on its way to the controller. `Some(answer)`: the line never gets there and
/// this comes back instead.
pub type Hook = Box<dyn FnMut(&str) -> Option<String> + Send>;

/// The simulator, keeping a copy of every byte sent to it.
pub struct Rec {
    inner: SimTransport,
    log: Arc<Mutex<Vec<u8>>>,
    hook: Option<Hook>,
    answers: Vec<u8>,
}
impl Transport for Rec {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        if !self.answers.is_empty() {
            let n = buf.len().min(self.answers.len());
            buf[..n].copy_from_slice(&self.answers[..n]);
            self.answers.drain(..n);
            return Ok(n);
        }
        self.inner.read(buf, timeout)
    }
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.log.lock().unwrap().extend_from_slice(data);
        if let (Some(h), Some(b'\n')) = (&mut self.hook, data.last()) {
            if let Some(answer) = h(String::from_utf8_lossy(data).trim()) {
                self.answers.extend_from_slice(answer.as_bytes());
                return Ok(());
            }
        }
        self.inner.write_all(data)
    }
    fn name(&self) -> String {
        self.inner.name()
    }
}

pub fn rig(opts: SimOptions) -> Rig {
    rig_rec(opts).0
}

pub fn rig_rec(opts: SimOptions) -> (Rig, Arc<Mutex<Vec<u8>>>) {
    rig_hook(opts, None)
}

pub fn rig_hook(opts: SimOptions, hook: Option<Hook>) -> (Rig, Arc<Mutex<Vec<u8>>>) {
    let sim = SimTransport::new(opts);
    let stats = sim.stats_handle();
    let log: Arc<Mutex<Vec<u8>>> = Default::default();
    let r = rig_on(Box::new(Rec { inner: sim, log: log.clone(), hook, answers: vec![] }), stats);
    (r, log)
}

/// The machine thread, connected over `t`.
pub fn rig_on(t: Box<dyn Transport>, stats: gantry_sim::SimStatsHandle) -> Rig {
    let events: Arc<Mutex<Vec<Event>>> = Default::default();
    let ev2 = events.clone();
    let reports: Arc<std::sync::atomic::AtomicUsize> = Default::default();
    let n = reports.clone();
    let m = Machine::spawn(
        MachineConfig::default(),
        Arc::new(move |e| {
            let status = matches!(e, Event::Status { .. });
            ev2.lock().unwrap().push(e);
            if status {
                n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }),
    );
    m.connect(t).unwrap();
    let r = Rig { m, events, stats, reports };
    r.wait("connected", |e| matches!(e, Event::Connection { state: "connected", .. }));
    r
}

pub fn fast() -> SimOptions {
    SimOptions { speed: 50.0, ..SimOptions::default() }
}

impl Rig {
    pub fn wait(&self, what: &str, pred: impl Fn(&Event) -> bool) -> Event {
        let t0 = Instant::now();
        let mut seen = 0;
        loop {
            {
                let ev = self.events.lock().unwrap();
                for e in &ev[seen..] {
                    if pred(e) {
                        return e.clone();
                    }
                }
                seen = ev.len();
            }
            if t0.elapsed() > Duration::from_secs(20) {
                let ev = self.events.lock().unwrap();
                let tail: Vec<String> = ev.iter().rev().take(15).map(|e| format!("{e:?}")).collect();
                panic!("timed out waiting for {what}; last events:\n{}", tail.join("\n"));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    pub fn wait_job(&self, state: &'static str) -> JobEvent {
        match self.wait(state, |e| matches!(e, Event::Job(j) if j.state == state)) {
            Event::Job(j) => j,
            _ => unreachable!(),
        }
    }
    pub fn wait_state(&self, s: &str) {
        self.wait(s, |e| matches!(e, Event::Status { state, .. } if state == s));
    }
    pub fn unlock(&self) {
        self.wait_state("Alarm");
        // Wait for the startup queries to finish so the unlock isn't queued behind them.
        std::thread::sleep(Duration::from_millis(200));
        self.m.send_line("$H").unwrap();
        self.wait("homed", |e| matches!(e, Event::Safety { homed: true, .. }));
        self.wait_state("Idle");
        // Work zero in the middle of the bed, 50 mm down, so test jobs fit inside travel.
        self.m.send_lines(vec!["G53G0Z-50".into(), "G53G0X-600Y-600".into(), "G10L20P1X0Y0Z0".into()], "zero").unwrap();
        let t0 = Instant::now();
        while self.m.snapshot().block_running || self.m.snapshot().mpos[0] > -599.0 {
            assert!(t0.elapsed() < Duration::from_secs(20), "zeroing timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
        // RouterCraft reads the offsets and the modes back after a macro, in either order. The tests
        // start when both are in: a question still to come would go out in the middle of one.
        let read_back = || {
            let ev = self.events.lock().unwrap();
            let end = ev.iter().rposition(|e| matches!(e, Event::Console { text, .. } if text == "zero finished"));
            end.is_some_and(|i| ev[i..].iter().any(|e| matches!(e, Event::Offsets { .. })) && ev[i..].iter().any(|e| matches!(e, Event::Modal { .. })))
        };
        while !read_back() {
            assert!(t0.elapsed() < Duration::from_secs(20), "the offsets and modes were not read back");
            std::thread::sleep(Duration::from_millis(10));
        }
        self.wait_state("Idle");
        std::thread::sleep(Duration::from_millis(300));
    }
    pub fn clear(&self) {
        self.events.lock().unwrap().clear();
    }
    pub fn alarms(&self) -> Vec<u32> {
        self.events.lock().unwrap().iter().filter_map(|e| if let Event::Alarm { code, .. } = e { Some(*code) } else { None }).collect()
    }
}

/// Plays the UI's part while a key or button is held: `jog_alive` every 100 ms until dropped.
pub struct KeepAlive {
    stop: Arc<std::sync::atomic::AtomicBool>,
    t: Option<std::thread::JoinHandle<()>>,
}
impl KeepAlive {
    pub fn new(m: &Machine, seq: Option<u64>) -> Self {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (m, s2) = (m.clone(), stop.clone());
        let t = std::thread::spawn(move || {
            while !s2.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = m.jog_alive(seq);
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        KeepAlive { stop, t: Some(t) }
    }
}
impl Drop for KeepAlive {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.t.take() {
            let _ = t.join();
        }
    }
}

pub fn program(n: usize) -> String {
    let mut s = String::from("G21 G90 G54\nG0 Z5\nM3 S10000\nG0 X0 Y0\n");
    for i in 0..n {
        let x = (i % 50) as f64 * 1.5;
        let y = (i / 50) as f64 * 2.0;
        s.push_str(&format!("G1 X{x:.3} Y{y:.3} Z-1.000 F3000 (cut {i})\n"));
    }
    s.push_str("G0 Z5\nM5\nM30\n");
    s
}

pub fn wait_block(r: &Rig, before: u64) -> bool {
    let t0 = Instant::now();
    loop {
        let s = r.m.snapshot();
        if s.blocks_done > before && !s.block_running {
            return s.last_block_ok;
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "block timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn console_has(r: &Rig, needle: &str) -> bool {
    r.events.lock().unwrap().iter().any(|e| matches!(e, Event::Console { text, .. } if text.contains(needle)))
}

/// The last lines of the console, for the message of a test that fails.
pub fn console_tail(r: &Rig) -> String {
    let ev = r.events.lock().unwrap();
    let mut lines: Vec<&str> = ev.iter().rev().filter_map(|e| if let Event::Console { text, .. } = e { Some(text.as_str()) } else { None }).take(20).collect();
    lines.reverse();
    lines.join("\n")
}

pub fn sent_lines(log: &Arc<Mutex<Vec<u8>>>) -> Vec<String> {
    String::from_utf8_lossy(&log.lock().unwrap()).split('\n').map(|l| l.chars().filter(|c| !c.is_control() && *c != '?').collect()).collect()
}

pub fn z(r: &Rig) -> f64 {
    r.m.snapshot().mpos[2]
}

/// Waits until the machine reports Idle and stays put for `ms`. Only reports that come in from
/// now on count: the last one can be older than the move that was just sent.
pub fn settled(r: &Rig, ms: u64) -> [f64; 3] {
    let t0 = Instant::now();
    let reports = || r.reports.load(std::sync::atomic::Ordering::SeqCst);
    let fresh = |seen: usize| {
        while reports() < seen + 2 && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        r.m.snapshot()
    };
    loop {
        let a = fresh(reports());
        std::thread::sleep(Duration::from_millis(ms));
        let b = fresh(reports());
        if a.state == "Idle" && b.state == "Idle" && (0..3).all(|i| (a.mpos[i] - b.mpos[i]).abs() < 1e-6) {
            return b.mpos;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "machine never came to rest: {} at {:?}", b.state, b.mpos);
    }
}

/// Every line the machine thread wrote to the controller, in order, without the status queries
/// and other single bytes that go out in between.
pub fn sent(log: &Arc<Mutex<Vec<u8>>>) -> Vec<String> {
    sent_lines(log).into_iter().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
}
