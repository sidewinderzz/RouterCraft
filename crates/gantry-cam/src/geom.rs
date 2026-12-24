//! 2D geometry helpers: Bezier flattening, polygon nesting, and offsetting (via cavalier_contours).

use cavalier_contours::polyline::{PlineCreation, PlineSource, PlineSourceMut, Polyline};
use cavalier_contours::shape_algorithms::{Shape, ShapeOffsetOptions};

pub type P = [f64; 2];

#[derive(Debug, Clone, Default)]
pub struct Poly {
    pub pts: Vec<P>,
    /// Closed loops do not repeat the first point at the end.
    pub closed: bool,
}

pub fn dist(a: P, b: P) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

impl Poly {
    pub fn dedupe(&mut self) {
        let mut v: Vec<P> = Vec::with_capacity(self.pts.len());
        for &p in &self.pts {
            if v.last().map(|&q| dist(p, q) > 1e-6).unwrap_or(true) {
                v.push(p);
            }
        }
        if self.closed && v.len() > 1 && dist(v[0], *v.last().unwrap()) < 1e-6 {
            v.pop();
        }
        self.pts = v;
    }
    pub fn area(&self) -> f64 {
        signed_area(&self.pts)
    }
    pub fn length(&self) -> f64 {
        let mut l: f64 = self.pts.windows(2).map(|w| dist(w[0], w[1])).sum();
        if self.closed && self.pts.len() > 1 {
            l += dist(*self.pts.last().unwrap(), self.pts[0]);
        }
        l
    }
    pub fn bbox(&self) -> (P, P) {
        let mut lo = [f64::MAX, f64::MAX];
        let mut hi = [f64::MIN, f64::MIN];
        for p in &self.pts {
            lo = [lo[0].min(p[0]), lo[1].min(p[1])];
            hi = [hi[0].max(p[0]), hi[1].max(p[1])];
        }
        (lo, hi)
    }
    /// Points of a closed loop as an explicit path that ends where it starts.
    pub fn as_path(&self) -> Vec<P> {
        let mut v = self.pts.clone();
        if self.closed && !v.is_empty() {
            v.push(v[0]);
        }
        v
    }
    pub fn reversed(&self) -> Poly {
        let mut p = self.clone();
        p.pts.reverse();
        p
    }
    /// For a closed loop: start at the vertex nearest `near` (inserting the exact nearest point).
    pub fn start_near(&self, near: P) -> Poly {
        if !self.closed || self.pts.len() < 3 {
            return self.clone();
        }
        let n = self.pts.len();
        let mut best = (f64::MAX, 0usize, self.pts[0]);
        for i in 0..n {
            let (a, b) = (self.pts[i], self.pts[(i + 1) % n]);
            let q = closest_on_seg(near, a, b);
            let d = dist(q, near);
            if d < best.0 {
                best = (d, i, q);
            }
        }
        let (_, i, q) = best;
        let mut v = vec![q];
        for k in 1..=n {
            let p = self.pts[(i + k) % n];
            if dist(p, *v.last().unwrap()) > 1e-6 {
                v.push(p);
            }
        }
        let mut p = Poly { pts: v, closed: true };
        p.dedupe();
        p
    }
}

pub fn closest_on_seg(p: P, a: P, b: P) -> P {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    if l2 < 1e-18 {
        return a;
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0);
    [a[0] + t * dx, a[1] + t * dy]
}

pub fn signed_area(pts: &[P]) -> f64 {
    let n = pts.len();
    let mut s = 0.0;
    for i in 0..n {
        let (a, b) = (pts[i], pts[(i + 1) % n]);
        s += a[0] * b[1] - b[0] * a[1];
    }
    s / 2.0
}

