//! Trace: the bit follows an outline of the loaded job, spindle off, hovering above the stock.
//! It answers "will the bit hit a clamp?" and "does the job sit where I think?" in a quick lap
//! instead of replaying the whole job. Three kinds ([`TraceKind`]):
//!
//!  - **Organic**: one lap around the outside of everything the job cuts (the old Perimeter
//!    check). Close or nested parts are wrapped together.
//!  - **Parts**: one lap around the outside of each separate part, so a pocket is traced
//!    around its edge instead of being filled.
//!  - **Stock**: one lap around the edge of the stock.
//!
//! The lap is an "organic perimeter" (a concave hull): it hugs the cut area like shrink wrap
//! instead of a box or a rubber band (convex hull), so an L-shaped or round job gets an L-shaped
//! or round lap. How closely it hugs is set by `hug_mm`, the widest gap the outline will bridge:
//! smaller hugs tighter, larger is smoother (very large = convex hull).
//!
//! How it works:
//!  1. Every cutting move of the job (feeds and arcs below Z0; all feeds if nothing goes below
//!     Z0) is sampled about every 1.5 mm, and the samples are thinned to a 0.5 mm grid.
//!  2. The samples are Delaunay-triangulated. Starting from the convex hull, the longest outside
//!     edge is removed while it is longer than `hug_mm`, as long as the shape stays one piece
//!     with no pinch points (Duckham et al. 2008, "chi-shapes"). What is left is one simple loop.
//!  3. The loop is pushed out by `offset_mm` (extra clearance), smoothed, and written as G-code.
//!
//! The bit's centre follows the outermost cut centre lines, so with offset 0 the edge of the bit
//! passes exactly as far out as the cut will.

use crate::gcode::{analyze, Analysis, KIND_ARC, KIND_FEED};
use cavalier_contours::polyline::{PlineCreation, PlineSource, PlineSourceMut, Polyline};
use serde::{Deserialize, Serialize};
use std::collections::{BinaryHeap, HashMap, HashSet};

type P = [f64; 2];

/// What the trace goes around.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceKind {
    /// One lap hugging the whole cut area.
    #[default]
    Organic,
    /// One lap around each separate part.
    Parts,
    /// One lap around the edge of the stock.
    Stock,
}

/// Options for [`perimeter`]. All lengths in mm, feeds in mm/min.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerimeterOptions {
    /// What to go around.
    #[serde(default)]
    pub kind: TraceKind,
    /// Height of the bit tip above the top of the stock for the lap (see [`hover_over`]).
    pub hover_mm: f64,
    /// Feed for the lap.
    pub feed: f64,
    /// Push the lap this far outside the cut centre lines.
    pub offset_mm: f64,
    /// Widest gap the outline bridges (how closely it hugs).
    pub hug_mm: f64,
    /// Parts kind: cuts closer together than this count as one part.
    #[serde(default = "default_part_gap")]
    pub part_gap_mm: f64,
    /// Stock kind: the stock in work mm, `[min x, min y, max x, max y]`.
    #[serde(default)]
    pub stock: Option<[f64; 4]>,
    /// Top of the stock above work Z0 (mm), as the app has it.
    #[serde(default)]
    pub stock_top: Option<f64>,
    /// Current work Z (mm), so the move to the start never drops the bit first.
    pub start_z: Option<f64>,
    /// Name of the job, written into the header.
    pub source_name: Option<String>,
}

fn default_part_gap() -> f64 {
    6.35
}

impl Default for PerimeterOptions {
    fn default() -> Self {
        PerimeterOptions { kind: TraceKind::Organic, hover_mm: 12.7, feed: 3810.0, offset_mm: 0.0, hug_mm: 25.4, part_gap_mm: 6.35, stock: None, stock_top: None, start_z: None, source_name: None }
    }
}

/// Result of [`perimeter`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerimeterResult {
    pub gcode: String,
    /// The first lap, work coordinates (mm), counter-clockwise, not repeated at the end.
    pub outline: Vec<P>,
    /// Every lap in the order it is driven (one for organic and stock, one per part for parts).
    pub loops: Vec<Vec<P>>,
    /// Length of all laps together (mm), without the hops between them.
    pub length_mm: f64,
    /// Length of the hops between laps (mm).
    pub hop_mm: f64,
    /// Bounding box of the laps: [min x, min y, max x, max y].
    pub bounds: [f64; 4],
    /// Height of the laps above work Z0.
    pub hover_mm: f64,
    /// Top of the stock the height was measured from: 0 when Z0 is on the stock.
    pub stock_top: f64,
    pub warnings: Vec<String>,
}

