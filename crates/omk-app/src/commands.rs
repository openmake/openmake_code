//! 화면(JS)이 부를 수 있는 명령의 전부 — 이름은 `build.rs`, 어느 창이 무엇을 부르는지는 `capabilities/` 에 있다. 경로·명령·주소를 받아
//! 실행하는 것은 없다. 주소를 받는 둘은 설정에 넣는 중인 서버 주소이고 Rust 가 다시 읽어 판정한다.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::Ordering;

use omk_app_core::controller::{Saved, ServerCheck, SettingsForm, SettingsView, check_server};
use omk_app_core::dialog::{self, Button};
use omk_app_core::menu::Pick;
use omk_app_core::tasks;
use serde::de::{DeserializeOwned, Error, IgnoredAny};
use serde::{Deserialize, Serialize};
use tauri::ipc::{Invoke, InvokeBody, InvokeError};
use tauri::{Manager, State, Webview, async_runtime};

use crate::app::App;

/// 부름을 나눈다 — 조율 스레드의 답을 기다리는 것은 여기서, 바로 답하는 것은 `now`(`generate_handler!`)가 푼다.
///
/// 기다리는 명령을 `#[tauri::command] async fn` 으로 두지 않는다. 그러면 답이 작업 스레드에서 나가는데, 답을 보내는 클로저가 웹뷰를 붙들고 있다가(wry)
/// 거기서 놓는다. 그 사이 창이 닫혔으면 그것이 마지막이고, 주 스레드의 WebKit 이 같은 웹뷰를 쓰던 중이면 앱이 죽는다(macOS, SIGSEGV).
/// 확인 창은 답하는 순간에 닫히므로 언제나 그 자리다. wry 가 스스로 주 스레드에서 답하는 판(tauri-apps/wry#1988, 0.58.2 다음)부터는 없어도 된다.
pub fn handler(now: impl Fn(Invoke) -> bool) -> impl Fn(Invoke) -> bool {
    move |invoke| match invoke.message.command() {
        "settings_get" => reply(invoke, settings_get),
        "settings_save" => reply(invoke, settings_save),
        "dialog_current" => reply(invoke, dialog_current),
        "dialog_answer" => reply(invoke, dialog_answer),
        "tasks_view" => reply(invoke, tasks_view),
        _ => now(invoke),
    }
}

/// 일은 작업 스레드에서 기다리고, 답은 주 스레드에서 보낸다.
fn reply<A, T, F>(invoke: Invoke, command: fn(Webview, A) -> F) -> bool
where
    A: DeserializeOwned,
    T: Serialize + Send + 'static,
    F: Future<Output = Reply<T>> + Send + 'static,
{
    let Invoke {
        message, resolver, ..
    } = invoke;
    let args = match message.payload() {
        InvokeBody::Json(v) => A::deserialize(v),
        InvokeBody::Raw(_) => Err(Error::custom("JSON 이 아니다")),
    };
    match args {
        Ok(args) => {
            let app = message.webview_ref().app_handle().clone();
            let work = command(message.webview(), args);
            async_runtime::spawn(async move {
                let r = work.await.map_err(InvokeError::from);
                // 못 넘기는 것은 앱이 끝나는 중일 때뿐이다 — 답을 받을 화면도 없다.
                let _ = app.run_on_main_thread(move || resolver.respond(r));
            });
        }
        Err(e) => resolver.reject(e.to_string()),
    }
    true
}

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

async fn settings_get(view: Webview, _: IgnoredAny) -> Reply<SettingsView> {
    view.state::<App>().handle.settings().await.ok_or(())
}

#[derive(Deserialize)]
struct Save {
    form: SettingsForm,
}

async fn settings_save(view: Webview, a: Save) -> Reply<Saved> {
    view.state::<App>().handle.save(a.form).await.ok_or(())
}

#[tauri::command]
pub fn settings_check_server(typed: &str) -> ServerCheck {
    check_server(typed)
}

#[tauri::command]
pub fn settings_open_api_access(app: State<'_, App>, typed: String) {
    app.handle.open_api_access(typed);
}

async fn dialog_current(view: Webview, _: IgnoredAny) -> Reply<Option<dialog::View>> {
    let app = view.state::<App>();
    let v = app.handle.dialog().await;
    if let Some(v) = &v {
        let _ = view.window().set_title(&v.window);
    }
    let id = v.as_ref().map_or(0, |v| v.id);
    app.on_screen.store(id, Ordering::SeqCst);
    #[cfg(feature = "smoke")]
    println!("dialog view={id}");
    Ok(v)
}

#[derive(Deserialize)]
struct Press {
    id: u64,
    button: String,
}

/// 답은 지금 기다리는 그 창의 번호와 맞을 때만 받는다(`omk-app-core` 의 `dialog`).
async fn dialog_answer(view: Webview, a: Press) -> Reply<bool> {
    match Button::parse(&a.button) {
        Some(b) => Ok(view.state::<App>().handle.answer(a.id, b).await),
        None => Ok(false),
    }
}

async fn tasks_view(view: Webview, _: IgnoredAny) -> Reply<tasks::View> {
    view.state::<App>().handle.tasks().await.ok_or(())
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
