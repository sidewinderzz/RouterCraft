//! Saved CAM jobs: `.gcam` files in the data folder's `cam-jobs`.
//!
//! The CAM page saves there as the user works, and the assistant works on the same files, so
//! two of them (or two screens) can have one job open. Every version has a stamp. A save says
//! which one it started from: when the file has moved on since, the save gets a file of its own
//! instead of writing over what somebody else did.

use crate::api::Api;
use crate::events::Event;
use crate::files;
use gantry_cam::job::Job;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Held while a file name is picked and written, so two new jobs can't get the same one.
static SAVING: Mutex<()> = Mutex::new(());

/// What a save did.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub file: String,
    pub stamp: String,
    /// The file had changed since `seen`: this went into a new one.
    pub moved: bool,
}

pub fn dir(api: &Api) -> PathBuf {
    api.data_dir().join("cam-jobs")
}

/// A job's file name, checked so it can't reach outside the folder.
pub fn file_name(f: &str) -> Result<String, String> {
    if f.contains(['/', '\\', ':']) || f.starts_with('.') || !f.ends_with(".gcam") {
        return Err(format!("Bad job file name: {f}"));
    }
    Ok(f.to_string())
}

/// A job's name without the ending of the drawing it came from ("plate.dxf" is "plate", and
/// "Slot 1.5 in" stays as it is).
pub fn stem(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && ["dxf", "svg", "c2d", "step", "stp", "gcam", "json", "nc"].contains(&e.to_ascii_lowercase().as_str()) => s,
        _ => name,
    }
}

/// A file name nothing in the folder has yet, from a job's name.
fn new_name(dir: &Path, name: &str) -> String {
    let s: String = stem(name).chars().map(|c| if c.is_alphanumeric() || " -_()".contains(c) { c } else { '_' }).take(80).collect();
    let mut s = s.trim().to_string();
    // Windows takes some names (CON, COM3) for a device.
    if s.is_empty() || files::plain_name(&format!("{s}.gcam")).is_none() {
        s = format!("Job {s}").trim_end().to_string();
    }
    let mut f = format!("{s}.gcam");
    let mut n = 2;
    while dir.join(&f).exists() {
        f = format!("{s} ({n}).gcam");
        n += 1;
    }
    f
}

/// Names one version of a file: when it was written, and how long it is.
fn stamp(path: &Path) -> Option<String> {
    let m = fs::metadata(path).ok()?;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{}-{}", t.as_nanos(), m.len()))
}

/// The saved jobs, last changed first.
pub fn list(api: &Api) -> Value {
    let mut out = vec![];
    for e in fs::read_dir(dir(api)).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("gcam") {
            continue;
        }
        let modified = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        let v: Value = fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
        let count = |k: &str| v.get(k).and_then(Value::as_array).map(Vec::len).unwrap_or(0);
        out.push(json!({
            "file": p.file_name().unwrap().to_string_lossy(),
            "name": v.get("name").and_then(Value::as_str).unwrap_or(""),
            "modified": modified,
            "shapes": count("shapes"),
            "ops": count("ops"),
            "stock": v.get("stock").cloned().unwrap_or(Value::Null),
        }));
    }
    out.sort_by_key(|v| std::cmp::Reverse(v["modified"].as_u64().unwrap_or(0)));
    Value::Array(out)
}

/// A saved job and the version it is.
pub fn open(api: &Api, file: &str) -> Result<(Job, String), String> {
    let path = dir(api).join(file_name(file)?);
    let v = stamp(&path).unwrap_or_default();
    Ok((gantry_cam::job::open(&path)?, v))
}

/// Save a job. `file`: the one it was opened from (`None` = a new job). `seen`: the version it
/// started from (`None` = whatever is there).
pub fn save(api: &Api, text: &str, name: &str, file: Option<&str>, seen: Option<&str>) -> Result<Saved, String> {
    let dir = dir(api);
    fs::create_dir_all(&dir).map_err(|e| format!("Couldn't make the folder for CAM jobs: {e}"))?;
    let _one = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let own = file.map(file_name).transpose()?;
    let moved = own.as_ref().is_some_and(|f| seen.is_some() && stamp(&dir.join(f)).is_some_and(|now| Some(now.as_str()) != seen));
    let file = match own {
        Some(f) if !moved => f,
        _ => new_name(&dir, name),
    };
    let path = dir.join(&file);
    files::save(&path, text).map_err(|e| format!("Couldn't save {file}: {e}"))?;
    let stamp = stamp(&path).unwrap_or_default();
    api.emit(Event::CamSaved { file: file.clone(), stamp: stamp.clone() });
    Ok(Saved { file, stamp, moved })
}

pub fn delete(api: &Api, file: &str) -> Result<(), String> {
    let file = file_name(file)?;
    fs::remove_file(dir(api).join(&file)).map_err(|e| format!("Couldn't delete {file}: {e}"))?;
    api.emit(Event::CamSaved { file, stamp: String::new() });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for (name, want) in [("plate.dxf", "plate"), ("Slot 1.5 in", "Slot 1.5 in"), ("a.b.STEP", "a.b"), (".dxf", ".dxf"), ("Sign", "Sign")] {
            assert_eq!(stem(name), want);
        }
        let d = std::env::temp_dir().join(format!("gantry-camjobs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        assert_eq!(new_name(&d, "Slot 1.5 in"), "Slot 1_5 in.gcam");
        assert_eq!(new_name(&d, " ../../x "), "______x.gcam");
        assert_eq!(new_name(&d, ""), "Job.gcam");
        assert_eq!(new_name(&d, "con"), "Job con.gcam");
        assert!(new_name(&d, &"é".repeat(400)).len() < 200);
        fs::write(d.join("Job.gcam"), "").unwrap();
        assert_eq!(new_name(&d, "?!?.dxf"), "___.gcam");
        assert_eq!(new_name(&d, "  "), "Job (2).gcam");
        let _ = fs::remove_dir_all(&d);
        for bad in ["../x.gcam", "a\\b.gcam", "c:x.gcam", ".gcam", "x.json", ""] {
            assert!(file_name(bad).is_err(), "{bad}");
        }
    }
}
