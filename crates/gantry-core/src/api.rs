//! The one entry point the UI calls: `Api::call(cmd, args)`. Used by the Tauri app and the
//! browser dev server alike, so both behave the same. Commands are listed in
//! docs/ARCHITECTURE.md, "Commands".

use crate::camjobs;
use crate::events::{toast, Event, Sink};
use crate::files;
use crate::machine::{Machine, MachineConfig, LOST_USB};
use crate::protocol::rt;
use crate::serial::{list_ports, PortInfo, SerialTransport};
use crate::transport::Transport;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Things only the host app can do.
pub trait Host: Send + Sync {
    /// A fresh simulated controller (gantry-sim lives in its own crate).
    fn simulator(&self) -> Box<dyn Transport>;
    /// Start/stop watching a folder for saved .c2d files.
    fn c2d_watch(&self, _folder: Option<PathBuf>) -> Result<(), String> {
        Err("Folder watching only works in the desktop app.".into())
    }
}

/// A job that can be loaded again as it was: its name, its text and the notes that go with it.
pub(crate) type JobCopy = (String, String, Vec<String>);

/// The loaded job as the API keeps it.
struct LoadedJob {
    name: String,
    text: String,
    /// What the CAM had to say about it (a toolpath it couldn't make, a low retract).
    notes: Vec<String>,
    analysis: Value,
    parsed: Arc<gantry_tools::gcode::Analysis>,
}

pub struct Api {
    machine: Machine,
    sink: Sink,
    data_dir: PathBuf,
    host: Arc<dyn Host>,
    job: Mutex<Option<LoadedJob>>,
    /// Last event of each kind, so a reloaded UI can catch up (`get_state`).
    last: Arc<Mutex<std::collections::BTreeMap<String, Value>>>,
    /// BitSetter G-code handed to the UI; when exactly that block runs to the end, the
    /// probe result becomes the new reference tool length.
    pending_bitsetter: Mutex<Option<String>>,
    /// The real job (name, text) while its trace dry run is loaded in its place.
    pub(crate) trace_origin: Mutex<Option<JobCopy>>,
    /// Crash-resume record and job log (see jobtools.rs).
    tracker: Arc<Mutex<crate::jobtools::Tracker>>,
    /// Height-map probing session (see level.rs).
    level: crate::level::Shared,
    /// Phone pendant web server (see pendant.rs); off until switched on.
    pendant: crate::pendant::Shared,
    /// The AI toolpath agent (see agent/).
    agent: crate::agent::Shared,
    me: std::sync::OnceLock<std::sync::Weak<Api>>,
    /// The serial port being opened right now: `(attempt number, port)`. Opening runs on its
    /// own thread because Windows can take half a minute (or forever) on a dead COM port.
    opening: Mutex<(u64, Option<String>)>,
    /// Bumped by every Connect/Disconnect press: an automatic reconnect that sees it change
    /// gives up, so it never fights the user.
    reconnect_gen: std::sync::atomic::AtomicU64,
    /// Held while a settings file is read, changed and written back.
    saving: Mutex<()>,
    /// Damaged files found at start-up, told to the first screen that opens.
    notes: Mutex<Vec<String>>,
}

/// The JSON files in the data folder that RouterCraft reads back.
const SAVED: &[&str] = &["prefs.json", "macros.json", "screws.json", "toollib.json", "toollib_added.json", "bitsetter.json", "cam-last.json", "pendant.json"];

const LASER_MODE: &str = "The controller is in laser mode ($32=1). It switches the spindle off for every rapid move, so the router would stop and start again all through this job. For a router, set $32 to 0 in the controller settings. Confirm to start anyway.";

const NOT_FROM_HERE: &str = "A file on the computer that runs RouterCraft can only be opened from RouterCraft's own window there. Pick the file on this device instead.";

fn arg_str<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a.get(k).and_then(Value::as_str).ok_or_else(|| format!("missing '{k}'"))
}
fn arg_f64(a: &Value, k: &str) -> Option<f64> {
    a.get(k).and_then(Value::as_f64)
}

/// No router this is for is longer, mm. A place beyond it is a slip, not somewhere to go.
const LONGEST_MM: f64 = 10_000.0;

fn on_a_machine(v: f64) -> Result<f64, String> {
    if v.abs() <= LONGEST_MM { Ok(v) } else { Err("That spot is more than 10 m away, so nothing was done.".into()) }
}

