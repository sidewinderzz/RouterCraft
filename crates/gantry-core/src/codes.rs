//! GRBL 1.1 error, alarm and setting descriptions, so messages read like plain English.

/// Explanation for `error:N`.
pub fn error_text(code: u32) -> &'static str {
    match code {
        1 => "G-code words consist of a letter and a value. Letter was not found.",
        2 => "Missing the expected G-code word value or numeric value format is not valid.",
        3 => "Grbl '$' system command was not recognized or supported.",
        4 => "Negative value received for an expected positive value.",
        5 => "Homing cycle failure. Homing is not enabled via settings.",
        6 => "Minimum step pulse time must be greater than 3usec.",
        7 => "An EEPROM read failed. Auto-restoring affected EEPROM to default values.",
        8 => "Grbl '$' command cannot be used unless Grbl is IDLE.",
        9 => "G-code commands are locked out during alarm or jog state.",
        10 => "Soft limits cannot be enabled without homing also enabled.",
        11 => "Max characters per line exceeded. Received command line was not executed.",
        12 => "Grbl '$' setting value causes the step rate to exceed the maximum supported.",
        13 => "Safety door detected as opened and door state initiated.",
        14 => "Build info or startup line exceeded EEPROM line length limit.",
        15 => "Jog target exceeds machine travel. Jog command has been ignored.",
        16 => "Jog command has no '=' or contains prohibited g-code.",
        17 => "Laser mode requires PWM output.",
        20 => "Unsupported or invalid g-code command found in block.",
        21 => "More than one g-code command from same modal group found in block.",
        22 => "Feed rate has not yet been set or is undefined.",
        23 => "G-code command in block requires an integer value.",
        24 => "More than one g-code command that requires axis words found in block.",
        25 => "Repeated g-code word found in block.",
        26 => "No axis words found in block for g-code command or current modal state which requires them.",
        27 => "Line number value is invalid.",
        28 => "G-code command is missing a required value word.",
        29 => "G59.x work coordinate systems are not supported.",
        30 => "G53 only allowed with G0 and G1 motion modes.",
        31 => "Axis words found in block when no command or current modal state uses them.",
        32 => "G2 and G3 arcs require at least one in-plane axis word.",
        33 => "Motion command target is invalid.",
        34 => "Arc radius value is invalid.",
        35 => "G2 and G3 arcs require at least one in-plane offset word.",
        36 => "Unused value words found in block.",
        37 => "G43.1 dynamic tool length offset is not assigned to configured tool length axis.",
        38 => "Tool number greater than max supported value.",
        // From here on they are grblHAL's.
        39 => "A value is out of range.",
        40 => "Not allowed while a tool change is waiting.",
        41 => "The spindle has to turn for this command.",
        42 => "This command needs the ZX plane (G18).",
        43 => "The feed rate is higher than the machine allows.",
        44 => "The spindle speed is out of range.",
        45 => "A limit switch is pressed, so only homing is allowed.",
        46 => "The machine has to home first.",
        47 => "The controller doesn't know which tool is in.",
        48 => "Two values in this line contradict each other.",
        49 => "The controller's own test at power-up failed. Switch it off and on.",
        50 => "The emergency stop is pressed.",
        51 => "A motor driver reports a fault.",
        52 => "The setting's value is out of range.",
        53 => "This controller doesn't have that setting.",
        _ => "Your controller's manual explains this code.",
    }
}

