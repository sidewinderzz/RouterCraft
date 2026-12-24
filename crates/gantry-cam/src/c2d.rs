//! Reading a Carbide Create (v7/v8) .c2d project.
//!
//! A .c2d is a SQLite database. The design lives in the `items` table as zlib-compressed JSON
//! ("J1" rows): `layer`, `element` (shapes), `toolpath_group` and `toolpath` rows. The stock size
//! and similar settings are text rows in `params`. The G-code Carbide Create itself computed is
//! stored encrypted (`gcode.egc`); RouterCraft never touches it and makes its own instead.
//!
//! There is no published spec. The format notes here come from files made with build 876 and
//! community write-ups; anything guessed is marked "guess" so it can be checked.

use crate::geom::{bezier, P, Poly};
use rusqlite::{limits::Limit, types::ValueRef, Connection, OpenFlags};
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct Tool {
    pub number: i64,
    pub name: String,
    pub diameter: f64,
    /// 0 flat end mill, 1 ball (guess), 2 V-bit.
    pub kind: i64,
    /// For a V-bit: half of the included angle, in degrees (a 90° bit is stored as 45).
    pub angle: f64,
}

impl Tool {
    pub fn from_json(v: &Value) -> Tool {
        let model = v.get("model").and_then(Value::as_str).unwrap_or("");
        let name = v.get("name").and_then(Value::as_str).unwrap_or("");
        Tool {
            number: num(v, "number").map(|n| n as i64).unwrap_or(0).max(0),
            name: if !name.is_empty() { name.to_string() } else if !model.is_empty() { format!("#{model}") } else { String::new() },
            diameter: num(v, "diameter").unwrap_or(0.0),
            kind: num(v, "type").map(|n| n as i64).unwrap_or(0),
            angle: num(v, "angle").unwrap_or(0.0),
        }
    }
    pub fn radius(&self) -> f64 {
        self.diameter / 2.0
    }
    /// Is this the bit that is in the collet already? The number alone doesn't say: bits people
    /// add themselves often have none (0), so several different ones share it.
    pub fn same_bit(&self, o: &Tool) -> bool {
        self.number == o.number
            && self.kind == o.kind
            && (self.diameter - o.diameter).abs() < 0.005
            && (self.kind != 2 || (self.angle - o.angle).abs() < 0.05)
            && (self.number != 0 || self.name == o.name || self.name.is_empty() || o.name.is_empty())
    }
    pub fn describe(&self) -> String {
        let kind = match self.kind {
            0 => "flat end mill".to_string(),
            1 => "ball end mill".to_string(),
            2 => format!("{:.0}° V-bit", self.angle * 2.0),
            k => format!("tool type {k}"),
        };
        let n = if self.name.is_empty() { String::new() } else { format!("{} ", self.name) };
        format!("{n}{:.3} mm {kind}", self.diameter)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Element {
    pub id: String,
    pub geometry: String,
    pub layer_name: String,
    pub layer_uuid: String,
    pub polys: Vec<Poly>,
    /// Tab positions drawn on this shape (design coordinates, mm).
    pub tabs: Vec<P>,
}

#[derive(Debug, Clone)]
pub struct Toolpath {
    pub kind: String,
    pub name: String,
    pub enabled: bool,
    pub group: String,
    pub elements: Vec<String>,
    pub json: Value,
}

impl Toolpath {
    pub fn num(&self, key: &str) -> Option<f64> {
        num(&self.json, key)
    }
    pub fn flag(&self, key: &str) -> bool {
        self.json.get(key).and_then(Value::as_bool).unwrap_or(false)
    }
    pub fn tool(&self, key: &str) -> Tool {
        self.json.get(key).map(Tool::from_json).unwrap_or_default()
    }
    /// (feed, plunge, rpm) from a `speeds` object.
    pub fn speeds(&self, key: &str) -> (f64, f64, f64) {
        let s = self.json.get(key);
        let f = s.and_then(|s| num(s, "feedrate")).unwrap_or(1000.0);
        let p = s.and_then(|s| num(s, "plungerate")).unwrap_or(f / 3.0);
        let r = s.and_then(|s| num(s, "rpm")).unwrap_or(18000.0);
        (f, p, r)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Project {
    pub width: f64,
    pub height: f64,
    pub thickness: f64,
    /// Safe height above the stock top, mm.
    pub retract: f64,
    pub zero_x: f64,
    pub zero_y: f64,
    pub zero_z: f64,
    /// Where the stock's lower-left corner and top sit in work coordinates (X, Y, Z), when that
    /// isn't X0 Y0 Z0: a board measured where it lies on the machine, without moving the zero.
    pub at: [f64; 3],
    pub material: String,
    pub build: String,
    pub elements: Vec<Element>,
    pub toolpaths: Vec<Toolpath>,
    pub warnings: Vec<String>,
}

/// A number that may be stored as a JSON number or as a string ("6.350"). Never "nan" or
/// "inf", which Rust would read as numbers.
pub fn num(v: &Value, key: &str) -> Option<f64> {
    match v.get(key)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

fn pt(v: &Value) -> Option<P> {
    let a = v.as_array()?;
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?])
}

fn pts(v: Option<&Value>) -> Vec<P> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(pt).collect()).unwrap_or_default()
}

/// Turn an element's Bezier arrays into polylines (mm, Y up).
///
/// `point_type`: 0 start of a sub-path, 1 line to, 3 cubic curve to, 4 close (its point is ignored).
/// The curve that ends at `points[i]` uses `cp1[i]` then `cp2[i]` as its control points
/// (checked against the SVG preview Carbide Create stores in the same file).
pub fn element_polys(v: &Value, tol: f64) -> Vec<Poly> {
    let points = pts(v.get("points"));
    let cp1 = pts(v.get("cp1").or_else(|| v.get("control_point_1")));
    let cp2 = pts(v.get("cp2").or_else(|| v.get("control_point_2")));
    let types: Vec<i64> = v
        .get("point_type")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|t| t.as_i64().unwrap_or(1)).collect())
        .unwrap_or_default();
    // Non-path shapes (rectangle, circle...) store their points relative to their centre.
    let off = if v.get("geometryType").and_then(Value::as_str).unwrap_or("path") != "path" {
        v.get("center").and_then(pt).or_else(|| v.get("position").and_then(pt)).unwrap_or([0.0, 0.0])
    } else {
        v.get("position").and_then(pt).unwrap_or([0.0, 0.0])
    };
    let add = |p: P| [p[0] + off[0], p[1] + off[1]];

    let mut out: Vec<Poly> = vec![];
    let mut cur: Vec<P> = vec![];
    let mut closed = false;
    let flush = |cur: &mut Vec<P>, closed: &mut bool, out: &mut Vec<Poly>| {
        if cur.len() >= 2 {
            let mut p = Poly { pts: std::mem::take(cur), closed: *closed };
            p.dedupe();
            // Straight runs drawn as curves come out as many points; thin them.
            p.pts = crate::geom::simplify(&p.pts, 0.002);
            if p.pts.len() >= 2 {
                out.push(p);
            }
        }
        cur.clear();
        *closed = false;
    };
    for (i, &p) in points.iter().enumerate() {
        let t = types.get(i).copied().unwrap_or(if i == 0 { 0 } else { 1 });
        let p = add(p);
        if t == 0 || cur.is_empty() {
            flush(&mut cur, &mut closed, &mut out);
            cur.push(p);
            continue;
        }
        if t == 4 {
            // Close flag only: its point is not part of the outline (it can hold leftover
            // numbers). Close straight back to the start.
            closed = true;
            flush(&mut cur, &mut closed, &mut out);
            continue;
        }
        let prev = *cur.last().unwrap();
        let curved = t == 3 || t == 2;
        match (curved, cp1.get(i), cp2.get(i)) {
            (true, Some(&a), Some(&b)) => bezier(prev, add(a), add(b), p, tol, &mut cur),
            _ => cur.push(p),
        }
    }
    flush(&mut cur, &mut closed, &mut out);
    // A path that ends where it started is closed even without the close flag.
    for p in &mut out {
        if !p.closed && p.pts.len() > 2 {
            let (a, b) = (p.pts[0], *p.pts.last().unwrap());
            if (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-4 {
                p.closed = true;
            }
        }
        if p.closed {
            p.dedupe();
        }
    }
    out
}

