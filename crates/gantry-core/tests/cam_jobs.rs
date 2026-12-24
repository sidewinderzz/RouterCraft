//! Saved CAM jobs: the CAM page, another screen and the assistant can all have one open.
use gantry_core::api::{Api, Host};
use gantry_core::Event;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

struct NoHost;
impl Host for NoHost {
    fn simulator(&self) -> Box<dyn gantry_core::Transport> {
        unimplemented!()
    }
}

type Seen = Arc<Mutex<Vec<(String, String)>>>;

fn api(tag: &str) -> (Arc<Api>, std::path::PathBuf, Seen) {
    let d = std::env::temp_dir().join(format!("gantry-camjobs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let seen: Seen = Default::default();
    let s2 = seen.clone();
    let sink = Arc::new(move |e: Event| {
        if let Event::CamSaved { file, stamp } = e {
            s2.lock().unwrap().push((file, stamp));
        }
    });
    (Api::new(d.clone(), sink, Arc::new(NoHost)), d, seen)
}

fn job(name: &str) -> Value {
    json!({ "name": name, "source": "gantry", "stock": { "width": 200, "height": 100, "thickness": 19 }, "material": "", "retract": 6.35, "shapes": [], "ops": [], "notes": [] })
}

#[test]
fn a_save_never_goes_over_what_somebody_else_did() {
    let (api, dir, seen) = api("two");
    let save = |j: &Value, file: Option<&str>, seen: Option<&str>| api.call("cam_job_save", &json!({ "job": j, "file": file, "seen": seen })).unwrap();
    let open = |f: &str| api.call("cam_job_open", &json!({ "file": f })).unwrap();
    let s = |v: &Value, k: &str| v[k].as_str().unwrap().to_string();

    let a = save(&job("Sign.dxf"), None, None);
    assert_eq!((s(&a, "file"), a["moved"].as_bool()), ("Sign.gcam".into(), Some(false)));
    // The page goes on saving into its file.
    let mut mine = job("Sign");
    mine["material"] = json!("MDF");
    let b = save(&mine, Some("Sign.gcam"), Some(&s(&a, "stamp")));
    assert_eq!((s(&b, "file"), b["moved"].as_bool()), ("Sign.gcam".into(), Some(false)));
    assert_eq!(s(&open("Sign.gcam"), "stamp"), s(&b, "stamp"));

    // The assistant draws in the same job. What the page saves next started from the version
    // before that, so it gets a file of its own.
    api.call("agent_tool", &json!({ "name": "add_shapes", "input": { "file": "Sign", "shapes": [{ "kind": "circle", "cx": 30, "cy": 50, "d": 20 }] } })).unwrap();
    let theirs = open("Sign.gcam");
    assert_ne!(s(&theirs, "stamp"), s(&b, "stamp"));
    let c = save(&mine, Some("Sign.gcam"), Some(&s(&b, "stamp")));
    assert_eq!((s(&c, "file"), c["moved"].as_bool()), ("Sign (2).gcam".into(), Some(true)));
    assert_eq!(open("Sign.gcam")["job"]["shapes"].as_array().unwrap().len(), 1, "the assistant's work is gone");
    // Every screen hears about each save, and which version it was.
    let events = seen.lock().unwrap().clone();
    assert_eq!(events.len(), 4, "{events:?}");
    assert_eq!(events[3], ("Sign (2).gcam".to_string(), s(&c, "stamp")));

    // Deleted on another screen while it is open here: it is simply saved again.
    api.call("cam_job_delete", &json!({ "file": "Sign (2).gcam" })).unwrap();
    assert_eq!(seen.lock().unwrap().last().unwrap(), &("Sign (2).gcam".to_string(), String::new()));
    let d = save(&mine, Some("Sign (2).gcam"), Some(&s(&c, "stamp")));
    assert_eq!((s(&d, "file"), d["moved"].as_bool()), ("Sign (2).gcam".into(), Some(false)));
    for bad in ["../prefs.gcam", "x.json", "..\\x.gcam"] {
        assert!(api.call("cam_job_save", &json!({ "job": mine, "file": bad })).is_err(), "{bad}");
        assert!(api.call("cam_job_open", &json!({ "file": bad })).is_err(), "{bad}");
        assert!(api.call("cam_job_delete", &json!({ "file": bad })).is_err(), "{bad}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn new_jobs_with_one_name_get_a_file_each() {
    let (api, dir, _) = api("many");
    let files: Vec<String> = std::thread::scope(|t| {
        let all: Vec<_> = (0..12).map(|_| t.spawn(|| api.call("cam_job_save", &json!({ "job": job("New job") })).unwrap()["file"].as_str().unwrap().to_string())).collect();
        all.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut one = files.clone();
    one.sort();
    one.dedup();
    assert_eq!(one.len(), 12, "{files:?}");
    assert_eq!(api.call("cam_jobs_list", &json!({})).unwrap().as_array().unwrap().len(), 12);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_job_file_sent_from_a_browser_keeps_its_own_name() {
    use base64::Engine;
    let (api, dir, _) = api("bytes");
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
    let r = api.call("cam_open_bytes", &json!({ "name": "download (3).gcam", "b64": b64(&job("Clock").to_string()) })).unwrap();
    assert_eq!(r["name"], "Clock");
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="50mm" height="50mm" viewBox="0 0 50 50"><rect width="50" height="20"/></svg>"#;
    // A name no file system takes is only a name.
    let r = api.call("cam_open_bytes", &json!({ "name": "../a:b?/c.svg", "b64": b64(svg) })).unwrap();
    assert_eq!((r["name"].as_str(), r["shapes"].as_array().unwrap().len()), (Some("../a:b?/c.svg"), 1));
    let e = api.call("cam_open_bytes", &json!({ "name": "../a:b?/c.c2d", "b64": b64("not a design") })).unwrap_err();
    assert!(!e.contains("to read it"), "it couldn't even be put on the disk: {e}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A toolpath the CAM couldn't make, a low retract and missing feeds used to be a count in a
/// message that went away. They stay with the job on the Machine page, also when it is changed.
#[test]
fn what_the_cam_could_not_make_stays_with_the_job() {
    let (api, dir, _) = api("notes");
    let rect = |id: &str, w: f64, h: f64| json!({ "id": id, "name": id, "polys": [{ "pts": [[10.0, 10.0], [10.0 + w, 10.0], [10.0 + w, 10.0 + h], [10.0, 10.0 + h]], "closed": true }] });
    let op = |id: &str, shape: &str, on: bool| json!({ "id": id, "type": "pocket", "name": id, "enabled": on, "shapes": [shape], "start_depth": 0, "end_depth": 3, "stepdown": 1.5, "stepover": 2.5,
        "tool": { "type": 0, "number": 201, "diameter": 6.35 }, "speeds": { "feedrate": 1000, "plungerate": 300, "rpm": 18000 }, "speeds_lib": true });
    let mut j = job("Tray");
    j["shapes"] = json!([rect("big", 60.0, 40.0), rect("tiny", 3.0, 3.0)]);
    j["ops"] = json!([op("Big", "big", true), op("Tiny", "tiny", true), op("Off", "tiny", false)]);
    j["material"] = json!("Aluminum");
    j["retract"] = json!(2.0);
    let r = api.call("cam_generate", &json!({ "job": j, "load": true })).unwrap();
    let status: Vec<&str> = r["toolpaths"].as_array().unwrap().iter().map(|t| t["status"].as_str().unwrap()).collect();
    assert_eq!((status[0], status[2]), ("made", "off"));
    assert!(matches!(status[1], "failed" | "skipped"), "{status:?}");
    let notes = |v: &Value| v["notes"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect::<Vec<_>>();
    let want = notes(&r);
    assert!(want.len() == 3 && want[0].starts_with("Tiny: ") && want[1].starts_with("Retract is only") && want[2].contains("no feeds are set for Aluminum"), "{want:?}");
    assert_eq!(notes(&r["analysis"]), want);
    assert_eq!(notes(&api.call("get_job", &json!({})).unwrap()), want);

    // Turned by 30 degrees it still lacks the same toolpath; a trace of it is put away again.
    let t = api.call("tool_run", &json!({ "id": "rotate", "inputs": { "angle": 30 } })).unwrap();
    assert_eq!(notes(&t["job"]), want, "{t}");
    // A yes to this height on the CAM page is a yes.
    j["retract_ok"] = json!(2.0);
    let r = api.call("cam_generate", &json!({ "job": j })).unwrap();
    assert!(!notes(&r).iter().any(|n| n.starts_with("Retract")), "{r}");
    j["retract"] = json!(1.5);
    let r = api.call("cam_generate", &json!({ "job": j })).unwrap();
    assert!(notes(&r).iter().any(|n| n.starts_with("Retract")), "that yes was for 2 mm");
    // Another file has nothing to do with it.
    let a = api.call("load_job", &json!({ "name": "x.nc", "text": "G21 G90\nG0 Z5\nG0 X1\n" })).unwrap();
    assert!(notes(&a).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
