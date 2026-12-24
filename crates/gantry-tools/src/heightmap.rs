//! Material removal simulation on a height grid ("heightmap").
//!
//! The stock is a grid of heights (work Z, mm) starting at the stock top. Cutting a move
//! lowers every grid node the bit passes over to the lowest point of the bit's swept shape
//! above that node, so after a job each node holds exactly what the bit left there.
//!
//! The bit is a turned shape ([`Profile`]): its height above the tip at distance `d` from the
//! axis. One profile covers every bit RouterCraft knows: flat and downcut end mills, ball nose,
//! bull nose (rounded corners), V-bits with or without a flat tip, and tapered ball nose
//! engraving bits. Past the cutting diameter the bit is a straight cylinder (a deep cut leaves
//! a vertical wall there).
//!
//! The cut is exact per grid node (no sampling along the move): for a node at horizontal
//! distance `d(t)` from the bit axis at move parameter `t`, the bit surface height is
//! `z(t) + profile(d(t))`. `d(t)` is the distance to a line so it is convex in `t`, and every
//! profile above is convex and rising in `d`, so `z(t) + profile(d(t))` is convex in `t`: its
//! minimum is found in closed form (flat bit, level moves, plunges) or by a golden section
//! search (shaped bits on ramps).
//!
//! The grid can start from a measured surface instead of a flat top ([`Stock::with_surface`]):
//! a job bent to a height map (`*-leveled.nc`) then cuts its real depth into the real top.
//!
//! The API is incremental so the UI can show removal live as a job runs:
//! [`Stock::cut_job_range`] takes a segment range and returns the grid rectangle it changed,
//! and [`Stock::depth_tiles`] exports just the tiles in that rectangle. Big jobs are cut on
//! all cores (bands of rows); the result is the same as cutting one move after another
//! because every node simply keeps its lowest value.

use crate::autolevel::HeightMap;
use crate::gcode::Analysis;
use serde::{Deserialize, Serialize};
use std::ops::Range;

/// Bit shape. Sizes in mm. `angle` is an included angle in degrees (90 for a 90-degree V-bit).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Cutter {
    /// Flat (square) end mill, up- or downcut alike.
    Flat { diameter: f64 },
    /// Ball nose.
    Ball { diameter: f64 },
    /// V-bit. `diameter` is the widest it cuts; `tip` the width of a flat tip (0 = sharp).
    V {
        diameter: f64,
        angle: f64,
        #[serde(default)]
        tip: f64,
    },
    /// Bull nose: flat end with corners rounded to radius `corner`.
    Bull { diameter: f64, corner: f64 },
    /// Tapered ball nose: a ball of diameter `tip` on the end, sides opening at `angle`
    /// (included) until `diameter`.
    TaperBall { diameter: f64, angle: f64, tip: f64 },
}

impl Cutter {
    pub fn radius(&self) -> f64 {
        match *self {
            Cutter::Flat { diameter }
            | Cutter::Ball { diameter }
            | Cutter::V { diameter, .. }
            | Cutter::Bull { diameter, .. }
            | Cutter::TaperBall { diameter, .. } => diameter / 2.0,
        }
    }

    /// The turned shape of the cutting end, or `None` for an impossible bit.
    pub fn profile(&self) -> Option<Profile> {
        let r = self.radius();
        if !(r.is_finite() && r > 0.0) {
            return None;
        }
        let straight = |a: f64, rc: f64| Profile { r, a, rc, cot: 0.0, d1: r, h1: rc };
        let tapered = |a: f64, rc: f64, angle: f64| -> Option<Profile> {
            let half = (angle / 2.0).to_radians();
            if !(half > 1e-6 && half < std::f64::consts::FRAC_PI_2 - 1e-6) {
                return None;
            }
            let d1 = (a + rc * half.cos()).min(r);
            let h1 = rc * (1.0 - half.sin());
            Some(Profile { r, a, rc, cot: 1.0 / half.tan(), d1, h1 })
        };
        match *self {
            Cutter::Flat { .. } => Some(straight(r, 0.0)),
            Cutter::Ball { .. } => Some(straight(0.0, r)),
            Cutter::Bull { corner, .. } => {
                let rc = corner.clamp(0.0, r);
                Some(straight(r - rc, rc))
            }
            Cutter::V { angle, tip, .. } => tapered((tip / 2.0).clamp(0.0, r), 0.0, angle),
            Cutter::TaperBall { angle, tip, .. } => {
                let rc = (tip / 2.0).clamp(0.0, r);
                if angle <= 0.0 {
                    // No taper: just a ball of the tip's size.
                    return Some(Profile { r: rc, a: 0.0, rc, cot: 0.0, d1: rc, h1: rc }).filter(|_| rc > 0.0);
                }
                tapered(0.0, rc, angle)
            }
        }
    }

    /// Short human description ("3.175 mm ball", "12.7 mm 90° V, 0.25 tip").
    pub fn describe(&self) -> String {
        match *self {
            Cutter::Flat { diameter } => format!("{diameter:.3} mm flat"),
            Cutter::Ball { diameter } => format!("{diameter:.3} mm ball"),
            Cutter::Bull { diameter, corner } => format!("{diameter:.3} mm bull nose, {corner:.3} mm corners"),
            Cutter::V { diameter, angle, tip } if tip > 0.0 => format!("{diameter:.3} mm {angle:.0}° V, {tip:.3} mm tip"),
            Cutter::V { diameter, angle, .. } => format!("{diameter:.3} mm {angle:.0}° V"),
            Cutter::TaperBall { diameter, angle, tip } => format!("{tip:.3} mm tapered ball, {angle:.1}° taper, {diameter:.3} mm wide"),
        }
    }
}

/// A bit's cutting end as a turned shape (all mm):
/// flat out to `a`, then an arc of radius `rc` (centre `rc` above the tip, `a` from the axis),
/// then (when `cot > 0`) a straight taper from (`d1`, `h1`) that rises `cot` per mm, up to the
/// cutting radius `r`. Every piece joins the next without a kink, so the shape is convex.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Profile {
    pub r: f64,
    pub a: f64,
    pub rc: f64,
    /// Rise per mm of the taper (cot of the half angle); 0 for a straight-sided bit.
    pub cot: f64,
    pub d1: f64,
    pub h1: f64,
}

impl Profile {
    /// Height of the bit surface above its tip at distance `d` from the axis (`d <= r`).
    #[inline]
    pub fn height(&self, d: f64) -> f64 {
        if d <= self.a {
            0.0
        } else if self.cot > 0.0 && d > self.d1 {
            self.h1 + (d - self.d1) * self.cot
        } else {
            let u = d - self.a;
            self.rc - (self.rc * self.rc - u * u).max(0.0).sqrt()
        }
    }

    /// How far from the axis the bit cuts when its tip is `depth` below a surface.
    pub fn reach(&self, depth: f64) -> f64 {
        if depth <= 0.0 {
            return 0.0;
        }
        let d = if self.cot > 0.0 && depth > self.h1 {
            self.d1 + (depth - self.h1) / self.cot
        } else if depth < self.rc {
            let v = self.rc - depth;
            self.a + (self.rc * self.rc - v * v).max(0.0).sqrt()
        } else {
            self.a + self.rc
        };
        d.min(self.r)
    }

