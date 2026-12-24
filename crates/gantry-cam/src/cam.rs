//! Toolpath generation: profiles (contour/cutout), pockets, V-carves and drilling.
//!
//! Depths are positive numbers measured down from the top of the stock; the writer gets
//! Z = -depth.

use crate::c2d::Tool;
use crate::gcode::Writer;
use crate::geom::{self, dist, Offsetter, Poly, Walls, P};

#[derive(Clone, Copy, Debug)]
pub struct Feeds {
    pub feed: f64,
    pub plunge: f64,
    pub rpm: f64,
    /// Feed for full-width cuts in a pocket (the first ring at each level and its ramp),
    /// where the whole bit is buried instead of just the stepover. Same as `feed` unless set.
    pub slot: f64,
}

impl Feeds {
    /// Slow full-width cuts so they load the bit no more than a normal ring does: the feed
    /// times the share of the bit a normal ring takes (stepover / diameter), never below
    /// 30% of the feed or the plunge rate.
    pub fn with_slot_for(mut self, step: f64, diameter: f64) -> Feeds {
        if diameter > 0.0 && step > 0.0 && step < diameter {
            self.slot = (self.feed * step / diameter).max(self.feed * 0.3).max(self.plunge.min(self.feed));
        }
        self
    }
}

/// Depth levels from `start` down to `end` (positive, mm), at most `step` apart.
pub fn levels(start: f64, end: f64, step: f64) -> Vec<f64> {
    if end <= start + 1e-6 {
        return vec![];
    }
    let step = if step > 0.01 { step } else { end - start };
    let n = ((end - start) / step - 1e-6).ceil().max(1.0) as usize;
    (1..=n).map(|k| if k == n { end } else { start + step * k as f64 }).collect()
}

/// Cumulative arc lengths of a path (first = 0).
fn arclen(path: &[P]) -> Vec<f64> {
    let mut s = vec![0.0];
    for w in path.windows(2) {
        let l = s.last().unwrap() + dist(w[0], w[1]);
        s.push(l);
    }
    s
}

fn point_at(path: &[P], s: &[f64], at: f64) -> P {
    let total = *s.last().unwrap();
    let at = at.clamp(0.0, total);
    let i = match s.binary_search_by(|v| v.partial_cmp(&at).unwrap()) {
        Ok(i) => return path[i],
        Err(i) => i.clamp(1, path.len() - 1),
    };
    let (a, b) = (path[i - 1], path[i]);
    let seg = s[i] - s[i - 1];
    let t = if seg > 1e-12 { (at - s[i - 1]) / seg } else { 0.0 };
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

/// Arc-length position of the point on `path` nearest `p`.
fn param_of(path: &[P], s: &[f64], p: P) -> f64 {
    let mut best = (f64::MAX, 0.0);
    for i in 1..path.len() {
        let q = geom::closest_on_seg(p, path[i - 1], path[i]);
        let d = dist(p, q);
        if d < best.0 {
            best = (d, s[i - 1] + dist(path[i - 1], q));
        }
    }
    best.1
}

pub struct Tabs {
    /// Arc-length intervals on the path that must stay at tab height.
    pub spans: Vec<(f64, f64)>,
    /// Depth of the top of the tabs.
    pub top: f64,
    /// How far the cut takes to climb each mm onto a tab, and to come back down after it
    /// (1.0 = a 45 degree slope). 0 = square tabs: straight up and straight back down.
    pub slope: f64,
}

/// The slope the bit takes over a ramped tab: 45 degrees.
pub const TAB_SLOPE: f64 = 1.0;

/// Find the tab spans for a toolpath loop from tab positions drawn on the shape.
pub fn tab_spans(path: &[P], tabs: &[P], width: f64, max_dist: f64) -> Vec<(f64, f64)> {
    let s = arclen(path);
    let mut v = vec![];
    for &t in tabs {
        // Only tabs that sit on this loop (a shape may have several loops).
        let at = param_of(path, &s, t);
        if dist(point_at(path, &s, at), t) <= max_dist {
            v.push((at - width / 2.0, at + width / 2.0));
        }
    }
    v
}

/// One trip around (or along) `path` at depth `depth`, optionally ramping down from `from`
/// and lifting over tabs. Returns 3D points (Z negative = below the top).
///
/// A ramp leaves a wedge of material under it. When another pass follows straight on from the
/// same start point, its own ramp takes that wedge off; on the last pass (`finish_ramp`) the
/// tool carries on past the start to the end of the ramp, so nothing is left standing.
fn pass_points(path: &[P], closed: bool, from: f64, depth: f64, ramp_angle: Option<f64>, finish_ramp: bool, tabs: Option<&Tabs>) -> Vec<[f64; 3]> {
    let s = arclen(path);
    let total = *s.last().unwrap();
    if total < 1e-9 {
        return vec![];
    }
    // The ramp keeps its angle. On a loop too short for it, it goes round more than once
    // (a spiral down), then one whole lap at depth cleans up what the spiral left.
    let ramp_len = match ramp_angle {
        Some(a) if closed && depth > from + 1e-6 && a > 0.5 => (depth - from) / a.to_radians().tan(),
        _ => 0.0,
    };
    let end = if ramp_len > total * 0.95 {
        ramp_len + total
    } else if ramp_len > 0.0 && finish_ramp {
        total + ramp_len
    } else {
        total
    };
    let laps = (end / total).ceil() as i32 + 1;
    // Break points: vertices (for each lap), the ramp end and tab edges.
    let mut br: Vec<f64> = vec![];
    for lap in 0..laps {
        for &v in &s {
            br.push(v + lap as f64 * total);
        }
    }
    br.push(ramp_len);
    br.push(end);
    let eps = 1e-5;
    // How far before and after a tab the cut slopes (nothing for square tabs).
    let run = tabs.map(|t| ((depth - t.top) * t.slope).max(0.0)).unwrap_or(0.0);
    if let Some(t) = tabs {
        if depth > t.top + 1e-6 {
            for &(a, b) in &t.spans {
                for lap in -1..laps + 1 {
                    let o = lap as f64 * total;
                    if run > 1e-6 {
                        br.extend([a + o - run, a + o, b + o, b + o + run]);
                    } else {
                        br.extend([a + o - eps, a + o + eps, b + o - eps, b + o + eps]);
                    }
                }
            }
        }
    }
    br.retain(|&v| v >= 0.0 && v <= end + 1e-9);
    br.sort_by(|a, b| a.partial_cmp(b).unwrap());
    br.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    // The deepest the tabs let the cut go here: their top over a tab, and on a ramped tab the
    // slope up to it and down from it. `None` away from every tab.
    let tab_cap = |at: f64| -> Option<f64> {
        let t = tabs?;
        if depth <= t.top {
            return None;
        }
        let m = if closed { at.rem_euclid(total) } else { at };
        let mut cap: Option<f64> = None;
        for &(a, b) in &t.spans {
            for lap in -1..2 {
                let o = lap as f64 * total;
                let out = if m < a + o { a + o - m } else if m > b + o { m - (b + o) } else { 0.0 };
                let c = if out <= 0.0 {
                    t.top
                } else if run > 1e-6 && out < run {
                    t.top + out / t.slope
                } else {
                    continue;
                };
                cap = Some(cap.map_or(c, |v| v.min(c)));
            }
        }
        cap
    };
    br.iter()
        .map(|&at| {
            let xy = point_at(path, &s, if closed { at.rem_euclid(total) } else { at });
            let mut d = if at < ramp_len { from + (depth - from) * at / ramp_len } else { depth };
            if let Some(c) = tab_cap(at) {
                d = d.min(c);
            }
            [xy[0], xy[1], -d]
        })
        .collect()
}

pub struct ProfileJob<'a> {
    pub loops: Vec<Poly>,
    pub start: f64,
    pub levels: Vec<f64>,
    pub feeds: Feeds,
    pub ramp: Option<f64>,
    /// (tab positions per loop, span width, tab top depth, slope onto and off each tab: see
    /// [`Tabs::slope`])
    pub tabs: Option<(&'a [Vec<P>], f64, f64, f64)>,
    /// Set for a finish pass that follows roughing: each closed loop is entered from the slot
    /// the roughing left, on a small arc, and left the same way.
    pub lead: Option<Lead<'a>>,
}

/// What a finish pass knows about the roughing before it.
#[derive(Clone, Copy)]
pub struct Lead<'a> {
    /// The loops the roughing pass cut. The slot it left runs along them.
    pub rough: &'a [Poly],
    /// How far the roughing stayed off this pass's line (mm): the width the finish pass cuts.
    pub allowance: f64,
}

