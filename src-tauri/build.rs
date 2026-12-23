fn main() {
    println!("cargo:rerun-if-changed=../build/icon.ico");
    println!("cargo:rerun-if-changed=../build/icon.png");
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "load_settings",
            "save_settings",
            "open_data_folder",
            "list_microphones",
            "start_watcher",
            "stop_watcher",
            "control_recorder",
            "set_busy",
            "start_overlay",
            "set_recording_indicator",
            "paste_text",
            "read_selection",
            "transcribe",
            "polish",
            "notify_paste",
            "play_cue",
            "get_autostart",
            "set_autostart",
            "pick_whisper_executable",
        ]),
    ))
    .expect("failed to build Tauri context");
}
