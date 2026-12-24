// Tells the user about a newer version, and installs it when they say so.
//
// Once a day, and when somebody presses "Check for update", it asks GitHub's public API for the newest
// release. The request carries this program's own version and nothing about the user, the computer, the
// machine or the jobs. A switch in Settings (`updateCheck`) turns the daily look off.
//
// "Update now" downloads this computer's file of that release and compares it with the release's
// SHA256SUMS.txt. How it goes on depends on how this program got here, see `Kind`. Nothing is installed
// while the machine does something.
use gantry_core::api::Api;
use gantry_core::files;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, File, TryLockError};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The project on GitHub.
const REPO: &str = "sidewinderzz/RouterCraft";
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// What is known about updates, in RouterCraft's data folder.
const KEPT: &str = "update.json";
/// The folder there that a download goes to.
const FOLDER: &str = "update";
/// Every open RouterCraft holds this file, see `Updater::alone`.
const OPEN: &str = "update.lock";
/// The file of a release with the checksums of the others.
const SUMS: &str = "SHA256SUMS.txt";
/// Why an update has to wait, see `Updater::alone`.
const ANOTHER: &str = "Another RouterCraft window is open. Close it first.";
/// Nothing larger is downloaded.
const MAX_SIZE: u64 = 300_000_000;
const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;
/// "Remind me later".
const LATER_MS: u64 = 3 * DAY_MS;
/// First look after start, so opening RouterCraft stays quick.
const FIRST_LOOK_AFTER: Duration = Duration::from_secs(20);
/// How often to see whether a look is due. A computer that slept through it catches up then.
const TICK: Duration = Duration::from_secs(10 * 60);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// True while the machine is doing anything.
fn busy(api: &Api) -> bool {
    let s = api.machine().snapshot();
    s.job_state.active()
        || s.block_running
        || (s.connected && matches!(s.state.split(':').next().unwrap_or(""), "Run" | "Jog" | "Home" | "Hold" | "Door"))
}

/// How this program got onto the computer. That decides how a new version gets there.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// By the Windows installer. The new version comes with one too, which puts its files over the old
    /// ones and starts them.
    Installer,
    /// As a Debian package. Only the system's package manager may change it, so the user gets the command.
    Package,
    /// Built from source, or copied here: the download page is all there is.
    Other,
}

impl Kind {
    fn here() -> Kind {
        let exe = std::env::current_exe().unwrap_or_default();
        if cfg!(windows) && exe.with_file_name("uninstall.exe").is_file() {
            Kind::Installer
        } else if cfg!(target_os = "linux") && exe.parent() == Some(Path::new("/usr/bin")) && Path::new("/usr/bin/dpkg").is_file() {
            Kind::Package
        } else {
            Kind::Other
        }
    }

    /// How the name of the right file ends. The release workflow makes sure that a release has all four.
    fn ending(self, arch: &str) -> Option<&'static str> {
        match (self, arch) {
            (Kind::Installer, "x86_64") => Some("_x64-setup.exe"),
            (Kind::Installer, "aarch64") => Some("_arm64-setup.exe"),
            (Kind::Package, "x86_64") => Some("_amd64.deb"),
            (Kind::Package, "aarch64") => Some("_arm64.deb"),
            _ => None,
        }
    }
}

/// A release, as far as this program is concerned.
#[derive(Clone, Debug, PartialEq)]
struct Release {
    version: String,
    /// What is new in it, in Markdown.
    notes: String,
    /// None: it has nothing that could be installed here.
    file: Option<Download>,
}

#[derive(Clone, Debug, PartialEq)]
struct Download {
    name: String,
    url: String,
    size: u64,
    /// Where the release's checksums are.
    sums: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Work {
    Look,
    Download,
}

#[derive(Default)]
struct State {
    /// What the updater's thread is asked to do, and what it is doing.
    asked: Option<Work>,
    doing: Option<Work>,
    /// Cancel was pressed.
    stop: bool,
    /// When GitHub last answered, and when it was last asked (Unix ms).
    checked_ms: u64,
    tried_ms: u64,
    /// Why there was no answer.
    failed: String,
    /// The answer, as `short` leaves it.
    latest: Value,
    /// The same, when it is newer than this program.
    newer: Option<Release>,
    /// Bytes of the download that are here.
    came: u64,
    /// The whole download, checked: its name and checksum.
    file: Option<(String, String)>,
    /// Why there is none.
    problem: String,
    /// "Remind me later": until when (Unix ms). "Skip this version": which one.
    later_ms: u64,
    skipped: String,
}

pub struct Updater {
    api: Option<Arc<Api>>,
    /// RouterCraft's data folder.
    dir: PathBuf,
    kind: Kind,
    web: Box<dyn Web>,
    state: Mutex<State>,
    wake: Condvar,
    open: Option<File>,
}

impl Updater {
    pub fn start(api: Arc<Api>) -> Arc<Updater> {
        let up = Arc::new(Updater::new(api.data_dir(), Kind::here(), Box::new(Curl), Some(api.clone())));
        let me = up.clone();
        std::thread::Builder::new().name("updater".into()).spawn(move || me.run()).ok();
        up
    }

