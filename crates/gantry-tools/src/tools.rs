//! Tool registry: the built-in tools plus Rhai plug-ins, behind one list/run API.
//!
//! `ToolInfo` / `ToolResult` serialize to the JSON the screen gets (docs/ARCHITECTURE.md, "Tools that change a job").
//! Inputs and results are in millimetres (mm/min for feeds); built-ins that work in the
//! file's own units (retract tuner, trace) convert.

use crate::gcode::{analyze, Analysis};
use crate::plugins;
use crate::util::round6;
use crate::{perimeter, retract, rotate, trace};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// One input field of a tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInput {
    pub id: String,
    #[serde(default)]
    pub label: String,
    /// `"number" | "text" | "bool" | "select" | "position"`.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// `"mm"` (a length, always sent in mm) or `"mm/min"` (a feed, always sent in mm/min);
    /// the UI converts both to inches when set to inches. `"in"` means the value really is inches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
}

/// A tool in the Tools panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInfo {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub builtin: bool,
    /// `"transform"` (makes a new job from the loaded one), `"generate"` (G-code to run
    /// now) or `"check"` (warnings only).
    pub kind: String,
    pub inputs: Vec<ToolInput>,
}

/// Result of [`run_tool`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Transform tools: the new job's analysis (its name has a suffix like `-trace`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<Analysis>,
    /// Transform tools: the new job's text. Not sent to the UI; the core loads it as the job.
    #[serde(skip)]
    pub job_text: Option<String>,
    /// Generate tools: G-code to show the user and run with `send_lines` on confirm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gcode: Option<String>,
    /// Tool-specific data (e.g. the rotate angle).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// What a tool can see when it runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolContext {
    /// Loaded job, if any.
    pub job_name: Option<String>,
    pub job_text: Option<String>,
    /// Work and machine position (mm).
    pub pos: [f64; 3],
    pub mpos: [f64; 3],
    /// Display units, `"mm"` or `"in"`.
    pub units: String,
    /// Rapid rate for time estimates of new jobs (mm/min).
    pub rapid_mm_min: f64,
    /// Folder with `.rhai` plug-ins.
    pub plugin_dir: Option<PathBuf>,
}

impl Default for ToolContext {
    fn default() -> Self {
        ToolContext {
            job_name: None,
            job_text: None,
            pos: [0.0; 3],
            mpos: [0.0; 3],
            units: "mm".into(),
            rapid_mm_min: 5000.0,
            plugin_dir: None,
        }
    }
}

fn input(id: &str, label: &str, kind: &str, default: Value) -> ToolInput {
    ToolInput { id: id.into(), label: label.into(), kind: kind.into(), default: Some(default), unit: None, options: None, help: None }
}
fn mm(mut i: ToolInput) -> ToolInput {
    i.unit = Some("mm".into());
    i
}
/// A feed rate: always sent in mm/min; the UI shows in/min when set to inches.
fn feed(mut i: ToolInput) -> ToolInput {
    i.unit = Some("mm/min".into());
    i
}
fn help(mut i: ToolInput, h: &str) -> ToolInput {
    i.help = Some(h.into());
    i
}
fn options(mut i: ToolInput, o: &[&str]) -> ToolInput {
    i.options = Some(o.iter().map(|s| s.to_string()).collect());
    i
}

