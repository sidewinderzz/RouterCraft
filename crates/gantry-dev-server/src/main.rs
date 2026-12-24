//! RouterCraft in a browser: serves ui/dist and bridges a WebSocket to gantry-core's `Api`.
//!
//!   cargo run -p gantry-dev-server
//!
//! Then open http://localhost:8095 and pick "SIMULATOR" as the port to try it without a machine.
//! Only this computer can reach it, unless `--auth` (other computers log in with a password,
//! see `auth.rs`; how the Raspberry Pi machine server runs) or `--lan` (no password) is given.

mod access;
mod auth;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use gantry_core::api::{Api, Host};
use gantry_core::{Event, Transport};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::broadcast;

struct DevHost;
impl Host for DevHost {
    fn simulator(&self) -> Box<dyn Transport> {
        Box::new(gantry_sim::SimTransport::new(gantry_sim::SimOptions::default()))
    }
}

#[derive(Clone)]
struct AppState {
    api: Arc<Api>,
    events: broadcast::Sender<String>,
    auth: Option<Arc<auth::Auth>>,
    /// Names this server may be reached under besides the usual ones (`--allow-host`).
    hosts: Arc<Vec<String>>,
}

/// The largest message a screen may send: a G-code file or drawing goes over in one piece.
const MAX_MESSAGE: usize = 256 << 20;

/// How often each screen is told the time. It shows a screen that the link is alive, and lets
/// RouterCraft see that a press comes from a screen that had fallen behind (see gantry-core/late.rs).
const BEAT: std::time::Duration = std::time::Duration::from_millis(500);

const USAGE: &str = "\
RouterCraft in a browser.

  --port <number>       port to listen on (8095)
  --data <folder>       where settings, macros and jobs are kept (./dev-data)
  --ui <folder>         the built screen (./ui/dist)
  --auth <file>         let other computers in, with the password in this file
  --lan                 let other computers in WITHOUT a password
  --allow-host <name>   another name this server is reached under (can be repeated)
  --pendant             switch the phone pendant on at start-up
  --set-password <file> make or change the password file for --auth, then exit";

struct Args {
    port: u16,
    data: PathBuf,
    ui: PathBuf,
    auth: Option<PathBuf>,
    lan: bool,
    hosts: Vec<String>,
    pendant: bool,
    set_password: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args { port: 8095, data: "dev-data".into(), ui: "ui/dist".into(), auth: None, lan: false, hosts: vec![], pendant: false, set_password: None };
    let mut it = args.iter();
    while let Some(k) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{k} needs a value"));
        match k.as_str() {
            "--port" => a.port = value()?.parse().map_err(|_| "--port needs a number from 0 to 65535".to_string())?,
            "--data" => a.data = value()?.into(),
            "--ui" => a.ui = value()?.into(),
            "--auth" => a.auth = Some(value()?.into()),
            "--set-password" => a.set_password = Some(value()?.into()),
            "--allow-host" => a.hosts.push(value()?),
            "--lan" => a.lan = true,
            "--pendant" => a.pendant = true,
            "--help" | "-h" => return Err(String::new()),
            _ => return Err(format!("Unknown option {k}")),
        }
    }
    Ok(a)
}

