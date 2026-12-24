//! Phone pendant: a small web page served on the local network (`pendant_*` commands).
//!
//! Safety rules:
//! - Off until switched on (phone icon in the top bar). It comes back on when RouterCraft starts if
//!   it was on when RouterCraft closed; switched off, it stays off. Paired phones stay paired
//!   either way.
//! - Only answers addresses on the local network (private ranges), never the internet.
//! - A phone must be paired with the 6-digit code shown in RouterCraft. Five wrong codes lock
//!   pairing for a minute. Paired phones carry a random 128-bit token.
//! - A paired phone can read the position and job, jog (taps and holds), pause, resume and
//!   stop. Only while no job is running, it can also zero X/Y/Z, go to work X0 Y0, a stock
//!   corner, a saved spot, the home corner, the bit change spot or a typed work X/Y (all lift Z
//!   first and never lower it), run Probe XYZ / Probe Z / Measure bit / measure-a-changed-bit
//!   with the same settings as the PC, and run the user's own plain G-code macros. It changes
//!   one setting: the jog step and speed, shared with the PC. It cannot start a job, send its
//!   own G-code or change any other setting.
//! - It has only the buttons that fit the machine (Machine setup): no probe buttons without a
//!   touch plate, no measuring without a BitSetter, no trips to the home corner on a machine
//!   that can't home.
//! - A probe starts only after the plate has been held to the bit once and the controller has
//!   seen it (`plate_checked`), as in the PC's question before a probe.
//! - Probe Z from the phone says where a BitZero sits (`sits`: "flat" or "corner"), and the
//!   flat height right by X0 Y0 has to be confirmed (`sure`), like the PC's warning.
//! - The page (pendant.html) is one screen that never scrolls: X Y Z on one line, Go to XY0
//!   and the jog pad, with the step in the middle of the pad; Zero / Go to / Probe / Macros
//!   and the step choices open as menus under the top bar, so STOP is always in reach. While
//!   a job cuts it shows the job with Pause / Resume.
//! - Hold-to-jog has its own dead-man: the phone must say "still held" every ~60 ms, and
//!   after `HOLD_DEADMAN` (200 ms) of silence the jog is stopped. The core's own 300 ms
//!   jog_alive dead-man stays behind it. A dropped Wi-Fi link stops the machine.
//!
//! Everything goes through `Api::call`, so jogs pass the travel guard like any other.

use crate::api::Api;
use crate::setup::{self, Plate};
use serde_json::{json, Value};
use std::io::Read;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

const PAGE: &str = include_str!("pendant.html");
pub const DEFAULT_PORT: u16 = 8096;
/// A held jog from the phone stops after this long without a "still held" beat.
pub const HOLD_DEADMAN: Duration = Duration::from_millis(200);
/// How long a touch of the plate to the bit counts as "the probe works".
const PLATE_SEEN: Duration = Duration::from_secs(300);

#[derive(Default)]
pub struct State {
    running: Option<(u16, Arc<AtomicBool>)>,
    code: String,
    tokens: Vec<String>,
    bad_codes: u32,
    locked_until: Option<Instant>,
    /// The phone's held jog: its sequence number and the last "still held" beat.
    held: Option<(u64, Instant)>,
    /// What the PC's screen knows that the backend doesn't (stock corners, the zero shift for
    /// the stock's corner, the probe settings), sent by the UI with `pendant_context`.
    ctx: Value,
}

pub type Shared = Arc<Mutex<State>>;

fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).map_err(|e| format!("No random numbers from the system: {e}"))?;
    Ok(b)
}

fn new_code() -> Result<String, String> {
    let b = random_bytes::<4>()?;
    Ok(format!("{:06}", u32::from_le_bytes(b) % 1_000_000))
}

fn new_token() -> Result<String, String> {
    Ok(random_bytes::<16>()?.iter().map(|b| format!("{b:02x}")).collect())
}

/// Compare without stopping at the first different byte.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Loopback, private (10/8, 172.16/12, 192.168/16) and link-local addresses only.
pub fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_loopback() || v.is_private() || v.is_link_local(),
        IpAddr::V6(v) => match v.to_ipv4_mapped() {
            Some(v4) => is_local(IpAddr::V4(v4)),
            None => v.is_loopback() || (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80,
        },
    }
}

/// This PC's address on the local network (no packet is sent).
fn lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("10.255.255.255:9").ok()?;
    s.local_addr().ok().map(|a| a.ip()).filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
}

fn tokens_file(api: &Api) -> std::path::PathBuf {
    api.data_dir().join("pendant.json")
}

