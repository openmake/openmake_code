//! 앱의 조율 — 스레드 하나가 메시지를 차례로 받아 상태기계([`crate::model`])와 작업 창([`crate::tasks`])을 움직이고, 나온 할 일을 실행한다.
//! 화면은 [`Shell`] 로, OS·서버는 [`Backend`] 로 만난다(시험은 둘 다 가짜). 오래 걸리는 일(요청·이전·다운로드)은 일꾼 스레드에서 돌고 결과를
//! 메시지로 돌려준다 — 이 스레드는 막히지 않는다.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use omk_agent::Redactor;
use omk_bridge_conn::endpoints::{is_plain_remote_http, normalize_server_address};
use omk_bridge_host::command::Command;
use omk_desk::providers::Provider;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use url::Url;

use crate::agent::{self, FindKey, Talk};
use crate::connect::{self as models, Connect};
use crate::dialog::{self, Asks, Button, Message, Reach, Seat, Then};
use crate::host::{HostMsg, Sink, WORKER_THREAD};
use crate::identity::DEFAULT_SERVER;
use crate::key;
use crate::keys::{KeyCache, Secret};
use crate::l10n::{Strings, Text};
use crate::menu::{self, Menu, Pick};
use crate::model::{After, Effect, Model, Wire};
use crate::notice::{Click, Notice, task_url};
use crate::sessions::{self as past, Sessions};
use crate::settings::SettingsStore;
use crate::staging::Staged;
use crate::tasks::{self, Load, Loaded, Tasks};
use crate::update::{Choice, Feed, UpdateBlock, unsigned};

/// 기동 뒤(또는 서버를 바꾼 뒤) 업데이트를 물어보기까지.
pub const UPDATE_DELAY: Duration = Duration::from_secs(5);
/// 켜 둔 앱이 다시 물어보기까지.
pub const UPDATE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// 다시 물을 때가 됐는지 보는 간격. [`Instant`] 는 PC 가 자는 동안 멈추므로 하루를 한 번에 기다리지 않고 벽시계로 잰다. 확인이 실패했으면
/// 이만큼 뒤에 다시 묻는다.
const UPDATE_LOOK: Duration = Duration::from_secs(60 * 60);

mod chat;
mod connect;
mod files;
mod line;
mod seats;
mod sessions;
mod updates;

pub use chat::{AwayView, Ready, Sent};
pub use line::AwayLine;
use seats::Fresh;
pub use seats::Signals;

/// 대화의 어느 부분이 바뀌었는가 — 화면마다 필요한 것만 다시 읽게 한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Sessions,
    Work,
    Files,
    Asks,
}

/// 화면 쪽. 부르는 스레드를 막지 않아야 한다.
pub trait Shell: Send + 'static {
    fn menu(&self, m: Menu);
    /// 보일 창이 있으면 연다(내용은 화면이 [`Handle::dialog`] 로 가져간다), 없으면 닫는다.
    fn dialog(&self, open: bool);
    fn show_settings(&self);
    /// 설정 창 밖에서 설정이 바뀌었다 — 화면이 [`Handle::settings`] 로 다시 읽는다.
    fn settings_changed(&self);
    fn show_tasks(&self);
    /// 작업 창의 내용이 바뀌었다 — 화면이 [`Handle::tasks`] 로 다시 읽는다.
    fn tasks_changed(&self);
    /// 이 PC 의 대화 창을 앞으로 — 없으면 만든다.
    fn show_chat(&self);
    /// 대화의 이 부분들이 바뀌었다 — 화면이 다시 읽는다. 함께 바뀐 것은 한 번에 온다.
    fn changed(&self, parts: &[Part]);
    /// 모델 연결 창을 앞으로 — 없으면 만든다.
    fn show_connect(&self);
    /// 떠 있는 확인 창을 앞으로 가져온다 — 사용자가 찾을 때만 부른다.
    fn raise_dialog(&self);
    /// 연결 창의 내용이 바뀌었다 — 화면이 [`Handle::connect_view`] 로 다시 읽는다.
    fn connect_changed(&self);
    /// 연결을 저장했다 — 연결 창을 닫는다. 대화 창은 [`Shell::show_chat`] 으로 따로 온다.
    fn connect_saved(&self);
    fn request_notifications(&self);
    fn notify(&self, n: &Notice, title: String, body: String);
    fn remove_notice(&self, id: &str);
    /// 기본 브라우저로 연다. http(s) 주소만 온다.
    fn open_url(&self, url: &str);
    fn open_folder(&self, path: &str);
    /// 폴더 고르기 창 — 고르면 [`Handle::folder`].
    fn pick_folder(&self, prompt: String);
    /// 대화할 폴더 고르기 창 — 고르면 [`Handle::chat_folder`].
    fn pick_chat_folder(&self, prompt: String);
    fn trash(&self, path: &Path);
    fn exit(&self);
}

/// 도는 호스트에 닿는 끈.
pub trait Link: Send {
    fn send(&self, c: Command);
}

impl Link for crate::host::Host {
    fn send(&self, c: Command) {
        crate::host::Host::send(self, c);
    }
}

/// 첫 실행 이전의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Migration {
    /// 마쳤거나 할 것이 없다. `trash` 는 휴지통으로 옮길지 한 번 물을 옛 앱, `key` 는 옮긴 키(저장이 실패했어도 이번 실행은 이것을 쓴다).
    Proceed {
        trash: Option<PathBuf>,
        key: Option<Secret>,
    },
    /// 옛 앱이 끝나지 않았다.
    Blocked,
}

/// 앱이 놓인 자리에서 업데이트할 수 있는가.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Ready,
    ReadOnly,
    /// 번들이 아니다(개발 실행).
    NoBundle,
}

/// OS·서버 쪽. `handoff`·`start_host`·`start_chat`·`place`·`install` 은 조율 스레드에서, `provider_key` 는 대화의 엔진 스레드에서, 나머지는
/// 일꾼 스레드에서 불린다.
pub trait Backend: Send + Sync + 'static {
    /// 업데이트한 옛 판이 넘긴 키.
    fn handoff(&self) -> Option<Secret>;
    /// 첫 실행 이전. 지난 업데이트가 남긴 파일도 이때 치운다.
    fn migrate(&self) -> Migration;
    fn start_host(
        &self,
        server: String,
        browser_enabled: bool,
        allow_insecure_http: bool,
        key: &Secret,
        sink: Sink,
    ) -> std::io::Result<Box<dyn Link>>;
    fn tasks(&self, server: &str, key: &Secret, l: &Load) -> Loaded;
    /// `folder` 에서 대화를 열 수 있는가. `served` 는 서버에 이어 둔 폴더들.
    fn chat_ready(&self, folder: &str, served: &[String]) -> Ready;
    /// 고른 연결.
    fn chosen(&self) -> Option<Provider>;
    /// 그 연결에 보낼 키. 연결 창과 같은 [`models::Models`] 가 찾는다 — 보관함을 여는 곳이 둘이면 키체인 창도 두 번 뜬다.
    fn provider_key(&self, p: &Provider) -> models::Key;
    /// 대화의 엔진을 띄운다.
    fn start_chat(
        &self,
        strings: Strings,
        key: Arc<FindKey>,
        sink: agent::Sink,
    ) -> std::io::Result<Box<dyn Talk>>;
    /// 연결 창의 일 — 망·`providers.json`·보관함.
    fn connect(&self, job: models::Job) -> models::Done;
    /// 앱이 이미 쥔 연결의 키 — 화면에서 가리는 데만 쓴다. 보관함을 열지 않는다.
    fn held(&self) -> Vec<Secret>;
    /// 보일 폴더 — 홈은 `~` 다.
    fn short(&self, folder: &str) -> String;
    /// 지난 대화의 일 — 세션 파일을 읽거나 지운다. `folder` 는 고른 폴더다. `hide` 는 가릴 값이다.
    fn sessions(
        &self,
        folder: &str,
        served: &[String],
        hide: Vec<Secret>,
        job: past::Job,
    ) -> past::Done;
    fn web_url(&self, server: &str) -> String;
    fn check_update(&self, from: &Feed) -> Result<Choice, Text>;
    fn fetch_update(&self, from: &Feed, b: &UpdateBlock) -> Result<Staged, Text>;
    fn place(&self) -> Place;
    /// 받은 파일을 다시 맞춰 보고 바꿔 넣기를 시작한다. 성공하면 앱이 곧 끝난다. 내용이 바뀌었으면 `InvalidData`.
    fn install(&self, file: &Staged, key: Option<&Secret>, s: &Strings) -> std::io::Result<()>;
    /// 두 경로가 같은 폴더인가.
    fn same_folder(&self, a: &str, b: &str) -> bool {
        matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
    }
}

