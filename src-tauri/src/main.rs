// RouterCraft desktop app: a thin Tauri shell around gantry-core.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod c2d;
#[cfg(windows)]
mod frame;
mod updater;

use gantry_core::api::{Api, Host};
use gantry_core::{Event, Transport};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{Emitter, Manager, RunEvent, State, WindowEvent};

struct TauriHost {
    c2d: Arc<c2d::C2d>,
}

impl Host for TauriHost {
    fn simulator(&self) -> Box<dyn Transport> {
        Box::new(gantry_sim::SimTransport::new(gantry_sim::SimOptions::default()))
    }
    fn c2d_watch(&self, folder: Option<PathBuf>) -> Result<(), String> {
        self.c2d.watch(folder)
    }
}

struct AppState {
    api: Arc<Api>,
    #[allow(dead_code)]
    c2d: Arc<c2d::C2d>,
    updater: Arc<updater::Updater>,
}

/// The single command the UI calls. Runs on a worker thread so a slow call never freezes the window.
#[tauri::command]
async fn call(app: tauri::AppHandle, state: State<'_, AppState>, cmd: String, args: Value) -> Result<Value, String> {
    if cmd == "build_info" {
        return Ok(state.updater.info());
    }
    if cmd == "read_files" {
        // Several files (or a zip) picked or dropped at once; the UI unpacks and orders them.
        // Only this PC's own window can ask, so it stays out of the shared Api.
        return read_files(&args);
    }
    if cmd == "project_file_open" {
        // A file from a project zip, opened with the program this PC uses for it.
        return project_file_open(&args);
    }
    if cmd == "project_file_save" {
        return project_file_save(&args);
    }
    if cmd == "open_link" {
        return open_link(args.get("url").and_then(Value::as_str).unwrap_or("")).map(|_| Value::Null);
    }
    if cmd == "open_data_folder" {
        return open_folder(state.api.data_dir()).map(|_| Value::Null);
    }
    if cmd == "update_go" {
        closing(&app).await;
        state.updater.go()?;
        app.exit(0);
        return Ok(Value::Null);
    }
    if let Some(what) = cmd.strip_prefix("update_") {
        return state.updater.call(what);
    }
    let api = state.api.clone();
    tauri::async_runtime::spawn_blocking(move || api.call(&cmd, &args))
        .await
        .map_err(|e| e.to_string())?
}

/// `{paths}` -> `[{name, b64}]`, in the order given. 60 MB cap per file, like a single open.
fn read_files(args: &Value) -> Result<Value, String> {
    use base64::Engine;
    let paths = args.get("paths").and_then(Value::as_array).ok_or("paths missing")?;
    let mut out = Vec::new();
    for p in paths.iter().filter_map(Value::as_str) {
        let path = PathBuf::from(p);
        let len = std::fs::metadata(&path).map_err(|e| format!("{p}: {e}"))?.len();
        if len > 60 * 1024 * 1024 {
            return Err(format!("{p} is larger than 60 MB"));
        }
        let bytes = std::fs::read(&path).map_err(|e| format!("{p}: {e}"))?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string());
        out.push(serde_json::json!({ "name": name, "b64": base64::engine::general_purpose::STANDARD.encode(bytes) }));
    }
    Ok(Value::Array(out))
}

/// File types a project zip may hand to the system to open. Anything that could run code
/// (.exe, .bat, .ps1, .js, .lnk, .html …) is refused: those can only be saved.
const OPENABLE: &[&str] = &[
    "pdf", "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "tif", "tiff", "dxf", "dwg", "step", "stp", "stl", "3mf", "obj", "f3d", "f3z", "c2d", "crv",
    "txt", "md", "csv", "nc", "gcode", "tap", "ngc", "doc", "docx", "xls", "xlsx", "odt", "ods", "rtf", "mp4", "mov", "zip",
];

fn decode_b64(args: &Value) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let b = args.get("b64").and_then(Value::as_str).ok_or("b64 missing")?;
    base64::engine::general_purpose::STANDARD.decode(b).map_err(|e| e.to_string())
}

