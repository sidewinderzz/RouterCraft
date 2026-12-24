//! Toolpath checks on made-up designs: a 100 x 60 mm plate with a 20 mm round hole.

use gantry_cam::c2d::{Element, Project, Toolpath};
use gantry_cam::geom::{dist, Poly};
use serde_json::{json, Value};

fn rect(x0: f64, y0: f64, w: f64, h: f64) -> Poly {
    Poly { pts: vec![[x0, y0], [x0 + w, y0], [x0 + w, y0 + h], [x0, y0 + h]], closed: true }
}

fn circle(c: [f64; 2], r: f64) -> Poly {
    Poly { pts: (0..180).map(|i| { let a = i as f64 / 180.0 * std::f64::consts::TAU; [c[0] + r * a.cos(), c[1] + r * a.sin()] }).collect(), closed: true }
}

fn project(tp: Value, shapes: Vec<(&str, Poly)>) -> Project {
    let elements = shapes
        .into_iter()
        .map(|(id, p)| Element { id: id.into(), geometry: "path".into(), polys: vec![p], ..Default::default() })
        .collect();
    let t = Toolpath {
        kind: tp["type"].as_str().unwrap().into(),
        name: "T".into(),
        enabled: true,
        group: String::new(),
        elements: tp["elements"].as_array().unwrap().iter().map(|e| e["uuid"].as_str().unwrap().to_string()).collect(),
        json: tp,
    };
    Project { width: 150.0, height: 100.0, thickness: 12.0, retract: 6.35, elements, toolpaths: vec![t], ..Default::default() }
}

fn endmill() -> Value {
    json!({"diameter": 6.35, "type": 0, "number": 201, "angle": 0})
}

/// (x, y, z) of every cutting (G1) move end point.
fn cuts(g: &str) -> Vec<[f64; 3]> {
    let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
    let mut mode = 0;
    let mut out = vec![];
    for line in g.lines() {
        if line.starts_with('(') || line.starts_with("G53") {
            continue;
        }
        let mut s = line;
        if let Some(r) = s.strip_prefix("G1") {
            mode = 1;
            s = r;
        } else if let Some(r) = s.strip_prefix("G0") {
            mode = 0;
            s = r;
        }
        let mut any = false;
        let mut i = 0;
        let b = s.as_bytes();
        while i < b.len() {
            let c = b[i] as char;
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_digit() || b[j] == b'.' || b[j] == b'-') {
                j += 1;
            }
            let v: f64 = s[i + 1..j].parse().unwrap_or(0.0);
            match c {
                'X' => { x = v; any = true }
                'Y' => { y = v; any = true }
                'Z' => { z = v; any = true }
                _ => {}
            }
            i = j;
        }
        if any && mode == 1 {
            out.push([x, y, z]);
        }
    }
    out
}

fn seg_dist(p: [f64; 2], poly: &Poly) -> f64 {
    let path = poly.as_path();
    path.windows(2).map(|w| dist(p, gantry_cam::geom::closest_on_seg(p, w[0], w[1]))).fold(f64::MAX, f64::min)
}

#[test]
fn pocket_stays_inside_and_avoids_island() {
    let plate = rect(20.0, 20.0, 100.0, 60.0);
    let hole = circle([70.0, 50.0], 10.0);
    let tp = json!({"type": "pocket", "elements": [{"uuid": "a"}, {"uuid": "b"}], "start_depth": "0", "end_depth": "5.0",
        "stepdown": 2.0, "stepover": 2.5, "stock_to_leave": 0.5, "speeds": {"feedrate": 1500, "plungerate": 400, "rpm": 18000}, "tool": endmill()});
    let p = project(tp, vec![("a", plate.clone()), ("b", hole.clone())]);
    let out = gantry_cam::generate(&p, "t.c2d");
    assert_no_plunge_before_xy(&out.gcode);
    assert_eq!(out.toolpaths[0].status, "made", "{:?}", out.toolpaths);
    let c = cuts(&out.gcode);
    assert!(!c.is_empty());
    let zmin = c.iter().map(|p| p[2]).fold(0.0, f64::min);
    assert!((zmin + 5.0).abs() < 1e-3, "{zmin}");
    for q in &c {
        let xy = [q[0], q[1]];
        assert!(gantry_cam::geom::point_in(xy, &plate.pts), "outside plate {xy:?}");
        assert!(seg_dist(xy, &plate) >= 3.175 - 0.01, "too close to wall {xy:?}");
        assert!(dist(xy, [70.0, 50.0]) >= 10.0 + 3.175 - 0.02, "into the island {xy:?}");
    }
    // Clears the middle: something passes near a point between wall and island.
    // Stock to leave comes off in the finish pass: the walls end up exactly a tool radius away.
    assert!(c.iter().any(|q| (seg_dist([q[0], q[1]], &plate) - 3.175).abs() < 0.02 && (q[2] + 5.0).abs() < 1e-3), "no finish pass on the outer wall");
    assert!(c.iter().any(|q| (dist([q[0], q[1]], [70.0, 50.0]) - 13.175).abs() < 0.05 && (q[2] + 5.0).abs() < 1e-3), "no finish pass around the island");
    let near = c.windows(2).any(|w| dist([35.0, 50.0], gantry_cam::geom::closest_on_seg([35.0, 50.0], [w[0][0], w[0][1]], [w[1][0], w[1][1]])) < 2.0 && w[1][2] < -4.9);
    assert!(near);
    std::fs::write(std::env::temp_dir().join("pocket-test.nc"), &out.gcode).unwrap();
}

