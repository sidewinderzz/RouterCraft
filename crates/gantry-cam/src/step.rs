//! Reads a STEP file (.step / .stp) as a part to cut from the top on a 3-axis router.
//!
//! This is not a solid modeller. It reads the file's faces and picks out what 2.5D toolpaths
//! can make, looking straight down at the part:
//!
//! - the **outline**: the outer edge of the flat bottom face (cut through);
//! - **through holes and openings**: the inner loops of that bottom face;
//! - **pockets and steps**: every flat face that looks up and sits below the top, with its
//!   depth, and anything standing inside it as an island;
//! - **blind drilled holes** with a pointed bottom (no flat floor to find them by).
//!
//! Each becomes a shape with a `depth` (or `through`), which Auto toolpaths turns into
//! contours, pockets and drilling. Faces a flat-bottomed cut can't make (rounded-over edges,
//! chamfers, sculpted surfaces, features on the underside) are counted and reported, not cut.
//!
//! The reader handles the ISO 10303-21 text format with AP203 / AP214 / AP242 geometry:
//! planes and cylinders, edges that are lines, circles, ellipses and B-splines. Units are read
//! from the file (mm, cm, m, inch); output is mm.

use crate::geom::P;
use crate::job::{Shape, ShapePoly};
use crate::{counted, were};
use serde_json::json;
use std::collections::HashMap;

type P3 = [f64; 3];

/// Chord error when turning curved edges into points (mm).
const TOL: f64 = 0.01;
/// Brackets inside brackets: real files go 4 or 5 deep. Deeper than this is a damaged file (and
/// would run the reader out of stack).
const DEEPEST: usize = 64;
/// Coordinates further out than this (in the file's units) are not a part anyone can cut.
const FAR: f64 = 1e9;

// ---------------------------------------------------------------- Part 21 text

#[derive(Debug, Clone)]
enum V {
    Ref(usize),
    Num(f64),
    Str(String),
    En(String),
    List(Vec<V>),
    /// A wrapped value such as `LENGTH_MEASURE(1.)`.
    Typed(#[allow(dead_code)] String, Vec<V>),
    Null,
}

impl V {
    fn r(&self) -> Option<usize> {
        if let V::Ref(i) = self { Some(*i) } else { None }
    }
    fn n(&self) -> Option<f64> {
        match self {
            V::Num(x) => Some(*x),
            V::Typed(_, a) => a.first().and_then(|v| v.n()),
            _ => None,
        }
    }
    fn list(&self) -> &[V] {
        if let V::List(l) = self { l } else { &[] }
    }
    /// `.T.` is true; anything else (`.F.`, missing) is false.
    fn flag(&self) -> bool {
        matches!(self, V::En(s) if s == "T")
    }
}

/// One `#12 = NAME(...)` line. A complex entity `#12 = (A(...) B(...))` has several parts.
#[derive(Debug, Default)]
struct Inst {
    parts: Vec<(String, Vec<V>)>,
}

impl Inst {
    fn name(&self) -> &str {
        self.parts.first().map(|p| p.0.as_str()).unwrap_or("")
    }
    fn part(&self, name: &str) -> Option<&Vec<V>> {
        self.parts.iter().find(|p| p.0 == name).map(|p| &p.1)
    }
    fn args(&self) -> &[V] {
        self.parts.first().map(|p| p.1.as_slice()).unwrap_or(&[])
    }
    fn arg(&self, i: usize) -> &V {
        self.args().get(i).unwrap_or(&V::Null)
    }
}

struct Lex<'a> {
    b: &'a [u8],
    i: usize,
    /// How many brackets are open.
    depth: usize,
    too_deep: bool,
}

impl<'a> Lex<'a> {
    fn ws(&mut self) {
        loop {
            while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
            // Past the end of a file that was cut short.
            self.i = self.i.min(self.b.len());
            if self.b[self.i..].starts_with(b"/*") {
                match self.b[self.i..].windows(2).position(|w| w == b"*/") {
                    Some(k) => self.i += k + 2,
                    None => self.i = self.b.len(),
                }
            } else {
                return;
            }
        }
    }
    fn peek(&mut self) -> u8 {
        self.ws();
        *self.b.get(self.i).unwrap_or(&0)
    }
    fn word(&mut self) -> String {
        let s = self.i;
        while self.i < self.b.len() && (self.b[self.i].is_ascii_alphanumeric() || self.b[self.i] == b'_') {
            self.i += 1;
        }
        String::from_utf8_lossy(&self.b[s..self.i]).to_uppercase()
    }
    fn list(&mut self) -> Vec<V> {
        // at '('
        self.i += 1;
        self.depth += 1;
        if self.depth > DEEPEST {
            // Nothing after this can be trusted: stop reading.
            self.too_deep = true;
            self.i = self.b.len();
        }
        let mut out = vec![];
        loop {
            match self.peek() {
                b')' => {
                    self.i += 1;
                    break;
                }
                b',' => self.i += 1,
                0 => break,
                _ => out.push(self.value()),
            }
        }
        self.depth -= 1;
        out
    }
    fn value(&mut self) -> V {
        match self.peek() {
            b'#' => {
                self.i += 1;
                let s = self.i;
                while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
                    self.i += 1;
                }
                V::Ref(std::str::from_utf8(&self.b[s..self.i]).ok().and_then(|t| t.parse().ok()).unwrap_or(0))
            }
            b'\'' => {
                self.i += 1;
                let mut s = Vec::new();
                while self.i < self.b.len() {
                    if self.b[self.i] == b'\'' {
                        if self.b.get(self.i + 1) == Some(&b'\'') {
                            s.push(b'\'');
                            self.i += 2;
                            continue;
                        }
                        self.i += 1;
                        break;
                    }
                    s.push(self.b[self.i]);
                    self.i += 1;
                }
                V::Str(String::from_utf8_lossy(&s).to_string())
            }
            b'(' => V::List(self.list()),
            b'$' | b'*' => {
                self.i += 1;
                V::Null
            }
            b'.' if self.b.get(self.i + 1).map(|c| c.is_ascii_alphabetic()).unwrap_or(false) => {
                self.i += 1;
                let w = self.word();
                if self.b.get(self.i) == Some(&b'.') {
                    self.i += 1;
                }
                V::En(w)
            }
            c if c.is_ascii_digit() || c == b'-' || c == b'+' || c == b'.' => {
                let s = self.i;
                self.i += 1;
                while self.i < self.b.len() {
                    let c = self.b[self.i];
                    let exp = (c == b'-' || c == b'+') && matches!(self.b[self.i - 1], b'e' | b'E');
                    if c.is_ascii_digit() || c == b'.' || c == b'e' || c == b'E' || exp {
                        self.i += 1;
                    } else {
                        break;
                    }
                }
                // STEP writes "1." and "1.E-3": give the dot a digit so Rust reads it.
                let t = String::from_utf8_lossy(&self.b[s..self.i]).replace(".E", ".0E").replace(".e", ".0e");
                match t.trim_end_matches('.').parse::<f64>() {
                    Ok(v) if v.is_finite() => V::Num(v),
                    _ => V::Null,
                }
            }
            c if c.is_ascii_alphabetic() => {
                let w = self.word();
                if self.peek() == b'(' {
                    V::Typed(w, self.list())
                } else {
                    V::En(w)
                }
            }
            _ => {
                self.i += 1;
                V::Null
            }
        }
    }
}

