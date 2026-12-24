//! Macros: named blocks of plain G-code. Stored as `[{name, description?, gcode}]`.

use crate::machine::Snapshot;
use serde_json::{json, Value};

/// The macros a new install starts with, until the user saves a list of their own. They are made
/// for the machine that is connected: the back of the bed and the home corner are not at the
/// same positions on every machine, and one that can't home has no use for either.
pub fn defaults(snap: &Snapshot, safe_z: f64) -> Value {
    let n = |v: f64| ((v * 1000.0).round() / 1000.0).to_string();
    let lift = format!("G21\nG53 G0 Z{}", n(safe_z));
    let mut out = vec![];
    let mut add = |name: &str, description: &str, comment: &str, moves: String| {
        out.push(json!({ "name": name, "description": description, "gcode": format!("; {comment}\n{moves}") }));
    };
    if !snap.no_home {
        let back = snap.range[1].map_or(0.0, |r| r[1]) - 3.0;
        let text = "Load material: lift the bit and move the gantry to the back";
        add("Park back", text, text, format!("{lift}\nG53 G0 Y{}", n(back)));
        let [x, y] = home_spot(snap);
        add(
            "Go to home",
            "Lift the bit and rapid to the home corner, without running a homing cycle",
            "Lift the bit and rapid to where homing leaves the machine, without homing",
            format!("{lift}\nG53 G0 X{} Y{}", n(x), n(y)),
        );
    }
    let text = "Lift the bit and move to the current X/Y zero";
    add("To XY zero", text, text, format!("{lift}\nG90 G0 X0 Y0"));
    add(
        "Z0 + 1in",
        "Drop fast to 1.5 inch above Z zero, then ease down to 1 inch (25.4 mm) above it to check cutting depth",
        "Fast to 1.5 in above Z zero, then slowly down to 1 in (25.4 mm) above it",
        "G21 G90\nG0 Z38.1\nG1 Z25.4 F300".into(),
    );
    Value::Array(out)
}

/// Where homing leaves the machine: the pull-off distance (`$27`) inside the home corner.
pub(crate) fn home_spot(snap: &Snapshot) -> [f64; 2] {
    let off = snap.settings.get("$27").and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| *v > 0.0).unwrap_or(5.0);
    [0, 1].map(|i| match snap.range[i] {
        Some([lo, _]) if snap.home_low[i] => lo + off,
        Some([_, hi]) => hi - off,
        None => -off,
    })
}

/// Accepts gSender exports (`content`), UGS exports (`gcode`), or `{ "macros": [...] }`.
pub fn import(text: &str) -> Result<Value, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("Not a macro file: {e}"))?;
    let list = match &v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o.get("macros").and_then(Value::as_array).cloned().ok_or("No macros found in that file.")?,
        _ => return Err("No macros found in that file.".into()),
    };
    let mut out = vec![];
    for m in list {
        let name = m.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let gcode = m
            .get("gcode")
            .or_else(|| m.get("content"))
            .or_else(|| m.get("commands"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if name.is_empty() || gcode.trim().is_empty() {
            continue;
        }
        let description = m.get("description").and_then(Value::as_str).unwrap_or("").to_string();
        out.push(json!({ "name": name, "description": description, "gcode": gcode }));
    }
    if out.is_empty() {
        return Err("No macros found in that file.".into());
    }
    Ok(Value::Array(out))
}

/// gSender's macro language (`%wait`, `%X=...`, `[expr]`) isn't G-code. Refuse it rather than
/// send something half-understood to the machine.
pub fn check_plain(gcode: &str) -> Result<(), String> {
    for (i, raw) in gcode.lines().enumerate() {
        let code = raw.split(';').next().unwrap_or("");
        // strip ( ) comments
        let mut depth = 0;
        let mut bare = String::new();
        for c in code.chars() {
            match c {
                '(' => depth += 1,
                ')' if depth > 0 => depth -= 1,
                _ if depth == 0 => bare.push(c),
                _ => {}
            }
        }
        let t = bare.trim();
        if t.starts_with('%') && t.len() > 1 || t.contains('[') {
            return Err(format!(
                "Line {} uses gSender macro language ({t}). RouterCraft runs plain G-code only; use the built-in Probe/BitSetter tools or rewrite this macro.",
                i + 1
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_new_install_gets_macros_that_fit_its_machine() {
        let list = |s: &Snapshot| -> Vec<(String, String)> {
            let d = defaults(s, -3.0);
            let of = |m: &Value, k: &str| m[k].as_str().unwrap().to_string();
            d.as_array().unwrap().iter().map(|m| (of(m, "name"), of(m, "gcode").lines().skip(1).collect::<Vec<_>>().join(" "))).collect()
        };
        for (_, g) in list(&Snapshot::default()) {
            check_plain(&g).unwrap();
        }
        // The usual GRBL machine: homes at the back right, positions run from minus the travel to 0.
        let mut s = Snapshot { range: [Some([-1250.0, 0.0]), Some([-1230.0, 0.0]), Some([-150.0, 0.0])], ..Default::default() };
        s.settings.insert("$27".into(), "3.000".into());
        let m = list(&s);
        assert_eq!(m[0], ("Park back".into(), "G21 G53 G0 Z-3 G53 G0 Y-3".into()));
        assert_eq!(m[1], ("Go to home".into(), "G21 G53 G0 Z-3 G53 G0 X-3 Y-3".into()));
        assert_eq!(m[2], ("To XY zero".into(), "G21 G53 G0 Z-3 G90 G0 X0 Y0".into()));
        assert_eq!(m[3], ("Z0 + 1in".into(), "G21 G90 G0 Z38.1 G1 Z25.4 F300".into()));
        // Homes at the front left and counts up from there.
        s.range = [Some([0.0, 800.0]), Some([0.0, 600.0]), Some([-80.0, 0.0])];
        s.home_low = [true, true, false];
        let m = list(&s);
        assert_eq!(m[0].1, "G21 G53 G0 Z-3 G53 G0 Y597");
        assert_eq!(m[1].1, "G21 G53 G0 Z-3 G53 G0 X3 Y3");
        // Can't home: no trips to places measured from the home corner.
        s.no_home = true;
        assert_eq!(list(&s).into_iter().map(|m| m.0).collect::<Vec<_>>(), ["To XY zero", "Z0 + 1in"]);
    }

    #[test]
    fn import_gsender() {
        let v = import(r#"[{"name":"A","content":"G0 X1"},{"name":"B","content":""}]"#).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 1);
        assert_eq!(v[0]["gcode"], "G0 X1");
    }
    #[test]
    fn refuses_gsender_language() {
        assert!(check_plain("%wait\nG0 X1").is_err());
        assert!(check_plain("G0 X[SAVED_X]").is_err());
        assert!(check_plain("; 100% safe\nG0 X1 (50%)").is_ok());
    }
}
