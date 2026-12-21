//! Generic desktop console shell.
//!
//! The shell owns **no** process-management logic: every button calls
//! [`desktop_console_core`] (the same code the `consolectl` binary uses) and
//! then opens a web entry. All `#[tauri::command]`s are `async fn`; blocking
//! work (config reads, process probes, health checks, child reaping) runs
//! inside `tauri::async_runtime::spawn_blocking`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use desktop_console_core::web_origin::same_web_origin;
use desktop_console_core::{
    resolve_config_path, start_services, stop_services, system_status, ui_snapshot, CloseBehavior,
    Progress, ServiceStatus, UiSnapshot, WebEntryView,
};
use serde::Serialize;
use tauri::webview::NewWindowResponse;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

/// Set once the close button has started the shutdown sequence so repeated
/// clicks cannot enqueue a second stop.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// Read once at startup. Re-reading the file on every exit event would let a
/// config edited while running make the UI text and the real behaviour
/// disagree.
static CLOSE_BEHAVIOR: OnceLock<CloseBehavior> = OnceLock::new();

/// Every web entry shares one window: clicking another entry navigates the
/// existing window instead of stacking a second popup.
const WEB_WINDOW_LABEL: &str = "web";

#[derive(Default)]
pub struct AppState(pub Arc<Mutex<Task>>);

#[derive(Clone, Default, Serialize)]
pub struct Task {
    pub running: bool,
    pub kind: String,
    pub step: String,
    pub message: String,
    pub outcome: String,
    /// Start of the *current step*, so the UI can show per-step elapsed time.
    pub step_since: u64,
    /// A service is already listening: the web entries may be opened before
    /// the whole task finishes.
    pub ready: bool,
}

impl Task {
    fn begin(&mut self, kind: &str, message: impl Into<String>) {
        self.running = true;
        self.kind = kind.to_string();
        self.step = kind.to_string();
        self.message = message.into();
        self.outcome.clear();
        self.ready = false;
        self.step_since = now_secs();
    }

    fn step(&mut self, step: &str, message: &str) {
        if self.step != step {
            self.step_since = now_secs();
        }
        self.step = step.to_string();
        self.message = message.to_string();
    }

    fn finish(&mut self, ok: bool, message: impl Into<String>) {
        self.running = false;
        self.outcome = if ok { "ok" } else { "failed" }.to_string();
        self.message = message.into();
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn task_state(app: &tauri::AppHandle) -> Task {
    app.state::<AppState>()
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

fn update_task(app: &tauri::AppHandle, update: impl FnOnce(&mut Task)) {
    let state = app.state::<AppState>();
    let mut task = state
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    update(&mut task);
}

/// Check-and-set in a single lock.
///
/// Two separate locks (read `running`, then write `begin`) let two concurrent
/// invokes both pass the guard and start two orchestrations.
fn try_begin(app: &tauri::AppHandle, kind: &str, message: impl Into<String>) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut task = state
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if task.running {
        return Err("已有任务在执行".to_string());
    }
    task.begin(kind, message);
    Ok(())
}

fn config_path() -> Result<PathBuf, String> {
    resolve_config_path(None, false)
}

fn service_ready(entry: &WebEntryView) -> Result<(), String> {
    let Some(service) = &entry.service else {
        return Ok(());
    };
    let status = system_status(&config_path()?)?;
    let Some(item) = status.iter().find(|item| item.id == *service) else {
        return Err(format!("web entry {} 引用了未知服务 {service}", entry.id));
    };
    if !item.alive {
        return Err(format!("服务 {} 未运行：请先点「启动」", item.name));
    }
    if !item.healthy {
        return Err(format!(
            "服务 {} 已启动但健康检查未通过（{}）",
            item.name,
            item.health.as_deref().unwrap_or("-")
        ));
    }
    Ok(())
}

/// Forwards orchestrator progress into the shared task state.
fn report(app: &tauri::AppHandle, progress: &Progress, track_ready: bool) {
    update_task(app, |task| {
        task.step(&progress.step, &progress.message);
        if track_ready && progress.ready {
            task.ready = true;
        }
    });
}

#[tauri::command]
async fn snapshot() -> Result<UiSnapshot, String> {
    tauri::async_runtime::spawn_blocking(|| ui_snapshot(&config_path()?))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn services_status() -> Result<Vec<ServiceStatus>, String> {
    tauri::async_runtime::spawn_blocking(|| system_status(&config_path()?))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn task_state_cmd(app: tauri::AppHandle) -> Result<Task, String> {
    Ok(task_state(&app))
}

#[tauri::command]
async fn start(app: tauri::AppHandle, ids: Option<Vec<String>>) -> Result<(), String> {
    try_begin(&app, "start", "启动服务…（首次可能需要数十秒）")?;
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let result = match config_path() {
            Ok(path) => start_services(&path, ids.as_deref(), &mut |progress| {
                report(&handle, &progress, true);
            }),
            Err(error) => Err(error),
        };
        update_task(&handle, |task| match &result {
            Ok(()) => task.finish(true, "全部服务已就绪"),
            Err(error) => task.finish(false, error.clone()),
        });
    });
    Ok(())
}

#[tauri::command]
async fn stop(app: tauri::AppHandle, ids: Option<Vec<String>>) -> Result<(), String> {
    try_begin(&app, "stop", "停止服务…")?;
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let result = match config_path() {
            Ok(path) => stop_services(&path, ids.as_deref(), &mut |progress| {
                report(&handle, &progress, false);
            }),
            Err(error) => Err(error),
        };
        update_task(&handle, |task| match &result {
            Ok(()) => task.finish(true, "全部服务已停止"),
            Err(error) => task.finish(false, error.clone()),
        });
    });
    Ok(())
}