fn parse(text: &str) -> Result<HashMap<usize, Inst>, String> {
    let b = text.as_bytes();
    if !text.contains("ISO-10303-21") {
        return Err("That doesn't look like a STEP file (no ISO-10303-21 header).".into());
    }
    let start = text.find("DATA;").or_else(|| text.find("DATA\n")).ok_or("The STEP file has no DATA section.")?;
    let mut lx = Lex { b, i: start + 5, depth: 0, too_deep: false };
    let mut map = HashMap::new();
    loop {
        if lx.peek() != b'#' {
            // ENDSEC, or junk: skip to the next statement.
            if lx.i >= b.len() || b[lx.i..].starts_with(b"ENDSEC") {
                break;
            }
            while lx.i < b.len() && b[lx.i] != b';' {
                lx.i += 1;
            }
            lx.i += 1;
            continue;
        }
        let id = lx.value().r().unwrap_or(0);
        if lx.peek() != b'=' {
            continue;
        }
        lx.i += 1;
        let mut inst = Inst::default();
        if lx.peek() == b'(' {
            lx.i += 1;
            while lx.peek().is_ascii_alphabetic() {
                let w = lx.word();
                let args = if lx.peek() == b'(' { lx.list() } else { vec![] };
                inst.parts.push((w, args));
            }
            if lx.peek() == b')' {
                lx.i += 1;
            }
        } else {
            let w = lx.word();
            let args = if lx.peek() == b'(' { lx.list() } else { vec![] };
            inst.parts.push((w, args));
        }
        map.insert(id, inst);
        // To the end of the statement (strings were consumed above, so a ';' here is the real one).
        while lx.i < b.len() && b[lx.i] != b';' {
            lx.i += 1;
        }
        lx.i += 1;
    }
    if lx.too_deep {
        return Err("The STEP file is damaged (brackets nested without end). Export it again from your CAD program.".into());
    }
    Ok(map)
}

// ---------------------------------------------------------------- vectors

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: P3) -> P3 {
    let n = norm(a);
    if n < 1e-300 { [0.0, 0.0, 1.0] } else { mul(a, 1.0 / n) }
}

/// A placement: where, which way is "up" (z), and the x direction square to it.
#[derive(Clone, Copy)]
struct Frame {
    o: P3,
    z: P3,
    x: P3,
}
impl Frame {
    fn y(&self) -> P3 {
        cross(self.z, self.x)
    }
}

// ---------------------------------------------------------------- the model

enum Surf {
    Plane { n: P3 },
    Cylinder { o: P3, axis: P3, r: f64 },
    /// Swept straight along a direction (a wall when that direction is "up").
    Extrusion { dir: P3 },
    /// Cones, tori, spheres, free-form surfaces...
    Other,
}

struct Face {
    /// The face's entity number in the file.
    id: usize,
    surf: Surf,
    /// Does the face's outward side agree with the surface's own normal?
    sense: bool,
    /// Edge loops as points in the file's coordinates (mm).
    loops: Vec<Vec<P3>>,
}

struct Model {
    m: HashMap<usize, Inst>,
    /// File units to mm.
    scale: f64,
    notes: Vec<String>,
    odd_edges: usize,
}

impl Model {
    fn get(&self, id: usize) -> Option<&Inst> {
        self.m.get(&id)
    }
    fn point(&self, id: usize) -> Option<P3> {
        let i = self.get(id)?;
        if i.name() != "CARTESIAN_POINT" {
            return None;
        }
        let l = i.arg(1).list();
        let p = [l.first()?.n()?, l.get(1).and_then(|v| v.n()).unwrap_or(0.0), l.get(2).and_then(|v| v.n()).unwrap_or(0.0)];
        p.iter().all(|v| v.abs() < FAR).then_some(p)
    }
    fn dir(&self, id: usize) -> Option<P3> {
        let i = self.get(id)?;
        let l = i.arg(1).list();
        Some(unit([l.first()?.n()?, l.get(1).and_then(|v| v.n()).unwrap_or(0.0), l.get(2).and_then(|v| v.n()).unwrap_or(0.0)]))
    }
    fn frame(&self, id: usize) -> Option<Frame> {
        let i = self.get(id)?;
        let o = self.point(i.arg(1).r()?)?;
        let z = i.arg(2).r().and_then(|d| self.dir(d)).unwrap_or([0.0, 0.0, 1.0]);
        let mut x = i.arg(3).r().and_then(|d| self.dir(d)).unwrap_or(if z[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] });
        x = sub(x, mul(z, dot(x, z)));
        if norm(x) < 1e-9 {
            x = if z[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
            x = sub(x, mul(z, dot(x, z)));
        }
        Some(Frame { o, z, x: unit(x) })
    }
    fn vertex(&self, id: usize) -> Option<P3> {
        let i = self.get(id)?;
        self.point(i.arg(1).r()?)
    }

    /// The curve an edge lies on, with wrappers (surface curves, trimmed curves) peeled off.
    fn curve(&self, mut id: usize) -> Option<&Inst> {
        for _ in 0..8 {
            let i = self.get(id)?;
            match i.name() {
                "SURFACE_CURVE" | "SEAM_CURVE" | "INTERSECTION_CURVE" | "TRIMMED_CURVE" => id = i.arg(1).r()?,
                _ => return Some(i),
            }
        }
        None
    }

    /// An edge as points from its start vertex to its end vertex (file units).
    fn edge(&mut self, id: usize) -> Option<Vec<P3>> {
        let e = self.get(id)?;
        let (v1, v2) = (e.arg(1).r()?, e.arg(2).r()?);
        let (p1, p2) = (self.vertex(v1)?, self.vertex(v2)?);
        let same = e.arg(4).flag();
        let closed = v1 == v2 || norm(sub(p1, p2)) < 1e-9;
        let tol = TOL / self.scale;
        let c = e.arg(3).r().and_then(|c| self.curve(c));
        let out = match c.map(|c| c.name()) {
            Some("LINE") => vec![p1, p2],
            Some("CIRCLE") | Some("ELLIPSE") => {
                let c = c.unwrap();
                let f = self.frame(c.arg(1).r()?)?;
                let (a, b) = if c.name() == "CIRCLE" { let r = c.arg(2).n()?; (r, r) } else { (c.arg(2).n()?, c.arg(3).n()?) };
                if !(a > 0.0 && b > 0.0 && a.max(b) < FAR) {
                    return Some(vec![p1, p2]);
                }
                let y = f.y();
                let ang = |p: P3| (dot(sub(p, f.o), y) / b).atan2(dot(sub(p, f.o), f.x) / a);
                let (a1, a2) = (ang(p1), ang(p2));
                let tau = std::f64::consts::TAU;
                let mut sweep = if same { (a2 - a1).rem_euclid(tau) } else { -((a1 - a2).rem_euclid(tau)) };
                if closed || sweep.abs() < 1e-9 {
                    sweep = if same { tau } else { -tau };
                }
                let step = 2.0 * (1.0 - (tol / a.max(b)).min(1.0)).acos();
                let n = ((sweep.abs() / step.max(1e-3)).ceil() as usize).clamp(2, 720);
                let mut pts: Vec<P3> = (0..=n)
                    .map(|k| {
                        let t = a1 + sweep * k as f64 / n as f64;
                        add(f.o, add(mul(f.x, a * t.cos()), mul(y, b * t.sin())))
                    })
                    .collect();
                pts[0] = p1;
                pts[n] = p2;
                pts
            }
            Some("POLYLINE") => {
                let ids: Vec<usize> = c.unwrap().arg(1).list().iter().filter_map(|v| v.r()).collect();
                let pts: Vec<P3> = ids.iter().filter_map(|&i| self.point(i)).collect();
                between(pts, p1, p2, closed, same)
            }
            Some(_) if c.unwrap().part("B_SPLINE_CURVE_WITH_KNOTS").is_some() => match self.bspline(c.unwrap()) {
                Some(pts) => between(pts, p1, p2, closed, same),
                None => vec![p1, p2],
            },
            _ => {
                self.odd_edges += 1;
                vec![p1, p2]
            }
        };
        Some(out)
    }

