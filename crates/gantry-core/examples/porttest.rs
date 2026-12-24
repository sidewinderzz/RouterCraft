//! Connection test for a real controller on Windows. It moves nothing: it only opens the port,
//! asks for status with `?`, and closes again, many times over, and times every step.
//!
//!   cargo run --release -p gantry-core --example porttest -- COM5 [cycles] [old|new|both] [gap_ms]
//!
//! "old" opens the port the way RouterCraft did at first (DTR dropped by the settings call, then
//! raised by a second call). "new" raises DTR inside the settings call, as gSender does.
//! Close RouterCraft first: only one program can hold the port.

#[cfg(not(windows))]
fn main() {
    eprintln!("porttest only runs on Windows.");
}

#[cfg(windows)]
fn main() {
    win::main();
}

#[cfg(windows)]
mod win {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Devices::Communication::*;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Storage::FileSystem::*;

    static STEP: Mutex<String> = Mutex::new(String::new());
    static STEP_AT: AtomicU64 = AtomicU64::new(0);

    fn now_ms() -> u64 {
        static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        T0.get_or_init(Instant::now).elapsed().as_millis() as u64
    }

    fn step(name: &str) {
        *STEP.lock().unwrap() = name.to_string();
        STEP_AT.store(now_ms(), Ordering::SeqCst);
    }

    fn err() -> u32 {
        unsafe { GetLastError() }
    }

    fn ms(t: Instant) -> u128 {
        t.elapsed().as_millis()
    }

    fn show(bytes: &[u8]) -> String {
        let s: String = bytes
            .iter()
            .take(110)
            .map(|&b| match b {
                b'\r' => "".to_string(),
                b'\n' => "|".to_string(),
                32..=126 => (b as char).to_string(),
                _ => format!("\\x{b:02x}"),
            })
            .collect();
        s
    }

    /// Extra options: `--hold <ms>` keeps the port open that long after the first status, reading
    /// settings and polling as RouterCraft does. `--end exit` leaves the program without closing the
    /// port, as when RouterCraft is killed. `--end noread` stops reading for 3 s before the close.
    static HOLD_MS: AtomicU64 = AtomicU64::new(0);
    static END: Mutex<String> = Mutex::new(String::new());

    fn cycle(port: &str, new_style: bool, n: usize) -> bool {
        let style = if new_style { "new" } else { "old" };
        let mut name: Vec<u16> = format!(r"\\.\{port}").encode_utf16().collect();
        name.push(0);

        step("CreateFile");
        let t = Instant::now();
        let h = unsafe { CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, 0 as HANDLE) };
        let t_create = ms(t);
        if h == INVALID_HANDLE_VALUE {
            println!("#{n:02} {style}  CreateFile FAILED after {t_create} ms, Windows error {}", err());
            return false;
        }

        step("GetCommState");
        let t = Instant::now();
        let mut dcb: DCB = unsafe { std::mem::zeroed() };
        dcb.DCBlength = std::mem::size_of::<DCB>() as u32;
        let ok = unsafe { GetCommState(h, &mut dcb) };
        let t_get = ms(t);
        let was = dcb._bitfield;
        let mut notes = String::new();
        if ok == 0 {
            notes += &format!(" GetCommState-error={}", err());
        }

        // Keep fParity and fTXContinueOnXoff as found, binary on, everything else off.
        let mut bf = (was & ((1 << 1) | (1 << 7))) | 1;
        if new_style {
            bf |= (1 << 4) | (1 << 12); // DTR_CONTROL_ENABLE, RTS_CONTROL_ENABLE
        }
        dcb._bitfield = bf;
        dcb.BaudRate = 115200;
        dcb.ByteSize = 8;
        dcb.Parity = 0;
        dcb.StopBits = 0;
        dcb.XonChar = 17;
        dcb.XoffChar = 19;
        step("SetCommState");
        let t = Instant::now();
        if unsafe { SetCommState(h, &dcb) } == 0 {
            notes += &format!(" SetCommState-error={}", err());
        }
        let t_set = ms(t);

