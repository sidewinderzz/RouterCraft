//! Audit helper (not shipped): open a drawing as a job, make G-code from a job JSON, outline text.
use gantry_cam::job;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a[1].as_str() {
        "open" => {
            let j = job::open(std::path::Path::new(&a[2])).unwrap_or_else(|e| panic!("{e}"));
            std::fs::write(&a[3], serde_json::to_string(&j).unwrap()).unwrap();
        }
        "gen" => {
            let j: job::Job = serde_json::from_slice(&std::fs::read(&a[2]).unwrap()).unwrap();
            match job::generate(&j) {
                Ok(out) => {
                    for r in &out.toolpaths { eprintln!("  {} [{}] {} - {} ({})", r.name, r.kind, r.status, r.note, r.tool); }
                    for w in &out.warnings { eprintln!("  note: {w}"); }
                    std::fs::write(&a[3], &out.gcode).unwrap();
                }
                Err(e) => { eprintln!("  ERROR: {e}"); std::process::exit(2); }
            }
        }
        "text" => {
            let spec = gantry_cam::text::TextSpec { text: &a[3], font_path: &a[2], font_index: 0, height: a[4].parse().unwrap(), spacing: 0.0, line_gap: 1.4, align: gantry_cam::text::Align::Left, at: [5.0, 5.0] };
            let letters = gantry_cam::text::outline(&spec).unwrap();
            let polys: Vec<_> = letters.concat().iter().map(|p| serde_json::json!({"pts": p.pts, "closed": p.closed})).collect();
            std::fs::write(&a[5], serde_json::to_string(&polys).unwrap()).unwrap();
        }
        "centre" => {
            // Centre lines (x, y, distance to the wall) of closed outlines given as a JSON list of polys.
            let v: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(&a[2]).unwrap()).unwrap();
            let polys: Vec<gantry_cam::geom::Poly> = v.iter().map(|q| gantry_cam::geom::Poly { pts: serde_json::from_value(q["pts"].clone()).unwrap(), closed: true }).collect();
            let lines = gantry_cam::cam::centerlines(&gantry_cam::geom::as_region(&polys)).unwrap_or_else(|e| panic!("{e}"));
            std::fs::write(&a[3], serde_json::to_string(&lines).unwrap()).unwrap();
        }
        _ => panic!("?"),
    }
}
