//! Script tools ("plug-ins") written in Rhai. See docs/PLUGINS.md for the user guide.
//!
//! A plug-in is one `.rhai` file in the plug-in folder. It defines:
//!
//! ```rhai
//! fn info() {
//!     #{ name: "Feed scaler", summary: "...", kind: "transform",   // or "generate" / "check"
//!        inputs: [ #{ id: "factor", label: "Factor", type: "number", value: 1.0 } ] }
//! }
//! fn run(inputs, ctx) {
//!     // inputs: map of input id -> value
//!     // ctx: #{ job: [lines] or "", job_name, pos: #{x,y,z}, mpos: #{x,y,z}, units }
//!     #{ job: [...], message: "...", warnings: [...] }   // any of gcode / job / message / warnings / data
//! }
//! ```
//!
//! Scripts run sandboxed: no file, network or module access, `eval` disabled, and limits on
//! operations, run time, string/array sizes and call depth. Helper functions for G-code
//! (`parse_words`, `get_word`, `set_word`, `fmt`, ...) are registered by [`engine`].

use crate::gcode::{self, clean_line};
use crate::tools::{ToolContext, ToolInfo, ToolInput};
use crate::util::{split_comment, words};
use rhai::{Array, Dynamic, Engine, ImmutableString, Map, Scope, AST, FLOAT, INT};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Limits for one call into a script.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// Rhai operations (roughly: expressions evaluated).
    pub max_operations: u64,
    /// Wall-clock time.
    pub max_time: Duration,
}

impl Default for Limits {
    /// Enough for a feed-style transform over a million-line job; stops runaway loops.
    fn default() -> Self {
        Limits { max_operations: 500_000_000, max_time: Duration::from_secs(15) }
    }
}

/// A loaded plug-in.
#[derive(Debug, Clone)]
pub struct Plugin {
    /// `"plugin:<file stem>"`.
    pub id: String,
    pub path: PathBuf,
    pub info: ToolInfo,
    ast: AST,
}

/// What a plug-in's `run` returned.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginOutput {
    pub gcode: Option<String>,
    pub job: Option<String>,
    /// Optional new job name (`name` in the returned map).
    pub job_name: Option<String>,
    pub message: Option<String>,
    pub warnings: Vec<String>,
    pub data: Option<Value>,
    /// Text the script printed with `print(...)` / `debug(...)`.
    pub log: Vec<String>,
}

/// Plug-in id for a file: `"plugin:" + lower-case stem` with spaces as dashes.
pub fn plugin_id(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    format!("plugin:{}", stem.trim().to_lowercase().replace(char::is_whitespace, "-"))
}

/// A sandboxed engine with the G-code helpers. `log` collects `print`/`debug` output.
pub fn engine(log: Arc<Mutex<Vec<String>>>, limits: Limits) -> Engine {
    let mut e = Engine::new();
    e.set_module_resolver(rhai::module_resolvers::DummyModuleResolver::new());
    e.disable_symbol("eval");
    e.set_max_operations(limits.max_operations);
    e.set_max_call_levels(64);
    e.set_max_expr_depths(128, 64);
    e.set_max_string_size(64 * 1024 * 1024);
    e.set_max_array_size(10_000_000);
    e.set_max_map_size(100_000);
    e.set_max_modules(0);
    let start = Instant::now();
    e.on_progress(move |ops| {
        if ops % 10_000 == 0 && start.elapsed() > limits.max_time {
            Some(Dynamic::from(format!("took longer than {} seconds", limits.max_time.as_secs_f64())))
        } else {
            None
        }
    });
    let l1 = log.clone();
    e.on_print(move |s| l1.lock().unwrap().push(s.to_string()));
    e.on_debug(move |s, _, _| log.lock().unwrap().push(s.to_string()));
    register_helpers(&mut e);
    e
}