#[tokio::main]
async fn main() {
    let args = match parse(&std::env::args().skip(1).collect::<Vec<_>>()) {
        Ok(a) => a,
        Err(e) if e.is_empty() => return println!("{USAGE}"),
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    if let Some(file) = args.set_password {
        if let Err(e) = auth::set_password(&file) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return println!("Password saved in {}. Start RouterCraft with --auth {}", file.display(), file.display());
    }
    let (port, data, ui) = (args.port, args.data, args.ui);
    // Claim the port before anything else starts: a second copy must not open the machine.
    let from = if args.auth.is_some() || args.lan { [0, 0, 0, 0] } else { [127, 0, 0, 1] };
    let listener = match tokio::net::TcpListener::bind((std::net::Ipv4Addr::from(from), port)).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            eprintln!("Port {port} is already in use. Is RouterCraft already running? Close it, or pick another port with --port.");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("Couldn't listen on port {port}: {e}");
            std::process::exit(1);
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    if !ui.join("index.html").is_file() {
        eprintln!("There is no screen in {}. Build it first: cd ui && npm ci && npm run build", ui.display());
    }

    let (tx, _) = broadcast::channel::<String>(4096);
    let tx2 = tx.clone();
    let sink: gantry_core::Sink = Arc::new(move |e: Event| {
        if let Ok(s) = serde_json::to_string(&json!({ "event": e })) {
            let _ = tx2.send(s);
        }
    });
    let auth = args.auth.map(|f| Arc::new(auth::Auth::new(f, &data)));
    let api = Api::new(data, sink, Arc::new(DevHost));
    // Headless machine server (Raspberry Pi): switch the phone pendant on at start-up, since
    // there is no Settings window to do it from. Its pairing code shows in RouterCraft's Settings.
    if args.pendant {
        match api.call("pendant_enable", &json!({ "on": true })) {
            Ok(v) => println!("Phone pendant on: {}", v.get("url").and_then(Value::as_str).unwrap_or("?")),
            Err(e) => eprintln!("Phone pendant did not start: {e}"),
        }
    }
    if args.lan && auth.is_none() {
        eprintln!("Warning: --lan without --auth. Anyone on this network can move the machine.");
    }
    let state = AppState { api, events: tx, auth, hosts: Arc::new(args.hosts) };

    let app = Router::new()
        .route("/ws", get(ws_handler))
        .route("/status", get(status))
        .fallback_service(tower_http::services::ServeDir::new(ui))
        .layer(axum::middleware::map_response(add_headers))
        .with_state(state.clone());
    println!("RouterCraft on http://localhost:{port}");
    let serve = async { axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await };
    let served = tokio::select! {
        r = serve => r,
        _ = asked_to_stop() => Ok(()),
    };
    // However the server is closed, the machine is stopped before the USB port is let go.
    let api = state.api.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let _ = api.machine().disconnect();
        gantry_core::files::settle();
    })
    .await;
    // Open screens get to hear it.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    if let Err(e) = served {
        eprintln!("The server stopped: {e}");
        std::process::exit(1);
    }
    std::process::exit(0);
}

/// Ctrl+C, or the system asking the service to stop.
async fn asked_to_stop() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
}

async fn add_headers(uri: Uri, mut r: Response) -> Response {
    for (k, v) in access::HEADERS {
        r.headers_mut().insert(HeaderName::from_static(k), HeaderValue::from_static(v));
    }
    // Everything under assets/ has its contents in its name; the page itself must be asked for
    // again each time, or an updated RouterCraft shows its old screen.
    let keep = if uri.path().starts_with("/assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
    if r.status().is_success() {
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static(keep));
    }
    r
}

