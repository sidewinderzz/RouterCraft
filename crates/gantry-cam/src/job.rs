//! RouterCraft's own CAM job: shapes plus the toolpaths ("ops") set up on them in the CAM tab.
//!
//! A job can start from a DXF, an SVG or a Carbide Create .c2d. Ops are stored with the same
//! JSON keys Carbide Create uses for its toolpaths (`start_depth`, `end_depth`, `stepdown`,
//! `stepover`, `stock_to_leave`, `ofset_dir`, `speeds`, `tool`...), so a .c2d's own toolpaths
//! show up as ops that can be changed, and both go through the same toolpath maths
//! ([`crate::generate`]).
//!
//! Units are mm throughout, Y up, X/Y zero at the stock's lower-left corner, Z zero on top.

use crate::c2d::{Element, Project, Toolpath};
use crate::geom::{Poly, P};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ShapePoly {
    pub pts: Vec<P>,
    pub closed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Shape {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub layer: String,
    pub polys: Vec<ShapePoly>,
    /// Tab positions on the outline (mm).
    #[serde(default)]
    pub tabs: Vec<P>,
    /// Anything the CAM page keeps on a shape (the drawing it came from, such as a rectangle's
    /// size or a path's curve handles). Kept as-is so a saved job reopens the same.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Stock {
    pub width: f64,
    pub height: f64,
    pub thickness: f64,
    /// Where the stock's lower-left corner and top are in work coordinates. All zero (the
    /// usual case, and what the CAM page draws): X0 Y0 on that corner, Z0 on top.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub x: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub y: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub z: f64,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub name: String,
    /// "dxf", "svg", "c2d" or "gantry".
    pub source: String,
    pub stock: Stock,
    #[serde(default)]
    pub material: String,
    /// Height above the stock top for every move between cuts (mm). Shown big in the CAM tab.
    pub retract: f64,
    pub shapes: Vec<Shape>,
    /// Toolpaths, in cutting order. Carbide Create keys, plus `id`, `type`, `name`, `enabled`
    /// and `shapes` (shape ids).
    pub ops: Vec<Value>,
    #[serde(default)]
    pub notes: Vec<String>,
    /// CAM page settings saved with the job (grid size, view...). Kept as-is.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

/// Retract heights below this get a warning (not a block: the user may know better).
pub const LOW_RETRACT_MM: f64 = 3.0;

impl Job {
    pub fn bbox(&self) -> Option<(P, P)> {
        let mut lo = [f64::MAX; 2];
        let mut hi = [f64::MIN; 2];
        for s in &self.shapes {
            for p in &s.polys {
                for q in &p.pts {
                    lo = [lo[0].min(q[0]), lo[1].min(q[1])];
                    hi = [hi[0].max(q[0]), hi[1].max(q[1])];
                }
            }
        }
        (lo[0] <= hi[0]).then_some((lo, hi))
    }

    /// A new job from loose shapes (DXF/SVG): moved so the drawing's lower-left corner is at
    /// X0 Y0, with the stock the size of the drawing.
    pub fn from_shapes(name: &str, source: &str, mut shapes: Vec<Shape>, notes: Vec<String>) -> Result<Job, String> {
        shapes.retain(|s| !s.polys.is_empty());
        if shapes.is_empty() {
            return Err(format!("{name}: no lines or shapes RouterCraft can use were found."));
        }
        let mut j = Job {
            name: name.to_string(),
            source: source.into(),
            stock: Stock { width: 0.0, height: 0.0, thickness: 19.05, x: 0.0, y: 0.0, z: 0.0 },
            material: String::new(),
            retract: 6.35,
            shapes,
            ops: vec![],
            notes,
            extra: Default::default(),
        };
        let (lo, hi) = j.bbox().unwrap();
        for s in &mut j.shapes {
            for p in &mut s.polys {
                for q in &mut p.pts {
                    q[0] -= lo[0];
                    q[1] -= lo[1];
                }
            }
        }
        j.stock.width = ((hi[0] - lo[0]) * 1000.0).round() / 1000.0;
        j.stock.height = ((hi[1] - lo[1]) * 1000.0).round() / 1000.0;
        Ok(j)
    }

    /// Fills in what a job from a file may lack, so the CAM page can count on it: every shape and
    /// toolpath has an id nothing else has, and every toolpath a name, a tick, its shapes and
    /// its feeds. What can't be a toolpath at all is left out.
    pub fn tidy(mut self) -> Job {
        let mut ids = std::collections::HashSet::new();
        let mut own = |id: &str, pre: &str| {
            let mut id = id.to_string();
            let mut n = 1;
            while id.is_empty() || !ids.insert(id.clone()) {
                id = format!("{pre}{n}");
                n += 1;
            }
            id
        };
        for s in &mut self.shapes {
            s.id = own(&s.id, "shape");
        }
        self.ops.retain(Value::is_object);
        for (i, op) in self.ops.iter_mut().enumerate() {
            let o = op.as_object_mut().unwrap();
            let text = |o: &serde_json::Map<String, Value>, k: &str| o.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let id = own(&text(o, "id"), "op");
            let kind = text(o, "type");
            let name = Some(text(o, "name")).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| format!("Toolpath {}", i + 1));
            let shapes: Vec<Value> = o.get("shapes").and_then(Value::as_array).into_iter().flatten().filter(|v| v.is_string()).cloned().collect();
            let on = o.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let feed = |k: &str| o.get("speeds").and_then(|s| s.get(k)).and_then(Value::as_f64).unwrap_or(0.0);
            let feeds = json!({ "feedrate": feed("feedrate"), "plungerate": feed("plungerate"), "rpm": feed("rpm") });
            for (k, v) in [("id", json!(id)), ("type", json!(kind)), ("name", json!(name)), ("shapes", json!(shapes)), ("enabled", json!(on))] {
                o.insert(k.into(), v);
            }
            match o.get_mut("speeds").and_then(Value::as_object_mut) {
                Some(s) => s.extend(feeds.as_object().unwrap().clone()),
                None => {
                    o.insert("speeds".into(), feeds);
                }
            }
            if !o.get("tool").is_some_and(Value::is_object) {
                o.remove("tool");
            }
        }
        if self.extra.get("sketch").is_some_and(|s| !whole_sketch(s)) {
            self.extra.remove("sketch");
            for s in &mut self.shapes {
                s.extra.remove("sk");
            }
            self.notes.push("The job's sketch couldn't be read, so its shapes are plain outlines now.".into());
        }
        self
    }

    /// A .c2d design with its toolpaths as editable ops.
    pub fn from_c2d(path: &Path) -> Result<Job, String> {
        let p = Project::open(path)?;
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let shapes: Vec<Shape> = p
            .elements
            .iter()
            .enumerate()
            .map(|(i, e)| Shape {
                id: e.id.clone(),
                name: format!("{} {}", e.geometry, i + 1),
                layer: e.layer_name.clone(),
                polys: e.polys.iter().map(|q| ShapePoly { pts: q.pts.clone(), closed: q.closed }).collect(),
                tabs: e.tabs.clone(),
                extra: Default::default(),
            })
            .collect();
        let ops = p
            .toolpaths
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let mut v = t.json.clone();
                let ids: Vec<String> = p.shapes_for(t).iter().map(|e| e.id.clone()).collect();
                let o = v.as_object_mut().unwrap();
                o.insert("id".into(), json!(format!("op{}", i + 1)));
                o.insert("type".into(), json!(t.kind));
                o.insert("name".into(), json!(t.name));
                o.insert("enabled".into(), json!(t.enabled));
                o.insert("shapes".into(), json!(ids));
                o.remove("elements");
                o.remove("toolpath_layers");
                v
            })
            .collect();
        let mut notes = p.warnings.clone();
        let zx = if p.zero_x.abs() <= 1.0 { p.zero_x * p.width } else { p.zero_x };
        let zy = if p.zero_y.abs() <= 1.0 { p.zero_y * p.height } else { p.zero_y };
        if zx != 0.0 || zy != 0.0 || p.zero_z.abs() > 1e-9 {
            notes.push("The design's zero isn't the lower-left corner on top of the stock. The CAM tab always uses lower-left, top.".into());
        }
        Ok(Job {
            name,
            source: "c2d".into(),
            stock: Stock { width: p.width, height: p.height, thickness: p.thickness, x: 0.0, y: 0.0, z: 0.0 },
            material: p.material.clone(),
            retract: p.retract,
            shapes,
            ops,
            notes,
            extra: Default::default(),
        })
    }

    /// The job as a Carbide-style project, so [`crate::generate`] can make its G-code.
    pub fn to_project(&self) -> Project {
        let elements: Vec<Element> = self
            .shapes
            .iter()
            .map(|s| Element {
                id: s.id.clone(),
                geometry: "path".into(),
                layer_name: s.layer.clone(),
                layer_uuid: String::new(),
                polys: s.polys.iter().map(|q| Poly { pts: q.pts.clone(), closed: q.closed }).collect(),
                tabs: s.tabs.clone(),
            })
            .collect();
        let mut toolpaths = vec![];
        for (i, o) in self.ops.iter().enumerate() {
            let ids: Vec<String> = o.get("shapes").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
            toolpaths.push(Toolpath {
                kind: o.get("type").and_then(Value::as_str).unwrap_or("").to_string(),
                name: o.get("name").and_then(Value::as_str).map(String::from).unwrap_or_else(|| format!("Toolpath {}", i + 1)),
                enabled: o.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                group: String::new(),
                elements: ids,
                json: o.clone(),
            });
        }
        Project {
            width: self.stock.width,
            height: self.stock.height,
            thickness: self.stock.thickness,
            retract: self.retract,
            zero_x: 0.0,
            zero_y: 0.0,
            zero_z: 0.0,
            at: [self.stock.x, self.stock.y, self.stock.z],
            material: self.material.clone(),
            build: String::new(),
            elements,
            toolpaths,
            warnings: vec![],
        }
    }
}

