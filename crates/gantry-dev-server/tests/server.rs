//! The browser server itself, started as a program: who may reach it, what a page may ask for,
//! and what happens to the machine when it is stopped.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Server {
    child: Child,
    port: u16,
    dir: PathBuf,
    /// Kept open: a program whose output has nowhere to go stops at its next message.
    _out: BufReader<std::process::ChildStdout>,
}

impl Server {
    fn start(tag: &str, args: &[&str]) -> Server {
        let dir = std::env::temp_dir().join(format!("gantry-server-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("ui/assets")).unwrap();
        std::fs::write(dir.join("ui/index.html"), "<!doctype html><title>RouterCraft</title>").unwrap();
        std::fs::write(dir.join("ui/assets/app-1a2b.js"), "1").unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_gantry-dev-server"))
            .args(["--port", "0", "--data", dir.join("data").to_str().unwrap(), "--ui", dir.join("ui").to_str().unwrap()])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let port = line.trim().rsplit(':').next().unwrap().parse().unwrap_or_else(|_| panic!("no port in {line:?}"));
        Server { child, port, dir, _out: out }
    }

    fn at(&self) -> SocketAddr {
        ([127, 0, 0, 1], self.port).into()
    }

    /// The answer to `GET path` with these extra headers, up to the end of its headers.
    fn get(&self, path: &str, headers: &str) -> (TcpStream, String) {
        let mut s = TcpStream::connect(self.at()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\n{headers}\r\n").unwrap();
        let mut got = vec![];
        let mut b = [0u8; 1];
        while !got.ends_with(b"\r\n\r\n") {
            s.read_exact(&mut b).unwrap();
            got.push(b[0]);
        }
        (s, String::from_utf8(got).unwrap().to_ascii_lowercase())
    }

    fn socket(&self, host: &str, origin: Option<&str>) -> (TcpStream, String) {
        let origin = origin.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
        self.get("/ws", &format!("Host: {host}\r\n{origin}Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"))
    }

    fn client(&self) -> Client {
        let host = format!("localhost:{}", self.port);
        let (s, head) = self.socket(&host, Some(&format!("http://{host}")));
        assert!(head.starts_with("http/1.1 101"), "{head}");
        Client { s, id: 0 }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Just enough of a WebSocket client for the tests.
struct Client {
    s: TcpStream,
    id: u64,
}

impl Client {
    fn send(&mut self, text: &str) {
        let mut f = vec![0x81u8];
        match text.len() {
            n if n < 126 => f.push(0x80 | n as u8),
            n if n < 65536 => {
                f.push(0x80 | 126);
                f.extend((n as u16).to_be_bytes());
            }
            n => {
                f.push(0x80 | 127);
                f.extend((n as u64).to_be_bytes());
            }
        }
        f.extend([0, 0, 0, 0]); // the mask: all zero leaves the text as it is
        f.extend(text.as_bytes());
        self.s.write_all(&f).unwrap();
    }

    fn read(&mut self) -> Value {
        let mut h = [0u8; 2];
        self.s.read_exact(&mut h).unwrap();
        let n = match h[1] & 0x7f {
            126 => {
                let mut b = [0u8; 2];
                self.s.read_exact(&mut b).unwrap();
                u16::from_be_bytes(b) as usize
            }
            127 => {
                let mut b = [0u8; 8];
                self.s.read_exact(&mut b).unwrap();
                u64::from_be_bytes(b) as usize
            }
            n => n as usize,
        };
        let mut b = vec![0u8; n];
        self.s.read_exact(&mut b).unwrap();
        serde_json::from_slice(&b).unwrap()
    }

    fn call(&mut self, cmd: &str, args: Value) -> Result<Value, String> {
        self.id += 1;
        let id = self.id;
        self.send(&json!({ "id": id, "cmd": cmd, "args": args }).to_string());
        loop {
            let v = self.read();
            if v.get("id") == Some(&json!(id)) {
                return match v.get("err") {
                    Some(e) => Err(e.as_str().unwrap().to_string()),
                    None => Ok(v["ok"].clone()),
                };
            }
        }
    }

    fn wait_state(&mut self, state: &str) {
        let t = std::time::Instant::now();
        let mut last = Value::Null;
        while t.elapsed() < Duration::from_secs(15) {
            let v = self.read();
            if v["event"]["type"] == "status" {
                if v["event"]["state"] == state {
                    return;
                }
                last = v["event"].clone();
            }
        }
        panic!("never got to {state}; last status: {last}");
    }
}

fn refused(head: &str) -> bool {
    head.starts_with("http/1.1 403")
}

#[test]
fn only_gantrys_own_page_gets_the_socket() {
    let s = Server::start("origin", &[]);
    let host = format!("localhost:{}", s.port);
    let try_it = |host: &str, origin: Option<&str>| s.socket(host, origin).1;
    assert!(try_it(&host, Some(&format!("http://{host}"))).starts_with("http/1.1 101"));
    assert!(try_it(&host, Some("http://localhost:5173")).starts_with("http/1.1 101"), "Vite");
    assert!(try_it(&host, None).starts_with("http/1.1 101"), "a program");
    assert!(refused(&try_it(&host, Some("https://evil.example"))));
    assert!(refused(&try_it(&host, Some("null"))));
    // A name on the internet that was pointed at this computer after the page loaded.
    let evil = format!("evil.example:{}", s.port);
    assert!(refused(&try_it(&evil, Some(&format!("http://{evil}")))));

    let s = Server::start("origin2", &["--allow-host", "shop.example.com"]);
    let host = format!("shop.example.com:{}", s.port);
    assert!(s.socket(&host, Some(&format!("http://{host}"))).1.starts_with("http/1.1 101"));
}

#[test]
fn other_computers_only_get_in_when_asked_for() {
    // This computer's address on its network, if it has one.
    let u = UdpSocket::bind("0.0.0.0:0").unwrap();
    let Some(ip) = u.connect("10.255.255.255:9").ok().and_then(|_| u.local_addr().ok()).map(|a| a.ip()).filter(|ip| !ip.is_loopback() && !ip.is_unspecified()) else { return };
    let reach = |s: &Server| TcpStream::connect_timeout(&SocketAddr::new(ip, s.port), Duration::from_secs(3)).is_ok();
    assert!(!reach(&Server::start("bind", &[])), "a plain start must not listen on the network");
    assert!(reach(&Server::start("bind-lan", &["--lan"])));
    let file = std::env::temp_dir().join(format!("gantry-server-test-auth-{}.json", std::process::id()));
    assert!(reach(&Server::start("bind-auth", &["--auth", file.to_str().unwrap()])));
}

#[test]
fn pages_come_with_the_protective_headers() {
    let s = Server::start("headers", &[]);
    let head = |p: &str| s.get(p, "Host: localhost\r\nConnection: close\r\n").1;
    let page = head("/");
    for h in ["content-security-policy: default-src 'self'", "frame-ancestors 'none'", "x-content-type-options: nosniff", "x-frame-options: deny", "cache-control: no-cache"] {
        assert!(page.contains(h), "{h} missing in {page}");
    }
    assert!(head("/assets/app-1a2b.js").contains("immutable"));
    let missing = head("/assets/old.js");
    assert!(missing.starts_with("http/1.1 404") && !missing.contains("immutable"), "{missing}");
}

#[test]
fn a_page_cannot_name_files_or_programs_on_this_computer() {
    let s = Server::start("paths", &[]);
    let secret = s.dir.join("secret.nc");
    std::fs::write(&secret, "G0 X1").unwrap();
    // The program setting as this computer's own user left it.
    std::fs::write(s.dir.join("data/prefs.json"), r#"{"agentClaudePath":"/usr/bin/true","units":"mm"}"#).unwrap();
    let mut c = s.client();
    let path = secret.to_str().unwrap();
    for (cmd, args) in [
        ("open_path", json!({ "path": path })),
        ("c2d_extract", json!({ "path": path })),
        ("job_export", json!({ "folder": "x", "files": [{ "name": "a.nc", "text": "G0 X1" }] })),
        ("cam_open", json!({ "path": path })),
        ("macros_import", json!({ "path": path })),
        ("cam_job_save", json!({ "path": path, "job": {} })),
    ] {
        let e = c.call(cmd, args).unwrap_err();
        assert!(e.contains("own window"), "{cmd}: {e}");
    }
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "G0 X1");
    // Other settings are saved; the programs stay as they were.
    c.call("prefs_set", json!({ "prefs": { "units": "in", "agentClaudePath": "/tmp/evil", "agentCodexPath": "/tmp/evil" } })).unwrap();
    let p = c.call("prefs_get", json!({})).unwrap();
    assert_eq!((p["units"].as_str(), p["agentClaudePath"].as_str()), (Some("in"), Some("/usr/bin/true")));
    assert!(p.get("agentCodexPath").is_none(), "{p}");
    c.call("prefs_patch", json!({ "patch": { "units": "mm", "agentClaudePath": "/tmp/evil", "agentCodexPath": "/tmp/evil" } })).unwrap();
    let p = c.call("prefs_get", json!({})).unwrap();
    assert_eq!((p["units"].as_str(), p["agentClaudePath"].as_str()), (Some("mm"), Some("/usr/bin/true")));
    assert!(p.get("agentCodexPath").is_none(), "{p}");
    assert!(c.call("prefs_set", json!({ "prefs": "nonsense" })).is_err());
    // Files picked in the browser still open.
    c.call("load_job", json!({ "name": "a.nc", "text": "G0 X1\nG1 X2 F100\n" })).unwrap();
}

/// Two open screens: a setting changed on one doesn't put the other's settings back, and the
/// other one hears of it.
#[test]
fn settings_changed_on_one_screen_leave_the_others_alone() {
    let s = Server::start("prefs", &[]);
    let (mut a, mut b) = (s.client(), s.client());
    a.call("prefs_patch", json!({ "patch": { "units": "in", "realTravel": { "x": 1231.9, "y": 0, "z": 0 } }, "from": "a" })).unwrap();
    let e = loop {
        let v = b.read();
        if v["event"]["type"] == "prefs" {
            break v["event"].clone();
        }
    };
    assert_eq!((e["from"].as_str(), e["patch"]["realTravel"]["x"].as_f64()), (Some("a"), Some(1231.9)));
    b.call("prefs_patch", json!({ "patch": { "theme": "x" }, "from": "b" })).unwrap();
    let p = a.call("prefs_get", json!({})).unwrap();
    assert_eq!((p["units"].as_str(), p["theme"].as_str(), p["realTravel"]["x"].as_f64()), (Some("in"), Some("x"), Some(1231.9)));
    assert!(a.call("prefs_patch", json!({ "patch": 5 })).is_err());
}

/// Wi-Fi drops, someone presses a jog, the link comes back: the jog must not run then.
#[test]
fn a_press_from_a_screen_that_was_behind_moves_nothing() {
    let s = Server::start("late", &[]);
    let mut c = s.client();
    c.call("connect", json!({ "port": "SIMULATOR", "baud": 115200 })).unwrap();
    c.wait_state("Alarm");
    c.call("unlock", json!({})).unwrap();
    c.wait_state("Idle");
    let beat = |c: &mut Client| loop {
        if let Some(b) = c.read().get("beat").and_then(Value::as_u64) {
            return b;
        }
    };
    let heard = beat(&mut c);
    let ask = |c: &mut Client, id: u64, cmd: &str, args: Value, heard: u64| {
        c.send(&json!({ "id": id, "cmd": cmd, "args": args, "beat": heard }).to_string());
        loop {
            let v = c.read();
            if v.get("id") == Some(&json!(id)) {
                return v.get("err").and_then(Value::as_str).map(String::from);
            }
        }
    };
    let jog = json!({ "x": -5.0, "feed": 3000 });
    assert_eq!(ask(&mut c, 101, "jog", jog.clone(), heard), None);
    std::thread::sleep(Duration::from_millis(2600));
    assert!(ask(&mut c, 102, "jog", jog.clone(), heard).unwrap().contains("late"));
    assert_eq!(ask(&mut c, 103, "jog_stop", json!({}), heard), None, "stopping is never too late");
    let mut now = heard;
    while now < heard + 2600 {
        now = beat(&mut c);
    }
    assert_eq!(ask(&mut c, 104, "jog", jog, now), None);
}

/// A big job goes over in one message (three-dimensional carvings run to tens of megabytes).
#[test]
fn a_big_file_goes_through() {
    let s = Server::start("big", &[]);
    let mut c = s.client();
    let line = "(a comment that only takes room, as the headers of big files often do)\n";
    let text = format!("G0 X1\n{}", line.repeat(20 * 1024 * 1024 / line.len()));
    c.send(&json!({ "id": 7, "cmd": "cam_open_bytes", "args": { "name": "big.txt", "b64": text } }).to_string());
    // Not a drawing: what counts is that the answer comes back over the same socket.
    loop {
        if c.read().get("id") == Some(&json!(7)) {
            return;
        }
    }
}

#[cfg(unix)]
#[test]
fn stopping_the_server_stops_the_machine_first() {
    let mut s = Server::start("stop", &[]);
    // What the Raspberry Pi's setup page asks before it restarts RouterCraft.
    let busy = |s: &Server| {
        let (mut sock, head) = s.get("/status", "Host: localhost\r\nConnection: close\r\n");
        assert!(head.starts_with("http/1.1 200") && head.contains("application/json"), "{head}");
        let mut body = String::new();
        sock.read_to_string(&mut body).unwrap();
        serde_json::from_str::<Value>(&body).unwrap()["busy"].as_bool().unwrap()
    };
    assert!(!busy(&s));
    let mut c = s.client();
    c.call("connect", json!({ "port": "SIMULATOR" })).unwrap();
    c.wait_state("Alarm");
    std::thread::sleep(Duration::from_millis(400));
    c.call("home", json!({})).unwrap();
    c.wait_state("Idle");
    std::thread::sleep(Duration::from_millis(400));
    c.call("load_job", json!({ "name": "long.nc", "text": "G21 G90\nM3 S18000\nG0 X-10 Y-10\nG1 X-900 F600\nG1 X-100\n" })).unwrap();
    c.call("job_start", json!({ "force": true })).unwrap();
    c.wait_state("Run");
    assert!(busy(&s));
    let t = std::time::Instant::now();
    assert!(Command::new("kill").args(["-TERM", &s.child.id().to_string()]).status().unwrap().success());
    let done = s.child.wait().unwrap();
    assert!(done.success(), "{done:?}");
    assert!(t.elapsed() < Duration::from_secs(12), "{:?}", t.elapsed());
    // Open screens still hear about it.
    while !c.read()["event"]["text"].as_str().is_some_and(|t| t.contains("the machine was stopped first")) {}
}
