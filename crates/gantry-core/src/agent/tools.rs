//! The RouterCraft tools the AI agent can use. The same list is served to a local Claude Code
//! (over the MCP bridge in mcp.rs) and to the API-key backend (as Messages API tools).
//!
//! The agent works on saved CAM jobs (.gcam in the data folder's "cam-jobs"), so everything
//! it makes opens on the CAM page like any other job. It can check a job, load it on the
//! Machine page and write G-code files, but it can never move the machine: there is no jog,
//! zero, probe or Start here on purpose. The user presses Start.
//!
//! Units are mm everywhere, like the CAM job itself; the agent converts inches.

use crate::api::Api;
use crate::camjobs;
use gantry_cam::c2d::Tool;
use gantry_cam::job::{Job, Shape, ShapePoly};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

/// How far a through cut goes into the spoilboard (0.01 in), same as the CAM page.
const OVERCUT_MM: f64 = 0.254;

pub struct ToolOut {
    pub text: String,
    /// A picture for the agent to look at (PNG).
    pub png: Option<Vec<u8>>,
}

impl ToolOut {
    fn json(v: Value) -> ToolOut {
        ToolOut { text: serde_json::to_string_pretty(&v).unwrap(), png: None }
    }
}

fn s(desc: &str) -> Value {
    json!({ "type": "string", "description": desc })
}
fn n(desc: &str) -> Value {
    json!({ "type": "number", "description": desc })
}
fn b(desc: &str) -> Value {
    json!({ "type": "boolean", "description": desc })
}
fn obj(props: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": props, "required": required })
}

/// `[{name, description, input_schema}]`.
pub fn list() -> Vec<Value> {
    let file = s("The job's file name in cam-jobs, as list_jobs or new_job gives it (e.g. \"Oak tray.gcam\").");
    let t = |name: &str, desc: &str, schema: Value| json!({ "name": name, "description": desc, "input_schema": schema });
    vec![
        t("shop_context", "Start here. The shop rules, the machine and how it is set up, the units on the screen, the tool library (bits with T numbers and feeds), materials, the height map, the machine state, the job loaded on the Machine page and recent CAM jobs.", obj(json!({}), &[])),
        t("list_jobs", "Saved CAM jobs, newest first.", obj(json!({}), &[])),
        t("job_summary", "A job's stock, material, retract, shapes (id, name, box, depth) and toolpaths.", obj(json!({ "file": file }), &["file"])),
        t("new_job", "Make an empty CAM job. X0 Y0 is the stock's lower-left corner, Z0 the stock top, mm.", obj(json!({
            "name": s("Job name"), "width": n("Stock X size, mm"), "height": n("Stock Y size, mm"), "thickness": n("Stock thickness, mm"),
            "material": s("Softwood, Hardwood, Plywood, MDF, Plastic or Aluminum (picks the bit feeds)"), "retract": n("Safe height above the stock top, mm (default 6.35)"),
        }), &["name", "width", "height", "thickness"])),
        t("import_drawing", "Open a DXF, SVG, STEP or Carbide Create .c2d file from disk as a new CAM job. The drawing's lower-left goes to X0 Y0; a .c2d keeps its own toolpaths.", obj(json!({
            "path": s("Full path of the file on this PC"), "name": s("Job name (default: the file name)"), "up": s("STEP only: which side is the top, such as +Z"),
        }), &["path"])),
        t("job_update", "Change a job's stock, material, retract or name, or delete shapes or toolpaths.", obj(json!({
            "file": file, "name": s("New job name"), "width": n("Stock X, mm"), "height": n("Stock Y, mm"), "thickness": n("Stock thickness, mm"),
            "material": s("Material"), "retract": n("Retract, mm"),
            "delete_shapes": json!({ "type": "array", "items": { "type": "string" }, "description": "Shape ids to delete" }),
            "delete_toolpaths": json!({ "type": "array", "items": { "type": "string" }, "description": "Toolpath ids to delete" }),
        }), &["file"])),
        t("add_shapes", "Draw shapes into a job. Each item: {kind:\"rect\",x,y,w,h,r?} (x,y = lower-left, r = corner radius), {kind:\"circle\",cx,cy,d}, {kind:\"line\",points:[[x,y],...],closed?}, or {kind:\"text\",text,x,y,height,font?,align?:left|center|right,spacing?} (x,y = left end of the first line's baseline; height = capital height, mm). Optional on any item: name, depth (mm) or through:true. Returns the new shape ids.", obj(json!({
            "file": file, "shapes": json!({ "type": "array", "items": { "type": "object" } }),
        }), &["file", "shapes"])),
        t("transform_shapes", "Move, turn, mirror or scale shapes. Turning and mirroring go about the picked shapes' center unless `about` is given. Use it to make text face the right way.", obj(json!({
            "file": file, "ids": json!({ "type": "array", "items": { "type": "string" } }),
            "dx": n("Move X, mm"), "dy": n("Move Y, mm"), "rotate_deg": n("Turn, degrees, counter-clockwise"),
            "about": json!({ "type": "array", "items": { "type": "number" }, "description": "[x, y] center for turn / mirror / scale" }),
            "mirror": s("\"x\" flips left-right, \"y\" flips top-bottom"), "scale": n("Scale factor"),
        }), &["file", "ids"])),
        t("set_toolpaths", "Add toolpaths (in cutting order). Each item: {type: contour|pocket|drill|vcarve, shapes:[ids], bit: T number from the tool library, name?, end_depth? (mm), through?: true, start_depth?, side?: outside|inside|on (contour), stepover? (mm), tabs? (count per shape, contour; each shape's own placed tabs win over the count), tab_height?, tab_width?, flat_depth? (vcarve flat bottom, mm), clearing_bit? (vcarve, T number), extra?: {other Carbide-style keys}}. Feeds, speeds and depth per pass come from the library for the job's material. replace:true clears the old toolpaths first.", obj(json!({
            "file": file, "replace": b("Remove the existing toolpaths first"), "toolpaths": json!({ "type": "array", "items": { "type": "object" } }),
        }), &["file", "toolpaths"])),
        t("check_job", "Make the G-code and check it like a careful operator would before cutting: each toolpath made or not, warnings, deepest cut vs stock, cuts outside the stock, rapid moves below the stock top, bit changes, unknown bits, run time. Also returns a top-down depth picture of the finished part from the exact cut simulation (dark = deep). Always run this and fix what it finds before handing a job over.", obj(json!({ "file": file }), &["file"])),
        t("send_to_machine", "Load the job's G-code on the Machine page so the user can check it and press Start. This never starts the machine. leveled:true bends it to the saved height map (needs the machine connected).", obj(json!({
            "file": file, "leveled": b("Apply the height map"), "reference": s("Height map: \"absolute\" (default) or \"zero\" (only follow the shape, keep Z zero at X0 Y0)"),
        }), &["file"])),
        t("export_gcode", "Write the G-code to files in the agent's output folder for the job queue. split_by_bit:true writes one numbered file per bit, in cutting order, named with the bit.", obj(json!({
            "file": file, "split_by_bit": b("One file per bit"),
        }), &["file"])),
        t("list_fonts", "Fonts installed on this PC that text can use.", obj(json!({ "filter": s("Only names containing this") }), &[])),
        t("job_log", "Recent jobs run on the machine (file, result, run time, bit, notes).", obj(json!({ "limit": n("How many (default 15)") }), &[])),
        t("look_at_picture", "See a photo or sketch the user attached (by its picture id).", obj(json!({ "image": s("Picture id from the message") }), &["image"])),
        t("trace_picture", "Turn the dark parts of an attached photo or sketch into closed shapes in a job (outlines with their holes). Scale it with width_mm; x,y place its lower-left corner. Look at the result with check_job or job_summary, and try another threshold if lines merge or break up.", obj(json!({
            "file": file, "image": s("Picture id"), "width_mm": n("Width the traced picture should be, mm"), "x": n("Lower-left X, mm (default 0)"), "y": n("Lower-left Y, mm (default 0)"),
            "threshold": n("0-255 gray level; darker than this is traced (default: picked automatically)"), "invert": b("Trace the light parts instead"),
            "smooth": b("Round off the pixel steps (default true; false for straight-edged drawings)"), "min_mm2": n("Drop specks smaller than this area, mm² (default 2)"),
            "depth": n("Depth to give each traced shape, mm (optional)"), "name": s("Name for the traced shapes"),
        }), &["file", "image", "width_mm"])),
        t("serial_trace", "The end of the serial log (what RouterCraft sent to the controller and what came back, with times). For working out what went wrong in a cut: errors, alarms, resets, tool changes, probe results.", obj(json!({
            "lines": n("How many lines from the end (default 300, most 3000)"), "find": s("Only lines containing this, such as error, ALARM, Grbl, PRB, M6"),
        }), &[])),
        t("gantry_help", "How RouterCraft works: pages, menus, buttons, zeroing and probing, bit changes, height map, queue, macros, GRBL alarms and errors. Read it before answering a how-do-I question about the app.", obj(json!({}), &[])),
        t("tool_library", "Read or change the tool library (bits). action \"list\" shows every bit; \"add\" adds one; \"update\" changes the given fields of bit `number`; \"remove\" deletes bit `number`. A bit: {number (T number, e.g. the catalog number 201), name, kind: flat|ball|v, diameter_mm, angle_deg (V only, full angle), flutes, rpm, feed_mm_min, plunge_mm_min, doc_mm (depth per pass), stepover_pct, finish_mm, ramp_deg? (ramp-in angle in degrees, 0 = straight plunge; 2-3 for flattening/wide bits), flute_mm? (cutting length: how far up the bit the cutting edges go; the finish pass along a wall is one pass at full depth, split into steps when the cut is deeper than this), feeds? ({Material: {feed_mm_min, plunge_mm_min, doc_mm, rpm}}), notes}. Convert inches to mm (ipm x 25.4 = mm/min). Tell the user what you added and where the numbers came from.", obj(json!({
            "action": s("list, add, update or remove"), "number": n("Bit T number (update / remove)"), "bit": json!({ "type": "object", "description": "The bit's fields (add / update)" }),
        }), &["action"])),
        t("write_gcode", "Write a custom G-code program (surfacing pass, a hole pattern, a test cut, a calibration square...) to a .nc file in the agent's output folder, check it, and optionally load it on the Machine page for the user to look at and Start. It never runs anything. Refused: $ commands (settings, homing, unlock, jog), G10 / G92 / G28.1 / G30.1 / G43.1 / G49 (changing zero or the bit's length), and G38 probing - those stay with the user. Start with G21 or G20 and G90, turn the router on (M3 S...) before cutting, lift Z before rapids, and end with M5 and a lift. Coordinates are work coordinates (X0 Y0 Z0 = the zero set on the machine).", obj(json!({
            "name": s("File name, such as \"Surface 24x18\""), "gcode": s("The whole program"), "load": b("Also load it on the Machine page (default false)"),
        }), &["name", "gcode"])),
        t("macros", "Read or add Machine-page macros (one-click G-code buttons). action \"list\" shows them; \"save\" adds one (or replaces one of the same name when replace:true). Same G-code limits as write_gcode: no $ commands, zero changes or probing. Macros run on the user's click only.", obj(json!({
            "action": s("list or save"), "name": s("Macro name (save)"), "description": s("One line saying what it does (save)"), "gcode": s("Plain G-code (save)"), "replace": b("Replace a macro with the same name"),
        }), &["action"])),
        t("add_shop_rule", "Save a lesson to the shop rules file, so every later job follows it. Only when the user asks or agrees.", obj(json!({ "rule": s("One plain sentence") }), &["rule"])),
    ]
}

