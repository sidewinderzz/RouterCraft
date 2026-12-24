//! End-to-end tests: gantry-core's machine thread streaming to the GRBL simulator.
//! These are the safety tests for the streamer: no buffer overflows, errors pause the job,
//! stop decelerates before resetting, tool changes wait for the machine to finish.

mod common;

use common::*;
use gantry_core::{Event, GuardOptions};
use gantry_sim::{SimOptions, SimTransport};
use std::time::{Duration, Instant};

#[test]
fn streams_whole_job_without_overflow() {
    let r = rig(fast());
    r.unlock();
    r.m.load_job("t.nc", &program(400), None).unwrap();
    r.m.start(None).unwrap();
    let done = r.wait_job("done");
    assert_eq!(done.acked, done.total);
    let st = r.stats.get();
    assert_eq!(st.rx_overflows, 0, "sender overflowed GRBL's buffer");
    assert!(st.max_rx_used > 64, "character counting should keep the buffer busy (max {})", st.max_rx_used);
    assert!(r.alarms().is_empty());
}

#[test]
fn nothing_is_sent_while_the_controller_saves_a_zero() {
    // A file that sets up a zero for each copy of a part. GRBL turns its serial port off while
    // it saves one, so a line sent meanwhile arrives with letters missing: "G1X10" can turn
    // into "G1X1", or two lines into one.
    let (r, log) = rig_rec(SimOptions { speed: 2.0, homing_secs: 0.2, ..SimOptions::default() });
    r.unlock();
    let mut text = String::from("G21 G90\n");
    for n in 1..=6 {
        text.push_str(&format!("G10 L2 P{n} X{} Y-600 Z-50\n", -600 + n * 10));
    }
    text.push_str("M3 S10000\n");
    for n in 1..=6 {
        text.push_str(&format!("G{} G0 Z5\nG0 X0 Y0\nG1 Z4 F5000\nG1 X3 Y4\nG0 Z5\n", 53 + n));
    }
    text.push_str("G28.1\nM5\nM30\n");
    r.m.load_job("copies.nc", &text, None).unwrap();
    let from = sent(&log).len();
    let was = r.stats.get();
    r.m.start(None).unwrap();
    let done = r.wait_job("done");
    assert_eq!(done.acked, done.total);
    let st = r.stats.get();
    assert_eq!((st.deaf_bytes, st.rx_overflows), (0, 0), "sent while the controller wasn't listening");
    assert_eq!(st.lines_received - was.lines_received, (sent(&log).len() - from) as u64);
    assert!(!console_has(&r, "error:"));
    let s = r.m.snapshot();
    assert!((s.mpos[0] - -537.0).abs() < 0.01 && (s.mpos[1] - -596.0).abs() < 0.01, "ended at {:?}", s.mpos);
}

#[test]
fn error_pauses_job_and_resume_skips_line() {
    let r = rig(SimOptions { error_on_line: Some(60), ..fast() });
    r.unlock();
    r.m.load_job("t.nc", &program(150), None).unwrap();
    r.m.start(None).unwrap();
    let j = r.wait_job("error_paused");
    assert!(j.error_line.is_some());
    assert!(j.message.unwrap().contains("error:20"));
    // Nothing more is sent while paused.
    let sent = j.sent;
    std::thread::sleep(Duration::from_millis(300));
    let later = r.stats.get().lines_received;
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.stats.get().lines_received, later, "streamer kept sending after an error");
    assert!(sent < 160);
    r.m.resume().unwrap();
    r.wait_job("done");
    assert_eq!(r.stats.get().rx_overflows, 0);
}