    /// Points along a B-spline curve (rational or not), over its whole length.
    fn bspline(&self, c: &Inst) -> Option<Vec<P3>> {
        // Simple form: one entity. Complex form: the same fields spread over several parts.
        let (deg, cps, mults, knots) = if c.parts.len() == 1 {
            (c.arg(1).n()? as usize, c.arg(2).list(), c.arg(6).list(), c.arg(7).list())
        } else {
            let b = c.part("B_SPLINE_CURVE")?;
            let k = c.part("B_SPLINE_CURVE_WITH_KNOTS")?;
            (b.first()?.n()? as usize, b.get(1)?.list(), k.first()?.list(), k.get(1)?.list())
        };
        let weights: Vec<f64> = c.part("RATIONAL_B_SPLINE_CURVE").and_then(|w| w.first()).map(|w| w.list().iter().filter_map(|v| v.n()).collect()).unwrap_or_default();
        let ctrl: Vec<P3> = cps.iter().filter_map(|v| v.r()).filter_map(|i| self.point(i)).collect();
        let n = ctrl.len();
        // A curve needs more points than its degree, and one knot for each point and degree.
        if deg < 1 || deg > 100 || n <= deg {
            return None;
        }
        let mut kn: Vec<f64> = vec![];
        for (m, k) in mults.iter().zip(knots.iter()) {
            let (m, k) = (m.n()? as usize, k.n()?);
            if m > n + deg + 1 - kn.len() {
                return None;
            }
            kn.resize(kn.len() + m, k);
        }
        if kn.len() != n + deg + 1 {
            return None;
        }
        let (lo, hi) = (kn[deg], kn[n]);
        let samples = (n * 12).clamp(24, 600);
        let mut out = Vec::with_capacity(samples + 1);
        let mut k = deg;
        for s in 0..=samples {
            let u = lo + (hi - lo) * s as f64 / samples as f64;
            // The knot span holding u, then de Boor on homogeneous points.
            while k < n - 1 && u >= kn[k + 1] {
                k += 1;
            }
            let mut d: Vec<[f64; 4]> = (0..=deg)
                .map(|j| {
                    let i = k - deg + j;
                    let w = weights.get(i).copied().unwrap_or(1.0);
                    [ctrl[i][0] * w, ctrl[i][1] * w, ctrl[i][2] * w, w]
                })
                .collect();
            for r in 1..=deg {
                for j in (r..=deg).rev() {
                    let i = k - deg + j;
                    let den = kn[i + deg - r + 1] - kn[i];
                    let a = if den.abs() < 1e-14 { 0.0 } else { (u - kn[i]) / den };
                    for q in 0..4 {
                        d[j][q] = (1.0 - a) * d[j - 1][q] + a * d[j][q];
                    }
                }
            }
            let w = if d[deg][3].abs() < 1e-14 { 1.0 } else { d[deg][3] };
            out.push([d[deg][0] / w, d[deg][1] / w, d[deg][2] / w]);
        }
        out.iter().flatten().all(|v| v.abs() < FAR).then_some(out)
    }

    fn surface(&self, id: usize) -> Surf {
        let Some(s) = self.get(id) else { return Surf::Other };
        match s.name() {
            "PLANE" => s.arg(1).r().and_then(|f| self.frame(f)).map(|f| Surf::Plane { n: f.z }).unwrap_or(Surf::Other),
            "CYLINDRICAL_SURFACE" => match (s.arg(1).r().and_then(|f| self.frame(f)), s.arg(2).n()) {
                (Some(f), Some(r)) => Surf::Cylinder { o: f.o, axis: f.z, r },
                _ => Surf::Other,
            },
            "SURFACE_OF_LINEAR_EXTRUSION" => s.arg(2).r().and_then(|v| self.get(v)).and_then(|v| v.arg(1).r()).and_then(|d| self.dir(d)).map(|dir| Surf::Extrusion { dir }).unwrap_or(Surf::Other),
            _ => Surf::Other,
        }
    }

    fn faces(&mut self) -> Vec<Face> {
        let mut ids: Vec<usize> = self.m.iter().filter(|(_, i)| matches!(i.name(), "ADVANCED_FACE" | "FACE_SURFACE")).map(|(k, _)| *k).collect();
        ids.sort_unstable();
        let mut out = vec![];
        for id in ids {
            let f = &self.m[&id];
            let bounds: Vec<usize> = f.arg(1).list().iter().filter_map(|v| v.r()).collect();
            let Some(surf_id) = f.arg(2).r() else { continue };
            let sense = f.arg(3).flag();
            let mut loops = vec![];
            for b in bounds {
                let Some(lp) = self.get(b).and_then(|b| b.arg(1).r()) else { continue };
                let Some(l) = self.get(lp) else { continue };
                if l.name() != "EDGE_LOOP" {
                    continue;
                }
                let oes: Vec<usize> = l.arg(1).list().iter().filter_map(|v| v.r()).collect();
                let mut pts: Vec<P3> = vec![];
                for oe in oes {
                    let Some(o) = self.get(oe) else { continue };
                    let (Some(edge), fwd) = (o.arg(3).r(), o.arg(4).flag()) else { continue };
                    let Some(mut e) = self.edge(edge) else { continue };
                    if !fwd {
                        e.reverse();
                    }
                    for p in e {
                        if pts.last().map(|q| norm(sub(*q, p)) > 1e-9).unwrap_or(true) {
                            pts.push(p);
                        }
                    }
                }
                if pts.len() > 1 && norm(sub(pts[0], *pts.last().unwrap())) < 1e-9 {
                    pts.pop();
                }
                if pts.len() >= 2 {
                    loops.push(pts.into_iter().map(|p| mul(p, self.scale)).collect());
                }
            }
            let surf = match self.surface(surf_id) {
                Surf::Cylinder { o, axis, r } => Surf::Cylinder { o: mul(o, self.scale), axis, r: r * self.scale },
                s => s,
            };
            out.push(Face { id, surf, sense, loops });
        }
        out
    }
}

/// The run of a sampled curve between two points on it (the edge's ends), in the edge's direction.
fn between(pts: Vec<P3>, p1: P3, p2: P3, closed: bool, same: bool) -> Vec<P3> {
    if pts.len() < 2 {
        return vec![p1, p2];
    }
    let near = |p: P3| pts.iter().enumerate().min_by(|a, b| norm(sub(*a.1, p)).total_cmp(&norm(sub(*b.1, p)))).map(|x| x.0).unwrap_or(0);
    let mut out: Vec<P3>;
    if closed {
        out = pts;
        if !same {
            out.reverse();
        }
        return out;
    }
    let (i1, i2) = (near(p1), near(p2));
    if same && i1 <= i2 {
        out = pts[i1..=i2].to_vec();
    } else if !same && i2 <= i1 {
        out = pts[i2..=i1].to_vec();
        out.reverse();
    } else if same {
        // Runs over the seam of a closed curve.
        out = pts[i1..].to_vec();
        out.extend_from_slice(&pts[1..=i2]);
    } else {
        out = pts[i2..].to_vec();
        out.extend_from_slice(&pts[1..=i1]);
        out.reverse();
    }
    if out.len() < 2 {
        return vec![p1, p2];
    }
    out[0] = p1;
    let n = out.len() - 1;
    out[n] = p2;
    out
}

/// One length unit in mm, with its name.
fn unit_mm(i: &Inst) -> Option<(f64, &'static str)> {
    i.part("LENGTH_UNIT")?;
    if let Some(c) = i.part("CONVERSION_BASED_UNIT") {
        let name = match c.first() { Some(V::Str(s)) => s.to_uppercase(), _ => String::new() };
        if name.contains("INCH") {
            return Some((25.4, "inches"));
        }
        if name.contains("FOOT") || name.contains("FEET") {
            return Some((304.8, "feet"));
        }
    }
    let prefix = match i.part("SI_UNIT")?.first() { Some(V::En(p)) => p.as_str(), _ => "" };
    Some(match prefix {
        "MILLI" => (1.0, "mm"),
        "CENTI" => (10.0, "cm"),
        "DECI" => (100.0, "dm"),
        "MICRO" => (0.001, "microns"),
        _ => (1000.0, "meters"),
    })
}

/// The unit the part is drawn in: mm in one of it, and its name.
///
/// A file can hold several length units: an inch is defined from a millimetre, and a density
/// brings its own metre. The one that counts is the one the shape's own context names.
fn length_scale(m: &HashMap<usize, Inst>) -> (f64, &'static str) {
    let mut ids: Vec<usize> = m.keys().copied().collect();
    ids.sort_unstable();
    let of_shape = ids.iter().filter_map(|id| m[id].part("GLOBAL_UNIT_ASSIGNED_CONTEXT")).find_map(|a| a.first()?.list().iter().find_map(|u| unit_mm(m.get(&u.r()?)?)));
    // No context that says so: an inch counts before the millimetre it is made from, and a
    // small unit before the metre of a density.
    of_shape.or_else(|| ids.iter().filter_map(|id| unit_mm(&m[id])).max_by_key(|u| (matches!(u.1, "inches" | "feet"), u.1 != "meters"))).unwrap_or((1.0, "mm"))
}

