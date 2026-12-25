//! Bend every G-code file in a folder to a saved RouterCraft height map, once, check each result
//! against its flat original, and write the leveled files, a report and a zip of it all.
//!
//!   cargo run -p gantry-tools --example level_folder -- <heightmap.json> <in_dir> <out_dir> <out.zip> [order.txt]
//!
//! `heightmap.json` is the file RouterCraft saves in its data folder after measuring (machine
//! coordinates plus the work zero at the time). `order.txt` lists file names in the order they
//! should go into the zip (one per line, as `tar -tf` prints them); without it they go by name.
//! Files that are not G-code are copied as they are. Same bending code as the button in RouterCraft.

use gantry_tools::autolevel::{apply, check, flatten, leveled_elsewhere, HeightMap};
use std::fs;
use std::path::Path;

const GCODE: [&str; 7] = ["nc", "gcode", "tap", "ngc", "gc", "cnc", "g"];

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// A plain zip (entries stored, not compressed), in the order given.
fn write_zip(path: &Path, files: &[(String, Vec<u8>)]) -> std::io::Result<()> {
    let mut out: Vec<u8> = vec![];
    let mut central: Vec<u8> = vec![];
    let le16 = |v: usize| (v as u16).to_le_bytes();
    let le32 = |v: usize| (v as u32).to_le_bytes();
    for (name, data) in files {
        let (crc, off, n) = (crc32(data), out.len(), name.as_bytes());
        out.extend(0x0403_4b50u32.to_le_bytes());
        out.extend([20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]); // version, flags, stored, time 0, date 1980-01-01
        out.extend(crc.to_le_bytes());
        out.extend(le32(data.len()));
        out.extend(le32(data.len()));
        out.extend(le16(n.len()));
        out.extend(le16(0));
        out.extend(n);
        out.extend(data);
        central.extend(0x0201_4b50u32.to_le_bytes());
        central.extend([20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]);
        central.extend(crc.to_le_bytes());
        central.extend(le32(data.len()));
        central.extend(le32(data.len()));
        central.extend(le16(n.len()));
        central.extend([0u8; 12]); // extra, comment, disk, internal attrs, external attrs
        central.extend(le32(off));
        central.extend(n);
    }
    let (coff, clen) = (out.len(), central.len());
    out.extend(central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0, 0, 0, 0]);
    out.extend(le16(files.len()));
    out.extend(le16(files.len()));
    out.extend(le32(clen));
    out.extend(le32(coff));
    out.extend(le16(0));
    fs::write(path, out)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("STOPPED: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 4 {
        return Err("usage: level_folder <heightmap.json> <in_dir> <out_dir> <out.zip> [order.txt]".into());
    }
    let (in_dir, out_dir, out_zip) = (Path::new(&a[1]), Path::new(&a[2]), Path::new(&a[3]));
    let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(&a[0]).map_err(|e| format!("{}: {e}", a[0]))?).map_err(|e| format!("{}: {e}", a[0]))?;
    let mut map: HeightMap = serde_json::from_value(saved.get("map").cloned().ok_or("heightmap.json has no map")?).map_err(|e| e.to_string())?;
    let wco: Vec<f64> = saved.get("wco_at_probe").and_then(|w| w.as_array()).map(|w| w.iter().filter_map(|v| v.as_f64()).collect()).unwrap_or_default();
    if wco.len() != 3 {
        return Err("heightmap.json doesn't say where the work zero was when it was measured (wco_at_probe).".into());
    }
    // Machine coordinates to the work coordinates of the day it was measured.
    map.x0 -= wco[0];
    map.y0 -= wco[1];
    for z in map.z.iter_mut() {
        *z -= wco[2];
    }
    let (lo, hi) = map.range();
    if lo.abs().max(hi.abs()) > 6.0 {
        return Err(format!("The measured surface is up to {:.1} mm away from Z zero. That isn't a warp; Z zero wasn't on the stock when it was measured.", lo.abs().max(hi.abs())));
    }
    let step = (map.dx.min(map.dy) / 4.0).clamp(1.0, 10.0);
    let (x1, y1) = (map.x0 + map.dx * (map.nx - 1) as f64, map.y0 + map.dy * (map.ny - 1) as f64);

    // Files, in order.
    let mut names: Vec<String> = vec![];
    if let Some(order) = a.get(4) {
        for l in fs::read_to_string(order).map_err(|e| format!("{order}: {e}"))?.lines() {
            let n = l.trim().trim_start_matches("./").replace('\\', "/");
            if !n.is_empty() && !n.ends_with('/') && in_dir.join(&n).is_file() {
                names.push(n);
            }
        }
    }
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        let mut es: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        es.sort();
        for p in es {
            if p.is_dir() {
                walk(root, &p, out);
            } else if let Ok(r) = p.strip_prefix(root) {
                out.push(r.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut all = vec![];
    walk(in_dir, in_dir, &mut all);
    for n in all {
        if !names.contains(&n) {
            names.push(n);
        }
    }

    let mm_in = |v: f64| format!("{:+.3} mm ({:+.4} in)", v, v / 25.4);
    let mut report = String::new();
    report.push_str("# RouterCraft leveling check\n\n");
    report.push_str(&format!("Height map: {} x {} points, X {:.2} to {:.2} in, Y {:.2} to {:.2} in (work coordinates of the day it was measured).\n", map.nx, map.ny, map.x0 / 25.4, x1 / 25.4, map.y0 / 25.4, y1 / 25.4));
    report.push_str(&format!("Surface against Z zero: lowest {}, highest {}, at X0 Y0 {}.\n", mm_in(lo), mm_in(hi), mm_in(map.at(0.0, 0.0))));
    report.push_str("Every job Z has the measured surface height at its X Y added, once. Cuts are split into pieces of at most ");
    report.push_str(&format!("{step:.1} mm.\n\nSurface heights (in), back of the machine at the top, left to right = X:\n"));
    for iy in (0..map.ny).rev() {
        let row: Vec<String> = (0..map.nx).map(|ix| format!("{:+.4}", map.z[iy * map.nx + ix] / 25.4)).collect();
        report.push_str(&format!("  Y{:7.3}  {}\n", (map.y0 + iy as f64 * map.dy) / 25.4, row.join("  ")));
    }
    report.push_str(&format!("            {}\n\n", (0..map.nx).map(|ix| format!("X{:<6.3}", (map.x0 + ix as f64 * map.dx) / 25.4)).collect::<Vec<_>>().join(" ")));

    let mut files: Vec<(String, Vec<u8>)> = vec![];
    let mut renamed: Vec<(String, String)> = vec![];
    let mut bad = 0;
    for n in &names {
        let bytes = fs::read(in_dir.join(n)).map_err(|e| format!("{n}: {e}"))?;
        let ext = n.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        if !GCODE.contains(&ext.as_str()) {
            files.push((n.clone(), bytes));
            continue;
        }
        let text = String::from_utf8_lossy(&bytes).to_string();
        if leveled_elsewhere(n, &text) {
            return Err(format!("{n} was already leveled outside RouterCraft (its name or first comments say so). Bending it again would add the warp twice. Use the flat original."));
        }
        let was_leveled = flatten(&text)?;
        let flat = was_leveled.clone().unwrap_or_else(|| text.clone());
        let out = apply(&text, &map, 0.0, step).map_err(|e| format!("{n}: {e}"))?;
        let c = check(&flat, &out.text).map_err(|e| format!("{n}: {e}"))?;
        let (stem, e) = n.rsplit_once('.').unwrap();
        let new = if stem.ends_with("-leveled") { n.clone() } else { format!("{stem}-leveled.{e}") };
        report.push_str(&format!("{n}\n  -> {new}\n"));
        if was_leveled.is_some() {
            report.push_str("  This file had already been bent by RouterCraft. That bend was taken off first, so the warp is in it once.\n");
        }
        report.push_str(&format!("  {} moves bent. Z change along the cuts: {} to {}.\n", out.moves, mm_in(c.shift[0]), mm_in(c.shift[1])));
        report.push_str(&format!(
            "  Check: {} cutting points compared with the flat file; the largest difference is {:.4} mm ({:.5} in). Cut length {:.1} mm flat, {:.1} mm leveled.\n",
            c.points, c.worst, c.worst / 25.4, c.length[0], c.length[1]
        ));
        if c.outside > 0 {
            report.push_str(&format!("  NOTE: {} of those points are outside the measured area; the height of the nearest edge of the map was used there.\n", c.outside));
        }
        if c.ok {
            report.push_str("  RESULT: OK. Every cut is at its original depth below the measured surface.\n\n");
        } else {
            bad += 1;
            report.push_str(&format!("  RESULT: PROBLEM. {}\n\n", c.problems.join(" ")));
        }
        renamed.push((n.rsplit('/').next().unwrap().to_string(), new.rsplit('/').next().unwrap().to_string()));
        files.push((new, out.text.into_bytes()));
    }
    // A project.json that names the files keeps working.
    for (n, data) in files.iter_mut() {
        if n.rsplit('/').next().unwrap().eq_ignore_ascii_case("project.json") {
            let mut t = String::from_utf8_lossy(data).to_string();
            for (old, new) in &renamed {
                t = t.replace(&format!("\"{old}\""), &format!("\"{new}\"")).replace(&format!("/{old}\""), &format!("/{new}\""));
            }
            *data = t.into_bytes();
        }
    }
    if renamed.is_empty() {
        return Err("There are no G-code files in that folder.".into());
    }
    files.push(("leveling-check.md".into(), report.clone().into_bytes()));
    fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    for (n, data) in &files {
        let p = out_dir.join(n);
        if let Some(d) = p.parent() {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        fs::write(&p, data).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    write_zip(out_zip, &files).map_err(|e| format!("{}: {e}", out_zip.display()))?;
    print!("{report}");
    println!("Wrote {} files to {} and {}", files.len(), out_dir.display(), out_zip.display());
    if bad > 0 {
        return Err(format!("{bad} of the files did not pass the check. Do not run those."));
    }
    Ok(())
}
