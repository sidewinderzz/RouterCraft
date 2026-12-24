//! Motion geometry: planner blocks (polylines walked at constant speed), GRBL's arc
//! segmentation, per-axis rate limits, and the probe contact model.

use std::f64::consts::TAU;

/// What kind of motion a planner block is; decides which override applies and the state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockKind {
    /// G0 / G28 / G30: rapid override applies.
    Rapid,
    /// G1 / G2 / G3: feed override applies.
    Feed,
    /// `$J=`: no overrides; state shows `Jog`.
    Jog,
    /// G38.x: feed override applies.
    Probe,
}

/// One planner block. A line is a two-point path; an arc is GRBL's segment polyline.
///
/// GRBL plans one block per arc segment; the simulator keeps a whole arc in one block, so an
/// arc line uses one planner slot instead of many. Acceleration is not simulated: a block
/// runs at its full rate from start to end.
#[derive(Clone, Debug)]
pub(crate) struct MotionBlock {
    /// Path points in machine coordinates; `pts[0]` is the start.
    pts: Vec<[f64; 3]>,
    /// Cumulative path length at each point (`cum[0] == 0`).
    cum: Vec<f64>,
    pub kind: BlockKind,
    /// Programmed rate in mm/min, already clamped to `max_rate`.
    pub rate: f64,
    /// Fastest this block may run (the axis limits along its direction), mm/min.
    pub max_rate: f64,
    /// Distance travelled along the path so far, mm.
    pub done: f64,
    /// Segment that contained the last interpolated point (speeds up `position_at`).
    seg: usize,
}

impl MotionBlock {
    /// Build a block along `pts`. Returns `None` for a zero-length path (GRBL drops those).
    pub(crate) fn new(
        pts: Vec<[f64; 3]>,
        kind: BlockKind,
        rate: f64,
        max_rate: f64,
    ) -> Option<Self> {
        let mut cum = Vec::with_capacity(pts.len());
        let mut total = 0.0;
        cum.push(0.0);
        for w in pts.windows(2) {
            total += dist(w[0], w[1]);
            cum.push(total);
        }
        if total < 1e-9 {
            return None;
        }
        Some(MotionBlock {
            pts,
            cum,
            kind,
            rate: rate.min(max_rate),
            max_rate,
            done: 0.0,
            seg: 0,
        })
    }

    /// Straight line from `a` to `b`, rate limited by the axes it moves.
    pub(crate) fn line(
        a: [f64; 3],
        b: [f64; 3],
        kind: BlockKind,
        rate: f64,
        max_rates: [f64; 3],
    ) -> Option<Self> {
        let max_rate = axis_limited_rate(sub(b, a), max_rates);
        Self::new(vec![a, b], kind, rate, max_rate)
    }

    pub(crate) fn length(&self) -> f64 {
        *self.cum.last().unwrap_or(&0.0)
    }

    pub(crate) fn end(&self) -> [f64; 3] {
        *self.pts.last().expect("block has points")
    }

    pub(crate) fn points(&self) -> &[[f64; 3]] {
        &self.pts
    }

    /// Position after travelling `d` mm along the path.
    pub(crate) fn position_at(&mut self, d: f64) -> [f64; 3] {
        let d = d.clamp(0.0, self.length());
        while self.seg + 2 < self.cum.len() && self.cum[self.seg + 1] < d {
            self.seg += 1;
        }
        let (a, b) = (self.pts[self.seg], self.pts[self.seg + 1]);
        let seg_len = self.cum[self.seg + 1] - self.cum[self.seg];
        let f = if seg_len > 0.0 {
            (d - self.cum[self.seg]) / seg_len
        } else {
            1.0
        };
        lerp(a, b, f.clamp(0.0, 1.0))
    }
}

/// Fastest feed (mm/min) along `delta` such that no axis exceeds its max rate.
/// This is how GRBL limits rapids and feeds per axis.
pub(crate) fn axis_limited_rate(delta: [f64; 3], max_rates: [f64; 3]) -> f64 {
    let len = norm(delta);
    if len == 0.0 {
        return max_rates.iter().copied().fold(f64::INFINITY, f64::min);
    }
    let mut rate = f64::INFINITY;
    for a in 0..3 {
        let u = (delta[a] / len).abs();
        if u > 1e-12 {
            rate = rate.min(max_rates[a] / u);
        }
    }
    rate
}

