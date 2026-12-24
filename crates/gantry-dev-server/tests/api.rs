//! API-level tests against the simulator: probing, BitSetter, tools, macros.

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
    let dir = std::env::temp_dir().join(format!("gantry-api-test-{tag}-{}", std::process::id()));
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

/// Say which touch plate the machine has, as Machine setup does. Nothing is assumed about it.
fn has_plate(api: &Api, kind: &str) {
    for id in ["probe_z", "probe_xyz"] {
        let e = api.call("tool_run", &json!({ "id": id, "inputs": {} })).unwrap_err();
        assert!(e.contains("is set up without a"), "{id}: {e}");
    }
    api.call("prefs_set", &json!({ "prefs": { "touchPlate": kind } })).unwrap();
}

/// Say where the BitSetter is, as Settings does. Nothing is assumed about its spot.
fn has_bitsetter(api: &Api) {
    let e = api.call("tool_run", &json!({ "id": "bitsetter_measure", "inputs": {} })).unwrap_err();
    assert!(e.contains("without a BitSetter"), "{e}");
    api.call("prefs_set", &json!({ "prefs": { "bitSetter": true } })).unwrap();
    let e = api.call("tool_run", &json!({ "id": "bitsetter_measure", "inputs": {} })).unwrap_err();
    assert!(e.contains("doesn't know where the BitSetter is"), "{e}");
    api.call("prefs_set", &json!({ "prefs": { "bitSetter": true, "bitsetterX": -20.0, "bitsetterY": -1200.0 } })).unwrap();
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

#[test]
fn z_probe_sets_zero_on_plate() {
    let (api, ev, _) = setup("zprobe");
    has_plate(&api, "bitzero");
    run_block(&api, &ev, "G53 G0 Z-70", "lower");
    let r = api.call("tool_run", &json!({ "id": "probe_z", "inputs": { "plate_mm": 15.5 } })).unwrap();
    let g = r["gcode"].as_str().unwrap().to_string();
    assert!(g.contains("G38.2"));
    run_block(&api, &ev, &g, "Probe Z");
    // Plate top is the sim surface at machine Z -80; Z zero = 15.5 below it.
    let s = api.machine().snapshot();
    let work_z = s.mpos[2] - s.wco[2];
    let surface_work = -80.0 - s.wco[2];
    assert!((surface_work - 15.5).abs() < 0.01, "plate top should read 15.5, reads {surface_work} (work z now {work_z})");
}

/// The BitZero sits 2.5 mm lower hooked on a corner than lying flat. Probe Z must use the
/// height for the way the user says it sits, and say which in its confirm text.
#[test]
fn z_probe_height_follows_how_the_bitzero_sits() {
    let (api, _ev, _) = setup("zprobe-sits");
    has_plate(&api, "bitzero");
    let flat = api.call("tool_run", &json!({ "id": "probe_z", "inputs": {} })).unwrap();
    assert!(flat["gcode"].as_str().unwrap().contains("G10 L20 P0 Z15.5"));
    assert!(flat["message"].as_str().unwrap().contains("flat on top"));
    let hooked = api.call("tool_run", &json!({ "id": "probe_z", "inputs": { "sits": "hooked on a corner" } })).unwrap();
    let g = hooked["gcode"].as_str().unwrap();
    assert!(g.contains("G10 L20 P0 Z13") && !g.contains("Z15.5"), "{g}");
    assert!(hooked["message"].as_str().unwrap().contains("hooked on a corner"));
}

/// A plain touch plate has one height, the user's own, and no bore to find a corner with. How a
/// BitZero sat last time doesn't count for it.
#[test]
fn a_plain_touch_plate_is_probed_at_its_own_height() {
    let (api, _ev, _) = setup("zprobe-flat");
    has_plate(&api, "flat");
    api.call("prefs_patch", &json!({ "patch": { "plateFlatMm": 19.05 } })).unwrap();
    let r = api.call("tool_run", &json!({ "id": "probe_z", "inputs": { "sits": "hooked on a corner", "corner_mm": 13.0 } })).unwrap();
    assert!(r["gcode"].as_str().unwrap().contains("G10 L20 P0 Z19.05"), "{r}");
    let m = r["message"].as_str().unwrap();
    assert!(m.contains("touch plate lying flat on the stock (19.05 mm)") && !m.contains("BitZero"), "{m}");
    assert!(r["warnings"].as_array().is_none_or(|w| w.is_empty()), "{r}");
    let e = api.call("tool_run", &json!({ "id": "probe_xyz", "inputs": { "go": true } })).unwrap_err();
    assert!(e.contains("without a BitZero"), "{e}");
}

#[test]
fn bitsetter_first_then_new() {
    let (api, ev, dir) = setup("bitsetter");
    has_bitsetter(&api);
    // Zero somewhere, then measure the reference bit.
    run_block(&api, &ev, "G53 G0 X-600 Y-600 Z-30\nG10 L20 P0 X0 Y0 Z0", "zero");
    let wco_before = api.machine().snapshot().wco[2];
    let r = api.call("tool_run", &json!({ "id": "bitsetter_first", "inputs": {} })).unwrap();
    run_block(&api, &ev, r["gcode"].as_str().unwrap(), "BitSetter first");
    wait(&ev, |e| matches!(e, Event::Toast { text, .. } if text.contains("Bit measured")));
    let st: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("bitsetter.json")).unwrap()).unwrap();
    assert!((st["reference_mz"].as_f64().unwrap() + 80.0).abs() < 0.01);
    // Same bit again: zero must not move.
    let r = api.call("tool_run", &json!({ "id": "bitsetter_new", "inputs": {} })).unwrap();
    // Down to 25.4 mm above the last touch in one go, but as a probe move that stops on contact.
    assert!(r["gcode"].as_str().unwrap().contains("G38.3 Z-51.6 F"), "{r}");
    run_block(&api, &ev, r["gcode"].as_str().unwrap(), "BitSetter new");
    std::thread::sleep(Duration::from_millis(300));
    let wco_after = api.machine().snapshot().wco[2];
    assert!((wco_after - wco_before).abs() < 0.01, "Z zero moved from {wco_before} to {wco_after}");
}

