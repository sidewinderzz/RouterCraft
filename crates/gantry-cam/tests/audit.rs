//! Checks from a toolpath audit. Each one failed before its fix.

use gantry_cam::geom::{self, dist, Offsetter, Poly, P};
use gantry_cam::job::{generate, Job, Shape, ShapePoly, Stock};
use serde_json::{json, Value};

fn shape(id: &str, pts: Vec<P>) -> Shape {
    Shape { id: id.into(), name: id.into(), layer: String::new(), polys: vec![ShapePoly { pts, closed: true }], tabs: vec![], extra: Default::default() }
}

fn rect(id: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> Shape {
    shape(id, vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]])
}

fn job(shapes: Vec<Shape>, ops: Vec<Value>) -> Job {
    Job { name: "audit".into(), source: "gantry".into(), stock: Stock { width: 120.0, height: 120.0, thickness: 12.0, ..Default::default() }, material: String::new(), retract: 6.0, shapes, ops, notes: vec![], extra: Default::default() }
}

fn endmill() -> Value {
    json!({"number": 201, "name": "#201", "diameter": 6.35, "type": 0, "angle": 0})
}

fn vbit90() -> Value {
    json!({"number": 301, "name": "#301", "diameter": 12.7, "type": 2, "angle": 45})
}

const FEED: f64 = 1905.0;
const PLUNGE: f64 = 381.0;

fn speeds() -> Value {
    json!({"feedrate": FEED, "plungerate": PLUNGE, "rpm": 18000})
}

#[derive(Clone, Copy, Debug)]
struct Move {
    g: i32,
    from: [f64; 3],
    to: [f64; 3],
    feed: f64,
}

/// Every move of a program (arcs as their chord), from the first move with a known position.
fn moves(gcode: &str) -> Vec<Move> {
    let (mut pos, mut g, mut feed) = ([0.0, 0.0, 100.0], 0, 0.0);
    let mut out = vec![];
    for raw in gcode.lines() {
        let line = raw.split('(').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let b: Vec<char> = line.chars().collect();
        let mut words = vec![];
        let mut i = 0;
        while i < b.len() {
            if b[i].is_ascii_alphabetic() {
                let mut j = i + 1;
                while j < b.len() && (b[j].is_ascii_digit() || b[j] == '.' || b[j] == '-') {
                    j += 1;
                }
                if let Ok(v) = b[i + 1..j].iter().collect::<String>().parse::<f64>() {
                    words.push((b[i], v));
                }
                i = j;
            } else {
                i += 1;
            }
        }
        if words.iter().any(|w| w.0 == 'G' && w.1 == 53.0) {
            pos[2] = 100.0;
            g = 0;
            continue;
        }
        let mut to = pos;
        let mut any = false;
        for (c, v) in words {
            match c {
                'G' if v <= 3.0 => g = v as i32,
                'X' => (to[0], any) = (v, true),
                'Y' => (to[1], any) = (v, true),
                'Z' => (to[2], any) = (v, true),
                'F' => feed = v,
                _ => {}
            }
        }
        if any {
            out.push(Move { g, from: pos, to, feed });
            pos = to;
        }
    }
    out
}

fn made(j: &Job) -> String {
    let out = generate(j).unwrap();
    assert!(out.toolpaths.iter().all(|t| t.status == "made"), "{:?}", out.toolpaths);
    out.gcode
}

/// Coming off a tab, and stepping down for a V-bit's wall pass, is a plunge: plunge rate.
#[test]
fn straight_down_is_always_at_the_plunge_rate() {
    let j = job(
        vec![rect("a", 10.0, 10.0, 90.0, 90.0)],
        vec![json!({"id": "c", "type": "contour", "name": "C", "enabled": true, "shapes": ["a"], "tool": endmill(), "speeds": speeds(), "start_depth": 0, "end_depth": 12.25, "stepdown": 3.0, "ofset_dir": -1, "finish_allowance": 0.5, "tab_count": 4, "tab_height": 3, "tab_width": 6, "tab_square": true})],
    );
    let g = made(&j);
    let down: Vec<Move> = moves(&g).into_iter().filter(|m| m.g == 1 && m.to[2] < m.from[2] - 0.05 && (m.to[0] - m.from[0]).hypot(m.to[1] - m.from[1]) < 0.01).collect();
    assert!(down.len() >= 16, "expected tab and level plunges, got {}", down.len());
    for m in &down {
        assert!(m.feed <= PLUNGE + 0.5, "plunge at F{} instead of F{PLUNGE}: {m:?}", m.feed);
    }
    // Tabs stand 3 mm on the bottom of the 12 mm stock, not on the bottom of the 12.25 mm cut.
    assert!(g.contains("Z-9\n"), "no move at tab height Z-9");
}