    /// True when the end is flat all the way out (a square end mill).
    pub fn is_flat(&self) -> bool {
        self.a >= self.r - 1e-12
    }

    /// Points of the side, tip to `r` (for drawing the bit): `(d, height)` pairs.
    pub fn outline(&self, steps: usize) -> Vec<[f64; 2]> {
        let mut out = vec![[0.0, 0.0]];
        if self.a > 0.0 {
            out.push([self.a, 0.0]);
        }
        let end_arc = if self.cot > 0.0 { self.d1 } else { self.r };
        if end_arc > self.a + 1e-9 {
            let n = steps.max(2);
            for k in 1..=n {
                let d = self.a + (end_arc - self.a) * k as f64 / n as f64;
                out.push([d, self.height(d)]);
            }
        }
        if self.cot > 0.0 && self.r > self.d1 {
            out.push([self.r, self.height(self.r)]);
        }
        out
    }
}

/// Size and position of the stock grid (work coordinates, mm).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StockSpec {
    /// Front-left corner.
    pub x0: f64,
    pub y0: f64,
    /// Size in X and Y.
    pub width: f64,
    pub depth: f64,
    /// Stock top (normally 0) and bottom (work Z).
    pub top: f64,
    pub bottom: f64,
    /// Grid spacing.
    pub resolution: f64,
}

/// Grids larger than this many nodes get a coarser resolution automatically.
pub const MAX_NODES: usize = 40_000_000;

impl StockSpec {
    /// Stock that covers the job's cutting bounds plus `margin` on every side, top at Z0,
    /// bottom at the deepest cut (at least 1 mm below the top).
    pub fn from_analysis(a: &Analysis, resolution: f64, margin: f64) -> Option<StockSpec> {
        let b = a.bounds?;
        Some(StockSpec {
            x0: b.min[0] - margin,
            y0: b.min[1] - margin,
            width: b.max[0] - b.min[0] + 2.0 * margin,
            depth: b.max[1] - b.min[1] + 2.0 * margin,
            top: 0.0,
            bottom: b.min[2].min(-1.0),
            resolution,
        })
    }

    /// The part of this stock a job can reach: its cutting bounds grown by `margin`, clipped
    /// to the stock, on a grid of `resolution`. Simulating only this part lets the grid be
    /// much finer than one that covers a whole board. `None` when the job never comes over
    /// the stock.
    pub fn cut_region(&self, a: &Analysis, margin: f64, resolution: f64) -> Option<StockSpec> {
        let b = a.bounds?;
        let x0 = (b.min[0] - margin).max(self.x0);
        let y0 = (b.min[1] - margin).max(self.y0);
        let x1 = (b.max[0] + margin).min(self.x0 + self.width);
        let y1 = (b.max[1] + margin).min(self.y0 + self.depth);
        (x1 > x0 && y1 > y0).then_some(StockSpec { x0, y0, width: x1 - x0, depth: y1 - y0, resolution, ..*self })
    }

    /// Stock box from Carbide Create's `(stockMin:...)` / `(stockMax:...)` comments.
    pub fn from_carbide_comments(text: &str, resolution: f64) -> Option<StockSpec> {
        let find = |key: &str| -> Option<[f64; 3]> {
            let line = text.lines().take(200).find(|l| l.to_ascii_lowercase().contains(&format!("({key}:")))?;
            let body = line.split_once(':')?.1.split(')').next()?;
            let mut v = [0.0; 3];
            let mut parts = body.split(',');
            for slot in v.iter_mut() {
                let p = parts.next()?.trim().to_ascii_lowercase();
                let (num, scale) = if let Some(n) = p.strip_suffix("in") {
                    (n, 25.4)
                } else {
                    (p.strip_suffix("mm").unwrap_or(&p), 1.0)
                };
                *slot = num.trim().parse::<f64>().ok()? * scale;
            }
            Some(v)
        };
        let lo = find("stockmin")?;
        let hi = find("stockmax")?;
        // Numbers no board has (a damaged or made-up file) would ask for an endless grid.
        if !(0..3).all(|i| lo[i].abs() < 20_000.0 && hi[i].abs() < 20_000.0 && hi[i] > lo[i]) {
            return None;
        }
        Some(StockSpec {
            x0: lo[0],
            y0: lo[1],
            width: hi[0] - lo[0],
            depth: hi[1] - lo[1],
            top: hi[2],
            bottom: lo[2],
            resolution,
        })
    }

    /// Grid spacing that puts about `max_nodes` nodes on this area, no finer than `finest`,
    /// rounded up to a thousandth of a mm so the same job always lands on the same grid.
    pub fn spacing_for(&self, max_nodes: f64, finest: f64) -> f64 {
        let r = (self.width.max(0.0) * self.depth.max(0.0) / max_nodes.max(1.0)).sqrt();
        ((r * 1000.0).ceil() / 1000.0).max(finest)
    }
}

/// Grid rectangle of nodes, `i` along X, `j` along Y, half-open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub i0: usize,
    pub j0: usize,
    pub i1: usize,
    pub j1: usize,
}

impl Rect {
    fn union(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
        match (a, b) {
            (Some(a), Some(b)) => Some(Rect { i0: a.i0.min(b.i0), j0: a.j0.min(b.j0), i1: a.i1.max(b.i1), j1: a.j1.max(b.j1) }),
            (x, None) | (None, x) => x,
        }
    }
}

/// The whole grid. Node `(i, j)` is at `x = x0 + i * resolution`, `y = y0 + j * resolution`,
/// height `heights[j * nx + i]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeightmapData {
    pub nx: usize,
    pub ny: usize,
    pub x0: f64,
    pub y0: f64,
    pub resolution: f64,
    pub top: f64,
    pub bottom: f64,
    pub heights: Vec<f32>,
}

/// Part of the grid that changed: `heights` is `w * h` values, row-major, starting at node
/// `(i, j)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeightmapPatch {
    pub i: usize,
    pub j: usize,
    pub w: usize,
    pub h: usize,
    pub heights: Vec<f32>,
}

/// Grid tiles of depth below the stock's own top, for sending to the UI. Tile `(ti, tj)`
/// covers nodes `ti*tile .. ti*tile+w`, `tj*tile .. tj*tile+h` (`w`, `h` = `tile` except on
/// the last row/column). `depth` holds each listed tile's `w*h` values, row-major, one tile
/// after another, as 0..65535 of `span` mm.
#[derive(Debug, Clone, PartialEq)]
pub struct DepthTiles {
    pub tile: usize,
    pub tiles: Vec<[u32; 2]>,
    pub depth: Vec<u16>,
    /// mm per step of `depth`.
    pub scale: f64,
}

/// Tile edge for [`Stock::depth_tiles`].
pub const TILE: usize = 64;

