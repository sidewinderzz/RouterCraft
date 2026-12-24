//! The CAM page's 3D result: cam_simulate cuts the job's G-code into its stock.

use gantry_core::api::{Api, Host};
use gantry_core::Transport;
use serde_json::{json, Value};
use std::sync::Arc;

struct SimHost;
impl Host for SimHost {
    fn simulator(&self) -> Box<dyn Transport> {
        Box::new(gantry_sim::SimTransport::new(Default::default()))
    }
}

/// Heights at every grid node from a reply's tiles (depth below the top, top = 0).
fn heights(d: &Value) -> Vec<f64> {
    let n = (d["nx"].as_u64().unwrap() * d["ny"].as_u64().unwrap()) as usize;
    let mut depth = vec![0.0; n];
    gantry_core::cutsim::unpack_tiles(d, d, &mut depth).unwrap();
    let top = d["top"].as_f64().unwrap();
    depth.iter().map(|x| top - x).collect()
}

#[test]
fn pocket_shows_in_the_simulated_stock() {
    let dir = std::env::temp_dir().join(format!("gantry-camsim-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let api = Api::new(dir.clone(), Arc::new(|_| {}), Arc::new(SimHost));
    let sq = |id: &str, x: f64, y: f64, s: f64| json!({ "id": id, "name": id, "layer": "", "polys": [{ "pts": [[x, y], [x + s, y], [x + s, y + s], [x, y + s]], "closed": true }], "tabs": [] });
    let job = json!({
        "name": "sim", "source": "gantry", "stock": { "width": 100, "height": 60, "thickness": 12 }, "material": "", "retract": 6,
        "shapes": [sq("a", 20.0, 20.0, 20.0)],
        "ops": [{ "id": "1", "type": "pocket", "name": "P", "enabled": true, "shapes": ["a"],
                  "tool": { "number": 201, "name": "1/4", "diameter": 6.35, "type": 0, "angle": 0 },
                  "speeds": { "feedrate": 1900, "plungerate": 380, "rpm": 18000 },
                  "start_depth": 0, "end_depth": 4, "stepdown": 2, "stepover": 2.5, "stock_to_leave": 0 }],
        "notes": []
    });
    let r = api.call("cam_simulate", &json!({ "job": job, "max_nodes": 60000 })).unwrap();
    let d = &r["data"];
    let (nx, res) = (d["nx"].as_u64().unwrap() as usize, d["res"].as_f64().unwrap());
    let h = heights(d);
    assert_eq!(h.len(), nx * d["ny"].as_u64().unwrap() as usize);
    let (x0, y0) = (d["x0"].as_f64().unwrap(), d["y0"].as_f64().unwrap());
    let at = |x: f64, y: f64| h[((y - y0) / res).round() as usize * nx + ((x - x0) / res).round() as usize];
    assert!((at(30.0, 30.0) + 4.0).abs() < 0.01, "pocket floor at -4, got {}", at(30.0, 30.0));
    assert!(at(16.5, 30.0).abs() < 1e-6, "uncut stock stays at the top");
    // The grid covers the pocket, not the whole stock, so it is fine.
    assert!(res < 0.1 && x0 > 10.0, "{res} {x0}");
    assert_eq!(d["bits"][0]["describe"], "6.350 mm flat");
    assert_eq!(d["stock"]["bottom"], -12.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn vcarve_shows_as_a_v_groove() {
    let dir = std::env::temp_dir().join(format!("gantry-camsim-v-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let api = Api::new(dir.clone(), Arc::new(|_| {}), Arc::new(SimHost));
    // A 60 x 10 mm strip, V-carved with a 90° bit: 5 mm deep down the middle, sloping walls.
    let job = json!({
        "name": "simv", "source": "gantry", "stock": { "width": 100, "height": 40, "thickness": 12 }, "material": "", "retract": 6,
        "shapes": [{ "id": "a", "name": "a", "layer": "", "polys": [{ "pts": [[20.0, 15.0], [80.0, 15.0], [80.0, 25.0], [20.0, 25.0]], "closed": true }], "tabs": [] }],
        "ops": [{ "id": "1", "type": "vcarve", "name": "V", "enabled": true, "shapes": ["a"],
                  "tool": { "number": 301, "name": "90 V", "diameter": 12.7, "type": 2, "angle": 45 },
                  "speeds": { "feedrate": 1500, "plungerate": 380, "rpm": 18000 },
                  "start_depth": 0, "end_depth": 0, "stepdown": 0, "stepover": 0.5 }],
        "notes": []
    });
    let r = api.call("cam_simulate", &json!({ "job": job, "max_nodes": 120000 })).unwrap();
    let d = &r["data"];
    let (nx, res) = (d["nx"].as_u64().unwrap() as usize, d["res"].as_f64().unwrap());
    let h = heights(d);
    let (x0, y0) = (d["x0"].as_f64().unwrap(), d["y0"].as_f64().unwrap());
    let at = |x: f64, y: f64| h[((y - y0) / res).round() as usize * nx + ((x - x0) / res).round() as usize];
    assert!((at(50.0, 20.0) + 5.0).abs() < 0.1, "middle 5 mm deep, got {}", at(50.0, 20.0));
    assert!((at(50.0, 17.0) + 2.0).abs() < 0.1, "2 mm in from the edge is 2 mm deep, got {}", at(50.0, 17.0));

    // The Run page's cut view of the same G-code, with a flat bit picked on the page: the T301
    // in the file is the library's 90° V-bit, so it still shows a V groove.
    api.call("cam_generate", &json!({ "job": job, "load": true })).unwrap();
    let inputs = json!({ "bit_dia": 6.35, "bit_type": "flat", "res": 0.25, "stock": { "x0": 0, "y0": 0, "width": 100, "depth": 40, "top": 0, "bottom": -12 } });
    let d = api.call("tool_run", &json!({ "id": "heightmap", "inputs": inputs })).unwrap()["data"].clone();
    let (nx, res, x0, y0) = (d["nx"].as_u64().unwrap() as usize, d["res"].as_f64().unwrap(), d["x0"].as_f64().unwrap(), d["y0"].as_f64().unwrap());
    let h = heights(&d);
    let at = |x: f64, y: f64| h[((y - y0) / res).round() as usize * nx + ((x - x0) / res).round() as usize];
    assert!((at(50.0, 20.0) + 5.0).abs() < 0.3, "Run view: middle 5 mm deep, got {}", at(50.0, 20.0));
    assert!((at(50.0, 17.0) + 2.0).abs() < 0.4, "Run view: V walls, not a flat-bit slot, got {}", at(50.0, 17.0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_bits_with_one_number_each_cut_their_own_shape() {
    let dir = std::env::temp_dir().join(format!("gantry-camsim-two-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let api = Api::new(dir.clone(), Arc::new(|_| {}), Arc::new(SimHost));
    let strip = |id: &str, y: f64| json!({ "id": id, "name": id, "layer": "", "polys": [{ "pts": [[20.0, y], [80.0, y], [80.0, y + 10.0], [20.0, y + 10.0]], "closed": true }], "tabs": [] });
    // Many programs call every bit T1. The first is a 1/4 in flat, the second a 90° V-bit.
    let job = json!({
        "name": "two", "source": "gantry", "stock": { "width": 100, "height": 60, "thickness": 12 }, "material": "", "retract": 6,
        "shapes": [strip("a", 10.0), strip("b", 35.0)],
        "ops": [{ "id": "1", "type": "pocket", "name": "P", "enabled": true, "shapes": ["a"],
                  "tool": { "number": 1, "name": "Flat", "diameter": 6.35, "type": 0, "angle": 0 },
                  "speeds": { "feedrate": 1900, "plungerate": 380, "rpm": 18000 },
                  "start_depth": 0, "end_depth": 3, "stepdown": 1.5, "stepover": 2.5, "stock_to_leave": 0 },
                { "id": "2", "type": "vcarve", "name": "V", "enabled": true, "shapes": ["b"],
                  "tool": { "number": 1, "name": "V", "diameter": 12.7, "type": 2, "angle": 45 },
                  "speeds": { "feedrate": 1500, "plungerate": 380, "rpm": 18000 },
                  "start_depth": 0, "end_depth": 0, "stepdown": 0, "stepover": 0.5 }],
        "notes": []
    });
    let r = api.call("cam_simulate", &json!({ "job": job, "max_nodes": 200000 })).unwrap();
    let d = &r["data"];
    let (nx, res) = (d["nx"].as_u64().unwrap() as usize, d["res"].as_f64().unwrap());
    let h = heights(d);
    let (x0, y0) = (d["x0"].as_f64().unwrap(), d["y0"].as_f64().unwrap());
    let at = |x: f64, y: f64| h[((y - y0) / res).round() as usize * nx + ((x - x0) / res).round() as usize];
    assert!((at(50.0, 15.0) + 3.0).abs() < 0.05, "flat pocket floor, got {}", at(50.0, 15.0));
    assert!((at(50.0, 40.0) + 5.0).abs() < 0.15, "V groove middle, got {}", at(50.0, 40.0));
    assert!((at(50.0, 37.0) + 2.0).abs() < 0.15, "a sloping V wall, not a flat bit's slot, got {}", at(50.0, 37.0));
    let _ = std::fs::remove_dir_all(&dir);
}
