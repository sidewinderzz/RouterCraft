//! Jobs with numbers that can't be right, and bits that share a number: nothing may hang, cut
//! with the wrong bit, or come out as a file that quietly does something else.

use gantry_cam::job::{generate, Job, Shape, ShapePoly};
use serde_json::{json, Value};

fn square(id: &str, x: f64, y: f64, s: f64) -> Shape {
    Shape { id: id.into(), name: id.into(), polys: vec![ShapePoly { pts: vec![[x, y], [x + s, y], [x + s, y + s], [x, y + s]], closed: true }], ..Default::default() }
}

fn flat(number: i64, name: &str, dia: f64) -> Value {
    json!({"number": number, "name": name, "diameter": dia, "type": 0, "angle": 0})
}

fn ball(number: i64, name: &str, dia: f64) -> Value {
    json!({"number": number, "name": name, "diameter": dia, "type": 1, "angle": 0})
}

/// A job on 19.05 mm stock with one 60 mm square "a" and the given toolpaths.
fn job(ops: Vec<Value>) -> Job {
    let mut j = Job::from_shapes("t.dxf", "dxf", vec![square("a", 0.0, 0.0, 60.0)], vec![]).unwrap();
    j.stock.thickness = 19.05;
    j.ops = ops;
    j
}

/// A pocket 6 mm deep with the given changes.
fn pocket(name: &str, tool: Value, change: Value) -> Value {
    let mut o = json!({"id": name, "type": "pocket", "name": name, "enabled": true, "shapes": ["a"], "tool": tool, "speeds": {"feedrate": 1500, "plungerate": 300, "rpm": 18000}, "start_depth": 0, "end_depth": 6, "stepdown": 1.5, "stepover": 2.5, "stock_to_leave": 0});
    for (k, v) in change.as_object().unwrap() {
        o[k] = v.clone();
    }
    o
}

fn changes(g: &str) -> Vec<&str> {
    g.lines().filter(|l| l.contains("M6")).collect()
}

fn depths(g: &str) -> Vec<f64> {
    let mut z: Vec<f64> = g
        .lines()
        .filter(|l| !l.starts_with('(') && !l.contains("G53"))
        .filter_map(|l| l.split_once('Z'))
        .filter_map(|(_, r)| r.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect::<String>().parse().ok())
        .filter(|z| *z < 0.0)
        .collect();
    z.sort_by(|a: &f64, b| b.total_cmp(a));
    z.dedup();
    z
}

#[test]
fn two_bits_with_one_number_still_get_a_bit_change() {
    // Bits somebody added themselves often have no number: both are 0.
    let j = job(vec![pocket("Rough", flat(0, "1/4 flat", 6.35), json!({})), pocket("Detail", flat(0, "1/16 flat", 1.5875), json!({"stepover": 0.6}))]);
    let out = generate(&j).unwrap();
    assert!(out.toolpaths.iter().all(|t| t.status == "made"), "{:?}", out.toolpaths);
    assert_eq!(changes(&out.gcode), ["T0 M6", "T1 M6"]);
    assert!(out.gcode.contains("(Tool 1: 1/16 flat 1.587 mm flat end mill)") || out.gcode.contains("(Tool 1: 1/16 flat 1.588 mm flat end mill)"), "{}", out.gcode);
    assert!(out.warnings.iter().any(|w| w.contains("1/16 flat") && w.contains("T1")), "{:?}", out.warnings);
    // The same shape of bit in another kind is another bit too, and a number already used by a
    // third one isn't given out again.
    let j = job(vec![
        pocket("A", flat(7, "flat", 3.175), json!({"stepover": 1.2})),
        pocket("B", ball(7, "ball", 3.175), json!({"stepover": 1.2})),
        pocket("C", flat(1, "one", 6.35), json!({})),
        pocket("D", flat(7, "flat", 3.175), json!({"stepover": 1.2})),
        pocket("E", ball(7, "ball", 3.175), json!({"stepover": 1.2})),
    ]);
    assert_eq!(changes(&generate(&j).unwrap().gcode), ["T7 M6", "T2 M6", "T1 M6", "T7 M6", "T2 M6"]);
    // One bit is one bit, whatever its toolpaths call it.
    let j = job(vec![pocket("A", flat(201, "#201", 6.35), json!({})), pocket("B", flat(201, "1/4 upcut", 6.35), json!({}))]);
    let out = generate(&j).unwrap();
    assert_eq!(changes(&out.gcode), ["T201 M6"]);
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
}

#[test]
fn no_depth_per_pass_is_not_one_pass() {
    // 6 mm deep with a 1/4 in bit and no depth per pass set: it used to go in one bite.
    for unset in [json!({"stepdown": 0}), json!({"stepdown": null}), json!({"stepdown": "nan"}), json!({"stepdown": -2})] {
        for kind in ["pocket", "contour", "cutout"] {
            let mut op = pocket("P", flat(201, "#201", 6.35), unset.clone());
            op["type"] = json!(kind);
            op["ofset_dir"] = json!(-1);
            op["cut_depth"] = json!(6);
            let out = generate(&job(vec![op])).unwrap();
            let z = depths(&out.gcode);
            assert!(z.len() >= 4 && z[0] >= -2.0, "{kind} {unset}: {z:?}");
            assert_eq!(*z.last().unwrap(), -6.0);
            assert!(out.warnings.iter().any(|w| w.contains("depth per pass")), "{kind} {unset}: {:?}", out.warnings);
        }
    }
    // A wide flattening bit doesn't get half its width as a bite either.
    let out = generate(&job(vec![pocket("P", flat(45522, "1 in", 25.4), json!({"stepdown": 0, "stepover": 10}))])).unwrap();
    assert!(depths(&out.gcode)[0] >= -2.0, "{:?}", depths(&out.gcode));
    // Set is set.
    let out = generate(&job(vec![pocket("P", flat(201, "#201", 6.35), json!({"stepdown": 6}))])).unwrap();
    assert_eq!(depths(&out.gcode), [-6.0]);
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
}