        step("SETDTR/SETRTS");
        let t = Instant::now();
        if !new_style {
            if unsafe { EscapeCommFunction(h, SETDTR) } == 0 {
                notes += &format!(" SETDTR-error={}", err());
            }
            if unsafe { EscapeCommFunction(h, SETRTS) } == 0 {
                notes += &format!(" SETRTS-error={}", err());
            }
        }
        let t_dtr = ms(t);

        step("SetCommTimeouts");
        let to = COMMTIMEOUTS {
            ReadIntervalTimeout: u32::MAX,
            ReadTotalTimeoutMultiplier: u32::MAX,
            ReadTotalTimeoutConstant: 20,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: 250,
        };
        if unsafe { SetCommTimeouts(h, &to) } == 0 {
            notes += &format!(" SetCommTimeouts-error={}", err());
        }
        step("PurgeComm");
        unsafe { PurgeComm(h, PURGE_RXABORT | PURGE_RXCLEAR | PURGE_TXABORT | PURGE_TXCLEAR) };

        // Talk: `?` every 200 ms, as RouterCraft does, for up to 3.5 s.
        let t0 = Instant::now();
        let mut rx: Vec<u8> = Vec::new();
        let mut first: Option<u128> = None;
        let mut status: Option<u128> = None;
        let mut last_q: Option<Instant> = None;
        let (mut wr_fail, mut wr_slow, mut wr_max, mut reset_sent) = (0, 0, 0u128, false);
        let mut buf = [0u8; 256];
        while t0.elapsed() < Duration::from_millis(3500) && status.is_none() {
            if last_q.map(|t| t.elapsed() >= Duration::from_millis(200)).unwrap_or(true) {
                last_q = Some(Instant::now());
                let byte = if !reset_sent && first.is_none() && t0.elapsed() > Duration::from_millis(1500) {
                    reset_sent = true;
                    0x18u8
                } else {
                    b'?'
                };
                step("WriteFile");
                let t = Instant::now();
                let mut len = 0u32;
                let ok = unsafe { WriteFile(h, &byte, 1, &mut len, std::ptr::null_mut()) };
                let took = ms(t);
                wr_max = wr_max.max(took);
                if ok == 0 || len == 0 {
                    wr_fail += 1;
                    if wr_fail == 1 {
                        notes += &format!(" first-write-error={}", if ok == 0 { err() } else { 0 });
                    }
                } else if took > 50 {
                    wr_slow += 1;
                }
            }
            step("ReadFile");
            let mut len = 0u32;
            let ok = unsafe { ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut len, std::ptr::null_mut()) };
            if ok == 0 {
                notes += &format!(" read-error={}", err());
                break;
            }
            if len > 0 {
                first.get_or_insert(ms(t0));
                rx.extend_from_slice(&buf[..len as usize]);
                if let Some(a) = rx.iter().position(|&b| b == b'<') {
                    if rx[a..].contains(&b'>') {
                        status = Some(ms(t0));
                    }
                }
            }
        }
        let banner = rx.windows(4).any(|w| w == b"Grbl");

        // A longer session, like RouterCraft: read the settings, then poll five times a second.
        let hold = HOLD_MS.load(Ordering::SeqCst);
        let end = END.lock().unwrap().clone();
        if hold > 0 && status.is_some() {
            let th = Instant::now();
            let mut total = 0usize;
            let mut sent = 0;
            for line in [&b"$$\n"[..], &b"$#\n"[..], &b"$G\n"[..]] {
                step("WriteFile (hold)");
                let mut len = 0u32;
                if unsafe { WriteFile(h, line.as_ptr(), line.len() as u32, &mut len, std::ptr::null_mut()) } == 0 || len as usize != line.len() {
                    wr_fail += 1;
                }
            }
            let mut last = Instant::now();
            while th.elapsed() < Duration::from_millis(hold) {
                if last.elapsed() >= Duration::from_millis(200) {
                    last = Instant::now();
                    step("WriteFile (hold)");
                    let mut len = 0u32;
                    let t = Instant::now();
                    if unsafe { WriteFile(h, b"?".as_ptr(), 1, &mut len, std::ptr::null_mut()) } == 0 || len == 0 {
                        wr_fail += 1;
                    }
                    wr_max = wr_max.max(ms(t));
                    sent += 1;
                }
                step("ReadFile (hold)");
                let mut len = 0u32;
                if unsafe { ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut len, std::ptr::null_mut()) } == 0 {
                    notes += &format!(" hold-read-error={}", err());
                    break;
                }
                total += len as usize;
            }
            notes += &format!(" | held {} ms: {sent} polls, {total} bytes back", ms(th));
        }
        if end == "noread" {
            // Keep asking but stop listening, so the board's replies pile up unread.
            for _ in 0..15 {
                step("WriteFile (noread)");
                let mut len = 0u32;
                unsafe { WriteFile(h, b"?".as_ptr(), 1, &mut len, std::ptr::null_mut()) };
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        if end == "exit" {
            println!("#{n:02} {style}  status {:?} ms{notes} | leaving WITHOUT closing the port", status);
            std::process::exit(0);
        }

        step("PurgeComm before close");
        let t = Instant::now();
        unsafe { PurgeComm(h, PURGE_RXABORT | PURGE_RXCLEAR | PURGE_TXABORT | PURGE_TXCLEAR) };
        step("CloseHandle");
        unsafe { CloseHandle(h) };
        let t_close = ms(t);
        step("idle");

        let f = |v: Option<u128>| v.map(|v| format!("{v} ms")).unwrap_or_else(|| "NEVER".into());
        println!(
            "#{n:02} {style}  {}  open: create {t_create} get {t_get} set {t_set} dtr {t_dtr} ms | first byte {} | status {} | writes: {wr_fail} failed, {wr_slow} slow, worst {wr_max} ms | reset sent: {reset_sent} | banner: {banner} | close {t_close} ms | dcb was {was:#06x}{notes} | rx \"{}\"",
            if status.is_some() { "OK  " } else { "FAIL" },
            f(first),
            f(status),
            show(&rx)
        );
        status.is_some()
    }

    pub fn main() {
        let a: Vec<String> = std::env::args().collect();
        let port = a.get(1).cloned().unwrap_or_else(|| "COM5".into());
        let cycles: usize = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(8);
        let which = a.get(3).cloned().unwrap_or_else(|| "both".into());
        let gap: u64 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(700);
        if let Some(i) = a.iter().position(|x| x == "--hold") {
            HOLD_MS.store(a.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(0), Ordering::SeqCst);
        }
        if let Some(i) = a.iter().position(|x| x == "--end") {
            *END.lock().unwrap() = a.get(i + 1).cloned().unwrap_or_default();
        }

        // Say where it is stuck instead of hanging silently.
        std::thread::spawn(|| {
            let mut told = 0u64;
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let at = STEP_AT.load(Ordering::SeqCst);
                let name = STEP.lock().unwrap().clone();
                if name == "idle" || name.is_empty() {
                    continue;
                }
                let stuck = now_ms().saturating_sub(at);
                if stuck > 5000 && told != at {
                    told = at;
                    println!("    STUCK for more than 5 s inside {name}");
                }
                if stuck > 30000 {
                    println!("    STILL STUCK inside {name} after 30 s. Giving up.");
                    std::process::exit(2);
                }
            }
        });

        println!("porttest {port}: {cycles} cycles, style {which}, {gap} ms between cycles");
        let (mut ok_old, mut n_old, mut ok_new, mut n_new) = (0, 0, 0, 0);
        for n in 1..=cycles {
            for new_style in [false, true] {
                if (which == "old" && new_style) || (which == "new" && !new_style) {
                    continue;
                }
                let ok = cycle(&port, new_style, n);
                if new_style {
                    n_new += 1;
                    ok_new += ok as usize;
                } else {
                    n_old += 1;
                    ok_old += ok as usize;
                }
                std::thread::sleep(Duration::from_millis(gap));
            }
        }
        println!("RESULT old style: {ok_old}/{n_old} connected. new style: {ok_new}/{n_new} connected.");
    }
}
