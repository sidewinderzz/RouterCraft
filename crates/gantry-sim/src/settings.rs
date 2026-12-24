//! GRBL `$` settings: the table that `$$` prints and the values the simulator itself obeys.
//!
//! Values are kept as `f64` and printed the way GRBL 1.1h prints them: flags and masks as
//! integers, spindle RPM with no decimals, everything else with three decimals.

use std::collections::BTreeMap;

use crate::gcode::err;
use crate::SimOptions;

/// How a setting is printed by `$$`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    /// Flags, masks and small integers (`$22=1`).
    Int,
    /// Spindle RPM (`$30=24000`).
    Rpm,
    /// Lengths, rates, accelerations (`$110=5000.000`).
    Float,
}

/// Every setting GRBL 1.1h knows, in `$$` order. Writing any other number is `error:3`.
const KNOWN: &[(u16, Format)] = &[
    (0, Format::Int),
    (1, Format::Int),
    (2, Format::Int),
    (3, Format::Int),
    (4, Format::Int),
    (5, Format::Int),
    (6, Format::Int),
    (10, Format::Int),
    (11, Format::Float),
    (12, Format::Float),
    (13, Format::Int),
    (20, Format::Int),
    (21, Format::Int),
    (22, Format::Int),
    (23, Format::Int),
    (24, Format::Float),
    (25, Format::Float),
    (26, Format::Int),
    (27, Format::Float),
    (30, Format::Rpm),
    (31, Format::Rpm),
    (32, Format::Int),
    (100, Format::Float),
    (101, Format::Float),
    (102, Format::Float),
    (110, Format::Float),
    (111, Format::Float),
    (112, Format::Float),
    (120, Format::Float),
    (121, Format::Float),
    (122, Format::Float),
    (130, Format::Float),
    (131, Format::Float),
    (132, Format::Float),
];

/// The controller's settings, as stored in GRBL's EEPROM.
#[derive(Clone, Debug)]
pub(crate) struct Settings {
    values: BTreeMap<u16, f64>,
    /// See `SimOptions::origin_at_home`.
    origin_at_home: bool,
}

impl Settings {
    /// Shapeoko-like defaults. Homing, soft limits and travel come from the options.
    pub(crate) fn defaults(opts: &SimOptions) -> Self {
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        let values = [
            (0, 10.0),   // step pulse, us
            (1, 255.0),  // step idle delay (255 = keep motors enabled)
            (2, 0.0),    // step port invert mask
            (3, 0.0),    // direction port invert mask
            (4, 0.0),    // step enable invert
            (5, 0.0),    // limit pins invert
            (6, 0.0),    // probe pin invert
            (10, 255.0), // status report mask: bit0 = MPos (else WPos), bit1 = Bf field
            (11, 0.010), // junction deviation, mm
            (12, 0.002), // arc tolerance, mm
            (13, 0.0),   // report inches
            (20, flag(opts.soft_limits && opts.homing_enabled)),
            (21, 0.0), // hard limits
            (22, flag(opts.homing_enabled)),
            (23, opts.homing_dir as f64), // homing direction invert mask
            (24, 100.0),   // homing feed, mm/min
            (25, 1000.0),  // homing seek, mm/min
            (26, 250.0),   // homing debounce, ms
            (27, 1.0),     // homing pull-off, mm
            (30, 24000.0), // max spindle speed, RPM
            (31, 0.0),     // min spindle speed, RPM
            (32, 0.0),     // laser mode
            (100, 40.0),   // steps/mm
            (101, 40.0),
            (102, 200.0),
            (110, 5000.0), // max rate, mm/min (G0 runs at this)
            (111, 5000.0),
            (112, 5000.0),
            (120, 400.0), // acceleration, mm/s^2 (not simulated: motion is constant velocity)
            (121, 400.0),
            (122, 400.0),
            (130, opts.max_travel[0]), // max travel, mm (machine envelope is -travel..0)
            (131, opts.max_travel[1]),
            (132, opts.max_travel[2]),
        ];
        Settings {
            values: values.into_iter().collect(),
            origin_at_home: opts.origin_at_home,
        }
    }

    pub(crate) fn get(&self, n: u16) -> f64 {
        self.values.get(&n).copied().unwrap_or(0.0)
    }

