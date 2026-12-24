//! Calibration wizards (calib_* commands) against the simulator.
use gantry_core::api::{Api, Host};
use gantry_core::{Event, Transport};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct SimHost(gantry_sim::SimOptions);
impl Host for SimHost {
    fn simulator(&self) -> Box<dyn Transport> {
        Box::new(gantry_sim::SimTransport::new(self.0.clone()))
    }
}

fn sim_opts() -> gantry_sim::SimOptions {
    gantry_sim::SimOptions { speed: 40.0, homing_secs: 0.2, ..Default::default() }
}

fn setup(tag: &str) -> (Arc<Api>, Arc<Mutex<Vec<Event>>>, std::path::PathBuf) {
    setup_with(tag, sim_opts())
}

fn setup_with(tag: &str, opts: gantry_sim::SimOptions) -> (Arc<Api>, Arc<Mutex<Vec<Event>>>, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("gantry-calib-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ev: Arc<Mutex<Vec<Event>>> = Default::default();
    let ev2 = ev.clone();
    let api = Api::new(dir.clone(), Arc::new(move |e| ev2.lock().unwrap().push(e)), Arc::new(SimHost(opts)));
    api.call("connect", &json!({ "port": "SIMULATOR" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    std::thread::sleep(Duration::from_millis(300));
    api.call("home", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Idle"));
    (api, ev, dir)
}

fn wait(ev: &Arc<Mutex<Vec<Event>>>, pred: impl Fn(&Event) -> bool) -> Event {
    let t0 = Instant::now();
    loop {
        if let Some(e) = ev.lock().unwrap().iter().find(|e| pred(e)) {
            return e.clone();
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "timeout");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn run_block(api: &Api, ev: &Arc<Mutex<Vec<Event>>>, gcode: &str, label: &str) {
    ev.lock().unwrap().clear();
    let lines: Vec<Value> = gcode.lines().map(|l| json!(l)).collect();
    api.call("send_lines", &json!({ "lines": lines, "label": label })).unwrap();
    wait(ev, |e| matches!(e, Event::Console { kind: "info", text } if text == &format!("{label} finished")));
    std::thread::sleep(Duration::from_millis(300));
    let errors: Vec<String> = ev.lock().unwrap().iter().filter_map(|e| if let Event::Console { kind: "error" | "alarm", text } = e { Some(text.clone()) } else { None }).collect();
    assert!(errors.is_empty(), "{label}: {errors:?}");
}

fn wait_block(api: &Api, before: u64) -> bool {
    let t0 = Instant::now();
    loop {
        let s = api.call("calib_status", &json!({})).unwrap();
        if s["blocks_done"].as_u64().unwrap() > before && !s["block_running"].as_bool().unwrap() {
            return s["last_block_ok"].as_bool().unwrap();
        }
        assert!(t0.elapsed() < Duration::from_secs(30), "timeout");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Machine position once the machine has stopped.
fn idle_pos(api: &Api) -> [f64; 3] {
    let t0 = Instant::now();
    loop {
        let s = api.machine().snapshot();
        if s.state == "Idle" && !s.block_running {
            std::thread::sleep(Duration::from_millis(250));
            return api.machine().snapshot().mpos;
        }
        assert!(t0.elapsed() < Duration::from_secs(30), "never idle");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_settings(api: &Api) {
    let t0 = Instant::now();
    while api.call("calib_status", &json!({})).unwrap()["travel"][0].is_null() {
        if t0.elapsed() > Duration::from_secs(2) {
            api.call("refresh", &json!({ "what": "settings" })).unwrap();
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "no settings");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn square_marks_four_corners_and_returns() {
    let (api, ev, _) = setup("square");
    wait_settings(&api);
    run_block(&api, &ev, "G53 G0 X-900 Y-900 Z-60", "position");
    let start = idle_pos(&api);
    let before = api.call("calib_status", &json!({})).unwrap()["blocks_done"].as_u64().unwrap();
    let r = api.call("calib_square_run", &json!({ "width": 400, "height": 300, "depth": 0.5, "go": true })).unwrap();
    assert_eq!(r["lines"].as_array().unwrap().iter().filter(|l| l.as_str().unwrap().starts_with("G1 Z-")).count(), 4);
    assert!(wait_block(&api, before), "marking block failed");
    let end = idle_pos(&api);
    assert!((end[0] - start[0]).abs() < 0.01 && (end[1] - start[1]).abs() < 0.01, "{start:?} -> {end:?}");
    assert!((end[2] - start[2] - 5.0).abs() < 0.01);
    // Too big for the space to the right: refused before anything moves.
    run_block(&api, &ev, "G53 G0 X-200", "near right");
    idle_pos(&api);
    let err = api.call("calib_square_run", &json!({ "width": 400, "height": 300, "go": true })).unwrap_err();
    assert!(err.contains("right"), "{err}");
    // Solve: 0.6 mm longer FL-BR diagonal on 400x300 -> right end too far back.
    let s = api.call("calib_square_solve", &json!({ "diag_fl_br": 500.3, "diag_fr_bl": 499.7, "width": 400, "height": 300, "gantry_span": 1300 })).unwrap();
    assert_eq!(s["direction"], "front");
    assert!((s["adjust_mm"].as_f64().unwrap() - 1.625).abs() < 0.01, "{s}");
    // Without a span it goes by the machine's own travel (1250 mm in the simulator, plus 50).
    let s = api.call("calib_square_solve", &json!({ "diag_fl_br": 500.3, "diag_fr_bl": 499.7, "width": 400, "height": 300 })).unwrap();
    assert!((s["adjust_mm"].as_f64().unwrap() - 1.625).abs() < 0.01, "{s}");
}

#[test]
fn steps_per_mm_moves_measures_backs_up_and_writes() {
    let (api, ev, dir) = setup("steps");
    wait_settings(&api);
    run_block(&api, &ev, "G53 G0 X-900 Y-900 Z-10", "position");
    let x0 = idle_pos(&api)[0];
    let before = api.call("calib_status", &json!({})).unwrap()["blocks_done"].as_u64().unwrap();
    let r = api.call("calib_steps_run", &json!({ "axis": "X", "distance": 300, "feed": 1000, "go": true })).unwrap();
    assert_eq!(r["distance"].as_f64().unwrap(), 300.0);
    assert!(wait_block(&api, before));
    let x1 = idle_pos(&api)[0];
    assert!((x1 - x0 - 300.0).abs() < 0.01, "{x0} -> {x1}");
    // User measured 298.5 mm.
    let s = api.call("calib_steps_solve", &json!({ "axis": 0, "commanded": 300, "measured": 298.5 })).unwrap();
    let old = s["old"].as_f64().unwrap();
    let new = s["new"].as_f64().unwrap();
    assert!(new > old);
    // A crazy value is refused without writing.
    assert!(api.call("calib_steps_apply", &json!({ "axis": 0, "value": old * 1.5 })).is_err());
    assert!(!dir.join("backups").exists());
    // The real one: backup first, then $100, read back.
    let a = api.call("calib_steps_apply", &json!({ "axis": 0, "value": new })).unwrap();
    let name = a["backup"].as_str().unwrap();
    let backup: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("backups").join(name)).unwrap()).unwrap();
    assert_eq!(backup["settings"]["$100"].as_str().unwrap().parse::<f64>().unwrap(), old);
    let st = api.call("calib_status", &json!({})).unwrap();
    assert!((st["steps"][0].as_f64().unwrap() - new).abs() < 0.001, "{st}");
    // Move back to the start.
    let before = st["blocks_done"].as_u64().unwrap();
    api.call("calib_move", &json!({ "axis": 0, "by": -300.0, "feed": 1000 })).unwrap();
    assert!(wait_block(&api, before));
}

#[test]
fn calibration_needs_a_homed_machine() {
    let mut o = sim_opts();
    o.speed = 40.0;
    let dir = std::env::temp_dir().join(format!("gantry-calib-test-nohome-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ev: Arc<Mutex<Vec<Event>>> = Default::default();
    let ev2 = ev.clone();
    let api = Api::new(dir, Arc::new(move |e| ev2.lock().unwrap().push(e)), Arc::new(SimHost(o)));
    api.call("connect", &json!({ "port": "SIMULATOR" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    api.call("unlock", &json!({})).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let err = api.call("calib_steps_run", &json!({ "axis": "Y", "distance": 300, "go": true })).unwrap_err();
    assert!(err.contains("Home"), "{err}");
}
