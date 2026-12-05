//! Self-update from GitHub Releases.
//!
//! The latest release must carry `PhotoPile.scr` plus `PhotoPile.scr.sha256`. The
//! download is checked for its size, its checksum and a Windows executable header
//! before it replaces the running executable. Windows lets you rename a running exe
//! but not overwrite it, so the old file is moved aside first. The next launch
//! uses the new version.

use crate::util::now_secs;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const REPO: &str = "MrJaydos/photopile-screensaver";
pub const ASSET: &str = "PhotoPile.scr";
/// Upper bound on a sane download (the release is ~8 MB).
const MAX_ASSET_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("network: {0}")]
    Http(#[from] reqwest::Error),
    #[error("GitHub returned HTTP {0}")]
    Status(u16),
    #[error("unexpected response from GitHub: {0}")]
    Parse(String),
    #[error("the latest release has no {0} file")]
    MissingAsset(String),
    #[error("downloaded file failed verification: {0}")]
    Verify(String),
    #[error("could not replace the program file: {0}")]
    Io(#[from] std::io::Error),
    #[error("another PhotoPile window is already updating")]
    Busy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    pub tag: String,
    /// Release page, for showing to the user.
    pub url: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub sha256_url: Option<String>,
}

/// `v1.2.3` / `1.2.3` / `v1.2.3-beta` → (1, 2, 3). Missing parts count as 0.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let core = s.trim().trim_start_matches(['v', 'V']).split(['-', '+', ' ']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>());
    let major = it.next()?.ok()?;
    let minor = it.next().unwrap_or(Ok(0)).ok()?;
    let patch = it.next().unwrap_or(Ok(0)).ok()?;
    Some((major, minor, patch))
}

