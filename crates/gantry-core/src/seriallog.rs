//! A running record of what goes over the serial link, for finding out why a controller
//! stopped answering.
//!
//! [`LoggedTransport`] wraps the real port. Every line and realtime byte sent and every line
//! received is written with a timestamp to `serial-trace.log` in RouterCraft's data folder (2 MB,
//! with one older file kept). Status polls would drown everything else, so `?` bytes are
//! only counted and a status report is written when it differs from the one before. The lines
//! are handed to the disk's own thread twice a second.
//!
//! When the machine thread sees something wrong it calls [`Transport::snapshot`], which copies
//! the last part of the log into the user's Downloads folder so it is easy to hand over.

use crate::files;
use crate::transport::Transport;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_LOG: u64 = 2 * 1024 * 1024;
const SNAPSHOT_TAIL: u64 = 300 * 1024;
const MAX_SNAPSHOTS: u32 = 8;
/// A device that isn't GRBL may never send a line break.
const MAX_LINE: usize = 4096;

/// The log on the disk. Only the disk's own thread touches it.
struct LogFile {
    path: PathBuf,
    file: Option<File>,
    size: u64,
}

impl LogFile {
    fn add(&mut self, text: &str) {
        if self.size > MAX_LOG {
            self.file = None;
            let _ = fs::rename(&self.path, self.path.with_extension("log.1"));
        }
        if self.file.is_none() {
            if let Some(dir) = self.path.parent() {
                let _ = fs::create_dir_all(dir);
            }
            self.file = OpenOptions::new().create(true).append(true).open(&self.path).ok();
            self.size = fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        }
        if self.file.as_mut().is_some_and(|f| f.write_all(text.as_bytes()).is_ok()) {
            self.size += text.len() as u64;
        }
    }

    /// The last `SNAPSHOT_TAIL` bytes of the log, starting at a line break.
    fn tail(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let len = fs::metadata(&self.path)?.len();
        if len < SNAPSHOT_TAIL {
            // Short since the last rotation: start with the end of the older file.
            if let Ok(mut old) = File::open(self.path.with_extension("log.1")) {
                let old_len = old.metadata()?.len();
                let want = SNAPSHOT_TAIL - len;
                old.seek(SeekFrom::Start(old_len.saturating_sub(want)))?;
                old.read_to_end(&mut out)?;
            }
        }
        let mut f = File::open(&self.path)?;
        f.seek(SeekFrom::Start(len.saturating_sub(SNAPSHOT_TAIL)))?;
        f.read_to_end(&mut out)?;
        if out.len() as u64 >= SNAPSHOT_TAIL {
            if let Some(i) = out.iter().position(|&b| b == b'\n') {
                out.drain(..=i);
            }
        }
        Ok(out)
    }
}

pub struct LoggedTransport {
    inner: Box<dyn Transport>,
    log: Arc<Mutex<LogFile>>,
    /// Lines on their way to the log.
    lines: String,
    out_dir: PathBuf,
    t0: Instant,
    rx_line: Vec<u8>,
    tx_line: Vec<u8>,
    last_status: String,
    same_status: u32,
    polls: u32,
    last_flush: Instant,
    snapshots: u32,
    last_snapshot: Option<Instant>,
}

fn unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// `2026-11-24 04:26:36` (UTC) from seconds since 1970.
fn stamp(secs: u64) -> String {
    let (days, rem) = (secs / 86400, secs % 86400);
    // Civil date from a day count (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn rt_name(b: u8) -> &'static str {
    match b {
        b'!' => "feed hold",
        b'~' => "cycle start",
        0x18 => "soft reset",
        0x84 => "safety door",
        0x85 => "jog cancel",
        0x90..=0x9D => "override",
        0x9E => "spindle stop",
        _ => "realtime",
    }
}

fn printable(raw: &[u8]) -> String {
    let mut s = String::new();
    for &b in raw {
        match b {
            b'\r' | b'\n' => {}
            0x20..=0x7E => s.push(b as char),
            _ => s.push_str(&format!("\\x{b:02X}")),
        }
    }
    s
}

/// The user's Downloads folder if there is one, else `fallback`.
pub fn downloads_dir(fallback: &Path) -> PathBuf {
    for var in ["USERPROFILE", "HOME"] {
        if let Some(home) = std::env::var_os(var) {
            let d = PathBuf::from(home).join("Downloads");
            if d.is_dir() {
                return d;
            }
        }
    }
    fallback.to_path_buf()
}