/// How far the finish pass runs on past its start before it leaves the wall (mm), so the
/// place where it came in is cut twice and shows no step.
const LEAD_OVERLAP: f64 = 1.0;

/// The roughing loops that pass within `reach` of a loop's bounding box.
fn rough_near<'a>(l: &Poly, rough: &'a [Poly], reach: f64) -> Vec<&'a Poly> {
    let (lo, hi) = l.bbox();
    rough
        .iter()
        .filter(|r| {
            let (a, b) = r.bbox();
            a[0] <= hi[0] + reach && b[0] >= lo[0] - reach && a[1] <= hi[1] + reach && b[1] >= lo[1] - reach
        })
        .collect()
}

fn near_dist(loops: &[&Poly], p: P) -> f64 {
    loops.iter().map(|l| loop_dist(l, p)).fold(f64::MAX, f64::min)
}

/// Did the roughing pass run beside this finish loop all the way round? Only then is the wall
/// a thin skin the bit can take in one deep pass. Where the roughing bit did not fit (a neck
/// narrower than the bit plus the allowance, a hole it could not enter) or stayed far away (a
/// corner sharper than about 55 degrees), the finish loop would be cutting a full-width slot
/// or a thick corner at full depth, so it has to be cut in depth steps like any other cut.
pub fn roughed(l: &Poly, rough: &[Poly], allowance: f64) -> bool {
    if !l.closed || l.pts.len() < 3 {
        return false;
    }
    let reach = allowance * 2.2 + 0.05;
    let near = rough_near(l, rough, reach);
    if near.is_empty() {
        return false;
    }
    let path = l.as_path();
    let s = arclen(&path);
    let total = *s.last().unwrap();
    // The corners (where the two loops are furthest apart), and points about 1 mm apart.
    let n = (total.ceil() as usize).clamp(8, 4000);
    path.iter().copied().chain((0..n).map(|k| point_at(&path, &s, total * k as f64 / n as f64))).all(|p| near_dist(&near, p) <= reach)
}

/// How a finish pass gets onto one loop and off it again.
struct LeadMoves {
    /// The loop, turned to start where the lead-in lands.
    ring: Poly,
    /// From a point in the roughed slot, a quarter circle onto the start of the loop (the last
    /// point is the loop's start), arriving along the wall instead of pushing straight into it.
    lead_in: Vec<P>,
    /// On past the start by the overlap, then a quarter circle back out into the slot.
    lead_out: Vec<P>,
}

fn unit(a: P, b: P) -> Option<P> {
    let d = dist(a, b);
    (d > 1e-9).then(|| [(b[0] - a[0]) / d, (b[1] - a[1]) / d])
}

/// Quarter circle of radius `r` around `c`, from `c + r*u` to `c + r*v` (`u` and `v` at right
/// angles), as points close enough together to go out as one G2/G3.
fn quarter(c: P, r: f64, u: P, v: P) -> Vec<P> {
    let step = 2.0 * (1.0 - (0.008 / r).min(1.0)).acos();
    let m = ((std::f64::consts::FRAC_PI_2 / step.max(1e-3)).ceil() as usize).clamp(6, 32);
    (0..=m)
        .map(|k| {
            let a = std::f64::consts::FRAC_PI_2 * k as f64 / m as f64;
            [c[0] + r * (u[0] * a.cos() + v[0] * a.sin()), c[1] + r * (u[1] * a.cos() + v[1] * a.sin())]
        })
        .collect()
}

/// Pick where a finish pass starts on a closed loop and work out its lead-in and lead-out.
///
/// The start is the middle of one of the loop's sides: a long straight side if there is one
/// (the slot beside it is straight too), the nearest to the tool among those. It stays clear
/// of the tabs, and both ends of the lead moves must lie in the slot the roughing cut, so the
/// bit goes down in air. `None` when no such place exists; the pass then starts the plain way.
fn lead_moves(l: &Poly, here: P, lead: &Lead, tabs: &[P], tab_width: f64) -> Option<LeadMoves> {
    let r = lead.allowance;
    if !l.closed || l.pts.len() < 3 || r < 0.02 {
        return None;
    }
    let near = rough_near(l, lead.rough, r * 3.0 + 0.05);
    if near.is_empty() {
        return None;
    }
    let total = l.length();
    let ov = LEAD_OVERLAP.min(total / 8.0);
    // Where each tab sits on this loop.
    let whole = l.as_path();
    let sw = arclen(&whole);
    let tab_at: Vec<P> = tabs.iter().map(|&t| point_at(&whole, &sw, param_of(&whole, &sw, t))).collect();
    let keep = tab_width / 2.0 + ov + 2.0 * r + 0.5;
    let n = l.pts.len();
    let long = 2.0 * (ov + r) + 1.0;
    let mut cands: Vec<(bool, f64, P)> = (0..n)
        .map(|i| {
            let (a, b) = (l.pts[i], l.pts[(i + 1) % n]);
            let m = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
            (dist(a, b) < long, dist(m, here), m)
        })
        .collect();
    cands.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.partial_cmp(&b.1).unwrap()));
    // In the slot = within half the allowance of where the roughing bit's centre ran.
    let tol = r * 0.5 + 0.02;
    for &(_, _, m) in cands.iter().take(40) {
        if tab_at.iter().any(|&t| dist(t, m) < keep) {
            continue;
        }
        let ring = l.start_near(m);
        let path = ring.as_path();
        let s = arclen(&path);
        let p0 = path[0];
        let Some(t0) = unit(p0, path[1]) else { continue };
        // The slot is on one side of the loop: the side the roughing loop is on.
        let left = [-t0[1], t0[0]];
        let on_left = near_dist(&near, [p0[0] + left[0] * r, p0[1] + left[1] * r]) <= near_dist(&near, [p0[0] - left[0] * r, p0[1] - left[1] * r]);
        let side = if on_left { 1.0 } else { -1.0 };
        let n0 = [left[0] * side, left[1] * side];
        let c_in = [p0[0] + n0[0] * r, p0[1] + n0[1] * r];
        let lead_in = quarter(c_in, r, [-t0[0], -t0[1]], [-n0[0], -n0[1]]);
        // Leaving: the same shape, mirrored, from the end of the overlap.
        let q = point_at(&path, &s, ov);
        let Some(tq) = unit(point_at(&path, &s, (ov - 0.01).max(0.0)), point_at(&path, &s, ov + 0.01)) else { continue };
        let nq = [-tq[1] * side, tq[0] * side];
        let c_out = [q[0] + nq[0] * r, q[1] + nq[1] * r];
        let mut lead_out: Vec<P> = path.iter().zip(&s).filter(|(_, &at)| at > 1e-6 && at < ov - 1e-6).map(|(p, _)| *p).collect();
        lead_out.extend(quarter(c_out, r, [-nq[0], -nq[1]], tq));
        if near_dist(&near, lead_in[0]) > tol || near_dist(&near, *lead_out.last().unwrap()) > tol {
            continue;
        }
        return Some(LeadMoves { ring, lead_in, lead_out });
    }
    None
}