/// The one-button measure: first time it only remembers the bit, after that Z zero follows the
/// bit, and if Z zero was set again in between it asks instead of guessing.
#[test]
fn measure_bit_picks_reference_shift_or_ask() {
    let (api, ev, _dir) = setup("measure");
    has_bitsetter(&api);
    let plan = |api: &Api| api.call("bitsetter_state", &json!({})).unwrap()["plan"].as_str().unwrap().to_string();
    let measure = |mode: &str| {
        ev.lock().unwrap().clear();
        let r = api.call("tool_run", &json!({ "id": "bitsetter_measure", "inputs": { "mode": mode } })).unwrap();
        let Some(g) = r["gcode"].as_str() else { return r };
        run_block(&api, &ev, g, "Measure bit");
        wait(&ev, |e| matches!(e, Event::Toast { text, .. } if text.contains("Bit measured")));
        r
    };
    run_block(&api, &ev, "G53 G0 X-600 Y-600 Z-30\nG10 L20 P0 X0 Y0 Z0", "zero");
    std::thread::sleep(Duration::from_millis(300));
    let z0 = api.machine().snapshot().wco[2];
    assert_eq!(plan(&api), "reference");
    assert_eq!(measure("auto")["data"]["plan"], "reference");
    assert!((api.machine().snapshot().wco[2] - z0).abs() < 0.01);
    // Same bit measured again: Z zero follows the bit, which is no change at all.
    assert_eq!(plan(&api), "shift");
    assert_eq!(measure("auto")["data"]["plan"], "shift");
    std::thread::sleep(Duration::from_millis(300));
    assert!((api.machine().snapshot().wco[2] - z0).abs() < 0.01);
    // Z zero set again since the measurement: RouterCraft can't know which bit that was done with.
    run_block(&api, &ev, "G53 G0 Z-40\nG10 L20 P0 Z0", "rezero");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(plan(&api), "ask");
    let r = measure("auto");
    assert_eq!(r["data"]["plan"], "ask");
    assert!(r["gcode"].is_null());
    // "Zeroed with this bit": reference only, Z zero stays.
    let z1 = api.machine().snapshot().wco[2];
    assert_eq!(measure("reference")["data"]["plan"], "reference");
    assert!((api.machine().snapshot().wco[2] - z1).abs() < 0.01);
    assert_eq!(plan(&api), "shift");
}

