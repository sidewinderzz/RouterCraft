//! Run the cut simulation on a G-code file and write the grid out, for checking it against
//! an independent reference (gantry/tools/simcheck). Not part of the app.
//!
//! cargo run --release -p gantry-tools --example simdump -- FILE OUT_PREFIX [options]
//!   --res R            grid spacing, mm (default: --nodes)
//!   --nodes N          grid nodes over the cut area (default 16000000)
//!   --bit T=SPEC       bit for tool number T, e.g. 101=ball:3.175, 251=flat:6.35,
//!                      301=v:12.7:90:0.2 (dia:angle:tip), 9=bull:6.35:1, 8=taperball:3.175:10:0.5
//!   --default SPEC     bit for moves with no known tool (default flat:6.35)
//!   --flat-top         ignore a "(Gantry level map ...)" in the file
//! Writes OUT_PREFIX.json (grid, bits, timing) and OUT_PREFIX.f32 (heights, row-major, LE).
use gantry_tools::autolevel::map_from_comments;
use gantry_tools::heightmap::{cutter_hints, Cutter, Stock, StockSpec};
use std::io::Write;

fn bit(spec: &str) -> Cutter {
    let p: Vec<&str> = spec.split(':').collect();
    let n = |k: usize| p.get(k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    match p[0] {
        "flat" => Cutter::Flat { diameter: n(1) },
        "ball" => Cutter::Ball { diameter: n(1) },
        "v" => Cutter::V { diameter: n(1), angle: n(2), tip: n(3) },
        "bull" => Cutter::Bull { diameter: n(1), corner: n(2) },
        "taperball" => Cutter::TaperBall { diameter: n(1), angle: n(2), tip: n(3) },
        k => panic!("unknown bit kind {k}"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (file, out) = (&args[0], &args[1]);
    let mut res: Option<f64> = None;
    let mut nodes = 16_000_000.0;
    let mut bits: Vec<(u32, Cutter)> = vec![];
    let mut default = Cutter::Flat { diameter: 6.35 };
    let mut flat_top = false;
    let mut k = 2;
    while k < args.len() {
        match args[k].as_str() {
            "--res" => { res = Some(args[k + 1].parse().unwrap()); k += 1; }
            "--nodes" => { nodes = args[k + 1].parse().unwrap(); k += 1; }
            "--bit" => {
                let (t, s) = args[k + 1].split_once('=').unwrap();
                bits.push((t.parse().unwrap(), bit(s)));
                k += 1;
            }
            "--default" => { default = bit(&args[k + 1]); k += 1; }
            "--flat-top" => flat_top = true,
            a => panic!("unknown option {a}"),
        }
        k += 1;
    }
    let text = std::fs::read_to_string(file).unwrap();
    let a = gantry_tools::analyze(file, &text, 5000.0);
    // Bits named in the file fill in any tool not given on the command line.
    for h in cutter_hints(&text) {
        if let Some(t) = h.tool {
            if !bits.iter().any(|(n, _)| *n == t) {
                bits.push((t, h.cutter));
            }
        }
    }
    let rmax = bits.iter().map(|(_, c)| c.radius()).fold(default.radius(), f64::max);
    let board = StockSpec::from_carbide_comments(&text, 1.0).or_else(|| StockSpec::from_analysis(&a, 1.0, rmax + 2.0)).unwrap();
    let mut spec = board.cut_region(&a, rmax + 1.0, 1.0).unwrap();
    spec.resolution = res.unwrap_or_else(|| spec.spacing_for(nodes, 0.02));
    let mut stock = Stock::new_limited(spec, 40_000_000, 16384);
    let level = if flat_top { None } else { map_from_comments(&text) };
    if let Some((m, r)) = level.clone() {
        stock = stock.with_surface(m, r);
    }
    let t = std::time::Instant::now();
    stock.cut_job(&a, &default, &bits);
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    let s = *stock.spec();
    let (nx, ny) = stock.dims();
    let mut f = std::fs::File::create(format!("{out}.f32")).unwrap();
    f.write_all(&stock.heights_le_bytes()).unwrap();
    let header = serde_json::json!({
        "file": file, "nx": nx, "ny": ny, "x0": s.x0, "y0": s.y0, "res": s.resolution, "top": s.top, "bottom": s.bottom,
        "segments": a.seg_count(), "ms": ms, "default": default,
        "bits": bits.iter().map(|(n, c)| serde_json::json!({"tool": n, "cutter": c})).collect::<Vec<_>>(),
        "level": level.map(|(m, r)| serde_json::json!({"map": m, "ref": r})),
    });
    std::fs::write(format!("{out}.json"), serde_json::to_string_pretty(&header).unwrap()).unwrap();
    eprintln!("{nx} x {ny} nodes at {:.4} mm, {} segments, cut in {ms:.0} ms", s.resolution, a.seg_count());
}
