//! 조율 스레드를 가짜 화면·가짜 OS 로 끝까지 돌린다 — 기동 차례, 확인 왕복, 설정 저장, 업데이트, 종료.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use omk_app_core::agent::{self, FindKey, Talk};
use omk_app_core::chat::model::Block;
use omk_app_core::connect::{Done, Job, Key, KeyState, Models, SaveForm, View};
use omk_app_core::controller::{
    self, Backend, Handle, Hooks, Link, Migration, Part, Place, Ready, Saved, ServerCheck,
    SettingsForm, Setup, Shell, Signals, check_server,
};
use omk_app_core::dialog::{ARM, Answer, Button};
use omk_app_core::host::{HostMsg, Sink};
use omk_app_core::keys::testing::MemoryStore;
use omk_app_core::keys::{KeyCache, ProviderKey, Secret};
use omk_app_core::l10n::{Lang, Strings, Text};
use omk_app_core::look::Look;
use omk_app_core::menu::{Item, Menu, Pick};
use omk_app_core::notice::{Click, Notice};
use omk_app_core::sessions as past;
use omk_app_core::settings::Settings;
use omk_app_core::settings::testing::MemorySettings;
use omk_app_core::staging::Staged;
use omk_app_core::tasks::{Load, Loaded};
use omk_app_core::update::{Choice, Feed, Os, UpdateBlock};
use omk_bridge_host::command::Command;
use omk_bridge_host::event::Event;
use omk_desk::context::Context;
use omk_desk::desk::Start;
use omk_desk::providers::{KeySource, Provider};

#[path = "controller/chat.rs"]
mod chat;
#[path = "controller/sessions.rs"]
mod sessions;
#[path = "controller/updates.rs"]
mod updates;

const KEY: &str = "omk_live_secret";

/// 일어난 일의 기록 — 화면·OS 가짜가 함께 쓴다.
#[derive(Default)]
struct World {
    log: Vec<String>,
    sinks: BTreeMap<u64, Sink>,
    hosts: u64,
    migration: Option<Migration>,
    migrate_wait: Option<std::sync::mpsc::Receiver<()>>,
    update: Option<Choice>,
    check_fails: Option<Text>,
    /// 있으면 확인·받기가 이 신호를 기다린다.
    check_wait: Option<std::sync::mpsc::Receiver<()>>,
    fetch_wait: Option<std::sync::mpsc::Receiver<()>>,
    fetch_fails: Option<Text>,
    /// 확인·받기 일꾼이 도중에 죽는다.
    update_panics: bool,
    /// 마지막으로 그린 메뉴.
    menu: Option<Menu>,
    place: Option<Place>,
    install_fails: Option<std::io::ErrorKind>,
    /// 끄라는 말에 바로 끝나지 않는 호스트.
    stubborn: bool,
    handoff: Option<Secret>,
    /// 대화를 열 준비 — 없으면 열 수 있다.
    ready: Option<Ready>,
    /// 고른 연결.
    chosen: Option<Provider>,
    /// 앱을 켤 때 저장돼 있던 대화 폴더.
    last_folder: String,
    talk: Option<agent::Sink>,
    /// 가짜 엔진이 마지막 끝 뒤로 보낸 답의 글의 바이트 수.
    said: usize,
    /// 엔진이 내주는 읽기 손잡이.
    look: Option<Look>,
    /// 엔진이 키를 찾는 길.
    find: Option<Arc<FindKey>>,
    /// 놓아도 바로 끝나지 않는 엔진.
    stubborn_talk: bool,
    talk_fails: bool,
    /// 모델 연결 — 시험이 만든 폴더와 가짜 보관함.
    models: Option<Arc<Models>>,
    /// 지난 대화가 있는 `~/.openmake`.
    past: Option<PathBuf>,
    /// 앱이 쥔 연결의 키.
    held: Vec<Secret>,
    /// 저장된 설정. 없으면 서버 주소와 폴더만 있다.
    saved: Option<Settings>,
    /// 앱의 언어. 없으면 한국어.
    lang: Option<Lang>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<World>>);

