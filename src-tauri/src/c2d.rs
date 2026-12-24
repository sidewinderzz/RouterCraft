//! Carbide Create (.c2d) folder watch.
//!
//! RouterCraft reads .c2d files itself (crate gantry-cam: it parses the design and makes its own
//! toolpaths), so nothing goes to Carbide's website any more. This file only watches the folder
//! Carbide Create saves to and loads each saved design.

use gantry_core::api::Api;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use tauri::AppHandle;

pub struct C2d {
    app: AppHandle,
    watcher: Mutex<Option<notify::RecommendedWatcher>>,
    pub api: OnceLock<Weak<Api>>,
}

impl C2d {
    pub fn new(app: AppHandle) -> Arc<C2d> {
        Arc::new(C2d { app, watcher: Mutex::new(None), api: OnceLock::new() })
    }

    /// Watch a folder (and sub-folders) for saved .c2d files and load each into RouterCraft.
    pub fn watch(self: &Arc<Self>, folder: Option<PathBuf>) -> Result<(), String> {
        use notify::{RecursiveMode, Watcher};
        let mut slot = self.watcher.lock().unwrap();
        *slot = None;
        let Some(folder) = folder else { return Ok(()) };
        if !folder.is_dir() {
            return Err(format!("{} isn't a folder.", folder.display()));
        }
        let me = Arc::downgrade(self);
        let last: Arc<Mutex<std::collections::HashMap<PathBuf, Instant>>> = Default::default();
        let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(ev) = res else { return };
            if !(ev.kind.is_create() || ev.kind.is_modify()) {
                return;
            }
            for p in ev.paths {
                if p.extension().map(|e| e.eq_ignore_ascii_case("c2d")).unwrap_or(false) {
                    // Carbide Create writes in several steps; act once per save.
                    let mut l = last.lock().unwrap();
                    if l.get(&p).map(|t| t.elapsed() < Duration::from_secs(5)).unwrap_or(false) {
                        continue;
                    }
                    l.insert(p.clone(), Instant::now());
                    let me = me.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs(2));
                        if let Some(c) = me.upgrade() {
                            c.auto_import(&p);
                        }
                    });
                }
            }
        })
        .map_err(|e| e.to_string())?;
        w.watch(&folder, RecursiveMode::Recursive).map_err(|e| e.to_string())?;
        *slot = Some(w);
        Ok(())
    }

    fn auto_import(self: &Arc<Self>, path: &Path) {
        let Some(api) = self.api.get().and_then(|w| w.upgrade()) else { return };
        let file = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let emit = |state: &'static str, text: String| {
            use tauri::Emitter;
            let _ = self.app.emit("gantry", gantry_core::Event::C2d { state, file: file.clone(), text });
        };
        if api.machine().snapshot().job_state.active() {
            emit("error", format!("{file} was saved, but a job is running, so it wasn't loaded."));
            return;
        }
        emit("working", format!("Converting {file}…"));
        match api.open_path(path) {
            Ok(_) => emit("done", format!("Loaded {file} from Carbide Create.")),
            Err(e) => emit("error", e),
        }
    }
}