/// True if `candidate` is a strictly newer version than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Parse the body of `GET /repos/{REPO}/releases/latest`.
pub fn parse_release(json: &[u8]) -> Result<Release, UpdateError> {
    let v: serde_json::Value = serde_json::from_slice(json).map_err(|e| UpdateError::Parse(e.to_string()))?;
    let tag = v["tag_name"].as_str().ok_or_else(|| UpdateError::Parse("no tag_name".into()))?.to_string();
    let url = v["html_url"].as_str().unwrap_or_default().to_string();
    let assets = v["assets"].as_array().cloned().unwrap_or_default();
    let find = |name: &str| assets.iter().find(|a| a["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)));
    let scr = find(ASSET).ok_or_else(|| UpdateError::MissingAsset(ASSET.into()))?;
    let asset_url = scr["browser_download_url"].as_str().ok_or_else(|| UpdateError::Parse("asset has no URL".into()))?.to_string();
    let asset_size = scr["size"].as_u64().unwrap_or(0);
    let sha256_url = find(&format!("{ASSET}.sha256")).and_then(|a| a["browser_download_url"].as_str()).map(String::from);
    Ok(Release { tag, url, asset_url, asset_size, sha256_url })
}

/// Ask GitHub for the latest published (non-draft, non-prerelease) release.
pub async fn latest_release(client: &reqwest::Client) -> Result<Release, UpdateError> {
    let resp = client
        .get(format!("https://api.github.com/repos/{REPO}/releases/latest"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await?;
    if !resp.status().is_success() {
        return Err(UpdateError::Status(resp.status().as_u16()));
    }
    parse_release(&resp.bytes().await?)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Check a downloaded release file: size, checksum, and Windows executable header.
pub fn verify(bytes: &[u8], expected_size: u64, sha256_file: &str) -> Result<(), UpdateError> {
    if expected_size > 0 && bytes.len() as u64 != expected_size {
        return Err(UpdateError::Verify(format!("size {} != {expected_size}", bytes.len())));
    }
    if !bytes.starts_with(b"MZ") {
        return Err(UpdateError::Verify("not a Windows program".into()));
    }
    let want = sha256_file.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    let got = hex(&Sha256::digest(bytes));
    if want.len() != 64 || want != got {
        return Err(UpdateError::Verify("checksum mismatch".into()));
    }
    Ok(())
}

/// Download the release's `.scr` and verify it against the published checksum.
pub async fn download(client: &reqwest::Client, rel: &Release) -> Result<Vec<u8>, UpdateError> {
    let sha_url = rel.sha256_url.as_ref().ok_or_else(|| UpdateError::MissingAsset(format!("{ASSET}.sha256")))?;
    if rel.asset_size > MAX_ASSET_BYTES {
        return Err(UpdateError::Verify("file is unexpectedly large".into()));
    }
    let get = |url: &str| client.get(url).timeout(Duration::from_secs(600)).send();
    let sha_resp = get(sha_url).await?;
    if !sha_resp.status().is_success() {
        return Err(UpdateError::Status(sha_resp.status().as_u16()));
    }
    let sha = sha_resp.text().await?;
    let resp = get(&rel.asset_url).await?;
    if !resp.status().is_success() {
        return Err(UpdateError::Status(resp.status().as_u16()));
    }
    let bytes = resp.bytes().await?.to_vec();
    verify(&bytes, rel.asset_size, &sha)?;
    Ok(bytes)
}

/// Replace `exe` (which may be running) with `bytes`. The old file is renamed to
/// `<name>.old-<time>` and removed on a later update. If anything fails, the
/// original stays in place.
pub fn install_over(exe: &Path, bytes: &[u8]) -> Result<(), UpdateError> {
    // Resolve 8.3 short names (Windows launches screensavers as PHOTOP~1.SCR), so
    // the new file gets the real long name.
    let exe = std::fs::canonicalize(exe)?;
    let dir = exe.parent().ok_or_else(|| UpdateError::Verify("program has no folder".into()))?;
    let name = exe.file_name().unwrap_or_default().to_string_lossy().into_owned();

    // Clean up leftovers from earlier updates (fails harmlessly while one still runs).
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with(&format!("{name}.old-")) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    let staged = dir.join(format!("{name}.new"));
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&staged)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    let old = dir.join(format!("{name}.old-{}", now_secs()));
    if let Err(e) = std::fs::rename(&exe, &old) {
        let _ = std::fs::remove_file(&staged);
        return Err(e.into());
    }
    if let Err(e) = std::fs::rename(&staged, &exe) {
        let _ = std::fs::rename(&old, &exe); // put the original back
        let _ = std::fs::remove_file(&staged);
        return Err(e.into());
    }
    Ok(())
}

/// Held while an update runs, so two PhotoPile processes never update at once.
/// The OS drops the lock if the process dies.
pub struct UpdateLock {
    _file: std::fs::File,
}

impl UpdateLock {
    pub fn try_acquire(dir: &Path) -> Option<Self> {
        let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("update.lock")).ok()?;
        file.try_lock().ok()?;
        Some(Self { _file: file })
    }
}

/// Remembered between runs so we only ask GitHub about once a day.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdateState {
    pub last_check: u64,
    pub latest_seen: Option<String>,
    pub last_error: Option<String>,
}

impl UpdateState {
    fn path(dir: &Path) -> PathBuf {
        dir.join("update_state.json")
    }
    pub fn load(dir: &Path) -> Self {
        std::fs::read(Self::path(dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self, dir: &Path) {
        if let Ok(j) = serde_json::to_vec_pretty(self) {
            let _ = crate::util::atomic_write(&Self::path(dir), &j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("0.2"), Some((0, 2, 0)));
        assert_eq!(parse_version("v0.3.0-beta.1"), Some((0, 3, 0)));
        assert_eq!(parse_version("nightly"), None);
        assert!(is_newer("v0.1.1", "v0.1.0"));
        assert!(is_newer("v0.10.0", "v0.9.9"));
        assert!(!is_newer("v0.1.0", "v0.1.0"));
        assert!(!is_newer("v0.0.9", "v0.1.0"));
        assert!(!is_newer("garbage", "v0.1.0"));
    }

    #[test]
    fn release_json_parses() {
        let json = br#"{"tag_name":"v0.2.0","html_url":"https://github.com/x/y/releases/tag/v0.2.0","assets":[
            {"name":"PhotoPile.scr","size":123,"browser_download_url":"https://example.test/PhotoPile.scr"},
            {"name":"PhotoPile.scr.sha256","size":80,"browser_download_url":"https://example.test/PhotoPile.scr.sha256"}]}"#;
        let r = parse_release(json).unwrap();
        assert_eq!(r.tag, "v0.2.0");
        assert_eq!(r.asset_size, 123);
        assert_eq!(r.sha256_url.as_deref(), Some("https://example.test/PhotoPile.scr.sha256"));
        assert!(matches!(parse_release(br#"{"tag_name":"v1","assets":[]}"#), Err(UpdateError::MissingAsset(_))));
    }

    #[test]
    fn verify_checks_size_header_and_hash() {
        let bytes = b"MZ fake program".to_vec();
        let sha = format!("{}  PhotoPile.scr\n", hex(&Sha256::digest(&bytes)));
        assert!(verify(&bytes, bytes.len() as u64, &sha).is_ok());
        assert!(verify(&bytes, bytes.len() as u64, &sha.to_uppercase()).is_ok());
        assert!(verify(&bytes, 999, &sha).is_err());
        assert!(verify(b"XX not an exe", 0, &sha).is_err());
        let mut tampered = bytes.clone();
        tampered[5] ^= 1;
        assert!(verify(&tampered, bytes.len() as u64, &sha).is_err());
    }

    #[test]
    fn install_over_swaps_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("PhotoPile.scr");
        std::fs::write(&exe, b"old").unwrap();
        std::fs::write(dir.path().join("PhotoPile.scr.old-1"), b"older").unwrap();
        install_over(&exe, b"new").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        let names: Vec<String> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
        assert!(!names.contains(&"PhotoPile.scr.old-1".to_string()), "stale backup removed");
        assert!(names.iter().any(|n| n.starts_with("PhotoPile.scr.old-")), "previous version kept aside");
        assert!(!names.iter().any(|n| n.ends_with(".new")));
    }

    #[test]
    fn update_lock_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let l = UpdateLock::try_acquire(dir.path()).unwrap();
        assert!(UpdateLock::try_acquire(dir.path()).is_none());
        drop(l);
        assert!(UpdateLock::try_acquire(dir.path()).is_some());
    }

    /// Hits the real GitHub API: `cargo test -p photopile-core -- --ignored live_`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_latest_release_downloads_and_verifies() {
        let client = crate::google::http_client();
        let rel = latest_release(&client).await.unwrap();
        println!("latest: {rel:?}");
        let bytes = download(&client, &rel).await.unwrap();
        println!("downloaded and verified {} bytes", bytes.len());
    }
}