impl Fake {
    fn lock(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn log(&self, s: impl Into<String>) {
        self.lock().log.push(s.into());
    }

    fn all(&self) -> Vec<String> {
        self.lock().log.clone()
    }

    fn at(&self, what: &str) -> Option<usize> {
        self.all().iter().position(|l| l == what)
    }

    /// 그 일이 일어날 때까지 기다린다.
    fn wait(&self, what: &str) {
        let end = Instant::now() + Duration::from_secs(10);
        while self.at(what).is_none() {
            assert!(Instant::now() < end, "{what} 없음: {:#?}", self.all());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn emit(&self, g: u64, m: HostMsg) {
        self.lock().sinks.get(&g).unwrap()(m);
    }
}

struct FakeLink(u64, Fake);

impl Link for FakeLink {
    fn send(&self, c: Command) {
        self.1.log(format!("host{} {c:?}", self.0));
        if c == Command::Quit && !self.1.lock().stubborn {
            self.1.emit(self.0, HostMsg::Exited(0));
        }
    }
}

impl Shell for Fake {
    fn menu(&self, m: Menu) {
        self.lock().menu = Some(m);
    }
    fn dialog(&self, open: bool) {
        self.log(format!("dialog {open}"));
    }
    fn show_settings(&self) {
        self.log("settings");
    }
    fn settings_changed(&self) {
        self.log("settings changed");
    }
    fn show_tasks(&self) {
        self.log("tasks");
    }
    fn tasks_changed(&self) {}
    fn show_chat(&self) {
        self.log("show chat");
    }
    fn changed(&self, parts: &[Part]) {
        // 책상은 부를 때마다 한 번 다시 그린다.
        self.log("chat changed");
        for part in parts {
            self.log(format!("changed {part:?}"));
        }
    }
    fn show_connect(&self) {
        self.log("show connect");
    }
    fn raise_dialog(&self) {
        self.log("raise dialog");
    }
    fn pick_chat_folder(&self, prompt: String) {
        self.log(format!("pick chat folder {prompt}"));
    }
    fn connect_changed(&self) {}
    fn connect_saved(&self) {
        self.log("connect_saved");
    }
    fn request_notifications(&self) {
        self.log("notifications");
    }
    fn notify(&self, n: &Notice, title: String, _: String) {
        self.log(format!("notify {} {title}", n.id));
    }
    fn remove_notice(&self, id: &str) {
        self.log(format!("unnotify {id}"));
    }
    fn open_url(&self, url: &str) {
        self.log(format!("open {url}"));
    }
    fn open_folder(&self, path: &str) {
        self.log(format!("folder {path}"));
    }
    fn pick_folder(&self, _: String) {
        self.log("pick");
    }
    fn trash(&self, path: &Path) {
        self.log(format!("trash {}", path.display()));
    }
    fn exit(&self) {
        self.log("exit");
    }
}

struct FakeTalk(Fake);

impl Talk for FakeTalk {
    fn open(&self, o: agent::Open) {
        self.0
            .log(format!("talk open {} {}", o.folder, o.provider.name));
        if let Start::Id(id) = o.start {
            let held = self.0.lock().held.clone();
            if !held.is_empty() && held.iter().all(|k| o.hide.contains(k)) {
                self.0.log("talk hides");
            }
            let agreed = o.agreed.is_some();
            self.0.log(format!("talk past {id} {agreed}"));
        }
    }
    fn send(&self, text: String) {
        self.0.log(format!("talk send {text}"));
    }
    fn stop(&self) {
        self.0.log("talk stop");
    }
    fn answer(&self, id: u64, answer: Answer) {
        self.0.log(format!("talk answer {id} {answer:?}"));
    }
    fn undo(&self, redo: bool) {
        self.0.log(format!("talk undo {redo}"));
    }
    fn refresh(&self) {
        self.0.log("talk refresh");
    }
    fn look(&self) -> Option<Look> {
        self.0.lock().look.clone()
    }
}

impl Drop for FakeTalk {
    fn drop(&mut self) {
        self.0.log("talk dropped");
        let mut w = self.0.lock();
        if !w.stubborn_talk
            && let Some(sink) = w.talk.take()
        {
            sink(agent::Msg::Closed);
        }
    }
}

/// 새 판을 물은 곳.
fn asked(from: &Feed) -> &str {
    match from {
        Feed::Server(s) => s,
        Feed::Releases => "releases",
    }
}

struct FakeOs(Fake);

impl Backend for FakeOs {
    fn handoff(&self) -> Option<Secret> {
        self.0.log("handoff");
        self.0.lock().handoff.take()
    }
    fn migrate(&self) -> Migration {
        let wait = self.0.lock().migrate_wait.take();
        if let Some(w) = wait {
            let _ = w.recv();
        }
        self.0.log("migrate");
        self.0
            .lock()
            .migration
            .take()
            .unwrap_or(Migration::Proceed {
                trash: None,
                key: None,
            })
    }
    fn start_host(
        &self,
        server: String,
        browser: bool,
        insecure: bool,
        key: &Secret,
        sink: Sink,
    ) -> std::io::Result<Box<dyn Link>> {
        let mut w = self.0.lock();
        w.hosts += 1;
        let g = w.hosts;
        w.sinks.insert(g, sink);
        w.log
            .push(format!("start{g} {server} {browser} {}", key.expose()));
        if insecure {
            w.log.push(format!("start{g} insecure"));
        }
        Ok(Box::new(FakeLink(g, self.0.clone())))
    }
    fn chat_ready(&self, folder: &str, served: &[String]) -> Ready {
        let mut w = self.0.lock();
        w.log.push(format!("ready {folder}"));
        w.ready.clone().unwrap_or(Ready::Go {
            provider: Provider {
                name: "p".into(),
                base_url: "http://127.0.0.1:1/v1".into(),
                key: KeySource::None,
                model: None,
                context_tokens: None,
                models: BTreeMap::new(),
                usage_in_stream: true,
            },
            home: false,
            shared: served.iter().any(|f| f == folder),
        })
    }
    fn chosen(&self) -> Option<Provider> {
        self.0.lock().chosen.clone()
    }
    fn provider_key(&self, p: &Provider) -> Key {
        let models = self.0.lock().models.clone();
        models.map_or(KeyState::None.into(), |m| m.key(p))
    }
    fn start_chat(
        &self,
        _: Strings,
        find: Arc<FindKey>,
        sink: agent::Sink,
    ) -> std::io::Result<Box<dyn Talk>> {
        let mut w = self.0.lock();
        w.log.push("talk start".into());
        if w.talk_fails {
            return Err(std::io::ErrorKind::OutOfMemory.into());
        }
        w.talk = Some(sink);
        w.find = Some(find);
        Ok(Box::new(FakeTalk(self.0.clone())))
    }
    fn tasks(&self, server: &str, _: &Secret, l: &Load) -> Loaded {
        self.0.log(format!("load {server} {l:?}"));
        Loaded::List(Ok(vec![]))
    }
    fn connect(&self, job: Job) -> Done {
        let models = self.0.lock().models.clone();
        models.map_or(Done::Lost, |m| m.run(job))
    }
    fn held(&self) -> Vec<Secret> {
        self.0.lock().held.clone()
    }
    fn short(&self, folder: &str) -> String {
        format!("짧은 {folder}")
    }
    fn sessions(
        &self,
        folder: &str,
        served: &[String],
        hide: Vec<Secret>,
        job: past::Job,
    ) -> past::Done {
        let dir = self.0.lock().past.clone().unwrap();
        let reader = past::Reader {
            ctx: &Context {
                home: dir.to_str().unwrap().to_owned(),
                dir,
                insecure_http: false,
            },
            folder,
            secrets: hide.iter().map(|k| k.expose().to_owned()).collect(),
            env: &|_| None,
            notes: &past::Quiet,
        };
        reader.run(job, |folder| self.chat_ready(folder, served))
    }
    fn web_url(&self, server: &str) -> String {
        if server.contains("evil") {
            "file:///etc".to_owned()
        } else {
            format!("{server}/web")
        }
    }
    fn check_update(&self, from: &Feed) -> Result<Choice, Text> {
        self.0.log(format!("check {}", asked(from)));
        let wait = self.0.lock().check_wait.take();
        if let Some(w) = wait {
            let _ = w.recv();
        }
        let panics = self.0.lock().update_panics;
        assert!(!panics, "시험 — 일꾼이 죽는다");
        let w = self.0.lock();
        match &w.check_fails {
            Some(t) => Err(t.clone()),
            None => Ok(w.update.clone().unwrap_or(Choice::None)),
        }
    }
    fn fetch_update(&self, from: &Feed, b: &UpdateBlock) -> Result<Staged, Text> {
        self.0.log(format!("fetch {} {}", asked(from), b.file));
        let wait = self.0.lock().fetch_wait.take();
        if let Some(w) = wait {
            let _ = w.recv();
        }
        let panics = self.0.lock().update_panics;
        assert!(!panics, "시험 — 일꾼이 죽는다");
        if let Some(t) = &self.0.lock().fetch_fails {
            return Err(t.clone());
        }
        Ok(Staged {
            path: "/nowhere/u/x.dmg".into(),
            sha256: b.sha256.clone(),
        })
    }
    fn place(&self) -> Place {
        self.0.lock().place.unwrap_or(Place::Ready)
    }
    fn install(&self, file: &Staged, key: Option<&Secret>, _: &Strings) -> std::io::Result<()> {
        let key = key.map_or("", Secret::expose);
        self.0.log(format!("install {} {key}", file.path.display()));
        self.0
            .lock()
            .install_fails
            .map_or(Ok(()), |k| Err(k.into()))
    }
}

struct App {
    fake: Fake,
    handle: Handle,
    store: MemoryStore,
    settings: MemorySettings,
    rt: tokio::runtime::Runtime,
}

impl App {
    fn new(folders: &[&str], key: Option<&str>, edit: impl FnOnce(&mut World)) -> App {
        App::hooked(folders, key, Hooks::default(), edit)
    }

    fn hooked(
        folders: &[&str],
        key: Option<&str>,
        hooks: Hooks,
        edit: impl FnOnce(&mut World),
    ) -> App {
        App::with(folders, key, hooks, Duration::from_secs(3600), edit)
    }

    fn with(
        folders: &[&str],
        key: Option<&str>,
        hooks: Hooks,
        update_every: Duration,
        edit: impl FnOnce(&mut World),
    ) -> App {
        let fake = Fake::default();
        edit(&mut fake.lock());
        let lang = fake.lock().lang.unwrap_or(Lang::Ko);
        let store = key.map_or_else(MemoryStore::default, MemoryStore::with);
        let settings = MemorySettings::default();
        {
            let mut s = settings.0.lock().unwrap();
            s.server = "https://a:1".into();
            s.folders = folders.iter().map(|f| (*f).to_owned()).collect();
            s.chat_folder.clone_from(&fake.lock().last_folder);
            if let Some(saved) = fake.lock().saved.take() {
                *s = saved;
            }
        }
        let setup = Setup {
            settings: Box::new(settings.clone()),
            keys: KeyCache::new(Box::new(store.clone())),
            strings: Strings::new(lang),
            version: "0.8.0".into(),
            hooks,
            update_delay: Duration::from_millis(300),
            update_every,
        };
        let (handle, _) = controller::start(setup, fake.clone(), FakeOs(fake.clone())).unwrap();
        App {
            fake,
            handle,
            store,
            settings,
            rt: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        }
    }

    /// 폴더 `/w` 하나가 연결된 앱.
    fn up() -> App {
        let a = App::new(&["/w"], Some(KEY), |_| {});
        a.handle.launch();
        a.fake.wait("host1 Connect(\"/w\")");
        a.fake.emit(1, HostMsg::Event(Event::connected("/w")));
        a
    }

    fn save(&self, server: &str, key: &str, clear_key: bool) -> Saved {
        let f = SettingsForm {
            server: server.into(),
            key: key.into(),
            clear_key,
            browser_enabled: false,
            update_check: None,
            allow_insecure: false,
        };
        self.rt.block_on(self.handle.save(f)).unwrap()
    }

    /// `server` 만 바꾸고 http 허용을 함께 정한다.
    fn save_insecure(&self, server: &str) -> Saved {
        let f = SettingsForm {
            server: server.into(),
            key: String::new(),
            clear_key: false,
            browser_enabled: false,
            update_check: None,
            allow_insecure: true,
        };
        self.rt.block_on(self.handle.save(f)).unwrap()
    }

    fn title(&self) -> String {
        self.fake.wait("dialog true");
        self.rt.block_on(self.handle.dialog()).unwrap().title
    }

    /// 보이는 창의 제목. 창이 없으면 `None`.
    fn front(&self) -> Option<String> {
        self.rt.block_on(self.handle.dialog()).map(|v| v.title)
    }
    /// 다른 화면이 다음으로 받는 신호. 오지 않으면 실패다.
    fn signal(&self, signals: &mut Signals) -> Option<Vec<Part>> {
        let next = async { tokio::time::timeout(Duration::from_secs(10), signals.next()).await };
        self.rt.block_on(next).expect("신호가 오지 않았다")
    }

    fn until(&self, what: &str, f: impl Fn(&App) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !f(self) {
            assert!(
                Instant::now() < end,
                "{what}: 창 {:?}, 메뉴 {:?}, {:#?}",
                self.front(),
                self.update_item(),
                self.fake.all()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// 메뉴의 업데이트 항목.
    fn update_item(&self) -> String {
        let w = self.fake.lock();
        let items = w.menu.iter().flat_map(|m| &m.items);
        let mut of_update = items.filter_map(|i| match i {
            Item::Button(t, Pick::CheckUpdates) => Some(t.clone()),
            _ => None,
        });
        of_update.next().unwrap_or_default()
    }

    fn checks(&self, server: &str) -> usize {
        let line = format!("check {server}");
        self.fake.all().iter().filter(|l| **l == line).count()
    }

    fn press(&self, b: Button) {
        let id = self.rt.block_on(self.handle.dialog()).unwrap().id;
        std::thread::sleep(ARM);
        assert!(self.rt.block_on(self.handle.answer(id, b)));
    }
}

fn block() -> UpdateBlock {
    UpdateBlock {
        os: Os::Mac,
        size: None,
        signatures: vec![],
        version: "0.9.0".into(),
        file: "OpenMake-Code-0.9.0.dmg".into(),
        sha256: "ab".repeat(32),
    }
}

#[test]
fn a_launch_takes_the_key_moves_the_settings_connects_and_then_asks() {
    let a = App::new(&["/w"], None, |w| {
        w.handoff = Secret::new(KEY);
        w.migration = Some(Migration::Proceed {
            trash: Some("/A/old.app".into()),
            key: None,
        });
    });
    assert_eq!(a.store.lock().reads, 0);
    a.handle.launch();
    a.fake.wait("dialog true");
    let order = [
        "handoff",
        "migrate",
        &format!("start1 https://a:1 false {KEY}"),
        "host1 Connect(\"/w\")",
        "notifications",
        "dialog true",
    ]
    .map(|s| {
        a.fake
            .at(s)
            .unwrap_or_else(|| panic!("{s}: {:#?}", a.fake.all()))
    });
    assert!(order.is_sorted(), "{:#?}", a.fake.all());
    // 넘겨받은 키를 저장했고, 그 뒤로도 보관함을 읽지 않는다(새 판이 옛 항목을 읽으면 창이 뜬다).
    assert_eq!(a.store.value().as_deref(), Some(KEY));
    assert_eq!(a.store.lock().reads, 0);
    a.press(Button::Choice(0));
    a.fake.wait("trash /A/old.app");
    a.fake.wait("check https://a:1");
}

#[test]
fn a_blocked_migration_only_says_so_and_checks_for_updates() {
    let a = App::new(&["/w"], Some(KEY), |w| {
        w.migration = Some(Migration::Blocked)
    });
    a.handle.launch();
    assert_eq!(a.title(), "옛 앱 OpenMake Companion 이 끝나지 않았습니다");
    a.fake.wait("check https://a:1");
    let log = a.fake.all();
    assert!(
        !log.iter()
            .any(|l| l.starts_with("start") || l == "notifications"),
        "{log:?}"
    );
}

#[test]
fn a_folder_picked_before_the_migration_ends_is_connected_after_it() {
    let (go, wait) = std::sync::mpsc::channel();
    let a = App::new(&[], Some(KEY), |w| w.migrate_wait = Some(wait));
    a.handle.launch();
    a.handle.folder("/new".into());
    assert!(a.rt.block_on(a.handle.settings()).is_some());
    assert!(a.fake.at("migrate").is_none() && a.settings.get().folders.is_empty());
    go.send(()).unwrap();
    a.fake.wait("host1 Connect(\"/new\")");
    assert!(a.fake.at("migrate").is_some());
    assert_eq!(a.settings.get().folders, ["/new"]);
}

#[test]
fn a_development_key_and_folder_are_used_but_not_saved() {
    let hooks = Hooks {
        key: Secret::new("dev"),
        folder: Some("/dev-folder".into()),
        auto_update: false,
    };
    let a = App::hooked(&["/w"], Some(KEY), hooks, |_| {});
    a.handle.launch();
    a.fake.wait("host1 Connect(\"/dev-folder\")");
    assert!(a.fake.at("start1 https://a:1 false dev").is_some());
    assert!(a.fake.at("host1 Connect(\"/w\")").is_none());
    assert_eq!(a.store.value().as_deref(), Some(KEY));
}

/// 허용은 지금 보이는 그 확인의 번호로, 보인 지 얼마쯤 지났을 때만 받는다.
#[test]
fn only_the_confirm_on_screen_can_be_allowed() {
    let a = App::up();
    let ask = |id, cmd: &str| Event::confirm(id, cmd, Some("t"), "/w", "/w", true);
    a.fake.emit(1, HostMsg::Event(ask(7, "rm -rf \u{202e}x")));
    a.fake.emit(1, HostMsg::Event(ask(8, "ls")));
    a.fake.wait("dialog true");
    let v = a.rt.block_on(a.handle.dialog()).unwrap();
    let c = v.command.unwrap();
    assert!(
        !c.text.contains('\u{202e}') && c.text.contains("rm -rf"),
        "{}",
        c.text
    );
    let say = |id, b| a.rt.block_on(a.handle.answer(id, b));
    assert!(!say(v.id, Button::Run), "너무 이르다");
    std::thread::sleep(ARM);
    assert!(!say(v.id + 1, Button::Run), "아직 보이지 않은 확인");
    assert!(!say(7, Button::Run), "호스트의 번호는 화면의 번호가 아니다");
    assert!(say(v.id, Button::Run));
    a.fake.wait("host1 Confirm(7, Yes)");
    assert!(!say(v.id, Button::Run), "한 번만");
    // 앞 창을 한 번 더 닫거나 아직 보이지 않은 다음 창에 온 거부는 다음 확인의 답이 아니다.
    a.handle.dialog_closed(Some(v.id));
    a.handle.dialog_closed(Some(v.id + 1));
    assert!(!say(v.id + 1, Button::Deny));
    assert_eq!(a.rt.block_on(a.handle.dialog()).unwrap().id, v.id + 1);
    a.handle.dialog_closed(Some(v.id + 1));
    assert!(!say(v.id + 1, Button::Deny), "너무 이르다");
    assert!(a.fake.at("host1 Confirm(8, No)").is_none());
    std::thread::sleep(ARM);
    // 창을 닫으면 거부다.
    a.handle.dialog_closed(Some(v.id + 1));
    a.fake.wait("host1 Confirm(8, No)");
}

/// 창을 띄우지 못하면 줄에 선 확인까지 거부로 끝난다 — 보이지 않는 물음이 남지 않는다.
#[test]
fn confirms_that_cannot_be_shown_are_denied() {
    let a = App::up();
    for id in [7, 8] {
        let e = Event::confirm(id, "ls", Some("t"), "/w", "/w", true);
        a.fake.emit(1, HostMsg::Event(e));
    }
    a.fake.wait("dialog true");
    a.handle.dialog_closed(None);
    a.handle.dialog_closed(None);
    a.fake.wait("host1 Confirm(7, No)");
    a.fake.wait("host1 Confirm(8, No)");
}

#[test]
fn saving_settings_restarts_the_host_and_never_shows_the_key() {
    let a = App::up();
    assert_eq!(a.save("ftp://x", "new", false), Saved::InvalidServer);
    assert_eq!(a.store.value().as_deref(), Some(KEY));
    // 바뀐 것이 없으면 다시 띄우지 않는다.
    let same = a.save(" https://a:1/ ", " ", false);
    let shown = serde_json::to_value(&same).unwrap();
    assert_eq!(
        shown,
        serde_json::json!({"result": "saved", "keyStored": true,
            "view": {"server": "https://a:1", "browserEnabled": false, "hasKey": true, "insecureAllowed": false, "updateCheck": false}})
    );
    assert!(a.fake.at("host1 Quit").is_none());
    a.save("https://b.example/path", " omk_live_new ", false);
    a.fake.wait("start2 https://b.example false omk_live_new");
    a.fake.wait("host2 Connect(\"/w\")");
    assert_eq!(a.store.value().as_deref(), Some("omk_live_new"));
    assert_eq!(a.settings.get().server, "https://b.example");
    // 보관함이 거부해도 이번 실행은 새 키를 쓴다.
    a.store.lock().refuse_save = true;
    let Saved::Saved { key_stored, .. } = a.save("https://b.example", "k3", false) else {
        panic!("저장 안 됨");
    };
    assert!(!key_stored);
    a.fake.wait("start3 https://b.example false k3");
    // 키를 지우면 끄고 다시 띄우지 않는다.
    a.store.lock().refuse_save = false;
    a.save("", "", true);
    a.fake.wait("host3 Quit");
    let v = a.rt.block_on(a.handle.settings()).unwrap();
    assert!(!v.has_key && v.server == "http://localhost:52416");
    assert_eq!(a.store.value(), None);
    assert_eq!(a.fake.lock().hosts, 3);
}

/// 평문 원격 주소는 기본이 거절이다 — 키가 실린 요청(작업 창 포함)을 보내지 않는다. 허용은 그 주소에만 듣는다.
#[test]
fn plain_http_needs_a_permission_for_that_server() {
    let a = App::up();
    let http = "http://omk.example:3010";
    let list = "load http://omk.example:3010";
    let loads = |a: &App| a.fake.all().iter().filter(|l| l.starts_with(list)).count();
    a.handle.tasks_visible(true);
    a.fake.wait("load https://a:1 List { session: 1 }");
    a.save(http, "", false);
    a.fake.wait(&format!("start2 {http} false {KEY}"));
    assert!(a.fake.at("start2 insecure").is_none());
    let v = a.rt.block_on(a.handle.tasks()).unwrap();
    let said = serde_json::to_string(&v).unwrap();
    assert!(said.contains("암호화되지 않은 http 서버라"), "{said}");
    assert_eq!(
        (loads(&a), a.settings.get().insecure_server.as_str()),
        (0, "")
    );

    let Saved::Saved { view, .. } = a.save_insecure(http) else {
        panic!("저장 안 됨");
    };
    assert!(view.insecure_allowed);
    a.fake.wait("start3 insecure");
    a.fake.wait(&format!("{list} List {{ session: 3 }}"));
    assert_eq!(a.settings.get().insecure_server, http);

    // 다른 주소로 바꾸면 허용이 풀린다. 암호화된 주소는 켜 두어도 저장하지 않는다.
    a.save("http://other.example", "", false);
    a.fake
        .wait(&format!("start4 http://other.example false {KEY}"));
    assert!(a.fake.at("start4 insecure").is_none());
    a.save_insecure("https://a:1");
    a.fake.wait(&format!("start5 https://a:1 false {KEY}"));
    assert!(a.fake.at("start5 insecure").is_none());
    assert_eq!(a.settings.get().insecure_server, "");
}

/// 저장된 허용은 다시 켜도 듣는다.
#[test]
fn a_saved_permission_is_used_at_launch() {
    let a = App::new(&["/w"], Some(KEY), |_| {});
    {
        let mut s = a.settings.0.lock().unwrap();
        s.server = "http://omk.example".into();
        s.insecure_server = "http://omk.example".into();
    }
    a.handle.launch();
    a.fake.wait("start1 insecure");
    let v = a.rt.block_on(a.handle.settings()).unwrap();
    assert!(v.insecure_allowed);
}

#[test]
fn an_address_is_judged_while_it_is_typed() {
    for (typed, want) in [
        ("", ServerCheck::Ok),
        ("https://a.example", ServerCheck::Ok),
        ("http://localhost:1", ServerCheck::Ok),
        ("http://a.example", ServerCheck::Insecure),
        ("a.example", ServerCheck::Invalid),
        ("javascript:alert(1)", ServerCheck::Invalid),
    ] {
        assert_eq!(check_server(typed), want, "{typed}");
    }
}

#[test]
fn links_open_only_web_addresses() {
    let a = App::up();
    a.handle.pick(Pick::Web);
    a.fake.wait("open https://a:1/web");
    a.handle.notice_clicked(Click::Web(Some("t 1".into())));
    a.fake.wait("open https://a:1/web/agent-tasks?task=t+1");
    // 아직 저장하지 않은 주소의 키 발급 페이지.
    a.handle.open_api_access("http://c:3".into());
    a.fake.wait("open http://c:3/web/api-access");
    a.handle.open_api_access("http://evil".into());
    a.handle.pick(Pick::Web);
    std::thread::sleep(Duration::from_millis(200));
    assert!(!a.fake.all().iter().any(|l| l.contains("file:")));
}

#[test]
fn an_update_stops_the_hosts_before_it_replaces_the_app() {
    let a = App::up();
    a.fake.lock().update = Some(Choice::Update(block()));
    a.handle.pick(Pick::CheckUpdates);
    assert_eq!(a.title(), "새 버전 v0.9.0 이 있습니다 (현재 v0.8.0)");
    a.press(Button::Choice(0));
    a.fake.wait("exit");
    let order = [
        "fetch https://a:1 OpenMake-Code-0.9.0.dmg".to_owned(),
        "host1 Quit".to_owned(),
        format!("install /nowhere/u/x.dmg {KEY}"),
        "exit".to_owned(),
    ]
    .map(|s| a.fake.at(&s).unwrap());
    assert!(order.is_sorted(), "{:#?}", a.fake.all());
}

#[test]
fn a_replacement_that_does_not_start_keeps_the_app() {
    use std::io::ErrorKind;
    for (kind, why) in [
        (ErrorKind::PermissionDenied, "설치를 시작하지 못했습니다"),
        // 받은 뒤 바뀐 파일.
        (
            ErrorKind::InvalidData,
            "다운로드 무결성 검증 실패(sha256 불일치)",
        ),
    ] {
        let a = App::up();
        {
            let mut w = a.fake.lock();
            w.update = Some(Choice::Update(block()));
            w.install_fails = Some(kind);
        }
        a.handle.pick(Pick::CheckUpdates);
        a.fake.wait("dialog true");
        a.press(Button::Choice(0));
        a.fake.wait("host2 Connect(\"/w\")");
        assert!(a.fake.at("exit").is_none());
        let v = a.rt.block_on(a.handle.dialog()).unwrap();
        assert_eq!((v.title.as_str(), v.body.as_str()), ("업데이트 실패", why));
    }
}

#[test]
fn a_place_that_cannot_be_replaced_is_told_without_a_download() {
    let a = App::up();
    {
        let mut w = a.fake.lock();
        w.update = Some(Choice::Update(block()));
        w.place = Some(Place::ReadOnly);
    }
    a.handle.pick(Pick::CheckUpdates);
    a.fake.wait("dialog true");
    let v = a.rt.block_on(a.handle.dialog()).unwrap();
    assert_eq!(v.buttons.len(), 1);
    assert!(v.body.starts_with("이 위치에서는 앱을 교체할 수 없습니다"));
    // 메뉴는 할 수 없는 설치를 약속하지 않는다.
    assert_eq!(a.update_item(), "업데이트 확인…");
    assert!(!a.fake.all().iter().any(|l| l.starts_with("fetch")));
}

fn newer(version: &str) -> Choice {
    Choice::Update(UpdateBlock {
        version: version.into(),
        ..block()
    })
}

#[test]
fn an_open_app_asks_again_but_only_once_for_a_version() {
    let every = Duration::from_millis(100);
    let a = App::with(&[], Some(KEY), Hooks::default(), every, |w| {
        w.update = Some(newer("0.9.0"));
    });
    a.handle.launch();
    assert_eq!(a.title(), "새 버전 v0.9.0 이 있습니다 (현재 v0.8.0)");
    a.press(Button::Choice(1));
    // 다시 확인하지만 "나중에" 라고 답한 판을 또 묻지 않는다. 메뉴에는 남는다.
    let n = a.checks("https://a:1");
    a.until("거듭 확인", |a| a.checks("https://a:1") >= n + 3);
    assert_eq!(a.front(), None);
    assert_eq!(a.update_item(), "새 버전 v0.9.0 설치…");
    // 더 새 판은 묻는다.
    a.fake.lock().update = Some(newer("0.9.1"));
    a.until("새 판", |a| a.front().is_some());
    assert_eq!(a.title(), "새 버전 v0.9.1 이 있습니다 (현재 v0.8.0)");
    a.press(Button::Close);
    // 메뉴로 물으면 같은 판이어도 묻는다.
    a.handle.pick(Pick::CheckUpdates);
    a.until("메뉴로 물음", |a| a.front().is_some());
    a.press(Button::Close);
    // 게시를 거두면 메뉴에서도 사라진다.
    a.fake.lock().update = Some(Choice::Latest);
    a.until("메뉴", |a| a.update_item() == "업데이트 확인…");
}

/// 서명이 맞지 않는 새 판은 자동 확인에서 창 없이 메뉴에만 드러난다. 누르면 까닭을 말하고, 게시를 바로잡으면 사라진다.
#[test]
fn a_new_version_without_our_signature_shows_in_the_menu_only() {
    let every = Duration::from_millis(100);
    let a = App::with(&[], Some(KEY), Hooks::default(), every, |w| {
        w.update = Some(Choice::Refused("0.9.0".into()));
    });
    a.handle.launch();
    let refused = "새 버전 v0.9.0 의 서명을 확인하지 못함…";
    a.until("메뉴", |a| a.update_item() == refused);
    // 거듭 확인해도 창은 없다.
    let n = a.checks("https://a:1");
    a.until("거듭 확인", |a| a.checks("https://a:1") >= n + 3);
    assert_eq!(a.front(), None);
    assert_eq!(a.chat().update, None, "대화 창에서 권했다");
    a.handle.pick(Pick::CheckUpdates);
    a.until("답", |a| a.front().is_some());
    let v = a.rt.block_on(a.handle.dialog()).unwrap();
    assert_eq!(v.title, "업데이트 확인 실패");
    assert_eq!(v.body, "업데이트 서명이 없거나 올바르지 않습니다");
    a.press(Button::Close);
    // 닿지 못한 확인은 아는 것을 바꾸지 않는다.
    a.fake.lock().check_fails = Some(Text::key("update.network"));
    let n = a.checks("https://a:1");
    a.until("닿지 못함", |a| a.checks("https://a:1") >= n + 2);
    assert_eq!(a.update_item(), refused);
    {
        let mut w = a.fake.lock();
        w.check_fails = None;
        w.update = Some(Choice::Latest);
    }
    a.until("바로잡음", |a| a.update_item() == "업데이트 확인…");
    assert!(!a.fake.all().iter().any(|l| l.starts_with("fetch")));
}

#[test]
fn a_question_during_the_automatic_check_is_answered() {
    let (go, wait) = std::sync::mpsc::channel();
    let a = App::new(&[], Some(KEY), |w| {
        w.update = Some(Choice::Latest);
        w.check_wait = Some(wait);
    });
    a.handle.launch();
    a.fake.wait("check https://a:1");
    a.handle.pick(Pick::CheckUpdates);
    assert_eq!(a.front(), None);
    go.send(()).unwrap();
    a.until("답", |a| a.front().is_some());
    assert_eq!(a.title(), "최신 버전");
    assert_eq!(a.checks("https://a:1"), 1);
}

#[test]
fn a_download_is_told_until_it_ends() {
    let (go, wait) = std::sync::mpsc::channel();
    let a = App::up();
    {
        let mut w = a.fake.lock();
        w.update = Some(Choice::Update(block()));
        w.fetch_wait = Some(wait);
        w.fetch_fails = Some(Text::key("update.network"));
    }
    a.handle.pick(Pick::CheckUpdates);
    a.fake.wait("dialog true");
    a.press(Button::Choice(0));
    a.fake.wait("fetch https://a:1 OpenMake-Code-0.9.0.dmg");
    let told = Some("새 버전 v0.9.0 을 받고 있습니다".to_owned());
    assert_eq!(a.front(), told);
    assert_eq!(a.update_item(), "새 버전 v0.9.0 받는 중…");
    // 닫은 뒤 메뉴로 물으면 다시 알린다. 두 번 물어도 창은 하나다.
    a.press(Button::Choice(0));
    assert_eq!(a.front(), None);
    a.handle.pick(Pick::CheckUpdates);
    a.handle.pick(Pick::CheckUpdates);
    assert_eq!(a.front(), told);
    a.press(Button::Close);
    assert_eq!(a.front(), None);
    a.handle.pick(Pick::CheckUpdates);
    assert_eq!(a.front(), told);
    // 실패하면 그 안내를 거두고 받기의 실패로 알린다. 앱은 그대로 돌고 메뉴에서 다시 할 수 있다.
    go.send(()).unwrap();
    a.until("실패", |a| a.front() != told);
    let v = a.rt.block_on(a.handle.dialog()).unwrap();
    assert_eq!(v.title, "업데이트를 받지 못했습니다");
    assert_eq!(v.body, "서버에 연결하지 못했습니다");
    a.press(Button::Close);
    assert_eq!(a.front(), None);
    assert_eq!(a.update_item(), "새 버전 v0.9.0 설치…");
    let log = a.fake.all();
    assert!(a.fake.at("exit").is_none() && a.fake.at("host1 Quit").is_none());
    assert_eq!(log.iter().filter(|l| l.starts_with("fetch")).count(), 1);
}

#[test]
fn no_answer_at_the_default_address_leads_to_the_settings() {
    let network = Text::key("update.network");
    let ask = |server: &str, why: &Text| {
        let a = App::new(&[], Some(KEY), |w| w.check_fails = Some(why.clone()));
        a.settings.0.lock().unwrap().server = server.into();
        a.handle.launch();
        a.until("자동 확인", |a| {
            a.fake.all().iter().any(|l| l.starts_with("check"))
        });
        // 자동 확인의 실패는 조용하다.
        assert_eq!(a.front(), None);
        a.handle.pick(Pick::CheckUpdates);
        a.until("실패", |a| a.front().is_some());
        a
    };
    // 비워 둔 것도, 빈 칸으로 저장해 기본 주소가 적힌 것도 같다.
    for server in ["", "http://localhost:52416"] {
        let a = ask(server, &network);
        let v = a.rt.block_on(a.handle.dialog()).unwrap();
        assert_eq!(v.title, "업데이트 확인 실패");
        assert!(
            v.body
                .starts_with("서버 주소가 기본값(http://localhost:52416)이라"),
            "{}",
            v.body
        );
        a.press(Button::Choice(0));
        a.fake.wait("settings");
        // 둘째 단추와 Esc 는 닫기만 한다.
        for close in [Button::Choice(1), Button::Close] {
            a.handle.pick(Pick::CheckUpdates);
            a.until("다시 실패", |a| a.front().is_some());
            a.press(close);
            assert_eq!(a.front(), None);
        }
        let opened = a.fake.all().iter().filter(|l| *l == "settings").count();
        assert_eq!(opened, 1);
    }
    // 다른 까닭이거나 다른 서버면 까닭을 그대로 알린다.
    for (server, why) in [
        ("", Text::key("tasks.err.decode")),
        ("https://a:1", network.clone()),
    ] {
        let a = ask(server, &why);
        let v = a.rt.block_on(a.handle.dialog()).unwrap();
        assert_eq!(v.body, Strings::new(Lang::Ko).text(&why));
        assert_eq!(v.buttons.len(), 1);
    }
}

#[test]
fn a_new_server_is_asked_soon_and_the_old_answer_is_dropped() {
    let a = App::new(&[], Some(KEY), |w| w.update = Some(newer("0.9.0")));
    a.handle.launch();
    a.title();
    a.press(Button::Choice(1));
    assert_eq!(a.update_item(), "새 버전 v0.9.0 설치…");
    // 옛 서버에 묻는 사이에 서버를 바꾼다.
    let (go, wait) = std::sync::mpsc::channel();
    a.fake.lock().check_wait = Some(wait);
    a.handle.pick(Pick::CheckUpdates);
    a.until("두 번째 확인", |a| a.checks("https://a:1") == 2);
    a.fake.lock().update = Some(Choice::Latest);
    a.save("https://b:2", "", false);
    // 사용자의 물음에는 옛 서버를 기다리지 않고 새 서버의 답을 알린다.
    a.until("새 서버의 답", |a| a.front().is_some());
    assert_eq!(a.title(), "최신 버전");
    assert_eq!(a.checks("https://b:2"), 1);
    a.press(Button::Close);
    // 늦게 온 옛 서버의 새 판은 묻지도 메뉴에 남기지도 않는다.
    a.fake.lock().update = Some(newer("0.9.0"));
    go.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(a.front(), None);
    assert_eq!(a.update_item(), "업데이트 확인…");
    // 묻는 중이 아니어도 바꾸면 곧 묻는다.
    a.save("https://c:3", "", false);
    a.fake.wait("check https://c:3");
}

#[test]
fn a_new_server_takes_back_the_offer_and_the_download_of_the_old_one() {
    // 묻는 창.
    let a = App::up();
    a.fake.lock().update = Some(newer("0.9.0"));
    a.handle.pick(Pick::CheckUpdates);
    a.until("물음", |a| a.front().is_some());
    a.save("https://b:2", "", false);
    assert_eq!(a.front(), None);
    a.until("메뉴", |a| a.update_item() == "업데이트 확인…");

    // 받는 중. 다 받아도 설치하지 않고, 새 서버의 판은 다시 물어 받을 수 있다.
    let (go, wait) = std::sync::mpsc::channel();
    let a = App::up();
    {
        let mut w = a.fake.lock();
        w.update = Some(newer("0.9.0"));
        w.fetch_wait = Some(wait);
    }
    a.handle.pick(Pick::CheckUpdates);
    a.until("물음", |a| a.front().is_some());
    a.press(Button::Choice(0));
    a.until("받는 중", |a| a.update_item().ends_with("받는 중…"));
    a.save("https://b:2", "", false);
    assert_eq!(a.front(), None);
    a.until("메뉴", |a| a.update_item() == "업데이트 확인…");
    go.send(()).unwrap();
    a.handle.pick(Pick::CheckUpdates);
    a.until("새 서버의 물음", |a| a.front().is_some());
    assert_eq!(a.checks("https://b:2"), 1);
    assert!(!a.fake.all().iter().any(|l| l.starts_with("install")));
    a.press(Button::Choice(0));
    a.fake.wait("fetch https://b:2 OpenMake-Code-0.9.0.dmg");
    a.fake.wait("exit");
}

#[test]
fn a_new_server_while_the_hosts_stop_keeps_the_app_running() {
    let a = App::up();
    {
        let mut w = a.fake.lock();
        w.update = Some(newer("0.9.0"));
        w.stubborn = true;
    }
    a.handle.pick(Pick::CheckUpdates);
    a.until("물음", |a| a.front().is_some());
    a.press(Button::Choice(0));
    // 다 받아 호스트를 끄는 중이다.
    a.fake.wait("host1 Quit");
    a.save("https://b:2", "", false);
    a.fake.lock().stubborn = false;
    a.fake.emit(1, HostMsg::Exited(0));
    a.until("새 호스트", |a| {
        a.fake.all().iter().any(|l| l.contains(" https://b:2 "))
    });
    let log = a.fake.all();
    assert!(!log.iter().any(|l| l.starts_with("install") || l == "exit"));
}

#[test]
fn a_press_is_not_lost_to_a_check_that_is_due() {
    // 때가 된 자동 확인이 바퀴마다 있다.
    let a = App::with(&[], Some(KEY), Hooks::default(), Duration::ZERO, |w| {
        w.update = Some(newer("0.9.0"));
    });
    a.handle.launch();
    a.title();
    a.press(Button::Choice(0));
    a.fake.wait("fetch https://a:1 OpenMake-Code-0.9.0.dmg");
}

#[test]
fn a_confirm_does_not_wait_behind_the_download_notice() {
    let (go, wait) = std::sync::mpsc::channel();
    let a = App::up();
    {
        let mut w = a.fake.lock();
        w.update = Some(newer("0.9.0"));
        w.fetch_wait = Some(wait);
        w.fetch_fails = Some(Text::key("update.network"));
    }
    a.handle.pick(Pick::CheckUpdates);
    a.until("물음", |a| a.front().is_some());
    a.press(Button::Choice(0));
    let told = Some("새 버전 v0.9.0 을 받고 있습니다".to_owned());
    a.until("받는 중", |a| a.front() == told);
    // 안내를 눌러 닫지 않아도 확인이 바로 앞에 서고, 온 차례대로 묻는다.
    let drawn = |a: &App| a.fake.all().iter().filter(|l| *l == "dialog true").count();
    let before = drawn(&a);
    for (id, cmd) in [(7, "one"), (8, "two")] {
        let e = Event::confirm(id, cmd, Some("t"), "/w", "/w", true);
        a.fake.emit(1, HostMsg::Event(e));
    }
    let command = |a: &App| {
        let v = a.rt.block_on(a.handle.dialog());
        v.and_then(|v| v.command).map(|c| c.text)
    };
    a.until("첫 확인", |a| command(a).as_deref() == Some("one"));
    assert_eq!(drawn(&a), before + 1, "화면이 다시 그린다");
    a.press(Button::Run);
    a.fake.wait("host1 Confirm(7, Yes)");
    assert_eq!(command(&a).as_deref(), Some("two"));
    a.press(Button::Deny);
    a.fake.wait("host1 Confirm(8, No)");
    // 답하고 나면 안내가 다시 보이고, 다시 보인 때부터 0.5초는 누를 수 없다.
    let v = a.rt.block_on(a.handle.dialog()).unwrap();
    assert_eq!(Some(v.title), told);
    assert!(!a.rt.block_on(a.handle.answer(v.id, Button::Choice(0))));
    go.send(()).unwrap();
    a.until("실패", |a| a.front() != told);
}

#[test]
fn a_worker_that_dies_does_not_leave_the_update_busy() {
    let a = App::up();
    {
        let mut w = a.fake.lock();
        w.update = Some(newer("0.9.0"));
        w.update_panics = true;
    }
    a.handle.pick(Pick::CheckUpdates);
    a.until("확인 실패", |a| a.front().is_some());
    assert_eq!(a.title(), "업데이트 확인 실패");
    a.press(Button::Close);
    a.fake.lock().update_panics = false;
    a.handle.pick(Pick::CheckUpdates);
    a.until("물음", |a| a.front().is_some());
    a.fake.lock().update_panics = true;
    a.press(Button::Choice(0));
    let failed = Some("업데이트를 받지 못했습니다".to_owned());
    a.until("받기 실패", |a| a.front() == failed);
    assert_eq!(a.update_item(), "새 버전 v0.9.0 설치…");
}

#[test]
fn quitting_waits_for_the_host() {
    let a = App::up();
    a.fake.lock().stubborn = true;
    a.handle.quit();
    a.fake.wait("host1 Quit");
    std::thread::sleep(Duration::from_millis(200));
    assert!(a.fake.at("exit").is_none());
    a.fake.emit(1, HostMsg::Exited(0));
    a.fake.wait("exit");
    // 끝난 뒤의 물음은 답 없이 끝난다 — 막히지 않는다.
    assert_eq!(a.rt.block_on(a.handle.settings()), None);
}

#[test]
fn notices_and_the_task_window_follow_the_events() {
    let a = App::up();
    a.fake
        .emit(1, HostMsg::Event(Event::task_end(Some("t9"), "/w", false)));
    a.fake.wait("unnotify approval-t9");
    a.handle.tasks_visible(true);
    a.fake.wait("load https://a:1 List { session: 1 }");
    let v = a.rt.block_on(a.handle.tasks()).unwrap();
    assert!(v.selected.is_none());
    let before = a.fake.all().len();
    a.fake.emit(
        1,
        HostMsg::Event(Event::approval_pending("t9", "exec", "/w")),
    );
    a.fake.wait("notify approval-t9 에이전트 작업 — 승인 필요");
    let end = Instant::now() + Duration::from_secs(5);
    while !a.fake.all()[before..].iter().any(|l| l.starts_with("load")) {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 기다리는 쪽이 사라진 확인은 창을 거두고 다음 것을 보인다. 답은 보내지 않는다.
#[test]
fn a_question_nobody_waits_for_leaves_the_screen() {
    let a = App::up();
    for (id, command) in [(1, "ls"), (2, "pwd")] {
        let e = Event::confirm(id, command, Some("t"), "/w", "/w", true);
        a.fake.emit(1, HostMsg::Event(e));
    }
    let shown = || {
        let v = a.rt.block_on(a.handle.dialog());
        v.and_then(|v| v.command).map(|c| c.text)
    };
    a.until("첫 확인", |_| shown().as_deref() == Some("ls"));
    a.fake.emit(1, HostMsg::ConfirmWithdrawn(3));
    assert_eq!(shown().as_deref(), Some("ls"));
    a.fake.emit(1, HostMsg::ConfirmWithdrawn(1));
    a.until("다음 확인", |_| shown().as_deref() == Some("pwd"));
    a.fake.emit(1, HostMsg::ConfirmWithdrawn(2));
    a.until("창 없음", |_| shown().is_none());
    let sent = a.fake.all().iter().any(|l| l.contains("Confirm"));
    assert!(!sent, "{:?}", a.fake.all());
}

/// 허용한 명령이 만료·취소로 실행되지 않으면 CLI 와 같은 글로 알린다. 다음 확인 창은 그대로다.
#[test]
fn an_abandoned_command_is_told_in_the_same_words() {
    let a = App::up();
    let next = Event::confirm(1, "ls", None, "/w", "/w", true);
    a.fake.emit(1, HostMsg::Event(next));
    a.fake.emit(1, HostMsg::ExecAbandoned);
    a.fake.wait("notify exec-abandoned 명령 실행 확인");
    let v = a.rt.block_on(a.handle.dialog()).unwrap();
    assert_eq!(v.command.unwrap().text, "ls");
    let n = omk_app_core::notice::exec_abandoned();
    assert_eq!(
        Some(Strings::new(Lang::Ko).text(&n.body)),
        omk_bridge_core::request_guard::abandoned().error
    );
}

// ── 모델 연결 ──

/// 모델 하나를 주는 서버 하나와, 그 서버를 볼 연결 창이 열린 앱.
struct ConnectApp {
    app: App,
    dir: std::path::PathBuf,
    store: MemoryStore,
    url: String,
    seen: omk_fake_model::Seen,
    _server: tokio::runtime::Runtime,
}

impl Drop for ConnectApp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl ConnectApp {
    fn new(tag: &str) -> ConnectApp {
        ConnectApp::answering(tag, 1)
    }

    /// 모델 서버가 물음 `times` 번에 답한다. 한 번 붙어 볼 때 넷까지 묻는다(모델 목록, 컨텍스트 크기 셋).
    fn answering(tag: &str, times: usize) -> ConnectApp {
        let dir =
            std::env::temp_dir().join(format!("omk-app-connect-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let store = MemoryStore::default();
        let open = store.clone();
        let models = Models::new(
            dir.clone(),
            move |_| Some(ProviderKey::new(Box::new(open.clone()))),
            |_| None,
        );
        let server = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let list = serde_json::json!({"data": [{"id": "m1"}]});
        let replies = (0..times).map(|_| omk_fake_model::plain("200 OK", &list));
        let (url, seen) = server.block_on(omk_fake_model::serve(replies.collect()));
        let app = App::new(&[], Some(KEY), |w| w.models = Some(Arc::new(models)));
        app.handle.connect_visible(true);
        ConnectApp {
            app,
            dir,
            store,
            url: format!("{url}/v1"),
            seen,
            _server: server,
        }
    }

    fn view(&self) -> View {
        let a = &self.app;
        a.rt.block_on(a.handle.connect_view()).unwrap()
    }

    fn until(&self, what: &str, f: impl Fn(&View) -> bool) -> View {
        self.app.until(what, |_| f(&self.view()));
        self.view()
    }
}

/// 연결해 보기 → 키를 보낼 곳을 확인 → 저장. 화면이 받는 값과 파일에는 키가 없다.
#[test]
fn a_connection_is_tried_asked_and_saved() {
    let c = ConnectApp::new("saved");
    let key = "sk-synthetic-2";
    c.app.handle.connect_test(c.url.clone(), key, None);
    assert_eq!(c.app.title(), "키를 보낼까요?");
    assert_eq!(c.view().busy, Some("asking"));
    assert!(c.seen.lock().unwrap().is_empty());
    let a = &c.app;
    let seat = a.rt.block_on(a.handle.seat_new()).unwrap();
    let mut signals = a.rt.block_on(a.handle.watch(seat)).unwrap();
    c.app.press(Button::Choice(0));
    let v = c.until("붙어 봄", |v| v.tested.is_some());
    // 고른 연결은 다른 화면의 처음 화면에도 보인다.
    assert_eq!(a.signal(&mut signals), Some(vec![Part::Work]));
    assert!(c.seen.lock().unwrap()[0].0.contains(key));
    assert!(!serde_json::to_string(&v).unwrap().contains(key));
    c.app.handle.connect_save(SaveForm {
        model: "m1".into(),
        name: None,
        context_tokens: None,
    });
    let v = c.until("저장", |v| v.busy.is_none() && v.tested.is_none());
    assert_eq!((v.saved.len(), v.error), (1, None));
    assert_eq!(
        (v.saved[0].name.as_str(), v.saved[0].key),
        ("local", "stored")
    );
    // 연결 창을 닫고 대화 창을 열 때다.
    assert!(c.app.fake.at("connect_saved").is_some());
    let file = std::fs::read_to_string(c.dir.join("providers.json")).unwrap();
    assert!(!file.contains(key), "{file}");
    assert_eq!(c.store.value().unwrap().lines().nth(1), Some(key));
}

/// 연결이 없어 처음 화면을 보다가 저장하면, 고른 폴더에서 그 연결로 대화가 열린다. 열려 있는 대화가 있으면 버리지 않는다.
#[test]
fn a_saved_connection_opens_the_conversation() {
    let c = ConnectApp::answering("opens", 8);
    let (h, fake) = (&c.app.handle, &c.app.fake);
    h.launch();
    fake.lock().ready = Some(Ready::NoProvider);
    h.chat_folder("/c".into());
    fake.wait("show chat");
    assert_eq!(fake.at("show connect"), None);
    fake.lock().ready = None;
    let save = || {
        h.connect_test(c.url.clone(), "", None);
        c.until("붙어 봄", |v| v.tested.is_some());
        h.connect_save(SaveForm {
            model: "m1".into(),
            name: Some("again".into()),
            context_tokens: None,
        });
    };
    save();
    fake.wait("talk open /c p");
    c.app.until("대화를 보임", |_| {
        fake.all().iter().filter(|l| *l == "show chat").count() == 2
    });
    assert!(fake.at("connect_saved") < fake.at("talk open /c p"));
    // 열려 있는 대화가 있으면 그 대화를 보이고, 새 연결은 새 대화부터라고 알린다.
    let times = |what: &str| fake.all().iter().filter(|l| *l == what).count();
    save();
    assert_eq!(c.app.title(), "“again” 연결을 바꿀까요?");
    c.app.press(Button::Choice(0));
    c.app.until("다시 저장", |_| times("connect_saved") == 2);
    c.app.until("다시 보임", |_| times("show chat") == 3);
    assert_eq!(times("talk open /c p"), 1);
    // 고르기만 해도 알린다. 같은 말을 잇달아 하지 않는다.
    h.connect_use("again".into());
    c.until("고름", |v| v.busy.is_none());
    let v = c.app.rt.block_on(h.chat(0, None)).unwrap();
    assert!(
        matches!(&v.blocks[..], [Block::Note { line, .. }] if line.text.contains("새 세션")),
        "{:?}",
        v.blocks
    );
}

/// 연결 창에서 다른 연결을 고르기만 해도, 열려 있는 대화에 새 연결은 새 대화부터라고 알린다. 지우는 것은 알리지 않는다.
#[test]
fn choosing_a_connection_tells_the_open_conversation() {
    let c = ConnectApp::answering("chosen", 4);
    let (h, fake) = (&c.app.handle, &c.app.fake);
    h.launch();
    h.connect_test(c.url.clone(), "", None);
    c.until("붙어 봄", |v| v.tested.is_some());
    h.connect_save(SaveForm {
        model: "m1".into(),
        name: Some("one".into()),
        context_tokens: None,
    });
    c.until("저장", |v| v.saved.len() == 1);
    let notes = || {
        let v = c.app.rt.block_on(h.chat(0, None)).unwrap();
        v.blocks.len()
    };
    // 열린 대화가 없으면 알릴 곳이 없다.
    h.connect_use("one".into());
    c.until("고름", |v| v.busy.is_none());
    assert_eq!(notes(), 0);
    h.chat_folder("/c".into());
    fake.wait("talk open /c p");
    let shown = fake.all().iter().filter(|l| *l == "show chat").count();
    h.connect_use("one".into());
    c.app.until("알림", |_| notes() == 1);
    // 창을 앞으로 부르지는 않는다.
    assert_eq!(
        fake.all().iter().filter(|l| *l == "show chat").count(),
        shown
    );
}

/// 대화의 엔진도 연결 창과 같은 곳에서 키를 찾는다 — 허락한 주소로만 가고, 보관함은 한 번만 읽고, 읽지 못하면 키 없이 보내지 않는다.
#[test]
fn the_conversation_uses_the_same_keys_as_the_connection_window() {
    let c = ConnectApp::new("same-keys");
    let key = "sk-synthetic-9";
    let (h, fake) = (&c.app.handle, &c.app.fake);
    h.launch();
    h.connect_test(c.url.clone(), key, None);
    assert_eq!(c.app.title(), "키를 보낼까요?");
    c.app.press(Button::Choice(0));
    c.until("붙어 봄", |v| v.tested.is_some());
    h.connect_save(SaveForm {
        model: "m1".into(),
        name: None,
        context_tokens: None,
    });
    c.app
        .until("저장", |a| a.fake.at("connect_saved").is_some());
    h.chat_folder("/c".into());
    fake.wait("talk start");
    let find = fake.lock().find.clone().unwrap();
    let to = |url: &str| Provider {
        name: "local".into(),
        base_url: url.into(),
        key: KeySource::None,
        model: None,
        context_tokens: None,
        models: BTreeMap::new(),
        usage_in_stream: true,
    };
    let reads = c.store.lock().reads;
    assert_eq!(find(&to(&c.url)), Ok(Secret::new(key)));
    assert_eq!(find(&to(&c.url)), Ok(Secret::new(key)));
    assert_eq!(c.store.lock().reads, reads);
    let needed = Err("이 연결의 키를 앱에 넣으세요".to_owned());
    assert_eq!(find(&to("https://other.example/v1")), needed);
    let env = Provider {
        name: "work".into(),
        key: KeySource::Env("WORK_LLM_KEY".into()),
        ..to("https://work.example/v1")
    };
    assert_eq!(find(&env), needed);
}

#[test]
fn a_key_that_cannot_be_read_stops_the_question() {
    let c = ConnectApp::new("unread");
    c.store.lock().refuse_read = true;
    let (h, fake) = (&c.app.handle, &c.app.fake);
    h.launch();
    h.chat_folder("/c".into());
    fake.wait("talk start");
    let find = fake.lock().find.clone().unwrap();
    let p = Provider {
        name: "local".into(),
        base_url: c.url.clone(),
        key: KeySource::None,
        model: None,
        context_tokens: None,
        models: BTreeMap::new(),
        usage_in_stream: true,
    };
    let why = if cfg!(windows) {
        "자격 증명 관리자에서 이 연결의 키를 읽지 못했습니다"
    } else {
        "키체인에서 이 연결의 키를 읽지 못했습니다"
    };
    assert_eq!(find(&p), Err(why.to_owned()));
}

/// 거절하거나, 확인 창이 닫히거나, 연결 창을 닫으면 키는 나가지 않고 물음도 남지 않는다.
#[test]
fn a_key_stays_when_the_question_goes_away() {
    let c = ConnectApp::new("stays");
    let ask = || {
        c.app
            .handle
            .connect_test(c.url.clone(), "sk-synthetic-3", None);
        c.until("물음", |v| v.busy == Some("asking"));
        assert_eq!(c.app.front().as_deref(), Some("키를 보낼까요?"));
    };
    ask();
    c.app.press(Button::Choice(1));
    assert_eq!(c.view().busy, None);
    ask();
    c.app.handle.dialog_closed(None);
    assert_eq!(c.view().busy, None);
    ask();
    c.app.handle.connect_visible(false);
    assert_eq!((c.view().busy, c.app.front()), (None, None));
    assert!(c.seen.lock().unwrap().is_empty());
}

/// 묻는 동안 다른 주소를 고르면 앞의 물음은 사라지고, 그 키는 어디로도 가지 않는다.
#[test]
fn a_question_is_dropped_when_another_address_is_tried() {
    let c = ConnectApp::new("later");
    let h = &c.app.handle;
    h.connect_test("https://api.example.com/v1".into(), "sk-synthetic-4", None);
    c.until("물음", |v| v.busy == Some("asking"));
    h.connect_test(c.url.clone(), "", None);
    let v = c.until("붙어 봄", |v| v.tested.is_some());
    assert!(!v.tested.unwrap().has_key);
    assert_eq!(c.app.front(), None);
    let seen = c.seen.lock().unwrap();
    assert!(seen.iter().all(|(h, _)| !h.contains("authorization")));
}

#[test]
fn the_guide_opens_only_our_page() {
    let c = ConnectApp::new("guide");
    c.app.handle.connect_guide();
    c.app.until("설명서", |a| {
        a.fake.all().iter().any(|l| l.starts_with("open "))
    });
    let log = c.app.fake.all();
    let opened = log.iter().find(|l| l.starts_with("open ")).unwrap();
    let page = "open https://github.com/openmake/openmake_code/blob/main/crates/omk-cli/README.md#";
    assert!(opened.starts_with(page) && opened.is_ascii(), "{opened}");
    c.app.handle.chat_guide();
    let page = "open https://github.com/openmake/openmake_code/blob/main/README.md#";
    c.app.until("터미널용을 받는 법", |a| {
        let log = a.fake.all();
        log.iter().any(|l| l.starts_with(page) && l.is_ascii())
    });
}