// ---------------------------------------------------------------- looking down at the part

pub const UPS: [&str; 6] = ["+z", "-z", "+y", "-y", "+x", "-x"];

/// The view for an "up" direction: x and y across the bed, z toward the spindle. Always a
/// turn of the part, never a mirror image.
fn view(up: &str) -> [P3; 3] {
    let (ez, ex): (P3, P3) = match up {
        "-z" => ([0.0, 0.0, -1.0], [1.0, 0.0, 0.0]),
        "+y" => ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
        "-y" => ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0]),
        "+x" => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        "-x" => ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        _ => ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
    };
    [ex, cross(ez, ex), ez]
}

fn area2(p: &[P]) -> f64 {
    (0..p.len()).map(|i| { let (a, b) = (p[i], p[(i + 1) % p.len()]); a[0] * b[1] - b[0] * a[1] }).sum()
}

/// What can be cut from one side of the part.
struct Found {
    shapes: Vec<Shape>,
    size: [f64; 3],
    /// Area of the pocket floors seen from this side (mm²): the side with more is the better "up".
    pocket_area: f64,
    underside: usize,
    uncuttable: usize,
    counts: [usize; 4], // outlines, openings, pockets, drilled holes
}

fn extract(faces: &[Face], up: &str) -> Option<Found> {
    let [ex, ey, ez] = view(up);
    let to = |p: P3| -> P3 { [dot(p, ex), dot(p, ey), dot(p, ez)] };
    let mut lo = [f64::MAX; 3];
    let mut hi = [f64::MIN; 3];
    for f in faces {
        for l in &f.loops {
            for &p in l {
                let q = to(p);
                for k in 0..3 {
                    lo[k] = lo[k].min(q[k]);
                    hi[k] = hi[k].max(q[k]);
                }
            }
        }
    }
    if lo[0] > hi[0] {
        return None;
    }
    let (zmin, zmax) = (lo[2], hi[2]);
    let flat = |l: &Vec<P3>| -> Vec<P> { l.iter().map(|&p| { let q = to(p); [q[0] - lo[0], q[1] - lo[1]] }).collect() };
    let ccw = |mut p: Vec<P>| -> Vec<P> {
        if area2(&p) < 0.0 {
            p.reverse();
        }
        p
    };
    let mut out = Found { shapes: vec![], size: [hi[0] - lo[0], hi[1] - lo[1], zmax - zmin], pocket_area: 0.0, underside: 0, uncuttable: 0, counts: [0; 4] };
    let mut n = 0;
    let mut shape = |polys: Vec<Vec<P>>, name: String, layer: &str, extra: serde_json::Value| -> Shape {
        n += 1;
        Shape {
            id: format!("st{n}"),
            name,
            layer: layer.into(),
            polys: polys.into_iter().map(|pts| ShapePoly { pts, closed: true }).collect(),
            tabs: vec![],
            extra: extra.as_object().cloned().unwrap_or_default(),
        }
    };
    // Round floors and openings already found, so a drilled hole isn't added twice: (x, y, r).
    let mut rounds: Vec<[f64; 3]> = vec![];
    let round_of = |p: &[P]| -> Option<[f64; 3]> {
        if p.len() < 8 {
            return None;
        }
        // Points spaced evenly round a circle average out to its centre, and all sit on the rim.
        let k = p.len() as f64;
        let c = [p.iter().map(|q| q[0]).sum::<f64>() / k, p.iter().map(|q| q[1]).sum::<f64>() / k];
        let r = p.iter().map(|q| (q[0] - c[0]).hypot(q[1] - c[1])).sum::<f64>() / k;
        p.iter().all(|q| ((q[0] - c[0]).hypot(q[1] - c[1]) - r).abs() < 0.02).then_some([c[0], c[1], r])
    };
    let mut cylinders: Vec<([f64; 3], f64, Vec<f64>)> = vec![]; // (x, y, r), lowest z, angles covered
    // Every level face (floors and ceilings) above the bottom, to tell an opening that goes
    // right through from a pocket cut into the underside.
    let level: Vec<Vec<Vec<P>>> = faces
        .iter()
        .filter(|f| matches!(&f.surf, Surf::Plane { n } if dot(*n, ez).abs() > 1.0 - 1e-6) && !f.loops.is_empty())
        .filter(|f| f.loops[0].iter().map(|&p| to(p)[2]).fold(f64::MAX, f64::min) > zmin + 0.01)
        .map(|f| f.loops.iter().map(flat).collect())
        .collect();
    let inside = |l: &[P], q: P| -> bool {
        let mut c = false;
        for i in 0..l.len() {
            let (a, b) = (l[i], l[(i + 1) % l.len()]);
            if (a[1] > q[1]) != (b[1] > q[1]) && q[0] < a[0] + (q[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
                c = !c;
            }
        }
        c
    };
    // A point just inside a counter-clockwise loop.
    let point_in = |l: &[P]| -> Option<P> {
        (0..l.len()).find_map(|i| {
            let (a, b) = (l[i], l[(i + 1) % l.len()]);
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let len = dx.hypot(dy);
            if len < 1e-6 {
                return None;
            }
            let e = (len * 0.25).min(0.05);
            let q = [(a[0] + b[0]) / 2.0 - dy / len * e, (a[1] + b[1]) / 2.0 + dx / len * e];
            inside(l, q).then_some(q)
        })
    };
    // Upright round walls and how high each reaches: (x, y, r, top z).
    let walls: Vec<[f64; 4]> = faces
        .iter()
        .filter_map(|f| match &f.surf {
            Surf::Cylinder { o, axis, r } if dot(*axis, ez).abs() > 1.0 - 1e-6 && !f.loops.is_empty() => {
                let c = to(*o);
                Some([c[0] - lo[0], c[1] - lo[1], *r, f.loops.iter().flatten().map(|&p| to(p)[2]).fold(f64::MIN, f64::max)])
            }
            _ => None,
        })
        .collect();
    let covered = |l: &[P]| -> bool {
        // A round hole whose wall stops short of the top was drilled part-way from underneath.
        if let Some(c) = round_of(l) {
            let same: Vec<&[f64; 4]> = walls.iter().filter(|w| (w[0] - c[0]).hypot(w[1] - c[1]) < 0.02 && (w[2] - c[2]).abs() < 0.02).collect();
            if !same.is_empty() && same.iter().all(|w| w[3] < zmax - 0.01) {
                return true;
            }
        }
        match point_in(l) {
            Some(q) => level.iter().any(|loops| loops.iter().filter(|k| inside(k, q)).count() % 2 == 1),
            None => false,
        }
    };

    for f in faces {
        if f.loops.is_empty() {
            continue;
        }
        let fz = |l: &Vec<P3>| l.iter().map(|&p| to(p)[2]).fold(f64::MAX, f64::min);
        match &f.surf {
            Surf::Plane { n } => {
                let nz = dot(*n, ez) * if f.sense { 1.0 } else { -1.0 };
                if nz.abs() < 1e-6 {
                    continue; // a wall
                }
                if nz.abs() < 1.0 - 1e-6 {
                    out.uncuttable += 1; // sloped: a chamfer or a draft angle
                    continue;
                }
                let z = fz(&f.loops[0]);
                let mut loops: Vec<Vec<P>> = f.loops.iter().map(flat).filter(|l| l.len() > 2).map(ccw).collect();
                if loops.is_empty() {
                    continue;
                }
                // The outer edge is the loop that holds the others: the biggest.
                loops.sort_by(|a, b| area2(b).partial_cmp(&area2(a)).unwrap());
                if nz < 0.0 {
                    if z > zmin + 1e-3 {
                        out.underside += 1;
                        continue;
                    }
                    // The bottom: its outer edge is the part's outline, its holes go right through.
                    let mut it = loops.into_iter();
                    out.counts[0] += 1;
                    let name = if out.counts[0] > 1 { format!("Outline {}", out.counts[0]) } else { "Outline".to_string() };
                    out.shapes.push(shape(vec![it.next().unwrap()], name, "Outline", json!({"through": true, "feature": "outline"})));
                    for l in it {
                        if covered(&l) {
                            out.underside += 1; // a pocket cut into the underside, not an opening
                            continue;
                        }
                        if let Some(r) = round_of(&l) {
                            rounds.push(r);
                        }
                        out.counts[1] += 1;
                        let name = match round_of(&l) {
                            Some(r) => format!("Hole Ø{:.2}", r[2] * 2.0),
                            None => format!("Opening {}", out.counts[1]),
                        };
                        out.shapes.push(shape(vec![l], name, "Through", json!({"through": true, "feature": "hole"})));
                    }
                } else if z < zmax - 0.01 && z > zmin + 0.01 {
                    // A floor below the top: pocket down to it, around whatever stands in it.
                    let depth = ((zmax - z) * 1e4).round() / 1e4;
                    out.pocket_area += area2(&loops[0]) / 2.0;
                    if loops.len() == 1 {
                        if let Some(r) = round_of(&loops[0]) {
                            rounds.push(r);
                        }
                    }
                    out.counts[2] += 1;
                    let name = match (loops.len(), round_of(&loops[0])) {
                        (1, Some(r)) => format!("Blind hole Ø{:.2}, {:.2} deep", r[2] * 2.0, depth),
                        _ => format!("Pocket {:.2} deep", depth),
                    };
                    out.shapes.push(shape(loops, name, &format!("Depth {depth:.2}"), json!({"depth": depth, "feature": "pocket"})));
                }
            }
            Surf::Cylinder { o, axis, r } => {
                if dot(*axis, ez).abs() < 1.0 - 1e-6 {
                    if dot(*axis, ez).abs() > 1e-6 || f.sense {
                        out.uncuttable += 1; // a round-over, or a hole drilled in from the side
                    } else {
                        out.uncuttable += 1;
                    }
                    continue;
                }
                if f.sense {
                    continue; // the outside of a boss or a rounded corner: a wall
                }
                let c = to(*o);
                let c2 = [c[0] - lo[0], c[1] - lo[1]];
                let zlow = f.loops.iter().map(fz).fold(f64::MAX, f64::min);
                let angs: Vec<f64> = f.loops.iter().flatten().map(|&p| { let q = to(p); (q[1] - c[1]).atan2(q[0] - c[0]) }).collect();
                match cylinders.iter_mut().find(|k| (k.0[0] - c2[0]).hypot(k.0[1] - c2[1]) < 0.01 && (k.0[2] - r).abs() < 0.01) {
                    Some(k) => {
                        k.1 = k.1.min(zlow);
                        k.2.extend(angs);
                    }
                    None => cylinders.push(([c2[0], c2[1], *r], zlow, angs)),
                }
            }
            Surf::Extrusion { dir } => {
                if dot(*dir, ez).abs() < 1.0 - 1e-6 {
                    out.uncuttable += 1;
                }
            }
            Surf::Other => out.uncuttable += 1,
        }
    }
    // Drilled holes that end in a point: a full round wall that stops above the bottom, with no
    // flat floor of its own size.
    for (c, zlow, mut angs) in cylinders {
        if zlow < zmin + 1e-3 || zlow > zmax - 1e-3 || rounds.iter().any(|r| (r[0] - c[0]).hypot(r[1] - c[1]) < 0.02 && (r[2] - c[2]).abs() < 0.02) {
            continue;
        }
        angs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut gap: f64 = angs.first().map(|a| a + std::f64::consts::TAU - angs.last().unwrap()).unwrap_or(9.0);
        for w in angs.windows(2) {
            gap = gap.max(w[1] - w[0]);
        }
        if gap > 0.6 {
            continue; // only part of a circle: a rounded inside corner, not a hole
        }
        let depth = ((zmax - zlow) * 1e4).round() / 1e4;
        let step = 2.0 * (1.0 - (TOL / c[2]).min(1.0)).acos();
        let k = ((std::f64::consts::TAU / step.max(1e-3)).ceil() as usize).clamp(16, 720);
        let pts: Vec<P> = (0..k).map(|i| { let a = std::f64::consts::TAU * i as f64 / k as f64; [c[0] + c[2] * a.cos(), c[1] + c[2] * a.sin()] }).collect();
        out.counts[3] += 1;
        out.shapes.push(shape(vec![pts], format!("Drilled hole Ø{:.2}, {:.2} deep", c[2] * 2.0, depth), &format!("Depth {depth:.2}"), json!({"depth": depth, "feature": "hole"})));
    }
    Some(out)
}

pub struct Part {
    pub shapes: Vec<Shape>,
    /// Width, height and thickness as it sits on the bed (mm).
    pub size: [f64; 3],
    pub up: String,
    pub notes: Vec<String>,
}

/// Read a STEP file. `up` picks which side of the part faces the spindle ("+z", "-y"...);
/// without it, the part is laid on its biggest side with the pockets facing up.
pub fn read(text: &str, up: Option<&str>) -> Result<Part, String> {
    let m = parse(text)?;
    let (scale, unit_name) = length_scale(&m);
    let mut model = Model { m, scale, notes: vec![], odd_edges: 0 };
    let faces = model.faces();
    if faces.is_empty() {
        return Err("No solid faces were found in that STEP file. RouterCraft reads solid parts (B-rep), not meshes or drawings.".into());
    }
    let solids = model.m.values().filter(|i| matches!(i.name(), "MANIFOLD_SOLID_BREP" | "BREP_WITH_VOIDS")).count();
    let up: String = match up.filter(|u| UPS.contains(u)) {
        Some(u) => u.to_string(),
        None => {
            // Lie it flat: the thinnest way up that has a flat bottom to stand on. Of the two
            // sides, the one showing more pocket floor (fewer features hidden underneath) faces up.
            let size = extract(&faces, "+z").map(|f| f.size).unwrap_or([1.0; 3]);
            // In the "+z" view the sizes are along X, Y, Z.
            let mut axes = [("x", size[0]), ("y", size[1]), ("z", size[2])];
            axes.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap().then(b.0.cmp(a.0)));
            let score = |u: &str| extract(&faces, u).filter(|f| f.counts[0] > 0).map(|f| f.pocket_area - 1e6 * f.underside as f64);
            let mut pick = format!("+{}", axes[0].0);
            for (axis, _) in axes {
                let (a, b) = (format!("+{axis}"), format!("-{axis}"));
                match (score(&a), score(&b)) {
                    (None, None) => continue,
                    (sa, sb) => pick = if sb.unwrap_or(f64::MIN) > sa.unwrap_or(f64::MIN) + 1e-6 { b } else { a },
                }
                break;
            }
            pick
        }
    };
    let found = extract(&faces, &up).ok_or("The STEP file's faces have no edges RouterCraft can read.")?;
    let mut notes = model.notes;
    if found.counts[0] == 0 {
        return Err(format!("Looking at the part from its {up} side, it has no flat bottom to take an outline from. Try another side as the top."));
    }
    let [w, h, t] = found.size;
    let c = found.counts;
    let mut parts = vec![format!("{} outline{}", c[0], if c[0] == 1 { "" } else { "s" })];
    if c[1] > 0 {
        parts.push(format!("{} through hole{}/opening{}", c[1], if c[1] == 1 { "" } else { "s" }, if c[1] == 1 { "" } else { "s" }));
    }
    if c[2] > 0 {
        parts.push(format!("{} pocket{}/step{}", c[2], if c[2] == 1 { "" } else { "s" }, if c[2] == 1 { "" } else { "s" }));
    }
    if c[3] > 0 {
        parts.push(format!("{} drilled hole{}", c[3], if c[3] == 1 { "" } else { "s" }));
    }
    notes.push(format!("STEP part {w:.2} × {h:.2} × {t:.2} mm (file in {unit_name}), {up} side up: {}. Each shape has its depth: press Auto toolpaths.", parts.join(", ")));
    if found.uncuttable > 0 {
        notes.push(format!("{} (chamfers, rounded edges, 3D surfaces) can't be made with flat 2.5D cuts and {} left out.", counted(found.uncuttable, "sloped or curved face"), were(found.uncuttable)));
    }
    if found.underside > 0 {
        notes.push(format!("{} on the underside {} left out: that needs the part flipped over.", counted(found.underside, "feature"), were(found.underside)));
    }
    if solids > 1 {
        notes.push(format!("The file holds {solids} bodies; they are read together, where they sit in the file."));
        if model.m.values().any(|i| matches!(i.name(), "ITEM_DEFINED_TRANSFORMATION" | "MAPPED_ITEM")) {
            notes.push("It's an assembly: each part is read where it was drawn, not where the assembly puts it. If parts land on top of each other, export the one to cut by itself.".into());
        }
    }
    if model.odd_edges > 0 {
        notes.push(format!("{} of a kind RouterCraft doesn't know {} read as straight.", counted(model.odd_edges, "edge"), were(model.odd_edges)));
    }
    Ok(Part { shapes: found.shapes, size: found.size, up, notes })
}