/// GRBL's `mc_arc`: points along an arc from `start` to `target`, including both ends.
///
/// `axes` = (first, second, linear) plane axes; `offset` is the centre relative to `start`
/// in the plane; `tolerance` is `$12` (max chord deviation, mm).
pub(crate) fn arc_points(
    start: [f64; 3],
    target: [f64; 3],
    axes: (usize, usize, usize),
    offset: (f64, f64),
    radius: f64,
    clockwise: bool,
    tolerance: f64,
) -> Vec<[f64; 3]> {
    const ANGULAR_EPS: f64 = 5e-7;
    let (a0, a1, al) = axes;
    let c0 = start[a0] + offset.0;
    let c1 = start[a1] + offset.1;
    // Radius vectors from the centre to the start and to the target.
    let (r0, r1) = (-offset.0, -offset.1);
    let (t0, t1) = (target[a0] - c0, target[a1] - c1);
    let mut angle = (r0 * t1 - r1 * t0).atan2(r0 * t0 + r1 * t1);
    if clockwise {
        if angle >= -ANGULAR_EPS {
            angle -= TAU;
        }
    } else if angle <= ANGULAR_EPS {
        angle += TAU;
    }
    let chord = (tolerance * (2.0 * radius - tolerance)).max(1e-12).sqrt();
    let segments = ((0.5 * angle * radius).abs() / chord)
        .floor()
        .clamp(1.0, 20_000.0) as usize;
    let linear_step = (target[al] - start[al]) / segments as f64;

    let mut pts = Vec::with_capacity(segments + 1);
    pts.push(start);
    for i in 1..segments {
        let theta = angle * i as f64 / segments as f64;
        let (s, c) = theta.sin_cos();
        let mut p = start;
        p[a0] = c0 + r0 * c - r1 * s;
        p[a1] = c1 + r0 * s + r1 * c;
        p[al] = start[al] + linear_step * i as f64;
        pts.push(p);
    }
    pts.push(target);
    pts
}

/// The simulated probe target: a box-shaped piece of material in machine coordinates.
///
/// Each configured face is a half-space; the material is where all of them hold:
/// `z <= z_top` (top surface), `x >= x_min` (left face), `y >= y_min` (front face).
/// So a Z-only setup is an infinite plate, and adding `x_min`/`y_min` makes a front-left
/// corner for XYZ probing. With nothing configured the probe never touches anything.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ProbeRegion {
    pub z_top: Option<f64>,
    pub x_min: Option<f64>,
    pub y_min: Option<f64>,
    pub bitzero: Option<crate::SimBitZero>,
}

const CONTACT_EPS: f64 = 1e-6;

impl ProbeRegion {
    /// Half-spaces as (axis, sign, bound): `sign * p[axis] <= sign * bound`.
    fn faces(&self) -> Vec<(usize, f64, f64)> {
        let mut f = Vec::new();
        if let Some(z) = self.z_top {
            f.push((2, 1.0, z));
        }
        if let Some(x) = self.x_min {
            f.push((0, -1.0, x));
        }
        if let Some(y) = self.y_min {
            f.push((1, -1.0, y));
        }
        f
    }

    /// Is the probe touching (inside or on the surface of) the material at `p`?
    pub(crate) fn contact(&self, p: [f64; 3]) -> bool {
        if let Some(b) = self.bitzero {
            let (dx, dy) = (p[0] - b.center[0], p[1] - b.center[1]);
            let (u, v) = (dx * b.inward[0], dy * b.inward[1]);
            let lo = -b.bore_r - 6.0;
            if p[2] <= b.top_z + CONTACT_EPS && dx.hypot(dy) >= b.bore_r - CONTACT_EPS && u >= lo && u <= 70.0 && v >= lo && v <= 70.0 {
                return true;
            }
        }
        let faces = self.faces();
        !faces.is_empty()
            && faces
                .iter()
                .all(|&(a, s, b)| s * p[a] <= s * b + CONTACT_EPS)
    }

    /// Where a probe move from `start` toward `target` stops, and whether it found the event
    /// it was looking for (touching when `toward`, releasing otherwise). Without the event the
    /// move runs to `target`.
    pub(crate) fn probe_stop(
        &self,
        start: [f64; 3],
        target: [f64; 3],
        toward: bool,
    ) -> ([f64; 3], bool) {
        if self.bitzero.is_some() {
            // Shapes that aren't half-spaces: march along the move, then bisect the edge.
            let len = norm(sub(target, start)).max(1e-9);
            let n = (len / 0.05).ceil() as usize;
            let want = |t: f64| self.contact(lerp(start, target, t)) == toward;
            let mut prev = 0.0;
            for i in 1..=n {
                let t = i as f64 / n as f64;
                if want(t) {
                    let (mut a, mut b) = (prev, t);
                    for _ in 0..40 {
                        let m = (a + b) / 2.0;
                        if want(m) {
                            b = m;
                        } else {
                            a = m;
                        }
                    }
                    return (lerp(start, target, b), true);
                }
                prev = t;
            }
            return (target, false);
        }
        let faces = self.faces();
        let d = sub(target, start);
        // Parameter interval [lo, hi] of the segment start + t*d that lies in the material.
        let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
        let mut empty = faces.is_empty();
        for &(a, s, bound) in &faces {
            let (num, den) = (s * (bound - start[a]) + CONTACT_EPS, s * d[a]);
            if den.abs() < 1e-12 {
                if num < 0.0 {
                    empty = true;
                }
            } else if den > 0.0 {
                hi = hi.min(num / den);
            } else {
                lo = lo.max(num / den);
            }
        }
        if !empty && lo <= hi {
            if toward && lo > 0.0 && lo <= 1.0 {
                return (lerp(start, target, lo), true);
            }
            if !toward && (0.0..1.0).contains(&hi) {
                // Step just past the surface so the probe reads as released.
                let len = norm(d).max(1e-9);
                let t = (hi + 1e-3 / len).min(1.0);
                return (lerp(start, target, t), true);
            }
        }
        (target, false)
    }
}

