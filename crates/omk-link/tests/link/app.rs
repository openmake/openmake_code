//! 진짜 조율 스레드와 가짜 화면·가짜 엔진. 대화는 열려 있고, 엔진이 받은 답은 기록에 남는다.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use omk_agent::{ChangePolicy, Redactor, Tools};
use omk_app_core::agent::{self, FindKey, Msg, Talk};
use omk_app_core::chat::called::CalledNames;
use omk_app_core::chat::model::{Head, Link as Linked, Sandbox, State, Update};
use omk_app_core::chat::tools::Count;
use omk_app_core::chat::work::{Ended, Op};
use omk_app_core::connect::{Done, Job, Key, KeyState};
use omk_app_core::controller::{
    self, Backend, Handle, Hooks, Link, Migration, Part, Place, Ready, Setup, Shell,
};
use omk_app_core::dialog::{Answer, Ask, Button, Exec};
use omk_app_core::host::{HostMsg, Sink};
use omk_app_core::keys::testing::MemoryStore;
use omk_app_core::keys::{KeyCache, Secret};
use omk_app_core::l10n::{Lang, Strings, Text};
use omk_app_core::look::Look;
use omk_app_core::menu::Menu;
use omk_app_core::notice::Notice;
use omk_app_core::sessions as past;
use omk_app_core::settings::testing::MemorySettings;
use omk_app_core::staging::Staged;
use omk_app_core::tasks::{Load, Loaded};
use omk_app_core::update::{Choice, Feed, UpdateBlock};
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::ConfirmKind;
use omk_bridge_host::command::Command;
use omk_desk::early::{Early, From, Move};
use omk_desk::providers::{KeySource, Provider};
use omk_desk::undo_store::UndoStore;
use tokio::runtime::Runtime;

pub const SESSION: &str = "s-1";
/// 이 대화가 아는 비밀.
pub const SECRET: &str = "synthetic-talk-key";

#[derive(Default)]
struct World {
    log: Vec<String>,
    talk: Option<agent::Sink>,
    look: Option<Look>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<World>>);

