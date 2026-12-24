//! API side of the guided calibration wizards (`calib_*` commands). The maths and G-code live
//! in `gantry_tools::calibrate`; this file reads the machine, sends the moves (through the
//! normal streamer, so the travel guard checks every line) and writes `$100-$102` after a
//! firmware backup.
//!
//! | cmd | args | returns |
//! |---|---|---|
//! | `calib_status` | `{}` | `{ state, homed, block_running, blocks_done, last_block_ok, steps: [$100,$101,$102], travel: [$130..] }` |
//! | `calib_square_run` | `SquarePlan` + `go` | `{ lines }`; with `go:true` the marks are made |
//! | `calib_square_solve` | `SquareMeasure` | `SquareResult` |
//! | `calib_steps_run` | `StepsPlan` + `go` | `{ lines, distance }` (signed mm) |
//! | `calib_steps_solve` | `{ axis, commanded, measured }` | `StepsResult` |
//! | `calib_steps_apply` | `{ axis, value }` | `{ backup, key, value }` (backs up first) |
//! | `calib_move` | `{ axis, by, feed }` | `null` (relative move, e.g. back to the start) |

use crate::api::Api;
use crate::machine::Snapshot;
use gantry_tools::calibrate::{solve_square, solve_steps, SquareMeasure, SquarePlan, StepsPlan, AXES, MAX_CHANGE_PCT};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn setting(s: &Snapshot, key: &str) -> Option<f64> {
    s.settings.get(key).and_then(|v| v.trim().parse::<f64>().ok())
}

/// Lowest and highest machine position of each axis. A machine that can't home has none, and
/// whoever stands at it has to see that there is room.
fn range(s: &Snapshot) -> Result<[[f64; 2]; 3], String> {
    if s.no_home {
        return Ok([[f64::NEG_INFINITY, f64::INFINITY]; 3]);
    }
    let [Some(x), Some(y), Some(z)] = s.range else {
        return Err("RouterCraft hasn't read the machine's travel ($130-$132) yet. Open Settings > Firmware and refresh, then try again.".into());
    };
    Ok([x, y, z])
}

/// The machine must be connected, homed (if it can), idle and not running a job.
fn ready(s: &Snapshot) -> Result<(), String> {
    if !s.connected {
        return Err("Connect to the machine first.".into());
    }
    if s.job_state.active() {
        return Err("Not while a job is running.".into());
    }
    // A machine without switches, whose owner puts it in its corner by hand, can't home either.
    if s.place.is_some() && !s.no_home {
        return Err("Home the machine first, so RouterCraft knows where the ends of travel are.".into());
    }
    if s.state != "Idle" || s.block_running {
        return Err(format!("Wait until the machine is idle (it's {} now).", s.state));
    }
    Ok(())
}