/// Distance from `p` to the nearest point of a loop or path.
pub fn loop_dist(l: &Poly, p: P) -> f64 {
    let n = l.pts.len();
    match n {
        0 => f64::MAX,
        1 => dist(l.pts[0], p),
        _ => {
            let segs = if l.closed { n } else { n - 1 };
            (0..segs).map(|i| dist(geom::closest_on_seg(p, l.pts[i], l.pts[(i + 1) % n]), p)).fold(f64::MAX, f64::min)
        }
    }
}

/// Where the tool is in X/Y (the origin when it isn't known, as after a tool change).
fn here_xy(w: &Writer) -> P {
    w.here().map(|h| [h[0], h[1]]).unwrap_or([0.0, 0.0])
}

/// Cut each loop level by level. Closed loops stay down between levels; open paths go back and
/// forth. Loops are taken nearest first from wherever the tool actually is, and an open path is
/// started from whichever end is nearer.
pub fn profile(w: &mut Writer, job: &ProfileJob) {
    let mut left: Vec<usize> = (0..job.loops.len()).collect();
    while !left.is_empty() {
        let here = here_xy(w);
        let mut best = (f64::MAX, 0usize, false);
        for (pos, &i) in left.iter().enumerate() {
            let l = &job.loops[i];
            if l.closed || l.pts.len() < 2 {
                let d = loop_dist(l, here);
                if d < best.0 {
                    best = (d, pos, false);
                }
            } else {
                let a = dist(l.pts[0], here);
                let b = dist(*l.pts.last().unwrap(), here);
                if a < best.0 {
                    best = (a, pos, false);
                }
                if b < best.0 {
                    best = (b, pos, true);
                }
            }
        }
        let i = left.remove(best.1);
        let flip = best.2;
        let l = &job.loops[i];
        let lead = job.lead.as_ref().and_then(|ld| {
            // A ramped tab is wider at its foot by the slope on each side, at the deepest level.
            let deepest = job.levels.last().copied().unwrap_or(job.start);
            let (tab_pos, tab_width): (&[P], f64) = job.tabs.map(|(pos, width, top, slope)| (&pos[i][..], width + 2.0 * ((deepest - top) * slope).max(0.0))).unwrap_or((&[], 0.0));
            lead_moves(l, here, ld, tab_pos, tab_width)
        });
        let l = if let Some(m) = &lead {
            m.ring.clone()
        } else if l.closed {
            l.start_near(here)
        } else if flip {
            l.reversed()
        } else {
            l.clone()
        };
        let mut path = l.as_path();
        let tabs = job.tabs.map(|(pos, width, top, slope)| Tabs { spans: tab_spans(&path, &pos[i], width, 1.0e9), top, slope });
        let mut from = job.start;
        for (k, &d) in job.levels.iter().enumerate() {
            let pts = pass_points(&path, l.closed, from, d, job.ramp, k + 1 == job.levels.len(), tabs.as_ref());
            if pts.is_empty() {
                break;
            }
            if let Some(m) = &lead {
                // Down in the slot the roughing left, onto the wall along a small arc, once
                // round, on past the start, and off the wall the same way.
                let (f, plunge) = (job.feeds.feed, job.feeds.plunge);
                let z = pts[0][2];
                let a = m.lead_in[0];
                match w.here() {
                    // The next level: back along the slot to where the lead-in starts.
                    Some(h) if k > 0 => w.cut([a[0], a[1], h[2]], f, plunge),
                    _ => w.travel([a[0], a[1], -from.max(0.0)], 1.0, plunge),
                }
                w.cut([a[0], a[1], z], f, plunge);
                let at = |v: &[P], z: f64| -> Vec<[f64; 3]> { v.iter().map(|p| [p[0], p[1], z]).collect() };
                w.cut_path(&at(&m.lead_in[1..], z), f, plunge);
                w.ramp_path(&pts[1..], f, plunge);
                w.cut_path(&at(&m.lead_out, pts.last().unwrap()[2]), f, plunge);
                from = d;
                continue;
            }
            if k == 0 {
                // The first move down is a rapid only to just above the top of the stock, however
                // deep the cut starts: nothing says the stock is already cut away here.
                w.travel([pts[0][0], pts[0][1], -from.max(0.0)], 1.0, job.feeds.plunge);
            }
            let first = pts[0];
            // Plunge (or step down) at the start of the pass.
            let h = w.here().unwrap_or(first);
            if (h[0] - first[0]).hypot(h[1] - first[1]) > 1e-4 {
                w.travel(first, -from + 1.0, job.feeds.plunge);
            }
            w.cut(first, job.feeds.feed, job.feeds.plunge);
            w.ramp_path(&pts[1..], job.feeds.feed, job.feeds.plunge);
            from = d;
            if !l.closed {
                path.reverse();
            }
        }
        w.retract();
    }
}

/// The rings of a pocket: the region offset inward by `first`, then again by `step` until
/// nothing is left. Returned as (ring index from the outside, loop).
pub fn pocket_rings(region: &[Poly], first: f64, step: f64, max_rings: usize) -> Vec<(usize, Poly)> {
    let mut out = vec![];
    // Every ring is offset from the outline itself (not from the ring before), so it can be
    // checked against the outline and errors don't add up from ring to ring.
    let off = Offsetter::new(region);
    for k in 0..max_rings {
        let cur = off.inward(first + step * k as f64);
        if cur.is_empty() {
            break;
        }
        out.extend(cur.into_iter().map(|p| (k, p)));
    }
    out
}

/// One ring of a pocket at one ring index, with the holes (rings around islands) that go with
/// it, and the rings one step further in that lie inside it.
struct RingNode {
    rings: Vec<usize>,
    kids: Vec<usize>,
}

/// The rings of a pocket as a tree: each separate pocket is a root, and each ring's children
/// are the rings one step further in that lie inside it. A pocket that narrows in the middle
/// splits into two branches, and each branch is its own subtree.
fn ring_tree(rings: &[(usize, Poly)]) -> (Vec<RingNode>, Vec<usize>) {
    let kmax = rings.iter().map(|r| r.0).max().unwrap_or(0);
    let mut nodes: Vec<RingNode> = vec![];
    // Node index of each node's outer loop, by ring index.
    let mut by_k: Vec<Vec<usize>> = vec![vec![]; kmax + 1];
    for k in 0..=kmax {
        let idx: Vec<usize> = (0..rings.len()).filter(|&i| rings[i].0 == k).collect();
        let loops: Vec<Poly> = idx.iter().map(|&i| rings[i].1.clone()).collect();
        let d = geom::depths(&loops);
        let mut owner = vec![usize::MAX; idx.len()];
        for a in 0..idx.len() {
            if d[a] % 2 == 0 {
                owner[a] = nodes.len();
                by_k[k].push(nodes.len());
                nodes.push(RingNode { rings: vec![idx[a]], kids: vec![] });
            }
        }
        for h in 0..idx.len() {
            if d[h] % 2 == 0 || loops[h].pts.is_empty() {
                continue;
            }
            // The hole goes with the smallest outer loop around it.
            let around = (0..idx.len())
                .filter(|&a| d[a] % 2 == 0 && d[a] + 1 == d[h] && geom::point_in(loops[h].pts[0], &loops[a].pts))
                .min_by(|&a, &b| loops[a].area().abs().partial_cmp(&loops[b].area().abs()).unwrap());
            match around {
                Some(a) => nodes[owner[a]].rings.push(idx[h]),
                None => {
                    by_k[k].push(nodes.len());
                    nodes.push(RingNode { rings: vec![idx[h]], kids: vec![] });
                }
            }
        }
    }
    let mut roots = vec![];
    for k in 0..=kmax {
        for &n in &by_k[k] {
            let outer = &rings[nodes[n].rings[0]].1;
            let probe = outer.pts.first().copied();
            // Parent: the smallest ring one step out that this one lies inside.
            let parent = if k == 0 {
                None
            } else {
                probe.and_then(|p| {
                    by_k[k - 1]
                        .iter()
                        .copied()
                        .filter(|&m| geom::point_in(p, &rings[nodes[m].rings[0]].1.pts))
                        .min_by(|&a, &b| rings[nodes[a].rings[0]].1.area().abs().partial_cmp(&rings[nodes[b].rings[0]].1.area().abs()).unwrap())
                })
            };
            match parent {
                Some(m) => nodes[m].kids.push(n),
                None => roots.push(n),
            }
        }
    }
    (nodes, roots)
}