/// 개발·연기 시험 훅(환경 변수).
#[derive(Debug, Clone, Default)]
pub struct Hooks {
    /// `OMK_COMPANION_API_KEY` — 보관함보다 앞선다. 저장하지 않는다.
    pub key: Option<Secret>,
    /// `OMK_COMPANION_FOLDER` — 지난번 폴더 대신 이것만 연결한다.
    pub folder: Option<String>,
    /// `OMK_COMPANION_AUTO_UPDATE=1` — 묻지 않고 업데이트한다.
    pub auto_update: bool,
}

impl Hooks {
    pub fn from_env() -> Hooks {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Hooks {
            key: var(omk_bridge_host::host::API_KEY_ENV).and_then(|k| Secret::new(&k)),
            folder: var("OMK_COMPANION_FOLDER"),
            auto_update: var("OMK_COMPANION_AUTO_UPDATE").as_deref() == Some("1"),
        }
    }
}

pub struct Setup {
    pub settings: Box<dyn SettingsStore>,
    pub keys: KeyCache,
    pub strings: Strings,
    /// 지금 판.
    pub version: String,
    pub hooks: Hooks,
    /// 보통 [`UPDATE_DELAY`].
    pub update_delay: Duration,
    /// 보통 [`UPDATE_EVERY`].
    pub update_every: Duration,
}

// ── 화면이 주고받는 값 ──

/// 설정 화면의 값. 키는 있는지만 알린다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub server: String,
    pub browser_enabled: bool,
    pub has_key: bool,
    /// `server` 에 암호화 없이 붙는 것을 허용했다.
    pub insecure_allowed: bool,
    /// 서버 없이 쓸 때 하루에 한 번 공개 릴리스에서 새 판을 확인한다.
    pub update_check: bool,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsForm {
    pub server: String,
    /// 비어 있으면 키를 바꾸지 않는다.
    pub key: String,
    /// 저장된 키를 지운다(`key` 가 비어 있을 때).
    pub clear_key: bool,
    pub browser_enabled: bool,
    /// `server` 가 암호화 없는 원격 주소여도 붙는다 — 이 주소에만 듣는다.
    pub allow_insecure: bool,
    /// 사용자가 이 창에서 고르지 않았으면 `None` — 창을 연 뒤에 다른 곳에서 답한 것을 옛 값으로 덮지 않는다.
    pub update_check: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "result")]
pub enum Saved {
    /// 주소가 올바르지 않아 아무것도 저장하지 않았다.
    InvalidServer,
    Saved {
        view: SettingsView,
        /// 거짓이면 보관함이 거부했다 — 이번 실행 동안만 쓴다.
        #[serde(rename = "keyStored")]
        key_stored: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ServerCheck {
    Ok,
    Invalid,
    /// 암호화 없이 이 PC 밖으로 간다.
    Insecure,
}

/// 입력 중인 주소의 판정 — 상태를 보지 않는다.
pub fn check_server(typed: &str) -> ServerCheck {
    match entered(typed) {
        None => ServerCheck::Invalid,
        Some(s) if is_plain_remote_http(&s) => ServerCheck::Insecure,
        Some(_) => ServerCheck::Ok,
    }
}

/// 넣은 글 → 쓸 주소. 빈 칸은 기본 주소, 주소가 아니면 `None`.
fn entered(typed: &str) -> Option<String> {
    let t = typed.trim();
    if t.is_empty() {
        Some(DEFAULT_SERVER.to_owned())
    } else {
        normalize_server_address(t)
    }
}

// ── 메시지 ──

/// 웹에서 열 것.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Open {
    Task(Option<String>),
    ApiAccess,
}

enum Msg {
    Launch,
    Migrated(Migration),
    Pick(Pick),
    Folder(String),
    NoticeClicked(Click),
    Host(u64, HostMsg),
    Dialog(oneshot::Sender<Option<dialog::View>>),
    Answer(u64, Button, oneshot::Sender<bool>),
    SeatNew(oneshot::Sender<Fresh>),
    SeatLeft(Seat),
    Watch(Seat, oneshot::Sender<Option<Signals>>),
    Asks(Seat, oneshot::Sender<Asks>),
    /// 화면이 받은 조각.
    Taken(Seat, Vec<(u64, Reach)>),
    /// 화면이 조각을 그렸다고 알린 때.
    Handed(Seat, Vec<u64>, Instant),
    AskAnswer(Seat, u64, bool, oneshot::Sender<bool>),
    Line(Seat, line::Step),
    Closed(Option<u64>),
    Settings(oneshot::Sender<SettingsView>),
    Save(SettingsForm, oneshot::Sender<Saved>),
    ApiAccess(String),
    Tasks(oneshot::Sender<tasks::View>),
    TasksVisible(bool),
    TasksRefresh,
    TasksSelect(Option<String>),
    TasksOpenWeb,
    Loaded(Load, Loaded),
    Chat(chat::Say),
    Connect(connect::Say),
    Sessions(sessions::Say),
    WebUrl(String, String, Open),
    /// 앞의 수는 [`Controller::turn`].
    Checked(u64, Result<Choice, Text>),
    Fetched(u64, Result<Staged, Text>),
    Quit,
}

/// 화면이 조율 스레드에 말하는 길. 앱이 끝난 뒤의 말은 버려진다.
#[derive(Clone)]
pub struct Handle(Sender<Msg>);

impl Handle {
    fn send(&self, m: Msg) {
        let _ = self.0.send(m);
    }

    async fn ask<T>(&self, m: impl FnOnce(oneshot::Sender<T>) -> Msg) -> Option<T> {
        let (tx, rx) = oneshot::channel();
        self.send(m(tx));
        rx.await.ok()
    }

    pub fn launch(&self) {
        self.send(Msg::Launch);
    }

    pub fn pick(&self, p: Pick) {
        self.send(Msg::Pick(p));
    }

    pub fn folder(&self, path: String) {
        self.send(Msg::Folder(path));
    }

    pub fn notice_clicked(&self, click: Click) {
        self.send(Msg::NoticeClicked(click));
    }

    pub fn quit(&self) {
        self.send(Msg::Quit);
    }

    pub async fn dialog(&self) -> Option<dialog::View> {
        self.ask(Msg::Dialog).await.flatten()
    }

    /// 받아들였으면 참.
    pub async fn answer(&self, id: u64, b: Button) -> bool {
        self.ask(|tx| Msg::Answer(id, b, tx)).await.unwrap_or(false)
    }

    /// 다른 화면의 자리를 하나 만든다. 번호는 난수이고 앱이 켜져 있는 동안 되쓰지 않는다. 화면이 끊기면 [`Handle::seat_left`] 를 부른다.
    /// 기다리다 그만두면 자리도 거둔다. 난수를 얻지 못하면 `None`.
    /// 자리 값은 연결 계층이 쥔다 — 상대가 보낸 값으로 받지 않는다.
    pub async fn seat_new(&self) -> Option<Seat> {
        self.ask(Msg::SeatNew).await?.take()
    }

    /// 자리가 떠났다 — 신호가 끝나고, 그 뒤의 답은 거절된다.
    pub fn seat_left(&self, seat: Seat) {
        self.send(Msg::SeatLeft(seat));
    }