/// A cut that starts below the top is entered at the plunge rate from above the stock: nothing
/// says the stock above the start depth is already gone.
#[test]
fn no_rapid_goes_below_the_top_of_fresh_stock() {
    for op in [
        json!({"id": "c", "type": "contour", "name": "C", "enabled": true, "shapes": ["a"], "tool": endmill(), "speeds": speeds(), "start_depth": 5, "end_depth": 8, "stepdown": 3.0, "ofset_dir": -1}),
        json!({"id": "p", "type": "pocket", "name": "P", "enabled": true, "shapes": ["a"], "tool": endmill(), "speeds": speeds(), "start_depth": 5, "end_depth": 8, "stepdown": 3.0, "stepover": 2.5, "stock_to_leave": 0}),
        json!({"id": "d", "type": "drill", "name": "D", "enabled": true, "shapes": ["a"], "tool": endmill(), "speeds": speeds(), "start_depth": 5, "end_depth": 8, "stepdown": 3.0}),
        json!({"id": "v", "type": "vcarve", "name": "V", "enabled": true, "shapes": ["a"], "tool": vbit90(), "speeds": speeds(), "start_depth": 5, "end_depth": 0}),
    ] {
        let kind = op["type"].as_str().unwrap().to_string();
        let g = made(&job(vec![rect("a", 10.0, 10.0, 40.0, 30.0)], vec![op]));
        // The first time the tool goes below the top it must be feeding, not at rapid.
        let first = moves(&g).into_iter().find(|m| m.to[2] < -1e-6).unwrap();
        assert_eq!(first.g, 1, "{kind}: first move into the stock is a rapid: {first:?}");
        assert!(first.from[2] >= 0.99, "{kind}: {first:?}");
    }
}

/// With ramping on, the last pass carries on over the ramp so no wedge is left in the slot.
#[test]
fn ramped_contour_is_cut_to_depth_all_the_way_round() {
    let j = job(
        vec![rect("a", 10.0, 10.0, 90.0, 90.0)],
        vec![json!({"id": "c", "type": "contour", "name": "C", "enabled": true, "shapes": ["a"], "tool": endmill(), "speeds": speeds(), "start_depth": 0, "end_depth": 9.0, "stepdown": 3.0, "ofset_dir": 0, "enable_ramping": true, "ramp_angle": 10})],
    );
    let g = made(&j);
    // Length of the square's outline travelled at full depth: all of it (320 mm).
    let at_depth: f64 = moves(&g).iter().filter(|m| m.g >= 1 && (m.from[2] + 9.0).abs() < 1e-6 && (m.to[2] + 9.0).abs() < 1e-6).map(|m| (m.to[0] - m.from[0]).hypot(m.to[1] - m.from[1])).sum();
    assert!(at_depth > 319.9, "only {at_depth:.1} mm of the 320 mm outline was cut at full depth");
    // And the passes follow on from each other without lifting out.
    let lifts = moves(&g).iter().filter(|m| m.g == 0 && m.to[2] > m.from[2] && m.from[2] < 0.0).count();
    assert_eq!(lifts, 1, "the tool should stay down between passes");
}

/// A cutout does its inside loops before the outline that frees the part.
#[test]
fn cutout_cuts_holes_before_the_outline() {
    let j = job(
        vec![rect("out", 0.0, 0.0, 100.0, 80.0), rect("hole", 40.0, 30.0, 60.0, 50.0)],
        vec![json!({"id": "c", "type": "cutout", "name": "C", "enabled": true, "shapes": ["out", "hole"], "tool": endmill(), "speeds": speeds(), "start_depth": 0, "cut_depth": 12.0, "depth_per_pass": 6.0})],
    );
    let g = made(&j);
    let first = moves(&g).into_iter().find(|m| m.g == 1 && m.to[2] < -1.0).unwrap();
    assert!(first.to[0] > 40.0 && first.to[0] < 60.0 && first.to[1] > 30.0 && first.to[1] < 50.0, "first cut is not in the hole: {first:?}");
}

/// The tool's depth along a V-carve, sampled along every cutting move: (x, y, depth).
fn carve_samples(g: &str) -> Vec<[f64; 3]> {
    let mut out = vec![];
    for m in moves(g).iter().filter(|m| m.g == 1) {
        let len = (m.to[0] - m.from[0]).hypot(m.to[1] - m.from[1]);
        let n = (len / 0.2).ceil().max(1.0) as usize;
        for k in 0..=n {
            let t = k as f64 / n as f64;
            out.push([m.from[0] + (m.to[0] - m.from[0]) * t, m.from[1] + (m.to[1] - m.from[1]) * t, -(m.from[2] + (m.to[2] - m.from[2]) * t)]);
        }
    }
    out
}

fn wall(pts: &[P], p: P) -> f64 {
    (0..pts.len()).map(|i| dist(p, geom::closest_on_seg(p, pts[i], pts[(i + 1) % pts.len()]))).fold(f64::MAX, f64::min)
}