/// The built-in tools.
pub fn builtin_tools() -> Vec<ToolInfo> {
    vec![
        ToolInfo {
            id: "trace".into(),
            name: "Full dry run".into(),
            summary: "Runs every XY move of the job with the spindle off and the bit hovering above the stock.".into(),
            builtin: true,
            kind: "transform".into(),
            inputs: vec![
                help(mm(input("hover", "Hover above stock", "number", json!(12.7))), "Height of the bit tip above the top of the stock for the whole trace."),
                options(input("feed_mode", "Feeds", "select", json!("fixed")), &["fixed", "scale", "keep"]),
                help(feed(input("feed", "Trace feed", "number", json!(3810.0))), "Used when Feeds is \"fixed\"."),
                help(input("feed_scale", "Feed scale", "number", json!(1.0)), "Used when Feeds is \"scale\"."),
                help(
                    input("keep_higher", "Keep higher retracts", "bool", json!(true)),
                    "Keep the file's retracts that go above the hover height (clamp clearance).",
                ),
                help(
                    input("once", "Trace each path once", "bool", json!(true)),
                    "Skip the repeats: every extra depth pass follows the same XY path, so one lap of each contour or pocket is enough.",
                ),
            ],
        },
        ToolInfo {
            id: "perimeter".into(),
            name: "Trace".into(),
            summary: "The bit follows an outline with the spindle off, hovering above the stock: around the whole cut area, around each part, or around the stock.".into(),
            builtin: true,
            kind: "generate".into(),
            inputs: vec![
                help(
                    options(input("kind", "Follow", "select", json!("organic")), &["organic", "parts", "stock"]),
                    "Organic: one lap hugging everything the job cuts. Parts: one lap around the outside of each part. Stock: one lap around the edge of the stock.",
                ),
                help(mm(input("hover", "Hover above stock", "number", json!(12.7))), "Height of the bit tip above the top of the stock for the lap."),
                help(feed(input("feed", "Trace feed", "number", json!(3810.0))), "How fast it drives the lap."),
                help(
                    mm(input("offset", "Extra clearance", "number", json!(0.0))),
                    "Push the lap this far outside. At 0 the edge of the bit passes exactly as far out as the cut will (or the center of the bit follows the stock edge).",
                ),
                help(
                    mm(input("hug", "Hug gaps up to", "number", json!(25.4))),
                    "Organic: how closely the lap hugs the job. It bridges gaps narrower than this and follows into wider ones. Smaller hugs tighter, larger is rounder.",
                ),
                help(
                    mm(input("part_gap", "Parts closer than", "number", json!(6.35))),
                    "Parts: cuts closer together than this count as one part. Raise it to join letters into words or rows of a wide bit into one pocket.",
                ),
            ],
        },
        ToolInfo {
            id: "retract".into(),
            name: "Faster retracts".into(),
            summary: "Lowers the file's safe height between cuts and rapids most of the way down before plunging.".into(),
            builtin: true,
            kind: "transform".into(),
            inputs: vec![
                help(mm(input("retract", "Safe height", "number", json!(2.54))), "New retract height above the stock top."),
                help(
                    mm(input("clearance", "Rapid down to", "number", json!(0.508))),
                    "Switch from rapid to plunge feed this far above the stock.",
                ),
                help(
                    mm(input("stock_top", "Stock top above Z0", "number", json!(0.0))),
                    "Leave this at 0 when Z zero is on top of the stock, or when the file says how high the stock is. If Z zero is on the table, type how thick the stock is.",
                ),
            ],
        },
        ToolInfo {
            id: "rotate".into(),
            name: "Square to stock".into(),
            summary: "Turns the job around X0 Y0 to match stock that sits at an angle.".into(),
            builtin: true,
            kind: "transform".into(),
            inputs: vec![
                help(input("angle", "Angle (degrees, CCW +)", "number", json!(0.0)), "Leave 0 to use the second corner below."),
                ToolInput {
                    id: "corner2".into(),
                    label: "Second corner".into(),
                    kind: "position".into(),
                    default: None,
                    unit: Some("mm".into()),
                    options: None,
                    help: Some("Work position of the stock's front-right (or back-left) corner, with X0 Y0 on the front-left corner.".into()),
                },
            ],
        },
        ToolInfo {
            id: "move".into(),
            name: "Move job".into(),
            summary: "Slides the whole job in X and Y, for example to miss a screw. Use Move job above the 3D view to drag it.".into(),
            builtin: true,
            kind: "transform".into(),
            inputs: vec![mm(input("dx", "Move in X", "number", json!(0.0))), mm(input("dy", "Move in Y", "number", json!(0.0)))],
        },
        ToolInfo {
            id: "surfacing".into(),
            name: "Surfacing".into(),
            summary: "Flattens a rectangle from X0 Y0 with a zig-zag pattern.".into(),
            builtin: true,
            kind: "generate".into(),
            inputs: vec![
                mm(input("width", "Width (X)", "number", json!(300.0))),
                mm(input("length", "Length (Y)", "number", json!(300.0))),
                mm(input("bit", "Bit diameter", "number", json!(25.4))),
                input("stepover", "Stepover (%)", "number", json!(40.0)),
                mm(input("depth", "Depth per pass", "number", json!(0.5))),
                input("passes", "Passes", "number", json!(1.0)),
                feed(input("feed", "Feed", "number", json!(2500.0))),
                feed(input("plunge", "Plunge feed", "number", json!(500.0))),
                input("rpm", "Spindle (rpm)", "number", json!(18000.0)),
                mm(input("safe_z", "Safe Z", "number", json!(5.0))),
                options(input("direction", "Rows along", "select", json!("X")), &["X", "Y"]),
            ],
        },
    ]
}

/// All tools: built-ins, then plug-ins from `plugin_dir` (sorted by file). A plug-in that
/// fails to load is listed as a `check` tool named after its file, with the error as its
/// summary, so the user can see what is wrong.
pub fn list_tools(plugin_dir: Option<&Path>) -> Vec<ToolInfo> {
    let mut v = builtin_tools();
    if let Some(dir) = plugin_dir {
        for r in plugins::load_plugins(dir) {
            match r {
                // Live filters show in the Job panel's Live adjust, not as tools.
                Ok(p) if p.info.kind == "live" => {}
                Ok(p) => v.push(p.info),
                Err((path, err)) => v.push(ToolInfo {
                    id: plugins::plugin_id(&path),
                    name: format!("{} (not working)", path.file_name().unwrap_or_default().to_string_lossy()),
                    summary: err,
                    builtin: false,
                    kind: "check".into(),
                    inputs: vec![],
                }),
            }
        }
    }
    v
}

// ---------- input helpers ----------