pub fn rules_path(api: &Api) -> PathBuf {
    api.data_dir().join("agent").join("shop-rules.md")
}

/// The rules a new install starts with. Changes made in RouterCraft go to `rules_path`.
pub const DEFAULT_RULES: &str = include_str!("shop-rules.md");

pub fn rules(api: &Api) -> String {
    crate::files::read_text(&rules_path(api)).unwrap_or_else(|_| DEFAULT_RULES.to_string())
}

fn load(api: &Api, file: &str) -> Result<(String, Job), String> {
    let f = file.trim();
    let f = if f.ends_with(".gcam") { f.to_string() } else { format!("{f}.gcam") };
    let (job, _) = camjobs::open(api, &f).map_err(|e| format!("{f}: {e} (give the job's file name as list_jobs shows it)"))?;
    Ok((f, job))
}

/// Save a job back into its file, or into a new one (`file` = `None`). Returns the file's name.
fn save(api: &Api, file: Option<&str>, job: &Job) -> Result<String, String> {
    camjobs::save(api, &serde_json::to_string_pretty(job).unwrap(), &job.name, file, None).map(|r| r.file)
}

fn uid(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    format!("{prefix}{:x}{}", t, N.fetch_add(1, Ordering::Relaxed))
}

fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn bbox(s: &Shape) -> Option<[f64; 4]> {
    let mut o = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in &s.polys {
        for q in &p.pts {
            o = [o[0].min(q[0]), o[1].min(q[1]), o[2].max(q[0]), o[3].max(q[1])];
        }
    }
    (o[0] <= o[2]).then_some(o)
}

fn tool_lib(api: &Api) -> Vec<Value> {
    crate::jobtools::tool_library(api).as_array().cloned().unwrap_or_default()
}

fn lib_bit(lib: &[Value], number: u64) -> Option<&Value> {
    lib.iter().find(|b| b.get("number").and_then(Value::as_u64) == Some(number))
}

/// A library bit as the op's `tool` (Carbide Create's keys).
fn c2d_tool(bit: &Value) -> Value {
    let kind = bit.get("kind").and_then(Value::as_str).unwrap_or("flat");
    json!({
        "number": bit.get("number").and_then(Value::as_u64).unwrap_or(0),
        "name": bit.get("name").and_then(Value::as_str).unwrap_or(""),
        "diameter": bit.get("diameter_mm").and_then(Value::as_f64).unwrap_or(6.35),
        "type": match kind { "v" => 2, "ball" => 1, _ => 0 },
        "angle": if kind == "v" { bit.get("angle_deg").and_then(Value::as_f64).unwrap_or(90.0) / 2.0 } else { 0.0 },
    })
}

/// A bit's feeds for a material: the material's own numbers where set, else the bit's.
fn feeds(bit: &Value, material: &str) -> (f64, f64, f64, f64) {
    let m = bit.get("feeds").and_then(|f| f.get(material));
    let g = |k: &str| m.and_then(|m| m.get(k)).and_then(Value::as_f64).or_else(|| bit.get(k).and_then(Value::as_f64)).unwrap_or(0.0);
    (g("feed_mm_min"), g("plunge_mm_min"), g("rpm"), g("doc_mm"))
}

/// Toolpath rules from Settings that apply to every job (the CAM page's `CamRules`).
#[derive(Clone, Copy)]
pub struct Rules {
    /// The finish pass along a wall goes round once at full depth (on unless switched off).
    pub finish_once: bool,
}

impl Rules {
    pub fn from_prefs(prefs: &Value) -> Rules {
        Rules { finish_once: prefs.get("finishOnce").and_then(Value::as_bool).unwrap_or(true) }
    }
}

/// Carbide Create's cutouts have a name of their own for the depth per pass.
fn set_step(op: &mut Value, mm: f64) {
    op["stepdown"] = json!(mm);
    if op.get("depth_per_pass").is_some() {
        op["depth_per_pass"] = json!(mm);
    }
}

/// The job as it will be cut: library feeds filled in and through depths set from the stock.
/// Same rules as the CAM page's `resolveOp` (ui/src/cam/feeds.ts).
pub fn resolved(job: &Job, lib: &[Value], rules: Rules) -> Job {
    let mut j = job.clone();
    let vdoc = lib.iter().find(|b| b.get("kind").and_then(Value::as_str) == Some("v") && b.get("doc_mm").and_then(Value::as_f64).unwrap_or(0.0) > 0.05).and_then(|b| b.get("doc_mm").and_then(Value::as_f64)).unwrap_or(2.54);
    for op in j.ops.iter_mut() {
        let bit = op.get("tool").and_then(|t| crate::jobtools::library_bit(lib, t));
        let says = |op: &Value, k: &str| op.get(k).and_then(Value::as_bool);
        if says(op, "speeds_lib") == Some(true) {
            if let Some(bit) = bit {
                let (f, p, r, doc) = feeds(bit, &job.material);
                op["speeds"] = json!({ "feedrate": f, "plungerate": p, "rpm": r });
                if says(op, "stepdown_lib") != Some(false) {
                    let vc = op.get("type").and_then(Value::as_str).map(|k| k.contains("vcarve") || k.contains("v_carve")).unwrap_or(false);
                    set_step(op, if vc && !(doc > 0.05) { vdoc } else { doc });
                }
                // The bit that clears a V-carve's flat areas has feeds for the material as well.
                let clear = op.get("tool_pocket").filter(|_| says(op, "pocket_enabled") == Some(true)).and_then(|t| crate::jobtools::library_bit(lib, t));
                if let Some(clear) = clear {
                    let (f, p, r, doc) = feeds(clear, &job.material);
                    op["speeds_pocket"] = json!({ "feedrate": f, "plungerate": p, "rpm": r });
                    if says(op, "stepdown_pocket_lib") == Some(true) {
                        op["stepdown_pocket"] = json!(doc);
                    }
                }
            }
        }
        // The bit's cutting length, for the finish pass (deeper than this is split into steps).
        if let Some(fl) = bit.and_then(|b| b.get("flute_mm")).and_then(Value::as_f64).filter(|f| *f > 0.1) {
            if op.get("tool").is_some_and(Value::is_object) && op["tool"].get("flute_mm").is_none() {
                op["tool"]["flute_mm"] = json!(fl);
            }
        }
        // Settings > Toolpaths: with "finish pass once at full depth" off, at every depth step.
        if !rules.finish_once && op.get("finish_each_level").is_none() {
            op["finish_each_level"] = json!(true);
        }
        // Ramp-in: the toolpath's own angle when "ramp_lib" is false, else its bit's.
        let ty = op.get("type").and_then(Value::as_str).unwrap_or("").to_string();
        if ty.contains("contour") || ty.contains("pocket") || ty.contains("cutout") {
            let ramp = if op.get("ramp_lib").and_then(Value::as_bool) == Some(false) {
                Some(op.get("ramp_deg").and_then(Value::as_f64).unwrap_or(0.0))
            } else {
                bit.filter(|b| b.get("kind").and_then(Value::as_str) != Some("v")).and_then(|b| b.get("ramp_deg")).and_then(Value::as_f64)
            };
            if let Some(a) = ramp {
                op["enable_ramping"] = json!(a > 0.5);
                op["ramp_angle"] = json!(if a > 0.5 { a } else { 0.0 });
            }
        }
        if op.get("through").and_then(Value::as_bool) == Some(true) {
            let d = job.stock.thickness + OVERCUT_MM;
            op["end_depth"] = json!(d);
            op["cut_depth"] = json!(d);
        }
    }
    j
}