/// The simulated stock.
#[derive(Debug, Clone)]
pub struct Stock {
    spec: StockSpec,
    nx: usize,
    ny: usize,
    heights: Vec<f32>,
    /// Measured top (job bent to a height map): the surface's offset map and its reference.
    surface: Option<(HeightMap, f64)>,
    /// Highest point of the top.
    top_max: f64,
    soft_edge: bool,
}

impl Stock {
    /// New uncut stock. The resolution is raised if the grid would exceed [`MAX_NODES`].
    pub fn new(spec: StockSpec) -> Stock {
        Stock::new_limited(spec, MAX_NODES, usize::MAX)
    }

    /// New uncut stock with at most `max_nodes` nodes and at most `max_side` along either
    /// side (a GPU texture limit); the resolution is raised until it fits.
    pub fn new_limited(mut spec: StockSpec, max_nodes: usize, max_side: usize) -> Stock {
        if !(spec.resolution.is_finite() && spec.resolution > 0.0) {
            spec.resolution = 0.5;
        }
        // Also true for sizes that are not numbers; nothing RouterCraft cuts is over 100 m.
        spec.width = spec.width.max(0.0).min(100_000.0);
        spec.depth = spec.depth.max(0.0).min(100_000.0);
        let max_nodes = max_nodes.clamp(4, MAX_NODES);
        let max_side = max_side.max(2);
        loop {
            let nx = (spec.width / spec.resolution).ceil() as usize + 1;
            let ny = (spec.depth / spec.resolution).ceil() as usize + 1;
            if nx * ny <= max_nodes && nx <= max_side && ny <= max_side {
                return Stock { spec, nx, ny, heights: vec![spec.top as f32; nx * ny], surface: None, top_max: spec.top, soft_edge: false };
            }
            spec.resolution *= 1.02;
        }
    }

    /// Start from a measured top: `map.at(x, y) - reference` is added to the stock top at
    /// each point (the same offset a leveled job was bent by).
    pub fn with_surface(mut self, map: HeightMap, reference: f64) -> Stock {
        let hi = map.z.iter().fold(f64::MIN, |m, z| m.max(*z));
        self.top_max = self.spec.top + (hi - reference).max(0.0);
        self.surface = Some((map, reference));
        self.reset();
        self
    }

    /// Draw walls as a one-cell ramp centred on the bit's true edge (coarse grids only).
    pub fn with_soft_edge(mut self) -> Stock {
        self.soft_edge = true;
        self
    }

    pub fn spec(&self) -> &StockSpec {
        &self.spec
    }

    pub fn dims(&self) -> (usize, usize) {
        (self.nx, self.ny)
    }

    /// Highest point of the uncut top.
    pub fn top_max(&self) -> f64 {
        self.top_max
    }

    /// The measured surface this stock started from, if any.
    pub fn surface(&self) -> Option<&(HeightMap, f64)> {
        self.surface.as_ref()
    }

    /// Uncut top at grid node `(i, j)`.
    #[inline]
    pub fn top_at_node(&self, i: usize, j: usize) -> f64 {
        match &self.surface {
            None => self.spec.top,
            Some((m, r)) => self.spec.top + m.at(self.spec.x0 + i as f64 * self.spec.resolution, self.spec.y0 + j as f64 * self.spec.resolution) - r,
        }
    }

    /// Back to uncut.
    pub fn reset(&mut self) {
        if self.surface.is_none() {
            self.heights.fill(self.spec.top as f32);
            return;
        }
        for j in 0..self.ny {
            for i in 0..self.nx {
                self.heights[j * self.nx + i] = self.top_at_node(i, j) as f32;
            }
        }
    }

    /// Height at the grid node nearest to (x, y), or `None` outside the stock.
    pub fn height_at(&self, x: f64, y: f64) -> Option<f64> {
        let i = ((x - self.spec.x0) / self.spec.resolution).round();
        let j = ((y - self.spec.y0) / self.spec.resolution).round();
        if i < 0.0 || j < 0.0 || i as usize >= self.nx || j as usize >= self.ny {
            return None;
        }
        Some(self.heights[j as usize * self.nx + i as usize] as f64)
    }

    /// Height at grid node `(i, j)`.
    pub fn node(&self, i: usize, j: usize) -> f32 {
        self.heights[j * self.nx + i]
    }

    /// All heights, row-major.
    pub fn heights(&self) -> &[f32] {
        &self.heights
    }

    /// Material removed so far, mm^3 (each node stands for one resolution^2 cell).
    pub fn removed_volume(&self) -> f64 {
        let cell = self.spec.resolution * self.spec.resolution;
        let mut v = 0.0;
        for j in 0..self.ny {
            for i in 0..self.nx {
                v += (self.top_at_node(i, j) - self.heights[j * self.nx + i] as f64).max(0.0);
            }
        }
        v * cell
    }

    /// Cut segments `range` of an analysis with one bit. Returns the changed rectangle.
    pub fn cut_segments(&mut self, a: &Analysis, range: Range<usize>, cutter: &Cutter) -> Option<Rect> {
        let end = range.end.min(a.seg_count());
        self.cut_runs(a, &[(range.start.min(end)..end, *cutter)])
    }

    /// Cut the whole job, switching bits at tool changes when `cutters` has an entry for the
    /// tool number (falls back to `default`).
    pub fn cut_job(&mut self, a: &Analysis, default: &Cutter, cutters: &[(u32, Cutter)]) -> Option<Rect> {
        self.cut_job_range(a, 0..a.seg_count(), default, cutters)
    }

    /// Cut segments `range` of a job, each with the bit in the spindle at that point (see
    /// `cut_job`).
    pub fn cut_job_range(&mut self, a: &Analysis, range: Range<usize>, default: &Cutter, cutters: &[(u32, Cutter)]) -> Option<Rect> {
        let runs = bit_runs(a, range, default, cutters);
        self.cut_runs(a, &runs)
    }

    /// Cut runs of segments, each run with its own bit. Big batches use every core: the rows
    /// are split into bands and each band takes every move, so no two threads touch a node.
    fn cut_runs(&mut self, a: &Analysis, runs: &[(Range<usize>, Cutter)]) -> Option<Rect> {
        let mut moves: Vec<Move> = Vec::new();
        for (range, cutter) in runs {
            let Some(prof) = cutter.profile() else { continue };
            for i in range.clone() {
                let (p, q) = a.seg(i);
                if let Some(m) = self.plan(p, q, prof) {
                    moves.push(m);
                }
            }
        }
        self.cut_moves(&moves)
    }

    /// Cut one straight move of the bit tip from `p` to `q`.
    pub fn cut_segment(&mut self, p: [f64; 3], q: [f64; 3], cutter: &Cutter) -> Option<Rect> {
        let prof = cutter.profile()?;
        let m = self.plan(p, q, prof)?;
        self.cut_moves(&[m])
    }