/// The biggest row RouterCraft unpacks, and the most it unpacks from one design, in bytes. A drawing
/// with a hundred thousand curves is about 20 MB.
const MAX_ROW: u64 = 128 << 20;
const MAX_ALL: u64 = 256 << 20;

enum Row {
    /// what is in it, and how long the text was
    Json(Value, u64),
    /// More than any drawing: a damaged file, or one made to fill the memory.
    TooBig,
    Damaged,
}

/// Rows are text, packed with zlib.
fn unpack(data: &[u8]) -> Row {
    let mut out = vec![];
    let whole = flate2::read::ZlibDecoder::new(data).take(MAX_ROW + 1).read_to_end(&mut out).is_ok();
    if out.len() as u64 > MAX_ROW {
        return Row::TooBig;
    }
    let text = if whole { &out[..] } else { data };
    match serde_json::from_slice(text) {
        Ok(v) => Row::Json(v, text.len() as u64),
        Err(_) => Row::Damaged,
    }
}

/// Opens the database in a design. It can come from anybody, and SQLite does what the file says: a
/// view in it can be a question without an end, and a damaged table can lead in circles. So reading
/// stops after far more steps than a real design takes (about ten for each row).
fn open_db(path: &Path) -> rusqlite::Result<Connection> {
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    db.pragma_update(None, "trusted_schema", false)?;
    db.pragma_update(None, "cell_size_check", true)?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_ROW as i32)?;
    let mut hundred_thousands = 0;
    db.progress_handler(
        100_000,
        Some(move || {
            hundred_thousands += 1;
            hundred_thousands > 100
        }),
    )?;
    Ok(db)
}