/// Where to hold the bit tip so it passes `hover` above the stock, as a height above Z0, and the
/// top of the stock that was measured from.
///
/// With Z0 on the stock (the usual case) that is `hover` itself. With Z0 on the table it counts
/// from the top of the stock: where the app or the file says it is, and never below the highest
/// level the job cuts at. It goes no higher than the job itself travels, because that height is
/// known to fit under the machine's top end however thick the stock is.
pub fn hover_over(a: &Analysis, stock_top: Option<f64>, hover: f64) -> (f64, f64) {
    let segs = || (0..a.seg_count()).map(|i| (a.kinds[i], a.seg(i)));
    let job_top = segs().fold(0.0, |m: f64, (_, (s, e))| m.max(s[2]).max(e[2]));
    let cuts = segs()
        .filter(|(k, (s, e))| *k != crate::gcode::KIND_RAPID && (s[0] != e[0] || s[1] != e[1]))
        .map(|(_, (s, e))| s[2].min(e[2]))
        .filter(|z| *z < job_top - 0.01)
        .fold(0.0, f64::max);
    let top = [stock_top, a.stock.map(|s| s.top)].into_iter().flatten().filter(|t| t.is_finite()).fold(cuts, f64::max);
    if top < 0.01 {
        return (hover, 0.0);
    }
    let room = job_top.max(hover);
    (if room > top + 1.0 { (top + hover).min(room) } else { top + hover }, top)
}

/// Build the perimeter lap for a G-code program.
pub fn perimeter(text: &str, opts: &PerimeterOptions) -> Result<PerimeterResult, String> {
    let a = analyze("job", text, 5000.0);
    perimeter_of(&a, opts)
}