fn num_in(inputs: &Value, id: &str, default: f64) -> Result<f64, String> {
    match inputs.get(id) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => n.as_f64().ok_or_else(|| format!("{id}: not a number")),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(default),
        // "nan" and "inf" parse as numbers in Rust, and every "is it too small?" check below lets
        // them through.
        Some(Value::String(s)) => s.trim().parse().ok().filter(|v: &f64| v.is_finite()).ok_or_else(|| format!("\"{s}\" is not a number ({id})")),
        Some(other) => Err(format!("{id}: expected a number, got {other}")),
    }
}

fn bool_in(inputs: &Value, id: &str, default: bool) -> bool {
    match inputs.get(id) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        _ => default,
    }
}

fn str_in(inputs: &Value, id: &str, default: &str) -> String {
    inputs.get(id).and_then(|v| v.as_str()).unwrap_or(default).to_string()
}

/// `[x, y, z]` or `{x, y, z}` (z optional); `None` if missing.
fn pos_in(inputs: &Value, id: &str) -> Option<[f64; 3]> {
    let v = inputs.get(id)?;
    let f = |x: Option<&Value>| x.and_then(|x| x.as_f64());
    match v {
        Value::Array(a) => Some([f(a.first())?, f(a.get(1))?, f(a.get(2)).unwrap_or(0.0)]),
        Value::Object(o) => Some([f(o.get("x"))?, f(o.get("y"))?, f(o.get("z")).unwrap_or(0.0)]),
        _ => None,
    }
}

fn need_job(ctx: &ToolContext) -> Result<(&str, &str), String> {
    let text = ctx.job_text.as_deref().ok_or("Open a G-code file first.")?;
    let name = ctx.job_name.as_deref().unwrap_or("job.nc");
    Ok((name, text))
}

fn stem_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ".nc"),
    }
}

fn is_trace(name: &str) -> bool {
    stem_ext(name).0.to_lowercase().ends_with("-trace")
}

/// `"sign-fast.nc"` + `"-fast"` -> `"sign-fast.nc"` (the suffix is not doubled).
pub fn suffixed_name(name: &str, suffix: &str) -> String {
    let (stem, ext) = stem_ext(name);
    let base = stem.strip_suffix(suffix).unwrap_or(stem);
    format!("{base}{suffix}{ext}")
}

fn transform_result(new_name: String, text: String, ctx: &ToolContext) -> ToolResult {
    let job = analyze(&new_name, &text, ctx.rapid_mm_min);
    ToolResult { job: Some(job), job_text: Some(text), ..Default::default() }
}

fn fmt_duration(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{} min {} s", s / 60, s % 60)
    } else {
        format!("{s} s")
    }
}

// ---------- built-ins ----------

fn run_trace(inputs: &Value, ctx: &ToolContext) -> Result<ToolResult, String> {
    let (name, text) = need_job(ctx)?;
    if is_trace(name) {
        return Err("This is already a trace file. Open the real file to make a trace.".into());
    }
    let hover = num_in(inputs, "hover", 12.7)?;
    if hover < 1.0 {
        return Err("Hover height must be at least 1 mm.".into());
    }
    let feed = match str_in(inputs, "feed_mode", "fixed").as_str() {
        "keep" => trace::FeedMode::Keep,
        "scale" => trace::FeedMode::Scale { factor: num_in(inputs, "feed_scale", 1.0)?.max(0.01) },
        _ => {
            let f = num_in(inputs, "feed", 3810.0)?;
            if f <= 0.0 {
                return Err("Trace feed must be more than 0.".into());
            }
            trace::FeedMode::Fixed { ipm: round6(f / 25.4) }
        }
    };
    let given = Some(num_in(inputs, "stock_top", 0.0)?);
    let (height, stock_top) = perimeter::hover_over(&analyze(name, text, ctx.rapid_mm_min), given, hover);
    let opts = trace::TraceOptions {
        hover_in: round6(height / 25.4),
        feed,
        keep_higher_retracts: bool_in(inputs, "keep_higher", true),
        source_name: Some(name.to_string()),
    };
    let mut r = trace::make_trace(text, &opts);
    let mut skipped = 0;
    if bool_in(inputs, "once", true) {
        let (t, n) = trace::each_path_once(&r.text);
        r.text = t;
        skipped = n;
    }
    let mut out = transform_result(trace::trace_name(name), r.text, ctx);
    out.message = Some(format!(
        "Trace ready: {} Z moves raised, {} spindle commands and {} tool changes removed{}. The spindle stays off. The bit hovers {}.",
        r.stats.z_raised,
        r.stats.spindle_removed,
        r.stats.tool_changes_removed,
        if skipped > 0 { format!(", {skipped} repeated passes skipped") } else { String::new() },
        hover_text(height, stock_top, ctx.units == "in")
    ));
    out.warnings = r.warnings;
    out.data = Some(serde_json::to_value(&r.stats).unwrap());
    Ok(out)
}

