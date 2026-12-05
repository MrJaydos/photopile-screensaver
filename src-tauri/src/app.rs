//! Application state and the per-mode startup router.

use crate::{commands, logger, platform, protocol, updater, windows_mgr};
use photopile_core::{
    cache::Cache,
    google,
    reqwest,
    sync::{self, SyncOptions, SyncState},
    Mode, Settings,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, RunEvent};

pub struct AppState {
    pub mode: Mode,
    pub settings_path: PathBuf,
    pub settings: RwLock<Settings>,
    pub cache: Arc<Mutex<Cache>>,
    pub client: reqwest::Client,
    pub syncing: AtomicBool,
    /// Set to stop the running sync (Cancel button, or the album/folder changed).
    pub cancel_sync: Arc<AtomicBool>,
    /// Photo id -> label of the saver window showing it, so no photo is on two
    /// monitors at once.
    pub claims: Mutex<HashMap<String, String>>,
    /// Set once exit has started, so we never run teardown twice.
    pub exiting: AtomicBool,
}

impl AppState {
    pub fn settings(&self) -> Settings {
        self.settings.read().unwrap().clone()
    }
    pub fn cache_root(&self) -> PathBuf {
        self.cache.lock().unwrap().root().to_path_buf()
    }
}

pub fn run(mode: Mode) {
    // Only one full-screen saver at a time (Windows can double-launch on wake).
    if mode == Mode::Screensaver && !platform::acquire_single_instance("PhotoPileScreensaver") {
        return;
    }

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .register_asynchronous_uri_scheme_protocol(protocol::SCHEME, protocol::handle)
        .invoke_handler(tauri::generate_handler![
            commands::get_settings,
            commands::save_settings,
            commands::list_photos,
            commands::mark_shown,
            commands::sync_now,
            commands::cancel_sync,
            commands::claim_photo,
            commands::release_photo,
            commands::check_for_updates,
            commands::get_status,
            commands::clear_cache,
            commands::open_cache_folder,
            commands::preview_fullscreen,
            commands::install_screensaver,
            commands::exit_saver,
            commands::saver_ready,
            commands::window_mode,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let config_dir = app.path().app_config_dir()?;
            let data_dir = app.path().app_local_data_dir()?;
            std::fs::create_dir_all(&config_dir)?;
            std::fs::create_dir_all(&data_dir)?;
            logger::init(data_dir.join("photopile.log"));
            log::info!("PhotoPile {} starting in mode {mode:?}", env!("PHOTOPILE_BUILD"));

            let settings_path = config_dir.join("settings.json");
            let settings = Settings::load(&settings_path);
            let cache = Cache::open(data_dir.join("photo-cache"))?;
            log::info!("cache: {} photos, {} bytes", cache.len(), cache.total_bytes());

            app.manage(AppState {
                mode,
                settings_path,
                settings: RwLock::new(settings),
                cache: Arc::new(Mutex::new(cache)),
                client: google::http_client(),
                syncing: AtomicBool::new(false),
                cancel_sync: Arc::new(AtomicBool::new(false)),
                claims: Mutex::new(HashMap::new()),
                exiting: AtomicBool::new(false),
            });

            match mode {
                Mode::Screensaver => {
                    windows_mgr::open_saver_windows(&handle)?;
                    windows_mgr::start_input_watchdog(&handle);
                    start_background_sync(&handle, true);
                    start_touch_flusher(&handle);
                    updater::start_auto_update(&handle);
                }
                Mode::Preview { parent } => {
                    if let Err(e) = windows_mgr::open_preview_window(&handle, parent) {
                        // Embedding not possible: exit cleanly, Windows shows a blank box.
                        log::warn!("preview unavailable: {e}");
                        handle.exit(0);
                    }
                }
                Mode::Configure { .. } => {
                    windows_mgr::open_settings_window(&handle)?;
                    updater::start_auto_update(&handle);
                }
            }
            Ok(())
        });

    let app = match builder.build(tauri::generate_context!()) {
        Ok(a) => a,
        Err(e) => {
            // Most likely cause: WebView2 runtime missing. Never leave a hung process.
            eprintln!("PhotoPile failed to start: {e}");
            platform::fatal_message("PhotoPile could not start", &format!("{e}\n\nIs the Microsoft Edge WebView2 Runtime installed?"));
            return;
        }
    };

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            if let Some(state) = handle.try_state::<AppState>() {
                let _ = state.cache.lock().unwrap().flush_touches();
            }
        }
    });
}