impl Fake {
    fn with<T>(&self, f: impl FnOnce(&mut World) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn log(&self, s: String) {
        self.with(|w| w.log.push(s));
    }
}

impl Shell for Fake {
    fn menu(&self, _: Menu) {}
    fn dialog(&self, _: bool) {}
    fn show_settings(&self) {}
    fn settings_changed(&self) {}
    fn show_tasks(&self) {}
    fn tasks_changed(&self) {}
    fn show_chat(&self) {}
    fn changed(&self, _: &[Part]) {}
    fn show_connect(&self) {}
    fn raise_dialog(&self) {}
    fn connect_changed(&self) {}
    fn connect_saved(&self) {}
    fn request_notifications(&self) {}
    fn notify(&self, _: &Notice, _: String, _: String) {}
    fn remove_notice(&self, _: &str) {}
    fn open_url(&self, _: &str) {}
    fn open_folder(&self, _: &str) {}
    fn pick_folder(&self, _: String) {}
    fn pick_chat_folder(&self, _: String) {}
    fn trash(&self, _: &Path) {}
    fn exit(&self) {}
}

struct FakeHost(Sink);

impl Link for FakeHost {
    fn send(&self, c: Command) {
        if c == Command::Quit {
            (self.0)(HostMsg::Exited(0));
        }
    }
}

struct FakeTalk(Fake);

impl Talk for FakeTalk {
    fn open(&self, _: agent::Open) {
        self.0.log("open".into());
    }
    fn send(&self, text: String) {
        self.0.log(format!("send {text}"));
    }
    fn stop(&self) {
        self.0.log("stop".into());
    }
    fn answer(&self, id: u64, answer: Answer) {
        self.0.log(format!("answer {id} {answer:?}"));
    }
    fn undo(&self, _: bool) {}
    fn refresh(&self) {}
    fn look(&self) -> Option<Look> {
        self.0.with(|w| w.look.clone())
    }
}

impl Drop for FakeTalk {
    fn drop(&mut self) {
        if let Some(sink) = self.0.with(|w| w.talk.take()) {
            sink(Msg::Closed);
        }
    }
}

fn provider() -> Provider {
    Provider {
        name: "p".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        key: KeySource::None,
        model: None,
        context_tokens: None,
        models: BTreeMap::new(),
        usage_in_stream: true,
    }
}

impl Backend for Fake {
    fn handoff(&self) -> Option<Secret> {
        None
    }
    fn migrate(&self) -> Migration {
        Migration::Proceed {
            trash: None,
            key: None,
        }
    }
    fn start_host(
        &self,
        _: String,
        _: bool,
        _: bool,
        _: &Secret,
        sink: Sink,
    ) -> std::io::Result<Box<dyn Link>> {
        Ok(Box::new(FakeHost(sink)))
    }
    fn tasks(&self, _: &str, _: &Secret, _: &Load) -> Loaded {
        Loaded::List(Ok(vec![]))
    }
    fn chat_ready(&self, _: &str, _: &[String]) -> Ready {
        Ready::Go {
            provider: provider(),
            home: false,
            shared: false,
        }
    }
    fn chosen(&self) -> Option<Provider> {
        None
    }
    fn provider_key(&self, _: &Provider) -> Key {
        KeyState::None.into()
    }
    fn start_chat(
        &self,
        _: Strings,
        _: Arc<FindKey>,
        sink: agent::Sink,
    ) -> std::io::Result<Box<dyn Talk>> {
        self.with(|w| w.talk = Some(sink));
        Ok(Box::new(FakeTalk(self.clone())))
    }
    fn connect(&self, _: Job) -> Done {
        Done::Lost
    }
    fn held(&self) -> Vec<Secret> {
        vec![]
    }
    fn short(&self, folder: &str) -> String {
        folder.into()
    }
    fn sessions(&self, _: &str, _: &[String], _: Vec<Secret>, _: past::Job) -> past::Done {
        unreachable!("지난 대화를 묻지 않는다")
    }
    fn web_url(&self, server: &str) -> String {
        server.into()
    }
    fn check_update(&self, _: &Feed) -> Result<Choice, Text> {
        Ok(Choice::None)
    }
    fn fetch_update(&self, _: &Feed, _: &UpdateBlock) -> Result<Staged, Text> {
        unreachable!("새 판이 없다")
    }
    fn place(&self) -> Place {
        Place::Ready
    }
    fn install(&self, _: &Staged, _: Option<&Secret>, _: &Strings) -> std::io::Result<()> {
        unreachable!("새 판이 없다")
    }
}

/// 대화 `s-1` 이 열려 있는 앱.
pub struct App {
    fake: Fake,
    pub handle: Handle,
    /// 대화의 도구가 도는 곳.
    engine: Option<Runtime>,
}

/// 시험은 런타임 안에서 앱을 버린다.
impl Drop for App {
    fn drop(&mut self) {
        self.engine.take().unwrap().shutdown_background();
    }
}

fn look(on: &Runtime) -> Look {
    let core = BridgeCore::new(BridgeCoreOptions {
        folder: std::env::temp_dir().to_str().unwrap().to_owned(),
        fs_timeout_ms: 5000,
        on_task_end: None,
    });
    let tools = Tools::new(core.unwrap(), 5000, ChangePolicy::Allow);
    let hides = Redactor::new([SECRET.to_owned()]);
    let desk = omk_desk::desk::Look {
        tools: Arc::new(on.block_on(tools).unwrap().hiding(hides)),
        undo: Arc::new(Mutex::new(UndoStore::in_memory())),
        unused: Arc::new([]),
        subagents: false,
    };
    Look::new(desk, Strings::new(Lang::Ko), on.handle().clone())
}

pub fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

impl App {
    /// `rt` 밖에서 부른다.
    pub fn open(rt: &Runtime) -> App {
        let engine = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let fake = Fake::default();
        fake.with(|w| w.look = Some(look(&engine)));
        let settings = MemorySettings::default();
        settings.0.lock().unwrap().server = "https://a:1".into();
        let setup = Setup {
            settings: Box::new(settings),
            keys: KeyCache::new(Box::new(MemoryStore::with("omk_live_secret"))),
            strings: Strings::new(Lang::Ko),
            version: "0.8.0".into(),
            hooks: Hooks::default(),
            update_delay: Duration::from_secs(3600),
            update_every: Duration::from_secs(3600),
        };
        let (handle, _) = controller::start(setup, fake.clone(), fake.clone()).unwrap();
        handle.launch();
        handle.chat_folder("/c".into());
        until("대화가 시작되지 않는다", || {
            fake.with(|w| w.log.contains(&"open".into()))
        });
        let app = App {
            fake,
            handle,
            engine: Some(engine),
        };
        app.talk(Msg::Opened(Head {
            folder: "/c".into(),
            name: "c".into(),
            short: "/c".into(),
            branch: None,
            sandbox: Sandbox::On,
            tools: Count::default(),
            provider: "p".into(),
            host: "local".into(),
            link: Linked::Ok,
            model: "m".into(),
            context: 100,
            lines: vec![],
            id: Some(SESSION.into()),
            called: CalledNames::default(),
        }));
        let state = || rt.block_on(app.handle.chat(0, None)).unwrap().state;
        until("대화가 열리지 않는다", || state() == State::Idle);
        let sent = rt.block_on(app.handle.chat_send("고쳐 줘".into(), None));
        assert!(sent.unwrap().accepted);
        app
    }

