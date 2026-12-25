//! RouterCraft's own CAM for Carbide Create projects.
//!
//! [`convert`] reads a .c2d and writes G-code for its toolpaths with RouterCraft's own toolpath maths.
//! Nothing is sent anywhere and Carbide's encrypted G-code inside the file is not used.
//!
//! Supported: Contour (no offset / outside / inside, tabs, ramping, climb), Cutout (automatic
//! inside/outside, flip, break-through, finish allowance, tabs), Pocket, V-Carve and Advanced
//! V-Carve (flat depth, optional clearing tool), Drill, and RouterCraft's own Surface (flattening
//! the top of a board). Texture and 3D toolpaths are skipped with a note.

pub mod c2d;
pub mod cam;
pub mod gcode;
pub mod geom;
pub mod job;
pub mod dxf;
pub mod edit;
pub mod step;
pub mod svg;
pub mod text;

use c2d::{Project, Tool, Toolpath};
use cam::{Feeds, ProfileJob};
use geom::{dist, Offsetter, Poly, P};
use serde::Serialize;
use std::path::Path;

/// A number with its word: "1 shape", "3 shapes", "2 passes".
pub fn counted(n: usize, word: &str) -> String {
    let end = match word {
        _ if n == 1 => "",
        w if w.ends_with('s') || w.ends_with("sh") => "es",
        _ => "s",
    };
    format!("{n} {word}{end}")
}

pub(crate) fn were(n: usize) -> &'static str {
    if n == 1 { "was" } else { "were" }
}

