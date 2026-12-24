//! Height map for warped stock: a grid of measured surface heights, and a transform that
//! bends a job's Z to follow it.
//!
//! The grid is measured with whatever touches the surface (see gantry-core `level.rs`).
//! [`apply`] rewrites the job: cutting moves are cut into short pieces and every Z gets the
//! surface height at its XY added. Arcs become short straight moves. A rapid that would pass
//! over a hump lower than it did over flat stock is cut up too, so it rides over it.

use crate::gcode::fmt_num;
use crate::util::{split_comment, words, Word};
use serde::{Deserialize, Serialize};

/// Surface heights on a regular grid, mm. Row-major: `z[iy * nx + ix]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeightMap {
    pub x0: f64,
    pub y0: f64,
    pub dx: f64,
    pub dy: f64,
    pub nx: usize,
    pub ny: usize,
    pub z: Vec<f64>,
}

impl HeightMap {
    /// A grid covering `min..max` with points about `spacing` apart (at least 2 x 2, at most
    /// `max_n` per side).
    pub fn layout(min: [f64; 2], max: [f64; 2], spacing: f64, max_n: usize) -> HeightMap {
        let n = |len: f64| ((len / spacing.max(1.0)).ceil() as usize + 1).clamp(2, max_n.max(2));
        let (w, h) = ((max[0] - min[0]).max(1.0), (max[1] - min[1]).max(1.0));
        let (nx, ny) = (n(w), n(h));
        HeightMap { x0: min[0], y0: min[1], dx: w / (nx - 1) as f64, dy: h / (ny - 1) as f64, nx, ny, z: vec![0.0; nx * ny] }
    }

    /// Grid points in probing order: a zig-zag, so the machine never crosses the stock twice.
    pub fn points(&self) -> Vec<(usize, [f64; 2])> {
        let mut out = Vec::with_capacity(self.nx * self.ny);
        for iy in 0..self.ny {
            for k in 0..self.nx {
                let ix = if iy % 2 == 0 { k } else { self.nx - 1 - k };
                out.push((iy * self.nx + ix, [self.x0 + ix as f64 * self.dx, self.y0 + iy as f64 * self.dy]));
            }
        }
        out
    }

    /// Surface height at a point (bilinear between grid points, held flat outside the grid).
    pub fn at(&self, x: f64, y: f64) -> f64 {
        let fx = ((x - self.x0) / self.dx).clamp(0.0, (self.nx - 1) as f64);
        let fy = ((y - self.y0) / self.dy).clamp(0.0, (self.ny - 1) as f64);
        let (ix, iy) = ((fx.floor() as usize).min(self.nx - 2), (fy.floor() as usize).min(self.ny - 2));
        let (tx, ty) = (fx - ix as f64, fy - iy as f64);
        let g = |i: usize, j: usize| self.z[j * self.nx + i];
        let a = g(ix, iy) * (1.0 - tx) + g(ix + 1, iy) * tx;
        let b = g(ix, iy + 1) * (1.0 - tx) + g(ix + 1, iy + 1) * tx;
        a * (1.0 - ty) + b * ty
    }

    /// Which grid points a job needs: the four corners of every grid cell that a cutting move
    /// (`[x0, y0, x1, y1]`, same coordinates as the grid) passes through. Those are exactly the
    /// points [`HeightMap::at`] reads along the cuts, so leaving the rest out loses nothing there.
    pub fn points_under(&self, cuts: impl Iterator<Item = [f64; 4]>) -> Vec<bool> {
        let mut keep = vec![false; self.nx * self.ny];
        let step = (self.dx.min(self.dy) / 4.0).max(0.05);
        for [ax, ay, bx, by] in cuts {
            let n = (((bx - ax).hypot(by - ay) / step).ceil() as usize).max(1);
            for k in 0..=n {
                let t = k as f64 / n as f64;
                let fx = ((ax + (bx - ax) * t - self.x0) / self.dx).clamp(0.0, (self.nx - 1) as f64);
                let fy = ((ay + (by - ay) * t - self.y0) / self.dy).clamp(0.0, (self.ny - 1) as f64);
                let (ix, iy) = ((fx.floor() as usize).min(self.nx - 2), (fy.floor() as usize).min(self.ny - 2));
                for (i, j) in [(ix, iy), (ix + 1, iy), (ix, iy + 1), (ix + 1, iy + 1)] {
                    keep[j * self.nx + i] = true;
                }
            }
        }
        keep
    }

    /// Give every point that wasn't measured the height of the nearest one that was.
    pub fn fill_missing(&mut self, have: &[bool]) {
        let pos = |i: usize| ((i % self.nx) as f64 * self.dx, (i / self.nx) as f64 * self.dy);
        let known: Vec<usize> = (0..self.z.len()).filter(|&i| have.get(i).copied().unwrap_or(true)).collect();
        for i in 0..self.z.len() {
            if have.get(i).copied().unwrap_or(true) {
                continue;
            }
            let (x, y) = pos(i);
            let d = |&j: &usize| { let (a, b) = pos(j); (a - x).hypot(b - y) };
            if let Some(&j) = known.iter().min_by(|a, b| d(a).total_cmp(&d(b))) {
                self.z[i] = self.z[j];
            }
        }
    }

    /// Lowest and highest measured height.
    pub fn range(&self) -> (f64, f64) {
        self.z.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| (lo.min(v), hi.max(v)))
    }
}

/// Comment lines that record a height map in a leveled job, so a later reader (the cut
/// preview) knows the real top the job was bent to. Work mm; the offset at a point is
/// `map.at(x, y) - reference`. One comment per row of the map.
pub fn map_comments(map: &HeightMap, reference: f64) -> String {
    let mut out = format!(
        "(Gantry level map: x0={} y0={} dx={} dy={} nx={} ny={} ref={})\n",
        fmt_num(map.x0, 4),
        fmt_num(map.y0, 4),
        fmt_num(map.dx, 4),
        fmt_num(map.dy, 4),
        map.nx,
        map.ny,
        fmt_num(reference, 4)
    );
    for j in 0..map.ny {
        let row: Vec<String> = map.z[j * map.nx..(j + 1) * map.nx].iter().map(|z| fmt_num(*z, 4)).collect();
        out.push_str(&format!("(Gantry level map row {j}: {})\n", row.join(" ")));
    }
    out
}