    /// 엔진의 말.
    pub fn talk(&self, m: Msg) {
        self.fake.with(|w| w.talk.as_ref().unwrap()(m));
    }

    /// 어디서나 답할 수 있는 물음 — 가둔 명령.
    pub fn runs(&self, id: u64, command: &str) {
        self.talk(Msg::Ask {
            id,
            subagent: None,
            ask: Ask::Exec(Exec {
                command: command.into(),
                task_id: None,
                base: "/c".into(),
                sandbox: true,
                kind: ConfirmKind::Exec,
                long: false,
                skill: None,
            }),
        });
    }

    /// 책상에서만 답하는 물음.
    pub fn moves(&self, id: u64) {
        self.talk(Msg::Ask {
            id,
            subagent: None,
            ask: Ask::Early(Early::Move(Move {
                from: From::OpenMake,
                to: "https://m.example".into(),
            })),
        });
    }

    pub fn writes(&self, text: &str) {
        self.talk(Msg::Update(Update::Text(text.into())));
    }

    /// 명령 하나가 돌고 실패했다.
    pub fn ran(&self, call: u64, code: Option<i32>) {
        self.talk(Msg::Update(Update::ToolStart {
            call,
            op: Op::Cmd,
            name: "run".into(),
            shown: "ls".into(),
            whole: "ls".into(),
            since: 0,
        }));
        let end = Ended {
            code,
            ..Ended::default()
        };
        self.talk(Msg::Update(Update::ToolEnd { call, end }));
    }

    /// 대화의 도구가 사라져 무엇을 가릴지 모른다.
    pub fn forgets_what_to_hide(&self) {
        self.fake.with(|w| w.look = None);
    }

    pub fn withdraw(&self, id: u64) {
        self.talk(Msg::Withdrawn(id));
    }

    /// 책상에서 맨 앞의 물음에 답한다.
    pub async fn press(&self, b: Button) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            // 뜬 지 얼마 안 된 창은 답을 받지 않는다.
            let Some(view) = self.handle.dialog().await else {
                return false;
            };
            if self.handle.answer(view.id, b).await {
                return true;
            }
            assert!(Instant::now() < end, "책상의 답을 받지 않는다");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// 엔진이 받은 답과 멈춤, 차례대로.
    pub async fn did(&self) -> Vec<String> {
        // 앞서 보낸 것을 모두 처리한 뒤의 값이다.
        self.handle.chat(0, None).await.unwrap();
        let all = self.fake.with(|w| w.log.clone());
        all.into_iter()
            .filter(|l| l.starts_with("answer") || l == "stop")
            .collect()
    }
}