fn word_map(w: &crate::util::Word) -> Dynamic {
    let mut m = Map::new();
    m.insert("letter".into(), Dynamic::from(w.letter.to_string()));
    m.insert("value".into(), Dynamic::from_float(w.value));
    m.insert("text".into(), Dynamic::from(w.text.clone()));
    Dynamic::from_map(m)
}

/// Short number: `decimals` places, trailing zeros removed (`fmt(1.50, 3)` -> `"1.5"`).
fn fmt_num(v: FLOAT, decimals: INT) -> String {
    gcode::fmt_num(v, decimals.clamp(0, 12) as usize)
}

fn letter_of(s: &str) -> Option<char> {
    s.trim().chars().next().map(|c| c.to_ascii_uppercase())
}

/// Replace the first `letter` word in the code part of `line` (keeping the comment), or
/// append it if missing.
fn set_word(line: &str, letter: &str, value: FLOAT, decimals: INT) -> String {
    let Some(l) = letter_of(letter) else { return line.to_string() };
    let (code, comment) = split_line_keep(line);
    let new_word = format!("{l}{}", fmt_num(value, decimals));
    let mut out = String::new();
    let mut replaced = false;
    let bytes: Vec<char> = code.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if !replaced && c.to_ascii_uppercase() == l {
            // Find the number after the letter.
            let mut k = i + 1;
            while k < bytes.len() && (bytes[k] == ' ' || bytes[k] == '\t') {
                k += 1;
            }
            let num_start = k;
            while k < bytes.len() && (bytes[k].is_ascii_digit() || matches!(bytes[k], '.' | '-' | '+')) {
                k += 1;
            }
            if k > num_start {
                out.push_str(&new_word);
                replaced = true;
                i = k;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    if !replaced {
        let sep = if code.contains(' ') || code.is_empty() { " " } else { "" };
        if out.trim_end().is_empty() {
            out = new_word;
        } else {
            out = format!("{}{sep}{new_word}", out.trim_end());
        }
    }
    if comment.is_empty() {
        out
    } else {
        format!("{} {}", out.trim_end(), comment)
    }
}

/// Remove every `letter` word from the code part of `line`.
fn remove_word(line: &str, letter: &str) -> String {
    let Some(l) = letter_of(letter) else { return line.to_string() };
    let (code, comment) = split_line_keep(line);
    let ws = words(&code);
    let spaced = code.trim().contains(' ');
    let kept: Vec<String> = ws.iter().filter(|w| w.letter != l).map(|w| w.joined()).collect();
    let code = kept.join(if spaced { " " } else { "" });
    match (code.is_empty(), comment.is_empty()) {
        (_, true) => code,
        (true, false) => comment,
        (false, false) => format!("{code} {comment}"),
    }
}

/// Code part (untrimmed on the left) and comment part of a line.
fn split_line_keep(line: &str) -> (String, String) {
    let (code, comment) = split_comment(line);
    let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
    (format!("{indent}{code}"), comment)
}

fn analysis_map(text: &str) -> Dynamic {
    let a = gcode::analyze("script", text, 5000.0);
    let mut m = Map::new();
    m.insert("lines".into(), Dynamic::from_int(a.lines as INT));
    m.insert("units".into(), Dynamic::from(a.units.clone()));
    m.insert("est_min".into(), Dynamic::from_float(a.est_ms as f64 / 60_000.0));
    m.insert(
        "feeds".into(),
        Dynamic::from_array(vec![Dynamic::from_float(a.feeds[0]), Dynamic::from_float(a.feeds[1])]),
    );
    m.insert("tools".into(), Dynamic::from_array(a.tools.iter().map(|t| Dynamic::from_int(*t as INT)).collect()));
    m.insert("warnings".into(), Dynamic::from_array(a.warnings.iter().map(|w| Dynamic::from(w.clone())).collect()));
    let b = match a.bounds {
        Some(b) => {
            let mut bm = Map::new();
            for (k, v) in [
                ("min_x", b.min[0]),
                ("min_y", b.min[1]),
                ("min_z", b.min[2]),
                ("max_x", b.max[0]),
                ("max_y", b.max[1]),
                ("max_z", b.max[2]),
            ] {
                bm.insert(k.into(), Dynamic::from_float(v));
            }
            Dynamic::from_map(bm)
        }
        None => Dynamic::UNIT,
    };
    m.insert("bounds".into(), b);
    Dynamic::from_map(m)
}

fn text_of(job: Dynamic) -> String {
    if job.is_array() {
        let arr = job.cast::<Array>();
        arr.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("\n")
    } else {
        job.to_string()
    }
}

fn register_helpers(e: &mut Engine) {
    e.register_fn("parse_words", |line: &str| -> Array { words(&split_comment(line).0).iter().map(word_map).collect() });
    e.register_fn("get_word", |line: &str, letter: &str| -> Dynamic {
        let Some(l) = letter_of(letter) else { return Dynamic::UNIT };
        words(&split_comment(line).0)
            .iter()
            .find(|w| w.letter == l)
            .map(|w| Dynamic::from_float(w.value))
            .unwrap_or(Dynamic::UNIT)
    });
    e.register_fn("has_word", |line: &str, letter: &str| -> bool {
        letter_of(letter).is_some_and(|l| words(&split_comment(line).0).iter().any(|w| w.letter == l))
    });
    e.register_fn("set_word", |line: &str, letter: &str, v: FLOAT, d: INT| set_word(line, letter, v, d));
    e.register_fn("set_word", |line: &str, letter: &str, v: INT, d: INT| set_word(line, letter, v as FLOAT, d));
    e.register_fn("set_word", |line: &str, letter: &str, v: FLOAT| set_word(line, letter, v, 3));
    e.register_fn("set_word", |line: &str, letter: &str, v: INT| set_word(line, letter, v as FLOAT, 3));
    e.register_fn("remove_word", |line: &str, letter: &str| remove_word(line, letter));
    e.register_fn("strip_comment", |line: &str| split_comment(line).0);
    e.register_fn("comment_of", |line: &str| split_comment(line).1);
    e.register_fn("clean_line", |line: &str| clean_line(line).unwrap_or_default());
    e.register_fn("fmt", |v: FLOAT, d: INT| fmt_num(v, d));
    e.register_fn("fmt", |v: INT, d: INT| fmt_num(v as FLOAT, d));
    e.register_fn("fmt", |v: FLOAT| fmt_num(v, 3));
    e.register_fn("fmt", |v: INT| fmt_num(v as FLOAT, 3));
    e.register_fn("mm_to_in", |v: FLOAT| v / 25.4);
    e.register_fn("mm_to_in", |v: INT| v as FLOAT / 25.4);
    e.register_fn("in_to_mm", |v: FLOAT| v * 25.4);
    e.register_fn("in_to_mm", |v: INT| v as FLOAT * 25.4);
    e.register_fn("lines", |text: &str| -> Array { text.lines().map(|l| Dynamic::from(l.to_string())).collect() });
    e.register_fn("analyze", |job: Dynamic| analysis_map(&text_of(job)));
    e.register_fn("join_lines", |arr: Array| -> String {
        arr.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("\n")
    });
    // Convenience: numbers that might be ints or floats.
    e.register_fn("num", |v: INT| v as FLOAT);
    e.register_fn("num", |v: FLOAT| v);
    e.register_fn("num", |v: &str| v.trim().parse::<FLOAT>().unwrap_or(0.0));
}

/// Error text for the user; a script stopped by the time limit says so.
#[allow(clippy::boxed_local)] // call_fn hands errors over boxed
fn eval_error(e: Box<rhai::EvalAltResult>) -> String {
    match *e {
        rhai::EvalAltResult::ErrorTerminated(v, _) => format!("stopped: {v}"),
        other => tidy_error(other),
    }
}

fn tidy_error(e: impl std::fmt::Display) -> String {
    e.to_string().replace("Function not found: ", "Unknown function: ")
}

/// Compile a plug-in from source and read its `info()`.
pub fn load_plugin_source(path: &Path, source: &str) -> Result<Plugin, String> {
    let file = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let log = Arc::new(Mutex::new(Vec::new()));
    let e = engine(log, Limits { max_operations: 1_000_000, max_time: Duration::from_secs(2) });
    let ast = e.compile(source).map_err(|err| format!("{file}: {}", tidy_error(err)))?;
    let has = |name: &str, n: usize| ast.iter_functions().any(|f| f.name == name && f.params.len() == n);
    if !has("info", 0) {
        return Err(format!("{file}: missing `fn info()`"));
    }
    let live = has("live", 2);
    if !has("run", 2) && !live {
        return Err(format!("{file}: missing `fn run(inputs, ctx)` (or `fn live(line, params)` for a live filter)"));
    }
    let info: Dynamic = e
        .call_fn(&mut Scope::new(), &ast, "info", ())
        .map_err(|err| format!("{file}: info() failed: {}", eval_error(err)))?;
    let v = serde_json::to_value(&info).map_err(|err| format!("{file}: info() result: {err}"))?;
    let id = plugin_id(path);
    let info = info_from_json(&id, &file, &v)?;
    Ok(Plugin { id, path: path.to_path_buf(), info, ast })
}

fn info_from_json(id: &str, file: &str, v: &Value) -> Result<ToolInfo, String> {
    let obj = v.as_object().ok_or_else(|| format!("{file}: info() must return a map like #{{ name: ..., kind: ... }}"))?;
    let s = |k: &str| obj.get(k).and_then(|x| x.as_str()).map(String::from);
    let name = s("name").unwrap_or_else(|| file.trim_end_matches(".rhai").to_string());
    let kind = s("kind").unwrap_or_else(|| "generate".into());
    if !["transform", "generate", "check", "live"].contains(&kind.as_str()) {
        return Err(format!("{file}: kind must be \"transform\", \"generate\", \"check\" or \"live\" (got \"{kind}\")"));
    }
    let mut inputs = Vec::new();
    for (n, item) in obj.get("inputs").and_then(|x| x.as_array()).cloned().unwrap_or_default().iter().enumerate() {
        // `default` is a reserved word in Rhai, so scripts write `value:` (or a quoted "default":).
        let mut item = item.clone();
        if let Some(o) = item.as_object_mut() {
            if let Some(v) = o.remove("value") {
                o.entry("default").or_insert(v);
            }
        }
        let mut inp: ToolInput = serde_json::from_value(item)
            .map_err(|err| format!("{file}: input {} is not valid ({err}); it needs at least id, label and type", n + 1))?;
        if !["number", "text", "bool", "select", "position"].contains(&inp.kind.as_str()) {
            return Err(format!(
                "{file}: input \"{}\" has type \"{}\"; use number, text, bool, select or position",
                inp.id, inp.kind
            ));
        }
        if inp.kind == "select" && inp.options.as_ref().is_none_or(|o| o.is_empty()) {
            return Err(format!("{file}: select input \"{}\" needs options: [...]", inp.id));
        }
        if inp.label.is_empty() {
            inp.label = inp.id.clone();
        }
        inputs.push(inp);
    }
    Ok(ToolInfo { id: id.to_string(), name, summary: s("summary").unwrap_or_default(), builtin: false, kind, inputs })
}

/// Load one `.rhai` file.
pub fn load_plugin(path: &Path) -> Result<Plugin, String> {
    let src = std::fs::read_to_string(path)
        .map_err(|e| format!("{}: can't read ({e})", path.file_name().unwrap_or_default().to_string_lossy()))?;
    load_plugin_source(path, &src)
}

/// Load every `.rhai` file in `dir` (not sub-folders), sorted by file name. Broken files
/// come back as `Err` with a message for the user.
pub fn load_plugins(dir: &Path) -> Vec<Result<Plugin, (PathBuf, String)>> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("rhai")))
        .collect();
    paths.sort();
    paths.into_iter().map(|p| load_plugin(&p).map_err(|e| (p, e))).collect()
}