fn summary(file: &str, job: &Job) -> Value {
    let shapes: Vec<Value> = job
        .shapes
        .iter()
        .take(400)
        .map(|s| {
            let bb = bbox(s).map(|b| json!([r2(b[0]), r2(b[1]), r2(b[2]), r2(b[3])])).unwrap_or(Value::Null);
            let mut v = json!({ "id": s.id, "name": s.name, "box": bb, "outlines": s.polys.len(), "closed": s.polys.iter().all(|p| p.closed) });
            for k in ["depth", "through", "text"] {
                if let Some(x) = s.extra.get(k) {
                    v[k] = x.clone();
                }
            }
            if !s.layer.is_empty() {
                v["layer"] = json!(s.layer);
            }
            v
        })
        .collect();
    let ops: Vec<Value> = job
        .ops
        .iter()
        .map(|o| {
            let mut v = serde_json::Map::new();
            for k in ["id", "name", "type", "enabled", "shapes", "tool", "start_depth", "end_depth", "through", "ofset_dir", "stepover", "stepdown", "tab_count", "speeds"] {
                if let Some(x) = o.get(k) {
                    v.insert(k.into(), x.clone());
                }
            }
            Value::Object(v)
        })
        .collect();
    json!({
        "file": file, "name": job.name, "units": "mm",
        "stock": { "width": job.stock.width, "height": job.stock.height, "thickness": job.stock.thickness },
        "material": job.material, "retract": job.retract,
        "shapes": shapes, "shapes_total": job.shapes.len(), "toolpaths": ops, "notes": job.notes,
    })
}

fn num(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64)
}

fn circle(cx: f64, cy: f64, r: f64) -> Vec<[f64; 2]> {
    let k = ((r * 8.0).ceil() as usize).clamp(48, 720);
    (0..k).map(|i| {
        let a = i as f64 / k as f64 * std::f64::consts::TAU;
        [cx + r * a.cos(), cy + r * a.sin()]
    }).collect()
}

fn rect(x: f64, y: f64, w: f64, h: f64, r: f64) -> Vec<[f64; 2]> {
    let r = r.max(0.0).min(w / 2.0).min(h / 2.0);
    if r < 1e-6 {
        return vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
    }
    let mut pts = vec![];
    let corners = [(x + w - r, y + r, -90.0), (x + w - r, y + h - r, 0.0), (x + r, y + h - r, 90.0), (x + r, y + r, 180.0)];
    for (cx, cy, a0) in corners {
        for i in 0..=12 {
            let a = (a0 + 90.0 * i as f64 / 12.0_f64).to_radians();
            pts.push([cx + r * a.cos(), cy + r * a.sin()]);
        }
    }
    pts
}

fn pick_font(want: Option<&str>) -> Result<&'static gantry_cam::text::FontInfo, String> {
    let fonts = gantry_cam::text::fonts();
    if fonts.is_empty() {
        return Err("No fonts were found on this PC.".into());
    }
    let find = |w: &str| {
        let w = w.to_lowercase();
        fonts.iter().find(|f| f.name.to_lowercase() == w).or_else(|| fonts.iter().find(|f| f.name.to_lowercase().contains(&w)))
    };
    if let Some(w) = want.filter(|w| !w.trim().is_empty()) {
        return find(w).ok_or_else(|| format!("No font matching \"{w}\". Use list_fonts."));
    }
    Ok(find("Arial Bold").or_else(|| find("Arial")).or_else(|| find("DejaVu Sans Bold")).unwrap_or(&fonts[0]))
}

fn make_shape(item: &Value) -> Result<Shape, String> {
    let kind = item.get("kind").and_then(Value::as_str).ok_or("Each shape needs a kind.")?;
    let need = |k: &str| num(item, k).ok_or_else(|| format!("{kind}: missing {k}"));
    let mut extra = serde_json::Map::new();
    let (name, polys) = match kind {
        "rect" | "rectangle" => {
            let (x, y, w, h) = (need("x")?, need("y")?, need("w")?, need("h")?);
            if !(w > 0.0 && h > 0.0) {
                return Err("rect: w and h must be more than 0".into());
            }
            ("Rectangle".to_string(), vec![ShapePoly { pts: rect(x, y, w, h, num(item, "r").unwrap_or(0.0)), closed: true }])
        }
        "circle" => {
            let (cx, cy, d) = (need("cx")?, need("cy")?, need("d")?);
            if !(d > 0.0) {
                return Err("circle: d must be more than 0".into());
            }
            ("Circle".to_string(), vec![ShapePoly { pts: circle(cx, cy, d / 2.0), closed: true }])
        }
        "line" | "polyline" | "polygon" => {
            let pts: Vec<[f64; 2]> = serde_json::from_value(item.get("points").cloned().ok_or("line: missing points")?).map_err(|e| format!("line points: {e}"))?;
            if pts.len() < 2 {
                return Err("line: give at least 2 points".into());
            }
            let closed = item.get("closed").and_then(Value::as_bool).unwrap_or(kind == "polygon");
            ("Line".to_string(), vec![ShapePoly { pts, closed }])
        }
        "text" => {
            let text = item.get("text").and_then(Value::as_str).ok_or("text: missing text")?;
            let font = pick_font(item.get("font").and_then(Value::as_str))?;
            let spec = gantry_cam::text::TextSpec {
                text,
                font_path: &font.path,
                font_index: font.index,
                height: num(item, "height").unwrap_or(25.4),
                spacing: num(item, "spacing").unwrap_or(0.0),
                line_gap: num(item, "line_gap").unwrap_or(1.4),
                align: match item.get("align").and_then(Value::as_str).unwrap_or("left") {
                    "center" => gantry_cam::text::Align::Center,
                    "right" => gantry_cam::text::Align::Right,
                    _ => gantry_cam::text::Align::Left,
                },
                at: [num(item, "x").unwrap_or(0.0), num(item, "y").unwrap_or(0.0)],
            };
            let letters = gantry_cam::text::outline(&spec)?;
            extra.insert("text".into(), json!(text));
            extra.insert("font".into(), json!(font.name));
            (format!("Text \"{}\"", text.chars().take(24).collect::<String>()), letters.concat().into_iter().map(|p| ShapePoly { pts: p.pts, closed: p.closed }).collect())
        }
        k => return Err(format!("Unknown shape kind {k}. Use rect, circle, line or text.")),
    };
    if let Some(d) = num(item, "depth") {
        extra.insert("depth".into(), json!(d));
    }
    if item.get("through").and_then(Value::as_bool) == Some(true) {
        extra.insert("through".into(), json!(true));
    }
    extra.insert("agent".into(), json!(true));
    Ok(Shape {
        id: uid("ag"),
        name: item.get("name").and_then(Value::as_str).map(String::from).unwrap_or(name),
        layer: String::new(),
        polys,
        tabs: vec![],
        extra,
    })
}