/// The CAM page's last simulated stock, so playing it forward only cuts the new moves.
struct CamSimCache {
    src: String,
    key: u64,
    seg: usize,
    stock: gantry_tools::heightmap::Stock,
}
static CAM_SIM: std::sync::Mutex<Option<CamSimCache>> = std::sync::Mutex::new(None);
static CAM_SIM_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl Api {
    pub fn new(data_dir: PathBuf, sink: Sink, host: Arc<dyn Host>) -> Arc<Api> {
        let _ = fs::create_dir_all(&data_dir);
        let _ = fs::create_dir_all(data_dir.join("tools"));
        let notes = files::repair(&data_dir, SAVED);
        files::repair(&data_dir.join("cam-jobs"), &[]);
        let last: Arc<Mutex<std::collections::BTreeMap<String, Value>>> = Default::default();
        let last2 = last.clone();
        let outer = sink;
        let tracker = Arc::new(Mutex::new(crate::jobtools::Tracker::new(data_dir.clone())));
        let tracker2 = tracker.clone();
        // USB drops go to the auto-reconnect thread below (see `auto_reconnect`).
        let (drop_tx, drop_rx) = std::sync::mpsc::channel::<String>();
        let drop_tx = Mutex::new(drop_tx);
        let sink: Sink = Arc::new(move |e: Event| {
            tracker2.lock().unwrap().on_event(&e);
            if let Event::Connection { state: "disconnected", port: Some(p), error: Some(err), .. } = &e {
                if err.starts_with(LOST_USB) {
                    let _ = drop_tx.lock().unwrap().send(p.clone());
                }
            }
            if let Ok(mut v) = serde_json::to_value(&e) {
                if let Some(t) = v.get("type").and_then(Value::as_str).map(String::from) {
                    if matches!(t.as_str(), "connection" | "status" | "job" | "settings" | "offsets" | "modal" | "safety") {
                        if let Some(o) = v.as_object_mut() {
                            o.remove("type");
                        }
                        last2.lock().unwrap().insert(t, v);
                    }
                }
            }
            outer(e);
        });
        let machine = Machine::spawn(MachineConfig::default(), sink.clone());
        let _ = machine.set_position_file(data_dir.join("last-position.json"));
        let api = Arc::new(Api { machine, sink, data_dir, host, job: Mutex::new(None), last, pending_bitsetter: Mutex::new(None), trace_origin: Mutex::new(None), tracker, level: Default::default(), pendant: Default::default(), agent: Default::default(), me: Default::default(), opening: Mutex::new((0, None)), reconnect_gen: Default::default(), saving: Default::default(), notes: Mutex::new(notes) });
        let _ = api.me.set(Arc::downgrade(&api));
        let weak = Arc::downgrade(&api);
        std::thread::spawn(move || {
            for port in drop_rx {
                match weak.upgrade() {
                    Some(api) => api.auto_reconnect(&port),
                    None => return,
                }
            }
        });
        // Before anything reads the settings: ones from before Machine setup get its answers.
        let mut prefs = api.prefs();
        if crate::setup::upgrade(&mut prefs) {
            if let Err(e) = api.write_json("prefs.json", &prefs) {
                api.notes.lock().unwrap().push(e);
            }
        }
        api.apply_guard_prefs();
        // The phone pendant comes back on if it was on when RouterCraft closed.
        crate::pendant::autostart(&api);
        api
    }

    /// Save the firmware settings and work offsets to `backups/firmware-<date>.json`.
    pub(crate) fn fw_backup(&self) -> Result<Value, String> {
        let snap = self.machine.snapshot();
        if !snap.connected || snap.settings.is_empty() {
            return Err("Connect and read the settings ($$) first.".into());
        }
        let offsets = self.last.lock().unwrap().get("offsets").cloned().unwrap_or(json!({}));
        let mut keep = serde_json::Map::new();
        for k in ["G54", "G55", "G56", "G57", "G58", "G59", "G28", "G30", "G92", "TLO"] {
            if let Some(v) = offsets.get(k) {
                keep.insert(k.into(), v.clone());
            }
        }
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let firmware = self.last.lock().unwrap().get("connection").and_then(|c| c.get("firmware").cloned()).unwrap_or(Value::Null);
        let backup = json!({
            "kind": "gantry-firmware-backup",
            "version": 1,
            "saved_unix": secs,
            "saved": stamp(secs, true),
            "firmware": firmware,
            "settings": snap.settings,
            "offsets": keep,
        });
        let dir = self.data_dir.join("backups");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let name = format!("firmware-{}.json", stamp(secs, false));
        files::save(&dir.join(&name), serde_json::to_string_pretty(&backup).unwrap()).map_err(|e| e.to_string())?;
        Ok(json!({ "name": name, "path": dir.join(&name).to_string_lossy(), "backup": backup }))
    }

    fn fw_backups(&self) -> Result<Value, String> {
        let dir = self.data_dir.join("backups");
        let mut names: Vec<String> = fs::read_dir(&dir)
            .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with("firmware-") && n.ends_with(".json")).collect())
            .unwrap_or_default();
        names.sort();
        names.reverse();
        Ok(json!({ "folder": dir.to_string_lossy(), "names": names }))
    }

    /// Travel guard settings from prefs: `guard` (default on), `guardRequireHome` (default on).
    fn apply_guard_prefs(&self) {
        let p = self.prefs();
        let flag = |k: &str, or: bool| p.get(k).and_then(Value::as_bool).unwrap_or(or);
        // `realTravel`: { x, y, z } in mm, the travel the frame really has (0 or missing = use
        // `$13x` as is). `$13x` is often a round number: a Shapeoko 5 Pro 4x4 says 1250 but
        // can hit the frame near 1232 mm.
        let rt = p.get("realTravel");
        let axis = |k: &str| rt.and_then(|r| r.get(k)).and_then(Value::as_f64).filter(|v| *v > 0.0);
        let _ = self.machine.set_guard_options(crate::machine::GuardOptions {
            on: flag("guard", true),
            require_home: flag("guardRequireHome", true),
            real_travel: [axis("x"), axis("y"), axis("z")],
            zero_by_hand: flag("machineZeroByHand", false),
            probe_pauses: crate::setup::has_bitsetter(&p),
        });
    }

    /// The last `$G` report text, e.g. "G0 G54 G17 G20 G90 G94 M5 M9 T0 F0 S0".
    pub(crate) fn modal_text(&self) -> Option<String> {
        self.last.lock().unwrap().get("modal").and_then(|m| m.get("text")).and_then(Value::as_str).map(String::from)
    }

    pub(crate) fn sink(&self) -> Sink {
        self.sink.clone()
    }

    pub fn machine(&self) -> &Machine {
        &self.machine
    }

    /// This Api as an Arc (for work that runs on its own thread).
    pub fn arc(&self) -> Option<Arc<Api>> {
        self.me.get().and_then(|w| w.upgrade())
    }

    pub(crate) fn agent(&self) -> Option<crate::agent::Shared> {
        Some(self.agent.clone())
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub(crate) fn emit(&self, e: Event) {
        (self.sink)(e);
    }

    // ----- small JSON files in the data folder ------------------------------------------------

    fn read_json(&self, file: &str) -> Option<Value> {
        files::load_json(&self.data_dir.join(file))
    }

    pub(crate) fn write_json(&self, file: &str, v: &Value) -> Result<(), String> {
        let _one = self.saving.lock().unwrap();
        files::save_json(&self.data_dir.join(file), v).map_err(|e| format!("Couldn't save {file}: {e}"))
    }

    /// Change the preferences in place, so a change made elsewhere at the same moment (the
    /// phone, the PC) isn't lost.
    pub(crate) fn patch_prefs(&self, change: impl FnOnce(&mut Value)) -> Result<Value, String> {
        let _one = self.saving.lock().unwrap();
        let path = self.data_dir.join("prefs.json");
        let mut p = files::load_json(&path).filter(Value::is_object).unwrap_or_else(|| json!({}));
        change(&mut p);
        files::save_json(&path, &p).map_err(|e| format!("Couldn't save the settings: {e}"))?;
        Ok(p)
    }

    pub fn prefs(&self) -> Value {
        self.read_json("prefs.json").filter(Value::is_object).unwrap_or_else(|| json!({}))
    }

    fn rapid_rate(&self) -> f64 {
        self.prefs().get("rapidRate").and_then(Value::as_f64).unwrap_or(5000.0)
    }

    pub fn macros(&self) -> Value {
        self.read_json("macros.json").unwrap_or_else(|| crate::macros::defaults(&self.machine.snapshot(), self.safe_z()))
    }

    // ----- jobs -------------------------------------------------------------------------------

    /// Load G-code text as the current job. Returns the analysis for the viewer.
    pub fn load_text(&self, name: &str, text: &str) -> Result<Value, String> {
        self.load_noted(name, text, vec![])
    }

    /// The loaded job, changed (bent, rotated, traced): what the CAM said about it still holds.
    pub(crate) fn load_changed(&self, name: &str, text: &str) -> Result<Value, String> {
        self.load_noted(name, text, self.job_copy().map(|(_, _, notes)| notes).unwrap_or_default())
    }

    /// [`Api::load_text`] for a job the CAM made, with what the person should read before they
    /// start it. The Job panel shows it for as long as the job is loaded.
    pub(crate) fn load_made(&self, name: &str, text: &str, notes: Vec<String>) -> Result<Value, String> {
        let n = notes.len();
        for note in &notes {
            self.emit(crate::events::console("error", format!("  Note: {note}")));
        }
        let a = self.load_noted(name, text, notes)?;
        if n > 0 {
            let what = if n == 1 { "note".to_string() } else { format!("{n} notes") };
            self.emit(toast("warn", format!("{name}: read the {what} in the Job panel before you start.")));
        }
        Ok(a)
    }

    fn load_noted(&self, name: &str, text: &str, notes: Vec<String>) -> Result<Value, String> {
        let mut analysis = gantry_tools::gcode::analyze(name, text, self.rapid_rate());
        // Replace the plain distance/feed time with one that knows the machine's speeds and
        // accelerations ($110-$122).
        let plan = crate::jobtools::make_estimate(self, &analysis);
        analysis.est_ms = plan.total_ms;
        let est = analysis.est_ms;
        let parsed = Arc::new(analysis);
        let mut analysis = serde_json::to_value(&*parsed).map_err(|e| e.to_string())?;
        analysis["notes"] = json!(notes);
        self.machine.load_job(name, text, Some(est))?;
        // Any newly loaded job ends "the trace of the job before"; the trace tool sets it again.
        *self.trace_origin.lock().unwrap() = None;
        self.machine.set_estimate(plan)?;
        self.tracker.lock().unwrap().set_meta(Some(crate::jobtools::meta_for(self, name, text, &parsed, est)));
        *self.job.lock().unwrap() = Some(LoadedJob { name: name.into(), text: text.into(), notes, analysis: analysis.clone(), parsed });
        self.install_filters(text);
        self.emit(Event::JobLoaded { analysis: analysis.clone() });
        Ok(analysis)
    }

    /// Live filters for a newly loaded job: the retract height (if the file has retracts)
    /// and any `kind: "live"` plug-ins in the tools folder. All start switched off.
    fn install_filters(&self, text: &str) {
        let mut list: Vec<Box<dyn crate::live::LiveFilter>> = vec![];
        if let Ok(plan) = gantry_tools::retract::live_plan(text) {
            if plan.count() > 0 {
                list.push(Box::new(crate::live::RetractFilter::new(plan)));
            }
        }
        for p in gantry_tools::plugins::load_plugins(&self.data_dir.join("tools")).into_iter().flatten() {
            if p.info.kind == "live" {
                match crate::live::ScriptFilter::new(&p) {
                    Ok(f) => list.push(Box::new(f)),
                    Err(e) => self.emit(crate::events::console("error", e)),
                }
            }
        }
        *self.machine.filters().lock().unwrap() = list;
    }

    fn live_list(&self) -> Value {
        Value::Array(self.machine.filters().lock().unwrap().iter().map(|f| f.info()).collect())
    }

    pub fn open_path(&self, path: &Path) -> Result<Value, String> {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "job.nc".into());
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if ext == "c2d" {
            return self.open_c2d(path, &name);
        }
        let bytes = fs::read(path).map_err(|e| format!("Couldn't read {name}: {e}"))?;
        let text = String::from_utf8_lossy(&bytes).to_string();
        self.load_text(&name, &text)
    }

    /// Read a Carbide Create design and make G-code from its toolpaths with RouterCraft's own CAM
    /// (gantry-cam). No Carbide software, account or internet needed.
    fn open_c2d(&self, path: &Path, name: &str) -> Result<Value, String> {
        let out = gantry_cam::convert(path, name)?;
        let made = out.made();
        self.emit(crate::events::console("info", format!("{name}: RouterCraft made {made} of {} from the design", gantry_cam::counted(out.toolpaths.len(), "toolpath"))));
        for t in &out.toolpaths {
            self.emit(crate::events::console("info", format!("  {} ({}, {}): {} - {}", t.name, t.kind, t.tool, t.status, t.note)));
        }
        if made == 0 {
            let why: Vec<String> = out.toolpaths.iter().map(|t| format!("{}: {}", t.name, t.note)).collect();
            return Err(format!("No toolpaths could be made from {name}. {}", why.join("; ")));
        }
        let nc = format!("{}.nc", name.trim_end_matches(".c2d").trim_end_matches(".C2D"));
        self.load_made(&nc, &out.gcode, out.notes())
    }

    /// What there is to read about a job's G-code before cutting it, its bits' feeds included.
    pub(crate) fn cam_notes(&self, job: &gantry_cam::job::Job, out: &gantry_cam::Output) -> Vec<String> {
        let lib = crate::jobtools::tool_library(self);
        let mut notes = out.notes();
        notes.extend(crate::jobtools::feed_warnings(lib.as_array().map(Vec::as_slice).unwrap_or_default(), job));
        notes
    }

    fn connect(&self, port: &str, baud: u32) -> Result<(), String> {
        if port.eq_ignore_ascii_case("SIMULATOR") {
            self.cancel_opening();
            return self.machine.connect(self.host.simulator());
        }
        let me = self.me.get().and_then(|w| w.upgrade()).ok_or("RouterCraft is shutting down.")?;
        let attempt = {
            let mut o = self.opening.lock().unwrap();
            if o.1.is_some() {
                return Err("Already connecting. Cancel first.".into());
            }
            o.0 += 1;
            o.1 = Some(port.to_string());
            o.0
        };
        self.emit(Event::Connection { state: "connecting", port: Some(port.to_string()), firmware: None, error: None });
        // Open on a thread: the UI gets "connecting" at once and can cancel.
        let (api, p) = (me.clone(), port.to_string());
        std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            let r = SerialTransport::open(&p, baud);
            let took = t0.elapsed().as_millis();
            if r.is_ok() {
                api.emit(crate::events::console("info", format!("{p} opened in {took} ms")));
            }
            let mut o = api.opening.lock().unwrap();
            if o.0 != attempt || o.1.is_none() {
                return; // cancelled or timed out meanwhile: the port (if any) closes here
            }
            o.1 = None;
            drop(o);
            // Keep a record of the traffic: see seriallog.rs.
            let r = r.and_then(|t| {
                let log = api.data_dir.join("serial-trace.log");
                let out = crate::seriallog::downloads_dir(&api.data_dir);
                api.machine.connect(Box::new(crate::seriallog::LoggedTransport::new(Box::new(t), log, out)))
            });
            if let Err(e) = r {
                api.connect_failed(&p, e);
            }
        });
        // Give up on a port that never opens.
        let (api, p) = (me, port.to_string());
        std::thread::spawn(move || {
            std::thread::sleep(Self::OPEN_TIMEOUT);
            let mut o = api.opening.lock().unwrap();
            if o.0 == attempt && o.1.is_some() {
                o.1 = None;
                drop(o);
                api.connect_failed(&p, format!("{p} did not open within 8 seconds. If this is your machine's port, its USB side has stopped answering: unplug the USB cable, wait five seconds, plug it back in and connect again. (Bluetooth ports do this too. Pick another port in that case.)"));
            }
        });
        Ok(())
    }

    const OPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

    /// After the USB link drops (the noise of a router switching off can do it), open the same
    /// port again by itself once the system lists it, for up to a minute. Nothing moves: the
    /// controller comes back locked and asks to be homed (the "Controller restarted" banner),
    /// and homing puts every zero back exactly. Pref `autoReconnect` (default on) turns it off.
    /// Any Connect/Disconnect press stops it.
    fn auto_reconnect(&self, port_full: &str) {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};
        if self.prefs().get("autoReconnect").and_then(Value::as_bool) == Some(false) {
            return;
        }
        let (path, baud) = match port_full.split_once(" @ ") {
            Some((p, b)) => (p.to_string(), b.trim().parse::<u32>().unwrap_or(115200)),
            None => (port_full.to_string(), 115200),
        };
        let path = if path == "Simulator" { "SIMULATOR".to_string() } else { path };
        let gen = self.reconnect_gen.load(Ordering::SeqCst);
        let still_wanted = || self.reconnect_gen.load(Ordering::SeqCst) == gen && !self.machine.snapshot().connected;
        self.emit(crate::events::console("info", format!("Reconnecting to {path} by itself (up to 1 minute)...")));
        let until = Instant::now() + Duration::from_secs(60);
        let mut opens = 0;
        while Instant::now() < until && opens < 3 {
            std::thread::sleep(Duration::from_millis(1500));
            if !still_wanted() {
                return;
            }
            if self.opening.lock().unwrap().1.is_some() {
                continue;
            }
            let listed = path == "SIMULATOR" || list_ports().iter().any(|p| p.name.eq_ignore_ascii_case(&path));
            if !listed {
                continue; // the board is still re-appearing on USB
            }
            opens += 1;
            if self.connect(&path, baud).is_err() {
                continue;
            }
            // Wait for this open to finish (it gives up by itself after OPEN_TIMEOUT).
            let t0 = Instant::now();
            while self.opening.lock().unwrap().1.is_some() && t0.elapsed() < Self::OPEN_TIMEOUT + Duration::from_secs(1) {
                std::thread::sleep(Duration::from_millis(100));
            }
            let t1 = Instant::now();
            while t1.elapsed() < Duration::from_secs(3) {
                if self.machine.snapshot().connected {
                    let msg = format!("Reconnected to {path} by itself. Home the machine before the next job (your zeros come back exactly).");
                    self.emit(crate::events::console("info", msg.clone()));
                    self.emit(toast("info", msg));
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if self.reconnect_gen.load(Ordering::SeqCst) != gen {
                return;
            }
        }
        if still_wanted() {
            let msg = format!("Couldn't reconnect to {path} by itself. Unplug the USB cable, wait five seconds, plug it back in and press Connect.");
            self.emit(crate::events::console("error", msg.clone()));
            self.emit(toast("error", msg));
        }
    }

    fn connect_failed(&self, port: &str, error: String) {
        self.emit(crate::events::toast("error", error.clone()));
        self.emit(Event::Connection { state: "disconnected", port: Some(port.to_string()), firmware: None, error: Some(error) });
    }

    /// Stop waiting for a port that is still opening. True if there was one.
    fn cancel_opening(&self) -> bool {
        let mut o = self.opening.lock().unwrap();
        match o.1.take() {
            Some(port) => {
                drop(o);
                self.emit(Event::Connection { state: "disconnected", port: Some(port), firmware: None, error: None });
                true
            }
            None => false,
        }
    }

    fn safe_z(&self) -> f64 {
        crate::setup::safe_z(&self.prefs())
    }

    /// Machine Z for a short XY trip (Go to XY0, Move here, stock corners): 2 in above where
    /// the bit is now, no higher than the safe height, and never lower than it is now (going
    /// all the way up every time is slow). On a machine that can't home, the machine thread
    /// turns it into a height above the work.
    fn travel_z(&self) -> f64 {
        let safe = self.safe_z();
        let now = self.machine.snapshot().mpos[2];
        if !now.is_finite() {
            return safe;
        }
        (now + TRAVEL_LIFT_MM).min(safe).max(now)
    }

    /// Work positions on `axes` mean nothing after the controller restarted on a machine that
    /// can't home: say so instead of rapiding to them.
    fn zero_ok(&self, axes: [bool; 3]) -> Result<(), String> {
        let stale = self.machine.snapshot().zero_stale;
        let bad: Vec<&str> = (0..3).filter(|i| stale[*i] && axes[*i]).map(|i| ["X", "Y", "Z"][i]).collect();
        if bad.is_empty() {
            return Ok(());
        }
        Err(format!(
            "The controller has restarted, and this machine can't home, so the old {} zero is not where it was. Jog to your zero and set it again first.",
            bad.join(", ")
        ))
    }

    /// Before a probe that starts moving toward the plate at once: its circuit must be open,
    /// or the controller answers with an alarm that says little.
    pub(crate) fn probe_open(&self) -> Result<(), String> {
        if self.machine.snapshot().pins.contains('P') {
            return Err("The probe reads as touching already. Lift the bit off the plate, and check that the clip and the wire touch nothing else, then try again.".into());
        }
        Ok(())
    }

    /// Spots measured from the home corner need a machine that knows where that is.
    pub(crate) fn has_home(&self, what: &str) -> Result<(), String> {
        if self.machine.snapshot().no_home {
            return Err(format!("{what} needs a machine that can home: homing is off on this controller ($22=0), so RouterCraft doesn't know where that is. Jog there instead."));
        }
        Ok(())
    }

    /// Front and centre, where a bit is easy to change: middle of X, 30 mm in from the front
    /// end of Y travel. Machine coordinates.
    fn front_spot(&self) -> Result<[f64; 2], String> {
        let snap = self.machine.snapshot();
        let [x0, x1] = snap.range[0].ok_or("X travel ($130) isn't known yet")?;
        let [y0, y1] = snap.range[1].ok_or("Y travel ($131) isn't known yet")?;
        Ok([(x0 + x1) / 2.0, (y0 + 30.0).min(y1)])
    }

    /// `call` for a screen that reaches RouterCraft over a socket (a browser, another PC). It drives
    /// the machine like RouterCraft's own window, but it can't name files on this computer or pick
    /// the program the AI assistant starts. `here` = the caller runs on this computer too.
    pub fn call_remote(&self, cmd: &str, args: &Value, here: bool) -> Result<Value, String> {
        let names_a_file = args.get("path").and_then(Value::as_str).is_some_and(|p| !p.is_empty());
        match cmd {
            "open_path" | "c2d_extract" | "cam_open" | "job_export" => return Err(NOT_FROM_HERE.into()),
            "cam_job_save" | "macros_import" if names_a_file => return Err(NOT_FROM_HERE.into()),
            // Runs one of the assistant's tools directly, some of which read files by path.
            "agent_tool" if !here => return Err(NOT_FROM_HERE.into()),
            "prefs_patch" => {
                let mut v = args.clone();
                if let Some(p) = v.get_mut("patch").and_then(Value::as_object_mut) {
                    for k in crate::agent::program_prefs() {
                        p.remove(k);
                    }
                }
                return self.call(cmd, &v);
            }
            "prefs_set" => {
                let mut v = args.get("prefs").filter(|v| v.is_object()).cloned().ok_or("missing prefs")?;
                let kept = self.prefs();
                for k in crate::agent::program_prefs() {
                    match kept.get(k) {
                        Some(old) => v[k] = old.clone(),
                        None => {
                            v.as_object_mut().unwrap().remove(k);
                        }
                    }
                }
                return self.call(cmd, &json!({ "prefs": v }));
            }
            _ => {}
        }
        self.call(cmd, args)
    }

    // ----- the dispatcher ---------------------------------------------------------------------

    pub fn call(&self, cmd: &str, args: &Value) -> Result<Value, String> {
        let m = &self.machine;
        let null = Ok(Value::Null);
        match cmd {
            "list_ports" => {
                let mut ports = list_ports();
                ports.push(PortInfo { name: "SIMULATOR".into(), desc: "Built-in simulator (no machine)".into() });
                Ok(json!(ports))
            }
            "connect" => {
                let port = arg_str(args, "port")?;
                let baud = args.get("baud").and_then(Value::as_u64).unwrap_or(115200) as u32;
                self.reconnect_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.connect(port, baud)?;
                null
            }
            "disconnect" => {
                self.reconnect_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.cancel_opening();
                m.disconnect().and(null)
            }
            "send_line" => {
                self.sync_keepout();
                m.send_line(arg_str(args, "line")?).and(null)
            }
            "send_lines" => {
                let lines: Vec<String> = args
                    .get("lines")
                    .and_then(Value::as_array)
                    .ok_or("missing 'lines'")?
                    .iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .flat_map(|s| s.lines().map(String::from).collect::<Vec<_>>())
                    .collect();
                let label = args.get("label").and_then(Value::as_str).unwrap_or("Commands");
                if crate::guard::probes_first(&lines) {
                    self.probe_open()?;
                }
                let is_bitsetter = self.pending_bitsetter.lock().unwrap().as_deref() == Some(lines.join("\n").as_str());
                let before = m.snapshot().blocks_done;
                self.sync_keepout();
                if is_bitsetter {
                    m.send_bitsetter_lines(lines, label)?;
                } else {
                    m.send_lines(lines, label)?;
                }
                if is_bitsetter {
                    self.watch_bitsetter(before);
                }
                null
            }
            "realtime" => {
                let op = arg_str(args, "op")?;
                let b = rt::from_op(op).ok_or_else(|| format!("unknown realtime op '{op}'"))?;
                m.realtime(b).and(null)
            }
            "home" => m.send_line("$H").and(null),
            "unlock" => m.send_line("$X").and(null),
            "recover_dismiss" => m.recover_dismiss().and(null),
            "jog" => {
                let feed = arg_f64(args, "feed").unwrap_or(1000.0);
                let cont = args.get("continuous").and_then(Value::as_bool).unwrap_or(false);
                let replace = cont && args.get("replace").and_then(Value::as_bool).unwrap_or(false);
                let seq = args.get("seq").and_then(Value::as_u64);
                m.jog_seq_from(jog_source(args), arg_f64(args, "x"), arg_f64(args, "y"), arg_f64(args, "z"), feed, cont, replace, seq).and(null)
            }
            "jog_stop" => m.jog_stop_seq_from(jog_source(args), args.get("seq").and_then(Value::as_u64)).and(null),
            "jog_floor" => {
                // {z, area?: [x0,y0,x1,y1]} sets it; {} or {off: true} clears it.
                let f = match arg_f64(args, "z") {
                    Some(z) if !args.get("off").and_then(Value::as_bool).unwrap_or(false) => {
                        let area = args.get("area").and_then(Value::as_array).and_then(|a| {
                            let v: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
                            (v.len() == 4).then(|| [v[0], v[1], v[2], v[3]])
                        });
                        Some(crate::machine::JogFloor { z, area })
                    }
                    _ => None,
                };
                m.set_jog_floor(f).and(null)
            }
            "jog_floor_ok" => m.jog_floor_ok().and(null),
            "jog_alive" => m.jog_alive(args.get("seq").and_then(Value::as_u64)).and(null),
            "jog_to" => {
                let feed = arg_f64(args, "feed").unwrap_or(1000.0);
                let machine = args.get("machine").and_then(Value::as_bool).unwrap_or(false);
                let mut line = format!("$J=G90G21{}", if machine { "G53" } else { "" });
                for k in ["x", "y", "z"] {
                    if let Some(v) = arg_f64(args, k) {
                        line.push_str(&format!("{}{:.3}", k.to_uppercase(), v));
                    }
                }
                line.push_str(&format!("F{feed:.0}"));
                m.jog_line(&line).and(null)
            }
            "set_zero" => {
                let axes = args.get("axes").and_then(Value::as_str).unwrap_or("XYZ").to_uppercase();
                let mut line = "G10L20P0".to_string();
                for a in ['X', 'Y', 'Z'] {
                    if axes.contains(a) {
                        let v = args.get("value").and_then(|v| v.get(a.to_ascii_lowercase().to_string())).and_then(Value::as_f64).unwrap_or(0.0);
                        line.push_str(&format!("{a}{:.3}", on_a_machine(v)?));
                    }
                }
                m.send_lines(vec!["G21".into(), line], "Set zero").and(null)
            }
            "goto_zero" => {
                let axes = args.get("axes").and_then(Value::as_str).unwrap_or("XY").to_uppercase();
                self.zero_ok([true; 3])?;
                let mut lines = vec!["G21G90".to_string(), format!("G53G0Z{:.3}", self.travel_z()), "G0X0Y0".into()];
                if axes.contains('Z') {
                    lines.push("G0Z0".into());
                }
                m.send_lines(lines, "Go to zero").and(null)
            }
            "move_xy" => {
                // Rapid to a work XY: lift Z to the safe machine height first, never move Z down.
                let x = on_a_machine(arg_f64(args, "x").ok_or("missing x")?)?;
                let y = on_a_machine(arg_f64(args, "y").ok_or("missing y")?)?;
                // A click past the end of travel goes as far as is safe instead of being refused
                // halfway (after Z has already gone up): keep `FAR_MARGIN` inside the far end and
                // 1 mm inside the home end, in machine coordinates.
                self.zero_ok([true; 3])?;
                let snap = m.snapshot();
                let clamp = |w: f64, i: usize| match snap.range[i].filter(|_| !snap.no_home) {
                    Some([lo, hi]) => {
                        let far = crate::machine::FAR_MARGIN;
                        let (lo, hi) = if snap.home_low[i] { (lo + 1.0, hi - far) } else { (lo + far, hi - 1.0) };
                        (w + snap.wco[i]).clamp(lo.min(hi), hi) - snap.wco[i]
                    }
                    None => w,
                };
                let (x, y) = (clamp(x, 0), clamp(y, 1));
                let lines = vec!["G21G90".to_string(), format!("G53G0Z{:.3}", self.travel_z()), format!("G0X{x:.3}Y{y:.3}")];
                m.send_lines(lines, "Move here").and(null)
            }
            "move_machine_xy" => {
                // Rapid to a machine XY (a saved spot, or the home corner): Z goes up to the
                // safe machine height first and is never moved down.
                let snap = m.snapshot();
                let label = args.get("label").and_then(Value::as_str).unwrap_or("Go to spot");
                self.has_home(label)?;
                let (x, y) = if args.get("front").and_then(Value::as_bool).unwrap_or(false) {
                    let [x, y] = self.front_spot()?;
                    (x, y)
                } else if args.get("home").and_then(Value::as_bool).unwrap_or(false) {
                    let [x, y] = crate::macros::home_spot(&snap);
                    (x, y)
                } else {
                    (arg_f64(args, "x").ok_or("missing x")?, arg_f64(args, "y").ok_or("missing y")?)
                };
                let lines = vec!["G21G90".to_string(), format!("G53G0Z{:.3}", self.safe_z()), format!("G53G0X{x:.3}Y{y:.3}")];
                m.send_lines(lines, label).and(null)
            }
            "set_wcs" => {
                let wcs = arg_str(args, "wcs")?.to_uppercase();
                if !matches!(wcs.as_str(), "G54" | "G55" | "G56" | "G57" | "G58" | "G59") {
                    return Err("WCS must be G54-G59".into());
                }
                m.send_line(&wcs).and(null)
            }
            "refresh" => {
                let what = args.get("what").and_then(Value::as_str).unwrap_or("settings");
                let line = match what {
                    "settings" => "$$",
                    "offsets" => "$#",
                    "modal" => "$G",
                    "info" => "$I",
                    _ => return Err("unknown refresh".into()),
                };
                m.send_line(line).and(null)
            }
            "set_setting" => {
                let key = arg_str(args, "key")?;
                let value = args.get("value").map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).ok_or("missing value")?;
                if !key.starts_with('$') || key[1..].parse::<u32>().is_err() {
                    return Err("Setting key must look like $110".into());
                }
                m.send_line(&format!("{key}={value}")).and(null)
            }
            "live_list" => Ok(self.live_list()),
            // The desktop app answers this itself, with the commit it was built from.
            "build_info" => Ok(json!({ "version": env!("CARGO_PKG_VERSION") })),
            "live_set" => {
                let id = arg_str(args, "id")?;
                {
                    let mut fs = self.machine.filters().lock().unwrap();
                    let f = fs.iter_mut().find(|f| f.id() == id).ok_or_else(|| format!("No live filter {id} for this job"))?;
                    f.set(args.get("enabled").and_then(Value::as_bool), args.get("params"))?;
                }
                Ok(self.live_list())
            }
            "fw_backup" => self.fw_backup(),
            c if c.starts_with("calib_") => crate::calibrate::call(self, c, args),
            "fw_backups" => self.fw_backups(),
            "fw_backup_get" => {
                let name = arg_str(args, "name")?;
                if name.contains(['/', '\\']) || !name.ends_with(".json") {
                    return Err("Bad backup name".into());
                }
                let s = fs::read_to_string(self.data_dir.join("backups").join(name)).map_err(|e| e.to_string())?;
                serde_json::from_str(&s).map_err(|e| e.to_string())
            }
            "load_job" => self.load_text(arg_str(args, "name")?, arg_str(args, "text")?),
            "open_path" => self.open_path(Path::new(arg_str(args, "path")?)),
            "c2d_extract" => self.open_path(Path::new(arg_str(args, "path")?)),
            "c2d_open_bytes" => {
                use base64::Engine;
                let name = arg_str(args, "name")?.to_string();
                let bytes = base64::engine::general_purpose::STANDARD.decode(arg_str(args, "b64")?).map_err(|e| format!("{name}: {e}"))?;
                as_file("c2d", &bytes, |tmp| self.open_c2d(tmp, &name))
            }
            "cam_open" => {
                let job = gantry_cam::job::open_with(Path::new(arg_str(args, "path")?), args.get("up").and_then(|v| v.as_str()))?;
                Ok(serde_json::to_value(job).unwrap())
            }
            "cam_open_bytes" => {
                use base64::Engine;
                let name = arg_str(args, "name")?.to_string();
                let bytes = base64::engine::general_purpose::STANDARD.decode(arg_str(args, "b64")?).map_err(|e| format!("{name}: {e}"))?;
                let mut job = if name.to_lowercase().ends_with(".c2d") {
                    as_file("c2d", &bytes, gantry_cam::job::Job::from_c2d)?
                } else {
                    gantry_cam::job::read(&name, &bytes, args.get("up").and_then(|v| v.as_str()))?
                };
                // A drawing goes by its file's name. RouterCraft's own job has one inside.
                if !name.to_lowercase().ends_with(".gcam") {
                    job.name = name;
                }
                Ok(serde_json::to_value(job).unwrap())
            }
            "stock_paint_step" => {
                // Painted areas of the stock, from the coloured top faces of a STEP model.
                use base64::Engine;
                let name = arg_str(args, "name")?.to_string();
                let bytes = base64::engine::general_purpose::STANDARD.decode(arg_str(args, "b64")?).map_err(|e| format!("{name}: {e}"))?;
                let p = gantry_cam::step::paint(&String::from_utf8_lossy(&bytes), args.get("up").and_then(|v| v.as_str())).map_err(|e| format!("{name}: {e}"))?;
                Ok(serde_json::to_value(p).unwrap())
            }
            "cam_generate" => {
                let job: gantry_cam::job::Job = serde_json::from_value(args.get("job").cloned().ok_or("missing 'job'")?).map_err(|e| format!("Bad CAM job: {e}"))?;
                // Keep the last job so the CAM tab comes back the way it was left.
                let _ = self.write_json("cam-last.json", &serde_json::to_value(&job).unwrap());
                let out = gantry_cam::job::generate(&job)?;
                let notes = self.cam_notes(&job, &out);
                let mut res = json!({ "gcode": out.gcode, "toolpaths": out.toolpaths, "notes": notes });
                if args.get("load").and_then(Value::as_bool).unwrap_or(false) {
                    if out.made() == 0 {
                        return Err(format!("No toolpaths were made, so nothing was loaded. {}", notes.join(" ")));
                    }
                    res["analysis"] = self.load_made(&format!("{}.nc", camjobs::stem(&job.name)), &out.gcode, notes)?;
                }
                Ok(res)
            }
            // The finished part, simulated: the job's G-code cut into its stock with each
            // toolpath's own bit. Same wire format as the `heightmap` tool (u16 base64).
            "cam_simulate" => {
                use gantry_tools::heightmap::{Cutter, Stock, StockSpec};
                let mut job: gantry_cam::job::Job = serde_json::from_value(args.get("job").cloned().ok_or("missing 'job'")?).map_err(|e| format!("Bad CAM job: {e}"))?;
                // The picture is drawn in the stock's own frame, wherever the board was measured.
                (job.stock.x, job.stock.y, job.stock.z) = (0.0, 0.0, 0.0);
                let out = gantry_cam::job::generate(&job)?;
                let a = gantry_tools::gcode::analyze("simulate.nc", &out.gcode, self.rapid_rate());
                let (w, d, t) = (job.stock.width, job.stock.height, job.stock.thickness.max(0.1));
                if !(w > 0.0 && d > 0.0) {
                    return Err("Set the stock size first.".into());
                }
                let lib = crate::jobtools::tool_library(self);
                // Each bit in the G-code under the T number it has there; the library's entry for
                // it when that describes the same bit in more detail (a V-bit's tip).
                let cutters: Vec<(u32, Cutter)> = out
                    .bits
                    .iter()
                    .map(|(n, t)| {
                        let c = match t.kind {
                            2 => Cutter::V { diameter: t.diameter, angle: if t.angle > 0.0 { t.angle * 2.0 } else { 90.0 }, tip: 0.0 },
                            1 => Cutter::Ball { diameter: t.diameter },
                            _ => Cutter::Flat { diameter: t.diameter },
                        };
                        let ours = crate::jobtools::tool_by_number(&lib, t.number.max(0) as u32).and_then(crate::cutsim::cutter_from_library);
                        (*n as u32, ours.filter(|l| crate::cutsim::same_bit(l, &c)).unwrap_or(c))
                    })
                    .collect();
                let default = cutters.first().map(|c| c.1).unwrap_or(Cutter::Flat { diameter: 6.35 });
                let full = StockSpec { x0: 0.0, y0: 0.0, width: w, depth: d, top: 0.0, bottom: -t, resolution: 1.0 };
                let nodes = args.get("max_nodes").and_then(Value::as_f64).unwrap_or(crate::toolhost::PREVIEW_NODES).clamp(20_000.0, 40_000_000.0);
                let max_side = args.get("max_side").and_then(Value::as_f64).unwrap_or(16384.0).clamp(256.0, 65536.0) as usize;
                let rmax = cutters.iter().map(|c| c.1.radius()).fold(default.radius(), f64::max);
                let mut spec = full.cut_region(&a, rmax + 1.0, 1.0).unwrap_or(full);
                spec.resolution = spec.spacing_for(nodes, crate::toolhost::PREVIEW_FINEST);
                // Where each toolpath starts, as a segment index, for the play bar's marks.
                let mut marks = vec![];
                for (i, l) in out.gcode.lines().enumerate() {
                    if let Some(rest) = l.trim().strip_prefix("(Toolpath: ") {
                        let name = rest.rsplit_once(" [").map(|(n, _)| n).unwrap_or(rest).trim_end_matches(')');
                        marks.push(json!({ "name": name, "seg": a.seg_for_line(i as u32 + 1) }));
                    }
                }
                let total = a.seg_count();
                let n = args.get("upto").and_then(Value::as_u64).map(|u| u as usize).unwrap_or(total).min(total);
                // Played forward, only the new moves are cut, and only the changed tiles are sent.
                let key_src = format!("{}|{nodes}|{max_side}", args.get("job").map(|j| j.to_string()).unwrap_or_default());
                let mut guard = CAM_SIM.lock().unwrap_or_else(|e| e.into_inner());
                let reuse = guard.as_ref().is_some_and(|c| c.src == key_src && c.seg <= n);
                if !reuse {
                    *guard = Some(CamSimCache {
                        src: key_src,
                        key: CAM_SIM_KEY.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                        seg: 0,
                        stock: Stock::new_limited(spec, gantry_tools::heightmap::MAX_NODES, max_side),
                    });
                }
                let c = guard.as_mut().expect("just set");
                let in_sync = reuse && args.get("have_key").and_then(Value::as_u64) == Some(c.key) && args.get("have_seg").and_then(Value::as_u64) == Some(c.seg as u64);
                let dirty = c.stock.cut_job_range(&a, c.seg..n, &default, &cutters);
                c.seg = n;
                // The bit's tip at the end of the last move cut (for the play bar).
                let tip = if n > 0 { let k = (n - 1) * 6; a.segs.get(k + 3..k + 6).map(|v| json!([v[0], v[1], v[2]])) } else { None };
                let mut data = crate::cutsim::grid_json(&c.stock);
                data["stock"] = json!({ "x0": 0.0, "y0": 0.0, "width": w, "depth": d, "top": 0.0, "bottom": -t });
                data["bits"] = Value::Array(cutters.iter().map(|(n, c)| crate::cutsim::bit_json(Some(*n), c, "toolpath", None)).collect());
                data["key"] = json!(c.key);
                data["seg"] = json!(n);
                if in_sync {
                    data["patch"] = match dirty {
                        None => Value::Null,
                        Some(r) => crate::cutsim::tiles_json(&c.stock.depth_tiles(Some(r))),
                    };
                } else {
                    let tiles = crate::cutsim::tiles_json(&c.stock.depth_tiles(None));
                    for k in ["tile", "tiles", "depth_b64"] {
                        data[k] = tiles[k].clone();
                    }
                }
                Ok(json!({ "toolpaths": out.toolpaths, "notes": self.cam_notes(&job, &out), "segs": total, "marks": marks, "tip": tip, "est_ms": a.est_ms, "data": data }))
            }
            // Saved CAM jobs (camjobs.rs), or a copy anywhere on this computer with `path`.
            "cam_jobs_list" => Ok(camjobs::list(self)),
            "cam_job_save" => {
                let v = args.get("job").cloned().ok_or("missing 'job'")?;
                let job: gantry_cam::job::Job = serde_json::from_value(v.clone()).map_err(|e| format!("Bad CAM job: {e}"))?;
                let text = serde_json::to_string_pretty(&v).unwrap();
                let s = |k: &str| args.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
                if let Some(path) = s("path") {
                    files::save(Path::new(path), &text).map_err(|e| format!("Couldn't save {path}: {e}"))?;
                    return Ok(json!({ "path": path }));
                }
                let r = camjobs::save(self, &text, &job.name, s("file"), s("seen"))?;
                Ok(json!({ "file": r.file, "stamp": r.stamp, "moved": r.moved }))
            }
            "cam_job_open" => {
                let (job, stamp) = camjobs::open(self, arg_str(args, "file")?)?;
                Ok(json!({ "job": job, "stamp": stamp }))
            }
            "cam_job_delete" => camjobs::delete(self, arg_str(args, "file")?).and(null),
            // Shape editing on the CAM page: offset, weld / subtract / overlap.
            "cam_offset" => {
                let polys = cam_polys(args.get("polys"))?;
                let d = args.get("dist").and_then(Value::as_f64).ok_or("missing 'dist'")?;
                Ok(cam_polys_json(&gantry_cam::edit::offset(&polys, d)?))
            }
            "cam_boolean" => {
                let shapes = args.get("shapes").and_then(Value::as_array).ok_or("missing 'shapes'")?;
                let shapes = shapes.iter().map(|s| cam_polys(Some(s))).collect::<Result<Vec<_>, _>>()?;
                let op = match arg_str(args, "op")? {
                    "weld" => gantry_cam::edit::Op::Weld,
                    "subtract" => gantry_cam::edit::Op::Subtract,
                    "overlap" => gantry_cam::edit::Op::Overlap,
                    o => return Err(format!("Unknown shape operation {o}")),
                };
                Ok(cam_polys_json(&gantry_cam::edit::boolean(&shapes, op)?))
            }
            "cam_fonts" => Ok(serde_json::to_value(gantry_cam::text::fonts()).unwrap()),
            "cam_text" => {
                let num = |k: &str, d: f64| args.get(k).and_then(Value::as_f64).unwrap_or(d);
                let spec = gantry_cam::text::TextSpec {
                    text: arg_str(args, "text")?,
                    font_path: arg_str(args, "font_path")?,
                    font_index: args.get("font_index").and_then(Value::as_u64).unwrap_or(0) as u32,
                    height: num("height", 25.4),
                    spacing: num("spacing", 0.0),
                    line_gap: num("line_gap", 1.4),
                    align: match args.get("align").and_then(Value::as_str).unwrap_or("left") {
                        "center" => gantry_cam::text::Align::Center,
                        "right" => gantry_cam::text::Align::Right,
                        _ => gantry_cam::text::Align::Left,
                    },
                    at: [num("x", 0.0), num("y", 0.0)],
                };
                let letters = gantry_cam::text::outline(&spec)?;
                Ok(cam_polys_json(&letters.concat()))
            }
            "cam_last" => Ok(self.read_json("cam-last.json").and_then(|v| serde_json::from_value::<gantry_cam::job::Job>(v).ok()).map(|j| json!(j.tidy())).unwrap_or(Value::Null)),
            "cam_save_last" => {
                let v = args.get("job").cloned().ok_or("missing 'job'")?;
                self.write_json("cam-last.json", &v).and(null)
            }
            "c2d_watch" => {
                let folder = args.get("folder").and_then(Value::as_str).filter(|s| !s.is_empty()).map(PathBuf::from);
                self.host.c2d_watch(folder).and(null)
            }
            "get_job" => Ok(self.job.lock().unwrap().as_ref().map(|j| j.analysis.clone()).unwrap_or(Value::Null)),
            "job_start" => {
                let from = args.get("from_line").and_then(Value::as_u64).map(|n| n as usize);
                if !args.get("confirm_hits").and_then(Value::as_bool).unwrap_or(false) {
                    let hits = self.screw_hits()?;
                    if !hits.is_empty() {
                        return Err(format!("This job runs into a screw or clamp ({}). Confirm to start anyway.", hits.join(", ")));
                    }
                }
                if !args.get("confirm_laser").and_then(Value::as_bool).unwrap_or(false) && self.router_in_laser_mode() {
                    return Err(LASER_MODE.into());
                }
                // The settings may have been read since the file was opened: re-plan the time.
                if let Some(an) = self.job_struct() {
                    let _ = m.set_estimate(crate::jobtools::make_estimate(self, &an));
                }
                self.sync_keepout();
                m.set_bit_ready(args.get("bit_ready").and_then(Value::as_bool).unwrap_or(false))?;
                // At a bit change the spindle comes to the front centre, like the Change bit
                // button (Settings can turn that off). Only on a homed machine with known travel.
                let wanted = self.prefs().get("bitChangeFront").and_then(Value::as_bool).unwrap_or(true) && m.snapshot().homed;
                let park = self.front_spot().ok().filter(|_| wanted).map(|[x, y]| [x, y, self.safe_z()]);
                m.set_change_park(park)?;
                m.start(from).and(null)
            }
            "job_check" => m.check().and(null),
            "job_pause" => if args.get("spindle_off").and_then(Value::as_bool).unwrap_or(false) { m.pause_spindle_off() } else { m.pause() }.and(null),
            "job_resume" => m.resume().and(null),
            "job_free_to_jog" => m.free_to_jog().and(null),
            "job_stop" => if args.get("moves_first").and_then(Value::as_bool).unwrap_or(false) { m.stop_moves_first() } else { m.stop() }.and(null),
            // Stop moving, keep the job: pauses a running one, router off. At a bit change only
            // the user's own move (a measurement, a macro) ends.
            "halt" => m.halt().and(null),
            // The loaded job as it will run (a leveled copy included), to save it as a file.
            "job_text" => {
                let j = self.job.lock().unwrap();
                let j = j.as_ref().ok_or("No job is loaded.")?;
                Ok(json!({ "name": j.name, "text": j.text }))
            }
            // Saves copies of job files (the whole job list) into a new folder in Downloads.
            "job_export" => export_files(&self.data_dir, args),
            "job_unload" => {
                m.unload()?;
                *self.job.lock().unwrap() = None;
                null
            }
            "macros_list" => Ok(self.macros()),
            "macros_save" => {
                let v = args.get("macros").cloned().filter(Value::is_array).ok_or("missing macros")?;
                self.write_json("macros.json", &v).and(null)
            }
            "macros_import" => {
                let text = match (args.get("json").and_then(Value::as_str), args.get("path").and_then(Value::as_str)) {
                    (Some(j), _) => j.to_string(),
                    (None, Some(p)) => fs::read_to_string(p).map_err(|e| e.to_string())?,
                    _ => return Err("give json or path".into()),
                };
                let imported = crate::macros::import(&text)?;
                let mut all = self.macros().as_array().cloned().unwrap_or_default();
                for mac in imported.as_array().unwrap() {
                    let name = mac.get("name").cloned();
                    all.retain(|x| x.get("name") != name.as_ref());
                    all.push(mac.clone());
                }
                let all = Value::Array(all);
                self.write_json("macros.json", &all)?;
                Ok(all)
            }
            "macro_run" => {
                let name = arg_str(args, "name")?;
                let macros = self.macros();
                let mac = macros
                    .as_array()
                    .and_then(|a| a.iter().find(|x| x.get("name").and_then(Value::as_str) == Some(name)))
                    .ok_or_else(|| format!("No macro called {name}"))?;
                let gcode = mac.get("gcode").and_then(Value::as_str).unwrap_or("");
                crate::macros::check_plain(gcode)?;
                m.send_lines(gcode.lines().map(String::from).collect(), name).and(null)
            }
            "prefs_get" => Ok(self.prefs()),
            "job_origin" => Ok(self.trace_origin.lock().unwrap().as_ref().map(|(n, ..)| json!(n)).unwrap_or(Value::Null)),
            "job_restore" => {
                let Some((name, text, notes)) = self.trace_origin.lock().unwrap().clone() else {
                    return Err("There is no job to go back to.".into());
                };
                self.load_noted(&name, &text, notes)
            }
            "bitsetter_state" => {
                let st = crate::toolhost::bitsetter_state(self);
                let plan = match st.plan(m.snapshot().wco[2]) {
                    gantry_tools::probe::BitPlan::Reference => "reference",
                    gantry_tools::probe::BitPlan::Shift => "shift",
                    gantry_tools::probe::BitPlan::Ask => "ask",
                };
                Ok(json!({ "measured": st.reference_mz.is_some(), "plan": plan }))
            }
            "prefs_set" => {
                let v = args.get("prefs").filter(|v| v.is_object()).cloned().ok_or("missing prefs")?;
                self.write_json("prefs.json", &v)?;
                self.apply_guard_prefs();
                Ok(Value::Null)
            }
            // Only what changed, so two screens can't undo each other's settings.
            "prefs_patch" => {
                let patch = args.get("patch").and_then(Value::as_object).cloned().ok_or("missing patch")?;
                self.patch_prefs(|p| {
                    for (k, v) in &patch {
                        p[k] = v.clone();
                    }
                })?;
                self.apply_guard_prefs();
                self.emit(Event::Prefs { patch: Value::Object(patch), from: args.get("from").and_then(Value::as_str).map(String::from) });
                Ok(Value::Null)
            }
            "screws_list" => Ok(self.read_json("screws.json").unwrap_or_else(|| json!([]))),
            "screws_set" => {
                let v = args.get("screws").cloned().ok_or("missing screws")?;
                // One that can't be read would leave the job unchecked for all of them.
                let screws: Vec<gantry_tools::screws::Screw> = serde_json::from_value(v).map_err(|e| format!("a mark can't be read ({e})"))?;
                let v = json!(screws);
                self.write_json("screws.json", &v)?;
                Ok(v)
            }
            c if c.starts_with("pendant_") => crate::pendant::call(self, self.me.get().ok_or("not ready")?, &self.pendant, c, args),
            c if c.starts_with("agent_") => crate::agent::call(self, &self.agent, c, args),
            c if c.starts_with("level_") => crate::level::call(self, &self.level, c, args),
            c if crate::jobtools::handles(c) => crate::jobtools::call(self, c, args),
            "tools_list" => crate::toolhost::list(self),
            "tool_run" => crate::toolhost::run(self, arg_str(args, "id")?, args.get("inputs").cloned().unwrap_or(json!({}))),
            "get_state" => {
                for n in std::mem::take(&mut *self.notes.lock().unwrap()) {
                    self.emit(crate::events::console("error", n.clone()));
                    self.emit(toast("error", n));
                }
                let mut o = self.state();
                o["analysis"] = self.job_analysis().unwrap_or(Value::Null);
                Ok(o)
            }
            "snapshot" => {
                let s = m.snapshot();
                Ok(json!({ "connected": s.connected, "state": s.state, "job_state": s.job_state.as_str() }))
            }
            _ => Err(format!("unknown command '{cmd}'")),
        }
    }

    /// The last event of each kind: what a screen needs to catch up.
    pub(crate) fn state(&self) -> Value {
        Value::Object(self.last.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    }

    /// Screw/clamp marks the current job runs into, as short descriptions.
    fn screw_hits(&self) -> Result<Vec<String>, String> {
        let p = self.prefs();
        let g = |k: &str, d: f64| p.get(k).and_then(Value::as_f64).unwrap_or(d);
        let inputs = json!({ "bit_dia": g("bitDiaMm", 6.35), "head_dia": g("headDiaMm", 10.2), "extra": g("extraMm", 3.2) });
        let r = crate::toolhost::run(self, "screw_check", inputs);
        let Ok(v) = r else { return Ok(vec![]) };
        Ok(v.get("warnings").and_then(Value::as_array).map(|a| a.iter().filter_map(|w| w.as_str().map(String::from)).collect()).unwrap_or_default())
    }

    /// Is the controller in laser mode (`$32=1`) while the loaded job looks like one for a
    /// router: it turns the spindle on and feeds down into the work? (A laser burns at one
    /// height.) Laser mode switches the output off for every rapid.
    fn router_in_laser_mode(&self) -> bool {
        let on = self.machine.snapshot().settings.get("$32").and_then(|v| v.trim().parse::<f64>().ok()).is_some_and(|v| v != 0.0);
        let plunges = || self.job_struct().and_then(|a| a.bounds).is_some_and(|b| b.max[2] - b.min[2] > 0.01);
        let spins = |text: &str| {
            text.lines().filter_map(gantry_tools::gcode::clean_line).any(|l| {
                crate::job::words(&l).iter().any(|(c, v)| *c == 'M' && v.parse::<f64>().is_ok_and(|n| n == 3.0 || n == 4.0))
            })
        };
        on && plunges() && self.job_text().is_some_and(|(_, t)| spins(&t))
    }

    pub(crate) fn job_text(&self) -> Option<(String, String)> {
        self.job_copy().map(|(name, text, _)| (name, text))
    }

    pub(crate) fn job_copy(&self) -> Option<JobCopy> {
        self.job.lock().unwrap().as_ref().map(|j| (j.name.clone(), j.text.clone(), j.notes.clone()))
    }

    pub(crate) fn job_struct(&self) -> Option<Arc<gantry_tools::gcode::Analysis>> {
        self.job.lock().unwrap().as_ref().map(|j| j.parsed.clone())
    }

    /// Tell the machine thread where the BitSetter is (from Settings), so only the measurement
    /// may lower the tool there.
    pub(crate) fn sync_keepout(&self) {
        let _ = self.machine.set_keepout(crate::toolhost::bitsetter_keepout(self));
    }

    pub(crate) fn expect_bitsetter(&self, lines: &[String]) {
        *self.pending_bitsetter.lock().unwrap() = Some(lines.join("\n"));
    }

    /// After a BitSetter block finishes cleanly, store the last probe Z as the reference.
    fn watch_bitsetter(&self, before: u64) {
        let m = self.machine.clone();
        let path = self.data_dir.join("bitsetter.json");
        let sink = self.sink.clone();
        *self.pending_bitsetter.lock().unwrap() = None;
        let tool = None;
        std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            while t0.elapsed() < std::time::Duration::from_secs(300) {
                let s = m.snapshot();
                if s.blocks_done > before {
                    match (s.last_block_ok, s.last_probe) {
                        (true, Some((pos, true))) => {
                            // Let a status report bring the new work offset in before noting it.
                            std::thread::sleep(std::time::Duration::from_millis(600));
                            // The last saved measurement, to say how this bit compares.
                            let prev = fs::read_to_string(&path)
                                .ok()
                                .and_then(|t| serde_json::from_str::<gantry_tools::probe::BitSetterState>(&t).ok())
                                .and_then(|p| p.reference_mz);
                            let mut st = gantry_tools::probe::BitSetterState::default();
                            st.record(pos[2], tool);
                            st.wco_z = Some(m.snapshot().wco[2]);
                            let _ = files::save_json(&path, &serde_json::to_value(&st).unwrap_or_default());
                            sink(toast("info", bit_compare(pos[2], prev)));
                        }
                        _ => sink(toast("warn", "The BitSetter run didn't finish, so the reference wasn't changed.")),
                    }
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
    }

    pub(crate) fn job_analysis(&self) -> Option<Value> {
        self.job.lock().unwrap().as_ref().map(|j| j.analysis.clone())
    }

    pub(crate) fn read_data(&self, file: &str) -> Option<Value> {
        self.read_json(file)
    }


}

/// How far a short XY trip lifts Z first (2 in).
const TRAVEL_LIFT_MM: f64 = 50.8;

/// Toast text after a BitSetter measurement: how the bit compares with the last one saved.
/// A higher touch (machine Z closer to 0) means the bit sticks out further.
pub(crate) fn bit_compare(touch_mz: f64, prev_mz: Option<f64>) -> String {
    let Some(p) = prev_mz else { return format!("Bit measured (machine Z {touch_mz:.3} mm). Nothing saved before to compare with.") };
    let d = touch_mz - p;
    if d.abs() < 0.005 {
        return format!("Bit measured: same length as the last bit (difference {d:+.3} mm).");
    }
    let which = if d > 0.0 { "longer" } else { "shorter" };
    format!("Bit measured: {:.3} mm ({:.4} in) {which} than the last bit.", d.abs(), d.abs() / 25.4)
}

/// UTC date-time from unix seconds: "2026-11-12 23:40" (or "20261112-234005" for file names).
pub(crate) fn stamp(secs: u64, pretty: bool) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil from days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    let (h, mi, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    if pretty {
        format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02} UTC")
    } else {
        format!("{y:04}{m:02}{d:02}-{h:02}{mi:02}{s:02}")
    }
}

#[cfg(test)]
mod stamp_tests {
    #[test]
    fn stamps() {
        assert_eq!(super::stamp(0, false), "19700101-000000");
        assert_eq!(super::stamp(1_794_526_800, true), "2026-11-12 23:40 UTC");
    }
}

/// What a browser sent, as a file for as long as `read` needs it.
fn as_file<T>(ending: &str, bytes: &[u8], read: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
    use std::io::Write;
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!("gantry-{}-{n}-{t}.{ending}", std::process::id()));
    // `create_new`: never through a link somebody else put there.
    let r = fs::OpenOptions::new().write(true).create_new(true).open(&tmp).and_then(|mut f| f.write_all(bytes)).map_err(|e| format!("Couldn't put the file in {} to read it: {e}", tmp.display())).and_then(|_| read(&tmp));
    let _ = fs::remove_file(&tmp);
    r
}