/// A long point (a star's tip) carved with a flat depth: along the tip's centre line the bit
/// must be as deep as the walls allow right up to where the flat depth takes over. It used to
/// rise in one straight line from the tip to the far end, leaving the tip uncut.
#[test]
fn vcarve_follows_the_walls_up_to_the_flat_depth() {
    let tri = vec![[5.0, 5.0], [85.0, 20.0], [5.0, 35.0]];
    let j = job(
        vec![shape("a", tri.clone())],
        vec![json!({"id": "v", "type": "vcarve", "name": "V", "enabled": true, "shapes": ["a"], "tool": vbit90(), "speeds": speeds(), "start_depth": 0, "end_depth": 3.0, "stepover": 0.5})],
    );
    let g = made(&j);
    let s = carve_samples(&g);
    // Points on the centre line (y = 20) between the tip and the middle.
    for x in [80.0, 75.0, 70.0, 65.0, 60.0, 50.0, 40.0] {
        let want = wall(&tri, [x, 20.0]).min(3.0);
        let got = s.iter().filter(|p| (p[0] - x).abs() < 0.15 && (p[1] - 20.0).abs() < 0.05).map(|p| p[2]).fold(0.0, f64::max);
        assert!((got - want).abs() < 0.06, "at x = {x}: carved {got:.2} mm deep, the walls allow {want:.2}");
    }
    // Never deeper than the walls allow (90° bit: depth = distance to the wall).
    for p in &s {
        if p[2] > 0.0 {
            assert!(p[2] <= wall(&tri, [p[0], p[1]]) + 0.03, "too deep at {p:?}");
        }
    }
}

/// Wide corners (a hexagon's 120°) are carved out to the tip like sharp ones.
#[test]
fn vcarve_reaches_wide_corners() {
    let hex: Vec<P> = (0..6).map(|k| { let a = 0.1 + std::f64::consts::TAU * k as f64 / 6.0; [30.0 + 6.0 * a.cos(), 30.0 + 6.0 * a.sin()] }).collect();
    let lines = gantry_cam::cam::centerlines(&geom::as_region(&[Poly { pts: hex.clone(), closed: true }])).unwrap();
    for v in &hex {
        let gap = lines.iter().flatten().map(|p| dist([p[0], p[1]], *v) - p[2]).fold(f64::MAX, f64::min);
        assert!(gap < 0.06, "corner {v:?}: the cut stops {gap:.2} mm short");
    }
    for p in lines.iter().flatten() {
        assert!(p[2] <= wall(&hex, [p[0], p[1]]) + 0.02);
    }
}

/// A serif "t" (DejaVu Serif Bold), 60 mm tall, drawn the way a font gives it (short lines round
/// the curves). The offset library returned a wrong loop or nothing for offsets between 6.15 and
/// 6.43 mm, which is where a 1/2 in 90° V-bit's flat-area walls go.
#[test]
fn offsets_of_a_letter_are_checked() {
    let pts: Vec<P> = serde_json::from_str(include_str!("data/letter_t.json")).unwrap();
    let region = geom::as_region(&[Poly { pts: pts.clone(), closed: true }]);
    let off = Offsetter::new(&region);
    let mut last = f64::MAX;
    for k in 0..=60 {
        let d = 6.0 + k as f64 * 0.01;
        let r = off.inward(d);
        let area: f64 = r.iter().map(|l| l.area()).sum();
        assert!(area > 30.0 && area < last + 1e-6, "offset {d:.2}: area {area:.2} (was {last:.2} one step before)");
        last = area;
        for l in &r {
            for p in &l.pts {
                assert!((wall(&pts, *p) - d).abs() < 0.08, "offset {d:.2}: a point of the result is {:.3} mm from the outline", wall(&pts, *p));
            }
        }
    }
    assert_eq!(geom::take_offset_trouble(), 0);
}

#[test]
fn overlapping_shapes_are_joined_but_nested_ones_are_not() {
    let sq = |x0: f64, y0: f64, s: f64| Poly { pts: vec![[x0, y0], [x0 + s, y0], [x0 + s, y0 + s], [x0, y0 + s]], closed: true };
    // Two squares sharing a corner patch: one outline, with the area of the union.
    let r = geom::joined_region(&[sq(0.0, 0.0, 10.0), sq(8.0, 8.0, 10.0)]);
    assert_eq!(r.len(), 1, "{r:?}");
    assert!((r[0].area() - 196.0).abs() < 1e-6, "{}", r[0].area());
    // The second square starts inside the first here: still joined, not treated as a hole.
    let r = geom::joined_region(&[sq(0.0, 0.0, 10.0), sq(9.0, 9.0, 10.0).reversed()]);
    assert_eq!(r.len(), 1);
    assert!((r[0].area() - 199.0).abs() < 1e-6);
    // A square inside a square is a hole, as before, and comes back exactly as drawn.
    let r = geom::joined_region(&[sq(0.0, 0.0, 10.0), sq(3.0, 3.0, 4.0)]);
    assert_eq!(r.len(), 2);
    assert!((r.iter().map(|p| p.area()).sum::<f64>() - 84.0).abs() < 1e-9);
    assert_eq!(r[0].pts, sq(0.0, 0.0, 10.0).pts);
}