/// What `ALARM:N` means and what to do about it. `homes`: this machine can home. Codes above 9
/// are grblHAL's; only 10 is also used by GRBL 1.1, for something else.
pub fn alarm_text(code: u32, homes: bool) -> String {
    let what = match code {
        1 => "A limit switch was hit.",
        2 => "Soft limit: the move would have gone past the machine's travel. The position is still right, so you can unlock and carry on.",
        3 => "The controller was reset while the machine was moving.",
        4 => "The probe was already touching before the probe move started. Check the clip and the wire.",
        5 => "The probe didn't touch anything on its way.",
        6 => "Homing was stopped.",
        7 => "Homing failed: the safety door was opened.",
        8 => "Homing failed: the switch stayed pressed after backing off from it.",
        9 => "Homing failed: the switch wasn't found.",
        10 => "Homing failed: the second switch of an axis with two motors wasn't found. On some controllers this means that the emergency stop is pressed.",
        11 => "This controller wants to home first.",
        12 => "A limit switch is pressed.",
        13 => "The probe touched something during another move.",
        14 => "The spindle didn't reach its speed in time.",
        15 => "Homing failed: the second switch of an axis with two motors wasn't found.",
        16 => "The controller's own test at power-up failed.",
        17 => "A motor driver reports a fault.",
        18 => "Homing failed: the homing settings don't fit together.",
        _ => "Your controller's manual explains this code.",
    };
    match (loses_position(code), homes) {
        (false, _) => what.to_string(),
        (true, true) => format!("{what} The position may be off now, so home the machine again."),
        (true, false) => format!("{what} The position may be off now, so check your zero before you cut."),
    }
}

/// Alarms after which the machine can no longer be sure where it is: it stopped dead, or homing
/// didn't finish.
pub fn loses_position(code: u32) -> bool {
    matches!(code, 1 | 3 | 6..=11 | 15 | 17 | 18)
}

/// Alarms after which the controller hears nothing but a reset. GRBL 1.1 doesn't even answer `?`
/// then.
pub fn needs_reset(code: u32) -> bool {
    matches!(code, 1 | 2 | 10 | 17)
}

/// (name, unit) for a `$N` firmware setting.
pub fn setting_info(n: u32) -> (&'static str, &'static str) {
    match n {
        0 => ("Step pulse time", "µs"),
        1 => ("Step idle delay", "ms"),
        2 => ("Step pulse invert", "mask"),
        3 => ("Step direction invert", "mask"),
        4 => ("Invert step enable pin", "bool"),
        5 => ("Invert limit pins", "bool"),
        6 => ("Invert probe pin", "bool"),
        10 => ("Status report options", "mask"),
        11 => ("Junction deviation", "mm"),
        12 => ("Arc tolerance", "mm"),
        13 => ("Report in inches", "bool"),
        20 => ("Soft limits enable", "bool"),
        21 => ("Hard limits enable", "bool"),
        22 => ("Homing cycle enable", "bool"),
        23 => ("Homing direction invert", "mask"),
        24 => ("Homing locate feed rate", "mm/min"),
        25 => ("Homing search seek rate", "mm/min"),
        26 => ("Homing switch debounce delay", "ms"),
        27 => ("Homing switch pull-off distance", "mm"),
        30 => ("Maximum spindle speed", "rpm"),
        31 => ("Minimum spindle speed", "rpm"),
        32 => ("Laser-mode enable", "bool"),
        100 => ("X-axis travel resolution", "step/mm"),
        101 => ("Y-axis travel resolution", "step/mm"),
        102 => ("Z-axis travel resolution", "step/mm"),
        110 => ("X-axis maximum rate", "mm/min"),
        111 => ("Y-axis maximum rate", "mm/min"),
        112 => ("Z-axis maximum rate", "mm/min"),
        120 => ("X-axis acceleration", "mm/s²"),
        121 => ("Y-axis acceleration", "mm/s²"),
        122 => ("Z-axis acceleration", "mm/s²"),
        130 => ("X-axis maximum travel", "mm"),
        131 => ("Y-axis maximum travel", "mm"),
        132 => ("Z-axis maximum travel", "mm"),
        _ => ("", ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alarms_say_what_to_do_on_this_machine() {
        for code in 0..=30 {
            let (homes, not) = (alarm_text(code, true), alarm_text(code, false));
            assert!(!not.contains("home the machine"), "{code}: {not}");
            assert_eq!(homes != not, loses_position(code), "{code}");
        }
        assert!(alarm_text(1, true).ends_with("home the machine again."));
        assert!(alarm_text(1, false).ends_with("check your zero before you cut."));
    }
}
