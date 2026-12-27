#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod input;
mod local_ai;
mod overlay;
mod updater;
mod watcher;

use audio::{AudioController, CapturedAudio, CueKind, MicDevice};
use overlay::{OverlayHandle, OverlayPhase};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{atomic::AtomicU64, Arc, Mutex},
};
use tauri::{ipc::Channel, Emitter, Manager, State};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_notification::NotificationExt;
use watcher::{WatcherEvent, WatcherHandle};

type Result<T> = std::result::Result<T, String>;

pub(crate) struct Desktop {
    pub(crate) watcher: Mutex<Option<WatcherHandle>>,
    pub(crate) overlay: Arc<Mutex<Option<OverlayHandle>>>,
    audio: AudioController,
    clips: Arc<Mutex<HashMap<u64, CapturedAudio>>>,
    next_clip_id: Arc<AtomicU64>,
    data: PathBuf,
    client: reqwest::Client,
    model_preloader: local_ai::ModelPreloader,
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn write_settings_atomic(data_dir: &Path, settings: &serde_json::Value) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(data_dir).map_err(error)?;
    serde_json::to_writer(&mut file, settings).map_err(error)?;
    file.persist(data_dir.join("zflow-data.json"))
        .map_err(error)?;
    Ok(())
}

#[tauri::command]
fn load_settings(state: State<'_, Desktop>) -> Result<Option<serde_json::Value>> {
    let path = state.data.join("zflow-data.json");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(error(e)),
    };
    let settings: serde_json::Value = serde_json::from_slice(&bytes).map_err(error)?;
    Ok(Some(settings))
}

#[tauri::command]
fn save_settings(state: State<'_, Desktop>, settings: serde_json::Value) -> Result<()> {
    write_settings_atomic(&state.data, &settings)
}

#[tauri::command]
fn open_data_folder(state: State<'_, Desktop>) -> Result<()> {
    Command::new("explorer.exe")
        .arg(&state.data)
        .spawn()
        .map_err(error)?;
    Ok(())
}

#[tauri::command]
fn list_microphones() -> Result<Vec<MicDevice>> {
    audio::list_devices()
}

#[tauri::command]
fn stop_watcher(state: State<'_, Desktop>) -> Result<()> {
    state.watcher.lock().map_err(error)?.take();
    Ok(())
}

#[tauri::command]
fn start_watcher(
    state: State<'_, Desktop>,
    keys: Vec<u8>,
    mic: String,
    hands_free: bool,
    events: Channel<WatcherEvent>,
) -> Result<()> {
    if keys.is_empty() || keys.len() > 3 || keys.contains(&0) || mic.len() > 512 {
        return Err("Invalid talk key or microphone".into());
    }
    let mut watcher = state.watcher.lock().map_err(error)?;
    watcher.take();
    let handle = WatcherHandle::start(
        keys,
        mic,
        hands_free,
        state.audio.clone(),
        Arc::clone(&state.overlay),
        events,
        Arc::clone(&state.clips),
        Arc::clone(&state.next_clip_id),
    )?;
    *watcher = Some(handle);
    Ok(())
}

#[tauri::command]
fn control_recorder(state: State<'_, Desktop>, action: String) -> Result<()> {
    let watcher = state.watcher.lock().map_err(error)?;
    let handle = watcher
        .as_ref()
        .ok_or("The microphone listener is unavailable")?;
    handle.control(&action)
}

#[tauri::command]
fn set_busy(state: State<'_, Desktop>, busy: bool) -> Result<()> {
    if let Some(handle) = state.watcher.lock().map_err(error)?.as_ref() {
        handle.set_busy(busy);
    }
    Ok(())
}

#[tauri::command]
fn start_overlay(state: State<'_, Desktop>) -> Result<()> {
    let mut overlay = state.overlay.lock().map_err(error)?;
    if overlay.is_none() {
        *overlay = Some(OverlayHandle::start()?);
    }
    Ok(())
}

#[tauri::command]
fn set_recording_indicator(state: State<'_, Desktop>, phase: String) -> Result<()> {
    let parsed = OverlayPhase::parse(&phase).ok_or("Invalid recording phase")?;
    if let Some(overlay) = state.overlay.lock().map_err(error)?.as_ref() {
        overlay.set_phase(parsed);
    }
    Ok(())
}

#[tauri::command]
async fn paste_text(text: String, enter: bool, restore_clipboard: bool) -> Result<()> {
    tokio::task::spawn_blocking(move || input::paste_text(&text, enter, restore_clipboard))
        .await
        .map_err(error)?
}

#[tauri::command]
async fn read_selection() -> Result<String> {
    tokio::task::spawn_blocking(input::read_selection)
        .await
        .map_err(error)?
}

#[tauri::command]
async fn read_clipboard() -> Result<String> {
    tokio::task::spawn_blocking(input::read_clipboard)
        .await
        .map_err(error)
}

#[tauri::command]
async fn list_local_models(
    state: State<'_, Desktop>,
    local_url: String,
) -> Result<Vec<local_ai::LocalModel>> {
    local_ai::list_local_models(&state.client, &local_url).await
}

