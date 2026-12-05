//! `photopile://` custom protocol: serves normalised JPEGs from the local cache.
//!
//! The renderer never touches the network; it fetches
//! `convertFileSrc(id, "photopile")` (= `http://photopile.localhost/<id>` on
//! Windows, `photopile://localhost/<id>` on macOS) and gets the cached file.

use crate::app::AppState;
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{Manager, Runtime, UriSchemeContext, UriSchemeResponder};

pub const SCHEME: &str = "photopile";

pub fn handle<R: Runtime>(ctx: UriSchemeContext<'_, R>, request: Request<Vec<u8>>, responder: UriSchemeResponder) {
    let app = ctx.app_handle().clone();
    let id = request.uri().path().trim_start_matches('/').trim_end_matches(".jpg").to_string();
    // File IO off the webview thread.
    std::thread::spawn(move || {
        let path = app.try_state::<AppState>().and_then(|s| s.cache.lock().unwrap().photo_path(&id));
        let response = match path.map(std::fs::read) {
            Some(Ok(bytes)) => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "image/jpeg")
                // Different origin from the app page: allow fetch() + createImageBitmap.
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                // Ids are content-stable (local ids include size+mtime).
                .header(header::CACHE_CONTROL, "max-age=31536000, immutable")
                .body(bytes),
            _ => Response::builder()
                .status(StatusCode::NOT_FOUND)
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                .body(Vec::new()),
        };
        responder.respond(response.unwrap_or_else(|_| Response::new(Vec::new())));
    });
}