#[test]
fn numbers_that_cannot_be_right_fail_with_a_reason() {
    let sp = |f: f64, p: f64| json!({"speeds": {"feedrate": f, "plungerate": p, "rpm": 18000}});
    let bit = || flat(201, "#201", 6.35);
    let cases: Vec<(&str, Value, &str)> = vec![
        ("no diameter", pocket("P", flat(0, "new bit", 0.0), json!({})), "diameter"),
        ("negative diameter", pocket("P", flat(0, "new bit", -3.0), json!({})), "diameter"),
        ("no bit", pocket("P", Value::Null, json!({})), "bit"),
        ("no feed", pocket("P", bit(), sp(0.0, 300.0)), "feed"),
        ("no plunge", pocket("P", bit(), sp(1500.0, 0.0)), "plunge"),
        ("nothing to cut", pocket("P", bit(), json!({"end_depth": 0})), "depth"),
        ("upside down", pocket("P", bit(), json!({"start_depth": 6, "end_depth": 2})), "depth"),
        ("a mile deep", pocket("P", bit(), json!({"end_depth": 1.0e9})), "depth"),
        ("a hair per pass", pocket("P", bit(), json!({"end_depth": 500, "stepdown": 0.02})), "per pass"),
    ];
    // Too far off the wall, or a bit that fits nowhere: said, not "made" with nothing in it.
    for (kind, change, word) in [
        ("contour", json!({"stock_to_leave": 1.0e9, "ofset_dir": -1}), "off the wall"),
        ("pocket", json!({"stock_to_leave": 1.0e9}), "off the wall"),
        ("contour", json!({"ofset_dir": 1, "tool": flat(3, "3 in", 76.2)}), "too big"),
        ("pocket", json!({"tool": flat(3, "3 in", 76.2)}), "doesn't fit"),
    ] {
        let mut op = pocket("P", bit(), change.clone());
        op["type"] = json!(kind);
        let r = &generate(&job(vec![op])).unwrap().toolpaths[0];
        assert!(r.status == "failed" && r.note.contains(word), "{kind} {change}: {r:?}");
    }
    for (what, op, word) in cases {
        for kind in ["pocket", "contour", "cutout", "drill"] {
            let mut op = op.clone();
            op["type"] = json!(kind);
            if kind == "cutout" {
                op["cut_depth"] = op["end_depth"].clone();
            }
            let out = generate(&job(vec![op])).unwrap();
            let r = &out.toolpaths[0];
            assert_eq!(r.status, "failed", "{what}, {kind}: {r:?}");
            assert!(r.note.contains(word), "{what}, {kind}: {}", r.note);
            assert!(!out.gcode.contains("M6") && !out.gcode.contains("M3") && depths(&out.gcode).is_empty(), "{what}, {kind}: {}", out.gcode);
        }
    }
}

#[test]
fn a_shape_far_outside_the_world_is_left_out() {
    let mut j = job(vec![pocket("P", flat(201, "#201", 6.35), json!({"shapes": ["a", "far"]}))]);
    j.shapes.push(square("far", 1.0e300, 0.0, 1.0e299));
    let out = generate(&j).unwrap();
    assert_eq!(out.toolpaths[0].status, "made", "{:?}", out.toolpaths);
    assert!(out.warnings.iter().any(|w| w.contains("left out")), "{:?}", out.warnings);
    // A made-up number of tabs doesn't fill the memory.
    let mut op = pocket("C", flat(201, "#201", 6.35), json!({"tab_count": 1.0e12, "tab_height": 3, "tab_width": 6, "end_depth": 19.05, "ofset_dir": -1}));
    op["type"] = json!("contour");
    assert_eq!(generate(&job(vec![op])).unwrap().toolpaths[0].status, "made");
}

#[test]
fn a_name_cannot_write_g_code() {
    let name = "Pocket (left)\nG0 X9871 Y9872\r\nM3 S9873 (";
    let mut j = job(vec![pocket(name, flat(0, "bit (new)\nG0 X9874", 6.35), json!({}))]);
    j.name = "job (1)\nG0 X9875.nc".into();
    j.material = "Oak)\nG0 X9876".into();
    let out = generate(&j).unwrap();
    for l in out.gcode.lines() {
        assert!(!l.contains("987") || (l.starts_with('(') && l.ends_with(')')), "{l}");
        // One pair of brackets a comment: a second one inside ends it early on a real controller.
        if l.starts_with('(') {
            assert!(l.matches('(').count() == 1 && l.matches(')').count() == 1 && l.ends_with(')'), "{l}");
        }
    }
}

#[test]
fn a_cut_through_the_table_is_pointed_out() {
    let over = |d: f64| {
        let mut op = pocket("Out", flat(201, "#201", 6.35), json!({"end_depth": d, "ofset_dir": -1}));
        op["type"] = json!("contour");
        generate(&job(vec![op])).unwrap().warnings
    };
    assert!(over(19.05 + 0.254).is_empty(), "the usual overcut is fine");
    let w = over(25.4);
    assert!(w.iter().any(|w| w.contains("6.35 mm") && w.contains("below the bottom of the stock")), "{w:?}");
}
