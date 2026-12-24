//! Drawings that are broken, hostile or just unusual: they must come in right, or fail with a
//! reason. Never crash, never hang, never quietly bring in the wrong shape.

use gantry_cam::edit::{boolean, Op};
use gantry_cam::geom::{as_region, Poly};
use gantry_cam::job::Shape;
use gantry_cam::{dxf, step, svg, text};
use std::sync::mpsc;
use std::time::Duration;

/// Run `f` and give up after a few seconds, so a hang shows as a failed test.
fn soon<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| panic!("{what}: hung or crashed"))
}

fn dxf_file(units: i32, ents: &str) -> String {
    format!("0\nSECTION\n2\nHEADER\n9\n$INSUNITS\n70\n{units}\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n{ents}0\nENDSEC\n0\nEOF\n")
}

/// One DXF item from its code/value pairs.
fn item(kind: &str, codes: &[(i32, &str)]) -> String {
    let mut s = format!("0\n{kind}\n8\n0\n");
    for (c, v) in codes {
        s += &format!("{c}\n{v}\n");
    }
    s
}

fn line(a: [f64; 2], b: [f64; 2]) -> String {
    item("LINE", &[(10, &a[0].to_string()), (20, &a[1].to_string()), (11, &b[0].to_string()), (21, &b[1].to_string())])
}

fn read_dxf(what: &str, text: String) -> (Vec<Shape>, Vec<String>) {
    soon(what, move || dxf::read(&text)).unwrap_or_else(|e| panic!("{what}: {e}"))
}

fn area(s: &Shape) -> f64 {
    let polys: Vec<Poly> = s.polys.iter().map(|p| Poly { pts: p.pts.clone(), closed: p.closed }).collect();
    as_region(&polys).iter().map(|p| p.area()).sum()
}

fn all_finite(shapes: &[Shape]) -> bool {
    shapes.iter().flat_map(|s| &s.polys).flat_map(|p| &p.pts).all(|q| q[0].is_finite() && q[1].is_finite())
}

// ---------------------------------------------------------------- DXF

#[test]
fn dxf_angles_and_curves_that_make_no_sense() {
    let bad = [
        ("an arc that starts at a huge angle", item("ARC", &[(10, "5"), (20, "5"), (40, "2"), (50, "1e300"), (51, "0")])),
        ("an arc from infinity", item("ARC", &[(10, "5"), (20, "5"), (40, "2"), (50, "inf"), (51, "90")])),
        ("an arc with no radius", item("ARC", &[(10, "5"), (20, "5"), (40, "0"), (50, "0"), (51, "90")])),
        ("an ellipse that starts at a huge angle", item("ELLIPSE", &[(10, "5"), (20, "5"), (11, "3"), (21, "0"), (40, "0.5"), (41, "1e300"), (42, "1")])),
        ("a curve with fewer points than it needs", item("SPLINE", &[(71, "3"), (40, "0"), (40, "0"), (40, "0"), (40, "1"), (40, "1"), (40, "1"), (10, "0"), (20, "0"), (10, "5"), (20, "5")])),
        ("a curve of a silly degree", item("SPLINE", &[(71, "-4"), (40, "0"), (40, "1"), (10, "0"), (20, "0"), (10, "5"), (20, "5")])),
        ("points that aren't numbers", item("LINE", &[(10, "nan"), (20, "0"), (11, "inf"), (21, "5")])),
        ("a polyline with a bad corner", item("LWPOLYLINE", &[(70, "1"), (10, "0"), (20, "0"), (10, "nan"), (20, "0"), (10, "9"), (20, "9"), (42, "nan"), (10, "0"), (20, "9")])),
    ];
    for (what, e) in bad {
        let (shapes, _) = read_dxf(what, dxf_file(4, &(e + &line([0.0, 0.0], [50.0, 0.0]))));
        assert!(all_finite(&shapes), "{what}: {shapes:?}");
        assert!(shapes.iter().any(|s| s.polys[0].pts.iter().any(|p| p[0] == 50.0)), "{what}: the good line came in too");
    }
}

