//! A small DXF reader for 2D drawings: LINE, ARC, CIRCLE, LWPOLYLINE (with bulges), POLYLINE,
//! SPLINE and ELLIPSE in the ENTITIES section. Lines and arcs that meet end to end are joined
//! into one shape, so a rectangle drawn as four lines becomes a closed loop.
//!
//! Units come from `$INSUNITS` in the header (inch, foot, mm, cm, m and a few more). A file
//! without units is read as mm, with a note.
//!
//! DXF files come from everywhere, so nothing in one is trusted: numbers that aren't numbers are
//! skipped, items drawn twice count once, and mirrored items (CAD programs turn their "up" over,
//! group 230 = -1) are turned back.

use crate::geom::{dist, P};
use crate::job::{Shape, ShapePoly};
use crate::{counted, open_lines, were};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::TAU;

/// Chord error for arcs, circles and curves (mm).
const TOL: f64 = 0.01;
/// Ends closer than this are joined (mm).
const JOIN: f64 = 0.02;

struct Ent {
    kind: String,
    codes: Vec<(i32, String)>,
}

/// A number a drawing can mean ("nan", "inf" and 1e300 parse too, and are no such thing).
fn number(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.abs() < 1e12)
}

/// Which way an item's own "up" points (group 210/220/230).
#[derive(Clone, Copy, PartialEq)]
enum Up {
    /// The usual way: X and Y as written.
    Plain,
    /// Upside down: a mirrored item, its X written the other way round.
    Mirrored,
    /// On edge or at an angle: there is no flat outline in it.
    Tilted,
}

impl Ent {
    fn f(&self, code: i32) -> Option<f64> {
        self.codes.iter().find(|c| c.0 == code).and_then(|c| number(&c.1))
    }
    fn fd(&self, code: i32, d: f64) -> f64 {
        self.f(code).unwrap_or(d)
    }
    fn all(&self, code: i32) -> Vec<f64> {
        self.codes.iter().filter(|c| c.0 == code).filter_map(|c| number(&c.1)).collect()
    }
    fn s(&self, code: i32) -> &str {
        self.codes.iter().find(|c| c.0 == code).map(|c| c.1.trim()).unwrap_or("")
    }
    fn flags(&self) -> i64 {
        self.fd(70, 0.0) as i64
    }
    /// A point, when both its numbers are there and make sense.
    fn pt(&self, x: i32, y: i32) -> Option<P> {
        Some([self.f(x)?, self.f(y)?])
    }
    /// A list of points in file order (`x` starts one, `y` completes it), each with the last
    /// `with` value that followed it. A point with a bad number in it is left out whole.
    fn pts(&self, x: i32, y: i32, with: i32) -> (Vec<P>, Vec<f64>) {
        let mut out: Vec<(Option<f64>, Option<f64>, f64)> = vec![];
        for (c, v) in &self.codes {
            if *c == x {
                out.push((number(v), None, 0.0));
            } else if let Some(l) = out.last_mut() {
                if *c == y {
                    l.1 = number(v);
                } else if *c == with {
                    l.2 = number(v).unwrap_or(0.0);
                }
            }
        }
        out.into_iter().filter_map(|(a, b, w)| Some(([a?, b?], w))).unzip()
    }
    fn up(&self) -> Up {
        let n = [self.fd(210, 0.0), self.fd(220, 0.0), self.fd(230, 1.0)];
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if l < 1e-12 || n[2] / l > 1.0 - 1e-6 {
            Up::Plain
        } else if n[2] / l < -1.0 + 1e-6 {
            Up::Mirrored
        } else {
            Up::Tilted
        }
    }
}