/// Same as [`perimeter`] for an already analysed program.
pub fn perimeter_of(a: &Analysis, opts: &PerimeterOptions) -> Result<PerimeterResult, String> {
    if !(opts.hover_mm >= 1.0) {
        return Err("Hover height must be at least 1 mm.".into());
    }
    if !(opts.feed > 0.0) {
        return Err("Trace feed must be more than 0.".into());
    }
    let mut warnings = vec![];
    let grow = opts.offset_mm.max(0.0);
    let mut loops: Vec<Vec<P>> = match opts.kind {
        TraceKind::Stock => {
            let s = opts.stock.ok_or("RouterCraft doesn't know the stock size. Set it under Stock in the Job tab first.")?;
            if !(s[2] - s[0] > 1.0 && s[3] - s[1] > 1.0) || s.iter().any(|v| !v.is_finite()) {
                return Err("The stock size isn't usable. Check it under Stock in the Job tab.".into());
            }
            vec![vec![[s[0] - grow, s[1] - grow], [s[2] + grow, s[1] - grow], [s[2] + grow, s[3] + grow], [s[0] - grow, s[3] + grow]]]
        }
        TraceKind::Organic => {
            let pts = cut_points(a, &mut warnings);
            if pts.is_empty() {
                return Err("This job has no cutting moves to go around.".into());
            }
            vec![hug_loop(&pts, opts.hug_mm.max(1.0), grow)]
        }
        TraceKind::Parts => {
            let pts = cut_points(a, &mut warnings);
            if pts.is_empty() {
                return Err("This job has no cutting moves to go around.".into());
            }
            let gap = opts.part_gap_mm.max(2.0);
            let mut loops: Vec<Vec<P>> = split_parts(&pts, gap).iter().map(|part| hug_loop(part, gap, grow)).collect();
            drop_nested(&mut loops);
            if loops.len() > 60 {
                warnings.push(format!(
                    "{} separate parts. For fewer, longer laps raise \"Parts closer than\", or use the organic trace.",
                    loops.len()
                ));
            }
            loops
        }
    };
    order_loops(&mut loops);

    let mut length = 0.0;
    let mut hop = 0.0;
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for (k, lap) in loops.iter().enumerate() {
        for i in 0..lap.len() {
            length += dist(lap[i], lap[(i + 1) % lap.len()]);
        }
        if k > 0 {
            hop += dist(loops[k - 1][0], lap[0]);
        }
        for p in lap {
            b[0] = b[0].min(p[0]);
            b[1] = b[1].min(p[1]);
            b[2] = b[2].max(p[0]);
            b[3] = b[3].max(p[1]);
        }
    }

    let n = |v: f64| {
        let s = format!("{:.3}", v);
        let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
        if s == "-0" { "0".to_string() } else { s }
    };
    let (hover, stock_top) = hover_over(a, opts.stock_top, opts.hover_mm);
    // Between parts the bit hops at the height the job itself travels at (never lower than the
    // hover), so a hop clears whatever the real job's moves between cuts clear.
    let job_top = if loops.len() > 1 { (0..a.seg_count()).map(|i| { let (s, e) = a.seg(i); s[2].max(e[2]) }).fold(hover, f64::max) } else { hover };
    let hop_z = job_top.max(hover);
    let travel = opts.start_z.filter(|z| z.is_finite()).map_or(hop_z, |z| z.max(hop_z));
    let of = opts.source_name.as_deref().map(|s| format!(" of {}", s.replace(['(', ')'], ""))).unwrap_or_default();
    let what = match opts.kind {
        TraceKind::Organic => "One lap around the cut area".to_string(),
        TraceKind::Parts if loops.len() == 1 => "One lap around the part".to_string(),
        TraceKind::Parts => format!("One lap around each of {} parts", loops.len()),
        TraceKind::Stock => "One lap around the edge of the stock".to_string(),
    };
    let mut g = vec![
        format!("(Trace{of})"),
        format!("({what}, {} mm above Z0, spindle off)", n(hover)),
        "G21 G90 G17 G94".into(),
        "M5".into(),
        "M9".into(),
        format!("G0 Z{}", n(travel)),
    ];
    for (k, lap) in loops.iter().enumerate() {
        let up = if k == 0 { travel } else { hop_z };
        g.push(format!("G0 X{} Y{}", n(lap[0][0]), n(lap[0][1])));
        if up > hover + 1e-6 {
            g.push(format!("G1 Z{} F{}", n(hover), n(opts.feed.min(1500.0))));
        }
        g.push(format!("F{}", n(opts.feed)));
        for p in lap.iter().skip(1) {
            g.push(format!("G1 X{} Y{}", n(p[0]), n(p[1])));
        }
        g.push(format!("G1 X{} Y{}", n(lap[0][0]), n(lap[0][1])));
        let last = k + 1 == loops.len();
        let to = if last { travel } else { hop_z };
        if last || to > hover + 1e-6 {
            g.push(format!("G0 Z{}", n(to)));
        }
    }

    Ok(PerimeterResult { gcode: g.join("\n"), outline: loops[0].clone(), loops, length_mm: length, hop_mm: hop, bounds: b, hover_mm: hover, stock_top, warnings })
}

/// One simple counter-clockwise loop hugging `pts`: gaps narrower than `hug` are bridged,
/// then it is pushed out by `grow` mm with rounded corners.
fn hug_loop(pts: &[P], hug: f64, grow: f64) -> Vec<P> {
    let mut ring = concave_hull(pts, hug);
    if ring.len() < 3 {
        // A single point or a straight line: go around a thin box instead.
        ring = thin_box(pts);
    }
    if signed_area(&ring) < 0.0 {
        ring.reverse();
    }
    ring = simplify_ring(&ring, 0.1);
    // Round the corners a little (and push out when asked) so the lap is smooth to drive.
    let mut lap = offset_out(&ring, grow).unwrap_or_else(|| ring.clone());
    lap = simplify_ring(&lap, 0.05);
    if signed_area(&lap) < 0.0 {
        lap.reverse();
    }
    lap
}

