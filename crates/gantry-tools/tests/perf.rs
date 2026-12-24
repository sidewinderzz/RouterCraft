//! Timing checks for the heightmap and analyzer on real jobs. Run with
//! `cargo test -p gantry-tools --release --test perf -- --nocapture` to see the numbers;
//! the asserted limits are loose enough for debug builds.

use gantry_tools::heightmap::{cutter_hints, Cutter, Stock, StockSpec};
use gantry_tools::tools::{run_tool, ToolContext};
use gantry_tools::analyze;
use std::time::Instant;

fn sign() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sign.nc")).unwrap()
}

#[test]
fn sign_analysis_and_heightmap_timing() {
    let text = sign();
    let t = Instant::now();
    let a = analyze("sign.nc", &text, 5000.0);
    let t_an = t.elapsed();
    let spec = StockSpec::from_carbide_comments(&text, 0.5).unwrap();
    for cutter in [cutter_hints(&text)[0].cutter, Cutter::Flat { diameter: 6.35 }, Cutter::Ball { diameter: 6.35 }] {
        let t = Instant::now();
        let mut s = Stock::new(spec);
        s.cut_job(&a, &cutter, &[]);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        eprintln!("sign.nc ({} lines, {} segs) analyze {:.1} ms; heightmap {:?} at 0.5 mm: {ms:.1} ms", a.lines, a.seg_count(), t_an.as_secs_f64() * 1000.0, cutter);
        assert!(ms < 10_000.0);
    }
}

#[test]
fn big_surfacing_heightmap_timing() {
    let r = run_tool(
        "surfacing",
        serde_json::json!({"width": 600, "length": 600, "bit": 25.4, "stepover": 40, "passes": 2}),
        &ToolContext::default(),
    )
    .unwrap();
    let g = r.gcode.unwrap();
    let a = analyze("surf.nc", &g, 5000.0);
    let spec = StockSpec::from_analysis(&a, 0.5, 15.0).unwrap();
    let t = Instant::now();
    let mut s = Stock::new(spec);
    s.cut_job(&a, &Cutter::Flat { diameter: 25.4 }, &[]);
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    let (nx, ny) = s.dims();
    eprintln!("600x600 surfacing, 2 passes, {nx}x{ny} grid: {ms:.1} ms");
    // Everything inside the area is cut to -1 mm.
    assert_eq!(s.height_at(300.0, 300.0), Some(-1.0));
    assert_eq!(s.height_at(0.0, 0.0), Some(-1.0));
    assert!(ms < 30_000.0);
}
