//! Sync worker: Google shared album + local folder → normalised local cache.
//!
//! Safety rules (offline-first):
//! * A failed or partial album fetch never prunes anything.
//! * An unreadable local folder (unplugged drive) never prunes anything.
//! * Clearing a source in settings *does* prune that source's photos.
//! * Photos downloaded during this run are protected from LRU eviction; when the
//!   cache is full of protected photos, downloading stops (no churn).

use crate::cache::{Cache, CacheEntry, SyncLock, Source};
use crate::google::{self, RemotePhoto};
use crate::imaging;
use crate::settings::Settings;
use crate::util::{now_secs, stable_id};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Max photos downloaded per sync pass; the next pass continues.
const MAX_NEW_PER_PASS: usize = 600;
const LOCAL_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff"];
const LOCAL_MAX_FILES: usize = 20_000;
const LOCAL_MAX_DEPTH: usize = 8;
const MAX_DOWNLOAD_BYTES: usize = 60 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncProgress {
    /// "fetching" | "downloading" | "importing" | "pruning" | "done"
    pub phase: String,
    pub done: usize,
    pub total: usize,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub album_title: Option<String>,
    /// Still photos found in the album (videos excluded).
    pub album_photos: usize,
    pub videos_skipped: usize,
    pub local_photos: usize,
    pub downloaded: usize,
    pub imported: usize,
    pub removed: usize,
    pub evicted: usize,
    pub failed: usize,
    pub cache_full: bool,
    pub total_cached: usize,
    pub cache_bytes: u64,
    pub errors: Vec<String>,
    pub finished_at: u64,
    /// True if the cache contents changed (renderers should refresh their lists).
    pub changed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncState {
    pub last_attempt: u64,
    pub last_success: u64,
    pub last_report: Option<SyncReport>,
}

impl SyncState {
    pub fn path(cache_root: &Path) -> PathBuf {
        cache_root.join("sync_state.json")
    }
    pub fn load(cache_root: &Path) -> Self {
        std::fs::read(Self::path(cache_root)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self, cache_root: &Path) {
        if let Ok(j) = serde_json::to_vec_pretty(self) {
            let _ = crate::util::atomic_write(&Self::path(cache_root), &j);
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("another sync is already running")]
    AlreadyRunning,
    #[error("sync cancelled")]
    Cancelled,
}

pub type ProgressFn = Arc<dyn Fn(SyncProgress) + Send + Sync>;

pub struct SyncOptions {
    pub settings: Settings,
    /// Parallel downloads/decodes. Use fewer while the saver is animating.
    pub concurrency: usize,
    pub progress: ProgressFn,
    /// Set to stop the sync early. Photos already downloaded are kept.
    pub cancel: Arc<AtomicBool>,
}

impl SyncOptions {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

/// Resolves once `flag` is set (polled; used to abort long network calls).
async fn wait_for(flag: &AtomicBool) {
    while !flag.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

fn emit(p: &ProgressFn, phase: &str, done: usize, total: usize, message: impl Into<String>) {
    p(SyncProgress { phase: phase.into(), done, total, message: message.into() });
}

/// Run one full sync pass. The cache mutex is only held for short, non-async sections.
pub async fn run_sync(cache: Arc<Mutex<Cache>>, client: &reqwest::Client, opts: SyncOptions) -> Result<SyncReport, SyncError> {
    let root = cache.lock().unwrap().root().to_path_buf();
    let _lock = SyncLock::try_acquire(&root).ok_or(SyncError::AlreadyRunning)?;
    let mut state = SyncState::load(&root);
    state.last_attempt = now_secs();
    state.save(&root);

    let s = &opts.settings;
    let limit = s.cache_limit_mb as u64 * 1024 * 1024;
    let mut report = SyncReport::default();
    let mut protect: HashSet<String> = HashSet::new();
    cache.lock().unwrap().reload();

    // ---------------- Google shared album ----------------
    let album_url = s.google_album_url.trim().to_string();
    if album_url.is_empty() {
        report.removed += prune(&cache, |src| matches!(src, Source::Google { .. }), &HashSet::new());
    } else {
        emit(&opts.progress, "fetching", 0, 0, "Reading shared album…");
        let fetched = tokio::select! {
            r = google::fetch_album(client, &album_url) => r,
            _ = wait_for(&opts.cancel) => return Err(SyncError::Cancelled),
        };
        match fetched {
            Ok(album) => {
                report.album_title = album.title.clone();
                report.album_photos = album.photos.len();
                report.videos_skipped = album.videos_skipped;
                let source = Source::Google { album: album_url.clone() };
                let ids: Vec<(String, RemotePhoto)> =
                    album.photos.into_iter().map(|p| (stable_id("google", &p.key), p)).collect();
                let wanted: HashSet<String> = ids.iter().map(|(id, _)| id.clone()).collect();

                // Prune photos removed from the album (only with a complete listing).
                if !album.partial {
                    emit(&opts.progress, "pruning", 0, 0, "Removing photos deleted from the album…");
                    report.removed += prune(&cache, |src| matches!(src, Source::Google { .. }), &wanted);
                }

                let new: Vec<(String, RemotePhoto)> = {
                    let mut c = cache.lock().unwrap();
                    ids.into_iter()
                        .filter(|(id, _)| {
                            // Already cached: just re-tag (the album URL may have changed).
                            if c.contains(id) {
                                c.set_source(id, source.clone());
                                false
                            } else {
                                true
                            }
                        })
                        .take(MAX_NEW_PER_PASS)
                        .collect()
                };
                // Only this run's downloads are protected from eviction; older cached
                // photos can still be evicted (LRU) when the album outgrows the cache.

                let total = new.len();
                emit(&opts.progress, "downloading", 0, total, format!("Found {} photos, downloading {total} new…", report.album_photos));
                let mut results = futures::stream::iter(new.into_iter().map(|(id, p)| {
                    let client = client.clone();
                    async move {
                        let r = download_and_normalize(&client, &p).await;
                        (id, p, r)
                    }
                }))
                .buffer_unordered(opts.concurrency.max(1));

                let mut done = 0;
                loop {
                    let next = tokio::select! {
                        n = results.next() => n,
                        _ = wait_for(&opts.cancel) => None,
                    };
                    let Some((id, p, r)) = next else { break };
                    done += 1;
                    match r {
                        Ok(n) => {
                            let mut c = cache.lock().unwrap();
                            let now = now_secs();
                            let entry = CacheEntry {
                                id: id.clone(),
                                source: source.clone(),
                                key: p.key.clone(),
                                width: n.width,
                                height: n.height,
                                bytes: 0,
                                added_at: now,
                                last_used: now,
                            };
                            if let Err(e) = c.insert(entry, &n.jpeg) {
                                report.failed += 1;
                                report.errors.push(format!("write failed: {e}"));
                                continue;
                            }
                            report.downloaded += 1;
                            protect.insert(id);
                            let ev = c.evict_to(limit, &protect);
                            report.evicted += ev.len();
                            if c.total_bytes() > limit {
                                report.cache_full = true;
                            }
                            if done % 10 == 0 {
                                let _ = c.save();
                            }
                        }
                        Err(DownloadError::Video) => report.videos_skipped += 1,
                        Err(e) => {
                            report.failed += 1;
                            if report.errors.len() < 10 {
                                report.errors.push(e.to_string());
                            }
                        }
                    }
                    emit(&opts.progress, "downloading", done, total, format!("Downloaded {done} of {total}"));
                    if report.cache_full {
                        report.errors.push(format!("Cache limit ({} MB) reached; increase it to keep more photos.", s.cache_limit_mb));
                        break;
                    }
                }
                if album.partial {
                    report.errors.push("Album listing was incomplete (pagination failed); nothing was pruned.".into());
                }
            }
            Err(e) => {
                log::warn!("album fetch failed: {e}");
                report.errors.push(format!("Google Photos: {e}"));
            }
        }
    }

    if opts.cancelled() {
        let _ = cache.lock().unwrap().save();
        return Err(SyncError::Cancelled);
    }

    // ---------------- Local folder ----------------
    let folder = s.local_folder.trim().to_string();
    if folder.is_empty() {
        report.removed += prune(&cache, |src| matches!(src, Source::Local { .. }), &HashSet::new());
    } else if Path::new(&folder).is_dir() {
        emit(&opts.progress, "importing", 0, 0, "Scanning local folder…");
        let files = tokio::task::spawn_blocking({
            let folder = folder.clone();
            move || scan_folder(Path::new(&folder))
        })
        .await
        .unwrap_or_default();
        report.local_photos = files.len();
        let ids: Vec<(String, LocalFile)> = files.into_iter().map(|f| (stable_id("local", &f.fingerprint()), f)).collect();
        let wanted: HashSet<String> = ids.iter().map(|(id, _)| id.clone()).collect();
        report.removed += prune(&cache, |src| matches!(src, Source::Local { .. }), &wanted);
        let new: Vec<(String, LocalFile)> = {
            let c = cache.lock().unwrap();
            ids.into_iter().filter(|(id, _)| !c.contains(id)).take(MAX_NEW_PER_PASS).collect()
        };
        let total = new.len();
        let source = Source::Local { folder: folder.clone() };
        let mut results = futures::stream::iter(new.into_iter().map(|(id, f)| async move {
            let path = f.path.clone();
            let r = tokio::task::spawn_blocking(move || {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                imaging::normalize(&bytes).map_err(|e| e.to_string())
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            (id, f, r)
        }))
        .buffer_unordered(opts.concurrency.max(1));
        let mut done = 0;
        while let Some((id, f, r)) = results.next().await {
            done += 1;
            match r {
                Ok(n) => {
                    let mut c = cache.lock().unwrap();
                    let now = now_secs();
                    let entry = CacheEntry {
                        id: id.clone(),
                        source: source.clone(),
                        key: f.path.to_string_lossy().into(),
                        width: n.width,
                        height: n.height,
                        bytes: 0,
                        added_at: now,
                        last_used: now,
                    };
                    if c.insert(entry, &n.jpeg).is_ok() {
                        report.imported += 1;
                        protect.insert(id);
                        report.evicted += c.evict_to(limit, &protect).len();
                        if c.total_bytes() > limit {
                            report.cache_full = true;
                        }
                    }
                }
                Err(e) => {
                    report.failed += 1;
                    if report.errors.len() < 10 {
                        report.errors.push(format!("{}: {e}", f.path.display()));
                    }
                }
            }
            emit(&opts.progress, "importing", done, total, format!("Imported {done} of {total} local photos"));
            if report.cache_full || opts.cancelled() {
                break;
            }
        }
    } else {
        report.errors.push(format!("Local folder not found: {folder} (keeping previously imported photos)"));
    }

    if opts.cancelled() {
        let _ = cache.lock().unwrap().save();
        return Err(SyncError::Cancelled);
    }

    // ---------------- Finish ----------------
    {
        let mut c = cache.lock().unwrap();
        report.evicted += c.evict_to(limit, &protect).len();
        if let Err(e) = c.save() {
            report.errors.push(format!("could not save cache index: {e}"));
        }
        report.total_cached = c.len();
        report.cache_bytes = c.total_bytes();
    }
    report.finished_at = now_secs();
    report.changed = report.downloaded + report.imported + report.removed + report.evicted > 0;
    let any_source_ok = !report.errors.iter().any(|e| e.starts_with("Google Photos:")) || report.local_photos > 0;
    if any_source_ok {
        state.last_success = report.finished_at;
    }
    state.last_report = Some(report.clone());
    state.save(&root);
    emit(&opts.progress, "done", report.total_cached, report.total_cached, summary(&report));
    Ok(report)
}

pub fn summary(r: &SyncReport) -> String {
    let mut parts = Vec::new();
    if r.album_photos > 0 || r.album_title.is_some() {
        parts.push(format!("{} photos in album", r.album_photos));
    }
    if r.local_photos > 0 {
        parts.push(format!("{} in local folder", r.local_photos));
    }
    if r.downloaded + r.imported > 0 {
        parts.push(format!("{} new", r.downloaded + r.imported));
    }
    if r.removed > 0 {
        parts.push(format!("{} removed", r.removed));
    }
    if r.videos_skipped > 0 {
        parts.push(format!("{} videos skipped", r.videos_skipped));
    }
    parts.push(format!("{} cached ({:.0} MB)", r.total_cached, r.cache_bytes as f64 / 1048576.0));
    parts.join(" · ")
}

/// Remove entries matching `is_source` whose id is not in `keep`. Returns count.
fn prune(cache: &Arc<Mutex<Cache>>, is_source: impl Fn(&Source) -> bool, keep: &HashSet<String>) -> usize {
    let mut c = cache.lock().unwrap();
    let doomed: Vec<String> = c.entries().filter(|e| is_source(&e.source) && !keep.contains(&e.id)).map(|e| e.id.clone()).collect();
    for id in &doomed {
        c.remove(id);
    }
    doomed.len()
}

#[derive(Debug, thiserror::Error)]
enum DownloadError {
    #[error("download failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("download failed: HTTP {0}")]
    Status(u16),
    #[error("download too large")]
    TooLarge,
    #[error("video skipped")]
    Video,
    #[error("{0}")]
    Image(String),
}

async fn download_and_normalize(client: &reqwest::Client, p: &RemotePhoto) -> Result<imaging::Normalized, DownloadError> {
    let mut last_err = None;
    for attempt in 0..3u64 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(800 * attempt)).await;
        }
        match fetch_bytes(client, &p.download_url()).await {
            Ok(bytes) => {
                return tokio::task::spawn_blocking(move || imaging::normalize(&bytes))
                    .await
                    .map_err(|e| DownloadError::Image(e.to_string()))?
                    .map_err(|e| match e {
                        imaging::ImagingError::Unsupported => DownloadError::Video,
                        other => DownloadError::Image(other.to_string()),
                    });
            }
            Err(e @ (DownloadError::Status(400..=499) | DownloadError::TooLarge)) => return Err(e),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap())
}

async fn fetch_bytes(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, DownloadError> {
    let resp = client.get(url).header("Accept", "image/jpeg,image/png,image/webp,image/*;q=0.8").send().await?;
    if !resp.status().is_success() {
        return Err(DownloadError::Status(resp.status().as_u16()));
    }
    if let Some(ct) = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) {
        if ct.starts_with("video/") {
            return Err(DownloadError::Video);
        }
    }
    if resp.content_length().unwrap_or(0) as usize > MAX_DOWNLOAD_BYTES {
        return Err(DownloadError::TooLarge);
    }
    let bytes = resp.bytes().await?;
    if bytes.len() > MAX_DOWNLOAD_BYTES {
        return Err(DownloadError::TooLarge);
    }
    Ok(bytes.to_vec())
}

// ---------------------------------------------------------------------------
// Local folder scanning
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct LocalFile {
    pub path: PathBuf,
    pub size: u64,
    pub mtime: u64,
}

impl LocalFile {
    /// Changes when the file is edited, so edited photos get re-imported.
    fn fingerprint(&self) -> String {
        format!("{}|{}|{}", self.path.to_string_lossy().to_lowercase(), self.size, self.mtime)
    }
}

pub fn scan_folder(root: &Path) -> Vec<LocalFile> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let path = e.path();
            let Ok(meta) = e.metadata() else { continue };
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            if meta.is_dir() {
                if depth < LOCAL_MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
            } else if meta.is_file() {
                let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
                if LOCAL_EXTENSIONS.contains(&ext.as_str()) && meta.len() > 0 {
                    let mtime = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    out.push(LocalFile { path, size: meta.len(), mtime });
                    if out.len() >= LOCAL_MAX_FILES {
                        return out;
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, RgbImage};

    fn write_png(path: &Path, w: u32, h: u32) {
        DynamicImage::ImageRgb8(RgbImage::new(w, h)).save_with_format(path, ImageFormat::Png).unwrap();
    }

    fn opts(folder: &Path) -> SyncOptions {
        SyncOptions {
            settings: Settings { local_folder: folder.to_string_lossy().into(), ..Default::default() },
            concurrency: 2,
            progress: Arc::new(|_| {}),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn local_folder_import_and_prune() {
        let photos = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(photos.path().join("sub")).unwrap();
        write_png(&photos.path().join("a.png"), 300, 200);
        write_png(&photos.path().join("sub/b.PNG"), 200, 300);
        std::fs::write(photos.path().join("notes.txt"), "hi").unwrap();
        std::fs::write(photos.path().join("broken.jpg"), "not a jpeg").unwrap();

        let cache = Arc::new(Mutex::new(Cache::open(cache_dir.path()).unwrap()));
        let client = google::http_client();
        let r = run_sync(cache.clone(), &client, opts(photos.path())).await.unwrap();
        assert_eq!(r.local_photos, 3, "two pngs + broken jpg found");
        assert_eq!(r.imported, 2);
        assert_eq!(r.failed, 1);
        assert!(r.changed);
        let list = cache.lock().unwrap().photo_list();
        assert_eq!(list.len(), 2);
        assert!(list.iter().any(|p| p.width == 200 && p.height == 300));

        // Second run: nothing new.
        let r2 = run_sync(cache.clone(), &client, opts(photos.path())).await.unwrap();
        assert_eq!(r2.imported, 0);
        assert!(!r2.changed);

        // Delete a file → pruned.
        std::fs::remove_file(photos.path().join("a.png")).unwrap();
        let r3 = run_sync(cache.clone(), &client, opts(photos.path())).await.unwrap();
        assert_eq!(r3.removed, 1);
        assert_eq!(cache.lock().unwrap().len(), 1);

        // Unplugged folder → nothing pruned.
        let gone = photos.path().join("does-not-exist");
        let r4 = run_sync(cache.clone(), &client, opts(&gone)).await.unwrap();
        assert_eq!(r4.removed, 0);
        assert_eq!(cache.lock().unwrap().len(), 1);
        assert!(SyncState::load(cache_dir.path()).last_report.is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_sync_is_rejected() {
        let cache_dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(Mutex::new(Cache::open(cache_dir.path()).unwrap()));
        let _held = SyncLock::try_acquire(cache_dir.path()).unwrap();
        let r = run_sync(cache, &google::http_client(), opts(Path::new("/nonexistent"))).await;
        assert!(matches!(r, Err(SyncError::AlreadyRunning)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancelled_sync_stops_and_releases_lock() {
        let photos = tempfile::tempdir().unwrap();
        for i in 0..5 {
            write_png(&photos.path().join(format!("p{i}.png")), 40, 30);
        }
        let cache_dir = tempfile::tempdir().unwrap();
        let cache = Arc::new(Mutex::new(Cache::open(cache_dir.path()).unwrap()));
        let o = opts(photos.path());
        o.cancel.store(true, Ordering::SeqCst);
        let r = run_sync(cache.clone(), &google::http_client(), o).await;
        assert!(matches!(r, Err(SyncError::Cancelled)));
        // The lock is free again for the next sync.
        assert!(SyncLock::try_acquire(cache_dir.path()).is_some());
    }

    #[test]
    fn leftover_lock_file_does_not_block() {
        // A killed process leaves sync.lock on disk but holds no OS lock on it.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sync.lock"), "stale").unwrap();
        assert!(SyncLock::try_acquire(dir.path()).is_some());
    }
}