/// Groups of points that belong together: two points are in one part when a chain of points
/// no further than `gap` apart joins them.
fn split_parts(pts: &[P], gap: f64) -> Vec<Vec<P>> {
    let cell = |p: P| ((p[0] / gap).floor() as i64, (p[1] / gap).floor() as i64);
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, p) in pts.iter().enumerate() {
        grid.entry(cell(*p)).or_default().push(i);
    }
    let mut parent: Vec<usize> = (0..pts.len()).collect();
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for (i, p) in pts.iter().enumerate() {
        let (cx, cy) = cell(*p);
        for dx in -1..=1 {
            for dy in -1..=1 {
                let Some(near) = grid.get(&(cx + dx, cy + dy)) else { continue };
                for &j in near {
                    if j > i && dist(*p, pts[j]) <= gap {
                        let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                        if a != b {
                            parent[a.max(b)] = a.min(b);
                        }
                    }
                }
            }
        }
    }
    let mut groups: HashMap<usize, Vec<P>> = HashMap::new();
    for i in 0..pts.len() {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().push(pts[i]);
    }
    let mut keys: Vec<usize> = groups.keys().copied().collect();
    keys.sort_unstable();
    keys.into_iter().map(|k| groups.remove(&k).unwrap()).collect()
}

/// Remove laps that lie inside another lap: a pocket or lettering inside a part's outline is
/// not the outside of a part.
fn drop_nested(loops: &mut Vec<Vec<P>>) {
    let inside = |r: &[P], p: P| {
        let mut c = false;
        let mut j = r.len() - 1;
        for i in 0..r.len() {
            let (a, b) = (r[i], r[j]);
            if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
                c = !c;
            }
            j = i;
        }
        c
    };
    let area: Vec<f64> = loops.iter().map(|l| signed_area(l).abs()).collect();
    let keep: Vec<bool> = (0..loops.len())
        .map(|i| !(0..loops.len()).any(|j| j != i && area[j] > area[i] && loops[i].iter().all(|p| inside(&loops[j], *p))))
        .collect();
    let mut k = keep.iter();
    loops.retain(|_| *k.next().unwrap());
}

/// Put the laps in driving order: start with the front-left-most one, then always the nearest
/// lap next, each one started at its point closest to where the last lap ended.
fn order_loops(loops: &mut Vec<Vec<P>>) {
    if loops.is_empty() {
        return;
    }
    let low = |l: &Vec<P>| (0..l.len()).min_by(|&i, &j| (l[i][0] + l[i][1]).partial_cmp(&(l[j][0] + l[j][1])).unwrap()).unwrap_or(0);
    let first = (0..loops.len())
        .min_by(|&i, &j| {
            let (a, b) = (loops[i][low(&loops[i])], loops[j][low(&loops[j])]);
            (a[0] + a[1]).partial_cmp(&(b[0] + b[1])).unwrap()
        })
        .unwrap();
    let mut rest = std::mem::take(loops);
    let mut cur = rest.swap_remove(first);
    let s = low(&cur);
    cur.rotate_left(s);
    let mut at = cur[0];
    loops.push(cur);
    while !rest.is_empty() {
        let mut best = (f64::MAX, 0, 0);
        for (i, l) in rest.iter().enumerate() {
            for (k, p) in l.iter().enumerate() {
                let d = dist(at, *p);
                if d < best.0 {
                    best = (d, i, k);
                }
            }
        }
        let mut next = rest.swap_remove(best.1);
        next.rotate_left(best.2);
        at = next[0];
        loops.push(next);
    }
}

/// Points along the cutting moves, thinned to a 0.5 mm grid.
fn cut_points(a: &Analysis, warnings: &mut Vec<String>) -> Vec<P> {
    let cutting = |below: bool| -> Vec<usize> {
        (0..a.seg_count())
            .filter(|&i| {
                let k = a.kinds[i];
                if k != KIND_FEED && k != KIND_ARC {
                    return false;
                }
                let (s, e) = a.seg(i);
                !below || s[2].min(e[2]) < -1e-3
            })
            .collect()
    };
    let mut segs = cutting(true);
    if segs.is_empty() {
        segs = cutting(false);
        if !segs.is_empty() {
            warnings.push("Nothing in this job goes below Z0, so the lap goes around all of its feed moves.".into());
        }
    }
    let mut seen: HashSet<(i64, i64)> = HashSet::new();
    let mut out = vec![];
    let mut add = |p: P, out: &mut Vec<P>| {
        if seen.insert(((p[0] / 0.5).round() as i64, (p[1] / 0.5).round() as i64)) {
            out.push(p);
        }
    };
    for i in segs {
        let (s, e) = a.seg(i);
        let (s, e) = ([s[0], s[1]], [e[0], e[1]]);
        let steps = (dist(s, e) / 1.5).ceil().max(1.0) as usize;
        for k in 0..=steps {
            let t = k as f64 / steps as f64;
            add([s[0] + (e[0] - s[0]) * t, s[1] + (e[1] - s[1]) * t], &mut out);
        }
    }
    out
}

