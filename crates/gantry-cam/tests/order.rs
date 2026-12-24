//! Cut order: separate pockets are each finished before the tool moves to the next one, and
//! loops and lines are taken nearest first, so the machine doesn't hop back and forth.

use gantry_cam::c2d::{Element, Project, Toolpath};
use gantry_cam::geom::Poly;
use serde_json::{json, Value};

fn rect(x0: f64, y0: f64, w: f64, h: f64) -> Poly {
    Poly { pts: vec![[x0, y0], [x0 + w, y0], [x0 + w, y0 + h], [x0, y0 + h]], closed: true }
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
    Project { width: 300.0, height: 200.0, thickness: 12.0, retract: 6.35, elements, toolpaths: vec![t], ..Default::default() }
}

fn endmill() -> Value {
    json!({"diameter": 6.35, "type": 0, "number": 201, "angle": 0})
}

/// Every move as (rapid?, x, y, z) at its end point. Arcs count as cutting moves to their end.
fn moves(g: &str) -> Vec<(bool, [f64; 3])> {
    let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
    let mut rapid = true;
    let mut out = vec![];
    for line in g.lines() {
        if line.starts_with('(') || line.starts_with("G53") {
            continue;
        }
        let b = line.as_bytes();
        let mut any = false;
        let mut i = 0;
        while i < b.len() {
            let c = b[i] as char;
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_digit() || b[j] == b'.' || b[j] == b'-') {
                j += 1;
            }
            let v: f64 = line[i + 1..j].parse().unwrap_or(0.0);
            match c {
                'G' if v == 0.0 => rapid = true,
                'G' if v == 1.0 || v == 2.0 || v == 3.0 => rapid = false,
                'X' => { x = v; any = true }
                'Y' => { y = v; any = true }
                'Z' => { z = v; any = true }
                _ => {}
            }
            i = j.max(i + 1);
        }
        if any {
            out.push((rapid, [x, y, z]));
        }
    }
    out
}

/// Sideways distance covered by rapids.
fn rapid_xy(g: &str) -> f64 {
    let m = moves(g);
    m.windows(2).filter(|w| w[1].0).map(|w| (w[1].1[0] - w[0].1[0]).hypot(w[1].1[1] - w[0].1[1])).sum()
}

/// The zone (from `zone`) of each cutting move below the top, with repeats squashed.
fn visits(g: &str, zone: impl Fn([f64; 3]) -> Option<usize>) -> Vec<usize> {
    let mut seq: Vec<usize> = vec![];
    let mut last = [f64::NAN, f64::NAN];
    for (rapid, p) in moves(g) {
        let moved = (p[0] - last[0]).hypot(p[1] - last[1]) > 1e-6 || last[0].is_nan();
        last = [p[0], p[1]];
        // Plunges don't count: only moves that go somewhere while cutting.
        if rapid || p[2] >= 0.0 || !moved {
            continue;
        }
        if let Some(z) = zone(p) {
            if seq.last() != Some(&z) {
                seq.push(z);
            }
        }
    }
    seq
}

#[test]
fn separate_pockets_are_finished_one_at_a_time() {
    // Four 40 mm squares in the corners of a 300 x 200 sheet, three levels and a finish pass.
    let sq = [(10.0, 10.0), (250.0, 10.0), (10.0, 150.0), (250.0, 150.0)];
    let shapes: Vec<(String, Poly)> = sq.iter().enumerate().map(|(i, &(x, y))| (format!("s{i}"), rect(x, y, 40.0, 40.0))).collect();
    let tp = json!({"type": "pocket", "elements": shapes.iter().map(|(id, _)| json!({"uuid": id})).collect::<Vec<_>>(), "start_depth": "0", "end_depth": "4.5",
        "stepdown": 1.5, "stepover": 2.5, "stock_to_leave": 0.5, "speeds": {"feedrate": 1500, "plungerate": 400, "rpm": 18000}, "tool": endmill()});
    let p = project(tp, shapes.iter().map(|(id, p)| (id.as_str(), p.clone())).collect());
    let out = gantry_cam::generate(&p, "t.c2d");
    assert_eq!(out.toolpaths[0].status, "made", "{:?}", out.toolpaths);
    let seq = visits(&out.gcode, |q| sq.iter().position(|&(x, y)| q[0] >= x && q[0] <= x + 40.0 && q[1] >= y && q[1] <= y + 40.0));
    assert_eq!(seq.len(), 4, "went back to a square it had left: {seq:?}");
    // The square nearest the start (the origin) goes first, then the one next to it.
    assert_eq!(seq[0], 0, "{seq:?}");
    assert!(seq[1] == 2 || seq[1] == 1, "{seq:?}");
    // Every square still gets cut to full depth with its wall finish pass.
    let m = moves(&out.gcode);
    for (i, &(x, y)) in sq.iter().enumerate() {
        let mine: Vec<[f64; 3]> = m.iter().filter(|(r, q)| !r && q[0] >= x && q[0] <= x + 40.0 && q[1] >= y && q[1] <= y + 40.0).map(|(_, q)| *q).collect();
        assert!(mine.iter().any(|q| (q[2] + 4.5).abs() < 1e-3), "square {i} not cut to depth");
        assert!(mine.iter().any(|q| (q[0] - (x + 3.175)).abs() < 0.02 && (q[2] + 4.5).abs() < 1e-3), "square {i} has no wall finish");
    }
}