#[test]
fn contour_outside_with_ramp_and_tabs() {
    let plate = rect(20.0, 20.0, 100.0, 60.0);
    let mut p = project(
        json!({"type": "contour", "elements": [{"uuid": "a"}], "ofset_dir": -1, "start_depth": "0", "end_depth": "9.0", "stepdown": 3.0,
            "enable_ramping": true, "ramp_angle": 10, "tab_height": 3.0, "tab_width": 8.0,
            "speeds": {"feedrate": 1500, "plungerate": 400, "rpm": 18000}, "tool": endmill()}),
        vec![("a", plate.clone())],
    );
    p.elements[0].tabs = vec![[70.0, 20.0], [70.0, 80.0]];
    let out = gantry_cam::generate(&p, "t.c2d");
    assert_no_plunge_before_xy(&out.gcode);
    assert_eq!(out.toolpaths[0].status, "made", "{:?}", out);
    let c = cuts(&out.gcode);
    for q in &c {
        let d = seg_dist([q[0], q[1]], &plate);
        assert!((d - 3.175).abs() < 0.02 && !gantry_cam::geom::point_in([q[0], q[1]], &plate.pts), "{q:?} {d}");
    }
    // Ramps: moves that change X/Y and Z together.
    let g = out.gcode;
    assert!(g.lines().any(|l| (l.contains('X') || l.contains('Y')) && l.contains('Z') && !l.starts_with("G0")), "no ramp moves");
    // Tabs: the deepest passes lift to 6 mm (9 - 3) near the tab positions.
    assert!(c.iter().any(|q| (q[2] + 6.0).abs() < 1e-3 && (q[0] - 70.0).abs() < 10.0));
    assert!(c.iter().any(|q| (q[2] + 9.0).abs() < 1e-3));
    assert!(!c.iter().any(|q| (q[2] + 9.0).abs() < 1e-3 && (q[0] - 70.0).abs() < 3.0 && (q[1] < 20.0 || q[1] > 80.0)), "cut through a tab");
}

#[test]
fn cutout_hole_is_inside() {
    let hole = circle([70.0, 50.0], 10.0);
    let p = project(
        json!({"type": "cutout", "elements": [{"uuid": "b"}], "flip_inside_outside": true, "start_depth": "0", "cut_depth": 6.0, "depth_per_pass": 2.0,
            "speeds": {"feedrate": 1500, "plungerate": 400, "rpm": 18000}, "tool": endmill()}),
        vec![("b", hole)],
    );
    let out = gantry_cam::generate(&p, "t.c2d");
    assert_no_plunge_before_xy(&out.gcode);
    for q in cuts(&out.gcode) {
        assert!((dist([q[0], q[1]], [70.0, 50.0]) - (10.0 - 3.175)).abs() < 0.05, "{q:?}");
    }
}

