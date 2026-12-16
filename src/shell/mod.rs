//! 桌面外殼（Tauri）：視窗、command、縮圖協定，以及把變更推給前端。
//!
//! 規則都在程式庫的 app 模組；這裡只負責轉接。

mod commands;
mod thumb;

use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use steam_collection_sorter::app::{App, ThumbDirs};
use tauri::{
    AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, Window, WindowEvent,
};

/// 兩次主動通知前端至少隔這麼久，第一次抓取大量遊戲時才不會一直重畫。
const PUSH_INTERVAL: Duration = Duration::from_millis(100);

/// 沒有事件時也至少隔這麼久看一次，換日才會更新「近 30 天」。
const IDLE_INTERVAL: Duration = Duration::from_secs(60);

/// 關閉視窗時，最多等前端這麼久送完輸入。
const CLOSE_WAIT: Duration = Duration::from_secs(1);

struct Shell {
    app: Mutex<App>,
    wake: SyncSender<()>,
}

impl Shell {
    /// 鎖住 App。先前持有鎖的執行緒 panic 過也照用：狀態仍是完整的，只是少做一個動作。
    fn lock(&self) -> MutexGuard<'_, App> {
        self.app.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 執行動作並立刻通知前端；再叫醒推送執行緒，讓它重新計算存檔時間。
    fn update<T>(&self, handle: &AppHandle, f: impl FnOnce(&mut App) -> T) -> T {
        let (out, changes) = {
            let mut app = self.lock();
            let out = f(&mut app);
            (out, app.take_changes())
        };
        emit(handle, changes);
        // 佇列滿了表示已經有一次還沒處理的通知，不必再排。
        let _ = self.wake.try_send(());
        out
    }
}

/// 通知前端重新取得狀態；true 表示表格的列也變了。視窗正在關閉時送不出去，可以忽略。
fn emit(handle: &AppHandle, changes: Option<bool>) {
    if let Some(rows) = changes {
        let _ = handle.emit("changed", rows);
    }
}

/// 推送執行緒：背景有新事件、設定該存檔或換日時處理，再通知前端。
fn push(handle: &AppHandle, wake: &Receiver<()>) {
    let shell = handle.state::<Shell>();
    loop {
        let (changes, wait) = {
            let mut app = shell.lock();
            app.tick();
            (app.take_changes(), app.save_wait())
        };
        if changes.is_some() {
            emit(handle, changes);
            std::thread::sleep(PUSH_INTERVAL);
        }
        let woken = wake.recv_timeout(wait.map_or(IDLE_INTERVAL, |w| w.min(IDLE_INTERVAL)));
        if woken == Err(RecvTimeoutError::Disconnected) {
            return;
        }
    }
}

/// 把既有的視窗帶到前面；啟動到一半還沒有視窗時不用做事。
fn show_window(handle: &AppHandle) {
    if let Some(window) = handle.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// 先請前端送完還沒送出的輸入，由它呼叫 finish_close 關閉；前端沒有回應時，時間到就直接關閉。
fn close_after_flush(window: &Window, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    let waiting = window.clone();
    let timer = std::thread::Builder::new()
        .name("close".into())
        .spawn(move || {
            std::thread::sleep(CLOSE_WAIT);
            let _ = waiting.destroy();
        });
    // 建立不了計時的執行緒就照常關閉，才不會關不掉。
    if timer.is_ok() {
        api.prevent_close();
        let _ = window.emit("closing", ());
    }
}

pub fn run() {
    // 只要記得「有事要處理」，一格就夠。
    let (wake, woken) = sync_channel(1);
    let notify = {
        let wake = wake.clone();
        Arc::new(move || {
            let _ = wake.try_send(());
        })
    };
    tauri::Builder::default()
        // 已經有一份在執行時，第二份在這裡就結束，不會執行到 setup。
        .plugin(tauri_plugin_single_instance::init(|handle, _, _| {
            show_window(handle);
        }))
        .register_asynchronous_uri_scheme_protocol("thumb", |ctx, request, responder| {
            let handle = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let thumbs = handle.state::<ThumbDirs>();
                responder.respond(thumb::response(&thumbs, request.uri().path()));
            });
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_ui,
            commands::get_rows,
            commands::act,
            commands::explain,
            commands::get_note,
            commands::get_stats,
            commands::get_details,
            commands::get_achievements,
            commands::set_key,
            commands::delete_key,
            commands::notes_path,
            commands::export_notes,
            commands::import_notes,
            commands::finish_close,
            commands::backup_path,
            commands::export_backup,
            commands::check_backup,
            commands::restore_backup,
        ])
        .on_window_event(close_after_flush)
        .setup(move |tauri_app| {
            // 資料檔在這裡才開：兩份同時開著會互相蓋掉設定與註記。
            let app = App::new(notify);
            tauri_app.manage(app.thumb_dirs());
            tauri_app.manage(Shell {
                app: Mutex::new(app),
                wake,
            });
            // WebView2 的資料放在程式自己的資料夾旁，不用預設的識別碼資料夾。
            let mut window = WebviewWindowBuilder::new(tauri_app, "main", WebviewUrl::default())
                .title("Steam 收藏排序")
                .inner_size(1200.0, 800.0)
                .min_inner_size(640.0, 400.0);
            if let Some(dirs) = directories::ProjectDirs::from("", "", env!("CARGO_PKG_NAME"))
                && let Some(root) = dirs.data_local_dir().parent()
            {
                window = window.data_directory(root.join("webview"));
            }
            window.build()?;
            let handle = tauri_app.handle().clone();
            std::thread::Builder::new()
                .name("push".into())
                .spawn(move || push(&handle, &woken))?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("視窗建立失敗")
        .run(|handle, event| {
            if let RunEvent::Exit = event {
                handle.state::<Shell>().lock().close();
            }
        });
}