#[test]
fn a_pocket_that_splits_finishes_one_branch_before_the_other() {
    // Two 40 mm squares joined by a 10 mm channel: after the first ring the rings split into
    // two branches. Each level should clear one branch, then the other, then the shared ring.
    let a = rect(10.0, 10.0, 40.0, 40.0);
    let b = rect(90.0, 10.0, 40.0, 40.0);
    let ch = rect(45.0, 25.0, 50.0, 10.0);
    let tp = json!({"type": "pocket", "elements": [{"uuid": "a"}, {"uuid": "b"}, {"uuid": "c"}], "start_depth": "0", "end_depth": "3",
        "stepdown": 1.5, "stepover": 2.5, "stock_to_leave": 0, "speeds": {"feedrate": 1500, "plungerate": 400, "rpm": 18000}, "tool": endmill()});
    let p = project(tp, vec![("a", a), ("b", b), ("c", ch)]);
    let out = gantry_cam::generate(&p, "t.c2d");
    assert_eq!(out.toolpaths[0].status, "made", "{:?}", out.toolpaths);
    for d in [1.5, 3.0] {
        let seq = visits(&out.gcode, |q| {
            if (q[2] + d).abs() > 1e-3 {
                None
            } else if q[0] < 50.0 {
                Some(0)
            } else if q[0] > 90.0 {
                Some(1)
            } else {
                None
            }
        });
        // One branch, the other branch, then the shared outer ring passes through both.
        assert!(seq.len() <= 4, "level {d}: hopped between the two halves {seq:?}");
    }
}

#[test]
fn grid_lines_go_back_and_forth() {
    // Ten 200 mm lines 10 mm apart, cut on the line: each line should start at the end nearest
    // to where the last one finished, not run back to the same side every time.
    let lines: Vec<(String, Poly)> = (0..10).map(|i| (format!("l{i}"), Poly { pts: vec![[20.0, 20.0 + 10.0 * i as f64], [220.0, 20.0 + 10.0 * i as f64]], closed: false })).collect();
    let tp = json!({"type": "contour", "elements": lines.iter().map(|(id, _)| json!({"uuid": id})).collect::<Vec<_>>(), "ofset_dir": 0, "start_depth": "0", "end_depth": "1",
        "stepdown": 1, "speeds": {"feedrate": 1500, "plungerate": 400, "rpm": 18000}, "tool": endmill()});
    let p = project(tp, lines.iter().map(|(id, p)| (id.as_str(), p.clone())).collect());
    let out = gantry_cam::generate(&p, "t.c2d");
    assert_eq!(out.toolpaths[0].status, "made", "{:?}", out.toolpaths);
    // From the origin to the first line (about 28 mm) plus 9 hops of 10 mm.
    let r = rapid_xy(&out.gcode);
    assert!(r < 28.3 + 9.0 * 10.0 + 1.0, "rapids {r:.0} mm");
}

#[test]
fn loops_are_taken_nearest_first() {
    // Squares listed far, near, middle: cut near, middle, far.
    let s = [rect(200.0, 10.0, 10.0, 10.0), rect(10.0, 10.0, 10.0, 10.0), rect(100.0, 10.0, 10.0, 10.0)];
    let tp = json!({"type": "contour", "elements": [{"uuid": "a"}, {"uuid": "b"}, {"uuid": "c"}], "ofset_dir": 0, "start_depth": "0", "end_depth": "1",
        "stepdown": 1, "speeds": {"feedrate": 1500, "plungerate": 400, "rpm": 18000}, "tool": endmill()});
    let p = project(tp, vec![("a", s[0].clone()), ("b", s[1].clone()), ("c", s[2].clone())]);
    let out = gantry_cam::generate(&p, "t.c2d");
    let seq = visits(&out.gcode, |q| Some((q[0] / 90.0) as usize));
    assert_eq!(seq, vec![0, 1, 2]);
}