/// Is this a sketch the CAM page can solve and draw: points with places, and curves and
/// constraints between points that are there? (ui/src/cam/sketch/core.ts has the types.)
fn whole_sketch(s: &Value) -> bool {
    let list = |k: &str| s.get(k).and_then(Value::as_array);
    let (Some(points), Some(ents), Some(cons)) = (list("points"), list("ents"), list("cons")) else { return false };
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(String::from);
    let number = |v: &Value, k: &str| v.get(k).is_some_and(Value::is_number);
    let known: std::collections::HashSet<String> = points.iter().filter(|p| number(p, "x") && number(p, "y")).filter_map(|p| text(p, "id")).collect();
    let point = |v: &Value, k: &str| text(v, k).is_some_and(|id| known.contains(&id));
    known.len() == points.len()
        && ents.iter().all(|e| {
            text(e, "id").is_some()
                && match text(e, "kind").as_deref() {
                    Some("line") => point(e, "a") && point(e, "b"),
                    Some("circle") => point(e, "c") && number(e, "r"),
                    Some("arc") => point(e, "c") && point(e, "a") && point(e, "b"),
                    Some("spline") => e.get("pts").and_then(Value::as_array).is_some_and(|l| l.len() >= 2 && l.iter().all(|p| p.as_str().is_some_and(|id| known.contains(id)))),
                    Some("point") => point(e, "p"),
                    _ => false,
                }
        })
        && cons.iter().all(|c| {
            text(c, "id").is_some() && text(c, "kind").is_some() && ["p", "e"].iter().all(|k| c.get(*k).is_none_or(|v| v.as_array().is_some_and(|l| l.iter().all(Value::is_string)))) && c.get("v").is_none_or(Value::is_number)
        })
}