impl LoggedTransport {
    /// Wrap `inner`, logging to `path`. Snapshots go to `out_dir`. Logging is best effort:
    /// if the file can't be written the link works as if it wasn't wrapped.
    pub fn new(inner: Box<dyn Transport>, path: PathBuf, out_dir: PathBuf) -> Self {
        let mut t = Self {
            inner,
            log: Arc::new(Mutex::new(LogFile { path, file: None, size: 0 })),
            lines: String::new(),
            out_dir,
            t0: Instant::now(),
            rx_line: Vec::new(),
            tx_line: Vec::new(),
            last_status: String::new(),
            same_status: 0,
            polls: 0,
            last_flush: Instant::now(),
            snapshots: 0,
            last_snapshot: None,
        };
        let name = t.inner.name();
        t.write_line("--", &format!("opened {name} at {} UTC. Times are seconds since then. > sent, < received.", stamp(unix_secs())));
        t.hand_over();
        t
    }

    fn write_line(&mut self, dir: &str, text: &str) {
        self.lines.push_str(&format!("{:10.3} {dir} {text}\n", self.t0.elapsed().as_secs_f64()));
    }

    /// Give the lines so far to the disk's thread.
    fn hand_over(&mut self) {
        self.last_flush = Instant::now();
        if self.lines.is_empty() {
            return;
        }
        let (log, lines) = (self.log.clone(), std::mem::take(&mut self.lines));
        files::later(move || log.lock().unwrap().add(&lines));
    }

    fn flush_counts(&mut self) {
        if self.same_status > 0 {
            let n = self.same_status;
            self.same_status = 0;
            self.write_line("  ", &format!("(same status report {n} more times)"));
        }
    }

    fn on_rx(&mut self, data: &[u8]) {
        for &b in data {
            if b != b'\n' {
                self.rx_line.push(b);
                if self.rx_line.len() < MAX_LINE {
                    continue;
                }
            }
            let raw = std::mem::take(&mut self.rx_line);
            let text = printable(&raw);
            if text.is_empty() {
                continue;
            }
            if text.starts_with('<') {
                if text == self.last_status {
                    self.same_status += 1;
                    continue;
                }
                self.last_status.clone_from(&text);
            }
            self.flush_counts();
            self.write_line("<", &text);
        }
    }

    fn on_tx(&mut self, data: &[u8]) {
        for &b in data {
            match b {
                b'?' if self.tx_line.is_empty() => self.polls += 1,
                b'\n' => {
                    let raw = std::mem::take(&mut self.tx_line);
                    self.flush_counts();
                    self.write_line(">", &printable(&raw));
                }
                b'!' | b'~' | 0x18 | 0x80..=0xFF => {
                    self.flush_counts();
                    self.write_line(">", &format!("[0x{b:02X} {}]", rt_name(b)));
                }
                _ => self.tx_line.push(b),
            }
        }
    }

}

impl Transport for LoggedTransport {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let r = self.inner.read(buf, timeout);
        match &r {
            Ok(n) if *n > 0 => {
                let data = buf[..*n].to_vec();
                self.on_rx(&data);
            }
            Ok(_) => {}
            Err(e) => {
                self.write_line("--", &format!("read failed: {e}"));
                self.hand_over();
            }
        }
        if self.last_flush.elapsed() > Duration::from_millis(500) {
            self.hand_over();
        }
        r
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.on_tx(data);
        let t = Instant::now();
        let r = self.inner.write_all(data);
        let took = t.elapsed();
        if let Err(e) = &r {
            self.write_line("--", &format!("write failed: {e}"));
            self.hand_over();
        } else if took > Duration::from_millis(50) {
            self.write_line("--", &format!("that write took {} ms", took.as_millis()));
        }
        r
    }

    fn name(&self) -> String {
        self.inner.name()
    }

    fn wake(&mut self) {
        self.write_line("--", "raising DTR/RTS");
        self.inner.wake();
    }

    fn snapshot(&mut self, why: &str, saved: Box<dyn FnOnce(String) + Send>) {
        self.flush_counts();
        let polls = self.polls;
        self.write_line("--", &format!("SNAPSHOT: {why}. Status polls sent so far: {polls}."));
        self.hand_over();
        if self.snapshots >= MAX_SNAPSHOTS || self.last_snapshot.is_some_and(|t| t.elapsed() < Duration::from_secs(20)) {
            return;
        }
        self.snapshots += 1;
        self.last_snapshot = Some(Instant::now());
        let name = format!("routercraft-serial-trace-{}.log", stamp(unix_secs()).replace([':', ' '], "-"));
        let (log, out) = (self.log.clone(), self.out_dir.join(name));
        files::later(move || {
            let tail = log.lock().unwrap().tail();
            if tail.and_then(|t| fs::write(&out, t)).is_ok() {
                saved(out.display().to_string());
            }
        });
    }
}

