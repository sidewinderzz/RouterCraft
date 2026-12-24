//! Glue between the API and gantry-tools: the Tools panel, probing, BitSetter, the screw
//! check and the material-removal heightmap.

use crate::api::Api;
use gantry_tools::heightmap::{Cutter, Stock, StockSpec};
use crate::events::{console, toast, Event};
use crate::machine::Machine;
use crate::setup::{self, Plate};
use crate::Sink;
use gantry_tools::probe::{self, BitSetterConfig, BitSetterState, BoreProbe, BoreStep, Corner, ZProbe};
use std::time::{Duration, Instant};
use gantry_tools::screws::{find_hits, Screw};
use gantry_tools::tools::{list_tools, run_tool, ToolContext, ToolInfo, ToolInput, ToolResult};
use serde_json::{json, Value};

fn num_input(id: &str, label: &str, default: f64, help: &str) -> ToolInput {
    ToolInput {
        id: id.into(),
        label: label.into(),
        kind: "number".into(),
        default: Some(json!(default)),
        unit: Some("mm".into()),
        options: None,
        help: if help.is_empty() { None } else { Some(help.into()) },
    }
}

/// Tools that need the machine, so they live here rather than in gantry-tools.
fn machine_tools() -> Vec<ToolInfo> {
    let zp = ZProbe::default();
    let bp = BoreProbe::default();
    vec![
        ToolInfo {
            id: "probe_z".into(),
            name: "Z probe".into(),
            summary: "Touch plate on the stock sets Z zero".into(),
            builtin: true,
            kind: "generate".into(),
            inputs: vec![
                ToolInput {
                    id: "sits".into(),
                    label: "BitZero".into(),
                    kind: "select".into(),
                    default: Some(json!("flat on top")),
                    unit: None,
                    options: Some(vec!["flat on top".into(), "hooked on a corner".into()]),
                    help: Some("Hooked over a corner or an edge the BitZero sits lower than lying flat, so the two need different heights. With the wrong one, Z zero is off by the difference: 2.5 mm on a BitZero V2.".into()),
                },
                num_input("plate_mm", "Height lying flat", zp.plate_mm, "Top of the plate above the stock when it lies flat (BitZero V2: 15.5 mm)"),
                num_input("corner_mm", "Height on a corner", bp.plate_mm, "Top of a BitZero above the stock when it is hooked on a corner or edge (V2: 13 mm)"),
            ],
        },
        ToolInfo {
            id: "probe_xyz".into(),
            name: "XYZ probe (BitZero bore)".into(),
            summary: "BitZero on a stock corner: finds the bore center for X0 Y0, then probes the top for Z0".into(),
            builtin: true,
            kind: "generate".into(),
            inputs: vec![
                ToolInput {
                    id: "corner".into(),
                    label: "Stock corner".into(),
                    kind: "select".into(),
                    default: Some(json!("front-left")),
                    unit: None,
                    options: Some(vec!["front-left".into(), "front-right".into(), "back-left".into(), "back-right".into()]),
                    help: Some("The corner the BitZero hooks over. The Z touch moves toward the inside of the stock.".into()),
                },
                num_input("plate_mm", "Plate height", bp.plate_mm, "Plate top above the stock top when hooked on the corner (BitZero V2: 13 mm)"),
                num_input("search_mm", "Bore search", bp.search, "How far to look for each bore wall"),
            ],
        },
        ToolInfo {
            id: "bitsetter_first".into(),
            name: "BitSetter: first bit".into(),
            summary: "Measure the bit you zeroed Z with".into(),
            builtin: true,
            kind: "generate".into(),
            inputs: vec![],
        },
        ToolInfo {
            id: "bitsetter_new".into(),
            name: "BitSetter: new bit".into(),
            summary: "Measure the new bit and shift Z zero to match".into(),
            builtin: true,
            kind: "generate".into(),
            inputs: vec![],
        },
    ]
}

pub fn list(api: &Api) -> Result<Value, String> {
    let mut all = machine_tools();
    all.extend(list_tools(Some(&api.data_dir().join("tools"))));
    serde_json::to_value(all).map_err(|e| e.to_string())
}

fn f(inputs: &Value, k: &str, default: f64) -> f64 {
    inputs.get(k).and_then(Value::as_f64).unwrap_or(default)
}

