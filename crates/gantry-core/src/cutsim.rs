//! The cut preview's backend: which bit cuts each part of the job, the stock it cuts into,
//! and the wire format the 3D view reads (tiles of depth below the stock's own top).
//!
//! Bits come from the tool library by T number and from what the file itself says
//! (Carbide Create's `TOOL/MILL` comments, RouterCraft CAM's `(Tool 101: ... ball end mill)`).
//! When both describe a tool and agree, the library wins because it can say more (a V-bit's
//! tip width); when they disagree the file wins, since it is what the toolpath was made for,
//! and the reply says so. A tool neither knows is cut with the bit from Settings and the
//! reply warns, because a wrong bit is the easiest way for the preview to lie.

use gantry_tools::gcode::Analysis;
use gantry_tools::heightmap::{cutter_hints, tool_runs, Cutter, DepthTiles, Stock};
use serde_json::{json, Value};

/// A bit as the tool library stores it (`kind`, `diameter_mm`, `angle_deg`, `tip_mm`,
/// `corner_mm`).
pub fn cutter_from_library(b: &Value) -> Option<Cutter> {
    let d = b.get("diameter_mm").and_then(Value::as_f64).filter(|d| *d > 0.0)?;
    let num = |k: &str| b.get(k).and_then(Value::as_f64).filter(|x| x.is_finite() && *x >= 0.0);
    Some(match b.get("kind").and_then(Value::as_str).unwrap_or("flat") {
        "ball" => Cutter::Ball { diameter: d },
        "v" => Cutter::V { diameter: d, angle: num("angle_deg").filter(|x| *x > 0.0 && *x < 180.0).unwrap_or(90.0), tip: num("tip_mm").unwrap_or(0.0).min(d) },
        "bull" => Cutter::Bull { diameter: d, corner: num("corner_mm").unwrap_or(0.0).min(d / 2.0) },
        "taper" => Cutter::TaperBall { diameter: d, angle: num("angle_deg").filter(|x| *x > 0.0 && *x < 180.0).unwrap_or(10.0), tip: num("tip_mm").unwrap_or(d).min(d) },
        _ => match num("corner_mm").filter(|c| *c > 0.0) {
            Some(c) => Cutter::Bull { diameter: d, corner: c.min(d / 2.0) },
            None => Cutter::Flat { diameter: d },
        },
    })
}

/// A bit from the app's own Settings (`bit_type`, `bit_dia`, `v_angle`).
pub fn cutter_from_inputs(inputs: &Value) -> Cutter {
    let f = |k: &str, d: f64| inputs.get(k).and_then(Value::as_f64).unwrap_or(d);
    let dia = f("bit_dia", 6.35);
    match inputs.get("bit_type").and_then(Value::as_str).unwrap_or("flat") {
        "ball" => Cutter::Ball { diameter: dia },
        "v" => Cutter::V { diameter: dia, angle: f("v_angle", 90.0), tip: 0.0 },
        _ => Cutter::Flat { diameter: dia },
    }
}

fn kind_of(c: &Cutter) -> &'static str {
    match c {
        Cutter::Flat { .. } => "flat",
        Cutter::Ball { .. } => "ball",
        Cutter::V { .. } => "v",
        Cutter::Bull { .. } => "bull",
        Cutter::TaperBall { .. } => "taper",
    }
}

/// Library and file describe the same bit (same kind, same size within 0.01 mm, same angle).
pub(crate) fn same_bit(a: &Cutter, b: &Cutter) -> bool {
    let close = |x: f64, y: f64| (x - y).abs() < 0.011;
    let kinds = match (a, b) {
        (Cutter::Bull { .. }, Cutter::Flat { .. }) | (Cutter::Flat { .. }, Cutter::Bull { .. }) => true,
        _ => kind_of(a) == kind_of(b),
    };
    let angle = match (a, b) {
        (Cutter::V { angle: x, .. }, Cutter::V { angle: y, .. }) => (x - y).abs() < 0.6,
        _ => true,
    };
    kinds && angle && close(a.radius(), b.radius())
}

/// Every bit the job uses, by tool number, with where its shape came from.
pub struct JobBits {
    pub default: Cutter,
    pub cutters: Vec<(u32, Cutter)>,
    pub info: Vec<Value>,
    pub warnings: Vec<String>,
}