/// Nearest distance from `p` to any ring of a node.
fn node_dist(nodes: &[RingNode], rings: &[(usize, Poly)], n: usize, p: P) -> f64 {
    nodes[n].rings.iter().map(|&i| loop_dist(&rings[i].1, p)).fold(f64::MAX, f64::min)
}

/// Settings for clearing one level of a pocket.
struct RingCut<'a> {
    rings: &'a [(usize, Poly)],
    start: f64,
    from: f64,
    d: f64,
    step: f64,
    feeds: Feeds,
    ramp: Option<f64>,
    climb: bool,
    cur_k: usize,
}

impl RingCut<'_> {
    fn ring(&mut self, w: &mut Writer, i: usize) {
        let here = here_xy(w);
        let (k, ring) = &self.rings[i];
        let d = self.d;
        // Rings come counter-clockwise with the uncut material outside them, on the right:
        // that is climb. Conventional runs them the other way.
        let ring = if self.climb { ring.clone() } else { ring.reversed() };
        let ring = ring.start_near(here);
        let path = ring.as_path();
        let start_pt = path[0];
        let near = w.here().map(|h| (h[0] - start_pt[0]).hypot(h[1] - start_pt[1]) <= self.step * 1.3 && (h[2] + d).abs() < 1e-6).unwrap_or(false);
        let pts = if near && self.cur_k == k + 1 {
            // Step straight out to the next ring at depth.
            w.cut([start_pt[0], start_pt[1], -d], self.feeds.feed, self.feeds.plunge);
            pass_points(&path, true, d, d, None, true, None)
        } else {
            // Rapid down only as far as this toolpath has cut itself: on its first level
            // that is just above the top of the stock.
            let clear = if self.from > self.start + 1e-9 { -self.from + 1.0 } else { 1.0 };
            w.travel([start_pt[0], start_pt[1], -self.from], clear, self.feeds.plunge);
            // Coming into fresh stock: this ring (and its ramp) is cut with the whole width
            // of the bit, so it goes at the slot feed.
            let pts = pass_points(&path, true, self.from, d, self.ramp, true, None);
            w.ramp_path(&pts, self.feeds.slot, self.feeds.plunge);
            self.cur_k = *k;
            return;
        };
        w.cut_path(&pts, self.feeds.feed, self.feeds.plunge);
        self.cur_k = *k;
    }

    /// Clear a node's whole subtree: the branches further in first (nearest first, each one
    /// finished before the next), then the node's own rings.
    fn subtree(&mut self, w: &mut Writer, nodes: &[RingNode], n: usize) {
        let mut kids = nodes[n].kids.clone();
        while !kids.is_empty() {
            let here = here_xy(w);
            let pos = (0..kids.len()).min_by(|&a, &b| node_dist(nodes, self.rings, kids[a], here).partial_cmp(&node_dist(nodes, self.rings, kids[b], here)).unwrap()).unwrap();
            let kid = kids.remove(pos);
            self.subtree(w, nodes, kid);
        }
        let mut own = nodes[n].rings.clone();
        while !own.is_empty() {
            let here = here_xy(w);
            let pos = (0..own.len()).min_by(|&a, &b| loop_dist(&self.rings[own[a]].1, here).partial_cmp(&loop_dist(&self.rings[own[b]].1, here)).unwrap()).unwrap();
            let i = own.remove(pos);
            self.ring(w, i);
        }
    }
}

/// Finishing pass for [`pocket`]: the walls (the outline offset in by the bit radius), the
/// depth they are cut at, and whether that pass climbs.
pub struct PocketFinish<'a> {
    pub walls: &'a [Poly],
    /// Depths the walls are cut at: just the full depth, or steps down to it.
    pub levels: &'a [f64],
    pub climb: bool,
}

/// Clear a pocket one separate pocket at a time, nearest first: every level of one pocket (and
/// its wall finish, if asked) before the tool moves on to the next. Within a pocket each level
/// goes from the middle out, finishing one branch before the next and staying down between
/// rings when the next ring is right next to the current one.
#[allow(clippy::too_many_arguments)]
pub fn pocket(w: &mut Writer, rings: &[(usize, Poly)], start: f64, levels: &[f64], step: f64, feeds: Feeds, ramp: Option<f64>, climb: bool, finish: Option<PocketFinish>) {
    if rings.is_empty() {
        return;
    }
    let (nodes, roots) = ring_tree(rings);
    // Each wall goes with the pocket whose outermost rings are nearest to it.
    let mut walls_of: Vec<Vec<Poly>> = vec![vec![]; roots.len()];
    if let Some(f) = &finish {
        for wall in f.walls {
            let Some(&p) = wall.pts.first() else { continue };
            let r = (0..roots.len()).min_by(|&a, &b| node_dist(&nodes, rings, roots[a], p).partial_cmp(&node_dist(&nodes, rings, roots[b], p)).unwrap()).unwrap();
            walls_of[r].push(wall.clone());
        }
    }
    let mut left: Vec<usize> = (0..roots.len()).collect();
    while !left.is_empty() {
        let here = here_xy(w);
        let pos = (0..left.len()).min_by(|&a, &b| node_dist(&nodes, rings, roots[left[a]], here).partial_cmp(&node_dist(&nodes, rings, roots[left[b]], here)).unwrap()).unwrap();
        let r = left.remove(pos);
        let mut cut = RingCut { rings, start, from: start, d: start, step, feeds, ramp, climb, cur_k: usize::MAX };
        for &d in levels {
            cut.d = d;
            cut.cur_k = usize::MAX;
            cut.subtree(w, &nodes, roots[r]);
            w.retract();
            cut.from = d;
        }
        if let Some(f) = &finish {
            if !walls_of[r].is_empty() {
                let mut mine: Vec<(usize, Poly)> = vec![];
                collect_rings(&nodes, rings, roots[r], &mut mine);
                pocket_finish(w, &walls_of[r], &mine, f.levels, feeds, f.climb);
            }
        }
    }
}

fn collect_rings(nodes: &[RingNode], rings: &[(usize, Poly)], n: usize, out: &mut Vec<(usize, Poly)>) {
    for &i in &nodes[n].rings {
        out.push(rings[i].clone());
    }
    for &k in &nodes[n].kids {
        collect_rings(nodes, rings, k, out);
    }
}

/// The parts of `rings` that a round bit whose centre can go anywhere in `centre` (and no
/// further) never comes within `reach` of: the corners and narrow places it leaves standing.
/// Whole rings come back closed, the rest as open runs.
pub fn rest_runs(rings: &[(usize, Poly)], centre: &[Poly], reach: f64) -> Vec<Poly> {
    let walls = if centre.is_empty() { None } else { Some(Walls::new(centre)) };
    let missed = |p: P| match &walls {
        None => true,
        Some(w) => centre.iter().filter(|l| geom::point_in(p, &l.pts)).count() % 2 == 0 && w.distance(p) > reach,
    };
    let mut out = vec![];
    for (_, ring) in rings {
        // Points close enough together that a run's ends are found to a fraction of the bit's tip.
        let path = ring.as_path();
        let mut pts: Vec<P> = vec![];
        for seg in path.windows(2) {
            let n = (dist(seg[0], seg[1]) / 0.2).ceil().max(1.0) as usize;
            for k in 0..n {
                let t = k as f64 / n as f64;
                pts.push([seg[0][0] + (seg[1][0] - seg[0][0]) * t, seg[0][1] + (seg[1][1] - seg[0][1]) * t]);
            }
        }
        let keep: Vec<bool> = pts.iter().map(|&p| missed(p)).collect();
        if keep.iter().all(|&k| k) {
            out.push(ring.clone());
            continue;
        }
        let Some(first_off) = keep.iter().position(|&k| !k) else { continue };
        let n = pts.len();
        let mut cur: Vec<P> = vec![];
        for s in 0..=n {
            let i = (first_off + s) % n;
            if keep[i] && s < n {
                cur.push(pts[i]);
            } else if !cur.is_empty() {
                let run = Poly { pts: geom::simplify(&std::mem::take(&mut cur), 0.005), closed: false };
                if run.pts.len() >= 2 && run.length() > 0.15 {
                    out.push(run);
                }
            }
        }
    }
    out
}