/// CAD programs write a mirrored arc, circle or polyline with its "up" turned over (code 230 is
/// -1) and its X the other way round. Read as it stands, it lands on the wrong side of zero.
#[test]
fn dxf_mirrored_parts_land_where_they_were_drawn() {
    // A 40 x 10 slot: two lines and two half circles, the right-hand one mirrored.
    let left = item("ARC", &[(10, "0"), (20, "0"), (40, "5"), (50, "90"), (51, "270")]);
    let right = item("ARC", &[(10, "-40"), (20, "0"), (40, "5"), (50, "90"), (51, "270"), (210, "0"), (220, "0"), (230, "-1")]);
    let (s, notes) = read_dxf("a slot", dxf_file(4, &(line([0.0, 5.0], [40.0, 5.0]) + &right + &line([40.0, -5.0], [0.0, -5.0]) + &left)));
    assert_eq!(s.len(), 1, "one closed outline: {notes:?}");
    assert!(s[0].polys[0].closed);
    assert!((area(&s[0]) - (400.0 + std::f64::consts::PI * 25.0)).abs() < 0.5, "{}", area(&s[0]));

    let (s, _) = read_dxf("a mirrored polyline", dxf_file(4, &item("LWPOLYLINE", &[(70, "1"), (230, "-1"), (10, "-10"), (20, "0"), (42, "1"), (10, "-30"), (20, "0"), (42, "1")])));
    let xs: Vec<f64> = s[0].polys[0].pts.iter().map(|p| p[0]).collect();
    let (lo, hi) = (xs.iter().cloned().fold(f64::MAX, f64::min), xs.iter().cloned().fold(f64::MIN, f64::max));
    assert!((lo - 10.0).abs() < 0.02 && (hi - 30.0).abs() < 0.02, "{lo}..{hi}");

    // A quarter of an ellipse seen from below turns the other way.
    let (s, _) = read_dxf("a mirrored ellipse", dxf_file(4, &item("ELLIPSE", &[(10, "0"), (20, "0"), (11, "10"), (21, "0"), (230, "-1"), (40, "0.5"), (41, "0"), (42, "1.5707963267948966")])));
    let end = *s[0].polys[0].pts.last().unwrap();
    assert!((end[0]).abs() < 1e-6 && (end[1] + 5.0).abs() < 1e-6, "{end:?}");

    // Drawn standing up on edge: there's no flat outline in it.
    let (s, notes) = read_dxf("a tilted circle", dxf_file(4, &(item("CIRCLE", &[(10, "0"), (20, "0"), (40, "5"), (210, "0"), (220, "1"), (230, "0")]) + &line([0.0, 0.0], [5.0, 0.0]))));
    assert_eq!(s.len(), 1);
    assert!(notes.iter().any(|n| n.contains("tilted")), "{notes:?}");
}

/// Lines drawn twice, one on top of the other, are common in DXF files. Joined up they used to
/// fold into loops with no area, leaving the real outline open.
#[test]
fn dxf_lines_drawn_twice_count_once() {
    let sq = |d: f64| line([d, d], [10.0 + d, d]) + &line([10.0 + d, d], [10.0 + d, 10.0 + d]) + &line([10.0 + d, 10.0 + d], [d, 10.0 + d]) + &line([d, 10.0 + d], [d, d]);
    // The second time round, half of them run backwards.
    let twice = line([0.0, 0.0], [10.0, 0.0]) + &line([10.0, 10.0], [10.0, 0.0]) + &line([10.0, 10.0], [0.0, 10.0]) + &line([0.0, 0.0], [0.0, 10.0]);
    let circle = item("CIRCLE", &[(10, "50"), (20, "50"), (40, "4")]);
    let (s, notes) = read_dxf("a square and a circle drawn twice", dxf_file(4, &(sq(0.0) + &circle + &twice + &circle)));
    assert_eq!(s.len(), 2, "{:?}", s.iter().map(|s| &s.name).collect::<Vec<_>>());
    assert!(s.iter().all(|s| s.polys[0].closed));
    assert!(s.iter().any(|s| (area(s) - 100.0).abs() < 1e-6), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("5 item(s) were drawn twice")), "{notes:?}");
    // Two squares near each other are two squares.
    assert_eq!(read_dxf("two squares", dxf_file(4, &(sq(0.0) + &sq(0.5)))).0.len(), 2);
}