/// Stop the screensaver: flush state, close every window, exit the process.
pub fn exit_saver(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.exiting.swap(true, Ordering::SeqCst) {
        return;
    }
    log::info!("exiting screensaver");
    // Hide windows first so the desktop reappears instantly.
    for w in app.webview_windows().values() {
        let _ = w.hide();
    }
    app.exit(0);
}

/// Sync on start (if stale) and then every `sync_interval_minutes`.
pub fn start_background_sync(app: &AppHandle, saver_mode: bool) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Let the first frames render smoothly before doing any heavy work.
        tokio::time::sleep(Duration::from_secs(if saver_mode { 12 } else { 2 })).await;
        loop {
            let (interval, stale) = {
                let state = app.state::<AppState>();
                let s = state.settings();
                let interval = Duration::from_secs(s.sync_interval_minutes as u64 * 60);
                let last = SyncState::load(&state.cache_root()).last_attempt;
                let age = photopile_core::util::now_secs().saturating_sub(last);
                let has_source = !s.google_album_url.is_empty() || !s.local_folder.is_empty();
                (interval, has_source && age >= interval.as_secs())
            };
            if stale {
                let _ = run_sync_and_notify(&app, if saver_mode { 2 } else { 4 }).await;
            }
            tokio::time::sleep(interval.min(Duration::from_secs(15 * 60)).max(Duration::from_secs(60))).await;
        }
    });
}

/// Run one sync, forwarding progress to every window. Errors are returned as text.
pub async fn run_sync_and_notify(app: &AppHandle, concurrency: usize) -> Result<sync::SyncReport, String> {
    let state = app.state::<AppState>();
    // A cancelled sync stops within a moment: wait for it rather than refusing.
    for _ in 0..50 {
        if !(state.syncing.load(Ordering::SeqCst) && state.cancel_sync.load(Ordering::SeqCst)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if state.syncing.swap(true, Ordering::SeqCst) {
        return Err("A sync is already running.".into());
    }
    state.cancel_sync.store(false, Ordering::SeqCst);
    let emitter = app.clone();
    let opts = SyncOptions {
        settings: state.settings(),
        concurrency,
        progress: Arc::new(move |p| {
            let _ = emitter.emit("sync-progress", p);
        }),
        cancel: state.cancel_sync.clone(),
    };
    let result = sync::run_sync(state.cache.clone(), &state.client, opts).await;
    state.syncing.store(false, Ordering::SeqCst);
    match result {
        Ok(report) => {
            log::info!("sync finished: {}", sync::summary(&report));
            for e in &report.errors {
                log::warn!("sync: {e}");
            }
            if report.changed {
                let photos = state.cache.lock().unwrap().photo_list();
                let _ = app.emit("photos-changed", photos);
            }
            Ok(report)
        }
        Err(sync::SyncError::Cancelled) => {
            log::info!("sync cancelled");
            let photos = state.cache.lock().unwrap().photo_list();
            let _ = app.emit("photos-changed", photos);
            Err("Sync cancelled.".into())
        }
        Err(e) => Err(if matches!(e, sync::SyncError::AlreadyRunning) {
            "Another PhotoPile window is syncing right now. Try again in a minute.".into()
        } else {
            e.to_string()
        }),
    }
}

/// Persist LRU "last shown" times every few minutes while the saver runs.
fn start_touch_flusher(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(180)).await;
            let state = app.state::<AppState>();
            if !state.syncing.load(Ordering::SeqCst) {
                let _ = state.cache.lock().unwrap().flush_touches();
            }
        }
    });
}