/// What a drawing's reader says about lines that aren't closed.
pub(crate) fn open_lines(n: usize) -> String {
    let (dont, they) = if n == 1 { ("doesn't", "It") } else { ("don't", "They") };
    format!("{} {dont} close into a loop. {they} can only be cut along the line (contour \"on\").", counted(n, "line"))
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolpathReport {
    pub name: String,
    pub kind: String,
    pub tool: String,
    /// "made", "off" (the user turned it off), "skipped" or "failed".
    pub status: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Output {
    pub gcode: String,
    pub toolpaths: Vec<ToolpathReport>,
    pub warnings: Vec<String>,
    /// The bits the G-code uses and the T number each goes by in it. Not always the bit's own
    /// number: see [`gcode::Writer::use_tool`].
    #[serde(skip)]
    pub bits: Vec<(i64, c2d::Tool)>,
}

impl Output {
    pub fn made(&self) -> usize {
        self.toolpaths.iter().filter(|t| t.status == "made").count()
    }

    /// Everything to read before cutting: the toolpaths that couldn't be made and why, then the
    /// warnings.
    pub fn notes(&self) -> Vec<String> {
        let missing = self.toolpaths.iter().filter(|t| !matches!(t.status.as_str(), "made" | "off"));
        missing.map(|t| format!("{}: {}", t.name, t.note)).chain(self.warnings.iter().cloned()).collect()
    }
}

/// A .c2d design's own toolpaths as G-code. `name` is what the design is called: the file may be
/// a copy under another name.
pub fn convert(path: &Path, name: &str) -> Result<Output, String> {
    let p = Project::open(path)?;
    let out = generate(&p, name);
    // The same last look a CAM job gets: no sideways rapid below the retract height.
    job::check_rapids(&out.gcode, safe_height(&p) + zero_shift(&p)[2])?;
    Ok(out)
}

fn kind_label(k: &str) -> &str {
    match k {
        "contour" => "contour",
        "cutout" => "cutout",
        "pocket" | "pocket_toolpath" => "pocket",
        "vcarve" | "vcarve_toolpath" => "V-carve",
        "advanced_vcarve" | "advanced_vcarve_toolpath" => "advanced V-carve",
        "drill" | "drill_toolpath" => "drill",
        "surface" => "surface",
        other => other,
    }
}

struct Ctx<'a> {
    p: &'a Project,
    w: gcode::Writer,
    warnings: Vec<String>,
}

/// Closed and open outlines of the shapes a toolpath works on, with each shape's tabs: the
/// ones placed on it by hand, or, on a shape with none, the toolpath's automatic ones
/// (`tab_count` spread evenly round each closed loop).
fn outlines(p: &Project, t: &Toolpath) -> (Vec<Poly>, Vec<Poly>, Vec<P>) {
    let mut closed = vec![];
    let mut open = vec![];
    let mut tabs = vec![];
    let auto = t.num("tab_count").unwrap_or(0.0).round().clamp(0.0, 200.0) as usize;
    for e in p.shapes_for(t) {
        for poly in &e.polys {
            if poly.closed && poly.pts.len() > 2 {
                closed.push(poly.clone());
            } else {
                open.push(poly.clone());
            }
        }
        if e.tabs.is_empty() {
            for poly in e.polys.iter().filter(|q| q.closed) {
                tabs.extend(geom::even_points(poly, auto));
            }
        } else {
            // A placed tab counts wherever it was put: it is moved onto the nearest point of
            // the shape's outline, so editing the shape afterwards cannot lose it.
            for &tp in &e.tabs {
                let on = e
                    .polys
                    .iter()
                    .filter(|q| q.closed && q.pts.len() > 2)
                    .flat_map(|q| {
                        let path = q.as_path();
                        path.windows(2).map(|w| geom::closest_on_seg(tp, w[0], w[1])).collect::<Vec<P>>()
                    })
                    .min_by(|a, b| dist(*a, tp).partial_cmp(&dist(*b, tp)).unwrap());
                tabs.extend(on);
            }
        }
    }
    (closed, open, tabs)
}

fn min_dist_to(poly: &Poly, p: P) -> f64 {
    let path = poly.as_path();
    path.windows(2).map(|w| dist(p, geom::closest_on_seg(p, w[0], w[1]))).fold(f64::MAX, f64::min)
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    On,
    Outside,
    Inside,
}

/// Offset one loop to the given side and orient it so the cut is conventional (the wall being
/// cut is on the left of travel with a clockwise spindle, so the edge meets it thin and leaves
/// thick, pushing back against the feed) unless `climb` (wall on the right).
fn side_loops(l: &Poly, side: Side, off: f64, climb: bool) -> Vec<Poly> {
    let region = geom::as_region(std::slice::from_ref(l));
    let mut v = match side {
        Side::On => region,
        Side::Inside => Offsetter::new(&region).inward(off),
        Side::Outside => {
            // Growing the shape is shrinking the space around it, which the checked offset can
            // do: put the shape as a hole in a big frame, shrink that, and drop the frame.
            let (lo, hi) = l.bbox();
            let m = 2.0 * off + 10.0;
            let frame = Poly { pts: vec![[lo[0] - m, lo[1] - m], [hi[0] + m, lo[1] - m], [hi[0] + m, hi[1] + m], [lo[0] - m, hi[1] + m]], closed: true };
            let mut around = Offsetter::new(&geom::as_region(&[frame, l.clone()])).inward(off);
            if let Some(big) = (0..around.len()).max_by(|&i, &j| around[i].area().abs().total_cmp(&around[j].area().abs())) {
                around.remove(big);
            }
            around
        }
    };
    // Conventional: around the outside of a part counter-clockwise, around the inside of a
    // hole clockwise. Climb is the other way.
    let want_ccw = (side == Side::Inside) == climb;
    for p in &mut v {
        if (p.area() > 0.0) != want_ccw {
            *p = p.reversed();
        }
    }
    v
}

/// Cut direction. `climb` (Carbide's key) is for roughing and is off (conventional) unless set.
/// `finish_climb` (RouterCraft's key) is for the light finish passes on walls and is on unless set to
/// false: a thin climb pass leaves the cleanest wall with an upcut bit on a Shapeoko.
fn rough_climb(t: &Toolpath) -> bool {
    t.flag("climb")
}
fn finish_climb(t: &Toolpath) -> bool {
    t.json.get("finish_climb").and_then(serde_json::Value::as_bool).unwrap_or(true)
}

/// The feeds of a toolpath. A feed of 0 (a bit in the library with nothing filled in) would
/// come out as F1: the bit would sit in the wood, burning.
fn feeds(t: &Toolpath, key: &str) -> Result<Feeds, String> {
    let (feed, plunge, rpm) = t.speeds(key);
    for (v, what) in [(feed, "feed"), (plunge, "plunge rate")] {
        if !(v > 0.0) {
            return Err(format!("the {what} is {v:.0}: set it on the toolpath, or for its bit in the tool library"));
        }
    }
    Ok(Feeds { feed, plunge, rpm, slot: feed })
}

/// The bit a toolpath cuts with.
fn bit(t: &Toolpath, key: &str) -> Result<Tool, String> {
    if !t.json.get(key).is_some_and(serde_json::Value::is_object) {
        return Err("no bit is picked".into());
    }
    let tool = t.tool(key);
    if !(tool.diameter >= 0.05 && tool.diameter <= 300.0) {
        return Err(format!("the bit's diameter is {} mm: set it in the tool library", tool.diameter));
    }
    Ok(tool)
}

/// A contour or cutout that came to nothing.
const NO_LOOP: &str = "the bit is too big for these shapes (or they have no size), so there is nothing to cut";

/// The most depth passes one toolpath may have.
const MAX_PASSES: f64 = 2000.0;

/// Start depth, end depth and depth per pass, when they make sense together.
struct Depth {
    start: f64,
    end: f64,
    step: f64,
}

fn depth(start: Option<f64>, end: Option<f64>, step: f64) -> Result<Depth, String> {
    let (start, end) = (start.unwrap_or(0.0), end.unwrap_or(0.0));
    if end <= start + 1e-6 {
        return Err(if start.abs() < 1e-9 && end.abs() < 1e-9 {
            "the depth is 0, so there is nothing to cut".into()
        } else {
            format!("the end depth ({end:.2} mm) isn't below the start depth ({start:.2} mm), so there is nothing to cut")
        });
    }
    if end > 1000.0 || start < -1000.0 {
        return Err(format!("the depth ({start:.0} to {end:.0} mm) can't be right"));
    }
    if (end - start) / step > MAX_PASSES {
        return Err(format!("{step} mm per pass makes {:.0} passes: set a deeper one", (end - start) / step));
    }
    Ok(Depth { start, end, step })
}

/// How far a cut stays off the wall (stock to leave, a finish allowance), mm. A little under 0
/// is a cut that goes a hair past the line, for a loose fit.
fn off_wall(v: Option<f64>) -> Result<f64, String> {
    let v = v.unwrap_or(0.0);
    if v.abs() > 100.0 {
        return Err(format!("staying {v:.0} mm off the wall can't be right: check the stock to leave and the finish allowance"));
    }
    Ok(v)
}

/// Height above the stock's top for the moves between cuts.
fn safe_height(p: &Project) -> f64 {
    if p.retract > 0.5 { p.retract } else { 6.35 }
}

/// The zero picked in the design, from the stock's lower-left corner; Z up from the stock's
/// bottom when zero is there, else 0 (the top).
fn design_zero(p: &Project) -> [f64; 3] {
    let zx = if p.zero_x.abs() <= 1.0 { p.zero_x * p.width } else { p.zero_x };
    let zy = if p.zero_y.abs() <= 1.0 { p.zero_y * p.height } else { p.zero_y };
    let zz = if p.zero_z.abs() > 1e-9 { p.thickness } else { 0.0 };
    [zx, zy, zz]
}

/// What is added to design coordinates to get the numbers in the file.
fn zero_shift(p: &Project) -> [f64; 3] {
    let z = design_zero(p);
    // A stock that isn't at the work zero (measured where it lies): everything moves with it.
    [p.at[0] - z[0], p.at[1] - z[1], p.at[2] + z[2]]
}

/// Depth per pass for a bit that has none set: a quarter of its width, 2 mm at most.
pub fn default_step(diameter: f64) -> f64 {
    (diameter * 0.25).clamp(0.05, 2.0)
}

/// What one [`Ctx::profile_cut`] did.
#[derive(Default)]
struct Cut {
    loops: Vec<Poly>,
    /// Finish pass only: loops cut in depth steps because the roughing did not run beside them.
    stepped: usize,
}

/// A finish pass after roughing: the loops the roughing cut, how far it stayed off the wall,
/// and the depth steps the finish pass takes.
struct Finish<'a> {
    rough: &'a [Poly],
    allowance: f64,
    levels: Vec<f64>,
}