#[test]
fn drill_hits_centres() {
    let p = project(
        json!({"type": "drill", "elements": [{"uuid": "b"}], "start_depth": "0", "end_depth": "8", "stepdown": 3,
            "speeds": {"feedrate": 1500, "plungerate": 300, "rpm": 18000}, "tool": endmill()}),
        vec![("b", circle([40.0, 30.0], 2.0))],
    );
    let out = gantry_cam::generate(&p, "t.c2d");
    assert_no_plunge_before_xy(&out.gcode);
    let c = cuts(&out.gcode);
    assert!(c.iter().all(|q| dist([q[0], q[1]], [40.0, 30.0]) < 1e-3));
    assert!(c.iter().any(|q| (q[2] + 8.0).abs() < 1e-3));
}

#[test]
fn vcarve_flat_depth_with_clearing() {
    let p = project(
        json!({"type": "advanced_vcarve", "elements": [{"uuid": "a"}], "start_depth": "0", "end_depth": "2.0", "stepdown": 5,
            "pocket_enabled": true, "pocket_first": true, "stepover_pocket": 1.5, "stepdown_pocket": 2, "speeds_pocket": {"feedrate": 1000, "plungerate": 300, "rpm": 16000},
            "tool_pocket": {"diameter": 3.175, "type": 0, "number": 102},
            "speeds": {"feedrate": 1000, "plungerate": 300, "rpm": 18000}, "tool": {"diameter": 12.7, "type": 2, "angle": 45, "number": 301}}),
        vec![("a", rect(20.0, 20.0, 40.0, 20.0))],
    );
    let out = gantry_cam::generate(&p, "t.c2d");
    assert_no_plunge_before_xy(&out.gcode);
    assert_eq!(out.toolpaths[0].status, "made", "{:?}", out);
    let g = &out.gcode;
    let t102 = g.find("T102 M6").expect("clearing tool");
    let t301 = g.find("T301 M6").expect("V-bit");
    assert!(t102 < t301);
    let c = cuts(g);
    let zmin = c.iter().map(|p| p[2]).fold(0.0, f64::min);
    assert!((zmin + 2.0).abs() < 1e-3, "{zmin}");
    // Corners are carved out to the corner point at the surface.
    assert!(c.iter().any(|q| dist([q[0], q[1]], [20.0, 20.0]) < 0.3 && q[2] > -0.3));
}

#[test]
fn unknown_toolpath_is_reported() {
    let p = project(json!({"type": "texture_toolpath", "elements": [{"uuid": "a"}], "tool": endmill()}), vec![("a", rect(0.0, 0.0, 10.0, 10.0))]);
    let out = gantry_cam::generate(&p, "t.c2d");
    assert_no_plunge_before_xy(&out.gcode);
    assert_eq!(out.toolpaths[0].status, "skipped");
}

/// A round pocket goes out as arcs, not thousands of tiny lines (those starve the controller
/// at speed and the machine stutters).
#[test]
fn round_pocket_is_cut_with_arcs() {
    let c = circle([50.0, 50.0], 25.0);
    let tp = json!({"type": "pocket", "elements": [{"uuid": "a"}], "start_depth": "0", "end_depth": "2.0",
        "stepover": 3.0, "stepdown": 2.0, "speeds": {"feedrate": 2500, "plungerate": 300, "rpm": 18000}, "tool": endmill()});
    let out = gantry_cam::generate(&project(tp, vec![("a", c)]), "t.c2d");
    assert_no_plunge_before_xy(&out.gcode);
    let arcs = out.gcode.lines().filter(|l| l.starts_with("G2") || l.starts_with("G3")).count();
    assert!(arcs >= 8, "{arcs}");
    assert!(out.gcode.lines().count() < 150, "{}", out.gcode.lines().count());
    // Every arc ends on the circle its I/J says it is on, and stays inside the pocket wall.
    let (mut x, mut y) = (0.0f64, 0.0f64);
    for l in out.gcode.lines().filter(|l| !l.starts_with('(') && !l.starts_with("G53")) {
        let word = |c: char| l.find(c).map(|i| l[i + 1..].chars().take_while(|ch| ch.is_ascii_digit() || *ch == '.' || *ch == '-').collect::<String>().parse::<f64>().unwrap());
        let (nx, ny) = (word('X').unwrap_or(x), word('Y').unwrap_or(y));
        if l.starts_with("G2") || l.starts_with("G3") {
            let (cx, cy) = (x + word('I').unwrap(), y + word('J').unwrap());
            let (r0, r1) = ((x - cx).hypot(y - cy), (nx - cx).hypot(ny - cy));
            assert!((r0 - r1).abs() < 0.002, "{l}: {r0} vs {r1}");
            assert!(dist([cx, cy], [50.0, 50.0]) + r0 <= 25.0 - 3.175 + 0.02, "{l}");
        }
        x = nx;
        y = ny;
    }
}

