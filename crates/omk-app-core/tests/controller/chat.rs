//! 이 PC 의 대화 — 메뉴에서 답까지, 알림, 멈추기, 종료와 업데이트의 차례. 엔진은 가짜다.

use std::sync::mpsc::{Receiver, channel};
use std::task::Poll;

use omk_agent::{ChangePolicy, Finish, Redactor, Tools, Whole};
use omk_app_core::agent::{End, Msg};
use omk_app_core::chat::called::{CalledName, CalledNames};
use omk_app_core::chat::model::{
    Action, Block, ChangeKind, Finished, Head, Link, Said, Sandbox, State, Update,
};
use omk_app_core::chat::tools::Count;
use omk_app_core::chat::work::{Detail, Op};
use omk_app_core::controller::{AwayLine, AwayView, Ready, Sent};
use omk_app_core::dialog::{Ask, Asks, Exec, Reach, Seat};
use omk_app_core::notice::chat_end;
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::ConfirmKind;
use omk_desk::early::{Early, From, Move};
use omk_desk::sessions::Store;
use omk_desk::undo_store::UndoStore;
use omk_fake_model::{delta, plain, says, serve, sse};
use serde_json::{Value, json};

use super::*;

const END: &str = "notify chat-end 세션의 일이 끝났습니다";
const CRASH: &str = "notify chat-end 세션이 오류로 멈췄습니다";
const ASKS: &str = "notify chat-asks 확인이 필요합니다";

pub(super) const READY: &str = "새 버전 v0.9.0 을 받았습니다";

impl App {
    /// 엔진처럼 보낸 글을 센다. 끝의 `said` 는 거기에 더할 것 — 가는 길에 잃은 글이다.
    pub(super) fn talk(&self, mut m: Msg) {
        let mut w = self.fake.lock();
        match &mut m {
            Msg::Update(Update::Text(t)) => w.said += t.len(),
            Msg::Done { said, .. } => *said += std::mem::take(&mut w.said),
            Msg::Closed => w.said = 0,
            _ => {}
        }
        w.talk.as_ref().unwrap()(m);
    }

    /// 조율 스레드가 앞서 보낸 것을 모두 처리한 뒤의 값.
    pub(super) fn chat(&self) -> omk_app_core::chat::model::View {
        self.rt.block_on(self.handle.chat(0, None)).unwrap()
    }

    /// 화면이 받는 꼴 그대로의 `setup`. 자리가 없으면 `Null`.
    fn setup(&self) -> Value {
        serde_json::to_value(self.chat()).unwrap()["setup"].take()
    }

    fn picks_folder(&self) -> bool {
        self.chat();
        let all = self.fake.all();
        all.iter().any(|l| l.starts_with("pick chat folder"))
    }

    pub(super) fn say(&self, text: &str) -> Option<String> {
        self.rt
            .block_on(self.handle.chat_send(text.into(), None))
            .unwrap()
            .text
    }

    fn count(&self, what: &str) -> usize {
        self.chat();
        self.fake.all().iter().filter(|l| *l == what).count()
    }

    /// 폴더 `/c` 에 열려 있고 쉬는 대화.
    fn chatting(edit: impl FnOnce(&mut World)) -> App {
        let a = App::new(&["/w"], Some(KEY), edit);
        a.handle.launch();
        a.fake.wait("host1 Connect(\"/w\")");
        a.handle.chat_folder("/c".into());
        a.fake.wait("show chat");
        a.talk(Msg::Opened(head()));
        assert_eq!(a.chat().state, State::Idle);
        a
    }

    /// 메뉴에 있는 대화의 항목.
    fn chat_items(&self) -> (String, Vec<Pick>) {
        self.chat();
        let w = self.fake.lock();
        let items = w.menu.iter().flat_map(|m| &m.items);
        let mut found = items.filter_map(|i| match i {
            Item::Button(t, Pick::Chat) => Some((t.clone(), vec![Pick::Chat])),
            Item::Submenu(t, sub) if t.contains("세션") => {
                let picks = sub.iter().filter_map(|i| match i {
                    Item::Button(_, p) => Some(p.clone()),
                    _ => None,
                });
                Some((t.clone(), picks.collect()))
            }
            _ => None,
        });
        let one = found.next().unwrap();
        assert_eq!(found.next(), None);
        one
    }
}

pub(super) fn head() -> Head {
    Head {
        folder: "/c".into(),
        name: "c".into(),
        short: "/c".into(),
        branch: None,
        sandbox: Sandbox::On,
        tools: Count::default(),
        provider: "p".into(),
        host: "local".into(),
        link: Link::Ok,
        model: "m".into(),
        context: 100,
        lines: vec!["엔진의 줄".into()],
        id: None,
        called: CalledNames::default(),
    }
}

fn called_name(name: &str, kind: &'static str) -> CalledName {
    CalledName {
        name: name.into(),
        description: "설명".into(),
        from: "mine",
        kind,
        read_only: false,
        direct: false,
    }
}

pub(super) fn done(end: End) -> Msg {
    Msg::Done {
        end,
        ran_command: false,
        whole: Whole::Yes,
        said: 0,
    }
}

pub fn asks(id: u64) -> Msg {
    Msg::Ask {
        id,
        subagent: None,
        ask: Ask::Early(Early::Move(Move {
            from: From::OpenMake,
            to: "https://m.example".into(),
        })),
    }
}

#[test]
fn from_the_menu_to_an_answer() {
    let a = App::new(&["/w"], Some(KEY), |_| {});
    // 이전이 끝나기 전에 고른 것은 끝난 뒤에 연다.
    a.handle.pick(Pick::Chat);
    assert_eq!(a.fake.at("show chat"), None);
    a.handle.launch();
    // 창을 여는 길은 다른 창을 띄우지 않는다. 폴더 고르기는 사람이 누른 때만 뜬다.
    a.fake.wait("show chat");
    assert!(!a.picks_folder());
    a.handle.chat_pick_folder();
    a.fake.wait(
        "pick chat folder 세션을 열 폴더 선택 — 이 PC의 세션은 이 폴더와 하위 폴더의 파일을 읽고 고칩니다",
    );

    a.handle.chat_folder("/c".into());
    a.fake.wait("talk open /c p");
    a.until("대화 창", |a| a.count("show chat") == 2);
    assert_eq!(a.settings.get().chat_folder, "/c");
    assert_eq!(a.settings.get().folders, ["/w"]);
    assert_eq!(a.chat().state, State::Opening);
    assert!(a.say("먼저").is_some());
    a.talk(Msg::Opened(head()));
    let v = a.chat();
    assert_eq!(v.state, State::Idle);
    assert_eq!(v.head.unwrap().lines, ["엔진의 줄".into()]);

    assert_eq!(a.say("고쳐 줘"), None);
    a.fake.wait("talk send 고쳐 줘");
    a.talk(Msg::Update(Update::Text("보겠습니다".into())));
    a.talk(asks(7));
    a.fake.wait("dialog true");
    assert_eq!(a.chat().state, State::Asking);
    a.press(Button::Run);
    a.fake.wait("talk answer 7 Yes");
    assert_eq!(a.chat().state, State::Running);
    a.talk(done(End::Finished));
    let v = a.chat();
    assert_eq!(v.state, State::Idle);
    assert!(matches!(&v.blocks[0], Block::Question { text, .. } if text == "고쳐 줘"));
    assert!(a.rt.block_on(a.handle.chat_more(v.from + 1, None)).unwrap() == v.blocks[..1]);

    // 열려 있으면 메뉴는 그 창을 보일 뿐이다.
    a.handle.pick(Pick::Chat);
    assert_eq!(a.count("show chat"), 3);
    assert_eq!(a.count("ready /c"), 1);
    // 새 대화는 같은 폴더에서 같은 엔진으로 연다.
    a.handle.chat_new();
    a.until("새 대화", |a| a.count("talk open /c p") == 2);
    assert_eq!(a.count("talk start"), 1);
    assert!(a.chat().blocks.is_empty());
}

#[test]
fn what_is_missing_is_shown_in_the_chat_window() {
    let a = App::new(&["/w"], Some(KEY), |w| w.ready = Some(Ready::NoProvider));
    a.settings.0.lock().unwrap().chat_folder = "/old".into();
    a.handle.launch();
    a.fake.wait("host1 Connect(\"/w\")");
    a.handle.chat_folder("/c".into());
    a.fake.wait("show chat");
    assert_eq!(a.fake.at("show connect"), None);
    // 고른 폴더는 남는다 — 연결을 만든 뒤 다시 고르지 않는다.
    assert_eq!(a.settings.get().chat_folder, "/c");

    a.fake.lock().ready = Some(Ready::Private);
    a.handle.chat_folder("/c/.git".into());
    assert_eq!(a.title(), "세션 폴더");
    assert_eq!(a.settings.get().chat_folder, "/c");

    // 지난번 폴더가 없어졌으면 고르지 않은 것으로 보인다.
    assert_eq!(a.setup()["name"], "c");
    a.fake.lock().ready = Some(Ready::NoFolder);
    a.handle.pick(Pick::Chat);
    a.until("대화 창", |a| a.count("show chat") == 2);
    assert!(a.setup()["name"].is_null() && a.setup()["short"].is_null());
    assert!(!a.picks_folder());
    assert_eq!(a.count("ready /c"), 2);
    // 사람이 새 대화를 누르면 모자란 것을 고르는 창을 바로 띄운다.
    a.handle.chat_new();
    a.until("폴더 고르기", App::picks_folder);
    a.fake.lock().ready = Some(Ready::NoProvider);
    a.handle.chat_new();
    a.fake.wait("show connect");
    assert_eq!(a.setup()["name"], "c");
    assert_eq!(a.count("talk start"), 0);
    assert_eq!(a.count("show chat"), 2);
}

