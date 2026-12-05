//! Google Photos *shared album* scraper (no API key / OAuth needed).
//!
//! Flow:
//! 1. GET the share link (`https://photos.app.goo.gl/...`), following redirects to
//!    `https://photos.google.com/share/<albumId>?key=<authKey>`.
//! 2. Parse every `AF_initDataCallback({key:'ds:N', ..., data:[...]})` payload in the
//!    HTML. The album payload is `[_, items, nextPageToken, albumInfo, ...]` where each
//!    item is `[mediaKey, [baseUrl, width, height, ...], timestamp, ...]`.
//! 3. If there is a `nextPageToken`, page through the rest with the `snAcKc`
//!    batchexecute RPC (same payload shape).
//! 4. Fallback: if Google changes the structure, a regex over the raw HTML still
//!    finds `["https://lh3.googleusercontent.com/...",w,h` triples.
//!
//! Profile avatars and UI icons are excluded because they are not in the item list
//! (structured path) or are filtered by URL shape and size (regex path).

use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::OnceLock;

pub const LH3_PREFIX: &str = "https://lh3.googleusercontent.com/";
/// Size suffix appended to base URLs: fit inside 1920x1080, preserving aspect ratio.
pub const SIZE_SUFFIX: &str = "=w1920-h1080";
const BATCH_URL: &str = "https://photos.google.com/_/PhotosUi/data/batchexecute";
const RPC_ID: &str = "snAcKc";
const MAX_PAGES: usize = 200;
/// Desktop browser UA: Google serves a script-less page to unknown clients.
pub const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, thiserror::Error)]
pub enum GoogleError {
    #[error("that doesn't look like a Google Photos shared-album link")]
    BadUrl,
    #[error("network error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("album page returned HTTP {0} (is the link still shared?)")]
    Status(u16),
    #[error("no photos found in the album page (album empty, private, or Google changed the page format)")]
    NoPhotos,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemotePhoto {
    /// Stable media key (`AF1Qip...`), or the base URL when only the regex fallback worked.
    pub key: String,
    /// Base URL without any `=w..-h..` suffix.
    pub base_url: String,
    pub width: u32,
    pub height: u32,
    pub is_video: bool,
}

impl RemotePhoto {
    pub fn download_url(&self) -> String {
        format!("{}{}", self.base_url, SIZE_SUFFIX)
    }
}

#[derive(Debug, Clone, Default)]
pub struct RemoteAlbum {
    pub title: Option<String>,
    /// Still photos only (videos removed).
    pub photos: Vec<RemotePhoto>,
    pub videos_skipped: usize,
    /// True if pagination failed part way: the list may be incomplete, so callers
    /// must not prune cached photos that are missing from it.
    pub partial: bool,
}

/// Accept only Google share links. Normalises missing scheme.
pub fn validate_album_url(url: &str) -> Result<String, GoogleError> {
    let url = url.trim();
    let url = if url.starts_with("http://") || url.starts_with("https://") { url.to_string() } else { format!("https://{url}") };
    let host = url
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .unwrap_or("")
        .to_ascii_lowercase();
    match host.as_str() {
        "photos.app.goo.gl" | "goo.gl" | "photos.google.com" => Ok(url.replacen("http://", "https://", 1)),
        _ => Err(GoogleError::BadUrl),
    }
}

pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .redirect(reqwest::redirect::Policy::limited(10))
        .timeout(std::time::Duration::from_secs(60))
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()
        .expect("reqwest client")
}

/// Fetch and parse the complete album (all pages).
pub async fn fetch_album(client: &reqwest::Client, url: &str) -> Result<RemoteAlbum, GoogleError> {
    let url = validate_album_url(url)?;
    let resp = client.get(&url).header("Accept-Language", "en-US,en;q=0.8").send().await?;
    if !resp.status().is_success() {
        return Err(GoogleError::Status(resp.status().as_u16()));
    }
    let final_url = resp.url().to_string();
    let html = resp.text().await?;

    let mut page = parse_album_html(&html);
    let mut partial = false;

    // Pagination for large albums.
    if let (Some(mut token), Some((album_id, auth_key))) = (page.next_token.take(), album_ids(&final_url, &html)) {
        let mut seen_tokens = HashSet::new();
        for _ in 0..MAX_PAGES {
            if !seen_tokens.insert(token.clone()) {
                break;
            }
            match fetch_page(client, &album_id, &auth_key, &token).await {
                Ok(next) => {
                    page.items.extend(next.items);
                    match next.next_token {
                        Some(t) => token = t,
                        None => break,
                    }
                }
                Err(e) => {
                    log::warn!("album pagination failed, continuing with partial list: {e}");
                    partial = true;
                    break;
                }
            }
        }
    }

    finish(page, partial)
}

