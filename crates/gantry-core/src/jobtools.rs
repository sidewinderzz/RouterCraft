//! Job extras: crash/power-loss resume record, job log, tool library and the planner-based
//! time estimate. Commands start with `resume_`, `joblog_` or `toollib_` (see
//! docs/ARCHITECTURE.md, "Commands").
//!
//! The [`Tracker`] watches the event stream. While a job runs it saves where the job is to
//! `resume.json` every two seconds (plus a copy of the file as `resume-job.nc`), so after a
//! power cut, a crash or an alarm RouterCraft can offer to pick the job up again. When a job
//! ends it adds a line to `joblog.jsonl`.

use crate::api::Api;
use crate::events::{Event, JobEvent};
use crate::files;
use gantry_tools::estimate::{estimate, Estimate, Kinematics};
use gantry_tools::gcode::Analysis;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub fn handles(cmd: &str) -> bool {
    cmd.starts_with("resume_") || cmd.starts_with("joblog_") || cmd.starts_with("toollib_")
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// What the tracker knows about the loaded job (set by the API on load).
#[derive(Clone, Default)]
pub struct JobMeta {
    pub name: String,
    pub text: Arc<String>,
    pub lines: usize,
    pub est_ms: u64,
    pub bit: String,
    pub stock: String,
}

struct Run {
    started: u64,
    from_line: usize,
    last_line: usize,
    saved_text: bool,
    /// It waits for the next bit. The machine has come to the front for that, so where it stands
    /// says nothing about where the job was.
    at_change: bool,
}

pub struct Tracker {
    dir: PathBuf,
    meta: Option<JobMeta>,
    run: Option<Run>,
    wpos: [f64; 3],
    wcs_zero: [f64; 3],
    last_save: Instant,
    prev_state: &'static str,
}

fn active(state: &str) -> bool {
    matches!(state, "running" | "paused" | "hold" | "tool_change" | "error_paused")
}

impl Tracker {
    pub fn new(dir: PathBuf) -> Self {
        Tracker { dir, meta: None, run: None, wpos: [0.0; 3], wcs_zero: [0.0; 3], last_save: Instant::now(), prev_state: "none" }
    }

    pub fn set_meta(&mut self, meta: Option<JobMeta>) {
        self.meta = meta;
    }

    pub fn on_event(&mut self, e: &Event) {
        match e {
            Event::Status { wpos, wco, .. } => {
                self.wpos = *wpos;
                self.wcs_zero = *wco;
            }
            Event::Job(j) => self.on_job(j),
            _ => {}
        }
    }

    fn save_resume(&mut self, j: &JobEvent, reason: &str) {
        let (Some(run), Some(meta)) = (self.run.as_mut(), self.meta.as_ref()) else { return };
        run.last_line = j.src_line.max(run.last_line);
        let v = json!({
            "name": meta.name, "line": run.last_line, "lines": meta.lines, "from_line": run.from_line,
            "started_unix": run.started, "saved_unix": now_secs(), "reason": reason, "bytes": meta.text.len(),
            "wpos": self.wpos, "wcs_zero": self.wcs_zero, "bit_change": run.at_change,
        });
        let job = (!run.saved_text).then(|| meta.text.clone());
        run.saved_text = true;
        self.last_save = Instant::now();
        // This is the machine's thread: it leaves the writing to the disk's own.
        let dir = self.dir.clone();
        files::later(move || {
            if let Some(text) = job {
                // The place in a job is worth nothing with another job's program beside it.
                let _ = fs::remove_file(dir.join("resume.json"));
                let _ = files::save_fast(&dir.join("resume-job.nc"), text.as_bytes());
            }
            let _ = files::save_fast(&dir.join("resume.json"), v.to_string());
        });
    }

    fn on_job(&mut self, j: &JobEvent) {
        let prev = self.prev_state;
        self.prev_state = j.state;
        if j.check_mode {
            return;
        }
        if j.state == "running" && !active(prev) {
            self.run = Some(Run { started: now_secs(), from_line: j.src_line, last_line: j.src_line, saved_text: false, at_change: false });
            self.save_resume(j, "running");
            return;
        }
        let Some(run) = self.run.as_mut() else { return };
        if active(j.state) {
            run.at_change = j.state == "tool_change";
            // A pause or a bit change can take minutes without another word from the machine.
            if j.state != prev || self.last_save.elapsed().as_millis() >= 2000 {
                self.save_resume(j, "running");
            }
            return;
        }
        if j.state == "done" || j.state == "stopped" {
            let done = j.state == "done";
            if done {
                let dir = self.dir.clone();
                files::later(move || forget_resume(&dir));
            } else {
                let why = j.message.clone().filter(|m| m != "Stopping…").unwrap_or_else(|| "It was stopped.".into());
                self.save_resume(j, &why);
            }
            let run = self.run.take().unwrap();
            let meta = self.meta.clone().unwrap_or_default();
            let entry = json!({
                "id": format!("{}-{}", run.started, run.from_line),
                "started_unix": run.started,
                "when": crate::api::stamp(run.started, true),
                "name": meta.name,
                "result": if done { "finished" } else { "stopped" },
                "message": j.message,
                "elapsed_ms": j.elapsed_ms,
                "est_ms": meta.est_ms,
                "from_line": run.from_line,
                "end_line": j.src_line.max(run.last_line),
                "lines": meta.lines,
                "bit": meta.bit,
                "stock": meta.stock,
                "notes": "",
            });
            let dir = self.dir.clone();
            files::later(move || append_log(&dir, &entry));
        }
    }
}

fn forget_resume(dir: &Path) {
    let _ = fs::remove_file(dir.join("resume.json"));
    let _ = fs::remove_file(dir.join("resume-job.nc"));
}

fn append_log(dir: &Path, entry: &Value) {
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(dir.join("joblog.jsonl")) {
        let _ = writeln!(f, "{entry}");
    }
}

fn read_log(dir: &Path) -> Vec<Value> {
    fs::read_to_string(dir.join("joblog.jsonl"))
        .map(|s| s.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect())
        .unwrap_or_default()
}

fn csv_cell(v: &Value) -> String {
    let s = match v {
        // A spreadsheet runs a cell that starts with one of these as a formula. File names and
        // notes are only ever text.
        Value::String(s) if s.starts_with(['=', '+', '-', '@', '\t', '\r']) => format!("'{s}"),
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        o => o.to_string(),
    };
    format!("\"{}\"", s.replace('"', "\"\""))
}

// ----- time estimate ----------------------------------------------------------------------------

pub fn kinematics(api: &Api) -> Kinematics {
    let snap = api.machine().snapshot();
    if !snap.settings.is_empty() {
        // Remember them, so files opened before connecting get the same estimate.
        let k = Kinematics::from_settings(|key| snap.settings.get(key).map(|s| s.as_str()));
        if api.read_data("kinematics.json").and_then(|v| serde_json::from_value::<Kinematics>(v).ok()) != Some(k) {
            let _ = files::save_fast(&api.data_dir().join("kinematics.json"), serde_json::to_string(&k).unwrap());
        }
        return k;
    }
    api.read_data("kinematics.json").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

pub fn make_estimate(api: &Api, an: &Analysis) -> Arc<Estimate> {
    Arc::new(estimate(an, &kinematics(api)))
}

// ----- tool library -----------------------------------------------------------------------------

fn default_tools() -> Value {
    json!([
        { "id": "201", "number": 201, "name": "#201 1/4 in flat end mill", "kind": "flat", "diameter_mm": 6.35, "flutes": 3, "angle_deg": null,
          "rpm": 18000, "feed_mm_min": 1905, "plunge_mm_min": 381, "doc_mm": 1.524, "stepover_pct": 50, "finish_mm": 0.508, "flute_mm": 19.05,
          "notes": "Carbide Create's softwood numbers for a Shapeoko 5 Pro. Start slower on a lighter machine." },
        { "id": "102", "number": 102, "name": "#102 1/8 in flat end mill", "kind": "flat", "diameter_mm": 3.175, "flutes": 2, "angle_deg": null,
          "rpm": 18000, "feed_mm_min": 1000, "plunge_mm_min": 300, "doc_mm": 1.27, "stepover_pct": 40, "finish_mm": 0.25, "flute_mm": 12.7,
          "notes": "Placeholder numbers, not tested. Set your own." },
        { "id": "301", "number": 301, "name": "#301 90° V-bit", "kind": "v", "diameter_mm": 12.7, "flutes": 2, "angle_deg": 90,
          "rpm": 18000, "feed_mm_min": 1143, "plunge_mm_min": 304.8, "doc_mm": 2.54, "stepover_pct": 10, "finish_mm": 0,
          "notes": "Carbide Create's softwood numbers for a Shapeoko 5 Pro. Start slower on a lighter machine." },
        { "id": "302", "number": 302, "name": "#302 60° V-bit", "kind": "v", "diameter_mm": 12.7, "flutes": 2, "angle_deg": 60,
          "rpm": 18000, "feed_mm_min": 1143, "plunge_mm_min": 304.8, "doc_mm": 2.54, "stepover_pct": 10, "finish_mm": 0, "notes": "Copied from the #301." },
        { "id": "303", "number": 303, "name": "3/4 in 120° V-bit", "kind": "v", "diameter_mm": 19.05, "flutes": 2, "angle_deg": 120,
          "rpm": 16000, "feed_mm_min": 1143, "plunge_mm_min": 304.8, "doc_mm": 2.54, "stepover_pct": 10, "finish_mm": 0,
          "notes": "Cuts up to 0.217 in deep at full width. Feeds copied from the #301; tune for your bit." },
        { "id": "45522", "number": 45522, "name": "Amana 45-522 1 in flattening bit", "kind": "flat", "diameter_mm": 25.4, "flutes": 3, "angle_deg": null,
          "rpm": 18000, "feed_mm_min": 3302, "plunge_mm_min": 381, "doc_mm": 1.27, "stepover_pct": 50, "finish_mm": 0, "ramp_deg": 2, "flute_mm": 6.35,
          "feeds": {
              "Hardwood": { "feed_mm_min": 3048 },
              "Plywood": { "feed_mm_min": 3302 },
              "MDF": { "feed_mm_min": 5080 },
              "Plastic": { "feed_mm_min": 3048 }
          },
          "notes": "Carbide-tipped 3-wing spoilboard surfacing / slab flattening bit. 1 in cut, 1/4 in cutting height, 1/4 in shank. Max 28,000 RPM. Amana's chart: 18,000 RPM, 130 ipm softwood/plywood, 120 hardwood/plastic, 200 MDF, up to 1/4 in deep per pass. Depth per pass here is a light 0.05 in for flattening; raise it if the machine stays happy." }
    ])
}

/// Settings added to built-in bits after people already had a saved library: (bit id, key).
/// A saved bit that lacks the key gets the built-in value once; a value set later (even 0)
/// is kept.
///
/// `flute_mm` is the cutting length: how far up the bit the cutting edges go. A
/// finish pass deeper than that is split into steps. #201 0.75 in and #102 0.5 in are Carbide
/// 3D's catalogue numbers; the 45-522 has 1/4 in of cutting height.
const ADDED_KEYS: &[(&str, &str)] = &[("45522", "ramp_deg"), ("201", "flute_mm"), ("102", "flute_mm"), ("45522", "flute_mm")];

/// Bits added to the built-in list after people already had a saved library. Each one is
/// added to a saved library once (so it shows up), and stays gone if it is deleted later.
const ADDED_DEFAULTS: &[&str] = &["45522"];

pub fn tool_library(api: &Api) -> Value {
    let Some(mut saved) = api.read_data("toollib.json").filter(Value::is_array) else { return default_tools() };
    let mut offered: Vec<String> = api
        .read_data("toollib_added.json")
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let defaults = default_tools();
    let mut changed = false;
    for id in ADDED_DEFAULTS {
        if offered.iter().any(|o| o == id) {
            continue;
        }
        offered.push(id.to_string());
        changed = true;
        let list = saved.as_array_mut().unwrap();
        if list.iter().any(|t| t.get("id").and_then(Value::as_str) == Some(id)) {
            continue;
        }
        if let Some(t) = defaults.as_array().unwrap().iter().find(|t| t["id"] == *id) {
            list.push(t.clone());
        }
    }
    for (id, key) in ADDED_KEYS {
        let Some(built_in) = defaults.as_array().unwrap().iter().find(|t| t["id"] == *id) else { continue };
        let Some(v) = built_in.get(*key).cloned() else { continue };
        let dia = |t: &Value| t.get("diameter_mm").and_then(Value::as_f64).unwrap_or(0.0);
        for t in saved.as_array_mut().unwrap() {
            // A cutting length belongs to one real bit: not for an entry that was turned into
            // a different size of bit under the same id.
            if *key == "flute_mm" && (dia(t) - dia(built_in)).abs() > 0.01 {
                continue;
            }
            if t.get("id").and_then(Value::as_str) == Some(id) && t.get(*key).is_none() {
                t[*key] = v.clone();
                changed = true;
            }
        }
    }
    if changed {
        let _ = api.write_json("toollib.json", &saved);
        let _ = api.write_json("toollib_added.json", &json!(offered));
    }
    saved
}

/// The library entry for a tool number (the T word, which Carbide Create sets to the bit's
/// catalogue number, e.g. T201).
pub fn tool_by_number(lib: &Value, number: u32) -> Option<&Value> {
    lib.as_array()?.iter().find(|t| t.get("number").and_then(Value::as_u64) == Some(number as u64))
}

/// The library entry for the bit a CAM toolpath uses. The number alone doesn't say: bits people
/// add themselves often have none (0), and another shop's T201 can be a different bit. So the
/// kind, size and angle must agree too, and the name where there is no number. Same rule as the
/// CAM page's `libBit` (ui/src/cam/feeds.ts).
pub fn library_bit<'a>(lib: &'a [Value], tool: &Value) -> Option<&'a Value> {
    let f = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64);
    let number = |v: &Value| v.get("number").and_then(Value::as_u64).unwrap_or(0);
    let name = |v: &'a Value| v.get("name").and_then(Value::as_str).unwrap_or("");
    let n = number(tool);
    let want_name = tool.get("name").and_then(Value::as_str).unwrap_or("");
    let dia = f(tool, "diameter")?;
    lib.iter().find(|b| {
        let kind = match b.get("kind").and_then(Value::as_str) {
            Some("v") => 2.0,
            Some("ball") => 1.0,
            _ => 0.0,
        };
        // Carbide Create keeps half the V-bit's angle; the library has all of it.
        let angle = match (f(tool, "angle").filter(|a| *a > 0.0), f(b, "angle_deg")) {
            (Some(a), Some(l)) if kind == 2.0 => (a * 2.0 - l).abs() < 0.5,
            _ => true,
        };
        number(b) == n
            && f(b, "diameter_mm").is_some_and(|d| (d - dia).abs() < 0.01)
            && f(tool, "type").map(|t| t == kind).unwrap_or(true)
            && angle
            && (n != 0 || want_name.is_empty() || name(b) == want_name)
    })
}