/// Two bars crossing in a plus sign, V-carved: the middle is cut as one shape, to the depth of
/// the crossing's width, with no ridge where one bar's outline runs through the other.
#[test]
fn vcarve_of_overlapping_shapes_has_no_seam() {
    let j = job(
        vec![Shape { id: "a".into(), name: "a".into(), layer: String::new(), polys: vec![
            ShapePoly { pts: vec![[10.0, 28.0], [50.0, 28.0], [50.0, 32.0], [10.0, 32.0]], closed: true },
            ShapePoly { pts: vec![[28.0, 10.0], [32.0, 10.0], [32.0, 50.0], [28.0, 50.0]], closed: true },
        ], tabs: vec![], extra: Default::default() }],
        vec![json!({"id": "1", "type": "vcarve", "name": "V", "enabled": true, "shapes": ["a"], "tool": vbit90(), "speeds": speeds(), "start_depth": 0, "end_depth": 0})],
    );
    let g = made(&j);
    // At the centre of the plus the nearest wall is the inside corner, 2.83 mm away.
    let deepest = carve_samples(&g).iter().filter(|p| dist([p[0], p[1]], [30.0, 30.0]) < 0.3).map(|p| p[2]).fold(0.0, f64::max);
    assert!((deepest - 8.0f64.sqrt()).abs() < 0.1, "centre cut {deepest:.3} mm deep");
}

/// A flat-bottomed V-carve cleared with a 1/4 in bit: the bit can't reach into the corners of
/// the floor, so the V-bit goes back for them (and only them).
#[test]
fn vbit_cleans_the_floor_corners_a_clearing_bit_cannot_reach() {
    let j = job(
        vec![rect("a", 10.0, 10.0, 70.0, 50.0)],
        vec![json!({"id": "1", "type": "vcarve", "name": "V", "enabled": true, "shapes": ["a"], "tool": vbit90(), "speeds": speeds(), "start_depth": 0, "end_depth": 2,
            "pocket_enabled": true, "tool_pocket": endmill(), "speeds_pocket": speeds(), "stepover_pocket": 2.5, "stepdown_pocket": 2})],
    );
    let g = made(&j);
    let v_part = &g[g.rfind("corners the pocket tool").expect("no corner clean-up")..];
    let pts: Vec<[f64; 3]> = moves(v_part).iter().filter(|m| m.g == 1 && m.to[2] < -1.99).map(|m| m.to).collect();
    assert!(!pts.is_empty());
    // The floor is the rectangle 2 mm in from the outline; its corner at (12, 12).
    assert!(pts.iter().any(|p| dist([p[0], p[1]], [12.5, 12.5]) < 0.3), "nothing near the floor corner");
    // Nothing out in the middle, which the 1/4 in bit has cleared.
    assert!(pts.iter().all(|p| p[0] < 16.0 || p[0] > 64.0), "clean-up strays into the cleared floor");
}

/// Steepest cutting move into fresh stock (degrees from flat; 90 = straight down). Only the
/// part of a move below the deepest point cut before it counts (one pocket or loop per job).
fn steepest_entry(g: &str) -> f64 {
    let mut floor: f64 = 0.0;
    let mut worst: f64 = 0.0;
    for m in moves(g) {
        if m.g >= 1 && m.to[2] < floor - 1e-6 {
            let xy = (m.to[0] - m.from[0]).hypot(m.to[1] - m.from[1]);
            let total = m.from[2] - m.to[2];
            let fresh = floor.min(m.from[2]) - m.to[2];
            // The share of the move's run that is in fresh stock.
            let run = if total > 1e-9 { xy * fresh / total } else { 0.0 };
            worst = worst.max(fresh.atan2(run).to_degrees());
        }
        if m.g >= 1 {
            floor = floor.min(m.to[2]);
        }
    }
    worst
}