// ---------------------------------------------------------------- colours, for painting the stock

/// A painted area of the model's top: loops (outer edge first, then holes) in mm from the
/// front-left corner of the model as it lies on the bed.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PaintRegion {
    pub color: String,
    pub loops: Vec<Vec<P>>,
}

/// The coloured faces on top of a STEP model of the stock (a board painted in areas, say).
#[derive(Debug, Clone, serde::Serialize)]
pub struct Paint {
    /// Width, depth and thickness as it lies on the bed (mm).
    pub size: [f64; 3],
    pub up: String,
    pub regions: Vec<PaintRegion>,
    pub notes: Vec<String>,
}

/// A colour entity as `#rrggbb` (COLOUR_RGB, or a named DRAUGHTING_PRE_DEFINED_COLOUR).
fn colour_hex(m: &Model, id: usize) -> Option<String> {
    let i = m.get(id)?;
    let hex = |r: f64, g: f64, b: f64| format!("#{:02x}{:02x}{:02x}", (r.clamp(0.0, 1.0) * 255.0).round() as u8, (g.clamp(0.0, 1.0) * 255.0).round() as u8, (b.clamp(0.0, 1.0) * 255.0).round() as u8);
    if let Some(a) = i.part("COLOUR_RGB") {
        return Some(hex(a.get(1)?.n()?, a.get(2)?.n()?, a.get(3)?.n()?));
    }
    if let Some(a) = i.part("DRAUGHTING_PRE_DEFINED_COLOUR") {
        let name = match a.first()? {
            V::Str(s) => s.to_lowercase(),
            _ => return None,
        };
        let c = match name.as_str() {
            "red" => (1.0, 0.0, 0.0),
            "green" => (0.0, 1.0, 0.0),
            "blue" => (0.0, 0.0, 1.0),
            "yellow" => (1.0, 1.0, 0.0),
            "magenta" => (1.0, 0.0, 1.0),
            "cyan" => (0.0, 1.0, 1.0),
            "black" => (0.0, 0.0, 0.0),
            "white" => (1.0, 1.0, 1.0),
            _ => return None,
        };
        return Some(hex(c.0, c.1, c.2));
    }
    None
}