fn make_op(item: &Value, job: &Job, lib: &[Value], n: usize) -> Result<Value, String> {
    let kind = item.get("type").and_then(Value::as_str).ok_or("Each toolpath needs a type.")?;
    let kind = match kind {
        "contour" | "profile" => "contour",
        "pocket" => "pocket",
        "drill" => "drill",
        "vcarve" | "v-carve" | "v_carve" => "vcarve",
        k => return Err(format!("Unknown toolpath type {k}. Use contour, pocket, drill or vcarve.")),
    };
    let shapes: Vec<String> = serde_json::from_value(item.get("shapes").cloned().unwrap_or(json!([]))).map_err(|e| format!("shapes: {e}"))?;
    if shapes.is_empty() {
        return Err(format!("{kind}: pick at least one shape id"));
    }
    for id in &shapes {
        if !job.shapes.iter().any(|s| &s.id == id) {
            return Err(format!("{kind}: no shape with id {id} in this job"));
        }
    }
    let tnum = item.get("bit").and_then(Value::as_u64).ok_or_else(|| format!("{kind}: give the bit's T number"))?;
    let bit = lib_bit(lib, tnum).ok_or_else(|| format!("T{tnum} is not in the tool library. Use one from shop_context, or ask the user to add it."))?;
    let bkind = bit.get("kind").and_then(Value::as_str).unwrap_or("flat");
    if kind == "vcarve" && bkind != "v" {
        return Err(format!("A V-carve needs a V-bit; T{tnum} is a {bkind} bit."));
    }
    let (f, p, r, doc) = feeds(bit, &job.material);
    let dia = bit.get("diameter_mm").and_then(Value::as_f64).unwrap_or(6.35);
    let finish = bit.get("finish_mm").and_then(Value::as_f64).unwrap_or(0.5);
    let label = match kind { "contour" => "Contour", "pocket" => "Pocket", "drill" => "Drill", _ => "V-carve" };
    let mut op = json!({
        "id": uid("op"), "type": kind, "name": item.get("name").and_then(Value::as_str).map(String::from).unwrap_or(format!("{label} {n}")),
        "enabled": true, "shapes": shapes, "tool": c2d_tool(bit),
        "speeds": { "feedrate": f, "plungerate": p, "rpm": r }, "speeds_lib": true,
        "start_depth": num(item, "start_depth").unwrap_or(0.0), "stepdown": doc, "agent": true,
    });
    let through = item.get("through").and_then(Value::as_bool) == Some(true);
    match kind {
        "contour" => {
            let side = match item.get("side").and_then(Value::as_str).unwrap_or("outside") {
                "inside" => 1,
                "on" | "on the line" => 0,
                _ => -1,
            };
            op["ofset_dir"] = json!(side);
            op["finish_allowance"] = json!(finish);
            op["end_depth"] = json!(num(item, "end_depth").unwrap_or(job.stock.thickness));
            let tabs = item.get("tabs").and_then(Value::as_u64).unwrap_or(if through && side == -1 { 4 } else { 0 });
            op["tab_count"] = json!(tabs);
            op["tab_height"] = json!(num(item, "tab_height").unwrap_or(3.175));
            op["tab_width"] = json!(num(item, "tab_width").unwrap_or(6.35));
        }
        "pocket" => {
            let pct = bit.get("stepover_pct").and_then(Value::as_f64).unwrap_or(40.0);
            op["end_depth"] = json!(num(item, "end_depth").unwrap_or(3.175));
            op["stepover"] = json!(num(item, "stepover").unwrap_or(dia * pct / 100.0));
            op["stock_to_leave"] = json!(finish);
        }
        "drill" => {
            op["end_depth"] = json!(num(item, "end_depth").unwrap_or(6.35));
        }
        _ => {
            op["end_depth"] = json!(num(item, "flat_depth").or_else(|| num(item, "end_depth")).unwrap_or(0.0));
            op["stepover"] = json!(num(item, "stepover").unwrap_or(0.5));
            if let Some(cb) = item.get("clearing_bit").and_then(Value::as_u64) {
                let c = lib_bit(lib, cb).ok_or_else(|| format!("Clearing bit T{cb} is not in the tool library."))?;
                let (f, p, r, doc) = feeds(c, &job.material);
                let of = |k: &str, d: f64| c.get(k).and_then(Value::as_f64).unwrap_or(d);
                op["pocket_enabled"] = json!(true);
                op["tool_pocket"] = c2d_tool(c);
                op["speeds_pocket"] = json!({ "feedrate": f, "plungerate": p, "rpm": r });
                op["stepover_pocket"] = json!(of("diameter_mm", 6.35) * of("stepover_pct", 40.0) / 100.0);
                op["stepdown_pocket"] = json!(doc);
                op["stepdown_pocket_lib"] = json!(true);
            }
        }
    }
    if through {
        op["through"] = json!(true);
    }
    if !through && kind != "vcarve" {
        if let Some(d) = op.get("end_depth").and_then(Value::as_f64) {
            if d > job.stock.thickness + 1e-6 {
                return Err(format!("{}: {d:.2} mm is deeper than the {:.2} mm stock. Use through:true for a cut-out.", op["name"].as_str().unwrap_or(""), job.stock.thickness));
            }
        }
    }
    if let Some(Value::Object(x)) = item.get("extra") {
        for (k, v) in x {
            op[k.as_str()] = v.clone();
        }
    }
    Ok(op)
}

fn transform(job: &mut Job, a: &Value) -> Result<usize, String> {
    let ids: Vec<String> = serde_json::from_value(a.get("ids").cloned().unwrap_or(json!([]))).map_err(|e| format!("ids: {e}"))?;
    let picked: Vec<usize> = job.shapes.iter().enumerate().filter(|(_, s)| ids.contains(&s.id)).map(|(i, _)| i).collect();
    if picked.is_empty() {
        return Err("None of those shape ids are in this job.".into());
    }
    let mut bb = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for &i in &picked {
        if let Some(b) = bbox(&job.shapes[i]) {
            bb = [bb[0].min(b[0]), bb[1].min(b[1]), bb[2].max(b[2]), bb[3].max(b[3])];
        }
    }
    let c: [f64; 2] = a.get("about").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or([(bb[0] + bb[2]) / 2.0, (bb[1] + bb[3]) / 2.0]);
    let rot = num(a, "rotate_deg").unwrap_or(0.0).to_radians();
    let (sn, cs) = rot.sin_cos();
    let sc = num(a, "scale").unwrap_or(1.0);
    if !(sc > 0.0) {
        return Err("scale must be more than 0".into());
    }
    let mirror = a.get("mirror").and_then(Value::as_str).unwrap_or("");
    let (dx, dy) = (num(a, "dx").unwrap_or(0.0), num(a, "dy").unwrap_or(0.0));
    let f = |p: [f64; 2]| -> [f64; 2] {
        let (mut x, mut y) = (p[0] - c[0], p[1] - c[1]);
        if mirror == "x" {
            x = -x;
        } else if mirror == "y" {
            y = -y;
        }
        let (x2, y2) = (x * cs - y * sn, x * sn + y * cs);
        [c[0] + x2 * sc + dx, c[1] + y2 * sc + dy]
    };
    for &i in &picked {
        let s = &mut job.shapes[i];
        for p in s.polys.iter_mut() {
            for q in p.pts.iter_mut() {
                *q = f(*q);
            }
            if !mirror.is_empty() {
                // Keep the loop direction the same after a flip.
                p.pts.reverse();
            }
        }
        for t in s.tabs.iter_mut() {
            *t = f(*t);
        }
        // The CAM page's drawing recipe no longer matches: keep the outline as drawn.
        s.extra.remove("draw");
        s.extra.remove("path");
    }
    Ok(picked.len())
}