/// "12.7 mm above Z0", and how far that is above the stock when Z0 is below its top.
fn hover_text(height: f64, stock_top: f64, inches: bool) -> String {
    let len = |mm: f64| if inches { format!("{:.2} in", mm / 25.4) } else { format!("{mm:.1} mm") };
    if stock_top > 0.0 {
        format!("{} above Z0, {} above the stock", len(height), len(height - stock_top))
    } else {
        format!("{} above Z0", len(height))
    }
}

fn run_perimeter(inputs: &Value, ctx: &ToolContext) -> Result<ToolResult, String> {
    let (name, text) = need_job(ctx)?;
    let kind = match str_in(inputs, "kind", "organic").as_str() {
        "parts" => perimeter::TraceKind::Parts,
        "stock" => perimeter::TraceKind::Stock,
        _ => perimeter::TraceKind::Organic,
    };
    // The stock box comes from the UI (the job's own stock or the custom one): [x0, y0, x1, y1] mm.
    let stock = inputs.get("stock").and_then(Value::as_array).and_then(|a| {
        let v: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
        (v.len() == 4).then(|| [v[0], v[1], v[2], v[3]])
    });
    let opts = perimeter::PerimeterOptions {
        kind,
        hover_mm: num_in(inputs, "hover", 12.7)?,
        feed: num_in(inputs, "feed", 3810.0)?,
        offset_mm: num_in(inputs, "offset", 0.0)?,
        hug_mm: num_in(inputs, "hug", 25.4)?,
        part_gap_mm: num_in(inputs, "part_gap", 6.35)?,
        stock,
        stock_top: Some(num_in(inputs, "stock_top", 0.0)?),
        start_z: Some(ctx.pos[2]),
        source_name: Some(name.to_string()),
    };
    let r = perimeter::perimeter(text, &opts)?;
    let inches = ctx.units == "in";
    let len = |mm: f64| if inches { format!("{:.1} in", mm / 25.4) } else { format!("{:.0} mm", mm) };
    let secs = r.length_mm / opts.feed * 60.0 + r.hop_mm / ctx.rapid_mm_min.max(1.0) * 60.0;
    let size = format!("{} x {}", len(r.bounds[2] - r.bounds[0]), len(r.bounds[3] - r.bounds[1]));
    let what = match kind {
        perimeter::TraceKind::Organic => format!("One lap around the cut area, {} long ({size})", len(r.length_mm)),
        perimeter::TraceKind::Parts if r.loops.len() == 1 => format!("One lap around the part, {} long ({size})", len(r.length_mm)),
        perimeter::TraceKind::Parts => format!("One lap around each of {} parts, {} of travel", r.loops.len(), len(r.length_mm)),
        perimeter::TraceKind::Stock => format!("One lap around the edge of the stock, {} long ({size})", len(r.length_mm)),
    };
    Ok(ToolResult {
        message: Some(format!(
            "{what}, about {}. Spindle off, {}. Watch for clamps as it goes.",
            fmt_duration(secs),
            hover_text(r.hover_mm, r.stock_top, inches),
        )),
        warnings: r.warnings,
        gcode: Some(r.gcode),
        data: Some(json!({ "outline": r.outline, "loops": r.loops, "length_mm": r.length_mm, "bounds": r.bounds, "kind": kind, "hover": r.hover_mm })),
        ..Default::default()
    })
}

fn run_retract(inputs: &Value, ctx: &ToolContext) -> Result<ToolResult, String> {
    let (name, text) = need_job(ctx)?;
    if is_trace(name) {
        return Err("This is a trace file. Open the real file to change it.".into());
    }
    let info = retract::inspect(text);
    let scale = if info.units == "mm" { 1.0 } else { 1.0 / 25.4 }; // mm -> file units
    // 0 means not given: the file says where the top is, or Z0 is the top.
    let given = Some(round6(num_in(inputs, "stock_top", 0.0)? * scale)).filter(|v| *v > 0.0);
    let top = given.or(info.stock_top).unwrap_or(0.0).max(info.cut_top.unwrap_or(0.0)).max(0.0);
    let opts = retract::RetractOptions {
        retract: round6(top + num_in(inputs, "retract", 2.54)? * scale),
        clearance: round6(num_in(inputs, "clearance", 0.508)? * scale),
        stock_top: given,
        z_rapid: None,
    };
    let r = retract::rewrite(text, &opts)?;
    let mut out = transform_result(suffixed_name(name, "-fast"), r.text, ctx);
    out.message = Some(format!(
        "Changed {} retracts and {} plunges; saves about {} of air time.{}{}",
        r.stats.retracts,
        r.stats.plunges,
        fmt_duration(r.stats.saved_seconds()),
        if top > 0.0 {
            format!(" The bit now travels {} {} above Z0; the stock is {} {} high.", retract::fmt(opts.retract), r.units, retract::fmt(r.stock_top), r.units)
        } else {
            String::new()
        },
        if r.stats.kept_high > 0 { " Retracts before a tool change and at the end stay at full height." } else { "" }
    ));
    out.warnings = r.warnings;
    out.data = Some(json!({
        "stats": r.stats, "saved_seconds": r.stats.saved_seconds(),
        "orig": r.orig, "stock_top": r.stock_top, "units": r.units
    }));
    Ok(out)
}

