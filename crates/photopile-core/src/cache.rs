//! Offline-first photo cache with an LRU disk limit.
//!
//! Layout (`<cache root>` = platform local-data dir, e.g. `%LOCALAPPDATA%\com.photopile.screensaver\photo-cache`):
//!
//! ```text
//! <root>/index.json         metadata for every cached photo
//! <root>/photos/<id>.jpg    normalised (EXIF-upright, ≤2400px) JPEGs
//! <root>/sync.lock          present while a sync runs (cross-process guard)
//! <root>/sync_state.json    last successful sync time + report
//! ```
//!
//! The renderer only ever reads `photos/<id>.jpg` files listed in the index, so
//! playback keeps working with no network at all.
//!
//! Several processes may touch the cache (the full-screen saver and the settings
//! window), so every mutation is "reload from disk → apply → atomic save".

use crate::util::{atomic_write, now_secs};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Source {
    /// From a Google Photos shared album (the album URL as configured).
    Google { album: String },
    /// Imported from a local folder.
    Local { folder: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheEntry {
    pub id: String,
    pub source: Source,
    /// Source-specific stable key (media key or file path).
    pub key: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub added_at: u64,
    /// Last time this photo was shown (or added). Drives LRU eviction.
    pub last_used: u64,
}

/// What the renderer needs to know about a photo.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PhotoInfo {
    pub id: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct IndexFile {
    version: u32,
    entries: Vec<CacheEntry>,
}

pub struct Cache {
    root: PathBuf,
    entries: HashMap<String, CacheEntry>,
    /// Pending `last_used` updates not yet flushed (merged on next save).
    pending_touch: HashMap<String, u64>,
}

impl Cache {
    /// Open (creating if needed) and reconcile the index with the files on disk.
    pub fn open(root: impl Into<PathBuf>) -> std::io::Result<Self> {
        let root = root.into();
        std::fs::create_dir_all(root.join("photos"))?;
        let mut cache = Self { root, entries: HashMap::new(), pending_touch: HashMap::new() };
        cache.reload();
        cache.reconcile();
        Ok(cache)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn photos_dir(&self) -> PathBuf {
        self.root.join("photos")
    }

    fn index_path(&self) -> PathBuf {
        self.root.join("index.json")
    }

    /// Path of a cached photo. `id` is validated so it can never escape the cache dir.
    pub fn photo_path(&self, id: &str) -> Option<PathBuf> {
        is_valid_id(id).then(|| self.photos_dir().join(format!("{id}.jpg")))
    }

    /// Re-read the index from disk (another process may have changed it).
    pub fn reload(&mut self) {
        let parsed: IndexFile = std::fs::read(self.index_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        self.entries = parsed.entries.into_iter().filter(|e| is_valid_id(&e.id)).map(|e| (e.id.clone(), e)).collect();
    }

    /// Drop index entries whose file vanished, and delete files/temp files the index
    /// doesn't know about (left over from crashes).
    fn reconcile(&mut self) {
        let dir = self.photos_dir();
        let mut on_disk = HashSet::new();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for f in rd.flatten() {
                let name = f.file_name().to_string_lossy().to_string();
                match name.strip_suffix(".jpg") {
                    Some(id) if self.entries.contains_key(id) => {
                        on_disk.insert(id.to_string());
                    }
                    _ => {
                        // Orphan or *.tmp: only delete stale ones (an in-flight sync in
                        // another process may be writing it right now).
                        let stale = f
                            .metadata()
                            .and_then(|m| m.modified())
                            .map(|t| t.elapsed().map(|d| d.as_secs() > 3600).unwrap_or(false))
                            .unwrap_or(true);
                        if stale {
                            let _ = std::fs::remove_file(f.path());
                        }
                    }
                }
            }
        }
        let before = self.entries.len();
        self.entries.retain(|id, _| on_disk.contains(id));
        if self.entries.len() != before {
            let _ = self.save();
        }
    }

    /// Persist the index (merging pending LRU touches).
    pub fn save(&mut self) -> std::io::Result<()> {
        for (id, t) in self.pending_touch.drain() {
            if let Some(e) = self.entries.get_mut(&id) {
                e.last_used = e.last_used.max(t);
            }
        }
        let mut entries: Vec<CacheEntry> = self.entries.values().cloned().collect();
        entries.sort_by(|a, b| a.added_at.cmp(&b.added_at).then_with(|| a.id.cmp(&b.id)));
        let json = serde_json::to_vec(&IndexFile { version: 1, entries }).map_err(std::io::Error::other)?;
        atomic_write(&self.index_path(), &json)
    }

    /// Reload from disk, keep our pending touches, save. Use for periodic flushes
    /// from a process that does not own the sync.
    pub fn flush_touches(&mut self) -> std::io::Result<()> {
        if self.pending_touch.is_empty() {
            return Ok(());
        }
        self.reload();
        self.save()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    pub fn get(&self, id: &str) -> Option<&CacheEntry> {
        self.entries.get(id)
    }

    pub fn entries(&self) -> impl Iterator<Item = &CacheEntry> {
        self.entries.values()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> u64 {
        self.entries.values().map(|e| e.bytes).sum()
    }

    /// Photos for the renderer, oldest first.
    pub fn photo_list(&self) -> Vec<PhotoInfo> {
        let mut v: Vec<&CacheEntry> = self.entries.values().collect();
        v.sort_by(|a, b| a.added_at.cmp(&b.added_at).then_with(|| a.id.cmp(&b.id)));
        v.into_iter().map(|e| PhotoInfo { id: e.id.clone(), width: e.width, height: e.height }).collect()
    }

    /// Store a normalised JPEG and register it. Does not save the index.
    pub fn insert(&mut self, mut entry: CacheEntry, jpeg: &[u8]) -> std::io::Result<()> {
        let path = self.photo_path(&entry.id).ok_or_else(|| std::io::Error::other("invalid id"))?;
        atomic_write(&path, jpeg)?;
        entry.bytes = jpeg.len() as u64;
        self.entries.insert(entry.id.clone(), entry);
        Ok(())
    }

    /// Update metadata for an existing entry (e.g. the album URL changed).
    pub fn set_source(&mut self, id: &str, source: Source) {
        if let Some(e) = self.entries.get_mut(id) {
            e.source = source;
        }
    }

    pub fn remove(&mut self, id: &str) -> bool {
        if self.entries.remove(id).is_some() {
            if let Some(p) = self.photo_path(id) {
                let _ = std::fs::remove_file(p);
            }
            true
        } else {
            false
        }
    }

    /// Record that photos were displayed (LRU recency).
    pub fn touch(&mut self, ids: &[String]) {
        let now = now_secs();
        for id in ids {
            if self.entries.contains_key(id) {
                self.pending_touch.insert(id.clone(), now);
            }
        }
    }

    /// Evict least-recently-used entries until `total_bytes() <= limit`.
    /// Entries in `protect` (e.g. downloaded in the current sync) are never evicted.
    /// Returns evicted ids.
    pub fn evict_to(&mut self, limit: u64, protect: &HashSet<String>) -> Vec<String> {
        let mut total = self.total_bytes();
        if total <= limit {
            return Vec::new();
        }
        let mut candidates: Vec<(u64, String, u64)> = self
            .entries
            .values()
            .filter(|e| !protect.contains(&e.id))
            .map(|e| (self.pending_touch.get(&e.id).copied().unwrap_or(e.last_used).max(e.last_used), e.id.clone(), e.bytes))
            .collect();
        candidates.sort();
        let mut evicted = Vec::new();
        for (_, id, bytes) in candidates {
            if total <= limit {
                break;
            }
            self.remove(&id);
            total = total.saturating_sub(bytes);
            evicted.push(id);
        }
        evicted
    }

    /// Delete everything.
    pub fn clear(&mut self) -> std::io::Result<()> {
        let ids: Vec<String> = self.entries.keys().cloned().collect();
        for id in ids {
            self.remove(&id);
        }
        self.save()
    }
}

/// Ids are generated by [`crate::util::stable_id`]: one ASCII letter + 16 hex digits.
pub fn is_valid_id(id: &str) -> bool {
    (2..=40).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

// ---------------------------------------------------------------------------
// Cross-process sync lock
// ---------------------------------------------------------------------------

/// Held while a sync runs. Removed on drop. A lock older than `STALE_SECS` is
/// assumed to belong to a crashed process and is taken over.
pub struct SyncLock {
    path: PathBuf,
}

impl SyncLock {
    const STALE_SECS: u64 = 20 * 60;

    pub fn try_acquire(root: &Path) -> Option<Self> {
        let path = root.join("sync.lock");
        for _ in 0..2 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Some(Self { path }),
                Err(_) => {
                    let stale = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .map(|t| t.elapsed().map(|d| d.as_secs() > Self::STALE_SECS).unwrap_or(true))
                        .unwrap_or(true);
                    if stale {
                        let _ = std::fs::remove_file(&path);
                    } else {
                        return None;
                    }
                }
            }
        }
        None
    }

    /// Bump mtime so long syncs are not considered stale.
    pub fn heartbeat(&self) {
        let _ = std::fs::write(&self.path, now_secs().to_string());
    }
}

impl Drop for SyncLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, last_used: u64) -> CacheEntry {
        CacheEntry {
            id: id.into(),
            source: Source::Local { folder: "x".into() },
            key: id.into(),
            width: 10,
            height: 10,
            bytes: 0,
            added_at: last_used,
            last_used,
        }
    }

    #[test]
    fn insert_save_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Cache::open(dir.path()).unwrap();
        c.insert(entry("a1", 1), &[1u8; 100]).unwrap();
        c.save().unwrap();
        let c2 = Cache::open(dir.path()).unwrap();
        assert_eq!(c2.len(), 1);
        assert_eq!(c2.total_bytes(), 100);
        assert!(c2.photo_path("a1").unwrap().exists());
    }

    #[test]
    fn reconcile_drops_missing_files_and_orphans() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Cache::open(dir.path()).unwrap();
        c.insert(entry("a1", 1), &[1u8; 10]).unwrap();
        c.insert(entry("a2", 2), &[1u8; 10]).unwrap();
        c.save().unwrap();
        std::fs::remove_file(c.photo_path("a1").unwrap()).unwrap();
        let c2 = Cache::open(dir.path()).unwrap();
        assert!(!c2.contains("a1"));
        assert!(c2.contains("a2"));
    }

    #[test]
    fn lru_eviction_respects_recency_and_protection() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Cache::open(dir.path()).unwrap();
        for (i, id) in ["old", "mid", "new", "fresh"].iter().enumerate() {
            c.insert(entry(id, i as u64 + 1), &[0u8; 100]).unwrap();
        }
        // "old" was just shown, so it is now the most recent.
        c.touch(&["old".to_string()]);
        let protect: HashSet<String> = ["fresh".to_string()].into();
        let evicted = c.evict_to(200, &protect);
        assert_eq!(evicted, vec!["mid".to_string(), "new".to_string()]);
        assert!(c.contains("old") && c.contains("fresh"));
        assert_eq!(c.total_bytes(), 200);
    }

    #[test]
    fn ids_cannot_traverse() {
        assert!(!is_valid_id("../../etc/passwd"));
        assert!(!is_valid_id("a\\b"));
        assert!(is_valid_id("g0123456789abcdef"));
    }

    #[test]
    fn sync_lock_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let l = SyncLock::try_acquire(dir.path()).unwrap();
        assert!(SyncLock::try_acquire(dir.path()).is_none());
        drop(l);
        assert!(SyncLock::try_acquire(dir.path()).is_some());
    }
}