fn xyz_map(p: [f64; 3]) -> Dynamic {
    let mut m = Map::new();
    m.insert("x".into(), Dynamic::from_float(p[0]));
    m.insert("y".into(), Dynamic::from_float(p[1]));
    m.insert("z".into(), Dynamic::from_float(p[2]));
    Dynamic::from_map(m)
}

/// Turn the UI's input values into a Rhai map, filling defaults and making every `number`
/// input a float (so `inputs.depth * 2` and `inputs.depth / 3` behave as expected).
fn inputs_map(info: &ToolInfo, inputs: &Value) -> Result<Map, String> {
    let mut m = Map::new();
    if let Some(obj) = inputs.as_object() {
        for (k, v) in obj {
            m.insert(k.as_str().into(), rhai::serde::to_dynamic(v).map_err(|e| e.to_string())?);
        }
    }
    for inp in &info.inputs {
        let cur = m.get(inp.id.as_str()).cloned().filter(|d| !d.is_unit());
        let v = match cur {
            Some(v) => v,
            None => match &inp.default {
                Some(d) => rhai::serde::to_dynamic(d).map_err(|e| e.to_string())?,
                None => Dynamic::UNIT,
            },
        };
        let v = if inp.kind == "number" {
            if let Ok(i) = v.as_int() {
                Dynamic::from_float(i as FLOAT)
            } else if let Some(s) = v.clone().try_cast::<ImmutableString>() {
                match s.trim().parse::<FLOAT>() {
                    Ok(f) => Dynamic::from_float(f),
                    Err(_) => return Err(format!("\"{}\" must be a number", inp.label)),
                }
            } else {
                v
            }
        } else if inp.kind == "position" && v.is_array() {
            let a = v.clone().cast::<Array>();
            let f = |i: usize| a.get(i).and_then(|d| d.as_float().ok().or(d.as_int().ok().map(|x| x as FLOAT))).unwrap_or(0.0);
            xyz_map([f(0), f(1), f(2)])
        } else {
            v
        };
        m.insert(inp.id.as_str().into(), v);
    }
    Ok(m)
}