#[derive(PartialEq)]
struct Edge(f64, usize);
impl Eq for Edge {}
impl PartialOrd for Edge {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Edge {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.0.partial_cmp(&o.0).unwrap_or(std::cmp::Ordering::Equal).then(self.1.cmp(&o.1))
    }
}

fn next_he(e: usize) -> usize {
    if e % 3 == 2 { e - 2 } else { e + 1 }
}
fn prev_he(e: usize) -> usize {
    if e % 3 == 0 { e + 2 } else { e - 1 }
}

/// Concave hull (chi-shape) of `pts`: one simple loop, longest outside edges removed while
/// longer than `max_edge`. Empty if the points don't span an area.
pub fn concave_hull(pts: &[P], max_edge: f64) -> Vec<P> {
    let dp: Vec<delaunator::Point> = pts.iter().map(|p| delaunator::Point { x: p[0], y: p[1] }).collect();
    let tr = delaunator::triangulate(&dp);
    let nt = tr.triangles.len() / 3;
    if nt == 0 {
        return vec![];
    }
    let t = &tr.triangles;
    let h = &tr.halfedges;
    let len = |e: usize| dist(pts[t[e]], pts[t[next_he(e)]]);
    let mut alive = vec![true; nt];
    let mut on_edge = vec![false; pts.len()];
    let mut heap = BinaryHeap::new();
    for e in 0..t.len() {
        if h[e] == delaunator::EMPTY {
            on_edge[t[e]] = true;
            heap.push(Edge(len(e), e));
        }
    }
    let is_outside = |e: usize, alive: &[bool]| alive[e / 3] && (h[e] == delaunator::EMPTY || !alive[h[e] / 3]);
    let mut left = nt;
    while let Some(Edge(l, e)) = heap.pop() {
        if l <= max_edge {
            break;
        }
        if !is_outside(e, &alive) || left <= 1 {
            continue;
        }
        let c = t[prev_he(e)];
        if on_edge[c] {
            continue; // removing it would pinch the shape
        }
        alive[e / 3] = false;
        left -= 1;
        on_edge[c] = true;
        for f in [next_he(e), prev_he(e)] {
            let tw = h[f];
            if tw != delaunator::EMPTY && alive[tw / 3] {
                heap.push(Edge(len(tw), tw));
            }
        }
    }
    // Walk the outside edges into one loop.
    let mut nxt: HashMap<usize, usize> = HashMap::new();
    for e in 0..t.len() {
        if is_outside(e, &alive) {
            nxt.insert(t[e], t[next_he(e)]);
        }
    }
    let Some(&first) = nxt.keys().min() else { return vec![] };
    let mut ring = vec![first];
    let mut cur = first;
    loop {
        let Some(&n) = nxt.get(&cur) else { break };
        if n == first || ring.len() > nxt.len() {
            break;
        }
        ring.push(n);
        cur = n;
    }
    if ring.len() != nxt.len() {
        // Shouldn't happen (the loop is always simple); fall back to the convex hull.
        return tr.hull.iter().map(|&i| pts[i]).collect();
    }
    ring.into_iter().map(|i| pts[i]).collect()
}

/// A 1 mm wide box around points that lie on a line (or are one point).
fn thin_box(pts: &[P]) -> Vec<P> {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in pts {
        b[0] = b[0].min(p[0]);
        b[1] = b[1].min(p[1]);
        b[2] = b[2].max(p[0]);
        b[3] = b[3].max(p[1]);
    }
    if b[2] - b[0] < 1.0 {
        b[0] -= 0.5;
        b[2] += 0.5;
    }
    if b[3] - b[1] < 1.0 {
        b[1] -= 0.5;
        b[3] += 0.5;
    }
    vec![[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]]
}