/// V-carve along the medial axis of a region. Returns false if the centre-line maths failed.
pub struct VCarve {
    pub start: f64,
    /// Deepest cut allowed (flat bottom), mm below `start`.
    pub max_depth: f64,
    pub tan_half: f64,
    pub stepdown: f64,
    pub feeds: Feeds,
}

/// Finishing pass on the pocket walls: the roughing rings stayed `stock_to_leave` away from the
/// walls; this takes that last bit off, one pass per wall at each of `levels` (normally just
/// the full depth), so the pocket comes out the size it was drawn. Each wall is entered from
/// the nearest point of the outermost roughing ring (already cleared to depth) and left the
/// same way.
pub fn pocket_finish(w: &mut Writer, walls: &[Poly], rough: &[(usize, Poly)], levels: &[f64], feeds: Feeds, climb: bool) {
    let outer: Vec<&Poly> = rough.iter().filter(|(k, _)| *k == 0).map(|(_, p)| p).collect();
    let mut left: Vec<&Poly> = walls.iter().collect();
    while !left.is_empty() {
        let here = here_xy(w);
        let pos = (0..left.len()).min_by(|&a, &b| loop_dist(left[a], here).partial_cmp(&loop_dist(left[b], here)).unwrap()).unwrap();
        let wall = left.remove(pos);
        let ring = if climb { wall.clone() } else { wall.reversed() };
        let ring = ring.start_near(here);
        let path = ring.as_path();
        let s = path[0];
        // Nearest cleared point to the wall's start.
        let mut entry = (f64::MAX, s);
        for o in &outer {
            let op = o.as_path();
            for seg in op.windows(2) {
                let q = geom::closest_on_seg(s, seg[0], seg[1]);
                let d = dist(q, s);
                if d < entry.0 {
                    entry = (d, q);
                }
            }
        }
        let e = entry.1;
        for (k, &depth) in levels.iter().enumerate() {
            if k == 0 {
                w.travel([e[0], e[1], -depth], -depth + 1.0, feeds.plunge);
            } else {
                // Back where this wall was entered, in the cleared ring: straight down there.
                w.cut([e[0], e[1], -depth], feeds.feed, feeds.plunge);
            }
            w.cut([s[0], s[1], -depth], feeds.feed, feeds.plunge);
            let pts = pass_points(&path, true, depth, depth, None, true, None);
            w.cut_path(&pts, feeds.feed, feeds.plunge);
            w.cut([e[0], e[1], -depth], feeds.feed, feeds.plunge);
        }
        w.retract();
    }
}

/// Split a region into islands: each outer loop with the holes directly inside it.
pub fn islands(region: &[Poly]) -> Vec<Vec<Poly>> {
    let d = geom::depths(region);
    let mut out: Vec<Vec<Poly>> = vec![];
    for (i, l) in region.iter().enumerate() {
        if d[i] % 2 != 0 {
            continue;
        }
        let mut isl = vec![l.clone()];
        for (j, h) in region.iter().enumerate() {
            if d[j] == d[i] + 1 && geom::point_in(h.pts[0], &l.pts) {
                isl.push(h.clone());
            }
        }
        out.push(isl);
    }
    out
}

fn wall_distance(region: &[Poly], p: P) -> f64 {
    let mut best = f64::MAX;
    for l in region {
        let n = l.pts.len();
        for i in 0..n {
            let q = geom::closest_on_seg(p, l.pts[i], l.pts[(i + 1) % n]);
            best = best.min(dist(p, q));
        }
    }
    best
}

fn inside_region(region: &[Poly], p: P) -> bool {
    region.iter().filter(|l| geom::point_in(p, &l.pts)).count() % 2 == 1
}

/// Centre lines of a region with the distance to the nearest wall as the third value.
/// Each island is done on its own (the centre-line library mixes up separate shapes), and any
/// point that isn't inside the shape at the distance it claims is thrown out.
pub fn centerlines(region: &[Poly]) -> Result<Vec<Vec<[f64; 3]>>, String> {
    let mut all = vec![];
    let mut errors = vec![];
    for isl in islands(region) {
        match centerlines_one(&isl) {
            Ok(lines) => {
                for l in lines {
                    // Keep runs of points that check out.
                    let mut run: Vec<[f64; 3]> = vec![];
                    for p in l {
                        let xy = [p[0], p[1]];
                        let ok = inside_region(&isl, xy) || p[2] < 0.01;
                        let real = wall_distance(&isl, xy);
                        if ok && (real - p[2]).abs() < 0.05 + 0.02 * real {
                            run.push([p[0], p[1], real]);
                        } else {
                            if run.len() >= 2 {
                                all.push(std::mem::take(&mut run));
                            }
                            run.clear();
                        }
                    }
                    if run.len() >= 2 {
                        all.push(run);
                    }
                }
            }
            Err(e) => errors.push(e),
        }
    }
    if all.is_empty() && !errors.is_empty() {
        return Err(errors.join("; "));
    }
    let walls = Walls::new(region);
    let mut lines: Vec<Vec<[f64; 3]>> = all.into_iter().map(|l| refine_line(&walls, &l)).filter(|l| l.len() >= 2).collect();
    reach_corners(region, &walls, &mut lines);
    Ok(lines)
}

/// Run the bit out to the tip of every outside corner. The centre lines from the triangulation
/// stop a little short of a narrow corner (the tip of an N's diagonal, a serif point) and miss
/// the branch into a wide one altogether (a hexagon's corners), which leaves the corner rounded.
/// A corner's own centre line is the line that splits its angle, for as long as its two edges
/// are the nearest walls. For each corner the cut doesn't already reach, that line is followed
/// in from the tip and added; its depth is held to the wall distance like every other line.
fn reach_corners(region: &[Poly], walls: &Walls, lines: &mut Vec<Vec<[f64; 3]>>) {
    let mut extra = vec![];
    for lp in region {
        let n = lp.pts.len();
        for i in 0..n {
            let v = lp.pts[i];
            let (a, b) = (lp.pts[(i + n - 1) % n], lp.pts[(i + 1) % n]);
            let (la, lb) = (dist(a, v), dist(b, v));
            if la < 1e-9 || lb < 1e-9 {
                continue;
            }
            let u = [(a[0] - v[0]) / la, (a[1] - v[1]) / la];
            let w = [(b[0] - v[0]) / lb, (b[1] - v[1]) / lb];
            let cos = u[0] * w[0] + u[1] * w[1];
            // Nearly straight (or a smooth curve's vertex): nothing to sharpen.
            if cos <= -0.996 {
                continue;
            }
            let bis = [u[0] + w[0], u[1] + w[1]];
            let bl = bis[0].hypot(bis[1]);
            if bl < 1e-9 || !inside_region(region, [v[0] + bis[0] / bl * 0.01, v[1] + bis[1] / bl * 0.01]) {
                continue; // an inside corner
            }
            let dir = [bis[0] / bl, bis[1] / bl];
            // Does a line already cut out to this corner? If one nearly does, it is this
            // corner's centre line stopping short: no need to go in further than where it is.
            let mut reach = (f64::MAX, f64::MAX);
            for p in lines.iter().flatten() {
                let far = dist([p[0], p[1]], v);
                if far - p[2] < reach.0 {
                    reach = (far - p[2], far);
                }
            }
            if reach.0 < 0.05 {
                continue;
            }
            let sin_half = ((1.0 - cos) / 2.0).sqrt();
            let most = if reach.1 < f64::MAX { reach.1 + 0.3 } else { f64::MAX };
            let mut s = 0.0;
            loop {
                let t = s + REFINE_STEP;
                let p = [v[0] + dir[0] * t, v[1] + dir[1] * t];
                // Still half way between the corner's two edges, with nothing else nearer?
                if t > most || !inside_region(region, p) || walls.distance(p) < t * sin_half - 0.02 {
                    break;
                }
                s = t;
            }
            if s > 2.0 * REFINE_STEP {
                let e = [v[0] + dir[0] * s, v[1] + dir[1] * s];
                let l = refine_line(walls, &[[e[0], e[1], walls.distance(e)], [v[0], v[1], 0.0]]);
                if l.len() >= 2 {
                    extra.push(l);
                }
            }
        }
    }
    lines.extend(extra);
}

