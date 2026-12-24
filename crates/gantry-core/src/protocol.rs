//! Parsing what GRBL 1.1 sends back, and the realtime command bytes we send it.

use serde::Serialize;

/// Single-byte realtime commands. GRBL acts on these immediately, outside the line buffer.
pub mod rt {
    pub const STATUS: u8 = b'?';
    pub const FEED_HOLD: u8 = b'!';
    pub const CYCLE_START: u8 = b'~';
    pub const SOFT_RESET: u8 = 0x18;
    pub const JOG_CANCEL: u8 = 0x85;
    pub const FEED_100: u8 = 0x90;
    pub const FEED_PLUS10: u8 = 0x91;
    pub const FEED_MINUS10: u8 = 0x92;
    pub const FEED_PLUS1: u8 = 0x93;
    pub const FEED_MINUS1: u8 = 0x94;
    pub const RAPID_100: u8 = 0x95;
    pub const RAPID_50: u8 = 0x96;
    pub const RAPID_25: u8 = 0x97;
    pub const SPINDLE_100: u8 = 0x99;
    pub const SPINDLE_PLUS10: u8 = 0x9A;
    pub const SPINDLE_MINUS10: u8 = 0x9B;
    pub const SPINDLE_PLUS1: u8 = 0x9C;
    pub const SPINDLE_MINUS1: u8 = 0x9D;
    /// Spindle stop override: in a hold, turns the spindle off (and back on).
    pub const SPINDLE_STOP: u8 = 0x9E;

    /// Byte for an API op name like `feed_plus10`.
    pub fn from_op(op: &str) -> Option<u8> {
        Some(match op {
            "status" => STATUS,
            "feed_hold" => FEED_HOLD,
            "cycle_start" => CYCLE_START,
            "reset" => SOFT_RESET,
            "jog_cancel" => JOG_CANCEL,
            "feed_100" => FEED_100,
            "feed_plus10" => FEED_PLUS10,
            "feed_minus10" => FEED_MINUS10,
            "feed_plus1" => FEED_PLUS1,
            "feed_minus1" => FEED_MINUS1,
            "rapid_100" => RAPID_100,
            "rapid_50" => RAPID_50,
            "rapid_25" => RAPID_25,
            "spindle_100" => SPINDLE_100,
            "spindle_plus10" => SPINDLE_PLUS10,
            "spindle_minus10" => SPINDLE_MINUS10,
            "spindle_plus1" => SPINDLE_PLUS1,
            "spindle_minus1" => SPINDLE_MINUS1,
            _ => return None,
        })
    }
}

/// One `<...>` status report. Fields GRBL left out are `None`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatusReport {
    pub state: String,
    pub sub_state: Option<u32>,
    pub mpos: Option<[f64; 3]>,
    pub wpos: Option<[f64; 3]>,
    pub wco: Option<[f64; 3]>,
    pub feed: Option<f64>,
    pub spindle: Option<f64>,
    pub ov: Option<[u32; 3]>,
    pub pins: Option<String>,
    pub buffer: Option<[u32; 2]>,
    pub line: Option<u32>,
}

/// One line from GRBL, classified.
#[derive(Debug, Clone, PartialEq)]
pub enum Response {
    Ok,
    Error(u32),
    Alarm(u32),
    Status(StatusReport),
    /// `Grbl 1.1h ['$' for help]` - printed on power-up and after every soft reset.
    Welcome(String),
    /// `[MSG:...]`
    Msg(String),
    /// `[GC:...]` modal state
    Modal(String),
    /// `[PRB:x,y,z:1]`
    Probe([f64; 3], bool),
    /// `[G54:x,y,z]`, `[G28:..]`, `[G92:..]`, `[TLO:z]` from `$#`
    Offset(String, Vec<f64>),
    /// `$N=value`
    Setting(String, String),
    /// `[VER:..]`, `[OPT:..]`, `[echo:..]`, anything else in brackets
    Bracket(String, String),
    /// Anything we don't recognise (shown in the console as-is)
    Other(String),
}

fn parse_floats(s: &str) -> Option<Vec<f64>> {
    s.split(',').map(|p| p.trim().parse::<f64>().ok()).collect()
}

fn parse3(s: &str) -> Option<[f64; 3]> {
    let v = parse_floats(s)?;
    if v.len() < 3 {
        return None;
    }
    Some([v[0], v[1], v[2]])
}

/// Parse the inside of `<...>`.
pub fn parse_status(inner: &str) -> StatusReport {
    let mut r = StatusReport::default();
    for (i, field) in inner.split('|').enumerate() {
        if i == 0 {
            let mut parts = field.splitn(2, ':');
            r.state = parts.next().unwrap_or("").to_string();
            r.sub_state = parts.next().and_then(|s| s.parse().ok());
            continue;
        }
        let Some((key, val)) = field.split_once(':') else { continue };
        match key {
            "MPos" => r.mpos = parse3(val),
            "WPos" => r.wpos = parse3(val),
            "WCO" => r.wco = parse3(val),
            "FS" | "F" => {
                let v = parse_floats(val).unwrap_or_default();
                r.feed = v.first().copied();
                r.spindle = v.get(1).copied();
            }
            "Ov" => {
                let v: Vec<u32> = val.split(',').filter_map(|p| p.trim().parse().ok()).collect();
                if v.len() == 3 {
                    r.ov = Some([v[0], v[1], v[2]]);
                }
            }
            "Pn" => r.pins = Some(val.to_string()),
            "Bf" => {
                let v: Vec<u32> = val.split(',').filter_map(|p| p.trim().parse().ok()).collect();
                if v.len() == 2 {
                    r.buffer = Some([v[0], v[1]]);
                }
            }
            "Ln" => r.line = val.parse().ok(),
            _ => {}
        }
    }
    r
}