/// The checks a careful operator would do by eye, from the generated G-code.
fn check(api: &Api, job: &Job, lib: &[Value]) -> Result<ToolOut, String> {
    let rj = resolved(job, lib, Rules::from_prefs(&api.prefs()));
    let out = gantry_cam::job::generate(&rj)?;
    let rate = api.prefs().get("rapidRate").and_then(Value::as_f64).unwrap_or(5000.0);
    let an = gantry_tools::gcode::analyze("check.nc", &out.gcode, rate);
    let t = job.stock.thickness;
    let mut problems: Vec<String> = vec![];
    let mut notes: Vec<String> = vec![];
    // Deepest cut and cuts outside the stock. Its corner and top can sit away from the zero.
    let (sx, sy, top) = (job.stock.x, job.stock.y, job.stock.z);
    let on: Vec<&Value> = job.ops.iter().filter(|o| o.get("enabled").and_then(Value::as_bool) != Some(false)).collect();
    let (mut zmin, mut rapids_low) = (top, 0usize);
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for (i, k) in an.kinds.iter().enumerate() {
        let s = &an.segs[i * 6..i * 6 + 6];
        let (z0, z1) = (s[2] as f64, s[5] as f64);
        if *k == 0 {
            let moves_xy = (s[0] - s[3]).abs() > 0.01 || (s[1] - s[4]).abs() > 0.01;
            if moves_xy && z0.min(z1) < top - 0.01 {
                rapids_low += 1;
            }
            continue;
        }
        zmin = zmin.min(z0).min(z1);
        if z0.min(z1) < top - 0.01 {
            for (x, y) in [(s[0] as f64 - sx, s[1] as f64 - sy), (s[3] as f64 - sx, s[4] as f64 - sy)] {
                lo = [lo[0].min(x), lo[1].min(y)];
                hi = [hi[0].max(x), hi[1].max(y)];
            }
        }
    }
    let deepest = top - zmin;
    let through_ok = on.iter().any(|o| o.get("through").and_then(Value::as_bool) == Some(true));
    if deepest > t + OVERCUT_MM + 0.01 {
        problems.push(format!("Cuts {deepest:.2} mm deep: deeper than the stock ({t:.2} mm) plus the 0.25 mm overcut."));
    } else if deepest > t - 0.01 && !through_ok {
        problems.push(format!("Cuts {deepest:.2} mm deep, the full stock thickness, but no toolpath is marked through."));
    }
    if rapids_low > 0 {
        problems.push(format!("{} sideways below the stock top.", gantry_cam::counted(rapids_low, "rapid move")));
    }
    if on.iter().any(|o| o.get("type").and_then(Value::as_str) == Some("surface")) {
        notes.push("The surfacing runs past the edges of the stock on purpose, so cuts outside the stock were not checked.".into());
    } else if lo[0] <= hi[0] {
        let pad = 0.5;
        if lo[0] < -pad || lo[1] < -pad || hi[0] > job.stock.width + pad || hi[1] > job.stock.height + pad {
            problems.push(format!(
                "Cuts reach X{:.1}..{:.1} Y{:.1}..{:.1} mm from the stock's corner, outside the {:.1} x {:.1} mm stock (the bit's edge goes another radius further).",
                lo[0], hi[0], lo[1], hi[1], job.stock.width, job.stock.height
            ));
        }
    }
    // Bits.
    problems.extend(crate::jobtools::feed_warnings(lib, job));
    let mut bits: Vec<Tool> = vec![];
    let mut changes = 0;
    let mut last: Option<Tool> = None;
    for o in &on {
        let tool = Tool::from_json(o.get("tool").unwrap_or(&Value::Null));
        if last.as_ref().is_some_and(|l| !l.same_bit(&tool)) {
            changes += 1;
        }
        last = Some(tool.clone());
        if !bits.iter().any(|b| b.same_bit(&tool)) {
            if o.get("tool").and_then(|t| crate::jobtools::library_bit(lib, t)).is_none() {
                problems.push(format!("T{} ({}) is not in the tool library, so its feeds and the cut preview are guesses.", tool.number, tool.describe()));
            }
            bits.push(tool);
        }
        if o.get("speeds_lib").and_then(Value::as_bool) != Some(true) {
            notes.push(format!("{} keeps its own feeds (not from the library).", o.get("name").and_then(Value::as_str).unwrap_or("A toolpath")));
        }
    }
    // A cut that frees the part before other work.
    let frees = |o: &Value| {
        let ty = o.get("type").and_then(Value::as_str).unwrap_or("");
        (ty.contains("contour") && o.get("ofset_dir").and_then(Value::as_i64) == Some(-1) || ty.contains("cutout")) && o.get("through").and_then(Value::as_bool) == Some(true)
    };
    if let Some(first) = on.iter().position(|o| frees(o)) {
        if on[first..].iter().any(|o| !frees(o)) {
            problems.push("A cut-out runs before other work; the part can shift once it's loose. Move cut-outs last.".into());
        }
        // Tabs are the automatic ones (tab_count) or ones placed by hand on the cut-out's shapes.
        let placed = |o: &Value| {
            let ids: Vec<&str> = o.get("shapes").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            job.shapes.iter().any(|s| !s.tabs.is_empty() && ids.contains(&s.id.as_str()))
        };
        if on.iter().filter(|o| frees(o)).all(|o| o.get("tab_count").and_then(Value::as_u64).unwrap_or(0) == 0 && !placed(o)) {
            notes.push("The cut-out has no tabs. Fine if the part is screwed or taped down.".into());
        }
    }
    for tp in &out.toolpaths {
        if !matches!(tp.status.as_str(), "made" | "off") {
            problems.push(format!("{}: {} ({})", tp.name, tp.status, tp.note));
        }
    }
    if job.retract < gantry_cam::job::LOW_RETRACT_MM {
        notes.push(format!("Retract is only {:.1} mm above the stock.", job.retract));
    }
    let has_text = job.shapes.iter().any(|s| s.extra.get("text").is_some() || s.name.starts_with("Text"));
    if has_text {
        notes.push("Has text: look at the picture and confirm which way the text reads before cutting.".into());
    }
    let mut v = json!({
        "ok": problems.is_empty(),
        "problems": problems,
        "notes": notes,
        "warnings": out.warnings,
        "toolpaths": out.toolpaths,
        "deepest_mm": r2(deepest),
        "stock_mm": [job.stock.width, job.stock.height, t],
        "bits_in_order": bits.iter().map(|b| format!("T{} {}", b.number, b.describe())).collect::<Vec<_>>(),
        "bit_changes": changes,
        "run_minutes": (an.est_ms as f64 / 60000.0 * 10.0).round() / 10.0,
        "gcode_lines": an.lines,
    });
    // The finished part, top-down, from the same simulation the CAM page's 3D view uses.
    let png = match api.call("cam_simulate", &json!({ "job": serde_json::to_value(&rj).unwrap(), "max_nodes": 250000.0 })) {
        Ok(sim) => super::png::depth_picture(&sim["data"]).ok(),
        Err(e) => {
            v["picture_error"] = json!(e);
            None
        }
    };
    if png.is_some() {
        v["picture"] = json!("Top-down, X to the right, Y up, as seen from the front of the machine. White = stock top, darker = deeper, red = through.");
    }
    Ok(ToolOut { text: serde_json::to_string_pretty(&v).unwrap(), png })
}

fn picture_id(a: &Value) -> Result<String, String> {
    let id = a.get("image").and_then(Value::as_str).ok_or("missing image")?.trim().to_string();
    if !picture_name_ok(&id) {
        return Err("Bad picture id.".into());
    }
    Ok(id)
}

/// Picture ids become file names, so letters and digits only.
pub fn picture_name_ok(id: &str) -> bool {
    !id.is_empty() && id.len() < 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn out_dir(api: &Api) -> PathBuf {
    let base = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from);
    match base {
        Some(h) if h.join("Documents").is_dir() => h.join("Documents").join("RouterCraft agent"),
        _ => api.data_dir().join("agent").join("out"),
    }
}

fn safe_name(s: &str) -> String {
    s.chars().map(|c| if c.is_alphanumeric() || " -_().#".contains(c) { c } else { '_' }).collect::<String>().trim().to_string()
}

/// What the agent needs to know about the machine itself, from Settings and the controller.
fn machine_setup(prefs: &Value, snap: &crate::machine::Snapshot) -> Value {
    use crate::setup::{plate, plate_heights, Plate};
    let set = |k: &str| snap.settings.get(k).and_then(|v| v.parse::<f64>().ok());
    let [flat, corner] = plate_heights(prefs);
    json!({
        "machine": prefs.get("machineName").and_then(Value::as_str).filter(|n| !n.trim().is_empty()).unwrap_or("GRBL router"),
        "travel_mm": snap.travel,
        "homes": if snap.connected { json!(!snap.no_home) } else { Value::Null },
        "bit_length_probe": crate::setup::has_bitsetter(prefs),
        "touch_plate_mm": match plate(prefs) {
            Plate::BitZero => json!({ "flat_on_top": flat, "hooked_on_the_corner": corner }),
            Plate::Flat => json!({ "flat_on_top": flat }),
            Plate::None => Value::Null,
        },
        "router": prefs.get("router").and_then(Value::as_str),
        "max_feed_mm_min": { "x": set("$110"), "y": set("$111"), "z": set("$112") },
    })
}

