//! Golden tests: these three tools were first written in JavaScript, and the Rust ones must give
//! the same output. The expected files in tests/fixtures/golden came out of the JavaScript ones.

use gantry_tools::{retract, rotate, trace};
use serde_json::Value;
use std::fs;

fn fixture(name: &str) -> String {
    fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}
fn golden_text(name: &str) -> String {
    fixture(&format!("golden/{name}.nc"))
}
fn golden_json(name: &str) -> Value {
    serde_json::from_str(&fixture(&format!("golden/{name}.json"))).unwrap()
}

/// Compare line by line; `allowed` lists 1-based output lines where the port deliberately
/// differs from the original (bug fixes), with the expected Rust text.
fn same_text(got: &str, want: &str, allowed: &[(usize, &str)]) {
    let g: Vec<&str> = got.split('\n').collect();
    let w: Vec<&str> = want.split('\n').collect();
    assert_eq!(g.len(), w.len(), "line count differs");
    for (i, (a, b)) in g.iter().zip(w.iter()).enumerate() {
        if let Some((_, fixed)) = allowed.iter().find(|(n, _)| *n == i + 1) {
            assert_eq!(*a, *fixed, "line {} (fixed)", i + 1);
            continue;
        }
        assert_eq!(a, b, "line {}", i + 1);
    }
}

fn close(a: f64, b: &Value) {
    if b.is_null() {
        // JSON.stringify writes Infinity as null.
        assert!(a.is_infinite(), "{a} vs null");
        return;
    }
    let b = b.as_f64().unwrap();
    assert!((a - b).abs() < 1e-9 * b.abs().max(1.0), "{a} vs {b}");
}

fn trace_stats(r: &trace::TraceResult, j: &Value) {
    let s = &j["stats"];
    assert_eq!(r.stats.z_raised as u64, s["zRaised"].as_u64().unwrap());
    assert_eq!(r.stats.lines_dropped as u64, s["linesDropped"].as_u64().unwrap());
    assert_eq!(r.stats.spindle_removed as u64, s["spindleRemoved"].as_u64().unwrap());
    assert_eq!(r.stats.tool_changes_removed as u64, s["toolChangesRemoved"].as_u64().unwrap());
    assert_eq!(r.stats.dwells_removed as u64, s["dwellsRemoved"].as_u64().unwrap());
    assert_eq!(Value::from(r.units.clone()), j["units"]);
    let want: Vec<String> = serde_json::from_value(j["warnings"].clone()).unwrap();
    assert_eq!(r.warnings, want);
}

#[test]
fn trace_sign_fixed_feed() {
    let o = trace::TraceOptions {
        hover_in: 0.5,
        feed: trace::FeedMode::Fixed { ipm: 150.0 },
        keep_higher_retracts: true,
        source_name: Some("sign.nc".into()),
    };
    let r = trace::make_trace(&fixture("sign.nc"), &o);
    same_text(&r.text, &golden_text("trace-sign-fixed"), &[]);
    trace_stats(&r, &golden_json("trace-sign-fixed"));
}

#[test]
fn trace_sign_keep_feeds_low_hover() {
    let o = trace::TraceOptions { hover_in: 0.25, feed: trace::FeedMode::Keep, keep_higher_retracts: false, source_name: None };
    let r = trace::make_trace(&fixture("sign.nc"), &o);
    same_text(&r.text, &golden_text("trace-sign-keep"), &[]);
    trace_stats(&r, &golden_json("trace-sign-keep"));
}

#[test]
fn trace_skew_macro() {
    let o = trace::TraceOptions { hover_in: 0.5, feed: trace::FeedMode::Keep, keep_higher_retracts: true, source_name: None };
    let r = trace::make_trace(&fixture("skew-corner.gcode"), &o);
    same_text(&r.text, &golden_text("trace-skew-keep"), &[]);
    trace_stats(&r, &golden_json("trace-skew-keep"));
}

#[test]
fn trace_mixed_scaled() {
    let o = trace::TraceOptions {
        hover_in: 0.5,
        feed: trace::FeedMode::Scale { factor: 0.75 },
        keep_higher_retracts: true,
        source_name: Some("mixed(1).nc".into()),
    };
    let r = trace::make_trace(&fixture("mixed-mm.nc"), &o);
    // Line 27: the original wrote "G92 G2 X0 Y0" (a G92 line turned into an arc).
    // Line 28: the original reordered the G10 words.
    same_text(&r.text, &golden_text("trace-mixed-scale"), &[(27, "G92 X0 Y0"), (28, "G10 L20 P1 X0")]);
    trace_stats(&r, &golden_json("trace-mixed-scale"));
}

#[test]
fn trace_mixed_crlf_fixed() {
    let o = trace::TraceOptions { hover_in: 1.0, feed: trace::FeedMode::Fixed { ipm: 100.0 }, keep_higher_retracts: true, source_name: None };
    let src = fixture("mixed-mm.nc").replace('\n', "\r\n");
    let r = trace::make_trace(&src, &o);
    let want = golden_text("trace-mixed-fixed");
    assert!(r.text.contains("\r\n"));
    let got = r.text.replace("\r\n", "\n");
    let want = want.replace("\r\n", "\n");
    let wl: Vec<&str> = want.split('\n').collect();
    let fixes: Vec<(usize, &str)> = wl
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            if l.starts_with("G92") {
                Some((i + 1, "G92 X0 Y0"))
            } else if l.starts_with("G10") {
                Some((i + 1, "G10 L20 P1 X0"))
            } else {
                None
            }
        })
        .collect();
    same_text(&got, &want, &fixes);
    trace_stats(&r, &golden_json("trace-mixed-fixed"));
}