    /// 이 자리가 받을 신호 — 부른 뒤에 바뀐 것부터 온다. 준 적 없거나 떠난 자리면 `None`.
    /// 자리 값은 연결 계층이 쥔다 — 상대가 보낸 값으로 받지 않는다.
    pub async fn watch(&self, seat: Seat) -> Option<Signals> {
        self.ask(|tx| Msg::Watch(seat, tx)).await.flatten()
    }

    /// 다른 화면이 볼 물음 조각들. 끝까지 기다려 받은 것만 그 자리에 낸 것이 된다 — 기다리다 그만두면 그 조각에는 답하지 못한다.
    /// 그렸다고 알릴 때 [`Handle::asks_seen`] 을 부른다. 0.5초는 그때부터 센다.
    /// 자리 값은 연결 계층이 쥔다 — 상대가 보낸 값으로 받지 않는다.
    pub async fn asks(&self, seat: Seat) -> Asks {
        let asks = self.ask(|tx| Msg::Asks(seat, tx)).await.unwrap_or_default();
        // 여기부터 돌려주기까지는 멈추는 곳이 없다.
        let taken = asks.pieces.iter().map(|p| (p.id, p.reach)).collect();
        self.send(Msg::Taken(seat, taken));
        asks
    }

    /// 다른 화면이 조각을 그렸다고 알린다.
    pub fn asks_seen(&self, seat: Seat, ids: Vec<u64>) {
        self.send(Msg::Handed(seat, ids, Instant::now()));
    }

    /// 다른 화면의 답. 받아들였으면 참.
    pub async fn ask_answer(&self, seat: Seat, id: u64, yes: bool) -> bool {
        self.ask(|tx| Msg::AskAnswer(seat, id, yes, tx))
            .await
            .unwrap_or(false)
    }

    /// 창이 닫혔다(제목 줄의 닫기, 창을 못 띄움) — 거부·닫기와 같다. 창이 아직 아무것도 보인 적이 없으면 `None`: 맨 앞의 것을 닫는다.
    pub fn dialog_closed(&self, id: Option<u64>) {
        self.send(Msg::Closed(id));
    }

    pub async fn settings(&self) -> Option<SettingsView> {
        self.ask(Msg::Settings).await
    }

    pub async fn save(&self, f: SettingsForm) -> Option<Saved> {
        self.ask(|tx| Msg::Save(f, tx)).await
    }

    /// 키 발급 페이지 — 아직 저장하지 않은 주소도 따른다.
    pub fn open_api_access(&self, typed: String) {
        self.send(Msg::ApiAccess(typed));
    }

    pub async fn tasks(&self) -> Option<tasks::View> {
        self.ask(Msg::Tasks).await
    }

    pub fn tasks_visible(&self, visible: bool) {
        self.send(Msg::TasksVisible(visible));
    }

    pub fn tasks_refresh(&self) {
        self.send(Msg::TasksRefresh);
    }

    pub fn tasks_select(&self, id: Option<String>) {
        self.send(Msg::TasksSelect(id));
    }

    /// 고른 작업을 웹에서 연다.
    pub fn tasks_open_web(&self) {
        self.send(Msg::TasksOpenWeb);
    }
}

/// 조율 스레드를 띄운다. [`Handle::launch`] 를 부르기 전에는 아무것도 연결하지 않는다.
pub fn start(
    setup: Setup,
    shell: impl Shell,
    backend: impl Backend,
) -> std::io::Result<(Handle, std::thread::JoinHandle<()>)> {
    let (tx, rx) = mpsc::channel();
    let handle = Handle(tx.clone());
    let t = std::thread::Builder::new()
        .name("omk-app-control".to_owned())
        .spawn(move || Controller::new(setup, shell, backend, tx).run(&rx))?;
    Ok((handle, t))
}

/// 다시 확인할 때인가 — 확인에 성공한 적이 없거나, 그 뒤로 `every` 가 지났거나, 시계가 뒤로 갔다.
fn due(checked: Option<SystemTime>, now: SystemTime, every: Duration) -> bool {
    checked.is_none_or(|t| now.duration_since(t).map_or(true, |d| d >= every))
}

/// 업데이트가 지금 하는 일.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Busy {
    Idle,
    /// `asked` — 사용자가 물었다. 그때만 새 판이 없거나 확인하지 못한 것을 알린다.
    Checking {
        asked: bool,
    },
    /// 이 판을 받거나 바꿔 넣는 중.
    Fetching(String),
}

/// 일꾼의 답. 일꾼이 뜨지 못했거나 도중에 죽으면 `lost` 가 대신 간다 — 기다리는 쪽이 그 일에 묶여 있지 않게.
struct Reply {
    tx: Sender<Msg>,
    lost: Option<Msg>,
}

impl Reply {
    fn send(mut self, m: Msg) {
        self.lost = None;
        let _ = self.tx.send(m);
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(m) = self.lost.take() {
            let _ = self.tx.send(m);
        }
    }
}

struct Controller<S> {
    shell: S,
    backend: Arc<dyn Backend>,
    tx: Sender<Msg>,
    settings: Box<dyn SettingsStore>,
    keys: KeyCache,
    strings: Strings,
    version: String,
    hooks: Hooks,
    update_delay: Duration,
    update_every: Duration,
    model: Model,
    tasks: Tasks,
    chat: chat::Chat,
    connect: Connect,
    sessions: Sessions,
    hosts: BTreeMap<u64, Box<dyn Link>>,
    /// 다른 화면들. 하나라도 있으면 책상 창이 닫혀 있어도 신호를 보낸다.
    seats: seats::Seats,
    /// 이전이 끝나기 전에 고른 폴더 — 끝난 뒤 연결한다. `None` 이면 이전이 끝났다.
    early: Option<Vec<String>>,
    /// 도는 읽기와, 그 사이 다시 물었는지 — 같은 것을 겹쳐 보내면 늦게 온 옛 답이 새 답을 덮는다.
    loading: Vec<(Load, bool)>,
    update_at: Option<Instant>,
    /// 마지막으로 서버에서 확인에 성공한 때.
    checked_at: Option<SystemTime>,
    daily: updates::Daily,
    busy: Busy,
    /// 확인·받기의 번호. 서버가 바뀌면 올려서, 그 전에 시작한 일의 결과를 버린다.
    turn: u64,
    /// 마지막 확인이 메뉴에 남긴 것 — 설치할 수 있는 새 판이나 서명 때문에 받지 않은 새 판.
    found: menu::Update,
    /// 이번 실행에서 이미 물은 판. 자동 확인은 같은 판을 다시 묻지 않는다(메뉴에 있다).
    offered: Option<String>,
    /// 받은 판과 그 파일. 설치하기 전까지 든다.
    update_file: Option<(String, Staged)>,
    done: bool,
}

impl<S: Shell> Controller<S> {
    fn new(setup: Setup, shell: S, backend: impl Backend, tx: Sender<Msg>) -> Controller<S> {
        let mut settings = setup.settings;
        // 키는 이전 뒤에 읽는다 — 먼저 읽으면 넘겨받은 키를 저장하기 전에 키체인 창이 뜬다.
        let saved = settings.load();
        let chat = chat::Chat::new(saved.chat_folder.clone());
        let daily = updates::Daily::new(&saved);
        let model = Model::new(saved, false);
        Controller {
            shell,
            backend: Arc::new(backend),
            tx,
            settings,
            keys: setup.keys,
            strings: setup.strings,
            version: setup.version,
            hooks: setup.hooks,
            update_delay: setup.update_delay,
            update_every: setup.update_every,
            model,
            tasks: Tasks::new(false),
            chat,
            connect: Connect::default(),
            sessions: Sessions::default(),
            hosts: BTreeMap::new(),
            seats: seats::Seats::default(),
            early: Some(Vec::new()),
            loading: Vec::new(),
            update_at: None,
            checked_at: None,
            daily,
            busy: Busy::Idle,
            turn: 0,
            found: menu::Update::Check,
            offered: None,
            update_file: None,
            done: false,
        }
    }