    fn new(dir: &Path, kind: Kind, web: Box<dyn Web>, api: Option<Arc<Api>>) -> Updater {
        let open = File::options().create(true).truncate(false).write(true).open(dir.join(OPEN)).ok();
        let up = Updater { api, dir: dir.to_path_buf(), kind, web, state: Mutex::default(), wake: Condvar::new(), open };
        if let Some(f) = &up.open {
            let _ = f.lock_shared();
        }
        up.remember();
        up.tidy();
        up
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The daily look is on unless the user switched it off.
    fn daily(&self) -> bool {
        self.api.as_ref().is_none_or(|a| a.prefs().get("updateCheck").and_then(Value::as_bool) != Some(false))
    }

    fn is_busy(&self) -> bool {
        self.api.as_deref().is_some_and(busy)
    }

    /// Is this the only open RouterCraft of this user? Every one holds `update.lock` together with the others,
    /// and only one that is alone can have it for itself.
    fn alone(&self) -> bool {
        let Some(f) = &self.open else { return true };
        let _ = f.unlock();
        let alone = !matches!(f.try_lock(), Err(TryLockError::WouldBlock));
        let _ = f.unlock();
        let _ = f.lock_shared();
        alone
    }

    // ---------------------------------------------------------------- what is known

    /// What is known from before this start.
    fn remember(&self) {
        let kept = files::load_json(&self.dir.join(KEPT)).unwrap_or_default();
        let time = |key: &str| kept.get(key).and_then(Value::as_u64).unwrap_or(0);
        let text = |key: &str| kept.get(key).and_then(Value::as_str).unwrap_or("").to_string();
        let mut s = self.lock();
        // A clock that was wrong for a while must not stop the look for good.
        s.checked_ms = Some(time("checkedMs")).filter(|t| *t <= now_ms()).unwrap_or(0);
        s.later_ms = time("laterMs");
        s.skipped = text("skipped");
        let name = text("file");
        s.file = self.dir.join(FOLDER).join(&name).is_file().then(|| (name, text("sha256")));
        self.learn(&mut s, kept.get("latest").cloned().unwrap_or_default());
    }

    fn keep(&self, s: &State) {
        let (file, sum) = s.file.clone().unwrap_or_default();
        let v = json!({ "checkedMs": s.checked_ms, "latest": s.latest, "laterMs": s.later_ms, "skipped": s.skipped, "file": file, "sha256": sum });
        let _ = files::save(&self.dir.join(KEPT), v.to_string());
    }

    fn learn(&self, s: &mut State, latest: Value) {
        s.newer = read_release(&latest, self.kind.ending(std::env::consts::ARCH)).filter(|r| newer(&r.version, VERSION));
        s.latest = latest;
        // The download of another version is of no use any more.
        let wanted = s.newer.as_ref().and_then(|r| r.file.as_ref()).map(|f| f.name.clone());
        s.file = s.file.take().filter(|f| Some(&f.0) == wanted.as_ref());
    }

    /// Deletes every download except the one that waits for the restart.
    fn tidy(&self) {
        let s = self.lock();
        let mut old = fs::read_dir(self.dir.join(FOLDER)).into_iter().flatten().flatten().filter(|f| s.file.as_ref().is_none_or(|(name, _)| f.file_name() != name.as_str())).peekable();
        // Another window can be downloading one of them.
        if old.peek().is_some() && self.alone() {
            old.for_each(|f| drop(fs::remove_file(f.path())));
        }
    }

    // ---------------------------------------------------------------- the updater's thread

    fn run(&self) {
        let mut wait = FIRST_LOOK_AFTER;
        loop {
            let mut s = self.lock();
            if s.asked.is_none() {
                s = self.wake.wait_timeout(s, wait).unwrap_or_else(|e| e.into_inner()).0;
            }
            wait = TICK;
            let asked = s.asked.take();
            let ago = |t: u64| now_ms().saturating_sub(t);
            let due = ago(s.checked_ms) >= DAY_MS && ago(s.tried_ms) >= HOUR_MS;
            s.stop = false;
            drop(s);
            // The installer that put this version here was still running at the start, and Windows deletes
            // no program that runs.
            self.tidy();
            match asked {
                Some(Work::Download) => self.download(),
                Some(Work::Look) => self.look(),
                None if due && self.daily() && !self.is_busy() => self.look(),
                None => {}
            }
        }
    }

    /// Asks GitHub which release is the newest.
    fn look(&self) {
        self.lock().doing.get_or_insert(Work::Look);
        let answer = self.web.read(&format!("https://api.github.com/repos/{REPO}/releases/latest"), &|| self.go_on());
        let answer = answer.map_err(|_| "Couldn't reach GitHub to look for a new version.".to_string()).and_then(|(status, body)| read_answer(status, &body));
        let mut s = self.lock();
        s.tried_ms = now_ms();
        match answer {
            Ok(latest) => {
                s.checked_ms = s.tried_ms;
                s.failed.clear();
                self.learn(&mut s, latest);
                self.keep(&s);
            }
            Err(_) if s.stop => {}
            // What is known stays known.
            Err(e) => s.failed = e,
        }
        if s.doing == Some(Work::Look) {
            s.doing = None;
        }
    }

    fn download(&self) {
        let done = self.fetch();
        let mut s = self.lock();
        match done {
            Ok(file) => s.file = file,
            Err(_) if s.stop => {}
            Err(e) => s.problem = e,
        }
        s.doing = None;
        self.keep(&s);
    }

    /// Gets the newest version's file and checks it. None: there is no newer version after all.
    fn fetch(&self) -> Result<Option<(String, String)>, String> {
        // Another window could be downloading to the same file.
        if !self.alone() {
            return Err(ANOTHER.into());
        }
        // There can be a newer one by now, or this one was taken back.
        self.look();
        let wanted = {
            let s = self.lock();
            match &s.newer {
                _ if !s.failed.is_empty() => return Err(s.failed.clone()),
                None => return Ok(None),
                Some(r) => r.file.clone().ok_or("This release has no file for this computer.")?,
            }
        };
        let sums = match self.web.read(&wanted.sums, &|| self.go_on()) {
            Ok((200, text)) => text,
            Ok((status, _)) => return Err(format!("The release's checksums couldn't be read (error {status}).")),
            Err(e) => return Err(format!("The release's checksums couldn't be read ({e}).")),
        };
        let sum = sum_for(&sums, &wanted.name).ok_or("The release has no checksum for this file, so RouterCraft can't check it.")?;

        let dir = self.dir.join(FOLDER);
        fs::create_dir_all(&dir).map_err(|e| format!("Couldn't make the folder for the download: {e}"))?;
        self.lock().file = None;
        let path = dir.join(&wanted.name);
        let came = |bytes| {
            self.lock().came = bytes;
            self.go_on()
        };
        let got = self.web.save(&wanted.url, wanted.size, &path, &came).map_err(|e| format!("The download broke off ({e})."));
        let got = got.and_then(|()| match checksum(&path) {
            Ok(s) if s == sum => Ok(()),
            Ok(_) => Err("The download isn't the file that was released, so it was deleted.".into()),
            Err(e) => Err(format!("Couldn't read the download: {e}")),
        });
        if let Err(e) = got {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        Ok(Some((wanted.name, sum)))
    }

    fn go_on(&self) -> bool {
        !self.lock().stop
    }

    // ---------------------------------------------------------------- what the screen asks

    /// The commands that begin with `update_`, except `update_go`.
    pub fn call(&self, what: &str) -> Result<Value, String> {
        match what {
            "poll" => return Ok(self.poll()),
            "check" => {
                let asked_ms = now_ms();
                let mut s = self.lock();
                // Somebody who asks wants to hear about every version.
                s.later_ms = 0;
                s.skipped.clear();
                s.asked.get_or_insert(Work::Look);
                drop(s);
                self.wake.notify_all();
                return Ok(json!({ "askedMs": asked_ms }));
            }
            "download" => {
                let mut s = self.lock();
                if s.doing != Some(Work::Download) {
                    s.asked = Some(Work::Download);
                    s.doing = s.asked;
                    s.came = 0;
                    s.problem.clear();
                }
                drop(s);
                self.wake.notify_all();
            }
            "cancel" => {
                let mut s = self.lock();
                if s.asked == Some(Work::Download) {
                    // Not begun yet.
                    s.asked = None;
                    s.doing = None;
                } else {
                    s.stop = s.doing == Some(Work::Download);
                }
            }
            "later" | "skip" => {
                let mut s = self.lock();
                match &s.newer {
                    Some(r) if what == "skip" => s.skipped = r.version.clone(),
                    _ => s.later_ms = now_ms() + LATER_MS,
                }
                self.keep(&s);
            }
            _ => return Err(format!("unknown command update_{what}")),
        }
        Ok(self.poll())
    }

    /// How things stand. The screen's `UpdateState` (ui/src/api/backend.ts) describes it.
    fn poll(&self) -> Value {
        let (busy, daily, now) = (self.is_busy(), self.daily(), now_ms());
        let s = self.lock();
        let state = match &s.newer {
            _ if s.doing == Some(Work::Download) => "loading",
            Some(_) if s.file.is_some() && self.kind == Kind::Installer => "ready",
            Some(_) => "offer",
            None if s.doing.is_some() => "checking",
            None if !s.failed.is_empty() => "error",
            None => "idle",
        };
        let message = match state {
            "error" => s.failed.clone(),
            "idle" if s.checked_ms > 0 => "This is the newest version.".into(),
            "offer" | "loading" | "ready" => format!("This is {VERSION}."),
            _ => String::new(),
        };
        let command = s.file.as_ref().filter(|_| self.kind == Kind::Package).map(|(name, _)| format!("sudo apt install {}", quoted(&self.dir.join(FOLDER).join(name).to_string_lossy())));
        let offer = s.newer.as_ref().map(|r| {
            json!({
                "version": r.version,
                "mine": VERSION,
                "notes": r.notes,
                "page": format!("https://github.com/{REPO}/releases/latest"),
                "size": r.file.as_ref().map_or(0, |f| f.size),
                "came": s.came,
                "command": command,
                "problem": s.problem,
                "quiet": s.skipped == r.version || (now < s.later_ms && s.later_ms - now <= LATER_MS),
            })
        });
        json!({
            "state": state,
            "message": message,
            "commit": s.newer.as_ref().map_or("", |r| r.version.as_str()),
            "subject": "",
            "busy": busy,
            "checkedMs": s.tried_ms.max(s.checked_ms),
            "action": "Restart to update",
            "restarts": true,
            "about": match self.kind {
                Kind::Other => "This copy wasn't put here by an installer, so it can't replace itself. It tells you about a new version and opens its page.",
                _ => "New versions come from RouterCraft's releases on GitHub. RouterCraft installs one only when you say so.",
            },
            "daily": daily,
            "offer": offer,
        })
    }

    /// "Restart to update": starts the new version's installer, which starts the new version when it is
    /// done. This program has to close right after.
    pub fn go(&self) -> Result<(), String> {
        let (name, sum) = self.lock().file.clone().filter(|_| self.kind == Kind::Installer).ok_or("There is no downloaded update.")?;
        if self.is_busy() {
            return Err("The machine is busy. Wait for it to finish, then restart.".into());
        }
        // The installer closes every RouterCraft it finds, also one that drives another machine.
        if !self.alone() {
            return Err(ANOTHER.into());
        }
        let dir = self.dir.join(FOLDER);
        let path = dir.join(&name);
        // It has been lying there since it was checked.
        if checksum(&path).ok().as_ref() != Some(&sum) {
            let mut s = self.lock();
            s.file = None;
            self.keep(&s);
            return Err("The downloaded update was changed or deleted. Download it again.".into());
        }
        // The new version wants the USB port, and what is still being written.
        if let Some(api) = &self.api {
            let _ = api.machine().disconnect();
        }
        files::settle();
        // Without questions, then start the program again, over an older version.
        let mut installer = Command::new(&path);
        installer.args(["/P", "/R", "/UPDATE"]).current_dir(&dir);
        let mut tries = 0;
        loop {
            match installer.spawn() {
                Ok(_) => return Ok(()),
                // A virus scanner can still be looking at it.
                Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33)) && tries < 50 => tries += 1,
                Err(e) => return Err(format!("The installer didn't start: {e}")),
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// What this program was built from.
    pub fn info(&self) -> Value {
        json!({
            "commit": env!("GANTRY_COMMIT"),
            "date": env!("GANTRY_COMMIT_DATE"),
            "subject": "",
            "version": VERSION,
        })
    }

    /// Command line `--update-now`: one look, printed.
    pub fn run_once_cli() -> i32 {
        let answer = Curl.read(&format!("https://api.github.com/repos/{REPO}/releases/latest"), &|| true);
        match answer.and_then(|(status, body)| read_answer(status, &body)) {
            Ok(v) => match read_release(&v, None) {
                Some(r) if newer(&r.version, VERSION) => println!("Version {} is out. This is {VERSION}.", r.version),
                _ => println!("This is the newest version."),
            },
            Err(e) => {
                println!("Couldn't look for a new version: {e}");
                return 1;
            }
        }
        0
    }
}

// -------------------------------------------------------------------- the web

/// Where answers and files come from. `go_on` and `came` are asked again and again: false stops it.
trait Web: Send + Sync {
    /// The HTTP status and the text at an address.
    fn read(&self, url: &str, go_on: &dyn Fn() -> bool) -> Result<(u16, String), String>;
    /// Saves a file of this many bytes. `came` hears how many there are.
    fn save(&self, url: &str, size: u64, to: &Path, came: &dyn Fn(u64) -> bool) -> Result<(), String>;
}

/// The system's own `curl` (part of Windows 10 and later, macOS and most Linux systems), so no TLS library
/// has to be built in and kept up to date.
struct Curl;

impl Curl {
    fn command() -> Command {
        let mut c = gantry_core::curl();
        c.args(["--silent", "--show-error", "--connect-timeout", "20", "--proto", "=https", "--proto-redir", "=https"]);
        // Release files lie on another server, and GitHub sends a question on to the new address after
        // the project was renamed or moved.
        c.args(["--location", "--max-redirs", "5", "--user-agent", &format!("RouterCraft/{VERSION}")]);
        c
    }

    /// Gives what curl printed, or its complaint.
    fn run(mut curl: Command, go_on: &dyn Fn() -> bool) -> Result<String, String> {
        let mut child = curl.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("curl didn't start: {e}"))?;
        // Read while it runs: curl waits when nobody takes what it prints.
        let mut out = child.stdout.take().expect("stdout is piped");
        let reader = std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = out.read_to_end(&mut text);
            text
        });
        let status = loop {
            if !go_on() {
                let _ = child.kill();
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => return Err(e.to_string()),
            }
        };
        let text = reader.join().unwrap_or_default();
        if status.success() {
            return Ok(String::from_utf8_lossy(&text).into_owned());
        }
        let mut said = String::new();
        let _ = child.stderr.take().expect("stderr is piped").read_to_string(&mut said);
        Err(said.trim().to_string())
    }
}

impl Web for Curl {
    fn read(&self, url: &str, go_on: &dyn Fn() -> bool) -> Result<(u16, String), String> {
        let mut c = Curl::command();
        c.args(["--max-time", "30", "--max-filesize", "1000000", "--write-out", "\n%{http_code}", url]);
        let text = Curl::run(c, go_on)?;
        let (body, status) = text.rsplit_once('\n').unwrap_or_default();
        Ok((status.trim().parse().map_err(|_| "no status".to_string())?, body.to_string()))
    }