#[test]
fn dxf_many_loose_lines_are_joined_quickly() {
    // 10,000 little squares, all their first sides first: no two neighbours in the file meet.
    let n = 100;
    let mut t = String::new();
    for side in 0..4 {
        for i in 0..n * n {
            let (x, y) = ((i % n) as f64 * 10.0, (i / n) as f64 * 10.0);
            let c = [[x, y], [x + 5.0, y], [x + 5.0, y + 5.0], [x, y + 5.0]];
            t += &line(c[side], c[(side + 1) % 4]);
        }
    }
    let t0 = std::time::Instant::now();
    let (s, _) = read_dxf("40,000 lines", dxf_file(4, &t));
    assert_eq!(s.len(), n * n);
    assert!(s.iter().all(|s| s.polys[0].closed && s.polys[0].pts.len() == 4));
    assert!(t0.elapsed() < Duration::from_secs(5), "took {:?}", t0.elapsed());
}

#[test]
fn dxf_items_that_are_not_part_of_the_drawing_are_left_out() {
    let sheet = item("LINE", &[(67, "1"), (10, "0"), (20, "0"), (11, "9"), (21, "9")]);
    let mesh = item("POLYLINE", &[(70, "16")]) + &item("VERTEX", &[(10, "1"), (20, "1")]) + &item("VERTEX", &[(10, "2"), (20, "2")]) + &item("SEQEND", &[]);
    // A smoothed polyline keeps the corners it was smoothed from (flag 16): they aren't on it.
    let smooth = item("POLYLINE", &[(70, "4")])
        + &item("VERTEX", &[(70, "16"), (10, "0"), (20, "100")])
        + &item("VERTEX", &[(70, "8"), (10, "0"), (20, "20")])
        + &item("VERTEX", &[(70, "8"), (10, "5"), (20, "22")])
        + &item("VERTEX", &[(70, "8"), (10, "10"), (20, "20")])
        + &item("SEQEND", &[]);
    let (s, notes) = read_dxf("a drawing with extras", dxf_file(4, &(sheet + &mesh + &smooth)));
    assert_eq!(s.len(), 1, "{s:?}");
    assert_eq!(s[0].polys[0].pts, vec![[0.0, 20.0], [5.0, 22.0], [10.0, 20.0]]);
    assert!(notes.iter().any(|n| n.contains("layout sheet")) && notes.iter().any(|n| n.contains("mesh")), "{notes:?}");
}

#[test]
fn dxf_units_and_the_wrong_kind_of_file() {
    let l = line([0.0, 0.0], [1.0, 0.0]);
    for (code, mm) in [(1, 25.4), (4, 1.0), (5, 10.0), (6, 1000.0), (9, 0.0254), (10, 914.4), (13, 0.001), (14, 100.0)] {
        let (s, _) = read_dxf("units", dxf_file(code, &(l.clone() + &line([0.0, 0.0], [0.0, 100.0]))));
        let long = s.iter().flat_map(|s| &s.polys[0].pts).map(|p| p[1]).fold(0.0, f64::max);
        assert!((long - 100.0 * mm).abs() < 1e-6, "code {code}: {long}");
    }
    let e = dxf::read("AutoCAD Binary DXF\r\n\u{1a}\0junk").unwrap_err();
    assert!(e.contains("binary") && e.contains("ASCII"), "{e}");
    assert!(dxf::read("").is_err());
}

/// Some programs store only the points a curve runs through. Straight lines between them would
/// cut a visibly different part.
#[test]
fn dxf_a_curve_given_by_its_points_stays_round() {
    let mut codes: Vec<(i32, String)> = vec![(70, "0".into()), (71, "3".into()), (74, "9".into())];
    for k in 0..9 {
        let a = std::f64::consts::PI * k as f64 / 8.0;
        codes.push((11, (20.0 * a.cos()).to_string()));
        codes.push((21, (20.0 * a.sin()).to_string()));
    }
    let codes: Vec<(i32, &str)> = codes.iter().map(|(c, v)| (*c, v.as_str())).collect();
    let (s, _) = read_dxf("a half circle given by nine points", dxf_file(4, &item("SPLINE", &codes)));
    let worst = s[0].polys[0].pts.iter().map(|p| (p[0].hypot(p[1]) - 20.0).abs()).fold(0.0, f64::max);
    assert!(s[0].polys[0].pts.len() > 40 && worst < 0.12, "{worst} mm off with {} points", s[0].polys[0].pts.len());
}

// ---------------------------------------------------------------- STEP