fn ctx_map(ctx: &ToolContext) -> Map {
    let mut m = Map::new();
    let job = match &ctx.job_text {
        Some(t) => Dynamic::from_array(t.lines().map(|l| Dynamic::from(l.to_string())).collect()),
        None => Dynamic::from(""),
    };
    m.insert("job".into(), job);
    m.insert("job_name".into(), Dynamic::from(ctx.job_name.clone().unwrap_or_default()));
    m.insert("pos".into(), xyz_map(ctx.pos));
    m.insert("mpos".into(), xyz_map(ctx.mpos));
    m.insert("units".into(), Dynamic::from(ctx.units.clone()));
    m
}

fn lines_or_text(v: &Value, what: &str) -> Result<String, String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Array(a) => Ok(a
            .iter()
            .map(|x| match x {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")),
        _ => Err(format!("`{what}` must be text or an array of lines")),
    }
}

/// Run a plug-in's `run(inputs, ctx)` with the default [`Limits`].
pub fn run_plugin(p: &Plugin, inputs: &Value, ctx: &ToolContext) -> Result<PluginOutput, String> {
    run_plugin_with_limits(p, inputs, ctx, Limits::default())
}

/// Run a plug-in's `run(inputs, ctx)`.
pub fn run_plugin_with_limits(p: &Plugin, inputs: &Value, ctx: &ToolContext, limits: Limits) -> Result<PluginOutput, String> {
    let name = &p.info.name;
    let log = Arc::new(Mutex::new(Vec::new()));
    let e = engine(log.clone(), limits);
    let args = (Dynamic::from_map(inputs_map(&p.info, inputs)?), Dynamic::from_map(ctx_map(ctx)));
    let r: Dynamic = e
        .call_fn(&mut Scope::new(), &p.ast, "run", args)
        .map_err(|err| format!("{name}: {}", eval_error(err)))?;
    let mut out = PluginOutput { log: log.lock().unwrap().clone(), ..Default::default() };
    if r.is_unit() {
        return Ok(out);
    }
    if r.is_string() {
        out.message = Some(r.to_string());
        return Ok(out);
    }
    let v = serde_json::to_value(&r).map_err(|err| format!("{name}: result: {err}"))?;
    let Some(obj) = v.as_object() else {
        return Err(format!("{name}: run() must return a map like #{{ gcode: ..., message: ... }}"));
    };
    for (k, val) in obj {
        match k.as_str() {
            "gcode" => out.gcode = Some(lines_or_text(val, "gcode")?),
            "job" => out.job = Some(lines_or_text(val, "job")?),
            "name" => out.job_name = val.as_str().map(String::from),
            "message" => out.message = Some(val.as_str().map(String::from).unwrap_or_else(|| val.to_string())),
            "warnings" => match val {
                Value::Array(a) => {
                    out.warnings = a.iter().map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).collect()
                }
                Value::String(s) => out.warnings = vec![s.clone()],
                Value::Null => {}
                _ => return Err(format!("{name}: `warnings` must be a list of text")),
            },
            "data" => out.data = Some(val.clone()),
            other => out.warnings.push(format!("(plug-in returned an unknown field \"{other}\"; it was ignored)")),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(job: Option<&str>) -> ToolContext {
        ToolContext {
            job_name: job.map(|_| "part.nc".to_string()),
            job_text: job.map(String::from),
            pos: [1.0, 2.0, 3.0],
            mpos: [-10.0, -20.0, -30.0],
            units: "mm".into(),
            ..Default::default()
        }
    }

    fn load(src: &str) -> Plugin {
        load_plugin_source(Path::new("/x/My Tool.rhai"), src).unwrap()
    }

    #[test]
    fn info_and_run() {
        let p = load(
            r#"
            fn info() { #{ name: "Hello", summary: "says hi", kind: "generate",
                inputs: [ #{ id: "n", label: "Count", type: "number", value: 2 } ] } }
            fn run(inputs, ctx) {
                let g = [];
                for i in 0..2 { g.push("G0 X" + fmt(inputs.n * (i + 1), 2) + " Y" + fmt(ctx.pos.y)); }
                print("made " + g.len());
                #{ gcode: g, message: "ok " + ctx.units, warnings: "careful" }
            }
        "#,
        );
        assert_eq!(p.id, "plugin:my-tool");
        assert_eq!(p.info.name, "Hello");
        assert_eq!(p.info.inputs[0].kind, "number");
        let out = run_plugin(&p, &serde_json::json!({}), &ctx(None)).unwrap();
        assert_eq!(out.gcode.as_deref(), Some("G0 X2 Y2\nG0 X4 Y2"));
        assert_eq!(out.message.as_deref(), Some("ok mm"));
        assert_eq!(out.warnings, vec!["careful"]);
        assert_eq!(out.log, vec!["made 2"]);
        // Int input from the UI becomes a float: 3 / 2 = 1.5, not 1.
        let p2 = load(r#"fn info() { #{ kind: "generate", inputs: [#{id:"a", label:"A", type:"number"}] } } fn run(i, c) { #{ message: fmt(i.a / 2, 2) } }"#);
        let out = run_plugin(&p2, &serde_json::json!({"a": 3}), &ctx(None)).unwrap();
        assert_eq!(out.message.as_deref(), Some("1.5"));
    }

    #[test]
    fn helpers() {
        let p = load(
            r#"
            fn info() { #{ kind: "check" } }
            fn run(inputs, ctx) {
                let w = parse_words("G1 X1.5 (hi) F300");
                let a = analyze(ctx.job);
                #{ data: #{
                    n: w.len(), l: w[1].letter, v: w[1].value,
                    f: get_word("G1 X1 F300 ; c", "f"), none: get_word("G1 X1", "F"),
                    s1: set_word("G1X1F300", "F", 150), s2: set_word("G1 X1 (c)", "F", 99.5, 1),
                    s3: set_word("G1 X1 F300 ; c", "f", 1.23456, 2),
                    r: remove_word("G1 X1 S100 F2", "S"),
                    c: clean_line(" g1 x1 (a) "), sc: strip_comment("G0 X1 (a)"), co: comment_of("G0 X1 (a)"),
                    lines: a.lines, maxx: a.bounds.max_x, has: has_word("G0 X1", "x"),
                    mm: in_to_mm(1), inch: fmt(mm_to_in(25.4), 4)
                } }
            }
        "#,
        );
        let out = run_plugin(&p, &serde_json::json!({}), &ctx(Some("G21 G90\nG0 X0 Y0 Z0\nG1 X12 F100\n"))).unwrap();
        let d = out.data.unwrap();
        assert_eq!(d["n"], 3);
        assert_eq!(d["l"], "X");
        assert_eq!(d["v"], 1.5);
        assert_eq!(d["f"], 300.0);
        assert!(d["none"].is_null());
        assert_eq!(d["s1"], "G1X1F150");
        assert_eq!(d["s2"], "G1 X1 F99.5 (c)");
        assert_eq!(d["s3"], "G1 X1 F1.23 ; c");
        assert_eq!(d["r"], "G1 X1 F2");
        assert_eq!(d["c"], "G1X1");
        assert_eq!(d["sc"], "G0 X1");
        assert_eq!(d["co"], "(a)");
        assert_eq!(d["lines"], 3);
        assert_eq!(d["maxx"], 12.0);
        assert_eq!(d["has"], true);
        assert_eq!(d["mm"], 25.4);
        assert_eq!(d["inch"], "1");
    }

    #[test]
    fn sandbox_limits() {
        // Infinite loop is stopped.
        let p = load(r#"fn info() { #{ kind: "check" } } fn run(i, c) { let x = 0; loop { x += 1; } }"#);
        let lim = Limits { max_operations: 100_000, max_time: Duration::from_secs(5) };
        let err = run_plugin_with_limits(&p, &serde_json::json!({}), &ctx(None), lim).unwrap_err();
        assert!(err.contains("Too many operations"), "{err}");
        let lim = Limits { max_operations: u64::MAX, max_time: Duration::from_millis(200) };
        let err = run_plugin_with_limits(&p, &serde_json::json!({}), &ctx(None), lim).unwrap_err();
        assert!(err.contains("took longer"), "{err}");
        // No modules / file access.
        let p = load(r#"fn info() { #{ kind: "check" } } fn run(i, c) { import "x" as y; 1 }"#);
        assert!(run_plugin(&p, &serde_json::json!({}), &ctx(None)).is_err());
        // eval is disabled at compile time.
        assert!(load_plugin_source(Path::new("e.rhai"), r#"fn info() { #{} } fn run(i, c) { eval("1") }"#).is_err());
    }

    #[test]
    fn bad_plugins_explain_themselves() {
        let e = load_plugin_source(Path::new("a.rhai"), "fn info() { #{} ").unwrap_err();
        assert!(e.starts_with("a.rhai:"), "{e}");
        let e = load_plugin_source(Path::new("b.rhai"), "fn info() { #{} }").unwrap_err();
        assert!(e.contains("missing `fn run(inputs, ctx)`"), "{e}");
        let e = load_plugin_source(Path::new("c.rhai"), r#"fn info() { #{ kind: "make" } } fn run(i, c) {}"#).unwrap_err();
        assert!(e.contains("kind must be"), "{e}");
        let e = load_plugin_source(Path::new("d.rhai"), r#"fn info() { #{ inputs: [#{ id: "a", label: "A", type: "slider" }] } } fn run(i, c) {}"#).unwrap_err();
        assert!(e.contains("type \"slider\""), "{e}");
        let p = load(r#"fn info() { #{} } fn run(i, c) { 42 }"#);
        assert!(run_plugin(&p, &serde_json::json!({}), &ctx(None)).unwrap_err().contains("must return a map"));
    }

    #[test]
    fn position_inputs_become_maps() {
        let p = load(r#"fn info() { #{ inputs: [#{ id: "p", label: "P", type: "position" }] } } fn run(i, c) { #{ message: fmt(i.p.x + i.p.y + i.p.z) } }"#);
        let out = run_plugin(&p, &serde_json::json!({"p": [1, 2.5, 3]}), &ctx(None)).unwrap();
        assert_eq!(out.message.as_deref(), Some("6.5"));
    }
}


/// A `kind: "live"` plug-in, ready to rewrite job lines one at a time while a job streams.
///
/// The script defines `fn live(line, params)` and returns the line to send (a string), or
/// `()` to send the line unchanged. `this` is a map that keeps its contents from line to line
/// (for counters or remembered modal state); it starts empty for each job.
pub struct LiveScript {
    pub id: String,
    pub info: ToolInfo,
    engine: Engine,
    ast: AST,
    state: Dynamic,
}

impl LiveScript {
    pub fn new(p: &Plugin) -> Result<LiveScript, String> {
        if p.info.kind != "live" {
            return Err(format!("{} is not a live filter", p.info.name));
        }
        let log = Arc::new(Mutex::new(Vec::new()));
        // Per call: a small operation budget so one line can never stall the stream.
        let engine = engine(log, Limits { max_operations: 200_000, max_time: Duration::from_secs(60 * 60 * 24 * 365) });
        Ok(LiveScript { id: p.id.clone(), info: p.info.clone(), engine, ast: p.ast.clone(), state: Dynamic::from_map(Map::new()) })
    }

    pub fn reset(&mut self) {
        self.state = Dynamic::from_map(Map::new());
    }

    /// The rewritten line, or `None` to keep it as it is.
    pub fn apply(&mut self, line: &str, params: &Value) -> Result<Option<String>, String> {
        let params = Dynamic::from_map(inputs_map(&self.info, params)?);
        let opts = rhai::CallFnOptions::new().bind_this_ptr(&mut self.state).eval_ast(false);
        let r: Dynamic = self
            .engine
            .call_fn_with_options(opts, &mut Scope::new(), &self.ast, "live", (line.to_string(), params))
            .map_err(|err| format!("{}: {}", self.info.name, eval_error(err)))?;
        if r.is_unit() {
            return Ok(None);
        }
        if r.is_string() {
            return Ok(Some(r.to_string()));
        }
        Err(format!("{}: live() must return the line as a string", self.info.name))
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    #[test]
    fn live_script_rewrites_and_keeps_state() {
        let src = r#"
            fn info() { #{ name: "Count", kind: "live", inputs: [ #{ id: "add", label: "Add", type: "number", value: 1.0 } ] } }
            fn live(line, params) {
                if this.n == () { this.n = 0; }
                this.n += 1;
                if line.starts_with("G0") { return line + " ; " + this.n + " " + params.add; }
                ()
            }
        "#;
        let p = load_plugin_source(Path::new("count.rhai"), src).unwrap();
        assert_eq!(p.info.kind, "live");
        let mut l = LiveScript::new(&p).unwrap();
        let params = serde_json::json!({ "add": 2.0 });
        assert_eq!(l.apply("G1X1", &params).unwrap(), None);
        assert_eq!(l.apply("G0X1", &params).unwrap().as_deref(), Some("G0X1 ; 2 2.0"));
        l.reset();
        assert_eq!(l.apply("G0X1", &params).unwrap().as_deref(), Some("G0X1 ; 1 2.0"));
    }
}
