//! Live filters: rewrite job lines just before they are sent, so settings like the retract
//! height can change while a job runs. Lines already in the controller's buffer (about 15
//! moves) run as they were sent; everything after uses the new setting.
//!
//! Every rewritten line still goes through the travel guard, and a filter output that isn't a
//! valid GRBL line (empty, over 79 characters) is ignored and the original line is sent.

use gantry_tools::plugins::{LiveScript, Plugin};
use gantry_tools::retract::LiveRetract;
use gantry_tools::tools::{ToolInfo, ToolInput};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

pub trait LiveFilter: Send {
    fn id(&self) -> &str;
    /// `{id, name, summary, enabled, params, inputs, note}` for the UI.
    fn info(&self) -> Value;
    fn enabled(&self) -> bool;
    /// Change the switch and/or parameters. Values are checked and clamped here.
    fn set(&mut self, enabled: Option<bool>, params: Option<&Value>) -> Result<(), String>;
    /// `src` is the 1-based line in the file. `None` keeps the line.
    fn apply(&mut self, src: usize, line: &str) -> Option<String>;
    /// A job (re)starts.
    fn reset(&mut self) {}
}

pub type Filters = Arc<Mutex<Vec<Box<dyn LiveFilter>>>>;

/// Run a job line through the enabled filters. Returns the line to send.
pub fn apply_all(filters: &Filters, src: usize, line: &str) -> (String, Vec<String>) {
    let mut cur = line.to_string();
    let mut notes = vec![];
    let mut fs = filters.lock().unwrap();
    for f in fs.iter_mut().filter(|f| f.enabled()) {
        let Some(out) = f.apply(src, &cur) else { continue };
        match crate::job::clean_line(&out) {
            Some(c) if c.len() <= crate::job::MAX_LINE && !c.starts_with('$') => cur = c,
            _ => notes.push(format!("{}: ignored an invalid line for line {src} ({out:?})", f.id())),
        }
    }
    (cur, notes)
}

fn num_input(id: &str, label: &str, default: f64, unit: &str, help: &str) -> ToolInput {
    ToolInput {
        id: id.into(),
        label: label.into(),
        kind: "number".into(),
        default: Some(json!(default)),
        unit: Some(unit.into()),
        options: None,
        help: Some(help.into()),
    }
}

/// Live retract height (the file's retracts up to its safe height).
pub struct RetractFilter {
    plan: LiveRetract,
    enabled: bool,
    /// File units.
    height: f64,
}

impl RetractFilter {
    pub fn new(plan: LiveRetract) -> Self {
        let height = plan.orig;
        RetractFilter { plan, enabled: false, height }
    }
    fn to_mm(&self, v: f64) -> f64 {
        if self.plan.inches {
            v * 25.4
        } else {
            v
        }
    }
}