/// What is kept between runs: the paired phones, and whether the pendant is on (and its port),
/// so it comes back on the next time RouterCraft starts.
fn save(api: &Api, s: &State) {
    let port = s.running.as_ref().map(|r| r.0);
    let _ = crate::files::save_private(&tokens_file(api), json!({ "tokens": s.tokens, "on": port.is_some(), "port": port }).to_string());
}

fn saved_tokens(api: &Api) -> Vec<String> {
    api.read_data("pendant.json").and_then(|v| v.get("tokens").cloned()).and_then(|t| serde_json::from_value(t).ok()).unwrap_or_default()
}

/// Called once when RouterCraft starts: the pendant comes back on if it was on at the last close.
/// A port that can't be opened (another RouterCraft has it) leaves it off, with the choice kept.
pub fn autostart(api: &Api) {
    let Some(v) = api.read_data("pendant.json") else { return };
    if v.get("on").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let mut a = json!({ "on": true });
    if let Some(p) = v.get("port").and_then(Value::as_u64) {
        a["port"] = json!(p);
    }
    let _ = api.call("pendant_enable", &a);
}

fn status(sh: &Shared) -> Value {
    let s = sh.lock().unwrap();
    let port = s.running.as_ref().map(|r| r.0);
    let url = port.map(|p| format!("http://{}:{p}", lan_ip().map(|i| i.to_string()).unwrap_or_else(|| "this-pc".into())));
    // A QR code of the address with the pairing code in it: scan it and the phone pairs itself.
    // The code is still good for one phone only and changes after each pairing.
    let qr = url.as_ref().and_then(|u| {
        let code = qrcode::QrCode::new(format!("{u}/?code={}", s.code).as_bytes()).ok()?;
        Some(code.render::<qrcode::render::svg::Color>().min_dimensions(220, 220).quiet_zone(true).build())
    });
    json!({ "on": port.is_some(), "port": port, "url": url, "code": if port.is_some() { Some(&s.code) } else { None }, "paired": s.tokens.len(), "qr": qr })
}

fn stop(sh: &Shared) {
    if let Some((_, flag)) = sh.lock().unwrap().running.take() {
        flag.store(true, Ordering::SeqCst);
    }
}

pub fn call(api: &Api, me: &Weak<Api>, sh: &Shared, cmd: &str, a: &Value) -> Result<Value, String> {
    match cmd {
        "pendant_status" => Ok(status(sh)),
        "pendant_enable" => {
            let on = a.get("on").and_then(Value::as_bool).unwrap_or(false);
            let want = a.get("port").and_then(Value::as_u64).map(|p| p as u16).filter(|p| *p >= 1024);
            // Asked to be on while it already is (the start-up flag after it came back on by
            // itself, or a second click): leave it running. Stopping and reopening the same
            // port at once used to fail with "address in use" and left it off.
            let was = sh.lock().unwrap().running.as_ref().map(|r| r.0);
            if on && was.is_some() && want.map_or(true, |p| Some(p) == was) {
                return Ok(status(sh));
            }
            stop(sh);
            // The paired phones live in pendant.json: read them before it is written again.
            if sh.lock().unwrap().tokens.is_empty() {
                sh.lock().unwrap().tokens = saved_tokens(api);
            }
            if on {
                let port = want.unwrap_or(DEFAULT_PORT);
                // A server that was stopped a moment ago takes a moment to let go of its port.
                let mut tries = if was.is_some() { 15 } else { 0 };
                let server = loop {
                    match tiny_http::Server::http(("0.0.0.0", port)) {
                        Ok(s) => break s,
                        Err(_) if tries > 0 => {
                            tries -= 1;
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        // Nothing is saved here, so a choice of "on" is kept for the next start.
                        Err(e) => return Err(format!("Couldn't open port {port} for the pendant: {e}")),
                    }
                };
                let port = server.server_addr().to_ip().map(|a| a.port()).unwrap_or(port);
                let flag = Arc::new(AtomicBool::new(false));
                {
                    let mut s = sh.lock().unwrap();
                    s.code = new_code()?;
                    s.bad_codes = 0;
                    s.locked_until = None;
                    s.tokens = saved_tokens(api);
                    s.running = Some((port, flag.clone()));
                }
                let (me2, sh3, flag2) = (me.clone(), sh.clone(), flag.clone());
                let (me, sh2) = (me.clone(), sh.clone());
                std::thread::Builder::new()
                    .name("gantry-pendant".into())
                    .spawn(move || serve(server, me, sh2, flag))
                    .map_err(|e| e.to_string())?;
                std::thread::Builder::new()
                    .name("gantry-pendant-deadman".into())
                    .spawn(move || deadman(me2, sh3, flag2))
                    .map_err(|e| e.to_string())?;
            }
            save(api, &sh.lock().unwrap());
            Ok(status(sh))
        }
        "pendant_context" => {
            sh.lock().unwrap().ctx = a.clone();
            Ok(Value::Null)
        }
        "pendant_forget" => {
            let mut s = sh.lock().unwrap();
            s.tokens.clear();
            s.code = new_code()?;
            save(api, &s);
            drop(s);
            Ok(status(sh))
        }
        _ => Err(format!("unknown command '{cmd}'")),
    }
}

/// Stops the phone's held jog when its "still held" beats stop arriving.
fn deadman(me: Weak<Api>, sh: Shared, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) && me.strong_count() > 0 {
        std::thread::sleep(Duration::from_millis(20));
        let expired = {
            let mut s = sh.lock().unwrap();
            match s.held {
                Some((seq, beat)) if beat.elapsed() > HOLD_DEADMAN => {
                    s.held = None;
                    Some(seq)
                }
                _ => None,
            }
        };
        if let Some(seq) = expired {
            let Some(api) = me.upgrade() else { break };
            let _ = api.call("jog_stop", &json!({ "seq": seq, "from": "pendant" }));
        }
    }
    // Pendant switched off: never leave a held jog behind.
    let held = sh.lock().unwrap().held.take();
    if let (Some((seq, _)), Some(api)) = (held, me.upgrade()) {
        let _ = api.call("jog_stop", &json!({ "seq": seq, "from": "pendant" }));
    }
}

