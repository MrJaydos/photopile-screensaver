//! Window creation for each mode.
//!
//! Screensaver mode spawns one independent borderless, always-on-top, full-screen
//! window per physical monitor (never one canvas stretched across monitors). Each
//! window runs its own collage engine with its own random layout and photo queue.

use crate::app::exit_saver;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// Movement smaller than this (logical px) is ignored: desk vibrations, high-DPI mouse jitter.
pub const MOUSE_DEADZONE_PX: f64 = 5.0;
/// Input during the first moments is ignored: Windows fires synthetic mouse moves
/// when the saver windows appear.
pub const STARTUP_GRACE: Duration = Duration::from_millis(900);

const BLACK: tauri::window::Color = tauri::window::Color(0, 0, 0, 255);

pub fn open_saver_windows(app: &AppHandle) -> tauri::Result<()> {
    let mut monitors = app.available_monitors()?;
    if monitors.is_empty() {
        monitors.extend(app.primary_monitor()?);
    }
    // Stable order: primary first, then left-to-right.
    let primary_pos = app.primary_monitor().ok().flatten().map(|m| *m.position());
    monitors.sort_by_key(|m| (Some(*m.position()) != primary_pos, m.position().x, m.position().y));

    for (i, m) in monitors.iter().enumerate() {
        let label = format!("saver-{i}");
        let pos = *m.position();
        let size = *m.size();
        log::info!(
            "monitor {i}: {:?} at ({}, {}) {}x{} physical, scale {}",
            m.name(),
            pos.x,
            pos.y,
            size.width,
            size.height,
            m.scale_factor()
        );
        let w = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("index.html".into()))
            .title("PhotoPile")
            .decorations(false)
            .resizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .shadow(false)
            .focused(i == 0)
            .visible(false)
            .background_color(BLACK)
            .build()?;
        // Position/size in *physical* pixels on the target monitor, then go full
        // screen there. (Logical builder coordinates are ambiguous when monitors
        // have different DPI scaling.)
        w.set_position(PhysicalPosition::new(pos.x, pos.y))?;
        w.set_size(PhysicalSize::new(size.width, size.height))?;
        w.set_fullscreen(true)?;
        let _ = w.set_cursor_visible(false);
        schedule_show_fallback(&w);
    }
    Ok(())
}

/// Windows are shown when the page reports ready (no white flash). If the page
/// never reports (broken frontend), show anyway so input can still dismiss it.
fn schedule_show_fallback(w: &WebviewWindow) {
    let w = w.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(2500)).await;
        if !w.is_visible().unwrap_or(true) {
            log::warn!("{} did not report ready; showing anyway", w.label());
            show_saver_window(&w);
        }
    });
}

pub fn show_saver_window(w: &WebviewWindow) {
    let _ = w.show();
    let _ = w.set_cursor_visible(false);
    if w.label() == "saver-0" {
        let _ = w.set_focus();
    }
}

/// Backstop for the in-page input listeners: poll the global cursor position and
/// exit on real movement anywhere (covers the cursor being over a monitor whose
/// webview hasn't received focus or mouse events yet).
pub fn start_input_watchdog(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let started = Instant::now();
        std::thread::sleep(STARTUP_GRACE);
        let scale = app.primary_monitor().ok().flatten().map(|m| m.scale_factor()).unwrap_or(1.0);
        let threshold = MOUSE_DEADZONE_PX * scale;
        let Ok(origin) = app.cursor_position() else {
            log::warn!("cursor_position unavailable; relying on page input events");
            return;
        };
        loop {
            std::thread::sleep(Duration::from_millis(80));
            if let Ok(p) = app.cursor_position() {
                let (dx, dy) = (p.x - origin.x, p.y - origin.y);
                if (dx * dx + dy * dy).sqrt() > threshold {
                    log::info!("cursor moved {:.1}px after {:?}; exiting", (dx * dx + dy * dy).sqrt(), started.elapsed());
                    let h = app.clone();
                    let _ = app.run_on_main_thread(move || exit_saver(&h));
                    return;
                }
            }
        }
    });
}

pub fn open_settings_window(app: &AppHandle) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.set_focus();
        return Ok(());
    }
    WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
        .title("PhotoPile Screensaver Settings")
        .inner_size(1040.0, 780.0)
        .min_inner_size(760.0, 560.0)
        .center()
        .build()?;
    Ok(())
}

/// `/p <HWND>`: embed a lightweight renderer inside the Screen Saver Settings
/// dialog's mini monitor. Returns an error if embedding is impossible; the caller
/// then exits cleanly.
pub fn open_preview_window(app: &AppHandle, parent: isize) -> Result<(), String> {
    #[cfg(windows)]
    {
        if !crate::platform::win::is_window(parent) {
            return Err("parent HWND is not a window".into());
        }
        let w = WebviewWindowBuilder::new(app, "preview", WebviewUrl::App("index.html".into()))
            .title("PhotoPile Preview")
            .decorations(false)
            .resizable(false)
            .skip_taskbar(true)
            .focused(false)
            .visible(false)
            .shadow(false)
            .background_color(BLACK)
            .inner_size(160.0, 120.0)
            .build()
            .map_err(|e| e.to_string())?;
        let hwnd = w.hwnd().map_err(|e| e.to_string())?.0 as isize;
        let (cw, ch) = crate::platform::win::embed_as_child(hwnd, parent)?;
        let _ = w.set_size(PhysicalSize::new(cw, ch));
        // Exit when the dialog closes or switches to another screensaver.
        let handle = app.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(300));
            if !crate::platform::win::is_window(parent) {
                let h = handle.clone();
                let _ = handle.run_on_main_thread(move || h.exit(0));
                return;
            }
        });
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (app, parent);
        Err("preview embedding is only supported on Windows".into())
    }
}

/// Used by `saver_ready` to show the right window.
pub fn on_page_ready(app: &AppHandle, label: &str) {
    if let Some(w) = app.get_webview_window(label) {
        if label.starts_with("saver-") {
            show_saver_window(&w);
        } else if label == "preview" {
            let _ = w.show();
        }
    }
}