impl LiveFilter for RetractFilter {
    fn id(&self) -> &str {
        "retract"
    }
    fn info(&self) -> Value {
        let u = if self.plan.inches { "in" } else { "mm" };
        let floor_mm = self.to_mm(self.plan.floor());
        json!({
            "id": "retract",
            "name": "Retract height",
            "summary": "Lower (or raise) the retracts between cuts while the job runs. Retracts before a tool change, a pause or the end stay at full height.",
            "enabled": self.enabled,
            "params": { "height": self.to_mm(self.height) },
            "inputs": [num_input("height", "Retract height above Z0", self.to_mm(self.plan.orig), "mm",
                &format!("Never lower than {:.2} mm (a hair above the stock top and Z0).", floor_mm))],
            "min": floor_mm,
            "max": self.to_mm(self.plan.ceiling()),
            "file_height": self.to_mm(self.plan.orig),
            "note": format!(
                "The file retracts to {} {u} ({} retracts can change).{}",
                gantry_tools::retract::fmt(self.plan.orig),
                self.plan.count(),
                if self.plan.top_known() { "" } else { " It doesn't say how high the stock is, so Z0 is taken as the top." }
            ),
        })
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set(&mut self, enabled: Option<bool>, params: Option<&Value>) -> Result<(), String> {
        // The stock top from Stock setup (work Z, mm) raises the floor if it's above Z0.
        if let Some(t) = params.and_then(|p| p.get("stock_top")).and_then(Value::as_f64).filter(|t| t.is_finite()) {
            self.plan.set_stock_top(if self.plan.inches { t / 25.4 } else { t });
            self.height = self.height.clamp(self.plan.floor(), self.plan.ceiling());
        }
        if let Some(h) = params.and_then(|p| p.get("height")).and_then(Value::as_f64) {
            if !h.is_finite() {
                return Err("Retract height must be a number.".into());
            }
            let file = if self.plan.inches { h / 25.4 } else { h };
            self.height = file.clamp(self.plan.floor(), self.plan.ceiling());
        }
        if let Some(e) = enabled {
            self.enabled = e;
        }
        Ok(())
    }
    fn apply(&mut self, src: usize, _line: &str) -> Option<String> {
        self.plan.apply(src.checked_sub(1)?, self.height)
    }
}

/// A `kind: "live"` Rhai plug-in.
pub struct ScriptFilter {
    script: LiveScript,
    info: ToolInfo,
    enabled: bool,
    params: Value,
    errors: u32,
    last_error: Option<String>,
}

impl ScriptFilter {
    pub fn new(p: &Plugin) -> Result<Self, String> {
        let script = LiveScript::new(p)?;
        let mut params = serde_json::Map::new();
        for i in &p.info.inputs {
            if let Some(d) = &i.default {
                params.insert(i.id.clone(), d.clone());
            }
        }
        Ok(ScriptFilter { info: p.info.clone(), script, enabled: false, params: Value::Object(params), errors: 0, last_error: None })
    }
}

impl LiveFilter for ScriptFilter {
    fn id(&self) -> &str {
        &self.info.id
    }
    fn info(&self) -> Value {
        json!({
            "id": self.info.id,
            "name": self.info.name,
            "summary": self.info.summary,
            "enabled": self.enabled,
            "params": self.params,
            "inputs": self.info.inputs,
            "note": self.last_error.clone().map(|e| format!("Turned off after errors: {e}")),
        })
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set(&mut self, enabled: Option<bool>, params: Option<&Value>) -> Result<(), String> {
        if let (Some(p), Some(o)) = (params.and_then(Value::as_object), self.params.as_object_mut()) {
            for (k, v) in p {
                o.insert(k.clone(), v.clone());
            }
        }
        if let Some(e) = enabled {
            self.enabled = e;
            if e {
                self.errors = 0;
                self.last_error = None;
            }
        }
        Ok(())
    }
    fn apply(&mut self, _src: usize, line: &str) -> Option<String> {
        match self.script.apply(line, &self.params) {
            Ok(v) => v,
            Err(e) => {
                self.errors += 1;
                if self.errors >= 3 {
                    self.enabled = false;
                }
                self.last_error = Some(e);
                None
            }
        }
    }
    fn reset(&mut self) {
        self.script.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retract_filter_clamps_and_rewrites() {
        let text = "(stockMax:4.0in, 4.0in, 0.0in)\nG90\nG20\nG0Z0.3\nG0X1Y1\nG1Z-0.1F12\nX2F40\nG0Z0.3\nG0X3Y3\nG1Z-0.1F12\nX4F40\nG0Z0.3\nM5\nM30\n";
        let plan = gantry_tools::retract::live_plan(text).unwrap();
        let filters: Filters = Arc::new(Mutex::new(vec![Box::new(RetractFilter::new(plan))]));
        // Off: nothing changes.
        assert_eq!(apply_all(&filters, 8, "G0Z0.3").0, "G0Z0.3");
        {
            let mut f = filters.lock().unwrap();
            // 2.54 mm = 0.1 in.
            f[0].set(Some(true), Some(&json!({ "height": 2.54 }))).unwrap();
        }
        assert_eq!(apply_all(&filters, 8, "G0Z0.3").0, "G0Z0.1");
        assert_eq!(apply_all(&filters, 12, "G0Z0.3").0, "G0Z0.3", "last retract stays high");
        // Dragged below zero: held a hair above the stock top.
        filters.lock().unwrap()[0].set(None, Some(&json!({ "height": -5.0 }))).unwrap();
        assert_eq!(apply_all(&filters, 8, "G0Z0.3").0, "G0Z0.02");
        let info = filters.lock().unwrap()[0].info();
        assert!((info["min"].as_f64().unwrap() - 0.508).abs() < 1e-9);
    }
}