/// Requests that may wait on the network at once (the page being fetched, a body still coming).
const PLACES: usize = 12;

/// What a request asks for, when it came whole: the page sends its JSON in a header, so there
/// is no body to wait for. A phone that loses Wi-Fi halfway through can't hold anything up.
const ASK: &str = "X-RouterCraft";

struct Place(Arc<AtomicUsize>);
impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn serve(server: tiny_http::Server, me: Weak<Api>, sh: Shared, stop: Arc<AtomicBool>) {
    // Paired phones are answered in order on a thread of their own; STOP doesn't queue behind
    // whatever they asked before. Everything that can be slow gets its own thread.
    let (tx, rx) = std::sync::mpsc::channel::<(tiny_http::Request, Option<Value>)>();
    let (me2, sh2) = (me.clone(), sh.clone());
    let queue = std::thread::Builder::new().name("gantry-pendant-queue".into()).spawn(move || {
        for (rq, ask) in rx {
            let Some(api) = me2.upgrade() else { break };
            let _ = answer(&api, &sh2, rq, ask);
        }
    });
    if queue.is_err() {
        return;
    }
    let busy = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::SeqCst) {
        let rq = match server.recv_timeout(Duration::from_millis(200)) {
            Ok(Some(rq)) => rq,
            // RouterCraft itself is gone: close the port instead of holding it with nothing behind it.
            Ok(None) if me.strong_count() == 0 => break,
            Ok(None) => continue,
            Err(_) => break,
        };
        let Some(api) = me.upgrade() else { break };
        let ask = header(&rq, ASK).and_then(|h| serde_json::from_str::<Value>(&unescape(&h)).ok());
        let paired = auth_of(&rq).is_some_and(|t| known(&sh, &t));
        let urgent = ask.as_ref().and_then(|a| a.get("cmd")).and_then(Value::as_str).is_some_and(|c| matches!(c, "job_stop" | "jog_stop" | "job_pause"));
        if paired && urgent {
            let _ = answer(&api, &sh, rq, ask);
        } else if paired && (ask.is_some() || rq.url() == "/api/state") {
            let _ = tx.send((rq, ask));
        } else if busy.fetch_add(1, Ordering::SeqCst) < PLACES {
            let (place, sh) = (Place(busy.clone()), sh.clone());
            let _ = std::thread::Builder::new().name("gantry-pendant-page".into()).spawn(move || {
                let _place = place;
                let _ = answer(&api, &sh, rq, ask);
            });
        } else {
            drop(Place(busy.clone()));
            let _ = rq.respond(make(503, err(503, "Too many requests at once. Try again.").1, "application/json"));
        }
    }
}

fn answer(api: &Arc<Api>, sh: &Shared, rq: tiny_http::Request, ask: Option<Value>) -> std::io::Result<()> {
    let (code, body, ctype) = handle(api, sh, rq.method().as_str(), rq.url(), rq.remote_addr().copied(), auth_of(&rq));
    respond(rq, code, body, ctype, ask)
}

fn header(rq: &tiny_http::Request, name: &'static str) -> Option<String> {
    rq.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str().to_string())
}

