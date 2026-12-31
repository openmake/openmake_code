//! 지난 대화 — 목록에서 고르고, 묻고, 이어 연다. 세션 파일은 진짜, 엔진은 가짜다.

use std::fs;
use std::path::PathBuf;

use omk_agent::{Finish, Whole};
use omk_app_core::agent::Msg;
use omk_app_core::chat::compare::Diff;
use omk_app_core::chat::model::{Finished, Said, State as Chat};
use omk_app_core::sessions::{State, View};
use omk_desk::sessions::Store;

use super::chat::head;
use super::*;

struct Past {
    app: App,
    root: PathBuf,
    store: Store,
}

impl Drop for Past {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const NOT_NOW: &str = "답이 끝난 뒤에 할 수 있습니다.";

impl Past {
    /// `work` 에서 새 대화를 열어 둔 앱.
    fn new(tag: &str) -> Past {
        Past::speaking(tag, Lang::Ko)
    }

    fn speaking(tag: &str, lang: Lang) -> Past {
        let root = std::env::temp_dir().join(format!("omk-past-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["base", "work", "other"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let base = root.join("base");
        let work = root.join("work");
        let app = App::new(&["/w"], Some(KEY), |w| {
            (w.past, w.lang) = (Some(base.clone()), Some(lang));
        });
        let p = Past {
            store: Store::new(&base, work.to_str().unwrap()).unwrap(),
            app,
            root,
        };
        p.app.handle.launch();
        p.app.handle.chat_folder(work.to_str().unwrap().into());
        p.app.fake.wait("show chat");
        p.app.talk(Msg::Opened(head()));
        assert_eq!(p.app.chat().state, Chat::Idle);
        p
    }

    /// `dest` 와 나눈 대화 하나.
    fn saved_in(store: &Store, dest: &str) -> String {
        let (id, mut journal) = store.start().unwrap();
        for line in [
            serde_json::json!({"type": "link", "provider": "p", "dest": dest}),
            serde_json::json!({"type": "user", "n": 0, "text": "질문"}),
        ] {
            journal(&line.to_string()).unwrap();
        }
        id
    }

    /// 고른 연결(`http://127.0.0.1:1/v1`)과 나눈 대화.
    fn here(&self) -> String {
        Past::saved_in(&self.store, "http://127.0.0.1:1/v1")
    }

    fn elsewhere(&self) -> String {
        Past::saved_in(&self.store, "https://old.example.com/v1")
    }

    fn view(&self) -> View {
        let h = &self.app.handle;
        self.app.rt.block_on(h.sessions_view()).unwrap()
    }

    fn until(&self, what: &str, ok: impl Fn(&View) -> bool) -> View {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let v = self.view();
            if ok(&v) {
                return v;
            }
            assert!(Instant::now() < end, "{what}: {v:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn list(&self) -> View {
        self.app.handle.sessions_find(String::new(), false);
        self.until("목록", |v| !v.loading)
    }

    /// 열지 못한 까닭.
    fn refused(&self, id: &str) -> String {
        self.app.handle.sessions_open(id.to_owned());
        let v = self.until("거절", |v| v.opening.is_none());
        assert_eq!(self.opened(), 0);
        let e = v.error.unwrap();
        assert!(e.given.is_empty());
        e.text
    }

    /// 이어 연 횟수.
    fn opened(&self) -> usize {
        self.view();
        let all = self.app.fake.all();
        all.iter().filter(|l| l.starts_with("talk past")).count()
    }
}

#[test]
fn a_past_chat_opens_in_this_window() {
    let p = Past::new("opens");
    p.app.fake.lock().held = vec![Secret::new("sk-test-HELD").unwrap()];
    let id = p.here();
    let v = p.list();
    assert_eq!((v.rows.len(), v.rows[0].state), (1, State::Ok));
    // 두 번 눌러도 한 번 연다.
    p.app.handle.sessions_open(id.clone());
    p.app.handle.sessions_open(id.clone());
    p.app.fake.wait(&format!("talk past {id} false"));
    // 앱이 쥔 연결의 키도 앞의 글에서 가리게 넘긴다.
    p.app.fake.wait("talk hides");
    assert_eq!((p.opened(), p.app.chat().state), (1, Chat::Opening));
    let said = vec![
        question("앞의 질문"),
        Said::Answer("앞의 답".into(), Some(Finish::Done(Whole::Yes))),
        question("둘째"),
    ];
    p.app
        .talk(Msg::Past(said, "여기까지".into(), Some(Finished::Stopped)));
    p.app.talk(Msg::Opened(omk_app_core::chat::model::Head {
        id: Some(id.clone()),
        ..head()
    }));
    let v = p.view();
    assert_eq!(
        (v.rows[0].state, v.opening, v.error, v.opened),
        (State::Now, None, None, 1)
    );
    // 먼저 열었던 대화의 것은 없고 앞의 글이 차례대로 보인다.
    let blocks = serde_json::to_value(p.app.chat().blocks).unwrap();
    let kinds: Vec<_> = blocks
        .as_array()
        .unwrap()
        .iter()
        .map(|b| &b["kind"])
        .collect();
    assert_eq!(
        kinds,
        ["question", "answer", "question", "note"],
        "{blocks}"
    );
    assert_eq!(
        (&blocks[0]["text"], &blocks[3]["text"]),
        (&"앞의 질문".into(), &"여기까지".into())
    );
    assert!(blocks[1].to_string().contains("앞의 답"));
    assert_eq!(blocks[1]["open"], false);
    assert_eq!(p.app.chat().ended, Some(Finished::Stopped));
    // 지금 대화는 다시 열지 않는다.
    p.app.handle.sessions_open(id);
    assert_eq!(p.view().error, Some(NOT_NOW.into()));
    assert_eq!(p.opened(), 1);
}

/// 열지 않은 대화의 줄은 그 대화의 것으로 편다. 번호가 열린 대화의 것이면 펴지 않고, 없는 대화는 까닭을 말한다.
#[test]
fn a_row_of_another_chat_is_opened_from_that_chat() {
    let p = Past::new("parts");
    let (id, mut journal) = p.store.start().unwrap();
    let call = serde_json::json!({"id": "c", "name": "read", "arguments": "{}"});
    for line in [
        serde_json::json!({"type": "user", "n": 0, "text": "질문"}),
        serde_json::json!({"type": "assistant", "n": 1, "text": "", "tool_calls": [call]}),
        serde_json::json!({"type": "tool", "n": 2, "call_id": "c", "content": "저장된 내용"}),
    ] {
        journal(&line.to_string()).unwrap();
    }
    drop(journal);
    let (h, rt) = (&p.app.handle, &p.app.rt);
    let look = rt.block_on(h.session_look(id.clone(), None)).unwrap();
    let row = serde_json::to_value(&look.blocks[1]).unwrap();
    assert_eq!(
        (&row["state"], &row["detail"]),
        (&"unknown".into(), &true.into())
    );
    let number = row["id"].as_u64().unwrap();
    let tool = |n, session: &str| rt.block_on(h.chat_tool(n, Some(session.into()))).unwrap();
    assert_eq!(tool(number, &id).output.as_deref(), Some("저장된 내용"));
    // 열린 대화의 번호로는 다른 대화의 것을 주지 않는다.
    for n in [1, 2] {
        assert!(!tool(n, &id).accepted);
    }
    let changed = rt.block_on(h.chat_changed(true, Some(id.clone()))).unwrap();
    assert!(changed.accepted && !changed.undo && !changed.redo && changed.files.is_empty());
    fs::remove_file(p.store.dir().join(format!("{id}.jsonl"))).unwrap();
    for none in [
        &*id,
        "../../etc/passwd",
        "00000000-0000-4000-8000-000000000000",
    ] {
        let got = tool(number, none);
        assert!(!got.accepted && !got.text.unwrap().is_empty());
        let session = Some(none.to_owned());
        assert!(
            !rt.block_on(h.chat_changed(true, session.clone()))
                .unwrap()
                .accepted
        );
        let diff = rt.block_on(h.chat_diff("a".into(), true, session)).unwrap();
        assert!(matches!(diff, Diff::Refused { .. }));
    }
}

/// 업데이트의 안내와 물음이 떠 있어도 이을지 먼저 묻는다. 답하면 그것이 다시 앞에 온다.
#[test]
fn going_elsewhere_is_asked_before_the_update_questions() {
    let p = Past::new("asks-first");
    let a = &p.app;
    a.fake.lock().update = Some(Choice::Update(block()));
    let id = p.elsewhere();
    let drawn = || a.fake.all().iter().filter(|l| *l == "dialog true").count();
    let asked = |question: &str| {
        let before = drawn();
        a.handle.sessions_open(id.clone());
        p.until("물음", |v| v.asking);
        assert_eq!(a.title(), "이 대화를 다른 연결로 이어 갈까요?");
        assert!(drawn() > before, "앞에 선 물음을 창에 다시 그리지 않았다");
        a.press(Button::Choice(1));
        p.until("거둠", |v| v.opening.is_none());
        assert_eq!(a.front().as_deref(), Some(question));
    };
    a.handle.pick(Pick::CheckUpdates);
    let offer = a.title();
    asked(&offer);
    a.press(Button::Choice(0));
    a.until("받은 뒤의 물음", |a| {
        a.front().as_deref() == Some(super::chat::READY)
    });
    asked(super::chat::READY);
    assert_eq!(p.opened(), 0);
}

/// 다른 곳으로 가게 되면 묻고, 거절하면 열려 있던 대화가 그대로다.
#[test]
fn going_elsewhere_is_asked_before_the_open_chat_is_left() {
    let p = Past::new("asks");
    let id = p.elsewhere();
    let file = p.store.dir().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    p.app.handle.sessions_open(id.clone());
    p.until("물음", |v| v.asking);
    assert_eq!(p.app.title(), "이 대화를 다른 연결로 이어 갈까요?");
    p.app.press(Button::Choice(1));
    let v = p.until("거둠", |v| v.opening.is_none());
    assert_eq!(
        (v.error, v.opened, p.opened(), p.app.chat().state),
        (None, 0, 0, Chat::Idle)
    );
    assert_eq!(fs::read(&file).unwrap(), before);

    // 묻는 동안 다른 것을 고르면 앞의 물음은 사라진다.
    p.app.handle.sessions_open(id.clone());
    p.until("물음", |v| v.asking);
    let other = p.here();
    p.app.handle.sessions_open(other.clone());
    p.app.fake.wait(&format!("talk past {other} false"));
    assert!(!p.view().asking);
    // 남은 창에 답하면 그 답이 다른 대화의 것이 된다.
    assert_eq!(p.app.front(), None);
    p.app.talk(Msg::Opened(head()));

    p.app.handle.sessions_open(id.clone());
    p.until("물음", |v| v.asking);
    p.app.press(Button::Choice(0));
    p.app.fake.wait(&format!("talk past {id} true"));
}

/// 다른 곳으로 이을지 묻는 창은 앱의 언어로만 말하고, 주소는 말에 섞지 않고 제 칸에 둔다.
#[test]
fn going_elsewhere_is_asked_in_the_apps_language() {
    let p = Past::speaking("german", Lang::De);
    p.app.handle.sessions_open(p.elsewhere());
    p.until("물음", |v| v.asking);
    p.app.title();
    let v = p.app.rt.block_on(p.app.handle.dialog()).unwrap();
    let facts: Vec<_> = v.facts.iter().map(|f| (&*f.text, &*f.given)).collect();
    assert_eq!(
        (&*v.title, &*v.body, facts),
        (
            "Diese Unterhaltung über eine andere Verbindung fortsetzen?",
            "",
            vec![
                (
                    "Diese Unterhaltung lief bisher über",
                    &["https://old.example.com/v1".to_owned()][..]
                ),
                (
                    "Wenn Sie fortfahren, wird die gesamte bisherige Unterhaltung samt Inhalt der gelesenen Dateien gesendet an",
                    &["http://127.0.0.1:1/v1".to_owned()][..]
                ),
            ]
        )
    );
    let buttons: Vec<_> = v.buttons.iter().map(|b| &*b.label).collect();
    assert_eq!(buttons, ["Fortfahren", "Ablehnen"]);
}

/// 묻는 사이에 지워지거나 질문을 보냈으면 열지 않고 까닭을 말한다.
#[test]
fn what_changed_while_asking_is_seen_again() {
    let p = Past::new("changed");
    let id = p.elsewhere();
    p.app.handle.sessions_open(id.clone());
    p.until("물음", |v| v.asking);
    p.app
        .rt
        .block_on(p.app.handle.chat_send("먼저".into(), None))
        .unwrap();
    p.app.title();
    p.app.press(Button::Choice(0));
    let v = p.until("그만둠", |v| v.opening.is_none());
    assert_eq!((v.error, p.opened()), (Some(NOT_NOW.into()), 0));
    // 도는 동안에는 보지도 않는다.
    assert_eq!(p.refused(&id), NOT_NOW);
    p.app.talk(Msg::Done {
        end: omk_app_core::agent::End::Finished,
        ran_command: false,
        whole: omk_agent::Whole::Yes,
        said: 0,
    });

    p.app.handle.sessions_open(id.clone());
    p.until("물음", |v| v.asking);
    fs::remove_file(p.store.dir().join(format!("{id}.jsonl"))).unwrap();
    p.app.title();
    p.app.press(Button::Choice(0));
    let v = p.until("없음", |v| v.opening.is_none());
    assert!(v.error.is_some_and(|e| e.text != NOT_NOW));
    assert_eq!((p.opened(), p.app.chat().state), (0, Chat::Idle));
}

/// 다른 폴더의 대화는 그 폴더에서 연다 — 폴더를 새로 고를 때처럼 그 폴더를 보고, 다른 곳으로 가면 묻는다. 거절하면 옮기지 않는다.
#[test]
fn a_past_chat_of_another_folder_opens_there() {
    let p = Past::new("moves");
    let other = p.root.join("other");
    let there = Store::new(&p.root.join("base"), other.to_str().unwrap()).unwrap();
    let id = Past::saved_in(&there, "https://old.example.com/v1");
    let work = p.view().folder;
    p.app.handle.sessions_find(String::new(), true);
    let v = p.until("모든 폴더", |v| !v.loading && v.all);
    assert_eq!(v.rows[0].folder.as_ref().unwrap().name, "other");

    p.app.handle.sessions_open(id.clone());
    p.until("물음", |v| v.asking);
    p.app.fake.wait(&format!("ready {}", there.folder()));
    p.app.press(Button::Choice(1));
    let v = p.until("거둠", |v| v.opening.is_none());
    assert_eq!((v.folder, p.opened()), (work.clone(), 0));
    assert_eq!(p.app.chat().state, Chat::Idle);

    p.app.handle.sessions_open(id.clone());
    p.until("물음", |v| v.asking);
    p.app.press(Button::Choice(0));
    p.app.fake.wait(&format!("talk past {id} true"));
    let v = p.view();
    assert_eq!(v.folder, format!("짧은 {}", there.folder()));
    // 모든 폴더의 목록은 폴더를 옮겨도 남는다.
    assert_eq!((v.opened, v.all, v.rows.len()), (1, true, 1));

    // 폴더가 없어진 것은 옮기지도 묻지도 않는다.
    p.app.talk(Msg::Opened(head()));
    let gone = p.root.join("gone");
    fs::create_dir(&gone).unwrap();
    let lost = Store::new(&p.root.join("base"), gone.to_str().unwrap()).unwrap();
    let lost = Past::saved_in(&lost, "https://old.example.com/v1");
    fs::remove_dir(&gone).unwrap();
    p.app.handle.sessions_open(lost);
    let v = p.until("거절", |v| v.opening.is_none());
    let s = Strings::new(Lang::Ko);
    assert_eq!(v.error.unwrap().text, s.get("said.sessionFolderGone"));
    assert_eq!(v.folder, format!("짧은 {}", there.folder()));
    assert_eq!(p.app.front(), None);
}

/// 한 대화가 일하거나 묻는 동안에도 다른 대화를 읽는다. 열려 있는 대화는 그대로다.
#[test]
fn another_chat_is_read_while_one_works() {
    let p = Past::new("reads");
    let id = p.elsewhere();
    let look = |id: &str| {
        let h = &p.app.handle;
        p.app
            .rt
            .block_on(h.session_look(id.to_owned(), None))
            .unwrap()
    };
    let now = p.here();
    p.app.talk(Msg::Closed);
    p.app
        .handle
        .chat_folder(p.root.join("work").to_str().unwrap().into());
    p.app.until("여는 중", |a| a.chat().state == Chat::Opening);
    p.app.talk(Msg::Opened(omk_app_core::chat::model::Head {
        id: Some(now.clone()),
        ..head()
    }));
    p.app
        .rt
        .block_on(p.app.handle.chat_send("일해".into(), None))
        .unwrap();
    let before = p.app.chat();
    assert_eq!(before.state, Chat::Running);
    let live = before.live.clone().unwrap();
    assert_eq!((&live.id, live.state), (&now, Chat::Running));

    let shown = look(&id);
    assert!(shown.accepted && shown.error.is_none());
    assert_eq!((shown.blocks.len(), &*shown.id), (1, &*id));
    let then = shown.head.unwrap();
    assert_eq!(
        (then.host.as_deref(), then.model),
        (Some("old.example.com"), None)
    );
    // 이 창의 대화는 쥐고 있는 것으로 답한다.
    let mine = look(&now).head.unwrap();
    assert_eq!(mine.model.as_deref(), Some("m"));
    let none = look("../../base/config");
    assert!(!none.accepted && none.error.is_some() && none.blocks.is_empty());
    assert_eq!(p.app.chat(), before);
    // 일하는 동안에는 옮겨 열지 않는다.
    assert_eq!(p.refused(&id), NOT_NOW);
}

/// 없는 것과 다른 창이 쓰는 것은 열지 않는다.
#[test]
fn what_is_not_here_is_not_opened() {
    let p = Past::new("not-here");
    let other = p.root.join("other");
    let there = Store::new(&p.root.join("base"), other.to_str().unwrap()).unwrap();
    let far = Past::saved_in(&there, "http://127.0.0.1:1/v1");
    let (busy, mut journal) = p.store.start().unwrap();
    journal(r#"{"type":"user","n":0,"text":"CLI"}"#).unwrap();
    assert_eq!(p.list().rows[0].state, State::Busy);
    let s = Strings::new(Lang::Ko);
    assert_eq!(p.refused(&busy), s.get("said.sessionBusy"));
    let none = p.refused("00000000-0000-4000-8000-000000000000");
    assert_eq!(none, s.get("said.sessionGone"));
    assert_eq!(p.refused("../../base/config"), none);
    assert_eq!(p.app.chat().state, Chat::Idle);

    // 폴더를 바꾸면 그 폴더의 목록이 된다.
    p.app.handle.chat_folder(other.to_str().unwrap().into());
    let v = p.until("바뀐 목록", |v| {
        !v.loading && v.rows.first().is_some_and(|r| r.id == far)
    });
    assert_eq!(
        (v.rows.len(), v.folder),
        (1, format!("짧은 {}", other.to_str().unwrap()))
    );
}

const FIRST: &str = "이 세션을 지울까요?";

impl Past {
    fn path(&self, id: &str) -> PathBuf {
        self.store.dir().join(format!("{id}.jsonl"))
    }

    /// 되돌리기에 쓰는 앞의 내용까지 있는 대화.
    fn with_undo(&self) -> (String, PathBuf) {
        let id = self.here();
        let undo = self.store.dir().join(format!("{id}.undo"));
        fs::create_dir_all(undo.join("blobs")).unwrap();
        fs::write(undo.join("blobs/b"), "앞의 내용").unwrap();
        (id, undo)
    }

    /// 하나를 지울지 묻는 데까지.
    fn ask_delete(&self, id: &str) {
        self.app.handle.sessions_delete(id.to_owned());
        self.until("물음", |v| v.asking && v.deleting);
        assert_eq!(self.app.title(), FIRST);
    }

    /// 허락하고 결과를 기다린다 — 지운 것, 이미 없던 것, 쓰는 중인 것, 지우지 못한 것의 수.
    fn agree(&self) -> [usize; 4] {
        self.app.press(Button::Choice(0));
        let v = self.until("지움", |v| !v.deleting && !v.loading);
        assert_eq!(v.error, None);
        let d = v.deleted.unwrap();
        assert_eq!(d.ids.len(), d.gone + d.missing);
        [d.gone, d.missing, d.busy, d.failed]
    }

    /// 묻지도 지우지도 않고 쉰다.
    fn quiet(&self) -> View {
        let v = self.until("쉼", |v| !v.deleting && !v.loading);
        assert_eq!((self.app.front(), &v.deleted), (None, &None));
        v
    }

    /// 이 창에 `id` 의 대화가 열린 것으로 한다. 파일을 쥐지는 않는다 — 엔진의 잠금 말고 앱의 판정만 본다.
    fn opened_here(&self, id: &str) {
        self.app.handle.chat_new();
        self.app
            .until("여는 중", |a| a.chat().state == Chat::Opening);
        self.app.talk(Msg::Opened(omk_app_core::chat::model::Head {
            id: Some(id.to_owned()),
            ..head()
        }));
    }
}

fn question(text: &str) -> Said {
    Said::Question {
        text: text.into(),
        filled: None,
        skill: None,
    }
}

fn gone(n: usize) -> [usize; 4] {
    [n, 0, 0, 0]
}

/// 묻고, 거절하면 그대로고, 허락하면 되돌리기에 쓰는 앞의 내용까지 지운다.
#[test]
fn a_past_chat_is_deleted_after_asking() {
    let p = Past::new("delete");
    let (id, undo) = p.with_undo();
    let other = p.here();
    let when = p.list().rows[0].when.clone();
    p.ask_delete(&id);
    let v = p.app.rt.block_on(p.app.handle.dialog()).unwrap();
    let facts: Vec<_> = v
        .facts
        .iter()
        .map(|f| (&*f.text, f.given.clone()))
        .collect();
    assert_eq!(
        facts,
        [
            ("첫 질문", vec!["질문".to_owned()]),
            ("시작한 때", vec![when]),
            ("폴더", vec![p.store.folder().to_owned()]),
            (
                "되돌리기에 쓰는 앞의 내용도 지웁니다. 다시 살릴 수 없습니다.",
                vec![]
            ),
            (
                "바뀐 파일은 그대로 둡니다. AI 서비스로 이미 보낸 내용은 지워지지 않습니다.",
                vec![]
            ),
        ]
    );
    let buttons: Vec<_> = v.buttons.iter().map(|b| (&*b.label, b.arms)).collect();
    assert_eq!(buttons, [("지우기", true), ("취소", false)]);
    p.app.press(Button::Choice(1));
    p.quiet();
    assert!(p.path(&id).exists() && undo.exists());

    p.ask_delete(&id);
    assert_eq!(p.agree(), gone(1));
    assert!(!p.path(&id).exists() && !undo.exists() && p.path(&other).exists());
    let v = p.view();
    assert_eq!((v.rows.len(), &v.rows[0].id), (1, &other));
}

/// 셀 때 있던 것만 지운다. 다른 창이 쓰는 것과 그 뒤에 생긴 것은 남는다.
#[test]
fn deleting_all_takes_only_what_was_counted() {
    let p = Past::new("delete-all");
    let (one, broken) = (p.here(), p.here());
    fs::write(p.path(&broken), "깨짐").unwrap();
    let (busy, mut journal) = p.store.start().unwrap();
    journal(r#"{"type":"user","n":0,"text":"CLI"}"#).unwrap();
    p.list();
    p.app.handle.sessions_delete_all();
    p.until("물음", |v| v.asking);
    assert_eq!(p.app.title(), "이 폴더의 세션 2개를 지울까요?");
    let v = p.app.rt.block_on(p.app.handle.dialog()).unwrap();
    assert_eq!(v.buttons[0].label, "2개 지우기");
    assert!(v.facts[0].given[0].ends_with("work"), "{:?}", v.facts);
    let later = p.here();
    assert_eq!(p.agree(), [2, 0, 1, 0]);
    let left = [&one, &broken, &busy, &later].map(|id| p.path(id).exists());
    assert_eq!(left, [false, false, true, true]);
}

/// 이 창의 대화는 화면이 무엇을 보내든 지우지 않는다 — 묻는 사이에 연 것도.
#[test]
fn the_chat_here_is_not_deleted() {
    let p = Past::new("delete-now");
    let (now, other) = (p.here(), p.here());
    p.list();
    p.ask_delete(&now);
    p.opened_here(&now);
    p.app.press(Button::Choice(0));
    let refused = || p.quiet().error.unwrap().text;
    assert_eq!(refused(), "새 세션을 시작한 뒤 지울 수 있습니다.");
    p.app.handle.sessions_find(String::new(), false);
    assert_eq!(p.quiet().error, None);
    p.app.handle.sessions_delete(now.clone());
    assert_eq!(refused(), "새 세션을 시작한 뒤 지울 수 있습니다.");
    p.app.handle.sessions_delete_all();
    p.until("물음", |v| v.asking);
    assert_eq!(p.app.title(), "이 폴더의 세션 1개를 지울까요?");
    assert_eq!(p.agree(), gone(1));
    assert!(p.path(&now).exists() && !p.path(&other).exists());
}

/// 안내대로 새 대화를 시작하면 앞의 대화를 지울 수 있다 — 목록을 다시 열지 않아도 다른 창의 것으로 보이지 않는다.
#[test]
fn the_chat_that_was_here_can_be_deleted() {
    let p = Past::new("delete-left");
    let (id, mut journal) = p.store.start().unwrap();
    journal(r#"{"type":"user","n":0,"text":"앞"}"#).unwrap();
    p.opened_here(&id);
    assert_eq!(p.list().rows[0].state, State::Now);
    drop(journal);
    p.app.handle.chat_new();
    p.until("떠남", |v| v.rows[0].state != State::Now);
    assert_eq!(p.view().rows[0].state, State::Ok);
    p.ask_delete(&id);
    assert_eq!(p.agree(), gone(1));
}

/// 폴더를 바꾸거나 다른 대화를 고르면 묻던 창을 거둔다. 이 폴더의 목록에 없는 것과, 찾는 동안의 "모두"는 묻지 않는다.
#[test]
fn a_question_that_lost_its_meaning_is_taken_back() {
    let p = Past::new("delete-moved");
    let other = p.root.join("other");
    let there = Store::new(&p.root.join("base"), other.to_str().unwrap()).unwrap();
    let far = Past::saved_in(&there, "http://127.0.0.1:1/v1");
    let id = p.here();
    p.list();
    for wrong in [&*far, "../../base/config", ""] {
        p.app.handle.sessions_delete(wrong.to_owned());
        p.quiet();
    }
    p.app.handle.sessions_find("질문".into(), false);
    p.app.handle.sessions_delete_all();
    assert_eq!(p.quiet().rows.len(), 1);

    p.ask_delete(&id);
    p.app.handle.sessions_open(id.clone());
    p.app.fake.wait(&format!("talk past {id} false"));
    p.quiet();
    p.app.talk(Msg::Opened(head()));

    p.ask_delete(&id);
    p.app.handle.chat_folder(other.to_str().unwrap().into());
    let v = p.until("바뀐 목록", |v| {
        !v.loading && v.rows.first().is_some_and(|r| r.id == far)
    });
    assert!(!v.asking && !v.deleting);
    p.quiet();
    assert!(p.path(&id).exists() && there.dir().join(format!("{far}.jsonl")).exists());
}

/// 답을 기다리는 확인은 지울지 묻는 창 앞에 선다.
#[test]
fn a_running_chat_asks_before_the_deletion() {
    let p = Past::new("delete-behind");
    let id = p.here();
    p.list();
    p.ask_delete(&id);
    let send = p.app.handle.chat_send("먼저".into(), None);
    p.app.rt.block_on(send).unwrap();
    p.app.talk(super::chat::asks(1));
    p.app
        .until("확인이 앞", |a| a.front().is_some_and(|t| t != FIRST));
    p.app.press(Button::Deny);
    p.app
        .until("지울지", |a| a.front().as_deref() == Some(FIRST));
    assert_eq!(p.agree(), gone(1));
}

/// 앞의 내용을 지우지 못했으면 지웠다고 하지 않는다. 대화가 남아 다시 지울 수 있다.
#[cfg(unix)]
#[test]
fn what_could_not_be_deleted_says_why() {
    use std::os::unix::fs::PermissionsExt;
    let p = Past::new("delete-stuck");
    let (id, undo) = p.with_undo();
    let mode = |m| fs::set_permissions(undo.join("blobs"), fs::Permissions::from_mode(m)).unwrap();
    p.list();
    p.ask_delete(&id);
    mode(0o500);
    let d = p.agree();
    mode(0o700);
    assert_eq!(d, [0, 0, 0, 1]);
    assert!(
        p.view()
            .deleted
            .unwrap()
            .why
            .is_some_and(|w| w.contains("되돌리기"))
    );
    assert_eq!(p.view().rows[0].id, id);
    p.ask_delete(&id);
    assert_eq!(p.agree(), gone(1));
}

/// 새로 찾거나 폴더를 옮기면 지운 결과는 없어진다. 지운 대화의 번호는 남아, 결과를 읽지 못한 화면도 탭을 닫는다.
#[test]
fn deleted_ids_survive_a_find() {
    let p = Past::new("delete-gone");
    let id = p.here();
    p.list();
    p.ask_delete(&id);
    assert_eq!(p.agree(), gone(1));
    assert_eq!(p.view().gone, vec![id.clone()]);
    p.app.handle.sessions_find("없는말".into(), true);
    let v = p.until("찾기", |v| !v.loading);
    assert_eq!((v.deleted, &v.gone), (None, &vec![id.clone()]));
    // 지울 것이 없는 지우기는 앞의 것을 지우지 않는다.
    p.app.handle.sessions_find(String::new(), false);
    p.until("찾기", |v| !v.loading);
    p.app.handle.sessions_delete_all();
    let v = p.until("지울 것이 없음", |v| v.deleted.is_some());
    assert_eq!(v.gone, [id]);
}

/// 백업에서 되살린 세션은 다시 찾으면 목록에 돌아온다.
#[test]
fn a_restored_session_comes_back() {
    let p = Past::new("delete-restored");
    let (id, _other) = (p.here(), p.here());
    let saved = fs::read(p.path(&id)).unwrap();
    p.list();
    p.ask_delete(&id);
    assert_eq!(p.agree(), gone(1));
    let v = p.view();
    assert_eq!(v.gone, vec![id.clone()]);
    assert!(v.rows.iter().all(|r| r.id != id));
    // 되살리지 않고 다시 찾아도 그대로다.
    p.app.handle.sessions_find(String::new(), true);
    let v = p.until("찾기", |v| !v.loading);
    assert_eq!(v.gone, vec![id.clone()]);
    // 파일을 되살리고 찾으면 돌아온다.
    fs::write(p.path(&id), saved).unwrap();
    p.app.handle.sessions_find(String::new(), true);
    let v = p.until("되살림", |v| {
        !v.loading && v.rows.iter().any(|r| r.id == id)
    });
    assert_eq!(v.gone, Vec::<String>::new());
}