/// 창을 열면 골라 둔 것만 말하고 다른 창을 띄우지 않는다. 둘 다 있으면 바로 연다.
#[test]
fn the_first_screen_tells_what_is_chosen() {
    let provider = |base_url: &str, model: Option<&str>| Provider {
        name: "p".into(),
        base_url: base_url.into(),
        key: KeySource::None,
        model: model.map(str::to_owned),
        context_tokens: None,
        models: BTreeMap::new(),
        usage_in_stream: true,
    };
    let here = provider("http://127.0.0.1:1/v1", Some("m1"));
    let away = provider("https://m.example.com/v1", None);
    let none = Value::Null;
    let (c, short) = (json!("c"), json!("짧은 /c"));
    for (chosen, folder, want) in [
        (None, "", [&none, &none, &none, &none]),
        (
            Some(&here),
            "",
            [&json!("m1"), &json!("local"), &none, &none],
        ),
        (
            Some(&away),
            "",
            [&none, &json!("m.example.com"), &none, &none],
        ),
        (None, "/c", [&none, &none, &c, &short]),
    ] {
        let a = App::new(&["/w"], Some(KEY), |w| {
            w.chosen = chosen.cloned();
            w.ready = Some(Ready::NoProvider);
            w.last_folder = folder.into();
        });
        a.handle.launch();
        a.handle.pick(Pick::Chat);
        a.fake.wait("show chat");
        let got = a.setup();
        let got = ["model", "host", "name", "short"].map(|k| &got[k]);
        assert_eq!(got, want, "{chosen:?} {folder}");
        assert!(!a.picks_folder());
        assert_eq!(a.fake.at("show connect"), None);
        assert_eq!(a.count("talk start"), 0);
    }
    // 여는 중에도 지금 값이다. 열리면 머리가 말하므로 없다.
    let a = App::new(&["/w"], Some(KEY), |w| w.chosen = Some(here.clone()));
    a.handle.launch();
    a.handle.chat_folder("/c".into());
    a.fake.wait("talk open /c p");
    assert_eq!(a.chat().state, State::Opening);
    assert_eq!(
        (&a.setup()["model"], &a.setup()["name"]),
        (&json!("m1"), &c)
    );
    a.fake.lock().chosen = Some(away);
    assert_eq!(a.setup()["host"], "m.example.com");
    // 머리와 같은 규칙이다 — 이름이 `local` 인 서버는 이 PC 가 아니다.
    a.fake.lock().chosen = Some(provider("https://local/v1", None));
    assert_eq!(a.setup()["host"], "local.");
    a.talk(Msg::Opened(head()));
    assert!(a.setup().is_null());
}

#[test]
fn a_folder_that_is_also_served_is_told() {
    let a = App::up();
    a.handle.chat_folder("/w".into());
    a.fake.wait("talk open /w p");
    a.talk(Msg::Opened(head()));
    let lines = a.chat().head.unwrap().lines;
    assert_eq!(lines.len(), 2);
    assert!(lines[1].text.contains("웹의 작업"), "{lines:?}");
}

#[test]
fn an_engine_that_does_not_start_or_dies_is_told() {
    let a = App::new(&[], None, |w| w.talk_fails = true);
    a.handle.launch();
    a.handle.chat_folder("/c".into());
    a.fake.wait("show chat");
    let error = |a: &App| match a.chat().blocks.last() {
        Some(Block::Error {
            line,
            action: Some(Action::New),
            ..
        }) => line.text.clone(),
        b => panic!("{b:?}"),
    };
    assert_eq!(a.chat().state, State::None);
    assert!(error(&a).contains("새 세션을 여세요"));
    // 까닭이 남아 있는 창을 보인다. 다시 여는 것은 창에서 한다.
    a.handle.pick(Pick::Chat);
    assert_eq!(a.count("ready /c"), 1);

    a.fake.lock().talk_fails = false;
    a.handle.chat_new();
    a.fake.wait("talk open /c p");
    a.talk(Msg::Opened(head()));
    assert_eq!(a.say("해 줘"), None);
    a.talk(asks(1));
    a.fake.wait("dialog true");
    a.talk(Msg::Closed);
    assert_eq!(a.chat().state, State::None);
    assert!(error(&a).contains("새 세션을 여세요"));
    assert_eq!(a.front(), None);
    assert_eq!(a.count(CRASH), 1);
    // 다음 대화는 새 엔진이 연다.
    a.handle.chat_new();
    a.until("새 엔진", |a| a.count("talk start") == 3);
}

#[test]
fn the_end_is_noticed_only_when_nobody_is_looking() {
    let a = App::chatting(|_| {});
    let ends = |end| {
        assert_eq!(a.say("해 줘"), None);
        a.talk(done(end));
        (a.count(END), a.count(CRASH))
    };
    a.handle.focused(true);
    assert_eq!(ends(End::Finished), (1, 0));
    a.handle.chat_visible(true);
    a.fake.wait("unnotify chat-end");
    assert_eq!(ends(End::Finished), (1, 0));
    assert_eq!(ends(End::Failed), (1, 0));
    a.handle.focused(false);
    assert_eq!(ends(End::Failed), (1, 1));
    // 스스로 멈춘 것과 앱이 거절한 것은 알리지 않는다.
    assert_eq!(ends(End::Stopped), (1, 1));
    assert_eq!(ends(End::Refused), (1, 1));
    assert_eq!(a.chat().ended, Some(Finished::Refused));
    // 그 뒤의 진짜 오류는 알린다.
    assert_eq!(ends(End::Failed), (1, 2));
    a.handle.focused(true);
    a.handle.chat_visible(false);
    assert_eq!(ends(End::Finished), (2, 2));

    let shown = a.count("show chat");
    a.handle.notice_clicked(chat_end(true).click);
    assert_eq!(a.count("show chat"), shown + 1);
    assert_eq!(a.count("raise dialog"), 0);
}

#[test]
fn a_question_is_noticed_when_the_app_is_behind() {
    let a = App::chatting(|_| {});
    assert_eq!(a.say("해 줘"), None);
    a.handle.focused(true);
    a.talk(asks(1));
    assert_eq!(a.count(ASKS), 0);
    a.fake.wait("talk refresh");
    a.handle.focused(false);
    a.talk(asks(2));
    a.talk(asks(3));
    assert_eq!(a.count(ASKS), 1);
    a.handle.notice_clicked(Click::Chat);
    assert_eq!(a.count("raise dialog"), 1);

    a.talk(Msg::Withdrawn(2));
    a.press(Button::Deny);
    a.fake.wait("talk answer 1 No");
    assert_eq!(a.count("unnotify chat-asks"), 0);
    a.press(Button::Deny);
    a.fake.wait("unnotify chat-asks");
}

#[test]
fn a_running_chat_is_stopped_from_the_menu() {
    let a = App::chatting(|_| {});
    assert_eq!(
        a.chat_items(),
        ("OpenMake Code 열기 (미리 보기)…".into(), vec![Pick::Chat])
    );
    assert_eq!(a.say("해 줘"), None);
    a.talk(asks(1));
    a.fake.wait("dialog true");
    let running = ("세션 — 도는 중".into(), vec![Pick::Chat, Pick::ChatStop]);
    assert_eq!(a.chat_items(), running);

    // 도는 동안에는 다른 대화를 열지 않는다.
    a.handle.chat_new();
    a.handle.chat_folder("/d".into());
    a.handle.pick(Pick::ChatStop);
    a.fake.wait("talk stop");
    assert_eq!(a.chat().state, State::Stopping);
    assert_eq!(a.front(), None);
    // 멈추는 사이에 온 물음에는 거부로 답한다.
    a.talk(asks(2));
    a.fake.wait("talk answer 2 No");
    assert_eq!(a.front(), None);
    a.talk(done(End::Stopped));
    assert_eq!(a.chat_items().1, [Pick::Chat]);
    assert_eq!(a.count("talk open /c p"), 1);
    assert_eq!(a.count("ready /d"), 0);
    assert_eq!(a.settings.get().chat_folder, "/c");
}

#[test]
fn what_is_not_sent_says_why() {
    let a = App::chatting(|_| {});
    assert!(a.say(" /undo 지금").unwrap().contains("단추"));
    assert!(a.say(&"가".repeat(400_000)).unwrap().contains("깁니다"));
    assert!(a.say("  \n").is_some());
    assert_eq!(a.chat().state, State::Idle);
    // 경로로 시작하는 말은 명령이 아니다.
    assert_eq!(a.say("/etc/hosts 를 설명해 줘"), None);
    assert!(a.say("하나 더").is_some());
    let sent = a.fake.all();
    assert_eq!(
        sent.iter().filter(|l| l.starts_with("talk send")).count(),
        1
    );
}

/// 목록을 알면 모르는 이름은 엔진에 가지 않고 까닭을 말한다. 아는 이름과 경로는 간다.
/// 내장 이름은 목록과 상관없이 지금처럼 막는다.
#[test]
fn unknown_called_names_are_not_sent() {
    let a = App::new(&["/w"], Some(KEY), |_| {});
    a.handle.launch();
    a.fake.wait("host1 Connect(\"/w\")");
    a.handle.chat_folder("/c".into());
    a.fake.wait("show chat");
    a.talk(Msg::Opened(Head {
        called: CalledNames {
            list: [
                called_name("review", "command"),
                called_name("deep", "skill"),
            ]
            .into(),
            hidden: false,
        },
        ..head()
    }));
    assert_eq!(a.chat().state, State::Idle);

    let why = a.say("/없음 지금").unwrap();
    assert!(why.contains("/없음") && why.contains("/tmp/"), "{why}");
    assert_eq!(a.chat().state, State::Idle);
    assert!(a.say(" /undo 지금").unwrap().contains("단추"));
    let sent = a.fake.all();
    assert_eq!(
        sent.iter().filter(|l| l.starts_with("talk send")).count(),
        0,
        "{sent:?}"
    );

    for text in ["/review src/", "/deep 자료", "/etc/hosts 를 설명해 줘"] {
        assert_eq!(a.say(text), None, "{text}");
        a.fake.wait(&format!("talk send {text}"));
        a.talk(done(End::Finished));
        assert_eq!(a.chat().state, State::Idle);
    }

    // 목록에 싣지 못한 이름이 있으면 여기서 막지 않는다 — 엔진이 가른다.
    a.handle.chat_new();
    a.until("새 세션", |a| a.chat().state == State::Opening);
    a.talk(Msg::Opened(Head {
        called: CalledNames {
            hidden: true,
            ..CalledNames::default()
        },
        ..head()
    }));
    assert_eq!(a.say("/없음"), None);
    a.fake.wait("talk send /없음");
}

#[test]
fn the_chat_and_a_task_ask_one_after_the_other() {
    let a = App::chatting(|_| {});
    a.fake.emit(1, HostMsg::Event(Event::connected("/w")));
    assert_eq!(a.say("해 줘"), None);
    a.fake.emit(
        1,
        HostMsg::Event(Event::confirm(5, "ls", Some("t"), "/w", "/w", true)),
    );
    a.fake.wait("dialog true");
    a.talk(asks(5));
    a.chat();
    a.press(Button::Deny);
    a.fake.wait("host1 Confirm(5, No)");
    assert_eq!(a.count("talk answer 5 No"), 0);
    a.press(Button::Run);
    a.fake.wait("talk answer 5 Yes");
    assert_eq!(a.front(), None);
}