/// `{name, b64}`: writes the file to a temp folder and opens it with its default program.
fn project_file_open(args: &Value) -> Result<Value, String> {
    let name = args.get("name").and_then(Value::as_str).ok_or("name missing")?;
    // File name only, nothing that climbs out of the folder or names a device.
    let name = gantry_core::files::plain_name(name).ok_or("RouterCraft can't open a file with that name. Use Save… and pick another name for it.")?;
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if !name.contains('.') || !OPENABLE.contains(&ext.as_str()) {
        return Err(format!("RouterCraft doesn't open .{ext} files from a zip. Use Save… and open it yourself."));
    }
    let dir = std::env::temp_dir().join("gantry-project");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(name);
    std::fs::write(&path, decode_b64(args)?).map_err(|e| format!("{}: {e}", path.display()))?;
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("explorer.exe").arg(&path).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(&path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(&path).spawn();
    r.map_err(|e| format!("couldn't open {name}: {e}"))?;
    Ok(Value::Null)
}

/// Opens a web page in the user's own browser: this window shows RouterCraft and nothing else.
pub fn open_link(url: &str) -> Result<(), String> {
    let url = gantry_core::files::web_address(url).ok_or("RouterCraft only opens web addresses.")?;
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("rundll32.exe").args(["url.dll,FileProtocolHandler", url]).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    r.map(|_| ()).map_err(|e| format!("couldn't open {url}: {e}"))
}

/// Shows a folder in the computer's file manager.
fn open_folder(dir: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("explorer.exe").arg(dir).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(dir).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(dir).spawn();
    r.map(|_| ()).map_err(|e| format!("couldn't open {}: {e}", dir.display()))
}

/// `{path, b64}`: saves a file from a project zip where the user picked in the save dialog.
fn project_file_save(args: &Value) -> Result<Value, String> {
    let path = args.get("path").and_then(Value::as_str).ok_or("path missing")?;
    std::fs::write(path, decode_b64(args)?).map_err(|e| format!("{path}: {e}"))?;
    Ok(Value::Null)
}

/// The icon in the taskbar and for Alt+Tab, from the program file. Tauri only sets the small one in the title bar.
/// Windows then looks for the big one itself, and shows a blank one at the first start after installing.
#[cfg(windows)]
fn set_big_icon(window: &tauri::WebviewWindow) {
    use tauri::utils::platform::WINDOWS_APP_ICON_RESOURCE_ID as ICON;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{LoadImageW, SendMessageW, ICON_BIG, IMAGE_ICON, LR_DEFAULTSIZE, WM_SETICON};
    let Ok(hwnd) = window.hwnd() else { return };
    // Windows takes the number of an icon in the place of its name.
    unsafe {
        let icon = LoadImageW(GetModuleHandleW(std::ptr::null()), ICON as usize as *const u16, IMAGE_ICON, 0, 0, LR_DEFAULTSIZE);
        if !icon.is_null() {
            SendMessageW(hwnd.0, WM_SETICON, ICON_BIG as usize, icon as isize);
        }
    }
}

fn main() {
    // `gantry --update-now`: what the updater does, without opening the window.
    if std::env::args().any(|a| a == "--update-now") {
        std::process::exit(updater::Updater::run_once_cli());
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let sink: gantry_core::Sink = Arc::new(move |e: Event| {
                let _ = handle.emit_to("main", "gantry", &e);
            });
            let data_dir = app.path().app_data_dir().unwrap_or_else(|_| PathBuf::from("gantry-data"));
            let c2d = c2d::C2d::new(app.handle().clone());
            let api = Api::new(data_dir, sink, Arc::new(TauriHost { c2d: c2d.clone() }));
            let _ = c2d.api.set(Arc::downgrade(&api));
            // Resume watching the Carbide Create folder if one was set.
            if let Some(folder) = api.prefs().get("c2dFolder").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let _ = c2d.watch(Some(PathBuf::from(folder)));
            }
            let updater = updater::Updater::start(api.clone());
            app.manage(AppState { api, c2d, updater });
            // The window opens when it is complete: with its own title bar in place of Windows' (tauri.conf.json
            // "visible": false).
            if let Some(w) = app.get_webview_window("main") {
                #[cfg(windows)]
                {
                    if std::env::var_os("TRY_FRAME").is_some() {
                        let _ = w.set_decorations(false);
                    } else if let Ok(window) = w.hwnd() {
                        frame::take_title_bar(window.0);
                    }
                    set_big_icon(&w);
                }
                let _ = w.show();
                // After an update it isn't the user who starts the program, and Windows would open its window
                // behind the others.
                #[cfg(windows)]
                let _ = w.set_focus();
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                leave(window.app_handle());
            }
        })
        .invoke_handler(tauri::generate_handler![call])
        .build(tauri::generate_context!())
        .expect("error while starting RouterCraft")
        .run(|app, event| match event {
            // Quit from the menu or the dock on a Mac comes here without a window closing first.
            RunEvent::ExitRequested { api, code: None, .. } => {
                api.prevent_exit();
                leave(app);
            }
            // However RouterCraft closes, whatever still moves (a macro, homing, a jog) is stopped
            // before the USB port is let go.
            RunEvent::Exit => {
                if let Some(s) = app.try_state::<AppState>() {
                    let _ = s.api.machine().disconnect();
                }
                gantry_core::files::settle();
            }
            _ => {}
        });
}

/// The user closes RouterCraft. Not while a job runs: a click on X must not walk away from a moving
/// machine.
fn leave(app: &tauri::AppHandle) {
    if job_on(app) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        closing(&app).await;
        // Start was pressed in that moment.
        if !job_on(&app) {
            app.exit(0);
        }
    });
}

/// Settings and CAM jobs are saved a moment after each change. This has the screen save what is
/// still waiting, and gives it the time.
async fn closing(app: &tauri::AppHandle) {
    let _ = app.emit_to("main", "gantry", &Event::Closing);
    let _ = tauri::async_runtime::spawn_blocking(|| std::thread::sleep(std::time::Duration::from_millis(400))).await;
}

/// Is a job running? Says so on the screen if it is.
fn job_on(app: &tauri::AppHandle) -> bool {
    let on = app.state::<AppState>().api.machine().snapshot().job_state.active();
    if on {
        let _ = app.emit("gantry", gantry_core::events::toast("error", "A job is running. Stop it before closing RouterCraft."));
    }
    on
}