/// Iron rule 1: building a window must happen inside an `async` command, and
/// every blocking step (config, process enumeration, health probe) must run in
/// `spawn_blocking`.
#[tauri::command]
async fn open_web_entry(app: tauri::AppHandle, id: String) -> Result<(), String> {
    let entry = tauri::async_runtime::spawn_blocking(move || {
        let snapshot = ui_snapshot(&config_path()?)?;
        let entry = snapshot
            .web_entries
            .iter()
            .find(|entry| entry.id == id)
            .cloned()
            .ok_or_else(|| format!("未知 web entry：{id}"))?;
        service_ready(&entry)?;
        Ok::<WebEntryView, String>(entry)
    })
    .await
    .map_err(|error| error.to_string())??;

    let url: tauri::Url = entry
        .url
        .parse()
        .map_err(|_| format!("地址非法：{}", entry.url))?;
    if let Some(window) = app.get_webview_window(WEB_WINDOW_LABEL) {
        window.navigate(url).map_err(|error| error.to_string())?;
        let _ = window.set_title(&entry.title);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }
    let entry_url = entry.url.clone();
    let new_window_app = app.clone();
    WebviewWindowBuilder::new(&app, WEB_WINDOW_LABEL, WebviewUrl::External(url))
        .title(&entry.title)
        .inner_size(1440.0, 900.0)
        .min_inner_size(1024.0, 640.0)
        .center()
        // HMI pages use `window.open` for editor previews and list actions.
        // Tauri rejects new windows by default; route same-origin requests
        // through the one existing `web` window instead. External requests
        // stay denied so the shell never opens an untracked WebView.
        .on_new_window(move |requested, _features| {
            if same_web_origin(&entry_url, requested.as_str()) {
                if let Some(window) = new_window_app.get_webview_window(WEB_WINDOW_LABEL) {
                    if let Err(error) = window.navigate(requested) {
                        eprintln!("[desktop-console] navigate new web link failed: {error}");
                    }
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            NewWindowResponse::Deny
        })
        .build()
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn run() {
    let behavior = resolve_config_path(None, false)
        .ok()
        .and_then(|path| ui_snapshot(&path).ok())
        .map(|snapshot| snapshot.close_behavior)
        .unwrap_or(CloseBehavior::Keep);
    let _ = CLOSE_BEHAVIOR.set(behavior);

    tauri::Builder::default()
        // single-instance must be registered first: a second launch focuses
        // the existing window instead of racing a second orchestrator.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            // The launcher window may already be closed while web windows are
            // still open. Focus whichever window survives instead of doing
            // nothing, which looks like a broken second launch.
            let fallback = app.webview_windows().into_values().next();
            let target = app.get_webview_window("main").or(fallback);
            if let Some(window) = target {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .manage(AppState(Arc::new(Mutex::new(Task::default()))))
        .invoke_handler(tauri::generate_handler![
            snapshot,
            services_status,
            task_state_cmd,
            start,
            stop,
            open_web_entry
        ])
        .build(tauri::generate_context!())
        .expect("failed to build desktop console")
        .run(|app, event| {
            let tauri::RunEvent::WindowEvent {
                label,
                event: WindowEvent::CloseRequested { api, .. },
                ..
            } = event
            else {
                return;
            };
            if label != "main" || CLOSE_BEHAVIOR.get() != Some(&CloseBehavior::Stop) {
                return;
            }
            // A window is destroyed BEFORE `ExitRequested` fires, so that
            // event cannot be used to stop services: by then the window is
            // already gone and `prevent_exit()` would strand a headless
            // process. Intercept the close request instead.
            api.prevent_close();
            if STOPPING.swap(true, Ordering::SeqCst) {
                return;
            }
            let handle = app.clone();
            update_task(&handle, |task| {
                task.begin("stop", "关闭窗口：正在停止后台服务…")
            });
            tauri::async_runtime::spawn_blocking(move || {
                if let Ok(path) = config_path() {
                    let handle = handle.clone();
                    let _ = stop_services(&path, None, &mut |progress| {
                        report(&handle, &progress, false);
                    });
                }
                update_task(&handle, |task| task.finish(true, "服务已停止，正在退出"));
                handle.exit(0);
            });
        });
}