pub fn run(api: &Api, name: &str, a: &Value) -> Result<ToolOut, String> {
    let file_arg = || a.get("file").and_then(Value::as_str).ok_or("missing file".to_string());
    match name {
        "shop_context" => {
            let prefs = api.prefs();
            let lib: Vec<Value> = tool_lib(api)
                .iter()
                .map(|b| {
                    let mut v = serde_json::Map::new();
                    for k in ["number", "name", "kind", "diameter_mm", "angle_deg", "flutes", "rpm", "feed_mm_min", "plunge_mm_min", "doc_mm", "stepover_pct", "finish_mm", "ramp_deg", "flute_mm", "feeds", "notes"] {
                        if let Some(x) = b.get(k).filter(|x| !x.is_null() && x.as_str() != Some("")) {
                            v.insert(k.into(), x.clone());
                        }
                    }
                    Value::Object(v)
                })
                .collect();
            let snap = api.machine().snapshot();
            let level = api.call("level_status", &json!({})).unwrap_or(Value::Null);
            let jobs = api.call("cam_jobs_list", &json!({})).ok().and_then(|v| v.as_array().map(|a| a.iter().take(10).cloned().collect::<Vec<_>>())).unwrap_or_default();
            Ok(ToolOut::json(json!({
                "shop_rules": rules(api),
                "machine_setup": machine_setup(&prefs, &snap),
                "units_on_screen": prefs.get("units").and_then(Value::as_str).unwrap_or("mm"),
                "job_units": "mm (convert inches: 1 in = 25.4 mm)",
                "materials": ["Softwood", "Hardwood", "Plywood", "MDF", "Plastic", "Aluminum"],
                "tool_library": lib,
                "height_map": level,
                "machine": { "connected": snap.connected, "state": snap.state, "job_state": snap.job_state.as_str() },
                "loaded_on_machine_page": api.job_text().map(|(n, _)| n),
                "recent_cam_jobs": jobs,
                "output_folder": out_dir(api).to_string_lossy(),
            })))
        }
        "list_jobs" => Ok(ToolOut::json(api.call("cam_jobs_list", &json!({}))?)),
        "job_summary" => {
            let (f, job) = load(api, file_arg()?)?;
            Ok(ToolOut::json(summary(&f, &job)))
        }
        "new_job" => {
            let name = a.get("name").and_then(Value::as_str).unwrap_or("Agent job");
            let g = |k: &str| num(a, k).filter(|v| *v > 0.0).ok_or(format!("{k} must be more than 0"));
            let job = Job {
                name: name.into(),
                source: "gantry".into(),
                stock: gantry_cam::job::Stock { width: g("width")?, height: g("height")?, thickness: g("thickness")?, ..Default::default() },
                material: a.get("material").and_then(Value::as_str).unwrap_or("Softwood").into(),
                retract: num(a, "retract").unwrap_or(6.35),
                shapes: vec![],
                ops: vec![],
                notes: vec![],
                extra: Default::default(),
            };
            let f = save(api, None, &job)?;
            Ok(ToolOut::json(json!({ "file": f })))
        }
        "import_drawing" => {
            let path = a.get("path").and_then(Value::as_str).ok_or("missing path")?;
            let mut job = gantry_cam::job::open_with(std::path::Path::new(path), a.get("up").and_then(Value::as_str))?;
            if let Some(n) = a.get("name").and_then(Value::as_str) {
                job.name = n.into();
            }
            let f = save(api, None, &job)?;
            Ok(ToolOut::json(summary(&f, &job)))
        }
        "job_update" => {
            let (f, mut job) = load(api, file_arg()?)?;
            if let Some(v) = a.get("name").and_then(Value::as_str) {
                job.name = v.into();
            }
            for (k, slot) in [("width", &mut job.stock.width), ("height", &mut job.stock.height), ("thickness", &mut job.stock.thickness)] {
                if let Some(v) = num(a, k).filter(|v| *v > 0.0) {
                    *slot = v;
                }
            }
            if let Some(v) = a.get("material").and_then(Value::as_str) {
                job.material = v.into();
            }
            if let Some(v) = num(a, "retract").filter(|v| *v > 0.0) {
                job.retract = v;
            }
            let del: Vec<String> = a.get("delete_shapes").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            job.shapes.retain(|s| !del.contains(&s.id));
            let delop: Vec<String> = a.get("delete_toolpaths").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            job.ops.retain(|o| !delop.iter().any(|d| o.get("id").and_then(Value::as_str) == Some(d)));
            for o in job.ops.iter_mut() {
                if let Some(ids) = o.get_mut("shapes").and_then(Value::as_array_mut) {
                    ids.retain(|i| !del.iter().any(|d| i.as_str() == Some(d)));
                }
            }
            save(api, Some(&f), &job)?;
            Ok(ToolOut::json(summary(&f, &job)))
        }
        "add_shapes" => {
            let (f, mut job) = load(api, file_arg()?)?;
            let items = a.get("shapes").and_then(Value::as_array).ok_or("missing shapes")?;
            let mut made = vec![];
            for it in items {
                let s = make_shape(it)?;
                made.push(json!({ "id": s.id, "name": s.name, "box": bbox(&s).map(|b| [r2(b[0]), r2(b[1]), r2(b[2]), r2(b[3])]) }));
                job.shapes.push(s);
            }
            save(api, Some(&f), &job)?;
            Ok(ToolOut::json(json!({ "file": f, "added": made })))
        }
        "transform_shapes" => {
            let (f, mut job) = load(api, file_arg()?)?;
            let k = transform(&mut job, a)?;
            save(api, Some(&f), &job)?;
            let ids: Vec<String> = serde_json::from_value(a.get("ids").cloned().unwrap_or(json!([]))).unwrap_or_default();
            let moved: Vec<Value> = job.shapes.iter().filter(|s| ids.contains(&s.id)).map(|s| json!({ "id": s.id, "box": bbox(s).map(|b| [r2(b[0]), r2(b[1]), r2(b[2]), r2(b[3])]) })).collect();
            Ok(ToolOut::json(json!({ "changed": k, "shapes": moved })))
        }
        "set_toolpaths" => {
            let (f, mut job) = load(api, file_arg()?)?;
            let lib = tool_lib(api);
            if a.get("replace").and_then(Value::as_bool) == Some(true) {
                job.ops.clear();
            }
            let items = a.get("toolpaths").and_then(Value::as_array).ok_or("missing toolpaths")?;
            let mut made = vec![];
            for it in items {
                let op = make_op(it, &job, &lib, job.ops.len() + 1)?;
                made.push(json!({ "id": op["id"], "name": op["name"] }));
                job.ops.push(op);
            }
            save(api, Some(&f), &job)?;
            Ok(ToolOut::json(json!({ "file": f, "added": made, "toolpaths_total": job.ops.len() })))
        }
        "check_job" => {
            let (_, job) = load(api, file_arg()?)?;
            check(api, &job, &tool_lib(api))
        }
        "send_to_machine" => {
            let snap = api.machine().snapshot();
            if snap.job_state.active() {
                return Err("A job is running on the machine. Wait for it to finish.".into());
            }
            let (_, job) = load(api, file_arg()?)?;
            let rj = resolved(&job, &tool_lib(api), Rules::from_prefs(&api.prefs()));
            let out = gantry_cam::job::generate(&rj)?;
            let notes = api.cam_notes(&rj, &out);
            if out.made() == 0 {
                return Err(format!("No toolpaths were made, so nothing was loaded. {}", notes.join(" ")));
            }
            let stem = camjobs::stem(&job.name).to_string();
            let mut an = api.load_made(&format!("{stem}.nc"), &out.gcode, notes.clone())?;
            let mut msg = format!("Loaded {stem}.nc on the Machine page. Nothing runs until the user presses Start.");
            if a.get("leveled").and_then(Value::as_bool) == Some(true) {
                let r = api.call("level_apply", &json!({ "reference": a.get("reference").and_then(Value::as_str).unwrap_or("absolute") }))?;
                an = r.get("job").cloned().unwrap_or(an);
                msg = format!("{} {}", r.get("message").and_then(Value::as_str).unwrap_or(""), "Leveled copy loaded on the Machine page. Nothing runs until the user presses Start.");
            }
            (api.sink())(crate::events::toast("info", format!("Agent: {msg}")));
            Ok(ToolOut::json(json!({ "message": msg, "lines": an.get("lines"), "est_ms": an.get("est_ms"), "notes": notes, "warnings": an.get("warnings") })))
        }
        "export_gcode" => {
            let (_, job) = load(api, file_arg()?)?;
            let lib = tool_lib(api);
            let rj = resolved(&job, &lib, Rules::from_prefs(&api.prefs()));
            let stem = safe_name(camjobs::stem(&job.name));
            let dir = out_dir(api).join(&stem);
            fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let mut files = vec![];
            let mut notes: Vec<String> = vec![];
            if a.get("split_by_bit").and_then(Value::as_bool) == Some(true) {
                // Runs of toolpaths on the same bit, in cutting order.
                let mut groups: Vec<(Tool, Vec<usize>)> = vec![];
                for (i, o) in rj.ops.iter().enumerate().filter(|(_, o)| o.get("enabled").and_then(Value::as_bool) != Some(false)) {
                    let t = Tool::from_json(o.get("tool").unwrap_or(&Value::Null));
                    match groups.last_mut() {
                        Some((g, v)) if g.same_bit(&t) => v.push(i),
                        _ => groups.push((t, vec![i])),
                    }
                }
                for (k, (t, idx)) in groups.iter().enumerate() {
                    let mut part = rj.clone();
                    for (i, o) in part.ops.iter_mut().enumerate() {
                        o["enabled"] = json!(idx.contains(&i));
                    }
                    let out = gantry_cam::job::generate(&part)?;
                    notes.extend(api.cam_notes(&part, &out).into_iter().filter(|n| !notes.contains(n)).collect::<Vec<_>>());
                    if out.made() == 0 {
                        continue; // nothing to cut with this bit: no file, and the notes say why
                    }
                    let what: Vec<String> = idx.iter().filter_map(|i| rj.ops[*i].get("name").and_then(Value::as_str).map(String::from)).take(3).collect();
                    let fname = safe_name(&format!("{} - T{} {}.nc", k + 1, t.number, what.join(", ")));
                    let p = dir.join(&fname);
                    fs::write(&p, &out.gcode).map_err(|e| e.to_string())?;
                    files.push(p.to_string_lossy().to_string());
                }
            } else {
                let out = gantry_cam::job::generate(&rj)?;
                notes = api.cam_notes(&rj, &out);
                if out.made() > 0 {
                    let p = dir.join(format!("{stem}.nc"));
                    fs::write(&p, &out.gcode).map_err(|e| e.to_string())?;
                    files.push(p.to_string_lossy().to_string());
                }
            }
            if files.is_empty() {
                return Err(format!("No toolpaths were made, so no file was written. {}", notes.join(" ")));
            }
            Ok(ToolOut::json(json!({ "folder": dir.to_string_lossy(), "files": files, "notes": notes, "tip": "Drop the folder's files on the Machine page together to run them as a queue, in name order." })))
        }
        "list_fonts" => {
            let f = a.get("filter").and_then(Value::as_str).unwrap_or("").to_lowercase();
            let names: Vec<&str> = gantry_cam::text::fonts().iter().filter(|x| x.name.to_lowercase().contains(&f)).map(|x| x.name.as_str()).take(80).collect();
            Ok(ToolOut::json(json!(names)))
        }
        "job_log" => {
            let limit = num(a, "limit").unwrap_or(15.0) as u64;
            Ok(ToolOut::json(api.call("joblog_list", &json!({ "limit": limit }))?))
        }
        "look_at_picture" => {
            let id = picture_id(a)?;
            let p = api.data_dir().join("agent").join("images").join(format!("{id}.png"));
            let png = fs::read(&p).map_err(|_| format!("No picture {id}."))?;
            Ok(ToolOut { text: format!("Picture {id}."), png: Some(png) })
        }
        "trace_picture" => {
            let (f, mut job) = load(api, file_arg()?)?;
            let id = picture_id(a)?;
            let bytes = fs::read(api.data_dir().join("agent").join("images").join(format!("{id}.gray"))).map_err(|_| format!("No picture {id}."))?;
            let g = super::trace::read_gray(&bytes)?;
            let width = num(a, "width_mm").filter(|w| *w > 0.0).ok_or("width_mm must be more than 0")?;
            let mm = width / g.w as f64;
            let opts = super::trace::TraceOpts {
                threshold: num(a, "threshold").map(|t| t.clamp(0.0, 255.0) as u8),
                invert: a.get("invert").and_then(Value::as_bool).unwrap_or(false),
                min_px: num(a, "min_mm2").unwrap_or(2.0).max(0.0) / (mm * mm),
                smooth: a.get("smooth").and_then(Value::as_bool).unwrap_or(true),
            };
            let (t, groups) = super::trace::trace(&g, &opts);
            if groups.is_empty() {
                return Err(format!("Nothing dark enough was found (threshold {t}). Try another threshold or invert."));
            }
            let (x0, y0) = (num(a, "x").unwrap_or(0.0), num(a, "y").unwrap_or(0.0));
            let base = a.get("name").and_then(Value::as_str).unwrap_or("Traced");
            let mut made = 0;
            for (k, grp) in groups.iter().enumerate() {
                let polys = grp.iter().map(|l| ShapePoly { pts: l.iter().map(|p| [x0 + p[0] * mm, y0 + p[1] * mm]).collect(), closed: true }).collect();
                let mut extra = serde_json::Map::new();
                extra.insert("agent".into(), json!(true));
                if let Some(d) = num(a, "depth") {
                    extra.insert("depth".into(), json!(d));
                }
                job.shapes.push(Shape { id: uid("tr"), name: format!("{base} {}", k + 1), layer: "Traced".into(), polys, tabs: vec![], extra });
                made += 1;
            }
            save(api, Some(&f), &job)?;
            let ids: Vec<&str> = job.shapes.iter().rev().take(made).map(|s| s.id.as_str()).collect();
            Ok(ToolOut::json(json!({ "threshold_used": t, "shapes_added": made, "holes": groups.iter().map(|g| g.len() - 1).sum::<usize>(),
                "size_mm": [r2(width), r2(g.h as f64 * mm)], "ids": ids })))
        }
        "serial_trace" => {
            let p = api.data_dir().join("serial-trace.log");
            let text = fs::read_to_string(&p).or_else(|_| fs::read_to_string(api.data_dir().join("serial-trace.log.1"))).map_err(|_| "There is no serial log yet.".to_string())?;
            let want = num(a, "lines").unwrap_or(300.0).clamp(10.0, 3000.0) as usize;
            let find = a.get("find").and_then(Value::as_str).map(str::to_lowercase).filter(|f| !f.is_empty());
            let lines: Vec<&str> = text.lines().filter(|l| find.as_ref().map(|f| l.to_lowercase().contains(f)).unwrap_or(true)).collect();
            let start = lines.len().saturating_sub(want);
            Ok(ToolOut { text: lines[start..].join("\n"), png: None })
        }
        "gantry_help" => Ok(ToolOut { text: HELP.to_string(), png: None }),
        "tool_library" => tool_library(api, a),
        "write_gcode" => {
            let name = a.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).ok_or("missing name")?;
            let text = a.get("gcode").and_then(Value::as_str).ok_or("missing gcode")?;
            let mut warn = gcode_safety(text)?;
            let an = gantry_tools::gcode::analyze(name, text, 5000.0);
            warn.extend(an.warnings.iter().cloned());
            let dir = out_dir(api).join("Custom G-code");
            fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let stem = safe_name(name.trim_end_matches(".nc").trim_end_matches(".gcode"));
            let path = dir.join(format!("{stem}.nc"));
            let body = if text.ends_with('\n') { text.to_string() } else { format!("{text}\n") };
            fs::write(&path, &body).map_err(|e| e.to_string())?;
            let mut v = json!({
                "file": path.to_string_lossy(), "lines": an.lines, "units": an.units,
                "cut_box_mm": an.bounds.map(|b| json!({ "min": b.min.map(r2), "max": b.max.map(r2) })),
                "feeds_mm_min": an.feeds, "tools": an.tools, "est_minutes": r2(an.est_ms as f64 / 60000.0), "warnings": warn,
            });
            if a.get("load").and_then(Value::as_bool) == Some(true) {
                if api.machine().snapshot().job_state.active() {
                    return Err("A job is running on the machine. The file is saved but wasn't loaded.".into());
                }
                api.load_text(&format!("{stem}.nc"), &body)?;
                let msg = format!("Loaded {stem}.nc on the Machine page. Nothing runs until the user presses Start.");
                (api.sink())(crate::events::toast("info", format!("Agent: {msg}")));
                v["message"] = json!(msg);
            }
            Ok(ToolOut::json(v))
        }
        "macros" => {
            let mut all = api.macros().as_array().cloned().unwrap_or_default();
            match a.get("action").and_then(Value::as_str).unwrap_or("list") {
                "list" => Ok(ToolOut::json(Value::Array(all))),
                "save" => {
                    let name = a.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).ok_or("missing name")?;
                    let gcode = a.get("gcode").and_then(Value::as_str).map(str::trim).filter(|g| !g.is_empty()).ok_or("missing gcode")?;
                    crate::macros::check_plain(gcode)?;
                    let warn = gcode_safety(gcode)?;
                    let exists = all.iter().any(|m| m.get("name").and_then(Value::as_str) == Some(name));
                    if exists && a.get("replace").and_then(Value::as_bool) != Some(true) {
                        return Err(format!("There is already a macro called {name}. Pick another name, or replace:true if the user said to replace it."));
                    }
                    all.retain(|m| m.get("name").and_then(Value::as_str) != Some(name));
                    let desc = a.get("description").and_then(Value::as_str).unwrap_or("").trim();
                    all.push(json!({ "name": name, "description": format!("{desc} (made by the agent)").trim(), "gcode": gcode }));
                    api.call("macros_save", &json!({ "macros": all }))?;
                    (api.sink())(crate::events::Event::Agent { entry: json!({ "kind": "changed", "what": "macros" }) });
                    Ok(ToolOut::json(json!({ "saved": name, "replaced": exists, "warnings": warn })))
                }
                x => Err(format!("Unknown action {x}: use list or save.")),
            }
        }
        "add_shop_rule" => {
            let rule = a.get("rule").and_then(Value::as_str).map(str::trim).filter(|r| !r.is_empty()).ok_or("missing rule")?;
            let mut text = rules(api);
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&format!("- {}\n", rule.replace('\n', " ")));
            let p = rules_path(api);
            let _ = fs::create_dir_all(p.parent().unwrap());
            crate::files::save(&p, text).map_err(|e| e.to_string())?;
            Ok(ToolOut::json(json!({ "saved": rule })))
        }
        _ => Err(format!("Unknown tool {name}")),
    }
}