    fn save(&self, url: &str, size: u64, to: &Path, came: &dyn Fn(u64) -> bool) -> Result<(), String> {
        let mut c = Curl::command();
        // Under 1 KB a second for a minute is a connection that died.
        c.args(["--fail", "--speed-limit", "1000", "--speed-time", "60", "--max-filesize", &size.to_string()]);
        // Only the name for curl, because an older one on Windows can't read every letter of a path.
        c.current_dir(to.parent().ok_or("no folder")?).arg("--output").arg(to.file_name().ok_or("no name")?).arg(url);
        let here = || fs::metadata(to).map_or(0, |m| m.len());
        Curl::run(c, &|| came(here()))?;
        came(here());
        Ok(())
    }
}

// -------------------------------------------------------------------- reading what came

fn read_answer(status: u16, body: &str) -> Result<Value, String> {
    match status {
        200 => {}
        404 => return Err("There is no release to compare with yet.".into()),
        403 | 429 => return Err("GitHub is busy. Try again later.".into()),
        n => return Err(format!("GitHub answered with an error ({n}).")),
    }
    let v = serde_json::from_str(body).unwrap_or_default();
    read_release(&v, None).map(|_| short(&v)).ok_or("GitHub's answer made no sense.".into())
}

/// The part of GitHub's answer that this program uses. It is kept like this.
fn short(v: &Value) -> Value {
    let part = |v: &Value, keys: &[&str]| -> Value { keys.iter().map(|k| (k.to_string(), v.get(*k).cloned().unwrap_or_default())).collect::<serde_json::Map<_, _>>().into() };
    let mut out = part(v, &["tag_name", "body"]);
    out["assets"] = v.get("assets").and_then(Value::as_array).into_iter().flatten().map(|a| part(a, &["name", "size", "browser_download_url"])).collect();
    out
}

/// `ending`: how the name of the file for this computer ends.
fn read_release(v: &Value, ending: Option<&str>) -> Option<Release> {
    let version = v.get("tag_name")?.as_str()?.trim_start_matches('v').to_string();
    number(&version)?;
    let assets = v.get("assets").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let find = |end: &str| {
        assets.iter().find_map(|a| {
            let name = a.get("name")?.as_str().filter(|n| n.ends_with(end) && files::plain_name(n) == Some(n))?;
            // Whoever owns the project by then: it can be renamed or moved.
            let url = a.get("browser_download_url")?.as_str().filter(|u| u.starts_with("https://github.com/"))?;
            let size = a.get("size")?.as_u64().filter(|n| (1..=MAX_SIZE).contains(n))?;
            Some((name.to_string(), url.to_string(), size))
        })
    };
    let file = ending.and_then(find).zip(find(SUMS)).map(|((name, url, size), (_, sums, _))| Download { name, url, size, sums });
    let notes = v.get("body").and_then(Value::as_str).unwrap_or("").chars().take(50_000).collect();
    Some(Release { version, notes, file })
}

/// The checksum of a file in what `sha256sum` printed.
fn sum_for(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (sum, of) = line.split_once(char::is_whitespace)?;
        let right = of.trim().trim_start_matches('*') == name && sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit());
        right.then(|| sum.to_ascii_lowercase())
    })
}