/// Is the machine in use? For programs on this computer that want to restart RouterCraft (the Raspberry
/// Pi's setup page and its updates).
async fn status(ConnectInfo(peer): ConnectInfo<SocketAddr>, State(st): State<AppState>) -> Response {
    if !peer.ip().is_loopback() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let s = st.api.machine().snapshot();
    let moving = s.connected && !matches!(s.state.split(':').next().unwrap_or(""), "" | "Idle" | "Alarm" | "Sleep" | "Check");
    let body = json!({ "connected": s.connected, "state": s.state, "busy": moving || s.job_state.active() });
    ([(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response()
}

async fn ws_handler(ws: WebSocketUpgrade, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, State(st): State<AppState>) -> Response {
    let text = |k: HeaderName| headers.get(k).and_then(|v| v.to_str().ok());
    let (origin, host) = (text(header::ORIGIN), text(header::HOST));
    // An Origin that isn't plain text is not one of ours either.
    let hidden = origin.is_none() && headers.contains_key(header::ORIGIN);
    if hidden || !access::origin_ok(origin, host) {
        return (StatusCode::FORBIDDEN, "This page may not control RouterCraft.").into_response();
    }
    if !needs_login(&st, peer) && !access::host_ok(host, &st.hosts) {
        return (StatusCode::FORBIDDEN, "RouterCraft doesn't know this address. Start it with --allow-host <name> to use it.").into_response();
    }
    ws.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE).on_upgrade(move |socket| client(socket, st, peer))
}

/// No password set up, or a program on this computer: no login needed.
fn needs_login(st: &AppState, peer: SocketAddr) -> bool {
    st.auth.is_some() && !peer.ip().is_loopback()
}

async fn client(socket: WebSocket, st: AppState, peer: SocketAddr) {
    let needs_login = needs_login(&st, peer);
    let here = peer.ip().is_loopback();
    // The assistant reads files on this computer for whoever asks it, so without a password it
    // answers only here.
    let assistant = here || st.auth.is_some();
    let authed = Arc::new(AtomicBool::new(!needs_login));
    let authed_w = authed.clone();
    let (mut out, mut inp) = socket.split();
    let mut events = st.events.subscribe();
    let (reply_tx, mut reply_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    let writer = tokio::spawn(async move {
        let mut beat = tokio::time::interval(BEAT);
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = beat.tick() => {
                    let m = json!({ "beat": gantry_core::late::now_ms() }).to_string();
                    if out.send(Message::Text(m.into())).await.is_err() { break }
                }
                ev = events.recv() => match ev {
                    // Machine events only go to a logged-in screen.
                    Ok(_) if !authed_w.load(Ordering::SeqCst) => continue,
                    Ok(s) => if out.send(Message::Text(s.into())).await.is_err() { break },
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                },
                r = reply_rx.recv() => match r {
                    Some(s) => if out.send(Message::Text(s.into())).await.is_err() { break },
                    None => break,
                },
            }
        }
    });

    while let Some(Ok(msg)) = inp.next().await {
        let Message::Text(text) = msg else { continue };
        let Ok(req) = serde_json::from_str::<Value>(&text) else { continue };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let cmd = req.get("cmd").and_then(Value::as_str).unwrap_or("").to_string();
        let args = req.get("args").cloned().unwrap_or(json!({}));
        let reply = |r: Result<Value, String>| {
            let msg = match r {
                Ok(v) => json!({ "id": id, "ok": v }),
                Err(e) => json!({ "id": id, "err": e }),
            };
            let _ = reply_tx.send(msg.to_string());
        };
        match cmd.as_str() {
            "auth_hello" => {
                if !authed.load(Ordering::SeqCst) {
                    let token = args.get("token").and_then(Value::as_str).unwrap_or("");
                    if st.auth.as_ref().is_some_and(|a| !token.is_empty() && a.token_ok(token)) {
                        authed.store(true, Ordering::SeqCst);
                    }
                }
                reply(Ok(json!({ "required": needs_login, "authed": authed.load(Ordering::SeqCst) })));
                continue;
            }
            "auth_login" => {
                let pw = args.get("password").and_then(Value::as_str).unwrap_or("").to_string();
                let r = match st.auth.clone() {
                    // PBKDF2 takes a moment: off the reactor.
                    Some(a) => tokio::task::spawn_blocking(move || a.login(&pw, peer.ip())).await.unwrap_or_else(|e| Err(e.to_string())),
                    None => Err("This RouterCraft server has no password.".into()),
                };
                if r.is_ok() {
                    authed.store(true, Ordering::SeqCst);
                }
                reply(r.map(|t| json!({ "token": t })));
                continue;
            }
            _ if !authed.load(Ordering::SeqCst) => {
                reply(Err("Log in to the RouterCraft server first.".into()));
                continue;
            }
            c if c.starts_with("agent_") && !assistant => {
                reply(Err("The AI assistant only answers on the computer that runs RouterCraft, unless the server has a password (--auth).".into()));
                continue;
            }
            _ => {}
        }
        if let Err(e) = gantry_core::late::check(&cmd, &args, req.get("beat")) {
            reply(Err(e));
            continue;
        }
        let api = st.api.clone();
        let tx = reply_tx.clone();
        // Api calls may block briefly (machine thread round-trip, file reads): keep them off the reactor.
        tokio::task::spawn_blocking(move || {
            let r = api.call_remote(&cmd, &args, here);
            let msg = match r {
                Ok(v) => json!({ "id": id, "ok": v }),
                Err(e) => json!({ "id": id, "err": e }),
            };
            let _ = tx.send(msg.to_string());
        });
    }
    writer.abort();
}