    fn run(mut self, rx: &Receiver<Msg>) {
        self.draw_menu();
        while !self.done {
            let next = [self.update_at, self.model.deadline()]
                .into_iter()
                .flatten()
                .min();
            let msg = match next {
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(t) => rx.recv_timeout(t.saturating_duration_since(Instant::now())),
            };
            match msg {
                Ok(m) => self.handle(m),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            // 누른 것을 먼저 한다 — 때가 된 자동 확인이 먼저 시작되면 방금 누른 설치가 버려진다.
            self.settle();
            let now = Instant::now();
            if self.update_at.is_some_and(|t| now >= t) {
                self.update_at = Some(now + self.update_every.min(UPDATE_LOOK));
                if self.update_due(SystemTime::now()) {
                    self.check_update(false);
                }
            }
            if self.model.deadline().is_some_and(|t| now >= t) {
                self.model.tick(now);
            }
            self.settle();
        }
    }

    /// 쌓인 할 일을 모두 실행한다.
    fn settle(&mut self) {
        loop {
            let found = match &self.busy {
                Busy::Fetching(v) => menu::Update::Fetching(v.clone()),
                _ => self.found.clone(),
            };
            if self.model.set_update(found) {
                self.changed(&[Part::Work]);
            }
            self.model.set_chatting(self.chat.is_busy());
            let effects = self.model.take_effects();
            if effects.is_empty() {
                self.connect_settled();
                self.sessions_settled();
                return;
            }
            for e in effects {
                self.apply(e);
            }
        }
    }

    /// 대화의 신호를 책상과 다른 화면들에 보낸다. 책상에는 부를 때마다 한 번이다.
    fn changed(&self, parts: &[Part]) {
        self.shell.changed(parts);
        self.seats.signal(parts);
    }

    /// 다른 화면에 나갈 글을 가린다 — 열린 대화가 아는 비밀과 앱이 쥔 키. 열린 대화가 없으면 무엇을 가려야 하는지 모른다.
    fn hiding(&mut self) -> impl Fn(&str) -> Option<String> + use<S> {
        let look = self.chat_reader().ok();
        let held = self.chat_hide();
        let held = Redactor::new(held.iter().map(|k| k.expose().to_owned()));
        move |text| Some(held.hide(&look.as_ref()?.desk.tools.clean(text)))
    }

    fn handle(&mut self, m: Msg) {
        let now = Instant::now();
        match m {
            Msg::Launch => self.launch(),
            Msg::Migrated(m) => self.migrated(m, now),
            Msg::Pick(p) => self.pick(p, now),
            Msg::Folder(f) => match &mut self.early {
                Some(v) => v.push(f),
                None => self.model.connect(&f),
            },
            Msg::NoticeClicked(Click::Web(id)) => self.open_web(Open::Task(id)),
            Msg::NoticeClicked(Click::Chat) => self.chat_clicked(),
            Msg::Host(g, HostMsg::Event(e)) => self.model.event(g, e),
            Msg::Host(_, HostMsg::ExecAbandoned) => self.model.exec_abandoned(),
            Msg::Host(g, HostMsg::ConfirmWithdrawn(id)) => self.model.confirm_withdrawn(g, id),
            Msg::Host(g, HostMsg::Exited(_)) => {
                self.hosts.remove(&g);
                self.model.host_exited(g, now);
            }
            Msg::Dialog(tx) => {
                let _ = tx.send(self.model.dialogs().view(&self.strings, now));
            }
            Msg::Answer(id, b, tx) => {
                let _ = tx.send(self.model.answer(id, b, now));
            }
            Msg::SeatNew(tx) => {
                if let Some(seat) = self.seats.add() {
                    // 받는 쪽이 이미 없으면 여기서 버려져 자리를 거둔다.
                    let _ = tx.send(Fresh::new(seat, Handle(self.tx.clone())));
                }
            }
            Msg::SeatLeft(seat) => {
                if self.seats.has(seat) {
                    self.seats.leave(seat);
                    self.model.dialogs().forget_seat(seat);
                }
            }
            Msg::Watch(seat, tx) => {
                let _ = tx.send(self.seats.watch(seat));
            }
            Msg::Asks(seat, tx) => {
                let mut asks = Asks::default();
                if self.seats.has(seat) {
                    let hide = self.hiding();
                    asks = (self.model.dialogs()).pieces(seat, &self.strings, now, &hide);
                }
                let _ = tx.send(asks);
            }
            Msg::Taken(seat, pieces) => {
                if self.seats.has(seat) {
                    self.model.dialogs().sent(seat, &pieces);
                }
            }
            Msg::Handed(seat, ids, at) => {
                if self.seats.has(seat) {
                    self.model.dialogs().handed(seat, &ids, at);
                }
            }
            Msg::AskAnswer(seat, id, yes, tx) => {
                let mut taken = false;
                if self.seats.has(seat) {
                    let hide = self.hiding();
                    taken = (self.model).answer_away(seat, id, yes, now, &self.strings, &hide);
                }
                let _ = tx.send(taken);
            }
            Msg::Line(seat, step) => {
                if self.seats.has(seat) {
                    let hide = self.hiding();
                    let session = self.chat.session().map(str::to_owned);
                    let asks = (self.model.dialogs()).pieces(seat, &self.strings, now, &hide);
                    let (model, strings) = (&mut self.model, &self.strings);
                    let mut answer =
                        |id, yes, waited| model.answer_drawn(id, yes, waited, strings, &hide);
                    step(&mut AwayLine {
                        session,
                        asks,
                        answer: &mut answer,
                    });
                }
            }
            Msg::Closed(Some(id)) => {
                self.model.answer(id, Button::Close, now);
            }
            Msg::Closed(None) => self.model.close_front(),
            Msg::Settings(tx) => {
                let _ = tx.send(self.settings_view());
            }
            Msg::Save(f, tx) => {
                let _ = tx.send(self.save(&f, now));
            }
            Msg::ApiAccess(typed) => {
                let server = entered(&typed).unwrap_or_else(|| self.model.server().to_owned());
                self.open(server, Open::ApiAccess);
            }
            Msg::Tasks(tx) => {
                let _ = tx.send(self.tasks.view(&self.strings));
            }
            Msg::TasksVisible(true) => {
                let l = self.tasks.shown();
                self.load(l);
                self.shell.tasks_changed();
            }
            Msg::TasksVisible(false) => self.tasks.hidden(),
            Msg::TasksRefresh => {
                let l = self.tasks.refresh();
                self.load(l);
            }
            Msg::TasksSelect(id) => {
                let l = self.tasks.select(id.as_deref());
                self.load(l);
                self.shell.tasks_changed();
            }
            Msg::TasksOpenWeb => {
                if let Some(id) = self.tasks.selected() {
                    let id = id.to_owned();
                    self.open_web(Open::Task(Some(id)));
                }
            }
            Msg::Loaded(l, r) => self.loaded(&l, r),
            Msg::Chat(m) => self.chat_said(m, now),
            Msg::Connect(m) => self.connect_said(m),
            Msg::Sessions(m) => self.sessions_said(m),
            Msg::WebUrl(server, url, what) => {
                self.model.set_web_url(&server, &url);
                self.open_at(&url, &what);
            }
            Msg::Checked(turn, r) if turn == self.turn => self.checked(r),
            Msg::Checked(..) => {}
            Msg::Fetched(turn, Ok(file)) if turn == self.turn => {
                self.fetched(file, now);
            }
            Msg::Fetched(turn, Err(t)) if turn == self.turn => {
                self.update_failed(key!("update.download.title"), t);
            }
            // 서버를 바꾸기 전에 받기 시작한 파일이다.
            Msg::Fetched(_, r) => {
                if let Ok(file) = r {
                    file.discard();
                }
            }
            Msg::Quit => self.model.stop_all(After::Quit, now),
        }
    }

    fn apply(&mut self, e: Effect) {
        match e {
            Effect::StartHost {
                generation,
                server,
                browser_enabled,
                allow_insecure_http,
            } => self.start_host(generation, server, browser_enabled, allow_insecure_http),
            Effect::Send(g, c) => {
                if let Some(h) = self.hosts.get(&g) {
                    h.send(c);
                }
            }
            Effect::ChatAnswer(id, a) => self.chat_answered(id, a),
            Effect::StopChat => self.chat_close(),
            Effect::SaveFolders(f) => self.settings.save_folders(&f),
            Effect::Menu => self.draw_menu(),
            Effect::Dialog => {
                let open = !self.model.dialogs().is_empty();
                self.shell.dialog(open);
            }
            Effect::Notify(n) => self.notify(&n),
            Effect::RemoveNotice(id) => self.shell.remove_notice(&id),
            Effect::TasksSignal => {
                let l = self.tasks.signaled();
                self.load(l);
            }
            Effect::Accepted(Then::Update(b)) => self.fetch_update(b),
            Effect::Accepted(Then::Install) => self.replace(Instant::now()),
            Effect::Accepted(Then::Trash(p)) => self.shell.trash(&p),
            Effect::Accepted(Then::Settings) => self.shell.show_settings(),
            Effect::Accepted(Then::Connect) => self.connect_agreed(),
            Effect::Accepted(Then::Daily) => self.daily_answered(true),
            Effect::Declined(_) => self.daily_answered(false),
            Effect::Accepted(Then::Session(_)) => self.sessions_agreed(),
            Effect::Accepted(Then::Delete(d)) => self.sessions_delete_agreed(d),
            Effect::Accepted(Then::Nothing | Then::Fetching) => {}
            Effect::Stopped(After::Quit) => self.exit(),
            Effect::Stopped(After::Update) => self.install(),
        }
    }

    fn exit(&mut self) {
        self.done = true;
        self.shell.exit();
    }

    fn notify(&self, n: &Notice) {
        let (title, body) = (self.strings.text(&n.title), self.strings.text(&n.body));
        self.shell.notify(n, title, body);
    }

    fn draw_menu(&self) {
        self.shell
            .menu(menu::build(&self.model.menu_state(), &self.strings));
    }

    /// 일꾼 스레드에서 돌리고 결과를 메시지로 받는다.
    fn work(&self, f: impl FnOnce(&dyn Backend) -> Msg + Send + 'static) {
        self.work_or(None, f);
    }

    /// `lost` — 일꾼이 답하지 못하면 대신 받을 것([`Reply`]).
    fn work_or(&self, lost: Option<Msg>, f: impl FnOnce(&dyn Backend) -> Msg + Send + 'static) {
        let backend = Arc::clone(&self.backend);
        let reply = Reply {
            tx: self.tx.clone(),
            lost,
        };
        let spawned = std::thread::Builder::new()
            .name(WORKER_THREAD.to_owned())
            .spawn(move || {
                reply.send(f(backend.as_ref()));
            });
        if let Err(e) = spawned {
            eprintln!("worker thread: {}", e.kind());
        }
    }

    // ── 기동 ──

    fn launch(&mut self) {
        // 어떤 보관함 조회보다 먼저 — 옛 판이 넘긴 키를 이 판의 신원으로 다시 저장한다.
        if let Some(k) = self.backend.handoff() {
            let stored = self.keys.save(Some(&k));
            eprintln!("launch: key handed over, stored {stored}");
        }
        self.work(|b| Msg::Migrated(b.migrate()));
    }

    fn migrated(&mut self, m: Migration, now: Instant) {
        self.after_migration(m, now);
        self.restore_found();
        if self.daily.waited() {
            self.check_update(true);
        }
        // 대화는 옛 앱도 서버도 쓰지 않는다 — 이전이 막혔어도 연다.
        self.chat_migrated();
    }

    fn after_migration(&mut self, m: Migration, now: Instant) {
        let early = self.early.take().unwrap_or_default();
        self.update_at = Some(now + self.update_delay);
        let (trash, key) = match m {
            Migration::Proceed { trash, key } => (trash, key),
            Migration::Blocked => {
                self.model.block_migration();
                self.model.show(Message::info(
                    Text::key(key!("migration.quitLegacy.failed.title")),
                    Text::key(key!("migration.quitLegacy.failed.body")),
                ));
                return;
            }
        };
        if let Some(k) = self.hooks.key.take().or(key) {
            self.keys.remember(k);
        }
        let has_key = self.keys.load().is_some();
        // 이전이 설정을 옮겼다 — 다시 읽는다.
        self.model.load(self.settings.load(), has_key);
        let l = self.tasks.session_changed(has_key);
        self.load(l);
        self.shell.tasks_changed();
        match self.hooks.folder.take() {
            Some(f) => self.model.connect(&f),
            None => self.model.reconnect(),
        }
        for f in early {
            self.model.connect(&f);
        }
        // 연결을 먼저 시작하고 묻는다.
        self.settle();
        self.shell.request_notifications();
        if let Some(p) = trash {
            self.model.show(Message {
                title: Text::key(key!("migration.trash.title")),
                body: Text::key(key!("migration.trash.body")),
                buttons: vec![
                    Text::key(key!("migration.trash.move")),
                    Text::key(key!("migration.trash.keep")),
                ],
                then: Then::Trash(p),
            });
        }
    }

    fn start_host(&mut self, generation: u64, server: String, browser: bool, insecure: bool) {
        let Some(key) = self.keys.load() else {
            self.model.host_failed(generation, "API key");
            return;
        };
        let tx = self.tx.clone();
        let sink: Sink = Box::new(move |m| {
            let _ = tx.send(Msg::Host(generation, m));
        });
        match self
            .backend
            .start_host(server, browser, insecure, &key, sink)
        {
            Ok(h) => {
                self.hosts.insert(generation, h);
            }
            Err(e) => self.model.host_failed(generation, &e.kind().to_string()),
        }
    }

    // ── 메뉴 ──

    fn pick(&mut self, p: Pick, now: Instant) {
        match p {
            Pick::OpenFolder(f) => self.shell.open_folder(&f),
            Pick::Disconnect(f) => {
                let b = Arc::clone(&self.backend);
                self.model.disconnect(&f, |a, c| b.same_folder(a, c));
            }
            Pick::DisconnectAll => self.model.disconnect_all(),
            Pick::Retry => self.model.retry(),
            Pick::ChooseFolder => {
                // macOS 의 열기 창은 제목을 보이지 않고 안내만 보인다. Windows 는 제목만 있다.
                let prompt = if cfg!(windows) {
                    key!("panel.title")
                } else {
                    key!("panel.message")
                };
                let prompt = self.strings.get(prompt).to_owned();
                self.shell.pick_folder(prompt);
            }
            Pick::ClearAutoApprove => self.model.clear_auto_approve(),
            Pick::BrowserControl(user) => self.model.set_user_control(user),
            Pick::BrowserStop => self.model.stop_browser(),
            Pick::Chat => self.chat_open(),
            Pick::ChatStop => self.chat_stop(),
            Pick::Tasks => self.shell.show_tasks(),
            Pick::Web => self.open_web(Open::Task(None)),
            Pick::CheckUpdates => self.check_update(true),
            Pick::Settings => self.shell.show_settings(),
            Pick::Quit => self.model.stop_all(After::Quit, now),
        }
    }

    // ── 웹 ──

    fn open_web(&self, what: Open) {
        self.open(self.model.server().to_owned(), what);
    }

    /// 웹 주소를 알면 바로, 모르면 서버에 물어 연다.
    fn open(&self, server: String, what: Open) {
        match self.model.known_web_url() {
            Some(url) if server == self.model.server() => self.open_at(url, &what),
            _ => self.work(move |b| {
                let url = b.web_url(&server);
                Msg::WebUrl(server, url, what)
            }),
        }
    }

    fn open_at(&self, web: &str, what: &Open) {
        let url = match what {
            Open::Task(id) => task_url(web, id.as_deref()),
            Open::ApiAccess => format!("{web}/api-access"),
        };
        // 서버가 알려 준 주소다 — 브라우저가 아닌 것을 여는 주소는 받지 않는다.
        if Url::parse(&url).is_ok_and(|u| matches!(u.scheme(), "http" | "https")) {
            self.shell.open_url(&url);
        }
    }

    // ── 설정 ──

    fn settings_view(&mut self) -> SettingsView {
        SettingsView {
            server: self.model.server().to_owned(),
            browser_enabled: self.model.browser_enabled,
            has_key: self.model.has_key,
            insecure_allowed: self.model.wire() == Wire::Allowed,
            update_check: self.daily.is_allowed(),
        }
    }

    fn save(&mut self, f: &SettingsForm, now: Instant) -> Saved {
        let Some(server) = entered(&f.server) else {
            return Saved::InvalidServer;
        };
        let new = match Secret::new(&f.key) {
            Some(k) => Some(Some(k)),
            None if f.clear_key => Some(None),
            None => None,
        };
        let from = self.feed();
        let (mut key_changed, mut key_stored) = (false, true);
        if let Some(new) = new {
            key_changed = new != self.keys.load();
            key_stored = self.keys.save(new.as_ref());
            self.model.has_key = new.is_some();
        }
        self.settings.save_server(&server);
        self.settings.save_browser(f.browser_enabled);
        let insecure = f.allow_insecure && is_plain_remote_http(&server);
        self.settings
            .save_insecure_server(if insecure { &server } else { "" });
        if self
            .model
            .apply_settings(&server, key_changed, f.browser_enabled, insecure, now)
        {
            let l = self.tasks.session_changed(self.model.has_key);
            self.load(l);
            self.shell.tasks_changed();
        }
        // 묻는 곳을 바꾸기 앞에 — 서버를 빼면서 허락했으면 묻던 것을 잇는다.
        self.save_daily(f.update_check, now);
        // 서버의 주소뿐 아니라 키를 넣거나 지워도 묻는 곳이 바뀐다.
        if self.feed() != from {
            self.forget_updates(now);
        }
        Saved::Saved {
            view: self.settings_view(),
            key_stored,
        }
    }

    // ── 작업 창 ──

    fn load(&mut self, loads: Vec<Load>) {
        // 브리지와 같은 규칙이다 — 허용하지 않은 평문 주소로는 키가 실린 요청을 보내지 않는다.
        if self.model.wire() == Wire::Refused {
            for l in loads {
                self.loaded(&l, tasks::refused(&l));
            }
            return;
        }
        for l in loads {
            if let Some(e) = self.loading.iter_mut().find(|e| e.0 == l) {
                e.1 = true;
                continue;
            }
            let Some(key) = self.keys.load() else {
                continue;
            };
            self.loading.push((l.clone(), false));
            let server = self.model.server().to_owned();
            self.work(move |b| {
                let r = b.tasks(&server, &key, &l);
                Msg::Loaded(l, r)
            });
        }
    }

    fn loaded(&mut self, l: &Load, r: Loaded) {
        let again = match self.loading.iter().position(|e| e.0 == *l) {
            Some(i) => self.loading.remove(i).1,
            None => false,
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
        if self.tasks.loaded(l, r, now) {
            self.shell.tasks_changed();
        }
        if again && self.tasks.wants(l) {
            self.load(vec![l.clone()]);
        }
    }

    // ── 업데이트 ──

    /// 업데이트를 확인한다. 사용자가 물은 것(`asked`)은 이미 도는 일이 있어도 말없이 버리지 않는다.
    fn check_update(&mut self, asked: bool) {
        match &mut self.busy {
            Busy::Idle => {}
            Busy::Checking { asked: a } => {
                *a |= asked;
                return;
            }
            Busy::Fetching(v) => {
                if asked && !self.model.dialogs().tells_fetching() {
                    let v = v.clone();
                    self.tell_fetching(v);
                }
                return;
            }
        }
        if self.model.dialogs().offers_update() || self.daily.waits(self.early.is_some()) {
            return;
        }
        let from = self.feed();
        if from == Feed::Releases {
            self.asks_releases();
        }
        let turn = self.begin(Busy::Checking { asked });
        let lost = Msg::Checked(turn, Err(Text::key(key!("update.launch"))));
        self.work_or(Some(lost), move |b| {
            Msg::Checked(turn, b.check_update(&from))
        });
    }

    /// 새 일을 시작한다 — 그 번호를 돌려준다.
    fn begin(&mut self, b: Busy) -> u64 {
        self.busy = b;
        self.turn += 1;
        self.turn
    }

    /// 묻는 곳이 바뀌었다 — 확인해 둔 판, 묻는 창, 받고 있는 파일은 옛 곳의 것이라 모두 버린다. 새 서버에는 기동 때처럼 곧 묻고, 사용자가
    /// 묻던 중이면 바로 묻는다. 공개 릴리스에는 날마다의 확인을 허락했을 때만 그렇게 하고, 아니면 그만두었다고 답한다.
    fn forget_updates(&mut self, now: Instant) {
        (self.checked_at, self.found, self.offered) = (None, menu::Update::Check, None);
        self.note_found(None);
        self.model.drop_messages(|t| {
            matches!(
                t,
                Then::Update(_) | Then::Fetching | Then::Settings | Then::Daily
            )
        });
        self.discard_update();
        let asked = self.busy == Busy::Checking { asked: true };
        self.begin(Busy::Idle);
        if asked && (self.feed() != Feed::Releases || self.daily.is_allowed()) {
            self.check_update(true);
            return;
        }
        if asked {
            self.model.show(Message::info(
                Text::key(key!("update.failed.title")),
                Text::key(key!("update.serverLeft")),
            ));
        }
        if self.update_at.is_some() {
            self.update_at = Some(now + self.update_delay);
        }
    }

    /// 새 판이 없거나 확인하지 못한 것은 사용자가 물었을 때만 알린다.
    fn checked(&mut self, r: Result<Choice, Text>) {
        let asked = self.busy == Busy::Checking { asked: true };
        self.busy = Busy::Idle;
        // 받아 둔 것이 더는 게시된 것이 아니면 설치하지 않는다.
        let published = match &r {
            Ok(Choice::Update(b)) => Some(&b.sha256),
            _ => None,
        };
        if r.is_ok()
            && let Some((_, f)) = &self.update_file
            && Some(&f.sha256) != published
        {
            self.discard_update();
        }
        match &r {
            // 확인에 성공한 것으로 치지 않는다 — 게시를 바로잡으면 하루를 기다리지 않고 곧 안다.
            Ok(Choice::Refused(v)) => self.found = menu::Update::Refused(v.clone()),
            Ok(c) => {
                self.checked_at = Some(SystemTime::now());
                if matches!(c, Choice::None | Choice::Latest) {
                    self.found = menu::Update::Check;
                }
            }
            // 닿지 못한 것은 아는 것을 바꾸지 않는다.
            Err(_) => {}
        }
        if self.feed() == Feed::Releases {
            match &r {
                Err(t) if *t == Text::key(key!("update.github.network")) => self.missed_releases(),
                _ => self.answered_releases(),
            }
            if matches!(r, Ok(Choice::None | Choice::Latest | Choice::Refused(_))) {
                self.note_found(None);
            }
        }
        let v = || Text::Raw(self.version.clone());
        let (title, body) = match r {
            // 기본 주소(이 PC)에 답하는 서버가 없다. 키가 없는데도 서버에 물은 것은 보관함을 읽지 못해서다([`Controller::feed`]) — 서버 없이 쓰는
            // 사람일 수 있으니 주소를 넣으라고 하지 않는다. 키가 있으면 대개 서버 주소를 넣지 않은 것이라 설정으로 이끈다.
            Err(t)
                if asked
                    && self.feed() != Feed::Releases
                    && self.model.server() == DEFAULT_SERVER
                    && t == Text::key(key!("update.network")) =>
            {
                if !self.model.has_key {
                    let body = Text::key(key!("update.keyUnread"));
                    let title = Text::key(key!("update.failed.title"));
                    self.model.show(Message::info(title, body));
                    return;
                }
                self.model.show(Message {
                    title: Text::key(key!("update.failed.title")),
                    body: Text::with(key!("update.noServer.body"), DEFAULT_SERVER.to_owned()),
                    buttons: vec![
                        Text::key(key!("menu.settings")),
                        Text::key(key!("dialog.ok")),
                    ],
                    then: Then::Settings,
                });
                return;
            }
            Err(t) => (Text::key(key!("update.failed.title")), t),
            Ok(Choice::Refused(_)) => (Text::key(key!("update.failed.title")), unsigned()),
            Ok(Choice::None) => (
                Text::key(key!("update.none.title")),
                Text::Key(key!("update.none.body"), vec![v()]),
            ),
            Ok(Choice::Latest) => (
                Text::key(key!("update.latest.title")),
                Text::Key(key!("update.latest.body"), vec![v()]),
            ),
            Ok(Choice::Update(b)) => {
                self.offer(asked, b);
                return;
            }
        };
        if asked {
            self.model.show(Message::info(title, body));
        }
    }

    fn offer(&mut self, asked: bool, b: UpdateBlock) {
        let place = self.backend.place();
        // 바꿔 넣을 수 없는 자리면 메뉴가 설치를 약속하지 않는다.
        self.found = match place {
            Place::Ready => menu::Update::Available(b.version.clone()),
            _ => menu::Update::Check,
        };
        if self.feed() == Feed::Releases && place == Place::Ready {
            self.note_found(Some(&b.version));
        }
        if place == Place::NoBundle {
            if asked {
                let why = Text::key(key!("update.noBundle"));
                self.update_failed(key!("update.failed.title"), why);
            }
            return;
        }
        if self.update_file.is_some() {
            if asked {
                self.ask_install();
            }
            return;
        }
        if place == Place::Ready && self.hooks.auto_update {
            self.fetch_update(b);
            return;
        }
        // 일하는 중에는 창으로 끼어들지 않는다 — 메뉴와 대화 창이 이미 말한다.
        if !asked && self.chat.is_busy() {
            return;
        }
        let seen = self.offered.replace(b.version.clone());
        if !asked && seen.as_ref() == Some(&b.version) {
            return;
        }
        let versions = vec![
            Text::Raw(b.version.clone()),
            Text::Raw(self.version.clone()),
        ];
        self.model.show(if place == Place::Ready {
            Message {
                title: Text::Key(key!("update.available.title"), versions),
                body: Text::key(key!("update.available.body")),
                buttons: vec![
                    Text::key(key!("update.install")),
                    Text::key(key!("update.later")),
                ],
                then: Then::Update(b),
            }
        } else {
            // 받아도 바꿔 넣을 수 없으면 받지 않고 알린다.
            Message::info(
                Text::Key(key!("update.readOnly.title"), versions),
                Text::key(key!("update.readOnly.body")),
            )
        });
    }

    fn fetch_update(&mut self, b: UpdateBlock) {
        if self.busy != Busy::Idle {
            return;
        }
        let turn = self.begin(Busy::Fetching(b.version.clone()));
        self.tell_fetching(b.version.clone());
        let from = self.feed();
        let lost = Msg::Fetched(turn, Err(Text::key(key!("update.launch"))));
        self.work_or(Some(lost), move |be| {
            Msg::Fetched(turn, be.fetch_update(&from, &b))
        });
    }

    fn tell_fetching(&mut self, version: String) {
        self.model.show(Message {
            then: Then::Fetching,
            ..Message::info(
                Text::with(key!("update.fetching.title"), version),
                Text::key(key!("update.fetching.body")),
            )
        });
    }

    /// 받기·시작의 실패는 언제나 알린다 — 사용자가 누른 일이다.
    fn update_failed(&mut self, title: &'static str, why: Text) {
        self.busy = Busy::Idle;
        self.model.drop_messages(|t| *t == Then::Fetching);
        self.model.show(Message::info(Text::key(title), why));
    }

    /// 다 받았다. 열린 대화가 있으면 바로 바꾸지 않고 묻는다 — 받는 사이에 시작한 답이 끊기거나, 띄워 둔 서버가 말없이 꺼지지 않게.
    fn fetched(&mut self, file: Staged, now: Instant) {
        let Busy::Fetching(version) = &self.busy else {
            return file.discard();
        };
        self.update_file = Some((version.clone(), file));
        if self.chat.is_open() {
            self.busy = Busy::Idle;
            self.model.drop_messages(|t| *t == Then::Fetching);
            self.ask_install();
        } else {
            self.replace(now);
        }
    }

    fn ask_install(&mut self) {
        let Some((version, _)) = &self.update_file else {
            return;
        };
        if self.model.dialogs().asks(|t| *t == Then::Install) {
            return;
        }
        let title = Text::with(key!("update.ready.title"), version.clone());
        self.model.show(Message {
            title,
            body: Text::key(key!("update.ready.body")),
            buttons: vec![
                Text::key(key!("update.install")),
                Text::key(key!("update.later")),
            ],
            then: Then::Install,
        });
    }

    /// 바꿔 넣기 전에 호스트와 대화를 끈다 — 교체 스크립트가 도는 앱의 번들을 바꾸지 않고, Chrome·자식이 남지 않는다.
    fn replace(&mut self, now: Instant) {
        if let Some((version, _)) = &self.update_file {
            let version = version.clone();
            self.begin(Busy::Fetching(version));
            self.model.stop_all(After::Update, now);
        }
    }

    fn discard_update(&mut self) {
        if let Some((_, f)) = self.update_file.take() {
            f.discard();
            self.model.drop_messages(|t| *t == Then::Install);
        }
    }

    /// 호스트가 모두 끝난 뒤.
    fn install(&mut self) {
        let Some((_, file)) = self.update_file.take() else {
            // 호스트가 끝나기를 기다리는 사이에 서버를 바꿔 버린 파일이다 — 끈 호스트를 되살린다.
            self.model.resume(Instant::now());
            return;
        };
        let key = self.keys.load();
        match self.backend.install(&file, key.as_ref(), &self.strings) {
            Ok(()) => self.exit(),
            Err(e) => {
                eprintln!("update: {}", e.kind());
                self.model.resume(Instant::now());
                file.discard();
                let why = Text::key(match e.kind() {
                    std::io::ErrorKind::InvalidData => key!("update.checksum"),
                    _ => key!("update.launch"),
                });
                self.update_failed(key!("update.script.failTitle"), why);
            }
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod place_tests;

#[cfg(test)]
mod tests {
    use super::{UPDATE_EVERY, UPDATE_LOOK, due};
    use std::time::SystemTime;

    #[test]
    fn a_check_is_due_a_day_after_the_last_success() {
        let t = SystemTime::now();
        // 성공한 적이 없으면(실패만 했으면) 볼 때마다 — 한 시간마다 — 묻는다.
        assert!(due(None, t, UPDATE_EVERY));
        assert!(!due(Some(t), t + UPDATE_LOOK, UPDATE_EVERY));
        assert!(!due(Some(t), t + UPDATE_LOOK * 23, UPDATE_EVERY));
        assert!(due(Some(t), t + UPDATE_LOOK * 24, UPDATE_EVERY));
        // 시계를 뒤로 돌렸으면 언제 확인했는지 모른다.
        assert!(due(Some(t), t - UPDATE_LOOK, UPDATE_EVERY));
    }
}

/// 실제 OS·서버.
#[cfg(any(target_os = "macos", windows))]
pub mod real {
    #[cfg(target_os = "macos")]
    use std::path::PathBuf;
    use std::sync::Arc;

    use omk_desk::context::Context;
    use omk_desk::providers::Provider;

    use super::{Backend, Link, Migration, Place, Ready, chat};
    use crate::agent::{self, Args, Engine, FindKey, Talk};
    use crate::connect::{Done, Job, Key, Models};
    use crate::host::{self, Sink, StartArgs};
    use crate::identity::{Identity, UPDATE_PUBLIC_KEYS};
    use crate::keys::Secret;
    use crate::l10n::{Strings, Text};
    use crate::sessions as past;
    use crate::staging::{self, Staged};
    use crate::tasks::{self, Load, Loaded};
    use crate::update::{self, Choice, Feed, Os, Releases, UpdateBlock};

    /// 도는 옛 앱(0.4.x)을 보고 끝내 달라고 하는 일 — AppKit 이 필요해 앱 크레이트가 준다. 격리 실행에서는 주지 않는다.
    pub trait LegacyApp: Send + Sync {
        fn running(&self) -> bool;
        fn quit(&self);
    }

    pub struct Real {
        pub identity: Identity,
        pub version: String,
        pub legacy: Option<Box<dyn LegacyApp>>,
        /// 모델 연결 — [`Real::models`] 로 만든다.
        pub models: Models,
        /// 서버를 쓰지 않을 때 새 판을 받는 곳. 제품은 [`Releases::public`] 이다.
        pub releases: Releases,
    }

    impl Real {
        pub fn models(id: &Identity) -> Models {
            super::connect::models(id)
        }

        /// 지원 폴더 아래로 받는다. 제품은 묻은 키([`UPDATE_PUBLIC_KEYS`])로만 부른다.
        pub(super) fn fetch_with(
            &self,
            from: &Feed,
            b: &UpdateBlock,
            keys: &[&str],
        ) -> Result<Staged, Text> {
            let root = staging::root(&self.identity.support_dir());
            match from {
                Feed::Server(s) => self.update(update::fetch(s, b, &root, keys)),
                Feed::Releases => self.update(self.releases.fetch(b, &root, keys)),
            }
        }

        fn update<T>(&self, f: impl Future<Output = Result<T, Text>>) -> Result<T, Text> {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .thread_name(host::WORKER_THREAD)
                .build()
                .map_err(|_| Text::key(crate::key!("update.launch")))?;
            let r = rt.block_on(f);
            rt.shutdown_background();
            r
        }

        /// 대화가 CLI 와 함께 쓰는 자리.
        fn context(&self) -> Context {
            Context {
                home: self.identity.home.clone(),
                dir: std::path::Path::new(&self.identity.home).join(".openmake"),
                insecure_http: false,
            }
        }

        #[cfg(target_os = "macos")]
        fn bundle(&self) -> Option<PathBuf> {
            update::mac::bundle(&std::env::current_exe().ok()?)
        }
    }

    impl Backend for Real {
        #[cfg(target_os = "macos")]
        fn handoff(&self) -> Option<Secret> {
            let path = crate::handoff::path(&self.identity.support_dir());
            let got = crate::handoff::consume(&path)?;
            // 보관함을 처음 보기 전에 기억해 둔다. 다시 저장하는 것은 [`Backend::migrate`] 가 일꾼 스레드에서 한다.
            self.models.receive(got.models);
            got.server
        }

        #[cfg(windows)]
        fn handoff(&self) -> Option<Secret> {
            None
        }

        #[cfg(target_os = "macos")]
        fn migrate(&self) -> Migration {
            use crate::settings::Defaults;
            let support = self.identity.support_dir();
            staging::sweep(&staging::root(&support));
            let (stored, left) = self.models.renew();
            if stored + left > 0 {
                eprintln!("launch: model keys handed over, stored {stored}, not stored {left}");
            }
            let (store, legacy_store) = (
                crate::keys::store(&self.identity),
                crate::keys::legacy_store(&self.identity),
            );
            crate::migrate::run(&crate::migrate::Deps {
                support: &support,
                defaults: &Defaults::new(&self.identity.settings_domain()),
                legacy_defaults: &Defaults::new(&self.identity.legacy_settings_domain()),
                store: store.as_ref(),
                legacy_store: legacy_store.as_ref(),
                // 격리 실행은 깔려 있는 옛 앱을 건드리지 않는다.
                legacy_bundle: self
                    .bundle()
                    .filter(|_| !self.identity.isolated)
                    .and_then(|b| crate::migrate::legacy_bundle(&b)),
                legacy_running: &|| self.legacy.as_ref().is_some_and(|l| l.running()),
                quit_legacy: &|| {
                    if let Some(l) = &self.legacy {
                        l.quit();
                    }
                },
                sleep: &std::thread::sleep,
                look_up: &crate::migrate::look_up,
            })
        }

        /// Windows 는 옮길 것이 없다 — Electron 앱의 저장 자리(`settings.json`·`device-id`)를 그대로 읽고 쓴다.
        #[cfg(windows)]
        fn migrate(&self) -> Migration {
            staging::sweep(&staging::root(&self.identity.support_dir()));
            Migration::Proceed {
                trash: None,
                key: None,
            }
        }

        fn start_host(
            &self,
            server: String,
            browser_enabled: bool,
            allow_insecure_http: bool,
            key: &Secret,
            sink: Sink,
        ) -> std::io::Result<Box<dyn Link>> {
            let args = StartArgs {
                server,
                home: self.identity.home.clone(),
                browser_enabled,
                allow_insecure_http,
            };
            Ok(Box::new(host::start(args, key, sink)?))
        }

        fn tasks(&self, server: &str, key: &Secret, l: &Load) -> Loaded {
            tasks::fetch(server, key, l)
        }

        fn chat_ready(&self, folder: &str, served: &[String]) -> Ready {
            let ctx = self.context();
            chat::ready(&ctx.dir, &ctx.home, folder, || {
                served.iter().any(|f| self.same_folder(f, folder))
            })
        }

        fn chosen(&self) -> Option<Provider> {
            chat::chosen(&self.context().dir)
        }

        fn provider_key(&self, p: &Provider) -> Key {
            self.models.key(p)
        }

        fn start_chat(
            &self,
            strings: Strings,
            key: Arc<FindKey>,
            sink: agent::Sink,
        ) -> std::io::Result<Box<dyn Talk>> {
            let args = Args {
                ctx: self.context(),
                strings,
                key,
            };
            Ok(Box::new(Engine::start(args, sink)?))
        }

        fn connect(&self, job: Job) -> Done {
            self.models.run(job)
        }

        fn held(&self) -> Vec<Secret> {
            self.models.held().into_iter().map(|m| m.key).collect()
        }

        fn short(&self, folder: &str) -> String {
            self.context().short(folder)
        }

        fn sessions(
            &self,
            folder: &str,
            served: &[String],
            hide: Vec<Secret>,
            job: past::Job,
        ) -> past::Done {
            let reader = past::Reader {
                ctx: &self.context(),
                folder,
                secrets: hide.iter().map(|s| s.expose().to_owned()).collect(),
                env: &|name| std::env::var(name).ok(),
                notes: &past::Quiet,
            };
            reader.run(job, |folder| self.chat_ready(folder, served))
        }

        fn web_url(&self, server: &str) -> String {
            host::web_url(server)
        }

        fn check_update(&self, from: &Feed) -> Result<Choice, Text> {
            match from {
                Feed::Server(s) => self.update(update::check(s, &self.version, Os::HERE)),
                Feed::Releases => self.update(self.releases.check(&self.version, Os::HERE)),
            }
        }

        fn fetch_update(&self, from: &Feed, b: &UpdateBlock) -> Result<Staged, Text> {
            self.fetch_with(from, b, UPDATE_PUBLIC_KEYS)
        }

        #[cfg(target_os = "macos")]
        fn place(&self) -> Place {
            match self.bundle() {
                None => Place::NoBundle,
                Some(b) if update::mac::can_replace(&b) => Place::Ready,
                Some(_) => Place::ReadOnly,
            }
        }

        #[cfg(windows)]
        fn place(&self) -> Place {
            Place::Ready
        }

        #[cfg(target_os = "macos")]
        fn install(&self, file: &Staged, key: Option<&Secret>, s: &Strings) -> std::io::Result<()> {
            let app = self.bundle().ok_or(std::io::ErrorKind::NotFound)?;
            update::mac::spawn_replace(&update::mac::Replace {
                app: &app,
                dmg: file,
                handoff: &crate::handoff::path(&self.identity.support_dir()),
                keys: &crate::handoff::pack(key, &self.models.held()),
                strings: s,
                pid: std::process::id(),
            })
        }

        #[cfg(windows)]
        fn install(&self, file: &Staged, _: Option<&Secret>, _: &Strings) -> std::io::Result<()> {
            update::launch_installer(file)
        }
    }
}
