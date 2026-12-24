//! cargo run -p gantry-cam --example c2d2nc -- design.c2d [out.nc]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = gantry_cam::convert(std::path::Path::new(&args[1]), &args[1]).unwrap_or_else(|e| panic!("{e}"));
    for r in &out.toolpaths {
        eprintln!("{} [{}] {} - {} ({})", r.name, r.kind, r.status, r.note, r.tool);
    }
    for w in &out.warnings {
        eprintln!("note: {w}");
    }
    eprintln!("{} lines", out.gcode.lines().count());
    if let Some(p) = args.get(2) {
        std::fs::write(p, &out.gcode).unwrap();
    }
}