/// A job bent to a height map has its heights worked out for the exact spots it cuts.
fn not_leveled(text: &str, doing: &str) -> Result<(), String> {
    if crate::autolevel::is_leveled(text) {
        return Err(format!("This job has been leveled with a height map, so its heights only fit the spots it was made for. {doing} the original file, then level it again."));
    }
    Ok(())
}

fn run_move(inputs: &Value, ctx: &ToolContext) -> Result<ToolResult, String> {
    let (name, text) = need_job(ctx)?;
    if is_trace(name) {
        return Err("This is a trace file. Open the real file to change it.".into());
    }
    not_leveled(text, "Move")?;
    let (dx, dy) = (num_in(inputs, "dx", 0.0)?, num_in(inputs, "dy", 0.0)?);
    if dx == 0.0 && dy == 0.0 {
        return Err("Enter how far to move the job.".into());
    }
    if dx.abs() > 5000.0 || dy.abs() > 5000.0 {
        return Err("That is further than any machine travels; check the numbers.".into());
    }
    let r = crate::shift::shift(text, dx, dy);
    // Moving twice keeps one "-moved" in the name.
    let new_name = if name.contains("-moved.") { name.to_string() } else { suffixed_name(name, "-moved") };
    let mut out = transform_result(new_name, r.text, ctx);
    out.message = Some(format!("Moved the job X {dx:+.2} mm, Y {dy:+.2} mm ({} lines changed).", r.changed));
    out.warnings = r.warnings;
    out.data = Some(json!({ "dx": dx, "dy": dy, "changed": r.changed }));
    Ok(out)
}

fn run_rotate(inputs: &Value, ctx: &ToolContext) -> Result<ToolResult, String> {
    let (name, text) = need_job(ctx)?;
    if is_trace(name) {
        return Err("This is a trace file. Open the real file to change it.".into());
    }
    not_leveled(text, "Turn")?;
    let mut angle = num_in(inputs, "angle", 0.0)?;
    let mut warnings = Vec::new();
    let mut measured = None;
    if angle == 0.0 {
        if let Some(p) = pos_in(inputs, "corner2") {
            let m = rotate::angle_from_corner(p[0], p[1]);
            if m.length < 50.0 {
                warnings.push(format!(
                    "The two corners are only {:.1} mm apart; the angle is not reliable. Was the first corner set as X0 Y0?",
                    m.length
                ));
            }
            angle = m.angle;
            measured = Some(m);
        }
    }
    if angle == 0.0 {
        return Err("Enter an angle, or measure the second corner.".into());
    }
    if angle.abs() > 45.0 {
        return Err(format!("{angle:.3} degrees is more than 45; check the corners."));
    }
    let r = rotate::rotate(text, &rotate::RotateOptions { angle, decimals: None });
    let mut out = transform_result(suffixed_name(name, "-rot"), r.text.clone(), ctx);
    out.message = Some(format!("Turned {} moves by {:.3}°.", r.changed, angle));
    warnings.extend(r.warnings.clone());
    out.warnings = warnings;
    out.data = Some(json!({
        "angle": angle,
        "edge": measured.as_ref().map(|m| m.edge.clone()),
        "length": measured.as_ref().map(|m| m.length),
        "changed": r.changed, "arcs": r.arcs, "before": r.before, "after": r.after
    }));
    Ok(out)
}