    /// `$n=value`. Errors are GRBL status codes.
    pub(crate) fn set(&mut self, n: u16, value: f64) -> Result<(), u8> {
        let Some(&(_, format)) = KNOWN.iter().find(|(k, _)| *k == n) else {
            return Err(err::INVALID_STATEMENT);
        };
        if value < 0.0 {
            return Err(err::NEGATIVE_VALUE);
        }
        let value = if format == Format::Float {
            value
        } else {
            value.trunc()
        };
        match n {
            // Soft limits need homing, because the envelope is only known after homing.
            20 if value != 0.0 && !self.homing_enabled() => return Err(err::SOFT_LIMIT_ERROR),
            // Turning homing off also turns soft limits off (GRBL does the same).
            22 if value == 0.0 => {
                self.values.insert(20, 0.0);
            }
            _ => {}
        }
        self.values.insert(n, value);
        Ok(())
    }

    /// The `$$` dump, one `$n=value\r\n` line per setting (without the final `ok`).
    pub(crate) fn dump(&self) -> String {
        let mut out = String::new();
        for &(n, format) in KNOWN {
            let v = self.get(n);
            let text = match format {
                Format::Int | Format::Rpm => format!("{}", v.round() as i64),
                Format::Float => format!("{v:.3}"),
            };
            out.push_str(&format!("${n}={text}\r\n"));
        }
        out
    }

    pub(crate) fn homing_enabled(&self) -> bool {
        self.get(22) != 0.0
    }

    pub(crate) fn soft_limits(&self) -> bool {
        self.get(20) != 0.0
    }

    /// `$13=1`: positions and rates are reported in inches.
    pub(crate) fn report_inches(&self) -> bool {
        self.get(13) != 0.0
    }

    /// `$10` bit 0: report `MPos` (else `WPos`).
    pub(crate) fn report_mpos(&self) -> bool {
        (self.get(10) as u32) & 1 != 0
    }

    /// `$10` bit 1: include the `Bf:` field.
    pub(crate) fn report_buffer(&self) -> bool {
        (self.get(10) as u32) & 2 != 0
    }

    pub(crate) fn arc_tolerance(&self) -> f64 {
        self.get(12).max(1e-4)
    }

    pub(crate) fn homing_pulloff(&self) -> f64 {
        self.get(27)
    }

    pub(crate) fn spindle_range(&self) -> (f64, f64) {
        (self.get(31), self.get(30))
    }

    /// Per-axis max rate, mm/min.
    pub(crate) fn max_rate(&self) -> [f64; 3] {
        [self.get(110), self.get(111), self.get(112)].map(|r| r.max(1.0))
    }

    /// Per-axis max travel, mm. The machine envelope is `-travel..=0` on each axis.
    pub(crate) fn max_travel(&self) -> [f64; 3] {
        [self.get(130), self.get(131), self.get(132)]
    }

    /// Does this axis home at its low end (`$23`)?
    fn homes_low(&self, a: usize) -> bool {
        (self.get(23) as u32) >> a & 1 != 0
    }

    /// Where homing leaves the machine, machine coordinates.
    pub(crate) fn homed_at(&self) -> [f64; 3] {
        let (travel, off) = (self.max_travel(), self.homing_pulloff());
        std::array::from_fn(|a| match (self.origin_at_home, self.homes_low(a)) {
            (true, _) => 0.0,
            (false, true) => -travel[a] + off,
            (false, false) => -off,
        })
    }

    /// True when `p` (machine coordinates) is inside the soft-limit envelope.
    pub(crate) fn within_travel(&self, p: [f64; 3]) -> bool {
        const EPS: f64 = 1e-6;
        let travel = self.max_travel();
        (0..3).all(|a| {
            let (lo, hi) = if self.origin_at_home && self.homes_low(a) { (0.0, travel[a]) } else { (-travel[a], 0.0) };
            p[a] <= hi + EPS && p[a] >= lo - EPS
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dump_formats_like_grbl() {
        let s = Settings::defaults(&SimOptions::default());
        let d = s.dump();
        assert!(d.starts_with("$0=10\r\n"));
        assert!(d.contains("$11=0.010\r\n"));
        assert!(d.contains("$22=1\r\n"));
        assert!(d.contains("$30=24000\r\n"));
        assert!(d.contains("$110=5000.000\r\n"));
        assert!(d.contains("$132=150.000\r\n"));
    }

    #[test]
    fn soft_limits_need_homing() {
        let mut s = Settings::defaults(&SimOptions::default());
        assert_eq!(s.set(20, 1.0), Ok(()));
        assert!(s.soft_limits());
        assert_eq!(s.set(22, 0.0), Ok(()));
        assert!(!s.soft_limits(), "disabling homing disables soft limits");
        assert_eq!(s.set(20, 1.0), Err(err::SOFT_LIMIT_ERROR));
        assert_eq!(s.set(99, 1.0), Err(err::INVALID_STATEMENT));
        assert_eq!(s.set(110, -1.0), Err(err::NEGATIVE_VALUE));
    }
}
