//! What the user told RouterCraft about the machine (Machine setup), kept in prefs.json.

use gantry_tools::probe::{BoreProbe, ZProbe};
use serde_json::{json, Value};

/// Safe Z for trips across the bed, machine mm (`safeZMachine`): just below the home switch.
pub(crate) fn safe_z(prefs: &Value) -> f64 {
    prefs.get("safeZMachine").and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(-3.0)
}

/// Does the machine have a BitSetter (or another tool length sensor at a fixed spot)?
pub(crate) fn has_bitsetter(prefs: &Value) -> bool {
    prefs.get("bitSetter").and_then(Value::as_bool).unwrap_or(false)
}

/// Where the BitSetter is, machine X and Y. `None`: the machine has none, or nobody has shown
/// RouterCraft its spot yet.
pub(crate) fn bitsetter(prefs: &Value) -> Option<[f64; 2]> {
    let at = |k: &str| prefs.get(k).and_then(Value::as_f64).filter(|v| v.is_finite());
    Some([at("bitsetterX")?, at("bitsetterY")?]).filter(|_| has_bitsetter(prefs))
}

/// The touch plate the machine has (`touchPlate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plate {
    /// Hooks over a corner of the stock and has a bore that finds it in X and Y. Its top gives
    /// Z, at one height lying flat and at another hooked on.
    BitZero,
    /// Lies flat on the stock: Z only.
    Flat,
    None,
}

/// `None` until the user has said what the machine has, like the screen: a probe with a plate
/// height that nobody gave could set Z zero anywhere.
pub(crate) fn plate(prefs: &Value) -> Plate {
    match prefs.get("touchPlate").and_then(Value::as_str) {
        Some("bitzero") => Plate::BitZero,
        Some("flat") => Plate::Flat,
        _ => Plate::None,
    }
}

/// Height of the plate's top above the stock (mm): lying flat, and hooked on a corner.
pub(crate) fn plate_heights(prefs: &Value) -> [f64; 2] {
    let mm = |k: &str, or: f64| prefs.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(or);
    [mm("plateFlatMm", ZProbe::default().plate_mm), mm("plateCornerMm", BoreProbe::default().plate_mm)]
}

/// Has the plate to be touched to the bit once before a probe, so that the controller is seen to
/// notice it (`probeCheck`)?
pub(crate) fn probe_check(prefs: &Value) -> bool {
    prefs.get("probeCheck").and_then(Value::as_bool).unwrap_or(true)
}

/// Settings written before Machine setup existed (`layoutV` below 6). RouterCraft knew one machine
/// then, a Shapeoko 5 Pro 4x4 with its BitSetter, and never asked. Such a setup goes on
/// working as it did. Returns whether anything changed. The screen has the same list
/// (`ONE_MACHINE` in ui/src/settings.ts, compared by ui/tests/settings.test.ts).
pub(crate) fn upgrade(prefs: &mut Value) -> bool {
    let Some(p) = prefs.as_object_mut() else { return false };
    if !p.get("layoutV").and_then(Value::as_f64).is_some_and(|v| v < 6.0) {
        return false;
    }
    for (k, v) in [
        ("machineSetup", json!(true)),
        ("machine", json!("shapeoko-5-pro")),
        ("machineName", json!("Shapeoko 5 Pro 4x4")),
        ("bitSetter", json!(true)),
        ("bitsetterX", json!(-0.5)),
        ("bitsetterY", json!(-1219.5)),
        ("touchPlate", json!("bitzero")),
        ("probeCheck", json!(false)),
        ("router", json!("carbide")),
        ("machineLook", json!("ghost")),
    ] {
        p.entry(k).or_insert(v);
    }
    p.insert("layoutV".into(), json!(6));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_assumed_about_the_touch_plate() {
        assert_eq!(plate(&json!({})), Plate::None);
        assert_eq!(plate(&json!({ "touchPlate": 7 })), Plate::None);
        assert_eq!(plate(&json!({ "touchPlate": "flat" })), Plate::Flat);
        assert_eq!(plate(&json!({ "touchPlate": "bitzero" })), Plate::BitZero);
        assert_eq!(plate_heights(&json!({})), [15.5, 13.0]);
        assert_eq!(plate_heights(&json!({ "plateFlatMm": 19.05, "plateCornerMm": "x" })), [19.05, 13.0]);
        assert_eq!(plate_heights(&json!({ "plateFlatMm": 0, "plateCornerMm": -3.0 })), [15.5, 13.0]);
        assert!(probe_check(&json!({})) && !probe_check(&json!({ "probeCheck": false })));
    }

    #[test]
    fn only_settings_from_before_machine_setup_are_filled_in() {
        // Nothing saved yet, or only what the phone saved before the first window opened: the
        // machine is unknown and stays so.
        for fresh in [json!({}), json!({ "jogSel": {} }), json!({ "layoutV": 6, "bitSetter": false })] {
            let mut p = fresh.clone();
            assert!(!upgrade(&mut p));
            assert_eq!(p, fresh);
            assert_eq!(bitsetter(&p), None);
        }
        let mut old = json!({ "layoutV": 5, "units": "in", "bitsetterX": -2.0 });
        assert!(upgrade(&mut old));
        assert_eq!(bitsetter(&old), Some([-2.0, -1219.5]), "a spot set by hand stays");
        assert_eq!((plate(&old), probe_check(&old)), (Plate::BitZero, false));
        assert_eq!((old["units"].as_str(), old["layoutV"].as_f64()), (Some("in"), Some(6.0)));
        // Switched off later: it stays off.
        old["bitSetter"] = json!(false);
        assert!(!upgrade(&mut old));
        assert_eq!(bitsetter(&old), None);
    }
}