/// The surface colour a style (or anything holding styles) leads to. Edge (curve) styles
/// are skipped: their colour is the lines', not the faces'.
fn style_colour(m: &Model, id: usize, depth: usize) -> Option<String> {
    if depth > 12 {
        return None;
    }
    let i = m.get(id)?;
    if matches!(i.name(), "CURVE_STYLE" | "POINT_STYLE" | "TEXT_STYLE" | "FILL_AREA_STYLE_HATCHING") {
        return None;
    }
    if let Some(c) = colour_hex(m, id) {
        return Some(c);
    }
    fn refs(v: &V, out: &mut Vec<usize>) {
        match v {
            V::Ref(r) => out.push(*r),
            V::List(l) | V::Typed(_, l) => l.iter().for_each(|x| refs(x, out)),
            _ => {}
        }
    }
    let mut ids = vec![];
    for (_, args) in &i.parts {
        args.iter().for_each(|a| refs(a, &mut ids));
    }
    ids.into_iter().find_map(|r| style_colour(m, r, depth + 1))
}

/// Faces under a body or shell (or the face itself).
fn faces_under(m: &Model, id: usize, depth: usize, out: &mut Vec<usize>) {
    let Some(i) = m.get(id) else { return };
    match i.name() {
        "ADVANCED_FACE" | "FACE_SURFACE" => out.push(id),
        n if depth < 4 && (n.contains("SHELL") || n.contains("BREP") || n.contains("SURFACE_MODEL") || n.contains("SOLID")) => {
            for a in i.args() {
                let mut ids = vec![];
                match a {
                    V::Ref(r) => ids.push(*r),
                    V::List(l) => ids.extend(l.iter().filter_map(|v| v.r())),
                    _ => {}
                }
                for r in ids {
                    faces_under(m, r, depth + 1, out);
                }
            }
        }
        _ => {}
    }
}