/// A 100 x 60 x 12 mm plate from flat faces. `extra` goes in as more lines of data.
fn plate(extra: &str) -> String {
    let mut s = String::from("ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''),'2;1');\nENDSEC;\nDATA;\n");
    s += "#900=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));\n#901=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#900))REPRESENTATION_CONTEXT('',''));\n";
    let mut n = 0;
    let mut e = |s: &mut String, body: String| {
        n += 1;
        *s += &format!("#{n}={body};\n");
        n
    };
    for (z, sense) in [(0.0, ".F."), (12.0, ".T.")] {
        let c = [[0.0, 0.0], [100.0, 0.0], [100.0, 60.0], [0.0, 60.0]];
        let vs: Vec<usize> = c.iter().map(|p| { let a = e(&mut s, format!("CARTESIAN_POINT('',({:?},{:?},{z:?}))", p[0], p[1])); e(&mut s, format!("VERTEX_POINT('',#{a})")) }).collect();
        let mut oes = vec![];
        for i in 0..4 {
            let l = e(&mut s, "LINE('',#1,#1)".into());
            let ec = e(&mut s, format!("EDGE_CURVE('',#{},#{},#{l},.T.)", vs[i], vs[(i + 1) % 4]));
            oes.push(format!("#{}", e(&mut s, format!("ORIENTED_EDGE('',*,*,#{ec},.T.)"))));
        }
        let lp = e(&mut s, format!("EDGE_LOOP('',({}))", oes.join(",")));
        let b = e(&mut s, format!("FACE_OUTER_BOUND('',#{lp},.T.)"));
        let o = e(&mut s, format!("CARTESIAN_POINT('',(0.,0.,{z:?}))"));
        let d = e(&mut s, "DIRECTION('',(0.,0.,1.))".into());
        let x = e(&mut s, "DIRECTION('',(1.,0.,0.))".into());
        let f = e(&mut s, format!("AXIS2_PLACEMENT_3D('',#{o},#{d},#{x})"));
        let p = e(&mut s, format!("PLANE('',#{f})"));
        e(&mut s, format!("ADVANCED_FACE('',(#{b}),#{p},{sense})"));
    }
    s += extra;
    s + "ENDSEC;\nEND-ISO-10303-21;\n"
}

/// Files from Fusion and others carry a second length unit, for the density (kg per cubic
/// metre). Which of the two was used for the part depended on luck: it came in 1000 times too
/// big now and then.
#[test]
fn step_units_come_from_the_shape_not_from_the_density() {
    let density = "#950=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT($,.METRE.));\n#951=DERIVED_UNIT_ELEMENT(#950,-3.);\n#952=DERIVED_UNIT((#951));\n";
    for _ in 0..40 {
        let p = step::read(&plate(density), None).unwrap();
        assert!((p.size[0] - 100.0).abs() < 1e-6, "{:?}", p.size);
    }
    // An inch part: its inch is defined from the millimetre, so both are in the file.
    let inch = plate("").replace("#900=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));", "#899=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));\n#898=LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#899);\n#900=(CONVERSION_BASED_UNIT('INCH',#898)LENGTH_UNIT()NAMED_UNIT(#897));");
    for _ in 0..40 {
        let p = step::read(&inch, None).unwrap();
        assert!((p.size[0] - 2540.0).abs() < 1e-6, "{:?}", p.size);
    }
}

#[test]
fn step_files_cut_short_or_damaged_fail_with_a_reason() {
    let good = plate("#800=B_SPLINE_CURVE_WITH_KNOTS('',2,(#1,#1,#1),.UNSPECIFIED.,.F.,.F.,(3,3),(0.,1.),.UNSPECIFIED.);\n");
    assert!(step::read(&good, None).is_ok());
    // Cut off anywhere: an answer every time.
    for cut in 0..good.len() {
        let t = good[..cut].to_string();
        let _ = step::read(&t, None);
        let _ = step::paint(&t, None);
    }
    // One character lost or changed anywhere.
    for at in 0..good.len() {
        for with in ["", "(", ")", "'", "#", ",", "9", "e", "*", "/*"] {
            let t = format!("{}{with}{}", &good[..at], &good[at + 1..]);
            let _ = step::read(&t, None);
        }
    }
}

#[test]
fn step_nested_far_too_deep() {
    let deep = |open: &str| plate(&format!("#800=CARTESIAN_POINT('',{}", open.repeat(300_000)));
    for open in ["(", "A("] {
        let t = deep(open);
        let e = soon("nested brackets", move || step::read(&t, None).err());
        assert!(e.unwrap_or_default().contains("damaged"));
    }
}