#[test]
fn dense_circle_pocket_debug_build() {
    // 720-point circles tripped cavalier_contours debug assertions.
    let p = project(
        json!({"type": "pocket_toolpath", "elements": [{"uuid": "a"}, {"uuid": "b"}], "start_depth": "0", "end_depth": "3.175",
            "stepdown": 1.524, "stepover": 3.175, "stock_to_leave": 0.5, "speeds": {"feedrate": 2921, "plungerate": 381, "rpm": 18000}, "tool": endmill()}),
        vec![("a", circle_n([70.0, 50.0], 73.0, 720)), ("b", circle_n([70.0, 50.0], 36.0, 720))],
    );
    let out = gantry_cam::generate(&p, "t.c2d");
    assert_no_plunge_before_xy(&out.gcode);
    assert_eq!(out.toolpaths[0].status, "made", "{:?}", out.toolpaths);
}

fn circle_n(c: [f64; 2], r: f64, n: usize) -> Poly {
    Poly { pts: (0..n).map(|i| { let a = i as f64 / n as f64 * std::f64::consts::TAU; [c[0] + r * a.cos(), c[1] + r * a.sin()] }).collect(), closed: true }
}

/// A 3/4" 120° V-bit (stored as a 60° half angle): depth follows width / tan(60°), and the
/// cone limits it to (19.05 / 2) / tan(60°) = 5.50 mm (0.217").
#[test]
fn vcarve_120_degree_three_quarter_bit() {
    let bit = json!({"diameter": 19.05, "type": 2, "angle": 60, "number": 302});
    let sp = json!({"feedrate": 1000, "plungerate": 300, "rpm": 18000});
    // 10 mm wide slot: centre line sits 5 mm from the walls, so 5 / tan(60°) = 2.887 mm deep.
    let p = project(json!({"type": "vcarve", "elements": [{"uuid": "a"}], "start_depth": "0", "speeds": sp, "tool": bit}), vec![("a", rect(20.0, 20.0, 60.0, 10.0))]);
    let out = gantry_cam::generate(&p, "t.c2d");
    assert_no_plunge_before_xy(&out.gcode);
    assert_eq!(out.toolpaths[0].status, "made", "{:?}", out);
    assert!(out.gcode.contains("120° V-bit"));
    let zmin = cuts(&out.gcode).iter().map(|p| p[2]).fold(0.0, f64::min);
    assert!((zmin + 5.0 / 60f64.to_radians().tan()).abs() < 0.05, "{zmin}");
    // 60 mm wide area is wider than the bit: depth stops at the cone, 5.50 mm.
    let p = project(json!({"type": "vcarve", "elements": [{"uuid": "a"}], "start_depth": "0", "speeds": sp, "tool": bit}), vec![("a", rect(20.0, 20.0, 60.0, 60.0))]);
    let out = gantry_cam::generate(&p, "t.c2d");
    assert_no_plunge_before_xy(&out.gcode);
    let zmin = cuts(&out.gcode).iter().map(|p| p[2]).fold(0.0, f64::min);
    assert!((zmin + 9.525 / 60f64.to_radians().tan()).abs() < 0.01, "{zmin}");
}

/// A job can start with the spindle parked over the BitSetter, where a first move of "rapid to
/// the safe height above the stock" drives the bit down into it. No program may
/// lower Z in work coordinates before it has moved in X/Y: at the start, or after a tool change.
fn assert_no_plunge_before_xy(gcode: &str) {
    let mut over_start = false;
    for line in gcode.lines() {
        let l = line.split('(').next().unwrap_or("").trim();
        if l.is_empty() {
            continue;
        }
        if l.contains("M6") {
            over_start = false;
            continue;
        }
        if l.starts_with("G53") {
            continue;
        }
        if l.contains('X') || l.contains('Y') {
            over_start = true;
        } else if l.contains('Z') {
            assert!(over_start, "Z move before any X/Y move: {l}\n{}", gcode.lines().take(25).collect::<Vec<_>>().join("\n"));
        }
    }
}