pub(crate) fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn norm(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

pub(crate) fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm(sub(a, b))
}

pub(crate) fn lerp(a: [f64; 3], b: [f64; 3], f: f64) -> [f64; 3] {
    [
        a[0] + (b[0] - a[0]) * f,
        a[1] + (b[1] - a[1]) * f,
        a[2] + (b[2] - a[2]) * f,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        dist(a, b) < 1e-6
    }

    #[test]
    fn line_interpolates() {
        let mut b = MotionBlock::line(
            [0.0; 3],
            [-10.0, 0.0, 0.0],
            BlockKind::Feed,
            1000.0,
            [5000.0; 3],
        )
        .unwrap();
        assert_eq!(b.length(), 10.0);
        assert!(close(b.position_at(2.5), [-2.5, 0.0, 0.0]));
        assert!(MotionBlock::line([1.0; 3], [1.0; 3], BlockKind::Feed, 1.0, [1.0; 3]).is_none());
    }

    #[test]
    fn axis_limits() {
        assert_eq!(
            axis_limited_rate([10.0, 0.0, 0.0], [5000.0, 5000.0, 1000.0]),
            5000.0
        );
        assert_eq!(
            axis_limited_rate([0.0, 0.0, -1.0], [5000.0, 5000.0, 1000.0]),
            1000.0
        );
        // Diagonal: each axis can do 5000, so the vector can go sqrt(2) times faster.
        let r = axis_limited_rate([1.0, 1.0, 0.0], [5000.0; 3]);
        assert!((r - 5000.0 * 2f64.sqrt()).abs() < 1e-6);
    }

    #[test]
    fn half_circle_arc() {
        // G17 G3 from (10,0) to (-10,0) around the origin: through (0,10).
        let pts = arc_points(
            [10.0, 0.0, 0.0],
            [-10.0, 0.0, 0.0],
            (0, 1, 2),
            (-10.0, 0.0),
            10.0,
            false,
            0.002,
        );
        assert!(pts.len() > 10);
        assert!(pts.iter().all(|p| (p[0].hypot(p[1]) - 10.0).abs() < 1e-6));
        assert!(
            pts.iter().any(|p| p[1] > 9.99),
            "CCW from +X goes through +Y"
        );
        // Same as CW goes through -Y.
        let pts = arc_points(
            [10.0, 0.0, 0.0],
            [-10.0, 0.0, 0.0],
            (0, 1, 2),
            (-10.0, 0.0),
            10.0,
            true,
            0.002,
        );
        assert!(pts.iter().any(|p| p[1] < -9.99));
    }

    #[test]
    fn full_circle_when_start_equals_target() {
        let pts = arc_points(
            [5.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            (0, 1, 2),
            (-5.0, 0.0),
            5.0,
            true,
            0.002,
        );
        assert!(pts.iter().any(|p| p[0] < -4.99));
    }

    #[test]
    fn probe_plate() {
        let r = ProbeRegion {
            z_top: Some(-80.0),
            ..Default::default()
        };
        assert!(!r.contact([0.0, 0.0, -10.0]));
        let (p, hit) = r.probe_stop([0.0, 0.0, -10.0], [0.0, 0.0, -100.0], true);
        assert!(hit);
        assert!((p[2] + 80.0).abs() < 1e-3);
        assert!(r.contact(p));
        // Too short: no contact, runs to the target.
        let (p, hit) = r.probe_stop([0.0, 0.0, -10.0], [0.0, 0.0, -50.0], true);
        assert!(!hit);
        assert_eq!(p, [0.0, 0.0, -50.0]);
        // Away from the surface.
        let (p, hit) = r.probe_stop([0.0, 0.0, -80.0], [0.0, 0.0, -70.0], false);
        assert!(hit);
        assert!(!r.contact(p));
    }

    #[test]
    fn probe_corner() {
        let r = ProbeRegion {
            z_top: Some(-80.0),
            x_min: Some(-500.0),
            y_min: None,
            bitzero: None,
        };
        // Below the top, left of the stock, probing +X hits the left face.
        let (p, hit) = r.probe_stop([-520.0, -100.0, -85.0], [-480.0, -100.0, -85.0], true);
        assert!(hit);
        assert!((p[0] + 500.0).abs() < 1e-3);
        // Above the top it misses.
        let (_, hit) = r.probe_stop([-520.0, -100.0, -75.0], [-480.0, -100.0, -75.0], true);
        assert!(!hit);
    }
}
