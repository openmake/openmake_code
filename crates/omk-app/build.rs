//! 화면이 부를 수 있는 명령의 전부. 여기 없는 이름은 권한이 만들어지지 않아 어느 창에서도 부를 수 없고, 창마다 여는 것은
//! `capabilities/<창>.json` 이 정한다.

const COMMANDS: &[&str] = &[
    "strings",
    "settings_get",
    "settings_save",
    "settings_check_server",
    "settings_open_api_access",
    "dialog_current",
    "dialog_answer",
    "tasks_view",
    "tasks_refresh",
    "tasks_select",
    "tasks_open_web",
    "tasks_open_settings",
    "chat_view",
    "chat_more",
    "chat_send",
    "chat_changes",
    "chat_changed",
    "chat_diff",
    "chat_tool",
    "chat_tools",
    "files_list",
    "files_read",
    "files_find",
    "chat_undo",
    "chat_sessions",
    "chat_sessions_find",
    "chat_sessions_more",
    "chat_sessions_open",
    "chat_session_look",
    "chat_sessions_delete",
    "chat_sessions_delete_all",
    "chat_stop",
    "chat_new",
    "chat_pick_folder",
    "chat_open_connect",
    "chat_open_settings",
    "chat_guide",
    "chat_show_dialog",
    "connect_view",
    "connect_find",
    "connect_test",
    "connect_save",
    "connect_use",
    "connect_forget",
    "connect_guide",
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 앱은 macOS·Windows 뿐이다. 다른 OS 에서는 tauri 의존성이 없어 `tauri_build` 가 멈춘다 — 빈 실행 파일로 둔다(`main.rs`).
    let os = std::env::var("CARGO_CFG_TARGET_OS")?;
    if !matches!(os.as_str(), "macos" | "windows") {
        return Ok(());
    }
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))?;
    Ok(())
}