pub fn job_bits(lib: &Value, a: &Analysis, text: &str, settings: Cutter) -> JobBits {
    let hints = cutter_hints(text);
    let mut cutters: Vec<(u32, Cutter)> = vec![];
    let mut info = vec![];
    let mut warnings = vec![];
    let mut nums: Vec<u32> = vec![];
    for t in a.tools.iter().copied().chain(a.tool_changes.iter().filter_map(|c| c.tool)) {
        if !nums.contains(&t) {
            nums.push(t);
        }
    }
    for t in nums {
        let entry = crate::jobtools::tool_by_number(lib, t);
        let from_lib = entry.and_then(cutter_from_library);
        let from_file = hints.iter().rev().find(|h| h.tool == Some(t)).map(|h| h.cutter);
        let name = entry.and_then(|e| e.get("name")).and_then(Value::as_str).map(str::to_string);
        let (c, source) = match (from_lib, from_file) {
            (Some(l), Some(f)) if same_bit(&l, &f) => (l, "library"),
            (Some(l), Some(f)) => {
                warnings.push(format!(
                    "T{t}: the file says {}, your tool library's #{t} is {}. The preview cuts with the file's bit; check which one is in the router.",
                    f.describe(),
                    l.describe()
                ));
                (f, "file")
            }
            (Some(l), None) => (l, "library"),
            (None, Some(f)) => (f, "file"),
            (None, None) => {
                warnings.push(format!(
                    "T{t} isn't in your tool library and the file doesn't describe it, so the preview cuts it with the bit from Settings ({}). Add #{t} to the tool library to see it right.",
                    settings.describe()
                ));
                (settings, "settings")
            }
        };
        info.push(bit_json(Some(t), &c, source, name.as_deref()));
        cutters.push((t, c));
    }
    // A job with one T number and no tool change: that bit cuts everything.
    let single = a.tool_changes.is_empty() && cutters.len() == 1;
    let default = if single { cutters[0].1 } else { settings };
    // Moves before any tool change are cut with Settings' bit.
    if !single && tool_runs(a).iter().any(|r| r.2.is_none()) {
        info.push(bit_json(None, &settings, "settings", None));
    }
    JobBits { default, cutters, info, warnings }
}

/// What the 3D view needs to draw a bit: its turned outline (`[d, h]` from the tip out).
pub fn bit_json(tool: Option<u32>, c: &Cutter, source: &str, name: Option<&str>) -> Value {
    let outline = c.profile().map(|p| p.outline(24)).unwrap_or_default();
    json!({
        "tool": tool, "name": name, "cutter": c, "describe": c.describe(), "source": source,
        "radius": c.radius(), "outline": outline,
    })
}

/// `[first segment, end, tool]` for each stretch of the job cut by one bit.
pub fn runs_json(a: &Analysis) -> Value {
    Value::Array(tool_runs(a).into_iter().map(|(s, e, t)| json!([s, e, t])).collect())
}

/// Base64 of raw bytes.
pub fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Tiles for the wire: `{ tile, tiles: [ti, tj, ...], depth_b64 }`.
pub fn tiles_json(t: &DepthTiles) -> Value {
    let flat: Vec<u32> = t.tiles.iter().flat_map(|[a, b]| [*a, *b]).collect();
    let mut bytes = Vec::with_capacity(t.depth.len() * 2);
    for d in &t.depth {
        bytes.extend_from_slice(&d.to_le_bytes());
    }
    json!({ "tile": t.tile, "tiles": flat, "depth_b64": b64(&bytes) })
}

/// Unpack tiles (a full reply's, or a `patch`) into `depth` (one value per grid node, mm
/// below the stock's own top). For tests and tools; the UI does the same in heightmap.ts.
pub fn unpack_tiles(grid: &Value, tiles: &Value, depth: &mut [f64]) -> Option<()> {
    let (nx, ny) = (grid["nx"].as_u64()? as usize, grid["ny"].as_u64()? as usize);
    let scale = grid["scale"].as_f64()?;
    let tile = tiles["tile"].as_u64()? as usize;
    let list: Vec<usize> = tiles["tiles"].as_array()?.iter().filter_map(|v| v.as_u64().map(|x| x as usize)).collect();
    let bytes = unb64(tiles["depth_b64"].as_str()?)?;
    let mut off = 0usize;
    for t in list.chunks(2) {
        let (i0, j0) = (t[0] * tile, t[1] * tile);
        let (w, h) = (tile.min(nx - i0), tile.min(ny - j0));
        for r in 0..h {
            for c in 0..w {
                let k = 2 * (off + r * w + c);
                depth[(j0 + r) * nx + i0 + c] = u16::from_le_bytes([*bytes.get(k)?, *bytes.get(k + 1)?]) as f64 * scale;
            }
        }
        off += w * h;
    }
    Some(())
}