#[test]
fn quitting_waits_for_the_chat() {
    let a = App::chatting(|w| w.stubborn_talk = true);
    assert_eq!(a.say("해 줘"), None);
    a.talk(asks(1));
    a.fake.wait("dialog true");
    a.handle.quit();
    a.fake.wait("talk dropped");
    a.fake.wait("host1 Quit");
    // 정리하는 동안에는 열지 않는다.
    a.handle.chat_folder("/d".into());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(a.count("ready /d"), 0);
    assert!(a.fake.at("exit").is_none());
    a.talk(Msg::Closed);
    a.fake.wait("exit");
    assert_eq!(a.fake.at(CRASH), None);
    assert!(a.fake.at("talk dropped") < a.fake.at("exit"));
}

#[test]
fn an_update_replaces_the_app_after_the_chat_ends() {
    let a = App::chatting(|w| {
        w.stubborn_talk = true;
        w.update = Some(Choice::Update(block()));
        w.install_fails = Some(std::io::ErrorKind::NotFound);
    });
    a.handle.pick(Pick::CheckUpdates);
    assert!(a.title().contains("v0.9.0"));
    a.press(Button::Choice(0));
    a.until("받은 뒤의 물음", |a| {
        a.front().as_deref() == Some(READY)
    });
    a.press(Button::Choice(0));
    a.fake.wait("talk dropped");
    // 끝내는 동안 보낸 말은 받지 않는다 — 받으면 답 없이 사라진다.
    assert!(a.say("하나 더").is_some());
    let undo = a.rt.block_on(a.handle.chat_undo(false, None)).unwrap();
    assert!(!undo.accepted && undo.text.is_some());
    std::thread::sleep(Duration::from_millis(200));
    let installs = |a: &App| a.fake.all().iter().any(|l| l.starts_with("install"));
    assert!(!installs(&a));
    a.talk(Msg::Closed);
    a.until("바꿔 넣기", installs);
    // 바꾸지 못해 앱을 계속 쓴다 — 대화도 다시 열 수 있다.
    a.until("되살림", |a| {
        a.fake.at("host2 Connect(\"/w\")").is_some()
    });
    a.handle.chat_new();
    a.until("새 대화", |a| a.count("talk start") == 2);
}

/// 받는 사이에 시작한 대화도 말없이 끊지 않는다. 미루면 받아 둔 것을 메뉴에서 다시 묻는다.
#[test]
fn a_downloaded_update_asks_before_it_ends_the_chat() {
    let (go, wait) = std::sync::mpsc::channel();
    let a = App::chatting(|w| {
        w.update = Some(Choice::Update(block()));
        w.fetch_wait = Some(wait);
    });
    a.handle.pick(Pick::CheckUpdates);
    a.title();
    a.press(Button::Choice(0));
    a.fake.wait("fetch https://a:1 OpenMake-Code-0.9.0.dmg");
    assert_eq!(a.say("고쳐 줘"), None);
    a.talk(asks(1));
    go.send(()).unwrap();
    // 받는 중이라는 안내는 거두고, 먼저 온 대화의 물음이 앞에 있다.
    a.until("받음", |a| a.update_item() == "새 버전 v0.9.0 설치…");
    a.press(Button::Run);
    a.fake.wait("talk answer 1 Yes");
    assert_eq!(a.front().as_deref(), Some(READY));
    a.handle.pick(Pick::CheckUpdates);
    assert_eq!(a.chat().state, State::Running);
    a.press(Button::Choice(1));
    assert_eq!(a.front(), None, "같은 물음이 둘이다");
    a.talk(done(End::Finished));
    assert_eq!(a.chat().state, State::Idle);
    assert_eq!(a.count("talk dropped") + a.count("host1 Quit"), 0);

    a.handle.pick(Pick::CheckUpdates);
    a.until("다시 물음", |a| a.front().as_deref() == Some(READY));
    a.press(Button::Choice(0));
    a.fake.wait("exit");
    let all = a.fake.all();
    assert_eq!(all.iter().filter(|l| l.starts_with("fetch")).count(), 1);
    let order = ["talk dropped", "host1 Quit", "exit"].map(|s| a.fake.at(s).unwrap());
    assert!(order[0] < order[2] && order[1] < order[2]);
}

/// 업데이트의 물음이 떠 있어도 뒤에 온 대화의 확인이 먼저 보인다. 답하면 물음이 다시 앞에 온다.
#[test]
fn a_confirmation_comes_before_the_update_questions() {
    let a = App::chatting(|w| w.update = Some(Choice::Update(block())));
    let confirmed = |id: u64, question: &str| {
        a.talk(asks(id));
        a.chat();
        assert_ne!(a.front().as_deref(), Some(question), "확인이 가려졌다");
        a.press(Button::Run);
        a.fake.wait(&format!("talk answer {id} Yes"));
        assert_eq!(a.front().as_deref(), Some(question));
    };
    a.handle.pick(Pick::CheckUpdates);
    let offer = a.title();
    assert_eq!(a.say("고쳐 줘"), None);
    confirmed(1, &offer);
    a.press(Button::Choice(0));
    a.until("받은 뒤의 물음", |a| {
        a.front().as_deref() == Some(READY)
    });
    confirmed(2, READY);
    assert_eq!(a.count("talk dropped"), 0);
}

/// 받아 둔 사이에 게시를 거두거나 다른 판을 올리면 받아 둔 것은 설치하지 않는다.
#[test]
fn a_downloaded_update_that_is_no_longer_published_is_dropped() {
    let newer = UpdateBlock {
        version: "0.9.1".into(),
        sha256: "cd".repeat(32),
        ..block()
    };
    for (now, front, item) in [
        (Choice::Latest, None, "업데이트 확인…"),
        (
            Choice::Update(newer),
            Some("새 버전 v0.9.1 이 있습니다 (현재 v0.8.0)"),
            "새 버전 v0.9.1 설치…",
        ),
    ] {
        let every = Duration::from_millis(100);
        let a = App::with(&[], Some(KEY), Hooks::default(), every, |w| {
            w.update = Some(Choice::Update(block()));
        });
        a.handle.launch();
        a.handle.chat_folder("/c".into());
        a.fake.wait("show chat");
        a.talk(Msg::Opened(head()));
        a.title();
        a.press(Button::Choice(0));
        a.until("받은 뒤의 물음", |a| {
            a.front().as_deref() == Some(READY)
        });
        // 같은 판이 그대로 있으면 물음도 그대로다.
        let n = a.checks("https://a:1");
        a.until("거듭 확인", |a| a.checks("https://a:1") >= n + 3);
        assert_eq!(a.front().as_deref(), Some(READY));
        a.fake.lock().update = Some(now);
        a.until("거둠", |a| {
            a.front().as_deref() == front && a.update_item() == item
        });
        assert_eq!(a.count("talk dropped"), 0);
    }
}

/// 미뤄 둔 설치를 메뉴에서 다시 고르면, 아직 게시된 판인지 먼저 확인한다.
#[test]
fn a_put_off_update_is_checked_again_before_it_is_offered() {
    let a = App::chatting(|w| w.update = Some(Choice::Update(block())));
    a.handle.pick(Pick::CheckUpdates);
    a.title();
    a.press(Button::Choice(0));
    a.until("받은 뒤의 물음", |a| {
        a.front().as_deref() == Some(READY)
    });
    a.press(Button::Choice(1));
    assert_eq!(a.update_item(), "새 버전 v0.9.0 설치…");
    a.fake.lock().update = Some(Choice::Latest);
    a.handle.pick(Pick::CheckUpdates);
    a.until("확인의 답", |a| a.front().is_some());
    assert_ne!(a.front().as_deref(), Some(READY));
    assert_eq!(a.update_item(), "업데이트 확인…");
    assert_eq!(a.count("talk dropped") + a.count("exit"), 0);
}

/// 대화만 아는 비밀 — 앱이 쥔 키에는 없다.
const TALK_KEY: &str = "synthetic-talk-key";
/// 빈칸과 아스키 밖 글자가 든 것.
const WIDE_KEY: &str = "가짜 열쇠 synthetic 값";

/// 임시 폴더를 읽는 손잡이. 읽기는 `on` 에서 돈다.
fn look(dir: &Path, on: &tokio::runtime::Runtime) -> Look {
    let core = BridgeCore::new(BridgeCoreOptions {
        folder: dir.to_str().unwrap().to_owned(),
        fs_timeout_ms: 5000,
        on_task_end: None,
    });
    let tools = Tools::new(core.unwrap(), 5000, ChangePolicy::Allow);
    let talk_key = Redactor::new([TALK_KEY, WIDE_KEY].map(str::to_owned));
    let desk = omk_desk::desk::Look {
        tools: Arc::new(on.block_on(tools).unwrap().hiding(talk_key)),
        undo: Arc::new(Mutex::new(UndoStore::in_memory())),
        unused: Arc::new([]),
        subagents: false,
    };
    Look::new(desk, Strings::new(Lang::Ko), on.handle().clone())
}