/// Undo the page's `encodeURIComponent` (a header can only hold plain letters).
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|c| (*c as char).to_digit(16));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn auth_of(rq: &tiny_http::Request) -> Option<String> {
    header(rq, "Authorization").and_then(|v| v.strip_prefix("Bearer ").map(|s| s.trim().to_string()))
}

/// Is this the key of a paired phone?
fn known(sh: &Shared, token: &str) -> bool {
    sh.lock().unwrap().tokens.iter().any(|k| same(k, token))
}

fn respond(mut rq: tiny_http::Request, code: u16, body: Body, ctype: &'static str, ask: Option<Value>) -> std::io::Result<()> {
    // Bodies are tiny JSON objects; anything bigger is refused unread.
    let text = match body {
        Body::Ready(t) => t,
        Body::NeedsJson(f) => {
            let parsed = ask.or_else(|| {
                let mut buf = String::new();
                let ok = rq.body_length().unwrap_or(0) <= 4096 && rq.as_reader().take(4097).read_to_string(&mut buf).is_ok() && buf.len() <= 4096;
                if ok { serde_json::from_str::<Value>(&buf).ok() } else { None }
            });
            let (c, t) = f(parsed);
            return rq.respond(make(c, t, "application/json"));
        }
    };
    rq.respond(make(code, text, ctype))
}

fn make(code: u16, text: String, ctype: &'static str) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    let h = |k: &str, v: &str| tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap();
    tiny_http::Response::from_string(text)
        .with_status_code(code)
        .with_header(h("Content-Type", ctype))
        .with_header(h("Cache-Control", "no-store"))
        .with_header(h("X-Content-Type-Options", "nosniff"))
        .with_header(h("Content-Security-Policy", "default-src 'self' 'unsafe-inline'; frame-ancestors 'none'"))
}

enum Body {
    Ready(String),
    NeedsJson(Box<dyn FnOnce(Option<Value>) -> (u16, String)>),
}

fn err(code: u16, msg: &str) -> (u16, String) {
    (code, json!({ "error": msg }).to_string())
}

fn handle(api: &Arc<Api>, sh: &Shared, method: &str, url: &str, peer: Option<SocketAddr>, auth: Option<String>) -> (u16, Body, &'static str) {
    const J: &str = "application/json";
    let fail = |c: u16, m: &str| (c, Body::Ready(err(c, m).1), J);
    if !peer.map(|p| is_local(p.ip())).unwrap_or(false) {
        return fail(403, "The pendant only answers the local network.");
    }
    let path = url.split('?').next().unwrap_or("");
    let authed = auth.is_some_and(|t| known(sh, &t));
    match (method, path) {
        ("GET", "/") => (200, Body::Ready(PAGE.to_string()), "text/html; charset=utf-8"),
        ("POST", "/api/pair") => {
            let (api, sh) = (api.clone(), sh.clone());
            (0, Body::NeedsJson(Box::new(move |v| pair(&api, &sh, v))), J)
        }
        ("GET", "/api/state") if authed => {
            let st = api.state();
            let connected = st.get("connection").and_then(|c| c.get("state")).and_then(Value::as_str) == Some("connected");
            let ctx = sh.lock().unwrap().ctx.clone();
            let prefs = api.prefs();
            let snap = api.machine().snapshot();
            let check = setup::probe_check(&prefs).then(|| json!({ "closed": snap.pins.contains('P'), "seen": plate_seen(&snap) }));
            let out = json!({
                "connected": connected,
                "status": st.get("status"),
                "job": st.get("job"),
                "homed": snap.homed,
                // What the machine has, so the page shows only the buttons that fit it.
                "canHome": !snap.no_home,
                "plate": match setup::plate(&prefs) { Plate::BitZero => "bitzero", Plate::Flat => "flat", Plate::None => "none" },
                "bitsetter": setup::has_bitsetter(&prefs) && !snap.no_home,
                // The plate has to touch the bit once before a probe. null: that is turned off.
                "check": check,
                "ui": ui_prefs(api),
                "macros": macro_names(api),
                "points": ctx.get("points").cloned().unwrap_or(json!([])),
                "shift": ctx.get("shift").cloned().unwrap_or(Value::Null),
                "blocked": ctx.get("blocked").cloned().unwrap_or(Value::Null),
                "now": crate::late::now_ms(),
            });
            (200, Body::Ready(out.to_string()), J)
        }
        ("POST", "/api/cmd") if authed => {
            let (api, sh) = (api.clone(), sh.clone());
            (0, Body::NeedsJson(Box::new(move |v| command(&api, &sh, v))), J)
        }
        (_, "/api/state") | (_, "/api/cmd") => fail(401, "This phone isn't paired."),
        _ => fail(404, "Not found."),
    }
}

