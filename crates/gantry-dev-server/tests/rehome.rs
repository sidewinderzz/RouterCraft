//! Reconnecting to a controller that kept running must not force a re-home; one that restarted must.

use gantry_core::api::{Api, Host};
use gantry_core::{Event, Transport};
use serde_json::{json, Value};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn opts() -> gantry_sim::SimOptions {
    gantry_sim::SimOptions { speed: 40.0, homing_secs: 0.2, ..Default::default() }
}

struct SimHost;
impl Host for SimHost {
    fn simulator(&self) -> Box<dyn Transport> {
        Box::new(gantry_sim::SimTransport::new(opts()))
    }
}

/// One controller that stays powered while RouterCraft "restarts" around it.
#[derive(Clone)]
struct Kept(Arc<Mutex<gantry_sim::SimTransport>>);
impl Transport for Kept {
    fn read(&mut self, buf: &mut [u8], t: Duration) -> io::Result<usize> {
        self.0.lock().unwrap().read(buf, t)
    }
    fn write_all(&mut self, d: &[u8]) -> io::Result<()> {
        self.0.lock().unwrap().write_all(d)
    }
    fn name(&self) -> String {
        "COM7 @ 115200".into()
    }
}

type Log = Arc<Mutex<Vec<Event>>>;

fn app(dir: &std::path::Path) -> (Arc<Api>, Log) {
    let ev: Log = Default::default();
    let ev2 = ev.clone();
    (Api::new(dir.to_path_buf(), Arc::new(move |e| ev2.lock().unwrap().push(e)), Arc::new(SimHost)), ev)
}