/// Has this job been bent to a height map already (see [`map_comments`])? Tools that move or
/// change a file refuse one that has: its heights belong to the exact spots they were made for.
pub fn is_leveled(text: &str) -> bool {
    text.lines().any(|l| l.trim_start().starts_with("(Gantry level map: "))
}

/// The height map a leveled job records with [`map_comments`], and its reference.
pub fn map_from_comments(text: &str) -> Option<(HeightMap, f64)> {
    let mut head: Option<(HeightMap, f64)> = None;
    let mut rows = 0usize;
    for raw in text.lines().take(5000) {
        let line = raw.trim();
        if let Some(body) = line.strip_prefix("(Gantry level map: ") {
            let body = body.trim_end_matches(')');
            let get = |k: &str| body.split_whitespace().find_map(|kv| kv.strip_prefix(k).and_then(|v| v.strip_prefix('='))).and_then(|v| v.parse::<f64>().ok());
            let (nx, ny) = (get("nx")? as usize, get("ny")? as usize);
            if !(2..=200).contains(&nx) || !(2..=200).contains(&ny) {
                return None;
            }
            let m = HeightMap { x0: get("x0")?, y0: get("y0")?, dx: get("dx")?, dy: get("dy")?, nx, ny, z: vec![0.0; nx * ny] };
            if !(m.dx > 0.0 && m.dy > 0.0) {
                return None;
            }
            head = Some((m, get("ref")?));
        } else if let (Some(body), Some((m, _))) = (line.strip_prefix("(Gantry level map row "), head.as_mut()) {
            let (j, vals) = body.trim_end_matches(')').split_once(':')?;
            let j: usize = j.trim().parse().ok()?;
            let v: Vec<f64> = vals.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            if j >= m.ny || v.len() != m.nx {
                return None;
            }
            m.z[j * m.nx..(j + 1) * m.nx].copy_from_slice(&v);
            rows += 1;
        }
    }
    head.filter(|(m, _)| rows == m.ny)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Applied {
    pub text: String,
    /// Moves that were rewritten.
    pub moves: usize,
}

fn has_g(ws: &[Word], g: f64) -> bool {
    ws.iter().any(|w| w.letter == 'G' && (w.value - g).abs() < 1e-6)
}

/// The work offsets (54 to 59) a job selects, in the order it first names them. A height map
/// belongs to the offset it was measured in, so the caller compares.
pub fn work_offsets(text: &str) -> Vec<u8> {
    let mut out = vec![];
    for raw in text.lines() {
        let (code, _) = split_comment(raw);
        for w in words(&code.to_ascii_uppercase()) {
            let n = (w.value * 10.0).round() as i64;
            if w.letter == 'G' && (540..=590).contains(&n) && n % 10 == 0 && !out.contains(&((n / 10) as u8)) {
                out.push((n / 10) as u8);
            }
        }
    }
    out
}

/// Words a bent job can't keep the meaning of, and why.
fn refuses(ws: &[Word]) -> Option<&'static str> {
    let code = |w: &Word| (w.value * 10.0).round() as i64;
    let sets_offset = ws.iter().any(|w| w.letter == 'G' && code(w) == 100) && ws.iter().any(|w| w.letter == 'L');
    if sets_offset {
        return Some("it changes its own work zero (G10)");
    }
    ws.iter().find_map(|w| match (w.letter, code(w)) {
        ('G', 920..=923) => Some("it changes its own work zero (G92)"),
        ('G', 930) => Some("its feeds are given as times (G93)"),
        ('G', 430..=432) => Some("it sets a tool length offset (G43)"),
        ('G', 50..=52 | 330 | 730 | 760 | 810..=890) => Some("it uses drilling cycles or curves that can't be followed"),
        ('G', 591..=593) => Some("it uses an extra work offset (G59.1 to G59.3)"),
        ('A' | 'B' | 'C' | 'U' | 'V' | 'W', _) => Some("it moves a fourth axis"),
        _ => None,
    })
}

/// Bend a job to the height map. `map` is in the job's work coordinates, mm; the Z added at
/// a point is `map.at(x, y) - reference`. `max_seg` is the longest piece of a cutting move.
///
/// A job that RouterCraft already bent (it carries its map in comments) is flattened with that
/// map first, so bending it again gives the same result as bending the original once. Without
/// that, a second press of the button added the warp a second time.
pub fn apply(text: &str, map: &HeightMap, reference: f64, max_seg: f64) -> Result<Applied, String> {
    let flat = flatten(text)?;
    let off = |x: f64, y: f64| map.at(x, y) - reference;
    rewrite(flat.as_deref().unwrap_or(text), &off, map.range().1 - reference, &map_comments(map, reference), max_seg.max(0.2))
}

/// The flat job a RouterCraft-leveled job was made from: every Z has the recorded map taken off
/// again (to the file's own 0.001 mm / 0.0001 in rounding). `None` when the text was never
/// leveled by RouterCraft.
pub fn flatten(text: &str) -> Result<Option<String>, String> {
    let Some((old, old_ref)) = map_from_comments(text) else { return Ok(None) };
    let off = |x: f64, y: f64| -(old.at(x, y) - old_ref);
    // The pieces are short already; nothing is cut up again.
    rewrite(text, &off, f64::NEG_INFINITY, "", f64::INFINITY).map(|a| Some(a.text))
}

/// A leveled file that does not say which map it was bent to: its name ends in "-leveled",
/// or its first comments say LEVELED (files leveled by a script or another program).
/// Bending one again would add a warp on top of the one already in it, and nothing can take
/// the first one off.
pub fn leveled_elsewhere(name: &str, text: &str) -> bool {
    if map_from_comments(text).is_some() {
        return false;
    }
    let stem = name.rsplit_once('.').map(|(a, _)| a).unwrap_or(name).to_ascii_lowercase();
    stem.ends_with("-leveled") || stem.ends_with("_leveled") || text.lines().take(40).any(|l| l.trim_start().to_ascii_uppercase().starts_with("(LEVELED"))
}

/// No machine reaches further than this (mm). A bigger number is a damaged file, and cutting
/// a move like that into pieces would never end.
const FAR: f64 = 100_000.0;