/// Read the colours on top of a STEP model of the stock. `up` picks the side that faces the
/// spindle; without it, the model lies on its biggest side with the coloured side up.
pub fn paint(text: &str, up: Option<&str>) -> Result<Paint, String> {
    let m = parse(text)?;
    let (scale, _) = length_scale(&m);
    let mut model = Model { m, scale, notes: vec![], odd_edges: 0 };
    let faces = model.faces();
    if faces.is_empty() {
        return Err("No solid faces were found in that STEP file. RouterCraft reads solid models (B-rep), not meshes or drawings.".into());
    }
    // Colours by face: a colour on the face itself wins over its body's, and an overriding style wins over both.
    let mut by_face: HashMap<usize, (u8, String)> = HashMap::new();
    let mut ids: Vec<usize> = model.m.keys().copied().collect();
    ids.sort_unstable();
    for id in ids {
        let i = &model.m[&id];
        let rank = match i.name() {
            "STYLED_ITEM" => 1,
            "OVER_RIDING_STYLED_ITEM" | "CONTEXT_DEPENDENT_OVER_RIDING_STYLED_ITEM" => 2,
            _ => continue,
        };
        let Some(item) = i.arg(2).r() else { continue };
        let styles: Vec<usize> = i.arg(1).list().iter().filter_map(|v| v.r()).collect();
        let Some(c) = styles.iter().find_map(|&s| style_colour(&model, s, 0)) else { continue };
        let mut fs = vec![];
        faces_under(&model, item, 0, &mut fs);
        let on_face = fs.len() == 1 && fs[0] == item;
        let rank = if on_face { rank + 1 } else { rank - 1 };
        for f in fs {
            if by_face.get(&f).map(|(r, _)| *r <= rank).unwrap_or(true) {
                by_face.insert(f, (rank, c.clone()));
            }
        }
    }
    if by_face.is_empty() {
        return Err("That STEP file has no colors on its faces. Color the top faces in your CAD program (in Fusion: Appearance, dragged onto faces) and export STEP AP214 or AP242, which keep colors.".into());
    }
    // The coloured top of one side: planar faces looking straight up at the top height.
    let top_of = |up: &str| -> ([f64; 3], Vec<PaintRegion>, f64) {
        let [ex, ey, ez] = view(up);
        let to = |p: P3| -> P3 { [dot(p, ex), dot(p, ey), dot(p, ez)] };
        let mut lo = [f64::MAX; 3];
        let mut hi = [f64::MIN; 3];
        for f in &faces {
            for l in &f.loops {
                for &p in l {
                    let q = to(p);
                    for k in 0..3 {
                        lo[k] = lo[k].min(q[k]);
                        hi[k] = hi[k].max(q[k]);
                    }
                }
            }
        }
        let mut regions = vec![];
        let mut area = 0.0;
        for f in &faces {
            let Surf::Plane { n } = &f.surf else { continue };
            if dot(*n, ez).abs() < 1.0 - 1e-6 || f.loops.is_empty() {
                continue;
            }
            if !f.loops.iter().flatten().all(|&p| (to(p)[2] - hi[2]).abs() < 0.01) {
                continue;
            }
            let Some((_, c)) = by_face.get(&f.id) else { continue };
            let loops: Vec<Vec<P>> = f.loops.iter().map(|l| l.iter().map(|&p| { let q = to(p); [q[0] - lo[0], q[1] - lo[1]] }).collect()).collect();
            area += area2(&loops[0]).abs() / 2.0;
            regions.push(PaintRegion { color: c.clone(), loops });
        }
        ([hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]], regions, area)
    };
    let up: String = match up.filter(|u| UPS.contains(u)) {
        Some(u) => u.to_string(),
        None => {
            // Lie it on its biggest side; of the two, the one with more colour on top faces up.
            let size = top_of("+z").0;
            let mut axes = [("x", size[0]), ("y", size[1]), ("z", size[2])];
            axes.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap().then(b.0.cmp(a.0)));
            let (a, b) = (format!("+{}", axes[0].0), format!("-{}", axes[0].0));
            if top_of(&b).2 > top_of(&a).2 + 1e-6 { b } else { a }
        }
    };
    let (size, regions, _) = top_of(&up);
    if regions.is_empty() {
        return Err(format!("The STEP model has colors, but none on its top ({up} side) faces. Color the top faces, or pick the side that faces up."));
    }
    let mut colours: Vec<&str> = regions.iter().map(|r| r.color.as_str()).collect();
    colours.sort_unstable();
    colours.dedup();
    let notes = vec![format!(
        "{} painted area{} in {} color{} on the {up} side of a {:.2} × {:.2} × {:.2} mm model.",
        regions.len(),
        if regions.len() == 1 { "" } else { "s" },
        colours.len(),
        if colours.len() == 1 { "" } else { "s" },
        size[0],
        size[1],
        size[2]
    )];
    Ok(Paint { size, up, regions, notes })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a tiny STEP file from flat faces: enough to describe plates with pockets and holes.
    struct W {
        s: String,
        n: usize,
    }
    impl W {
        fn new(unit: &str) -> W {
            let mut w = W { s: String::from("ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''),'2;1');\nENDSEC;\nDATA;\n"), n: 0 };
            w.s += &format!("#9000=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT({unit},.METRE.));\n");
            w
        }
        fn e(&mut self, body: String) -> usize {
            self.n += 1;
            self.s += &format!("#{}={};\n", self.n, body);
            self.n
        }
        fn pt(&mut self, p: P3) -> usize {
            self.e(format!("CARTESIAN_POINT('',({:?},{:?},{:?}))", p[0], p[1], p[2]))
        }
        fn dir(&mut self, d: P3) -> usize {
            self.e(format!("DIRECTION('',({:?},{:?},{:?}))", d[0], d[1], d[2]))
        }
        fn frame(&mut self, o: P3, z: P3, x: P3) -> usize {
            let (a, b, c) = (self.pt(o), self.dir(z), self.dir(x));
            self.e(format!("AXIS2_PLACEMENT_3D('',#{a},#{b},#{c})"))
        }
        fn vertex(&mut self, p: P3) -> usize {
            let a = self.pt(p);
            self.e(format!("VERTEX_POINT('',#{a})"))
        }
        /// A loop of straight edges through the points.
        fn poly_loop(&mut self, pts: &[P3]) -> usize {
            let vs: Vec<usize> = pts.iter().map(|&p| self.vertex(p)).collect();
            let mut oes = vec![];
            for i in 0..pts.len() {
                let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
                let (pa, d) = (self.pt(a), self.dir(unit(sub(b, a))));
                let v = self.e(format!("VECTOR('',#{d},1.)"));
                let l = self.e(format!("LINE('',#{pa},#{v})"));
                let ec = self.e(format!("EDGE_CURVE('',#{},#{},#{l},.T.)", vs[i], vs[(i + 1) % pts.len()]));
                oes.push(self.e(format!("ORIENTED_EDGE('',*,*,#{ec},.T.)")));
            }
            let list: Vec<String> = oes.iter().map(|o| format!("#{o}")).collect();
            self.e(format!("EDGE_LOOP('',({}))", list.join(",")))
        }
        /// A loop that is one full circle about +z.
        fn circle_loop(&mut self, c: P3, r: f64) -> usize {
            let v = self.vertex([c[0] + r, c[1], c[2]]);
            let f = self.frame(c, [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
            let ci = self.e(format!("CIRCLE('',#{f},{r:?})"));
            let ec = self.e(format!("EDGE_CURVE('',#{v},#{v},#{ci},.T.)"));
            let oe = self.e(format!("ORIENTED_EDGE('',*,*,#{ec},.T.)"));
            self.e(format!("EDGE_LOOP('',(#{oe}))"))
        }
        /// A flat face at the loops' height with its outside toward `n`.
        fn plane_face(&mut self, o: P3, n: P3, loops: &[usize]) -> usize {
            let bounds: Vec<String> = loops.iter().enumerate().map(|(i, l)| { let b = self.e(format!("{}('',#{l},.T.)", if i == 0 { "FACE_OUTER_BOUND" } else { "FACE_BOUND" })); format!("#{b}") }).collect();
            let f = self.frame(o, [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
            let p = self.e(format!("PLANE('',#{f})"));
            self.e(format!("ADVANCED_FACE('',({}),#{p},{})", bounds.join(","), if n[2] > 0.0 { ".T." } else { ".F." }))
        }
        /// The wall of an upright hole (or of a boss when `hole` is false).
        fn cyl_face(&mut self, c: P3, r: f64, z0: f64, z1: f64, hole: bool) {
            let (a, b) = (self.circle_loop([c[0], c[1], z0], r), self.circle_loop([c[0], c[1], z1], r));
            let (ba, bb) = (self.e(format!("FACE_BOUND('',#{a},.T.)")), self.e(format!("FACE_BOUND('',#{b},.T.)")));
            let f = self.frame([c[0], c[1], z0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
            let s = self.e(format!("CYLINDRICAL_SURFACE('',#{f},{r:?})"));
            self.e(format!("ADVANCED_FACE('',(#{ba},#{bb}),#{s},{})", if hole { ".F." } else { ".T." }));
        }
        fn done(mut self) -> String {
            self.s += "ENDSEC;\nEND-ISO-10303-21;\n";
            self.s
        }
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64, z: f64) -> Vec<P3> {
        vec![[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]]
    }

    /// A 100 x 60 x 12 plate with a 40 x 20 pocket 5 deep, a Ø10 through hole, and a Ø6 hole
    /// drilled 8 deep with no flat floor. `flip` models it upside down (pockets facing -z).
    fn plate(unit: &str, k: f64, flip: bool) -> String {
        let mut w = W::new(unit);
        let z = |v: f64| if flip { (12.0 - v) * k } else { v * k };
        let up = |v: f64| if flip { [0.0, 0.0, -v] } else { [0.0, 0.0, v] };
        let outer_b = w.poly_loop(&rect(0.0, 0.0, 100.0 * k, 60.0 * k, z(0.0)));
        let hole_b = w.circle_loop([80.0 * k, 30.0 * k, z(0.0)], 5.0 * k);
        w.plane_face([0.0, 0.0, z(0.0)], up(-1.0), &[outer_b, hole_b]);
        let outer_t = w.poly_loop(&rect(0.0, 0.0, 100.0 * k, 60.0 * k, z(12.0)));
        let pocket_t = w.poly_loop(&rect(10.0 * k, 20.0 * k, 50.0 * k, 40.0 * k, z(12.0)));
        let hole_t = w.circle_loop([80.0 * k, 30.0 * k, z(12.0)], 5.0 * k);
        let drill_t = w.circle_loop([80.0 * k, 10.0 * k, z(12.0)], 3.0 * k);
        w.plane_face([0.0, 0.0, z(12.0)], up(1.0), &[outer_t, pocket_t, hole_t, drill_t]);
        let floor = w.poly_loop(&rect(10.0 * k, 20.0 * k, 50.0 * k, 40.0 * k, z(7.0)));
        w.plane_face([0.0, 0.0, z(7.0)], up(1.0), &[floor]);
        w.cyl_face([80.0 * k, 30.0 * k, 0.0], 5.0 * k, z(0.0), z(12.0), true);
        w.cyl_face([80.0 * k, 10.0 * k, 0.0], 3.0 * k, z(4.0), z(12.0), true);
        w.done()
    }

    fn check(p: &Part) {
        let by = |f: &str| p.shapes.iter().filter(|s| s.extra.get("feature").and_then(|v| v.as_str()) == Some(f)).collect::<Vec<_>>();
        assert!((p.size[0] - 100.0).abs() < 1e-6 && (p.size[1] - 60.0).abs() < 1e-6 && (p.size[2] - 12.0).abs() < 1e-6, "{:?}", p.size);
        let outline = by("outline");
        assert_eq!(outline.len(), 1);
        assert_eq!(outline[0].extra["through"], json!(true));
        assert_eq!(outline[0].polys[0].pts.len(), 4);
        let pockets = by("pocket");
        assert_eq!(pockets.len(), 1, "{:?}", p.shapes.iter().map(|s| &s.name).collect::<Vec<_>>());
        assert!((pockets[0].extra["depth"].as_f64().unwrap() - 5.0).abs() < 1e-6);
        let holes = by("hole");
        assert_eq!(holes.len(), 2, "{:?}", holes.iter().map(|s| &s.name).collect::<Vec<_>>());
        let through = holes.iter().find(|s| s.extra.get("through").is_some()).expect("a through hole");
        let xs: Vec<f64> = through.polys[0].pts.iter().map(|q| q[0]).collect();
        let w = xs.iter().cloned().fold(f64::MIN, f64::max) - xs.iter().cloned().fold(f64::MAX, f64::min);
        assert!((w - 10.0).abs() < 0.01, "through hole is {w} across");
        let drilled = holes.iter().find(|s| s.extra.get("depth").is_some()).expect("a drilled hole");
        assert!((drilled.extra["depth"].as_f64().unwrap() - 8.0).abs() < 1e-6);
        assert!(drilled.polys[0].pts.iter().all(|q| ((q[0] - 80.0).hypot(q[1] - (if p.up.starts_with('-') { 50.0 } else { 10.0 })) - 3.0).abs() < 0.01), "{:?}", drilled.polys[0].pts[0]);
    }

    #[test]
    fn plate_with_pocket_and_holes() {
        let p = read(&plate(".MILLI.", 1.0, false), None).unwrap();
        assert_eq!(p.up, "+z");
        check(&p);
        assert!(p.notes[0].contains("1 pocket"), "{}", p.notes[0]);
    }

    #[test]
    fn metres_and_upside_down_parts_come_out_the_same() {
        // In metres, modelled with the pockets facing down: it gets turned over, not mirrored.
        let p = read(&plate("$", 0.001, true), None).unwrap();
        assert_eq!(p.up, "-z");
        check(&p);
        // Asked for from the wrong side: the pocket and drilled hole are underneath.
        let q = read(&plate(".MILLI.", 1.0, false), Some("-z")).unwrap();
        assert!(q.notes.iter().any(|n| n.contains("underside")), "{:?}", q.notes);
        assert!(q.shapes.iter().all(|s| s.extra.get("feature").and_then(|v| v.as_str()) != Some("pocket")));
        // Only the hole that really goes through is offered from that side.
        assert_eq!(q.shapes.iter().filter(|s| s.extra.get("feature").and_then(|v| v.as_str()) == Some("hole")).count(), 1, "{:?}", q.notes);
    }

    #[test]
    fn numbers_strings_and_complex_entities_parse() {
        let m = parse("ISO-10303-21;\nDATA;\n#1=CARTESIAN_POINT('it''s; here',(1.,-2.5E-1,3.E+2)); /* note */\n#2=(BOUNDED_CURVE()B_SPLINE_CURVE(3,(#1,#1),.UNSPECIFIED.,.F.,.F.)RATIONAL_B_SPLINE_CURVE((1.,0.5)));\nENDSEC;\n").unwrap();
        let l = m[&1].arg(1).list();
        assert_eq!((l[0].n(), l[1].n(), l[2].n()), (Some(1.0), Some(-0.25), Some(300.0)));
        assert!(matches!(m[&1].arg(0), V::Str(s) if s == "it's; here"));
        assert_eq!(m[&2].part("RATIONAL_B_SPLINE_CURVE").unwrap()[0].list().len(), 2);
        assert!(read("hello", None).is_err());
    }
    /// A 200 x 100 x 15 board, its top split into a red and a green half, the body grey.
    fn painted_board() -> String {
        let mut w = W::new(".MILLI.");
        let bottom = w.poly_loop(&rect(0.0, 0.0, 200.0, 100.0, 0.0));
        let b = w.plane_face([0.0, 0.0, 0.0], [0.0, 0.0, -1.0], &[bottom]);
        let l = w.poly_loop(&rect(0.0, 0.0, 100.0, 100.0, 15.0));
        let left = w.plane_face([0.0, 0.0, 15.0], [0.0, 0.0, 1.0], &[l]);
        let r = w.poly_loop(&rect(100.0, 0.0, 200.0, 100.0, 15.0));
        let right = w.plane_face([0.0, 0.0, 15.0], [0.0, 0.0, 1.0], &[r]);
        let shell = w.e(format!("CLOSED_SHELL('',(#{b},#{left},#{right}))"));
        let body = w.e(format!("MANIFOLD_SOLID_BREP('',#{shell})"));
        let style = |w: &mut W, rgb: (f64, f64, f64), item: usize| {
            let c = w.e(format!("COLOUR_RGB('',{:?},{:?},{:?})", rgb.0, rgb.1, rgb.2));
            let fc = w.e(format!("FILL_AREA_STYLE_COLOUR('',#{c})"));
            let fa = w.e(format!("FILL_AREA_STYLE('',(#{fc}))"));
            let ssf = w.e(format!("SURFACE_STYLE_FILL_AREA(#{fa})"));
            let sss = w.e(format!("SURFACE_SIDE_STYLE('',(#{ssf}))"));
            let ssu = w.e(format!("SURFACE_STYLE_USAGE(.BOTH.,#{sss})"));
            let psa = w.e(format!("PRESENTATION_STYLE_ASSIGNMENT((#{ssu}))"));
            w.e(format!("STYLED_ITEM('color',(#{psa}),#{item})"));
        };
        style(&mut w, (0.5, 0.5, 0.5), body);
        style(&mut w, (1.0, 0.0, 0.0), left);
        // An edge colour on the right face must not count as its paint.
        let c = w.e("COLOUR_RGB('',0.,0.,1.)".into());
        let cs = w.e(format!("CURVE_STYLE('',$,$,#{c})"));
        let psa = w.e(format!("PRESENTATION_STYLE_ASSIGNMENT((#{cs}))"));
        w.e(format!("STYLED_ITEM('edges',(#{psa}),#{right})"));
        style(&mut w, (0.0, 0.5, 0.0), right);
        w.done()
    }

    #[test]
    fn painted_top_faces() {
        let p = paint(&painted_board(), None).unwrap();
        assert_eq!(p.up, "+z");
        assert!((p.size[0] - 200.0).abs() < 1e-6 && (p.size[1] - 100.0).abs() < 1e-6 && (p.size[2] - 15.0).abs() < 1e-6);
        let mut got: Vec<(String, f64)> = p.regions.iter().map(|r| (r.color.clone(), r.loops[0].iter().map(|q| q[0]).fold(f64::MAX, f64::min))).collect();
        got.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
        assert_eq!(got, vec![("#ff0000".to_string(), 0.0), ("#008000".to_string(), 100.0)]);
        // No colours at all: a clear message.
        assert!(paint(&plate(".MILLI.", 1.0, false), None).unwrap_err().contains("no colors"));
    }

}