/// The user manual, the same one people read.
const HELP: &str = include_str!("../../../../docs/MANUAL.md");

/// G-code the agent may not write: it would change zero or settings, home, unlock, jog or
/// probe, which are the user's to do. Returns warnings for things worth a second look.
pub fn gcode_safety(text: &str) -> Result<Vec<String>, String> {
    let mut warn = vec![];
    let mut spindle_on = false;
    let mut warned_cold = false;
    let mut units = false;
    let mut absolute_set = false;
    let mut z = f64::MAX;
    let mut last_m5 = false;
    for (i, raw) in text.lines().enumerate() {
        let Some(line) = crate::job::clean_line(raw) else { continue };
        let ln = i + 1;
        if line.starts_with('$') {
            return Err(format!("Line {ln} ({line}) is a GRBL $ command. Settings, homing, unlocking and jogging stay with the user."));
        }
        if line.len() > crate::job::MAX_LINE {
            warn.push(format!("Line {ln} is {} characters; GRBL takes {} at most.", line.len(), crate::job::MAX_LINE));
        }
        let w = crate::job::words(&line);
        let mut moving = false;
        for (c, v) in &w {
            let num: f64 = v.parse().unwrap_or(f64::NAN);
            match c {
                'G' => {
                    let bad = [(10.0, "G10 changes the work zero"), (92.0, "G92 changes the work zero"), (92.1, "G92.1 clears the work offset"), (28.1, "G28.1 changes a saved position"), (30.1, "G30.1 changes a saved position"), (43.1, "G43.1 shifts Z for the bit's length"), (49.0, "G49 clears the bit's length")];
                    if let Some((_, why)) = bad.iter().find(|(g, _)| (num - g).abs() < 1e-6) {
                        return Err(format!("Line {ln} ({line}): {why}. Zeroing stays with the user."));
                    }
                    if (38.0..39.0).contains(&num) {
                        return Err(format!("Line {ln} ({line}) probes. Use RouterCraft's Probe and BitSetter tools instead."));
                    }
                    if num == 20.0 || num == 21.0 {
                        units = true;
                    }
                    if num == 90.0 || num == 91.0 {
                        absolute_set = true;
                    }
                    if (num - 1.0).abs() < 1e-6 || (num - 2.0).abs() < 1e-6 || (num - 3.0).abs() < 1e-6 {
                        moving = true;
                    }
                }
                'M' => {
                    if num == 3.0 || num == 4.0 {
                        spindle_on = true;
                        last_m5 = false;
                    }
                    if num == 5.0 {
                        spindle_on = false;
                        last_m5 = true;
                    }
                }
                'Z' => {
                    if num.is_finite() {
                        z = num;
                    }
                }
                _ => {}
            }
        }
        if moving && z < 0.0 && !spindle_on && !warned_cold {
            warn.push(format!("Line {ln} cuts below Z0 before the router is turned on (M3)."));
            warned_cold = true;
        }
    }
    if !units {
        warn.push("No G20/G21: the program uses whatever units the controller was left in.".into());
    }
    if !absolute_set {
        warn.push("No G90/G91: the program uses whatever distance mode the controller was left in.".into());
    }
    if spindle_on && !last_m5 {
        warn.push("The router is left on at the end (no M5).".into());
    }
    Ok(warn)
}