fn run_surfacing(inputs: &Value) -> Result<ToolResult, String> {
    let g = |id: &str, d: f64| num_in(inputs, id, d);
    let (w, l, bit) = (g("width", 300.0)?, g("length", 300.0)?, g("bit", 25.4)?);
    let (step_pct, depth, passes) = (g("stepover", 40.0)?, g("depth", 0.5)?, g("passes", 1.0)?.round());
    let (feed, plunge, rpm, safe) = (g("feed", 2500.0)?, g("plunge", 500.0)?, g("rpm", 18000.0)?, g("safe_z", 5.0)?);
    let along_x = str_in(inputs, "direction", "X") != "Y";
    for (n, v) in [("Width", w), ("Length", l), ("Bit diameter", bit), ("Depth per pass", depth), ("Feed", feed), ("Plunge feed", plunge)] {
        if v.is_nan() || v <= 0.0 {
            return Err(format!("{n} must be more than 0."));
        }
    }
    if !(1.0..=95.0).contains(&step_pct) {
        return Err("Stepover must be between 1 and 95 %.".into());
    }
    if !(1.0..=50.0).contains(&passes) {
        return Err("Passes must be between 1 and 50.".into());
    }
    if safe < 1.0 {
        return Err("Safe Z must be at least 1 mm.".into());
    }
    let n = |v: f64| crate::gcode::fmt_num(v, 3);
    let step = bit * step_pct / 100.0;
    // Rows from 0 to the far edge; the last row sits on the edge so the bit covers it.
    let (run, across) = if along_x { (w, l) } else { (l, w) };
    let rows = (across / step).ceil().max(1.0) as usize;
    let xy = |a: f64, b: f64| if along_x { format!("X{} Y{}", n(a), n(b)) } else { format!("X{} Y{}", n(b), n(a)) };
    let mut out = vec![
        format!("(Surfacing {} x {} mm, {} mm bit, {}% stepover, {} x {} mm deep)", n(w), n(l), n(bit), n(step_pct), passes, n(depth)),
        "G21 G90 G17".into(),
        format!("G0 Z{}", n(safe)),
        format!("M3 S{}", n(rpm)),
        // The router gets up to speed before it touches the wood.
        "G4 P3".into(),
    ];
    let mut length = 0.0;
    for p in 1..=passes as usize {
        let z = -depth * p as f64;
        out.push(format!("G0 {}", xy(0.0, 0.0)));
        out.push(format!("G1 Z{} F{}", n(z), n(plunge)));
        out.push(format!("F{}", n(feed)));
        for r in 0..=rows {
            let b = (r as f64 * step).min(across);
            let (a0, a1) = if r % 2 == 0 { (0.0, run) } else { (run, 0.0) };
            if r > 0 {
                out.push(format!("G1 {}", xy(a0, b)));
            }
            out.push(format!("G1 {}", xy(a1, b)));
            length += run + if r > 0 { step } else { 0.0 };
            if b >= across {
                break;
            }
        }
        out.push(format!("G0 Z{}", n(safe)));
    }
    out.push("M5".into());
    let secs = length / feed * 60.0;
    Ok(ToolResult {
        message: Some(format!("{} lines, about {} of cutting.", out.len(), fmt_duration(secs))),
        gcode: Some(out.join("\n")),
        data: Some(json!({ "rows": rows + 1, "cut_mm": length })),
        ..Default::default()
    })
}

/// Run a tool by id with the UI's input values.
pub fn run_tool(id: &str, inputs: Value, ctx: &ToolContext) -> Result<ToolResult, String> {
    let inputs = if inputs.is_null() { json!({}) } else { inputs };
    match id {
        "trace" => run_trace(&inputs, ctx),
        "perimeter" => run_perimeter(&inputs, ctx),
        "retract" => run_retract(&inputs, ctx),
        "rotate" => run_rotate(&inputs, ctx),
        "move" => run_move(&inputs, ctx),
        "surfacing" => run_surfacing(&inputs),
        _ if id.starts_with("plugin:") => run_plugin_tool(id, &inputs, ctx),
        _ => Err(format!("Unknown tool \"{id}\".")),
    }
}