/// Depth steps of a finish pass. One pass at full depth takes the whole wall in a single clean
/// cut, the way finishing is normally done; when the cut is deeper than the bit's cutting
/// length it is split into as few equal steps as fit (`flute_mm` on the tool; when the
/// library does not say, three diameters and at most 1 in). `finish_each_level` on the
/// toolpath (Settings > Toolpaths sets it for every toolpath) goes back to one finish pass
/// at every depth step.
fn finish_levels(t: &Toolpath, tool: &Tool, start: f64, end: f64, step: f64) -> Vec<f64> {
    if t.flag("finish_each_level") || end <= start + 1e-6 {
        return cam::levels(start, end, step);
    }
    let flute = tool_num(t, "flute_mm").filter(|f| *f > 0.1).unwrap_or((tool.diameter * 3.0).min(25.4));
    let n = ((end - start) / flute - 1e-6).ceil().max(1.0);
    cam::levels(start, end, (end - start) / n + 1e-9)
}

fn finish_note(t: &Toolpath, allowance: f64, steps: usize, stepped: usize) -> String {
    let mut s = if t.flag("finish_each_level") {
        format!(", then a {allowance:.2} mm finish pass at every depth step")
    } else if steps > 1 {
        format!(", then a {allowance:.2} mm finish pass in {steps} steps (the cut is deeper than the bit's cutting length)")
    } else {
        format!(", then a {allowance:.2} mm finish pass at full depth")
    };
    if stepped > 0 && !t.flag("finish_each_level") {
        s.push_str(&format!(" ({} finished in depth steps, because the roughing pass could not run alongside)", counted(stepped, "loop")));
    }
    s
}

