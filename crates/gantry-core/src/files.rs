//! Small files in the data folder (settings, macros, tools, keys), written so that a power cut,
//! a crash or two writers at once can't leave a half-written one behind.

use serde_json::Value;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, OnceLock, RwLock};
use std::time::{Duration, Instant};

static SEQ: AtomicU64 = AtomicU64::new(1);

/// `prefs.json` -> `prefs.json.<ending>`, in the same folder.
fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut n = path.file_name().unwrap_or_default().to_os_string();
    n.push(".");
    n.push(ending);
    path.with_file_name(n)
}

#[derive(Clone, Copy, PartialEq)]
enum How {
    Safe,
    Private,
    Fast,
}

/// On Windows another program (a virus scanner, a backup) can hold a file for a moment: access
/// denied, sharing violation, lock violation.
fn held(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// Do it, and for two seconds do it again while another program holds the file.
fn patient<T>(mut act: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let t = Instant::now();
    loop {
        match act() {
            Err(e) if held(&e) && t.elapsed() < Duration::from_secs(2) => std::thread::sleep(Duration::from_millis(20)),
            r => return r,
        }
    }
}

/// Windows can refuse to open a file in the very moment a new one takes its place. So none of
/// RouterCraft's threads reads while another one is at that: settings that can't be read would count as
/// settings that aren't there.
static SWAP: RwLock<()> = RwLock::new(());

fn write(path: &Path, bytes: &[u8], how: How) -> io::Result<()> {
    let tmp = beside(path, &format!("{}-{}.tmp", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    if how == How::Private {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    // (On Windows the data folder already belongs to the user alone.)
    let done = (|| {
        let mut f = open.open(&tmp)?;
        f.write_all(bytes)?;
        // On the disk before it takes the old file's place: a laptop that loses power right
        // after a rename can otherwise come back with a file full of zeros.
        if how != How::Fast {
            f.sync_all()?;
        }
        drop(f);
        patient(|| {
            let _alone = cfg!(windows).then(|| SWAP.write().unwrap_or_else(|e| e.into_inner()));
            fs::rename(&tmp, path)
        })
    })();
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

/// Write the whole file, or leave the old one as it was.
pub fn save(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    write(path, bytes.as_ref(), How::Safe)
}

/// `save` without having the disk finish first, for what is written again and again.
pub fn save_fast(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    write(path, bytes.as_ref(), How::Fast)
}

/// `save`, readable only by the user RouterCraft runs as (keys, login tokens).
pub fn save_private(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    write(path, bytes.as_ref(), How::Private)
}

/// Read a file that was written here. Like `write`, it waits for another program that holds the
/// file for a moment, so not for the machine's thread.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    patient(|| {
        let _with_others = cfg!(windows).then(|| SWAP.read().unwrap_or_else(|e| e.into_inner()));
        fs::read(path)
    })
}

/// `read`, for text.
pub fn read_text(path: &Path) -> io::Result<String> {
    String::from_utf8(read(path)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

type Work = Box<dyn FnOnce() + Send>;

/// Leave work for the disk to a thread of its own, which does it in this order. The thread that
/// feeds the machine writes files only this way: an SD card or a virus scanner can hold up a write
/// for seconds, and neither the cut nor Stop may wait for that.
pub fn later(work: impl FnOnce() + Send + 'static) {
    static DISK: OnceLock<mpsc::Sender<Work>> = OnceLock::new();
    let disk = DISK.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Work>();
        let _ = std::thread::Builder::new().name("disk".into()).spawn(move || {
            for work in rx {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
            }
        });
        tx
    });
    let _ = disk.send(Box::new(work));
}

/// The same, and wait for the answer: `None` when the disk is stuck. Not for the machine's thread.
pub fn in_turn<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    later(move || {
        let _ = tx.send(work());
    });
    rx.recv_timeout(Duration::from_secs(5)).ok()
}

/// Wait until all that was left for later is written: before reading it, and before the program ends.
pub fn settle() {
    in_turn(|| ());
}

fn good(path: &Path) -> Option<Value> {
    serde_json::from_slice(&read(path).ok()?).ok()
}

/// Save JSON and keep what was there before as `<file>.bak`. Nothing is written when nothing
/// changed.
pub fn save_json(path: &Path, v: &Value) -> io::Result<()> {
    let text = serde_json::to_string_pretty(v)?;
    match read(path) {
        Ok(old) if old == text.as_bytes() => return Ok(()),
        Ok(old) if serde_json::from_slice::<Value>(&old).is_ok() => {
            let _ = save(&beside(path, "bak"), old);
        }
        _ => {}
    }
    save(path, text)
}

/// Read a JSON file. A damaged one is read from its backup instead.
pub fn load_json(path: &Path) -> Option<Value> {
    match read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None, // deleted on purpose: start over, not from the backup
        r => r.ok().and_then(|t| serde_json::from_slice(&t).ok()).or_else(|| good(&beside(path, "bak"))),
    }
}