/// Rewrite every move's Z by `off(x, y)`, cutting feed moves into pieces of at most `max_seg`.
/// `top` is the highest the surface gets: a cut below it whose place in X and Y isn't known is
/// refused. `header` goes first; any map comments already in the text are dropped.
fn rewrite(text: &str, off: &dyn Fn(f64, f64) -> f64, top: f64, header: &str, max_seg: f64) -> Result<Applied, String> {
    let mut out = String::with_capacity(text.len() * 2);
    let text = text.lines().filter(|l| !l.trim_start().starts_with("(Gantry level map")).collect::<Vec<_>>().join("\n");
    let text = text.as_str();
    out.push_str(header);
    let mut inches = false;
    let mut relative = false;
    let mut centres_absolute = false;
    let mut plane = 17u8;
    let mut motion: Option<u8> = Some(0); // 0,1,2,3 or None (probe / G80)
    let mut pos: [Option<f64>; 3] = [None; 3];
    let mut moves = 0usize;
    let mut program_ended = false;

    for (n, raw) in text.lines().enumerate() {
        let line_no = n + 1;
        let (code, _) = split_comment(raw);
        if code.is_empty() || code.starts_with('%') || code.starts_with('$') {
            out.push_str(raw);
            out.push('\n');
            continue;
        }
        let ws = words(&code.to_ascii_uppercase());
        let fail = |what: &str| Err(format!("Line {line_no}: {what}, so this file can't be bent to a height map."));
        if let Some(why) = refuses(&ws) {
            return fail(why);
        }
        if std::mem::replace(&mut program_ended, ws.iter().any(|w| w.letter == 'M' && [2.0, 30.0].contains(&w.value))) {
            // The controller goes back to these by itself at M2 and M30.
            (relative, plane, motion) = (false, 17, Some(1));
        }
        for w in ws.iter().filter(|w| w.letter == 'G') {
            match (w.value * 10.0).round() as i64 {
                170 => plane = 17,
                180 => plane = 18,
                190 => plane = 19,
                200 => inches = true,
                210 => inches = false,
                900 => relative = false,
                910 => relative = true,
                901 => centres_absolute = true,
                911 => centres_absolute = false,
                _ => {}
            }
        }
        let sc = if inches { 25.4 } else { 1.0 };
        let axis = |l: char| ws.iter().find(|w| w.letter == l).map(|w| w.value * sc);
        let (wx, wy, wz) = (axis('X'), axis('Y'), axis('Z'));
        let has_axis = wx.is_some() || wy.is_some() || wz.is_some();
        if [wx, wy, wz].into_iter().flatten().any(|v| !(v.abs() <= FAR)) {
            return fail("a position is further away than any machine reaches");
        }

        // Machine-coordinate and home moves pass through; where they end is unknown to us.
        let home = ws.iter().any(|w| w.letter == 'G' && matches!((w.value * 10.0).round() as i64, 280 | 300));
        let passthrough = home || ws.iter().any(|w| w.letter == 'G' && [53.0, 28.1, 30.1, 4.0, 10.0].iter().any(|g| (w.value - g).abs() < 1e-6));
        let probe = ws.iter().any(|w| w.letter == 'G' && (38.0..39.0).contains(&w.value));
        for w in ws.iter().filter(|w| w.letter == 'G') {
            match (w.value * 10.0).round() as i64 {
                0 => motion = Some(0),
                10 => motion = Some(1),
                20 => motion = Some(2),
                30 => motion = Some(3),
                800 | 382..=385 => motion = None,
                _ => {}
            }
        }
        if passthrough || probe {
            if home && !has_axis {
                pos = [None; 3]; // a bare G28 or G30 sends every axis there
            } else if has_axis && !has_g(&ws, 4.0) && !has_g(&ws, 10.0) {
                for (k, w) in [wx, wy, wz].into_iter().enumerate() {
                    if w.is_some() {
                        pos[k] = None;
                    }
                }
            }
            out.push_str(raw);
            out.push('\n');
            continue;
        }
        let arc_words = ws.iter().any(|w| matches!(w.letter, 'I' | 'J' | 'R'));
        let is_arc = matches!(motion, Some(2) | Some(3));
        if !(has_axis || (is_arc && arc_words)) || motion.is_none() {
            out.push_str(raw);
            out.push('\n');
            continue;
        }

        if relative {
            return fail("it uses relative moves (G91)");
        }
        let start = pos;
        let target = [wx.or(pos[0]), wy.or(pos[1]), wz.or(pos[2])];
        pos = target;
        // Until X, Y and Z are all known (e.g. first rapid after a G53 lift) leave the move as it is.
        let (Some(tx), Some(ty), Some(tz)) = (target[0], target[1], target[2]) else {
            if motion != Some(0) && target[2].is_some_and(|z| z < top) {
                return fail("it cuts before it says where it is in X and Y");
            }
            out.push_str(raw);
            out.push('\n');
            continue;
        };
        let s = [start[0].unwrap_or(tx), start[1].unwrap_or(ty), start[2].unwrap_or(tz)];
        if is_arc && (start[0].is_none() || start[1].is_none()) {
            return fail("an arc starts from an unknown position");
        }

        // Words that are not part of the move. Stop-type M codes run after the move in GRBL.
        let is_motion_word = |w: &Word| {
            matches!(w.letter, 'X' | 'Y' | 'Z' | 'I' | 'J' | 'K' | 'R' | 'F' | 'N') || (w.letter == 'G' && [0.0, 1.0, 2.0, 3.0].contains(&w.value))
        };
        let after = |w: &Word| w.letter == 'M' && [0.0, 1.0, 2.0, 5.0, 9.0, 30.0].contains(&w.value);
        let before: Vec<String> = ws.iter().filter(|w| !is_motion_word(w) && !after(w)).map(|w| w.joined()).collect();
        if !before.is_empty() {
            out.push_str(&before.join(" "));
            out.push('\n');
        }
        let dp = if inches { 4 } else { 3 };
        let num = |v: f64| fmt_num(v / sc, dp);
        let mut f_word = ws.iter().find(|w| w.letter == 'F').map(|w| format!(" F{}", w.text));
        let mut emit = |g: &str, p: [f64; 3], out: &mut String| {
            out.push_str(&format!("{g} X{} Y{} Z{}{}\n", num(p[0]), num(p[1]), num(p[2] + off(p[0], p[1])), f_word.take().unwrap_or_default()));
        };

        // The path of this move as points (arcs flattened), then cut into short pieces.
        let mut path: Vec<[f64; 3]> = vec![];
        match motion {
            Some(0) => {
                // A rapid travels above the stock, so it normally stays one move. It is only cut
                // up where a hump between its ends would come closer than the flat stock did.
                let at = |f: f64| [s[0] + (tx - s[0]) * f, s[1] + (ty - s[1]) * f, s[2] + (tz - s[2]) * f];
                let n = ((tx - s[0]).hypot(ty - s[1]) / max_seg).ceil().max(1.0) as usize;
                let (o0, o1) = (off(s[0], s[1]), off(tx, ty));
                let hump = (1..n).any(|k| {
                    let f = k as f64 / n as f64;
                    let p = at(f);
                    off(p[0], p[1]) - (o0 + (o1 - o0) * f) > 0.02
                });
                if hump {
                    for k in 1..n {
                        emit("G0", at(k as f64 / n as f64), &mut out);
                    }
                }
                emit("G0", [tx, ty, tz], &mut out);
                moves += 1;
            }
            Some(1) => path.push([tx, ty, tz]),
            _ => {
                let cw = motion == Some(2);
                let t = [tx, ty, tz];
                // The two axes the arc turns in, the one it rises along, and its centre words,
                // in GRBL's order (G18 is Z then X).
                let (ax, words2): ([usize; 3], [char; 2]) = match plane {
                    18 => ([2, 0, 1], ['K', 'I']),
                    19 => ([1, 2, 0], ['J', 'K']),
                    _ => ([0, 1, 2], ['I', 'J']),
                };
                let (su, sv, sw) = (s[ax[0]], s[ax[1]], s[ax[2]]);
                let (eu, ev, ew) = (t[ax[0]], t[ax[1]], t[ax[2]]);
                let word = |l: char| ws.iter().find(|w| w.letter == l).map(|w| w.value * sc);
                let (cu, cv);
                if let Some(r) = word('R') {
                    let (du, dv) = (eu - su, ev - sv);
                    let d = du.hypot(dv);
                    if d == 0.0 {
                        return fail("an R arc ends where it starts");
                    }
                    let mut h = -(4.0 * r * r - d * d).max(0.0).sqrt() / d;
                    if !cw {
                        h = -h;
                    }
                    if r < 0.0 {
                        h = -h;
                    }
                    cu = su + 0.5 * (du - dv * h);
                    cv = sv + 0.5 * (dv + du * h);
                } else {
                    let (i, j) = (word(words2[0]).unwrap_or(0.0), word(words2[1]).unwrap_or(0.0));
                    (cu, cv) = if centres_absolute { (i, j) } else { (su + i, sv + j) };
                }
                let r = (su - cu).hypot(sv - cv);
                let a0 = (sv - cv).atan2(su - cu);
                let a1 = (ev - cv).atan2(eu - cu);
                let tau = std::f64::consts::TAU;
                let mut sweep = a1 - a0;
                if cw && sweep >= -1e-9 {
                    sweep -= tau;
                }
                if !cw && sweep <= 1e-9 {
                    sweep += tau;
                }
                if (su - eu).abs() < 1e-6 && (sv - ev).abs() < 1e-6 {
                    sweep = if cw { -tau } else { tau };
                }
                // Chords short enough to stay within 0.01 mm of the true arc.
                let chord = (2.0 * (2.0 * r * 0.01 - 0.0001f64).max(0.0).sqrt()).clamp(0.1, max_seg);
                let steps = ((sweep.abs() * r) / chord).ceil().max(2.0);
                if !(steps <= 1e6) {
                    return fail("an arc is bigger than any machine");
                }
                let steps = steps as usize;
                for k in 1..=steps {
                    let f = k as f64 / steps as f64;
                    let a = a0 + sweep * f;
                    let mut p = t;
                    if k < steps {
                        p[ax[0]] = cu + r * a.cos();
                        p[ax[1]] = cv + r * a.sin();
                        p[ax[2]] = sw + (ew - sw) * f;
                    }
                    path.push(p);
                }
            }
        }
        let mut from = s;
        for p in path {
            let len = (p[0] - from[0]).hypot(p[1] - from[1]);
            let pieces = (len / max_seg).ceil().max(1.0) as usize;
            for k in 1..=pieces {
                let f = k as f64 / pieces as f64;
                emit("G1", [from[0] + (p[0] - from[0]) * f, from[1] + (p[1] - from[1]) * f, from[2] + (p[2] - from[2]) * f], &mut out);
            }
            from = p;
            moves += 1;
        }
        let tail: Vec<String> = ws.iter().filter(|w| after(w)).map(|w| w.joined()).collect();
        if !tail.is_empty() {
            out.push_str(&tail.join(" "));
            out.push('\n');
        }
    }
    Ok(Applied { text: out, moves })
}