fn run_plugin_tool(id: &str, inputs: &Value, ctx: &ToolContext) -> Result<ToolResult, String> {
    let dir = ctx.plugin_dir.as_deref().ok_or("No plug-in folder is set.")?;
    let plugin = plugins::load_plugins(dir)
        .into_iter()
        .find_map(|r| match r {
            Ok(p) if p.id == id => Some(Ok(p)),
            Err((path, e)) if plugins::plugin_id(&path) == id => Some(Err(e)),
            _ => None,
        })
        .ok_or_else(|| format!("Plug-in \"{id}\" was not found in {}.", dir.display()))??;
    if plugin.info.kind == "transform" && ctx.job_text.is_none() {
        return Err("Open a G-code file first.".into());
    }
    let o = plugins::run_plugin(&plugin, inputs, ctx)?;
    let mut res = ToolResult { warnings: o.warnings, data: o.data, gcode: o.gcode, ..Default::default() };
    let mut message: Vec<String> = o.message.into_iter().collect();
    message.extend(o.log);
    if !message.is_empty() {
        res.message = Some(message.join("\n"));
    }
    if let Some(text) = o.job {
        let name = match o.job_name {
            Some(n) if !n.trim().is_empty() => n,
            _ => {
                let stem = id.trim_start_matches("plugin:");
                suffixed_name(ctx.job_name.as_deref().unwrap_or("job.nc"), &format!("-{stem}"))
            }
        };
        let t = transform_result(name, text, ctx);
        res.job = t.job;
        res.job_text = t.job_text;
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign_ctx() -> ToolContext {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sign.nc")).unwrap();
        ToolContext { job_name: Some("sign.nc".into()), job_text: Some(text), ..Default::default() }
    }

    #[test]
    fn builtins_listed_and_json_shape() {
        let t = list_tools(None);
        let ids: Vec<&str> = t.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["trace", "perimeter", "retract", "rotate", "move", "surfacing"]);
        let j = serde_json::to_value(&t[0]).unwrap();
        assert_eq!(j["inputs"][0]["type"], "number");
        assert_eq!(j["inputs"][0]["unit"], "mm");
        assert!(j["inputs"][0].get("options").is_none());
        assert_eq!(j["builtin"], true);
    }

    #[test]
    fn trace_tool_on_sign() {
        let r = run_tool("trace", json!({}), &sign_ctx()).unwrap();
        let job = r.job.unwrap();
        assert_eq!(job.name, "sign-trace.nc");
        let text = r.job_text.unwrap();
        // The defaults (12.7 mm hover, 3810 mm/min) are 0.5 in and 150 in/min.
        assert!(text.contains("(Spindle stays OFF. Tool hovers 0.5 in above Z0. This file does not cut.)"));
        assert!(text.contains("(All cutting moves run at 150 in/min.)"));
        assert!(!text.contains("M03"));
        assert!(job.bounds.unwrap().min[2] >= 12.7 - 1e-6);
        let ctx = ToolContext { job_name: Some("sign-trace.nc".into()), ..sign_ctx() };
        assert!(run_tool("trace", json!({}), &ctx).is_err());
        assert!(run_tool("trace", json!({}), &ToolContext::default()).unwrap_err().contains("Open a G-code file"));
        // JSON never carries the job text.
        let r = run_tool("trace", json!({"feed_mode": "keep"}), &sign_ctx()).unwrap();
        assert!(serde_json::to_value(&r).unwrap().get("job_text").is_none());
    }

    #[test]
    fn retract_tool_on_sign_matches_sign_fast() {
        let r = run_tool("retract", json!({"retract": 2.54, "clearance": 0.508}), &sign_ctx()).unwrap();
        let want = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sign-fast.nc")).unwrap();
        assert_eq!(r.job_text.unwrap(), want);
        assert_eq!(r.job.unwrap().name, "sign-fast.nc");
        assert!(r.message.unwrap().contains("saves about"));
        let e = run_tool("retract", json!({"retract": 20}), &sign_ctx()).unwrap_err();
        assert!(e.contains("already retracts"), "{e}");
    }

    /// A 20 mm board with Z zero on the table: 16 mm down to -0.2, travelling at 30.
    const ON_TABLE: &str = "G21 G90\nG0 Z30\nG0 X0 Y0\nG1 Z16 F300\nX50 F2000\nG0 Z30\nG0 X0\nG1 Z8 F300\nX50\nG0 Z30\nG0 X0\nG1 Z-0.2\nX50\nG0 Z30\nM30\n";

    fn ctx_for(text: &str) -> ToolContext {
        ToolContext { job_name: Some("job.nc".into()), job_text: Some(text.into()), ..Default::default() }
    }

    #[test]
    fn heights_are_measured_from_the_stock_when_zero_is_on_the_table() {
        let said = format!("(stockMin:0mm, 0mm, 0mm)\n(stockMax:50mm, 20mm, 20mm)\n{ON_TABLE}");
        // Faster retracts: 2.54 above the stock, not above Z0.
        let r = run_tool("retract", json!({}), &ctx_for(&said)).unwrap();
        let text = r.job_text.unwrap();
        assert!(text.contains("\nG0Z22.54\n") && text.contains("\nG0Z20.508\nG1Z8.0F300\n"), "{text}");
        assert!(r.message.unwrap().contains("22.54 mm above Z0; the stock is 20.0 mm high"));
        // The file doesn't say: refused until the height is typed in.
        assert!(run_tool("retract", json!({}), &ctx_for(ON_TABLE)).unwrap_err().contains("not the top of the stock"));
        let r = run_tool("retract", json!({ "stock_top": 20 }), &ctx_for(ON_TABLE)).unwrap();
        assert!(r.job_text.unwrap().contains("\nG0Z22.54\n"));

        // Trace and the dry run hover above the stock, up to the height the job itself uses.
        let lowest = |g: &str| -> f64 { analyze("t", g, 5000.0).segs.iter().skip(2).step_by(3).fold(f64::MAX, |m, z| m.min(*z as f64)) };
        for (text, hover, want) in [(said.as_str(), 5.0, 25.0), (said.as_str(), 12.7, 30.0), (ON_TABLE, 5.0, 21.0)] {
            let r = run_tool("perimeter", json!({ "hover": hover }), &ctx_for(text)).unwrap();
            assert!((lowest(&r.gcode.unwrap()) - want).abs() < 1e-4, "{:?}", r.message);
            assert_eq!(r.data.unwrap()["hover"], want);
            let r = run_tool("trace", json!({ "hover": hover }), &ctx_for(text)).unwrap();
            assert!((lowest(&r.job_text.unwrap()) - want).abs() < 1e-3, "{:?}", r.message);
        }
        // The app's own Stock setup counts too.
        let r = run_tool("perimeter", json!({ "hover": 5, "stock_top": 24 }), &ctx_for(ON_TABLE)).unwrap();
        assert!(r.message.unwrap().contains("29.0 mm above Z0, 5.0 mm above the stock"));
        // Zero on top: the hover is the hover.
        let r = run_tool("perimeter", json!({}), &sign_ctx()).unwrap();
        assert!(r.message.unwrap().contains("Spindle off, 12.7 mm above Z0."));
    }

    #[test]
    fn a_leveled_job_is_not_moved_turned_or_lowered() {
        let text = format!("(Gantry level map: x0=0 y0=0 dx=10 dy=10 nx=2 ny=2 ref=0)\n{}", ON_TABLE);
        for (id, inputs) in [("move", json!({ "dx": 5 })), ("rotate", json!({ "angle": 2 })), ("retract", json!({ "stock_top": 20 }))] {
            assert!(run_tool(id, inputs, &ctx_for(&text)).unwrap_err().contains("leveled"), "{id}");
        }
        assert!(run_tool("trace", json!({}), &ctx_for(&text)).is_ok());
    }

    #[test]
    fn numbers_must_be_numbers() {
        for bad in ["nan", "inf", "-inf", "1e999", "ten"] {
            assert!(run_tool("perimeter", json!({ "hover": bad }), &sign_ctx()).unwrap_err().contains("not a number"), "{bad}");
        }
        assert!(run_tool("perimeter", json!({ "hover": " 12.7 " }), &sign_ctx()).is_ok());
    }

    #[test]
    fn rotate_tool_by_angle_and_corner() {
        let r = run_tool("rotate", json!({"angle": 1.5}), &sign_ctx()).unwrap();
        assert_eq!(r.job.unwrap().name, "sign-rot.nc");
        let r2 = run_tool("rotate", json!({"corner2": [300.0, 7.854, 0.0]}), &sign_ctx()).unwrap();
        let a = r2.data.unwrap()["angle"].as_f64().unwrap();
        assert!((a - 1.4996).abs() < 1e-3, "{a}");
        let short = run_tool("rotate", json!({"corner2": {"x": 20.0, "y": 1.0}}), &sign_ctx()).unwrap();
        assert!(short.warnings[0].contains("only 20.0 mm apart"));
        assert!(run_tool("rotate", json!({}), &sign_ctx()).is_err());
        assert_eq!(suffixed_name("sign-rot.nc", "-rot"), "sign-rot.nc");
    }

    #[test]
    fn surfacing_generates_a_covering_raster() {
        let r = run_tool("surfacing", json!({"width": 100, "length": 50, "bit": 20, "stepover": 50, "passes": 2}), &ToolContext::default()).unwrap();
        let g = r.gcode.unwrap();
        let a = analyze("s.nc", &g, 5000.0);
        let b = a.bounds.unwrap();
        assert_eq!(b.min, [0.0, 0.0, -1.0]);
        assert_eq!([b.max[0], b.max[1]], [100.0, 50.0]);
        assert!(a.warnings.is_empty(), "{:?}", a.warnings);
        assert!(g.starts_with("(Surfacing"));
        assert!(g.ends_with("M5"));
        assert!(run_tool("surfacing", json!({"stepover": 0}), &ToolContext::default()).is_err());
        assert!(run_tool("nope", json!({}), &ToolContext::default()).is_err());
    }

    #[test]
    fn plugins_in_a_folder() {
        let dir = std::env::temp_dir().join(format!("gantry-tools-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let examples = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/plugins");
        for f in std::fs::read_dir(examples).unwrap() {
            let p = f.unwrap().path();
            std::fs::copy(&p, dir.join(p.file_name().unwrap())).unwrap();
        }
        std::fs::write(dir.join("broken.rhai"), "fn info() {").unwrap();
        std::fs::write(dir.join("notes.txt"), "not a plug-in").unwrap();
        let tools = list_tools(Some(&dir));
        let ids: Vec<&str> = tools.iter().map(|t| t.id.as_str()).collect();
        assert!(ids.contains(&"plugin:feed-scaler"), "{ids:?}");
        assert!(ids.contains(&"plugin:surfacing-pattern"), "{ids:?}");
        let broken = tools.iter().find(|t| t.id == "plugin:broken").unwrap();
        assert!(broken.name.contains("not working"));
        assert_eq!(tools.len(), 6 + 3);

        let ctx = ToolContext { plugin_dir: Some(dir.clone()), ..sign_ctx() };
        // Feed scaler halves every F word.
        let r = run_tool("plugin:feed-scaler", json!({"factor": 0.5}), &ctx).unwrap();
        let job = r.job.unwrap();
        assert_eq!(job.name, "sign-feed-scaler.nc");
        let orig = analyze("sign.nc", ctx.job_text.as_deref().unwrap(), 5000.0);
        assert!((job.feeds[1] - orig.feeds[1] * 0.5).abs() < 1e-6);
        assert!((job.feeds[0] - orig.feeds[0] * 0.5).abs() < 1e-6);
        assert!(job.est_ms > orig.est_ms);
        // Surfacing pattern generates G-code.
        let r = run_tool("plugin:surfacing-pattern", json!({"width": 60, "length": 40}), &ctx).unwrap();
        let g = r.gcode.unwrap();
        let a = analyze("s.nc", &g, 5000.0);
        let b = a.bounds.unwrap();
        assert!((b.max[0] - 60.0).abs() < 1e-6 && (b.max[1] - 40.0).abs() < 1e-6, "{b:?}");
        assert!(run_tool("plugin:broken", json!({}), &ctx).is_err());
        assert!(run_tool("plugin:missing", json!({}), &ctx).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