#[tauri::command]
async fn preload_models(
    state: State<'_, Desktop>,
    targets: Vec<local_ai::PreloadTarget>,
) -> Result<()> {
    state.model_preloader.preload_many(targets);
    Ok(())
}

#[tauri::command]
async fn transcribe(
    state: State<'_, Desktop>,
    clip_id: u64,
    local_url: String,
    local_model: Option<String>,
    prompt: Option<String>,
    dictionary_words: Option<Vec<String>>,
) -> Result<String> {
    let clip = state
        .clips
        .lock()
        .map_err(error)?
        .remove(&clip_id)
        .ok_or("Recorded audio clip is no longer available")?;

    if !audio::has_speech_energy(&clip.samples) {
        return Ok(String::new());
    }

    local_ai::transcribe_local_http(
        &state.client,
        &local_url,
        local_model.as_deref(),
        &clip.samples,
        prompt.as_deref(),
        dictionary_words.as_deref(),
    )
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn polish(
    state: State<'_, Desktop>,
    system_prompt: String,
    user_content: String,
    instruction: Option<String>,
    local_url: String,
    local_model: Option<String>,
    temperature: Option<f64>,
    enable_thinking: Option<bool>,
) -> Result<String> {
    local_ai::polish_local_http(
        &state.client,
        &local_url,
        local_model.as_deref(),
        &system_prompt,
        &user_content,
        instruction.as_deref(),
        temperature,
        enable_thinking,
    )
    .await
}

#[tauri::command]
fn notify_paste(app: tauri::AppHandle, words: u32) -> Result<()> {
    app.notification()
        .builder()
        .title("ZFlow")
        .body(format!("Pasted {words} words"))
        .show()
        .map_err(error)
}

#[tauri::command]
fn play_cue(kind: String) -> Result<()> {
    let parsed = CueKind::parse(&kind).ok_or("Invalid cue kind")?;
    audio::play_cue(parsed);
    Ok(())
}

#[tauri::command]
fn get_autostart(app: tauri::AppHandle) -> Result<bool> {
    app.autolaunch().is_enabled().map_err(error)
}

#[tauri::command]
fn set_autostart(app: tauri::AppHandle, enabled: bool) -> Result<()> {
    if enabled {
        app.autolaunch().enable().map_err(error)
    } else {
        app.autolaunch().disable().map_err(error)
    }
}

fn show(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn main() {
    let started_from_autostart = std::env::args().any(|arg| arg == "--autostart");

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updater::PendingUpdate::default())
        .setup(move |app| {
            let data = app.path().home_dir()?.join(".zflow");
            std::fs::create_dir_all(&data)?;
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?;
            let model_preloader = local_ai::ModelPreloader::new(client.clone());

            app.manage(Desktop {
                watcher: Mutex::new(None),
                overlay: Arc::new(Mutex::new(None)),
                audio: AudioController::new(),
                clips: Arc::new(Mutex::new(HashMap::new())),
                next_clip_id: Arc::new(AtomicU64::new(1)),
                data,
                client,
                model_preloader,
            });

            if let Some(window) = app.get_webview_window("main") {
                if let Some(icon) = app.default_window_icon().cloned() {
                    let _ = window.set_icon(icon);
                }
                if started_from_autostart {
                    let _ = window.hide();
                }
            }

            let open =
                tauri::menu::MenuItem::with_id(app, "open", "Open ZFlow", true, None::<&str>)?;
            let check_updates = tauri::menu::MenuItem::with_id(
                app,
                "check_updates",
                "Check for Updates",
                true,
                None::<&str>,
            )?;
            let quit = tauri::menu::MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = tauri::menu::Menu::with_items(app, &[&open, &check_updates, &quit])?;
            tauri::tray::TrayIconBuilder::new()
                .icon(
                    app.default_window_icon()
                        .cloned()
                        .ok_or("Missing ZFlow icon")?,
                )
                .tooltip("ZFlow")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => show(app),
                    "check_updates" => {
                        show(app);
                        let _ = app.emit("zflow://check-updates", ());
                    }
                    "quit" => {
                        let state = app.state::<Desktop>();
                        if let Ok(mut watcher) = state.watcher.lock() {
                            watcher.take();
                        }
                        if let Ok(mut overlay) = state.overlay.lock() {
                            overlay.take();
                        }
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
                    if matches!(
                        event,
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        }
                    ) {
                        show(tray.app_handle());
                    }
                })
                .build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            load_settings,
            save_settings,
            open_data_folder,
            list_microphones,
            start_watcher,
            stop_watcher,
            control_recorder,
            set_busy,
            start_overlay,
            set_recording_indicator,
            paste_text,
            read_selection,
            read_clipboard,
            list_local_models,
            preload_models,
            transcribe,
            polish,
            notify_paste,
            play_cue,
            get_autostart,
            set_autostart,
            updater::get_app_version,
            updater::check_for_update,
            updater::install_update,
            updater::notify_update_available
        ])
        .run(tauri::generate_context!())
        .expect("ZFlow failed to start");
}