fn pairs(text: &str) -> Vec<(i32, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = vec![];
    let mut i = 0;
    while i + 1 < lines.len() {
        if let Ok(c) = lines[i].trim().parse::<i32>() {
            out.push((c, lines[i + 1].trim_end_matches('\r').to_string()));
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn arc_pts(c: P, r: f64, a0: f64, a1: f64, tol: f64, out: &mut Vec<P>) {
    // a0 -> a1 counter-clockwise when a1 > a0 (radians). `tol` is in drawing units.
    let sweep = a1 - a0;
    let step = 2.0 * ((r - tol).max(r * 0.5) / r).acos().clamp(0.002, 0.3);
    let n = ((sweep.abs() / step).ceil() as usize).max(2);
    for k in 0..=n {
        let a = a0 + sweep * k as f64 / n as f64;
        out.push([c[0] + r * a.cos(), c[1] + r * a.sin()]);
    }
}

/// Points along a bulged segment from a to b (bulge = tan(sweep/4), positive = counter-clockwise).
fn bulge_pts(a: P, b: P, bulge: f64, tol: f64, out: &mut Vec<P>) {
    if bulge.abs() < 1e-9 {
        out.push(b);
        return;
    }
    let chord = dist(a, b);
    if chord < 1e-12 {
        return;
    }
    let sweep = 4.0 * bulge.atan();
    let r = chord / (2.0 * (sweep / 2.0).sin()).abs();
    let mid = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
    let h = (r * r - chord * chord / 4.0).max(0.0).sqrt();
    let n = [-(b[1] - a[1]) / chord, (b[0] - a[0]) / chord];
    // Centre lies to the left of a->b for a counter-clockwise arc under 180°.
    let side = if (bulge > 0.0) == (sweep.abs() < std::f64::consts::PI) { 1.0 } else { -1.0 };
    let c = [mid[0] + n[0] * h * side, mid[1] + n[1] * h * side];
    let a0 = (a[1] - c[1]).atan2(a[0] - c[0]);
    let mut tmp = vec![];
    arc_pts(c, r, a0, a0 + sweep, tol, &mut tmp);
    tmp.remove(0);
    if let Some(l) = tmp.last_mut() {
        *l = b;
    }
    out.extend(tmp);
}

fn poly_with_bulges(v: &[P], bulges: &[f64], closed: bool, tol: f64) -> Vec<P> {
    if v.is_empty() {
        return vec![];
    }
    let mut out = vec![v[0]];
    let n = v.len();
    let segs = if closed { n } else { n - 1 };
    for i in 0..segs {
        let b = v[(i + 1) % n];
        bulge_pts(v[i], b, bulges.get(i).copied().unwrap_or(0.0), tol, &mut out);
    }
    if closed && out.len() > 1 && dist(out[0], *out.last().unwrap()) < 1e-9 {
        out.pop();
    }
    out
}

/// How far counter-clockwise from one angle to another (radians): more than 0, up to a full turn.
fn sweep(from: f64, to: f64) -> f64 {
    let s = (to - from).rem_euclid(TAU);
    if s < 1e-9 {
        TAU
    } else {
        s
    }
}

/// A smooth curve through points (Catmull-Rom, evened out by the distance between them), for
/// splines that were stored without their control points.
fn through(p: &[P], closed: bool, seg: f64) -> Vec<P> {
    let n = p.len();
    if n < 3 {
        return p.to_vec();
    }
    let at = |i: isize| -> P {
        if closed {
            p[i.rem_euclid(n as isize) as usize]
        } else if i < 0 {
            // Past the ends: carry straight on, so the curve starts and stops without a hook.
            let (a, b) = (p[0], p[1]);
            let c = p[2];
            // The end's own slope from its first three points (a parabola through them).
            [3.0 * a[0] - 3.0 * b[0] + c[0], 3.0 * a[1] - 3.0 * b[1] + c[1]]
        } else if i as usize >= n {
            let (a, b, c) = (p[n - 1], p[n - 2], p[n - 3]);
            [3.0 * a[0] - 3.0 * b[0] + c[0], 3.0 * a[1] - 3.0 * b[1] + c[1]]
        } else {
            p[i as usize]
        }
    };
    let mut out = vec![p[0]];
    for i in 0..if closed { n } else { n - 1 } {
        let q = [at(i as isize - 1), at(i as isize), at(i as isize + 1), at(i as isize + 2)];
        let k = |a: P, b: P| dist(a, b).sqrt().max(1e-9);
        let (t1, t2, t3) = {
            let t1 = k(q[0], q[1]);
            let t2 = t1 + k(q[1], q[2]);
            (t1, t2, t2 + k(q[2], q[3]))
        };
        let steps = ((dist(q[1], q[2]) / seg).ceil() as usize).clamp(4, 400);
        for s in 1..=steps {
            let t = t1 + (t2 - t1) * s as f64 / steps as f64;
            let mix = |a: P, b: P, ta: f64, tb: f64| -> P {
                let w = (t - ta) / (tb - ta);
                [a[0] + (b[0] - a[0]) * w, a[1] + (b[1] - a[1]) * w]
            };
            let (a1, a2, a3) = (mix(q[0], q[1], 0.0, t1), mix(q[1], q[2], t1, t2), mix(q[2], q[3], t2, t3));
            let (b1, b2) = (mix(a1, a2, 0.0, t2), mix(a2, a3, t1, t3));
            out.push(if s == steps { q[2] } else { mix(b1, b2, t1, t2) });
        }
    }
    if closed {
        out.pop();
    }
    out
}

/// De Boor evaluation of a (rational) B-spline.
fn spline_pts(deg: usize, knots: &[f64], ctrl: &[P], weights: &[f64], seg: f64) -> Vec<P> {
    let n = ctrl.len();
    if deg < 1 || n <= deg || knots.len() < n + deg + 1 {
        return ctrl.to_vec();
    }
    let w = |i: usize| weights.get(i).copied().filter(|w| *w > 0.0).unwrap_or(1.0);
    let (t0, t1) = (knots[deg], knots[n]);
    let len: f64 = ctrl.windows(2).map(|p| dist(p[0], p[1])).sum();
    let steps = ((len / seg).ceil() as usize).clamp(16, 4000);
    let mut out = vec![];
    let mut k = deg;
    for s in 0..=steps {
        let t = t0 + (t1 - t0) * s as f64 / steps as f64;
        while k + 1 < n && knots[k + 1] <= t {
            k += 1;
        }
        let mut d: Vec<[f64; 3]> = (0..=deg).map(|j| {
            let i = k + j - deg;
            [ctrl[i][0] * w(i), ctrl[i][1] * w(i), w(i)]
        }).collect();
        for r in 1..=deg {
            for j in (r..=deg).rev() {
                let i = k + j - deg;
                let den = knots[i + deg + 1 - r] - knots[i];
                let a = if den.abs() < 1e-12 { 0.0 } else { (t - knots[i]) / den };
                for c in 0..3 {
                    d[j][c] = (1.0 - a) * d[j - 1][c] + a * d[j][c];
                }
            }
        }
        let q = d[deg];
        out.push([q[0] / q[2], q[1] / q[2]]);
    }
    out
}

/// Finds line ends near a point: a grid of [`JOIN`]-sized squares.
#[derive(Default)]
struct Ends {
    at: HashMap<(i64, i64), Vec<usize>>,
}

impl Ends {
    fn cell(p: P) -> (i64, i64) {
        ((p[0] / JOIN).floor() as i64, (p[1] / JOIN).floor() as i64)
    }
    fn add(&mut self, p: P, piece: usize) {
        self.at.entry(Ends::cell(p)).or_default().push(piece);
    }
    /// The unused piece with an end nearest to `p`, within [`JOIN`]: its number, and true when
    /// it is the piece's last point that is here. Of equals, the one that comes first in the file.
    fn near(&self, p: P, pieces: &[Option<(Vec<P>, String)>]) -> Option<(usize, bool)> {
        let (cx, cy) = Ends::cell(p);
        let mut best: Option<(f64, usize, bool)> = None;
        for x in cx - 1..=cx + 1 {
            for y in cy - 1..=cy + 1 {
                for &i in self.at.get(&(x, y)).into_iter().flatten() {
                    let Some((q, _)) = &pieces[i] else { continue };
                    for (d, last) in [(dist(p, q[0]), false), (dist(p, q[q.len() - 1]), true)] {
                        if d < JOIN && best.map(|b| d < b.0 - 1e-9 || (d <= b.0 + 1e-9 && i < b.1)).unwrap_or(true) {
                            best = Some((d, i, last));
                        }
                    }
                }
            }
        }
        best.map(|b| (b.1, b.2))
    }
}

/// The same item drawn again gives the same key, whichever way round it runs.
fn twin_key(pts: &[P], closed: bool) -> Vec<(i64, i64)> {
    let mut k: Vec<(i64, i64)> = pts.iter().map(|p| ((p[0] * 1e4).round() as i64, (p[1] * 1e4).round() as i64)).collect();
    k.sort_unstable();
    k.push((closed as i64, pts.len() as i64));
    k
}

/// Read the shapes from a DXF (mm). Returns the shapes and notes about anything left out.
pub fn read(text: &str) -> Result<(Vec<Shape>, Vec<String>), String> {
    if text.starts_with("AutoCAD Binary DXF") {
        return Err("This is a binary DXF. Save it again as an ordinary (ASCII) DXF.".into());
    }
    let all = pairs(text);
    if all.is_empty() {
        return Err("This doesn't look like a DXF file.".into());
    }
    // Units.
    let mut scale = 1.0;
    let mut notes = vec![];
    let mut unit_code = None;
    for w in all.windows(2) {
        if w[0].0 == 9 && w[0].1.trim() == "$INSUNITS" && w[1].0 == 70 {
            unit_code = w[1].1.trim().parse::<i32>().ok();
        }
    }
    match unit_code {
        Some(1) => scale = 25.4,
        Some(2) => scale = 304.8,
        Some(4) | None | Some(0) => {}
        Some(5) => scale = 10.0,
        Some(6) => scale = 1000.0,
        Some(9) => scale = 0.0254,
        Some(10) => scale = 914.4,
        Some(13) => scale = 0.001,
        Some(14) => scale = 100.0,
        Some(u) => notes.push(format!("Unknown drawing units (code {u}); read as mm.")),
    }
    if matches!(unit_code, None | Some(0)) {
        notes.push("The drawing doesn't say its units, so it was read as mm. If it comes in 25.4x too small, switch it to inches.".into());
    }
    let tol = TOL / scale;
    // Entities section.
    let mut in_ent = false;
    let mut ents: Vec<Ent> = vec![];
    let mut i = 0;
    while i < all.len() {
        let (c, v) = (&all[i].0, all[i].1.trim());
        if *c == 2 && i > 0 && all[i - 1].0 == 0 && all[i - 1].1.trim() == "SECTION" {
            in_ent = v == "ENTITIES";
        }
        if *c == 0 && v == "ENDSEC" {
            in_ent = false;
        }
        if in_ent && *c == 0 {
            ents.push(Ent { kind: v.to_string(), codes: vec![] });
        } else if in_ent {
            if let Some(e) = ents.last_mut() {
                e.codes.push((*c, all[i].1.clone()));
            }
        }
        i += 1;
    }

    // Pieces: (points, closed, layer, label).
    let mut pieces: Vec<(Vec<P>, bool, String, String)> = vec![];
    let mut skipped: BTreeMap<String, usize> = BTreeMap::new();
    let (mut damaged, mut tilted, mut sheet, mut meshes, mut fitted) = (0, 0, 0, 0, 0);
    let mut k = 0;
    while k < ents.len() {
        let e = &ents[k];
        k += 1;
        // The corners of a POLYLINE follow it as items of their own.
        let corners = if e.kind == "POLYLINE" {
            let n = ents[k..].iter().take_while(|v| v.kind == "VERTEX").count();
            k += n;
            &ents[k - n..k]
        } else {
            &[]
        };
        if matches!(e.kind.as_str(), "VERTEX" | "SEQEND") {
            continue;
        }
        if e.fd(67, 0.0) == 1.0 {
            sheet += 1;
            continue;
        }
        let layer = e.s(8).to_string();
        // Arcs, circles and flat polylines are written in their own plane, which a mirrored one
        // has upside down. Lines, points and curves are always in the drawing's own X and Y.
        let own_plane = matches!(e.kind.as_str(), "CIRCLE" | "ARC" | "LWPOLYLINE" | "ELLIPSE") || (e.kind == "POLYLINE" && e.flags() & 8 == 0);
        let up = if own_plane { e.up() } else { Up::Plain };
        if up == Up::Tilted {
            tilted += 1;
            continue;
        }
        let piece = match e.kind.as_str() {
            "LINE" => e.pt(10, 20).zip(e.pt(11, 21)).map(|(a, b)| (vec![a, b], false, "Line".into())),
            "CIRCLE" => e.pt(10, 20).zip(e.f(40).filter(|r| *r > 0.0)).map(|(c, r)| {
                let mut v = vec![];
                arc_pts(c, r, 0.0, TAU, tol, &mut v);
                v.pop();
                (v, true, format!("Circle Ø{:.3}", 2.0 * r * scale))
            }),
            "ARC" => e.pt(10, 20).zip(e.f(40).filter(|r| *r > 0.0)).zip(e.f(50).zip(e.f(51))).map(|((c, r), (a0, a1))| {
                let (a0, a1) = (a0.to_radians(), a1.to_radians());
                let mut v = vec![];
                arc_pts(c, r, a0, a0 + sweep(a0, a1), tol, &mut v);
                (v, false, "Arc".into())
            }),
            "LWPOLYLINE" => {
                let closed = e.flags() & 1 == 1;
                // A bulge (42) belongs to the corner just before it.
                let (v, bulges) = e.pts(10, 20, 42);
                Some((poly_with_bulges(&v, &bulges, closed, tol), closed, "Polyline".into()))
            }
            "POLYLINE" if e.flags() & (16 | 64) != 0 => {
                meshes += 1;
                continue;
            }
            "POLYLINE" => {
                let closed = e.flags() & 1 == 1;
                // Flag 16 marks the corners a smoothed polyline was made from; it doesn't go there.
                let on = corners.iter().filter(|c| c.flags() & 16 == 0);
                let (v, bulges): (Vec<P>, Vec<f64>) = on.filter_map(|c| Some((c.pt(10, 20)?, c.fd(42, 0.0)))).unzip();
                Some((poly_with_bulges(&v, &bulges, closed, tol), closed, "Polyline".into()))
            }
            "SPLINE" => {
                let closed = e.flags() & 1 == 1;
                let (ctrl, _) = e.pts(10, 20, 0);
                let deg = e.fd(71, 3.0).clamp(0.0, 100.0) as usize;
                if ctrl.len() > deg.max(1) {
                    Some((spline_pts(deg, &e.all(40), &ctrl, &e.all(41), 0.5 / scale), closed, "Curve".into()))
                } else {
                    let (mut p, _) = e.pts(11, 21, 0);
                    p.dedup_by(|a, b| dist(*a, *b) < 1e-9);
                    // A closed curve can give its first point again at the end.
                    if closed && p.len() > 3 && dist(p[0], p[p.len() - 1]) < 1e-9 {
                        p.pop();
                    }
                    (p.len() >= 2).then(|| {
                        fitted += (p.len() > 2) as usize;
                        (through(&p, closed, 0.5 / scale), closed, "Curve".into())
                    })
                }
            }
            "ELLIPSE" => e.pt(10, 20).zip(e.pt(11, 21)).filter(|(_, m)| m[0].hypot(m[1]) > 0.0).map(|(c, m)| {
                let ratio = e.fd(40, 1.0) * if up == Up::Mirrored { -1.0 } else { 1.0 };
                let t0 = e.fd(41, 0.0);
                let turn = sweep(t0, e.fd(42, TAU));
                let minor = [-m[1] * ratio, m[0] * ratio];
                let n = (turn * m[0].hypot(m[1]) * scale / 0.5).ceil().clamp(16.0, 2000.0) as usize;
                let mut v: Vec<P> = (0..=n)
                    .map(|s| {
                        let t = t0 + turn * s as f64 / n as f64;
                        [c[0] + m[0] * t.cos() + minor[0] * t.sin(), c[1] + m[1] * t.cos() + minor[1] * t.sin()]
                    })
                    .collect();
                let closed = (turn - TAU).abs() < 1e-6;
                if closed {
                    v.pop();
                }
                (v, closed, "Ellipse".into())
            }),
            // A point becomes a tiny circle, so it can be drilled.
            "POINT" => e.pt(10, 20).map(|c| {
                let mut v = vec![];
                arc_pts(c, 0.05 / scale, 0.0, TAU, tol, &mut v);
                v.pop();
                (v, true, "Point".into())
            }),
            other => {
                *skipped.entry(other.to_string()).or_default() += 1;
                continue;
            }
        };
        let Some((mut pts, closed, label)) = piece else {
            damaged += 1;
            continue;
        };
        // An ellipse has its middle in the drawing's own X and Y, and was turned over above.
        let flip = if up == Up::Mirrored && e.kind != "ELLIPSE" { -1.0 } else { 1.0 };
        for p in &mut pts {
            *p = [p[0] * scale * flip, p[1] * scale];
        }
        pieces.push((pts, closed, layer, label));
    }
    for (kind, n) in skipped {
        let why = match kind.as_str() {
            "INSERT" => " (blocks: explode them in your CAD program first)",
            "TEXT" | "MTEXT" => " (text: convert it to outlines/curves first)",
            "HATCH" | "DIMENSION" => " (left out on purpose)",
            _ => "",
        };
        notes.push(format!("{} left out{why}.", counted(n, &format!("{kind} item"))));
    }
    if sheet > 0 {
        notes.push(format!("{} on a layout sheet (borders, title blocks) {} left out.", counted(sheet, "item"), were(sheet)));
    }
    if meshes > 0 {
        notes.push(format!("{} left out.", counted(meshes, "3D mesh")));
    }
    if tilted > 0 {
        notes.push(format!("{} tilted out of the drawing's flat plane {} left out.", counted(tilted, "item"), were(tilted)));
    }
    if damaged > 0 {
        notes.push(format!("{} with missing or impossible numbers {} left out.", counted(damaged, "item"), were(damaged)));
    }
    if fitted > 0 {
        notes.push(format!("{} {} stored only as points. RouterCraft drew a smooth curve through them, which can differ slightly from your CAD program's.", counted(fitted, "curve"), were(fitted)));
    }

    // Items drawn twice, one on top of the other, count once. Then join open pieces end to end.
    let mut shapes = vec![];
    let mut open: Vec<Option<(Vec<P>, String)>> = vec![];
    let mut seen = HashSet::new();
    let mut twins = 0;
    for (mut pts, closed, layer, label) in pieces {
        pts.dedup_by(|a, b| dist(*a, *b) < 1e-9);
        if pts.len() < 2 {
            continue;
        }
        // Two points can't close: that's a line there and back.
        let closed = closed && pts.len() > 2;
        if !seen.insert(twin_key(&pts, closed)) {
            twins += 1;
            continue;
        }
        if closed || (pts.len() > 2 && dist(pts[0], *pts.last().unwrap()) < JOIN) {
            if pts.len() > 2 && dist(pts[0], *pts.last().unwrap()) < JOIN {
                pts.pop();
            }
            shapes.push(Shape { id: String::new(), name: label, layer, polys: vec![ShapePoly { pts, closed: true }], tabs: vec![], extra: Default::default() });
        } else {
            open.push(Some((pts, layer)));
        }
    }
    if twins > 0 {
        notes.push(format!("{} {} drawn twice, one on top of the other. Only one of each is used.", counted(twins, "item"), were(twins)));
    }
    let mut ends = Ends::default();
    for (i, p) in open.iter().enumerate() {
        let (pts, _) = p.as_ref().unwrap();
        ends.add(pts[0], i);
        ends.add(pts[pts.len() - 1], i);
    }
    // Start from each piece in turn, grow it at its end as far as it goes, then at its start.
    for first in 0..open.len() {
        let Some((chain, layer)) = open[first].take() else { continue };
        let mut chain = std::collections::VecDeque::from(chain);
        let loops = |c: &std::collections::VecDeque<P>| c.len() > 2 && dist(c[0], c[c.len() - 1]) < JOIN;
        for at_end in [true, false] {
            while !loops(&chain) {
                let tip = if at_end { chain[chain.len() - 1] } else { chain[0] };
                let Some((i, by_last)) = ends.near(tip, &open) else { break };
                let (mut p, _) = open[i].take().unwrap();
                // Turned so its touching end comes first.
                if by_last {
                    p.reverse();
                }
                for q in p.into_iter().skip(1) {
                    if at_end {
                        chain.push_back(q);
                    } else {
                        chain.push_front(q);
                    }
                }
            }
        }
        let mut chain = Vec::from(chain);
        let closed = chain.len() > 2 && dist(chain[0], *chain.last().unwrap()) < JOIN;
        if closed {
            chain.pop();
        }
        let name = if closed { "Outline" } else { "Open line" };
        shapes.push(Shape { id: String::new(), name: name.into(), layer, polys: vec![ShapePoly { pts: chain, closed }], tabs: vec![], extra: Default::default() });
    }
    let open_n = shapes.iter().filter(|s| !s.polys[0].closed).count();
    if open_n > 0 {
        notes.push(open_lines(open_n));
    }
    for (i, s) in shapes.iter_mut().enumerate() {
        s.id = format!("s{}", i + 1);
        s.name = format!("{} {}", s.name, i + 1);
        let mut pts = std::mem::take(&mut s.polys[0].pts);
        pts.dedup_by(|a, b| dist(*a, *b) < 1e-6);
        s.polys[0].pts = pts;
    }
    Ok((shapes, notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dxf(units: i32, ents: &str) -> String {
        format!("0\nSECTION\n2\nHEADER\n9\n$INSUNITS\n70\n{units}\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n{ents}0\nENDSEC\n0\nEOF\n")
    }

    #[test]
    fn four_lines_make_a_closed_square_in_inches() {
        let l = |a: (f64, f64), b: (f64, f64)| format!("0\nLINE\n8\n0\n10\n{}\n20\n{}\n11\n{}\n21\n{}\n", a.0, a.1, b.0, b.1);
        let t = dxf(1, &(l((0., 0.), (2., 0.)) + &l((2., 1.), (2., 0.)) + &l((2., 1.), (0., 1.)) + &l((0., 1.), (0., 0.))));
        let (s, _) = read(&t).unwrap();
        assert_eq!(s.len(), 1);
        assert!(s[0].polys[0].closed);
        assert_eq!(s[0].polys[0].pts.len(), 4);
        let w = s[0].polys[0].pts.iter().map(|p| p[0]).fold(0.0, f64::max);
        assert!((w - 50.8).abs() < 1e-9);
    }

    #[test]
    fn circle_and_rounded_polyline() {
        let t = dxf(4, "0\nCIRCLE\n8\n0\n10\n50\n20\n50\n40\n10\n0\nLWPOLYLINE\n8\n0\n90\n2\n70\n1\n10\n0\n20\n0\n42\n1\n10\n20\n20\n0\n42\n1\n");
        let (s, _) = read(&t).unwrap();
        assert_eq!(s.len(), 2);
        // Polyline with two half-circle bulges = a 20 mm circle.
        let p = &s[1].polys[0];
        assert!(p.closed);
        for q in &p.pts {
            assert!((dist(*q, [10.0, 0.0]) - 10.0).abs() < 0.02, "{q:?}");
        }
    }
}
