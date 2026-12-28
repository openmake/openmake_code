//! 화면(JS)이 부를 수 있는 명령의 전부 — 이름은 `build.rs`, 어느 창이 무엇을 부르는지는 `capabilities/` 에 있다. 경로·명령·주소를 받아
//! 실행하는 것은 없다. 주소를 받는 셋은 설정에 넣는 중인 서버 주소와 붙어 볼 모델
//! 서버의 주소이고 Rust 가 다시 읽어 판정한다. 폴더의 경로는 받지 않는다 — OS 의 고르기 창에서만 온다.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::Ordering;

use omk_app_core::chat::changes::Changes;
use omk_app_core::chat::compare::{Changed, Diff};
use omk_app_core::chat::model as chat;
use omk_app_core::chat::tools::ToolList;
use omk_app_core::chat::work::Work;
use omk_app_core::connect;
use omk_app_core::controller::{
    Saved, Sent, ServerCheck, SettingsForm, SettingsView, check_server,
};
use omk_app_core::dialog::{self, Button};
use omk_app_core::files::{Page, Paths, Tree};
use omk_app_core::menu::Pick;
use omk_app_core::sessions;
use omk_app_core::tasks;
use serde::de::{DeserializeOwned, Error, IgnoredAny};
use serde::{Deserialize, Serialize};
use tauri::ipc::{Invoke, InvokeBody, InvokeError};
use tauri::{AppHandle, Manager, State, Webview, async_runtime};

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
        "chat_view" => reply(invoke, chat_view),
        "chat_more" => reply(invoke, chat_more),
        "chat_send" => reply(invoke, chat_send),
        "chat_changes" => reply(invoke, chat_changes),
        "chat_changed" => reply(invoke, chat_changed),
        "chat_diff" => reply(invoke, chat_diff),
        "chat_tool" => reply(invoke, chat_tool),
        "chat_tools" => reply(invoke, chat_tools),
        "files_list" => reply(invoke, files_list),
        "files_read" => reply(invoke, files_read),
        "files_find" => reply(invoke, files_find),
        "chat_undo" => reply(invoke, chat_undo),
        "chat_sessions" => reply(invoke, chat_sessions),
        "chat_session_look" => reply(invoke, chat_session_look),
        "connect_view" => reply(invoke, connect_view),
        "connect_test" => reply(invoke, connect_test),
        "connect_save" => reply(invoke, connect_save),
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
    /// 앱의 판 번호.
    version: String,
    table: BTreeMap<String, String>,
}