fn unb64(s: &str) -> Option<Vec<u8>> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    for c in s.as_bytes().chunks(4) {
        let mut n = 0u32;
        let mut pad = 0;
        for (k, b) in c.iter().enumerate() {
            let v = if *b == b'=' {
                pad += 1;
                0
            } else {
                T.iter().position(|t| t == b)? as u32
            };
            n |= v << (18 - 6 * k);
        }
        out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8][..3 - pad]);
    }
    Some(out)
}

/// The grid's description (everything but the depths).
pub fn grid_json(s: &Stock) -> Value {
    let sp = s.spec();
    let (nx, ny) = s.dims();
    let level = s.surface().map(|(m, r)| json!({ "x0": m.x0, "y0": m.y0, "dx": m.dx, "dy": m.dy, "nx": m.nx, "ny": m.ny, "z": m.z, "ref": r }));
    json!({
        "nx": nx, "ny": ny, "x0": sp.x0, "y0": sp.y0, "res": sp.resolution, "top": sp.top, "bottom": sp.bottom,
        "top_max": s.top_max(), "scale": s.depth_scale(), "level": level,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib() -> Value {
        json!([
            { "number": 101, "name": "1/8 ball", "kind": "ball", "diameter_mm": 3.175 },
            { "number": 301, "name": "#301", "kind": "v", "diameter_mm": 12.7, "angle_deg": 90, "tip_mm": 0.2 },
            { "number": 251, "name": "1/4 downcut", "kind": "flat", "diameter_mm": 3.175 }
        ])
    }

    #[test]
    fn library_and_file_agree_or_the_file_wins() {
        let text = "G21 G90\n(Tool 301: #301 12.700 mm 90° V-bit)\nT301 M6\nG0 X0 Y0 Z1\nG1 Z-1 F100\n(Tool 251: 1/4 downcut 6.350 mm flat end mill)\nT251 M6\nG1 X5\n(Tool 7: x 2.000 mm ball end mill)\nT7 M6\nG1 X6\nT9 M6\nG1 X7\n";
        let a = gantry_tools::analyze("t.nc", text, 5000.0);
        let b = job_bits(&lib(), &a, text, Cutter::Flat { diameter: 6.35 });
        let get = |t: u32| b.cutters.iter().find(|(n, _)| *n == t).unwrap().1;
        // Agree: the library's richer description (tip) is used.
        assert_eq!(get(301), Cutter::V { diameter: 12.7, angle: 90.0, tip: 0.2 });
        // Disagree (library says 1/8, file says 1/4): the file's, with a warning.
        assert_eq!(get(251), Cutter::Flat { diameter: 6.35 });
        assert!(b.warnings.iter().any(|w| w.starts_with("T251")));
        // Only the file knows it.
        assert_eq!(get(7), Cutter::Ball { diameter: 2.0 });
        // Nobody knows T9: Settings' bit and a warning naming it.
        assert_eq!(get(9), Cutter::Flat { diameter: 6.35 });
        assert!(b.warnings.iter().any(|w| w.starts_with("T9 isn't")));
        assert_eq!(b.info.len(), 4);
    }

    #[test]
    fn one_tool_without_m6_cuts_everything() {
        let text = "G21 G90 T101\nG0 X0 Y0 Z1\nG1 Z-1 F100\nG1 X5\n";
        let a = gantry_tools::analyze("t.nc", text, 5000.0);
        let b = job_bits(&lib(), &a, text, Cutter::Flat { diameter: 6.35 });
        assert_eq!(b.default, Cutter::Ball { diameter: 3.175 });
        assert!(b.warnings.is_empty());
    }

    #[test]
    fn library_kinds() {
        assert_eq!(cutter_from_library(&json!({"kind": "flat", "diameter_mm": 6.35, "corner_mm": 0.5})), Some(Cutter::Bull { diameter: 6.35, corner: 0.5 }));
        assert_eq!(cutter_from_library(&json!({"kind": "v", "diameter_mm": 19.05, "angle_deg": 120})), Some(Cutter::V { diameter: 19.05, angle: 120.0, tip: 0.0 }));
        assert_eq!(cutter_from_library(&json!({"kind": "taper", "diameter_mm": 3.175, "angle_deg": 10, "tip_mm": 0.5})), Some(Cutter::TaperBall { diameter: 3.175, angle: 10.0, tip: 0.5 }));
        assert_eq!(cutter_from_library(&json!({"kind": "ball"})), None);
    }
}