#[test]
fn step_curves_that_make_no_sense() {
    let curve = |body: &str| {
        // The first edge of the plate runs along this curve instead of a line.
        plate(&format!("#800={body};\n")).replacen("LINE('',#1,#1)", "SURFACE_CURVE('',#800,(),.CURVE_3D.)", 1)
    };
    for (what, body) in [
        ("a knot repeated a million billion times", "B_SPLINE_CURVE_WITH_KNOTS('',1,(#1,#3),.U.,.F.,.F.,(1000000000000000,2),(0.,1.),.U.)"),
        ("fewer points than the curve needs", "B_SPLINE_CURVE_WITH_KNOTS('',3,(#1,#3),.U.,.F.,.F.,(3,3),(0.,1.),.U.)"),
        ("a silly degree", "B_SPLINE_CURVE_WITH_KNOTS('',99999999999,(#1,#3),.U.,.F.,.F.,(2,2),(0.,1.),.U.)"),
        ("knots that aren't numbers", "B_SPLINE_CURVE_WITH_KNOTS('',1,(#1,#3),.U.,.F.,.F.,(2,2),(1E999,-1E999),.U.)"),
        ("a circle with no size", "CIRCLE('',#27,0.)"),
        ("a huge circle", "CIRCLE('',#27,1E300)"),
        ("a curve that points at itself", "SURFACE_CURVE('',#800,(),.CURVE_3D.)"),
    ] {
        let t = curve(body);
        let p = soon(what, move || step::read(&t, None)).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert!(all_finite(&p.shapes) && p.size.iter().all(|v| v.is_finite()), "{what}: {:?}", p.size);
    }
    // Points a file can't mean.
    let t = plate("").replacen("(100.0,0.0,0.0)", "(1E999,0.0,0.0)", 1);
    if let Ok(p) = soon("a point at infinity", move || step::read(&t, None)) {
        assert!(all_finite(&p.shapes));
    }
}

#[test]
fn step_an_assembly_says_its_parts_are_not_placed() {
    let two = plate("#810=MANIFOLD_SOLID_BREP('a',#1);\n#811=MANIFOLD_SOLID_BREP('b',#1);\n#812=ITEM_DEFINED_TRANSFORMATION('','',#1,#1);\n");
    let p = step::read(&two, None).unwrap();
    assert!(p.notes.iter().any(|n| n.contains("assembly")), "{:?}", p.notes);
}

// ---------------------------------------------------------------- SVG

/// A drawing can name pictures by path. Opening them is never needed to cut it, and on Windows
/// a path to another computer (\\server\share) hands that computer the user's sign-in.
#[cfg(unix)]
#[test]
fn svg_pictures_are_never_opened() {
    let pipe = std::env::temp_dir().join(format!("gantry-svg-{}.png", std::process::id()));
    let _ = std::fs::remove_file(&pipe);
    // Opening a pipe that nobody writes to waits for ever.
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let t = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"10mm\" height=\"10mm\"><image width=\"5\" height=\"5\" xlink:href=\"{}\"/><rect width=\"5\" height=\"5\"/></svg>", pipe.display());
    let r = soon("an SVG with a picture", move || svg::read(t.as_bytes()));
    let _ = std::fs::remove_file(&pipe);
    let (s, notes) = r.unwrap();
    assert_eq!(s.len(), 1);
    assert!(notes.iter().any(|n| n.contains("picture")), "{notes:?}");
}