fn retract_stats(r: &retract::RetractResult, j: &Value) {
    let s = &j["stats"];
    assert_eq!(r.stats.retracts as u64, s["retracts"].as_u64().unwrap());
    assert_eq!(r.stats.plunges as u64, s["plunges"].as_u64().unwrap());
    assert_eq!(r.stats.kept_high as u64, s["keptHigh"].as_u64().unwrap());
    close(r.stats.old_air, &s["oldAir"]);
    close(r.stats.new_air, &s["newAir"]);
    close(r.orig, &j["orig"]);
    close(r.stock_top, &j["stockTop"]);
    assert_eq!(Value::from(r.units.clone()), j["units"]);
    let want: Vec<String> = serde_json::from_value(j["warnings"].clone()).unwrap();
    assert_eq!(r.warnings, want);
}

#[test]
fn retract_sign_matches_sign_fast() {
    let o = retract::RetractOptions { retract: 0.1, clearance: 0.02, stock_top: None, z_rapid: None };
    let r = retract::rewrite(&fixture("sign.nc"), &o).unwrap();
    same_text(&r.text, &fixture("sign-fast.nc"), &[]);
    same_text(&r.text, &golden_text("retract-sign"), &[]);
    retract_stats(&r, &golden_json("retract-sign"));
}

#[test]
fn retract_sign_other_settings() {
    let o = retract::RetractOptions { retract: 0.15, clearance: 0.05, stock_top: None, z_rapid: Some(60.0) };
    let r = retract::rewrite(&fixture("sign.nc"), &o).unwrap();
    same_text(&r.text, &golden_text("retract-sign-b"), &[]);
    retract_stats(&r, &golden_json("retract-sign-b"));
}

#[test]
fn retract_refuses_incremental() {
    let o = retract::RetractOptions { retract: 2.0, clearance: 0.5, stock_top: None, z_rapid: None };
    let e = retract::rewrite(&fixture("mixed-mm.nc"), &o).unwrap_err();
    assert_eq!(Value::from(e), golden_json("retract-mixed")["error"]);
    let i = retract::inspect(&fixture("sign.nc"));
    let j = golden_json("retract-analyze-sign");
    close(i.max_z.unwrap(), &j["maxZ"]);
    assert_eq!(i.arcs as u64, j["arcs"].as_u64().unwrap());
    assert_eq!(Value::from(i.units), j["units"]);
}

fn rotate_meta(r: &rotate::RotateResult, j: &Value) {
    assert_eq!(r.changed as u64, j["changed"].as_u64().unwrap());
    assert_eq!(r.arcs as u64, j["arcs"].as_u64().unwrap());
    assert_eq!(r.units.clone().map(Value::from).unwrap_or(Value::Null), j["units"]);
    for (b, k) in [(&r.before, "before"), (&r.after, "after")] {
        close(b.min_x, &j[k]["minX"]);
        close(b.max_x, &j[k]["maxX"]);
        close(b.min_y, &j[k]["minY"]);
        close(b.max_y, &j[k]["maxY"]);
    }
    close(r.angle, &j["angle"]);
}

#[test]
fn rotate_sign() {
    for (name, angle, dec) in [("rotate-sign", 1.5, None), ("rotate-sign-neg", -0.731, Some(5))] {
        let r = rotate::rotate(&fixture("sign.nc"), &rotate::RotateOptions { angle, decimals: dec });
        same_text(&r.text, &golden_text(name), &[]);
        let j = golden_json(name);
        rotate_meta(&r, &j);
        let want: Vec<String> = serde_json::from_value(j["warnings"].clone()).unwrap();
        assert_eq!(r.warnings, want);
    }
}

#[test]
fn rotate_skew_macro() {
    let r = rotate::rotate(&fixture("skew-corner.gcode"), &rotate::RotateOptions { angle: 3.0, decimals: None });
    same_text(&r.text, &golden_text("rotate-skew"), &[]);
    let j = golden_json("rotate-skew");
    rotate_meta(&r, &j);
    let want: Vec<String> = serde_json::from_value(j["warnings"].clone()).unwrap();
    assert_eq!(r.warnings, want);
}

#[test]
fn rotate_mixed() {
    let r = rotate::rotate(&fixture("mixed-mm.nc"), &rotate::RotateOptions { angle: 12.0, decimals: None });
    // Line 32: the original rotated the "$J=" jog and dropped the "$J=".
    same_text(&r.text, &golden_text("rotate-mixed"), &[(32, "$J=G91 X1 F100")]);
    let j = golden_json("rotate-mixed");
    // The jog is no longer counted as a changed (incremental) move.
    assert_eq!(r.changed as u64, j["changed"].as_u64().unwrap() - 1);
    let mut want: Vec<String> = serde_json::from_value(j["warnings"].clone()).unwrap();
    // ...and no longer warned about as a probing move.
    want.retain(|w| !w.starts_with("Line 32 "));
    let last = want.pop().unwrap();
    want.push(last.replace("3 moves", "2 moves"));
    assert_eq!(r.warnings, want);
}

#[test]
fn corner_angles_match() {
    let j = golden_json("angles");
    let pts = [[100.0, 2.0], [-100.0, 2.0], [3.0, 200.0], [-3.0, -200.0], [50.0, 50.0], [0.0, 0.0]];
    for (p, w) in pts.iter().zip(j["list"].as_array().unwrap()) {
        let a = rotate::angle_from_corner(p[0], p[1]);
        close(a.angle, &w["angle"]);
        close(a.length, &w["length"]);
        assert_eq!(Value::from(a.edge), w["edge"]);
    }
}