/// At start-up: put damaged JSON files back from their backups (the damaged one is kept as
/// `<file>.damaged`) and clear away temporary files a crash left. Returns what to tell the user.
pub fn repair(dir: &Path, files: &[&str]) -> Vec<String> {
    let mut said = vec![];
    for f in files {
        let path = dir.join(f);
        if !path.exists() || good(&path).is_some() {
            continue;
        }
        let kept = beside(&path, "damaged");
        let _ = fs::rename(&path, &kept);
        match good(&beside(&path, "bak")) {
            Some(v) => {
                let _ = save(&path, serde_json::to_string_pretty(&v).unwrap_or_default());
                said.push(format!("{f} was damaged, so RouterCraft went back to the copy saved just before it. Check your settings before you cut. The damaged file is kept as {}.", kept.display()));
            }
            None => said.push(format!("{f} was damaged and has no backup, so RouterCraft started it over. Check your settings before you cut. The damaged file is kept as {}.", kept.display())),
        }
    }
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a > Duration::from_secs(60));
        if name.ends_with(".tmp") && old {
            let _ = fs::remove_file(e.path());
        }
    }
    said
}

/// The bare file name out of something a zip or a drawing gave us, or `None` when it could mean
/// anything but a plain new file: a folder, a device (`CON`, `COM3`), a stream hidden behind
/// another file (`a.exe:b.pdf`) or a name Windows would quietly change.
pub fn plain_name(given: &str) -> Option<&str> {
    let name = given.rsplit(['/', '\\']).next().unwrap_or(given).trim();
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let port = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| "0123456789¹²³".contains(c)));
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || port("COM") || port("LPT");
    let bad = |c: char| c.is_control() || "<>:\"|?*".contains(c);
    let ok = !name.is_empty() && name.len() <= 200 && !name.starts_with('.') && !name.ends_with('.') && !name.contains("..") && !name.contains(bad) && !device;
    ok.then_some(name)
}