/// Toolpaths whose bit has no numbers for the job's material, where that matters: the bit's own
/// are usually for softwood, and in aluminum they break bits.
pub fn feed_warnings(lib: &[Value], job: &gantry_cam::job::Job) -> Vec<String> {
    if !matches!(job.material.as_str(), "Aluminum" | "Plastic" | "Hardwood") {
        return vec![];
    }
    let is = |op: &Value, k: &str| op.get(k).and_then(Value::as_bool);
    let used = job.ops.iter().filter(|op| is(op, "enabled") != Some(false) && is(op, "speeds_lib") == Some(true)).flat_map(|op| {
        // A V-carve can clear its flat areas with a second bit.
        [op.get("tool"), op.get("tool_pocket").filter(|_| is(op, "pocket_enabled") == Some(true))]
    });
    let mut out: Vec<String> = vec![];
    for bit in used.flatten().filter_map(|t| library_bit(lib, t)) {
        let set = bit.get("feeds").and_then(|f| f.get(&job.material)).and_then(Value::as_object).is_some_and(|m| m.values().any(Value::is_number));
        if set {
            continue;
        }
        let g = |k: &str| bit.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let w = format!(
            "{}: no feeds are set for {}, so it cuts with the bit's general numbers ({:.0} mm/min, {:.2} mm per pass, {:.0} RPM). Check that they suit {}, or set its own in the tool library.",
            bit.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).unwrap_or("A bit"),
            job.material,
            g("feed_mm_min"),
            g("doc_mm"),
            g("rpm"),
            job.material.to_lowercase()
        );
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// Every number in a library bit must be one. The CAM page and the assistant both write here.
pub fn check_bit(t: &Value) -> Result<(), String> {
    let name = t.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).unwrap_or("A tool");
    if !t.is_object() {
        return Err("A tool in the list isn't one.".into());
    }
    let numbers = |o: &Value, of: &str| -> Result<(), String> {
        for k in ["number", "diameter_mm", "flutes", "angle_deg", "rpm", "feed_mm_min", "plunge_mm_min", "doc_mm", "stepover_pct", "finish_mm", "flute_mm", "ramp_deg"] {
            match o.get(k) {
                None | Some(Value::Null) => {}
                Some(v) if v.as_f64().is_some_and(|n| n >= 0.0) => {}
                Some(v) => return Err(format!("{name}{of}: {k} must be a number that isn't below 0 (it is {v}).")),
            }
        }
        Ok(())
    };
    numbers(t, "")?;
    for (material, m) in t.get("feeds").and_then(Value::as_object).into_iter().flatten() {
        numbers(m, &format!(" in {material}"))?;
    }
    let d = t.get("diameter_mm").and_then(Value::as_f64).unwrap_or(0.0);
    if !(d > 0.0 && d < 100.0) {
        return Err(format!("{name}: the diameter must be more than 0."));
    }
    Ok(())
}

