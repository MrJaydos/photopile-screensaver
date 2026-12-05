//! User settings, persisted as JSON in the platform config directory.
//!
//! Every field has a default (`#[serde(default)]`) so settings files written by
//! older/newer versions always load. Values are clamped on load and on save so a
//! hand-edited file can never make the renderer misbehave.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    // ---- Sources -----------------------------------------------------------
    /// `https://photos.app.goo.gl/...` or `https://photos.google.com/share/...`
    pub google_album_url: String,
    /// Optional local folder used as a fallback / additional source.
    pub local_folder: String,
    /// Re-poll the album this often while the saver or settings app is running.
    pub sync_interval_minutes: u32,
    /// LRU cache size limit on disk.
    pub cache_limit_mb: u32,

    // ---- Collage engine ----------------------------------------------------
    /// A new photo drops every `min..=max` seconds (uniformly random).
    pub drop_interval_min_secs: f32,
    pub drop_interval_max_secs: f32,
    /// Maximum prints on screen per monitor; the oldest are retired beyond this.
    pub max_photos: u32,
    /// Print size as a fraction of the monitor's short side (area-equivalent square).
    pub min_scale: f32,
    pub max_scale: f32,
    /// Prints rotate uniformly in `-rotation_deg..=rotation_deg`.
    pub rotation_deg: f32,
    /// White border as a percentage of the print's short side.
    pub border_pct: f32,
    /// Thicker bottom margin, like an instant-camera print.
    pub polaroid_style: bool,
    /// Table colour behind the pile (CSS colour).
    pub background_color: String,

    // ---- Power / OLED ------------------------------------------------------
    /// Fade to black after this many minutes. 0 = never.
    pub dim_after_minutes: u32,

    // ---- Updates -----------------------------------------------------------
    /// Install new GitHub releases automatically (release builds only).
    pub auto_update: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            google_album_url: String::new(),
            local_folder: String::new(),
            sync_interval_minutes: 15,
            cache_limit_mb: 1024,
            drop_interval_min_secs: 4.0,
            drop_interval_max_secs: 8.0,
            max_photos: 26,
            min_scale: 0.24,
            max_scale: 0.52,
            rotation_deg: 14.0,
            border_pct: 4.0,
            polaroid_style: true,
            background_color: "#1d1f24".into(),
            dim_after_minutes: 0,
            auto_update: true,
        }
    }
}

impl Settings {
    /// Force every value into a sane range. Idempotent.
    pub fn sanitized(mut self) -> Self {
        fn clampf(v: f32, lo: f32, hi: f32, dflt: f32) -> f32 {
            if v.is_finite() { v.clamp(lo, hi) } else { dflt }
        }
        let d = Settings::default();
        self.google_album_url = self.google_album_url.trim().to_string();
        self.local_folder = self.local_folder.trim().trim_matches('"').to_string();
        self.sync_interval_minutes = self.sync_interval_minutes.clamp(5, 24 * 60);
        self.cache_limit_mb = self.cache_limit_mb.clamp(64, 64 * 1024);
        self.drop_interval_min_secs = clampf(self.drop_interval_min_secs, 1.0, 120.0, d.drop_interval_min_secs);
        self.drop_interval_max_secs = clampf(self.drop_interval_max_secs, 1.0, 120.0, d.drop_interval_max_secs);
        if self.drop_interval_max_secs < self.drop_interval_min_secs {
            std::mem::swap(&mut self.drop_interval_min_secs, &mut self.drop_interval_max_secs);
        }
        self.max_photos = self.max_photos.clamp(3, 80);
        self.min_scale = clampf(self.min_scale, 0.08, 0.9, d.min_scale);
        self.max_scale = clampf(self.max_scale, 0.08, 0.9, d.max_scale);
        if self.max_scale < self.min_scale {
            std::mem::swap(&mut self.min_scale, &mut self.max_scale);
        }
        self.rotation_deg = clampf(self.rotation_deg, 0.0, 45.0, d.rotation_deg);
        self.border_pct = clampf(self.border_pct, 0.0, 15.0, d.border_pct);
        if !is_safe_css_color(&self.background_color) {
            self.background_color = d.background_color;
        }
        self.dim_after_minutes = self.dim_after_minutes.min(24 * 60);
        self
    }

    /// Load from `path`; a missing or corrupt file yields defaults (never an error:
    /// a screensaver must always start).
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Settings>(&text) {
                Ok(s) => s.sanitized(),
                Err(e) => {
                    log::warn!("settings file {} is corrupt ({e}); using defaults", path.display());
                    Settings::default()
                }
            },
            Err(_) => Settings::default(),
        }
    }

    /// Atomically write to `path` (temp file + rename).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        crate::util::atomic_write(path, json.as_bytes())
    }
}

/// Only `#rgb` / `#rrggbb` colours are accepted: the value ends up in CSS.
fn is_safe_css_color(s: &str) -> bool {
    let Some(hex) = s.strip_prefix('#') else { return false };
    matches!(hex.len(), 3 | 6) && hex.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_json_fills_defaults() {
        let s: Settings = serde_json::from_str(r#"{"maxPhotos": 10}"#).unwrap();
        assert_eq!(s.max_photos, 10);
        assert_eq!(s.cache_limit_mb, 1024);
    }

    #[test]
    fn sanitize_swaps_and_clamps() {
        let s = Settings {
            min_scale: 0.7,
            max_scale: 0.2,
            drop_interval_min_secs: f32::NAN,
            max_photos: 1000,
            background_color: "red; background:url(x)".into(),
            ..Default::default()
        }
        .sanitized();
        assert!(s.min_scale < s.max_scale);
        assert_eq!(s.drop_interval_min_secs, 4.0);
        assert_eq!(s.max_photos, 80);
        assert_eq!(s.background_color, "#1d1f24");
    }

    #[test]
    fn roundtrip_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub/settings.json");
        let s = Settings { google_album_url: "https://photos.app.goo.gl/abc".into(), ..Default::default() };
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
    }
}