fn wait(ev: &Log, pred: impl Fn(&Event) -> bool) {
    let t0 = Instant::now();
    while !ev.lock().unwrap().iter().any(|e| pred(e)) {
        assert!(t0.elapsed() < Duration::from_secs(12), "timeout: {:?}", ev.lock().unwrap().iter().rev().take(12).collect::<Vec<_>>());
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn idle(ev: &Log) {
    ev.lock().unwrap().clear();
    wait(ev, |e| matches!(e, Event::Status { state, .. } if state == "Idle"));
}

fn sent_reset_or_home(ev: &Log) -> bool {
    ev.lock().unwrap().iter().any(|e| matches!(e, Event::Console { kind: "sent", text } if text.contains("$H")))
}

#[test]
fn a_controller_that_kept_running_needs_no_second_home() {
    let dir = std::env::temp_dir().join(format!("gantry-rehome-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ctl = Kept(Arc::new(Mutex::new(gantry_sim::SimTransport::new(opts()))));

    // Session 1: connect, home, move to the front, close RouterCraft.
    let (api, ev) = app(&dir);
    api.machine().connect(Box::new(ctl.clone())).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    api.call("home", &json!({})).unwrap();
    idle(&ev);
    api.call("send_line", &json!({ "line": "G53 G0 X-300 Y-400" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, mpos, .. } if state == "Idle" && (mpos[0] + 300.0).abs() < 0.01 && (mpos[1] + 400.0).abs() < 0.01));
    std::thread::sleep(Duration::from_millis(400));
    assert!(api.machine().snapshot().homed);
    api.call("disconnect", &json!({})).unwrap();
    drop(api);

    // Session 2: same controller, still powered. No banner, no reset, no homing.
    let (api, ev) = app(&dir);
    api.machine().connect(Box::new(ctl.clone())).unwrap();
    idle(&ev);
    std::thread::sleep(Duration::from_millis(400));
    let s = api.machine().snapshot();
    assert!(s.homed, "position was kept, so RouterCraft must not ask for a home");
    assert!((s.mpos[0] + 300.0).abs() < 0.01 && (s.mpos[1] + 400.0).abs() < 0.01, "{:?}", s.mpos);
    assert!(!sent_reset_or_home(&ev));
    // And a guarded move works straight away.
    api.call("send_line", &json!({ "line": "G53 G0 X-310" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, mpos, .. } if state == "Idle" && (mpos[0] + 310.0).abs() < 0.01));
    api.call("disconnect", &json!({})).unwrap();
    drop(api);

    // Session 3: the controller was power-cycled. It comes up locked at 0,0,0: home is required.
    let fresh = Kept(Arc::new(Mutex::new(gantry_sim::SimTransport::new(opts()))));
    let (api, ev) = app(&dir);
    api.machine().connect(Box::new(fresh)).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    std::thread::sleep(Duration::from_millis(400));
    assert!(!api.machine().snapshot().homed);
    // ...and RouterCraft says where it was, from the file, so the user knows homing gets it back.
    let r = last_recover(&ev).expect("a restarted controller must show where it was");
    assert!((r["mpos"][0].as_f64().unwrap() + 310.0).abs() < 0.01 && (r["mpos"][1].as_f64().unwrap() + 400.0).abs() < 0.01, "{r}");
    // Homing keeps the note (so the UI can offer to go back); dismissing clears it, also on disk.
    api.call("home", &json!({})).unwrap();
    idle(&ev);
    std::thread::sleep(Duration::from_millis(300));
    assert!(api.machine().snapshot().homed);
    assert!(last_recover(&ev).is_some());
    api.call("recover_dismiss", &json!({})).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(last_recover(&ev).is_none());
    api.call("disconnect", &json!({})).unwrap();
    drop(api);
    let fresh = Kept(Arc::new(Mutex::new(gantry_sim::SimTransport::new(opts()))));
    let (api, ev) = app(&dir);
    api.machine().connect(Box::new(fresh)).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    std::thread::sleep(Duration::from_millis(400));
    // Last saved spot was homed again after recovery: that is shown, not the old lost one.
    let r = last_recover(&ev).expect("shown again after another power cycle");
    assert!(r["mpos"][0].as_f64().unwrap() > -20.0, "{r}");
    let _: Value = json!(null);
}

/// The offer to go back to where a restart caught the machine ends when the user moves on: a new
/// X or Y zero, or another job. A new Z zero alone (the bit was probed again) is not that.
#[test]
fn the_place_from_before_a_restart_is_forgotten_once_the_user_moves_on() {
    let dir = std::env::temp_dir().join(format!("gantry-moved-on-{}", std::process::id()));
    let lost = |moves: &str| {
        let _ = std::fs::remove_dir_all(&dir);
        let (api, ev) = app(&dir);
        api.machine().connect(Box::new(gantry_sim::SimTransport::new(opts()))).unwrap();
        wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
        api.call("home", &json!({})).unwrap();
        idle(&ev);
        api.call("send_line", &json!({ "line": moves })).unwrap();
        wait(&ev, |e| matches!(e, Event::Status { state, mpos, .. } if state == "Idle" && mpos[0] < -299.9));
        std::thread::sleep(Duration::from_millis(300));
        api.call("disconnect", &json!({})).unwrap();
        ev.lock().unwrap().clear();
        api.machine().connect(Box::new(gantry_sim::SimTransport::new(opts()))).unwrap();
        wait(&ev, |e| matches!(e, Event::Safety { recover: Some(_), .. }));
        api.call("home", &json!({})).unwrap();
        idle(&ev);
        std::thread::sleep(Duration::from_millis(300));
        assert!(last_recover(&ev).is_some());
        (api, ev)
    };
    let (api, ev) = lost("G53 G0 X-300 Y-400");
    api.call("send_line", &json!({ "line": "G10 L20 P1 Z0" })).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert!(last_recover(&ev).is_some());
    api.call("send_line", &json!({ "line": "G10 L20 P1 X0 Y0" })).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert!(last_recover(&ev).is_none());

    let (api, ev) = lost("G53 G0 X-300 Y-400");
    api.call("load_job", &json!({ "name": "next.nc", "text": "G21 G90\nG53 G0 Z-3\nG53 G0 X-310\nM30\n" })).unwrap();
    api.call("job_start", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Job(j) if j.state == "done"));
    assert!(last_recover(&ev).is_none());
}

/// The latest `recover` field from a Safety event (Value::Null if dismissed), as JSON.
fn last_recover(ev: &Log) -> Option<Value> {
    ev.lock().unwrap().iter().rev().find_map(|e| match e {
        Event::Safety { recover, .. } => Some(recover.as_ref().map(|r| serde_json::to_value(r).unwrap())),
        _ => None,
    })?
}

/// A reset in the middle of a move (laptop closed, USB dropped) loses the position: RouterCraft
/// remembers where it was and that it was moving, and a jog toward home gets a clear reason.
#[test]
fn a_reset_while_moving_is_remembered() {
    let dir = std::env::temp_dir().join(format!("gantry-lost-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let slow = gantry_sim::SimOptions { speed: 2.0, homing_secs: 0.05, soft_limits: true, ..Default::default() };
    let (api, ev) = app(&dir);
    api.machine().connect(Box::new(gantry_sim::SimTransport::new(slow))).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    api.call("home", &json!({})).unwrap();
    idle(&ev);
    api.call("send_line", &json!({ "line": "G53 G1 X-600 F3000" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, mpos, .. } if state == "Run" && mpos[0] < -50.0));
    api.call("realtime", &json!({ "op": "reset" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Alarm { .. }));
    std::thread::sleep(Duration::from_millis(500));
    assert!(!api.machine().snapshot().homed);
    let r = last_recover(&ev).expect("position to recover");
    assert!(r["mpos"][0].as_f64().unwrap() < -40.0, "{r}");
    assert_eq!(r["moving"], json!(true));
    // Unlock without homing, then jog toward home: refused with a reason that says what to do.
    api.call("unlock", &json!({})).unwrap();
    idle(&ev);
    ev.lock().unwrap().clear();
    let _ = api.call("jog", &json!({ "x": 700.0, "feed": 1000.0 }));
    wait(&ev, |e| matches!(e, Event::Toast { text, .. } if text.starts_with("Jog refused: the controller restarted")));
}

/// "Stop everything" during a move that isn't a job must not cost the position.
#[test]
fn stop_during_a_plain_move_keeps_position_and_homed() {
    let dir = std::env::temp_dir().join(format!("gantry-halt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let slow = gantry_sim::SimOptions { speed: 2.0, homing_secs: 0.05, ..Default::default() };
    let (api, ev) = app(&dir);
    api.machine().connect(Box::new(gantry_sim::SimTransport::new(slow))).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    api.call("home", &json!({})).unwrap();
    idle(&ev);
    api.call("send_lines", &json!({ "lines": ["G53 G1 X-600 F2000", "G53 G1 X-10 F2000"], "label": "long move" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Run"));
    std::thread::sleep(Duration::from_millis(300));
    api.call("job_stop", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Console { kind: "info", text } if text.starts_with("Stopped (feed hold")));
    idle(&ev);
    std::thread::sleep(Duration::from_millis(500));
    let s = api.machine().snapshot();
    assert!(s.homed, "a stop must not lose the position");
    assert!(s.mpos[0] < -1.0 && s.mpos[0] > -599.0, "stopped part way: {:?}", s.mpos);
    assert!(!ev.lock().unwrap().iter().any(|e| matches!(e, Event::Alarm { .. })));
    // The second line of the block was dropped, not run after the reset.
    let x = s.mpos[0];
    std::thread::sleep(Duration::from_millis(500));
    assert!((api.machine().snapshot().mpos[0] - x).abs() < 0.001);
}

/// GRBL 1.1 answers no questions while it homes. Its last answer (Alarm, or Idle) must not stay
/// on the screen: the Stop button would be off and the go-to buttons on.
#[test]
fn homing_shows_as_homing_although_the_controller_is_silent() {
    let dir = std::env::temp_dir().join(format!("gantry-homing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (api, ev) = app(&dir);
    api.machine().connect(Box::new(gantry_sim::SimTransport::new(gantry_sim::SimOptions { speed: 1.0, homing_secs: 1.2, ..Default::default() }))).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    std::thread::sleep(Duration::from_millis(400));
    let states = |ev: &Log| -> Vec<String> { ev.lock().unwrap().iter().filter_map(|e| if let Event::Status { state, .. } = e { Some(state.clone()) } else { None }).collect() };

    ev.lock().unwrap().clear();
    api.call("home", &json!({})).unwrap();
    std::thread::sleep(Duration::from_millis(900));
    let seen: Vec<String> = states(&ev).into_iter().skip_while(|s| s != "Home").collect();
    assert!(!seen.is_empty() && seen.iter().all(|s| s == "Home"), "{:?}", states(&ev));
    assert_eq!(api.machine().snapshot().state, "Home");
    assert!(api.call("jog", &json!({ "x": -1.0, "feed": 1000.0 })).is_err());
    idle(&ev);
    assert!(api.machine().snapshot().homed);

    // Home once more and stop it on the way: only a reset ends homing.
    ev.lock().unwrap().clear();
    api.call("home", &json!({})).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(api.machine().snapshot().state, "Home");
    api.call("job_stop", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Alarm { code: 6, .. }));
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    assert!(!api.machine().snapshot().homed);
}

/// The homing command, or its answer, can get lost like any other.
#[test]
fn an_unanswered_homing_command_does_not_lock_everything() {
    let dir = std::env::temp_dir().join(format!("gantry-homing-lost-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (api, ev) = app(&dir);
    let sim = gantry_sim::SimOptions { speed: 10.0, homing_secs: 0.5, drop_line: Some("$H".into()), ..Default::default() };
    api.machine().connect(Box::new(gantry_sim::SimTransport::new(sim))).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    std::thread::sleep(Duration::from_millis(400));
    ev.lock().unwrap().clear();
    api.call("home", &json!({})).unwrap();
    // The controller goes on answering, so it isn't homing: soon the screen says so again.
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    wait(&ev, |e| matches!(e, Event::Console { text, .. } if text.contains("never answered the homing command")));
    assert!(!api.machine().snapshot().homed);
    api.call("home", &json!({})).unwrap();
    idle(&ev);
    assert!(api.machine().snapshot().homed);
}

/// A controller that stopped at a limit hears nothing until it is reset: `$X` and `$H` alone do
/// nothing. Unlock and Home have to work all the same.
#[test]
fn unlock_and_home_work_after_a_limit_stopped_the_machine() {
    let dir = std::env::temp_dir().join(format!("gantry-limit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let limits = gantry_sim::SimOptions { soft_limits: true, ..opts() };
    let (api, ev) = app(&dir);
    api.call("prefs_patch", &json!({ "patch": { "guard": false } })).unwrap();
    api.machine().connect(Box::new(Kept(Arc::new(Mutex::new(gantry_sim::SimTransport::new(limits)))))).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    api.call("home", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Safety { homed: true, .. }));
    let run_into_it = || {
        api.call("send_line", &json!({ "line": "G53 G0 X-300 Y-400" })).unwrap();
        wait(&ev, |e| matches!(e, Event::Status { state, mpos, .. } if state == "Idle" && (mpos[0] + 300.0).abs() < 0.01 && (mpos[1] + 400.0).abs() < 0.01));
        ev.lock().unwrap().clear();
        api.call("send_line", &json!({ "line": "G53 G0 X-3000" })).unwrap();
        wait(&ev, |e| matches!(e, Event::Alarm { code: 2, .. }));
        wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
        ev.lock().unwrap().clear();
    };

    run_into_it();
    api.call("unlock", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Idle"));
    // The machine never lost its place: a soft limit stops it in good order.
    std::thread::sleep(Duration::from_millis(300));
    let s = api.machine().snapshot();
    assert!(s.homed && (s.mpos[0] + 300.0).abs() < 0.01, "{:?} homed {}", s.mpos, s.homed);
    assert!(last_recover(&ev).is_none(), "nothing to recover");

    run_into_it();
    api.call("home", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Home"));
    wait(&ev, |e| matches!(e, Event::Status { state, mpos, .. } if state == "Idle" && mpos[0] > -5.0));
    assert!(api.machine().snapshot().homed);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same on a machine that can't home, where a move ran into a limit switch: the screen has to
/// leave "Run" although the controller falls silent, and what to do is not "home again".
#[test]
fn a_limit_stop_is_shown_although_the_controller_is_silent() {
    let dir = std::env::temp_dir().join(format!("gantry-limit-silent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let sim = gantry_sim::SimOptions { speed: 1.0, homing_enabled: false, ..Default::default() };
    let ctl = gantry_sim::SimTransport::new(sim);
    let switch = ctl.stats_handle();
    let (api, ev) = app(&dir);
    api.machine().connect(Box::new(ctl)).unwrap();
    idle(&ev);
    api.call("load_job", &json!({ "name": "edge.nc", "text": "G21 G90\nG1 X-900 F3000\nG0 X0\nM30\n" })).unwrap();
    api.call("job_start", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Run"));
    ev.lock().unwrap().clear();
    switch.hit_limit();
    wait(&ev, |e| matches!(e, Event::Alarm { code: 1, .. }));
    let said = ev.lock().unwrap().iter().find_map(|e| if let Event::Alarm { text, .. } = e { Some(text.clone()) } else { None }).unwrap();
    assert!(said.contains("check your zero") && !said.contains("home the machine"), "{said}");
    wait(&ev, |e| matches!(e, Event::Job(j) if j.state == "stopped"));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(api.machine().snapshot().state, "Alarm");
    // Nothing goes out while it hears nothing, and the reason names the way out.
    let e = api.call("send_line", &json!({ "line": "G0 X0" })).unwrap_err().to_string();
    assert!(e.contains("Unlock it first"), "{e}");
    let e = api.call("jog", &json!({ "x": -1.0, "feed": 1000.0 })).unwrap_err().to_string();
    assert!(e.contains("Unlock it first"), "{e}");
    ev.lock().unwrap().clear();
    api.call("unlock", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Idle"));
    api.call("jog", &json!({ "x": 3.0, "feed": 200.0 })).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Jog"));
    let _ = std::fs::remove_dir_all(&dir);
}
