//! Thumbnail protocol `http://thumb.localhost/<appid>?v=<version>`, on Linux and macOS
//! `thumb://localhost/<appid>?v=<version>`: only a numeric appid is accepted; Rust finds the file,
//! read-only.

use buy_and_hold::app::ThumbDirs;
use tauri::http::{Response, StatusCode, header};

/// path is the path part of the URL; 404 when it is not a plain appid or there is no image.
pub fn response(dirs: &ThumbDirs, path: &str) -> Response<Vec<u8>> {
    let image = path
        .strip_prefix('/')
        .and_then(|id| id.parse().ok())
        .and_then(|id| dirs.read(id));
    let mut response = Response::new(Vec::new());
    // The version counts from 0 at each start, so a cache could return a replaced old image;
    // reading a local file is fast, so no cache is needed.
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    match image {
        Some(bytes) => {
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("image/jpeg"),
            );
            *response.body_mut() = bytes;
        }
        None => *response.status_mut() = StatusCode::NOT_FOUND,
    }
    response
}