/// Settings are stored as text, and a number is as good.
fn text(v: ValueRef) -> String {
    match v {
        ValueRef::Null => String::new(),
        ValueRef::Integer(n) => n.to_string(),
        ValueRef::Real(n) => n.to_string(),
        ValueRef::Text(t) | ValueRef::Blob(t) => String::from_utf8_lossy(t).into_owned(),
    }
}

impl Project {
    pub fn open(path: &Path) -> Result<Project, String> {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let head = std::fs::read(path).map_err(|e| format!("Couldn't read {name}: {e}"))?;
        if head.first() == Some(&b'{') {
            return Err(format!(
                "{name} is an old-style Carbide Create file (before version 7). Open it in Carbide Create and save it once, then load it again."
            ));
        }
        if !head.starts_with(b"SQLite format 3") {
            return Err(format!("{name} doesn't look like a Carbide Create file."));
        }
        let db = open_db(path).map_err(|e| format!("Couldn't open {name}: {e}"))?;
        let too_much = format!("{name} holds far more than a design does, so RouterCraft stopped reading it.");
        // Half a design must not pass for a whole one, so an error in the middle ends it.
        let broken = |e: rusqlite::Error| match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::OperationInterrupted | rusqlite::ErrorCode::TooBig) => too_much.clone(),
            Some(rusqlite::ErrorCode::Unknown) => format!("{name} doesn't look like a Carbide Create file ({e})."), // no such table
            _ => format!("{name} is damaged ({e})."),
        };
        let mut read = 0u64;
        let mut params: HashMap<String, String> = HashMap::new();
        {
            let mut st = db.prepare("select key, value from params").map_err(broken)?;
            let mut rows = st.query([]).map_err(broken)?;
            while let Some(r) = rows.next().map_err(broken)? {
                let (k, v) = (text(r.get_ref(0).map_err(broken)?), text(r.get_ref(1).map_err(broken)?));
                read += (k.len() + v.len()) as u64;
                if read > MAX_ALL {
                    return Err(too_much);
                }
                params.insert(k, v);
            }
        }
        let pf = |k: &str, d: f64| params.get(k).and_then(|s| s.trim().parse::<f64>().ok()).filter(|n| n.is_finite()).unwrap_or(d);
        let mut p = Project {
            width: pf("width", 0.0),
            height: pf("height", 0.0),
            thickness: pf("thickness", 0.0),
            retract: pf("retract", 6.35),
            zero_x: pf("zero_x", 0.0),
            zero_y: pf("zero_y", 0.0),
            zero_z: pf("zero_z", 0.0),
            material: params.get("material").cloned().unwrap_or_default(),
            build: params.get("build_num").cloned().unwrap_or_default(),
            ..Default::default()
        };

        let mut groups_enabled: HashMap<String, bool> = HashMap::new();
        // The others are layers, the model of the stock simulation and pictures.
        let mut st = db
            .prepare("select type, data from items where type in ('element', 'toolpath_group', 'toolpath') order by id")
            .map_err(broken)?;
        let mut rows = st.query([]).map_err(broken)?;
        while let Some(r) = rows.next().map_err(broken)? {
            let kind = text(r.get_ref(0).map_err(broken)?);
            let row = match r.get_ref(1).map_err(broken)? {
                ValueRef::Blob(b) | ValueRef::Text(b) => unpack(b),
                _ => Row::Damaged,
            };
            let what = match kind.as_str() {
                "element" => "shape",
                "toolpath" => "toolpath",
                _ => "group of toolpaths",
            };
            let v = match row {
                Row::Json(v, long) => {
                    read += long;
                    if read > MAX_ALL {
                        return Err(too_much);
                    }
                    v
                }
                Row::TooBig => {
                    p.warnings.push(format!("A {what} in this file is too big to read, so it was left out."));
                    continue;
                }
                Row::Damaged => {
                    p.warnings.push(format!("A {what} in this file is damaged, so it was left out."));
                    continue;
                }
            };
            match kind.as_str() {
                "element" => {
                    let layer = v.get("layer");
                    let el = Element {
                        id: v.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                        geometry: v.get("geometryType").and_then(Value::as_str).unwrap_or("path").to_string(),
                        layer_name: layer.and_then(|l| l.get("name")).and_then(Value::as_str).unwrap_or("").to_string(),
                        layer_uuid: layer.and_then(|l| l.get("uuid")).and_then(Value::as_str).unwrap_or("").to_string(),
                        polys: element_polys(&v, 0.01),
                        tabs: v
                            .get("tabs")
                            .and_then(Value::as_array)
                            .map(|a| a.iter().filter_map(|t| t.get("pos").and_then(pt)).collect())
                            .unwrap_or_default(),
                    };
                    if let Some(r) = num(&v, "rotation").filter(|r| r.abs() > 1e-9) {
                        p.warnings.push(format!(
                            "A {} shape is rotated {r:.1}°. RouterCraft assumed the rotation is already in its points; check it in the 3D view.",
                            el.geometry
                        ));
                    }
                    if el.polys.is_empty() {
                        p.warnings.push(format!("A {} shape has no outline RouterCraft can read, so it was left out.", el.geometry));
                    }
                    p.elements.push(el);
                }
                "toolpath_group" => {
                    let id = v.get("uuid").and_then(Value::as_str).unwrap_or("").to_string();
                    groups_enabled.insert(id, v.get("enabled").and_then(Value::as_bool).unwrap_or(true));
                }
                "toolpath" => {
                    let elements = v
                        .get("elements")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(|e| e.get("uuid").and_then(Value::as_str).map(String::from)).collect())
                        .unwrap_or_default();
                    p.toolpaths.push(Toolpath {
                        kind: v.get("type").and_then(Value::as_str).unwrap_or("").to_string(),
                        name: v.get("name").and_then(Value::as_str).unwrap_or("Toolpath").to_string(),
                        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                        group: v.get("toolpath_group").and_then(Value::as_str).unwrap_or("").to_string(),
                        elements,
                        json: v,
                    });
                }
                _ => {}
            }
        }
        for t in &mut p.toolpaths {
            if !groups_enabled.get(&t.group).copied().unwrap_or(true) {
                t.enabled = false;
            }
        }
        Ok(p)
    }

    /// The shapes a toolpath works on: its selected elements plus anything on its layers.
    pub fn shapes_for(&self, t: &Toolpath) -> Vec<&Element> {
        let layers: Vec<String> = t
            .json
            .get("toolpath_layers")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|l| match l {
                        Value::String(s) => Some(s.clone()),
                        Value::Object(_) => l.get("uuid").or_else(|| l.get("name")).and_then(Value::as_str).map(String::from),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.elements
            .iter()
            .filter(|e| t.elements.contains(&e.id) || (!layers.is_empty() && (layers.contains(&e.layer_uuid) || layers.contains(&e.layer_name))))
            .collect()
    }
}