impl Ctx<'_> {
    /// The depth per pass that is set, or a cautious one when none is (0, or a bit in the
    /// library with nothing filled in). Leaving it out used to mean the whole depth in one bite.
    fn step_for(&mut self, t: &Toolpath, set: Option<f64>, tool: &Tool) -> f64 {
        if let Some(s) = set.filter(|s| *s > 0.01) {
            return s;
        }
        let s = default_step(tool.diameter);
        self.warnings.push(format!("{}: no depth per pass is set for the {}, so RouterCraft took {s:.2} mm ({:.3} in). Set the right one for the bit and the material.", t.name, tool.describe(), s / 25.4));
        s
    }

    /// Cut along shapes at `extra` from their bit-radius offset. With `finish`, this is the
    /// finish pass after a roughing cut: loops the roughing ran beside are cut at the finish
    /// depth steps, entered from the roughed slot; any other loop is cut in the toolpath's
    /// own depth steps like a first cut, because nothing was cleared beside it.
    #[allow(clippy::too_many_arguments)]
    fn profile_cut(&mut self, t: &Toolpath, tool: &Tool, f: Feeds, cuts: Vec<(Poly, Side)>, open: Vec<Poly>, tabs: &[P], start: f64, end: f64, step: f64, extra: f64, climb: bool, ramp: Option<f64>, finish: Option<Finish>) -> Result<Cut, String> {
        let r = tool.radius();
        let mut loops = vec![];
        let mut loop_tabs: Vec<Vec<P>> = vec![];
        let use_tabs = !t.flag("ignore_tabs") && !tabs.is_empty();
        for (l, side) in &cuts {
            let off = if *side == Side::On { 0.0 } else { (r + extra).max(0.0) };
            let made = side_loops(l, *side, off, climb);
            if made.is_empty() {
                self.warnings.push(format!("{}: a shape is too small for the {:.2} mm bit to fit inside, so it was skipped.", t.name, tool.diameter));
            }
            for m in made {
                let mine: Vec<P> = if use_tabs { tabs.iter().copied().filter(|&tp| min_dist_to(l, tp) < 0.5 && min_dist_to(&m, tp) < off + 0.5).collect() } else { vec![] };
                loops.push(m);
                loop_tabs.push(mine);
            }
        }
        for o in open {
            loops.push(o);
            loop_tabs.push(vec![]);
        }
        if loops.is_empty() {
            return Ok(Cut::default());
        }
        let tab_h = t.num("tab_height").unwrap_or(0.0);
        let tab_w = t.num("tab_width").unwrap_or(0.0);
        // Tabs stand on the bottom of the stock, not on the bottom of a cut that goes a little
        // past it (they came out thinner than asked by the overcut).
        let tab_top = end.min(self.p.thickness.max(start)) - tab_h;
        let tabs_ok = use_tabs && tab_h > 0.0 && tab_top > start;
        // The bit climbs onto each tab and back down on a slope, so it never stops to plunge
        // beside one. `tab_square` puts back straight-sided tabs.
        let tab_slope = if t.flag("tab_square") { 0.0 } else { cam::TAB_SLOPE };
        let (deep, stepped): (Vec<usize>, Vec<usize>) = match &finish {
            Some(fin) => (0..loops.len()).partition(|&i| cam::roughed(&loops[i], fin.rough, fin.allowance)),
            None => (vec![], (0..loops.len()).collect()),
        };
        self.w.use_tool(tool, f.rpm);
        let run = |w: &mut gcode::Writer, idx: &[usize], levels: Vec<f64>, ramp: Option<f64>, lead: Option<cam::Lead>| {
            if idx.is_empty() {
                return;
            }
            let mine: Vec<Vec<P>> = idx.iter().map(|&i| loop_tabs[i].clone()).collect();
            let job = ProfileJob {
                loops: idx.iter().map(|&i| loops[i].clone()).collect(),
                start,
                levels,
                feeds: f,
                ramp,
                tabs: if tabs_ok && mine.iter().any(|v| !v.is_empty()) { Some((&mine[..], tab_w + tool.diameter, tab_top, tab_slope)) } else { None },
                lead,
            };
            cam::profile(w, &job);
        };
        if let Some(fin) = &finish {
            run(&mut self.w, &deep, fin.levels.clone(), None, Some(cam::Lead { rough: fin.rough, allowance: fin.allowance }));
        }
        run(&mut self.w, &stepped, cam::levels(start, end, step), ramp, None);
        let stepped = if finish.is_some() { stepped.len() } else { 0 };
        Ok(Cut { loops, stepped })
    }

    fn contour(&mut self, t: &Toolpath) -> Result<String, String> {
        let tool = bit(t, "tool")?;
        let f = feeds(t, "speeds")?;
        let step = self.step_for(t, t.num("stepdown"), &tool);
        let Depth { start, end, step } = depth(t.num("start_depth"), t.num("end_depth"), step)?;
        let (closed, open, tabs) = outlines(self.p, t);
        // Worked out from sample files and one community example: 0 = no offset, -1 = outside,
        // 1 = inside.
        let dir = t.num("ofset_dir").or_else(|| t.num("offset_dir")).unwrap_or(0.0).round() as i64;
        let side = match dir {
            0 => Side::On,
            d if d < 0 => Side::Outside,
            _ => Side::Inside,
        };
        if side != Side::On && !open.is_empty() {
            self.warnings.push(format!("{}: open lines are cut along the line (no offset).", t.name));
        }
        let ramp = if t.flag("enable_ramping") { t.num("ramp_angle") } else { None };
        let cuts: Vec<(Poly, Side)> = closed.into_iter().map(|l| (l, side)).collect();
        let stl = off_wall(t.num("stock_to_leave"))?;
        // RouterCraft's own key: rough with this much extra on the wall, then a finish pass.
        let allowance = if side == Side::On { 0.0 } else { off_wall(t.num("finish_allowance"))?.max(0.0) };
        let said = self.warnings.len();
        let rough = self.profile_cut(t, &tool, f, cuts.clone(), open, &tabs, start, end, step, stl + allowance, rough_climb(t), ramp, None)?;
        let mut n = rough.loops.len();
        let mut fin = String::new();
        if allowance > 0.0 {
            // A shape the roughing could not fit in may still fit the finish pass, which is
            // 2 x the allowance narrower: only that pass says what was really skipped.
            self.warnings.truncate(said);
            let levels = finish_levels(t, &tool, start, end, step);
            let steps = levels.len();
            let done = self.profile_cut(t, &tool, f, cuts, vec![], &tabs, start, end, step, stl, finish_climb(t), ramp, Some(Finish { rough: &rough.loops, allowance, levels }))?;
            n = n.max(done.loops.len());
            fin = finish_note(t, allowance, steps, done.stepped);
        }
        if n == 0 {
            return Err(NO_LOOP.into());
        }
        let side_txt = match side {
            Side::On => "on the line",
            Side::Outside => "outside",
            Side::Inside => "inside",
        };
        Ok(format!("{}, {side_txt}, {start:.2}-{end:.2} mm deep{fin}", counted(n, "loop")))
    }

    fn cutout(&mut self, t: &Toolpath) -> Result<String, String> {
        let tool = bit(t, "tool")?;
        let f = feeds(t, "speeds")?;
        let end = t.num("cut_depth").or_else(|| t.num("end_depth")).unwrap_or(self.p.thickness) + t.num("break_through").unwrap_or(0.0);
        let step = self.step_for(t, t.num("depth_per_pass").or_else(|| t.num("stepdown")), &tool);
        let Depth { start, end, step } = depth(t.num("start_depth"), Some(end), step)?;
        let (closed, open, tabs) = outlines(self.p, t);
        let nesting = geom::depths(&closed);
        let flip = t.flag("flip_inside_outside");
        let cuts: Vec<(Poly, Side)> = closed
            .into_iter()
            .zip(nesting)
            .map(|(l, d)| {
                let outside = (d % 2 == 0) != flip;
                (l, if outside { Side::Outside } else { Side::Inside })
            })
            .collect();
        let ramp = t.num("ramp_angle").filter(|a| *a > 0.5);
        let stl = off_wall(t.num("stock_to_leave"))?;
        let finish = t.flag("enable_finish_allowance");
        let allowance = if finish { off_wall(tool_num(t, "finish_allowance"))?.max(0.0) } else { 0.0 };
        let n_out = cuts.iter().filter(|c| c.1 == Side::Outside).count();
        let n_in = cuts.len() - n_out;
        // Inside cuts first, the outline last: once the outline is cut the part is loose, and
        // a hole cut in a loose part comes out wrong (or throws the part). Each group gets its
        // finish pass before the next group starts, for the same reason.
        let ff = if t.flag("enable_finishing") { feeds(t, "finish_speeds")? } else { f };
        let mut n = 0;
        let (mut steps, mut stepped) = (0, 0);
        let mut open = Some(open);
        for side in [Side::Inside, Side::Outside] {
            let group: Vec<(Poly, Side)> = cuts.iter().filter(|c| c.1 == side).cloned().collect();
            let lines = if side == Side::Inside { open.take().unwrap_or_default() } else { vec![] };
            if group.is_empty() && lines.is_empty() {
                continue;
            }
            let said = self.warnings.len();
            let rough = self.profile_cut(t, &tool, f, group.clone(), lines, &tabs, start, end, step, stl + allowance, rough_climb(t), ramp, None)?;
            let mut made = rough.loops.len();
            if allowance > 0.0 && !group.is_empty() {
                self.warnings.truncate(said);
                let levels = finish_levels(t, &tool, start, end, step);
                steps = levels.len();
                let done = self.profile_cut(t, &tool, ff, group, vec![], &tabs, start, end, step, stl, finish_climb(t), ramp, Some(Finish { rough: &rough.loops, allowance, levels }))?;
                made = made.max(done.loops.len());
                stepped += done.stepped;
            }
            n += made;
        }
        if n == 0 {
            return Err(NO_LOOP.into());
        }
        let mut note = format!("{} ({n_out} outside, {n_in} inside), {start:.2}-{end:.2} mm deep", counted(n, "loop"));
        if allowance > 0.0 {
            note.push_str(&finish_note(t, allowance, steps, stepped));
        }
        Ok(note)
    }

    fn pocket(&mut self, t: &Toolpath) -> Result<String, String> {
        let tool = bit(t, "tool")?;
        let f = feeds(t, "speeds")?;
        let depth_step = self.step_for(t, t.num("stepdown"), &tool);
        let Depth { start, end, step: depth_step } = depth(t.num("start_depth"), t.num("end_depth"), depth_step)?;
        let (closed, _open, _) = outlines(self.p, t);
        let region = geom::joined_region(&closed);
        let mut step = t.num("stepover").unwrap_or(0.0);
        if !(step > 0.01 && step <= tool.diameter) {
            step = tool.diameter * 0.4;
        }
        if step > tool.diameter * 0.5 + 1e-6 {
            self.warnings.push(format!("{}: the stepover is {:.0}% of the bit. Above 50% the rings can leave thin ridges or small islands standing on the pocket floor.", t.name, step / tool.diameter * 100.0));
        }
        let stl = off_wall(t.num("stock_to_leave"))?.max(0.0);
        let rings = cam::pocket_rings(&region, tool.radius() + stl, step, 5000);
        if rings.is_empty() {
            return Err(format!("the {:.2} mm bit doesn't fit inside the shapes", tool.diameter));
        }
        let lv = cam::levels(start, end, depth_step);
        let ramp = if t.flag("enable_ramping") { t.num("ramp_angle") } else { None };
        self.w.use_tool(&tool, f.rpm);
        // Carbide Create roughs with "stock to leave" on the walls, then a finishing pass
        // takes it off. Without it the pocket comes out 2 x stock-to-leave too small. Each
        // separate pocket gets its finish pass right after its own roughing.
        let walls = if stl > 0.01 { Offsetter::new(&region).inward(tool.radius()) } else { vec![] };
        let fin_lv = finish_levels(t, &tool, start, end, depth_step);
        let finish = (stl > 0.01).then(|| cam::PocketFinish { walls: &walls, levels: &fin_lv, climb: finish_climb(t) });
        cam::pocket(&mut self.w, &rings, start, &lv, step, f.with_slot_for(step, tool.diameter), ramp, rough_climb(t), finish);
        let mut note = format!("{}, stepover {step:.2} mm, {start:.2}-{end:.2} mm deep", counted(rings.len(), "ring"));
        if stl > 0.01 {
            note.push_str(&match fin_lv.len() {
                _ if t.flag("finish_each_level") => format!(", then a {stl:.2} mm finish pass on the walls at every depth step"),
                0 | 1 => format!(", then a {stl:.2} mm finish pass on the walls"),
                n => format!(", then a {stl:.2} mm finish pass on the walls in {n} steps (the pocket is deeper than the bit's cutting length)"),
            });
        }
        Ok(note)
    }

    fn vcarve(&mut self, t: &Toolpath) -> Result<String, String> {
        let tool = bit(t, "tool")?;
        if !cam::tool_ok_for_vcarve(&tool) {
            return Err(format!("the tool ({}) isn't a V-bit", tool.describe()));
        }
        let f = feeds(t, "speeds")?;
        let (closed, _, _) = outlines(self.p, t);
        let region = geom::joined_region(&closed);
        let tan_half = tool.angle.to_radians().tan();
        let start = t.num("start_depth").unwrap_or(0.0);
        let cone = tool.radius() / tan_half;
        let flat = t.num("end_depth").or_else(|| t.num("max_depth")).filter(|d| *d > 1e-3);
        if let Some(d) = flat {
            depth(Some(start), Some(d), 1.0e3)?;
        }
        let max_depth = flat.map(|d| d - start).unwrap_or(cone).min(cone).max(0.01);
        if flat.map(|d| d - start > cone + 1e-3).unwrap_or(false) {
            self.warnings.push(format!("{}: the flat depth is deeper than the V-bit's cone, so it was limited to {cone:.2} mm.", t.name));
        }
        let stepdown = t.num("stepdown").filter(|s| *s > 0.05).unwrap_or(max_depth);
        let lines = cam::centerlines(&region).map_err(|e| format!("couldn't find the center lines ({e})"))?;
        let deepest = lines.iter().flatten().map(|p| p[2] / tan_half).fold(0.0, f64::max);
        let pocket_on = t.flag("pocket_enabled");
        let flat_w = max_depth * tan_half;
        let flat_region = if deepest > max_depth + 0.01 { Offsetter::new(&region).inward(flat_w) } else { vec![] };
        let mut note = format!("{}, up to {:.2} mm deep", counted(lines.len(), "center line"), deepest.min(max_depth) + start);

        let do_pocket = |me: &mut Self| -> Result<(), String> {
            if flat_region.is_empty() || !pocket_on {
                return Ok(());
            }
            let pt = bit(t, "tool_pocket").map_err(|e| format!("clearing bit: {e}"))?;
            let pf = feeds(t, "speeds_pocket").map_err(|e| format!("clearing bit: {e}"))?;
            let mut step = t.num("stepover_pocket").unwrap_or(0.0);
            if !(step > 0.01 && step <= pt.diameter) {
                step = pt.diameter * 0.4;
            }
            let stl = t.num("stock_to_leave_pocket").unwrap_or(0.0).clamp(0.0, flat_w);
            let rings = cam::pocket_rings(&flat_region, pt.radius() + stl, step, 5000);
            if !rings.is_empty() {
                let down = me.step_for(t, t.num("stepdown_pocket"), &pt);
                let lv = cam::levels(start, start + max_depth, down);
                me.w.use_tool(&pt, pf.rpm);
                me.w.comment(&format!("{}: clearing the flat areas with {}", t.name, pt.describe()));
                cam::pocket(&mut me.w, &rings, start, &lv, step, pf.with_slot_for(step, pt.diameter), None, rough_climb(t), None);
            }
            Ok(())
        };
        if pocket_on && t.json.get("pocket_first").and_then(|v| v.as_bool()).unwrap_or(true) {
            do_pocket(self)?;
        }
        self.w.use_tool(&tool, f.rpm);
        let v = cam::VCarve { start, max_depth, tan_half, stepdown, feeds: f };
        cam::vcarve_lines(&mut self.w, &lines, &v);
        if !flat_region.is_empty() {
            // Walls of the flat areas: the V-bit traced at the flat depth touches the outline.
            let lv = cam::levels(start, start + max_depth, stepdown);
            // Region loops (outer counter-clockwise) run climb for a cut on their inside:
            // the wall is on the right. Reversed is conventional.
            let walls: Vec<Poly> = flat_region.iter().map(|l| if finish_climb(t) { l.clone() } else { l.reversed() }).collect();
            let job = ProfileJob { loops: walls, start, levels: lv.clone(), feeds: f, ramp: None, tabs: None, lead: None };
            cam::profile(&mut self.w, &job);
            if !pocket_on {
                // No clearing tool: the V-bit clears the flat floor itself.
                let mut step = t.num("stepover").unwrap_or(0.0);
                if !(step > 0.01) {
                    step = 0.5;
                }
                let rings = cam::pocket_rings(&flat_region, step, step, 5000);
                cam::pocket(&mut self.w, &rings, start, &lv, step, f, None, rough_climb(t), None);
                note.push_str(&format!(", flat areas cleared with the V-bit ({})", counted(rings.len(), "ring")));
            } else {
                note.push_str(", flat areas cleared with the pocket tool");
                // A round bit can't get into the corners of the floor, or into places narrower
                // than itself: the V-bit's point clears those, and only those.
                let pt = t.tool("tool_pocket");
                let stl = t.num("stock_to_leave_pocket").unwrap_or(0.0).clamp(0.0, flat_w);
                let centre = Offsetter::new(&flat_region).inward(pt.radius() + stl);
                let mut step = t.num("stepover").unwrap_or(0.0);
                if !(step > 0.01) {
                    step = 0.5;
                }
                let rings = cam::pocket_rings(&flat_region, step, step, 5000);
                let runs = cam::rest_runs(&rings, &centre, pt.radius() - step / 2.0);
                if !runs.is_empty() {
                    self.w.comment(&format!("{}: corners the pocket tool can't reach, with the V-bit", t.name));
                    let n = runs.len();
                    let job = ProfileJob { loops: runs, start, levels: lv.clone(), feeds: f, ramp: None, tabs: None, lead: None };
                    cam::profile(&mut self.w, &job);
                    note.push_str(&format!(", {} with the V-bit", counted(n, "corner clean-up pass")));
                }
            }
        }
        if pocket_on && !t.json.get("pocket_first").and_then(|v| v.as_bool()).unwrap_or(true) {
            do_pocket(self)?;
        }
        Ok(note)
    }

    fn drill(&mut self, t: &Toolpath) -> Result<String, String> {
        let tool = bit(t, "tool")?;
        let f = feeds(t, "speeds")?;
        // No peck depth set: one go down, the way a drill press does it.
        let step = t.num("stepdown").filter(|s| *s > 0.01).unwrap_or(1.0e3);
        let Depth { start, end, step } = depth(t.num("start_depth"), t.num("end_depth"), step)?;
        let mut centres = vec![];
        for e in self.p.shapes_for(t) {
            for poly in &e.polys {
                let (lo, hi) = poly.bbox();
                centres.push([(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]);
            }
        }
        let lv = cam::levels(start, end, step);
        self.w.use_tool(&tool, f.rpm);
        cam::drill(&mut self.w, &centres, start, &lv, f);
        Ok(format!("{}, {end:.2} mm deep", counted(centres.len(), "hole")))
    }
}

