//! Photo or sketch to outlines: the dark parts of a grey picture become closed shapes.
//!
//! The panel turns an attached picture into grey pixels (the browser decodes any format) and
//! saves them as `agent/images/<id>.gray`: a text line "W H" and then W*H bytes, row 0 at the
//! top. Tracing follows the edges between dark and light pixels, straightens the pixel steps
//! (Douglas-Peucker), and can round them off (Chaikin), then scales to the size asked for.

use std::collections::HashMap;

pub struct Gray {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

pub fn read_gray(bytes: &[u8]) -> Result<Gray, String> {
    let nl = bytes.iter().position(|b| *b == b'\n').ok_or("bad picture file")?;
    let head = std::str::from_utf8(&bytes[..nl]).map_err(|_| "bad picture file")?;
    let mut it = head.split_whitespace().map(|s| s.parse::<usize>());
    let (w, h) = match (it.next(), it.next()) {
        (Some(Ok(w)), Some(Ok(h))) if w > 0 && h > 0 => (w, h),
        _ => return Err("bad picture size".into()),
    };
    let px = bytes[nl + 1..].to_vec();
    if px.len() < w * h {
        return Err("picture file is cut short".into());
    }
    Ok(Gray { w, h, px })
}

/// Otsu's threshold: the grey level that best splits the picture into dark and light.
pub fn otsu(px: &[u8]) -> u8 {
    let mut hist = [0u64; 256];
    for p in px {
        hist[*p as usize] += 1;
    }
    let total = px.len() as f64;
    let sum: f64 = hist.iter().enumerate().map(|(i, c)| i as f64 * *c as f64).sum();
    let (mut wb, mut sb, mut best, mut t) = (0.0, 0.0, -1.0, 128u8);
    for (i, c) in hist.iter().enumerate() {
        wb += *c as f64;
        if wb == 0.0 {
            continue;
        }
        let wf = total - wb;
        if wf == 0.0 {
            break;
        }
        sb += i as f64 * *c as f64;
        let (mb, mf) = (sb / wb, (sum - sb) / wf);
        let between = wb * wf * (mb - mf) * (mb - mf);
        if between > best {
            best = between;
            t = i as u8;
        }
    }
    t
}

type V = (i32, i32);

/// Closed loops around the "on" cells, in cell units with Y up (row 0 of the picture is the
/// top). Outer loops run counter-clockwise, holes clockwise.
pub fn loops(on: &[bool], w: usize, h: usize) -> Vec<Vec<[f64; 2]>> {
    let at = |x: i32, y: i32| -> bool {
        // y up: cell row y is picture row h-1-y.
        x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && on[(h - 1 - y as usize) * w + x as usize]
    };
    let mut out_edges: HashMap<V, Vec<V>> = HashMap::new();
    let mut n_edges = 0usize;
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if !at(x, y) {
                continue;
            }
            let mut add = |a: V, b: V| {
                out_edges.entry(a).or_default().push(b);
                n_edges += 1;
            };
            if !at(x, y - 1) {
                add((x, y), (x + 1, y));
            }
            if !at(x + 1, y) {
                add((x + 1, y), (x + 1, y + 1));
            }
            if !at(x, y + 1) {
                add((x + 1, y + 1), (x, y + 1));
            }
            if !at(x - 1, y) {
                add((x, y + 1), (x, y));
            }
        }
    }
    let mut loops = vec![];
    let mut used = 0usize;
    let mut starts: Vec<V> = out_edges.keys().copied().collect();
    starts.sort();
    for s in starts {
        while let Some(first) = out_edges.get_mut(&s).and_then(|v| v.pop()) {
            used += 1;
            let mut pts = vec![s];
            let (mut prev, mut cur) = (s, first);
            while cur != s {
                pts.push(cur);
                let dir = (cur.0 - prev.0, cur.1 - prev.1);
                let Some(nexts) = out_edges.get_mut(&cur) else { break };
                if nexts.is_empty() {
                    break;
                }
                // Where two loops touch at a corner, turn left: diagonal neighbours stay
                // separate shapes.
                let left = (-dir.1, dir.0);
                let k = nexts.iter().position(|n| (n.0 - cur.0, n.1 - cur.1) == left).unwrap_or(0);
                let nx = nexts.swap_remove(k);
                used += 1;
                prev = cur;
                cur = nx;
            }
            loops.push(pts.into_iter().map(|(x, y)| [x as f64, y as f64]).collect::<Vec<_>>());
        }
    }
    debug_assert!(used <= n_edges);
    loops
}

pub fn area(p: &[[f64; 2]]) -> f64 {
    let mut a = 0.0;
    for i in 0..p.len() {
        let (q, r) = (p[i], p[(i + 1) % p.len()]);
        a += q[0] * r[1] - r[0] * q[1];
    }
    a / 2.0
}

fn seg_dist(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    ((p[0] - a[0] - t * dx).powi(2) + (p[1] - a[1] - t * dy).powi(2)).sqrt()
}