fn pair(api: &Api, sh: &Shared, body: Option<Value>) -> (u16, String) {
    let mut s = sh.lock().unwrap();
    if let Some(t) = s.locked_until {
        if t > Instant::now() {
            return err(429, "Too many wrong codes. Wait a minute and try again.");
        }
        s.locked_until = None;
    }
    let given = body.as_ref().and_then(|b| b.get("code")).and_then(Value::as_str).unwrap_or("");
    if s.code.is_empty() || !same(given, &s.code) {
        s.bad_codes += 1;
        if s.bad_codes >= 5 {
            s.bad_codes = 0;
            s.locked_until = Some(Instant::now() + Duration::from_secs(60));
            // A fresh code, so the guesses so far are worth nothing.
            if let Ok(c) = new_code() {
                s.code = c;
            }
        }
        return err(403, "Wrong code.");
    }
    let Ok(token) = new_token() else { return err(500, "Couldn't make a pairing key.") };
    s.bad_codes = 0;
    s.tokens.push(token.clone());
    if s.tokens.len() > 8 {
        s.tokens.remove(0);
    }
    // Each code pairs one phone.
    if let Ok(c) = new_code() {
        s.code = c;
    }
    save(api, &s);
    (200, json!({ "token": token }).to_string())
}

/// The only things a phone may do.
fn command(api: &Api, sh: &Shared, body: Option<Value>) -> (u16, String) {
    let Some(b) = body else { return err(400, "Bad request.") };
    let cmd = b.get("cmd").and_then(Value::as_str).unwrap_or("");
    let a = b.get("args").cloned().unwrap_or(json!({}));
    if let Err(e) = crate::late::check(cmd, &a, b.get("now")) {
        return err(409, &e);
    }
    let r = match cmd {
        "jog" => {
            // Single steps only, small and slow enough to watch.
            let lim = |k: &str, max: f64| a.get(k).and_then(Value::as_f64).filter(|v| v.is_finite()).map(|v| v.clamp(-max, max));
            let feed = a.get("feed").and_then(Value::as_f64).unwrap_or(1000.0).clamp(50.0, 5000.0);
            let mut args = json!({ "feed": feed, "continuous": false });
            // Z taps stop at 13 mm (the PC's biggest Z step is 0.5 in / 10 mm).
            for (k, max) in [("x", 51.0), ("y", 51.0), ("z", 13.0)] {
                if let Some(v) = lim(k, max) {
                    args[k] = json!(v);
                }
            }
            api.call("jog", &args)
        }
        "jog_hold" => {
            // Held jog toward the end of travel along one axis (direction only, from the sign).
            let Some(seq) = a.get("seq").and_then(Value::as_u64) else { return err(400, "Bad request.") };
            let dir = |k: &str| a.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && *v != 0.0).map(f64::signum);
            let feed = a.get("feed").and_then(Value::as_f64).unwrap_or(1000.0).clamp(50.0, 5000.0);
            let mut args = json!({ "feed": feed, "continuous": true, "seq": seq, "from": "pendant" });
            let mut any = false;
            for k in ["x", "y", "z"] {
                if let Some(v) = dir(k) {
                    args[k] = json!(v);
                    any = true;
                }
            }
            if !any {
                return err(400, "Bad request.");
            }
            sh.lock().unwrap().held = Some((seq, Instant::now()));
            let r = api.call("jog", &args);
            let mut s = sh.lock().unwrap();
            match (&r, s.held.as_mut()) {
                (Err(_), _) => s.held = None,
                // The beat clock starts when the phone hears back, not while the call was out.
                (Ok(_), Some((h, beat))) if *h == seq => *beat = Instant::now(),
                _ => {}
            }
            drop(s);
            r
        }
        "jog_alive" => {
            let seq = a.get("seq").and_then(Value::as_u64);
            let mut s = sh.lock().unwrap();
            match (s.held.as_mut(), seq) {
                (Some((h, beat)), Some(q)) if *h == q => *beat = Instant::now(),
                // Not held any more (the dead-man already stopped it): tell the phone.
                _ => return err(409, "Jog stopped."),
            }
            drop(s);
            api.call("jog_alive", &json!({ "seq": seq }))
        }
        "jog_stop" => {
            let seq = a.get("seq").and_then(Value::as_u64);
            sh.lock().unwrap().held = None;
            api.call("jog_stop", &match seq { Some(q) => json!({ "seq": q, "from": "pendant" }), None => json!({}) })
        }
        // Measuring a bit from the phone at a bit change: the first press ends that move only.
        "job_stop" => api.call(cmd, &json!({ "moves_first": true })),
        "job_pause" | "job_resume" => api.call(cmd, &json!({})),
        "jog_sel" => return jog_sel(api, &a),
        _ => {
            return match moves(api, sh, cmd, &a) {
                Some(Ok(())) => (200, "{}".into()),
                Some(Err(e)) => err(409, &e),
                None => err(403, "The pendant can't do that."),
            }
        }
    };
    match r {
        Ok(_) => (200, "{}".into()),
        Err(e) => err(409, &e),
    }
}