fn finish(page: ParsedPage, partial: bool) -> Result<RemoteAlbum, GoogleError> {
    let mut seen = HashSet::new();
    let mut photos = Vec::new();
    let mut videos = 0;
    for p in page.items {
        if !seen.insert(p.key.clone()) {
            continue;
        }
        if p.is_video {
            videos += 1;
        } else {
            photos.push(p);
        }
    }
    if photos.is_empty() && videos == 0 {
        return Err(GoogleError::NoPhotos);
    }
    Ok(RemoteAlbum { title: page.title, photos, videos_skipped: videos, partial })
}

async fn fetch_page(client: &reqwest::Client, album_id: &str, auth_key: &str, token: &str) -> Result<ParsedPage, GoogleError> {
    let inner = serde_json::to_string(&serde_json::json!([album_id, token, null, auth_key])).unwrap();
    let freq = serde_json::to_string(&serde_json::json!([[[RPC_ID, inner, null, "generic"]]])).unwrap();
    let resp = client
        .post(BATCH_URL)
        .query(&[("rpcids", RPC_ID), ("rt", "c")])
        .form(&[("f.req", freq)])
        .send()
        .await?;
    if !resp.status().is_success() {
        return Err(GoogleError::Status(resp.status().as_u16()));
    }
    let body = resp.text().await?;
    parse_batch_response(&body).ok_or(GoogleError::NoPhotos)
}

/// Extract `(albumId, authKey)` from the final URL (or the HTML as a fallback).
pub fn album_ids(final_url: &str, html: &str) -> Option<(String, String)> {
    static ID: OnceLock<Regex> = OnceLock::new();
    static KEY: OnceLock<Regex> = OnceLock::new();
    let id_re = ID.get_or_init(|| Regex::new(r"/share/([A-Za-z0-9_\-]{10,})").unwrap());
    let key_re = KEY.get_or_init(|| Regex::new(r"[?&]key=([A-Za-z0-9_\-]{10,})").unwrap());
    let id = id_re.captures(final_url).or_else(|| id_re.captures(html))?[1].to_string();
    let key = key_re.captures(final_url).or_else(|| key_re.captures(html))?[1].to_string();
    Some((id, key))
}

// ---------------------------------------------------------------------------
// Parsing (pure, unit tested)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct ParsedPage {
    pub title: Option<String>,
    pub items: Vec<RemotePhoto>,
    pub next_token: Option<String>,
}

/// Parse the album's HTML page.
pub fn parse_album_html(html: &str) -> ParsedPage {
    let mut best = ParsedPage::default();
    for data in init_data_payloads(html) {
        let page = parse_album_payload(&data);
        if page.items.len() > best.items.len() {
            best = page;
        }
    }
    if best.items.is_empty() {
        best.items = regex_fallback(html);
        if !best.items.is_empty() {
            log::warn!("structured parse found nothing; regex fallback found {} photos", best.items.len());
        }
    }
    best
}

/// Parse a batchexecute response body (`)]}'\n` + JSON or chunked `rt=c` format).
pub fn parse_batch_response(body: &str) -> Option<ParsedPage> {
    // In chunked mode, lines alternate between byte counts and JSON arrays; just try
    // each line (and the whole body) as JSON.
    let body = body.trim_start_matches(")]}'").trim();
    let candidates = std::iter::once(body).chain(body.lines());
    for chunk in candidates {
        let Ok(Value::Array(outer)) = serde_json::from_str::<Value>(chunk.trim()) else { continue };
        for entry in &outer {
            let Some(arr) = entry.as_array() else { continue };
            if arr.get(1).and_then(Value::as_str) == Some(RPC_ID) {
                let payload: Value = serde_json::from_str(arr.get(2)?.as_str()?).ok()?;
                return Some(parse_album_payload(&payload));
            }
        }
    }
    None
}

/// Album payload: `[_, items, nextToken, albumInfo, ...]`. If the shape is not as
/// expected we fall back to walking the whole tree for media-item-shaped arrays.
fn parse_album_payload(data: &Value) -> ParsedPage {
    let mut page = ParsedPage::default();
    if let Some(arr) = data.as_array() {
        if let Some(items) = arr.get(1).and_then(Value::as_array) {
            page.items = items.iter().filter_map(media_item).collect();
        }
        if !page.items.is_empty() {
            page.next_token = arr.get(2).and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from);
            page.title = arr.get(3).and_then(|i| i.get(1)).and_then(Value::as_str).map(String::from);
            return page;
        }
    }
    // Unknown shape: deep search.
    let mut found = Vec::new();
    walk_for_items(data, &mut found, 0);
    page.items = found;
    page
}