/// The status report can lag a finished block by a poll or two: give it a moment to say Idle.
fn settled(m: &crate::machine::Machine) -> Snapshot {
    let t0 = Instant::now();
    loop {
        let s = m.snapshot();
        if (s.state == "Idle" && !s.block_running) || t0.elapsed() > Duration::from_millis(1500) {
            return s;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn axis_arg(args: &Value) -> Result<usize, String> {
    match args.get("axis") {
        Some(Value::Number(n)) => n.as_u64().map(|v| v as usize).filter(|v| *v < 3).ok_or_else(|| "axis must be 0, 1 or 2".into()),
        Some(Value::String(s)) => AXES.iter().position(|a| s.eq_ignore_ascii_case(&a.to_string())).ok_or_else(|| "axis must be X, Y or Z".into()),
        _ => Err("missing 'axis'".into()),
    }
}

fn parse<T: serde::de::DeserializeOwned>(args: &Value) -> Result<T, String> {
    serde_json::from_value(args.clone()).map_err(|e| e.to_string())
}

fn go(args: &Value) -> bool {
    args.get("go").and_then(Value::as_bool).unwrap_or(false)
}

pub fn call(api: &Api, cmd: &str, args: &Value) -> Result<Value, String> {
    let m = api.machine();
    match cmd {
        "calib_status" => {
            let s = m.snapshot();
            let steps: Vec<Value> = ["$100", "$101", "$102"].iter().map(|k| json!(setting(&s, k))).collect();
            let trav: Vec<Value> = ["$130", "$131", "$132"].iter().map(|k| json!(setting(&s, k))).collect();
            Ok(json!({
                "state": s.state, "connected": s.connected, "homed": s.homed, "no_home": s.no_home,
                "block_running": s.block_running, "blocks_done": s.blocks_done, "last_block_ok": s.last_block_ok,
                "steps": steps, "travel": trav,
            }))
        }
        "calib_square_run" => {
            let s = settled(m);
            ready(&s)?;
            let plan: SquarePlan = parse(args)?;
            let lines = plan.gcode(s.mpos, range(&s)?)?;
            if go(args) {
                m.send_lines(lines.clone(), "Squaring marks")?;
            }
            Ok(json!({ "lines": lines }))
        }
        "calib_square_solve" => {
            let mut meas: SquareMeasure = parse(args)?;
            if !(meas.gantry_span > 0.0) {
                // The side rails stand a little wider apart than the bit can travel.
                meas.gantry_span = m.snapshot().range[0].map(|[lo, hi]| hi - lo + 50.0).unwrap_or(0.0);
            }
            serde_json::to_value(solve_square(&meas)?).map_err(|e| e.to_string())
        }
        "calib_steps_run" => {
            let s = settled(m);
            ready(&s)?;
            let plan = StepsPlan { axis: axis_arg(args)?, ..parse::<StepsPlan>(&strip_axis(args))? };
            let (lines, distance) = plan.gcode(s.mpos, range(&s)?)?;
            if go(args) {
                m.send_lines(lines.clone(), &format!("Calibrate {}", AXES[plan.axis]))?;
            }
            Ok(json!({ "lines": lines, "distance": distance }))
        }
        "calib_steps_solve" => {
            let axis = axis_arg(args)?;
            let s = m.snapshot();
            let old = setting(&s, &format!("${}", 100 + axis)).unwrap_or(0.0);
            let commanded = args.get("commanded").and_then(Value::as_f64).ok_or("missing 'commanded'")?;
            let measured = args.get("measured").and_then(Value::as_f64).ok_or("missing 'measured'")?;
            serde_json::to_value(solve_steps(axis, old, commanded, measured)?).map_err(|e| e.to_string())
        }
        "calib_steps_apply" => {
            let axis = axis_arg(args)?;
            let value = args.get("value").and_then(Value::as_f64).ok_or("missing 'value'")?;
            let s = settled(m);
            ready(&s)?;
            let key = format!("${}", 100 + axis);
            let old = setting(&s, &key).ok_or_else(|| format!("Couldn't read the current {key}. Refresh the settings first."))?;
            if !(value > 0.0) || ((value / old - 1.0) * 100.0).abs() > MAX_CHANGE_PCT {
                return Err(format!("{key}={value} is too far from the current {old} to be a calibration. Not written."));
            }
            // Backup first: if it fails, nothing is written.
            let backup = api.fw_backup().map_err(|e| format!("The firmware backup failed, so {key} wasn't changed: {e}"))?;
            let text = format!("{value:.3}");
            m.send_line(&format!("{key}={text}"))?;
            // Read the settings back and check the new value took.
            std::thread::sleep(Duration::from_millis(150));
            m.send_line("$$")?;
            let t0 = Instant::now();
            loop {
                let now = m.snapshot();
                if setting(&now, &key).map(|v| (v - value).abs() < 0.0015).unwrap_or(false) {
                    break;
                }
                if t0.elapsed() > Duration::from_secs(4) {
                    return Err(format!("Sent {key}={text} but the controller didn't confirm it. Check Settings > Firmware. Backup: {}", backup["name"].as_str().unwrap_or("?")));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(json!({ "backup": backup["name"], "key": key, "value": value, "old": old }))
        }
        "calib_move" => {
            let s = settled(m);
            ready(&s)?;
            let axis = axis_arg(args)?;
            let by = args.get("by").and_then(Value::as_f64).ok_or("missing 'by'")?;
            let feed = args.get("feed").and_then(Value::as_f64).unwrap_or(1000.0).clamp(50.0, 3000.0);
            let lines = vec!["G21 G91".to_string(), format!("G1 {}{:.3} F{:.0}", AXES[axis], by, feed), "G4 P0".into(), "G90".into()];
            m.send_lines(lines, &format!("Move {}", AXES[axis]))?;
            Ok(Value::Null)
        }
        _ => Err(format!("unknown command '{cmd}'")),
    }
}

/// `StepsPlan` wants a numeric axis; the UI may send "X". Parse the axis separately.
fn strip_axis(args: &Value) -> Value {
    let mut a = args.clone();
    if let Some(o) = a.as_object_mut() {
        o.remove("axis");
        o.remove("go");
    }
    a
}