fn tool_library(api: &Api, a: &Value) -> Result<ToolOut, String> {
    let mut lib = tool_lib(api);
    let action = a.get("action").and_then(Value::as_str).unwrap_or("list");
    if action == "list" {
        return Ok(ToolOut::json(Value::Array(lib)));
    }
    let number = num(a, "number").map(|v| v as u64).or_else(|| a.pointer("/bit/number").and_then(Value::as_u64));
    let tidy = |bit: &mut Value| -> Result<(), String> {
        let o = bit.as_object_mut().ok_or("bit must be an object")?;
        // "1905" is a number to people; stored as text the toolpaths would take it for 0.
        let to_number = |v: &mut Value| {
            if let Some(n) = v.as_str().and_then(|s| s.trim().parse::<f64>().ok()).filter(|n| n.is_finite()) {
                *v = json!(n);
            }
        };
        for (k, v) in o.iter_mut() {
            if !matches!(k.as_str(), "id" | "name" | "kind" | "notes" | "feeds") {
                to_number(v);
            }
        }
        for m in o.get_mut("feeds").and_then(Value::as_object_mut).into_iter().flat_map(|f| f.values_mut()) {
            m.as_object_mut().into_iter().flatten().for_each(|(_, v)| to_number(v));
        }
        let kind = o.get("kind").and_then(Value::as_str).unwrap_or("flat").to_lowercase();
        let kind = match kind.as_str() {
            "flat" | "endmill" | "end mill" | "upcut" | "downcut" | "compression" => "flat",
            "ball" | "ballnose" | "ball nose" => "ball",
            "v" | "vbit" | "v-bit" | "v bit" | "chamfer" | "engraving" => "v",
            k => return Err(format!("Bit kind {k}: use flat, ball or v.")),
        };
        o.insert("kind".into(), json!(kind));
        let d = o.get("diameter_mm").and_then(Value::as_f64).unwrap_or(0.0);
        if !(d > 0.0 && d < 100.0) {
            return Err("diameter_mm must be between 0 and 100.".into());
        }
        if kind == "v" {
            let ang = o.get("angle_deg").and_then(Value::as_f64).unwrap_or(0.0);
            if !(ang > 0.0 && ang < 180.0) {
                return Err("A V-bit needs angle_deg (the full angle, such as 60 or 90).".into());
            }
        } else {
            o.insert("angle_deg".into(), Value::Null);
        }
        for k in ["rpm", "feed_mm_min", "plunge_mm_min", "doc_mm"] {
            if o.get(k).and_then(Value::as_f64).is_some_and(|v| v <= 0.0) {
                return Err(format!("{k} must be more than 0."));
            }
        }
        if o.get("feed_mm_min").and_then(Value::as_f64).is_some_and(|f| f > 15000.0) {
            return Err("feed_mm_min over 15,000 mm/min is faster than hobby routers go. Check the units (ipm x 25.4 = mm/min).".into());
        }
        crate::jobtools::check_bit(bit)
    };
    let find = |lib: &[Value], n: u64| lib.iter().position(|b| b.get("number").and_then(Value::as_u64) == Some(n));
    let saved = match action {
        "add" => {
            let mut bit = a.get("bit").cloned().ok_or("missing bit")?;
            let n = number.ok_or("The bit needs a number (its T number).")?;
            if find(&lib, n).is_some() {
                return Err(format!("There is already a bit T{n}. Use update, or pick another number."));
            }
            bit["number"] = json!(n);
            bit["id"] = json!(n.to_string());
            if bit.get("name").and_then(Value::as_str).unwrap_or("").trim().is_empty() {
                return Err("The bit needs a name.".into());
            }
            for (k, d) in [("flutes", json!(2)), ("stepover_pct", json!(40)), ("finish_mm", json!(0))] {
                if bit.get(k).is_none() {
                    bit[k] = d;
                }
            }
            tidy(&mut bit)?;
            lib.push(bit.clone());
            bit
        }
        "update" => {
            let n = number.ok_or("missing number")?;
            let i = find(&lib, n).ok_or(format!("No bit T{n} in the library."))?;
            let mut bit = lib[i].clone();
            for (k, v) in a.get("bit").and_then(Value::as_object).into_iter().flatten() {
                if k != "id" && k != "number" {
                    bit[k] = v.clone();
                }
            }
            tidy(&mut bit)?;
            lib[i] = bit.clone();
            bit
        }
        "remove" => {
            let n = number.ok_or("missing number")?;
            let i = find(&lib, n).ok_or(format!("No bit T{n} in the library."))?;
            lib.remove(i)
        }
        x => return Err(format!("Unknown action {x}: use list, add, update or remove.")),
    };
    api.call("toollib_save", &json!({ "tools": lib }))?;
    (api.sink())(crate::events::Event::Agent { entry: json!({ "kind": "changed", "what": "toollib" }) });
    Ok(ToolOut::json(json!({ "done": action, "bit": saved, "bits_now": lib.len() })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contour_job() -> Job {
        let mut j: Job = serde_json::from_value(json!({"name": "t", "source": "gantry", "stock": {"width": 100.0, "height": 100.0, "thickness": 19.05}, "retract": 6.0, "shapes": [], "ops": []})).unwrap();
        j.ops = vec![json!({"id": "1", "type": "contour", "name": "C", "enabled": true, "shapes": [], "tool": {"number": 201, "diameter": 6.35, "type": 0}, "speeds": {"feedrate": 1000, "plungerate": 300, "rpm": 18000}, "end_depth": 5.0, "finish_allowance": 0.5})];
        j
    }

    /// The agent cuts by the same Settings as the CAM page: the bit's cutting length goes to the
    /// toolpath, and "finish pass once at full depth" switched off reaches every toolpath.
    #[test]
    fn resolved_carries_the_cutting_length_and_the_finish_setting() {
        let lib = vec![json!({"id": "201", "number": 201, "kind": "flat", "diameter_mm": 6.35, "flute_mm": 19.05})];
        let on = resolved(&contour_job(), &lib, Rules { finish_once: true });
        assert_eq!(on.ops[0]["tool"]["flute_mm"], 19.05);
        assert!(on.ops[0].get("finish_each_level").is_none());
        let off = resolved(&contour_job(), &lib, Rules { finish_once: false });
        assert_eq!(off.ops[0]["finish_each_level"], true);
        // A toolpath that says so itself keeps its own choice.
        let mut j = contour_job();
        j.ops[0]["finish_each_level"] = json!(false);
        assert_eq!(resolved(&j, &lib, Rules { finish_once: false }).ops[0]["finish_each_level"], false);
        assert!(Rules::from_prefs(&json!({})).finish_once);
        assert!(!Rules::from_prefs(&json!({"finishOnce": false})).finish_once);
    }

    /// Same cases as ui/tests/feeds.test.ts.
    #[test]
    fn resolved_knows_the_clearing_bit_and_a_cutouts_own_depth_per_pass() {
        let alu = json!({ "Aluminum": { "feed_mm_min": 500, "plunge_mm_min": 100, "rpm": 12000, "doc_mm": 0.3 } });
        let lib = vec![
            json!({"id": "301", "number": 301, "name": "90", "kind": "v", "diameter_mm": 12.7, "angle_deg": 90, "feed_mm_min": 1000, "plunge_mm_min": 300, "rpm": 18000, "doc_mm": 2.5}),
            json!({"id": "201", "number": 201, "name": "Flat", "kind": "flat", "diameter_mm": 6.35, "feed_mm_min": 1900, "plunge_mm_min": 500, "rpm": 18000, "doc_mm": 1.5, "feeds": alu}),
        ];
        let flat = json!({"number": 201, "name": "Flat", "diameter": 6.35, "type": 0, "angle": 0});
        let vcarve = json!({"type": "vcarve", "speeds_lib": true, "tool": {"number": 301, "name": "90", "diameter": 12.7, "type": 2, "angle": 45},
            "end_depth": 3, "pocket_enabled": true, "tool_pocket": flat, "stepdown_pocket": 1.1, "stepdown_pocket_lib": true});
        let mut j = contour_job();
        j.material = "Aluminum".into();
        j.ops = vec![vcarve.clone(), json!({"type": "cutout_toolpath", "speeds_lib": true, "tool": flat, "stepdown": 9, "depth_per_pass": 9})];
        let r = resolved(&j, &lib, Rules { finish_once: true });
        assert_eq!(r.ops[0]["speeds"]["feedrate"], 1000.0);
        assert_eq!(r.ops[0]["speeds_pocket"], json!({"feedrate": 500.0, "plungerate": 100.0, "rpm": 12000.0}));
        assert_eq!(r.ops[0]["stepdown_pocket"], 0.3);
        assert_eq!((r.ops[1]["stepdown"].as_f64(), r.ops[1]["depth_per_pass"].as_f64()), (Some(0.3), Some(0.3)));
        // A depth that was typed for the clearing bit stays, and one that is switched off isn't touched.
        j.ops[0]["stepdown_pocket_lib"] = json!(false);
        assert_eq!(resolved(&j, &lib, Rules { finish_once: true }).ops[0]["stepdown_pocket"], 1.1);
        j.ops[0]["pocket_enabled"] = json!(false);
        assert!(resolved(&j, &lib, Rules { finish_once: true }).ops[0].get("speeds_pocket").is_none());
    }
}