/// Bits a job uses: tool numbers in the file, what its `TOOL/MILL` comments say, and the
/// matching library entry when there is one. An entry for a different bit under the same number
/// doesn't match: the file knows what it was made for.
pub fn tools_for_job(lib: &Value, an: &Analysis, text: &str) -> Vec<Value> {
    let hints = gantry_tools::heightmap::cutter_hints(text);
    let mut nums: Vec<Option<u32>> = an.tools.iter().map(|t| Some(*t)).collect();
    for h in &hints {
        if !nums.contains(&h.tool) {
            nums.push(h.tool);
        }
    }
    nums.into_iter()
        .map(|n| {
            let hint = hints.iter().find(|h| h.tool == n).map(|h| h.cutter);
            let entry = n.and_then(|n| tool_by_number(lib, n)).filter(|e| match (hint, crate::cutsim::cutter_from_library(e)) {
                (Some(file), Some(ours)) => crate::cutsim::same_bit(&ours, &file),
                _ => true,
            });
            json!({ "number": n, "from_file": hint, "library": entry })
        })
        .collect()
}

fn bit_text(lib: &Value, an: &Analysis, text: &str) -> String {
    tools_for_job(lib, an, text)
        .iter()
        .map(|t| {
            if let Some(name) = t["library"].get("name").and_then(Value::as_str) {
                return name.to_string();
            }
            let num = t["number"].as_u64().map(|n| format!("T{n}")).unwrap_or_else(|| "Bit".into());
            match t["from_file"].get("diameter").and_then(Value::as_f64) {
                Some(d) => format!("{num} ({} {:.3} mm)", t["from_file"]["type"].as_str().unwrap_or(""), d),
                None => num,
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn stock_text(text: &str) -> String {
    match gantry_tools::heightmap::StockSpec::from_carbide_comments(text, 1.0) {
        Some(s) => format!("{:.1} x {:.1} x {:.1} mm", s.width, s.depth, s.top - s.bottom),
        None => String::new(),
    }
}

pub fn meta_for(api: &Api, name: &str, text: &str, an: &Analysis, est_ms: u64) -> JobMeta {
    JobMeta {
        name: name.to_string(),
        text: Arc::new(text.to_string()),
        lines: an.lines,
        est_ms,
        bit: bit_text(&tool_library(api), an, text),
        stock: stock_text(text),
    }
}

// ----- resume -----------------------------------------------------------------------------------

/// The line to restart from. GRBL had up to 15 moves queued when the job stopped, so the last
/// line it accepted is ahead of where the bit really was. Pick the move closest to the last
/// reported position among the lines just before it; without a position, go back 16 lines. Not
/// past a bit change, though: what comes before that is done, and was another bit's work.
fn suggest_line(an: &Analysis, line: usize, wpos: Option<[f64; 3]>) -> usize {
    let first = an.bits.iter().rfind(|b| b.m6 && b.line as usize <= line).map_or(1, |b| b.line as usize + 1);
    let fallback = line.saturating_sub(16).max(first);
    let Some(p) = wpos else { return fallback };
    let lo = an.seg_for_line(line.saturating_sub(60).max(first) as u32);
    let hi = an.seg_for_line(line as u32 + 1).min(an.seg_count());
    let mut best: Option<(f64, usize)> = None;
    for i in lo..hi {
        let (a, b) = an.seg(i);
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ap = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
        let l2 = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
        let t = if l2 > 0.0 { ((ap[0] * ab[0] + ap[1] * ab[1] + ap[2] * ab[2]) / l2).clamp(0.0, 1.0) } else { 0.0 };
        let d = ((ap[0] - ab[0] * t).powi(2) + (ap[1] - ab[1] * t).powi(2) + (ap[2] - ab[2] * t).powi(2)).sqrt();
        // Later lines win ties (the same path cut twice: the bit was on the later pass).
        if best.map(|(bd, _)| d <= bd + 1e-6).unwrap_or(true) {
            best = Some((d, an.line_of_seg[i] as usize));
        }
    }
    if let Some((d, l)) = best {
        if d < 2.0 {
            return l.max(1);
        }
    }
    // No move passes through the position (a retract height changed with Live adjust, say):
    // match on X/Y alone, and take the earliest such move so nothing uncut is skipped.
    for i in lo..hi {
        let (a, b) = an.seg(i);
        let ab = [b[0] - a[0], b[1] - a[1]];
        let ap = [p[0] - a[0], p[1] - a[1]];
        let l2 = ab[0] * ab[0] + ab[1] * ab[1];
        let t = if l2 > 0.0 { ((ap[0] * ab[0] + ap[1] * ab[1]) / l2).clamp(0.0, 1.0) } else { 0.0 };
        if (ap[0] - ab[0] * t).hypot(ap[1] - ab[1] * t) < 1.0 {
            return (an.line_of_seg[i] as usize).max(1);
        }
    }
    fallback
}

/// Where the last job stopped, and its program. Only when the two belong together.
fn unfinished(api: &Api) -> Option<(Value, String)> {
    files::settle();
    let r = api.read_data("resume.json")?;
    let text = fs::read_to_string(api.data_dir().join("resume-job.nc")).ok()?;
    let same = r.get("bytes").and_then(Value::as_u64).is_none_or(|n| n == text.len() as u64);
    same.then_some((r, text))
}

fn resume_info(api: &Api) -> Result<Value, String> {
    let Some((mut r, text)) = unfinished(api) else { return Ok(Value::Null) };
    let snap = api.machine().snapshot();
    if snap.job_state.active() {
        return Ok(Value::Null); // that's the job running right now
    }
    let line = r.get("line").and_then(Value::as_u64).unwrap_or(0) as usize;
    if line < 2 {
        return Ok(Value::Null);
    }
    let name = r.get("name").and_then(Value::as_str).unwrap_or("job.nc").to_string();
    let an = gantry_tools::gcode::analyze(&name, &text, 5000.0);
    let wpos = r.get("wpos").and_then(|v| serde_json::from_value::<[f64; 3]>(v.clone()).ok());
    // Stopped at a bit change: everything before it is cut, so it carries on with that change.
    let bit_change = r.get("bit_change").and_then(Value::as_bool).unwrap_or(false);
    let suggest = if bit_change { line } else { suggest_line(&an, line, wpos) };
    let bit = an.bits.iter().rfind(|b| b.line as usize <= suggest).or(an.bits.first()).cloned();
    let reason = r.get("reason").and_then(Value::as_str).unwrap_or("").to_string();
    // "running" on disk means RouterCraft never saw the job end: power cut, crash or closed window.
    let reason = if reason == "running" { "RouterCraft or the PC shut down while the job was running.".to_string() } else { reason };
    let est = estimate(&an, &kinematics(api));
    let saved = r.get("saved_unix").and_then(Value::as_u64).unwrap_or(0);
    // Work zero now against work zero then (only known when connected).
    let zero_moved = match (r.get("wcs_zero").and_then(|v| serde_json::from_value::<[f64; 3]>(v.clone()).ok()), snap.connected) {
        (Some(z), true) => Some((0..3).any(|i| (z[i] - snap.wco[i]).abs() > 0.02)),
        _ => None,
    };
    let o = r.as_object_mut().unwrap();
    o.insert("suggest".into(), json!(suggest));
    o.insert("bit_change".into(), json!(bit_change));
    o.insert("bit".into(), json!(bit));
    o.insert("reason".into(), json!(reason));
    o.insert("when".into(), json!(crate::api::stamp(saved, true)));
    o.insert("remaining_ms".into(), json!(est.remaining_after(suggest.saturating_sub(1))));
    o.insert("zero_moved".into(), json!(zero_moved));
    o.insert("line_text".into(), json!(text.lines().nth(suggest - 1).unwrap_or("").trim()));
    Ok(r)
}

// ----- dispatcher -------------------------------------------------------------------------------

pub fn call(api: &Api, cmd: &str, args: &Value) -> Result<Value, String> {
    let dir = api.data_dir().to_path_buf();
    match cmd {
        "resume_info" => resume_info(api),
        "resume_load" => {
            let (r, text) = unfinished(api).ok_or("There is no unfinished job, or its saved copy is missing.")?;
            let name = r.get("name").and_then(Value::as_str).unwrap_or("job.nc");
            api.load_text(name, &text)
        }
        "resume_clear" => {
            files::in_turn(move || forget_resume(&dir));
            Ok(Value::Null)
        }
        "joblog_list" => {
            files::settle();
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize;
            let mut all = read_log(&dir);
            all.reverse();
            all.truncate(limit);
            Ok(Value::Array(all))
        }
        "joblog_update" => {
            let id = args.get("id").and_then(Value::as_str).ok_or("missing 'id'")?.to_string();
            let args = args.clone();
            // In turn with the entry a job adds when it ends, so neither loses the other's.
            files::in_turn(move || {
                let mut all = read_log(&dir);
                let e = all.iter_mut().find(|e| e.get("id").and_then(Value::as_str) == Some(&id)).ok_or("No such log entry.")?;
                for k in ["notes", "bit", "stock"] {
                    if let Some(v) = args.get(k).and_then(Value::as_str) {
                        e[k] = json!(v);
                    }
                }
                let text: String = all.iter().map(|e| format!("{e}\n")).collect();
                files::save(&dir.join("joblog.jsonl"), text).map_err(|e| format!("Couldn't save the job log: {e}"))
            })
            .unwrap_or_else(|| Err("The disk doesn't answer, so the job log wasn't saved.".into()))?;
            Ok(Value::Null)
        }
        "joblog_csv" => {
            files::settle();
            let cols = ["when", "name", "result", "elapsed_ms", "est_ms", "from_line", "end_line", "lines", "bit", "stock", "notes", "message"];
            let mut out = String::from("when,file,result,run_minutes,estimate_minutes,from_line,end_line,lines,bit,stock,notes,message\n");
            for e in read_log(&dir) {
                let row: Vec<String> = cols
                    .iter()
                    .map(|c| match *c {
                        "elapsed_ms" | "est_ms" => format!("{:.1}", e.get(*c).and_then(Value::as_f64).unwrap_or(0.0) / 60_000.0),
                        _ => csv_cell(e.get(*c).unwrap_or(&Value::Null)),
                    })
                    .collect();
                out.push_str(&row.join(","));
                out.push('\n');
            }
            let path = dir.join("joblog.csv");
            files::save(&path, &out).map_err(|e| e.to_string())?;
            Ok(json!({ "path": path.to_string_lossy(), "csv": out }))
        }
        "toollib_list" => Ok(tool_library(api)),
        "toollib_save" => {
            let v = args.get("tools").cloned().filter(Value::is_array).ok_or("missing 'tools'")?;
            for t in v.as_array().unwrap() {
                check_bit(t)?;
            }
            api.write_json("toollib.json", &v)?;
            Ok(v)
        }
        "toollib_for_job" => {
            let (Some(an), Some((_, text))) = (api.job_struct(), api.job_text()) else { return Ok(json!([])) };
            Ok(Value::Array(tools_for_job(&tool_library(api), &an, &text)))
        }
        _ => Err(format!("unknown command '{cmd}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_job_is_never_picked_up_before_a_bit_change_that_is_done() {
        // The second bit goes over the same line as the first.
        let g = "G21 G90\nT201 M6\nM3 S18000\nG0 X0 Y0 Z5\nG1 Z-1 F300\nG1 X10 F800\nG0 Z20\nT102 M6\nM3 S20000\nG0 X0 Y0\nG0 Z5\nG1 Z-1 F300\nG1 X10 F800\nG1 Y20\n";
        let an = gantry_tools::gcode::analyze("t.nc", g, 5000.0);
        // On the way back from the front, off every path: right after the change.
        assert_eq!(suggest_line(&an, 14, Some([300.0, -90.0, 47.0])), 9);
        assert_eq!(suggest_line(&an, 14, None), 9);
        // Over the first bit's cut, with the second bit's plunge still queued: its trip there.
        assert_eq!(suggest_line(&an, 12, Some([7.0, 0.0, -1.0])), 10);
        assert_eq!(suggest_line(&an, 14, Some([7.0, 0.0, -1.0])), 13);
        // Stopped in the first bit's part.
        assert_eq!(suggest_line(&an, 6, Some([7.0, 0.0, -1.0])), 6);
    }

    fn lib() -> Vec<Value> {
        vec![
            json!({ "number": 201, "name": "1/4 flat", "kind": "flat", "diameter_mm": 6.35, "rpm": 18000, "feed_mm_min": 1905, "plunge_mm_min": 381, "doc_mm": 1.5,
                    "feeds": { "Aluminum": { "feed_mm_min": 600, "doc_mm": 0.2 } } }),
            json!({ "number": 301, "name": "90 V", "kind": "v", "diameter_mm": 12.7, "angle_deg": 90, "rpm": 18000, "feed_mm_min": 1500, "plunge_mm_min": 381, "doc_mm": 2.5 }),
            json!({ "name": "Shop ball", "kind": "ball", "diameter_mm": 6.35, "rpm": 16000, "feed_mm_min": 1000, "doc_mm": 1.0 }),
            json!({ "name": "Shop flat", "kind": "flat", "diameter_mm": 6.35, "rpm": 16000, "feed_mm_min": 1200, "doc_mm": 1.0 }),
        ]
    }

    #[test]
    fn a_toolpath_finds_its_own_bit_in_the_library() {
        let l = lib();
        let find = |t: Value| library_bit(&l, &t).and_then(|b| b["name"].as_str().map(String::from));
        assert_eq!(find(json!({ "number": 201, "diameter": 6.35, "type": 0 })).as_deref(), Some("1/4 flat"));
        // Another shop's T201 is a different bit: a ball, or another size.
        assert_eq!(find(json!({ "number": 201, "diameter": 6.35, "type": 1 })), None);
        assert_eq!(find(json!({ "number": 201, "diameter": 3.175, "type": 0 })), None);
        // Carbide Create writes half the V angle.
        assert_eq!(find(json!({ "number": 301, "diameter": 12.7, "type": 2, "angle": 45 })).as_deref(), Some("90 V"));
        assert_eq!(find(json!({ "number": 301, "diameter": 12.7, "type": 2, "angle": 30 })), None);
        // Bits without a number go by name, not by whichever comes first.
        assert_eq!(find(json!({ "number": 0, "name": "Shop flat", "diameter": 6.35, "type": 0 })).as_deref(), Some("Shop flat"));
        assert_eq!(find(json!({ "number": 0, "name": "Somebody else's", "diameter": 6.35, "type": 0 })), None);
    }

    #[test]
    fn a_bit_without_feeds_for_metal_gets_a_warning() {
        let job = |material: &str, tool: Value| -> gantry_cam::job::Job {
            serde_json::from_value(json!({
                "name": "j", "source": "gantry", "stock": { "width": 100, "height": 100, "thickness": 10 }, "material": material, "retract": 5, "shapes": [], "notes": [],
                "ops": [{ "id": "1", "type": "pocket", "name": "P", "enabled": true, "speeds_lib": true, "tool": tool }]
            }))
            .unwrap()
        };
        let flat = json!({ "number": 201, "diameter": 6.35, "type": 0 });
        let ball = json!({ "number": 0, "name": "Shop ball", "diameter": 6.35, "type": 1 });
        assert!(feed_warnings(&lib(), &job("Aluminum", flat.clone())).is_empty(), "it has its own aluminum numbers");
        let w = feed_warnings(&lib(), &job("Aluminum", ball.clone()));
        assert!(w.len() == 1 && w[0].contains("Shop ball") && w[0].contains("1000 mm/min"), "{w:?}");
        assert!(feed_warnings(&lib(), &job("Softwood", ball)).is_empty());
        assert_eq!(feed_warnings(&lib(), &job("Hardwood", flat)).len(), 1);
    }

    #[test]
    fn library_numbers_must_be_numbers() {
        assert!(check_bit(&json!({ "name": "ok", "diameter_mm": 6.35, "rpm": 18000, "feeds": { "MDF": { "rpm": 16000 } } })).is_ok());
        let bad = |b: Value| check_bit(&b).unwrap_err();
        assert!(bad(json!({ "name": "a", "diameter_mm": 0 })).contains("diameter"));
        assert!(bad(json!({ "name": "a", "diameter_mm": 6.35, "feed_mm_min": "1905" })).contains("feed_mm_min"));
        assert!(bad(json!({ "name": "a", "diameter_mm": 6.35, "doc_mm": -1 })).contains("doc_mm"));
        assert!(bad(json!({ "name": "a", "diameter_mm": 6.35, "feeds": { "MDF": { "rpm": "fast" } } })).contains("in MDF: rpm"));
        assert!(check_bit(&json!("201")).is_err());
    }

    #[test]
    fn a_job_only_gets_the_library_bit_it_was_made_for() {
        let text = "(Tool 201: #201 1/4 in flat 6.350 mm flat end mill)\nT201 M6\nG21 G90\nM3 S18000\nG0 Z5\nG1 Z-1 F300\nG1 X10\nM5\n";
        let an = gantry_tools::gcode::analyze("a.nc", text, 5000.0);
        let ours = json!([{ "number": 201, "name": "1/4 flat", "kind": "flat", "diameter_mm": 6.35 }]);
        assert_eq!(tools_for_job(&ours, &an, text)[0]["library"]["name"], "1/4 flat");
        let theirs = json!([{ "number": 201, "name": "1/8 ball", "kind": "ball", "diameter_mm": 3.175 }]);
        assert!(tools_for_job(&theirs, &an, text)[0]["library"].is_null());
    }

    #[test]
    fn a_spreadsheet_never_runs_a_name_from_the_job_log() {
        assert_eq!(csv_cell(&json!("=HYPERLINK(\"http://x\")")), "\"'=HYPERLINK(\"\"http://x\"\")\"");
        assert_eq!(csv_cell(&json!("-4 deep.nc")), "\"'-4 deep.nc\"");
        assert_eq!(csv_cell(&json!("Sign.nc")), "\"Sign.nc\"");
        assert_eq!(csv_cell(&json!(-4.5)), "\"-4.5\"", "numbers stay numbers");
    }
}