/// Open a drawing or design as a CAM job, by file extension.
pub fn open(path: &Path) -> Result<Job, String> {
    open_with(path, None)
}

/// [`open`], with the side of a STEP part that faces up ("+z", "-y", …; `None` picks it).
pub fn open_with(path: &Path, up: Option<&str>) -> Result<Job, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if name.to_lowercase().ends_with(".c2d") {
        return Job::from_c2d(path);
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Couldn't read {name}: {e}"))?;
    read(&name, &bytes, up)
}

/// The same from the file's contents. Not a .c2d: that is a database, which has to be a file.
pub fn read(name: &str, bytes: &[u8], up: Option<&str>) -> Result<Job, String> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "dxf" => {
            let (shapes, notes) = crate::dxf::read(&String::from_utf8_lossy(bytes))?;
            Job::from_shapes(name, "dxf", shapes, notes)
        }
        "svg" => {
            let (shapes, notes) = crate::svg::read(bytes)?;
            Job::from_shapes(name, "svg", shapes, notes)
        }
        "step" | "stp" => {
            let part = crate::step::read(&String::from_utf8_lossy(bytes), up).map_err(|e| format!("{name}: {e}"))?;
            let mut j = Job::from_shapes(name, "step", part.shapes, part.notes)?;
            // The part's own height is the thinnest stock it can come out of.
            if part.size[2] > 0.01 {
                j.stock.thickness = (part.size[2] * 1000.0).round() / 1000.0;
            }
            j.extra.insert("step".into(), serde_json::json!({ "up": part.up, "size": part.size }));
            Ok(j)
        }
        "gcam" | "json" => serde_json::from_slice::<Job>(bytes).map(Job::tidy).map_err(|e| format!("{name} isn't a RouterCraft CAM job: {e}")),
        _ => Err(format!("{name}: RouterCraft's CAM opens DXF, SVG, STEP and Carbide Create (.c2d) files.")),
    }
}

/// Make the G-code for a job, then check it: every sideways rapid must be at or above the
/// retract height.
pub fn generate(job: &Job) -> Result<crate::Output, String> {
    if !(job.stock.thickness > 0.0) {
        return Err("Set the stock thickness first.".into());
    }
    if !(job.retract > 0.0) {
        return Err("The retract height must be above the stock (more than 0).".into());
    }
    let p = job.to_project();
    let mut out = crate::generate(&p, &job.name);
    // The CAM page asks about a low retract once: a yes to this very height isn't asked again.
    let agreed = job.extra.get("retract_ok").and_then(Value::as_f64) == Some(job.retract);
    if job.retract < LOW_RETRACT_MM && !agreed {
        out.warnings.insert(0, format!("Retract is only {:.2} mm ({:.3} in) above the stock. Clamps or screws taller than that will be hit.", job.retract, job.retract / 25.4));
    }
    // A measured board's top can be above or below Z0; the retract height goes with it.
    check_rapids(&out.gcode, job.retract + job.stock.z)?;
    Ok(out)
}

/// The last look at a finished file: an error when anything moves sideways at rapid speed below
/// the retract height.
pub fn check_rapids(gcode: &str, retract: f64) -> Result<(), String> {
    match low_rapid(gcode, retract) {
        Some(bad) => Err(format!("Safety check failed: line {} moves sideways at rapid speed below the retract height ({bad}). Nothing was loaded.", bad.split(':').next().unwrap_or("?"))),
        None => Ok(()),
    }
}