/// What [`check`] found when it compared a leveled job with the flat job it came from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Check {
    /// Every cut of the flat job is in the leveled one, at its own depth below the measured surface.
    pub ok: bool,
    /// Ends of cutting moves in the leveled job that were compared.
    pub points: usize,
    /// Largest distance (mm) between a leveled cutting point, with the map taken off again,
    /// and the flat job's path.
    pub worst: f64,
    /// Where that was: X, Y, Z as written in the leveled job (mm), and its line there.
    pub worst_at: [f64; 3],
    pub worst_line: u32,
    /// Smallest and largest Z change along the cuts, mm (negative = lowered).
    pub shift: [f64; 2],
    /// Compared points that lie outside the measured grid (the nearest edge height was used).
    pub outside: usize,
    /// Length of the cuts seen from above, mm: flat job, leveled job.
    pub length: [f64; 2],
    /// Cutting moves of the flat job that are not in the leveled job from start to end
    /// (counting stops at 500).
    pub missing: usize,
    /// What is wrong, in words. Empty when `ok`.
    pub problems: Vec<String>,
}

/// How close (mm) a leveled point, flattened again, must be to the flat path. Rounding in the
/// files is 0.001 mm; arcs are redrawn as chords within 0.01 mm.
pub const CHECK_TOLERANCE: f64 = 0.03;