fn cam_polys(v: Option<&Value>) -> Result<Vec<gantry_cam::geom::Poly>, String> {
    let list: Vec<gantry_cam::job::ShapePoly> = serde_json::from_value(v.cloned().ok_or("missing shape outlines")?).map_err(|e| format!("Bad outline: {e}"))?;
    Ok(list.into_iter().map(|p| gantry_cam::geom::Poly { pts: p.pts, closed: p.closed }).collect())
}

fn cam_polys_json(v: &[gantry_cam::geom::Poly]) -> Value {
    Value::Array(v.iter().map(|p| json!({ "pts": p.pts, "closed": p.closed })).collect())
}

#[cfg(test)]
mod bit_compare_tests {
    use super::bit_compare;
    #[test]
    fn says_how_the_bit_compares() {
        assert!(bit_compare(-80.0, None).contains("Nothing saved"));
        assert!(bit_compare(-80.0, Some(-80.002)).contains("same length"));
        assert!(bit_compare(-79.5, Some(-80.0)).contains("0.500 mm (0.0197 in) longer"));
        assert!(bit_compare(-81.0, Some(-80.0)).contains("1.000 mm (0.0394 in) shorter"));
    }
}

/// `"from": "pendant"` marks a jog or jog stop from the phone; anything else is the desktop.
fn jog_source(args: &Value) -> crate::machine::JogSource {
    match args.get("from").and_then(Value::as_str) {
        Some("pendant") => crate::machine::JogSource::Pendant,
        _ => crate::machine::JogSource::Desktop,
    }
}