pub fn point_in(p: P, pts: &[P]) -> bool {
    let n = pts.len();
    let mut inside = false;
    let mut j = n.wrapping_sub(1);
    for i in 0..n {
        let (a, b) = (pts[i], pts[j]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Flatten a cubic Bezier from `a` (already in `out`) to `d` into `out`.
pub fn bezier(a: P, b: P, c: P, d: P, tol: f64, out: &mut Vec<P>) {
    let est = dist(a, b) + dist(b, c) + dist(c, d);
    let n = ((est / tol.max(1e-4)).sqrt() * 0.8).ceil().clamp(1.0, 400.0) as usize;
    let n = if dist(a, b) < 1e-9 && dist(c, d) < 1e-9 { 1 } else { n };
    for k in 1..=n {
        let t = k as f64 / n as f64;
        let u = 1.0 - t;
        let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        out.push([
            w[0] * a[0] + w[1] * b[0] + w[2] * c[0] + w[3] * d[0],
            w[0] * a[1] + w[1] * b[1] + w[2] * c[1] + w[3] * d[1],
        ]);
    }
}

/// How many of the other loops contain loop `i` (0 = outermost). A loop counts as inside
/// another when most of it is: outlines that merely overlap (letters whose serifs touch) are
/// not inside each other, whichever point one happens to start at.
pub fn depths(loops: &[Poly]) -> Vec<usize> {
    let boxes: Vec<(P, P)> = loops.iter().map(|l| l.bbox()).collect();
    (0..loops.len())
        .map(|i| {
            let n = loops[i].pts.len();
            let probes: Vec<P> = (0..n.min(7)).map(|k| loops[i].pts[k * n / n.min(7)]).collect();
            (0..loops.len())
                .filter(|&j| {
                    if j == i || loops[j].pts.len() < 3 {
                        return false;
                    }
                    let (lo, hi) = boxes[j];
                    let inside = probes.iter().filter(|p| p[0] >= lo[0] && p[0] <= hi[0] && p[1] >= lo[1] && p[1] <= hi[1] && point_in(**p, &loops[j].pts)).count();
                    inside * 2 > probes.len()
                })
                .count()
        })
        .collect()
}

/// A region for cutting inside of: [`as_region`], with outlines that overlap each other joined
/// into one. Overlapping letters (script fonts, tight serifs) are meant as one shape; carved
/// one by one, a V-bit leaves a ridge along every seam and a pocket cuts the overlap twice.
/// Outlines that don't overlap come back untouched.
pub fn joined_region(loops: &[Poly]) -> Vec<Poly> {
    use i_overlay::core::fill_rule::FillRule;
    use i_overlay::core::overlay_rule::OverlayRule;
    use i_overlay::float::single::SingleFloatOverlay;
    let region = as_region(loops);
    if region.len() < 2 {
        return region;
    }
    let subj: Vec<Vec<P>> = region.iter().map(|p| p.pts.clone()).collect();
    let none: Vec<Vec<P>> = vec![];
    // Outer loops wind +1 and holes -1, so "positive" is everything covered by at least one
    // shape more than it is cut out of.
    let shapes = subj.overlay(&none, OverlayRule::Subject, FillRule::Positive);
    let mut out = vec![];
    for shape in shapes {
        for (k, c) in shape.into_iter().enumerate() {
            let mut p = Poly { pts: c, closed: true };
            p.dedupe();
            if p.pts.len() < 3 || p.area().abs() < 1e-6 {
                continue;
            }
            if (p.area() > 0.0) != (k == 0) {
                p = p.reversed();
            }
            out.push(p);
        }
    }
    let before: f64 = region.iter().map(|p| p.area()).sum();
    let after: f64 = out.iter().map(|p| p.area()).sum();
    // Same area means nothing overlapped: keep the outlines exactly as drawn.
    if (before - after).abs() < 1e-3 || out.is_empty() {
        region
    } else {
        out
    }
}

/// Orient closed loops as a region: outer boundaries counter-clockwise, holes clockwise.
pub fn as_region(loops: &[Poly]) -> Vec<Poly> {
    let closed: Vec<Poly> = loops.iter().filter(|p| p.closed && p.pts.len() > 2 && p.area().abs() > 1e-6).cloned().collect();
    let d = depths(&closed);
    closed
        .into_iter()
        .zip(d)
        .map(|(p, d)| {
            let want_ccw = d % 2 == 0;
            if (p.area() > 0.0) == want_ccw {
                p
            } else {
                p.reversed()
            }
        })
        .collect()
}

/// Default tolerance (mm) for dropping points that don't change a loop's shape.
const THIN_TOL: f64 = 0.002;

fn to_pline_tol(p: &Poly, tol: f64) -> Polyline<f64> {
    let mut p = p.clone();
    thin(&mut p, tol);
    let mut pl = Polyline::with_capacity(p.pts.len(), true);
    for q in &p.pts {
        pl.add(q[0], q[1], 0.0);
    }
    pl.set_is_closed(true);
    pl
}

pub(crate) fn from_pline(pl: &Polyline<f64>) -> Poly {
    let flat = if pl.iter_vertexes().any(|v| v.bulge.abs() > 1e-12) { pl.arcs_to_approx_lines(0.005).unwrap_or_else(|| pl.clone()) } else { pl.clone() };
    let mut p = Poly { pts: flat.iter_vertexes().map(|v| [v.x, v.y]).collect(), closed: true };
    p.dedupe();
    thin(&mut p, THIN_TOL);
    p
}

/// Drop points that don't change the shape by more than `tol` (2 µm unless a retry asks for more). Offsetting a finely flattened curve
/// adds a tiny join arc at every vertex, so without this each pocket ring has more points than
/// the last (thousands per ring), which is slow and trips cavalier's debug checks.
fn thin(p: &mut Poly, tol: f64) {
    if p.pts.len() < 8 {
        return;
    }
    // Split the loop at its two farthest-apart points so RDP has fixed ends on a closed loop.
    let a = 0;
    let b = (0..p.pts.len()).max_by(|&i, &j| dist(p.pts[a], p.pts[i]).partial_cmp(&dist(p.pts[a], p.pts[j])).unwrap()).unwrap();
    let mut first: Vec<P> = p.pts[a..=b].to_vec();
    let mut second: Vec<P> = p.pts[b..].to_vec();
    second.push(p.pts[a]);
    first = simplify(&first, tol);
    second = simplify(&second, tol);
    first.pop();
    second.pop();
    first.extend(second);
    if first.len() >= 3 {
        p.pts = first;
    }
}

/// Offset a region (outer loops CCW, holes CW). Positive `d` shrinks it (moves walls into the
/// material of the region), negative grows it. Returns the new region in the same orientation.
pub fn offset_region(region: &[Poly], d: f64) -> Vec<Poly> {
    if region.is_empty() {
        return vec![];
    }
    if d.abs() < 1e-9 {
        return region.to_vec();
    }
    offset_raw(region, d, THIN_TOL)
}

/// Offset with the outline thinned to `tol` first.
fn offset_raw(region: &[Poly], d: f64, tol: f64) -> Vec<Poly> {
    let shape = Shape::from_plines(region.iter().filter(|p| p.pts.len() > 2).map(|p| to_pline_tol(p, tol)));
    let out = shape.parallel_offset(d, &ShapeOffsetOptions::default());
    out.ccw_plines.iter().chain(out.cw_plines.iter()).map(|ip| from_pline(&ip.polyline)).filter(|p| p.pts.len() > 2 && p.area().abs() > 1e-6).collect()
}

/// [`offset_raw`], with a failure inside the offset library (its own internal checks stop it in
/// a debug build on the same outlines it gets wrong in a release build) turned into "nothing",
/// which the caller's check then rejects.
fn offset_guarded(region: &[Poly], d: f64, tol: f64) -> Vec<Poly> {
    std::panic::catch_unwind(|| offset_raw(region, d, tol)).unwrap_or_default()
}

thread_local! {
    static OFFSET_TROUBLE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many offsets since the last call couldn't be confirmed (see [`Offsetter`]). Resets the count.
pub fn take_offset_trouble() -> usize {
    OFFSET_TROUBLE.with(|c| c.replace(0))
}

/// The walls of a region in a coarse grid of buckets, for fast nearest-wall distances.
pub(crate) struct Walls {
    segs: Vec<(P, P)>,
    x0: f64,
    y0: f64,
    cell: f64,
    nx: usize,
    ny: usize,
    buckets: Vec<Vec<u32>>,
}

impl Walls {
    pub(crate) fn new(region: &[Poly]) -> Walls {
        let mut segs = vec![];
        for l in region {
            let n = l.pts.len();
            for i in 0..n {
                segs.push((l.pts[i], l.pts[(i + 1) % n]));
            }
        }
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for (a, b) in &segs {
            for p in [a, b] {
                lo = [lo[0].min(p[0]), lo[1].min(p[1])];
                hi = [hi[0].max(p[0]), hi[1].max(p[1])];
            }
        }
        if segs.is_empty() {
            return Walls { segs, x0: 0.0, y0: 0.0, cell: 1.0, nx: 1, ny: 1, buckets: vec![vec![]] };
        }
        // Cells of 2 mm, or bigger when there are few walls in a big space: a point in the middle
        // of an empty 4 ft board would otherwise look through hundreds of thousands of empty
        // cells to find its nearest wall (seconds for one pocket).
        let (w, h) = (hi[0] - lo[0], hi[1] - lo[1]);
        let cells = 4.0 * segs.len() as f64 + 64.0;
        let cell = (w * h / cells).sqrt().max(w / cells).max(h / cells).max(2.0) * 1.0001;
        let nx = (w / cell).floor() as usize + 1;
        let ny = (h / cell).floor() as usize + 1;
        let mut buckets = vec![vec![]; nx * ny];
        for (k, (a, b)) in segs.iter().enumerate() {
            let ci = |v: f64, o: f64, n: usize| (((v - o) / cell).floor().max(0.0) as usize).min(n - 1);
            let (i0, i1) = (ci(a[0].min(b[0]), lo[0], nx), ci(a[0].max(b[0]), lo[0], nx));
            let (j0, j1) = (ci(a[1].min(b[1]), lo[1], ny), ci(a[1].max(b[1]), lo[1], ny));
            for j in j0..=j1 {
                for i in i0..=i1 {
                    buckets[j * nx + i].push(k as u32);
                }
            }
        }
        Walls { segs, x0: lo[0], y0: lo[1], cell, nx, ny, buckets }
    }

    /// Distance from `p` to the nearest wall.
    pub(crate) fn distance(&self, p: P) -> f64 {
        let ci = ((p[0] - self.x0) / self.cell).floor() as i64;
        let cj = ((p[1] - self.y0) / self.cell).floor() as i64;
        let mut best = f64::MAX;
        let max_r = self.nx.max(self.ny) as i64 + 1;
        for r in 0..=max_r {
            // Everything in ring r is at least (r - 1) cells away.
            if best < (r - 1).max(0) as f64 * self.cell {
                break;
            }
            for j in cj - r..=cj + r {
                for i in ci - r..=ci + r {
                    if (j - cj).abs() != r && (i - ci).abs() != r {
                        continue;
                    }
                    if i < 0 || j < 0 || i >= self.nx as i64 || j >= self.ny as i64 {
                        continue;
                    }
                    for &k in &self.buckets[j as usize * self.nx + i as usize] {
                        let (a, b) = self.segs[k as usize];
                        best = best.min(dist(p, closest_on_seg(p, a, b)));
                    }
                }
            }
        }
        best
    }
}


/// Rows of a grid over a region with, for each cell centre, whether it is inside (even-odd).
struct Raster {
    x0: f64,
    y0: f64,
    cell: f64,
    nx: usize,
    ny: usize,
}

impl Raster {
    fn fill(&self, loops: &[Poly]) -> Vec<bool> {
        let mut out = vec![false; self.nx * self.ny];
        let mut xs: Vec<f64> = vec![];
        for j in 0..self.ny {
            let y = self.y0 + (j as f64 + 0.5) * self.cell;
            xs.clear();
            for l in loops {
                let n = l.pts.len();
                for i in 0..n {
                    let (a, b) = (l.pts[i], l.pts[(i + 1) % n]);
                    if (a[1] > y) != (b[1] > y) {
                        xs.push((b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) + a[0]);
                    }
                }
            }
            xs.sort_by(|a, b| a.total_cmp(b));
            for pair in xs.chunks_exact(2) {
                let i0 = (((pair[0] - self.x0) / self.cell - 0.5).ceil().max(0.0)) as usize;
                let i1 = ((pair[1] - self.x0) / self.cell - 0.5).floor();
                if i1 < 0.0 {
                    continue;
                }
                for i in i0..=(i1 as usize).min(self.nx - 1) {
                    out[j * self.nx + i] = true;
                }
            }
        }
        out
    }
}

/// One island of a region (an outer loop and its holes) with what's needed to check offsets of it.
struct Island {
    loops: Vec<Poly>,
    walls: Walls,
    raster: Raster,
    /// Distance from each cell centre inside the island to its nearest wall (negative = outside).
    depth: Vec<f32>,
}

/// Inward offsets of a region that are checked before they are used.
///
/// The offset library now and then returns a wrong loop, or none, for an outline drawn with
/// very short lines around a tight curve (letters, mostly) when the offset is close to the
/// curve's radius. A wrong loop puts the bit where it shouldn't be; a missing one leaves
/// material standing. So every result is checked two ways: each loop must sit at the asked
/// distance from the walls, and a grid of points inside the shape must be inside the result
/// exactly where the walls are further away than the offset. A result that fails is made again
/// from a slightly coarser outline (which is what trips the library up); if nothing passes, the
/// first result is used and [`take_offset_trouble`] counts it so the toolpath gets a warning.
pub struct Offsetter {
    islands: Vec<Island>,
}

impl Offsetter {
    pub fn new(region: &[Poly]) -> Offsetter {
        let d = depths(region);
        let mut islands = vec![];
        for (i, l) in region.iter().enumerate() {
            if d[i] % 2 != 0 || l.pts.len() < 3 {
                continue;
            }
            let mut loops = vec![l.clone()];
            for (j, h) in region.iter().enumerate() {
                if d[j] == d[i] + 1 && h.pts.len() > 2 && point_in(h.pts[0], &l.pts) {
                    loops.push(h.clone());
                }
            }
            let (lo, hi) = l.bbox();
            let (w, h) = ((hi[0] - lo[0]).max(1e-6), (hi[1] - lo[1]).max(1e-6));
            let cell = (w * h / 6000.0).sqrt().max(0.02);
            let raster = Raster { x0: lo[0], y0: lo[1], cell, nx: (w / cell).ceil() as usize + 1, ny: (h / cell).ceil() as usize + 1 };
            let walls = Walls::new(&loops);
            let inside = raster.fill(&loops);
            let mut depth = vec![-1.0f32; inside.len()];
            for j in 0..raster.ny {
                for i in 0..raster.nx {
                    if inside[j * raster.nx + i] {
                        depth[j * raster.nx + i] = walls.distance([raster.x0 + (i as f64 + 0.5) * cell, raster.y0 + (j as f64 + 0.5) * cell]) as f32;
                    }
                }
            }
            islands.push(Island { loops, walls, raster, depth });
        }
        Offsetter { islands }
    }

    /// The region shrunk by `d` (> 0), in the same orientation: outer loops counter-clockwise.
    pub fn inward(&self, d: f64) -> Vec<Poly> {
        let mut out = vec![];
        for isl in &self.islands {
            out.extend(isl.inward(d));
        }
        out
    }
}

impl Island {
    fn inward(&self, d: f64) -> Vec<Poly> {
        if d.abs() < 1e-9 {
            return self.loops.clone();
        }
        let mut first: Option<Vec<Poly>> = None;
        for tol in [THIN_TOL, 0.005, 0.01, 0.02, 0.04] {
            let r = offset_guarded(&self.loops, d, tol);
            if self.confirms(&r, d, tol) {
                return r;
            }
            first.get_or_insert(r);
        }
        OFFSET_TROUBLE.with(|c| c.set(c.get() + 1));
        first.unwrap_or_default()
    }

    /// Is `r` the island shrunk by `d`?
    fn confirms(&self, r: &[Poly], d: f64, tol: f64) -> bool {
        // Every loop of the result runs at distance d from the walls.
        for l in r {
            let n = l.pts.len();
            for i in 0..n {
                let (a, b) = (l.pts[i], l.pts[(i + 1) % n]);
                for p in [a, [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]] {
                    if (self.walls.distance(p) - d).abs() > 0.03 + tol {
                        return false;
                    }
                }
            }
        }
        // Points clearly further than d from every wall are inside the result; nearer ones aren't.
        let got = self.raster.fill(r);
        let m = (0.06 + tol) as f32;
        let d = d as f32;
        self.depth.iter().zip(&got).all(|(&w, &g)| if w >= d + m { g } else if w <= d - m { !g } else { true })
    }
}

/// Tidy a region: grow it a hair and shrink it back. This removes zero-width slits (fonts often
/// join a letter's inside and outside with a cut line) and overlapping outlines.
pub fn clean_region(region: &[Poly]) -> Vec<Poly> {
    let grown = offset_region(region, -0.002);
    if grown.is_empty() {
        return region.to_vec();
    }
    let back = offset_region(&grown, 0.002);
    if back.is_empty() {
        region.to_vec()
    } else {
        back
    }
}

/// Ramer-Douglas-Peucker simplification of an open path.
pub fn simplify(pts: &[P], tol: f64) -> Vec<P> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    *keep.last_mut().unwrap() = true;
    let mut stack = vec![(0usize, pts.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let mut best = (0.0, 0usize);
        for i in a + 1..b {
            let d = dist(pts[i], closest_on_seg(pts[i], pts[a], pts[b]));
            if d > best.0 {
                best = (d, i);
            }
        }
        if best.0 > tol {
            keep[best.1] = true;
            stack.push((a, best.1));
            stack.push((best.1, b));
        }
    }
    pts.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn square(s: f64) -> Poly {
        Poly { pts: vec![[0.0, 0.0], [s, 0.0], [s, s], [0.0, s]], closed: true }
    }
    #[test]
    fn offset_sign() {
        let r = as_region(&[square(10.0)]);
        let inner = offset_region(&r, 1.0);
        assert_eq!(inner.len(), 1);
        assert!((inner[0].area() - 64.0).abs() < 0.01, "{}", inner[0].area());
        assert!(inner[0].area() > 0.0);
        let outer = offset_region(&r, -1.0);
        assert!(outer[0].area() > 100.0);
    }
    #[test]
    fn region_with_hole() {
        let mut hole = square(4.0);
        for p in &mut hole.pts {
            p[0] += 3.0;
            p[1] += 3.0;
        }
        let r = as_region(&[square(10.0), hole]);
        assert!(r[0].area() > 0.0 && r[1].area() < 0.0);
        let o = offset_region(&r, 1.0);
        let total: f64 = o.iter().map(|p| p.area()).sum();
        assert!((total - (64.0 - 36.0 - 4.0 * 2.0 * std::f64::consts::PI / 4.0 * 0.0)).abs() < 3.5, "{total}");
    }
}

/// `n` points spread evenly along a closed loop, starting a quarter step in (away from the
/// loop's start, where cuts begin). This is where a toolpath's automatic tabs go; the CAM page
/// draws them with the same rule (`autoTabs` in ui/src/cam/tabs.ts).
pub fn even_points(poly: &Poly, n: usize) -> Vec<P> {
    let path = poly.as_path();
    let total = poly.length();
    if total < 1e-6 {
        return vec![];
    }
    let mut out = vec![];
    for k in 0..n {
        let want = total * (k as f64 + 0.25) / n as f64;
        let mut acc = 0.0;
        for w in path.windows(2) {
            let l = dist(w[0], w[1]);
            if acc + l >= want {
                let t = if l > 0.0 { (want - acc) / l } else { 0.0 };
                out.push([w[0][0] + (w[1][0] - w[0][0]) * t, w[0][1] + (w[1][1] - w[0][1]) * t]);
                break;
            }
            acc += l;
        }
    }
    out
}
