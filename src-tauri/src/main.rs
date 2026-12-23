#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod groq;
mod input;
mod overlay;
mod secrets;
mod watcher;

use audio::{AudioController, CapturedAudio, CueKind, MicDevice};
use overlay::{OverlayHandle, OverlayPhase};
use secrets::GroqKeyStatus;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{atomic::AtomicU64, Arc, Mutex},
};
use tauri::{ipc::Channel, Manager, State};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;
use watcher::WatcherHandle;

type Result<T> = std::result::Result<T, String>;

struct Desktop {
    watcher: Mutex<Option<WatcherHandle>>,
    overlay: Arc<Mutex<Option<OverlayHandle>>>,
    audio: AudioController,
    clips: Arc<Mutex<HashMap<u64, CapturedAudio>>>,
    next_clip_id: Arc<AtomicU64>,
    groq_key: Mutex<Option<String>>,
    local_llm: tokio::sync::Mutex<Option<groq::LocalLlmServer>>,
    files: tempfile::TempDir,
    data: PathBuf,
    client: reqwest::Client,
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn cleanup_stale_temp_dirs(base: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path == keep || !path.is_dir() {
            continue;
        }
        let is_zflow = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.starts_with("zflow-"))
            .unwrap_or(false);
        if is_zflow {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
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
    let mut settings: serde_json::Value = serde_json::from_slice(&bytes).map_err(error)?;
    if let Some(legacy_key) = secrets::strip_plaintext_key(&mut settings) {
        secrets::save_groq_key(&legacy_key)?;
        if let Ok(mut guard) = state.groq_key.lock() {
            *guard = Some(legacy_key);
        }
        write_settings_atomic(&state.data, &settings)?;
    }
    Ok(Some(settings))
}

#[tauri::command]
fn save_settings(state: State<'_, Desktop>, mut settings: serde_json::Value) -> Result<()> {
    // Never persist a plaintext Groq key in zflow-data.json.
    secrets::strip_plaintext_key(&mut settings);
    write_settings_atomic(&state.data, &settings)
}

#[tauri::command]
fn get_groq_key_status(state: State<'_, Desktop>) -> Result<GroqKeyStatus> {
    let guard = state.groq_key.lock().map_err(error)?;
    Ok(GroqKeyStatus::from_key(guard.as_deref()))
}

#[tauri::command]
fn set_groq_key(state: State<'_, Desktop>, key: String) -> Result<GroqKeyStatus> {
    let trimmed = key.trim();
    secrets::save_groq_key(trimmed)?;
    let stored = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    let status = GroqKeyStatus::from_key(stored.as_deref());
    *state.groq_key.lock().map_err(error)? = stored;
    Ok(status)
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
    events: Channel<String>,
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
async fn transcribe(
    state: State<'_, Desktop>,
    clip_id: u64,
    local_command: Option<String>,
    model: Option<String>,
    language: String,
    hint: String,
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

    if let Some(local) = local_command {
        return groq::transcribe_local(state.files.path(), &local, &clip.samples).await;
    }

    let api_key = state
        .groq_key
        .lock()
        .map_err(error)?
        .clone()
        .filter(|k| !k.is_empty())
        .ok_or("Add your Groq API key in Settings first")?;

    groq::transcribe_groq(
        &state.client,
        &api_key,
        &clip.samples,
        model.as_deref(),
        &language,
        &hint,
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
    model: Option<String>,
    large: bool,
    provider: Option<String>,
    local_url: Option<String>,
    local_model: Option<String>,
    local_exe: Option<String>,
    local_model_path: Option<String>,
) -> Result<String> {
    match provider.as_deref().unwrap_or("groq") {
        "local_server" => {
            let base = local_url
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(groq::DEFAULT_LOCAL_REFINE_URL);
            groq::polish_local_http(
                &state.client,
                base,
                local_model.as_deref(),
                &system_prompt,
                &user_content,
                instruction.as_deref(),
            )
            .await
        }
        "local_gguf" => {
            let (exe, is_server) =
                groq::validate_local_llm_exe(local_exe.as_deref().unwrap_or_default())?;
            let model_path =
                groq::validate_gguf_model_path(local_model_path.as_deref().unwrap_or_default())?;
            if is_server {
                let base_url = {
                    let mut guard = state.local_llm.lock().await;
                    let reuse = match guard.as_mut() {
                        Some(srv) if srv.matches(&exe, &model_path) => {
                            srv.is_alive().then(|| srv.base_url())
                        }
                        _ => None,
                    };
                    if let Some(url) = reuse {
                        url
                    } else {
                        guard.take();
                        let srv =
                            groq::start_local_llm_server(&state.client, &exe, &model_path).await?;
                        let url = srv.base_url();
                        *guard = Some(srv);
                        url
                    }
                };
                groq::polish_local_http(
                    &state.client,
                    &base_url,
                    Some("local-model"),
                    &system_prompt,
                    &user_content,
                    instruction.as_deref(),
                )
                .await
            } else {
                groq::polish_local_cli(
                    &exe,
                    &model_path,
                    &system_prompt,
                    &user_content,
                    instruction.as_deref(),
                )
                .await
            }
        }
        _ => {
            let api_key = state
                .groq_key
                .lock()
                .map_err(error)?
                .clone()
                .filter(|k| !k.is_empty())
                .ok_or("Add your Groq API key in Settings first")?;

            groq::polish_groq(
                &state.client,
                &api_key,
                &system_prompt,
                &user_content,
                instruction.as_deref(),
                model.as_deref(),
                large,
            )
            .await
        }
    }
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

#[tauri::command]
async fn pick_whisper_executable(app: tauri::AppHandle) -> Result<Option<String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Select Whisper executable")
        .add_filter("Executable", &["exe"])
        .pick_file(move |picked| {
            let path = picked.and_then(|fp| fp.into_path().ok().map(|p| p.to_string_lossy().into_owned()));
            let _ = tx.send(path);
        });
    rx.await.map_err(error)
}

#[tauri::command]
async fn pick_gguf_model(app: tauri::AppHandle) -> Result<Option<String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut dialog = app
        .dialog()
        .file()
        .set_title("Select local GGUF model")
        .add_filter("GGUF model", &["gguf"]);
    let default_dir = Path::new(r"C:\Storage\zcode\local_models");
    if default_dir.is_dir() {
        dialog = dialog.set_directory(default_dir);
    }
    dialog.pick_file(move |picked| {
        let path = picked.and_then(|fp| fp.into_path().ok().map(|p| p.to_string_lossy().into_owned()));
        let _ = tx.send(path);
    });
    rx.await.map_err(error)
}

#[tauri::command]
async fn pick_llm_executable(app: tauri::AppHandle) -> Result<Option<String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Select local LLM executable (llama-server.exe or llama-cli.exe)")
        .add_filter("Executable", &["exe"])
        .pick_file(move |picked| {
            let path = picked.and_then(|fp| fp.into_path().ok().map(|p| p.to_string_lossy().into_owned()));
            let _ = tx.send(path);
        });
    rx.await.map_err(error)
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
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let data = app.path().home_dir()?.join(".zflow");
            std::fs::create_dir_all(&data)?;
            let files = tempfile::Builder::new().prefix("zflow-").tempdir()?;
            cleanup_stale_temp_dirs(&std::env::temp_dir(), files.path());

            let initial_key = secrets::load_groq_key().unwrap_or(None);
            app.manage(Desktop {
                watcher: Mutex::new(None),
                overlay: Arc::new(Mutex::new(None)),
                audio: AudioController::new(),
                clips: Arc::new(Mutex::new(HashMap::new())),
                next_clip_id: Arc::new(AtomicU64::new(1)),
                groq_key: Mutex::new(initial_key),
                local_llm: tokio::sync::Mutex::new(None),
                files,
                data,
                client: reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()?,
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
            let quit = tauri::menu::MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = tauri::menu::Menu::with_items(app, &[&open, &quit])?;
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
                    "quit" => {
                        let state = app.state::<Desktop>();
                        if let Ok(mut watcher) = state.watcher.lock() {
                            watcher.take();
                        }
                        if let Ok(mut overlay) = state.overlay.lock() {
                            overlay.take();
                        }
                        if let Ok(mut llm) = state.local_llm.try_lock() {
                            llm.take();
                        }
                        let _ = std::fs::remove_dir_all(state.files.path());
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
            get_groq_key_status,
            set_groq_key,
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
            transcribe,
            polish,
            notify_paste,
            play_cue,
            get_autostart,
            set_autostart,
            pick_whisper_executable,
            pick_gguf_model,
            pick_llm_executable
        ])
        .run(tauri::generate_context!())
        .expect("ZFlow failed to start");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::OpenOptions, io::Read, io::Write, os::windows::fs::OpenOptionsExt};

    #[test]
    fn cleanup_stale_temp_dirs_removes_old_and_keeps_active() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let stale = root.path().join("zflow-stale123");
        let active = root.path().join("zflow-active456");
        let unrelated = root.path().join("other-dir");
        std::fs::create_dir_all(&stale)?;
        std::fs::create_dir_all(&active)?;
        std::fs::create_dir_all(&unrelated)?;
        std::fs::write(stale.join("hold.wav"), b"old")?;

        cleanup_stale_temp_dirs(root.path(), &active);
        assert!(!stale.exists());
        assert!(active.exists());
        assert!(unrelated.exists());
        Ok(())
    }

    #[test]
    fn temp_wav_file_is_readable_with_read_only_sharing() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut file = tempfile::Builder::new().suffix(".txt").tempfile_in(dir.path())?;
        let text = "Café 👋\r\nNext line";
        file.write_all(text.as_bytes())?;
        let input = file.into_temp_path();
        let path: &Path = input.as_ref();
        let mut content = String::new();
        OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(path)?
            .read_to_string(&mut content)?;
        assert_eq!(content, text);

        let path = path.to_owned();
        drop(input);
        assert!(!path.exists());
        Ok(())
    }
}
