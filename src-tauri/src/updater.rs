//! Keeps release builds up to date from GitHub Releases (see photopile_core::update).

use crate::app::AppState;
use photopile_core::update::{self, UpdateLock, UpdateState};
use photopile_core::util::now_secs;
use serde::Serialize;
use std::time::Duration;
use tauri::{AppHandle, Manager};

/// How often to ask GitHub (well inside its 60 requests/hour anonymous limit).
const CHECK_EVERY_SECS: u64 = 24 * 60 * 60;

/// The release tag this build came from, e.g. "v0.2.0". None for local builds.
pub fn release_tag() -> Option<&'static str> {
    Some(env!("PHOTOPILE_RELEASE")).filter(|s| !s.is_empty())
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum UpdateStatus {
    /// Already on the newest release.
    UpToDate { version: String },
    /// A newer release was installed; it takes effect next launch.
    Updated { version: String },
    /// A local build: never replaced, but tell the user what's out there.
    LocalBuild { latest: String, url: String },
    Error { message: String },
}

/// Check GitHub and, for release builds, install anything newer.
pub async fn check_and_install(app: &AppHandle) -> UpdateStatus {
    let state = app.state::<AppState>();
    let Ok(dir) = app.path().app_local_data_dir() else {
        return UpdateStatus::Error { message: "no data folder".into() };
    };
    let Some(_lock) = UpdateLock::try_acquire(&dir) else {
        return UpdateStatus::Error { message: "another PhotoPile window is already checking for updates".into() };
    };
    let mut saved = UpdateState::load(&dir);
    saved.last_check = now_secs();
    let result = run(&state.client).await;
    match &result {
        UpdateStatus::Error { message } => saved.last_error = Some(message.clone()),
        UpdateStatus::UpToDate { version } | UpdateStatus::Updated { version } => {
            saved.latest_seen = Some(version.clone());
            saved.last_error = None;
        }
        UpdateStatus::LocalBuild { latest, .. } => saved.latest_seen = Some(latest.clone()),
    }
    saved.save(&dir);
    result
}

async fn run(client: &photopile_core::reqwest::Client) -> UpdateStatus {
    let rel = match update::latest_release(client).await {
        Ok(r) => r,
        Err(e) => return UpdateStatus::Error { message: format!("couldn't reach GitHub ({e})") },
    };
    let Some(current) = release_tag() else {
        return UpdateStatus::LocalBuild { latest: rel.tag, url: rel.url };
    };
    if !update::is_newer(&rel.tag, current) {
        return UpdateStatus::UpToDate { version: current.to_string() };
    }
    log::info!("update: {current} -> {} available, downloading", rel.tag);
    let bytes = match update::download(client, &rel).await {
        Ok(b) => b,
        Err(e) => return UpdateStatus::Error { message: format!("download of {} failed: {e}", rel.tag) },
    };
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return UpdateStatus::Error { message: e.to_string() },
    };
    match tokio::task::spawn_blocking(move || update::install_over(&exe, &bytes)).await {
        Ok(Ok(())) => {
            log::info!("update: installed {}", rel.tag);
            UpdateStatus::Updated { version: rel.tag }
        }
        Ok(Err(e)) => UpdateStatus::Error { message: format!("couldn't install {}: {e}", rel.tag) },
        Err(e) => UpdateStatus::Error { message: e.to_string() },
    }
}

/// Background check about once a day, if enabled. Release builds only.
pub fn start_auto_update(app: &AppHandle) {
    if release_tag().is_none() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Let the saver/settings window settle first.
        tokio::time::sleep(Duration::from_secs(60)).await;
        loop {
            let state = app.state::<AppState>();
            let due = app
                .path()
                .app_local_data_dir()
                .map(|d| now_secs().saturating_sub(UpdateState::load(&d).last_check) >= CHECK_EVERY_SECS)
                .unwrap_or(false);
            if state.settings().auto_update && due {
                match check_and_install(&app).await {
                    UpdateStatus::Error { message } => log::warn!("update check: {message}"),
                    UpdateStatus::Updated { version } => log::info!("updated to {version}; used from next launch"),
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_secs(60 * 60)).await;
        }
    });
}