#[tauri::command]
pub fn strings(app: State<'_, App>, handle: AppHandle) -> Table {
    Table {
        lang: app.strings.lang.tag(),
        version: handle.package_info().version.to_string(),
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

#[derive(Deserialize)]
struct Since {
    since: u64,
}

async fn chat_view(view: Webview, a: Since) -> Reply<chat::View> {
    view.state::<App>().handle.chat(a.since).await.ok_or(())
}

#[derive(Deserialize)]
struct Before {
    before: u64,
}

async fn chat_more(view: Webview, a: Before) -> Reply<Vec<chat::Block>> {
    let app = view.state::<App>();
    app.handle.chat_more(a.before).await.ok_or(())
}

#[derive(Deserialize)]
struct Question {
    text: String,
    session: Option<String>,
}

async fn chat_send(view: Webview, a: Question) -> Reply<Sent> {
    let app = view.state::<App>();
    app.handle.chat_send(a.text, a.session).await.ok_or(())
}

#[derive(Deserialize)]
struct Range {
    all: bool,
}

async fn chat_changes(view: Webview, a: Range) -> Reply<Changes> {
    let app = view.state::<App>();
    app.handle.chat_changes(a.all).await.ok_or(())
}

#[derive(Deserialize)]
struct Which {
    all: bool,
    session: Option<String>,
}

async fn chat_changed(view: Webview, a: Which) -> Reply<Changed> {
    let app = view.state::<App>();
    let got = app.handle.chat_changed(a.all, a.session).await;
    got.ok_or(())
}

async fn chat_tools(view: Webview, _: IgnoredAny) -> Reply<ToolList> {
    let app = view.state::<App>();
    app.handle.chat_tools().await.ok_or(())
}

/// `path` 는 바뀐 파일의 목록에 있는 이름만 듣는다.
#[derive(Deserialize)]
struct Compare {
    path: String,
    all: bool,
    session: Option<String>,
}

async fn chat_diff(view: Webview, a: Compare) -> Reply<Diff> {
    let app = view.state::<App>();
    let got = app.handle.chat_diff(a.path, a.all, a.session).await;
    got.ok_or(())
}

#[derive(Deserialize)]
struct Row {
    id: u64,
    session: Option<String>,
}

async fn chat_tool(view: Webview, a: Row) -> Reply<Work> {
    let app = view.state::<App>();
    app.handle.chat_tool(a.id, a.session).await.ok_or(())
}

#[derive(Deserialize)]
struct Folder {
    folder: String,
}

async fn files_list(view: Webview, a: Folder) -> Reply<Tree> {
    let app = view.state::<App>();
    app.handle.files_list(a.folder).await.ok_or(())
}

#[derive(Deserialize)]
struct Lines {
    path: String,
    /// 1부터.
    from: usize,
}

async fn files_read(view: Webview, a: Lines) -> Reply<Page> {
    let app = view.state::<App>();
    app.handle.files_read(a.path, a.from).await.ok_or(())
}

async fn files_find(view: Webview, _: IgnoredAny) -> Reply<Paths> {
    view.state::<App>().handle.files_find().await.ok_or(())
}

#[derive(Deserialize)]
struct Way {
    redo: bool,
    session: Option<String>,
}

/// 부르기만 한다. 바꾸기 전의 물음은 확인 창이 하고, 결과는 대화의 조각으로 온다.
async fn chat_undo(view: Webview, a: Way) -> Reply<Sent> {
    let app = view.state::<App>();
    app.handle.chat_undo(a.redo, a.session).await.ok_or(())
}

async fn chat_sessions(view: Webview, _: IgnoredAny) -> Reply<sessions::View> {
    view.state::<App>().handle.sessions_view().await.ok_or(())
}

#[tauri::command]
pub fn chat_sessions_find(app: State<'_, App>, text: String, all: Option<bool>) {
    app.handle.sessions_find(text, all.unwrap_or(false));
}

#[derive(Deserialize)]
struct Look {
    id: String,
    before: Option<u64>,
}

async fn chat_session_look(view: Webview, a: Look) -> Reply<sessions::Shown> {
    let handle = &view.state::<App>().handle;
    handle.session_look(a.id, a.before).await.ok_or(())
}

#[tauri::command]
pub fn chat_sessions_more(app: State<'_, App>) {
    app.handle.sessions_more();
}

#[tauri::command]
pub fn chat_sessions_open(app: State<'_, App>, id: String) {
    app.handle.sessions_open(id);
}

/// 부르기만 한다. 지우기 전의 물음은 확인 창이 하고, 결과는 [`chat_sessions`] 의 값으로 온다.
#[tauri::command]
pub fn chat_sessions_delete(app: State<'_, App>, id: String) {
    app.handle.sessions_delete(id);
}

#[tauri::command]
pub fn chat_sessions_delete_all(app: State<'_, App>) {
    app.handle.sessions_delete_all();
}

#[tauri::command]
pub fn chat_stop(app: State<'_, App>, session: Option<String>) {
    app.handle.chat_stop(session);
}

#[tauri::command]
pub fn chat_new(app: State<'_, App>) {
    app.handle.chat_new();
}

#[tauri::command]
pub fn chat_pick_folder(app: State<'_, App>) {
    app.handle.chat_pick_folder();
}

#[tauri::command]
pub fn chat_open_connect(app: State<'_, App>) {
    app.handle.chat_open_connect();
}

#[tauri::command]
pub fn chat_open_settings(app: State<'_, App>) {
    app.handle.pick(Pick::Settings);
}

#[tauri::command]
pub fn chat_guide(app: State<'_, App>) {
    app.handle.chat_guide();
}

#[tauri::command]
pub fn chat_show_dialog(app: State<'_, App>) {
    app.handle.chat_show_dialog();
}

async fn connect_view(view: Webview, _: IgnoredAny) -> Reply<connect::View> {
    view.state::<App>().handle.connect_view().await.ok_or(())
}

/// 이름을 화면이 적은 그대로 읽으려고 여기 둔다 — `#[tauri::command]` 는 `base_url` 을 `baseUrl` 로 바꿔 찾는다.
#[derive(Deserialize)]
struct Try {
    base_url: String,
    key: String,
    #[serde(default)]
    name: Option<String>,
}

async fn connect_test(view: Webview, a: Try) -> Reply<()> {
    let app = view.state::<App>();
    app.handle.connect_test(a.base_url, &a.key, a.name);
    Ok(())
}

async fn connect_save(view: Webview, a: connect::SaveForm) -> Reply<()> {
    view.state::<App>().handle.connect_save(a);
    Ok(())
}

#[tauri::command]
pub fn connect_find(app: State<'_, App>) {
    app.handle.connect_find();
}

#[tauri::command]
pub fn connect_guide(app: State<'_, App>) {
    app.handle.connect_guide();
}

#[tauri::command]
pub fn connect_use(app: State<'_, App>, name: String) {
    app.handle.connect_use(name);
}

#[tauri::command]
pub fn connect_forget(app: State<'_, App>, name: String) {
    app.handle.connect_forget(name);
}