// ----- positioning, zeroing, probing and macros from the phone -------------------------------

/// The parts of the PC's preferences the phone shows: units, jog steps/speeds, saved spots.
fn ui_prefs(api: &Api) -> Value {
    let p = api.prefs();
    let units = if p.get("units").and_then(Value::as_str) == Some("in") { "in" } else { "mm" };
    let presets = p.get("jogPresets").and_then(|j| j.get(units)).cloned().filter(Value::is_object).unwrap_or_else(|| default_presets(units));
    let sel = p.get("jogSel").and_then(|j| j.get(units)).cloned().filter(Value::is_object).unwrap_or_else(|| default_sel(units));
    let spots: Vec<Value> = p
        .get("spots")
        .and_then(Value::as_array)
        .map(|a| a.iter().enumerate().filter(|(_, s)| s.is_object()).map(|(i, s)| json!({ "i": i, "name": s.get("name") })).collect())
        .unwrap_or_default();
    json!({ "units": units, "presets": presets, "sel": sel, "spots": spots })
}

/// Same defaults as the desktop's prefs.ts.
fn default_presets(units: &str) -> Value {
    if units == "in" {
        json!({ "xy": [0.001, 0.01, 0.1, 0.5, 2], "z": [0.001, 0.005, 0.04, 0.2, 0.5], "feeds": [20, 40, 120, 240] })
    } else {
        json!({ "xy": [0.1, 1, 5, 10, 50], "z": [0.05, 0.1, 1, 5, 10], "feeds": [500, 1000, 3000, 6000] })
    }
}

fn default_sel(units: &str) -> Value {
    if units == "in" { json!({ "xy": 0.5, "z": 0.04, "feed": 120 }) } else { json!({ "xy": 10, "z": 1, "feed": 3000 }) }
}