fn walk_for_items(v: &Value, out: &mut Vec<RemotePhoto>, depth: usize) {
    if depth > 12 {
        return;
    }
    if let Some(item) = media_item(v) {
        out.push(item);
        return;
    }
    match v {
        Value::Array(a) => a.iter().for_each(|c| walk_for_items(c, out, depth + 1)),
        Value::Object(o) => o.values().for_each(|c| walk_for_items(c, out, depth + 1)),
        _ => {}
    }
}

/// `[mediaKey, [lh3Url, w, h, ...], ...]` → RemotePhoto.
fn media_item(v: &Value) -> Option<RemotePhoto> {
    let arr = v.as_array()?;
    let key = arr.first()?.as_str()?;
    let img = arr.get(1)?.as_array()?;
    let url = img.first()?.as_str()?;
    if !url.starts_with(LH3_PREFIX) || key.len() < 16 || key.contains('/') {
        return None;
    }
    let width = img.get(1)?.as_u64()? as u32;
    let height = img.get(2)?.as_u64()? as u32;
    if is_avatar_url(url) {
        return None;
    }
    Some(RemotePhoto {
        key: key.to_string(),
        base_url: strip_size_suffix(url).to_string(),
        width,
        height,
        is_video: item_is_video(v),
    })
}

/// Videos carry an extra metadata object keyed `76647426` (duration/status), and
/// sometimes direct video-download URLs. Their lh3 URL still serves a poster frame,
/// so detecting them from metadata is the only reliable way to skip them.
fn item_is_video(v: &Value) -> bool {
    fn walk(v: &Value, depth: usize) -> bool {
        if depth > 8 {
            return false;
        }
        match v {
            Value::Object(o) => o.contains_key("76647426") || o.values().any(|c| walk(c, depth + 1)),
            Value::Array(a) => a.iter().any(|c| walk(c, depth + 1)),
            Value::String(s) => s.contains("video-downloads.googleusercontent.com") || s.contains("googlevideo.com"),
            _ => false,
        }
    }
    walk(v, 0)
}

/// Profile pictures (`/a/`, `/a-/`), OGW UI assets and tiny images are not photos.
fn is_avatar_url(url: &str) -> bool {
    let path = &url[LH3_PREFIX.len()..];
    path.starts_with("a/") || path.starts_with("a-/") || path.starts_with("ogw/") || path.starts_with("proxy/")
}

/// Remove a trailing `=w...` / `=s...` sizing suffix if present.
pub fn strip_size_suffix(url: &str) -> &str {
    let last_slash = url.rfind('/').unwrap_or(0);
    match url[last_slash..].find('=') {
        Some(i) => &url[..last_slash + i],
        None => url,
    }
}

/// Yield the parsed `data:` array of every `AF_initDataCallback({...})` block.
pub fn init_data_payloads(html: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("AF_initDataCallback(") {
        rest = &rest[pos + "AF_initDataCallback(".len()..];
        // Limit search for "data:" to this callback's own object.
        let window_end = rest.find("AF_initDataCallback(").unwrap_or(rest.len());
        let window = &rest[..window_end];
        let Some(dpos) = window.find("data:") else { continue };
        let after = window[dpos + 5..].trim_start();
        if let Some(json) = balanced_json_array(after) {
            match serde_json::from_str::<Value>(json) {
                Ok(v) => out.push(v),
                Err(e) => log::debug!("AF_initDataCallback payload is not valid JSON: {e}"),
            }
        }
    }
    out
}