impl Ctx<'_> {
    /// RouterCraft's own toolpath: flatten the top of the stock (or of the picked shapes' box, or of
    /// an `area` given as [x0, y0, x1, y1]) with side-by-side passes that run off the board.
    fn surface(&mut self, t: &Toolpath) -> Result<String, String> {
        let tool = bit(t, "tool")?;
        if tool.kind != 0 {
            return Err(format!("surfacing needs a flat-bottomed bit ({} isn't one)", tool.describe()));
        }
        let f = feeds(t, "speeds")?;
        let area = t.json.get("area").and_then(|v| v.as_array()).filter(|a| a.len() == 4).map(|a| a.iter().filter_map(serde_json::Value::as_f64).collect::<Vec<f64>>()).filter(|a| a.len() == 4);
        let (lo, hi) = match area {
            Some(a) => ([a[0].min(a[2]), a[1].min(a[3])], [a[0].max(a[2]), a[1].max(a[3])]),
            None => {
                let mut lo = [f64::MAX; 2];
                let mut hi = [f64::MIN; 2];
                for e in self.p.shapes_for(t) {
                    for poly in &e.polys {
                        let (a, b) = poly.bbox();
                        lo = [lo[0].min(a[0]), lo[1].min(a[1])];
                        hi = [hi[0].max(b[0]), hi[1].max(b[1])];
                    }
                }
                if lo[0] <= hi[0] { (lo, hi) } else { ([0.0, 0.0], [self.p.width, self.p.height]) }
            }
        };
        let (bw, bh) = (hi[0] - lo[0], hi[1] - lo[1]);
        if !(bw > 0.5 && bh > 0.5) {
            return Err("there is no board to surface: set the stock's width and height".into());
        }
        let step = self.step_for(t, t.num("stepdown"), &tool);
        let Depth { start, end, step } = depth(t.num("start_depth"), t.num("end_depth"), step)?;
        // A light last pass, if asked: everything above it is roughing.
        let skim = t.num("finish_pass").unwrap_or(0.0);
        let levels = if skim > 0.01 && end - start > skim + 0.01 {
            let mut lv = cam::levels(start, end - skim, step);
            lv.push(end);
            lv
        } else {
            cam::levels(start, end, step)
        };
        let mut stepover = t.num("stepover").unwrap_or(0.0);
        if !(stepover > 0.01) {
            stepover = tool.diameter * 0.5;
        }
        if bw.min(bh) / stepover > 20_000.0 {
            return Err(format!("a stepover of {stepover} mm makes too many passes: set a wider one"));
        }
        let dir = t.json.get("surface_dir").and_then(|v| v.as_str()).unwrap_or("auto");
        let along_x = match dir {
            "x" => true,
            "y" => false,
            _ => bw >= bh,
        };
        let s = cam::Surface {
            lo,
            hi,
            radius: tool.radius(),
            stepover,
            along_x,
            zigzag: t.json.get("surface_pattern").and_then(|v| v.as_str()) != Some("oneway"),
            turn_off: t.json.get("surface_turn").and_then(|v| v.as_str()) != Some("edge"),
            over: t.num("overshoot").unwrap_or(2.0).clamp(0.0, 50.0),
            start,
            levels,
            feeds: f,
        };
        self.w.use_tool(&tool, f.rpm);
        let plan = cam::surface(&mut self.w, &s);
        Ok(format!(
            "{} along {}, {:.2} mm wide each, {}, {start:.2}-{end:.2} mm deep in {}; the bit's center runs {:.1} mm past each end and its edge hangs {:.1} mm off the {} side",
            counted(plan.passes, "pass"),
            if along_x { "X" } else { "Y" },
            plan.cut_width,
            if s.zigzag { "back and forth" } else { "one way" },
            counted(s.levels.len(), "level"),
            plan.end_run + if s.zigzag && plan.passes > 1 { plan.cut_width / 2.0 } else { 0.0 },
            plan.side_hang,
            if along_x { "front" } else { "left" },
        ))
    }
}