/// Probe Z set to "flat on top" with the bit right next to work X0 Y0: a BitZero is easily
/// still hooked on the corner there, where it sits lower. Zeroed with the flat height, every cut
/// goes deeper by the difference. Warn when the bit is within 40 mm of X0 Y0.
fn corner_warning(mpos: [f64; 3], wco: [f64; 3], flat_mm: f64, corner_mm: f64) -> Option<String> {
    let deeper = flat_mm - corner_mm;
    if deeper.abs() < 0.05 || (wco[0] == 0.0 && wco[1] == 0.0) {
        return None;
    }
    let (x, y) = (mpos[0] - wco[0], mpos[1] - wco[1]);
    let d = x.hypot(y);
    (d < 40.0).then(|| {
        format!(
            "The bit is only {d:.0} mm from X0 Y0, where the BitZero hooks over the corner. This probe uses the FLAT height ({flat_mm} mm). If the plate is hooked on the corner, cancel and choose \"hooked on a corner\" ({corner_mm} mm), or Z zero will be {:.1} mm ({:.2} in) too {} and every cut that much {}.",
            deeper.abs(),
            deeper.abs() / 25.4,
            if deeper > 0.0 { "low" } else { "high" },
            if deeper > 0.0 { "deeper" } else { "shallower" },
        )
    })
}

fn generated(lines: Vec<String>, message: &str) -> Result<Value, String> {
    let r = ToolResult { message: Some(message.into()), gcode: Some(lines.join("\n")), ..Default::default() };
    serde_json::to_value(r).map_err(|e| e.to_string())
}