fn checksum(path: &Path) -> io::Result<String> {
    let mut sum = Sha256::new();
    io::copy(&mut File::open(path)?, &mut sum)?;
    Ok(sum.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// A path as a shell reads it.
fn quoted(path: &str) -> String {
    if path.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
        path.into()
    } else {
        format!("'{}'", path.replace('\'', r"'\''"))
    }
}

/// "1.2.3" as numbers. What comes after a dash or a plus (1.2.3-beta1) doesn't count.
fn number(v: &str) -> Option<[u64; 3]> {
    let mut parts = v.split(['-', '+']).next()?.split('.');
    let mut n = [0u64; 3];
    for x in &mut n {
        *x = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(n)
}

fn newer(latest: &str, mine: &str) -> bool {
    matches!((number(latest), number(mine)), (Some(a), Some(b)) if a > b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A pretend GitHub: what lies at each address.
    #[derive(Clone, Default)]
    struct Pretend(Arc<Mutex<HashMap<String, Vec<u8>>>>);

    const ENDLESS: &[u8] = b"this download never ends";

    impl Pretend {
        fn put(&self, url: &str, what: impl AsRef<[u8]>) {
            self.0.lock().unwrap().insert(url.into(), what.as_ref().into());
        }

        fn get(&self, url: &str) -> Option<Vec<u8>> {
            self.0.lock().unwrap().get(url).cloned()
        }

        /// The newest release now, with this in the file for this computer. Gives the file's name.
        fn release(&self, kind: Kind, version: &str, file: &[u8]) -> String {
            let name = format!("Gantry_{version}{}", kind.ending(std::env::consts::ARCH).unwrap());
            let at = |n: &str| format!("https://github.com/{REPO}/releases/download/v{version}/{n}");
            let asset = |n: &str, size: usize| json!({ "name": n, "size": size, "browser_download_url": at(n), "state": "uploaded" });
            let sum: String = Sha256::digest(file).iter().map(|b| format!("{b:02x}")).collect();
            let v = json!({ "tag_name": format!("v{version}"), "body": "- Something new", "assets": [asset("other.txt", 5), asset(&name, file.len()), asset(SUMS, 80)] });
            self.put(&format!("https://api.github.com/repos/{REPO}/releases/latest"), v.to_string());
            self.put(&at(&name), file);
            self.put(&at(SUMS), format!("{}  other.txt\n{sum}  {name}\n", "0".repeat(64)));
            name
        }
    }

    impl Web for Pretend {
        fn read(&self, url: &str, _: &dyn Fn() -> bool) -> Result<(u16, String), String> {
            Ok(self.get(url).map_or((404, String::new()), |b| (200, String::from_utf8(b).unwrap())))
        }

        fn save(&self, url: &str, _: u64, to: &Path, came: &dyn Fn(u64) -> bool) -> Result<(), String> {
            let bytes = self.get(url).ok_or("404")?;
            fs::write(to, &bytes[..bytes.len() / 2]).unwrap();
            while bytes == ENDLESS {
                if !came(bytes.len() as u64 / 2) {
                    return Err("stopped".into());
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            fs::write(to, &bytes).unwrap();
            Ok(())
        }
    }

    /// A test's own data folder. It goes when the test is over, after everything that has a file open in it.
    struct Folder(PathBuf);

    impl std::ops::Deref for Folder {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn folder(tag: &str) -> Folder {
        let d = std::env::temp_dir().join(format!("gantry-update-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Folder(d)
    }

    fn updater(dir: &Path, kind: Kind, web: &Pretend) -> Updater {
        Updater::new(dir, kind, Box::new(web.clone()), None)
    }

    /// "Update now" and what the updater's thread does then.
    fn update(up: &Updater) -> Value {
        assert_eq!(up.call("download").unwrap()["state"], "loading", "the screen sees it at once");
        assert_eq!(up.lock().asked.take(), Some(Work::Download));
        up.download();
        up.poll()
    }

    fn downloads(dir: &Path) -> Vec<String> {
        fs::read_dir(dir.join(FOLDER)).into_iter().flatten().map(|f| f.unwrap().file_name().into_string().unwrap()).collect()
    }

    #[test]
    fn an_update_is_downloaded_checked_and_kept_for_the_restart() {
        let (dir, web) = (folder("whole"), Pretend::default());
        let name = web.release(Kind::Installer, "900.0.0", b"the new installer");
        let up = updater(&dir, Kind::Installer, &web);
        assert_eq!(up.poll()["state"], "idle");
        up.look();
        let p = up.poll();
        assert_eq!((&p["state"], &p["offer"]["version"], &p["offer"]["notes"], &p["offer"]["size"]), (&json!("offer"), &json!("900.0.0"), &json!("- Something new"), &json!(17)));
        assert!(up.go().is_err(), "nothing is downloaded yet");

        assert_eq!(update(&up)["state"], "ready");
        assert_eq!(fs::read(dir.join(FOLDER).join(&name)).unwrap(), b"the new installer");
        drop(up);
        // Closed instead of restarted: it is still there the next time, without the web.
        let up = updater(&dir, Kind::Installer, &Pretend::default());
        assert_eq!(up.poll()["state"], "ready");

        // It isn't started once somebody changed it.
        fs::write(dir.join(FOLDER).join(&name), "something else").unwrap();
        assert!(up.go().unwrap_err().contains("changed"));
        assert_eq!(up.poll()["state"], "offer");
    }

    #[test]
    fn a_download_that_isnt_right_is_deleted() {
        let (dir, web) = (folder("wrong"), Pretend::default());
        let name = web.release(Kind::Installer, "900.0.0", b"the new installer");
        let at = |n: &str| format!("https://github.com/{REPO}/releases/download/v900.0.0/{n}");
        let up = updater(&dir, Kind::Installer, &web);
        web.put(&at(&name), "something bad 123");
        up.look();
        let p = update(&up);
        assert_eq!(p["state"], "offer");
        assert!(p["offer"]["problem"].as_str().unwrap().contains("isn't the file"), "{p}");
        assert!(downloads(&dir).is_empty());
        // Nor is one that can't be checked.
        web.put(&at(SUMS), format!("{}  other.txt\n", "0".repeat(64)));
        assert!(update(&up)["offer"]["problem"].as_str().unwrap().contains("no checksum"));
        assert!(downloads(&dir).is_empty());
    }

    #[test]
    fn it_looks_again_before_it_downloads() {
        let (dir, web) = (folder("again"), Pretend::default());
        web.release(Kind::Installer, "900.0.0", b"old");
        let up = updater(&dir, Kind::Installer, &web);
        up.look();
        // A newer one came out in the meantime.
        let name = web.release(Kind::Installer, "900.0.1", b"newer");
        let p = update(&up);
        assert_eq!((&p["state"], &p["offer"]["version"]), (&json!("ready"), &json!("900.0.1")));
        assert_eq!(downloads(&dir), [name]);
        // All of them were taken back.
        web.release(Kind::Installer, "0.0.1", b"ancient");
        up.look();
        assert_eq!((&up.poll()["state"], &up.poll()["offer"]), (&json!("idle"), &Value::Null));
        assert!(up.go().is_err());
        // Its download goes, but not while another window could be the one that made it.
        let two = updater(&dir, Kind::Installer, &web);
        up.tidy();
        assert_eq!(downloads(&dir).len(), 1);
        drop(two);
        up.tidy();
        assert!(downloads(&dir).is_empty());
    }

    #[test]
    fn cancel_stops_a_download() {
        let (dir, web) = (folder("cancel"), Pretend::default());
        web.release(Kind::Installer, "900.0.0", ENDLESS);
        let up = updater(&dir, Kind::Installer, &web);
        up.look();
        up.call("download").unwrap();
        up.lock().asked = None;
        std::thread::scope(|s| {
            s.spawn(|| up.download());
            while up.poll()["offer"]["came"] == 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            up.call("cancel").unwrap();
        });
        let p = up.poll();
        assert_eq!((&p["state"], &p["offer"]["problem"]), (&json!("offer"), &json!("")));
        assert!(downloads(&dir).is_empty());
        // Before it began.
        up.call("download").unwrap();
        assert_eq!(up.call("cancel").unwrap()["state"], "offer");
        assert_eq!(up.lock().asked, None);
    }

    #[test]
    fn later_and_skip_keep_it_quiet() {
        let (dir, web) = (folder("quiet"), Pretend::default());
        web.release(Kind::Installer, "900.0.0", b"x");
        let up = updater(&dir, Kind::Installer, &web);
        up.look();
        let quiet = |up: &Updater| up.poll()["offer"]["quiet"] == true;
        assert!(!quiet(&up));
        up.call("skip").unwrap();
        assert!(quiet(&up));
        drop(up);
        let up = updater(&dir, Kind::Installer, &web);
        assert!(quiet(&up), "also after a restart");
        // The one after that is offered again, until the user says later.
        web.release(Kind::Installer, "900.0.1", b"x");
        up.look();
        assert!(!quiet(&up));
        up.call("later").unwrap();
        assert!(quiet(&up));
        up.lock().later_ms = now_ms();
        assert!(!quiet(&up), "three days on");
        up.lock().later_ms = now_ms() + 100 * DAY_MS;
        assert!(!quiet(&up), "the clock was wrong when the user said later");
        // Somebody who asks gets an answer.
        up.call("skip").unwrap();
        up.call("check").unwrap();
        assert!(!quiet(&up));
    }

    #[test]
    fn a_package_comes_with_the_command_for_it() {
        let (dir, web) = (folder("package"), Pretend::default());
        let name = web.release(Kind::Package, "900.0.0", b"a package");
        let up = updater(&dir, Kind::Package, &web);
        up.look();
        let p = update(&up);
        assert_eq!(p["state"], "offer");
        let command = p["offer"]["command"].as_str().unwrap();
        assert!(command.starts_with("sudo apt install ") && command.contains(&name), "{command}");
        assert!(up.go().is_err(), "only the system may install it");
        assert_eq!(quoted("/home/anna/.local/share/gantry/Gantry_0.2.0_amd64.deb"), "/home/anna/.local/share/gantry/Gantry_0.2.0_amd64.deb");
        assert_eq!(quoted("/home/an na/it's $HOME"), r"'/home/an na/it'\''s $HOME'");
    }

    #[test]
    fn it_knows_when_another_gantry_is_open() {
        let (dir, web) = (folder("two"), Pretend::default());
        web.release(Kind::Installer, "900.0.0", b"the new installer");
        let one = updater(&dir, Kind::Installer, &web);
        assert!(one.alone() && one.alone());
        let two = updater(&dir, Kind::Installer, &web);
        assert!(!one.alone() && !two.alone());
        // Both would download to the same file.
        one.look();
        assert_eq!(update(&one)["offer"]["problem"], ANOTHER);
        assert!(downloads(&dir).is_empty());
        drop(one);
        assert!(two.alone());
        assert_eq!(update(&two)["state"], "ready");
        // And the installer would close both.
        let _three = updater(&dir, Kind::Installer, &web);
        assert_eq!(two.go().unwrap_err(), ANOTHER);
        assert_eq!(two.poll()["state"], "ready", "it can still be installed later");
    }

    #[test]
    fn every_kind_of_install_gets_its_own_file() {
        let at = |n: &str| format!("https://github.com/somebody/renamed/releases/download/v0.2.0/{n}");
        let asset = |n: &str, url: String| json!({ "name": n, "size": 10, "browser_download_url": url });
        let names = ["New_0.2.0_amd64.deb", "New_0.2.0_arm64-setup.exe", "New_0.2.0_arm64.deb", "New_0.2.0_x64-setup.exe", "gantry-pi-0.2.0-arm64.tar.gz", SUMS];
        let release = json!({ "tag_name": "v0.2.0", "body": null, "assets": names.map(|n| asset(n, at(n))) });
        let file = |v: &Value, kind: Kind, arch| read_release(v, kind.ending(arch)).unwrap().file.map(|f| f.name);
        for (kind, arch, name) in [
            (Kind::Installer, "x86_64", Some("New_0.2.0_x64-setup.exe")),
            (Kind::Installer, "aarch64", Some("New_0.2.0_arm64-setup.exe")),
            (Kind::Package, "x86_64", Some("New_0.2.0_amd64.deb")),
            (Kind::Package, "aarch64", Some("New_0.2.0_arm64.deb")),
            (Kind::Installer, "x86", None),
            (Kind::Other, "x86_64", None),
        ] {
            assert_eq!(file(&release, kind, arch).as_deref(), name, "{kind:?} {arch}");
            // What is kept says the same as what came.
            assert_eq!(file(&short(&release), kind, arch).as_deref(), name, "{kind:?} {arch}");
        }
        // From another place, out of the folder, or without checksums: only the download page.
        for bad in [
            json!([asset("N_x64-setup.exe", "https://elsewhere.example/N_x64-setup.exe".into()), asset(SUMS, at(SUMS))]),
            json!([asset("../N_x64-setup.exe", at("N_x64-setup.exe")), asset(SUMS, at(SUMS))]),
            json!([asset("N_x64-setup.exe", at("N_x64-setup.exe"))]),
            json!([]),
        ] {
            let v = json!({ "tag_name": "v0.2.0", "assets": bad });
            assert_eq!(file(&v, Kind::Installer, "x86_64"), None, "{v}");
        }
    }

    #[test]
    fn checksums_are_read_the_way_sha256sum_writes_them() {
        let (a, b) = ("a1".repeat(32), "B2".repeat(32));
        let sums = format!("{a}  Gantry_0.2.0_amd64.deb\r\n{b} *Gantry_0.2.0_x64-setup.exe\nshort  other.exe\n");
        assert_eq!(sum_for(&sums, "Gantry_0.2.0_amd64.deb"), Some(a));
        assert_eq!(sum_for(&sums, "Gantry_0.2.0_x64-setup.exe"), Some("b2".repeat(32)));
        assert_eq!(sum_for(&sums, "other.exe"), None);
        assert_eq!(sum_for(&sums, "x64-setup.exe"), None);
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(newer("0.10.0", "0.9.3"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(!newer("0.9.3", "0.9.3"));
        assert!(!newer("0.9.2", "0.9.3"));
        // The full version of a beta isn't taken for something new, nor is nonsense.
        assert!(!newer("0.9.3", "0.9.3-beta1"));
        assert!(!newer("", "0.9.3") && !newer("latest", "0.9.3") && !newer("1.2", "0.9.3") && !newer("1.2.3.4", "0.9.3"));
    }

    #[test]
    fn answers_from_github() {
        let v = read_answer(200, "{\"tag_name\": \"v0.10.1\",\n \"html_url\": \"https://elsewhere.example\"}").unwrap();
        assert_eq!(v, json!({ "tag_name": "v0.10.1", "body": null, "assets": [] }));
        assert!(read_answer(404, "{\"message\": \"Not Found\"}").unwrap_err().contains("no release"));
        assert!(read_answer(403, "{\"message\": \"rate limit\"}").unwrap_err().contains("later"));
        assert!(read_answer(500, "").unwrap_err().contains("500"));
        for nonsense in ["<html>", "", "[]", "{\"tag_name\": \"nightly\"}"] {
            assert!(read_answer(200, nonsense).is_err(), "{nonsense}");
        }
    }
}