/// Spacing (mm) at which a centre line is checked against the walls.
const REFINE_STEP: f64 = 0.1;
/// How far (mm) a straight move may stray from the true wall distance before a point is kept.
const REFINE_TOL: f64 = 0.01;

/// Make a centre line safe to cut with straight moves. The bit's depth follows the wall
/// distance, which isn't straight between two centre-line points (at a junction or along a
/// branch running into a corner it curves), so a straight move between sparse points cuts too
/// deep in the middle and the V-bit's sides reach past the outline: rounded "ears" at serif
/// corners and junctions. Here the line is sampled every 0.1 mm with each point's true wall
/// distance, then thinned back out keeping every point a straight move would miss by more
/// than 0.01 mm.
fn refine_line(walls: &Walls, line: &[[f64; 3]]) -> Vec<[f64; 3]> {
    let mut dense: Vec<[f64; 3]> = vec![];
    for w in line.windows(2) {
        let (a, b) = (w[0], w[1]);
        let n = ((b[0] - a[0]).hypot(b[1] - a[1]) / REFINE_STEP).ceil().max(1.0) as usize;
        for k in 0..n {
            let t = k as f64 / n as f64;
            let p = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            // A point's wall distance is the most it may have: never more than the walls allow.
            let d = if k == 0 { a[2] } else { a[2].max(b[2]) };
            dense.push([p[0], p[1], d.min(walls.distance(p))]);
        }
    }
    if let Some(l) = line.last() {
        dense.push([l[0], l[1], l[2].min(walls.distance([l[0], l[1]]))]);
    }
    simplify_under(&dense, REFINE_TOL)
}

/// Thin a line of (x, y, wall distance) points, keeping the ends, so that the straight moves
/// between kept points are within `tol` of every dropped point and never above its wall
/// distance by more than `tol` (Douglas-Peucker, one-sided on the depth).
fn simplify_under(pts: &[[f64; 3]], tol: f64) -> Vec<[f64; 3]> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    *keep.last_mut().unwrap() = true;
    let mut stack = vec![(0usize, pts.len() - 1)];
    while let Some((i, j)) = stack.pop() {
        if j <= i + 1 {
            continue;
        }
        let (a, b) = (pts[i], pts[j]);
        let len = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-12);
        let mut worst = (0.0, 0usize);
        for (k, p) in pts.iter().enumerate().take(j).skip(i + 1) {
            // Where the straight move passes this point and the distance it would use there.
            let t = (((p[0] - a[0]) * (b[0] - a[0]) + (p[1] - a[1]) * (b[1] - a[1])) / (len * len)).clamp(0.0, 1.0);
            let q = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
            let off = (p[0] - q[0]).hypot(p[1] - q[1]);
            let over = (q[2] - p[2]).max(0.0);
            let e = off.max(over);
            if e > worst.0 {
                worst = (e, k);
            }
        }
        if worst.0 > tol {
            keep[worst.1] = true;
            stack.push((i, worst.1));
            stack.push((worst.1, j));
        }
    }
    pts.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

/// Medial axis of one island from a Delaunay triangulation of points sampled densely along its
/// walls. The Voronoi edges between triangles (joining their circumcentres) approximate the
/// centre lines; each node's circumradius is its distance to the wall. Edges that only come from
/// two neighbouring points on a smooth wall are spikes and get dropped; edges coming from the two
/// sides of a sharp corner are kept, which carves the corner out crisply.
fn centerlines_one(region: &[Poly]) -> Result<Vec<Vec<[f64; 3]>>, String> {
    // Sample spacing: fine enough for small letters, coarse enough to stay fast.
    let perim: f64 = region.iter().map(|l| l.length()).sum();
    let h = (perim / 60000.0).clamp(0.05, 0.25);
    let mut pts: Vec<delaunator::Point> = vec![];
    let mut meta: Vec<(usize, f64, f64)> = vec![]; // (loop, arc position, loop length)
    for (li, l) in region.iter().enumerate() {
        let path = l.as_path();
        let total = l.length();
        let mut s = 0.0;
        for w in path.windows(2) {
            let len = dist(w[0], w[1]);
            let n = (len / h).ceil().max(1.0) as usize;
            for k in 0..n {
                let t = k as f64 / n as f64;
                pts.push(delaunator::Point { x: w[0][0] + (w[1][0] - w[0][0]) * t, y: w[0][1] + (w[1][1] - w[0][1]) * t });
                meta.push((li, s + len * t, total));
            }
            s += len;
        }
    }
    if pts.len() < 3 {
        return Ok(vec![]);
    }
    let tr = delaunator::triangulate(&pts);
    let nt = tr.triangles.len() / 3;
    if nt == 0 {
        return Err("the shape's outline couldn't be triangulated".into());
    }
    // Circumcentre and radius of each triangle, and whether it lies inside the shape.
    let mut cc: Vec<([f64; 3], bool)> = Vec::with_capacity(nt);
    for t in 0..nt {
        let [a, b, c] = [&pts[tr.triangles[3 * t]], &pts[tr.triangles[3 * t + 1]], &pts[tr.triangles[3 * t + 2]]];
        let d = 2.0 * (a.x * (b.y - c.y) + b.x * (c.y - a.y) + c.x * (a.y - b.y));
        if d.abs() < 1e-12 {
            cc.push(([0.0, 0.0, 0.0], false));
            continue;
        }
        let (a2, b2, c2) = (a.x * a.x + a.y * a.y, b.x * b.x + b.y * b.y, c.x * c.x + c.y * c.y);
        let ux = (a2 * (b.y - c.y) + b2 * (c.y - a.y) + c2 * (a.y - b.y)) / d;
        let uy = (a2 * (c.x - b.x) + b2 * (a.x - c.x) + c2 * (b.x - a.x)) / d;
        let r = (ux - a.x).hypot(uy - a.y);
        let centroid = [(a.x + b.x + c.x) / 3.0, (a.y + b.y + c.y) / 3.0];
        let ok = inside_region(region, centroid) && inside_region(region, [ux, uy]);
        cc.push(([ux, uy, r], ok));
    }
    let arc = |i: usize, j: usize| -> f64 {
        let (li, si, total) = meta[i];
        let (lj, sj, _) = meta[j];
        if li != lj {
            return f64::INFINITY;
        }
        let d = (si - sj).abs();
        d.min(total - d)
    };
    // Kept Voronoi edges as an adjacency list between triangles.
    let mut adj: Vec<Vec<usize>> = vec![vec![]; nt];
    for e in 0..tr.triangles.len() {
        let o = tr.halfedges[e];
        if o == delaunator::EMPTY || o < e {
            continue;
        }
        let (t1, t2) = (e / 3, o / 3);
        if !cc[t1].1 || !cc[t2].1 {
            continue;
        }
        let p = tr.triangles[e];
        let q = tr.triangles[if e % 3 == 2 { e - 2 } else { e + 1 }];
        let eu = (pts[p].x - pts[q].x).hypot(pts[p].y - pts[q].y);
        if eu < 1e-12 {
            continue;
        }
        if arc(p, q) > eu * 1.15 + h * 0.5 {
            adj[t1].push(t2);
            adj[t2].push(t1);
        }
    }
    // Chain the graph into polylines (break at junctions).
    let mut used: std::collections::HashSet<(usize, usize)> = Default::default();
    let key = |a: usize, b: usize| if a < b { (a, b) } else { (b, a) };
    let mut out: Vec<Vec<[f64; 3]>> = vec![];
    let starts: Vec<usize> = (0..nt).filter(|&t| !adj[t].is_empty() && adj[t].len() != 2).chain((0..nt).filter(|&t| adj[t].len() == 2)).collect();
    for s0 in starts {
        for &n0 in &adj[s0].clone() {
            if used.contains(&key(s0, n0)) {
                continue;
            }
            let mut line = vec![cc[s0].0];
            let (mut prev, mut cur) = (s0, n0);
            used.insert(key(prev, cur));
            loop {
                line.push(cc[cur].0);
                if adj[cur].len() != 2 {
                    break;
                }
                let next = if adj[cur][0] == prev { adj[cur][1] } else { adj[cur][0] };
                if used.contains(&key(cur, next)) {
                    break;
                }
                used.insert(key(cur, next));
                prev = cur;
                cur = next;
            }
            out.push(simplify3(&line, 0.01));
        }
    }
    out.retain(|l| l.len() >= 2);
    Ok(out)
}