/// A ramped pocket (a flattening bit's job) never drops straight down into the stock, and
/// the ramp keeps its angle even on the small rings in the middle.
#[test]
fn ramped_pocket_never_plunges_straight() {
    let bit = json!({"number": 45522, "name": "1 in flattening", "diameter": 25.4, "type": 0, "angle": 0});
    for (w, h) in [(300.0, 200.0), (120.0, 120.0), (40.0, 40.0)] {
        let j = job(
            vec![rect("a", 0.0, 0.0, w, h)],
            vec![json!({"id": "p", "type": "pocket", "name": "P", "enabled": true, "shapes": ["a"], "tool": bit, "speeds": speeds(), "start_depth": 0, "end_depth": 2.54, "stepdown": 1.27, "stepover": 12.7, "stock_to_leave": 0, "enable_ramping": true, "ramp_angle": 2})],
        );
        let g = made(&j);
        let a = steepest_entry(&g);
        assert!(a < 2.05, "{w}x{h} pocket: steepest entry {a:.1}°");
        // Still cut to full depth.
        assert!(moves(&g).iter().any(|m| (m.to[2] + 2.54).abs() < 1e-6), "{w}x{h} never reaches depth");
    }
    // Without ramping the same pocket plunges straight down.
    let j = job(
        vec![rect("a", 0.0, 0.0, 120.0, 120.0)],
        vec![json!({"id": "p", "type": "pocket", "name": "P", "enabled": true, "shapes": ["a"], "tool": endmill(), "speeds": speeds(), "start_depth": 0, "end_depth": 2.54, "stepdown": 1.27, "stepover": 3.0, "stock_to_leave": 0})],
    );
    assert!(steepest_entry(&made(&j)) > 89.0);
}

/// A closed contour too short for its ramp spirals down at the asked angle instead of
/// squeezing the ramp into one lap.
#[test]
fn short_loop_ramp_spirals_at_its_angle() {
    let j = job(
        vec![rect("a", 50.0, 50.0, 56.0, 56.0)],
        vec![json!({"id": "c", "type": "contour", "name": "C", "enabled": true, "shapes": ["a"], "tool": endmill(), "speeds": speeds(), "start_depth": 0, "end_depth": 3.0, "stepdown": 3.0, "ofset_dir": 0, "enable_ramping": true, "ramp_angle": 3})],
    );
    let g = made(&j);
    let a = steepest_entry(&g);
    assert!(a < 3.05, "steepest entry {a:.1}°");
    let at_depth: f64 = moves(&g).iter().filter(|m| m.g >= 1 && (m.from[2] + 3.0).abs() < 1e-6 && (m.to[2] + 3.0).abs() < 1e-6).map(|m| (m.to[0] - m.from[0]).hypot(m.to[1] - m.from[1])).sum();
    assert!(at_depth > 23.9, "only {at_depth:.1} mm of the 24 mm loop at depth");
}

/// The first ring of a pocket at each level (and its ramp) buries the whole bit, so it runs
/// slower: feed x stepover / diameter. The rings after it run at the full feed.
#[test]
fn full_width_pocket_cuts_run_at_the_slot_feed() {
    let bit = json!({"number": 45522, "name": "1 in flattening", "diameter": 25.4, "type": 0, "angle": 0});
    let j = job(
        vec![rect("a", 0.0, 0.0, 300.0, 200.0)],
        vec![json!({"id": "p", "type": "pocket", "name": "P", "enabled": true, "shapes": ["a"], "tool": bit, "speeds": speeds(), "start_depth": 0, "end_depth": 2.54, "stepdown": 1.27, "stepover": 12.7, "stock_to_leave": 0, "enable_ramping": true, "ramp_angle": 2})],
    );
    let g = made(&j);
    let ms = moves(&g);
    let slot = FEED * 0.5;
    // Every move going down into the stock (the ramps) is at the slot feed.
    for m in ms.iter().filter(|m| m.g == 1 && m.to[2] < m.from[2] - 1e-6 && (m.to[0] - m.from[0]).hypot(m.to[1] - m.from[1]) > 1e-3) {
        assert!((m.feed - slot).abs() < 0.5, "ramp at F{} not F{slot}", m.feed);
    }
    // And the outer rings at full feed.
    assert!(ms.iter().any(|m| m.g == 1 && (m.feed - FEED).abs() < 0.5), "no move at the full feed");
}

// ---------------------------------------------------------------- finish pass
//
// The finish pass along a wall goes round once at full depth after the roughing is all the way
// down, instead of once at every depth step. It drops into the slot the
// roughing left and swings onto the wall on a small arc, so it never plunges against the wall.

/// Distance from a point to the outline of the 80 mm test square (10,10)-(90,90).
fn off_square(p: [f64; 3]) -> f64 {
    let r = Poly { pts: vec![[10.0, 10.0], [90.0, 10.0], [90.0, 90.0], [10.0, 90.0]], closed: true };
    gantry_cam::cam::loop_dist(&r, [p[0], p[1]])
}

fn with(mut op: Value, extra: Value) -> Value {
    for (k, v) in extra.as_object().unwrap() {
        op[k] = v.clone();
    }
    op
}

fn outside_cut(extra: Value) -> Value {
    with(json!({"id": "c", "type": "contour", "name": "C", "enabled": true, "shapes": ["a"], "tool": endmill(), "speeds": speeds(), "start_depth": 0, "end_depth": 12.0, "stepdown": 3.0, "ofset_dir": -1, "finish_allowance": 0.5, "tab_count": 0}), extra)
}

