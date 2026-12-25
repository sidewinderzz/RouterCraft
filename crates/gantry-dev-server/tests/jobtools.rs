//! Time estimate, crash resume record, job log and tool library against the simulator.

use gantry_core::api::{Api, Host};
use gantry_core::{Event, Transport};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct SimHost(gantry_sim::SimOptions);
impl Host for SimHost {
    fn simulator(&self) -> Box<dyn Transport> {
        Box::new(gantry_sim::SimTransport::new(self.0.clone()))
    }
}

type Events = Arc<Mutex<Vec<Event>>>;

fn open(dir: &std::path::Path, opts: gantry_sim::SimOptions) -> (Arc<Api>, Events) {
    let ev: Events = Default::default();
    let ev2 = ev.clone();
    let api = Api::new(dir.to_path_buf(), Arc::new(move |e| ev2.lock().unwrap().push(e)), Arc::new(SimHost(opts)));
    (api, ev)
}

fn start(dir: &std::path::Path, speed: f64) -> (Arc<Api>, Events) {
    let (api, ev) = open(dir, gantry_sim::SimOptions { speed, homing_secs: 0.2, ..Default::default() });
    api.call("connect", &json!({ "port": "SIMULATOR" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    std::thread::sleep(Duration::from_millis(300));
    api.call("home", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Idle"));
    // Work zero in the middle of the bed.
    ev.lock().unwrap().clear();
    api.call("send_lines", &json!({ "lines": ["G53 G0 X-600 Y-600 Z-40", "G10 L20 P0 X0 Y0 Z0"], "label": "zero" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Console { kind: "info", text } if text == "zero finished"));
    std::thread::sleep(Duration::from_millis(400));
    (api, ev)
}

fn fresh_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("gantry-jobtools-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn wait(ev: &Events, pred: impl Fn(&Event) -> bool) -> Event {
    let t0 = Instant::now();
    loop {
        if let Some(e) = ev.lock().unwrap().iter().find(|e| pred(e)) {
            return e.clone();
        }
        assert!(t0.elapsed() < Duration::from_secs(30), "timeout");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn job_state(ev: &Events, want: &'static str) -> gantry_core::events::JobEvent {
    match wait(ev, |e| matches!(e, Event::Job(j) if j.state == want)) {
        Event::Job(j) => j,
        _ => unreachable!(),
    }
}

/// A zig-zag pocket: 120 passes, 100 mm wide, at Z-1.
fn zigzag() -> String {
    let mut g = String::from("(TOOL/MILL,6.35,0,19.05,0)\nG21 G90\nT201 M6\nM3 S18000\nG0 Z5\nG0 X0 Y0\nG1 Z-1 F300\n");
    for i in 0..120 {
        g.push_str(&format!("G1 X{} F2000\nG1 Y{}\n", if i % 2 == 0 { 100 } else { 0 }, i + 1));
    }
    g.push_str("G0 Z5\nM5\n");
    g
}

#[test]
fn estimate_log_and_tool_library() {
    let dir = fresh_dir("log");
    let (api, ev) = start(&dir, 60.0);
    let text = zigzag().replace("T201 M6\n", "T201\n");
    let an = api.call("load_job", &json!({ "name": "pocket.nc", "text": text })).unwrap();
    // 120 x 100 mm at 2000 mm/min = 360 s of cutting; ramps at every turn add to that.
    let est = an["est_ms"].as_u64().unwrap();
    assert!(est > 365_000 && est < 420_000, "estimate {est}");
    let tools = api.call("toollib_for_job", &json!({})).unwrap();
    assert_eq!(tools[0]["number"], 201);
    assert_eq!(tools[0]["library"]["diameter_mm"], 6.35);
    assert_eq!(tools[0]["from_file"]["type"], "flat");

    ev.lock().unwrap().clear();
    api.call("job_start", &json!({})).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    // While running: a resume record exists and the time left counts down from the estimate.
    gantry_core::files::settle();
    assert!(dir.join("resume.json").exists() && dir.join("resume-job.nc").exists());
    let left: Vec<u64> = ev.lock().unwrap().iter().filter_map(|e| if let Event::Job(j) = e { j.remaining_ms.filter(|_| j.state == "running") } else { None }).collect();
    assert!(left.len() > 3 && left[0] <= est && left.last().unwrap() < &left[0], "{left:?}");
    assert!(api.call("resume_info", &json!({})).unwrap().is_null(), "no resume offer for the job that is running");
    let done = job_state(&ev, "done");
    // The simulator has no acceleration, so it runs at distance / feed: a little quicker than planned.
    let real = done.elapsed_ms as f64 * 60.0;
    assert!(real > est as f64 * 0.8 && real < est as f64 * 1.1, "ran {real} ms (sim time), estimated {est}");
    std::thread::sleep(Duration::from_millis(100));
    gantry_core::files::settle();
    assert!(!dir.join("resume.json").exists(), "finished job leaves nothing to resume");

    let log = api.call("joblog_list", &json!({})).unwrap();
    assert_eq!(log.as_array().unwrap().len(), 1);
    assert_eq!(log[0]["result"], "finished");
    assert_eq!(log[0]["name"], "pocket.nc");
    assert_eq!(log[0]["bit"], "#201 1/4 in flat end mill");
    api.call("joblog_update", &json!({ "id": log[0]["id"], "notes": "oak, \"good\" finish", "stock": "3/4 oak" })).unwrap();
    let csv = api.call("joblog_csv", &json!({})).unwrap();
    assert!(csv["csv"].as_str().unwrap().contains("\"oak, \"\"good\"\" finish\""), "{csv}");

    // Tool library: edits are saved, bad diameters refused.
    let mut lib = api.call("toollib_list", &json!({})).unwrap();
    lib[0]["feed_mm_min"] = json!(2222);
    api.call("toollib_save", &json!({ "tools": lib })).unwrap();
    assert_eq!(api.call("toollib_list", &json!({})).unwrap()[0]["feed_mm_min"], 2222);
    assert!(api.call("toollib_save", &json!({ "tools": [{ "name": "bad", "diameter_mm": 0 }] })).is_err());
}

#[test]
fn new_builtin_bits_reach_a_saved_library_once() {
    let dir = fresh_dir("toollib_added");
    std::fs::create_dir_all(&dir).unwrap();
    // A library saved before the Amana 45-522 was built in.
    std::fs::write(dir.join("toollib.json"), r#"[{"id":"201","number":201,"name":"mine","kind":"flat","diameter_mm":6.35,"flutes":3}]"#).unwrap();
    let api = Api::new(dir.clone(), Arc::new(|_| {}), Arc::new(SimHost(Default::default())));
    let lib = api.call("toollib_list", &json!({})).unwrap();
    let amana = lib.as_array().unwrap().iter().find(|t| t["id"] == "45522").expect("45-522 added");
    assert_eq!(amana["diameter_mm"], 25.4);
    assert_eq!(amana["flutes"], 3);
    assert_eq!(lib[0]["name"], "mine");
    // Deleted on purpose: it stays deleted.
    api.call("toollib_save", &json!({ "tools": [lib[0].clone()] })).unwrap();
    assert_eq!(api.call("toollib_list", &json!({})).unwrap().as_array().unwrap().len(), 1);
}

#[test]
fn saved_bits_get_their_cutting_length_once() {
    let dir = fresh_dir("toollib_flute");
    std::fs::create_dir_all(&dir).unwrap();
    // A library saved before bits had a cutting length: a stock #201, and a "102" entry that
    // was turned into a 2 mm bit by hand.
    std::fs::write(dir.join("toollib.json"), r#"[{"id":"201","number":201,"name":"mine","kind":"flat","diameter_mm":6.35,"flutes":3},{"id":"102","number":102,"name":"2 mm","kind":"flat","diameter_mm":2.0,"flutes":2}]"#).unwrap();
    std::fs::write(dir.join("toollib_added.json"), r#"["45522"]"#).unwrap();
    let api = Api::new(dir.clone(), Arc::new(|_| {}), Arc::new(SimHost(Default::default())));
    let mut lib = api.call("toollib_list", &json!({})).unwrap();
    assert_eq!(lib[0]["flute_mm"], 19.05);
    assert_eq!(lib[0]["name"], "mine");
    assert!(lib[1].get("flute_mm").is_none(), "a different bit under the same id must not get the #102's cutting length");
    // Blanked by hand: it stays blank.
    lib[0]["flute_mm"] = serde_json::Value::Null;
    api.call("toollib_save", &json!({ "tools": lib })).unwrap();
    assert!(api.call("toollib_list", &json!({})).unwrap()[0]["flute_mm"].is_null());
}

#[test]
fn saved_flattening_bit_gets_its_ramp_once() {
    let dir = fresh_dir("toollib_ramp");
    std::fs::create_dir_all(&dir).unwrap();
    // A library saved with the 45-522 before bits had a ramp angle.
    std::fs::write(dir.join("toollib.json"), r#"[{"id":"45522","number":45522,"name":"Amana","kind":"flat","diameter_mm":25.4,"flutes":3,"plunge_mm_min":381}]"#).unwrap();
    std::fs::write(dir.join("toollib_added.json"), r#"["45522"]"#).unwrap();
    let api = Api::new(dir.clone(), Arc::new(|_| {}), Arc::new(SimHost(Default::default())));
    let mut lib = api.call("toollib_list", &json!({})).unwrap();
    assert_eq!(lib[0]["ramp_deg"], 2);
    assert_eq!(lib[0]["name"], "Amana");
    // Turned off by hand: it stays off.
    lib[0]["ramp_deg"] = json!(0);
    api.call("toollib_save", &json!({ "tools": lib })).unwrap();
    assert_eq!(api.call("toollib_list", &json!({})).unwrap()[0]["ramp_deg"], 0);
}

#[test]
fn stopped_job_resumes_after_restart() {
    let dir = fresh_dir("resume");
    let stopped_line;
    {
        let (api, ev) = start(&dir, 20.0);
        api.call("load_job", &json!({ "name": "pocket.nc", "text": zigzag().replace("T201 M6\n", "") })).unwrap();
        ev.lock().unwrap().clear();
        api.call("job_start", &json!({})).unwrap();
        wait(&ev, |e| matches!(e, Event::Job(j) if j.state == "running" && j.src_line > 60));
        // "Power cut": the controller resets in the middle of a move.
        api.call("realtime", &json!({ "op": "reset" })).unwrap();
        let j = job_state(&ev, "stopped");
        stopped_line = j.src_line;
        std::thread::sleep(Duration::from_millis(300));
        api.call("disconnect", &json!({})).unwrap();
    }
    // RouterCraft starts again on the same data folder.
    let (api, ev) = start(&dir, 60.0);
    let info = api.call("resume_info", &json!({})).unwrap();
    assert_eq!(info["name"], "pocket.nc");
    let line = info["line"].as_u64().unwrap() as usize;
    let suggest = info["suggest"].as_u64().unwrap() as usize;
    assert!(line >= stopped_line && line > 60, "{info}");
    // GRBL had moves queued: the restart line is at or before the last accepted line, not far back.
    assert!(suggest <= line && suggest + 40 >= line, "suggest {suggest} for line {line}");
    assert!(info["line_text"].as_str().unwrap().starts_with("G1"), "{info}");
    assert!(info["remaining_ms"].as_u64().unwrap() > 0);

    api.call("resume_load", &json!({})).unwrap();
    ev.lock().unwrap().clear();
    api.call("job_start", &json!({ "from_line": suggest })).unwrap();
    job_state(&ev, "done");
    let all = ev.lock().unwrap();
    assert!(!all.iter().any(|e| matches!(e, Event::Console { kind: "error" | "alarm", .. })));
    // The restart lifted to safe Z, started the spindle, and only then went down.
    drop(all);
    std::thread::sleep(Duration::from_millis(100));
    gantry_core::files::settle();
    assert!(!dir.join("resume.json").exists());
    let log = api.call("joblog_list", &json!({})).unwrap();
    assert_eq!(log[0]["result"], "finished");
    assert_eq!(log[0]["from_line"].as_u64().unwrap() as usize, suggest - 1);
    assert_eq!(log[1]["result"], "stopped");
}

/// A job that ends at a bit change carries on with that change. The machine has come to the front
/// for it, so the spot it stands on must not be taken for the spot the job got to.
#[test]
fn a_job_stopped_at_a_bit_change_carries_on_with_that_change() {
    let dir = fresh_dir("resume_change");
    let text = "G21 G90\n(#201 1/4 in flat)\nT201 M6\nM3 S18000\nG0 X0 Y0\nG0 Z5\nG1 Z-1 F600\nG1 X20 F1500\nG0 Z20\nM5\n(#102 1/8 in flat)\nT102 M6\nM3 S20000\nG0 X0 Y0\nG0 Z5\nG1 Z-1 F400\nG1 Y20 F1000\nG0 Z20\nM5\nM30\n";
    {
        let (api, ev) = start(&dir, 60.0);
        api.call("load_job", &json!({ "name": "two bits.nc", "text": text })).unwrap();
        ev.lock().unwrap().clear();
        api.call("job_start", &json!({ "bit_ready": true })).unwrap();
        assert_eq!(job_state(&ev, "tool_change").src_line, 12);
        std::thread::sleep(Duration::from_millis(150));
        // Written at once: a power cut while the bits are being swapped finds it.
        gantry_core::files::settle();
        let r: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("resume.json")).unwrap()).unwrap();
        assert_eq!((r["line"].as_u64(), r["bit_change"].as_bool()), (Some(12), Some(true)), "{r}");
        wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Idle"));
        api.call("job_stop", &json!({})).unwrap();
        job_state(&ev, "stopped");
        std::thread::sleep(Duration::from_millis(200));
        api.call("disconnect", &json!({})).unwrap();
    }
    let (api, ev) = start(&dir, 60.0);
    let info = api.call("resume_info", &json!({})).unwrap();
    assert_eq!((info["suggest"].as_u64(), info["bit_change"].as_bool(), info["bit"]["tool"].as_u64()), (Some(12), Some(true), Some(102)), "{info}");
    api.call("resume_load", &json!({})).unwrap();
    ev.lock().unwrap().clear();
    // It asks for the bit first, although the screen says that a bit was checked. Until then the
    // spindle stays up and off: a longer bit may be in already.
    api.call("job_start", &json!({ "from_line": 12, "bit_ready": true })).unwrap();
    assert_eq!(job_state(&ev, "tool_change").tool, Some(102));
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Idle"));
    let z = heights(&ev);
    assert!(z.windows(2).all(|w| w[1] >= w[0]) && z.last() == Some(&-3.0), "up, and never down: {z:?}");
    let router_on = |ev: &Events| ev.lock().unwrap().iter().any(|e| matches!(e, Event::Status { spindle, .. } if *spindle > 0.0));
    assert!(!router_on(&ev));
    ev.lock().unwrap().clear();
    api.call("job_resume", &json!({})).unwrap();
    job_state(&ev, "done");
    assert!(router_on(&ev));
    assert!(!ev.lock().unwrap().iter().any(|e| matches!(e, Event::Console { kind: "error" | "alarm", .. })));

    // A file that goes on cutting right after the change, without saying where: back over the
    // spot, down to the height the file has there, and on from it.
    let text = "G21 G90\nM3 S18000\nG0 X0 Y0\nG0 Z4\nG1 X20 F1500\nT102 M6\nM3 S20000\nG1 X30 F20\nG0 Z20\nM5\nM30\n";
    api.call("load_job", &json!({ "name": "leans.nc", "text": text })).unwrap();
    ev.lock().unwrap().clear();
    api.call("job_start", &json!({ "from_line": 6 })).unwrap();
    job_state(&ev, "tool_change");
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Idle"));
    ev.lock().unwrap().clear();
    api.call("job_resume", &json!({})).unwrap();
    job_state(&ev, "done");
    let all = ev.lock().unwrap();
    let down: Vec<[f64; 3]> = all.iter().filter_map(|e| if let Event::Status { wpos, .. } = e { (wpos[2] < 4.01).then_some(*wpos) } else { None }).collect();
    assert!(!down.is_empty() && down.iter().all(|p| p[2] > 3.99 && p[0] > 19.9 && p[0] < 30.1 && p[1].abs() < 0.01), "{down:?}");
}

/// Every machine Z reported since the events were last cleared.
fn heights(ev: &Events) -> Vec<f64> {
    ev.lock().unwrap().iter().filter_map(|e| if let Event::Status { mpos, .. } = e { Some(mpos[2]) } else { None }).collect()
}

// ----- height map --------------------------------------------------------------------------

fn block(api: &Api, ev: &Events, lines: &[&str], label: &str) {
    ev.lock().unwrap().clear();
    api.call("send_lines", &json!({ "lines": lines, "label": label })).unwrap();
    wait(ev, |e| matches!(e, Event::Console { kind: "info", text } if text == &format!("{label} finished")));
    std::thread::sleep(Duration::from_millis(300));
}

fn level_wait(api: &Api, want: &[&str]) -> serde_json::Value {
    let t0 = Instant::now();
    loop {
        let s = api.call("level_status", &json!({})).unwrap();
        if want.contains(&s["state"].as_str().unwrap()) {
            return s;
        }
        assert!(t0.elapsed() < Duration::from_secs(40), "height map stuck: {s}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The simulator's probe surface is flat at machine Z -80. Put work Z zero 1 mm above it.
fn zero_above_surface(api: &Api, ev: &Events) {
    block(api, ev, &["G53 G0 Z-79", "G10 L20 P0 Z0", "G53 G0 Z-10"], "zero z");
}

#[test]
fn height_map_auto_probe_and_apply() {
    let dir = fresh_dir("level-auto");
    let (api, ev) = start(&dir, 60.0);
    zero_above_surface(&api, &ev);
    api.call("load_job", &json!({ "name": "sign.nc", "text": "G21 G90\nM3 S18000\nG0 Z5\nG0 X0 Y0\nG1 Z-0.5 F300\nG1 X80 F1000\nG1 Y40\nG0 Z5\n" })).unwrap();
    ev.lock().unwrap().clear();
    // Foil on the stock: RouterCraft probes each point itself. Area = the job's 80 x 40 mm.
    let s = api.call("level_start", &json!({ "mode": "auto", "spacing": 40, "retract": 10, "slow": 2 })).unwrap();
    assert_eq!(s["total"], 6);
    assert!(api.call("level_start", &json!({ "mode": "auto" })).is_err(), "second start refused while running");
    let s = level_wait(&api, &["done", "error"]);
    assert_eq!(s["state"], "done", "{s}");
    // Surface is 1 mm below Z zero, minus the 0.02 mm foil.
    for z in s["z"].as_array().unwrap() {
        assert!((z.as_f64().unwrap() + 1.02).abs() < 0.01, "{s}");
    }
    assert_eq!(s["points"][2], json!([80.0, 0.0]));
    assert_eq!(s["points"][3], json!([80.0, 40.0]), "zig-zag order");
    assert!((s["saved"]["at_zero"].as_f64().unwrap() + 1.02).abs() < 0.01);
    // The machine was left lifted clear, and nothing alarmed.
    assert!(api.machine().snapshot().mpos[2] > -4.0);
    assert!(!ev.lock().unwrap().iter().any(|e| matches!(e, Event::Console { kind: "error" | "alarm", .. })));

    // Bend the job: every cut ends up 1.02 mm lower.
    let r = api.call("level_apply", &json!({})).unwrap();
    assert_eq!(r["job"]["name"], "sign-leveled.nc");
    assert!((r["job"]["bounds"]["min"][2].as_f64().unwrap() + 1.52).abs() < 0.01, "{}", r["job"]["bounds"]);
    assert!(r["warnings"].as_array().unwrap().is_empty());
    // The result was compared with the flat job and passed.
    assert_eq!(r["check"]["ok"], true, "{}", r["check"]);
    assert!(r["message"].as_str().unwrap().contains("Checked against the flat job"), "{}", r["message"]);

    // Pressing the button again bends the same job once, not twice.
    let r = api.call("level_apply", &json!({})).unwrap();
    assert_eq!(r["job"]["name"], "sign-leveled.nc");
    assert!((r["job"]["bounds"]["min"][2].as_f64().unwrap() + 1.52).abs() < 0.01, "bent twice: {}", r["job"]["bounds"]);
    assert_eq!(r["check"]["ok"], true);

    // The loaded job's G-code can be read back and saved, exactly as it will be sent.
    let t = api.call("job_text", &json!({})).unwrap();
    assert_eq!(t["name"], "sign-leveled.nc");
    assert!(t["text"].as_str().unwrap().starts_with("(Gantry level map:"));
    let saved = api.call("job_export", &json!({ "folder": "RouterCraft check", "files": [{ "name": "..\\..\\evil/sign-leveled.nc", "text": t["text"] }] })).unwrap();
    let out = std::path::Path::new(saved["dir"].as_str().unwrap()).join("sign-leveled.nc");
    assert_eq!(std::fs::read_to_string(&out).unwrap(), t["text"].as_str().unwrap(), "{saved}");
    let _ = std::fs::remove_dir_all(saved["dir"].as_str().unwrap());
    // Two files with the same name (from two folders of a zip) are both kept.
    let saved = api.call("job_export", &json!({ "folder": "RouterCraft check", "files": [
        { "name": "front/job.nc", "text": "G0 X1\n" }, { "name": "back/job.nc", "text": "G0 X2\n" }, { "name": "JOB.NC", "text": "G0 X3\n" }
    ] })).unwrap();
    assert_eq!(saved["files"], json!(["job.nc", "job (2).nc", "JOB (3).NC"]), "{saved}");
    let dir = std::path::Path::new(saved["dir"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(dir.join("job.nc")).unwrap(), "G0 X1\n");
    assert_eq!(std::fs::read_to_string(dir.join("job (2).nc")).unwrap(), "G0 X2\n");
    assert_eq!(std::fs::read_to_string(dir.join("JOB (3).NC")).unwrap(), "G0 X3\n");
    let _ = std::fs::remove_dir_all(dir);
    // Names Windows keeps for itself, and none of it from a browser on another computer.
    let odd = json!({ "folder": "..", "files": [{ "name": "CON.nc", "text": "G0 X1\n" }, { "name": "a:b.nc", "text": "G0 X2\n" }] });
    let saved = api.call("job_export", &odd).unwrap();
    assert_eq!(saved["files"], json!(["_CON.nc", "a_b.nc"]), "{saved}");
    assert!(saved["dir"].as_str().unwrap().contains("RouterCraft job files"), "{saved}");
    let _ = std::fs::remove_dir_all(saved["dir"].as_str().unwrap());
    assert!(api.call_remote("job_export", &odd, true).is_err());

    // A file that works from another zero than the one the map is lined up with.
    let e = api.call("level_apply", &json!({ "files": [{ "name": "b.nc", "text": "G21 G90 G55\nG0 X0 Y0 Z5\nG1 Z-1 F300\n" }] })).unwrap_err();
    assert!(e.contains("G55 zero") && e.contains("on G54 now"), "{e}");

    // A whole list of files (a zip's jobs) is bent in one go and handed back, nothing is loaded.
    let flat = "G21 G90\nG0 Z5\nG0 X0 Y0\nG1 Z-0.5 F300\nG1 X80 F1000\nG0 Z5\n";
    let r = api.call("level_apply", &json!({ "files": [{ "name": "1-a.nc", "text": flat }, { "name": "2-b.nc", "text": t["text"] }] })).unwrap();
    let files = r["files"].as_array().unwrap();
    assert_eq!((files[0]["name"].as_str(), files[1]["name"].as_str()), (Some("1-a-leveled.nc"), Some("2-b-leveled.nc")));
    assert!(files.iter().all(|f| f["check"]["ok"] == true), "{r}");
    assert!(files[0]["text"].as_str().unwrap().contains("Z-1.52"), "{}", files[0]["text"]);
    // The already bent one comes back the same, not bent again.
    assert!(files[1]["text"].as_str().unwrap().contains("Z-1.52") && !files[1]["text"].as_str().unwrap().contains("Z-2.54"));
    assert_eq!(api.call("get_job", &json!({})).unwrap()["name"], "sign-leveled.nc", "the loaded job is left alone");
    // A file leveled somewhere else (no map inside) is refused, and then nothing is bent.
    let e = api.call("level_apply", &json!({ "files": [{ "name": "1-a.nc", "text": flat }, { "name": "3-numbers-leveled.nc", "text": flat }] })).unwrap_err();
    assert!(e.contains("3-numbers-leveled.nc") && e.contains("already leveled outside RouterCraft"), "{e}");

    // Z zero set again 0.5 mm lower: the map is in machine coordinates, so it follows.
    block(&api, &ev, &["G53 G0 Z-79.5", "G10 L20 P0 Z0", "G53 G0 Z-10"], "rezero");
    let s = api.call("level_status", &json!({})).unwrap();
    assert!((s["saved"]["at_zero"].as_f64().unwrap() + 0.52).abs() < 0.01, "{s}");

    // The bent job runs clean through the travel guard.
    ev.lock().unwrap().clear();
    api.call("job_start", &json!({})).unwrap();
    job_state(&ev, "done");
    assert!(!ev.lock().unwrap().iter().any(|e| matches!(e, Event::Console { kind: "error" | "alarm", .. })));
}

/// Without homing, machine positions start over with the controller, and a map made before that
/// says nothing about where the board is now.
#[test]
fn height_map_on_a_machine_that_cannot_home() {
    let dir = fresh_dir("level-nohome");
    let (api, ev) = open(&dir, gantry_sim::SimOptions { speed: 60.0, homing_enabled: false, ..Default::default() });
    api.call("connect", &json!({ "port": "SIMULATOR" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Safety { no_home: true, .. }));
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Idle"));
    // The surface is at machine Z-80. Zero 1 mm above it, away from where it was switched on.
    block(&api, &ev, &["G21 G91", "G0 X30 Y20 Z-79", "G90", "G10 L20 P1 X0 Y0 Z0", "G0 Z10"], "zero");
    let s = api.call("level_start", &json!({ "mode": "auto", "x0": 0, "y0": 0, "x1": 60, "y1": 30, "spacing": 30, "retract": 5 })).unwrap();
    assert_eq!(s["total"], 6);
    let s = level_wait(&api, &["done", "error"]);
    assert_eq!(s["state"], "done", "{s}");
    assert!((s["saved"]["at_zero"].as_f64().unwrap() + 1.02).abs() < 0.01, "{s}");
    let file = json!({ "files": [{ "name": "a.nc", "text": "G21 G90\nG0 X0 Y0 Z5\nG1 Z-1 F300\nG1 X50\nG0 Z5\n" }] });
    assert!(api.call("level_apply", &file).unwrap()["files"][0]["text"].as_str().unwrap().contains("Z-2.02"));
    // Calibration works here too: there is nothing to home, so it doesn't ask for it.
    let done = api.machine().snapshot().blocks_done;
    let r = api.call("calib_steps_run", &json!({ "axis": "X", "distance": 100, "go": true })).unwrap();
    assert_eq!(r["distance"], 100.0);
    let t0 = Instant::now();
    while api.machine().snapshot().blocks_done == done {
        assert!(t0.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(api.machine().snapshot().last_block_ok);

    // The controller is switched off and on.
    api.call("disconnect", &json!({})).unwrap();
    ev.lock().unwrap().clear();
    api.call("connect", &json!({ "port": "SIMULATOR" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Safety { no_home: true, .. }));
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Idle"));
    std::thread::sleep(Duration::from_millis(400));
    assert!(api.call("level_status", &json!({})).unwrap()["saved"].is_null());
    let e = api.call("level_apply", &file).unwrap_err();
    assert!(e.contains("can't home") && e.contains("Measure it again"), "{e}");
}

#[test]
fn height_map_plate_touch_cancel_and_no_contact() {
    let dir = fresh_dir("level-manual");
    let (api, ev) = start(&dir, 60.0);
    zero_above_surface(&api, &ev);
    let area = json!({ "x0": 0, "y0": 0, "x1": 30, "y1": 30, "spacing": 30 });
    let with = |extra: serde_json::Value| {
        let mut a = area.clone();
        a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        a
    };

    // Move-the-plate: RouterCraft waits at every point until Probe is pressed.
    api.call("level_start", &with(json!({ "mode": "plate", "thickness": 13.0 }))).unwrap();
    for n in 0..4 {
        let s = level_wait(&api, &["waiting", "error"]);
        assert_eq!(s["state"], "waiting", "{s}");
        assert_eq!(s["index"], n);
        // First point: it waits above where the plate should be, 13 mm plate + 5 mm retract
        // over Z zero. After that it knows the height: 5 mm above the last contact (-1 here,
        // the sim has no real plate) instead of going all the way back up.
        std::thread::sleep(Duration::from_millis(200));
        let snap = api.machine().snapshot();
        let want = if n == 0 { 18.0 } else { 4.0 };
        assert!((snap.mpos[2] - snap.wco[2] - want).abs() < 0.01, "waiting at work Z {}", snap.mpos[2] - snap.wco[2]);
        api.call("level_continue", &json!({})).unwrap();
        std::thread::sleep(Duration::from_millis(100));
    }
    let s = level_wait(&api, &["done", "error"]);
    assert_eq!(s["state"], "done", "{s}");
    // The sim has no real plate: the bit touched 1 mm below zero, and 13 mm came off that.
    assert!((s["z"][3].as_f64().unwrap() + 14.0).abs() < 0.01, "{s}");
    // 14 mm from Z zero can't be right: bending a job to it is refused...
    api.call("load_job", &json!({ "name": "a.nc", "text": "G21 G90\nG0 Z5\nG0 X0 Y0\nG1 Z-0.5 F300\nG1 X30\n" })).unwrap();
    let e = api.call("level_apply", &json!({})).unwrap_err();
    assert!(e.contains("away from Z zero"), "{e}");
    // ...unless only the shape is followed (flat here, so nothing moves).
    let r = api.call("level_apply", &json!({ "reference": "zero" })).unwrap();
    assert!((r["job"]["bounds"]["min"][2].as_f64().unwrap() + 0.5).abs() < 0.001);

    // Jog-to-touch: the user jogs down, Record takes the position minus the paper.
    api.call("level_start", &with(json!({ "mode": "touch", "thickness": 0.1 }))).unwrap();
    for _ in 0..4 {
        level_wait(&api, &["waiting"]);
        std::thread::sleep(Duration::from_millis(250));
        api.call("jog", &json!({ "z": -3.0, "feed": 1000 })).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        api.call("level_continue", &json!({})).unwrap();
        std::thread::sleep(Duration::from_millis(100));
    }
    let s = level_wait(&api, &["done", "error"]);
    assert_eq!(s["state"], "done", "{s}");
    // Waited at 5.1, jogged down 3, minus 0.1 paper.
    assert!((s["z"][0].as_f64().unwrap() - 2.0).abs() < 0.01, "{s}");

    // Stop while waiting: nothing more moves, the old map is kept.
    api.call("level_start", &with(json!({ "mode": "plate" }))).unwrap();
    level_wait(&api, &["waiting"]);
    api.call("level_cancel", &json!({})).unwrap();
    let s = level_wait(&api, &["cancelled"]);
    assert!(s["saved"]["map"]["z"][0].is_number());
    assert!(api.call("level_continue", &json!({})).is_err());

    // Fast tapping with a tight window: the plate isn't where it was expected at point 2
    // (the sim has no plate, so point 1 touches 14 mm low, and the window is measured from
    // there, so point 2 is found). A window too small for point 1's own search is not used
    // there: the first point always looks the full distance.
    std::thread::sleep(Duration::from_millis(300));
    api.call("level_start", &with(json!({ "mode": "plate", "thickness": 13.0, "fast_tap": true, "depth": 1.3, "retract": 3 }))).unwrap();
    for n in 0..4 {
        let s = level_wait(&api, &["waiting", "error"]);
        assert_eq!((s["state"].as_str().unwrap(), s["index"].as_u64().unwrap()), ("waiting", n), "{s}");
        std::thread::sleep(Duration::from_millis(150));
        api.call("level_continue", &json!({})).unwrap();
        std::thread::sleep(Duration::from_millis(100));
    }
    let s = level_wait(&api, &["done", "error"]);
    assert_eq!(s["state"], "done", "{s}");

    // A miss in plate mode is no alarm: the bit lifts, says so, and waits at the same point.
    // Here Z zero is moved up 5 mm after the first point... simpler: a retract so small the
    // approach is skipped and a window that ends above the surface can't happen on a flat
    // sim, so instead check the wording of an honest miss with the probe surface far away.
    block(&api, &ev, &["G53 G0 Z-40", "G10 L20 P0 Z0", "G53 G0 Z-10"], "zero high");
    api.call("level_start", &with(json!({ "mode": "plate", "thickness": 13.0, "depth": 2.0 }))).unwrap();
    level_wait(&api, &["waiting"]);
    std::thread::sleep(Duration::from_millis(150));
    api.call("level_continue", &json!({})).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let s = level_wait(&api, &["waiting", "error", "done"]);
    assert_eq!((s["state"].as_str().unwrap(), s["index"].as_u64().unwrap()), ("waiting", 0), "{s}");
    assert!(s["message"].as_str().unwrap().starts_with("Nothing touched within"), "{s}");
    assert_eq!(api.machine().snapshot().state, "Idle");
    api.call("level_cancel", &json!({})).unwrap();
    level_wait(&api, &["cancelled"]);
    zero_above_surface(&api, &ev);

    // A plate height typed in the wrong units is refused, not quietly capped.
    let e = api.call("level_start", &with(json!({ "mode": "plate", "thickness": 15.5 * 25.4 }))).unwrap_err();
    assert!(e.contains("Check the units"), "{e}");

    // Only under the cuts: an L-shaped job on a 3 x 3 grid needs 8 of the 9 points... the
    // cut runs along the bottom and up the left side, so the far corner cell is left out.
    api.call("load_job", &json!({ "name": "l.nc", "text": "G21 G90\nG0 Z5\nG0 X60 Y0\nG1 Z-0.5 F300\nG1 X0\nG1 Y60\nG0 Z5\n" })).unwrap();
    let all = api.call("level_preview", &json!({ "spacing": 30 })).unwrap();
    assert_eq!((all["nx"].as_u64(), all["ny"].as_u64(), all["total"].as_u64()), (Some(3), Some(3), Some(9)));
    let cuts = api.call("level_preview", &json!({ "spacing": 30, "cuts_only": true })).unwrap();
    assert_eq!(cuts["total"], 8, "{cuts}");
    let s = api.call("level_start", &json!({ "mode": "auto", "spacing": 30, "cuts_only": true })).unwrap();
    assert_eq!(s["total"], 8);
    let s = level_wait(&api, &["done", "error"]);
    assert_eq!(s["state"], "done", "{s}");
    // The point that was left out got its neighbour's height, so the saved map is whole.
    let z = s["saved"]["map"]["z"].as_array().unwrap();
    assert_eq!(z.len(), 9);
    assert!(z.iter().all(|v| (v.as_f64().unwrap() + 1.02).abs() < 0.01), "{s}");

    // Probe that never touches (clip fell off): stops with a plain reason.
    std::thread::sleep(Duration::from_millis(300));
    api.call("level_start", &with(json!({ "mode": "auto", "depth": 0.5 }))).unwrap();
    let s = level_wait(&api, &["error", "done"]);
    assert_eq!(s["state"], "error");
    assert!(s["message"].as_str().unwrap().contains("didn't make contact"), "{s}");
}

// ----- phone pendant -----------------------------------------------------------------------

fn http(port: u16, method: &str, path: &str, token: Option<&str>, body: Option<serde_json::Value>) -> Result<(u16, String), String> {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Type: application/json\r\n{auth}Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let code = out.split(' ').nth(1).and_then(|c| c.parse().ok()).ok_or("no status line")?;
    Ok((code, out.split("\r\n\r\n").nth(1).unwrap_or("").to_string()))
}

#[test]
fn pendant_pairing_and_limits() {
    let dir = fresh_dir("pendant");
    let (api, ev) = start(&dir, 20.0);
    let port = 20000 + (std::process::id() % 20000) as u16;
    // Off by default: nothing listens.
    assert_eq!(api.call("pendant_status", &json!({})).unwrap()["on"], false);
    assert!(http(port, "GET", "/", None, None).is_err());

    let st = api.call("pendant_enable", &json!({ "on": true, "port": port })).unwrap();
    let code = st["code"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 6);
    assert!(st["url"].as_str().unwrap().ends_with(&format!(":{port}")));
    let (c, page) = http(port, "GET", "/", None, None).unwrap();
    assert!(c == 200 && page.contains("RouterCraft pendant"));

    // Nothing works without pairing.
    assert_eq!(http(port, "GET", "/api/state", None, None).unwrap().0, 401);
    assert_eq!(http(port, "POST", "/api/cmd", Some("00000000000000000000000000000000"), Some(json!({ "cmd": "job_stop" }))).unwrap().0, 401);
    assert_eq!(http(port, "POST", "/api/pair", None, Some(json!({ "code": "x" }))).unwrap().0, 403);

    // Pair with the code; the code is then used up.
    let (c, body) = http(port, "POST", "/api/pair", None, Some(json!({ "code": code }))).unwrap();
    assert_eq!(c, 200, "{body}");
    let token = serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 32);
    assert_eq!(http(port, "POST", "/api/pair", None, Some(json!({ "code": code }))).unwrap().0, 403);
    let t = Some(token.as_str());

    let (c, body) = http(port, "GET", "/api/state", t, None).unwrap();
    let s: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(c == 200 && s["connected"] == true && s["status"]["state"] == "Idle", "{body}");

    // A step jog moves the machine; an absurd one is cut down to 51 mm.
    let x0 = api.machine().snapshot().mpos[0];
    assert_eq!(http(port, "POST", "/api/cmd", t, Some(json!({ "cmd": "jog", "args": { "x": 5.0, "feed": 3000 } }))).unwrap().0, 200);
    std::thread::sleep(Duration::from_millis(700));
    assert!((api.machine().snapshot().mpos[0] - x0 - 5.0).abs() < 0.01);
    http(port, "POST", "/api/cmd", t, Some(json!({ "cmd": "jog", "args": { "x": 9999.0, "feed": 99999, "continuous": true } }))).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert!((api.machine().snapshot().mpos[0] - x0 - 56.0).abs() < 0.01, "moved {}", api.machine().snapshot().mpos[0] - x0);

    // A press that comes in long after the phone last heard from RouterCraft (Wi-Fi had dropped).
    let now = s["now"].as_u64().unwrap();
    let late = json!({ "cmd": "jog", "args": { "x": -5.0 }, "now": now + 600_000 });
    let (c, body) = http(port, "POST", "/api/cmd", t, Some(late)).unwrap();
    assert!(c == 409 && body.contains("late"), "{c} {body}");
    assert_eq!(http(port, "POST", "/api/cmd", t, Some(json!({ "cmd": "jog_stop", "now": now + 600_000 }))).unwrap().0, 200);
    std::thread::sleep(Duration::from_millis(300));
    assert!((api.machine().snapshot().mpos[0] - x0 - 56.0).abs() < 0.01);

    // No G-code, no starting jobs, no settings from a phone.
    for cmd in ["send_line", "job_start", "set_setting", "set_zero", "pendant_enable", "connect"] {
        let (c, _) = http(port, "POST", "/api/cmd", t, Some(json!({ "cmd": cmd, "args": { "line": "G0 X0", "key": "$110", "value": "1" } }))).unwrap();
        assert_eq!(c, 403, "{cmd}");
    }
    // Oversized or broken bodies are refused.
    assert_eq!(http(port, "POST", "/api/cmd", t, Some(json!({ "cmd": "jog", "pad": "x".repeat(6000) }))).unwrap().0, 400);

    // Pause, resume and stop a running job from the phone; jogging is refused meanwhile.
    api.call("load_job", &json!({ "name": "pocket.nc", "text": zigzag().replace("T201 M6\n", "") })).unwrap();
    ev.lock().unwrap().clear();
    api.call("job_start", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Job(j) if j.state == "running" && j.src_line > 12));
    assert_eq!(http(port, "POST", "/api/cmd", t, Some(json!({ "cmd": "jog", "args": { "x": 1.0 } }))).unwrap().0, 409);
    assert_eq!(http(port, "POST", "/api/cmd", t, Some(json!({ "cmd": "job_pause" }))).unwrap().0, 200);
    job_state(&ev, "paused");
    ev.lock().unwrap().clear();
    assert_eq!(http(port, "POST", "/api/cmd", t, Some(json!({ "cmd": "job_resume" }))).unwrap().0, 200);
    job_state(&ev, "running");
    assert_eq!(http(port, "POST", "/api/cmd", t, Some(json!({ "cmd": "job_stop" }))).unwrap().0, 200);
    job_state(&ev, "stopped");

    // Five wrong codes lock pairing, even for the right code, and the code changes.
    let code2 = api.call("pendant_status", &json!({})).unwrap()["code"].as_str().unwrap().to_string();
    // (One wrong try was already made above with the used-up code.)
    for _ in 0..4 {
        assert_eq!(http(port, "POST", "/api/pair", None, Some(json!({ "code": "abc" }))).unwrap().0, 403);
    }
    assert_eq!(http(port, "POST", "/api/pair", None, Some(json!({ "code": code2 }))).unwrap().0, 429);
    assert_ne!(api.call("pendant_status", &json!({})).unwrap()["code"], code2);

    // Forget phones: the token stops working. Switch off: the port closes.
    assert_eq!(api.call("pendant_forget", &json!({})).unwrap()["paired"], 0);
    assert_eq!(http(port, "GET", "/api/state", t, None).unwrap().0, 401);
    api.call("pendant_enable", &json!({ "on": false })).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(http(port, "GET", "/", None, None).is_err());

    use std::net::IpAddr;
    for (ip, ok) in [("192.168.1.20", true), ("10.0.0.5", true), ("172.20.1.1", true), ("127.0.0.1", true), ("8.8.8.8", false), ("172.32.0.1", false), ("fe80::1", true), ("2001:4860::1", false), ("::ffff:8.8.8.8", false)] {
        assert_eq!(gantry_core::pendant::is_local(ip.parse::<IpAddr>().unwrap()), ok, "{ip}");
    }
}

/// The phone's page puts its command in a header. Devices that open a request and never finish
/// it (a dropped Wi-Fi link, or someone on the network being a nuisance) must not hold STOP up.
#[test]
fn pendant_stop_gets_through_half_open_requests() {
    use std::io::{Read, Write};
    let dir = fresh_dir("pendant-half");
    let (api, ev) = start(&dir, 20.0);
    let port = 20000 + ((std::process::id() + 7000) % 20000) as u16;
    let st = api.call("pendant_enable", &json!({ "on": true, "port": port })).unwrap();
    let ask = |path: &str, token: Option<&str>, ask: &serde_json::Value| -> (u16, String) {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        // encodeURIComponent, only harder: every byte.
        let h: String = ask.to_string().bytes().map(|b| format!("%{b:02X}")).collect();
        let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
        write!(s, "POST {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nX-RouterCraft: {h}\r\n{auth}Content-Length: 0\r\n\r\n").unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        (out.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0), out.split("\r\n\r\n").nth(1).unwrap_or("").to_string())
    };
    let (c, body) = ask("/api/pair", None, &json!({ "code": st["code"] }));
    assert_eq!(c, 200, "{body}");
    let token = serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"].as_str().unwrap().to_string();
    // Names with accents and quotes survive the header.
    api.call("macros_save", &json!({ "macros": [{ "name": "Säge \"1\"", "gcode": "M5" }] })).unwrap();
    let (c, body) = ask("/api/cmd", Some(&token), &json!({ "cmd": "macro", "args": { "name": "Säge \"1\"" } }));
    assert_eq!(c, 200, "{body}");
    std::thread::sleep(Duration::from_millis(500));

    let mut stuck = vec![];
    for i in 0..30 {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let auth = if i % 2 == 0 { format!("Authorization: Bearer {token}\r\n") } else { String::new() };
        let path = if i % 2 == 0 { "/api/cmd" } else { "/api/pair" };
        write!(s, "POST {path} HTTP/1.1\r\nHost: x\r\n{auth}Content-Length: 50\r\n\r\n{{").unwrap();
        stuck.push(s);
    }
    std::thread::sleep(Duration::from_millis(200));
    api.call("load_job", &json!({ "name": "pocket.nc", "text": zigzag().replace("T201 M6\n", "") })).unwrap();
    ev.lock().unwrap().clear();
    api.call("job_start", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Job(j) if j.state == "running" && j.src_line > 5));
    let t = std::time::Instant::now();
    assert_eq!(ask("/api/cmd", Some(&token), &json!({ "cmd": "job_stop" })).0, 200);
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    job_state(&ev, "stopped");
    api.call("pendant_enable", &json!({ "on": false })).unwrap();
}

/// The pendant comes back on when RouterCraft starts if it was on when it closed, on the same port,
/// with the same phone still paired. Switched off, it stays off.
#[test]
fn pendant_comes_back_on_after_a_restart() {
    let dir = fresh_dir("pendant3");
    let port = 20000 + ((std::process::id() + 7919) % 20000) as u16;
    let token;
    {
        let (api, _ev) = start(&dir, 20.0);
        assert_eq!(api.call("pendant_status", &json!({})).unwrap()["on"], false);
        let code = api.call("pendant_enable", &json!({ "on": true, "port": port })).unwrap()["code"].as_str().unwrap().to_string();
        let (c, body) = http(port, "POST", "/api/pair", None, Some(json!({ "code": code }))).unwrap();
        assert_eq!(c, 200);
        token = serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"].as_str().unwrap().to_string();
        // RouterCraft "closes" here (the Api is dropped) without the user's switch being touched.
    }
    std::thread::sleep(Duration::from_millis(600));
    assert!(http(port, "GET", "/", None, None).is_err(), "the old server is gone");

    // Started again: on by itself, same port, the phone still paired.
    let (api, _ev) = start(&dir, 20.0);
    let st = api.call("pendant_status", &json!({})).unwrap();
    assert_eq!(st["on"], true);
    assert_eq!(st["port"], port);
    assert_eq!(st["paired"], 1);
    assert_eq!(http(port, "GET", "/api/state", Some(&token), None).unwrap().0, 200);

    // Asked to be on again while it is on (the headless --pendant flag, a second click):
    // it stays on, same pairing code, the phone still served.
    let code = st["code"].clone();
    let again = api.call("pendant_enable", &json!({ "on": true })).unwrap();
    assert_eq!(again["on"], true);
    assert_eq!(again["code"], code);
    assert_eq!(api.call("pendant_enable", &json!({ "on": true, "port": port })).unwrap()["on"], true);
    assert_eq!(http(port, "GET", "/api/state", Some(&token), None).unwrap().0, 200);

    // Switched off by the user: off now, and still off after the next start, phone still paired.
    api.call("pendant_enable", &json!({ "on": false })).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    assert!(http(port, "GET", "/", None, None).is_err());
    drop(api);
    let (api, _ev) = start(&dir, 20.0);
    assert_eq!(api.call("pendant_status", &json!({})).unwrap()["on"], false);
    assert!(http(port, "GET", "/", None, None).is_err());
    assert_eq!(api.call("pendant_enable", &json!({ "on": true, "port": port })).unwrap()["paired"], 1);
    assert_eq!(http(port, "GET", "/api/state", Some(&token), None).unwrap().0, 200);
    api.call("pendant_enable", &json!({ "on": false })).unwrap();
}

/// The phone shows the buttons that fit the machine, and starts a probe only after someone has
/// held the plate to the bit and the controller has seen it.
#[test]
fn the_phone_follows_machine_setup_and_checks_the_plate() {
    struct Bench(gantry_sim::SimOptions, Mutex<Option<gantry_sim::SimStatsHandle>>);
    impl Host for Bench {
        fn simulator(&self) -> Box<dyn Transport> {
            let sim = gantry_sim::SimTransport::new(self.0.clone());
            *self.1.lock().unwrap() = Some(sim.stats_handle());
            Box::new(sim)
        }
    }
    let ev: Events = Default::default();
    let ev2 = ev.clone();
    let bench = Arc::new(Bench(gantry_sim::SimOptions { speed: 20.0, homing_secs: 0.2, ..Default::default() }, Mutex::new(None)));
    let api = Api::new(fresh_dir("pendant4"), Arc::new(move |e| ev2.lock().unwrap().push(e)), bench.clone());
    api.call("connect", &json!({ "port": "SIMULATOR" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Alarm"));
    std::thread::sleep(Duration::from_millis(300));
    api.call("home", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Status { state, .. } if state == "Idle"));
    let port = 20000 + ((std::process::id() + 13007) % 20000) as u16;
    let code = api.call("pendant_enable", &json!({ "on": true, "port": port })).unwrap()["code"].as_str().unwrap().to_string();
    let (_, body) = http(port, "POST", "/api/pair", None, Some(json!({ "code": code }))).unwrap();
    let token = serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"].as_str().unwrap().to_string();
    let t = Some(token.as_str());
    let post = |cmd: &str, args: serde_json::Value| http(port, "POST", "/api/cmd", t, Some(json!({ "cmd": cmd, "args": args }))).unwrap();
    let state = || serde_json::from_str::<serde_json::Value>(&http(port, "GET", "/api/state", t, None).unwrap().1).unwrap();
    let until = |what: &str, ok: &dyn Fn(&serde_json::Value) -> bool| {
        let t0 = Instant::now();
        while !ok(&state()) {
            assert!(t0.elapsed() < Duration::from_secs(10), "{what}: {}", state());
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    let press = |on: bool| bench.1.lock().unwrap().as_ref().unwrap().press_probe(on);

    // Nobody has said what the machine has: no plate, no BitSetter, and a probe is refused.
    let s = state();
    assert_eq!((&s["plate"], &s["bitsetter"], &s["canHome"]), (&json!("none"), &json!(false), &json!(true)));
    press(true);
    until("the plate", &|s| s["check"] == json!({ "closed": true, "seen": true }));
    press(false);
    until("the plate is off", &|s| s["check"] == json!({ "closed": false, "seen": true }));
    let (c, b) = post("probe_z", json!({ "sits": "flat" }));
    assert!(c == 409 && b.contains("without a touch plate"), "{b}");

    // With a plate: only once it has been seen to touch the bit. A job in between counts as a
    // new bit.
    api.call("prefs_patch", &json!({ "patch": { "touchPlate": "flat", "plateFlatMm": 10.0, "bitSetter": true } })).unwrap();
    api.call("load_job", &json!({ "name": "short.nc", "text": "G21 G90\nG0 X-20 Y-20 Z-20\nG0 X-30\nM2\n" })).unwrap();
    ev.lock().unwrap().clear();
    api.call("job_start", &json!({})).unwrap();
    job_state(&ev, "done");
    until("idle", &|s| s["status"]["state"] == "Idle");
    let s = state();
    assert_eq!((&s["plate"], &s["bitsetter"], &s["check"]["seen"]), (&json!("flat"), &json!(true), &json!(false)));
    let (c, b) = post("probe_z", json!({ "sits": "flat" }));
    assert!(c == 409 && b.contains("hold the plate to the bit"), "{b}");
    press(true);
    until("the plate", &|s| s["check"]["closed"] == true);
    let (c, b) = post("probe_z", json!({ "sits": "flat" }));
    assert!(c == 409 && b.contains("touching already"), "{b}");
    press(false);
    until("the plate is off", &|s| s["check"] == json!({ "closed": false, "seen": true }));
    ev.lock().unwrap().clear();
    let (c, b) = post("probe_z", json!({ "sits": "flat" }));
    assert_eq!(c, 200, "{b}");
    wait(&ev, |e| matches!(e, Event::Console { kind: "sent", text } if text.starts_with("G38.2Z")));
    // What the probe itself touches is not a check by hand.
    let (c, b) = post("job_stop", json!({}));
    assert_eq!(c, 200, "{b}");

    // Turned off in Settings.
    api.call("prefs_patch", &json!({ "patch": { "probeCheck": false } })).unwrap();
    assert_eq!(state()["check"], json!(null));
    api.call("pendant_enable", &json!({ "on": false })).unwrap();
}

/// Shared jog step and speed, go to, zero, probe, macros; all refused mid-job.
#[test]
fn pendant_positioning() {
    let dir = fresh_dir("pendant2");
    let (api, ev) = start(&dir, 20.0);
    let (api, ev) = (&api, &ev);
    let port = 20000 + ((std::process::id() + 7) % 20000) as u16;
    let code = api.call("pendant_enable", &json!({ "on": true, "port": port })).unwrap()["code"].as_str().unwrap().to_string();
    let (_, body) = http(port, "POST", "/api/pair", None, Some(json!({ "code": code }))).unwrap();
    let token = serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"].as_str().unwrap().to_string();
    let t = Some(token.as_str());
    let post = |cmd: &str, args: serde_json::Value| http(port, "POST", "/api/cmd", t, Some(json!({ "cmd": cmd, "args": args }))).unwrap();
    let state = || serde_json::from_str::<serde_json::Value>(&http(port, "GET", "/api/state", t, None).unwrap().1).unwrap();
    let idle = |l: u32| {
        let t0 = Instant::now();
        let mut n = 0;
        std::thread::sleep(Duration::from_millis(300));
        while n < 4 {
            assert!(t0.elapsed() < Duration::from_secs(20), "never settled at line {l}: {}", api.machine().snapshot().state);
            n = if api.machine().snapshot().state == "Idle" { n + 1 } else { 0 };
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let wpos = || {
        let s = api.machine().snapshot();
        [s.mpos[0] - s.wco[0], s.mpos[1] - s.wco[1], s.mpos[2] - s.wco[2]]
    };
    api.call("prefs_patch", &json!({ "patch": { "touchPlate": "bitzero", "probeCheck": false } })).unwrap();
    idle(line!());

    // The PC's jog steps and speed show on the phone, and a change from the phone is saved and
    // pushed to the PC. Only the PC's own step sizes are accepted.
    let s = state();
    assert_eq!(s["ui"]["units"], "mm");
    assert_eq!(s["ui"]["sel"]["xy"], 10.0);
    assert!(!s["macros"].as_array().unwrap().is_empty(), "{s}");
    ev.lock().unwrap().clear();
    assert_eq!(post("jog_sel", json!({ "xy": 1.0, "feed": 1000.0 })).0, 200);
    assert_eq!(post("jog_sel", json!({ "z": 25.0 })).0, 400);
    assert_eq!(api.prefs()["jogSel"]["mm"]["xy"], 1.0);
    assert_eq!(api.prefs()["jogSel"]["mm"]["feed"], 1000.0);
    assert!(ev.lock().unwrap().iter().any(|e| matches!(e, Event::Prefs { patch, .. } if patch["jogSel"]["mm"]["xy"] == 1.0)));
    assert_eq!(state()["ui"]["sel"]["xy"], 1.0);

    // Zero X and Y here, move off, go back to X0 Y0.
    assert_eq!(post("zero", json!({ "axes": "XY" })).0, 200);
    idle(line!());
    let w = wpos();
    assert!(w[0].abs() < 0.01 && w[1].abs() < 0.01, "{w:?}");
    assert_eq!(post("goto_xy", json!({ "x": 30.0, "y": 20.0 })).0, 200);
    idle(line!());
    let w = wpos();
    assert!((w[0] - 30.0).abs() < 0.01 && (w[1] - 20.0).abs() < 0.01, "{w:?}");
    assert_eq!(post("goto_zero", json!({})).0, 200);
    idle(line!());
    let w = wpos();
    assert!(w[0].abs() < 0.01 && w[1].abs() < 0.01, "{w:?}");

    // Probe Z from the phone says where the plate sits. "Flat" right by X0 Y0, where it may still
    // be hooked on the corner: the phone is asked once more, and "on a corner" there goes
    // straight through.
    let (c, b) = post("probe_z", json!({ "sits": "flat" }));
    assert_eq!(c, 409, "{b}");
    assert!(b.contains("Near X0 Y0"), "{b}");
    ev.lock().unwrap().clear();
    let (c, b) = post("probe_z", json!({ "sits": "corner" }));
    assert_eq!(c, 200, "{b}");
    wait(ev, |e| matches!(e, Event::Alarm { code: 5, .. }));
    std::thread::sleep(Duration::from_millis(300));
    api.call("unlock", &json!({})).unwrap();
    idle(line!());
    // Back up to where the probe started (it stopped at the bottom of its search).
    assert_eq!(post("goto_zero", json!({})).0, 200);
    idle(line!());
    ev.lock().unwrap().clear();
    let (c, b) = post("probe_z", json!({ "sits": "flat", "sure": true }));
    assert_eq!(c, 200, "{b}");
    wait(ev, |e| matches!(e, Event::Alarm { code: 5, .. }));
    std::thread::sleep(Duration::from_millis(300));
    api.call("unlock", &json!({})).unwrap();
    idle(line!());

    // Stock corners come from the PC; without them the phone gets a plain reason.
    assert_eq!(post("goto_point", json!({ "id": "back-right" })).0, 409);
    api.call("pendant_context", &json!({ "points": [{ "id": "back-right", "label": "Back-right corner", "x": 40.0, "y": 25.0 }] })).unwrap();
    assert_eq!(post("goto_point", json!({ "id": "back-right" })).0, 200);
    idle(line!());
    let w = wpos();
    assert!((w[0] - 40.0).abs() < 0.01 && (w[1] - 25.0).abs() < 0.01, "{w:?}");
    // The PC says zeroing X/Y isn't allowed yet: the phone can't either (Z still can).
    api.call("pendant_context", &json!({ "blocked": "open the job first" })).unwrap();
    assert_eq!(post("zero", json!({ "axes": "X" })).0, 409);
    assert_eq!(post("probe_xyz", json!({})).0, 409);
    assert_eq!(post("zero", json!({ "axes": "Z" })).0, 200);
    idle(line!());
    api.call("pendant_context", &json!({})).unwrap();
    assert_eq!(post("zero", json!({ "axes": "Q" })).0, 409);

    // Probe Z runs the PC's Z probe with the plate height from Settings (this simulator has no
    // plate, so the probe misses and alarms, like a real miss; unlock after).
    ev.lock().unwrap().clear();
    let (c, b) = post("probe_z", json!({}));
    assert_eq!(c, 200, "{b}");
    wait(ev, |e| matches!(e, Event::Console { kind: "sent", text } if text.starts_with("G38.2Z")));
    wait(ev, |e| matches!(e, Event::Alarm { code: 5, .. }));
    assert!(ev.lock().unwrap().iter().any(|e| matches!(e, Event::Toast { text, .. } if text.contains("Phone pendant: Probe Z"))));
    std::thread::sleep(Duration::from_millis(300));
    api.call("unlock", &json!({})).unwrap();
    idle(line!());

    // A macro by name; an unknown one is refused.
    let name = state()["macros"][0].as_str().unwrap().to_string();
    assert_eq!(post("macro", json!({ "name": name })).0, 200);
    idle(line!());
    assert_eq!(post("macro", json!({ "name": "rm -rf" })).0, 409);

    // Nothing that moves or zeroes while a job runs.
    api.call("load_job", &json!({ "name": "pocket.nc", "text": zigzag().replace("T201 M6\n", "") })).unwrap();
    api.call("job_start", &json!({})).unwrap();
    wait(ev, |e| matches!(e, Event::Job(j) if j.state == "running"));
    for (cmd, args) in [("zero", json!({ "axes": "Z" })), ("goto_zero", json!({})), ("goto_xy", json!({ "x": 1.0, "y": 1.0 })), ("probe_z", json!({})), ("probe_xyz", json!({})), ("measure_bit", json!({})), ("macro", json!({ "name": name }))] {
        let (c, b) = post(cmd, args);
        assert_eq!(c, 409, "{cmd}: {b}");
    }
    api.call("job_stop", &json!({})).unwrap();
    api.call("pendant_enable", &json!({ "on": false })).unwrap();
}