/// Grow a CCW loop by `d` mm (corners rounded) and flatten it. `None` if the offset failed.
fn offset_out(ring: &[P], d: f64) -> Option<Vec<P>> {
    if d < 1e-6 {
        return None;
    }
    let mut pl = Polyline::with_capacity(ring.len(), true);
    for p in ring {
        pl.add(p[0], p[1], 0.0);
    }
    pl.set_is_closed(true);
    // CCW: a negative offset grows it.
    let out = pl.parallel_offset(-d);
    let best = out.into_iter().max_by(|a, b| a.area().abs().partial_cmp(&b.area().abs()).unwrap())?;
    let flat = best.arcs_to_approx_lines(0.05).unwrap_or(best);
    let v: Vec<P> = flat.iter_vertexes().map(|v| [v.x, v.y]).collect();
    (v.len() >= 3).then_some(v)
}

fn dist(a: P, b: P) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn signed_area(r: &[P]) -> f64 {
    let mut s = 0.0;
    for i in 0..r.len() {
        let (a, b) = (r[i], r[(i + 1) % r.len()]);
        s += a[0] * b[1] - b[0] * a[1];
    }
    s / 2.0
}

/// Ramer-Douglas-Peucker on a closed loop.
fn simplify_ring(r: &[P], tol: f64) -> Vec<P> {
    if r.len() < 5 {
        return r.to_vec();
    }
    let far = (0..r.len()).max_by(|&i, &j| dist(r[0], r[i]).partial_cmp(&dist(r[0], r[j])).unwrap()).unwrap();
    let mut a: Vec<P> = r[..=far].to_vec();
    let mut b: Vec<P> = r[far..].to_vec();
    b.push(r[0]);
    a = rdp(&a, tol);
    b = rdp(&b, tol);
    a.pop();
    b.pop();
    a.extend(b);
    if a.len() >= 3 { a } else { r.to_vec() }
}

fn rdp(pts: &[P], tol: f64) -> Vec<P> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[pts.len() - 1] = true;
    let mut stack = vec![(0usize, pts.len() - 1)];
    while let Some((s, e)) = stack.pop() {
        let (mut best, mut bi) = (0.0, 0);
        for i in s + 1..e {
            let d = seg_dist(pts[i], pts[s], pts[e]);
            if d > best {
                best = d;
                bi = i;
            }
        }
        if best > tol {
            keep[bi] = true;
            stack.push((s, bi));
            stack.push((bi, e));
        }
    }
    pts.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