/// An address that may be handed to the system to open in a browser or a mail program, or `None`.
/// The system opens files and starts programs the same way, so only these kinds get through.
pub fn web_address(given: &str) -> Option<&str> {
    let kind = given.split(':').next().unwrap_or("").to_ascii_lowercase();
    let ok = matches!(kind.as_str(), "http" | "https" | "mailto") && given.len() > kind.len() + 1 && given.len() <= 2000 && !given.contains(|c: char| c.is_control() || c.is_whitespace() || "\"'`<>|^\\".contains(c));
    ok.then_some(given)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gantry-files-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn only_web_and_mail_addresses_are_opened() {
        for ok in ["https://example.com/a?b=c&d=e#f", "http://192.168.1.20:8096/", "HTTPS://EXAMPLE.COM", "mailto:shop@example.com"] {
            assert_eq!(web_address(ok), Some(ok));
        }
        for no in [
            "", "https:", "file:///C:/Windows/System32/calc.exe", "C:\\Windows\\System32\\calc.exe", "\\\\server\\share\\a.exe", "javascript:alert(1)", "ms-settings:display",
            "search-ms:query=x", "/bin/sh", "--help", "https://a.com\" & calc", "https://a.com/x y", "https://a.com\ncalc",
        ] {
            assert_eq!(web_address(no), None, "{no}");
        }
    }

    #[test]
    fn a_damaged_file_comes_back_from_its_backup() {
        let d = dir("repair");
        let p = d.join("prefs.json");
        save_json(&p, &json!({ "guard": false })).unwrap();
        save_json(&p, &json!({ "guard": true })).unwrap();
        // What a power cut can leave behind.
        fs::write(&p, [0u8; 40]).unwrap();
        assert_eq!(load_json(&p), Some(json!({ "guard": false })), "read from the backup while running");
        let said = repair(&d, &["prefs.json", "macros.json"]);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("went back"), "{said:?}");
        assert_eq!(good(&p), Some(json!({ "guard": false })));
        assert!(d.join("prefs.json.damaged").exists());
        // Good files are left alone.
        assert!(repair(&d, &["prefs.json"]).is_empty());
        // No backup at all: start over, and say so.
        fs::write(d.join("macros.json"), "[{").unwrap();
        assert!(repair(&d, &["macros.json"])[0].contains("started it over"));
        assert!(load_json(&d.join("macros.json")).is_none());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn only_plain_file_names_get_through() {
        for (given, name) in [("plan.pdf", "plan.pdf"), ("notes/Säge plan (2).pdf", "Säge plan (2).pdf"), ("C:\\x\\top.dxf", "top.dxf"), (" a.nc ", "a.nc"), ("COMPASS.svg", "COMPASS.svg"), ("com10.txt", "com10.txt")] {
            assert_eq!(plain_name(given), Some(name), "{given}");
        }
        for given in ["", "notes/", ".hidden", "..", "a..b", "a.exe:b.pdf", "CON", "con.pdf", "COM3.txt", "lpt1", "nul .txt", "a.pdf.", "what?.pdf", "a\nb.pdf", "\"x\".pdf"] {
            assert_eq!(plain_name(given), None, "{given:?}");
        }
    }

    #[test]
    fn a_deleted_file_stays_deleted() {
        let d = dir("deleted");
        let p = d.join("prefs.json");
        save_json(&p, &json!({ "a": 1 })).unwrap();
        save_json(&p, &json!({ "a": 2 })).unwrap();
        fs::remove_file(&p).unwrap();
        assert!(load_json(&p).is_none());
        assert!(repair(&d, &["prefs.json"]).is_empty());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn many_writers_at_once_never_leave_a_broken_file() {
        let d = dir("race");
        let p = d.join("prefs.json");
        std::thread::scope(|s| {
            for t in 0..8 {
                let p = &p;
                s.spawn(move || {
                    for n in 0..20 {
                        save(p, json!({ "t": t, "n": n, "pad": "x".repeat(2000 * (t + 1)) }).to_string()).unwrap();
                        let whole = read(p).map(|t| serde_json::from_slice::<Value>(&t).is_ok());
                        assert!(matches!(whole, Ok(true)), "{whole:?}");
                    }
                });
            }
        });
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1, "no temporary files left");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn work_left_for_later_is_done_in_order() {
        let d = dir("later");
        let p = d.join("log.txt");
        for n in 0..50 {
            let p = p.clone();
            later(move || {
                let mut f = fs::OpenOptions::new().create(true).append(true).open(p).unwrap();
                writeln!(f, "{n}").unwrap();
            });
        }
        // One that goes wrong doesn't stop the rest.
        later(|| panic!("a disk error, say"));
        assert_eq!(in_turn(|| 7), Some(7));
        assert_eq!(fs::read_to_string(&p).unwrap(), (0..50).map(|n| format!("{n}\n")).collect::<String>());
        fs::remove_dir_all(d).unwrap();
    }

    /// A scanner that has the new file or the old one open when the new one is to take its place.
    #[cfg(windows)]
    #[test]
    fn a_file_another_program_holds_for_a_moment_is_still_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = dir("held");
        let p = d.join("prefs.json");
        save(&p, "old").unwrap();
        for sharing in [0, 1] {
            let held = fs::OpenOptions::new().read(true).share_mode(sharing).open(&p).unwrap();
            let t = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(500));
                drop(held);
            });
            save(&p, "new").unwrap();
            t.join().unwrap();
            assert_eq!(fs::read_to_string(&p).unwrap(), "new");
        }
        let from = d.join("a.tmp");
        fs::write(&from, "x").unwrap();
        let hand = fs::OpenOptions::new().read(true).share_mode(1).open(&from).unwrap();
        let e = fs::rename(&from, d.join("b")).unwrap_err();
        assert!(held(&e), "{e:?}");
        drop(hand);
        assert_eq!(fs::read_dir(&d).unwrap().count(), 2, "no temporary files left");
        fs::remove_dir_all(d).unwrap();
    }

    /// Settings a scanner has open at start-up are neither missing nor damaged.
    #[cfg(windows)]
    #[test]
    fn a_file_another_program_holds_for_a_moment_is_still_read() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = dir("held-read");
        let p = d.join("prefs.json");
        save_json(&p, &json!({ "guard": true })).unwrap();
        save_json(&p, &json!({ "guard": false })).unwrap();
        for start in [true, false] {
            let hand = fs::OpenOptions::new().read(true).share_mode(0).open(&p).unwrap();
            assert!(held(&fs::read(&p).unwrap_err()), "nobody else can read it now");
            let t = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(500));
                drop(hand);
            });
            if start {
                assert_eq!(repair(&d, &["prefs.json"]), Vec::<String>::new());
            }
            assert_eq!(load_json(&p), Some(json!({ "guard": false })), "not the backup's");
            t.join().unwrap();
        }
        assert_eq!(fs::read_dir(&d).unwrap().count(), 2, "only the file and its backup");
        fs::remove_dir_all(d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_key_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("private");
        save_private(&d.join("key"), "secret").unwrap();
        assert_eq!(fs::metadata(d.join("key")).unwrap().permissions().mode() & 0o777, 0o600);
        fs::remove_dir_all(d).unwrap();
    }
}