pub fn bitsetter_state(api: &Api) -> BitSetterState {
    api.read_data("bitsetter.json").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// The square around the BitSetter where nothing but the measurement may go down: 30 mm each
/// way, and lower than 15 mm below the safe height. `None`: no BitSetter, or not set up yet.
pub(crate) fn bitsetter_keepout(api: &Api) -> Option<crate::guard::Keepout> {
    let prefs = api.prefs();
    let [x, y] = crate::setup::bitsetter(&prefs)?;
    Some(crate::guard::Keepout { x, y, half: 30.0, z_min: crate::setup::safe_z(&prefs).min(0.0) - 15.0 })
}

fn bitsetter_config(api: &Api) -> Result<BitSetterConfig, String> {
    api.has_home("Measuring a bit on the BitSetter")?;
    let prefs = api.prefs();
    if !crate::setup::has_bitsetter(&prefs) {
        return Err("This machine is set up without a BitSetter. If it has one, say so in Settings, on the Machine tab.".into());
    }
    let snap = api.machine().snapshot();
    let number = |k: &str| snap.settings.get(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| *v > 0.0);
    let mut c = BitSetterConfig { at: crate::setup::bitsetter(&prefs), safe_z_machine: crate::setup::safe_z(&prefs), x_range: snap.range[0], ..Default::default() };
    // Look for the button down to just short of the end of Z travel.
    if let Some([low, _]) = snap.range[2] {
        c.travel = c.travel.min(c.safe_z_machine - (low + 1.0));
    }
    if let Some(f) = prefs.get("bitsetterSeekFeed").and_then(Value::as_f64).filter(|f| f.is_finite()) {
        c.fast = f.clamp(100.0, 1500.0);
    }
    // Go down quickly to this far above where the last bit touched (0 = probe the whole way at
    // the first touch feed). Only when the machine is homed, so machine Z means what it meant
    // last time.
    let above = prefs.get("bitsetterApproachMm").and_then(Value::as_f64).filter(|f| f.is_finite()).unwrap_or(25.4);
    if above >= 5.0 && snap.homed {
        c.approach_mz = bitsetter_state(api).reference_mz.map(|z| z + above);
    }
    // Both ways down are probe moves that stop when the button trips. Neither goes faster than
    // this Z axis can stop in.
    if let Some(a) = number("$122") {
        let safe = probe::button_feed(a);
        c.fast = c.fast.min(safe).max(50.0);
        c.approach_feed = safe.min(number("$112").unwrap_or(3000.0)).max(c.fast);
    }
    Ok(c)
}

/// Feed of the first touch down onto the BitZero (mm/min). The bit meets the plate at this
/// speed, because nothing knows how far away the plate is until that touch.
fn bitzero_touch_feed(api: &Api) -> f64 {
    api.prefs().get("bitzeroTouchFeed").and_then(Value::as_f64).filter(|f| f.is_finite()).map(|f| f.clamp(25.0, 800.0)).unwrap_or(probe::Z_FAST)
}

/// Put the user's units and distance mode back after a probe sequence (they end in G21 G90).
fn restore_modes(api: &Api, mut lines: Vec<String>) -> Vec<String> {
    if let Some(r) = api.modal_text().as_deref().and_then(probe::restore_from_gc) {
        if r != "G21 G90" {
            lines.push(r);
        }
    }
    lines
}

pub fn run(api: &Api, id: &str, inputs: Value) -> Result<Value, String> {
    let snap = api.machine().snapshot();
    match id {
        "probe_z" => {
            let prefs = api.prefs();
            let plate = setup::plate(&prefs);
            let [flat, corner] = setup::plate_heights(&prefs);
            let (flat, corner) = (f(&inputs, "plate_mm", flat), f(&inputs, "corner_mm", corner));
            // Only a BitZero can sit in two ways.
            let hooked = plate == Plate::BitZero && inputs.get("sits").and_then(Value::as_str) == Some("hooked on a corner");
            let (what, how) = match plate {
                Plate::None => return Err("This machine is set up without a touch plate. If it has one, say so in Settings, on the Machine tab.".into()),
                Plate::Flat => ("touch plate", "lying flat on the stock"),
                Plate::BitZero if hooked => ("BitZero", "hooked on a corner or edge of the stock"),
                Plate::BitZero => ("BitZero", "lying flat on top of the stock, not hooked on a corner"),
            };
            let plate_mm = if hooked { corner } else { flat };
            let p = ZProbe { plate_mm, fast: bitzero_touch_feed(api), ..ZProbe::default() };
            let mut r = ToolResult {
                message: Some(format!("Z probe with the {what} {how} ({plate_mm} mm). The bit moves down until it touches the plate, then sets Z zero.")),
                gcode: Some(restore_modes(api, probe::z_probe(&p)?).join("\n")),
                ..Default::default()
            };
            if plate == Plate::BitZero && !hooked {
                r.warnings.extend(corner_warning(snap.mpos, snap.wco, flat, corner));
            }
            serde_json::to_value(r).map_err(|e| e.to_string())
        }
        "probe_xyz" => {
            let prefs = api.prefs();
            if setup::plate(&prefs) != Plate::BitZero {
                return Err("This machine is set up without a BitZero. If it has one, say so in Settings, on the Machine tab.".into());
            }
            let d = BoreProbe { plate_mm: setup::plate_heights(&prefs)[1], ..BoreProbe::default() };
            let corner = inputs.get("corner").and_then(Value::as_str).and_then(Corner::parse).unwrap_or_default();
            let p = BoreProbe { corner, plate_mm: f(&inputs, "plate_mm", d.plate_mm), search: f(&inputs, "search_mm", d.search), z_fast: bitzero_touch_feed(api), zero_x: f(&inputs, "zero_x", 0.0), zero_y: f(&inputs, "zero_y", 0.0), ..d };
            p.validate()?;
            if !(p.zero_x.is_finite() && p.zero_y.is_finite()) {
                return Err("Zero offsets must be numbers".into());
            }
            let xy_only = inputs.get("xy_only").and_then(Value::as_bool) == Some(true);
            if inputs.get("go").and_then(Value::as_bool) != Some(true) {
                // Preview for the confirm dialog; the UI calls again with go: true.
                let r = ToolResult {
                    message: Some(if xy_only {
                        format!(
                            "Start with the BitZero on the {} corner of the stock, the bit lowered inside the bore without touching it, router off, magnet on. Finds the corner in X and Y only: no Z touch, and no zero changes.",
                            corner.label()
                        )
                    } else {
                        format!(
                            "Start with the BitZero on the {} corner of the stock, the bit lowered inside the bore without touching it, router off, magnet on.",
                            corner.label()
                        )
                    }),
                    gcode: Some(if xy_only { p.preview_xy() } else { p.preview() }),
                    data: Some(json!({ "routine": "bore" })),
                    ..Default::default()
                };
                return serde_json::to_value(r).map_err(|e| e.to_string());
            }
            if snap.state != "Idle" {
                return Err(format!("The machine must be Idle to probe (it is {}).", snap.state));
            }
            api.probe_open()?;
            let m = api.machine().clone();
            let sink = api.sink();
            std::thread::spawn(move || if xy_only { run_bore_xy(m, sink, p) } else { run_bore(m, sink, p) });
            let r = ToolResult { message: Some("Probing…".into()), ..Default::default() };
            serde_json::to_value(r).map_err(|e| e.to_string())
        }
        "bitsetter_first" => {
            // Never goes back: parks at safe Z beside the BitSetter and waits.
            let lines = restore_modes(api, probe::bitsetter_first(&bitsetter_config(api)?, None)?);
            api.expect_bitsetter(&lines);
            generated(lines, "Measures this bit on the BitSetter and remembers it as the reference.")
        }
        "bitsetter_new" => {
            let lines = restore_modes(api, probe::bitsetter_new(&bitsetter_config(api)?, &bitsetter_state(api), snap.wco[2], None)?);
            api.expect_bitsetter(&lines);
            generated(lines, "Measures the new bit and shifts Z zero so it cuts at the same depth.")
        }
        "bitsetter_measure" => {
            // One button: works out whether this bit is the reference or Z zero has to follow it.
            use probe::BitPlan;
            bitsetter_config(api)?;
            let st = bitsetter_state(api);
            let plan = match inputs.get("mode").and_then(Value::as_str).unwrap_or("auto") {
                "reference" => BitPlan::Reference,
                "shift" => BitPlan::Shift,
                _ => st.plan(snap.wco[2]),
            };
            let (lines, plan_name, msg) = match plan {
                BitPlan::Ask => {
                    let r = ToolResult { data: Some(json!({ "plan": "ask" })), ..Default::default() };
                    return serde_json::to_value(r).map_err(|e| e.to_string());
                }
                BitPlan::Reference => {
                    // Never goes back: it parks beside the BitSetter at safe Z and waits.
                    (
                        probe::bitsetter_first(&bitsetter_config(api)?, None)?,
                        "reference",
                        "Measures this bit and remembers its length. Z zero is not changed, so Z zero must be set with this bit (before or after).",
                    )
                }
                BitPlan::Shift => {
                    (
                        probe::bitsetter_new(&bitsetter_config(api)?, &st, snap.wco[2], None)?,
                        "shift",
                        "Measures this bit and moves Z zero by the difference from the last bit measured, so it cuts at the same depth. With the same bit, Z zero stays where it is.",
                    )
                }
            };
            let lines = restore_modes(api, lines);
            api.expect_bitsetter(&lines);
            let r = ToolResult { message: Some(msg.into()), gcode: Some(lines.join("\n")), data: Some(json!({ "plan": plan_name })), ..Default::default() };
            serde_json::to_value(r).map_err(|e| e.to_string())
        }
        "screw_check" => {
            let Some(a) = api.job_struct() else { return Ok(json!({ "warnings": [], "data": { "hits": [] } })) };
            let mut screws: Vec<Screw> = api.read_data("screws.json").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
            // One marked before the controller last started can be anywhere (the screen says so).
            screws.retain(|s| snap.knows(s.place.as_deref()));
            let bit = f(&inputs, "bit_dia", 6.35);
            let head = f(&inputs, "head_dia", 10.16);
            let extra = f(&inputs, "extra", 3.175);
            // Preview of Move job: the job shifted by `shift` is the screws shifted the other way.
            let mut wco = snap.wco;
            if let Some(sh) = inputs.get("shift").and_then(Value::as_array) {
                for (i, v) in sh.iter().take(2).enumerate() {
                    wco[i] += v.as_f64().filter(|v| v.is_finite()).unwrap_or(0.0);
                }
            }
            let hits = find_hits(&a, &screws, wco, bit, head, extra);
            let warnings: Vec<String> = hits.iter().map(|h| format!("This job runs into {} (line {}).", h.label, h.line)).collect();
            let hits_json: Vec<Value> = hits.iter().map(|h| json!({ "screw_id": h.screw_id, "line": h.line, "distance_mm": h.distance_mm })).collect();
            Ok(json!({ "warnings": warnings, "data": { "hits": hits_json } }))
        }
        "heightmap" => heightmap_tool(api, &inputs),
        _ => {
            let (job_name, job_text) = match api.job_text() {
                Some((n, t)) => (Some(n), Some(t)),
                None => (None, None),
            };
            let ctx = ToolContext {
                job_name,
                job_text,
                pos: [snap.mpos[0] - snap.wco[0], snap.mpos[1] - snap.wco[1], snap.mpos[2] - snap.wco[2]],
                mpos: snap.mpos,
                units: api.prefs().get("units").and_then(Value::as_str).unwrap_or("mm").to_string(),
                rapid_mm_min: api.prefs().get("rapidRate").and_then(Value::as_f64).unwrap_or(5000.0),
                plugin_dir: Some(api.data_dir().join("tools")),
            };
            let mut r = run_tool(id, inputs, &ctx)?;
            let mut out = serde_json::to_value(&r).map_err(|e| e.to_string())?;
            if let Some(text) = r.job_text.take() {
                // Transform tool: its output becomes the loaded job.
                let name = r.job.as_ref().map(|j| j.name.clone()).unwrap_or_else(|| "tool-output.nc".into());
                let origin = api.job_copy();
                let analysis = api.load_changed(&name, &text)?;
                if id == "trace" {
                    // The trace is a stand-in: keep the real job so it can be put back.
                    *api.trace_origin.lock().unwrap() = origin;
                }
                out["job"] = analysis;
            }
            Ok(out)
        }
    }
}

/// Send one step of a probe routine and wait for it. Returns the PRB position on `axis`
/// for touch steps.
fn routine_step(m: &Machine, step: BoreStep, label: &str) -> Result<Option<f64>, String> {
    let before = m.snapshot().blocks_done;
    let (lines, axis) = match step {
        BoreStep::Touch { axis, lines } => (lines, Some(axis)),
        BoreStep::Move(lines) => (lines, None),
    };
    m.send_lines(lines, label)?;
    let t0 = Instant::now();
    loop {
        let s = m.snapshot();
        if !s.connected {
            return Err("the machine disconnected".into());
        }
        if s.blocks_done > before && !s.block_running {
            if !s.last_block_ok {
                return Err("a step didn't finish (see the console)".into());
            }
            return match axis {
                None => Ok(None),
                Some(a) => match s.last_probe {
                    Some((p, true)) => Ok(Some(p[a])),
                    _ => Err("the probe didn't touch".into()),
                },
            };
        }
        if t0.elapsed() > Duration::from_secs(120) {
            return Err("a step took more than 2 minutes".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Find the bore centre: X walls, Y walls, X walls again. Ends at the centre (machine X, Y).
fn bore_centre(m: &Machine, sink: &Sink, p: &BoreProbe, label: &str) -> Result<[f64; 2], String> {
    let mut c = [0.0; 2];
    for axis in [0usize, 1, 0] {
        let (lo, hi) = p.walls(axis);
        let a = routine_step(m, lo, label)?.ok_or("no touch")?;
        let b = routine_step(m, hi, label)?.ok_or("no touch")?;
        let s = m.snapshot();
        routine_step(m, p.centre(axis, a, b, s.no_home.then_some(s.wco[axis]))?, label)?;
        c[axis] = (a + b) / 2.0;
        sink(console("info", format!("{label}: {} walls at {a:.3} and {b:.3}, center {:.3}", if axis == 0 { "X" } else { "Y" }, (a + b) / 2.0)));
    }
    Ok(c)
}

/// XY-only bore probe for Square to stock: find the corner, lift out, report it. No zero changes.
fn run_bore_xy(m: Machine, sink: Sink, p: BoreProbe) {
    let label = "XY probe";
    let r = bore_centre(&m, &sink, &p, label).and_then(|c| {
        routine_step(&m, BoreStep::Move(p.lift_out()), label)?;
        Ok(c)
    });
    match r {
        Ok(c) => {
            sink(Event::Bore { corner: p.corner.label(), centre: c });
            sink(toast("info", format!("{label}: found the {} corner at machine X{:.3} Y{:.3}. Zero was not changed.", p.corner.label(), c[0], c[1])));
        }
        Err(e) => sink(toast("error", format!("{label} stopped: {e}. The corner was not measured."))),
    }
}

/// BitZero bore probe: X walls, Y walls, X walls again, then Z on the square top.
fn run_bore(m: Machine, sink: Sink, p: BoreProbe) {
    let label = "XYZ probe";
    let r = (|| -> Result<(), String> {
        bore_centre(&m, &sink, &p, label)?;
        routine_step(&m, BoreStep::Move(p.finish()), label)?;
        Ok(())
    })();
    match r {
        Ok(()) if p.zero_x.abs() < 1e-6 && p.zero_y.abs() < 1e-6 => sink(toast("info", format!("{label}: X0 Y0 is the {} corner, Z0 is the stock top.", p.corner.label()))),
        Ok(()) => sink(toast(
            "info",
            format!("{label}: measured the {} corner (now X{:.3} Y{:.3} mm), so X0 Y0 stays on the job's own zero. Z0 is the stock top.", p.corner.label(), p.zero_x, p.zero_y),
        )),
        Err(e) => sink(toast("error", format!("{label} stopped: {e}. Zero was not fully set."))),
    }
}

// ---------------------------------------------------------------- material removal view

/// The stock simulated so far. Kept between calls so a running job only cuts the lines
/// that finished since the last call, and only the changed tiles go to the UI.
struct HeightmapCache {
    key: u64,
    job: std::sync::Arc<gantry_tools::gcode::Analysis>,
    spec: StockSpec,
    level: bool,
    cutter: Cutter,
    /// bits by tool number, for moves after a tool change
    cutters: Vec<(u32, Cutter)>,
    /// segments cut so far
    seg: usize,
    stock: Stock,
}

static HEIGHTMAP: std::sync::Mutex<Option<HeightmapCache>> = std::sync::Mutex::new(None);
static HEIGHTMAP_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Grid nodes over the area the job cuts, unless the UI asks for fewer. 16 million puts a
/// 24 x 24 in board on a 0.15 mm grid and a 12 in sign on about 0.07 mm.
pub(crate) const PREVIEW_NODES: f64 = 16_000_000.0;
/// Never finer than this (mm): finer adds nothing a person can see.
pub(crate) const PREVIEW_FINEST: f64 = 0.02;

/// `heightmap` tool: the cut preview. Inputs: `bit_dia`, `bit_type`, `v_angle` (Settings'
/// bit, for moves no known bit cuts), `upto_line`, `stock` (Stock setup, work mm), then
/// either `res` (grid spacing, mm) or `max_nodes`, and `max_side` (the GPU's texture limit).
/// `have_key` + `have_seg` (from the last reply) ask for only the changed tiles (`patch`).
///
/// The grid covers the part of the stock the job can reach, not the whole board; `stock`
/// in the reply is the whole board so the UI can draw the rest flat. Depths are below the
/// stock's own top, which for a job bent to a height map is the measured surface.
fn heightmap_tool(api: &Api, inputs: &Value) -> Result<Value, String> {
    use crate::cutsim;
    let a = api.job_struct().ok_or("Load a job first.")?;
    let settings = cutsim::cutter_from_inputs(inputs);
    let text = api.job_text().map(|(_, t)| t).unwrap_or_default();
    let lib = crate::jobtools::tool_library(api);
    let bits = cutsim::job_bits(&lib, &a, &text, settings);
    let rmax = bits.cutters.iter().map(|(_, c)| c.radius()).fold(bits.default.radius(), f64::max);
    // A stock the user set up (work coordinates) wins over the file's comments.
    let manual = inputs.get("stock").filter(|v| v.is_object()).and_then(|st| {
        let g = |k: &str| st.get(k).and_then(Value::as_f64);
        let (w, d) = (g("width")?, g("depth")?);
        (w > 0.0 && d > 0.0).then(|| StockSpec { x0: g("x0").unwrap_or(0.0), y0: g("y0").unwrap_or(0.0), width: w, depth: d, top: g("top").unwrap_or(0.0), bottom: g("bottom").unwrap_or(-12.7), resolution: 1.0 })
    });
    let board = manual
        .or_else(|| StockSpec::from_carbide_comments(&text, 1.0))
        .or_else(|| StockSpec::from_analysis(&a, 1.0, 2.0 * rmax + 2.0))
        .ok_or("This job has no cutting moves.")?;
    let board_json = json!({ "x0": board.x0, "y0": board.y0, "width": board.width, "depth": board.depth, "top": board.top, "bottom": board.bottom });
    let level = gantry_tools::autolevel::map_from_comments(&text);
    let Some(mut spec) = board.cut_region(&a, rmax + 1.0, 1.0) else {
        // The job never comes over the stock: nothing to simulate.
        return Ok(json!({ "warnings": bits.warnings, "data": { "nx": 0, "ny": 0, "x0": board.x0, "y0": board.y0, "res": 1.0, "top": board.top, "bottom": board.bottom, "stock": board_json, "bits": bits.info } }));
    };
    spec.resolution = match inputs.get("res").and_then(Value::as_f64).filter(|r| r.is_finite() && *r > 0.0) {
        Some(r) => r.clamp(PREVIEW_FINEST, 5.0),
        None => spec.spacing_for(f(inputs, "max_nodes", PREVIEW_NODES).clamp(10_000.0, 40_000_000.0), PREVIEW_FINEST),
    };
    let max_side = f(inputs, "max_side", 16384.0).clamp(256.0, 65536.0) as usize;
    let n = match inputs.get("upto_line").and_then(Value::as_u64) {
        Some(line) => a.seg_for_line(line as u32),
        None => a.seg_count(),
    }
    .min(a.seg_count());

    let mut guard = HEIGHTMAP.lock().unwrap_or_else(|e| e.into_inner());
    let reuse = guard.as_ref().is_some_and(|c| {
        std::sync::Arc::ptr_eq(&c.job, &a) && c.spec == spec && c.level == level.is_some() && c.cutter == bits.default && c.cutters == bits.cutters && c.seg <= n
    });
    if !reuse {
        let mut stock = Stock::new_limited(spec, gantry_tools::heightmap::MAX_NODES, max_side);
        if let Some((m, r)) = level.clone() {
            stock = stock.with_surface(m, r);
        }
        *guard = Some(HeightmapCache {
            key: HEIGHTMAP_KEY.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            job: a.clone(),
            spec,
            level: level.is_some(),
            cutter: bits.default,
            cutters: bits.cutters.clone(),
            seg: 0,
            stock,
        });
    }
    let c = guard.as_mut().expect("just set");
    // The UI already shows exactly what the cache holds: send only what changes now.
    let in_sync = reuse && inputs.get("have_key").and_then(Value::as_u64) == Some(c.key) && inputs.get("have_seg").and_then(Value::as_u64) == Some(c.seg as u64);
    let dirty = c.stock.cut_job_range(&a, c.seg..n, &bits.default, &bits.cutters);
    c.seg = n;

    let mut data = cutsim::grid_json(&c.stock);
    data["stock"] = board_json;
    data["key"] = json!(c.key);
    data["seg"] = json!(n);
    data["bits"] = json!(bits.info);
    data["runs"] = cutsim::runs_json(&a);
    if in_sync {
        data["patch"] = match dirty {
            None => Value::Null,
            Some(r) => cutsim::tiles_json(&c.stock.depth_tiles(Some(r))),
        };
    } else {
        let t = cutsim::tiles_json(&c.stock.depth_tiles(None));
        for k in ["tile", "tiles", "depth_b64"] {
            data[k] = t[k].clone();
        }
    }
    Ok(json!({ "warnings": bits.warnings, "data": data }))
}

#[cfg(test)]
mod corner_warning_tests {
    use super::corner_warning;

    // Zeroed on the front left corner of the stock; the bit is 21 mm x 27 mm from there.
    const WCO: [f64; 3] = [-917.1, -1173.088, -142.319];
    const BESIDE: [f64; 3] = [-895.825, -1145.875, -116.9];

    #[test]
    fn flat_probe_beside_the_corner_warns() {
        let w = corner_warning(BESIDE, WCO, 15.5, 13.0).expect("should warn");
        assert!(w.contains("\"hooked on a corner\" (13 mm)") && w.contains("2.5 mm (0.10 in) too low and every cut that much deeper"), "{w}");
        // A plate that is higher on a corner than flat errs the other way.
        let w = corner_warning(BESIDE, WCO, 10.0, 12.0).expect("should warn");
        assert!(w.contains("2.0 mm (0.08 in) too high and every cut that much shallower"), "{w}");
    }

    #[test]
    fn flat_probe_where_nothing_can_go_wrong_is_quiet() {
        // In the middle of the stock, with no zero set yet, with one height for both.
        assert!(corner_warning([-631.5, -723.175, -119.6], WCO, 15.5, 13.0).is_none());
        assert!(corner_warning([-5.0, -5.0, -3.0], [0.0, 0.0, 0.0], 15.5, 13.0).is_none());
        assert!(corner_warning(BESIDE, WCO, 13.0, 13.0).is_none());
    }
}