    /// The nodes a move can touch, or `None` when it stays above the stock.
    fn plan(&self, p: [f64; 3], q: [f64; 3], prof: Profile) -> Option<Move> {
        let zmin = p[2].min(q[2]);
        let reach0 = prof.reach(self.top_max - zmin);
        if reach0 <= 0.0 {
            return None;
        }
        let res = self.spec.resolution;
        // Soft edge (coarse grids): the wall a rim below the top leaves is spread over one cell.
        let wall = if self.soft_edge && reach0 >= prof.r - 1e-9 { self.top_max - zmin - prof.height(prof.r) } else { 0.0 };
        let half = if wall > 1e-6 { (res / 2.0).min(prof.r) } else { 0.0 };
        let reach = reach0 + half;
        let (x0, y0) = (self.spec.x0, self.spec.y0);
        let i0 = ((p[0].min(q[0]) - reach - x0) / res).ceil().max(0.0);
        let j0 = ((p[1].min(q[1]) - reach - y0) / res).ceil().max(0.0);
        let i1 = ((p[0].max(q[0]) + reach - x0) / res).floor();
        let j1 = ((p[1].max(q[1]) + reach - y0) / res).floor();
        if i1 < 0.0 || j1 < 0.0 {
            return None;
        }
        let (i0, j0) = (i0 as usize, j0 as usize);
        let i1 = (i1 as usize + 1).min(self.nx);
        let j1 = (j1 as usize + 1).min(self.ny);
        if i0 >= i1 || j0 >= j1 {
            return None;
        }
        Some(Move { p, q, prof, reach, half, slope: if half > 0.0 { wall / (2.0 * half) } else { 0.0 }, i0, j0, i1, j1 })
    }

    fn cut_moves(&mut self, moves: &[Move]) -> Option<Rect> {
        if moves.is_empty() {
            return None;
        }
        let work: usize = moves.iter().map(|m| (m.i1 - m.i0) * (m.j1 - m.j0)).sum();
        let threads = if work < 400_000 { 1 } else { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(16) };
        let (nx, ny) = (self.nx, self.ny);
        let g = Grid { x0: self.spec.x0, y0: self.spec.y0, res: self.spec.resolution, nx, bottom: self.spec.bottom as f32 };
        if threads <= 1 {
            return cut_band(&g, &mut self.heights, 0, ny, moves);
        }
        let rows = ny.div_ceil(threads);
        let mut dirty = None;
        std::thread::scope(|s| {
            let handles: Vec<_> = self
                .heights
                .chunks_mut(rows * nx)
                .enumerate()
                .map(|(k, band)| {
                    let (lo, hi) = (k * rows, ((k + 1) * rows).min(ny));
                    let g = &g;
                    s.spawn(move || cut_band(g, band, lo, hi, moves))
                })
                .collect();
            for h in handles {
                dirty = Rect::union(dirty, h.join().expect("cut thread"));
            }
        });
        dirty
    }

    /// The whole grid.
    pub fn data(&self) -> HeightmapData {
        HeightmapData {
            nx: self.nx,
            ny: self.ny,
            x0: self.spec.x0,
            y0: self.spec.y0,
            resolution: self.spec.resolution,
            top: self.spec.top,
            bottom: self.spec.bottom,
            heights: self.heights.clone(),
        }
    }

    /// Heights as little-endian f32 bytes (for a binary / base64 transfer to the UI).
    pub fn heights_le_bytes(&self) -> Vec<u8> {
        self.heights.iter().flat_map(|h| h.to_le_bytes()).collect()
    }

    /// Just the rectangle `r`.
    pub fn patch(&self, r: Rect) -> HeightmapPatch {
        let (i1, j1) = (r.i1.min(self.nx), r.j1.min(self.ny));
        let (w, h) = (i1.saturating_sub(r.i0), j1.saturating_sub(r.j0));
        let mut heights = Vec::with_capacity(w * h);
        for j in r.j0..r.j0 + h {
            heights.extend_from_slice(&self.heights[j * self.nx + r.i0..j * self.nx + r.i0 + w]);
        }
        HeightmapPatch { i: r.i0, j: r.j0, w, h, heights }
    }

    /// mm per step of the u16 depths [`Stock::depth_tiles`] sends.
    pub fn depth_scale(&self) -> f64 {
        (self.top_max - self.spec.bottom).max(1e-3) / 65535.0
    }

    /// Depth below the uncut top at every node, in tiles of [`TILE`]. With `r` = `None`,
    /// only tiles where something was cut (the rest are all zero); with a rectangle, every
    /// tile it overlaps.
    pub fn depth_tiles(&self, r: Option<Rect>) -> DepthTiles {
        let scale = self.depth_scale();
        let (tx, ty) = (self.nx.div_ceil(TILE), self.ny.div_ceil(TILE));
        let (ti0, tj0, ti1, tj1) = match r {
            Some(r) => (r.i0 / TILE, r.j0 / TILE, r.i1.min(self.nx).div_ceil(TILE), r.j1.min(self.ny).div_ceil(TILE)),
            None => (0, 0, tx, ty),
        };
        let mut tiles = Vec::new();
        let mut depth = Vec::new();
        let mut buf: Vec<u16> = Vec::with_capacity(TILE * TILE);
        let flat = self.surface.is_none();
        let top = self.spec.top;
        for tj in tj0..tj1 {
            for ti in ti0..ti1 {
                buf.clear();
                let (i0, j0) = (ti * TILE, tj * TILE);
                let (i1, j1) = ((i0 + TILE).min(self.nx), (j0 + TILE).min(self.ny));
                let mut any = false;
                for j in j0..j1 {
                    for i in i0..i1 {
                        let t = if flat { top } else { self.top_at_node(i, j) };
                        let d = ((t - self.heights[j * self.nx + i] as f64) / scale).round().clamp(0.0, 65535.0) as u16;
                        any |= d > 0;
                        buf.push(d);
                    }
                }
                if any || r.is_some() {
                    tiles.push([ti as u32, tj as u32]);
                    depth.extend_from_slice(&buf);
                }
            }
        }
        DepthTiles { tile: TILE, tiles, depth, scale }
    }
}

/// Runs of segments with the bit in the spindle for each (tool changes switch bits).
fn bit_runs(a: &Analysis, range: Range<usize>, default: &Cutter, cutters: &[(u32, Cutter)]) -> Vec<(Range<usize>, Cutter)> {
    let end = range.end.min(a.seg_count());
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut cutter = *default;
    for tc in &a.tool_changes {
        let seg = tc.seg as usize;
        let (s, e) = (start.max(range.start), seg.min(end));
        if s < e {
            out.push((s..e, cutter));
        }
        start = seg;
        cutter = tc.tool.and_then(|t| cutters.iter().find(|(n, _)| *n == t).map(|(_, c)| *c)).unwrap_or(*default);
    }
    let s = start.max(range.start);
    if s < end {
        out.push((s..end, cutter));
    }
    out
}

/// The bit used for each segment range of a job: `(first segment, end, tool number)`.
pub fn tool_runs(a: &Analysis) -> Vec<(usize, usize, Option<u32>)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut tool = a.tools.first().copied().filter(|_| a.tool_changes.is_empty());
    for tc in &a.tool_changes {
        let seg = tc.seg as usize;
        if seg > start {
            out.push((start, seg, tool));
        }
        start = seg;
        tool = tc.tool;
    }
    if a.seg_count() > start {
        out.push((start, a.seg_count(), tool));
    }
    out
}