#[test]
fn trace_tool_loads_new_job_and_screw_check() {
    let (api, _ev, _) = setup("trace");
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../gantry-tools/tests/fixtures/sign.nc")).unwrap();
    let orig = api.call("load_job", &json!({ "name": "sign.nc", "text": text })).unwrap();
    let r = api.call("tool_run", &json!({ "id": "trace", "inputs": {} })).unwrap();
    assert!(r["job"]["name"].as_str().unwrap().contains("trace"), "{r}");
    let j = api.call("get_job", &json!({})).unwrap();
    assert!(j["name"].as_str().unwrap().contains("trace"));
    let list = api.call("tools_list", &json!({})).unwrap();
    let ids: Vec<&str> = list.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    for want in ["probe_z", "probe_xyz", "bitsetter_first", "trace", "retract", "rotate"] {
        assert!(ids.contains(&want), "{want} missing from {ids:?}");
    }
    // A screw right on the path is reported, and Start refuses without confirmation.
    let s = api.machine().snapshot();
    // The trace is a stand-in: the real job is kept and comes back with one call.
    assert_eq!(api.call("job_origin", &json!({})).unwrap(), json!("sign.nc"));
    let back = api.call("job_restore", &json!({})).unwrap();
    assert_eq!(back["name"], "sign.nc");
    assert_eq!(api.call("job_origin", &json!({})).unwrap(), Value::Null);
    let a: gantry_tools::gcode::Analysis = serde_json::from_value(orig).unwrap();
    let (p, _) = a.seg(a.seg_count() / 2);
    let screw = json!([{ "id": "s1", "label": "Screw 1", "mx": p[0] + s.wco[0], "my": p[1] + s.wco[1], "mz": s.wco[2] + 1.0 }]);
    api.call("screws_set", &json!({ "screws": screw })).unwrap();
    let r = api.call("tool_run", &json!({ "id": "screw_check", "inputs": {} })).unwrap();
    assert!(!r["warnings"].as_array().unwrap().is_empty(), "{r}");
    let e = api.call("job_start", &json!({})).unwrap_err();
    assert!(e.contains("screw"), "{e}");
}