fn tool_num(t: &Toolpath, key: &str) -> Option<f64> {
    t.json.get("tool").and_then(|v| c2d::num(v, key))
}

/// Nothing on a router is this far from the stock (mm).
const FAR_MM: f64 = 100_000.0;

/// Write the G-code for every enabled toolpath of a project.
pub fn generate(p: &Project, file_name: &str) -> Output {
    let mut warnings = p.warnings.clone();
    // A shape kilometres away (a damaged file) would hang the maths, so it is left out.
    let near = |e: &c2d::Element| e.polys.iter().flat_map(|q| &q.pts).chain(&e.tabs).all(|q| q[0].abs() < FAR_MM && q[1].abs() < FAR_MM);
    let kept;
    let p = if p.elements.iter().all(near) {
        p
    } else {
        kept = Project { elements: p.elements.iter().filter(|e| near(e)).cloned().collect(), ..p.clone() };
        warnings.push(format!("{} left out, more than {:.0} m from the stock.", counted(p.elements.len() - kept.elements.len(), "shape"), FAR_MM / 1000.0));
        &kept
    };
    let [zx, zy, zz] = design_zero(p);
    if zx != 0.0 || zy != 0.0 || zz != 0.0 {
        warnings.push(format!(
            "The design's zero isn't the default lower-left corner on top of the stock (X {:.2}, Y {:.2}, Z {}). RouterCraft moved zero to match; check it in the 3D view before cutting.",
            p.zero_x,
            p.zero_y,
            if zz != 0.0 { "bottom" } else { "top" }
        ));
    }
    let shift = zero_shift(p);
    let mut ctx = Ctx { p, w: gcode::Writer::new(safe_height(p), shift), warnings: vec![] };
    ctx.w.taken = p.toolpaths.iter().flat_map(|t| [t.tool("tool").number, t.tool("tool_pocket").number]).collect();
    ctx.w.comment(&format!("{file_name}: toolpaths made by RouterCraft's own CAM"));
    ctx.w.comment(&format!("Stock {:.2} x {:.2} x {:.2} mm, {}", p.width, p.height, p.thickness, if p.material.is_empty() { "material not set".into() } else { p.material.clone() }));
    if p.at.iter().any(|v| v.abs() > 1e-6) {
        ctx.w.comment(&format!("Stock placed by measuring: lower-left corner at X{:.3} Y{:.3}, top at Z{:.3}", p.at[0], p.at[1], p.at[2]));
    } else {
        ctx.w.comment("Zero: X/Y lower-left corner, Z top of stock");
    }
    // Carbide Create's stock comments, so the Run page picks up this job's stock box
    // (work coordinates, after any zero shift).
    ctx.w.comment(&format!("stockMin:{:.3}mm, {:.3}mm, {:.3}mm", shift[0], shift[1], shift[2] - p.thickness));
    ctx.w.comment(&format!("stockMax:{:.3}mm, {:.3}mm, {:.3}mm", p.width + shift[0], p.height + shift[1], shift[2]));
    ctx.w.line("G90 G94 G17 G21");
    ctx.w.top();

    let mut reports = vec![];
    for t in &p.toolpaths {
        let tool = t.tool("tool");
        let mut rep = ToolpathReport { name: t.name.clone(), kind: kind_label(&t.kind).to_string(), tool: tool.describe(), status: String::new(), note: String::new() };
        if !t.enabled {
            rep.status = "off".into();
            rep.note = "turned off".into();
            reports.push(rep);
            continue;
        }
        // Surfacing works on the whole stock when no shapes are picked.
        if p.shapes_for(t).is_empty() && t.kind != "surface" {
            rep.status = "skipped".into();
            rep.note = "no shapes selected".into();
            reports.push(rep);
            continue;
        }
        let before = ctx.w.text.len();
        let (tool_before, rpm_before) = (ctx.w.tool.clone(), ctx.w.rpm);
        ctx.w.lowest = 0.0;
        geom::take_offset_trouble();
        ctx.w.comment(&format!("Toolpath: {} [{}]", t.name, kind_label(&t.kind)));
        let res = match t.kind.as_str() {
            "contour" | "contour_toolpath" => ctx.contour(t),
            "cutout" | "cutout_toolpath" => ctx.cutout(t),
            "pocket" | "pocket_toolpath" => ctx.pocket(t),
            "vcarve" | "vcarve_toolpath" | "advanced_vcarve" | "advanced_vcarve_toolpath" => ctx.vcarve(t),
            "drill" | "drill_toolpath" => ctx.drill(t),
            "surface" => ctx.surface(t),
            other => Err(format!("RouterCraft can't make \"{other}\" toolpaths yet")),
        };
        match res {
            Ok(note) => {
                rep.status = "made".into();
                rep.note = note;
                // A little past the bottom is how a part comes free. More is the table (or the
                // vise, or the clamp) under it. A drill's point needs some extra.
                let past = -ctx.w.lowest - p.thickness;
                if p.thickness > 0.0 && past > if rep.kind == "drill" { 5.0 } else { 1.5 } {
                    ctx.warnings.push(format!("{}: cuts {past:.2} mm ({:.3} in) below the bottom of the stock, into whatever is under it. Check the depth and the stock thickness.", t.name, past / 25.4));
                }
                if geom::take_offset_trouble() > 0 {
                    ctx.warnings.push(format!("{}: RouterCraft couldn't confirm part of this toolpath's offset from the outline (shapes that overlap, or a very tight curve). Look closely at the preview before cutting.", t.name));
                }
            }
            Err(e) => {
                ctx.w.text.truncate(before);
                // Whatever it wrote is gone, a tool change included: nothing is known any more.
                ctx.w.forget(tool_before, rpm_before);
                rep.status = if e.contains("can't make") { "skipped".into() } else { "failed".into() };
                rep.note = e;
            }
        }
        reports.push(rep);
    }
    ctx.w.retract();
    ctx.w.line("M5");
    ctx.w.line("G53 G0 Z-5");
    ctx.w.line("M2");
    warnings.append(&mut ctx.w.notes);
    warnings.extend(ctx.warnings);
    let made = reports.iter().filter(|r| r.status == "made").count();
    if made == 0 {
        warnings.push("No toolpaths were made from this file.".into());
    }
    let mut head = String::new();
    for r in &reports {
        head.push_str(&format!("({})\n", gcode::comment_text(&format!("{}: {} {} - {}", r.name, r.kind, r.status, r.note.replace(['(', ')'], "")))));
    }
    for wn in &warnings {
        head.push_str(&format!("(Note: {})\n", gcode::comment_text(&wn.replace(['(', ')'], ""))));
    }
    let bits = ctx.w.bits();
    Output { gcode: format!("{head}{}", ctx.w.text), toolpaths: reports, warnings, bits }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_come_with_the_right_word() {
        assert_eq!(counted(1, "pass"), "1 pass");
        assert_eq!(counted(2, "pass"), "2 passes");
        assert_eq!(counted(0, "3D mesh"), "0 3D meshes");
        assert_eq!(counted(3, "toolpath"), "3 toolpaths");
        assert!(open_lines(1).starts_with("1 line doesn't close into a loop. It can"));
        assert!(open_lines(4).starts_with("4 lines don't close into a loop. They can"));
    }
}