fn dist_to_seg(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ap = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
    let len2 = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
    let t = if len2 > 0.0 { ((ap[0] * ab[0] + ap[1] * ab[1] + ap[2] * ab[2]) / len2).clamp(0.0, 1.0) } else { 0.0 };
    let d = [ap[0] - ab[0] * t, ap[1] - ab[1] * t, ap[2] - ab[2] * t];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Compare a leveled job with the flat job it was made from, without trusting the code that
/// bent it: both files are read by the ordinary G-code reader (the one the viewer and the
/// time estimate use), the map recorded in the leveled file is taken off every cutting point
/// again, and each point must then lie on the flat job's path, in the same order, with no
/// cut left out.
pub fn check(flat: &str, leveled: &str) -> Result<Check, String> {
    let (map, reference) = map_from_comments(leveled).ok_or("This file doesn't carry a RouterCraft height map, so there is nothing to check it against.")?;
    let a = crate::gcode::analyze("flat", flat, 5000.0);
    let b = crate::gcode::analyze("leveled", leveled, 5000.0);
    let cuts = |an: &crate::gcode::Analysis| (0..an.seg_count()).filter(|&i| an.kinds[i] != 0).collect::<Vec<_>>();
    let (ca, cb) = (cuts(&a), cuts(&b));
    let top_len = |an: &crate::gcode::Analysis, idx: &[usize]| idx.iter().map(|&i| { let (s, e) = an.seg(i); (e[0] - s[0]).hypot(e[1] - s[1]) }).sum::<f64>();
    let length = [top_len(&a, &ca), top_len(&b, &cb)];
    let (x1, y1) = (map.x0 + map.dx * (map.nx - 1) as f64, map.y0 + map.dy * (map.ny - 1) as f64);

    let mut c = Check { ok: false, points: 0, worst: 0.0, worst_at: [0.0; 3], worst_line: 0, shift: [0.0, 0.0], outside: 0, length, missing: 0, problems: vec![] };
    let mut shift = (f64::INFINITY, f64::NEG_INFINITY);
    let mut i = 0usize; // the flat cutting move the leveled job is on
    const AHEAD: usize = 2000;
    for &j in &cb {
        let (s, e) = b.seg(j);
        // The start of a cut counts too when it isn't the end of the cut before it.
        let fresh = j == 0 || b.kinds[j - 1] == 0;
        for p in if fresh { vec![s, e] } else { vec![e] } {
            let o = map.at(p[0], p[1]) - reference;
            shift = (shift.0.min(o), shift.1.max(o));
            if p[0] < map.x0 - 1e-6 || p[1] < map.y0 - 1e-6 || p[0] > x1 + 1e-6 || p[1] > y1 + 1e-6 {
                c.outside += 1;
            }
            c.points += 1;
            let q = [p[0], p[1], p[2] - o];
            let d_of = |k: usize| { let (fs, fe) = a.seg(ca[k]); dist_to_seg(q, fs, fe) };
            // Stay on the current flat move, or go on to the first later one this point is on.
            let hit = (i..ca.len().min(i + AHEAD)).find(|&k| d_of(k) <= CHECK_TOLERANCE);
            let d = match hit {
                Some(mut k) => {
                    // Just past a corner the move before is still within tolerance: go on while
                    // the next move is closer, so the distance reported is to the right one.
                    while k + 1 < ca.len() && d_of(k + 1) < d_of(k) - 1e-9 {
                        k += 1;
                    }
                    i = k;
                    d_of(k)
                }
                None => (i.saturating_sub(AHEAD)..ca.len().min(i + AHEAD)).map(d_of).fold(f64::INFINITY, f64::min),
            };
            if d > c.worst || c.points == 1 {
                c.worst = if d.is_finite() { d } else { f64::MAX };
                c.worst_at = p;
                c.worst_line = b.line_of_seg[j];
            }
        }
    }
    c.shift = if c.points > 0 { [shift.0, shift.1] } else { [0.0, 0.0] };
    // The other way round: every flat cut must be in the leveled job, start to end and in the
    // same order. Points along each flat cut (every 5 mm, and always its end) must lie on the
    // leveled cuts with the map taken off again. Without this a leveled file that stops partway
    // down a plunge or along a cut would pass, because all the points it does have are right.
    let lifted = |p: [f64; 3]| [p[0], p[1], p[2] - (map.at(p[0], p[1]) - reference)];
    let fb: Vec<([f64; 3], [f64; 3])> = cb.iter().map(|&j| { let (s, e) = b.seg(j); (lifted(s), lifted(e)) }).collect();
    const AHEAD_BACK: usize = 20_000; // one long flat move is many short leveled ones
    const MISSING_CAP: usize = 500; // enough to say it failed; keeps a wrong file from taking minutes
    let mut j = 0usize; // the leveled cutting move the flat job is on
    let mut capped = false;
    for (n, &k) in ca.iter().enumerate() {
        let (s, e) = a.seg(k);
        let len = ((e[0] - s[0]).powi(2) + (e[1] - s[1]).powi(2) + (e[2] - s[2]).powi(2)).sqrt();
        let steps = ((len / 5.0).ceil() as usize).clamp(1, 50);
        let fresh = n == 0 || k == 0 || a.kinds[k - 1] == 0;
        let mut found = true;
        for t in (if fresh { 0 } else { 1 })..=steps {
            let f = t as f64 / steps as f64;
            let p = [s[0] + (e[0] - s[0]) * f, s[1] + (e[1] - s[1]) * f, s[2] + (e[2] - s[2]) * f];
            let d_of = |m: usize| dist_to_seg(p, fb[m].0, fb[m].1);
            match (j..fb.len().min(j + AHEAD_BACK)).find(|&m| d_of(m) <= CHECK_TOLERANCE) {
                Some(mut m) => {
                    while m + 1 < fb.len() && d_of(m + 1) < d_of(m) - 1e-9 {
                        m += 1;
                    }
                    j = m;
                }
                None => found = false,
            }
        }
        if !found {
            c.missing += 1;
            if c.missing >= MISSING_CAP {
                capped = true;
                break;
            }
        }
    }
    if cb.is_empty() && !ca.is_empty() {
        c.problems.push("The leveled file has no cutting moves.".into());
        c.missing = ca.len();
    }
    if c.worst > CHECK_TOLERANCE {
        c.problems.push(format!(
            "Line {} of the leveled file (X{:.3} Y{:.3} Z{:.3} mm) is {:.3} mm away from where the original job cuts.",
            c.worst_line, c.worst_at[0], c.worst_at[1], c.worst_at[2], c.worst
        ));
    }
    if c.missing > 0 {
        c.problems.push(format!(
            "{}{} cutting moves of the original job are not in the leveled file, or not all of them is.",
            if capped { "At least " } else { "" },
            c.missing
        ));
    }
    if (length[0] - length[1]).abs() > 0.5 + length[0] * 0.002 {
        c.problems.push(format!("The cuts are {:.1} mm long in the original and {:.1} mm in the leveled file.", length[0], length[1]));
    }
    c.ok = c.problems.is_empty();
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gcode::analyze;

    #[test]
    fn leveled_job_records_its_map() {
        let mut m = HeightMap::layout([0.0, 0.0], [100.0, 50.0], 25.0, 15);
        for (k, z) in m.z.iter_mut().enumerate() {
            *z = k as f64 * 0.0137 - 0.2;
        }
        let out = apply("G21 G90\nG0 X0 Y0 Z1\nG1 Z-1 F100\nG1 X100\n", &m, -0.05, 5.0).unwrap();
        let (back, r) = map_from_comments(&out.text).unwrap();
        assert_eq!(r, -0.05);
        assert_eq!((back.nx, back.ny, back.x0, back.dx), (m.nx, m.ny, m.x0, m.dx));
        for (a, b) in back.z.iter().zip(&m.z) {
            assert!((a - b).abs() < 1e-4);
        }
        // Leveling the leveled copy keeps one map, the new one.
        let again = apply(&out.text, &m, 0.0, 5.0).unwrap();
        assert_eq!(again.text.matches("(Gantry level map:").count(), 1);
        assert_eq!(map_from_comments(&again.text).unwrap().1, 0.0);
        assert!(map_from_comments("G21\nG1 X1\n").is_none());
    }

    /// Pressing "Bend" again on the leveled copy must not add the warp a second time.
    #[test]
    fn bending_twice_is_the_same_as_bending_once() {
        let g = "G21 G90\nG0 Z5\nG0 X0 Y0\nG1 Z-1 F300\nG1 X100 F1200\nG0 Z5\n";
        let once = apply(g, &ramp(), 0.0, 2.0).unwrap();
        let twice = apply(&once.text, &ramp(), 0.0, 2.0).unwrap();
        let depth_at_right = |t: &str| {
            let a = analyze("t", t, 5000.0);
            (0..a.seg_count()).filter(|&i| a.kinds[i] != 0).map(|i| a.seg(i).1).find(|e| (e[0] - 100.0).abs() < 1e-6).unwrap()[2]
        };
        // The board is 1 mm high at x=100, so a 1 mm deep cut ends at Z 0 there.
        assert!((depth_at_right(&once.text) - 0.0).abs() < 0.002);
        assert!((depth_at_right(&twice.text) - 0.0).abs() < 0.002, "bent twice: {}", depth_at_right(&twice.text));
    }

    #[test]
    fn check_passes_a_good_bend_and_catches_bad_ones() {
        let g = "G21 G90\nG0 Z5\nG0 X0 Y0\nM3 S18000\nG1 Z-1 F300\nG1 X100 F1200\nG3 X100 Y20 I0 J10\nG1 X0\nG0 Z5\nM5\n";
        let good = apply(g, &ramp(), 0.0, 2.0).unwrap().text;
        let c = check(g, &good).unwrap();
        assert!(c.ok && c.worst < 0.01 && c.missing == 0 && c.outside > 0, "{c:?}");
        assert!((c.shift[0] - 0.0).abs() < 1e-9 && (c.shift[1] - 1.0).abs() < 1e-9, "{c:?}");
        // The warp added twice (what a second press used to do): caught, and it says where.
        let stripped: String = good.lines().filter(|l| !l.starts_with("(Gantry level map")).collect::<Vec<_>>().join("\n");
        let twice = apply(&stripped, &ramp(), 0.0, 2.0).unwrap().text;
        let c = check(g, &twice).unwrap();
        assert!(!c.ok && c.worst > 0.9 && c.problems[0].contains("away from where the original job cuts"), "{c:?}");
        // A leveled file that stops half way: the cuts left out are counted.
        let half: String = good.lines().take(good.lines().count() / 2).collect::<Vec<_>>().join("\n");
        let c = check(g, &half).unwrap();
        assert!(!c.ok && c.missing > 0, "{c:?}");
        // One line edited by hand, 0.2 mm deeper.
        let edited = good.replacen("G1 X50 Y0 Z-0.5", "G1 X50 Y0 Z-0.7", 1);
        assert_ne!(edited, good);
        assert!(!check(g, &edited).unwrap().ok);
        // A file with no map inside can't be checked.
        assert!(check(g, g).is_err());
    }

    #[test]
    fn check_catches_a_cut_that_stops_short() {
        // A plunge cut off half way down: every point the leveled file has is right, the
        // rest of the plunge is simply not there.
        let g = "G21 G90\nG0 X0 Y0 Z5\nG1 Z-5 F300\n";
        let good = apply(g, &ramp(), 0.0, 2.0).unwrap().text;
        assert!(check(g, &good).unwrap().ok);
        let short = good.replacen("Z-5", "Z0", 1);
        assert_ne!(short, good);
        let c = check(g, &short).unwrap();
        assert!(!c.ok && c.missing == 1 && c.worst < 0.01, "{c:?}");
        // A long cut that stops 30 mm early, and one with its last move gone.
        let g = "G21 G90\nG0 X0 Y0 Z5\nG1 Z-1 F300\nG1 X100 F1200\nG1 Y40\nG0 Z5\n";
        let good = apply(g, &ramp(), 0.0, 200.0).unwrap().text;
        assert!(check(g, &good).unwrap().ok, "{:?}", check(g, &good));
        let lines: Vec<&str> = good.lines().collect();
        let at = lines.iter().position(|l| l.contains("Y40")).unwrap();
        let cut: String = lines.iter().enumerate().filter(|(i, _)| *i != at).map(|(_, l)| *l).collect::<Vec<_>>().join("\n");
        let c = check(g, &cut).unwrap();
        assert!(!c.ok && c.missing == 1, "{c:?}");
        let early = good.replacen("Y40", "Y10", 1);
        let c = check(g, &early).unwrap();
        assert!(!c.ok && c.missing == 1, "{c:?}");
    }

    #[test]
    fn tells_files_leveled_elsewhere_and_flattens_its_own() {
        let g = "G21 G90\nG0 X0 Y0 Z5\nG1 Z-1 F300\nG1 X100\n";
        assert!(leveled_elsewhere("3-numbers-leveled.nc", g));
        assert!(leveled_elsewhere("job.nc", "(LEVELED from the 6x7 height map)\nG21\n"));
        assert!(!leveled_elsewhere("3-numbers.nc", g));
        let bent = apply(g, &ramp(), 0.0, 5.0).unwrap().text;
        // RouterCraft's own leveled copy carries its map: not "elsewhere", and it flattens back.
        assert!(!leveled_elsewhere("3-numbers-leveled.nc", &bent));
        let flat = flatten(&bent).unwrap().unwrap();
        assert!(map_from_comments(&flat).is_none());
        let a = analyze("t", &flat, 5000.0);
        assert!((0..a.seg_count()).filter(|&i| a.kinds[i] != 0).all(|i| (a.seg(i).1[2] + 1.0).abs() < 0.002));
        assert!(flatten(g).unwrap().is_none());
    }

    /// A board that rises 1 mm from left (x=0) to right (x=100).
    fn ramp() -> HeightMap {
        let mut m = HeightMap::layout([0.0, 0.0], [100.0, 50.0], 25.0, 15);
        assert_eq!((m.nx, m.ny), (5, 3));
        for (i, p) in m.points() {
            m.z[i] = p[0] / 100.0;
        }
        m
    }

    #[test]
    fn interpolates_and_clamps() {
        let m = ramp();
        assert!((m.at(50.0, 10.0) - 0.5).abs() < 1e-9);
        assert!((m.at(62.5, 49.0) - 0.625).abs() < 1e-9);
        assert_eq!(m.at(-20.0, 0.0), 0.0);
        assert_eq!(m.at(500.0, 500.0), 1.0);
        assert_eq!(m.range(), (0.0, 1.0));
        // Zig-zag order: second row runs right to left.
        let pts = m.points();
        assert_eq!(pts[4].1[0], 100.0);
        assert_eq!(pts[5].1, [100.0, 25.0]);
    }

    #[test]
    fn cut_follows_the_surface() {
        let g = "G21 G90\nG0 Z5\nG0 X0 Y0\nM3 S18000\nG1 Z-1 F300\nG1 X100 F1200\nG3 X100 Y20 I0 J10\nG0 Z5\nM5\n";
        let r = apply(g, &ramp(), 0.0, 2.0).unwrap();
        let a = analyze("t", &r.text, 5000.0);
        assert!(a.warnings.is_empty(), "{:?}", a.warnings);
        // Every cutting point sits 1 mm below the ramp.
        let mut cut = 0;
        for i in 0..a.seg_count() {
            let (_, b) = a.seg(i);
            if a.kinds[i] != 0 && i > 3 {
                assert!((b[2] - (b[0].clamp(0.0, 100.0) / 100.0 - 1.0)).abs() < 0.002, "seg {i}: {b:?}");
                cut += 1;
            }
        }
        assert!(cut > 60, "{cut}");
        // The arc (radius 10, bulging to x=110) keeps its shape.
        let far = (0..a.seg_count()).map(|i| a.seg(i).1[0]).fold(0.0, f64::max);
        assert!((far - 110.0).abs() < 0.02, "{far}");
        // Feed kept, spindle words kept in order, lines short enough for GRBL.
        assert!(r.text.contains("F1200") && r.text.contains("M3 S18000") && r.text.trim_end().ends_with("M5"));
        assert!(r.text.lines().all(|l| l.len() < 70));
        // Rapids at clearance carry the offset of where they end.
        assert!(r.text.contains("G0 X100 Y20 Z6"), "{}", r.text);
    }

    #[test]
    fn inch_files_and_reference() {
        let g = "G20 G90\nG0 X0 Y0 Z0.2\nG1 Z-0.05 F20\nG1 X2\n";
        // Reference 0.5: the map is used relative to its height at mid-board.
        let r = apply(g, &ramp(), 0.5, 5.0).unwrap();
        let a = analyze("t", &r.text, 5000.0);
        let (_, end) = a.seg(a.seg_count() - 1);
        assert!((end[0] - 50.8).abs() < 0.01);
        assert!((end[2] - (-1.27 + 0.508 - 0.5)).abs() < 0.01, "{end:?}");
        assert!(r.text.contains("G1 X2 Y0 Z"));
    }

    /// What Fusion 360's GRBL post writes: a relative lift home first, and cuts that lead in
    /// on an arc standing up in the XZ or YZ plane.
    #[test]
    fn bends_a_fusion_job() {
        let g = "%\n(1001)\nG90 G94\nG17\nG21\nG28 G91 Z0\nG90\nT1 M6\nS18000 M3\nG54\nG0 X40 Y20\nZ15\nZ5\nG1 Z1 F500\nG18 G2 X42 Z-1 I2 K0\nG1 X80 F1500\nG19 G3 Y22 Z1 J0 K2\nG0 Z15\nG17\nM5\nG28 G91 Z0\nG90\nG28 G91 X0 Y0\nG90\nM30\n%\n";
        let r = apply(g, &ramp(), 0.0, 2.0).unwrap();
        let c = check(g, &r.text).unwrap();
        assert!(c.ok && c.worst < 0.012, "{c:?}");
        // The lead-in is really bent: half way round it is 1.414 below its centre, plus the ramp.
        let a = analyze("t", &r.text, 5000.0);
        let near = (0..a.seg_count()).map(|i| a.seg(i).1).filter(|p| (p[0] - (42.0 - 2f64.sqrt())).abs() < 0.06 && p[1] == 20.0).min_by(|p, q| p[2].total_cmp(&q[2])).unwrap();
        assert!((near[2] - (1.0 - 2f64.sqrt() + near[0] / 100.0)).abs() < 0.07, "{near:?}");
        assert!(r.text.contains("G28 G91 Z0\nG90\nT1 M6"), "{}", r.text);
        // After "G28 G91 Z0" the height is unknown, so the next trip across is left alone.
        assert!(r.text.contains("G54\nG0 X40 Y20\nG0 X40 Y20 Z15.4"), "{}", r.text);
    }

    /// After a bare G28 nobody knows where the bit is. The old code kept the spot before it,
    /// so a lone "G0 X5" afterwards came out with the old, low Z added.
    #[test]
    fn a_trip_home_forgets_the_position() {
        for home in ["G28", "G30"] {
            let g = format!("G21 G90\nG0 X10 Y10 Z5\nG1 Z-1 F100\n{home}\nG0 X50\nG0 Y20\nG0 Z5\nG1 Z-1\n");
            let t = apply(&g, &ramp(), 0.0, 2.0).unwrap().text;
            assert!(t.contains(&format!("{home}\nG0 X50\nG0 Y20\nG0 X50 Y20 Z5.5\nG1 X50 Y20 Z-0.5")), "{t}");
        }
        // Only the axes named go home.
        let t = apply("G21 G90\nG0 X10 Y10 Z5\nG28 Z0\nG0 X50\nG0 Z5\nG1 Z-1 F100\n", &ramp(), 0.0, 2.0).unwrap().text;
        assert!(t.contains("G28 Z0\nG0 X50\nG0 X50 Y10 Z5.5"), "{t}");
    }

    /// A low rapid between two holes with a hump in between: both ends are at the same height,
    /// so one straight move went 0.4 mm under the top of the hump.
    #[test]
    fn a_rapid_rides_over_a_hump() {
        let mut m = HeightMap::layout([0.0, 0.0], [100.0, 50.0], 25.0, 15);
        for (i, p) in m.points() {
            m.z[i] = if p[0] == 50.0 { 1.4 } else { 0.0 };
        }
        let g = "G21 G90\nG0 Z1\nG0 X0 Y25\nG1 Z-1 F300\nG0 Z1\nG0 X100\nG1 Z-1\nG0 Z1\n";
        let t = apply(g, &m, 0.0, 2.0).unwrap().text;
        let a = analyze("t", &t, 5000.0);
        let low = |a: &crate::gcode::Analysis, m: &HeightMap| {
            let mut worst = f64::INFINITY;
            for i in (0..a.seg_count()).filter(|&i| a.kinds[i] == 0 && a.seg(i).0[0] != a.seg(i).1[0]) {
                let (s, e) = a.seg(i);
                for k in 0..=100 {
                    let f = k as f64 / 100.0;
                    let p = [s[0] + (e[0] - s[0]) * f, s[1] + (e[1] - s[1]) * f, s[2] + (e[2] - s[2]) * f];
                    worst = worst.min(p[2] - m.at(p[0], p[1]));
                }
            }
            worst
        };
        assert!(low(&a, &m) > 0.95, "closest to the wood: {}", low(&a, &m));
        assert!(check(g, &t).unwrap().ok);
        // Over a plain ramp, or a hollow, a rapid stays one move.
        let t = apply(g, &ramp(), 0.0, 2.0).unwrap().text;
        assert_eq!(t.matches("G0 ").count(), 5, "{t}");
        for z in m.z.iter_mut() {
            *z = -*z;
        }
        assert_eq!(apply(g, &m, 0.0, 2.0).unwrap().text.matches("G0 ").count(), 5);
    }

    #[test]
    fn refuses_what_it_cannot_do() {
        assert!(apply("G91\nG1 X5 F100", &ramp(), 0.0, 2.0).unwrap_err().contains("G91"));
        assert!(apply("G92 X0", &ramp(), 0.0, 2.0).is_err());
        let start = "G21 G90\nG0 X10 Y10 Z5\n";
        for (bad, why) in [
            ("G10 L20 P1 Z0", "G10"),
            ("G93 G1 X5 F2", "G93"),
            ("G43.1 Z2", "G43"),
            ("G43 H1 Z15", "G43"),
            ("G81 X5 Y5 Z-1 R1", "drilling cycles"),
            ("G59.1", "G59.1"),
            ("G1 X5 A90 F100", "fourth axis"),
            ("G1 X99999999 F100", "further away"),
            ("G2 X10 Y10 I900000 J900000 F100", "bigger than any machine"),
        ] {
            let e = apply(&format!("{start}{bad}\n"), &ramp(), 0.0, 0.5).unwrap_err();
            assert!(e.starts_with("Line 3: ") && e.contains(why), "{bad}: {e}");
        }
        // A cut in a place the file never names. High above the board it can't hurt.
        for g in ["G21 G90\nG0 Z5\nG1 Z-1 F100\n", "G21 G90\nG0 Z5 X10\nG1 Z0.9 F100\n", "G21 G90\nG0 X1 Y1 Z5\nG28\nG1 Z-1 F100\n"] {
            assert!(apply(g, &ramp(), 0.0, 2.0).unwrap_err().contains("before it says where it is"), "{g}");
        }
        assert!(apply("G21 G90\nG1 Z5 F500\nG0 X10 Y10\nG1 Z-1\n", &ramp(), 0.0, 2.0).unwrap().text.contains("G1 Z5 F500\nG0 X10 Y10 Z5.1\n"));
        assert_eq!(work_offsets("G21 G54\nG0 X1\n(G56 in words)\ng55 G0 X1\nG54\nG59\n"), [54, 55, 59]);
        // Machine-coordinate lifts pass through untouched, and the move after them too.
        let r = apply("G21 G90\nG53 G0 Z-5\nG0 X10 Y10\nG0 Z2\nG1 Z-1 F100\n", &ramp(), 0.0, 2.0).unwrap();
        assert!(r.text.contains("G53 G0 Z-5\nG0 X10 Y10\nG0 X10 Y10 Z2.1\nG1 X10 Y10 Z-0.9 F100"), "{}", r.text);
    }
}
