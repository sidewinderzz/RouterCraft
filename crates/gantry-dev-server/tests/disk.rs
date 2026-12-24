//! A disk that takes seconds over a write (an SD card that tidies up, a virus scanner). On its own
//! in this program, because every test in one program shares the disk's thread.

use gantry_core::api::{Api, Host};
use gantry_core::seriallog::LoggedTransport;
use gantry_core::{files, Event, Transport};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The simulator behind the same log of the traffic that a real port gets.
struct Logged(PathBuf);
impl Host for Logged {
    fn simulator(&self) -> Box<dyn Transport> {
        let sim = gantry_sim::SimTransport::new(gantry_sim::SimOptions { speed: 60.0, homing_secs: 0.2, ..Default::default() });
        Box::new(LoggedTransport::new(Box::new(sim), self.0.join("serial-trace.log"), self.0.clone()))
    }
}

#[test]
fn a_stuck_disk_holds_up_neither_the_cut_nor_stop() {
    let dir = std::env::temp_dir().join(format!("gantry-slow-disk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ev: Arc<Mutex<Vec<Event>>> = Default::default();
    let ev2 = ev.clone();
    let api = Api::new(dir.clone(), Arc::new(move |e| ev2.lock().unwrap().push(e)), Arc::new(Logged(dir.clone())));
    let until = |what: &str, done: &dyn Fn(&Event) -> bool| {
        let t = Instant::now();
        while !ev.lock().unwrap().iter().any(done) {
            assert!(t.elapsed() < Duration::from_secs(20), "timed out waiting for: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
        t.elapsed()
    };
    api.call("connect", &json!({ "port": "SIMULATOR" })).unwrap();
    until("the alarm at power-up", &|e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    std::thread::sleep(Duration::from_millis(300));
    api.call("home", &json!({})).unwrap();
    until("homed", &|e| matches!(e, Event::Safety { homed: true, .. }));
    until("idle", &|e| matches!(e, Event::Status { state, .. } if state == "Idle"));
    api.call("send_lines", &json!({ "lines": ["G53 G0 X-600 Y-600 Z-40", "G10 L20 P0 X0 Y0 Z0"], "label": "zero" })).unwrap();
    until("the work zero", &|e| matches!(e, Event::Console { kind: "info", text } if text == "zero finished"));
    std::thread::sleep(Duration::from_millis(400));

    let mut text = String::from("G21 G90\nM3 S18000\nG0 Z5\nG0 X0 Y0\nG1 Z-1 F300\n");
    for i in 0..300 {
        text.push_str(&format!("G1 X{} F2000\nG1 Y{}\n", if i % 2 == 0 { 100 } else { 0 }, i + 1));
    }
    api.call("load_job", &json!({ "name": "long.nc", "text": text })).unwrap();
    api.call("job_start", &json!({})).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    files::settle();
    assert!(dir.join("resume.json").exists() && dir.join("resume-job.nc").exists());

    // The disk hangs. The place in the job is saved every two seconds, and the log twice a second.
    let (go, wait) = std::sync::mpsc::channel::<()>();
    files::later(move || {
        let _ = wait.recv_timeout(Duration::from_secs(20));
    });
    let line = || api.machine().snapshot().job_acked_src;
    let mut at = line();
    for _ in 0..12 {
        std::thread::sleep(Duration::from_millis(250));
        let now = line();
        assert!(now > at, "the cut stands still at line {at}");
        at = now;
    }
    ev.lock().unwrap().clear();
    api.call("job_stop", &json!({})).unwrap();
    let took = until("stopped", &|e| matches!(e, Event::Job(j) if j.state == "stopped"));
    assert!(took < Duration::from_millis(1500), "Stop took {took:?}");

    // It wakes up again: nothing is lost.
    go.send(()).unwrap();
    let info = api.call("resume_info", &json!({})).unwrap();
    assert!(info["line"].as_u64().unwrap() as usize >= at, "{info}");
    let log = api.call("joblog_list", &json!({})).unwrap();
    assert_eq!((log[0]["name"].as_str(), log[0]["result"].as_str()), (Some("long.nc"), Some("stopped")), "{log}");
    let traffic = std::fs::read_to_string(dir.join("serial-trace.log")).unwrap();
    assert!(traffic.contains("> M3 S18000") || traffic.contains("> M3S18000"), "{}", &traffic[..traffic.len().min(2000)]);
    api.call("disconnect", &json!({})).unwrap();
    files::settle();
    let _ = std::fs::remove_dir_all(&dir);
}