/// The user's macros the phone can run: plain G-code only (gSender-only syntax is refused).
fn macro_names(api: &Api) -> Vec<String> {
    api.macros()
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|m| crate::macros::check_plain(m.get("gcode").and_then(Value::as_str).unwrap_or("")).is_ok())
                .filter_map(|m| m.get("name").and_then(Value::as_str).map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Change the jog step or speed. Shared with the PC: written to prefs.json and pushed to the UI.
/// Steps must be one of the PC's step sizes; the speed must be one of its presets.
fn jog_sel(api: &Api, a: &Value) -> (u16, String) {
    let ui = ui_prefs(api);
    let units = ui["units"].as_str().unwrap_or("mm").to_string();
    let mut sel = ui["sel"].clone();
    let listed = |k: &str, v: f64| ui["presets"][k].as_array().map(|l| l.iter().any(|x| x.as_f64().map(|x| (x - v).abs() < 1e-9).unwrap_or(false))).unwrap_or(false);
    for (k, list) in [("xy", "xy"), ("z", "z"), ("feed", "feeds")] {
        if let Some(v) = a.get(k).and_then(Value::as_f64) {
            if !listed(list, v) {
                return err(400, "That isn't one of the step sizes or speeds set on the PC.");
            }
            sel[k] = json!(v);
        }
    }
    let p = api.patch_prefs(|p| {
        if !p.get("jogSel").map(Value::is_object).unwrap_or(false) {
            p["jogSel"] = json!({ "mm": default_sel("mm"), "in": default_sel("in") });
        }
        p["jogSel"][&units] = sel;
    });
    let all = match p {
        Ok(p) => p["jogSel"].clone(),
        Err(e) => return err(500, &e),
    };
    api.emit(crate::events::Event::Prefs { patch: json!({ "jogSel": all }), from: None });
    (200, "{}".into())
}

/// Machine Idle and no job running. `tool_change` lets probing and bit measuring through while
/// a job waits at a bit change, like the PC's Macros panel.
fn ready(api: &Api, tool_change_ok: bool) -> Result<(), String> {
    let s = api.call("snapshot", &json!({}))?;
    if s.get("connected").and_then(Value::as_bool) != Some(true) {
        return Err("RouterCraft isn't connected to the machine.".into());
    }
    let job = s.get("job_state").and_then(Value::as_str).unwrap_or("none");
    let active = matches!(job, "running" | "paused" | "hold" | "tool_change" | "error_paused");
    if active && !(tool_change_ok && job == "tool_change") {
        return Err("Not while a job is running.".into());
    }
    let st = s.get("state").and_then(Value::as_str).unwrap_or("");
    if st.split(':').next() != Some("Idle") {
        return Err(format!("The machine must be Idle (it is {st})."));
    }
    Ok(())
}

fn plate_seen(snap: &crate::machine::Snapshot) -> bool {
    snap.probe_seen.is_some_and(|t| t.elapsed() < PLATE_SEEN)
}

/// With the clip off or a wire broken, a probe drives the bit on into the plate. So the plate has
/// to touch the bit once first, by hand, and the controller has to notice. The PC asks for the
/// same before its probes.
fn plate_checked(api: &Api) -> Result<(), String> {
    api.probe_open()?;
    if setup::probe_check(&api.prefs()) && !plate_seen(&api.machine().snapshot()) {
        return Err("First hold the plate to the bit for a second, so RouterCraft can see that the probe works. If nothing happens, look at the clip and the wire. (Some controllers don't report the probe. Then turn the check off on the computer: Settings, Machine tab.)".into());
    }
    Ok(())
}

fn num(a: &Value, k: &str) -> Option<f64> {
    a.get(k).and_then(Value::as_f64).filter(|v| v.is_finite())
}

/// Tell the PC what the phone just did, so nothing moves without a word on its screen.
fn note(api: &Api, what: &str) {
    api.emit(crate::events::toast("info", format!("Phone pendant: {what}")));
}

/// Probe settings: the ones the PC sent (same values its own buttons use), else from prefs.
fn probe_inputs(api: &Api, ctx: &Value, id: &str) -> Value {
    if let Some(v) = ctx.get("probe").and_then(|p| p.get(id)).filter(|v| v.is_object()) {
        return v.clone();
    }
    let p = api.prefs();
    let mut v = p.get("toolInputs").and_then(|t| t.get(id)).cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
    let [flat, corner] = setup::plate_heights(&p);
    if id == "probe_z" {
        v["plate_mm"] = json!(flat);
        v["corner_mm"] = json!(corner);
    } else {
        v["plate_mm"] = json!(corner);
    }
    v
}

fn lines_of(r: &Value) -> Vec<String> {
    r.get("gcode").and_then(Value::as_str).unwrap_or("").lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
}

/// Positioning, zeroing, probing and macros. `None` = not a command the phone has.
fn moves(api: &Api, sh: &Shared, cmd: &str, a: &Value) -> Option<Result<(), String>> {
    let ctx = sh.lock().unwrap().ctx.clone();
    let run = |label: &str, f: &dyn Fn() -> Result<Value, String>| -> Result<(), String> {
        f()?;
        note(api, label);
        Ok(())
    };
    let r = match cmd {
        "goto_zero" => ready(api, false).and_then(|_| run("go to X0 Y0", &|| api.call("goto_zero", &json!({ "axes": "XY" })))),
        "goto_xy" => ready(api, false).and_then(|_| {
            let (Some(x), Some(y)) = (num(a, "x"), num(a, "y")) else { return Err("Give X and Y.".into()) };
            run(&format!("go to X{x:.2} Y{y:.2} mm"), &|| api.call("move_xy", &json!({ "x": x, "y": y })))
        }),
        "goto_point" => ready(api, false).and_then(|_| {
            let id = a.get("id").and_then(Value::as_str).unwrap_or("");
            let pt = ctx.get("points").and_then(Value::as_array).and_then(|l| l.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id)).cloned());
            let Some(pt) = pt else { return Err("The PC doesn't know the stock size. Set it under Stock in the Job tab.".into()) };
            let (Some(x), Some(y)) = (num(&pt, "x"), num(&pt, "y")) else { return Err("Bad stock point.".into()) };
            let label = pt.get("label").and_then(Value::as_str).unwrap_or("stock point").to_lowercase();
            run(&format!("go to {label}"), &|| api.call("move_xy", &json!({ "x": x, "y": y })))
        }),
        "goto_spot" => ready(api, false).and_then(|_| {
            let i = a.get("i").and_then(Value::as_u64).unwrap_or(99) as usize;
            let spot = api.prefs().get("spots").and_then(|s| s.get(i)).cloned().filter(Value::is_object);
            let Some(spot) = spot else { return Err("No spot saved there.".into()) };
            let (Some(x), Some(y)) = (num(&spot, "x"), num(&spot, "y")) else { return Err("Bad spot.".into()) };
            let name = spot.get("name").and_then(Value::as_str).unwrap_or("spot").to_string();
            run(&format!("go to {name}"), &|| api.call("move_machine_xy", &json!({ "x": x, "y": y, "label": format!("Go to {name}") })))
        }),
        "goto_home" => ready(api, false).and_then(|_| run("go to the home corner", &|| api.call("move_machine_xy", &json!({ "home": true, "label": "Go to home corner" })))),
        "goto_front" => ready(api, true).and_then(|_| run("bit change position", &|| api.call("move_machine_xy", &json!({ "front": true, "label": "Bit change position" })))),
        "zero" => ready(api, false).and_then(|_| {
            let axes = a.get("axes").and_then(Value::as_str).unwrap_or("").to_uppercase();
            if axes.is_empty() || !axes.chars().all(|c| "XYZ".contains(c)) {
                return Err("Bad axes.".into());
            }
            let xy = axes.contains('X') || axes.contains('Y');
            if xy {
                if let Some(b) = ctx.get("blocked").and_then(Value::as_str) {
                    return Err(format!("Zero X/Y is off: {b}"));
                }
            }
            // Zeroing on a stock corner that isn't the job's X0 Y0: that corner gets the job's X/Y.
            let sx = ctx.get("shift").and_then(|s| num(s, "x")).unwrap_or(0.0);
            let sy = ctx.get("shift").and_then(|s| num(s, "y")).unwrap_or(0.0);
            run(&format!("zero {axes}"), &|| api.call("set_zero", &json!({ "axes": axes, "value": { "x": sx, "y": sy, "z": 0.0 } })))
        }),
        "probe_xyz" => ready(api, true).and_then(|_| plate_checked(api)).and_then(|_| {
            if let Some(b) = ctx.get("blocked").and_then(Value::as_str) {
                return Err(format!("Probe XYZ is off: {b}"));
            }
            let mut inputs = probe_inputs(api, &ctx, "probe_xyz");
            inputs["go"] = json!(true);
            run("Probe XYZ", &|| api.call("tool_run", &json!({ "id": "probe_xyz", "inputs": inputs })))
        }),
        "probe_z" => ready(api, true).and_then(|_| plate_checked(api)).and_then(|_| {
            // The phone's two Probe Z buttons say where the plate sits. (A page that doesn't say
            // gets the PC's last choice, as before.)
            let mut inputs = probe_inputs(api, &ctx, "probe_z");
            match a.get("sits").and_then(Value::as_str) {
                Some("flat") => inputs["sits"] = json!("flat on top"),
                Some("corner") => inputs["sits"] = json!("hooked on a corner"),
                _ => {}
            }
            let said = a.get("sits").is_some();
            let r = api.call("tool_run", &json!({ "id": "probe_z", "inputs": inputs }))?;
            // The flat height with the BitZero still hooked on the corner makes every cut too deep.
            // The PC shows this warning in its confirm box; the phone has to be told "yes, flat"
            // once more.
            let warned = r.get("warnings").and_then(Value::as_array).map(|w| !w.is_empty()).unwrap_or(false);
            if said && warned && a.get("sure").and_then(Value::as_bool) != Some(true) {
                return Err("Near X0 Y0: if the plate is hooked on the corner, use \"plate on a corner\". To probe flat anyway, hold \"flat on top\" again.".into());
            }
            let lines = lines_of(&r);
            if lines.is_empty() {
                return Err("No probe moves.".into());
            }
            run("Probe Z", &|| api.call("send_lines", &json!({ "lines": lines, "label": "Z probe" })))
        }),
        "measure_bit" => ready(api, true).and_then(|_| {
            let mode = if a.get("mode").and_then(Value::as_str) == Some("shift") { "shift" } else { "reference" };
            let r = api.call("tool_run", &json!({ "id": "bitsetter_measure", "inputs": { "mode": mode } }))?;
            let lines = lines_of(&r);
            if lines.is_empty() {
                return Err("No BitSetter moves.".into());
            }
            run(if mode == "shift" { "measure the new bit" } else { "Measure bit" }, &|| api.call("send_lines", &json!({ "lines": lines, "label": "Measure bit" })))
        }),
        "macro" => ready(api, false).and_then(|_| {
            let name = a.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            if !macro_names(api).contains(&name) {
                return Err("No such macro.".into());
            }
            run(&format!("macro {name}"), &|| api.call("macro_run", &json!({ "name": name })))
        }),
        _ => return None,
    };
    Some(r)
}