#[test]
fn svg_says_what_it_left_out_and_how_it_read_the_size() {
    let mm = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="50mm" viewBox="0 0 100 50"><rect width="5" height="5"/><text x="1" y="9">Hello</text></svg>"#;
    let (s, notes) = svg::read(mm.as_bytes()).unwrap();
    assert_eq!(s.len(), 1);
    assert!(notes.iter().any(|n| n.contains("text")), "{notes:?}");
    assert!(!notes.iter().any(|n| n.contains("96")), "{notes:?}");
    // Illustrator writes sizes in points and calls them pixels: 72 to the inch, not 96.
    let px = r#"<svg xmlns="http://www.w3.org/2000/svg" width="96px" height="96" viewBox="0 0 96 96"><rect width="96" height="96"/></svg>"#;
    let (s, notes) = svg::read(px.as_bytes()).unwrap();
    assert!((s[0].polys[0].pts.iter().map(|p| p[0]).fold(0.0, f64::max) - 25.4).abs() < 1e-3);
    assert!(notes.iter().any(|n| n.contains("96")), "{notes:?}");
    // A shape the size of a galaxy would take gigabytes to draw finely.
    let big = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10mm" height="10mm"><circle r="1e30"/><rect width="5" height="5"/></svg>"#;
    let (s, notes) = svg::read(big.as_bytes()).unwrap();
    assert_eq!(s.len(), 1);
    assert!(notes.iter().any(|n| n.contains("kilometers")), "{notes:?}");
    // Broken ones.
    for t in ["", "<svg", "<svg xmlns=\"http://www.w3.org/2000/svg\"/>", "<html/>", "\u{0}\u{1}"] {
        let _ = svg::read(t.as_bytes());
    }
}

// ---------------------------------------------------------------- weld, subtract, overlap

fn sq(x: f64, y: f64, s: f64) -> Poly {
    Poly { pts: vec![[x, y], [x + s, y], [x + s, y + s], [x, y + s]], closed: true }
}

fn total(v: &[Poly]) -> f64 {
    as_region(v).iter().map(|p| p.area()).sum()
}

#[test]
fn shapes_with_holes_keep_them_when_combined() {
    // A frame: 10 x 10 outside, 4 x 4 hole.
    let frame = || vec![sq(5.0, 5.0, 10.0), sq(8.0, 8.0, 4.0)];
    let plate = || vec![sq(0.0, 0.0, 20.0)];
    // Cut the frame out of a plate: the middle stays standing.
    let r = boolean(&[plate(), frame()], Op::Subtract).unwrap();
    assert!((total(&r) - (400.0 - 84.0)).abs() < 1e-3, "{}", total(&r));
    // What a plate and a frame share is the frame.
    let r = boolean(&[plate(), frame()], Op::Overlap).unwrap();
    assert!((total(&r) - 84.0).abs() < 1e-3, "{}", total(&r));
    // A frame welded to a plate that covers its hole has no hole left.
    let r = boolean(&[frame(), plate()], Op::Weld).unwrap();
    assert!((total(&r) - 400.0).abs() < 1e-3, "{}", total(&r));
    // A plug smaller than the hole stands inside it.
    let r = boolean(&[frame(), vec![sq(9.0, 9.0, 2.0)]], Op::Weld).unwrap();
    assert!((total(&r) - 88.0).abs() < 1e-3, "{}", total(&r));
    // Cutting a frame by a bar gives two halves, each without the hole.
    let bar = vec![Poly { pts: vec![[9.0, 0.0], [11.0, 0.0], [11.0, 20.0], [9.0, 20.0]], closed: true }];
    let r = boolean(&[frame(), bar], Op::Subtract).unwrap();
    assert!((total(&r) - (84.0 - 12.0)).abs() < 1e-3, "{}", total(&r));
    assert_eq!(boolean(&[plate(), vec![sq(-5.0, -5.0, 50.0)]], Op::Subtract).unwrap_err(), "Nothing is left.");
    assert_eq!(boolean(&[plate(), vec![sq(90.0, 90.0, 5.0)]], Op::Overlap).unwrap_err(), "Those shapes don't overlap.");
}

// ---------------------------------------------------------------- text

#[test]
fn text_only_opens_fonts_that_are_installed() {
    let spec = |path: &'static str, text: &'static str, height: f64| text::TextSpec { text, font_path: path, font_index: 0, height, spacing: 0.0, line_gap: 1.4, align: text::Align::Left, at: [0.0, 0.0] };
    let e = text::outline(&spec("/etc/passwd", "Hi", 10.0)).unwrap_err();
    assert!(e.contains("isn't installed"), "{e}");
    let Some(f) = text::fonts().first() else { return };
    let path: &'static str = Box::leak(f.path.clone().into_boxed_str());
    for h in [0.0, -5.0, f64::NAN, f64::INFINITY, 1e12] {
        assert!(text::outline(&spec(path, "Hi", h)).is_err(), "letters {h} mm high");
    }
    let long: &'static str = Box::leak("a".repeat(200_000).into_boxed_str());
    assert!(text::outline(&spec(path, long, 10.0)).unwrap_err().contains("too long"));
}