fn seg_dist(p: P, a: P, b: P) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 < 1e-12 { 0.0 } else { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0) };
    dist(p, [a[0] + dx * t, a[1] + dy * t])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inside(r: &[P], p: P) -> bool {
        let mut c = false;
        let mut j = r.len() - 1;
        for i in 0..r.len() {
            let (a, b) = (r[i], r[j]);
            if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
                c = !c;
            }
            j = i;
        }
        c
    }

    #[test]
    fn l_shape_is_hugged_not_boxed() {
        // An L: a 100x20 bar along X and a 20x100 bar along Y, pocketed with zigzags.
        let mut g = String::from("G21 G90\nG0 Z5\n");
        for y in (0..=20).step_by(2) {
            g += &format!("G1 Z-1 F500\nG1 X0 Y{y} F1000\nG1 X100 Y{y}\n");
        }
        for x in (0..=20).step_by(2) {
            g += &format!("G1 X{x} Y0\nG1 X{x} Y100\n");
        }
        g += "G0 Z5\n";
        let r = perimeter(&g, &PerimeterOptions::default()).unwrap();
        // The empty corner of the L (60,60) is outside the lap; the bars are inside or on it.
        assert!(!inside(&r.outline, [60.0, 60.0]), "lap should hug the L, not box it");
        assert!(inside(&r.outline, [10.0, 10.0]));
        assert!((r.bounds[0] - 0.0).abs() < 0.6 && (r.bounds[2] - 100.0).abs() < 0.6);
        assert!(r.gcode.contains("M5"));
        assert!(!r.gcode.contains("M3"));
        // Every G1 move in the lap is at hover height (no Z words below it).
        for l in r.gcode.lines().filter(|l| !l.starts_with('(')) {
            if let Some(z) = l.split_whitespace().find(|w| w.starts_with('Z')) {
                assert!(z[1..].parse::<f64>().unwrap() >= 12.7 - 1e-9, "{l}");
            }
        }
    }

    #[test]
    fn circle_job_gives_round_lap_and_offset_grows_it() {
        let g = "G21 G90\nG0 Z5\nG0 X50 Y0\nG1 Z-2 F300\nG2 X50 Y0 I0 J50 F1000\nG0 Z5\n";
        let r = perimeter(g, &PerimeterOptions::default()).unwrap();
        let w = r.bounds[2] - r.bounds[0];
        assert!((w - 100.0).abs() < 1.0, "width {w}");
        assert!((r.length_mm - std::f64::consts::PI * 100.0).abs() < 5.0, "len {}", r.length_mm);
        let r2 = perimeter(g, &PerimeterOptions { offset_mm: 5.0, ..Default::default() }).unwrap();
        assert!(((r2.bounds[2] - r2.bounds[0]) - 110.0).abs() < 1.0);
    }

    #[test]
    fn two_far_apart_parts_still_one_lap() {
        let g = "G21 G90\nG0 Z5\nG0 X0 Y0\nG1 Z-1 F300\nG1 X20 F1000\nG1 Y20\nG1 X0\nG1 Y0\nG0 Z5\nG0 X200 Y0\nG1 Z-1\nG1 X220\nG1 Y20\nG1 X200\nG1 Y0\nG0 Z5\n";
        let r = perimeter(g, &PerimeterOptions::default()).unwrap();
        assert!(inside(&r.outline, [10.0, 10.0]) || r.outline.iter().any(|p| dist(*p, [10.0, 10.0]) < 15.0));
        assert!(r.bounds[2] > 219.0 && r.bounds[0] < 1.0);
    }

    #[test]
    fn starts_above_current_z_when_higher() {
        let g = "G21 G90\nG0 Z5\nG0 X0 Y0\nG1 Z-1 F300\nG1 X20 F1000\nG1 Y20\nG1 X0\nG1 Y0\nG0 Z5\n";
        let r = perimeter(g, &PerimeterOptions { start_z: Some(40.0), ..Default::default() }).unwrap();
        let lines: Vec<&str> = r.gcode.lines().collect();
        let z_idx = lines.iter().position(|l| *l == "G0 Z40").unwrap();
        let xy_idx = lines.iter().position(|l| l.starts_with("G0 X")).unwrap();
        assert!(z_idx < xy_idx);
        assert!(lines.contains(&"G1 Z12.7 F1500"));
    }

    /// Two 20 mm squares 180 mm apart, each with a small pocket in the middle.
    fn two_parts() -> String {
        let mut g = String::from("G21 G90\nG0 Z20\n");
        for x0 in [0.0, 200.0] {
            g += &format!("G0 X{x0} Y0\nG1 Z-1 F300\nG1 X{} F1000\nG1 Y20\nG1 X{x0}\nG1 Y0\nG0 Z20\n", x0 + 20.0);
            // a 4 mm pocket in the middle, zig-zag
            for k in 0..3 {
                let y = 8.0 + 2.0 * k as f64;
                g += &format!("G0 X{} Y{y}\nG1 Z-1 F300\nG1 X{} F1000\nG0 Z20\n", x0 + 8.0, x0 + 12.0);
            }
        }
        g
    }

    #[test]
    fn parts_kind_laps_each_part_and_skips_what_is_inside() {
        let r = perimeter(&two_parts(), &PerimeterOptions { kind: TraceKind::Parts, ..Default::default() }).unwrap();
        // Two squares; the pockets inside them are not the outside of a part.
        assert_eq!(r.loops.len(), 2, "{:?}", r.loops.iter().map(|l| l.len()).collect::<Vec<_>>());
        for (lap, x0) in r.loops.iter().zip([0.0, 200.0]) {
            let (lo, hi) = lap.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p[0]), hi.max(p[0])));
            assert!((lo - x0).abs() < 0.6 && (hi - x0 - 20.0).abs() < 0.6, "lap spans {lo}..{hi}");
        }
        // About two 80 mm laps, and one hop of about 180 mm between them.
        assert!((r.length_mm - 160.0).abs() < 6.0, "len {}", r.length_mm);
        assert!(r.hop_mm > 170.0 && r.hop_mm < 205.0, "hop {}", r.hop_mm);
        // The hop between the parts is made at the height the job itself travels at (Z20), not
        // at the hover height, and nothing ever goes below the hover.
        let lines: Vec<&str> = r.gcode.lines().collect();
        let second = lines.iter().rposition(|l| l.starts_with("G0 X")).unwrap();
        assert_eq!(lines[second - 1], "G0 Z20");
        assert_eq!(lines[second + 1], "G1 Z12.7 F1500");
        for l in lines.iter().filter(|l| !l.starts_with('(')) {
            if let Some(z) = l.split_whitespace().find(|w| w.starts_with('Z')) {
                assert!(z[1..].parse::<f64>().unwrap() >= 12.7 - 1e-9, "{l}");
            }
        }
        assert!(!r.gcode.contains("M3"));
    }

    #[test]
    fn parts_closer_than_the_gap_are_one_part() {
        let g = "G21 G90\nG0 Z5\nG0 X0 Y0\nG1 Z-1 F300\nG1 X20 F1000\nG1 Y20\nG1 X0\nG1 Y0\nG0 Z5\nG0 X24 Y0\nG1 Z-1\nG1 X44\nG1 Y20\nG1 X24\nG1 Y0\nG0 Z5\n";
        let two = perimeter(g, &PerimeterOptions { kind: TraceKind::Parts, part_gap_mm: 3.0, ..Default::default() }).unwrap();
        assert_eq!(two.loops.len(), 2);
        let one = perimeter(g, &PerimeterOptions { kind: TraceKind::Parts, part_gap_mm: 6.35, ..Default::default() }).unwrap();
        assert_eq!(one.loops.len(), 1);
        assert!(one.bounds[0] < 0.6 && one.bounds[2] > 43.4);
    }

    #[test]
    fn stock_kind_goes_around_the_stock_edge() {
        let g = "G21 G90\nG0 Z5\nG0 X50 Y50\nG1 Z-1 F300\nG1 X60 F1000\nG0 Z5\n";
        let o = PerimeterOptions { kind: TraceKind::Stock, stock: Some([-10.0, -5.0, 290.0, 195.0]), ..Default::default() };
        let r = perimeter(g, &o).unwrap();
        assert_eq!(r.loops.len(), 1);
        assert_eq!(r.outline, vec![[-10.0, -5.0], [290.0, -5.0], [290.0, 195.0], [-10.0, 195.0]]);
        assert!((r.length_mm - 1000.0).abs() < 1e-6);
        assert!(r.gcode.contains("G1 X290 Y195"));
        // Extra clearance pushes it outside the stock.
        let r2 = perimeter(g, &PerimeterOptions { offset_mm: 5.0, ..o.clone() }).unwrap();
        assert_eq!(r2.bounds, [-15.0, -10.0, 295.0, 200.0]);
        // It needs the stock size; a job with no cuts is fine for this kind.
        assert!(perimeter(g, &PerimeterOptions { kind: TraceKind::Stock, ..Default::default() }).unwrap_err().contains("stock size"));
        assert!(perimeter("G21\nG0 X10 Y10\n", &o).is_ok());
    }

    #[test]
    fn no_cuts_is_an_error() {
        assert!(perimeter("G21\nG0 X10 Y10\n", &PerimeterOptions::default()).is_err());
    }
}

#[cfg(test)]
mod sample_files {
    /// Writes laps for real jobs to $PERIM_OUT when set (manual check: `PERIM_IN=a.nc,b.nc`).
    #[test]
    fn real_files() {
        let (Ok(ins), Ok(out)) = (std::env::var("PERIM_IN"), std::env::var("PERIM_OUT")) else { return };
        for f in ins.split(',') {
            let text = std::fs::read_to_string(f).unwrap();
            let r = super::perimeter(&text, &Default::default()).unwrap();
            let name = std::path::Path::new(f).file_stem().unwrap().to_string_lossy().to_string();
            std::fs::write(format!("{out}/{name}.json"), serde_json::to_string(&r.outline).unwrap()).unwrap();
            std::fs::write(format!("{out}/{name}-perimeter.nc"), &r.gcode).unwrap();
            println!("{name}: {} pts, {:.0} mm, {:?}", r.outline.len(), r.length_mm, r.warnings);
        }
    }
}