#[derive(Debug, Clone, Copy)]
struct Move {
    p: [f64; 3],
    q: [f64; 3],
    prof: Profile,
    reach: f64,
    half: f64,
    slope: f64,
    i0: usize,
    j0: usize,
    i1: usize,
    j1: usize,
}

struct Grid {
    x0: f64,
    y0: f64,
    res: f64,
    nx: usize,
    bottom: f32,
}

/// Cut `moves` into rows `lo..hi` (`band` holds just those rows).
fn cut_band(g: &Grid, band: &mut [f32], lo: usize, hi: usize, moves: &[Move]) -> Option<Rect> {
    let mut di = (usize::MAX, usize::MAX, 0usize, 0usize);
    let mut changed = false;
    for m in moves {
        let (j0, j1) = (m.j0.max(lo), m.j1.min(hi));
        if j0 >= j1 {
            continue;
        }
        let (p, q, prof) = (m.p, m.q, m.prof);
        let zmin = p[2].min(q[2]);
        let (ux, uy) = (q[0] - p[0], q[1] - p[1]);
        let l2 = ux * ux + uy * uy;
        let dz = q[2] - p[2];
        let reach = m.reach;
        let r2 = reach * reach;
        let rim = prof.r;
        let soft = m.half > 0.0;
        let (half, slope) = (m.half, m.slope);
        let height = |d: f64| if soft { prof.height(d.min(rim)) + (d - (rim - half)).max(0.0) * slope } else { prof.height(d.min(rim)) };
        let flat = prof.is_flat() && !soft;
        for j in j0..j1 {
            let wy = g.y0 + j as f64 * g.res - p[1];
            let row = (j - lo) * g.nx;
            for i in m.i0..m.i1 {
                let idx = row + i;
                let cur = band[idx] as f64;
                if cur <= zmin {
                    continue; // nothing here can go lower
                }
                let wx = g.x0 + i as f64 * g.res - p[0];
                let ww = wx * wx + wy * wy;
                let z = if l2 < 1e-18 {
                    // Plunge (or a point).
                    if ww > r2 {
                        continue;
                    }
                    zmin + height(ww.sqrt())
                } else {
                    let wu = wx * ux + wy * uy;
                    let tstar = (wu / l2).clamp(0.0, 1.0);
                    let dmin2 = ww - 2.0 * tstar * wu + tstar * tstar * l2;
                    if dmin2 > r2 {
                        continue;
                    }
                    if dz.abs() < 1e-12 {
                        p[2] + height(dmin2.max(0.0).sqrt())
                    } else {
                        // Feasible t where the node is within reach: |w - t u|^2 <= reach^2.
                        let disc = (wu * wu - l2 * (ww - r2)).max(0.0).sqrt();
                        let ta = ((wu - disc) / l2).clamp(0.0, 1.0);
                        let tb = ((wu + disc) / l2).clamp(0.0, 1.0);
                        if flat {
                            // z is linear in t: lowest at one end of the interval.
                            p[2] + dz * if dz > 0.0 { ta } else { tb }
                        } else {
                            let f = |t: f64| {
                                let d2 = (ww - 2.0 * t * wu + t * t * l2).max(0.0);
                                p[2] + dz * t + height(d2.sqrt().min(reach))
                            };
                            golden_min(f, ta, tb)
                        }
                    }
                };
                if z < cur {
                    band[idx] = (z as f32).max(g.bottom);
                    changed = true;
                    di = (di.0.min(i), di.1.min(j), di.2.max(i + 1), di.3.max(j + 1));
                }
            }
        }
    }
    changed.then_some(Rect { i0: di.0, j0: di.1, i1: di.2, j1: di.3 })
}

/// Minimum of a convex function on [a, b] (golden section search).
fn golden_min(f: impl Fn(f64) -> f64, mut a: f64, mut b: f64) -> f64 {
    const G: f64 = 0.618_033_988_749_894_9;
    let mut best = f(a).min(f(b));
    if b - a < 1e-9 {
        return best;
    }
    let mut c = b - G * (b - a);
    let mut d = a + G * (b - a);
    let (mut fc, mut fd) = (f(c), f(d));
    for _ in 0..60 {
        if fc < fd {
            b = d;
            d = c;
            fd = fc;
            c = b - G * (b - a);
            fc = f(c);
        } else {
            a = c;
            c = d;
            fc = fd;
            d = a + G * (b - a);
            fd = f(d);
        }
        if b - a < 1e-9 {
            break;
        }
    }
    best = best.min(fc).min(fd);
    best
}

/// A bit described in the file: Carbide Create's `(TOOL/MILL,0.25, 0.125, 1.0, 0.0)` (APT:
/// tip diameter, corner radius, flute length, half angle) or RouterCraft's own
/// `(Tool 101: 1/8 ball nose 3.175 mm ball end mill)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CutterHint {
    /// 1-based line of the comment.
    pub line: u32,
    /// Tool number it describes (RouterCraft's comments name it; for TOOL/MILL, the next T word).
    pub tool: Option<u32>,
    pub cutter: Cutter,
}

/// Bits described by comments, converted to mm (`G20` before the comment means inches;
/// Carbide Create writes `G20` near the top).
pub fn cutter_hints(text: &str) -> Vec<CutterHint> {
    let mut inches = false;
    let mut out: Vec<CutterHint> = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let (code, comment) = crate::util::split_comment(raw);
        let up = code.to_ascii_uppercase();
        for w in crate::util::words(&up) {
            if w.letter == 'G' && w.value == 20.0 {
                inches = true;
            }
            if w.letter == 'G' && w.value == 21.0 {
                inches = false;
            }
            if w.letter == 'T' {
                for h in out.iter_mut().filter(|h| h.tool.is_none()) {
                    h.tool = Some(w.value.round() as u32);
                }
            }
        }
        if let Some(h) = gantry_tool_comment(&comment) {
            out.retain(|o| o.tool != Some(h.0));
            out.push(CutterHint { line: n as u32 + 1, tool: Some(h.0), cutter: h.1 });
            continue;
        }
        let c = comment.to_ascii_uppercase();
        let Some(rest) = c.find("TOOL/MILL,").map(|k| &c[k + 10..]) else { continue };
        let nums: Vec<f64> = rest.trim_end_matches(')').split(',').filter_map(|s| s.trim().parse().ok()).collect();
        if nums.len() < 4 {
            continue;
        }
        let k = if inches { 25.4 } else { 1.0 };
        let (d, cr, h, half) = (nums[0] * k, nums[1] * k, nums[2] * k, nums[3]);
        let cutter = if half > 0.0 && half < 90.0 {
            Cutter::V { diameter: d + 2.0 * h * half.to_radians().tan(), angle: half * 2.0, tip: d }
        } else if d > 0.0 && cr >= d / 2.0 - 1e-6 {
            Cutter::Ball { diameter: d }
        } else if d > 0.0 && cr > 1e-6 {
            Cutter::Bull { diameter: d, corner: cr }
        } else {
            Cutter::Flat { diameter: d }
        };
        out.push(CutterHint { line: n as u32 + 1, tool: None, cutter });
    }
    out
}