#[test]
fn pause_holds_and_resume_finishes() {
    let r = rig(SimOptions { speed: 5.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", &program(200), None).unwrap();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    r.m.pause().unwrap();
    r.wait_job("paused");
    r.wait_state("Hold");
    r.m.resume().unwrap();
    r.wait_job("running");
    r.wait_job("done");
}

#[test]
fn paused_job_can_be_freed_to_jog_and_resume_goes_back() {
    // Pause, jog (clear chips, look), then carry on, without Resume restarting the cut first.
    // GRBL can't jog in a feed hold, so the job is reset out of it.
    let (r, log) = rig_rec(SimOptions { speed: 3.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", &program(200), None).unwrap();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    std::thread::sleep(Duration::from_millis(400));
    r.m.pause().unwrap();
    r.wait_job("paused");
    // Refused until the hold has finished stopping, then accepted.
    let t0 = Instant::now();
    while let Err(e) = r.m.free_to_jog() {
        assert!(e.contains("still stopping"), "{e}");
        assert!(t0.elapsed() < Duration::from_secs(3), "never freed");
        std::thread::sleep(Duration::from_millis(30));
    }
    let stop = r.m.snapshot().mpos;
    r.wait("freed", |e| matches!(e, Event::Job(j) if j.state == "paused" && j.free));
    let t0 = Instant::now();
    while r.m.snapshot().state != "Idle" {
        assert!(t0.elapsed() < Duration::from_secs(3), "still {} after the reset", r.m.snapshot().state);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(r.alarms().is_empty(), "reset out of a finished hold must not alarm: {:?}", r.alarms());
    assert_eq!(r.m.snapshot().mpos, stop, "the reset must not lose position");
    // Jogging works now.
    r.m.jog(Some(-20.0), None, None, 2000.0, false).unwrap();
    let t0 = Instant::now();
    while (r.m.snapshot().mpos[0] - stop[0] + 20.0).abs() > 0.01 {
        if t0.elapsed() > Duration::from_secs(5) {
            let con: Vec<String> = r.events.lock().unwrap().iter().rev().take(25).filter_map(|e| if let Event::Console { text, .. } = e { Some(text.clone()) } else { None }).collect();
            panic!("jog never got there: stop {stop:?} now {:?} state {} console {con:?}", r.m.snapshot().mpos, r.m.snapshot().state);
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    settled(&r, 100);
    let mark = log.lock().unwrap().len();
    r.m.resume().unwrap();
    r.wait_job("running");
    // On the way back: lift, router on, over the spot it stopped at (at most one move back), down.
    let t0 = Instant::now();
    let mut low_near = false;
    while t0.elapsed() < Duration::from_secs(10) && !low_near {
        let p = r.m.snapshot().mpos;
        low_near = (p[0] - stop[0]).hypot(p[1] - stop[1]) < 3.1 && (p[2] - stop[2]).abs() < 0.05;
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(low_near, "never got back down to the stop point");
    let sent = String::from_utf8_lossy(&log.lock().unwrap()[mark..]).to_string();
    assert!(sent.contains("G53G0Z"), "no lift first: {sent}");
    assert!(sent.contains("M3S10000"), "router not turned back on: {sent}");
    r.wait_job("done");
    assert!(r.alarms().is_empty());
}

#[test]
fn stop_decelerates_then_resets_without_losing_position() {
    let r = rig(SimOptions { speed: 3.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", &program(200), None).unwrap();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    std::thread::sleep(Duration::from_millis(200));
    r.m.stop().unwrap();
    let j = r.wait(" stopped", |e| matches!(e, Event::Job(j) if j.state == "stopped" && j.message.as_deref() == Some("Stopped.")));
    drop(j);
    r.wait_state("Idle");
    assert!(!r.alarms().contains(&3), "reset happened while moving (ALARM:3)");
    // Machine accepts commands again.
    r.m.send_line("G0 X1").unwrap();
}

#[test]
fn tool_change_waits_for_machine_then_pauses() {
    let r = rig(fast());
    r.unlock();
    let text = format!("{}T2 M6\nG0 X10\nG1 X20 F1000\n", program(60));
    let text = text.replace("M30\n", "");
    r.m.load_job("t.nc", &text, None).unwrap();
    r.m.start(None).unwrap();
    let j = r.wait_job("tool_change");
    assert_eq!(j.tool, Some(2));
    // Everything before the M6 has finished and the machine is idle.
    r.wait_state("Idle");
    // Jogging and zeroing are allowed during a tool change.
    r.m.jog(None, None, Some(1.0), 500.0, false).unwrap();
    r.m.send_lines(vec!["G10 L20 P0 Z0".into()], "Zero Z").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    r.m.resume().unwrap();
    r.wait_job("done");
    // M6 itself never reached GRBL (it would have answered error:20).
    let errs = r.events.lock().unwrap().iter().filter(|e| matches!(e, Event::Console { kind: "error", .. })).count();
    let all: Vec<String> = r.events.lock().unwrap().iter().filter_map(|e| if let Event::Console { kind: "error", text } = e { Some(text.clone()) } else { None }).collect();
    assert_eq!(errs, 0, "{all:?}");
}

#[test]
fn tool_change_at_the_top_is_not_asked_twice() {
    let r = rig(fast());
    r.unlock();
    // Carbide Create style: the tool is called before anything moves, and again mid-job.
    let text = "G90\nG21\nM6 T301\nM3 S18000\nG0 X10\nG1 X20 F1000\nM6 T302\nG0 X5\n";
    r.m.load_job("t.nc", text, None).unwrap();
    // Without the start-of-job bit check, the first tool change still pauses.
    r.m.start(None).unwrap();
    assert_eq!(r.wait_job("tool_change").tool, Some(301));
    r.m.stop().unwrap();
    // With it, the job runs through to the tool change in the middle.
    let r = rig(fast());
    r.unlock();
    r.m.load_job("t.nc", text, None).unwrap();
    r.m.set_bit_ready(true).unwrap();
    r.m.start(None).unwrap();
    assert_eq!(r.wait_job("tool_change").tool, Some(302));
    r.m.resume().unwrap();
    r.wait_job("done");
}

#[test]
fn manual_commands_refused_while_running() {
    let r = rig(SimOptions { speed: 2.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", &program(100), None).unwrap();
    r.m.start(None).unwrap();
    assert!(r.m.send_line("G0 X100").is_err());
    assert!(r.m.jog(Some(1.0), None, None, 500.0, false).is_err());
    assert!(r.m.load_job("other.nc", "G0 X1", None).is_err());
    r.m.stop().unwrap();
}

#[test]
fn usb_loss_stops_job() {
    let r = rig(SimOptions { disconnect_after_lines: Some(80), ..fast() });
    r.unlock();
    r.m.load_job("t.nc", &program(200), None).unwrap();
    r.m.start(None).unwrap();
    let j = r.wait_job("stopped");
    assert!(j.message.unwrap().contains("connection"));
    r.wait("disconnected", |e| matches!(e, Event::Connection { state: "disconnected", .. }));
    assert!(!r.m.snapshot().connected);
}

#[test]
fn check_mode_reports_bad_lines() {
    let r = rig(fast());
    r.unlock();
    r.m.load_job("t.nc", "G21 G90\nG0 X1\nG1 X2 F100\nG5 X1\nG0 X0\n", None).unwrap();
    r.m.check().unwrap();
    let j = r.wait_job("done");
    assert!(j.message.unwrap().contains("1 problem"), "check should find the G5 line");
    // Check mode leaves GRBL via a reset; the machine is usable afterwards.
    r.wait_state("Idle");
}

#[test]
fn continuous_jog_and_cancel() {
    let r = rig(SimOptions { speed: 1.0, ..SimOptions::default() });
    r.unlock();
    // Travel settings arrive with $$ on connect; jog toward -X (inside the envelope).
    r.m.jog(Some(-1.0), None, None, 3000.0, true).unwrap();
    let held = KeepAlive::new(&r.m, None);
    r.wait_state("Jog");
    std::thread::sleep(Duration::from_millis(300));
    drop(held);
    r.m.jog_stop().unwrap();
    r.wait_state("Idle");
    let x = r.m.snapshot().mpos[0];
    assert!(x < -602.0 && x > -700.0, "jogged to {x}");
}

#[test]
fn held_jog_changes_speed_without_stopping_for_good() {
    // Real-time speed, soft limits on: the replacement jog must not be refused.
    let r = rig(SimOptions { speed: 1.0, ..SimOptions::default() });
    r.unlock();
    r.m.send_line("$20=1").unwrap();
    std::thread::sleep(Duration::from_millis(400));
    r.m.jog(Some(-1.0), None, None, 6000.0, true).unwrap();
    let held = KeepAlive::new(&r.m, None);
    r.wait_state("Jog");
    std::thread::sleep(Duration::from_millis(500));
    let x0 = r.m.snapshot().mpos[0];
    // Shift pressed: same direction, a tenth of the speed.
    r.m.jog_replace(Some(-1.0), None, None, 600.0).unwrap();
    std::thread::sleep(Duration::from_millis(1200));
    let s1 = r.m.snapshot();
    assert_eq!(s1.state, "Jog", "the slow jog is running");
    let x1 = s1.mpos[0];
    std::thread::sleep(Duration::from_millis(500));
    let x2 = r.m.snapshot().mpos[0];
    let slow = (x1 - x2) / 0.5;
    assert!(x1 < x0 && slow > 5.0 && slow < 20.0, "about 10 mm/s after the change, got {slow} (x0 {x0}, x1 {x1}, x2 {x2})");
    // Shift released: fast again.
    r.m.jog_replace(Some(-1.0), None, None, 6000.0).unwrap();
    std::thread::sleep(Duration::from_millis(1000));
    let x3 = r.m.snapshot().mpos[0];
    std::thread::sleep(Duration::from_millis(300));
    let x4 = r.m.snapshot().mpos[0];
    assert!((x3 - x4) / 0.3 > 50.0, "fast again: {x3} -> {x4}");
    drop(held);
    r.m.jog_stop().unwrap();
    r.wait_state("Idle");
    let errs: Vec<String> = r.events.lock().unwrap().iter().filter_map(|e| if let Event::Console { kind: "error", text } = e { Some(text.clone()) } else { None }).collect();
    assert!(errs.is_empty(), "{errs:?}");
}

#[test]
fn feed_override_set_before_start_carries_into_the_job() {
    let r = rig(SimOptions { speed: 1.0, ..SimOptions::default() });
    r.unlock();
    // Idle, job loaded but not started: turn the feed down to 80%.
    r.m.load_job("t.nc", &program(200), None).unwrap();
    r.m.realtime(0x92).unwrap();
    r.m.realtime(0x92).unwrap();
    r.wait("80% while idle", |e| matches!(e, Event::Status { state, ov, .. } if state == "Idle" && ov[0] == 80));
    let seen = r.events.lock().unwrap().len();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    std::thread::sleep(Duration::from_millis(800));
    let runs: Vec<u32> = r.events.lock().unwrap()[seen..].iter().filter_map(|e| if let Event::Status { state, ov, .. } = e { (state == "Run").then_some(ov[0] as u32) } else { None }).collect();
    assert!(!runs.is_empty() && runs.iter().all(|o| *o == 80), "the job runs at 80%: {runs:?}");
    r.m.stop().unwrap();
}

#[test]
fn start_from_line_replays_state() {
    let r = rig(fast());
    r.unlock();
    r.m.load_job("t.nc", &program(100), None).unwrap();
    r.m.start(Some(50)).unwrap();
    let j = r.wait_job("done");
    assert_eq!(j.acked, j.total);
    assert!(r.alarms().is_empty());
}

#[test]
fn alarm_mid_job_stops_it() {
    // A probe move that never touches -> ALARM:5 during the job.
    let r = rig(SimOptions { probe_z_machine: None, ..fast() });
    r.unlock();
    r.m.load_job("t.nc", "G21 G91\nG0 X5\nG38.2 Z-20 F500\nG0 X10\nG0 X10\n", None).unwrap();
    r.m.start(None).unwrap();
    let j = r.wait_job("stopped");
    assert!(j.message.unwrap().contains("ALARM:5"));
    r.clear();
}

// ----- travel guard ------------------------------------------------------------------------------

#[test]
fn guard_needs_homing_before_moves() {
    let r = rig(fast());
    r.wait_state("Alarm");
    std::thread::sleep(Duration::from_millis(200));
    r.m.send_line("$X").unwrap();
    r.wait_state("Idle");
    std::thread::sleep(Duration::from_millis(200));
    let e = r.m.send_line("G0X-10").unwrap_err();
    assert!(e.contains("Home the machine first"), "{e}");
    let e = r.m.send_lines(vec!["G53G0Z-3".into()], "Park").unwrap_err();
    assert!(e.contains("Home"), "{e}");
    // Settings commands and jogging still work.
    r.m.send_line("$$").unwrap();
    r.m.jog(Some(-1.0), None, None, 1000.0, false).unwrap();
}

#[test]
fn guard_blocks_mdi_past_travel_and_caps_z_lifts() {
    let r = rig(fast());
    r.unlock();
    r.clear();
    r.m.send_line("G53G0X-1300").unwrap();
    r.wait("blocked toast", |e| matches!(e, Event::Toast { text, .. } if text.contains("left end of X")));
    // Work Z0 is 50 mm below the top: 60 mm up would hit the top. Capped 1 mm below it.
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G21G90".into(), "G1Z60F3000".into()], "lift").unwrap();
    assert!(wait_block(&r, before), "lift should finish");
    r.wait_state("Idle");
    std::thread::sleep(Duration::from_millis(300));
    let z = r.m.snapshot().mpos[2];
    assert!((z + 1.0).abs() < 0.01, "capped at machine Z -1, got {z}");
    assert!(console_has(&r, "Travel guard: G1Z60F3000 -> G1Z49F3000"));
}

#[test]
fn guard_shortens_bitsetter_probe_and_follows_it() {
    // 150 mm of Z, plate at machine Z -80: the 150 mm probe from Z -3 would end at -153.
    let r = rig(SimOptions { speed: 50.0, soft_limits: true, ..SimOptions::default() });
    r.unlock();
    r.clear();
    let before = r.m.snapshot().blocks_done;
    let lines: Vec<String> = ["M5", "G21 G90", "G53 G0 Z-3", "G91", "G38.2 Z-150 F3000", "G0 Z2", "G38.2 Z-5 F500", "G90", "G53 G0 Z-3"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    r.m.send_lines(lines, "BitSetter").unwrap();
    assert!(wait_block(&r, before), "probe block should finish without an alarm");
    assert!(r.alarms().is_empty(), "alarms: {:?}", r.alarms());
    assert!(console_has(&r, "G38.2Z-145.5F3000"), "probe distance should be shortened (1 mm far-end margin)");
    let p = r.m.snapshot().last_probe.unwrap();
    assert!(p.1 && (p.0[2] + 80.0).abs() < 0.1, "probe {p:?}");
}

#[test]
fn guard_refuses_job_that_leaves_travel() {
    let r = rig(fast());
    r.unlock();
    let text = "G21 G90\nG0 Z5\nG0 X10 Y10\nG1 X900 F3000\nG0 Z5\nM30\n";
    r.m.load_job("wide.nc", text, None).unwrap();
    let e = r.m.start(None).unwrap_err();
    assert!(e.contains("line 4") && e.contains("left end of X") == false && e.contains("right end of X"), "{e}");
    // A job whose only problem is a too-high retract starts, with the retract capped.
    let text = "G21 G90\nM3 S18000\nG0 Z80\nG0 X10 Y10\nG1 Z-1 F3000\nG0 Z80\nM30\n";
    r.m.load_job("tall.nc", text, None).unwrap();
    r.clear();
    r.m.start(None).unwrap();
    r.wait_job("done");
    assert!(console_has(&r, "will be capped"));
    assert!(r.alarms().is_empty());
}

// ----- live filters ------------------------------------------------------------------------------

#[test]
fn live_retract_changes_remaining_retracts_mid_job() {
    use gantry_core::live::RetractFilter;
    let (r, log) = rig_rec(SimOptions { speed: 8.0, ..SimOptions::default() });
    r.unlock();
    // Inch file, safe height 0.3 in, 40 retracts.
    let mut text = String::from("(stockMax:4.0in, 4.0in, 0.0in)\nG90\nG20\nM3 S18000\nG0Z0.3\n");
    for i in 0..40 {
        let x = (i % 10) as f64 * 0.2;
        text.push_str(&format!("G0X{x:.2}Y{:.2}\nG1Z-0.02F40\nX{:.2}F60\nG0Z0.3\n", (i / 10) as f64 * 0.2, x + 0.1));
    }
    text.push_str("M5\nM30\n");
    let plan = gantry_tools::retract::live_plan(&text).unwrap();
    r.m.filters().lock().unwrap().push(Box::new(RetractFilter::new(plan)));
    r.m.load_job("live.nc", &text, None).unwrap();
    r.m.start(None).unwrap();
    // Let some of it run as written, then lower the retracts to 0.1 in (2.54 mm).
    let t0 = Instant::now();
    while sent_lines(&log).iter().filter(|l| *l == "G0Z0.3").count() < 8 {
        assert!(t0.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
    }
    r.m.filters().lock().unwrap()[0].set(Some(true), Some(&serde_json::json!({ "height": 2.54 }))).unwrap();
    r.wait_job("done");
    let lines = sent_lines(&log);
    let high = lines.iter().filter(|l| *l == "G0Z0.3").count();
    let low = lines.iter().filter(|l| *l == "G0Z0.1").count();
    assert!(high >= 8 && low >= 20, "high {high}, low {low}");
    // The last retract (before M5) stays at full height.
    let last_z = lines.iter().rev().find(|l| l.starts_with("G0Z")).unwrap();
    assert_eq!(last_z, "G0Z0.3");
    assert!(r.alarms().is_empty());
}

#[test]
fn pause_with_router_off_stops_the_spindle_and_restarts_it_before_cutting() {
    let (r, log) = rig_rec(SimOptions { speed: 2.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", &format!("M3 S18000\n{}", program(200)), None).unwrap();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    std::thread::sleep(Duration::from_millis(300));
    let before = log.lock().unwrap().len();
    r.m.pause_spindle_off().unwrap();
    r.wait_job("paused");
    r.wait_state("Hold");
    // The spindle stop goes out once the hold is complete.
    let t0 = Instant::now();
    while !log.lock().unwrap()[before..].contains(&0x9E) {
        assert!(t0.elapsed() < Duration::from_secs(3), "no spindle stop sent");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(300));
    let mid = log.lock().unwrap().len();
    let t1 = Instant::now();
    r.m.resume().unwrap();
    // Spindle back on straight away, the cycle start only after the spin-up wait.
    std::thread::sleep(Duration::from_millis(1500));
    {
        let l = log.lock().unwrap();
        assert!(l[mid..].contains(&0x9E), "spindle not restarted");
        assert!(!l[mid..].contains(&b'~'), "cutting resumed before the spindle was up");
    }
    while !log.lock().unwrap()[mid..].contains(&b'~') {
        assert!(t1.elapsed() < Duration::from_secs(8), "never resumed");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(t1.elapsed() >= Duration::from_millis(3900), "{:?}", t1.elapsed());
    r.wait_job("done");
    assert!(r.alarms().is_empty());
}

// ---- held-jog safety: the stuck-key cases ------------------------------------------------------

/// Machine Z right now.
#[test]
fn key_up_lost_deadman_stops_held_z_jog() {
    // Fn + Page Down: the key-up never reaches RouterCraft. Nothing keeps the jog alive, so the
    // deadman must stop it, nowhere near the bottom of Z travel.
    let r = rig(SimOptions { speed: 1.0, ..SimOptions::default() });
    r.unlock();
    let z0 = z(&r);
    r.m.jog_seq(None, None, Some(-1.0), 600.0, true, false, Some(1)).unwrap();
    r.wait_state("Jog");
    let t0 = Instant::now();
    let end = settled(&r, 150);
    assert!(t0.elapsed() < Duration::from_millis(1200), "deadman took {:?}", t0.elapsed());
    let went = z0 - end[2];
    assert!(went > 0.5 && went < 8.0, "Z went down {went} mm (from {z0})");
    let msgs: Vec<String> = r.events.lock().unwrap().iter().filter_map(|e| if let Event::Toast { text, .. } = e { Some(text.clone()) } else { None }).collect();
    assert!(msgs.iter().any(|m| m.contains("stopped hearing")), "{msgs:?}");
}

#[test]
fn held_jog_with_keepalive_keeps_going() {
    let r = rig(SimOptions { speed: 1.0, ..SimOptions::default() });
    r.unlock();
    r.m.jog_seq(Some(-1.0), None, None, 1200.0, true, false, Some(7)).unwrap();
    let held = KeepAlive::new(&r.m, Some(7));
    r.wait_state("Jog");
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(r.m.snapshot().state, "Jog", "a held key with fresh signals keeps jogging");
    drop(held);
    r.m.jog_stop_seq(Some(8)).unwrap();
    settled(&r, 100);
}

#[test]
fn stop_that_overtakes_its_jog_wins() {
    // The window's calls run on a thread pool: a quick tap can deliver the release before
    // the press. The press must then be thrown away, not run to the end of travel.
    let r = rig(SimOptions { speed: 1.0, ..SimOptions::default() });
    r.unlock();
    let p0 = r.m.snapshot().mpos;
    r.m.jog_stop_seq(Some(12)).unwrap();
    r.m.jog_seq(None, None, Some(-1.0), 2000.0, true, false, Some(11)).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    let p1 = settled(&r, 100);
    assert_eq!(p0, p1, "the late jog must not move the machine");
}

#[test]
fn phone_stop_never_drops_a_desktop_hold() {
    // The phone pendant numbers its jogs from its own clock, loaded later than the
    // desktop window, so its numbers are bigger. Its stop used to drop every desktop hold after
    // it ("Jog dropped: the key or button was already let go").
    use gantry_core::machine::JogSource;
    let r = rig(SimOptions { speed: 1.0, ..SimOptions::default() });
    r.unlock();
    r.m.jog_stop_seq_from(JogSource::Pendant, Some(9_000_000)).unwrap();
    let p0 = settled(&r, 100);
    r.m.jog_seq(Some(-1.0), None, None, 1200.0, true, false, Some(20)).unwrap();
    let held = KeepAlive::new(&r.m, Some(20));
    r.wait_state("Jog");
    std::thread::sleep(Duration::from_millis(400));
    drop(held);
    r.m.jog_stop_seq(Some(21)).unwrap();
    let p1 = settled(&r, 100);
    assert!(p0[0] - p1[0] > 1.0, "desktop hold must move after a phone stop: {p0:?} -> {p1:?}");
    // And a stale phone press is still dropped by the phone's own stop.
    r.m.jog_seq_from(JogSource::Pendant, None, None, Some(-1.0), 2000.0, true, false, Some(8_999_999)).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(p1, settled(&r, 100), "late phone press must not move");
}

#[test]
fn stop_right_after_press_cancels_even_before_grbl_parsed_it() {
    // Release arrives a moment after the press: GRBL may not have started the $J yet, and it
    // ignores 0x85 unless it's already jogging. The stop has to be enforced.
    for _ in 0..5 {
        let r = rig(SimOptions { speed: 1.0, ..SimOptions::default() });
        r.unlock();
        let z0 = z(&r);
        r.m.jog_seq(None, None, Some(-1.0), 2000.0, true, false, Some(1)).unwrap();
        r.m.jog_stop_seq(Some(2)).unwrap();
        std::thread::sleep(Duration::from_millis(800));
        let end = settled(&r, 150);
        assert!(z0 - end[2] < 3.0, "Z ran {} mm after an instant release", z0 - end[2]);
    }
}

#[test]
fn release_during_speed_change_does_not_restart_the_jog() {
    // Shift let go a moment before Page Down: the old code queued a fast jog waiting for the
    // slow one to stop, and the release's cancel didn't remove it. Then it ran.
    let r = rig(SimOptions { speed: 1.0, ..SimOptions::default() });
    r.unlock();
    r.m.jog_seq(None, None, Some(-1.0), 200.0, true, false, Some(1)).unwrap();
    let held = KeepAlive::new(&r.m, Some(1));
    r.wait_state("Jog");
    std::thread::sleep(Duration::from_millis(200));
    r.m.jog_seq(None, None, Some(-1.0), 2000.0, true, true, Some(2)).unwrap();
    drop(held);
    r.m.jog_stop_seq(Some(3)).unwrap();
    let a = settled(&r, 150);
    std::thread::sleep(Duration::from_millis(700));
    let b = settled(&r, 100);
    assert_eq!(a, b, "nothing may start after the release");
}

#[test]
fn step_jogs_cannot_pile_up() {
    let r = rig(SimOptions { speed: 1.0, ..SimOptions::default() });
    r.unlock();
    let mut ok = 0;
    for _ in 0..12 {
        if r.m.jog(None, None, Some(-1.0), 100.0, false).is_ok() {
            ok += 1;
        }
    }
    assert!(ok <= 5, "{ok} step jogs accepted in a burst");
    r.m.jog_stop().unwrap();
    settled(&r, 100);
}

#[test]
fn z_floor_stops_down_jogs_on_the_stock_top_until_okd() {
    use gantry_core::machine::{JogFloor, JOG_FLOOR_ERR};
    let r = rig(SimOptions { speed: 5.0, ..SimOptions::default() });
    r.unlock(); // work Z0 = machine Z -50
    r.m.send_line("G53G0Z-40").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    settled(&r, 100);
    r.m.set_jog_floor(Some(JogFloor { z: 0.0, area: Some([-10.0, -10.0, 100.0, 100.0]) })).unwrap();
    // Held jog down: stops on the stock top, not the bottom of travel.
    r.m.jog_seq(None, None, Some(-1.0), 1000.0, true, false, Some(1)).unwrap();
    let held = KeepAlive::new(&r.m, Some(1));
    std::thread::sleep(Duration::from_millis(1500));
    drop(held);
    let p = settled(&r, 100);
    assert!((p[2] - -50.0).abs() < 0.02, "held jog stopped at {}", p[2]);
    // Taps down from the top: refused with the floor message.
    let e = r.m.jog(None, None, Some(-1.0), 500.0, false).unwrap_err();
    assert!(e.starts_with(JOG_FLOOR_ERR), "{e}");
    // Off the stock (outside the area) the floor doesn't apply.
    // OK'd: one step goes below.
    r.m.jog_floor_ok().unwrap();
    r.m.jog(None, None, Some(-1.0), 500.0, false).unwrap();
    let p = settled(&r, 150);
    assert!((p[2] - -51.0).abs() < 0.02, "after OK at {}", p[2]);
    // Step jogs from above land exactly on the floor.
    r.m.send_line("G53G0Z-48.5").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    settled(&r, 100);
    let r2 = &r;
    r2.m.set_jog_floor(Some(JogFloor { z: 0.0, area: None })).unwrap();
}

#[test]
fn lost_jog_ok_does_not_lock_jogging() {
    // One `ok` lost on the USB link used to leave a jog "in flight" forever, which blocked every
    // later jog until a reconnect.
    let r = rig(SimOptions { speed: 5.0, drop_ok_on_jog: Some(1), ..SimOptions::default() });
    r.unlock();
    let z0 = z(&r);
    r.m.jog(None, None, Some(-1.0), 300.0, false).unwrap();
    settled(&r, 100);
    std::thread::sleep(Duration::from_millis(2500));
    assert!(console_has(&r, "never answered"), "no console note about the lost answer");
    // Before the fix only 3 more steps were taken, then "Jog steps are coming faster..." for good.
    for i in 0..8 {
        r.m.jog(None, None, Some(-1.0), 300.0, false).unwrap_or_else(|e| panic!("step {i}: {e}"));
        settled(&r, 100);
    }
    assert!(z(&r) < z0 - 8.5, "z {} from {z0}", z(&r));
    r.m.jog_stop().unwrap();
    settled(&r, 100);
}

#[test]
fn pause_button_hold_without_a_job_is_released_by_resume() {
    // The machine's own pause button used to leave RouterCraft in Hold for good with no job.
    let r = rig(SimOptions { speed: 5.0, ..SimOptions::default() });
    r.unlock();
    r.m.realtime(b'!').unwrap();
    r.wait_state("Hold");
    let e = r.m.jog(None, None, Some(-1.0), 300.0, false).unwrap_err();
    assert!(e.contains("Resume"), "{e}");
    r.clear();
    r.m.resume().unwrap();
    r.wait_state("Idle");
    r.m.jog(None, None, Some(-1.0), 300.0, false).unwrap();
    settled(&r, 100);
}

#[test]
fn move_here_recovers_when_a_line_gets_no_answer() {
    // "Move here" sends G21G90, and no ok ever comes. That used to lock everything up (jogs too)
    // until a reconnect. The lost line is safe to repeat, so it goes again.
    let r = rig(SimOptions { speed: 5.0, drop_line: Some("G21G90".into()), ..SimOptions::default() });
    r.unlock();
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G21G90".into(), "G53G0Z-10".into(), "G0X20Y30".into()], "Move here").unwrap();
    assert!(wait_block(&r, before), "Move here never finished");
    assert!(r.m.snapshot().last_block_ok);
    let t0 = Instant::now();
    while r.m.snapshot().mpos[0] < -580.5 && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let end = settled(&r, 150);
    let wco = r.m.snapshot().wco;
    let log: Vec<String> = r.events.lock().unwrap().iter().filter_map(|e| if let Event::Console { text, .. } = e { Some(text.clone()) } else { None }).collect();
    assert!((end[0] - wco[0] - 20.0).abs() < 0.01 && (end[1] - wco[1] - 30.0).abs() < 0.01, "ended at {end:?} wco {wco:?}\n{}", log.join("\n"));
    assert!(console_has(&r, "never answered"));
    r.m.jog(None, None, Some(-1.0), 300.0, false).unwrap();
    settled(&r, 100);
}

#[test]
fn lost_answer_to_an_incremental_line_stops_the_block_and_says_so() {
    let r = rig(SimOptions { speed: 5.0, drop_line: Some("G91G0X5".into()), ..SimOptions::default() });
    r.unlock();
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G91G0X5".into(), "G90".into()], "Nudge").unwrap();
    assert!(!wait_block(&r, before), "block should have stopped");
    let msgs: Vec<String> = r.events.lock().unwrap().iter().filter_map(|e| if let Event::Toast { text, .. } = e { Some(text.clone()) } else { None }).collect();
    assert!(msgs.iter().any(|m| m.contains("never answered")), "{msgs:?}");
    r.m.jog(None, None, Some(-1.0), 300.0, false).unwrap();
    settled(&r, 100);
}

// ---- the jog-stop freeze -----------------------------------------------------------------------

/// GRBL only acts on a jog cancel (0x85) while it is jogging. One that lands just after the jog
/// has ended can slip through and leave the controller in a hidden hold: it reports Idle and
/// answers status queries, but never reads another line. RouterCraft used to repeat the cancel every
/// 100 ms for as long as the last status report said Jog, and a report is up to 40 ms old, so a
/// repeat regularly landed right there. One cancel per stop, sent while the machine is known to
/// be jogging, can't.
#[test]
fn held_jog_release_does_not_freeze_the_controller() {
    for decel in [0.07, 0.09, 0.17, 0.19] {
        let r = rig(SimOptions { speed: 1.0, jog_cancel_decel: decel, jog_cancel_stall_window: 0.06, ..SimOptions::default() });
        r.unlock();
        for i in 0..4u64 {
            r.m.jog_seq(Some(-1.0), None, None, 3000.0, true, false, Some(2 * i + 1)).unwrap();
            let held = KeepAlive::new(&r.m, Some(2 * i + 1));
            r.wait_state("Jog");
            std::thread::sleep(Duration::from_millis(250 + 13 * i));
            drop(held);
            r.m.jog_stop_seq(Some(2 * i + 2)).unwrap();
            settled(&r, 100);
        }
        // "Move here" right after: every line must be answered.
        let before = r.m.snapshot().blocks_done;
        r.m.send_lines(vec!["G21G90".into(), "G53G0Z-10".into()], "Move here").unwrap();
        assert!(wait_block(&r, before), "decel {decel}: Move here never finished");
        assert!(r.m.snapshot().last_block_ok);
        assert!(!console_has(&r, "never answered"), "decel {decel}: the controller stopped answering");
        assert!(!console_has(&r, "stopped reading"), "decel {decel}: the controller froze and had to be released");
    }
}

#[test]
fn a_frozen_controller_is_released_and_move_here_carries_on() {
    // The hidden hold itself, however it came about: the controller reports Idle but reads
    // nothing. RouterCraft sees the unread bytes, sends a cycle start, and the macro runs as sent.
    let r = rig(SimOptions { speed: 5.0, stall_after_jog: Some(1), ..SimOptions::default() });
    r.unlock();
    r.m.jog(Some(-1.0), None, None, 600.0, false).unwrap();
    settled(&r, 100);
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G21G90".into(), "G53G0Z-10".into(), "G0X20Y30".into()], "Move here").unwrap();
    assert!(wait_block(&r, before), "Move here never finished");
    assert!(console_has(&r, "stopped reading commands"));
    assert!(console_has(&r, "reading commands again"));
    assert!(!console_has(&r, "never answered"), "nothing was lost, so nothing may be sent twice");
    std::thread::sleep(Duration::from_millis(300));
    let end = settled(&r, 150);
    let wco = r.m.snapshot().wco;
    assert!((end[0] - wco[0] - 20.0).abs() < 0.01 && (end[1] - wco[1] - 30.0).abs() < 0.01, "ended at {end:?}");
}

#[test]
fn a_frozen_controller_never_runs_a_stale_jog() {
    // Frozen with a jog waiting: releasing it would start a jog pressed seconds ago. RouterCraft
    // resets instead, nothing moves, position and homing are kept, and jogging works again.
    let r = rig(SimOptions { speed: 5.0, stall_after_jog: Some(1), ..SimOptions::default() });
    r.unlock();
    r.m.jog(Some(-1.0), None, None, 600.0, false).unwrap();
    r.wait("the first jog to finish", |e| matches!(e, Event::Status { state, mpos, .. } if state == "Idle" && (mpos[0] + 601.0).abs() < 1e-6));
    let p0 = settled(&r, 100);
    r.m.jog(None, None, Some(-5.0), 600.0, false).unwrap();
    std::thread::sleep(Duration::from_millis(3500));
    let p1 = settled(&r, 150);
    assert_eq!(p0, p1, "the stuck jog must not run");
    assert!(console_has(&r, "reset the controller"), "{}", console_tail(&r));
    assert!(r.m.snapshot().homed, "a reset from Idle keeps position");
    assert!(r.alarms().is_empty());
    r.m.jog(None, None, Some(-1.0), 600.0, false).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let p2 = settled(&r, 150);
    assert!((p2[2] - (p1[2] - 1.0)).abs() < 0.01, "jog after the reset went to {p2:?} from {p1:?}");
}

#[test]
fn a_jog_behind_a_command_that_hangs_never_starts_late() {
    // Frozen with only a question waiting: a cycle start gets the controller going again. The
    // jog pressed meanwhile is seconds old by then and must not start.
    let r = rig(SimOptions { speed: 5.0, stall_after_jog: Some(1), ..SimOptions::default() });
    r.unlock();
    r.m.jog(Some(-1.0), None, None, 600.0, false).unwrap();
    r.wait("the first jog to finish", |e| matches!(e, Event::Status { state, mpos, .. } if state == "Idle" && (mpos[0] + 601.0).abs() < 1e-6));
    let p0 = settled(&r, 100);
    r.m.send_line("$#").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    r.m.jog(None, None, Some(-5.0), 600.0, false).unwrap();
    std::thread::sleep(Duration::from_millis(3500));
    assert!(console_has(&r, "sent a cycle start"));
    assert!(console_has(&r, "Press it again"));
    assert_eq!(settled(&r, 150), p0, "a jog pressed seconds ago must not run");
    r.m.jog(None, None, Some(-1.0), 600.0, false).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!((settled(&r, 150)[2] - (p0[2] - 1.0)).abs() < 0.01, "the next jog works");
}

#[test]
fn quick_taps_and_move_here_with_a_cancel_that_flushes_input() {
    // Seen on a Shapeoko 5 Pro: short Z presses and a "Move here" right after a jog got no
    // answer. That controller drops unread input on 0x85, so RouterCraft must never send one while a
    // line is waiting, and must still stop every jog.
    let r = rig(SimOptions { speed: 1.0, jog_cancel_flushes_rx: true, ..SimOptions::default() });
    r.unlock();
    let mut seq = 10;
    for _ in 0..6 {
        let z0 = z(&r);
        seq += 1;
        r.m.jog_seq(None, None, Some(1.0), 2000.0, true, false, Some(seq)).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        seq += 1;
        r.m.jog_stop_seq(Some(seq)).unwrap();
        let end = settled(&r, 150);
        assert!(end[2] - z0 < 3.0, "Z ran {} mm after a quick release", end[2] - z0);
        let before = r.m.snapshot().blocks_done;
        r.m.send_lines(vec!["G21G90".into(), "G53G0Z-20".into(), "G0X5Y5".into()], "Move here").unwrap();
        assert!(wait_block(&r, before), "Move here stopped");
        settled(&r, 150);
    }
    assert!(!console_has(&r, "never answered"), "a line went unanswered");
}

#[test]
fn pressing_the_bitsetter_pauses_a_running_job() {
    // The BitSetter is easy to reach, so a press of it pauses the job.
    let r = rig(SimOptions { speed: 2.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", &program(400), None).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("running");
    std::thread::sleep(Duration::from_millis(500));
    r.stats.press_probe(true);
    let paused = r.wait_job("paused");
    r.stats.press_probe(false);
    assert!(paused.message.unwrap_or_default().contains("Paused"));
    assert!(console_has(&r, "BitSetter button was pressed"));
    r.m.resume().unwrap();
    r.wait_job("running");
    r.m.stop().unwrap();
}

// ---- starting over the BitSetter ---------------------------------------------------------------

const BITSETTER: [f64; 2] = [-0.5, -1219.5];

/// Lowest machine Z seen in status reports while the spindle was over the BitSetter.
fn lowest_over_bitsetter(r: &Rig) -> f64 {
    r.events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::Status { mpos, .. } if (mpos[0] - BITSETTER[0]).abs() < 30.0 && (mpos[1] - BITSETTER[1]).abs() < 30.0 => Some(mpos[2]),
            _ => None,
        })
        .fold(0.0, f64::min)
}

fn park_over_bitsetter(r: &Rig) {
    use gantry_core::guard::Keepout;
    r.m.set_keepout(Some(Keepout { x: BITSETTER[0], y: BITSETTER[1], half: 30.0, z_min: -18.0 })).unwrap();
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G53G0Z-3".into(), "G53G0X-0.5Y-1219.5".into()], "park").unwrap();
    assert!(wait_block(r, before));
    settled(r, 150);
    r.clear();
}

/// The job that did it: written by RouterCraft's CAM before the fix. After the lift to the top it
/// rapids to the safe height above the stock (work Z 1.27) before it has moved in X/Y.
const OLD_CAM_JOB: &str = "G90 G94 G17 G21\nG53 G0 Z-5\nG0Z1.27\nT303 M6\nM3 S18000\nG4 P0.1\nG0Z1.27\nX20Y30\nZ1\nG1Z-0.5F300\nX40F900\nG0Z1.27\nM5\nG53 G0 Z-5\nM2\n";

#[test]
fn job_started_over_the_bitsetter_keeps_z_up_until_it_has_moved_over() {
    // Measure-before-start leaves the spindle over the BitSetter (work Z0 far below it), and the
    // job's opening "G0 Z1.27" used to drive the bit down into it.
    let r = rig(SimOptions { speed: 4.0, ..SimOptions::default() });
    r.unlock(); // work zero at machine (-600, -600, -50)
    park_over_bitsetter(&r);
    r.m.load_job("old.nc", OLD_CAM_JOB, None).unwrap();
    r.m.set_bit_ready(true).unwrap();
    r.m.start(None).unwrap();
    let done = r.wait_job("done");
    assert!(done.message.unwrap_or_default().contains("finished"));
    let low = lowest_over_bitsetter(&r);
    assert!(low > -6.0, "Z went down to {low} over the BitSetter");
    assert!(console_has(&r, "goes down before the first move over"), "the skipped line should be named");
    // And the cut itself still happened, at the right place and depth.
    let cut = r.events.lock().unwrap().iter().any(|e| matches!(e, Event::Status { mpos, .. } if (mpos[2] - -50.5).abs() < 0.01 && mpos[0] > -581.0 && mpos[0] < -559.0 && (mpos[1] - -570.0).abs() < 0.01));
    assert!(cut, "the cut at work Z-0.5 never ran");
}

#[test]
fn job_resumed_after_a_tool_change_over_the_bitsetter_keeps_z_up_too() {
    // Without the "bit is ready" skip the job stops at the M6. The user measures the new bit,
    // which leaves the spindle over the BitSetter, and presses Resume.
    let r = rig(SimOptions { speed: 20.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("old.nc", OLD_CAM_JOB, None).unwrap();
    r.m.set_bit_ready(false).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    park_over_bitsetter(&r);
    r.m.resume().unwrap();
    r.wait_job("done");
    let low = lowest_over_bitsetter(&r);
    assert!(low > -6.0, "Z went down to {low} over the BitSetter after the tool change");
}

#[test]
fn nothing_but_the_measurement_goes_down_over_the_bitsetter() {
    let r = rig(SimOptions { speed: 20.0, ..SimOptions::default() });
    r.unlock();
    park_over_bitsetter(&r);
    // A typed command and a macro: refused, nothing moves.
    r.m.send_line("G0Z1.27").unwrap();
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G21G90".into(), "G53G0Z-60".into()], "Go to Z").unwrap();
    assert!(!wait_block(&r, before), "the macro should have been stopped");
    std::thread::sleep(Duration::from_millis(300));
    let p = settled(&r, 150);
    assert!((p[2] - -3.0).abs() < 0.01, "Z moved to {}", p[2]);
    let n = r.events.lock().unwrap().iter().filter(|e| matches!(e, Event::Toast { text, .. } if text.contains("BitSetter"))).count();
    assert_eq!(n, 2, "both should say why");
    // A move that would end over it, low, from somewhere else: refused as well.
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G53G0X-100Y-1219.5".into(), "G53G0Z-60".into(), "G53G0X-0.5".into()], "Sneak under").unwrap();
    assert!(!wait_block(&r, before));
    settled(&r, 150);
    // The measurement itself may.
    let before = r.m.snapshot().blocks_done;
    r.m.send_bitsetter_lines(vec!["G53G0Z-3".into(), "G53G0X-0.5Y-1219.5".into(), "G53G0Z-60".into(), "G4P12".into(), "G53G0Z-3".into()], "Measure bit").unwrap();
    assert!(wait_block(&r, before), "the measurement must be allowed down");
    assert!(lowest_over_bitsetter(&r) < -59.0);
    // Away from the BitSetter everything is as before.
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G53G0X-600Y-600".into(), "G0Z1.27".into()], "Go to Z").unwrap();
    assert!(wait_block(&r, before));
}

// ----- the router must be running before a cut --------------------------------------------------

/// Lowest machine Z seen, and whether the spindle was turning in every report taken while the
/// bit was below work Z0 (machine -50 in these tests).
fn cut_reports(r: &Rig) -> (usize, usize) {
    let ev = r.events.lock().unwrap();
    let cutting: Vec<f64> = ev.iter().filter_map(|e| match e {
        Event::Status { mpos, spindle, .. } if mpos[2] < -50.05 => Some(*spindle),
        _ => None,
    }).collect();
    (cutting.len(), cutting.iter().filter(|s| **s > 0.0).count())
}

#[test]
fn a_measurement_at_the_tool_change_does_not_leave_the_router_off() {
    // A file that starts the router once, before the tool change (Carbide Create and others do).
    // The bit change must happen with the router off, and the M5 of a measurement in between
    // must not leave it off for the cut (that drags the stock out of its clamps).
    let r = rig(SimOptions { speed: 4.0, ..SimOptions::default() });
    r.unlock();
    let job = "G90 G21\nM3 S18000\nG53 G0 Z-5\nT303 M6\nG0X20Y30\nG0Z1\nG1Z-0.5F300\nX40F900\nG4P1\nG0Z1.27\nM5\nM2\n";
    r.m.load_job("m3-first.nc", job, None).unwrap();
    r.m.set_bit_ready(false).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    assert!(console_has(&r, "Router off (M5) for the bit change"));
    // Measure the new bit (every probe macro starts with M5).
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["M5".into(), "G53G0Z-3".into()], "Measure bit").unwrap();
    assert!(wait_block(&r, before));
    settled(&r, 150);
    let off = r.events.lock().unwrap().iter().rev().find_map(|e| match e { Event::Status { spindle, .. } => Some(*spindle), _ => None }).unwrap();
    assert_eq!(off, 0.0, "the router must be off during the bit change");
    r.clear();
    r.m.resume().unwrap();
    r.wait_job("done");
    assert!(console_has(&r, "Router back on (M3 S18000)"));
    let (n, on) = cut_reports(&r);
    assert!(n > 0, "the cut never ran");
    assert_eq!(n, on, "the bit was in the stock with the router off in {} of {n} reports", n - on);
}

#[test]
fn a_job_that_never_starts_the_router_stops_above_the_stock_and_asks() {
    // No M3 anywhere: a router switched by hand, or a file written without it.
    let r = rig(SimOptions { speed: 4.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("no-m3.nc", "G90 G21\nG53 G0 Z-5\nG0X20Y30\nG0Z1\nG1Z-0.5F300\nX40F900\nG4P1\nG0Z1.27\nM2\n", None).unwrap();
    r.m.set_bit_ready(true).unwrap();
    r.m.start(None).unwrap();
    let p = r.wait_job("paused");
    assert!(p.message.unwrap_or_default().contains("router has not been turned on"));
    let at = settled(&r, 150);
    assert!((at[2] - -49.0).abs() < 0.01 && (at[0] - -580.0).abs() < 0.01, "should wait at the clearance height over the start point, is at {at:?}");
    assert_eq!(cut_reports(&r).0, 0, "it went into the stock before asking");
    r.m.resume().unwrap();
    let done = r.wait_job("done");
    assert!(done.message.unwrap_or_default().contains("finished"));
    assert!(cut_reports(&r).0 > 0, "after Resume the cut should run");
}

#[test]
fn guard_keeps_back_from_far_end_of_travel() {
    // $13x can say a little more than the frame really has. RouterCraft keeps FAR_MARGIN (1 mm)
    // inside the far end on top of it.
    let r = rig(fast());
    r.unlock();
    r.clear();
    let t = r.m.snapshot().settings.get("$130").and_then(|v| v.trim().parse::<f64>().ok()).unwrap();
    r.m.send_line(&format!("G53G0X{:.3}", -(t - 0.5))).unwrap();
    r.wait("blocked toast", |e| matches!(e, Event::Toast { text, .. } if text.contains("left end of X")));
}

/// Fails every read/write once the program's closing `M2` has gone out, like USB dropping from
/// the noise of a router switching off (seen on a real machine: M5 answered, link gone 100 ms
/// later).
struct DropAfterEnd {
    inner: SimTransport,
    seen: Vec<u8>,
    dead: Option<Instant>,
}
impl gantry_core::Transport for DropAfterEnd {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        if self.dead.is_some_and(|t| t.elapsed() > Duration::from_millis(50)) {
            return Err(std::io::Error::other("A device attached to the system is not functioning. (os error 31)"));
        }
        self.inner.read(buf, timeout)
    }
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        if self.dead.is_some_and(|t| t.elapsed() > Duration::from_millis(50)) {
            return Err(std::io::Error::other("A device attached to the system is not functioning. (os error 31)"));
        }
        self.seen.extend_from_slice(data);
        if self.dead.is_none() && self.seen.windows(3).any(|w| w == b"M2\n") {
            self.dead = Some(Instant::now());
        }
        self.inner.write_all(data)
    }
    fn name(&self) -> String {
        self.inner.name()
    }
}

#[test]
fn usb_loss_after_router_off_counts_as_finished() {
    let sim = SimTransport::new(SimOptions { speed: 5.0, ..SimOptions::default() });
    let stats = sim.stats_handle();
    let r = rig_on(Box::new(DropAfterEnd { inner: sim, seen: Vec::new(), dead: None }), stats);
    r.unlock();
    let prog = "G21 G90\nM3 S10000\nG1 X5 F600\nG1 Y5\nG0 Z5\nM5\nG0 Z20\nM2\n";
    r.m.load_job("t.nc", prog, None).unwrap();
    r.m.start(None).unwrap();
    let j = r.wait_job("done");
    let msg = j.message.unwrap();
    assert!(msg.contains("all cutting done"), "{msg}");
    let e = r.wait("disconnected", |e| matches!(e, Event::Connection { state: "disconnected", error: Some(_), .. }));
    if let Event::Connection { error: Some(err), .. } = e {
        assert!(err.contains("router switched off"), "{err}");
    }
}

#[test]
fn usb_loss_mid_cut_still_stops() {
    // The router is still on: this is a real stop, keep the resume point.
    let r = rig(SimOptions { disconnect_after_lines: Some(60), ..fast() });
    r.unlock();
    let mut prog = String::from("G21 G90\nM3 S10000\n");
    prog.push_str(&program(200));
    prog.push_str("M5\nM2\n");
    r.m.load_job("t.nc", &prog, None).unwrap();
    r.m.start(None).unwrap();
    let j = r.wait_job("stopped");
    assert!(j.message.unwrap().contains("connection"));
}

#[test]
fn real_travel_stops_held_jogs_and_moves_short_of_a_too_long_130() {
    // $130=$131=1250 on a machine whose frame ends near 1232 mm: held jogs ran to -1249 and hit
    // it. With the measured travel set in RouterCraft, every kind of move stops there.
    let (r, log) = rig_rec(fast());
    r.unlock();
    r.m.set_guard_options(GuardOptions { real_travel: [Some(1232.0), Some(1232.0), None], ..GuardOptions::default() }).unwrap();
    assert_eq!(r.m.snapshot().travel[0], Some(1232.0));
    // Held jog toward -X: the target is 1 mm inside the measured end, not -$130.
    r.m.jog(Some(-1.0), None, None, 6000.0, true).unwrap();
    let held = KeepAlive::new(&r.m, None);
    let t0 = Instant::now();
    while r.m.snapshot().mpos[0] > -1230.0 {
        assert!(t0.elapsed() < Duration::from_secs(20), "held jog didn't reach the end");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(300));
    drop(held);
    r.wait_state("Idle");
    let x = r.m.snapshot().mpos[0];
    assert!((x + 1231.0).abs() < 0.01, "held jog stopped at {x}");
    assert!(sent_lines(&log).iter().any(|l| l.contains("X-1231.000")), "jog target should be -1231");
    // A step jog past the end goes nowhere.
    assert!(r.m.jog(Some(-5.0), None, None, 1000.0, false).is_err());
    // MDI past the measured end (but inside $130) is blocked by the guard.
    r.clear();
    r.m.send_line("G53G0Y-1240").unwrap();
    r.wait("blocked toast", |e| matches!(e, Event::Toast { text, .. } if text.contains("front end of Y")));
}

#[test]
fn unhomed_held_jog_does_not_trust_the_end_of_travel() {
    // Not homed, the position is wherever the controller powered up: a held jog is capped at
    // 100 mm instead of running to "-$130" from a position that means nothing.
    let (r, log) = rig_rec(fast());
    r.wait_state("Alarm");
    std::thread::sleep(Duration::from_millis(200));
    r.m.send_line("$X").unwrap();
    r.wait_state("Idle");
    std::thread::sleep(Duration::from_millis(300));
    r.m.jog(Some(-1.0), None, None, 3000.0, true).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    r.m.jog_stop().unwrap();
    let lines = sent_lines(&log);
    let j = lines.iter().find(|l| l.starts_with("$J=")).expect("a jog was sent");
    assert!(j.contains("G91") && j.contains("X-100.000"), "unhomed held jog: {j}");
}

#[test]
fn move_here_can_be_paused_resumed_and_stopped() {
    // A Move here can be paused and stopped from the screen like a job.
    let r = rig(SimOptions { speed: 2.0, ..SimOptions::default() });
    r.unlock();
    // Pause, then Resume: the move carries on to where it was going.
    let before = r.m.snapshot().blocks_done;
    r.clear();
    r.m.send_lines(vec!["G21G90".into(), "G0X300Y300".into()], "Move here").unwrap();
    r.wait_state("Run");
    std::thread::sleep(Duration::from_millis(150));
    r.m.pause().unwrap();
    r.wait("held", |e| matches!(e, Event::Status { state, sub_state: Some(0), .. } if state == "Hold"));
    let held = r.m.snapshot().mpos;
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(held, r.m.snapshot().mpos, "machine kept moving while paused");
    r.m.resume().unwrap();
    assert!(wait_block(&r, before), "Move here never finished after resume");
    let end = settled(&r, 150);
    let wco = r.m.snapshot().wco;
    assert!((end[0] - wco[0] - 300.0).abs() < 0.01, "ended at {end:?}");

    // Paused, then Stop, with a finished-or-not-started job loaded: the held move is dropped,
    // Resume afterwards doesn't carry it on.
    r.m.load_job("t.nc", &program(5), None).unwrap();
    r.clear();
    r.m.send_lines(vec!["G21G90".into(), "G0X0Y0".into()], "Move here").unwrap();
    r.wait_state("Run");
    std::thread::sleep(Duration::from_millis(150));
    r.m.pause().unwrap();
    r.wait("held", |e| matches!(e, Event::Status { state, sub_state: Some(0), .. } if state == "Hold"));
    r.m.stop().unwrap();
    r.wait_state("Idle");
    let at = settled(&r, 300);
    let _ = r.m.resume();
    let after = settled(&r, 500);
    assert_eq!(at, after, "Stop on a held move didn't cancel it");
    assert!(at[0] - wco[0] > 1.0, "the stopped move still went all the way: {at:?}");
    r.m.send_lines(vec!["G21G90".into(), "G0X300Y300".into()], "back").unwrap();
    let t0 = Instant::now();
    while (r.m.snapshot().mpos[0] - wco[0] - 300.0).abs() > 0.01 && t0.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(20));
    }
    settled(&r, 150);

    // Stop: decelerates, resets, keeps position, and the rest of the move is dropped.
    r.clear();
    r.m.send_lines(vec!["G21G90".into(), "G0X0Y0".into()], "Move here").unwrap();
    r.wait_state("Run");
    std::thread::sleep(Duration::from_millis(150));
    r.m.stop().unwrap();
    r.wait_state("Idle");
    let stop_at = settled(&r, 300);
    assert!(!r.alarms().contains(&3), "reset happened while moving (ALARM:3)");
    assert!(stop_at[0] - wco[0] > 1.0, "the stopped move still went all the way: {stop_at:?}");
    r.m.jog(None, None, Some(-1.0), 300.0, false).unwrap();
    settled(&r, 100);
}

// ----- the trip to the front at a bit change ----------------------------------------------------

/// A file that is in G1 when it reaches the bit change and carries on with bare axis words.
const LEANS_ON_G1: &str = "G90 G21\nM3 S18000\nG0 X10 Y10\nG0 Z2\nG1 Z1 F600\nX20\nT2 M6\nX30Y30\nZ0.5\nX40\nG0 Z5\nM5\nM2\n";

#[test]
fn the_cut_after_a_bit_change_at_the_front_is_not_sent_as_a_rapid() {
    // The trip to the front is two G53 G0 lines, which leave the controller in G0. The file
    // was in G1 and its next line is "X30Y30": sent as it stands, that is a rapid.
    let (r, log) = rig_rec(SimOptions { speed: 20.0, ..SimOptions::default() });
    r.unlock(); // work zero at machine (-600, -600, -50)
    r.m.set_change_park(Some([-300.0, -400.0, -3.0])).unwrap();
    r.m.load_job("leans.nc", LEANS_ON_G1, None).unwrap();
    r.m.set_bit_ready(true).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    let at = settled(&r, 200);
    assert!((at[0] - -300.0).abs() < 0.01 && (at[1] - -400.0).abs() < 0.01 && (at[2] - -3.0).abs() < 0.01, "not at the bit-change spot: {at:?}");
    r.m.resume().unwrap();
    r.wait_job("done");
    let lines = sent(&log);
    let after: Vec<&String> = lines.iter().skip_while(|l| !l.starts_with("G53G0X-300")).collect();
    assert!(after.iter().any(|l| *l == "G1X30Y30"), "the file's G1 was not said again: {after:?}");
    assert!(!after.iter().any(|l| *l == "X30Y30"), "the bare line went out after the G0 trip: {after:?}");
    // Said once: the lines after it are the file's own again.
    assert!(after.iter().any(|l| *l == "Z0.5") && after.iter().any(|l| *l == "X40"), "{after:?}");
    assert!(r.alarms().is_empty(), "{:?}", r.alarms());
}

#[test]
fn a_measurement_at_the_bit_change_does_not_change_how_the_file_carries_on() {
    // No trip to the front here; the measuring moves (a macro of the user's) leave G0 behind.
    let (r, log) = rig_rec(SimOptions { speed: 20.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("leans.nc", LEANS_ON_G1, None).unwrap();
    r.m.set_bit_ready(true).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["M5".into(), "G53G0Z-3".into()], "Measure bit").unwrap();
    assert!(wait_block(&r, before));
    settled(&r, 150);
    r.m.resume().unwrap();
    r.wait_job("done");
    let lines = sent(&log);
    assert!(lines.iter().any(|l| l == "G1X30Y30"), "{lines:?}");
    assert!(!lines.iter().any(|l| l == "X30Y30"), "{lines:?}");
}

#[test]
fn a_file_that_names_its_motion_after_the_bit_change_is_sent_untouched() {
    let (r, log) = rig_rec(SimOptions { speed: 20.0, ..SimOptions::default() });
    r.unlock();
    r.m.set_change_park(Some([-300.0, -400.0, -3.0])).unwrap();
    let job = "G90 G21\nM3 S18000\nG0 X10 Y10\nG0 Z2\nG1 Z1 F600\nX20\nT2 M6\nG0X30Y30\nZ2\nG1Z0.5F300\nX40\nG0 Z5\nM5\nM2\n";
    r.m.load_job("names.nc", job, None).unwrap();
    r.m.set_bit_ready(true).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    settled(&r, 200);
    r.m.resume().unwrap();
    r.wait_job("done");
    let lines = sent(&log);
    let after: Vec<&String> = lines.iter().skip_while(|l| !l.starts_with("G53G0X-300")).skip(1).filter(|l| !l.starts_with('?')).collect();
    for want in ["G0X30Y30", "Z2", "G1Z0.5F300", "X40", "G0Z5"] {
        assert!(after.iter().any(|l| *l == want), "{want} missing: {after:?}");
    }
    assert!(!after.iter().any(|l| l.starts_with("G1Z2") || l.starts_with("G0Z2") || *l == "G1X40"), "a line was changed: {after:?}");
}

#[test]
fn the_trip_to_the_front_stays_inside_travel() {
    // A safe height above the top of travel (a wrong number in Settings): the lift is capped
    // below the top instead of running into the end stop.
    let r = rig(SimOptions { speed: 20.0, ..SimOptions::default() });
    r.unlock();
    r.m.set_change_park(Some([-300.0, -400.0, 5.0])).unwrap();
    r.m.load_job("leans.nc", LEANS_ON_G1, None).unwrap();
    r.m.set_bit_ready(true).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    let at = settled(&r, 200);
    assert!((at[2] - -1.0).abs() < 0.01, "the lift should stop 1 mm below the top: {at:?}");
    assert!((at[0] - -300.0).abs() < 0.01 && (at[1] - -400.0).abs() < 0.01, "{at:?}");
    assert!(r.alarms().is_empty(), "{:?}", r.alarms());
    r.m.resume().unwrap();
    r.wait_job("done");

    // A spot off the table: neither move is made, the bit change happens where the job stopped.
    let r = rig(SimOptions { speed: 20.0, ..SimOptions::default() });
    r.unlock();
    r.m.set_change_park(Some([40.0, -400.0, -3.0])).unwrap();
    r.m.load_job("leans.nc", LEANS_ON_G1, None).unwrap();
    r.m.set_bit_ready(true).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    let at = settled(&r, 200);
    assert!((at[0] - -580.0).abs() < 0.01 && (at[1] - -590.0).abs() < 0.01 && (at[2] - -49.0).abs() < 0.01, "it should not have moved: {at:?}");
    assert!(console_has(&r, "Not moving to the front for the bit change"));
    assert!(r.alarms().is_empty(), "{:?}", r.alarms());
    r.m.resume().unwrap();
    r.wait_job("done");

    // A safe height below where the spindle already is: it goes across, never down.
    let r = rig(SimOptions { speed: 20.0, ..SimOptions::default() });
    r.unlock();
    r.m.set_change_park(Some([-300.0, -400.0, -120.0])).unwrap();
    r.m.load_job("leans.nc", LEANS_ON_G1, None).unwrap();
    r.m.set_bit_ready(true).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    let at = settled(&r, 200);
    assert!((at[2] - -49.0).abs() < 0.01, "Z must not go down to the safe height: {at:?}");
    assert!((at[0] - -300.0).abs() < 0.01 && (at[1] - -400.0).abs() < 0.01, "{at:?}");
    r.m.resume().unwrap();
    r.wait_job("done");
}
