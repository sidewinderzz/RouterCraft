//! What goes wrong between the app and the controller, end to end against the simulator: a stop
//! with the next job already on its way, check mode that doesn't switch on, Resume while the
//! user's own move is still running, the program closing mid-cut, a machine that can't home.

mod common;

use common::*;
use gantry_core::api::{Api, Host};
use gantry_core::{Event, GuardOptions, JobState, Transport};
use gantry_sim::SimOptions;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn nap(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// Polls until `f` holds.
fn until(what: &str, f: impl Fn() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(20), "timed out waiting: {what}");
        nap(10);
    }
}

fn resets(log: &Arc<Mutex<Vec<u8>>>) -> usize {
    log.lock().unwrap().iter().filter(|b| **b == 0x18).count()
}

fn work(r: &Rig) -> [f64; 3] {
    let s = r.m.snapshot();
    std::array::from_fn(|i| s.mpos[i] - s.wco[i])
}

fn near(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() < 0.01)
}

// ----- stopping ---------------------------------------------------------------------------------

#[test]
fn a_file_loaded_right_after_stop_waits_for_the_stop_to_finish() {
    // A heavy machine takes a while to slow down. Loading another file in that time used to
    // drop the reset that clears the old job out of the controller: it sat in the hold with the
    // old cut still queued, and the next cycle start ran it.
    let (r, log) = rig_rec(SimOptions { speed: 2.0, hold_decel: 1.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("old.nc", &program(200), None).unwrap();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    nap(300);
    let before = resets(&log);
    r.m.stop().unwrap();
    r.m.load_job("new.nc", "G21 G90\nG0 Z5\nG0 X-30 Y-40\nG0 Z1\nM30\n", None).unwrap();
    // Nothing goes out while the stop is under way: the reset would eat the first line of it
    // (a lift, usually) and the machine would run the second.
    let e = r.m.send_lines(vec!["G53G0Z-3".into(), "G0X0Y0".into()], "Go to").unwrap_err();
    assert!(e.contains("still stopping"), "{e}");
    assert!(r.m.start(None).unwrap_err().contains("still stopping"));
    until("the reset that ends the stop", || resets(&log) == before + 1);
    settled(&r, 300);
    assert!(r.alarms().is_empty(), "the reset must wait until the machine is at rest");
    r.m.start(None).unwrap();
    r.wait_job("done");
    settled(&r, 150);
    assert!(near(work(&r), [-30.0, -40.0, 1.0]), "ended at {:?}", work(&r));
    assert_eq!(resets(&log), before + 1);
}

#[test]
fn a_slow_machine_gets_the_time_it_needs_to_stop() {
    // 2.2 s to come to rest. A reset before that is ALARM 3 and a lost position.
    let r = rig(SimOptions { hold_decel: 2.2, homing_secs: 0.2, speed: 1.0, ..SimOptions::default() });
    r.wait_state("Alarm");
    nap(200);
    r.m.send_line("$H").unwrap();
    r.wait("homed", |e| matches!(e, Event::Safety { homed: true, .. }));
    r.wait_state("Idle");
    // A manual move first, then a job.
    r.m.send_lines(vec!["G21G90".into(), "G53G0X-900".into()], "Move").unwrap();
    r.wait_state("Run");
    r.m.stop().unwrap();
    settled(&r, 300);
    assert!(r.alarms().is_empty() && r.m.snapshot().homed);
    r.clear();
    r.m.load_job("t.nc", "G21 G90\nG53 G0 X-10\nG53 G0 X-900\nM30\n", None).unwrap();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    nap(200);
    r.m.stop().unwrap();
    until("the stop", || r.m.snapshot().state == "Idle");
    settled(&r, 300);
    assert!(r.alarms().is_empty() && r.m.snapshot().homed);
}

#[test]
fn stop_pressed_the_moment_a_move_goes_out_still_stops_it() {
    // The last status report still says Idle when Stop is pressed.
    let r = rig(SimOptions { speed: 1.0, homing_secs: 0.2, ..SimOptions::default() });
    r.wait_state("Alarm");
    nap(200);
    r.m.send_line("$H").unwrap();
    r.wait("homed", |e| matches!(e, Event::Safety { homed: true, .. }));
    r.wait_state("Idle");
    nap(200);
    r.m.send_line("G53G0X-800").unwrap();
    nap(12); // sent, not reported yet
    r.m.stop().unwrap();
    let end = settled(&r, 400);
    assert!(end[0] > -100.0, "ran on to {end:?}");
    assert!(r.alarms().is_empty());
}

#[test]
fn resume_pressed_while_still_slowing_down_carries_on() {
    // The controller ignores a cycle start until the hold is complete.
    let r = rig(SimOptions { speed: 2.0, hold_decel: 1.2, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", &program(120), None).unwrap();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    nap(300);
    r.m.pause().unwrap();
    nap(60);
    r.m.resume().unwrap();
    r.wait_job("done");
    assert!(r.alarms().is_empty());
}

#[test]
fn disconnecting_brings_the_machine_to_rest_first() {
    // The controller carries on with everything in its buffer when the port just closes.
    let (r, log) = rig_rec(SimOptions { speed: 2.0, hold_decel: 0.8, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", &program(200), None).unwrap();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    nap(300);
    let from = log.lock().unwrap().len();
    r.clear();
    r.m.disconnect().unwrap();
    let out = log.lock().unwrap()[from..].to_vec();
    let hold = out.iter().position(|b| *b == b'!').expect("a feed hold");
    let reset = out.iter().rposition(|b| *b == 0x18).expect("a reset");
    assert!(hold < reset && reset == out.len() - 1, "{out:?}");
    assert!(!out[hold..].contains(&b'\n'), "no more lines after the hold");
    let last = r.events.lock().unwrap().iter().rev().find_map(|e| match e {
        Event::Status { state, sub_state, .. } if state != "Disconnected" => Some((state.clone(), *sub_state)),
        _ => None,
    });
    assert_eq!(last, Some(("Hold".into(), Some(0))), "the reset waits for the hold to be complete");
    assert!(r.alarms().is_empty());
    assert_eq!(r.m.snapshot().job_state, JobState::Stopped);
}

#[test]
fn disconnecting_an_idle_machine_leaves_it_alone() {
    let (r, log) = rig_rec(fast());
    r.unlock();
    let from = log.lock().unwrap().len();
    r.m.disconnect().unwrap();
    let out = log.lock().unwrap()[from..].to_vec();
    assert!(!out.contains(&0x18) && !out.contains(&b'!'), "{out:?}");
}

// ----- check mode -------------------------------------------------------------------------------

#[test]
fn a_check_sends_nothing_unless_the_controller_is_in_check_mode() {
    // Refused, or answered "ok" without going into it: either way the lines of the "check"
    // would be the real job, with the router maybe not even running.
    for answer in ["error:8\r\n", "ok\r\n"] {
        let (r, log) = rig_hook(fast(), Some(Box::new(move |l| (l == "$C").then(|| answer.to_string()))));
        r.unlock();
        let at = settled(&r, 100);
        r.m.load_job("t.nc", &program(50), None).unwrap();
        r.m.check().unwrap();
        let j = r.wait_job("stopped");
        assert!(j.message.as_deref().unwrap_or("").contains("Check not started"), "{answer:?}: {:?}", j.message);
        nap(300);
        assert!(!sent(&log).iter().any(|l| l.contains("F3000") || l.contains("M3S10000")), "{answer:?}");
        assert_eq!(settled(&r, 100), at);
        // The machine isn't left in a hold, and the job can still be run.
        r.m.start(None).unwrap();
        r.wait_job("done");
    }
}

#[test]
fn a_check_leaves_the_saved_zero_alone() {
    // GRBL carries out G10 in check mode too: checking a file moved the user's zero.
    let (r, log) = rig_rec(fast());
    r.unlock();
    let (was, from) = (r.m.snapshot().wco, sent(&log).len());
    r.m.load_job("t.nc", "G21 G90\nM3 S10000\nG0 X0 Y0\nG1 X20 F900\nG10 L20 P1 X0 Y0\nG1 X20\nG28.1\nG0 Z5\nM30\n", None).unwrap();
    r.m.check().unwrap();
    let j = r.wait_job("done");
    let m = j.message.unwrap_or_default();
    assert!(m.contains("Check passed") && m.contains("2 line(s)"), "{m}");
    until("check mode off", || r.m.snapshot().state == "Idle");
    settled(&r, 200);
    assert!(near(r.m.snapshot().wco, was), "{:?}", r.m.snapshot().wco);
    assert!(!sent(&log)[from..].iter().any(|l| l.contains("G10") || l.contains("G28.1")));
    // Run for real, they count.
    r.m.start(None).unwrap();
    until("the job", || r.m.snapshot().job_state == JobState::Done && r.m.snapshot().state == "Idle");
    until("the new zero", || near(r.m.snapshot().wco, [was[0] + 20.0, was[1], was[2]]));
}

// ----- at a bit change --------------------------------------------------------------------------

const TWO_BITS: &str = "G21 G90\nM3 S18000\nG0 Z5\nG0 X0 Y0\nG1 X10 F2000\nT2 M6\nG1 X20 Y20 F2000\nG0 Z5\nM30\n";

#[test]
fn resume_at_a_bit_change_waits_for_the_users_own_move() {
    // The job's lines used to go out ahead of the rest of a macro that was still running, so
    // the cut could start before the new bit's Z was set.
    let (r, log) = rig_rec(SimOptions { speed: 10.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", TWO_BITS, None).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    settled(&r, 150);
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G90G21".into(), "G1X200F1000".into(), "G1X0F1000".into(), "G10L20P1Z6".into()], "Measure").unwrap();
    let e = r.m.resume().unwrap_err();
    assert!(e.contains("still busy"), "{e}");
    assert!(wait_block(&r, before));
    assert!(!sent(&log).iter().any(|l| l.contains("X20Y20")), "the cut went out during the macro");
    r.m.resume().unwrap();
    r.wait_job("done");
    let s = sent(&log);
    let at = |t: &str| s.iter().position(|l| l.contains(t)).unwrap_or_else(|| panic!("{t} was never sent"));
    assert!(at("G10L20P1Z6") < at("X20Y20"));
}

#[test]
fn pause_at_a_bit_change_holds_the_users_own_move() {
    let r = rig(SimOptions { speed: 5.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", TWO_BITS, None).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    settled(&r, 150);
    r.clear();
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G90G21".into(), "G1X300F2000".into()], "Move").unwrap();
    r.wait_state("Run");
    r.m.pause().unwrap();
    r.wait_state("Hold");
    let x = r.m.snapshot().mpos[0];
    nap(300);
    assert_eq!(r.m.snapshot().mpos[0], x);
    // Resume lets the move finish first; the job still waits at its bit change.
    r.m.resume().unwrap();
    assert!(wait_block(&r, before));
    settled(&r, 150);
    assert_eq!(r.m.snapshot().job_state, JobState::ToolChange);
    assert!((work(&r)[0] - 300.0).abs() < 0.01);
    r.m.resume().unwrap();
    r.wait_job("done");
}

/// How often `b` went out.
fn count(log: &Arc<Mutex<Vec<u8>>>, b: u8) -> usize {
    log.lock().unwrap().iter().filter(|x| **x == b).count()
}

#[test]
fn stopping_a_move_at_a_bit_change_keeps_the_job() {
    // Esc while the bit was being measured used to end the whole job. The controller is reset to
    // stop that move, which puts it in G54 with the router and the coolant off; the file runs in
    // G55, in relative moves, with both on.
    let (r, log) = rig_rec(SimOptions { speed: 10.0, ..SimOptions::default() });
    r.unlock();
    work_in_g55(&r);
    r.m.load_job("t.nc", "G21 G90\nM3 S18000\nM8\nG0 Z5\nG0 X0 Y0\nG1 X10 F2000\nT2 M6\nG91\nG1 X20 Y20 F2000\nG90\nG0 Z5\nM30\n", None).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    settled(&r, 150);
    let (before, was) = (r.m.snapshot().blocks_done, resets(&log));
    r.m.send_lines(vec!["G90G21".into(), "G1X300F1500".into(), "G1X0F1500".into(), "G10L20P2Z6".into()], "Measure").unwrap();
    until("the move", || work(&r)[0] > 20.0);
    r.m.halt().unwrap();
    assert!(!wait_block(&r, before), "the macro must count as stopped");
    until("the reset that ends the move", || resets(&log) == was + 1);
    settled(&r, 300);
    assert!(work(&r)[0] < 290.0, "ran on to {:?}", work(&r));
    assert!(r.alarms().is_empty() && r.m.snapshot().homed);
    assert_eq!(r.m.snapshot().job_state, JobState::ToolChange);
    // The macro ends in a new zero. The controller saves one even when it is reset while the
    // zero waits for a move to finish, so it must not have it yet.
    assert!(!sent(&log).iter().any(|l| l.contains("G10L20P2Z6")), "the new zero went out during the move");
    // The user carries on in the job's own work offset.
    until("back in G55", || near(r.m.snapshot().wco, [-500.0, -600.0, -50.0]));
    let from = sent(&log).len();
    r.m.resume().unwrap();
    r.wait_job("done");
    settled(&r, 150);
    let s = sent(&log)[from..].to_vec();
    let at = |t: &str| s.iter().position(|l| l.contains(t)).unwrap_or_else(|| panic!("{t} was never sent: {s:?}"));
    assert!(at("M3S18000") < at("X20Y20") && at("M8") < at("X20Y20"), "{s:?}");
    assert!(near(work(&r), [30.0, 20.0, 5.0]), "ended at {:?}", work(&r));
}

#[test]
fn a_zero_set_by_the_file_does_not_outlive_that_stop() {
    // G92 is gone after a reset, so the rest of the file would cut in another place.
    let r = rig(SimOptions { speed: 10.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", "G21 G90\nG0 Z5\nG0 X50 Y50\nG92 X0 Y0\nM3 S18000\nG1 X10 F2000\nT2 M6\nG1 X20 Y20 F2000\nM30\n", None).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    settled(&r, 150);
    r.m.send_lines(vec!["G90G21".into(), "G1X300F1500".into()], "Move").unwrap();
    until("the move", || r.m.snapshot().state == "Run");
    nap(100);
    r.m.halt().unwrap();
    let j = r.wait_job("stopped");
    assert!(j.message.as_deref().unwrap_or("").contains("line 4 (G92"), "{:?}", j.message);
    settled(&r, 200);
    assert!(r.alarms().is_empty());
}

#[test]
fn the_stop_button_ends_the_users_move_first_and_then_the_job() {
    let r = rig(SimOptions { speed: 5.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", TWO_BITS, None).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    settled(&r, 150);
    {
        let _held = KeepAlive::new(&r.m, None);
        r.m.jog(Some(1.0), None, None, 2000.0, true).unwrap();
        until("the jog", || r.m.snapshot().state == "Jog");
        r.m.stop_moves_first().unwrap();
        settled(&r, 200);
    }
    assert_eq!(r.m.snapshot().job_state, JobState::ToolChange);
    r.m.send_lines(vec!["G90G21".into(), "G1X300F1500".into()], "Move").unwrap();
    until("the move", || r.m.snapshot().state == "Run");
    r.m.stop_moves_first().unwrap();
    settled(&r, 200);
    assert_eq!(r.m.snapshot().job_state, JobState::ToolChange);
    r.m.stop_moves_first().unwrap();
    assert_eq!(r.m.snapshot().job_state, JobState::Stopped);
}

#[test]
fn halting_a_job_pauses_it_with_the_router_off() {
    let (r, log) = rig_rec(SimOptions { speed: 3.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", &program(60), None).unwrap();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    nap(300);
    r.m.halt().unwrap();
    until("the router off", || count(&log, 0x9E) == 1);
    // Again changes nothing.
    r.m.halt().unwrap();
    nap(300);
    assert_eq!((count(&log, 0x9E), r.m.snapshot().job_state), (1, JobState::Paused));
    r.m.resume().unwrap();
    until("the router on", || count(&log, 0x9E) == 2);
    r.wait_job("done");
    assert!(r.alarms().is_empty());
}

#[test]
fn the_router_can_go_off_after_a_refused_line() {
    // The job waits for the user with the router still running; only Resume and Stop worked.
    let (r, log) = rig_rec(SimOptions { speed: 5.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", "G21 G90\nM3 S18000\nG0 Z5\nG0 X0 Y0\nG1 X10 F2000\nG1 X20 G73\nG1 X30\nG0 Z5\nM30\n", None).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("error_paused");
    r.m.halt().unwrap();
    until("the router off", || count(&log, 0x9E) == 1);
    let j = r.events.lock().unwrap().iter().rev().find_map(|e| if let Event::Job(j) = e { Some(j.clone()) } else { None }).unwrap();
    assert_eq!(j.state, "error_paused");
    let m = j.message.unwrap_or_default();
    assert!(m.contains("rejected line 6") && m.contains("router is off"), "{m}");
    r.m.resume().unwrap();
    until("the router on", || count(&log, 0x9E) == 2);
    r.wait_job("done");
    settled(&r, 150);
    assert!(near(work(&r), [30.0, 0.0, 5.0]), "ended at {:?}", work(&r));
}

#[test]
fn halting_while_the_router_is_awaited_changes_nothing() {
    // "Turn the router on, then press Resume": Resume must go on meaning that it is on.
    let r = rig(SimOptions { speed: 10.0, ..SimOptions::default() });
    r.unlock();
    r.m.load_job("t.nc", "G21 G90\nG0 Z5\nG0 X0 Y0\nG1 Z-1 F500\nG1 X10\nG0 Z5\nM30\n", None).unwrap();
    r.m.start(None).unwrap();
    let j = r.wait_job("paused");
    assert!(j.message.as_deref().unwrap_or("").contains("Turn the router on"), "{:?}", j.message);
    r.clear();
    r.m.halt().unwrap();
    nap(200);
    let said = r.events.lock().unwrap().iter().filter_map(|e| if let Event::Job(j) = e { j.message.clone() } else { None }).collect::<Vec<_>>();
    assert!(said.iter().all(|m| m.contains("Turn the router on")), "{said:?}");
    r.m.resume().unwrap();
    r.wait_job("done");
}

// ----- while a job runs ---------------------------------------------------------------------------

#[test]
fn saving_a_setting_does_not_make_the_bit_stand_still_in_the_cut() {
    // Every saved preference goes through the travel guard's settings. That used to make it
    // forget where the machine is, and the next X-only line then waited for a full stop.
    let r = rig(SimOptions { speed: 3.0, ..SimOptions::default() });
    r.unlock();
    let mut text = String::from("G21 G90\nM3 S18000\nG0 Z5\nG0 X0 Y0\nG1 Z-1 F600\nG1 F1500\n");
    for i in 0..80 {
        text.push_str(if i % 2 == 0 { "X12\n" } else { "X0\n" });
    }
    text.push_str("G0 Z5\nM30\n");
    r.m.load_job("t.nc", &text, None).unwrap();
    r.m.start(None).unwrap();
    until("the cut", || (work(&r)[2] + 1.0).abs() < 0.01);
    nap(200);
    r.clear();
    for _ in 0..25 {
        r.m.set_guard_options(GuardOptions::default()).unwrap();
        nap(60);
    }
    assert_eq!(r.m.snapshot().job_state, JobState::Running, "the job ended before the test did");
    let idle = r.events.lock().unwrap().iter().filter(|e| matches!(e, Event::Status { state, .. } if state == "Idle")).count();
    assert_eq!(idle, 0, "the machine stood still in the middle of the cut");
    r.m.stop().unwrap();
}

#[test]
fn the_probe_input_only_pauses_a_job_where_that_is_wanted() {
    // Without a BitSetter the probe input is a loose clip next to a router: noise.
    let r = rig(SimOptions { speed: 4.0, ..SimOptions::default() });
    r.unlock();
    r.m.set_guard_options(GuardOptions { probe_pauses: false, ..GuardOptions::default() }).unwrap();
    r.m.load_job("t.nc", &program(200), None).unwrap();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    r.stats.press_probe(true);
    nap(400);
    r.stats.press_probe(false);
    nap(200);
    assert_eq!(r.m.snapshot().job_state, JobState::Running);
    r.m.stop().unwrap();
}

#[test]
fn start_right_after_a_command_waits_for_it() {
    let r = rig(SimOptions { speed: 1.0, homing_secs: 0.2, ..SimOptions::default() });
    r.wait_state("Alarm");
    nap(200);
    r.m.send_line("$H").unwrap();
    r.wait("homed", |e| matches!(e, Event::Safety { homed: true, .. }));
    r.wait_state("Idle");
    nap(200);
    r.m.load_job("t.nc", "G21 G90\nG53 G0 X-5 Y-5\nM30\n", None).unwrap();
    r.m.send_line("G4P0.3").unwrap();
    r.m.start(None).unwrap();
    r.wait_job("done");
}

// ----- starting partway -------------------------------------------------------------------------

#[test]
fn a_restart_goes_on_in_the_files_own_motion_mode() {
    // The restart lines end in a G1. Line 11 is a bare "X50" in the middle of G0 moves.
    let (r, log) = rig_rec(fast());
    r.unlock();
    r.m.load_job("t.nc", "G21 G90\nM3 S18000\nG0 X0 Y0\nZ5\nX10\nG1 Z-1 F300\nX30\nG0 Z5\nX40\nY10\nX50\nG1 Z-1 F300\nX60\nG0 Z5\nM30\n", None).unwrap();
    r.m.start(Some(11)).unwrap();
    r.wait_job("done");
    let s = sent(&log);
    assert!(s.iter().any(|l| l.contains("G0X50")), "{s:?}");
}

// ----- modes and work offsets --------------------------------------------------------------------

/// Two work offsets: G54 as `unlock` left it (-600, -600, -50) and G55 100 mm further along X.
/// Leaves the controller in G55.
fn work_in_g55(r: &Rig) {
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G21G90".into(), "G10L2P2X-500Y-600Z-50".into(), "G55".into()], "offsets").unwrap();
    assert!(wait_block(r, before));
    until("G55", || near(r.m.snapshot().wco, [-500.0, -600.0, -50.0]));
}

/// The work offset the screen was last told about.
fn shown_wcs(r: &Rig) -> String {
    r.events.lock().unwrap().iter().rev().find_map(|e| if let Event::Modal { wcs, .. } = e { Some(wcs.clone()) } else { None }).unwrap_or_default()
}

/// Cuts at X10..X30 and never says which offset it is for.
const NO_OFFSET_NAMED: &str = "G21 G90\nM3 S18000\nG0 X10 Y10 Z5\nG1 Z-1 F600\nX30\nG0 Z5\nM5\nM30\n";

#[test]
fn the_picked_work_offset_survives_the_end_of_a_program_and_a_stop() {
    // M30 puts GRBL back in G54, and so does the reset that ends a Stop. The second run used to
    // cut 100 mm away from the first, with the screen still saying G55.
    let r = rig(fast());
    r.unlock();
    work_in_g55(&r);
    let job = r.m.snapshot().mpos;
    r.m.load_job("t.nc", NO_OFFSET_NAMED, None).unwrap();
    for run in 0..2 {
        r.clear();
        r.m.start(None).unwrap();
        r.wait_job("done");
        until("G55 again", || near(r.m.snapshot().wco, [-500.0, -600.0, -50.0]) && shown_wcs(&r) == "G55");
        let at = settled(&r, 100);
        assert!((at[0] - -470.0).abs() < 0.01, "run {run} ended at {at:?} (started at {job:?})");
    }
    r.m.load_job("t.nc", &program(200).replace(" G54", ""), None).unwrap();
    r.clear();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    r.m.stop().unwrap();
    r.wait_job("stopped");
    until("G55 after the stop", || near(r.m.snapshot().wco, [-500.0, -600.0, -50.0]) && shown_wcs(&r) == "G55");
}

#[test]
fn a_file_that_names_its_offset_gets_it_and_the_picked_one_comes_back() {
    let r = rig(fast());
    r.unlock();
    work_in_g55(&r);
    r.m.load_job("t.nc", "G21 G90 G54\nM3 S18000\nG0 X10 Y10 Z5\nG1 Z-1 F600\nX30\nG0 Z5\nM5\n", None).unwrap();
    r.clear();
    r.m.start(None).unwrap();
    r.wait_job("done");
    let at = settled(&r, 100);
    assert!((at[0] - -570.0).abs() < 0.01, "the file said G54: {at:?}");
    until("G55 again", || near(r.m.snapshot().wco, [-500.0, -600.0, -50.0]) && shown_wcs(&r) == "G55");
}

#[test]
fn a_job_freed_for_jogging_keeps_its_work_offset() {
    let (r, log) = rig_rec(SimOptions { speed: 3.0, ..SimOptions::default() });
    r.unlock();
    work_in_g55(&r);
    r.m.load_job("t.nc", &program(200).replace(" G54", ""), None).unwrap();
    r.clear();
    r.m.start(None).unwrap();
    r.wait_state("Run");
    nap(400);
    r.m.pause().unwrap();
    r.wait_job("paused");
    until("the job to be freed", || r.m.free_to_jog().is_ok());
    // The reset out of the hold went back to G54. Zeroing here has to land in the job's offset.
    until("G55 while freed", || r.m.snapshot().state == "Idle" && near(r.m.snapshot().wco, [-500.0, -600.0, -50.0]));
    let from = sent(&log).len();
    r.m.resume().unwrap();
    until("the restart lines", || sent(&log)[from..].iter().any(|l| l.starts_with("G1Z")));
    assert!(sent(&log)[from..].iter().any(|l| l == "G21G90G94G55G17"), "{:?}", &sent(&log)[from..]);
    r.m.stop().unwrap();
    r.wait_job("stopped");
}

#[test]
fn a_file_runs_as_it_is_drawn_whatever_was_typed_before() {
    // A macro that ended in relative inches. The file says neither, and is drawn (and checked)
    // as millimetres, absolute.
    let r = rig(fast());
    r.unlock();
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G20".into(), "G91".into()], "macro").unwrap();
    assert!(wait_block(&r, before));
    r.m.load_job("t.nc", "M3 S18000\nG0 X10 Y10 Z5\nG1 Z-1 F600\nX30\nG0 Z5\nM5\n", None).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("done");
    let at = settled(&r, 100);
    assert!(near(at, [-570.0, -590.0, -45.0]), "{at:?}");
}

#[test]
fn a_macro_at_a_bit_change_does_not_change_the_files_modes() {
    let (r, log) = rig_rec(fast());
    r.unlock();
    r.m.load_job("t.nc", "G21 G90\nM3 S18000\nG0 X10 Y10 Z5\nG1 X12 F600\nG0 Z5\nM5\nT2 M6\nM3 S18000\nG0 X50 Y20\nG1 Z-1\nX60\nG0 Z5\nM5\n", None).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G20".into(), "G91".into(), "G0Z0.5".into(), "G1Z0.1F5".into()], "macro").unwrap();
    assert!(wait_block(&r, before));
    settled(&r, 100);
    r.m.resume().unwrap();
    r.wait_job("done");
    let at = settled(&r, 100);
    assert!(near(at, [-540.0, -580.0, -45.0]), "{at:?}");
    assert!(sent(&log).iter().any(|l| l == "G21G90G94G54G17F600.000"), "{:?}", sent(&log));
}

#[test]
fn a_relative_file_goes_on_from_where_it_was_before_the_bit_change() {
    // The trip to the front moved the spindle; "X5" in a G91 file means 5 mm from the old spot.
    let r = rig(fast());
    r.unlock();
    r.m.set_change_park(Some([-300.0, -400.0, -3.0])).unwrap();
    r.m.load_job("t.nc", "G21 G90\nM3 S18000\nG0 X10 Y10\nG0 Z5\nG91\nG1 X5 F600\nM5\nT2 M6\nM3 S18000\nG0 X5\nG1 Y5\nG90\nM5\n", None).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    let at = settled(&r, 200);
    assert!(near(at, [-300.0, -400.0, -3.0]), "not at the front: {at:?}");
    r.m.resume().unwrap();
    r.wait_job("done");
    let at = settled(&r, 100);
    assert!(near(at, [-580.0, -585.0, -45.0]), "{at:?}");
    assert!(r.alarms().is_empty(), "{:?}", r.alarms());
}

#[test]
fn a_skipped_lift_still_sets_the_modes_on_its_line() {
    // The spindle is high, so "go to clearance height" is held until the bit is over its start
    // point. The units and the feed on that line still count.
    let (r, log) = rig_rec(fast());
    r.unlock();
    r.m.send_line("G53G0Z-1").unwrap();
    until("the top", || (z(&r) - -1.0).abs() < 0.01);
    settled(&r, 100);
    r.m.load_job("t.nc", "G90 G20 G1 Z0.2 F30\nG0 X1 Y1\nG1 Z0.1\nX2\n", None).unwrap();
    r.m.start(None).unwrap();
    r.wait_job("done");
    let at = settled(&r, 100);
    assert!(near(at, [-549.2, -574.6, -47.46]), "{at:?}");
    assert!(sent(&log).iter().any(|l| l == "G90G20G1F30"), "{:?}", sent(&log));
}

#[test]
fn a_refused_restart_line_ends_the_job_before_it_cuts() {
    // The lift was refused (out of travel, say). Resume used to carry on without it.
    let armed = Arc::new(AtomicBool::new(false));
    let a2 = armed.clone();
    let (r, log) = rig_hook(fast(), Some(Box::new(move |l| (a2.load(Ordering::SeqCst) && l.starts_with("G53G0Z")).then(|| "error:15\r\n".to_string()))));
    r.unlock();
    r.m.load_job("t.nc", &program(100), None).unwrap();
    armed.store(true, Ordering::SeqCst);
    let from = sent(&log).len();
    r.m.start(Some(40)).unwrap();
    let j = r.wait_job("stopped");
    assert!(j.message.is_some());
    until("the machine to be free again", || r.m.snapshot().state == "Idle" && !r.m.snapshot().block_running);
    nap(300);
    assert!(r.m.resume().is_err(), "nothing to resume");
    let after = &sent(&log)[from..];
    assert!(!after.iter().any(|l| l.contains("Z-1.000F3000")), "{after:?}");
    assert!(r.events.lock().unwrap().iter().any(|e| matches!(e, Event::Toast { level: "error", text } if text.contains("Stopped before cutting"))));
}

// ----- controllers RouterCraft can't run ----------------------------------------------------------------

/// A controller with GRBL 0.9. One that was on already says no hello when the port is opened.
struct Old {
    out: Vec<u8>,
}
impl Transport for Old {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        if self.out.is_empty() {
            std::thread::sleep(timeout);
        }
        let n = buf.len().min(self.out.len());
        buf[..n].copy_from_slice(&self.out[..n]);
        self.out.drain(..n);
        Ok(n)
    }
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        if data.contains(&b'?') {
            self.out.extend_from_slice(b"<Idle,MPos:0.000,0.000,0.000,WPos:0.000,0.000,0.000>\r\n");
        }
        Ok(())
    }
    fn name(&self) -> String {
        "COM7".into()
    }
}

#[test]
fn a_controller_with_an_old_grbl_is_refused_and_says_why() {
    for (hello, why) in [("\r\nGrbl 0.9j ['$' for help]\r\n<Idle,MPos:0.000,0.000,0.000>\r\n", "runs GRBL 0.9"), ("", "answers like GRBL 0.9")] {
        let ev: Arc<Mutex<Vec<Event>>> = Default::default();
        let ev2 = ev.clone();
        let m = gantry_core::Machine::spawn(gantry_core::MachineConfig::default(), Arc::new(move |e| ev2.lock().unwrap().push(e)));
        m.connect(Box::new(Old { out: hello.into() })).unwrap();
        until("the refusal", || ev.lock().unwrap().iter().any(|e| matches!(e, Event::Connection { state: "disconnected", error: Some(e), .. } if e.contains(why) && e.contains("GRBL 1.1 or newer"))));
        nap(300);
        assert!(!m.snapshot().connected);
        assert!(!ev.lock().unwrap().iter().any(|e| matches!(e, Event::Connection { state: "connected", .. })), "{hello:?}");
    }
}

// ----- machines that can't home -----------------------------------------------------------------

fn no_home(speed: f64) -> SimOptions {
    SimOptions { homing_enabled: false, speed, ..SimOptions::default() }
}

/// Jog to where the stock is and set zero there, like a person would: 20 mm lower than where
/// the machine was switched on.
fn zero_by_hand(r: &Rig) {
    r.wait("settings", |e| matches!(e, Event::Safety { no_home: true, .. }));
    r.wait_state("Idle");
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G21G91".into(), "G0X40Y30".into(), "G0Z-20".into(), "G90".into(), "G10L20P1X0Y0Z0".into()], "Set zero").unwrap();
    assert!(wait_block(r, before));
    until("the new zero", || near(r.m.snapshot().wco, [40.0, 30.0, -20.0]));
    settled(r, 100);
}

#[test]
fn a_machine_that_cannot_home_lifts_above_the_work_instead_of_to_a_machine_height() {
    let (r, log) = rig_rec(no_home(20.0));
    zero_by_hand(&r);
    // RouterCraft's own CAM output starts and ends with "G53 G0 Z-5": 5 mm below where this machine
    // was switched on, which is anywhere.
    r.m.load_job("t.nc", "G90 G21\nG53 G0 Z-5\nM3 S18000\nG0 X10 Y10\nG0 Z5\nG1 Z-2 F400\nG1 X40 F1200\nG0 Z12\nG53 G0 Z-5\nM5\nM30\n", None).unwrap();
    r.clear();
    r.m.start(None).unwrap();
    r.wait_job("done");
    settled(&r, 150);
    let s = sent(&log);
    assert!(s.iter().any(|l| l.contains("G53G0Z-8")), "lift to 12 mm above the work (machine -8): {s:?}");
    assert!(!s.iter().any(|l| l.ends_with("Z-5")), "{s:?}");
    assert!((work(&r)[2] - 12.0).abs() < 0.01);
    let low = r.events.lock().unwrap().iter().filter_map(|e| if let Event::Status { mpos, .. } = e { Some(mpos[2]) } else { None }).fold(0.0, f64::min);
    assert!(low > -22.01, "went down to {low}");
}

#[test]
fn a_machine_that_cannot_home_lifts_out_of_the_stock_for_a_file_that_names_only_cutting_depths() {
    // This file leaves its lifts to "G53", and this machine doesn't know that height. Its own
    // highest Z is 1 mm down in the stock.
    let (r, log) = rig_rec(no_home(20.0));
    zero_by_hand(&r);
    r.m.load_job("t.nc", "G90 G21\nG53 G0 Z-5\nM3 S18000\nG0 X10 Y10\nG1 Z-1 F400\nG1 X40 F1200\nG53 G0 Z-5\nG0 X0 Y0\nM5\nM30\n", None).unwrap();
    r.clear();
    r.m.start(None).unwrap();
    r.wait_job("done");
    settled(&r, 150);
    let s = sent(&log);
    // 10 mm above the work, which is machine -10: before the first trip over and after the cut.
    assert_eq!(s.iter().filter(|l| *l == "G53G0Z-10").count(), 2, "{s:?}");
    assert!((work(&r)[2] - 10.0).abs() < 0.01, "{:?}", work(&r));

    // A trip over with the file loaded and the bit down in a cut, like the Move here button.
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G21G90".into(), "G1Z-1F2000".into()], "Down").unwrap();
    assert!(wait_block(&r, before));
    settled(&r, 100);
    r.clear();
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G21G90".into(), "G53G0Z-5".into(), "G0X50Y20".into()], "Move here").unwrap();
    assert!(wait_block(&r, before));
    settled(&r, 150);
    let sideways: Vec<f64> = r.events.lock().unwrap().iter().filter_map(|e| if let Event::Status { mpos, .. } = e { (mpos[0] > 40.5).then_some(mpos[2]) } else { None }).collect();
    assert!(!sideways.is_empty() && sideways.iter().all(|z| *z > -10.01), "{sideways:?}");
}

#[test]
fn a_job_goes_on_after_a_bit_change_on_a_machine_that_cannot_home() {
    // After the change this file names only X, so it counts on the bit being at Y15 still. The
    // spindle was jogged to the front for the change.
    let (r, log) = rig_rec(no_home(20.0));
    zero_by_hand(&r);
    r.m.load_job("t.nc", "G90 G21\nM3 S18000\nG0 Z5\nG0 X10 Y15\nG1 Z-1 F400\nG1 X20 F1200\nG0 Z5\nT2 M6\nM3 S18000\nG0 X30\nG1 Z-1 F400\nG1 X40 F1200\nG0 Z5\nM5\nM30\n", None).unwrap();
    r.clear();
    r.m.start(None).unwrap();
    r.wait_job("tool_change");
    settled(&r, 100);
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G21G91".into(), "G0Z10".into(), "G0X-15Y-10".into(), "G90".into()], "To the front").unwrap();
    assert!(wait_block(&r, before));
    settled(&r, 100);
    r.clear();
    r.m.resume().unwrap();
    r.wait_job("done");
    settled(&r, 150);
    let low: Vec<[f64; 3]> = r.events.lock().unwrap().iter().filter_map(|e| if let Event::Status { mpos, .. } = e { (mpos[2] < -20.5).then_some(*mpos) } else { None }).collect();
    assert!(!low.is_empty() && low.iter().all(|p| (p[1] - 45.0).abs() < 0.01 && p[0] > 69.9), "cut somewhere else: {low:?}");
    assert!(near(work(&r), [40.0, 15.0, 5.0]), "{:?} {:?}", work(&r), sent(&log));
}

#[test]
fn a_machine_that_cannot_home_refuses_files_aimed_at_the_home_corner() {
    let r = rig(no_home(20.0));
    zero_by_hand(&r);
    for (line, bad) in [("G28", "line 3 (G28)"), ("G91 G28 Z0", "line 3 (G91G28Z0)"), ("G53 G0 X0 Y0", "line 3 (G53G0X0Y0)"), ("G30 X1", "line 3")] {
        r.m.load_job("t.nc", &format!("G90 G21\nG0 Z5\n{line}\nG90\nG0 X5\nM30\n"), None).unwrap();
        let e = r.m.start(None).unwrap_err();
        assert!(e.contains(bad) && e.contains("$22=0"), "{line}: {e}");
    }
    // Typed or in a macro: refused too, and nothing after it runs.
    let at = settled(&r, 100);
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G90G21".into(), "G53G0X-1Y-1".into(), "G0X5".into()], "To the corner").unwrap();
    assert!(!wait_block(&r, before));
    assert_eq!(settled(&r, 150), at);
    // Put in the home corner by hand before it was switched on: then machine positions count.
    r.m.set_guard_options(GuardOptions { zero_by_hand: true, ..GuardOptions::default() }).unwrap();
    assert!(!r.m.snapshot().no_home);
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G90G21".into(), "G53G0X-1Y-1".into()], "To the corner").unwrap();
    assert!(wait_block(&r, before));
    settled(&r, 150);
    let p = r.m.snapshot().mpos;
    assert!((p[0] + 1.0).abs() < 0.01 && (p[1] + 1.0).abs() < 0.01, "{p:?}");
}

#[test]
fn after_a_restart_a_machine_that_cannot_home_needs_its_zero_set_again() {
    // Switched off and on: it says 0,0,0 wherever the bit stands, and still has the old zero.
    let r = rig(SimOptions { g54: [100.0, 50.0, -20.0], ..no_home(20.0) });
    r.wait("the old zero to be called wrong", |e| matches!(e, Event::Safety { zero_stale: [true, true, true], no_home: true, .. }));
    r.m.load_job("t.nc", "G90 G21\nG0 Z5\nG0 X5 Y5\nM30\n", None).unwrap();
    let e = r.m.start(None).unwrap_err();
    assert!(e.contains("X, Y, Z zero"), "{e}");
    let set = |line: &str| {
        let before = r.m.snapshot().blocks_done;
        r.m.send_lines(vec!["G21".into(), line.into()], "Set zero").unwrap();
        assert!(wait_block(&r, before));
    };
    set("G10L20P0X0Y0");
    assert_eq!(r.m.snapshot().zero_stale, [false, false, true]);
    let e = r.m.start(None).unwrap_err();
    assert!(e.contains("the Z zero"), "{e}");
    // A lift is measured from the Z zero, so it has to wait for that as well.
    let before = r.m.snapshot().blocks_done;
    r.m.send_lines(vec!["G53G0Z-3".into()], "Lift").unwrap();
    assert!(!wait_block(&r, before));
    // Another work offset's zero is not this one's.
    set("G10L20P3Z0");
    assert!(r.m.snapshot().zero_stale[2]);
    set("G10L20P1Z0");
    assert_eq!(r.m.snapshot().zero_stale, [false; 3]);
    r.m.start(None).unwrap();
    r.wait_job("done");
    // A stop keeps the position, so the zero stays good.
    settled(&r, 100);
    r.m.realtime(0x18).unwrap();
    nap(600);
    assert_eq!(r.m.snapshot().zero_stale, [false; 3]);
}

#[test]
fn a_machine_that_homes_never_hears_about_a_stale_zero() {
    let r = rig(SimOptions { g54: [-600.0, -600.0, -50.0], ..fast() });
    r.wait("settings", |e| matches!(e, Event::Safety { homing_enabled: Some(true), .. }));
    nap(300);
    assert!(!r.events.lock().unwrap().iter().any(|e| matches!(e, Event::Safety { zero_stale, .. } if zero_stale.contains(&true))));
    assert_eq!(r.m.snapshot().zero_stale, [false; 3]);
}

// ----- other home corners -------------------------------------------------------------------------

fn home(r: &Rig) {
    r.wait_state("Alarm");
    nap(200);
    r.m.send_line("$H").unwrap();
    r.wait("homed", |e| matches!(e, Event::Safety { homed: true, .. }));
    r.wait_state("Idle");
    nap(200);
}

/// Hold a jog button until the machine stops by itself; where it stopped.
fn hold_to_the_end(r: &Rig, x: Option<f64>, y: Option<f64>) -> [f64; 3] {
    let keep = KeepAlive::new(&r.m, None);
    r.m.jog(x, y, None, 5000.0, true).unwrap();
    let end = settled(r, 300);
    drop(keep);
    r.m.jog_stop().unwrap();
    assert_eq!(settled(r, 100), end);
    end
}

#[test]
fn homing_at_the_front_left_works_whichever_way_the_axes_count() {
    // The usual 3-axis kit: switches at the front left and top. Stock GRBL still counts from
    // -travel to 0 there; one built with HOMING_FORCE_SET_ORIGIN counts up from 0.
    for (origin_at_home, lo, hi) in [(false, [-400.0, -300.0], [0.0, 0.0]), (true, [0.0, 0.0], [400.0, 300.0])] {
        let r = rig(SimOptions { homing_dir: 3, origin_at_home, max_travel: [400.0, 300.0, 80.0], speed: 50.0, homing_secs: 0.2, ..SimOptions::default() });
        home(&r);
        if origin_at_home {
            r.wait("the way the axes count", |e| matches!(e, Event::Safety { range: Some([[x, _], ..]), .. } if *x == 0.0));
        }
        let s = r.m.snapshot();
        assert_eq!((s.range[0], s.range[1]), (Some([lo[0], hi[0]]), Some([lo[1], hi[1]])));
        assert_eq!(s.home_low, [true, true, false]);
        // Held jogs run to 1 mm inside each end.
        assert_eq!(hold_to_the_end(&r, Some(1.0), None)[0], hi[0] - 1.0);
        assert_eq!(hold_to_the_end(&r, None, Some(1.0))[1], hi[1] - 1.0);
        assert_eq!(hold_to_the_end(&r, Some(-1.0), None)[0], lo[0] + 1.0);
        // The travel guard agrees.
        r.clear();
        r.m.send_line(&format!("G53G0X{:.0}Y{:.0}", (lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0)).unwrap();
        until("the middle", || (r.m.snapshot().mpos[0] - (lo[0] + hi[0]) / 2.0).abs() < 0.01);
        settled(&r, 100);
        r.m.send_line(&format!("G53G0X{:.0}", hi[0] + 5.0)).unwrap();
        r.wait("the refusal", |e| matches!(e, Event::Console { kind: "error", text } if text.contains("right end")));
        r.m.send_line(&format!("G53G0X{:.0}", lo[0] - 5.0)).unwrap();
        r.wait("the refusal", |e| matches!(e, Event::Console { kind: "error", text } if text.contains("left end")));
        assert!(r.alarms().is_empty());
    }
}

#[test]
fn homing_flags_other_than_1_still_mean_homing_is_on() {
    // grblHAL keeps more than one flag in $22: 5 is on, plus one other option.
    let r = rig(fast());
    r.unlock();
    r.clear();
    r.m.send_line("$22=5").unwrap();
    r.wait("the new setting", |e| matches!(e, Event::Settings { values } if values.get("$22").map(String::as_str) == Some("5")));
    let s = r.m.snapshot();
    assert!(!s.no_home && s.homed);
    r.m.send_line("G53G0X10").unwrap();
    r.wait("the guard", |e| matches!(e, Event::Console { kind: "error", text } if text.contains("right end")));
}

// ----- the same through the commands the screen uses -----------------------------------------------

struct SimHost(SimOptions);
impl Host for SimHost {
    fn simulator(&self) -> Box<dyn Transport> {
        Box::new(gantry_sim::SimTransport::new(self.0.clone()))
    }
}

fn api(tag: &str, opts: SimOptions) -> (Arc<Api>, Arc<Mutex<Vec<Event>>>) {
    let dir = std::env::temp_dir().join(format!("gantry-safety-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ev: Arc<Mutex<Vec<Event>>> = Default::default();
    let ev2 = ev.clone();
    let api = Api::new(dir, Arc::new(move |e| ev2.lock().unwrap().push(e)), Arc::new(SimHost(opts)));
    api.call("connect", &json!({ "port": "SIMULATOR" })).unwrap();
    until("the settings", || api.machine().snapshot().range[0].is_some());
    (api, ev)
}

fn api_settled(api: &Api) -> [f64; 3] {
    until("the machine to stop", || {
        let a = api.machine().snapshot();
        nap(150);
        let b = api.machine().snapshot();
        a.state == "Idle" && b.state == "Idle" && a.mpos == b.mpos && !b.block_running
    });
    api.machine().snapshot().mpos
}

#[test]
fn go_to_buttons_on_a_machine_that_cannot_home() {
    let (api, _) = api("nohome", SimOptions { g54: [10.0, 10.0, 5.0], ..no_home(30.0) });
    until("the stale zero", || api.machine().snapshot().zero_stale == [true; 3]);
    let e = api.call("goto_zero", &json!({ "axes": "XY" })).unwrap_err();
    assert!(e.contains("old X, Y, Z zero"), "{e}");
    assert!(api.call("move_xy", &json!({ "x": 5, "y": 5 })).is_err());
    // Set zero here, then walk away from it and back.
    api.call("set_zero", &json!({ "axes": "XYZ" })).unwrap();
    until("the new zero", || api.machine().snapshot().zero_stale == [false; 3]);
    api.call("move_xy", &json!({ "x": 60, "y": 45 })).unwrap();
    until("moving", || api.machine().snapshot().mpos[0] > 1.0);
    assert_eq!(api_settled(&api), [60.0, 45.0, gantry_core::guard::NO_HOME_LIFT]);
    api.call("goto_zero", &json!({ "axes": "XY" })).unwrap();
    until("moving", || api.machine().snapshot().mpos[0] < 59.0);
    assert_eq!(api_settled(&api), [0.0, 0.0, gantry_core::guard::NO_HOME_LIFT]);
    // Spots counted from the home corner are refused before anything moves.
    for a in [json!({ "front": true, "label": "Change bit" }), json!({ "home": true }), json!({ "x": -5, "y": -5 })] {
        let e = api.call("move_machine_xy", &a).unwrap_err();
        assert!(e.contains("can home"), "{e}");
    }
}

#[test]
fn a_spot_miles_away_is_neither_zero_nor_a_place_to_go() {
    // From the front the 3D view looks along the bed, and a click there once meant a spot 2e16 mm off.
    for homes in [true, false] {
        let (api, _) = api(if homes { "miles" } else { "miles-nohome" }, SimOptions { homing_enabled: homes, homing_secs: 0.2, speed: 30.0, ..SimOptions::default() });
        if homes {
            nap(300);
            api.call("home", &json!({})).unwrap();
            until("homed", || api.machine().snapshot().homed);
        }
        api_settled(&api);
        api.call("set_zero", &json!({ "axes": "XYZ" })).unwrap();
        until("the new zero", || {
            let s = api.machine().snapshot();
            s.zero_stale == [false; 3] && near(s.wco, s.mpos)
        });
        let (at, wco) = (api_settled(&api), api.machine().snapshot().wco);
        for e in [
            api.call("set_zero", &json!({ "axes": "XY", "value": { "x": 1.0, "y": -2.0266198323166656e16 } })).unwrap_err(),
            api.call("move_xy", &json!({ "x": 2.6, "y": 2.0266198323166656e16 })).unwrap_err(),
        ] {
            assert!(e.contains("10 m away"), "{e}");
        }
        assert_eq!(api_settled(&api), at);
        assert_eq!(api.machine().snapshot().wco, wco);
    }
}

#[test]
fn the_corner_plate_finds_the_corner_on_a_machine_that_cannot_home() {
    let bz = gantry_sim::SimBitZero { center: [60.0, 45.0], bore_r: 4.8, top_z: -30.0, inward: [1.0, 1.0] };
    let (api, ev) = api("bore", SimOptions { probe_z_machine: None, bitzero: Some(bz), ..no_home(30.0) });
    api.call("prefs_patch", &json!({ "patch": { "touchPlate": "bitzero" } })).unwrap();
    until("no homing", || api.machine().snapshot().no_home);
    api.call("send_lines", &json!({ "lines": ["G21G91", "G0X61.2Y44.1", "G0Z-25", "G1Z-7F3000", "G90"], "label": "Into the bore" })).unwrap();
    until("the bit in the bore", || (api.machine().snapshot().mpos[2] + 32.0).abs() < 0.01);
    api_settled(&api);
    api.call("tool_run", &json!({ "id": "probe_xyz", "inputs": { "corner": "front-left", "go": true } })).unwrap();
    let said = || ev.lock().unwrap().iter().find_map(|e| if let Event::Toast { level, text } = e { text.starts_with("XYZ probe").then(|| (level.to_string(), text.clone())) } else { None });
    until("the end of the probe", || said().is_some());
    assert_eq!(said().unwrap().0, "info", "{:?}", said());
    // The corner is X0 Y0, and the stock is 13 mm under the top of the plate.
    until("the new zero", || near(api.machine().snapshot().wco, [60.0, 45.0, -43.0]));
}

#[test]
fn a_stopped_job_is_picked_up_again_on_a_machine_that_cannot_home() {
    let (api, ev) = api("again", no_home(8.0));
    until("no homing", || api.machine().snapshot().no_home);
    api.call("send_lines", &json!({ "lines": ["G21G91", "G0X40Y30Z-20", "G90", "G10L20P1X0Y0Z0", "G0Z10"], "label": "Zero" })).unwrap();
    until("the new zero", || near(api.machine().snapshot().wco, [40.0, 30.0, -20.0]));
    api_settled(&api);
    api.call("load_job", &json!({ "name": "a.nc", "text": "G21 G90\nM3 S18000\nG0 Z6\nG0 X0 Y0\nG1 Z-2 F600\nG1 X100 F1500\nG1 Y40\nG1 X0\nG0 Z6\nM5\nM30\n" })).unwrap();
    api.call("job_start", &json!({})).unwrap();
    until("the second side", || api.machine().snapshot().mpos[1] > 35.0);
    api.call("job_stop", &json!({})).unwrap();
    until("the stop", || api.machine().snapshot().job_state == JobState::Stopped);
    api_settled(&api);
    // It stood still when the controller was reset, so the zero still holds.
    assert_eq!(api.machine().snapshot().zero_stale, [false; 3]);
    ev.lock().unwrap().clear();
    api.call("job_start", &json!({ "from_line": 7 })).unwrap();
    until("the end", || api.machine().snapshot().job_state == JobState::Done);
    api_settled(&api);
    // Over the corner at the height the file moves around at, then along the second and third side.
    let path: Vec<[f64; 3]> = ev.lock().unwrap().iter().filter_map(|e| if let Event::Status { wpos, .. } = e { Some(*wpos) } else { None }).collect();
    let on = |v: f64, at: f64| (v - at).abs() < 0.01;
    assert!(path.iter().any(|p| on(p[2], -2.0) && on(p[1], 40.0) && p[0] < 50.0), "{path:?}");
    assert!(path.iter().all(|p| p[2] > 5.99 || on(p[0], 100.0) || on(p[1], 40.0)), "{path:?}");
}

#[test]
fn the_front_is_the_front_whichever_way_the_axes_count() {
    for (origin_at_home, front) in [(false, [-200.0, -270.0]), (true, [200.0, 30.0])] {
        let (api, ev) = api(if origin_at_home { "front1" } else { "front0" }, SimOptions { homing_dir: 3, origin_at_home, max_travel: [400.0, 300.0, 80.0], speed: 50.0, homing_secs: 0.2, ..SimOptions::default() });
        nap(300);
        api.call("home", &json!({})).unwrap();
        until("homed", || api.machine().snapshot().homed);
        if origin_at_home {
            until("the way the axes count", || api.machine().snapshot().range[0] == Some([0.0, 400.0]));
        }
        api_settled(&api);
        api.call("move_machine_xy", &json!({ "front": true })).unwrap();
        until("the front", || {
            let p = api.machine().snapshot().mpos;
            (p[0] - front[0]).abs() < 0.01 && (p[1] - front[1]).abs() < 0.01
        });
        api_settled(&api);
        let errors: Vec<String> = ev.lock().unwrap().iter().filter_map(|e| if let Event::Console { kind: "error" | "alarm", text } = e { Some(text.clone()) } else { None }).collect();
        assert!(errors.is_empty(), "{errors:?}");
    }
}

/// Connect again: the test simulator starts over with it, like a controller that was switched
/// off and on.
fn power_cycle(api: &Api) {
    api.call("disconnect", &json!({})).unwrap();
    until("disconnected", || !api.machine().snapshot().connected);
    api.call("connect", &json!({ "port": "SIMULATOR" })).unwrap();
    until("the settings", || api.machine().snapshot().range[0].is_some());
}

/// Does the loaded job run into the marked screw?
fn hits(api: &Api) -> bool {
    !api.call("tool_run", &json!({ "id": "screw_check", "inputs": {} })).unwrap()["warnings"].as_array().unwrap().is_empty()
}

/// A screw marked 30 mm to the right of the zero, and a job that cuts along X.
fn mark_screw(api: &Api, place: Option<String>) {
    let s = api.machine().snapshot();
    let screw = json!([{ "id": "s1", "label": "Screw 1", "mx": s.wco[0] + 30.0, "my": s.wco[1], "mz": s.wco[2], "place": place }]);
    api.call("screws_set", &json!({ "screws": screw })).unwrap();
}

const ALONG_X: &str = "G21 G90\nG0 X0 Y0 Z5\nG1 Z-1 F300\nG1 X50\nG0 Z5\n";

#[test]
fn a_screw_marked_before_the_position_was_lost_says_nothing_any_more() {
    let (api, _) = api("place-nohome", no_home(30.0));
    until("no homing", || api.machine().snapshot().no_home);
    api.load_text("a.nc", ALONG_X).unwrap();
    let place = api.machine().snapshot().place;
    assert!(place.is_some());
    mark_screw(&api, place.clone());
    assert!(hits(&api));
    // A mark that names no place was made on a machine that homed.
    mark_screw(&api, None);
    assert!(!hits(&api));
    mark_screw(&api, place.clone());
    power_cycle(&api);
    until("another place", || api.machine().snapshot().place.is_some_and(|p| Some(p) != place));
    assert!(!hits(&api), "the machine can be anywhere since it was switched off");
    // One mark that can't be read doesn't switch the check off for the others.
    let e = api.call("screws_set", &json!({ "screws": [{ "id": "s2" }] })).unwrap_err();
    assert!(e.contains("can't be read"), "{e}");
}

#[test]
fn a_screw_marked_on_a_homed_machine_is_still_there_after_a_restart() {
    let (api, _) = api("place-homes", SimOptions { speed: 50.0, homing_secs: 0.2, ..SimOptions::default() });
    api.load_text("a.nc", ALONG_X).unwrap();
    let before = api.machine().snapshot().place;
    assert!(before.is_some(), "not homed yet");
    nap(300);
    api.call("home", &json!({})).unwrap();
    until("homed", || api.machine().snapshot().homed);
    assert_eq!(api.machine().snapshot().place, None);
    mark_screw(&api, before);
    assert!(!hits(&api), "marked before homing");
    mark_screw(&api, None);
    assert!(hits(&api));
    power_cycle(&api);
    assert!(!api.machine().snapshot().homed);
    assert!(hits(&api), "homing brings its position back");
}

/// Someone who always puts the machine in its corner before switching it on is not told to home.
#[test]
fn a_machine_zeroed_by_hand_is_trusted_and_can_be_calibrated() {
    let (api, _) = api("byhand", no_home(50.0));
    until("no homing", || api.machine().snapshot().no_home);
    api.call("prefs_patch", &json!({ "patch": { "machineZeroByHand": true } })).unwrap();
    until("trusted", || api.machine().snapshot().place.is_none());
    let s = api.machine().snapshot();
    assert!(!s.no_home && !s.homed);
    api.call("send_line", &json!({ "line": "G53 G0 X-200 Y-200 Z-5" })).unwrap();
    until("there", || api.machine().snapshot().mpos == [-200.0, -200.0, -5.0]);
    api_settled(&api);
    let r = api.call("calib_steps_run", &json!({ "axis": "X", "distance": 100, "go": true })).unwrap();
    assert_eq!(r["distance"], 100.0);
}