/// RouterCraft's CAM names each bit: `Tool 101: 1/8 ball nose 3.175 mm ball end mill`,
/// `Tool 301: #301 12.700 mm 90° V-bit`, `Tool 251: ... 6.350 mm flat end mill`.
fn gantry_tool_comment(comment: &str) -> Option<(u32, Cutter)> {
    let c = comment.trim().trim_start_matches('(').trim_end_matches(')').trim();
    let rest = c.strip_prefix("Tool ").or_else(|| c.strip_prefix("TOOL "))?;
    let (num, desc) = rest.split_once(':')?;
    let num: u32 = num.trim().parse().ok()?;
    let low = desc.to_ascii_lowercase();
    let k = low.find(" mm ")?;
    let dia: f64 = low[..k].rsplit(' ').next()?.trim().parse().ok()?;
    let kind = low[k + 4..].trim();
    if !(dia > 0.0) {
        return None;
    }
    let cutter = if kind.starts_with("ball") {
        Cutter::Ball { diameter: dia }
    } else if kind.starts_with("flat") {
        Cutter::Flat { diameter: dia }
    } else if let Some(deg) = kind.split('°').next().and_then(|s| s.trim().parse::<f64>().ok()).filter(|_| kind.contains("v-bit")) {
        Cutter::V { diameter: dia, angle: deg, tip: 0.0 }
    } else {
        return None;
    };
    Some((num, cutter))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gcode::analyze;

    fn spec(w: f64, res: f64) -> StockSpec {
        StockSpec { x0: 0.0, y0: 0.0, width: w, depth: w, top: 0.0, bottom: -20.0, resolution: res }
    }

    #[test]
    fn flat_slot() {
        let mut s = Stock::new(spec(40.0, 0.5));
        let r = s.cut_segment([10.0, 20.0, -2.0], [30.0, 20.0, -2.0], &Cutter::Flat { diameter: 6.0 }).unwrap();
        assert_eq!(s.height_at(20.0, 20.0), Some(-2.0));
        assert_eq!(s.height_at(20.0, 23.0), Some(-2.0)); // edge of the bit
        assert_eq!(s.height_at(20.0, 23.5), Some(0.0));
        assert_eq!(s.height_at(7.0, 20.0), Some(-2.0)); // round end
        assert_eq!(s.height_at(7.5, 22.5), Some(0.0));
        assert_eq!((r.i0, r.i1, r.j0, r.j1), (14, 67, 34, 47));
        // Volume: 20x6 slot + a 6 mm circle, 2 mm deep (grid-approximate).
        let v = (20.0 * 6.0 + std::f64::consts::PI * 9.0) * 2.0;
        assert!((s.removed_volume() - v).abs() / v < 0.08, "{} vs {v}", s.removed_volume());
    }

    #[test]
    fn soft_edge_puts_the_wall_on_the_true_radius() {
        // A plunge off the grid: the hard version is a staircase, the soft one a ramp one
        // cell wide centred on r = 3.
        let (c, r, res) = ([10.13, 9.87, -2.0], 3.0, 0.5);
        let cutter = Cutter::Flat { diameter: 2.0 * r };
        let mut hard = Stock::new(spec(20.0, res));
        let mut soft = Stock::new(spec(20.0, res)).with_soft_edge();
        hard.cut_segment(c, c, &cutter);
        soft.cut_segment(c, c, &cutter);
        for j in 0..soft.ny {
            for i in 0..soft.nx {
                let d = ((i as f64 * res - c[0]).powi(2) + (j as f64 * res - c[1]).powi(2)).sqrt();
                let want = -2.0 * (1.0 - ((d - (r - res / 2.0)) / res).clamp(0.0, 1.0));
                let got = soft.heights[j * soft.nx + i] as f64;
                assert!((got - want).abs() < 1e-5, "d {d}: {got} vs {want}");
            }
        }
        let exact = std::f64::consts::PI * r * r * 2.0;
        let (eh, es) = ((hard.removed_volume() - exact).abs(), (soft.removed_volume() - exact).abs());
        assert!(es < eh && es / exact < 0.01, "hard {eh}, soft {es}");
        // Ball nose shallower than its radius has no wall, so soft and hard are the same.
        let ball = Cutter::Ball { diameter: 6.0 };
        let mut a = Stock::new(spec(20.0, res));
        let mut b = Stock::new(spec(20.0, res)).with_soft_edge();
        a.cut_segment([5.0, 5.0, -1.0], [15.0, 5.0, -1.0], &ball);
        b.cut_segment([5.0, 5.0, -1.0], [15.0, 5.0, -1.0], &ball);
        assert_eq!(a.heights, b.heights);
    }

    #[test]
    fn cut_region_is_the_job_clipped_to_the_stock() {
        let a = analyze("t.nc", "G21 G90\nG0 X50 Y40 Z2\nG1 Z-1 F300\nG1 X90 Y40\nG0 Z5\n", 5000.0);
        let board = StockSpec { x0: 0.0, y0: 0.0, width: 600.0, depth: 300.0, top: 0.0, bottom: -19.0, resolution: 1.5 };
        let r = board.cut_region(&a, 5.0, 0.2).unwrap();
        assert_eq!((r.x0, r.y0, r.width, r.depth, r.bottom, r.resolution), (45.0, 35.0, 50.0, 10.0, -19.0, 0.2));
        let small = StockSpec { width: 60.0, ..board };
        assert_eq!(small.cut_region(&a, 5.0, 0.2).unwrap().width, 15.0);
        assert!(StockSpec { x0: 200.0, ..board }.cut_region(&a, 5.0, 0.2).is_none());
    }

    #[test]
    fn ball_and_v_profiles() {
        let mut s = Stock::new(spec(40.0, 0.25));
        s.cut_segment([5.0, 10.0, -3.0], [35.0, 10.0, -3.0], &Cutter::Ball { diameter: 6.0 });
        assert!((s.height_at(20.0, 10.0).unwrap() + 3.0).abs() < 1e-6);
        // 2 mm off the axis: -3 + 3 - sqrt(9 - 4)
        let want = -3.0 + 3.0 - 5f64.sqrt();
        assert!((s.height_at(20.0, 12.0).unwrap() - want).abs() < 1e-5);
        s.cut_segment([5.0, 30.0, -2.0], [35.0, 30.0, -2.0], &Cutter::V { diameter: 12.7, angle: 90.0, tip: 0.0 });
        assert!((s.height_at(20.0, 31.0).unwrap() + 1.0).abs() < 1e-6);
        assert_eq!(s.height_at(20.0, 32.5), Some(0.0)); // V cut is only 4 mm wide at 2 mm deep
    }

    #[test]
    fn profiles_of_every_bit() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        // Ball: sphere.
        let p = Cutter::Ball { diameter: 3.175 }.profile().unwrap();
        assert!(close(p.height(0.0), 0.0) && close(p.height(1.5875), 1.5875));
        assert!(close(p.reach(0.889), (1.5875f64.powi(2) - (1.5875f64 - 0.889).powi(2)).sqrt()));
        // V with a flat tip: flat to 0.125, then 45° (90° included).
        let v = Cutter::V { diameter: 12.7, angle: 90.0, tip: 0.25 }.profile().unwrap();
        assert!(close(v.height(0.1), 0.0) && close(v.height(1.125), 1.0) && close(v.reach(1.0), 1.125));
        // 120° V: half angle 60°, rises 1/tan(60°) per mm.
        let v = Cutter::V { diameter: 19.05, angle: 120.0, tip: 0.0 }.profile().unwrap();
        assert!(close(v.height(3.0), 3.0 / 60f64.to_radians().tan()));
        assert!(close(v.height(9.525), 9.525 / 3f64.sqrt()));
        // Bull nose 6.35 with 1 mm corners: flat to 2.175, then a quarter circle.
        let b = Cutter::Bull { diameter: 6.35, corner: 1.0 }.profile().unwrap();
        assert!(close(b.height(2.175), 0.0) && close(b.height(3.175), 1.0) && close(b.reach(0.5), 2.175 + 0.75f64.sqrt()));
        // Tapered ball: 0.5 mm ball, 10° included taper; the taper starts where it's tangent.
        let t = Cutter::TaperBall { diameter: 3.175, angle: 10.0, tip: 0.5 }.profile().unwrap();
        let half = 5f64.to_radians();
        let (d1, h1) = (0.25 * half.cos(), 0.25 * (1.0 - half.sin()));
        assert!(close(t.height(d1), h1) && close(t.height(d1 + 1.0), h1 + 1.0 / half.tan()));
        assert!(close(t.reach(t.height(1.2)), 1.2) && close(t.reach(t.height(0.1)), 0.1));
        // Flat: reaches its rim at any depth.
        let f = Cutter::Flat { diameter: 6.35 }.profile().unwrap();
        assert!(close(f.reach(0.01), 3.175) && close(f.height(3.0), 0.0));
        // Every profile rises and is convex (needed for the exact minimum on ramps).
        for c in [Cutter::Ball { diameter: 3.175 }, Cutter::V { diameter: 12.7, angle: 60.0, tip: 0.3 }, Cutter::Bull { diameter: 6.0, corner: 0.8 }, Cutter::TaperBall { diameter: 6.35, angle: 20.0, tip: 1.0 }] {
            let p = c.profile().unwrap();
            let n = 2000;
            let h: Vec<f64> = (0..=n).map(|k| p.height(p.r * k as f64 / n as f64)).collect();
            for k in 1..n {
                assert!(h[k] >= h[k - 1] - 1e-12, "{c:?}");
                assert!(h[k + 1] - 2.0 * h[k] + h[k - 1] >= -1e-9, "{c:?} not convex at {k}");
            }
        }
    }

    #[test]
    fn ramps_match_brute_force() {
        for cutter in [
            Cutter::Flat { diameter: 4.0 },
            Cutter::Ball { diameter: 4.0 },
            Cutter::V { diameter: 8.0, angle: 60.0, tip: 0.0 },
            Cutter::V { diameter: 8.0, angle: 120.0, tip: 0.4 },
            Cutter::Bull { diameter: 4.0, corner: 0.7 },
            Cutter::TaperBall { diameter: 4.0, angle: 15.0, tip: 1.0 },
        ] {
            let (p, q) = ([5.0, 5.0, -0.5], [15.0, 12.0, -4.0]);
            let mut s = Stock::new(spec(20.0, 0.5));
            s.cut_segment(p, q, &cutter);
            // Brute force: stamp the bit at many points along the move.
            let mut b = Stock::new(spec(20.0, 0.5));
            let n = 4000;
            for k in 0..=n {
                let t = k as f64 / n as f64;
                let c = [0, 1, 2].map(|a| p[a] + (q[a] - p[a]) * t);
                b.cut_segment(c, c, &cutter);
            }
            let max_err = s.heights.iter().zip(&b.heights).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
            // Analytic is never higher than sampled, and close to it.
            assert!(s.heights.iter().zip(&b.heights).all(|(x, y)| *x <= *y + 1e-4), "{cutter:?}");
            assert!(max_err < 0.02, "{cutter:?}: {max_err}");
        }
    }

    #[test]
    fn many_threads_equal_one() {
        let g = "G21 G90\nG0 X5 Y5 Z2\nG1 Z-1 F300\nG1 X95 Y5\nG2 X95 Y85 I0 J40\nG1 X5 Y85 Z-2\nG1 X50 Y45 Z-3\nG0 Z5\n";
        let a = analyze("t.nc", g, 5000.0);
        let sp = StockSpec::from_analysis(&a, 0.05, 5.0).unwrap();
        let c = Cutter::Ball { diameter: 3.175 };
        let mut all = Stock::new(sp);
        all.cut_job(&a, &c, &[]);
        // One move at a time stays on one thread.
        let mut one = Stock::new(sp);
        for k in 0..a.seg_count() {
            one.cut_segments(&a, k..k + 1, &c);
        }
        assert_eq!(all.heights, one.heights);
    }

    #[test]
    fn incremental_equals_all_at_once() {
        let g = "G21 G90\nG0 X5 Y5 Z2\nG1 Z-1 F300\nG1 X30 Y5\nG2 X30 Y25 I0 J10\nG1 X5 Y25 Z-2\nG0 Z5\n";
        let a = analyze("t.nc", g, 5000.0);
        let sp = StockSpec::from_analysis(&a, 0.5, 5.0).unwrap();
        let c = Cutter::Flat { diameter: 3.175 };
        let mut all = Stock::new(sp);
        all.cut_segments(&a, 0..a.seg_count(), &c);
        let mut inc = Stock::new(sp);
        let mut k = 0;
        while k < a.seg_count() {
            let r = inc.cut_segments(&a, k..k + 7, &c);
            if let Some(r) = r {
                let p = inc.patch(r);
                assert_eq!(p.heights.len(), p.w * p.h);
            }
            k += 7;
        }
        assert_eq!(all.heights, inc.heights);
        assert!(all.removed_volume() > 0.0);
        // Rapids above the stock cut nothing.
        assert_eq!(all.cut_segment([0.0, 0.0, 5.0], [40.0, 30.0, 5.0], &c), None);
    }

    #[test]
    fn depth_tiles_round_trip() {
        let mut s = Stock::new(spec(20.0, 0.1));
        // Across the corner where tiles (0,0), (1,0), (0,1) and (1,1) meet (64 nodes = 6.4 mm).
        s.cut_segment([6.0, 6.4, -1.0], [7.0, 6.4, -1.0], &Cutter::Ball { diameter: 3.175 });
        let full = s.depth_tiles(None);
        let (nx, ny) = s.dims();
        assert_eq!(full.tiles, vec![[0, 0], [1, 0], [0, 1], [1, 1]]); // only the tiles the cut reaches
        let mut grid = vec![0u16; nx * ny];
        let mut off = 0;
        for [ti, tj] in &full.tiles {
            let (i0, j0) = (*ti as usize * TILE, *tj as usize * TILE);
            let (w, h) = (TILE.min(nx - i0), TILE.min(ny - j0));
            for r in 0..h {
                grid[(j0 + r) * nx + i0..(j0 + r) * nx + i0 + w].copy_from_slice(&full.depth[off + r * w..off + (r + 1) * w]);
            }
            off += w * h;
        }
        assert_eq!(off, full.depth.len());
        for (k, h) in s.heights.iter().enumerate() {
            let d = grid[k] as f64 * full.scale;
            assert!((d - (0.0 - *h as f64)).abs() <= full.scale, "{k}");
        }
        // A rectangle sends every tile it touches, cut or not.
        let some = s.depth_tiles(Some(Rect { i0: 150, j0: 150, i1: 160, j1: 201 }));
        assert_eq!(some.tiles, vec![[2, 2], [2, 3]]);
    }

    #[test]
    fn measured_top_cuts_real_depth() {
        // A surface 0.5 mm higher on the right: a leveled pass 0.3 mm deep follows it.
        let map = HeightMap { x0: 0.0, y0: 0.0, dx: 20.0, dy: 20.0, nx: 2, ny: 2, z: vec![0.0, 0.5, 0.0, 0.5] };
        let mut s = Stock::new(spec(20.0, 0.1)).with_surface(map.clone(), 0.0);
        let c = Cutter::Flat { diameter: 2.0 };
        // The job was bent: Z = -0.3 + offset.
        for k in 0..20 {
            let (x0, x1) = (k as f64, k as f64 + 1.0);
            s.cut_segment([x0, 10.0, -0.3 + map.at(x0, 10.0)], [x1, 10.0, -0.3 + map.at(x1, 10.0)], &c);
        }
        let d = s.depth_tiles(None);
        assert!(!d.tiles.is_empty());
        let (nx, _) = s.dims();
        for i in [20usize, 100, 180] {
            let j = 100;
            let depth = s.top_at_node(i, j) - s.node(i, j) as f64;
            // 0.3 deep, plus up to what the surface drops across the bit's radius (0.025 mm):
            // on a slope the trailing side of a flat bit sits a little lower.
            assert!(depth > 0.3 - 1e-5 && depth < 0.3 + 0.0251, "{i}: {depth}");
        }
        assert!((s.top_max() - 0.5).abs() < 1e-9 && nx == 201);
    }

    #[test]
    fn grid_dims_and_export() {
        let s = Stock::new(spec(10.0, 0.5));
        assert_eq!(s.dims(), (21, 21));
        let d = s.data();
        assert_eq!(d.heights.len(), 441);
        assert_eq!(s.heights_le_bytes().len(), 441 * 4);
        let big = Stock::new_limited(StockSpec { resolution: 0.01, ..spec(1000.0, 0.01) }, 8_000_000, 4096);
        let (nx, ny) = big.dims();
        assert!(nx * ny <= 8_000_000 && nx <= 4096 && ny <= 4096);
    }

    #[test]
    fn carbide_stock_and_tool_hints() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sign.nc")).unwrap();
        let s = StockSpec::from_carbide_comments(&text, 0.5).unwrap();
        assert!((s.width - 400.05).abs() < 1e-9 && (s.bottom + 12.7).abs() < 1e-9 && s.top == 0.0);
        let h = cutter_hints(&text);
        assert!(!h.is_empty());
        assert_eq!(h[0].tool, Some(301));
        match h[0].cutter {
            Cutter::V { diameter, angle, tip } => {
                assert!((angle - 90.0).abs() < 1e-9);
                assert!((diameter - (0.001 + 2.0 * 0.394) * 25.4).abs() < 1e-6);
                assert!((tip - 0.001 * 25.4).abs() < 1e-9);
            }
            c => panic!("{c:?}"),
        }
    }

    #[test]
    fn made_up_stock_sizes_are_ignored() {
        let f = |lo: &str, hi: &str| StockSpec::from_carbide_comments(&format!("(stockMin:{lo})\n(stockMax:{hi})\nG21\n"), 1.0);
        assert_eq!(f("0.00mm, 0.00mm, -19.00mm", "600.00mm, 300.00mm, 0.00mm").unwrap().width, 600.0);
        for (lo, hi) in [("0mm,0mm,-19mm", "1e300mm,300mm,0mm"), ("0mm,0mm,-19mm", "NaNmm,300mm,0mm"), ("0mm,0mm,0mm", "infmm,1mm,1mm"), ("600mm,0mm,-19mm", "0mm,300mm,0mm")] {
            assert!(f(lo, hi).is_none(), "{hi}");
        }
        // Typed sizes go straight to the grid: it stays inside its limits whatever they are.
        for w in [1e300, f64::INFINITY, f64::NAN, -5.0] {
            let s = Stock::new_limited(StockSpec { width: w, ..spec(40.0, 0.5) }, 10_000, 2048);
            assert!(s.nx >= 1 && s.ny >= 1 && s.nx * s.ny <= 10_000, "{w}: {} x {}", s.nx, s.ny);
        }
    }

    #[test]
    fn gantry_tool_comments() {
        let g = "G90 G94 G17 G21\n(Tool 101: 1/8 ball nose 3.175 mm ball end mill)\nT101 M6\n(Tool 251: 1/4 downcut 6.350 mm flat end mill)\nT251 M6\n(Tool 301: #301 12.700 mm 90° V-bit)\nT301 M6\n";
        let h = cutter_hints(g);
        assert_eq!(h.len(), 3);
        assert_eq!((h[0].tool, h[0].cutter), (Some(101), Cutter::Ball { diameter: 3.175 }));
        assert_eq!((h[1].tool, h[1].cutter), (Some(251), Cutter::Flat { diameter: 6.35 }));
        assert_eq!((h[2].tool, h[2].cutter), (Some(301), Cutter::V { diameter: 12.7, angle: 90.0, tip: 0.0 }));
    }

    #[test]
    fn sign_job_is_fast_and_sane() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sign.nc")).unwrap();
        let a = analyze("sign.nc", &text, 5000.0);
        let sp = StockSpec::from_carbide_comments(&text, 0.5).unwrap();
        let t = std::time::Instant::now();
        let mut s = Stock::new(sp);
        let c = cutter_hints(&text)[0].cutter;
        s.cut_job(&a, &c, &[]);
        let ms = t.elapsed().as_millis();
        // Generous in debug builds; release is a few ms.
        assert!(ms < 5000, "{ms} ms");
        let deepest = s.heights.iter().fold(0.0f32, |m, h| m.min(*h));
        let want = a.bounds.unwrap().min[2] as f32;
        // A V-bit's tip rarely lands exactly on a node: within half a cell diagonal (90 deg bit).
        assert!(deepest >= want - 1e-4 && deepest - want < 0.36, "{deepest} vs {want}");
        assert!(s.removed_volume() > 100.0);
    }
}
