//! 화면(JS)이 부를 수 있는 명령의 전부 — 이름은 `build.rs`, 어느 창이 무엇을 부르는지는 `capabilities/` 에 있다. 경로·명령·주소를 받아
//! 실행하는 것은 없다. 주소를 받는 둘은 설정에 넣는 중인 서버 주소이고 Rust 가 다시 읽어 판정한다.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use omk_app_core::controller::{Saved, ServerCheck, SettingsForm, SettingsView, check_server};
use omk_app_core::dialog::{self, Button};
use omk_app_core::menu::Pick;
use omk_app_core::tasks;
use serde::Serialize;
use tauri::{State, WebviewWindow};

use crate::app::App;

#[derive(Serialize)]
pub struct Table {
    lang: &'static str,
    table: BTreeMap<String, String>,
}

#[tauri::command]
pub fn strings(app: State<'_, App>) -> Table {
    Table {
        lang: app.strings.lang.tag(),
        table: app.strings.table().clone(),
    }
}

/// 앱이 끝나는 중이면 실패다.
type Reply<T> = Result<T, ()>;

#[tauri::command]
pub async fn settings_get(app: State<'_, App>) -> Reply<SettingsView> {
    app.handle.settings().await.ok_or(())
}

#[tauri::command]
pub async fn settings_save(app: State<'_, App>, form: SettingsForm) -> Reply<Saved> {
    app.handle.save(form).await.ok_or(())
}

#[tauri::command]
pub fn settings_check_server(typed: &str) -> ServerCheck {
    check_server(typed)
}

#[tauri::command]
pub fn settings_open_api_access(app: State<'_, App>, typed: String) {
    app.handle.open_api_access(typed);
}

#[tauri::command]
pub async fn dialog_current(
    app: State<'_, App>,
    window: WebviewWindow,
) -> Reply<Option<dialog::View>> {
    let v = app.handle.dialog().await;
    if let Some(v) = &v {
        let _ = window.set_title(&v.window);
    }
    let id = v.as_ref().map_or(0, |v| v.id);
    app.on_screen.store(id, Ordering::SeqCst);
    #[cfg(feature = "smoke")]
    println!("dialog view={id}");
    Ok(v)
}

/// 답은 지금 기다리는 그 창의 번호와 맞을 때만 받는다(`omk-app-core` 의 `dialog`).
#[tauri::command]
pub async fn dialog_answer(app: State<'_, App>, id: u64, button: String) -> Reply<bool> {
    match Button::parse(&button) {
        Some(b) => Ok(app.handle.answer(id, b).await),
        None => Ok(false),
    }
}

#[tauri::command]
pub async fn tasks_view(app: State<'_, App>) -> Reply<tasks::View> {
    app.handle.tasks().await.ok_or(())
}

#[tauri::command]
pub fn tasks_refresh(app: State<'_, App>) {
    app.handle.tasks_refresh();
}

#[tauri::command]
pub fn tasks_select(app: State<'_, App>, id: Option<String>) {
    app.handle.tasks_select(id);
}

/// 고른 작업만 연다 — 화면이 주소를 주지 않는다.
#[tauri::command]
pub fn tasks_open_web(app: State<'_, App>) {
    app.handle.tasks_open_web();
}

#[tauri::command]
pub fn tasks_open_settings(app: State<'_, App>) {
    app.handle.pick(Pick::Settings);
}