/// The version in the line a controller starts with: `Grbl 0.9j ['$' for help]` is (0, 9).
pub fn grbl_version(banner: &str) -> Option<(u32, u32)> {
    let version = banner.split_whitespace().nth(1)?;
    let mut n = version.split('.').map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok());
    Some((n.next()??, n.next()??))
}

/// Classify one line received from GRBL (line ending already stripped).
pub fn parse_line(line: &str) -> Response {
    let l = line.trim();
    if l == "ok" {
        return Response::Ok;
    }
    if let Some(n) = l.strip_prefix("error:") {
        return Response::Error(n.trim().parse().unwrap_or(0));
    }
    if let Some(n) = l.strip_prefix("ALARM:") {
        return Response::Alarm(n.trim().parse().unwrap_or(0));
    }
    if let Some(inner) = l.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        return Response::Status(parse_status(inner));
    }
    if l.starts_with("Grbl ") || l.starts_with("GrblHAL ") {
        return Response::Welcome(l.to_string());
    }
    if let Some(inner) = l.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let (key, val) = inner.split_once(':').unwrap_or((inner, ""));
        return match key {
            "MSG" => Response::Msg(val.to_string()),
            "GC" => Response::Modal(val.to_string()),
            "PRB" => {
                // x,y,z:1
                let (pos, ok) = val.rsplit_once(':').unwrap_or((val, "0"));
                match parse3(pos) {
                    Some(p) => Response::Probe(p, ok.trim() == "1"),
                    None => Response::Other(l.to_string()),
                }
            }
            "G54" | "G55" | "G56" | "G57" | "G58" | "G59" | "G28" | "G30" | "G92" | "TLO" => {
                Response::Offset(key.to_string(), parse_floats(val).unwrap_or_default())
            }
            _ => Response::Bracket(key.to_string(), val.to_string()),
        };
    }
    if l.starts_with('$') {
        if let Some((k, v)) = l.split_once('=') {
            // Strip any trailing "(description)" some firmwares add.
            let v = v.split(" (").next().unwrap_or(v).trim();
            return Response::Setting(k.to_string(), v.to_string());
        }
    }
    Response::Other(l.to_string())
}

/// Machine state as shown in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum MachineState {
    Idle,
    Run,
    Hold,
    Jog,
    Alarm,
    Home,
    Check,
    Door,
    Sleep,
    Tool,
    Disconnected,
    Unknown,
}

impl MachineState {
    pub fn from_grbl(s: &str) -> Self {
        match s {
            "Idle" => Self::Idle,
            "Run" => Self::Run,
            "Hold" => Self::Hold,
            "Jog" => Self::Jog,
            "Alarm" => Self::Alarm,
            "Home" => Self::Home,
            "Check" => Self::Check,
            "Door" => Self::Door,
            "Sleep" => Self::Sleep,
            "Tool" => Self::Tool,
            _ => Self::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_full() {
        let r = parse_line("<Hold:0|MPos:-10.000,-20.500,-5.000|Bf:15,128|FS:1200,18000|Pn:PZ|WCO:-100.000,-100.000,-20.000|Ov:110,50,100>");
        let Response::Status(s) = r else { panic!() };
        assert_eq!(s.state, "Hold");
        assert_eq!(s.sub_state, Some(0));
        assert_eq!(s.mpos, Some([-10.0, -20.5, -5.0]));
        assert_eq!(s.wco, Some([-100.0, -100.0, -20.0]));
        assert_eq!(s.feed, Some(1200.0));
        assert_eq!(s.spindle, Some(18000.0));
        assert_eq!(s.ov, Some([110, 50, 100]));
        assert_eq!(s.pins.as_deref(), Some("PZ"));
        assert_eq!(s.buffer, Some([15, 128]));
    }

    #[test]
    fn versions() {
        assert_eq!(grbl_version("Grbl 1.1h ['$' for help]"), Some((1, 1)));
        assert_eq!(grbl_version("Grbl 0.9j ['$' for help]"), Some((0, 9)));
        assert_eq!(grbl_version("GrblHAL 1.1f ['$' or '$HELP' for help]"), Some((1, 1)));
        assert_eq!(grbl_version("Grbl 3.7 [FluidNC v3.7.8 (wifi) '$' for help]"), Some((3, 7)));
        assert_eq!(grbl_version("Grbl"), None);
        assert_eq!(grbl_version("Grbl custom build"), None);
    }

    #[test]
    fn misc_lines() {
        assert_eq!(parse_line("ok"), Response::Ok);
        assert_eq!(parse_line("error:20"), Response::Error(20));
        assert_eq!(parse_line("ALARM:2"), Response::Alarm(2));
        assert!(matches!(parse_line("Grbl 1.1h ['$' for help]"), Response::Welcome(_)));
        assert_eq!(parse_line("[MSG:'$H'|'$X' to unlock]"), Response::Msg("'$H'|'$X' to unlock".into()));
        assert_eq!(parse_line("[PRB:1.000,2.000,-30.500:1]"), Response::Probe([1.0, 2.0, -30.5], true));
        assert_eq!(parse_line("[G54:-100.000,-200.000,-30.000]"), Response::Offset("G54".into(), vec![-100.0, -200.0, -30.0]));
        assert_eq!(parse_line("[TLO:0.000]"), Response::Offset("TLO".into(), vec![0.0]));
        assert_eq!(parse_line("$110=5000.000"), Response::Setting("$110".into(), "5000.000".into()));
        assert_eq!(parse_line("[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]"), Response::Modal("G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0".into()));
    }
}
