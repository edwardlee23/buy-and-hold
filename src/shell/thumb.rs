//! 縮圖協定 `http://thumb.localhost/<appid>?v=<版本>`：只接受數字的 appid，檔案由 Rust 找，唯讀。

use buy_and_hold::app::ThumbDirs;
use tauri::http::{Response, StatusCode, header};

/// path 是網址的路徑部分；不是單純的 appid 或沒有圖檔時回 404。
/// dirs is None while the migration is pending.
pub fn response(dirs: Option<&ThumbDirs>, path: &str) -> Response<Vec<u8>> {
    let image = path
        .strip_prefix('/')
        .and_then(|id| id.parse().ok())
        .and_then(|id| dirs?.read(id));
    let mut response = Response::new(Vec::new());
    // 版本每次啟動從 0 算起，留著快取可能拿到換過的舊圖；讀本機檔案很快，不需要快取。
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
