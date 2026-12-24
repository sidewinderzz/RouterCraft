//! A press on a screen that had lost touch with RouterCraft.
//!
//! When Wi-Fi drops for a few seconds, whatever was pressed meanwhile is delivered once the link
//! is back. By then somebody may have their hands at the bit, so a late jog, start or macro must
//! not go out. RouterCraft tells every screen on the network the time a couple of times a second
//! ([`now_ms`]); a screen sends the last time it heard along with each command, and [`check`]
//! refuses the command when that is too long ago. Stopping is never too late.

use serde_json::Value;
use std::sync::OnceLock;
use std::time::Instant;

/// How far behind a screen may be, ms. The time goes out at least every half second.
const TOO_LATE: u64 = 2500;

/// Commands that read, save or stop something, by how their names start. The browser screen has
/// the same two lists (ui/src/api/late.ts, compared by ui/tests/settings.test.ts).
const HARMLESS_STARTS: [&str; 12] = ["agent_", "c2d_", "cam_", "fw_", "get_", "joblog_", "macros_", "pendant_", "prefs_", "resume_", "screws_", "toollib_"];
const HARMLESS: [&str; 29] = [
    "bitsetter_state", "build_info", "calib_square_solve", "calib_status", "calib_steps_solve", "connect", "disconnect", "halt", "job_export", "job_origin", "job_pause", "job_restore",
    "job_stop", "job_text", "job_unload", "jog_alive", "jog_floor", "jog_stop", "level_cancel", "level_preview", "level_status", "list_ports", "live_list", "load_job",
    "recover_dismiss", "refresh", "snapshot", "stock_paint_step", "tools_list",
];

/// Milliseconds since RouterCraft started.
pub fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Can this wait? Everything not named here may move the machine or change what it does next.
fn harmless(cmd: &str, args: &Value) -> bool {
    let is = |k: &str, of: &[&str]| args.get(k).and_then(Value::as_str).is_some_and(|v| of.contains(&v));
    match cmd {
        "realtime" => is("op", &["feed_hold", "jog_cancel", "reset", "status"]),
        // Pictures of the loaded job.
        "tool_run" => is("id", &["heightmap", "screw_check"]),
        _ => HARMLESS.contains(&cmd) || HARMLESS_STARTS.iter().any(|s| cmd.starts_with(s)),
    }
}

/// `heard`: the last [`now_ms`] the screen had from RouterCraft, if it says. A time from the future is
/// from before RouterCraft was restarted.
pub fn check(cmd: &str, args: &Value, heard: Option<&Value>) -> Result<(), String> {
    let Some(heard) = heard.and_then(Value::as_u64) else { return Ok(()) };
    let now = now_ms();
    if (heard <= now && now - heard <= TOO_LATE) || harmless(cmd, args) {
        return Ok(());
    }
    Err("That press reached RouterCraft late (the network link was stuck), so nothing was done. Look at the machine, then press it again.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_late_press_only_stops_or_reads() {
        now_ms();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let at = |ms: u64| Some(json!(ms));
        let ok = |cmd: &str, args: Value, heard: Option<Value>| check(cmd, &args, heard.as_ref()).is_ok();
        // On time, or a screen that doesn't say.
        assert!(ok("jog", json!({}), at(now_ms())));
        assert!(ok("jog", json!({}), None));
        // From before a restart of RouterCraft: just as stale.
        let odd = at(now_ms() + 60_000);
        for cmd in ["jog", "job_start", "job_resume", "macro_run", "send_line", "home", "unlock", "set_zero", "move_machine_xy", "level_start", "calib_move", "something_new"] {
            assert!(!ok(cmd, json!({}), odd.clone()), "{cmd}");
        }
        for cmd in ["halt", "job_stop", "job_pause", "jog_stop", "prefs_patch", "get_state", "cam_generate"] {
            assert!(ok(cmd, json!({}), odd.clone()), "{cmd}");
        }
        assert!(ok("realtime", json!({ "op": "feed_hold" }), odd.clone()));
        assert!(!ok("realtime", json!({ "op": "cycle_start" }), odd.clone()));
        assert!(ok("tool_run", json!({ "id": "heightmap" }), odd.clone()));
        assert!(!ok("tool_run", json!({ "id": "probe_z", "inputs": { "go": true } }), odd));
    }
}