/// Ramer-Douglas-Peucker on (x, y, depth) points; depth error counts like position error.
fn simplify3(pts: &[[f64; 3]], tol: f64) -> Vec<[f64; 3]> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let d3 = |p: &[f64; 3], a: &[f64; 3], b: &[f64; 3]| -> f64 {
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ap = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
        let l2 = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
        let t = if l2 > 1e-18 { ((ap[0] * ab[0] + ap[1] * ab[1] + ap[2] * ab[2]) / l2).clamp(0.0, 1.0) } else { 0.0 };
        let q = [a[0] + ab[0] * t - p[0], a[1] + ab[1] * t - p[1], a[2] + ab[2] * t - p[2]];
        (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt()
    };
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    *keep.last_mut().unwrap() = true;
    let mut stack = vec![(0usize, pts.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let mut best = (0.0, 0usize);
        for i in a + 1..b {
            let d = d3(&pts[i], &pts[a], &pts[b]);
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

/// Carve the centre lines. Each point's depth = wall distance / tan(half angle), capped at the
/// flat depth; deep cuts are taken in `stepdown` layers.
pub fn vcarve_lines(w: &mut Writer, lines: &[Vec<[f64; 3]>], v: &VCarve) {
    let depth_of = |p: &[f64; 3]| (p[2] / v.tan_half).min(v.max_depth);
    let deepest = lines.iter().flatten().map(depth_of).fold(0.0, f64::max);
    let lv = levels(0.0, deepest, v.stepdown);
    let mut prev = 0.0;
    for &limit in &lv {
        // Runs of each line that still need cutting at this layer.
        let mut runs: Vec<Vec<[f64; 3]>> = vec![];
        for l in lines {
            // The depth stops following the walls where it reaches this layer's limit (or the
            // flat depth). Without a point there, a straight move from a shallow point to a
            // capped one cuts too shallow all the way along: a star's points stay uncut.
            let l = &split_at_distance(l, limit * v.tan_half);
            let need: Vec<bool> = l.iter().map(|p| depth_of(p) > prev + 1e-3).collect();
            let mut cur: Vec<[f64; 3]> = vec![];
            for (i, p) in l.iter().enumerate() {
                let take = need[i] || (i > 0 && need[i - 1]) || need.get(i + 1).copied().unwrap_or(false);
                if take {
                    cur.push([p[0], p[1], -(v.start + depth_of(p).min(limit))]);
                } else if !cur.is_empty() {
                    runs.push(std::mem::take(&mut cur));
                }
            }
            if !cur.is_empty() {
                runs.push(cur);
            }
        }
        runs.retain(|r| r.len() >= 2);
        // Nearest-neighbour order, flipping runs to start at the nearer end.
        let mut left = runs;
        while !left.is_empty() {
            let here = w.here().map(|h| [h[0], h[1]]).unwrap_or([0.0, 0.0]);
            let mut best = (f64::MAX, 0, false);
            for (i, r) in left.iter().enumerate() {
                let a = dist([r[0][0], r[0][1]], here);
                let b = dist([r.last().unwrap()[0], r.last().unwrap()[1]], here);
                if a < best.0 {
                    best = (a, i, false);
                }
                if b < best.0 {
                    best = (b, i, true);
                }
            }
            let mut r = left.swap_remove(best.1);
            if best.2 {
                r.reverse();
            }
            let joined = w.here().map(|h| (h[0] - r[0][0]).hypot(h[1] - r[0][1]) < 1e-3 && (h[2] - r[0][2]).abs() < 1e-3).unwrap_or(false);
            if !joined {
                w.travel(r[0], 1.0, v.feeds.plunge);
            }
            for p in &r[1..] {
                w.cut(*p, v.feeds.feed, v.feeds.plunge);
            }
        }
        w.retract();
        prev = limit;
    }
}

/// `line` with a point added wherever its wall distance crosses `r`.
fn split_at_distance(line: &[[f64; 3]], r: f64) -> Vec<[f64; 3]> {
    let mut out = Vec::with_capacity(line.len() + 4);
    for (i, p) in line.iter().enumerate() {
        if i > 0 {
            let a = line[i - 1];
            if (a[2] - r) * (p[2] - r) < -1e-12 {
                let t = (r - a[2]) / (p[2] - a[2]);
                out.push([a[0] + (p[0] - a[0]) * t, a[1] + (p[1] - a[1]) * t, r]);
            }
        }
        out.push(*p);
    }
    out
}

/// Settings for [`surface`]: flattening the top of a board with side-by-side passes.
pub struct Surface {
    /// The board's lower-left and upper-right corners.
    pub lo: P,
    pub hi: P,
    pub radius: f64,
    /// The most the bit takes sideways on a pass.
    pub stepover: f64,
    /// Passes run along X (else along Y).
    pub along_x: bool,
    /// Back and forth without lifting (else every pass the same way, lifting to come back).
    pub zigzag: bool,
    /// The bit runs right off the board before it turns round (else its centre stops just past
    /// the edge, for when something stands at the ends).
    pub turn_off: bool,
    /// How far past the board the cut carries on: off each end, and past the far side.
    pub over: f64,
    pub start: f64,
    pub levels: Vec<f64>,
    pub feeds: Feeds,
}

/// What [`surface`] laid out, for the toolpath's note.
pub struct SurfacePlan {
    pub passes: usize,
    /// Width the bit takes on each pass (at most the stepover).
    pub cut_width: f64,
    /// How far the bit's centre goes past each end of the board.
    pub end_run: f64,
    /// How far the bit's edge hangs off the side the first pass runs along.
    pub side_hang: f64,
}

impl Surface {
    /// The passes: how many, how wide a cut each takes, and each one's place across the board
    /// (the bit's centre, measured from the side the first pass runs along).
    ///
    /// The first pass hangs off the side so it takes one cut width like every other pass, never
    /// the full width of the bit. The last pass ends `over` past the far side, so a board a
    /// little bigger than its numbers is still covered. The passes are spread evenly.
    fn layout(&self) -> (usize, f64, Vec<f64>) {
        let across = if self.along_x { self.hi[1] - self.lo[1] } else { self.hi[0] - self.lo[0] };
        let span = across.max(0.0) + self.over;
        let step = self.stepover.max(0.05).min(self.radius * 2.0 * 0.9);
        let n = ((span / step) - 1e-9).ceil().max(1.0) as usize;
        let w = span / n as f64;
        (n, w, (0..n).map(|k| -self.radius + (k + 1) as f64 * w).collect())
    }

    pub fn plan(&self) -> SurfacePlan {
        let (n, w, _) = self.layout();
        SurfacePlan { passes: n, cut_width: w, end_run: self.end_run(), side_hang: (2.0 * self.radius - w).max(0.0) }
    }

    fn end_run(&self) -> f64 {
        if self.turn_off { self.radius + self.over } else { self.over }
    }
}

/// Flatten the top of a board: straight passes side by side across the whole board, every
/// level. Back and forth by default, joined by a half-circle so the machine never stops to turn
/// (a stopped spinning bit is what burns the wood); with `turn_off` those turns are made clear
/// of the board. Passes run so the first one of each level cuts conventional.
pub fn surface(w: &mut Writer, s: &Surface) -> SurfacePlan {
    let (n, cut, vs) = s.layout();
    let run = s.end_run();
    // (u, v): u along the passes, v across them, both growing as the passes go. Along X the
    // passes move toward +Y and the first runs toward +X; along Y they move toward +X and the
    // first runs toward -Y. Either way the uncut wood is on the left: conventional.
    let (u0, u1, v0) = if s.along_x { (s.lo[0], s.hi[0], s.lo[1]) } else { (-s.hi[1], -s.lo[1], s.lo[0]) };
    let xy = |u: f64, v: f64| -> P { if s.along_x { [u, v0 + v] } else { [v0 + v, -u] } };
    let (ua, ub) = (u0 - run, u1 + run);
    let r = cut / 2.0;
    // Half-circle steps small enough to go out as arcs.
    let da = (2.0 * (1.0 - 0.008 / r.max(0.01)).clamp(-1.0, 1.0).acos()).clamp(0.02, 0.15);
    let turn_pts = (std::f64::consts::PI / da).ceil() as usize;
    for &d in &s.levels {
        let z = -d;
        let p0 = xy(ua, vs[0]);
        // Down beside the board (or at its edge), then into the cut from the side.
        w.travel([p0[0], p0[1], z], 1.0, s.feeds.plunge);
        if s.zigzag {
            let mut pts: Vec<[f64; 3]> = vec![];
            for k in 0..n {
                let fwd = k % 2 == 0;
                let end = if fwd { ub } else { ua };
                let p = xy(end, vs[k]);
                pts.push([p[0], p[1], z]);
                if k + 1 < n {
                    // Half-circle out and back in to the next pass.
                    let out = if fwd { 1.0 } else { -1.0 };
                    for i in 1..=turn_pts {
                        let a = -std::f64::consts::FRAC_PI_2 + std::f64::consts::PI * i as f64 / turn_pts as f64;
                        let q = xy(end + out * r * a.cos(), vs[k] + r + r * a.sin());
                        pts.push([q[0], q[1], z]);
                    }
                }
            }
            w.cut_path(&pts, s.feeds.feed, s.feeds.plunge);
        } else {
            for k in 0..n {
                if k > 0 {
                    let p = xy(ua, vs[k]);
                    w.travel([p[0], p[1], z], 1.0, s.feeds.plunge);
                }
                let p = xy(ub, vs[k]);
                w.cut([p[0], p[1], z], s.feeds.feed, s.feeds.plunge);
            }
        }
        w.retract();
    }
    SurfacePlan { passes: n, cut_width: cut, end_run: run, side_hang: (2.0 * s.radius - cut).max(0.0) }
}

/// How far above the bottom of a part-drilled hole the bit stops its rapid on the way back in.
pub const PECK_CLEAR: f64 = 1.0;

/// Drill each point in pecks.
pub fn drill(w: &mut Writer, points: &[P], start: f64, levels: &[f64], feeds: Feeds) {
    for &p in points {
        w.travel([p[0], p[1], -start], 1.0, feeds.plunge);
        for &d in levels {
            w.cut([p[0], p[1], -d], feeds.feed, feeds.plunge);
            if d < *levels.last().unwrap() {
                // Peck: lift out to clear chips, then straight back down the hole just drilled
                // at rapid speed, stopping 1 mm above where it left off. (This used to creep all
                // the way back down at the plunge rate, which was most of a deep hole's time.)
                w.rapid_z(1.0);
                w.rapid_z(PECK_CLEAR - d);
            }
        }
        w.retract();
    }
}

pub fn tool_ok_for_vcarve(t: &Tool) -> bool {
    t.kind == 2 && t.angle > 1.0 && t.angle < 89.0
}

#[cfg(test)]
mod debug_tests {
    #[test]
    #[ignore]
    fn sign_islands() {
        let p = crate::c2d::Project::open(std::path::Path::new(&std::env::var("C2D").unwrap())).unwrap();
        let t = &p.toolpaths[0];
        let mut closed = vec![];
        for e in p.shapes_for(t) {
            closed.extend(e.polys.iter().filter(|q| q.closed).cloned());
        }
        let region = crate::geom::as_region(&closed);
        for (i, isl) in super::islands(&region).iter().enumerate() {
            if let Ok(f) = std::env::var("DUMP") {
                if let Ok(l) = super::centerlines_one(isl) {
                    let mut t = String::new();
                    for (k, q) in isl.iter().enumerate() { for p in q.as_path() { t += &format!("B {k} {} {}\n", p[0], p[1]); } }
                    for (k, line) in l.iter().enumerate() { for p in line { t += &format!("L {k} {} {} {}\n", p[0], p[1], p[2]); } }
                    std::fs::write(format!("{f}{i}.txt"), t).unwrap();
                }
            }
            let r = super::centerlines_one(isl);
            let (lo, _) = isl[0].bbox();
            match r {
                Ok(l) => eprintln!("island {i} at {:.0},{:.0}: {} loops {} pts -> {} lines, {} pts", lo[0], lo[1], isl.len(), isl.iter().map(|q| q.pts.len()).sum::<usize>(), l.len(), l.iter().map(|x| x.len()).sum::<usize>()),
                Err(e) => eprintln!("island {i}: ERR {e}"),
            }
        }
    }
}

#[cfg(test)]
mod vcarve_tests {
    use super::*;

    /// A "t" with a crossbar and a cupped top whose corners point up, like a serif font.
    fn t_shape() -> Vec<Poly> {
        let pts = vec![[40.0, 10.0], [48.0, 10.0], [48.0, 40.0], [54.0, 40.0], [54.0, 44.0], [48.0, 44.0], [48.0, 56.0], [46.0, 55.0], [44.0, 54.6], [42.0, 55.0], [40.0, 56.0], [40.0, 44.0], [34.0, 44.0], [34.0, 40.0], [40.0, 40.0]];
        geom::as_region(&[Poly { pts, closed: true }])
    }

    /// Straight moves between centre-line points never put the V-bit's sides past the outline
    /// (they used to, by 0.4 mm at the crossbar and at the cupped top's corners).
    #[test]
    fn centre_lines_never_overcut() {
        let region = t_shape();
        let lines = centerlines(&region).unwrap();
        for l in &lines {
            for w in l.windows(2) {
                for k in 0..=20 {
                    let t = k as f64 / 20.0;
                    let p = [w[0][0] + (w[1][0] - w[0][0]) * t, w[0][1] + (w[1][1] - w[0][1]) * t];
                    let r = w[0][2] + (w[1][2] - w[0][2]) * t;
                    let room = wall_distance(&region, p);
                    assert!(r <= room + 0.02, "at {p:?} the cut reaches {r:.3} mm but the wall is {room:.3} mm away");
                }
            }
        }
    }

    /// Every sharp outside corner is cut out to its tip.
    #[test]
    fn centre_lines_reach_the_corners() {
        let region = t_shape();
        let lines = centerlines(&region).unwrap();
        for v in [[40.0, 10.0], [48.0, 10.0], [54.0, 40.0], [54.0, 44.0], [48.0, 56.0], [40.0, 56.0], [34.0, 44.0], [34.0, 40.0]] {
            let gap = lines.iter().flatten().map(|p| dist([p[0], p[1]], v) - p[2]).fold(f64::MAX, f64::min);
            assert!(gap < 0.06, "corner {v:?}: the cut stops {gap:.2} mm short");
        }
    }
}