fn dp(pts: &[[f64; 2]], tol: f64, out: &mut Vec<[f64; 2]>) {
    if pts.len() < 3 {
        out.push(pts[0]);
        return;
    }
    let (a, b) = (pts[0], pts[pts.len() - 1]);
    let (mut k, mut far) = (0, -1.0);
    for (i, p) in pts.iter().enumerate().take(pts.len() - 1).skip(1) {
        let d = seg_dist(*p, a, b);
        if d > far {
            far = d;
            k = i;
        }
    }
    if far > tol {
        dp(&pts[..=k], tol, out);
        dp(&pts[k..], tol, out);
    } else {
        out.push(a);
    }
}

/// Straighten a closed loop's pixel steps.
pub fn simplify(p: &[[f64; 2]], tol: f64) -> Vec<[f64; 2]> {
    if p.len() < 4 {
        return p.to_vec();
    }
    // Split at the point farthest from the first so both halves are proper polylines.
    let far = (0..p.len()).max_by(|&i, &j| {
        let d = |k: usize| (p[k][0] - p[0][0]).powi(2) + (p[k][1] - p[0][1]).powi(2);
        d(i).partial_cmp(&d(j)).unwrap()
    }).unwrap_or(0);
    let mut a: Vec<[f64; 2]> = p[..=far].to_vec();
    let mut b: Vec<[f64; 2]> = p[far..].to_vec();
    b.push(p[0]);
    let mut out = vec![];
    dp(&a, tol, &mut out);
    let mut out2 = vec![];
    dp(&b, tol, &mut out2);
    out.extend(out2);
    a.clear();
    out
}

/// Round the corners off (two passes of Chaikin), for hand sketches.
pub fn smooth(p: &[[f64; 2]], passes: usize) -> Vec<[f64; 2]> {
    let mut cur = p.to_vec();
    for _ in 0..passes {
        if cur.len() < 3 {
            break;
        }
        let mut nx = Vec::with_capacity(cur.len() * 2);
        for i in 0..cur.len() {
            let (a, b) = (cur[i], cur[(i + 1) % cur.len()]);
            nx.push([0.75 * a[0] + 0.25 * b[0], 0.75 * a[1] + 0.25 * b[1]]);
            nx.push([0.25 * a[0] + 0.75 * b[0], 0.25 * a[1] + 0.75 * b[1]]);
        }
        cur = nx;
    }
    cur
}

pub fn point_in(p: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[j]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

pub struct TraceOpts {
    pub threshold: Option<u8>,
    /// Trace the light parts instead (white lines on a dark board).
    pub invert: bool,
    /// Loops smaller than this many pixels are dropped as specks.
    pub min_px: f64,
    pub smooth: bool,
}

/// Groups of loops: each outer outline with the holes inside it, in pixel units, Y up.
pub fn trace(g: &Gray, o: &TraceOpts) -> (u8, Vec<Vec<Vec<[f64; 2]>>>) {
    let t = o.threshold.unwrap_or_else(|| otsu(&g.px[..g.w * g.h]));
    let on: Vec<bool> = g.px[..g.w * g.h].iter().map(|p| if o.invert { *p > t } else { *p <= t }).collect();
    let mut outers: Vec<Vec<[f64; 2]>> = vec![];
    let mut holes: Vec<Vec<[f64; 2]>> = vec![];
    for l in loops(&on, g.w, g.h) {
        let a = area(&l);
        if a.abs() < o.min_px {
            continue;
        }
        let mut s = simplify(&l, 0.9);
        if o.smooth {
            s = smooth(&s, 2);
        }
        if s.len() < 3 {
            continue;
        }
        if a > 0.0 {
            outers.push(s);
        } else {
            holes.push(s);
        }
    }
    let mut groups: Vec<Vec<Vec<[f64; 2]>>> = outers.into_iter().map(|o| vec![o]).collect();
    for hl in holes {
        // The smallest outline around the hole owns it.
        let p = hl[0];
        let owner = groups.iter().enumerate().filter(|(_, g)| point_in(p, &g[0])).min_by(|a, b| area(&a.1[0]).partial_cmp(&area(&b.1[0])).unwrap()).map(|(i, _)| i);
        if let Some(i) = owner {
            groups[i].push(hl);
        }
    }
    (t, groups)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_traces_to_an_outline_with_one_hole() {
        // 12x12 picture: dark square ring 2 px wide, light inside.
        let (w, h) = (12, 12);
        let mut px = vec![255u8; w * h];
        for y in 2..10 {
            for x in 2..10 {
                if !(4..8).contains(&x) || !(4..8).contains(&y) {
                    px[y * w + x] = 0;
                }
            }
        }
        let g = Gray { w, h, px };
        let (_, groups) = trace(&g, &TraceOpts { threshold: None, invert: false, min_px: 1.0, smooth: false });
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 2);
        assert!((area(&groups[0][0]) - 64.0).abs() < 1e-9);
        assert!((area(&groups[0][1]) + 16.0).abs() < 1e-9);
    }

    #[test]
    fn diagonal_pixels_stay_separate() {
        // Two 3x3 dark blocks touching only at one corner.
        let (w, h) = (8, 8);
        let mut px = vec![255u8; w * h];
        for y in 1..4 {
            for x in 1..4 {
                px[y * w + x] = 0;
                px[(y + 3) * w + x + 3] = 0;
            }
        }
        let g = Gray { w, h, px };
        let (_, groups) = trace(&g, &TraceOpts { threshold: Some(128), invert: false, min_px: 0.5, smooth: false });
        assert_eq!(groups.len(), 2);
    }
}
