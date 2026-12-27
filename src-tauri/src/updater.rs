use serde::Serialize;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use tauri::{ipc::Channel, AppHandle, Manager, State};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::Desktop;

type Result<T> = std::result::Result<T, String>;

#[derive(Default)]
pub struct PendingUpdate(Mutex<Option<Update>>);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub current_version: String,
    pub date: Option<String>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum UpdateProgress {
    Started {
        #[serde(rename = "contentLength")]
        content_length: Option<u64>,
    },
    Progress {
        #[serde(rename = "chunkLength")]
        chunk_length: usize,
        downloaded: u64,
        #[serde(rename = "contentLength")]
        content_length: Option<u64>,
    },
    Finished,
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[tauri::command]
pub fn get_app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

#[tauri::command]
pub async fn check_for_update(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
) -> Result<Option<UpdateInfo>> {
    let updater = app.updater().map_err(error)?;
    let update = updater.check().await.map_err(error)?;

    match update {
        Some(update) => {
            let info = UpdateInfo {
                version: update.version.clone(),
                current_version: update.current_version.clone(),
                date: update.date.map(|d| d.to_string()),
                body: update.body.clone(),
            };
            *pending.0.lock().map_err(error)? = Some(update);
            Ok(Some(info))
        }
        None => {
            *pending.0.lock().map_err(error)? = None;
            Ok(None)
        }
    }
}

#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
    on_progress: Channel<UpdateProgress>,
) -> Result<()> {
    let update = pending
        .0
        .lock()
        .map_err(error)?
        .take()
        .ok_or_else(|| "No pending update available. Check for updates first.".to_string())?;

    let started = Arc::new(AtomicBool::new(false));
    let downloaded = Arc::new(AtomicU64::new(0));
    let progress_chunk = on_progress.clone();
    let progress_finish = on_progress;
    let app_for_finish = app.clone();

    update
        .download_and_install(
            move |chunk_length, content_length| {
                if !started.swap(true, Ordering::SeqCst) {
                    let _ = progress_chunk.send(UpdateProgress::Started { content_length });
                }
                let total = downloaded.fetch_add(chunk_length as u64, Ordering::SeqCst)
                    + chunk_length as u64;
                let _ = progress_chunk.send(UpdateProgress::Progress {
                    chunk_length,
                    downloaded: total,
                    content_length,
                });
            },
            move || {
                let _ = progress_finish.send(UpdateProgress::Finished);
                // Cleanly release global keyboard hook and overlay window before NSIS runs.
                let state = app_for_finish.state::<Desktop>();
                if let Ok(mut watcher) = state.watcher.lock() {
                    watcher.take();
                }
                if let Ok(mut overlay) = state.overlay.lock() {
                    overlay.take();
                };
            },
        )
        .await
        .map_err(error)?;

    app.restart();
}

#[tauri::command]
pub fn notify_update_available(app: AppHandle, version: String) -> Result<()> {
    let window_visible = app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(true);
    if window_visible {
        return Ok(());
    }
    app.notification()
        .builder()
        .title("ZFlow update available")
        .body(format!("Version v{version} is ready. Open ZFlow to update."))
        .show()
        .map_err(error)
}