/// 열린 대화는 도는 동안에도, 묻는 동안에도 읽는다. 열려 있지 않으면 까닭을 말한다.
#[test]
fn an_open_chat_is_read_while_it_runs() {
    let dir = std::env::temp_dir().join(format!("omk-look-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let engine = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let a = App::new(&["/w"], Some(KEY), |w| w.look = Some(look(&dir, &engine)));
    let files = || {
        a.rt.block_on(async {
            let tree = a.handle.files_list(String::new()).await.unwrap();
            let page = a.handle.files_read("없음".into(), 1).await.unwrap();
            let paths = a.handle.files_find().await.unwrap();
            let texts = [&tree.text, &page.text, &paths.text];
            let got = [tree.accepted, page.accepted, paths.accepted];
            assert_eq!(texts.map(Option::is_none), got);
            got
        })
    };
    let read = || {
        let got = a.rt.block_on(a.handle.chat_changed(true, None)).unwrap();
        assert_eq!(files(), [got.accepted; 3]);
        got
    };
    let refused = || {
        let got = read();
        !got.accepted && got.text.is_some_and(|t| !t.is_empty())
    };
    assert!(refused());
    a.handle.launch();
    a.fake.wait("host1 Connect(\"/w\")");
    a.handle.chat_folder("/c".into());
    a.fake.wait("show chat");
    // 여는 중이다 — 엔진이 앞 대화의 것을 쥐고 있어도 주지 않는다.
    assert!(refused());
    a.talk(Msg::Opened(head()));
    assert!(read().accepted);
    assert_eq!(a.say("고쳐 줘"), None);
    assert_eq!(a.chat().state, State::Running);
    assert!(read().accepted);
    a.talk(asks(1));
    assert_eq!(a.chat().state, State::Asking);
    assert!(read().accepted);
    a.handle.chat_stop(None);
    assert_eq!(a.chat().state, State::Stopping);
    assert!(read().accepted);
    a.talk(done(End::Stopped));

    // 조율이 듣기 전에 엔진이 끝났다.
    engine.shutdown_background();
    assert!(refused());
    a.fake.lock().look = None;
    assert!(refused());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 줄을 펴는 사이에 다른 대화가 열려도 그 대화의 것을 주지 않는다 — 호출의 번호는 대화마다 1부터라 겹친다.
#[test]
fn a_line_is_opened_from_its_own_chat() {
    let dir = std::env::temp_dir().join(format!("omk-line-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let engine = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let with = |text: &str| {
        let look = look(&dir, &engine);
        let detail = Detail::output(text, &|t| t.to_owned()).unwrap();
        look.works.add(1, detail);
        look
    };
    // 화면이 어느 대화인지 말해도, 말하지 않아도 같다.
    for named in [false, true] {
        let a = App::chatting(|w| w.look = Some(with("앞 대화")));
        a.handle.chat_new();
        a.until("대화", |a| a.count("talk open /c p") == 2);
        a.talk(Msg::Opened(Head {
            id: Some("s1".into()),
            ..head()
        }));
        let session = named.then(|| "s1".to_owned());
        assert_eq!(a.say("해 줘"), None);
        a.talk(Msg::Update(Update::ToolStart {
            call: 1,
            op: Op::Read,
            name: "read".into(),
            shown: "a.txt".into(),
            whole: "a.txt".into(),
            since: 0,
        }));
        let blocks = a.chat().blocks;
        let id = blocks.iter().find_map(|b| match b {
            Block::Tool { id, .. } => Some(*id),
            _ => None,
        });
        a.talk(done(End::Finished));
        let mut read = std::pin::pin!(a.handle.chat_tool(id.unwrap(), session));
        // 한 번만 민다 — 첫 물음은 이미 줄에 섰다.
        let once = std::future::poll_fn(|cx| Poll::Ready(read.as_mut().poll(cx)));
        let first = match a.rt.block_on(once) {
            Poll::Ready(got) => Some(got),
            Poll::Pending => None,
        };
        a.fake.lock().look = Some(with("새 대화"));
        a.handle.chat_new();
        a.until("새 대화", |a| a.count("talk open /c p") == 3);
        a.talk(Msg::Opened(head()));
        assert_eq!(a.chat().state, State::Idle);
        let got = first.unwrap_or_else(|| a.rt.block_on(read)).unwrap();
        assert_eq!(got.output.as_deref(), Some("앞 대화"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// 도는 동안에는 되돌리기를 듣지 않는다. 되돌리기의 끝은 알리지 않는다.
#[test]
fn undoing_waits_for_the_answer_and_ends_quietly() {
    let a = App::chatting(|_| {});
    let undo = |redo| a.rt.block_on(a.handle.chat_undo(redo, None)).unwrap();
    assert_eq!(a.say("고쳐 줘"), None);
    let no = undo(false);
    assert!(!no.accepted && no.text.is_some());
    a.talk(done(End::Stopped));
    assert_eq!(a.chat().state, State::Idle);
    assert_eq!(a.count("talk undo false"), 0);

    assert!(undo(false).accepted);
    a.fake.wait("talk undo false");
    assert!(a.say("도는 중").is_some());
    assert!(!undo(true).accepted);
    a.talk(done(End::Undone));
    assert_eq!(a.chat().state, State::Idle);
    // 창이 닫혀 있어도 사용자가 답한 일이다.
    assert_eq!(a.count(END) + a.count(CRASH), 0);
}

/// 화면이 보고 있는 세션을 말하면, 그것이 열려 있을 때만 한다 — 보고 누르는 사이에 다른 세션이 열렸을 수 있다.
#[test]
fn what_is_meant_for_another_session_is_not_done() {
    const OTHER: &str = "다른 세션이 열려 있어 하지 않았습니다.";
    let a = App::chatting(|_| {});
    let send = |to: &str| {
        a.rt.block_on(a.handle.chat_send("해 줘".into(), Some(to.into())))
            .unwrap()
    };
    let undo = |redo, to: &str| {
        a.rt.block_on(a.handle.chat_undo(redo, Some(to.into())))
            .unwrap()
    };
    let refused = |s: Sent| !s.accepted && s.text.as_deref() == Some(OTHER);

    // 번호 없이 열린 세션도 화면이 말한 것과 같다고 보지 않는다.
    assert!(refused(send("s1")) && refused(undo(false, "s1")));
    a.handle.chat_new();
    a.until("대화", |a| a.count("talk open /c p") == 2);
    // 여는 중에는 세션이 아직 없다 — 하지 않지만, 다른 세션이 열려 있다고 말하지도 않는다.
    let not_now = |s: Sent| !s.accepted && s.text.is_some_and(|t| t != OTHER);
    assert!(not_now(send("s1")) && not_now(undo(false, "s1")));
    a.handle.chat_stop(Some("s1".into()));
    assert_eq!(a.chat().state, State::Opening);
    a.talk(Msg::Opened(Head {
        id: Some("s1".into()),
        ..head()
    }));
    assert!(refused(send("s2")));
    assert!(refused(undo(false, "s2")) && refused(undo(true, "s2")));
    assert_eq!(a.chat().state, State::Idle);
    assert!(a.chat().blocks.is_empty());

    assert!(send("s1").accepted);
    assert_eq!(a.chat().state, State::Running);
    a.handle.chat_stop(Some("s2".into()));
    assert_eq!(a.chat().state, State::Running);
    a.handle.chat_stop(Some("s1".into()));
    assert_eq!(a.chat().state, State::Stopping);
    a.talk(done(End::Stopped));

    assert!(undo(true, "s1").accepted);
    a.talk(done(End::Undone));
    assert_eq!(a.count("talk undo true"), 1);
    assert_eq!(a.count("talk undo false"), 0);
    assert_eq!(a.count("talk stop"), 1);
    let all = a.fake.all();
    let sent = all.iter().filter(|l| l.starts_with("talk send"));
    assert_eq!(sent.count(), 1);

    // 보고 있던 세션이 저절로 끝났다. 열린 것이 없다.
    a.talk(Msg::Closed);
    assert_eq!(a.chat().state, State::None);
    assert!(not_now(send("s1")) && not_now(undo(false, "s1")));
}

/// 여는 중에 답을 기다리는 물음이 있으면 화면에 그렇게 말한다. 답하거나 거두면 자리째 없다.
#[test]
fn an_opening_chat_tells_when_it_waits_for_an_answer() {
    let a = App::chatting(|_| {});
    let waits = || {
        let v = serde_json::to_value(a.chat()).unwrap();
        (
            v["state"].as_str().unwrap().to_owned(),
            v.get("waits").cloned(),
        )
    };
    let is = |state: &str, waits: Option<bool>| (state.to_owned(), waits.map(Value::Bool));
    a.handle.chat_new();
    a.until("여는 중", |a| a.chat().state == State::Opening);
    assert_eq!(waits(), is("opening", None));
    let seq = a.chat().seq;
    a.talk(asks(1));
    a.talk(asks(2));
    assert_eq!(waits(), is("opening", Some(true)));
    a.talk(Msg::Withdrawn(1));
    assert_eq!(waits(), is("opening", Some(true)));
    a.fake.wait("dialog true");
    a.press(Button::Deny);
    a.fake.wait("talk answer 2 No");
    assert_eq!(waits(), is("opening", None));
    // 물음 넷의 움직임도 바뀐 것이다 — `seq` 만 보는 화면도 다시 그린다.
    assert_eq!(a.chat().seq, seq + 4);

    // 묻는 사이에 멈췄다.
    a.talk(asks(3));
    assert_eq!(waits(), is("opening", Some(true)));
    a.handle.chat_stop(None);
    assert_eq!(waits(), is("stopping", None));
    a.talk(Msg::Failed(Default::default()));
    assert_eq!(a.chat().state, State::None);

    // 다 연 뒤의 물음은 상태가 말한다.
    a.handle.chat_new();
    a.until("여는 중", |a| a.chat().state == State::Opening);
    a.talk(Msg::Opened(head()));
    assert_eq!(a.say("해 줘"), None);
    a.talk(asks(4));
    assert_eq!(waits(), is("asking", None));
}

/// 엔진이 무엇을 가려야 하는지 아는 대화.
fn seen_from_away() -> App {
    App::chatting(|w| {
        let on = tokio::runtime::Runtime::new().unwrap();
        w.look = Some(look(&std::env::temp_dir(), &on));
    })
}

/// 멀리서도 답할 수 있는 물음 — 가둔 명령.
fn runs(id: u64) -> Msg {
    runs_this(id, "ls")
}

fn runs_this(id: u64, command: &str) -> Msg {
    Msg::Ask {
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
    }
}

fn wrote(path: &str) -> Update {
    Update::Changed {
        path: path.into(),
        kind: ChangeKind::Edit {
            added: 1,
            removed: 0,
        },
    }
}

fn seat_new(a: &App) -> Seat {
    a.rt.block_on(a.handle.seat_new()).unwrap()
}

/// 책상 창이 닫혀 있어도, 다른 화면이 있으면 신호가 간다. 없으면 지금까지처럼 가지 않는다.
#[test]
fn a_signal_goes_out_even_when_the_desk_window_is_closed() {
    let a = seen_from_away();
    assert_eq!(a.say("고쳐 줘"), None);
    let quiet = a.count("chat changed");
    a.talk(Msg::Update(Update::Text("보겠습니다".into())));
    a.talk(runs(1));
    a.fake.wait("dialog true");
    assert_eq!(a.count("chat changed"), quiet, "아무도 보지 않는다");

    let seat = seat_new(&a);
    let pieces = a.rt.block_on(a.handle.asks(seat)).pieces;
    assert_eq!(pieces.len(), 1);
    a.talk(Msg::Update(Update::Text("이어서".into())));
    assert!(a.count("chat changed") > quiet, "신호가 가지 않았다");
    let (files, asks) = (a.count("changed Files"), a.count("changed Asks"));
    a.talk(runs(2));
    assert_eq!(a.count("changed Asks"), asks + 1);
    assert_eq!(a.count("changed Files"), files);
}

/// 파일 신호는 도구가 파일을 바꿨을 때(하위 에이전트의 것까지)와 되돌리기가 끝났을 때만 간다.
#[test]
fn the_files_signal_goes_out_only_when_files_changed() {
    let a = App::chatting(|_| {});
    let seat = seat_new(&a);
    a.rt.block_on(a.handle.asks(seat));
    assert_eq!(a.say("고쳐 줘"), None);
    a.talk(Msg::Update(Update::Text("보겠습니다".into())));
    assert_eq!(a.count("changed Files"), 0);
    a.talk(Msg::Update(wrote("a.rs")));
    assert_eq!(a.count("changed Files"), 1);
    a.talk(Msg::Update(Update::Task {
        name: "t".into(),
        inner: Box::new(wrote("b.rs")),
    }));
    assert_eq!(a.count("changed Files"), 2);
    a.talk(done(End::Finished));
    assert_eq!(a.count("changed Files"), 2);
    a.talk(done(End::Undone));
    assert_eq!(a.count("changed Files"), 3);
}

/// 함께 바뀐 갈래는 한 번에 온다 — 책상은 한 걸음에 한 번만 다시 그린다.
#[test]
fn the_desk_redraws_once_for_each_step() {
    let a = App::chatting(|_| {});
    a.handle.chat_visible(true);
    assert_eq!(a.say("고쳐 줘"), None);
    let once = |what: &str, act: &dyn Fn()| {
        a.chat();
        let before = a.count("chat changed");
        act();
        a.chat();
        assert_eq!(a.count("chat changed"), before + 1, "{what}");
    };
    once("글", &|| a.talk(Msg::Update(Update::Text("네".into()))));
    once("파일", &|| a.talk(Msg::Update(wrote("a.rs"))));
    once("물음", &|| a.talk(runs(1)));
    once("거둠", &|| a.talk(Msg::Withdrawn(1)));
    once("다시 물음", &|| a.talk(runs(2)));
    once("답", &|| {
        a.press(Button::Deny);
        a.fake.wait("talk answer 2 No");
    });
    once("되돌리기", &|| a.talk(done(End::Undone)));
    assert_eq!(a.count("changed Asks"), 4);
    assert_eq!(a.count("changed Files"), 2);
}

/// 조각을 묻고 받기 전에 그만둔 화면. `late` 면 조율 스레드가 조각을 건넨 뒤에 그만둔다.
fn gives_up(a: &App, late: bool) -> Seat {
    for _ in 0..50 {
        let seat = seat_new(a);
        let mut asking = std::pin::pin!(a.handle.asks(seat));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        // 조율 스레드가 먼저 답했으면 이미 받은 것이다 — 다른 자리로 다시 한다.
        if asking.as_mut().poll(&mut cx).is_pending() {
            if late {
                a.chat();
            }
            return seat;
        }
    }
    panic!("번번이 먼저 받았다");
}

/// 받는 쪽이 사라진 조회로는 [`ARM`] 이 흐르지 않는다 — 다시 물어 받은 때부터 센다.
#[test]
fn a_lost_reply_does_not_start_the_half_second() {
    let a = seen_from_away();
    assert_eq!(a.say("고쳐 줘"), None);
    for (ask, late) in [(1, false), (2, true)] {
        a.talk(runs(ask));
        let seat = gives_up(&a, late);
        std::thread::sleep(ARM);
        let piece = a.rt.block_on(a.handle.asks(seat)).pieces.remove(0);
        assert_eq!(u128::from(piece.arm_ms), ARM.as_millis(), "{late}");
        let say = || a.rt.block_on(a.handle.ask_answer(seat, piece.id, true));
        assert!(!say(), "그렸다고 알리기 전에는 거절: {late}");
        a.handle.asks_seen(seat, vec![piece.id]);
        assert!(!say(), "너무 이르다: {late}");
        std::thread::sleep(ARM);
        assert!(say(), "{late}");
        a.fake.wait(&format!("talk answer {ask} YesOffline"));
    }
}

/// 조회를 그만둔 자리는 다시 묻지 않는 한, 다른 자리에서 알아낸 번호로도 그렸다고 하거나 답하지 못한다.
#[test]
fn a_seat_that_gave_up_asking_cannot_answer_by_number() {
    let a = seen_from_away();
    assert_eq!(a.say("고쳐 줘"), None);
    a.talk(runs(1));
    let other = seat_new(&a);
    let id = a.rt.block_on(a.handle.asks(other)).pieces.remove(0).id;
    for late in [false, true] {
        let seat = gives_up(&a, late);
        a.handle.asks_seen(seat, vec![id]);
        std::thread::sleep(ARM);
        let said = a.rt.block_on(a.handle.ask_answer(seat, id, true));
        assert!(!said, "{late}");
    }
    assert_eq!(a.count("talk answer 1 YesOffline"), 0);
    a.handle.asks_seen(other, vec![id]);
    std::thread::sleep(ARM);
    assert!(a.rt.block_on(a.handle.ask_answer(other, id, true)));
}

/// 자리를 기다리다 그만두면 자리가 남지 않는다 — 조율 스레드가 만들기 전에 그만두었든 뒤든.
#[test]
fn giving_up_on_a_seat_leaves_none_behind() {
    let a = App::chatting(|_| {});
    assert_eq!(a.say("고쳐 줘"), None);
    for late in [false, true] {
        for _ in 0..20 {
            let mut asking = std::pin::pin!(a.handle.seat_new());
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            match asking.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(seat) => a.handle.seat_left(seat.unwrap()),
                std::task::Poll::Pending if late => drop(a.chat()),
                std::task::Poll::Pending => {}
            }
        }
        // 만든 것과 거둔 것이 모두 지나가게 한다.
        a.chat();
        a.chat();
        let before = a.count("chat changed");
        a.talk(Msg::Update(Update::Text("이어서".into())));
        assert_eq!(
            a.count("chat changed"),
            before,
            "아무도 보지 않는다: {late}"
        );
    }
}

/// 떠나기 전에 읽지 않은 신호는 떠난 뒤에 나오지 않는다.
#[test]
fn a_left_seat_does_not_get_what_it_had_not_read() {
    let a = seen_from_away();
    assert_eq!(a.say("고쳐 줘"), None);
    let seat = seat_new(&a);
    let mut signals = a.rt.block_on(a.handle.watch(seat)).unwrap();
    a.talk(runs(1));
    a.handle.seat_left(seat);
    a.chat();
    assert_eq!(a.signal(&mut signals), None);
}

/// 다른 화면 — 받은 것을 규칙대로 잇는다: `from` 부터 버리고 `blocks` 를 붙인다.
struct Phone {
    seat: Seat,
    since: u64,
    blocks: Vec<serde_json::Value>,
}

impl Phone {
    /// 세션 `s1` 을 열고 자리를 얻는다.
    fn new(a: &App) -> Phone {
        a.handle.chat_new();
        a.until("새 대화", |a| a.chat().state == State::Opening);
        a.talk(Msg::Opened(Head {
            id: Some("s1".into()),
            ..head()
        }));
        Phone {
            seat: seat_new(a),
            since: 0,
            blocks: vec![],
        }
    }

    /// 새로 볼 것이 있었는가.
    fn read(&mut self, a: &App) -> bool {
        let got = a.handle.away_chat(self.seat, "s1".into(), self.since);
        let Some(got) = a.rt.block_on(got) else {
            return false;
        };
        self.blocks.retain(|b| b["id"].as_u64().unwrap() < got.from);
        self.blocks.extend(got.blocks.as_array().unwrap().clone());
        self.since = got.seq;
        // 이어 받은 것은 처음부터 받은 것과 언제나 같다.
        let whole = a.handle.away_chat(self.seat, "s1".into(), 0);
        let whole = a.rt.block_on(whole).unwrap();
        assert_eq!(whole.blocks.as_array().unwrap(), &self.blocks);
        true
    }

    /// 답마다 열려 있는가와 글. 토막의 경계는 없앤다.
    fn answers(&self) -> Vec<(bool, String)> {
        let all = self.blocks.iter().filter(|b| b["kind"] == "answer");
        all.map(|b| (b["open"].as_bool().unwrap(), answer_text(b)))
            .collect()
    }

    /// 답마다 글이 나가지 않는 까닭.
    fn held(&self) -> Vec<Option<&str>> {
        let all = self.blocks.iter().filter(|b| b["kind"] == "answer");
        all.map(|b| b["held"].as_str()).collect()
    }
}

fn answer_text(block: &serde_json::Value) -> String {
    let parts = block["parts"].as_array().unwrap().iter();
    let runs = parts.filter_map(|p| p["runs"].as_array()).flatten();
    runs.map(|r| r["s"].as_str().unwrap()).collect()
}

fn text(s: &str) -> Msg {
    Msg::Update(Update::Text(s.into()))
}

/// 꾸밈의 토막에 걸친 비밀은 다른 화면에서 이어 붙여도 나오지 않는다. 책상은 그대로 본다.
#[test]
fn a_secret_across_painted_pieces_does_not_leave() {
    let a = seen_from_away();
    let mut phone = Phone::new(&a);
    assert_eq!(a.say("고쳐 줘"), None);
    let (start, end) = TALK_KEY.split_at(5);
    a.talk(text(&format!("앞 {start}**{end}** 끝\n")));
    a.talk(done(End::Finished));
    let desk = serde_json::to_value(a.chat().blocks).unwrap();
    assert!(answer_text(&desk[1]).contains(TALK_KEY));
    assert!(!desk.to_string().contains(TALK_KEY), "토막에 걸친다");
    assert!(phone.read(&a));
    let [(false, shown)] = &phone.answers()[..] else {
        panic!("{:?}", phone.answers());
    };
    assert!(
        shown.starts_with("앞 ") && !shown.contains(end) && shown.contains("끝"),
        "{shown}"
    );
}

/// 도는 차례의 답은 다른 화면에 한 글자도 나가지 않는다. 자리는 보이고, 도구의 줄은 바로 온다. 차례가 정상으로 끝나면 가린 글이 온다. 멈추면 오지 않는다.
/// 알림이 답을 끊어도 걸친 비밀이 나가지 않는다. 책상은 처음부터 끝까지 원문을 본다.
#[test]
fn an_answer_leaves_when_its_turn_ends() {
    for key in [TALK_KEY, WIDE_KEY] {
        for stop in [false, true] {
            let a = seen_from_away();
            let mut phone = Phone::new(&a);
            // 앞 차례의 답은 다음 차례가 도는 동안에도 보인다.
            assert_eq!(a.say("먼저"), None);
            a.talk(text("앞 차례"));
            a.talk(done(End::Finished));
            assert!(phone.read(&a));
            let before = (false, "앞 차례".to_owned());
            assert_eq!(phone.answers(), std::slice::from_ref(&before));

            assert_eq!(a.say("고쳐 줘"), None);
            let whole = format!("열쇠는 {key} 입니다");
            let cut = "열쇠는 ".len() + key.find(' ').map_or(4, |at| at + 1);
            let mut desk = String::new();
            for (at, c) in whole.char_indices() {
                if at == cut {
                    a.talk(Msg::Update(Update::Note("알림".into())));
                }
                a.talk(text(&c.to_string()));
                desk.push(c);
                assert!(phone.read(&a));
                let mut want = vec![before.clone(), (true, String::new())];
                if at >= cut {
                    want.push((true, String::new()));
                }
                assert_eq!(phone.answers(), want);
                let seen = serde_json::to_value(a.chat().blocks).unwrap();
                let seen = seen.as_array().unwrap().iter().skip(3);
                let seen: String = seen
                    .filter(|b| b["kind"] == "answer")
                    .map(answer_text)
                    .collect();
                // 블록의 앞뒤 빈칸은 나누며 빠진다.
                assert_eq!(seen.replace(' ', ""), desk.replace(' ', ""));
            }
            a.talk(Msg::Update(Update::ToolStart {
                call: 1,
                op: omk_app_core::chat::work::Op::Cmd,
                name: "Bash".into(),
                shown: "ls".into(),
                whole: "ls".into(),
                since: 1,
            }));
            assert!(phone.read(&a));
            assert_eq!(phone.blocks.last().unwrap()["kind"], "tool");
            if stop {
                a.handle.chat_stop(None);
                a.until("멈추는 중", |a| a.chat().state == State::Stopping);
                assert!(phone.read(&a));
                assert_eq!(phone.answers()[1], (true, String::new()));
            }
            a.talk(done(if stop { End::Stopped } else { End::Finished }));
            assert!(phone.read(&a));
            let shown = phone.answers();
            assert_eq!(shown.len(), 3);
            assert_eq!(shown[0], before);
            if stop {
                assert_eq!(shown[1..], [(false, String::new()), (false, String::new())]);
                assert_eq!(phone.held(), [None, Some("stopped"), Some("stopped")]);
            } else {
                assert_eq!(shown[1], (false, "열쇠는 [REDACTED]".into()));
                assert_eq!((shown[2].0, shown[2].1.trim()), (false, "입니다"));
                assert_eq!(phone.held(), [None; 3]);
            }
        }
    }
}

/// 비밀의 어느 글자에서 멈추거나, 실패하거나, 길이 상한에 잘려도 그 답은 나가지 않는다. 책상에는 받은 데까지 그대로 있다.
#[test]
fn an_answer_cut_inside_a_secret_never_leaves() {
    for (end, whole, why) in [
        (End::Stopped, Whole::Unknown, "stopped"),
        (End::Failed, Whole::Unknown, "failed"),
        (End::Finished, Whole::Cut, "cut"),
        (End::Finished, Whole::Unknown, "unknown"),
    ] {
        let a = seen_from_away();
        let mut phone = Phone::new(&a);
        let mut held = vec![];
        for key in [TALK_KEY, WIDE_KEY] {
            for (at, c) in key.char_indices() {
                let part = &key[..at + c.len_utf8()];
                assert_eq!(a.say("고쳐 줘"), None);
                a.talk(text(part));
                if end == End::Stopped {
                    a.handle.chat_stop(None);
                    a.until("멈추는 중", |a| a.chat().state == State::Stopping);
                }
                a.talk(Msg::Done {
                    end,
                    ran_command: false,
                    whole,
                    said: 0,
                });
                assert!(phone.read(&a));
                held.push(Some(why));
                assert_eq!(phone.held(), held);
                let empty = |(open, text): &(bool, String)| !open && text.is_empty();
                assert!(phone.answers().iter().all(empty), "{part}");
                let mut away = phone.blocks.iter().filter(|b| b["kind"] == "answer");
                assert!(away.all(|b| b["parts"] == json!([])));
                let desk = serde_json::to_value(a.chat().blocks).unwrap();
                let mut desk = desk.as_array().unwrap().iter().rev();
                let last = desk.find(|b| b["kind"] == "answer").unwrap();
                assert_eq!(answer_text(last).trim_end(), part.trim_end());
            }
        }
    }
}

/// 하위 에이전트나 요약이 끊겼거나 모르면 이 답이 정상으로 끝나도 나가지 않는다. 책상에는 답이 다 있고 정상 끝이다.
#[test]
fn an_answer_after_a_cut_subagent_or_summary_never_leaves() {
    let inside: [fn() -> Update; 2] = [
        || Update::Task {
            name: "explore".into(),
            inner: Box::new(Update::Note("찾는 중".into())),
        },
        || Update::Note("앞부분을 요약합니다".into()),
    ];
    for update in inside {
        for (whole, why) in [(Whole::Cut, "cut"), (Whole::Unknown, "unknown")] {
            let a = seen_from_away();
            let mut phone = Phone::new(&a);
            assert_eq!(a.say("고쳐 줘"), None);
            a.talk(Msg::Update(update()));
            let part = &TALK_KEY[..TALK_KEY.len() - 1];
            a.talk(text(part));
            a.talk(Msg::Done {
                end: End::Finished,
                ran_command: false,
                whole,
                said: 0,
            });
            assert!(phone.read(&a));
            assert_eq!(phone.held(), [Some(why)]);
            let answer = phone.blocks.iter().find(|b| b["kind"] == "answer").unwrap();
            assert_eq!(answer["parts"], json!([]));
            assert!(!json!(phone.blocks).to_string().contains(part));
            let desk = serde_json::to_value(a.chat()).unwrap();
            assert_eq!(
                (&desk["state"], &desk["ended"]),
                (&json!("idle"), &json!("done"))
            );
            let blocks = desk["blocks"].as_array().unwrap();
            let last = blocks.iter().rev().find(|b| b["kind"] == "answer").unwrap();
            assert_eq!(answer_text(last).trim_end(), part);
        }
    }
}

/// 멈춤을 누른 뒤에 온 글은 조각이 버린다. 그사이에 엔진이 정상으로 끝냈어도 앞부분만 남은 답은 나가지 않는다. 책상에는 정상 끝이다.
/// 누르지 않았어도 다 받지 못했으면 나가지 않는다.
#[test]
fn an_answer_the_screen_did_not_hear_in_full_never_leaves() {
    for (stop, why) in [(true, "stopped"), (false, "unknown")] {
        let a = seen_from_away();
        let mut phone = Phone::new(&a);
        let mut held = vec![];
        for key in [TALK_KEY, WIDE_KEY] {
            for (at, _) in key.char_indices().skip(1).chain([(key.len(), ' ')]) {
                let (part, rest) = key.split_at(at);
                assert_eq!(a.say("고쳐 줘"), None);
                a.talk(text(part));
                if stop {
                    a.handle.chat_stop(None);
                    a.until("멈추는 중", |a| a.chat().state == State::Stopping);
                    if !rest.is_empty() {
                        a.talk(text(rest));
                    }
                }
                a.talk(Msg::Done {
                    end: End::Finished,
                    ran_command: false,
                    whole: Whole::Yes,
                    said: if stop { 0 } else { rest.len().max(1) },
                });
                assert!(phone.read(&a));
                held.push(Some(why));
                assert_eq!(phone.held(), held);
                let mut away = phone.blocks.iter().filter(|b| b["kind"] == "answer");
                assert!(away.all(|b| b["parts"] == json!([])), "{part}");
                let desk = serde_json::to_value(a.chat()).unwrap();
                assert_eq!(
                    (&desk["state"], &desk["ended"]),
                    (&json!("idle"), &json!("done"))
                );
            }
        }
        // 다음 차례는 다시 나간다.
        assert_eq!(a.say("고쳐 줘"), None);
        a.talk(text("새 답"));
        a.talk(done(End::Finished));
        assert!(phone.read(&a));
        assert_eq!(phone.answers().last(), Some(&(false, "새 답".into())));
    }
}

/// 되살린 대화의 답은 온전했다고 적힌 것만 나간다. 도중에 끊겼거나 모르는 것은 어떻게 끝났는지만 나간다.
#[test]
fn a_talk_opened_again_gives_only_answers_the_file_vouches_for() {
    let a = seen_from_away();
    let mut phone = Phone::new(&a);
    assert_eq!(a.say("고쳐 줘"), None);
    a.talk(text("도는 중"));
    a.talk(Msg::Closed);
    a.until("끝남", |a| a.chat().state == State::None);
    a.handle.chat_new();
    a.until("다시 여는 중", |a| a.chat().state == State::Opening);
    let ask = || Said::Question {
        text: "질문".into(),
        filled: None,
        skill: None,
    };
    let part = &TALK_KEY[..9];
    let done_as = |whole| Some(Finish::Done(whole));
    let said = vec![
        ask(),
        Said::Answer(format!("모르는 답 {part}"), done_as(Whole::Unknown)),
        ask(),
        Said::Answer(part.into(), Some(Finish::Stopped)),
        ask(),
        Said::Answer(part.into(), Some(Finish::Failed)),
        ask(),
        Said::Answer(part.into(), None),
        ask(),
        Said::Answer(format!("잘린 답 {part}"), done_as(Whole::Cut)),
        ask(),
        Said::Answer(format!("온전한 답 {TALK_KEY}"), done_as(Whole::Yes)),
    ];
    a.talk(Msg::Past(said, "여기까지".into(), None));
    a.talk(Msg::Opened(Head {
        id: Some("s1".into()),
        ..head()
    }));
    assert!(phone.read(&a));
    let held = ["unknown", "stopped", "failed", "unknown", "cut"].map(Some);
    assert_eq!(phone.held(), [&held[..], &[None]].concat());
    let mut answers = vec![(false, String::new()); 5];
    answers.push((false, "온전한 답 [REDACTED]".into()));
    assert_eq!(phone.answers(), answers);
    let desk = serde_json::to_string(&a.chat().blocks).unwrap();
    assert_eq!(desk.matches(part).count(), 6, "책상은 모두 본다");
    assert!(!desk.contains("held"));

    assert_eq!(a.say("고쳐 줘"), None);
    a.talk(text("새 답"));
    a.talk(done(End::Finished));
    assert!(phone.read(&a));
    assert_eq!(phone.answers()[6..], [(false, "새 답".into())]);
}

/// 디스크의 세션 파일에서 다른 화면까지 — 적는 것도 되살리는 것도 진짜 엔진이다. 끝의 줄이 이 세션의 그 앞의 기록에 대한 것일 때만 글이
/// 나간다. 책상에는 모두 보인다.
#[test]
fn only_an_end_that_fits_the_file_lets_an_answer_out() {
    let root = std::env::temp_dir().join(format!("omk-end-{}", std::process::id()));
    let (base, work) = (root.join("home/.openmake"), root.join("work"));
    for dir in [&base, &work] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let folder = work.to_str().unwrap().to_owned();
    let on = tokio::runtime::Runtime::new().unwrap();
    let list = || plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]}));
    let part = delta(json!({"content": "잘린 답"}), Some("length"));
    let all = says(&format!("끝난 답 {TALK_KEY}"));
    let mut replies = vec![list(), sse(&[part], true, 4096), all];
    replies.extend((0..8).map(|_| list()));
    let (url, _) = on.block_on(serve(replies));
    let until = |rx: &Receiver<Msg>, last: fn(&Msg) -> bool| {
        let mut all = vec![];
        while !all.last().is_some_and(last) {
            all.push(rx.recv_timeout(Duration::from_secs(20)).unwrap());
        }
        all
    };
    let open = |start, hide| {
        let (tx, rx) = channel();
        let args = agent::Args {
            ctx: Context {
                dir: base.clone(),
                home: root.join("home").to_str().unwrap().to_owned(),
                insecure_http: false,
            },
            strings: Strings::new(Lang::Ko),
            key: Arc::new(|_| Ok(None)),
        };
        let sink = Box::new(move |m| tx.send(m).unwrap_or(()));
        let engine = agent::Engine::start(args, sink).unwrap();
        engine.open(agent::Open {
            folder: folder.clone(),
            provider: Provider {
                name: "local".into(),
                base_url: format!("{url}/v1"),
                key: KeySource::None,
                model: Some("m".into()),
                context_tokens: Some(32_768),
                models: BTreeMap::new(),
                usage_in_stream: true,
            },
            start,
            hide,
            agreed: None,
        });
        let opened = until(&rx, |m| matches!(m, Msg::Opened(_)));
        (engine, rx, opened)
    };
    let close = |engine: agent::Engine, rx| {
        drop(engine);
        until(&rx, |m| *m == Msg::Closed);
    };

    let (engine, rx, opened) = open(Start::New, vec![]);
    let Some(Msg::Opened(Head { id: Some(id), .. })) = opened.last() else {
        panic!("{opened:?}");
    };
    for _ in 0..2 {
        engine.send("질문".into());
        until(&rx, |m| matches!(m, Msg::Done { .. }));
    }
    close(engine, rx);
    let store = Store::new(&base, &folder).unwrap();
    let file = |id: &str| store.dir().join(format!("{id}.jsonl"));
    let text = std::fs::read_to_string(file(id)).unwrap();
    let (before, last) = text.trim_end().rsplit_once('\n').unwrap();
    assert!(last.contains(r#""answer":"whole""#), "{last}");
    // 머리의 이름만 다른 세션.
    let other = format!("{}{}", &id[..35], if id.ends_with('0') { 1 } else { 0 });
    let swap = |from: &str, to: &str| {
        assert_eq!(text.matches(from).count(), 1, "{from}");
        text.replace(from, to)
    };
    let (cut, unknown) = (Some("cut"), Some("unknown"));
    for (id, text, held) in [
        (id, text.clone(), [cut, None]),
        (
            id,
            swap(r#""answer":"cut""#, r#""answer":"whole""#),
            [unknown; 2],
        ),
        (
            id,
            swap(r#""answer":"whole""#, r#""answer":"cut""#),
            [cut, unknown],
        ),
        (id, swap("끝난 답", "끝난"), [cut, unknown]),
        (&other, swap(id, &other), [unknown; 2]),
        // 끝이 둘인 질문이나 읽지 못한 줄이 있으면 파일의 판정을 모두 믿지 않는다. 마지막은 앞 판의 끝이다.
        (
            id,
            format!("{before}\n{{\"type\":\"end\",\"how\":\"later\"}}\n{last}\n"),
            [unknown; 2],
        ),
        (
            id,
            format!(
                "{before}\n{}\n",
                last.replace("\"how\"", "\"how\":\"later\",\"how\"")
            ),
            [unknown; 2],
        ),
        (
            id,
            format!("{before}\n{{\"type\":\"end\",\"how\":\"done\"}}\n"),
            [cut, unknown],
        ),
    ] {
        std::fs::write(file(id), &text).unwrap();
        // 저장한 뒤에 알게 된 비밀.
        let hide = vec![Secret::new(TALK_KEY).unwrap()];
        let (engine, rx, told) = open(Start::Id(id.clone()), hide);

        let app = seen_from_away();
        let mut phone = Phone::new(&app);
        app.handle.chat_new();
        app.until("다시 여는 중", |a| a.chat().state == State::Opening);
        app.fake.lock().look = engine.look();
        for m in told {
            app.talk(match m {
                Msg::Opened(h) => Msg::Opened(Head {
                    id: Some("s1".into()),
                    ..h
                }),
                m => m,
            });
        }
        assert!(phone.read(&app));
        assert_eq!(phone.held(), held, "{text}");
        let shown = match held[1] {
            None => "끝난 답 [REDACTED]",
            Some(_) => "",
        };
        let want = [(false, String::new()), (false, shown.into())];
        assert_eq!(phone.answers(), want, "{text}");
        let desk = serde_json::to_string(&app.chat().blocks).unwrap();
        assert!(desk.contains("잘린 답") && desk.contains("끝난"));
        assert!(!desk.contains(TALK_KEY));
        close(engine, rx);
    }
    std::fs::remove_dir_all(&root).unwrap();
}

/// 도구의 인자는 가린 뒤에 자른다 — 보이는 끝에 걸친 비밀의 앞부분이 남지 않는다. 책상의 줄은 그대로다.
#[test]
fn a_secret_at_the_cut_of_a_tool_line_does_not_leave() {
    let a = seen_from_away();
    let mut phone = Phone::new(&a);
    assert_eq!(a.say("고쳐 줘"), None);
    for (call, key) in [TALK_KEY, WIDE_KEY].into_iter().enumerate() {
        for (at, _) in key.char_indices().skip(1) {
            let left = 160 - key[..at].chars().count();
            let whole = format!("{}{key}뒤", "가".repeat(left));
            let cut: String = whole.chars().take(160).collect();
            a.talk(Msg::Update(Update::ToolStart {
                call: call as u64,
                op: omk_app_core::chat::work::Op::Cmd,
                name: "exec".into(),
                shown: cut.clone(),
                whole,
                since: 1,
            }));
            assert!(phone.read(&a));
            let last = phone.blocks.last().unwrap();
            let shown = last["shown"].as_str().unwrap();
            let tail = shown.trim_start_matches('가');
            assert!("[REDACTED]뒤".starts_with(tail), "{tail}");
            assert_eq!(shown.chars().count() - tail.chars().count(), left);
            let desk = serde_json::to_value(a.chat().blocks).unwrap();
            assert_eq!(desk.as_array().unwrap().last().unwrap()["shown"], cut);
        }
    }
}

/// 엔진이 끝나 버리면 무엇을 가려야 하는지 아는 이가 없다. 그 차례의 답은 끝내 나가지 않는다.
#[test]
fn an_answer_cut_by_a_crash_never_leaves() {
    let a = seen_from_away();
    let mut phone = Phone::new(&a);
    assert_eq!(a.say("고쳐 줘"), None);
    a.talk(text("열쇠는 "));
    assert!(phone.read(&a));
    a.talk(text(TALK_KEY));
    a.talk(Msg::Closed);
    a.until("끝남", |a| a.chat().state == State::None);
    assert!(!phone.read(&a));
    assert_eq!(phone.answers(), [(true, String::new())]);
    let desk = serde_json::to_string(&a.chat().blocks).unwrap();
    assert!(desk.contains(TALK_KEY));
    // 다음 대화를 열어도 앞의 것은 오지 않는다.
    a.handle.chat_new();
    a.until("새 대화", |a| a.chat().state == State::Opening);
    a.talk(Msg::Opened(Head {
        id: Some("s1".into()),
        ..head()
    }));
    assert!(phone.read(&a));
    assert_eq!(phone.answers(), []);
}

/// 떠나기보다 먼저 줄에 선 답은 받고, 뒤에 선 답은 받지 않는다.
#[test]
fn an_answer_and_a_leave_are_heard_in_order() {
    for answer_first in [true, false] {
        let a = seen_from_away();
        assert_eq!(a.say("고쳐 줘"), None);
        let seat = seat_new(&a);
        a.talk(runs(1));
        a.fake.wait("dialog true");
        let id = a.rt.block_on(a.handle.asks(seat)).pieces.remove(0).id;
        a.handle.asks_seen(seat, vec![id]);
        std::thread::sleep(ARM);
        let taken = a.rt.block_on(async {
            let say = a.handle.ask_answer(seat, id, true);
            let leave = async { a.handle.seat_left(seat) };
            // 적은 차례대로 줄에 선다.
            if answer_first {
                tokio::join!(biased; say, leave).0
            } else {
                tokio::join!(biased; leave, say).1
            }
        });
        assert_eq!(taken, answer_first);
        let state = a.chat().state;
        assert_eq!(state == State::Running, answer_first, "{state:?}");
    }
}

/// 멀리서 온 답은 엔진까지 가고 책상의 창을 닫는다. 두 번째 답과 멈춘 뒤의 답은 버린다.
#[test]
fn a_step_on_the_line_sees_and_answers_at_once() {
    let a = seen_from_away();
    let seat = seat_new(&a);
    assert_eq!(a.say("고쳐 줘"), None);
    for m in [runs(1), asks(2), runs(3)] {
        a.talk(m);
    }
    let soon = ARM - Duration::from_millis(1);
    let did = a.rt.block_on(a.handle.on_line(seat, move |line| {
        let ids =
            |line: &AwayLine<'_>| -> Vec<u64> { line.asks().pieces.iter().map(|p| p.id).collect() };
        let all = ids(line);
        let [one, two, three] = all[..] else {
            panic!("{all:?}");
        };
        let said = [
            // 그린 지 얼마 안 됐다, 책상에서만 답한다, 받는다, 이미 답했다, 거절한다.
            line.answer(one, true, soon),
            line.answer(two, true, ARM),
            line.answer(two, false, ARM),
            line.answer(one, true, ARM),
            line.answer(one, false, ARM),
            line.answer(three, false, ARM),
        ];
        (said, ids(line) == [two])
    }));
    let (said, left) = did.unwrap();
    assert_eq!(said, [false, false, false, true, false, true]);
    assert!(left);
    a.fake.wait("talk answer 3 No");
    assert_eq!(a.count("talk answer 1 YesOffline"), 1);
}

/// 떠난 자리이거나, 차례가 오기 전에 그만두었으면 하지 않는다.
#[test]
fn a_step_given_up_on_is_not_taken() {
    let a = seen_from_away();
    let seat = seat_new(&a);
    assert_eq!(a.say("고쳐 줘"), None);
    a.talk(runs(1));
    // 조율 스레드를 붙잡아 둔다.
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let answer = |line: &mut AwayLine<'_>| {
        let id = line.asks().pieces[0].id;
        line.answer(id, true, ARM)
    };
    a.rt.block_on(async {
        let mut busy = std::pin::pin!(a.handle.on_line(seat, move |_| wait.recv().unwrap()));
        let mut given_up = Box::pin(a.handle.on_line(seat, answer));
        std::future::poll_fn(|cx| {
            assert!(busy.as_mut().poll(cx).is_pending());
            assert!(given_up.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(given_up);
        go.send(()).unwrap();
        busy.await.unwrap();
    });
    assert_eq!(a.count("talk answer 1 YesOffline"), 0);

    a.handle.seat_left(seat);
    assert_eq!(a.rt.block_on(a.handle.on_line(seat, answer)), None);
    assert_eq!(a.rt.block_on(a.handle.on_line(Seat::Desk, answer)), None);
    assert_eq!(a.count("talk answer 1 YesOffline"), 0);
}

#[test]
fn an_answer_from_away_reaches_the_engine_once() {
    let a = seen_from_away();
    let seat = seat_new(&a);
    let piece = |a: &App| {
        let id = a.rt.block_on(a.handle.asks(seat)).pieces.remove(0).id;
        a.handle.asks_seen(seat, vec![id]);
        id
    };
    let say = |a: &App, id, yes| a.rt.block_on(a.handle.ask_answer(seat, id, yes));
    assert_eq!(a.say("고쳐 줘"), None);
    a.talk(runs(1));
    a.fake.wait("dialog true");
    let id = piece(&a);
    assert!(!say(&a, id, true), "너무 이르다");
    std::thread::sleep(ARM);
    assert!(say(&a, id, true));
    a.fake.wait("talk answer 1 YesOffline");
    a.fake.wait("dialog false");
    assert!(!say(&a, id, false), "한 번만");
    assert_eq!(a.chat().state, State::Running);

    a.talk(runs(2));
    let id = piece(&a);
    std::thread::sleep(ARM);
    a.handle.chat_stop(None);
    assert!(!say(&a, id, true), "멈춘 뒤의 답");
    a.fake.wait("talk answer 2 No");
    assert_eq!(a.count("talk answer 2 YesOffline"), 0);
}

/// 다른 세션 이름으로 `chat`·`chat_more` 를 물으면 거절하고, 열린 세션의 이름이면 준다.
#[test]
fn asking_for_another_session_is_refused() {
    let a = App::chatting(|_| {});
    a.handle.chat_new();
    a.until("새 대화", |a| a.chat().state == State::Opening);
    a.talk(Msg::Opened(Head {
        id: Some("s1".into()),
        ..head()
    }));
    let view = |s: Option<&str>| a.rt.block_on(a.handle.chat(0, s.map(str::to_owned)));
    let more = |s: Option<&str>| a.rt.block_on(a.handle.chat_more(1, s.map(str::to_owned)));
    assert!(view(Some("다른-세션")).is_none() && more(Some("다른-세션")).is_none());
    assert!(view(None).is_some() && more(None).is_some());
    assert!(view(Some("s1")).is_some() && more(Some("s1")).is_some());
}

/// 떠난 자리에는 신호가 가지 않고, 답이 거절되고, 같은 번호가 다시 나오지 않는다.
#[test]
fn a_left_seat_gets_no_signal_and_no_answer() {
    let a = seen_from_away();
    assert_eq!(a.say("고쳐 줘"), None);
    let seat = seat_new(&a);
    let mut signals = a.rt.block_on(a.handle.watch(seat)).unwrap();
    a.talk(runs(1));
    let first = a.signal(&mut signals).unwrap();
    assert!(first.contains(&Part::Asks), "{first:?}");
    let id = a.rt.block_on(a.handle.asks(seat)).pieces.remove(0).id;
    a.handle.asks_seen(seat, vec![id]);
    std::thread::sleep(ARM);
    a.handle.seat_left(seat);
    let say = |seat| a.rt.block_on(a.handle.ask_answer(seat, id, true));
    assert!(!say(seat), "떠난 자리의 답");
    let desk = a.count("chat changed");
    a.talk(Msg::Update(Update::Text("이어서".into())));
    assert_eq!(a.signal(&mut signals), None);
    assert_eq!(a.count("chat changed"), desk, "아무도 보지 않는다");

    let next = seat_new(&a);
    assert_ne!(next, seat);
    // 떠난 자리, 준 적 없는 자리, 책상은 어느 길로도 받지 못한다.
    let id = a.rt.block_on(a.handle.asks(next)).pieces.remove(0).id;
    for seat in [seat, Seat::Away(9999), Seat::Desk] {
        assert_eq!(a.rt.block_on(a.handle.asks(seat)), Asks::default());
        assert!(a.rt.block_on(a.handle.watch(seat)).is_none());
        a.handle.asks_seen(seat, vec![id]);
        std::thread::sleep(ARM);
        assert!(!say(seat));
    }
}

/// 다른 화면이 신호를 읽지 않아도 조율은 멈추지 않고, 책상은 그대로 다시 그린다.
#[test]
fn a_seat_that_never_reads_does_not_hold_up_the_desk() {
    let a = App::chatting(|_| {});
    a.handle.chat_visible(true);
    assert_eq!(a.say("고쳐 줘"), None);
    let mut signals = a.rt.block_on(a.handle.watch(seat_new(&a))).unwrap();
    a.chat();
    let desk = a.count("chat changed");
    for _ in 0..500 {
        a.talk(Msg::Update(Update::Text("글".into())));
    }
    assert_eq!(a.count("chat changed"), desk + 500);
    assert_eq!(a.signal(&mut signals), Some(vec![Part::Work]));
}

/// 대화가 아는 비밀이 든 물음은 다른 화면에 글이 나가지 않는다. 무엇을 가려야 하는지 모를 때도 그렇다.
#[test]
fn an_ask_with_a_secret_of_the_talk_stays_at_the_desk() {
    let a = seen_from_away();
    a.handle.chat_new();
    a.until("새 대화", |a| a.chat().state == State::Opening);
    a.talk(Msg::Opened(Head {
        id: Some("s1".into()),
        ..head()
    }));
    assert_eq!(a.say(&format!("{TALK_KEY} 로 해 줘")), None);
    a.talk(runs_this(1, &format!("curl -H {TALK_KEY}")));
    a.talk(runs_this(2, &format!("curl -H {KEY}")));
    a.talk(runs(3));
    let seat = seat_new(&a);
    let reach = || {
        let asks = a.rt.block_on(a.handle.asks(seat));
        let text = serde_json::to_string(&asks).unwrap();
        assert!(!text.contains(TALK_KEY) && !text.contains(KEY), "{text}");
        let all = asks.pieces.iter().map(|p| p.reach).collect::<Vec<_>>();
        (all, asks.untold)
    };
    use Reach::{Anywhere, DeskOnly};
    assert_eq!(reach(), (vec![DeskOnly, DeskOnly, Anywhere], 0));
    let see = || a.rt.block_on(a.handle.away_chat(seat, "s1".into(), 0));
    let text = see().unwrap().blocks.to_string();
    assert!(
        text.contains("로 해 줘") && !text.contains(TALK_KEY),
        "{text}"
    );
    a.fake.lock().look = None;
    // 무엇을 가려야 하는지 모르면 물음이 셋 있다는 것만 안다.
    assert_eq!(reach(), (vec![], 3));
    assert!(see().is_none());
}

/// 다른 화면이 보는 대화에는 폴더의 경로, 모델, 호스트, 띄운 서버, 새 판이 없다. 세션의 이름을 대지 않으면 주지 않는다.
#[test]
fn the_away_view_carries_only_the_talk() {
    let a = seen_from_away();
    a.handle.chat_new();
    a.until("새 대화", |a| a.chat().state == State::Opening);
    a.talk(Msg::Opened(Head {
        id: Some("s1".into()),
        folder: "/비밀/폴더".into(),
        name: "폴더".into(),
        short: "~/비밀/폴더".into(),
        branch: Some("비밀가지".into()),
        provider: "비밀연결".into(),
        model: "비밀모델".into(),
        host: "비밀호스트".into(),
        ..head()
    }));
    let seat = seat_new(&a);
    let see = |seat, session: &str, since| {
        a.rt.block_on(a.handle.away_chat(seat, session.into(), since))
    };
    assert!(see(seat, "", 0).is_none() && see(seat, "s2", 0).is_none());
    assert!(see(Seat::Desk, "s1", 0).is_none() && see(Seat::Away(9999), "s1", 0).is_none());
    assert_eq!(a.say("고쳐 줘"), None);
    a.talk(Msg::Update(Update::Servers(vec!["비밀서버".into()])));
    a.talk(Msg::Update(wrote("a.rs")));
    a.talk(Msg::Update(wrote("a.rs")));
    a.talk(Msg::Update(wrote("b.rs")));
    let view = see(seat, "s1", 0).unwrap();
    assert_eq!(view.title.as_deref(), Some("폴더"));
    assert_eq!((view.changed_files, view.can_stop), (2, true));
    let seq = view.seq;
    a.talk(done(End::Finished));
    let view = see(seat, "s1", 0).unwrap();
    assert_eq!((view.changed_files, view.can_stop), (2, false));
    let json = serde_json::to_value(&view).unwrap();
    let keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut want = [
        "seq",
        "from",
        "state",
        "title",
        "blocks",
        "changedFiles",
        "canStop",
    ];
    want.sort_unstable();
    assert_eq!(keys, want);
    assert!(!json.to_string().contains("비밀"), "{json}");
    let count = |v: &AwayView| v.blocks.as_array().unwrap().len();
    // 이어 받으면 새 조각만 온다. 화면은 `from` 부터 버리고 잇는다.
    let more = see(seat, "s1", seq).unwrap();
    assert!(more.from > view.from && count(&more) < count(&view));
    assert_eq!(more.changed_files, 2);
    a.handle.seat_left(seat);
    assert!(see(seat, "s1", 0).is_none(), "떠난 자리");
}