/// The depths (in 0.01 mm) the bit travels at along the finished wall: level cutting moves
/// longer than 2 mm with both ends one bit radius from the outline.
fn wall_depths(g: &str) -> Vec<i64> {
    let on = |p: [f64; 3]| (off_square(p) - 3.175).abs() < 0.01;
    let mut v: Vec<i64> = moves(g)
        .iter()
        .filter(|m| m.g != 0 && on(m.from) && on(m.to) && (m.from[2] - m.to[2]).abs() < 1e-6 && (m.to[0] - m.from[0]).hypot(m.to[1] - m.from[1]) > 2.0)
        .map(|m| (m.to[2] * 100.0).round() as i64)
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Straight-down feed moves that start at or above the stock top.
fn plunges_from_the_top(g: &str) -> Vec<Move> {
    moves(g).into_iter().filter(|m| m.g == 1 && m.from[2] > -0.01 && m.to[2] < -0.05 && (m.to[0] - m.from[0]).hypot(m.to[1] - m.from[1]) < 0.01).collect()
}

#[test]
fn finish_pass_goes_round_once_at_full_depth() {
    let j = job(vec![rect("a", 10.0, 10.0, 90.0, 90.0)], vec![outside_cut(json!({}))]);
    let out = generate(&j).unwrap();
    assert!(out.toolpaths[0].note.contains("finish pass at full depth"), "{}", out.toolpaths[0].note);
    assert_eq!(wall_depths(&out.gcode), vec![-1200], "the finish pass should run at full depth only");
    // It goes down once from the top to full depth, and does that in the slot the roughing cut
    // (half a millimetre further out than the wall), not against the wall.
    let deep: Vec<Move> = plunges_from_the_top(&out.gcode).into_iter().filter(|m| m.to[2] < -11.9).collect();
    assert_eq!(deep.len(), 1, "{deep:?}");
    assert!((off_square(deep[0].to) - 3.675).abs() < 0.01, "the finish pass goes down {:.3} mm from the outline, not in the roughed slot", off_square(deep[0].to));
    assert!(deep[0].feed <= PLUNGE + 0.5);
    // Nothing cuts closer to the part than the wall.
    assert!(moves(&out.gcode).iter().filter(|m| m.g != 0 && m.to[2] < 0.0).all(|m| off_square(m.to) > 3.175 - 0.002));
}

#[test]
fn finish_pass_at_every_depth_step_can_be_switched_back_on() {
    let j = job(vec![rect("a", 10.0, 10.0, 90.0, 90.0)], vec![outside_cut(json!({"finish_each_level": true}))]);
    let out = generate(&j).unwrap();
    assert!(out.toolpaths[0].note.contains("at every depth step"), "{}", out.toolpaths[0].note);
    assert_eq!(wall_depths(&out.gcode), vec![-1200, -900, -600, -300]);
}

#[test]
fn finish_pass_is_split_when_the_cut_is_deeper_than_the_cutting_length() {
    // A bit with 5 mm of cutting edge can't finish a 12 mm wall in one go: three equal steps.
    let short = json!({"number": 201, "name": "#201", "diameter": 6.35, "type": 0, "angle": 0, "flute_mm": 5.0});
    let j = job(vec![rect("a", 10.0, 10.0, 90.0, 90.0)], vec![outside_cut(json!({"tool": short}))]);
    let out = generate(&j).unwrap();
    assert!(out.toolpaths[0].note.contains("in 3 steps"), "{}", out.toolpaths[0].note);
    assert_eq!(wall_depths(&out.gcode), vec![-1200, -800, -400]);
    // Each step goes down in the roughed slot.
    for m in moves(&out.gcode).iter().filter(|m| m.g == 1 && m.to[2] < m.from[2] - 0.05 && (m.to[0] - m.from[0]).hypot(m.to[1] - m.from[1]) < 0.01 && [-4.0, -8.0].iter().any(|z| (m.to[2] - z).abs() < 1e-6)) {
        assert!((off_square(m.to) - 3.675).abs() < 0.01, "{m:?}");
    }
    // The same rule for the wall pass of a pocket.
    let pocket = json!({"id": "p", "type": "pocket", "name": "P", "enabled": true, "shapes": ["a"], "tool": short, "speeds": speeds(), "start_depth": 0, "end_depth": 12.0, "stepdown": 3.0, "stepover": 2.5, "stock_to_leave": 0.5});
    let out = generate(&job(vec![rect("a", 10.0, 10.0, 90.0, 90.0)], vec![pocket.clone()])).unwrap();
    assert_eq!(wall_depths(&out.gcode), vec![-1200, -800, -400], "{}", out.toolpaths[0].note);
    let out = generate(&job(vec![rect("a", 10.0, 10.0, 90.0, 90.0)], vec![with(pocket, json!({"tool": endmill()}))])).unwrap();
    assert_eq!(wall_depths(&out.gcode), vec![-1200], "{}", out.toolpaths[0].note);
}

#[test]
fn finish_pass_keeps_its_way_in_off_the_tabs() {
    let j = job(vec![rect("a", 10.0, 10.0, 90.0, 90.0)], vec![outside_cut(json!({"end_depth": 12.25, "stepdown": 3.5, "tab_count": 4, "tab_height": 3, "tab_width": 6}))]);
    let g = made(&j);
    let all = moves(&g);
    // Where the roughing lifted over the tabs: level moves at tab height (9 mm down, which is
    // not one of the depth steps) on the roughing line.
    let tabs: Vec<&Move> = all.iter().filter(|m| m.g == 1 && (m.to[2] + 9.0).abs() < 1e-6 && (m.from[2] + 9.0).abs() < 1e-6 && (off_square(m.to) - 3.675).abs() < 0.01 && (off_square(m.from) - 3.675).abs() < 0.01).collect();
    assert!(tabs.len() >= 4, "{} tab lifts in the roughing", tabs.len());
    let deep: Vec<Move> = plunges_from_the_top(&g).into_iter().filter(|m| m.to[2] < -12.0).collect();
    assert_eq!(deep.len(), 1, "{deep:?}");
    let p = [deep[0].to[0], deep[0].to[1]];
    for t in &tabs {
        let d = dist(p, geom::closest_on_seg(p, [t.from[0], t.from[1]], [t.to[0], t.to[1]]));
        // Clear of the tab's top and of the slope down from it (3.25 mm at this depth).
        assert!(d > 3.25 + 1.0, "the finish pass goes down {d:.2} mm from a tab");
    }
    // The finish pass lifts over all four tabs too.
    let lifts = all.iter().filter(|m| m.g == 1 && (m.to[2] + 9.0).abs() < 1e-6 && (m.from[2] + 9.0).abs() < 1e-6 && (off_square(m.to) - 3.175).abs() < 0.01 && (off_square(m.from) - 3.175).abs() < 0.01).count();
    assert_eq!(lifts, 4);
}

#[test]
fn a_wall_the_roughing_could_not_reach_is_finished_in_depth_steps() {
    // A 7 mm slot cut on its inside with a 6.35 mm bit and a 0.5 mm finish pass: the roughing
    // needs 7.35 mm and doesn't fit, the finish pass does. Nothing is cleared beside it, so
    // it must not go to full depth in one pass.
    let op = json!({"id": "c", "type": "contour", "name": "C", "enabled": true, "shapes": ["a"], "tool": endmill(), "speeds": speeds(), "start_depth": 0, "end_depth": 12.0, "stepdown": 3.0, "ofset_dir": 1, "finish_allowance": 0.5, "tab_count": 0});
    let out = generate(&job(vec![rect("a", 10.0, 10.0, 17.0, 60.0)], vec![op])).unwrap();
    assert_eq!(out.toolpaths[0].status, "made", "{:?}", out.toolpaths);
    assert!(out.toolpaths[0].note.contains("finished in depth steps"), "{}", out.toolpaths[0].note);
    assert!(!out.warnings.iter().any(|w| w.contains("skipped")), "{:?}", out.warnings);
    let all = moves(&out.gcode);
    let mut depths: Vec<i64> = all.iter().filter(|m| m.g != 0 && m.to[2] < 0.0).map(|m| (m.to[2] * 100.0).round() as i64).collect();
    depths.sort();
    depths.dedup();
    assert_eq!(depths, vec![-1200, -900, -600, -300]);
    for m in all.iter().filter(|m| m.g == 1 && m.to[2] < m.from[2] && m.from[2] <= 0.01) {
        assert!(m.from[2] - m.to[2] <= 3.0 + 1e-6, "a {:.2} mm step down in uncut stock: {m:?}", m.from[2] - m.to[2]);
    }
}

// ---------------------------------------------------------------- tabs

/// The tab top in these jobs: 3 mm tabs on 12 mm stock. With 3.5 mm depth steps no pass runs
/// at this depth, so a cutting move that starts or ends here is on a tab.
const TAB_TOP: f64 = -9.0;

fn level(m: &Move) -> bool {
    (m.to[2] - m.from[2]).abs() < 1e-6
}

fn run(m: &Move) -> f64 {
    (m.to[0] - m.from[0]).hypot(m.to[1] - m.from[1])
}

/// The cutting moves that start or end on a tab's top.
fn tab_moves(g: &str) -> Vec<Move> {
    moves(g).into_iter().filter(|m| m.g != 0 && ((m.from[2] - TAB_TOP).abs() < 1e-6 || (m.to[2] - TAB_TOP).abs() < 1e-6)).collect()
}

fn tabbed(extra: Value) -> Job {
    job(vec![rect("a", 10.0, 10.0, 90.0, 90.0)], vec![outside_cut(with(json!({"end_depth": 12.25, "stepdown": 3.5, "tab_count": 4, "tab_height": 3, "tab_width": 6}), extra))])
}

#[test]
fn the_bit_ramps_onto_a_tab_and_back_down() {
    let g = made(&tabbed(json!({})));
    let tabs = tab_moves(&g);
    // Level across the top of every tab: four in each of the two roughing passes that go
    // deeper than the tabs, and four in the finish pass.
    let tops: Vec<&Move> = tabs.iter().filter(|m| level(m)).collect();
    assert_eq!(tops.len(), 12, "{tabs:?}");
    // Each tab is 6 mm long at its top. The bit's centre stays up for that plus its own width.
    for m in &tops {
        assert!((run(m) - 12.35).abs() < 0.01, "{m:?}");
    }
    // Nothing goes straight up or down beside a tab, and every slope is 45 degrees.
    let slopes: Vec<&Move> = tabs.iter().filter(|m| !level(m)).collect();
    assert_eq!(slopes.len(), 24, "one slope up and one down for each tab in each pass");
    for m in &slopes {
        let dz = (m.to[2] - m.from[2]).abs();
        assert!((run(m) - dz).abs() < 0.002, "a {dz:.2} mm step over {:.2} mm beside a tab: {m:?}", run(m));
        // Going down, the bit sinks no faster than the plunge rate.
        if m.to[2] < m.from[2] {
            let sink = m.feed * dz / run(m).hypot(dz);
            assert!(sink <= PLUNGE + 1.0, "sinks at {sink:.0} mm/min coming off a tab: {m:?}");
        }
    }
}

#[test]
fn square_tabs_can_be_switched_back_on() {
    let g = made(&tabbed(json!({"tab_square": true})));
    let tabs = tab_moves(&g);
    assert_eq!(tabs.iter().filter(|m| level(m)).count(), 12);
    let steps: Vec<&Move> = tabs.iter().filter(|m| !level(m)).collect();
    assert_eq!(steps.len(), 24);
    for m in steps {
        assert!(run(m) < 0.01, "a slope beside a square tab: {m:?}");
        if m.to[2] < m.from[2] {
            assert!(m.feed <= PLUNGE + 0.5, "{m:?}");
        }
    }
}

#[test]
fn tabs_placed_by_hand_replace_the_automatic_ones_on_that_shape() {
    let mut j = tabbed(json!({}));
    let placed = [[50.0, 10.0], [50.0, 90.0], [10.0, 30.0]];
    j.shapes[0].tabs = placed.to_vec();
    let g = made(&j);
    let tops: Vec<Move> = tab_moves(&g).into_iter().filter(level).collect();
    assert_eq!(tops.len(), 9, "three tabs, in two roughing passes and the finish pass");
    for want in placed {
        let n = tops.iter().filter(|m| dist([(m.from[0] + m.to[0]) / 2.0, (m.from[1] + m.to[1]) / 2.0], want) < 4.0).count();
        assert_eq!(n, 3, "tab at {want:?}");
    }
}

#[test]
fn a_placed_tab_off_the_outline_still_counts() {
    // The shape was edited after the tab was placed: the tab now sits 4 mm off its side.
    let mut j = tabbed(json!({"tab_count": 0}));
    j.shapes[0].tabs = vec![[50.0, 14.0]];
    let g = made(&j);
    let tops: Vec<Move> = tab_moves(&g).into_iter().filter(level).collect();
    assert_eq!(tops.len(), 3);
    for m in &tops {
        assert!(((m.from[0] + m.to[0]) / 2.0 - 50.0).abs() < 0.01 && m.to[1] < 10.0, "{m:?}");
    }
}

#[test]
fn automatic_tabs_belong_to_the_toolpath_that_asks_for_them() {
    // Two toolpaths on one shape: the outside cut asks for four tabs, the inside cut for none.
    // (The first one's tabs used to be handed to every later toolpath on the shape.)
    let inside = json!({"id": "i", "type": "contour", "name": "I", "enabled": true, "shapes": ["a"], "tool": endmill(), "speeds": speeds(), "start_depth": 0, "end_depth": 12.25, "stepdown": 3.5, "ofset_dir": 1, "finish_allowance": 0, "tab_count": 0, "tab_height": 3, "tab_width": 6});
    let mut j = tabbed(json!({}));
    j.ops.push(inside);
    let g = made(&j);
    let inner = |p: [f64; 3]| geom::point_in([p[0], p[1]], &[[10.0, 10.0], [90.0, 10.0], [90.0, 90.0], [10.0, 90.0]]);
    let tabs = tab_moves(&g);
    assert_eq!(tabs.iter().filter(|m| inner(m.from)).count(), 0, "the inside cut lifts over tabs it was not given");
    assert_eq!(tabs.iter().filter(|m| level(m) && !inner(m.from)).count(), 12, "the outside cut keeps its four");
}