/// `$32=1` turns the spindle off for every rapid. Fine for a laser; a router would stop and
/// start again all through the job.
#[test]
fn a_router_job_asks_first_when_the_controller_is_in_laser_mode() {
    let (api, ev, _) = setup("laser");
    let router = "G21 G90\nM3 S18000\nG0 X-100 Y-100\nG0 Z-5\nG1 Z-6 F600\nG1 X-90 F2000\nG0 Z-5\nM5\n";
    let laser = "G21 G90\nM4 S1000\nG0 X-100 Y-100\nG1 X-90 F2000\nM5\n";
    run_block(&api, &ev, "G53 G0 Z-5", "lower");
    api.call("set_setting", &json!({ "key": "$32", "value": "1" })).unwrap();
    api.call("send_line", &json!({ "line": "$$" })).unwrap();
    let t0 = Instant::now();
    while api.machine().snapshot().settings.get("$32").map(String::as_str) != Some("1") {
        assert!(t0.elapsed() < Duration::from_secs(5), "$32 never came back");
        std::thread::sleep(Duration::from_millis(20));
    }
    api.call("load_job", &json!({ "name": "router.nc", "text": router })).unwrap();
    let e = api.call("job_start", &json!({})).unwrap_err();
    assert!(e.contains("laser mode") && e.contains("$32"), "{e}");
    assert_eq!(api.machine().snapshot().state, "Idle");
    // A laser's own job starts without a question, and so does a router's once confirmed.
    for (name, text, args) in [("laser.nc", laser, json!({})), ("router.nc", router, json!({ "confirm_laser": true }))] {
        api.call("load_job", &json!({ "name": name, "text": text })).unwrap();
        ev.lock().unwrap().clear();
        api.call("job_start", &args).unwrap_or_else(|e| panic!("{name}: {e}"));
        wait(&ev, |e| matches!(e, Event::Job(j) if j.state == "done"));
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn macros_default_and_refuse_gsender_language() {
    let (api, _ev, _) = setup("macros");
    let m = api.call("macros_list", &json!({})).unwrap();
    assert!(m.as_array().unwrap().iter().any(|x| x["name"] == "Park back"));
    api.call("macros_save", &json!({ "macros": [{ "name": "Bad", "gcode": "%wait\nG0 X1" }] })).unwrap();
    assert!(api.call("macro_run", &json!({ "name": "Bad" })).is_err());
    let st = api.call("get_state", &json!({})).unwrap();
    assert_eq!(st["connection"]["state"], "connected");
}

#[test]
fn bitzero_bore_probe_on_back_right_corner() {
    let bz = gantry_sim::SimBitZero { center: [-500.0, -400.0], bore_r: 4.8, top_z: -60.0, inward: [-1.0, -1.0] };
    let (api, ev, _) = setup_with("bore", gantry_sim::SimOptions { probe_z_machine: None, bitzero: Some(bz), ..sim_opts() });
    has_plate(&api, "bitzero");
    // Bit lowered into the bore, a bit off centre, below the plate top.
    run_block(&api, &ev, "G53 G0 Z-50\nG53 G0 X-498.3 Y-401.2\nG53 G1 Z-62 F3000", "into bore");
    let preview = api.call("tool_run", &json!({ "id": "probe_xyz", "inputs": { "corner": "back-right" } })).unwrap();
    assert_eq!(preview["data"]["routine"], "bore");
    assert!(preview["gcode"].as_str().unwrap().contains("G0 X-15 Y-15"));
    ev.lock().unwrap().clear();
    api.call("tool_run", &json!({ "id": "probe_xyz", "inputs": { "corner": "back-right", "go": true } })).unwrap();
    let t = wait(&ev, |e| matches!(e, Event::Toast { text, .. } if text.starts_with("XYZ probe")));
    assert!(matches!(&t, Event::Toast { level: "info", .. }), "{t:?}");
    std::thread::sleep(Duration::from_millis(400));
    let w = api.machine().snapshot().wco;
    assert!((w[0] + 500.0).abs() < 0.01 && (w[1] + 400.0).abs() < 0.01, "X0 Y0 should be the bore centre, wco {w:?}");
    assert!((w[2] + 73.0).abs() < 0.01, "Z0 should be 13 mm under the plate top, wco {w:?}");
}

/// Square to stock: the XY-only bore probe reports the corner and changes no zero, and two
/// of them on a turned board give its angle and edge length.
#[test]
fn bitzero_xy_probe_reports_the_corner_without_zeroing() {
    // A 600 mm front edge turned 0.8 degrees counter-clockwise: front-left at (-900, -1000).
    let (a, l) = (0.8f64.to_radians(), 600.0);
    let fl = [-900.0, -1000.0];
    let fr = [fl[0] + l * a.cos(), fl[1] + l * a.sin()];
    let mut found = Vec::new();
    for (corner, c, inward) in [("front-left", fl, [1.0, 1.0]), ("front-right", fr, [-1.0, 1.0])] {
        let bz = gantry_sim::SimBitZero { center: c, bore_r: 4.8, top_z: -60.0, inward };
        let (api, ev, _) = setup_with(&format!("xy-{corner}"), gantry_sim::SimOptions { probe_z_machine: None, bitzero: Some(bz), ..sim_opts() });
        has_plate(&api, "bitzero");
        let wco0 = api.machine().snapshot().wco;
        run_block(&api, &ev, &format!("G53 G0 Z-50\nG53 G0 X{:.3} Y{:.3}\nG53 G1 Z-62 F3000", c[0] + 1.4, c[1] - 0.9), "into bore");
        let t0 = Instant::now();
        while api.machine().snapshot().state != "Idle" && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let preview = api.call("tool_run", &json!({ "id": "probe_xyz", "inputs": { "corner": corner, "xy_only": true } })).unwrap();
        let g = preview["gcode"].as_str().unwrap();
        assert!(!g.contains("G10") && !g.contains("Z-"), "XY only must not zero or touch Z: {g}");
        ev.lock().unwrap().clear();
        api.call("tool_run", &json!({ "id": "probe_xyz", "inputs": { "corner": corner, "xy_only": true, "go": true } })).unwrap();
        let b = wait(&ev, |e| matches!(e, Event::Bore { .. }));
        let Event::Bore { centre, .. } = b else { unreachable!() };
        assert!((centre[0] - c[0]).abs() < 0.01 && (centre[1] - c[1]).abs() < 0.01, "{corner}: {centre:?} vs {c:?}");
        std::thread::sleep(Duration::from_millis(300));
        let s = api.machine().snapshot();
        assert_eq!(s.wco, wco0, "no zero may change");
        assert!(s.mpos[2] > -60.0, "the bit must end above the plate, Z {}", s.mpos[2]);
        found.push(centre);
    }
    let (dx, dy) = (found[1][0] - found[0][0], found[1][1] - found[0][1]);
    assert!((dy.atan2(dx).to_degrees() - 0.8).abs() < 0.002);
    assert!((dx.hypot(dy) - l).abs() < 0.02);
}

/// The cut view: a fine grid over the part of the board the job reaches, then only the
/// changed tiles while the job advances.
#[test]
fn heightmap_covers_the_cut_area_and_sends_patches() {
    let (api, _, _) = setup("heightmap");
    let g = "G21 G90\nG0 X50 Y40 Z2\nG1 Z-2 F300\nG1 X90 Y40\nG1 X90 Y60\nG0 Z5\n";
    api.call("load_job", &json!({ "name": "h.nc", "text": g })).unwrap();
    let stock = json!({ "x0": 0, "y0": 0, "width": 600, "depth": 300, "top": 0, "bottom": -19 });
    let run = |extra: Value| {
        let mut inputs = json!({ "bit_dia": 6.0, "bit_type": "flat", "max_nodes": 100_000, "stock": stock });
        inputs.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        api.call("tool_run", &json!({ "id": "heightmap", "inputs": inputs })).unwrap()["data"].clone()
    };
    let unpack = |d: &Value, into: &mut Vec<f64>, tiles: &Value| gantry_core::cutsim::unpack_tiles(d, tiles, into).unwrap();
    // Up to line 4: the plunge only.
    let a = run(json!({ "upto_line": 4 }));
    let (nx, ny) = (a["nx"].as_u64().unwrap() as usize, a["ny"].as_u64().unwrap() as usize);
    let res = a["res"].as_f64().unwrap();
    // 40 x 20 mm of cutting plus the bit and a margin, not the 600 x 300 board.
    assert!((a["x0"].as_f64().unwrap() - 46.0).abs() < 1e-9 && (a["y0"].as_f64().unwrap() - 36.0).abs() < 1e-9);
    assert!(res < 0.2 && nx * ny <= 110_000, "{nx}x{ny} at {res}");
    assert_eq!(a["stock"]["width"], json!(600.0));
    assert_eq!(a["bits"][0]["describe"], "6.000 mm flat");
    let mut depth = vec![0.0; nx * ny];
    unpack(&a, &mut depth, &a);
    let at = |d: &[f64], x: f64, y: f64| -d[((y - 36.0) / res).round() as usize * nx + ((x - 46.0) / res).round() as usize];
    assert!((at(&depth, 50.0, 40.0) + 2.0).abs() < 1e-3);
    assert_eq!(at(&depth, 70.0, 40.0), 0.0);
    let sent = a["tiles"].as_array().unwrap().len() / 2;

    // The next line, telling the backend what we hold: only the tiles around the slot come back.
    let p = run(json!({ "upto_line": 5, "have_key": a["key"], "have_seg": a["seg"] }));
    assert!(p.get("depth_b64").is_none());
    let tiles = p["patch"]["tiles"].as_array().unwrap().len() / 2;
    let all = nx.div_ceil(64) * ny.div_ceil(64);
    assert!(tiles > 0 && tiles < all, "{tiles} of {all}");
    unpack(&p, &mut depth, &p["patch"]);
    assert!((at(&depth, 70.0, 40.0) + 2.0).abs() < 1e-3);
    // Nothing new: an empty patch.
    let same = run(json!({ "upto_line": 5, "have_key": p["key"], "have_seg": p["seg"] }));
    assert!(same["patch"].is_null() && same.get("depth_b64").is_none());
    // Going backwards (the scrubber) or holding something else gets a full grid again.
    let back = run(json!({ "upto_line": 4, "have_key": p["key"], "have_seg": p["seg"] }));
    assert_eq!(back["tiles"].as_array().unwrap().len() / 2, sent);
    assert_ne!(back["key"], p["key"]);
    // The whole job: both slots.
    let full = run(json!({}));
    let mut d2 = vec![0.0; nx * ny];
    unpack(&full, &mut d2, &full);
    assert!((at(&d2, 90.0, 55.0) + 2.0).abs() < 1e-3 && (at(&d2, 70.0, 40.0) + 2.0).abs() < 1e-3);
}

#[test]
fn connect_to_a_bad_port_returns_at_once_and_reports_the_error() {
    let (api, ev, _) = setup("badport");
    api.call("disconnect", &json!({})).unwrap();
    wait(&ev, |e| matches!(e, Event::Connection { state: "disconnected", .. }));
    ev.lock().unwrap().clear();
    // The call itself never waits for the port.
    let t0 = std::time::Instant::now();
    api.call("connect", &json!({ "port": "/dev/gantry-no-such-port", "baud": 115200 })).unwrap();
    assert!(t0.elapsed() < std::time::Duration::from_millis(500));
    let e = wait(&ev, |e| matches!(e, Event::Connection { state: "disconnected", error: Some(_), .. }));
    assert!(matches!(e, Event::Connection { port: Some(p), .. } if p.contains("gantry-no-such-port")));
    // Cancel with nothing in flight is harmless, and the simulator still connects afterwards.
    api.call("disconnect", &json!({})).unwrap();
    api.call("connect", &json!({ "port": "SIMULATOR" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Connection { state: "connected", .. }));
}

#[test]
fn go_to_xy0_lifts_two_inches_not_to_the_top() {
    let (api, ev, _) = setup("goto-lift");
    run_block(&api, &ev, "G53 G0 X-600 Y-600 Z-100\nG10 L20 P0 X0 Y0 Z0\nG0 X50 Y50", "place");
    std::thread::sleep(Duration::from_millis(400));
    api.call("goto_zero", &json!({ "axes": "XY" })).unwrap();
    wait(&ev, |e| matches!(e, Event::Console { kind: "info", text } if text == "Go to zero finished"));
    let t0 = std::time::Instant::now();
    let mut top: f64 = -200.0;
    while t0.elapsed() < Duration::from_secs(10) {
        let s = api.machine().snapshot();
        top = top.max(s.mpos[2]);
        if (s.mpos[0] + 600.0).abs() < 0.01 && (s.mpos[1] + 600.0).abs() < 0.01 && s.state == "Idle" {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!((top + 100.0 - 50.8).abs() < 0.05, "Z went up to machine {top}, wanted -49.2");
}

/// The first simulator drops off USB after a few lines, as the noise of a router switching off
/// can do; later ones are healthy. RouterCraft should reopen the port by itself.
struct FlakyHost(std::sync::atomic::AtomicUsize);
impl Host for FlakyHost {
    fn simulator(&self) -> Box<dyn Transport> {
        let n = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut o = sim_opts();
        if n == 0 {
            o.disconnect_after_lines = Some(30);
        }
        Box::new(gantry_sim::SimTransport::new(o))
    }
}

fn flaky_api(tag: &str) -> (Arc<Api>, Arc<Mutex<Vec<Event>>>) {
    let dir = std::env::temp_dir().join(format!("gantry-api-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ev: Arc<Mutex<Vec<Event>>> = Default::default();
    let ev2 = ev.clone();
    let api = Api::new(dir, Arc::new(move |e| ev2.lock().unwrap().push(e)), Arc::new(FlakyHost(Default::default())));
    (api, ev)
}

fn drop_link(api: &Api, ev: &Arc<Mutex<Vec<Event>>>) {
    api.call("connect", &json!({ "port": "SIMULATOR" })).unwrap();
    wait(ev, |e| matches!(e, Event::Connection { state: "connected", .. }));
    for _ in 0..40 {
        let _ = api.call("send_line", &json!({ "line": "G4 P0" }));
        std::thread::sleep(Duration::from_millis(20));
    }
    wait(ev, |e| matches!(e, Event::Connection { state: "disconnected", error: Some(err), .. } if err.starts_with("Lost the USB")));
}

#[test]
fn reconnects_by_itself_after_a_usb_drop() {
    let (api, ev) = flaky_api("autoreconnect");
    drop_link(&api, &ev);
    ev.lock().unwrap().clear();
    wait(&ev, |e| matches!(e, Event::Connection { state: "connected", .. }));
    wait(&ev, |e| matches!(e, Event::Console { text, .. } if text.contains("Reconnected")));
}

#[test]
fn no_reconnect_when_switched_off() {
    let (api, ev) = flaky_api("noreconnect");
    api.call("prefs_set", &json!({ "prefs": { "autoReconnect": false } })).unwrap();
    drop_link(&api, &ev);
    ev.lock().unwrap().clear();
    std::thread::sleep(Duration::from_secs(4));
    assert!(!ev.lock().unwrap().iter().any(|e| matches!(e, Event::Connection { state: "connected" | "connecting", .. })));
}

#[test]
fn pressing_disconnect_stops_the_reconnect() {
    let (api, ev) = flaky_api("reconnect-cancel");
    drop_link(&api, &ev);
    api.call("disconnect", &json!({})).unwrap();
    ev.lock().unwrap().clear();
    std::thread::sleep(Duration::from_secs(4));
    assert!(!ev.lock().unwrap().iter().any(|e| matches!(e, Event::Connection { state: "connected" | "connecting", .. })));
}