/// Return the prefix of `s` that is one balanced JSON array (string-aware).
fn balanced_json_array(s: &str) -> Option<&str> {
    if !s.starts_with('[') {
        return None;
    }
    let bytes = s.as_bytes();
    let (mut depth, mut in_str, mut esc) = (0i32, false, false);
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            match (esc, b) {
                (true, _) => esc = false,
                (false, b'\\') => esc = true,
                (false, b'"') => in_str = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'[' | b'{' => depth += 1,
            b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&s[..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Last-resort extraction straight from the HTML text.
fn regex_fallback(html: &str) -> Vec<RemotePhoto> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r#"\["(https://lh3\.googleusercontent\.com/[A-Za-z0-9_\-/]{30,})",(\d{2,5}),(\d{2,5})"#).unwrap()
    });
    let mut seen = HashSet::new();
    re.captures_iter(html)
        .filter_map(|c| {
            let url = strip_size_suffix(c.get(1)?.as_str());
            let (w, h): (u32, u32) = (c[2].parse().ok()?, c[3].parse().ok()?);
            if is_avatar_url(url) || w.max(h) < 256 || !seen.insert(url.to_string()) {
                return None;
            }
            Some(RemotePhoto { key: url.to_string(), base_url: url.to_string(), width: w, height: h, is_video: false })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str, url: &str, w: u32, h: u32, video: bool) -> String {
        let extra = if video { r#",{"76647426":[null,null,12345]}"# } else { r#",{"15":[1,2]}"# };
        format!(r#"["{key}",["{url}",{w},{h},null,null,null,null,null,null,[1]],1700000000000,"x",-28800000,1700000000001{extra}]"#)
    }

    fn page_html(items: &[String], token: Option<&str>) -> String {
        let tok = token.map(|t| format!("\"{t}\"")).unwrap_or_else(|| "null".into());
        format!(
            r#"<html><script nonce="x">AF_initDataCallback({{key: 'ds:0', hash: '1', data:[null,[["https://lh3.googleusercontent.com/a/ACg8ocAVATAR=s64",64,64]]], sideChannel: {{}}}});</script>
<script nonce="x">AF_initDataCallback({{key: 'ds:1', hash: '2', data:[null,[{}],{tok},["ALBUMID","Summer \"Trip\" ]2024[",[1,2]]], sideChannel: {{}}}});</script></html>"#,
            items.join(",")
        )
    }

    const U1: &str = "https://lh3.googleusercontent.com/pw/AP1GczPhotoOneXXXXXXXXXXXXXXXXXXXXXXXXXXXX";
    const U2: &str = "https://lh3.googleusercontent.com/pw/AP1GczPhotoTwoXXXXXXXXXXXXXXXXXXXXXXXXXXXX";
    const U3: &str = "https://lh3.googleusercontent.com/pw/AP1GczVideoXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX";

    #[test]
    fn structured_parse_extracts_items_and_skips_avatars() {
        let html = page_html(
            &[
                item("AF1QipAAAAAAAAAAAAAAAAAA1", U1, 4032, 3024, false),
                item("AF1QipAAAAAAAAAAAAAAAAAA2", &format!("{U2}=w200-h100"), 3024, 4032, false),
                item("AF1QipAAAAAAAAAAAAAAAAAA3", U3, 1920, 1080, true),
            ],
            Some("NEXTTOKEN"),
        );
        let page = parse_album_html(&html);
        assert_eq!(page.items.len(), 3);
        assert_eq!(page.next_token.as_deref(), Some("NEXTTOKEN"));
        assert_eq!(page.title.as_deref(), Some("Summer \"Trip\" ]2024["));
        assert_eq!(page.items[1].base_url, U2, "size suffix stripped");
        assert_eq!(page.items[1].download_url(), format!("{U2}=w1920-h1080"));
        assert!(page.items[2].is_video);
        assert!(!page.items[0].is_video);

        let album = finish(page, false).unwrap();
        assert_eq!(album.photos.len(), 2);
        assert_eq!(album.videos_skipped, 1);
        assert!(album.photos.iter().all(|p| !p.base_url.contains("/a/")));
    }

    #[test]
    fn batch_response_parses() {
        let payload = format!(r#"[null,[{}],null,["ALBUMID","T"]]"#, item("AF1QipBBBBBBBBBBBBBBBBBBB1", U1, 10, 20, false));
        let envelope = serde_json::to_string(&serde_json::json!([["wrb.fr", "snAcKc", payload, null, null, null, "generic"]])).unwrap();
        let body = format!(")]}}'\n\n{}\n{envelope}\n", envelope.len());
        let page = parse_batch_response(&body).unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.next_token, None);
    }

    #[test]
    fn regex_fallback_when_structure_unknown() {
        let html = format!(r#"<script>var weird = {{"x":["{U1}",4000,3000,1],"y":["https://lh3.googleusercontent.com/a-/AvatarXXXXXXXXXXXXXXXXXXXXXXXXXXXXX",96,96]}};</script>"#);
        let page = parse_album_html(&html);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].base_url, U1);
    }

    #[test]
    fn ids_from_final_url() {
        let (id, key) = album_ids("https://photos.google.com/share/AF1QipAlbumIdXXXXXXXX?key=SomeAuthKey12345", "").unwrap();
        assert_eq!(id, "AF1QipAlbumIdXXXXXXXX");
        assert_eq!(key, "SomeAuthKey12345");
    }

    #[test]
    fn url_validation() {
        assert!(validate_album_url("https://photos.app.goo.gl/abc123").is_ok());
        assert_eq!(validate_album_url("photos.app.goo.gl/abc").unwrap(), "https://photos.app.goo.gl/abc");
        assert!(validate_album_url("https://photos.google.com/share/xyz?key=1").is_ok());
        assert!(validate_album_url("https://evil.example.com/photos.app.goo.gl").is_err());
        assert!(validate_album_url("http://169.254.169.254/").is_err());
    }

    #[test]
    fn empty_album_is_error() {
        assert!(matches!(finish(ParsedPage::default(), false), Err(GoogleError::NoPhotos)));
    }
}