/// First G0 with X or Y while Z is under `retract` (allowing for rounding), as "line: text".
pub fn low_rapid(gcode: &str, retract: f64) -> Option<String> {
    let mut z: Option<f64> = None;
    let mut modal = -1;
    for (i, raw) in gcode.lines().enumerate() {
        let line = raw.split('(').next().unwrap_or("").trim().to_uppercase();
        if line.is_empty() {
            continue;
        }
        let mut has_xy = false;
        let mut newz = None;
        let mut g53 = false;
        let mut k = 0;
        let b = line.as_bytes();
        while k < b.len() {
            let c = b[k] as char;
            k += 1;
            let st = k;
            while k < b.len() && (b[k] as char == '.' || b[k] as char == '-' || (b[k] as char).is_ascii_digit()) {
                k += 1;
            }
            let v: f64 = line[st..k].parse().unwrap_or(f64::NAN);
            match c {
                'G' if v == 53.0 => g53 = true,
                'G' if v == 0.0 || v == 1.0 || v == 2.0 || v == 3.0 => modal = v as i32,
                'X' | 'Y' => has_xy = true,
                'Z' => newz = Some(v),
                _ => {}
            }
        }
        if g53 {
            // A machine-coordinate lift to the top of travel is as high as Z goes: moving
            // sideways from there is the safe way to start (and the only one, when the program
            // can't know where the spindle is). Any other G53 move leaves the height unknown.
            z = match newz {
                Some(nz) if nz >= -10.0 => Some(f64::INFINITY),
                _ => None,
            };
            continue;
        }
        if let Some(nz) = newz {
            z = Some(nz);
        }
        if modal == 0 && has_xy {
            match z {
                Some(zz) if zz < retract - 0.01 => return Some(format!("{}: {raw} at Z{zz}", i + 1)),
                None => return Some(format!("{}: {raw} before any Z height was set", i + 1)),
                _ => {}
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(id: &str, x: f64, y: f64, s: f64) -> Shape {
        Shape { id: id.into(), name: id.into(), layer: String::new(), polys: vec![ShapePoly { pts: vec![[x, y], [x + s, y], [x + s, y + s], [x, y + s]], closed: true }], tabs: vec![], extra: Default::default() }
    }

    fn tool201() -> Value {
        json!({"number": 201, "name": "#201", "diameter": 6.35, "type": 0, "angle": 0})
    }

    /// A job file that something else wrote, or that was edited by hand.
    #[test]
    fn a_job_file_with_holes_in_it_opens() {
        let sq = json!({ "pts": [[0, 0], [10, 0], [10, 10]], "closed": true });
        let file = json!({
            "name": "x", "source": "gantry", "stock": { "width": 100, "height": 50, "thickness": 10 }, "retract": 5,
            "shapes": [{ "id": "a", "name": "A", "polys": [sq] }, { "id": "a", "name": "B", "polys": [sq], "sk": ["l1"] }, { "id": "", "name": "C", "polys": [] }],
            "ops": [null, 3, {}, { "id": "a", "type": "pocket", "shapes": ["a", 7, null], "speeds": { "feedrate": 900, "extra": 1 }, "tool": 5, "enabled": false }, { "id": "a", "name": " ", "shapes": "a" }],
            "sketch": { "points": [{ "id": "O", "x": 0, "y": 0 }], "ents": [{ "id": "l1", "kind": "line", "a": "O", "b": "gone" }], "cons": [] },
        });
        let j = read("x.gcam", file.to_string().as_bytes(), None).unwrap();
        let ids: Vec<&str> = j.shapes.iter().map(|s| s.id.as_str()).chain(j.ops.iter().map(|o| o["id"].as_str().unwrap())).collect();
        assert_eq!(ids.len(), 6);
        assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), 6, "an id twice: {ids:?}");
        assert_eq!(j.ops[1], json!({ "id": ids[4], "type": "pocket", "name": "Toolpath 2", "enabled": false, "shapes": ["a"], "speeds": { "feedrate": 900.0, "plungerate": 0.0, "rpm": 0.0, "extra": 1 } }));
        assert_eq!((j.ops[2]["name"].as_str(), j.ops[2]["shapes"].clone()), (Some("Toolpath 3"), json!([])));
        assert!(!j.extra.contains_key("sketch") && j.shapes.iter().all(|s| !s.extra.contains_key("sk")) && j.notes.len() == 1);
        // A good one comes through as it was.
        let mut good = serde_json::to_value(&j).unwrap();
        good["sketch"] = json!({ "points": [{ "id": "O", "x": 0, "y": 0, "fixed": true }, { "id": "p", "x": 5, "y": 1.5 }], "ents": [{ "id": "l1", "kind": "line", "a": "O", "b": "p" }], "cons": [{ "id": "c", "kind": "dx", "p": ["O", "p"], "v": 5 }] });
        let again = read("x.gcam", good.to_string().as_bytes(), None).unwrap();
        assert_eq!(serde_json::to_value(&again).unwrap(), good);
        // Not a job at all.
        for no in ["", "[]", "{}", "G0 X0", r#"{"name":"x"}"#] {
            assert!(read("x.gcam", no.as_bytes(), None).unwrap_err().contains("isn't a RouterCraft CAM job"), "{no}");
        }
    }

    #[test]
    fn contour_pocket_drill_all_retract_safely() {
        let mut j = Job::from_shapes("t.dxf", "dxf", vec![square("a", 10.0, 10.0, 50.0), square("b", 80.0, 10.0, 30.0)], vec![]).unwrap();
        j.stock.thickness = 12.0;
        j.retract = 5.0;
        let sp = json!({"feedrate": 1905, "plungerate": 381, "rpm": 18000});
        j.ops.push(json!({"id": "1", "type": "pocket", "name": "P", "enabled": true, "shapes": ["b"], "tool": tool201(), "speeds": sp, "start_depth": 0, "end_depth": 4, "stepdown": 1.5, "stepover": 3.0, "stock_to_leave": 0.5}));
        j.ops.push(json!({"id": "2", "type": "contour", "name": "C", "enabled": true, "shapes": ["a"], "tool": tool201(), "speeds": sp, "start_depth": 0, "end_depth": 12.5, "stepdown": 1.5, "ofset_dir": -1, "finish_allowance": 0.5, "tab_count": 4, "tab_height": 3, "tab_width": 8}));
        j.ops.push(json!({"id": "3", "type": "drill", "name": "D", "enabled": true, "shapes": ["b"], "tool": tool201(), "speeds": sp, "start_depth": 0, "end_depth": 5, "stepdown": 2}));
        let out = generate(&j).unwrap();
        assert!(out.toolpaths.iter().all(|t| t.status == "made"), "{:?}", out.toolpaths);
        assert!(low_rapid(&out.gcode, 5.0).is_none());
        assert!(out.toolpaths[1].note.contains("finish"), "{}", out.toolpaths[1].note);
        // Outside contour of a 50 mm square, 6.35 mm bit: rough 0.5 mm out, then the finish pass.
        assert!(out.gcode.contains("X-3.675") && out.gcode.contains("X-3.175"));
        // Tabs: 3 mm tall, standing on the bottom of the 12 mm stock (the cut goes 0.5 mm past
        // it), so the bit lifts to 9 mm over them.
        assert!(out.gcode.contains("Z-9\n") && !out.gcode.contains("Z-9.5"));
    }

    /// Each run of cutting moves between rapids, as (signed area, min X, min Y). Positive area =
    /// counter-clockwise seen from above.
    fn cut_loops(g: &str) -> Vec<(f64, f64, f64)> {
        let mut out = vec![];
        let mut run: Vec<[f64; 2]> = vec![];
        let (mut x, mut y, mut mode) = (0.0, 0.0, 0);
        let mut flush = |run: &mut Vec<[f64; 2]>| {
            if run.len() > 3 {
                let a: f64 = (0..run.len()).map(|i| { let (p, q) = (run[i], run[(i + 1) % run.len()]); p[0] * q[1] - q[0] * p[1] }).sum::<f64>() / 2.0;
                let mx = run.iter().map(|p| p[0]).fold(f64::MAX, f64::min);
                let my = run.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
                out.push((a, mx, my));
            }
            run.clear();
        };
        for line in g.lines() {
            let l = line.split('(').next().unwrap_or("").to_uppercase();
            // Words can run together ("G3X0Y-3.675I3.5").
            let words: Vec<(char, f64)> = {
                let b: Vec<char> = l.chars().filter(|c| !c.is_whitespace()).collect();
                let mut v = vec![];
                let mut i = 0;
                while i < b.len() {
                    if b[i].is_ascii_alphabetic() {
                        let mut j = i + 1;
                        while j < b.len() && (b[j].is_ascii_digit() || b[j] == '.' || b[j] == '-') {
                            j += 1;
                        }
                        if let Ok(n) = b[i + 1..j].iter().collect::<String>().parse::<f64>() {
                            v.push((b[i], n));
                        }
                        i = j;
                    } else {
                        i += 1;
                    }
                }
                v
            };
            let word = |c: char| words.iter().find(|w| w.0 == c).map(|w| w.1);
            if let Some(gc) = word('G') {
                if gc == 0.0 || gc == 1.0 || gc == 2.0 || gc == 3.0 {
                    mode = gc as i32;
                }
            }
            let (nx, ny) = (word('X').unwrap_or(x), word('Y').unwrap_or(y));
            if mode == 0 {
                flush(&mut run);
            } else if nx != x || ny != y {
                if run.is_empty() {
                    run.push([x, y]);
                }
                run.push([nx, ny]);
            }
            x = nx;
            y = ny;
        }
        flush(&mut run);
        out
    }

    fn one_op(op: Value, shape: Shape) -> String {
        let mut j = Job::from_shapes("t.dxf", "dxf", vec![shape], vec![]).unwrap();
        j.stock.thickness = 12.0;
        j.ops.push(op);
        let out = generate(&j).unwrap();
        assert!(out.toolpaths.iter().all(|t| t.status == "made"), "{:?}", out.toolpaths);
        out.gcode
    }

    #[test]
    fn rough_is_conventional_and_finish_is_climb_by_default() {
        let sp = json!({"feedrate": 1905, "plungerate": 381, "rpm": 18000});
        // Climb with a clockwise spindle keeps the finished wall on the RIGHT of travel:
        // outside a part = clockwise, inside a hole = counter-clockwise. Conventional is the
        // opposite.
        for (dir, rough_ccw) in [(-1, true), (1, false)] {
            let g = one_op(json!({"id": "1", "type": "contour", "name": "C", "enabled": true, "shapes": ["a"], "tool": tool201(), "speeds": sp, "start_depth": 0, "end_depth": 3, "stepdown": 3, "ofset_dir": dir, "finish_allowance": 0.5, "tab_count": 0}), square("a", 0.0, 0.0, 50.0));
            let loops = cut_loops(&g);
            let (rough_x, fin_x) = if dir < 0 { (-3.675, -3.175) } else { (3.675, 3.175) };
            // Roughing first, then the finish pass. The finish pass comes in from the roughed
            // slot on one side, so on that one side its run reaches out to the roughing line.
            let (rough, fin) = (&loops[0], loops.last().unwrap());
            assert!((rough.1 - rough_x).abs() < 0.01, "contour {dir}: rough {rough:?}");
            assert!((fin.1 - fin_x).abs() < 0.01 || (fin.2 - fin_x).abs() < 0.01, "contour {dir}: finish {fin:?}");
            assert_eq!(rough.0 > 0.0, rough_ccw, "contour {dir}: rough {rough:?}");
            assert_eq!(fin.0 > 0.0, !rough_ccw, "contour {dir}: finish {fin:?}");
        }
        // Pocket: rings conventional (clockwise inside the pocket), finish wall climb.
        let g = one_op(json!({"id": "1", "type": "pocket", "name": "P", "enabled": true, "shapes": ["a"], "tool": tool201(), "speeds": sp, "start_depth": 0, "end_depth": 3, "stepdown": 3, "stepover": 2.5, "stock_to_leave": 0.5}), square("a", 0.0, 0.0, 50.0));
        let loops = cut_loops(&g);
        assert!(loops.iter().filter(|l| (l.1 - 3.675).abs() < 0.01).all(|l| l.0 < 0.0), "{loops:?}");
        let fin = loops.iter().find(|l| (l.1 - 3.175).abs() < 0.01).expect("pocket finish");
        assert!(fin.0 > 0.0, "pocket finish {fin:?}");
    }

    #[test]
    fn cut_direction_can_be_flipped() {
        let sp = json!({"feedrate": 1905, "plungerate": 381, "rpm": 18000});
        let g = one_op(json!({"id": "1", "type": "contour", "name": "C", "enabled": true, "shapes": ["a"], "tool": tool201(), "speeds": sp, "start_depth": 0, "end_depth": 3, "stepdown": 3, "ofset_dir": -1, "finish_allowance": 0.5, "tab_count": 0, "climb": true, "finish_climb": false}), square("a", 0.0, 0.0, 50.0));
        let loops = cut_loops(&g);
        assert_eq!(loops.len(), 2, "{loops:?}");
        assert!((loops[0].1 + 3.675).abs() < 0.01 && loops[0].0 < 0.0, "{loops:?}");
        assert!(loops[1].0 > 0.0, "{loops:?}");
    }

    /// Every cutting move as (x, y, z, feed, g) after it, from a program with modal words.
    fn moves(g: &str) -> Vec<(f64, f64, f64, f64, i32)> {
        let (mut x, mut y, mut z, mut f, mut mode) = (0.0, 0.0, 100.0, 0.0, 0);
        let mut out = vec![];
        for line in g.lines() {
            let l = line.split('(').next().unwrap_or("").to_uppercase();
            if l.contains("G53") {
                z = 100.0;
                continue;
            }
            let b: Vec<char> = l.chars().filter(|c| !c.is_whitespace()).collect();
            let mut i = 0;
            let mut moved = false;
            while i < b.len() {
                let c = b[i];
                let mut j = i + 1;
                while j < b.len() && (b[j].is_ascii_digit() || b[j] == '.' || b[j] == '-') {
                    j += 1;
                }
                if let Ok(n) = b[i + 1..j].iter().collect::<String>().parse::<f64>() {
                    match c {
                        'G' if n <= 3.0 => mode = n as i32,
                        'X' => { x = n; moved = true }
                        'Y' => { y = n; moved = true }
                        'Z' => { z = n; moved = true }
                        'F' => f = n,
                        _ => {}
                    }
                }
                i = j.max(i + 1);
            }
            if moved {
                out.push((x, y, z, f, mode));
            }
        }
        out
    }

    #[test]
    fn steep_ramps_sink_no_faster_than_the_plunge_rate() {
        // A 20 degree ramp at the 1905 mm/min cutting feed went down at 650 mm/min, well over
        // the 381 plunge rate. Now the ramp is fed so it sinks at the plunge rate; a 3 degree
        // ramp is shallow enough to keep the full feed.
        let sp = json!({"feedrate": 1905, "plungerate": 381, "rpm": 18000});
        for (angle, full_feed) in [(20.0, false), (45.0, false), (3.0, true)] {
            let g = one_op(json!({"id": "1", "type": "contour", "name": "C", "enabled": true, "shapes": ["a"], "tool": tool201(), "speeds": sp, "start_depth": 0, "end_depth": 6, "stepdown": 2, "ofset_dir": -1, "tab_count": 0, "enable_ramping": true, "ramp_angle": angle}), square("a", 0.0, 0.0, 80.0));
            let mv = moves(&g);
            let mut ramps = 0;
            for w in mv.windows(2) {
                let (a, b) = (w[0], w[1]);
                let (run, drop) = ((b.0 - a.0).hypot(b.1 - a.1), a.2 - b.2);
                // Straight ramp moves (an arc's length isn't the gap between its ends).
                if b.4 != 1 || drop < 1e-6 || run < 1e-3 || a.2 > 0.01 {
                    continue;
                }
                ramps += 1;
                let sink = b.3 * drop / run.hypot(drop);
                assert!(sink <= 381.5, "{angle} deg ramp sinks at {sink:.0} mm/min (F{})", b.3);
                assert_eq!((b.3 - 1905.0).abs() < 0.5, full_feed, "{angle} deg ramp at F{}", b.3);
            }
            // (A 2 mm long 45 degree ramp can sit wholly on a corner arc, which isn't counted.)
            assert!(ramps >= 3 || angle > 40.0, "{angle}: {ramps} ramp moves");
        }
        assert!((crate::gcode::descent_feed(1905.0, 381.0, 10.0, 0.0) - 1905.0).abs() < 1e-9);
    }

    #[test]
    fn drill_pecks_go_back_down_the_hole_at_rapid() {
        let sp = json!({"feedrate": 1905, "plungerate": 381, "rpm": 18000});
        let g = one_op(json!({"id": "1", "type": "drill", "name": "D", "enabled": true, "shapes": ["a"], "tool": tool201(), "speeds": sp, "start_depth": 0, "end_depth": 9, "stepdown": 3}), square("a", 10.0, 10.0, 6.0));
        // Out of the hole, then a rapid to 1 mm above where the last peck stopped, then feed.
        assert!(g.contains("G1Z0F381\nZ-3\nG0Z1\nZ-2\nG1Z-6\nG0Z1\nZ-5\nG1Z-9\n"), "{g}");
    }

    fn surface_job(op: Value) -> Job {
        let mut j = Job::from_shapes("s.dxf", "dxf", vec![square("a", 0.0, 0.0, 10.0)], vec![]).unwrap();
        j.shapes.clear();
        j.stock = Stock { width: 300.0, height: 200.0, thickness: 19.05, ..Default::default() };
        let mut o = json!({"id": "1", "type": "surface", "name": "Surface", "enabled": true, "shapes": [], "tool": {"number": 45522, "name": "45-522", "diameter": 25.4, "type": 0, "angle": 0}, "speeds": {"feedrate": 3302, "plungerate": 381, "rpm": 18000}, "start_depth": 0, "end_depth": 2.0, "stepdown": 1.27, "stepover": 12.7});
        for (k, v) in op.as_object().unwrap() {
            o[k] = v.clone();
        }
        j.ops.push(o);
        j
    }

    #[test]
    fn surface_covers_the_board_and_turns_round_off_it() {
        let out = generate(&surface_job(json!({}))).unwrap();
        assert_eq!(out.toolpaths[0].status, "made", "{:?}", out.toolpaths);
        assert!(out.toolpaths[0].note.contains("16 pass(es) along X"), "{}", out.toolpaths[0].note);
        let mv = moves(&out.gcode);
        // Long passes along X, at each level.
        let mut rows: Vec<f64> = vec![];
        for w in mv.windows(2) {
            let (a, b) = (w[0], w[1]);
            if b.4 == 1 && (b.0 - a.0).abs() > 100.0 {
                assert!((a.1 - b.1).abs() < 1e-9 && (a.2 - b.2).abs() < 1e-9, "a pass that isn't straight and level");
                assert!((b.3 - 3302.0).abs() < 0.5, "pass at F{}", b.3);
                // Off both ends by the bit's radius and 2 mm more: clear of the wood to turn.
                assert!((a.0.min(b.0) + 14.7).abs() < 1e-6 && (a.0.max(b.0) - 314.7).abs() < 1e-6, "{a:?} {b:?}");
                if (b.2 + 1.27).abs() < 1e-6 {
                    rows.push(b.1);
                }
            }
        }
        assert_eq!(rows.len(), 16);
        // The first pass takes no more than one stepover (its centre is at most that far in
        // from where the bit would just miss the board), and so does every one after it.
        assert!(rows[0] <= -12.7 + 12.7 + 1e-6, "first pass at Y{}", rows[0]);
        assert!(rows.windows(2).all(|w| w[1] - w[0] > 1.0 && w[1] - w[0] <= 12.7 + 1e-6), "{rows:?}");
        // The last pass's edge reaches 2 mm past the far side.
        assert!((rows[15] + 12.7 - 202.0).abs() < 1e-6, "last pass at Y{}", rows[15]);
        // Every move down is made beside the board, never into the wood.
        for w in mv.windows(2) {
            if w[1].2 < w[0].2 - 1e-9 && w[1].2 < 0.0 {
                assert!(w[1].0 <= -14.7 + 1e-6, "comes down at X{}", w[1].0);
            }
        }
        // Passes are joined by half-circles (one arc each), both ways.
        assert_eq!(out.gcode.matches("G3X").count(), 16);
        assert_eq!(out.gcode.matches("G2X").count(), 14);
        assert!(low_rapid(&out.gcode, 6.35).is_none());
    }

    #[test]
    fn surface_options() {
        // Along Y when asked, or by itself on a board that is longer that way.
        let out = generate(&surface_job(json!({"surface_dir": "y"}))).unwrap();
        assert!(out.toolpaths[0].note.contains("24 pass(es) along Y"), "{}", out.toolpaths[0].note);
        // One way: every pass runs toward +X, with a lift to come back.
        let out = generate(&surface_job(json!({"surface_pattern": "oneway"}))).unwrap();
        let mv = moves(&out.gcode);
        let passes: Vec<_> = mv.windows(2).filter(|w| w[1].4 == 1 && (w[1].0 - w[0].0).abs() > 100.0).collect();
        assert_eq!(passes.len(), 32);
        assert!(passes.iter().all(|w| w[1].0 > w[0].0));
        assert!(!out.gcode.contains("G2X") && !out.gcode.contains("G3X"));
        // Turning at the edge: the bit's centre goes only 2 mm past the board.
        let out = generate(&surface_job(json!({"surface_turn": "edge"}))).unwrap();
        assert!(out.gcode.contains("X-2Y") && out.gcode.contains("X302"), "{}", out.gcode);
        // A light last pass.
        let out = generate(&surface_job(json!({"end_depth": 1.0, "finish_pass": 0.25}))).unwrap();
        assert!(out.gcode.contains("G1Z-0.75F381") && out.gcode.contains("G1Z-1F381"), "{}", out.gcode);
        // Not with a V-bit.
        let out = generate(&surface_job(json!({"tool": {"number": 301, "name": "V", "diameter": 12.7, "type": 2, "angle": 45}}))).unwrap();
        assert_eq!(out.toolpaths[0].status, "failed");
    }

    #[test]
    fn a_measured_stock_moves_the_whole_program() {
        // The board lies 30 mm right, 40 mm back of the work zero and its top is 1.5 mm above
        // Z0: the same passes, moved there, and the stock box in the file says where it is.
        let base = generate(&surface_job(json!({}))).unwrap();
        let mut j = surface_job(json!({}));
        j.stock.x = 30.0;
        j.stock.y = 40.0;
        j.stock.z = 1.5;
        let out = generate(&j).unwrap();
        let (a, b) = (moves(&base.gcode), moves(&out.gcode));
        assert_eq!(a.len(), b.len());
        for (p, q) in a.iter().zip(&b) {
            if p.2 < 50.0 {
                assert!((q.0 - p.0 - 30.0).abs() < 1e-6 && (q.1 - p.1 - 40.0).abs() < 1e-6 && (q.2 - p.2 - 1.5).abs() < 1e-6, "{p:?} {q:?}");
            }
        }
        assert!(out.gcode.contains("(stockMin:30.000mm, 40.000mm, -17.550mm)") && out.gcode.contains("(stockMax:330.000mm, 240.000mm, 1.500mm)"), "{}", &out.gcode[..600]);
        // The retract is above the board's real top, so the safety check still passes.
        assert!(low_rapid(&out.gcode, 6.35 + 1.5).is_none());
        // A top below Z0 (the corners were touched, the zero is somewhere higher): the retract
        // comes down with the board and the job is still made.
        j.stock.z = -0.4;
        let out = generate(&j).unwrap();
        assert!(out.gcode.contains("Z5.95") && low_rapid(&out.gcode, 5.95).is_none());
    }

    #[test]
    fn low_rapid_is_caught() {
        assert!(low_rapid("G0 Z1\nG0 X5 Y5\n", 5.0).is_some());
        assert!(low_rapid("G0 Z6\nG0 X5 Y5\nG1 Z-1 F100\nX10\n", 5.0).is_none());
        // From the top of machine travel, sideways is safe; from an unknown height it isn't.
        assert!(low_rapid("G53 G0 Z-5\nG0 X5\n", 5.0).is_none());
        assert!(low_rapid("G53 G0 Z-60\nG0 X5\n", 5.0).is_some());
        assert!(low_rapid("G0 X5\n", 5.0).is_some());
    }
}

#[cfg(test)]
mod sample_tests {
    /// C2D=/path/to/file.c2d cargo test -p gantry-cam c2d_as_job -- --ignored
    #[test]
    #[ignore]
    fn c2d_as_job_matches_direct() {
        let path = std::path::PathBuf::from(std::env::var("C2D").unwrap());
        let direct = crate::convert(&path, "t.c2d").unwrap();
        let j = super::Job::from_c2d(&path).unwrap();
        let viajob = super::generate(&j).unwrap();
        let strip = |s: &str| s.lines().filter(|l| !l.starts_with('(')).collect::<Vec<_>>().join("\n");
        eprintln!("{} ops; direct {} lines, via job {} lines", j.ops.len(), direct.gcode.lines().count(), viajob.gcode.lines().count());
        for t in &viajob.toolpaths { eprintln!("  {} {} {}", t.name, t.status, t.note); }
        assert_eq!(strip(&direct.gcode), strip(&viajob.gcode));
    }
}

#[cfg(test)]
mod frame_dump {
    use super::*;
    #[test]
    #[ignore]
    fn frame_pocket_dump() {
        let rect = |id: &str, x0: f64, y0: f64, x1: f64, y1: f64| Shape { id: id.into(), name: id.into(), layer: String::new(), polys: vec![ShapePoly { pts: vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], closed: true }], tabs: vec![], extra: Default::default() };
        let band: f64 = std::env::var("BAND").ok().and_then(|s| s.parse().ok()).unwrap_or(38.1);
        let mut j = match std::env::var("DXF") {
            Ok(p) => open(std::path::Path::new(&p)).unwrap(),
            Err(_) => Job::from_shapes("f.dxf", "dxf", vec![rect("o", 0.0, 0.0, 711.2, 508.0), rect("i", band, band, 711.2 - band, 508.0 - band)], vec![]).unwrap(),
        };
        let ids: Vec<String> = j.shapes.iter().map(|s| s.id.clone()).collect();
        j.stock.thickness = 15.875;
        j.ops.push(json!({"id": "1", "type": "pocket", "name": "P", "enabled": true, "shapes": ids, "tool": {"number": 201, "diameter": 6.35, "type": 0}, "speeds": {"feedrate": 1905, "plungerate": 381, "rpm": 18000}, "start_depth": 0, "end_depth": 1.905, "stepdown": 1.524, "stepover": 3.175, "stock_to_leave": 0.508}));
        let out = generate(&j).unwrap();
        eprintln!("{:?}", j.shapes.iter().map(|s| (s.name.clone(), s.polys[0].pts.len(), s.polys[0].closed)).collect::<Vec<_>>());
        std::fs::write(std::env::var("OUT").unwrap(), &out.gcode).unwrap();
    }
}