/// `{folder, files: [{name, text}]}`: writes each file into `Downloads/<folder>` (a new folder
/// each time; a number is added when the name is taken). Names are reduced to a plain file
/// name, so nothing can be written anywhere else.
fn export_files(data_dir: &Path, args: &Value) -> Result<Value, String> {
    let plain = |s: &str| -> String {
        let s = s.rsplit(['/', '\\']).next().unwrap_or("");
        let s: String = s.chars().map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c }).take(150).collect();
        let s = s.trim().trim_matches('.').trim().replace("..", "_");
        // A device name (CON, COM3) is a fine job name in the shop, but not for a file on Windows.
        if s.is_empty() || files::plain_name(&s).is_some() { s } else { format!("_{s}") }
    };
    let list = args.get("files").and_then(Value::as_array).filter(|f| !f.is_empty()).ok_or("There is nothing to save.")?;
    let folder = plain(args.get("folder").and_then(Value::as_str).unwrap_or("RouterCraft job files"));
    let folder = if folder.is_empty() { "RouterCraft job files".to_string() } else { folder };
    let root = crate::seriallog::downloads_dir(data_dir);
    let mut dir = root.join(&folder);
    let mut n = 2;
    while dir.exists() {
        dir = root.join(format!("{folder} ({n})"));
        n += 1;
    }
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut saved = vec![];
    for f in list {
        let name = plain(f.get("name").and_then(Value::as_str).unwrap_or(""));
        let text = f.get("text").and_then(Value::as_str).ok_or("a file has no text")?;
        if name.is_empty() {
            return Err("a file has no name".into());
        }
        // Two files with the same name (job.nc from two folders of a zip, or names that only
        // differ in capitals, which Windows treats as one) each get their own file: the second
        // becomes "job (2).nc" instead of replacing the first.
        let (stem, ext) = match name.rfind('.') {
            Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
            _ => (name.clone(), String::new()),
        };
        let mut name = name;
        let mut k = 2;
        while saved.iter().any(|s: &String| s.eq_ignore_ascii_case(&name)) {
            name = format!("{stem} ({k}){ext}");
            k += 1;
        }
        let path = dir.join(&name);
        fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        saved.push(name);
    }
    Ok(json!({ "dir": dir.to_string_lossy(), "files": saved }))
}