impl Drop for LoggedTransport {
    fn drop(&mut self) {
        self.flush_counts();
        self.write_line("--", "closed");
        self.hand_over();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(Vec<u8>);
    impl Transport for Fake {
        fn read(&mut self, buf: &mut [u8], _t: Duration) -> io::Result<usize> {
            let n = self.0.len().min(buf.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0.drain(..n);
            Ok(n)
        }
        fn write_all(&mut self, _d: &[u8]) -> io::Result<()> {
            Ok(())
        }
        fn name(&self) -> String {
            "Fake".into()
        }
    }

    #[test]
    fn date_stamp() {
        assert_eq!(stamp(0), "1970-01-01 00:00:00");
        assert_eq!(stamp(1_795_494_396), "2026-11-24 04:26:36");
    }

    #[test]
    fn a_device_that_never_ends_a_line_does_not_fill_the_memory() {
        let dir = std::env::temp_dir().join(format!("gantry-seriallog-long-{}", std::process::id()));
        let mut t = LoggedTransport::new(Box::new(Fake(vec![b'x'; 3 * MAX_LINE + 10])), dir.join("serial-trace.log"), dir.clone());
        let mut buf = [0u8; 512];
        while t.read(&mut buf, Duration::ZERO).unwrap() > 0 {}
        assert_eq!(t.rx_line.len(), 10);
        drop(t);
        files::settle();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn logs_lines_and_realtime_bytes_and_snapshots_the_tail() {
        let dir = std::env::temp_dir().join(format!("gantry-seriallog-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let rx = b"<Idle|MPos:0.000,0.000,0.000|Bf:15,128>\r\n<Idle|MPos:0.000,0.000,0.000|Bf:15,128>\r\nok\r\n<Jog|MPos:1.000,0.000,0.000|Bf:14,128>\r\n".to_vec();
        let mut t = LoggedTransport::new(Box::new(Fake(rx)), dir.join("serial-trace.log"), dir.clone());
        t.write_all(b"?").unwrap();
        t.write_all(b"$J=G91G21X1F600\n").unwrap();
        t.write_all(&[0x85]).unwrap();
        let mut buf = [0u8; 512];
        while t.read(&mut buf, Duration::ZERO).unwrap() > 0 {}
        let mut snapshot = |why: &str| {
            let (tx, rx) = std::sync::mpsc::channel();
            t.snapshot(why, Box::new(move |path| tx.send(path).unwrap()));
            files::settle();
            rx.try_recv().ok()
        };
        let out = snapshot("test").expect("snapshot written");
        let text = fs::read_to_string(&out).unwrap();
        assert!(text.contains("> $J=G91G21X1F600"), "{text}");
        assert!(text.contains("> [0x85 jog cancel]"), "{text}");
        assert!(text.contains("(same status report 1 more times)"), "{text}");
        assert!(text.contains("< ok") && text.contains("< <Jog|MPos:1.000"), "{text}");
        assert!(text.contains("SNAPSHOT: test. Status polls sent so far: 1."), "{text}");
        assert!(!text.contains("> ?"), "{text}");
        // A second one straight away is held back.
        assert!(snapshot("again").is_none());
        drop(t);
        files::settle();
        let log = fs::read_to_string(dir.join("serial-trace.log")).unwrap();
        assert!(log.contains("SNAPSHOT: again") && log.ends_with("closed\n"), "{log}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_full_log_starts_over_and_keeps_the_one_before() {
        let dir = std::env::temp_dir().join(format!("gantry-seriallog-full-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut log = LogFile { path: dir.join("serial-trace.log"), file: None, size: 0 };
        let line = "x".repeat(99) + "\n";
        for _ in 0..3 {
            log.add(&line.repeat(1 + MAX_LOG as usize / 100));
        }
        let size = |name: &str| fs::metadata(dir.join(name)).unwrap().len();
        assert_eq!((size("serial-trace.log"), size("serial-trace.log.1")), (MAX_LOG / 100 * 100 + 100, MAX_LOG / 100 * 100 + 100));
        log.add("the last line\n");
        assert_eq!(size("serial-trace.log"), 14);
        // What a snapshot takes reaches back into the older file.
        let tail = String::from_utf8(log.tail().unwrap()).unwrap();
        assert!(tail.len() as u64 > SNAPSHOT_TAIL - 200 && tail.starts_with("xxx") && tail.ends_with("the last line\n"));
        drop(log);
        let _ = fs::remove_dir_all(&dir);
    }
}
