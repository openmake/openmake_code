//! 상주 앱(Tauri 2)의 껍데기 — 트레이·창·알림·OS 열기만 한다. 판단은 `omk-app-core` 에 있고 이 크레이트에는 시험이 없다
//! (Windows 시험 실행 파일은 공용 컨트롤 매니페스트가 없어 Tauri 를 링크하면 뜨지 않는다).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(any(target_os = "macos", windows))]
mod app;
#[cfg(any(target_os = "macos", windows))]
mod commands;
#[cfg(target_os = "macos")]
#[path = "os_macos.rs"]
mod os;
#[cfg(windows)]
#[path = "os_windows.rs"]
mod os;
#[cfg(any(target_os = "macos", windows))]
mod shell;
#[cfg(all(feature = "smoke", any(target_os = "macos", windows)))]
mod smoke;
#[cfg(any(target_os = "macos", windows))]
mod tray;

fn main() -> std::process::ExitCode {
    #[cfg(any(target_os = "macos", windows))]
    if let Err(e) = app::run() {
        eprintln!("OpenMake Code: {e}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
