//! IPC commands exposed to the frontend.

use crate::app::{self, AppState};
use crate::{platform, windows_mgr};
use photopile_core::{sync::SyncState, PhotoInfo, Settings, SyncReport};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State, WebviewWindow};

type CmdResult<T> = Result<T, String>;

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    state.settings()
}

#[tauri::command]
pub fn save_settings(app: AppHandle, state: State<'_, AppState>, settings: Settings) -> CmdResult<Settings> {
    let settings = settings.sanitized();
    {
        // A sync for the old album/folder is now pointless: stop it.
        let old = state.settings.read().unwrap();
        if old.google_album_url.trim() != settings.google_album_url.trim() || old.local_folder.trim() != settings.local_folder.trim() {
            state.cancel_sync.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    settings.save(&state.settings_path).map_err(|e| format!("Could not save settings: {e}"))?;
    *state.settings.write().unwrap() = settings.clone();
    let _ = app.emit("settings-changed", &settings);
    Ok(settings)
}

#[tauri::command]
pub fn list_photos(state: State<'_, AppState>) -> Vec<PhotoInfo> {
    state.cache.lock().unwrap().photo_list()
}

#[tauri::command]
pub fn mark_shown(state: State<'_, AppState>, ids: Vec<String>) {
    state.cache.lock().unwrap().touch(&ids);
}

/// Reserve a photo for this window. False if another monitor is already showing it.
#[tauri::command]
pub fn claim_photo(state: State<'_, AppState>, window: WebviewWindow, id: String) -> bool {
    let mut claims = state.claims.lock().unwrap();
    match claims.get(&id) {
        Some(owner) if owner != window.label() => false,
        _ => {
            claims.insert(id, window.label().to_string());
            true
        }
    }
}

/// Give a photo back once it has left this window's pile.
#[tauri::command]
pub fn release_photo(state: State<'_, AppState>, window: WebviewWindow, id: String) {
    let mut claims = state.claims.lock().unwrap();
    if claims.get(&id).is_some_and(|owner| owner == window.label()) {
        claims.remove(&id);
    }
}

/// "Check for updates" button: installs a newer release right away (release builds).
#[tauri::command]
pub async fn check_for_updates(app: AppHandle) -> crate::updater::UpdateStatus {
    crate::updater::check_and_install(&app).await
}

#[tauri::command]
pub fn cancel_sync(state: State<'_, AppState>) {
    state.cancel_sync.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[tauri::command]
pub async fn sync_now(app: AppHandle) -> CmdResult<SyncReport> {
    app::run_sync_and_notify(&app, 4).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub photo_count: usize,
    pub cache_bytes: u64,
    pub cache_dir: String,
    pub sync: SyncState,
    pub syncing: bool,
    pub platform: &'static str,
    pub version: &'static str,
}

#[tauri::command]
pub fn get_status(state: State<'_, AppState>) -> Status {
    let (photo_count, cache_bytes, root) = {
        let mut c = state.cache.lock().unwrap();
        c.reload(); // another process (the saver) may have synced
        (c.len(), c.total_bytes(), c.root().to_path_buf())
    };
    Status {
        photo_count,
        cache_bytes,
        cache_dir: root.to_string_lossy().into(),
        sync: SyncState::load(&root),
        syncing: state.syncing.load(std::sync::atomic::Ordering::SeqCst),
        platform: std::env::consts::OS,
        version: env!("PHOTOPILE_BUILD"),
    }
}

#[tauri::command]
pub fn clear_cache(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    if state.syncing.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Wait for the current sync to finish first.".into());
    }
    state.cache.lock().unwrap().clear().map_err(|e| e.to_string())?;
    let _ = app.emit("photos-changed", Vec::<PhotoInfo>::new());
    Ok(())
}

#[tauri::command]
pub fn open_cache_folder(state: State<'_, AppState>) -> CmdResult<()> {
    platform::open_folder(&state.cache_root().join("photos")).map_err(|e| e.to_string())
}

/// Launch a real full-screen session in a separate process (exactly what Windows does).
#[tauri::command]
pub fn preview_fullscreen() -> CmdResult<()> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    std::process::Command::new(exe).arg("/s").spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn install_screensaver() -> CmdResult<String> {
    platform::install_screensaver().map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
pub fn exit_saver(app: AppHandle, window: WebviewWindow) {
    // Only full-screen saver windows may terminate the app this way.
    if window.label().starts_with("saver-") {
        app::exit_saver(&app);
    }
}

#[tauri::command]
pub fn saver_ready(app: AppHandle, window: WebviewWindow) {
    windows_mgr::on_page_ready(&app, window.label());
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowMode {
    /// "saver" | "preview" | "settings"
    pub mode: &'static str,
    /// Index of this monitor (saver mode); used to decorrelate random seeds.
    pub monitor_index: usize,
    pub monitor_count: usize,
    pub mouse_deadzone_px: f64,
    pub startup_grace_ms: u64,
}

#[tauri::command]
pub fn window_mode(app: AppHandle, window: WebviewWindow) -> WindowMode {
    let label = window.label();
    let mode = if label.starts_with("saver-") {
        "saver"
    } else if label == "preview" {
        "preview"
    } else {
        "settings"
    };
    let count = tauri::Manager::webview_windows(&app).keys().filter(|l| l.starts_with("saver-")).count();
    WindowMode {
        mode,
        monitor_index: label.strip_prefix("saver-").and_then(|s| s.parse().ok()).unwrap_or(0),
        monitor_count: count.max(1),
        mouse_deadzone_px: windows_mgr::MOUSE_DEADZONE_PX,
        startup_grace_ms: windows_mgr::STARTUP_GRACE.as_millis() as u64,
    }
}
