#![allow(clippy::unwrap_used)]
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use omk_desk::early::From;
use omk_desk::providers::{KeySource, Provider};
use serde_json::json;

use super::*;
use crate::l10n::Lang;

struct Pc {
    root: PathBuf,
    ctx: Context,
    store: Store,
    now: SystemTime,
    /// 고른 연결.
    link: std::cell::RefCell<Provider>,
    /// 앱이 아는 비밀.
    secrets: Vec<String>,
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn pc(tag: &str) -> Pc {
    let root = std::env::temp_dir().join(format!("omk-app-sessions-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for d in [".openmake", "work"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    // 세션 파일에는 링크를 푼 경로가 적힌다. macOS 의 임시 폴더는 링크다.
    let root = PathBuf::from(omk_bridge_core::realpath::native(root.to_str().unwrap()).unwrap());
    let ctx = Context {
        home: root.to_str().unwrap().to_owned(),
        dir: root.join(".openmake"),
        insecure_http: false,
    };
    let store = Store::new(&ctx.dir, root.join("work").to_str().unwrap()).unwrap();
    Pc {
        root,
        ctx,
        store,
        now: SystemTime::now(),
        link: std::cell::RefCell::new(link("a", "https://a.example.com/v1")),
        secrets: vec!["sk-test-SYNTH".to_owned()],
    }
}

impl Pc {
    fn path(&self, id: &str) -> PathBuf {
        self.store.dir().join(format!("{id}.jsonl"))
    }

    /// 닫은 대화 하나 — `ago` 초 전에 마지막으로 썼다.
    fn saved(&self, ago: u64, said: &[&str]) -> String {
        let (id, mut journal) = self.store.start().unwrap();
        for (n, text) in said.iter().enumerate() {
            let line = match n % 2 {
                0 => json!({"type": "user", "n": n, "text": text}),
                _ => json!({"type": "assistant", "n": n, "text": text, "tool_calls": []}),
            };
            journal(&line.to_string()).unwrap();
        }
        drop(journal);
        let f = fs::File::options()
            .append(true)
            .open(self.path(&id))
            .unwrap();
        f.set_modified(self.now - Duration::from_secs(ago)).unwrap();
        id
    }

    fn run(&self, job: Job) -> Done {
        let folder = self.root.join("work");
        Reader {
            ctx: &self.ctx,
            folder: folder.to_str().unwrap(),
            secrets: self.secrets.clone(),
            env: &|_| None,
            notes: &Quiet,
        }
        .run(job, |_| self.ready())
    }

    fn ready(&self) -> Ready {
        Ready::Go {
            provider: self.link.borrow().clone(),
            home: false,
            shared: false,
        }
    }

    /// 고른 연결을 바꾼다.
    fn choose(&self, name: &str, url: &str) {
        *self.link.borrow_mut() = link(name, url);
    }

    /// 일을 끝까지 돌린다. 일이 아닌 할 일이 나오면 그것을 준다.
    fn drive(&self, s: &mut Sessions, mut step: Step) -> Step {
        while let Step::Work(turn, job) = step {
            step = s.done(turn, self.run(job));
        }
        step
    }

    fn listed(&self) -> Sessions {
        let mut s = Sessions::default();
        let step = s.find("", false);
        assert!(view(&s).loading);
        assert!(matches!(self.drive(&mut s, step), Step::None));
        assert!(!view(&s).loading);
        s
    }
}

fn link(name: &str, url: &str) -> Provider {
    Provider {
        name: name.to_owned(),
        base_url: url.to_owned(),
        key: KeySource::None,
        model: None,
        context_tokens: None,
        models: std::collections::BTreeMap::new(),
        usage_in_stream: true,
    }
}

/// 줄인 폴더. 나누는 글자는 OS 의 것이다.
fn short(name: &str) -> String {
    format!("~{}{name}", std::path::MAIN_SEPARATOR)
}

fn view(s: &Sessions) -> View {
    s.view("~/work", None, &Strings::new(Lang::De))
}

fn german(k: &str) -> Line {
    Strings::new(Lang::De).get(k).into()
}

/// 폴더가 없어지면 목록도 앱의 말로 말한다.
#[test]
fn a_list_that_cannot_be_read_says_why() {
    let p = pc("list-why");
    let mut s = Sessions::default();
    let step = s.find("", false);
    fs::remove_dir_all(p.store.folder()).unwrap();
    assert!(matches!(p.drive(&mut s, step), Step::None));
    let e = view(&s).error.unwrap();
    assert_eq!(e.text, german("chat.past.failed").text);
    let from = german("said.from.why").text;
    assert!(matches!(&e.given[..], [g] if g.from.as_ref() == Some(&from) && !g.text.is_empty()));
}

fn ids(s: &Sessions) -> Vec<String> {
    view(s).rows.into_iter().map(|r| r.id).collect()
}

/// 마지막에 쓴 것부터 50개씩. 더 보는 사이에 다른 대화가 맨 앞에 와도 빠지거나 겹치지 않는다.
#[test]
fn fifty_at_a_time_from_the_last_used() {
    let p = pc("pages");
    let s = p.listed();
    assert_eq!(
        (view(&s).rows.len(), view(&s).more, view(&s).error),
        (0, false, None)
    );

    let all: Vec<String> = (0..101).map(|n| p.saved(n + 10, &["질문", "답"])).collect();
    let mut s = p.listed();
    assert_eq!(ids(&s), all[..50]);
    assert!(view(&s).more);
    p.saved(0, &["새로 쓴 것"]);
    for (upto, more) in [(100, true), (101, false)] {
        let step = s.more();
        // 읽는 동안 또 눌러도 한 번만 읽는다.
        assert!(matches!(s.more(), Step::None));
        assert!(matches!(p.drive(&mut s, step), Step::None));
        assert_eq!((ids(&s), view(&s).more), (all[..upto].to_vec(), more));
    }
    assert!(matches!(s.more(), Step::None));

    // 꼭 50개면 더 볼 것이 없다.
    let p = pc("exact");
    (0..50).for_each(|n| drop(p.saved(n, &["질문"])));
    assert_eq!(
        (view(&p.listed()).rows.len(), view(&p.listed()).more),
        (50, false)
    );
}

#[test]
fn each_row_says_whether_it_can_be_opened() {
    let p = pc("states");
    let ok = p.saved(30, &["첫 질문", "답", "둘째"]);
    let broken = p.saved(20, &["질문"]);
    fs::write(p.path(&broken), "깨진 글\n").unwrap();
    let (busy, mut journal) = p.store.start().unwrap();
    journal(r#"{"type":"user","n":0,"text":"쓰는 중"}"#).unwrap();

    let rows = view(&p.listed()).rows;
    let row = |id: &str| rows.iter().find(|r| r.id == id).unwrap();
    assert_eq!(rows.len(), 3);
    let r = row(&ok);
    assert_eq!(
        (r.title.as_str(), r.turns, r.state, &r.why),
        ("첫 질문", 2, State::Ok, &None)
    );
    assert!(r.when.contains('/') && r.when.contains(':'));
    assert_eq!((row(&busy).state, &row(&busy).why), (State::Busy, &None));
    #[cfg(unix)]
    assert_eq!(row(&busy).title, "쓰는 중");
    let r = row(&broken);
    assert_eq!((r.state, r.title.as_str()), (State::Broken, ""));
    assert!(!r.why.as_deref().unwrap().is_empty());

    // 보는 것이 쓰던 창을 막지 않고, 다 쓰면 열린다.
    journal(r#"{"type":"assistant","n":1,"text":"답","tool_calls":[]}"#).unwrap();
    assert!(p.store.resume(&busy).is_err());
    drop(journal);
    let rows = view(&p.listed()).rows;
    assert_eq!(rows.iter().find(|r| r.id == busy).unwrap().state, State::Ok);
    assert!(p.store.resume(&busy).is_ok());
}

/// 제목은 한 줄이고, 화면을 고치거나 방향을 뒤집는 글자가 없다.
#[test]
fn a_title_is_one_plain_line() {
    let q = "  한 줄\r\n둘\t셋\u{1b}[31m \u{202e}거꾸로\u{2066}\u{200b} \u{7}끝 👩\u{200d}💻\n";
    assert_eq!(title(q), "한 줄 둘 셋[31m 거꾸로 끝 👩\u{200d}💻");
    assert_eq!(title("\u{202e}\u{200b}\n"), "");
    assert_eq!(title(&"가".repeat(60)), "가".repeat(60));
    assert_eq!(title(&"가".repeat(61)), format!("{}…", "가".repeat(60)));
    // 두 단위짜리 글자의 가운데서 자르지 않는다.
    assert_eq!(
        title(&format!("a{}", "😀".repeat(40))),
        format!("a{}…", "😀".repeat(29))
    );
    let p = pc("title");
    p.saved(0, &["키는 sk-test-SYNTH\n<b>굵게</b>\u{202e}"]);
    let title = &view(&p.listed()).rows[0].title;
    assert!(
        title.ends_with(" <b>굵게</b>") && !title.contains("SYNTH"),
        "{title}"
    );
}

/// 가운데에 숨은 글자가 낀 비밀은 그 글자를 빼면 온전해진다. 숨은 글자가 든 채로 적힌 비밀도 가린다.
#[test]
fn a_secret_split_by_hidden_characters_stays_hidden() {
    let mut p = pc("split");
    p.secrets = vec!["sk-test-SYNTH".to_owned(), "sk-\u{200b}odd".to_owned()];
    p.saved(
        0,
        &[
            "키 sk-te\u{200b}st-SYNTH 와 sk-\u{200b}odd 를 써",
            "답 sk-test-\u{2060}SYNTH 와 sk-\u{200b}odd 끝",
        ],
    );
    let mut s = p.listed();
    let title = view(&s).rows[0].title.clone();
    assert!(
        title.starts_with("키 ") && title.ends_with(" 를 써"),
        "{title}"
    );
    let step = s.find("끝", false);
    assert!(matches!(p.drive(&mut s, step), Step::None));
    let v = view(&s);
    let hit = v.rows[0].hit.as_ref().unwrap();
    // 앞의 글은 폭에 맞춰 잘린다. 가린 다음에 자르므로 자른 끝에 비밀의 조각이 남지 않는다.
    assert!(hit.before.contains(" 와 "), "{}", hit.before);
    for shown in [&title, &hit.before] {
        assert!(
            !shown.contains("SYNTH") && !shown.contains("odd"),
            "{shown}"
        );
    }
}

#[test]
fn finding_follows_the_rules_of_the_cli() {
    let p = pc("find");
    let old = p.saved(30, &["로그인 오류를 고쳐", "고쳤습니다"]);
    let new = p.saved(20, &["다른 일", "로그 인\u{202e} 화면의 오류입니다"]);
    p.saved(10, &["로그인만"]);
    let broken = p.saved(5, &["로그인 오류"]);
    fs::write(p.path(&broken), "x\n").unwrap();
    let mut s = p.listed();
    assert_eq!(view(&s).rows.len(), 4);
    let mut find = |words: &str| {
        let step = s.find(words, false);
        assert!(matches!(p.drive(&mut s, step), Step::None));
        view(&s)
    };
    let v = find(" 로그인 오류 ");
    let got: Vec<_> = v.rows.iter().map(|r| r.id.clone()).collect();
    assert_eq!(
        (got, v.skipped, v.words.as_str()),
        (vec![new, old], 1, "로그인 오류")
    );
    let hit = v.rows[0].hit.as_ref().unwrap();
    assert_eq!(
        (hit.who, [&*hit.before, &*hit.word, &*hit.after]),
        ("model", ["", "로그 인", " 화면의 오류입니다"])
    );
    assert_eq!(v.rows[1].hit.as_ref().unwrap().who, "user");
    assert_eq!(find("SYNTH").rows.len(), 0);
    // 찾을 말이 없는 글은 앞의 목록을 두고 까닭을 말한다. 비우면 모두다.
    find("로그인 오류");
    let v = find("\"\"");
    assert_eq!(
        (v.rows.len(), v.error),
        (2, Some(german("chat.past.noWords")))
    );
    let v = find("");
    assert_eq!((v.rows.len(), v.skipped, v.error), (4, 0, None));
    assert!(v.rows.iter().all(|r| r.hit.is_none()));
}

/// 늦게 온 앞의 결과가 새 목록을 덮지 않는다.
#[test]
fn a_late_page_is_dropped() {
    let p = pc("late");
    p.saved(1, &["하나"]);
    let mut s = Sessions::default();
    let Step::Work(first, job) = s.find("", false) else {
        panic!("읽지 않았다");
    };
    let late = p.run(job);
    let step = s.find("없는 말", false);
    assert!(matches!(s.done(first, late), Step::None));
    assert!(view(&s).loading && view(&s).rows.is_empty());
    assert!(matches!(p.drive(&mut s, step), Step::None));
    assert!(!view(&s).loading && view(&s).rows.is_empty());
}

/// 다른 곳으로 잇게 되면 먼저 묻는다. 묻고 거절하는 동안 세션 파일은 그대로다.
#[test]
fn another_place_is_asked_about_before_anything_is_opened() {
    let p = pc("open");
    let id = {
        let (id, mut journal) = p.store.start().unwrap();
        for line in [
            json!({"type": "link", "provider": "a", "dest": "https://a.example.com/v1"}),
            json!({"type": "user", "n": 0, "text": "하나"}),
        ] {
            journal(&line.to_string()).unwrap();
        }
        id
    };
    let kept = || {
        let changed = fs::metadata(p.path(&id)).unwrap().modified().unwrap();
        (fs::read(p.path(&id)).unwrap(), changed)
    };
    let before = kept();
    let mut s = p.listed();

    let step = s.open(&id);
    let Step::Open(o) = p.drive(&mut s, step) else {
        panic!("같은 곳인데 물었다");
    };
    assert_eq!((&o.id, o.agreed, o.ready), (&id, None, p.ready()));

    p.choose("b", "https://b.example.com/v1");
    let ask = |s: &mut Sessions| {
        let step = s.open(&id);
        let Step::Ask(moves) = p.drive(s, step) else {
            panic!("묻지 않았다");
        };
        assert!(s.is_asking());
        let v = view(s);
        assert_eq!((v.opening.as_ref(), v.asking), (Some(&id), true));
        moves
    };
    let moves = ask(&mut s);
    let from = From::At("https://a.example.com/v1".into());
    let there = "https://b.example.com/v1";
    assert_eq!((&moves.from, &*moves.to), (&from, there));
    s.refused();
    assert!(!s.is_asking() && view(&s).opening.is_none());
    assert!(matches!(s.agreed(), Step::None));
    assert_eq!(before, kept());

    ask(&mut s);
    let step = s.agreed();
    // 답한 뒤 다시 보는 동안의 두 번째 답은 아무것도 아니다.
    assert!(matches!(s.agreed(), Step::None));
    let Step::Open(o) = p.drive(&mut s, step) else {
        panic!("허락했는데 열지 않았다");
    };
    assert_eq!((o.agreed, o.ready), (Some(moves), p.ready()));

    // 묻는 사이에 고른 연결이 바뀌면 그 허락을 쓰지 않는다.
    ask(&mut s);
    p.choose("c", "https://c.example.com");
    let step = s.agreed();
    let Step::Ask(again) = p.drive(&mut s, step) else {
        panic!("바뀐 곳을 묻지 않았다");
    };
    assert_eq!(again.to, "https://c.example.com");

    // 묻는 사이에 지워졌으면 열지 않고 까닭을 말한다.
    fs::remove_file(p.path(&id)).unwrap();
    let step = s.agreed();
    assert!(matches!(p.drive(&mut s, step), Step::None));
    assert!(view(&s).error.is_some() && view(&s).opening.is_none());
}

/// 쓰는 중이거나 깨졌거나 이 폴더에 없는 것은 묻지 않고 까닭을 말한다.
#[test]
fn a_conversation_that_cannot_be_opened_says_why() {
    let p = pc("why");
    let broken = p.saved(2, &["질문"]);
    fs::write(p.path(&broken), "깨진 글\n").unwrap();
    let (busy, mut journal) = p.store.start().unwrap();
    journal(r#"{"type":"user","n":0,"text":"쓰는 중"}"#).unwrap();
    let mut s = p.listed();
    let mut why = |id: &str| {
        let step = s.open(id);
        assert!(matches!(p.drive(&mut s, step), Step::None));
        assert!(!s.is_asking());
        view(&s).error.unwrap()
    };
    // 앱의 말로 말하고, 앱이 모르는 까닭만 엔진의 글을 제 칸에 인용한다.
    assert_eq!(why(&busy), german("said.sessionBusy"));
    for none in ["../../etc/passwd", "00000000-0000-4000-8000-000000000000"] {
        assert_eq!(why(none), german("said.sessionGone"));
    }
    let broken = why(&broken);
    assert_eq!(broken.text, german("said.sessionUnopened").text);
    assert!(matches!(&broken.given[..], [g] if g.text.contains("첫 줄") && !g.run));
}

/// 보는 사이에 거두면 늦게 온 답이 대화를 열지도 묻지도 않는다.
#[test]
fn an_opening_taken_back_stays_taken_back() {
    let p = pc("back");
    let id = p.saved(0, &["질문"]);
    let mut s = p.listed();
    for back in [Sessions::refused, |s: &mut Sessions| drop(s.moved())] {
        for url in ["https://a.example.com", "https://b.example.com"] {
            p.choose("a", url);
            let Step::Work(turn, job) = s.open(&id) else {
                panic!("보지 않았다");
            };
            let late = p.run(job);
            back(&mut s);
            assert!(matches!(s.done(turn, late), Step::None));
            assert!(!s.is_asking());
        }
    }
}

/// 이 창의 대화는 쓰는 중이나 깨진 것이 아니라 지금 것이다.
#[test]
fn the_conversation_here_is_told_apart() {
    let p = pc("now");
    let (id, mut journal) = p.store.start().unwrap();
    journal(r#"{"type":"user","n":0,"text":"여기"}"#).unwrap();
    let s = p.listed();
    let state = |now| s.view("", now, &Strings::new(Lang::Ko)).rows[0].state;
    assert_eq!(
        (state(None), state(Some("다른 것")), state(Some(&id))),
        (State::Busy, State::Busy, State::Now)
    );
}

/// 모두 지울 것을 세어 묻는 데까지.
fn counted(p: &Pc, s: &mut Sessions) -> Doomed {
    let Step::Work(turn, job) = s.delete_all(None) else {
        panic!("세지 않았다");
    };
    match s.done(turn, p.run(job)) {
        Step::AskDelete(d) => d,
        _ => panic!("묻지 않았다"),
    }
}

/// 물은 뒤 폴더를 바꿔도 물은 폴더의 것만 지운다. 바꾼 폴더에 같은 id 가 있어도 그대로다.
#[test]
fn what_was_asked_is_what_is_deleted() {
    let p = pc("bound");
    let id = p.saved(0, &["질문"]);
    let mut s = p.listed();
    let d = counted(&p, &mut s);
    assert_eq!((&d.ids, d.busy), (&vec![id.clone()], 0));
    let Step::Work(_, job) = s.delete_agreed(d, None) else {
        panic!("지우지 않았다");
    };
    let other = p.root.join("other");
    fs::create_dir_all(&other).unwrap();
    let there = Store::new(&p.ctx.dir, other.to_str().unwrap()).unwrap();
    fs::create_dir_all(there.dir()).unwrap();
    let twin = there.dir().join(format!("{id}.jsonl"));
    fs::copy(p.path(&id), &twin).unwrap();
    let done = Reader {
        ctx: &p.ctx,
        folder: other.to_str().unwrap(),
        secrets: Vec::new(),
        env: &|_| None,
        notes: &Quiet,
    }
    .run(job, |_| p.ready());
    let Done::Deleted(Ok(done)) = done else {
        panic!("지우기의 답이 아니다");
    };
    assert_eq!((done.gone, &done.ids), (1, &vec![id.clone()]));
    assert_eq!(done.folder, Some(short("work")));
    assert!(twin.exists() && !p.path(&id).exists());
}

/// 거두거나 폴더를 옮긴 뒤에 온 셈은 묻지 않고, 한 번 답한 물음으로 두 번 지우지 않는다. 지우는 중인 것은 거두지 못한다.
#[test]
fn a_deletion_taken_back_stays_taken_back() {
    let p = pc("undelete");
    p.saved(0, &["질문"]);
    let mut s = p.listed();
    for back in [Sessions::refused, |s: &mut Sessions| drop(s.moved())] {
        let Step::Work(turn, job) = s.delete_all(None) else {
            panic!("세지 않았다");
        };
        let late = p.run(job);
        back(&mut s);
        assert!(matches!(s.done(turn, late), Step::None));
        assert!(!s.is_asking_delete() && !view(&s).deleting);
    }
    let d = counted(&p, &mut s);
    assert!(view(&s).asking && view(&s).deleting);
    assert!(matches!(s.delete_agreed(d.clone(), None), Step::Work(..)));
    s.refused();
    assert!(s.is_deleting() && !view(&s).asking);
    assert!(matches!(s.delete_agreed(d, None), Step::None));
}

/// 세는 사이에 다른 것을 고르면 늦게 온 셈은 그 물음을 건드리지 않는다.
#[test]
fn a_late_count_leaves_the_next_question_alone() {
    let p = pc("late-count");
    let id = p.saved(0, &["질문"]);
    let mut s = p.listed();
    let Step::Work(turn, job) = s.delete_all(None) else {
        panic!("세지 않았다");
    };
    s.refused();
    let Step::AskDelete(d) = s.delete(&id) else {
        panic!("묻지 않았다");
    };
    assert!(matches!(s.done(turn, p.run(job)), Step::None));
    assert!(s.is_asking_delete());
    assert!(matches!(s.delete_agreed(d, None), Step::Work(..)));
}

/// 지우는 사이에 폴더를 옮겨도 결과를 말한다. 어느 폴더의 것인지도 함께다.
#[test]
fn the_end_of_a_deletion_is_told_after_moving() {
    let p = pc("delete-move");
    let id = p.saved(0, &["질문"]);
    let mut s = p.listed();
    let d = counted(&p, &mut s);
    let Step::Work(turn, job) = s.delete_agreed(d, None) else {
        panic!("지우지 않았다");
    };
    let step = s.moved();
    assert!(view(&s).deleting);
    assert!(matches!(p.drive(&mut s, step), Step::None));
    // 그사이 다른 창이 지웠다.
    p.store.delete(&id).unwrap();
    let step = s.done(turn, p.run(job));
    assert!(matches!(p.drive(&mut s, step), Step::None));
    let v = view(&s);
    assert!(!v.deleting);
    assert_eq!(v.gone, [id]);
    assert_eq!(
        serde_json::to_value(v.deleted).unwrap(),
        json!({"folder": short("work"), "gone": 0, "missing": 1, "busy": 0, "failed": 0, "why": null})
    );
}

/// 모든 폴더의 목록에서는 그 줄의 폴더에서 지운다. 폴더가 없어졌거나 읽지 못하는 것도 지운다. "모두"는 고른 폴더의 것만이다.
#[test]
fn a_row_is_deleted_from_its_own_folder() {
    let p = pc("delete-far");
    let there = p.root.join("blog");
    fs::create_dir(&there).unwrap();
    let store = Store::new(&p.ctx.dir, there.to_str().unwrap()).unwrap();
    let make = || {
        let (id, mut journal) = store.start().unwrap();
        journal(r#"{"type":"user","n":0,"text":"저기"}"#).unwrap();
        id
    };
    let (far, broken) = (make(), make());
    let path = |id: &str| store.dir().join(format!("{id}.jsonl"));
    fs::write(path(&broken), "깨짐").unwrap();
    fs::remove_dir(&there).unwrap();
    let here = p.saved(0, &["여기"]);
    let f = fs::File::options()
        .append(true)
        .open(p.path(&here))
        .unwrap();
    f.set_modified(SystemTime::now() + Duration::from_secs(60))
        .unwrap();
    drop(f);
    let mut s = Sessions::default();
    let step = s.find("", true);
    assert!(matches!(p.drive(&mut s, step), Step::None));
    // 맨 앞은 고른 폴더의 것이다.
    assert_eq!((ids(&s).len(), &ids(&s)[0]), (3, &here));

    for (id, folder, title) in [(&far, Some(short("blog")), "저기"), (&broken, None, "")] {
        let Step::AskDelete(d) = s.delete(id) else {
            panic!("묻지 않았다");
        };
        assert_eq!(d.folder, folder);
        assert_eq!(d.one.as_ref().unwrap().title, title);
        let step = s.delete_agreed(d, None);
        assert!(matches!(p.drive(&mut s, step), Step::None));
        assert_eq!(view(&s).deleted.unwrap().ids, std::slice::from_ref(id));
        assert!(!path(id).exists());
    }

    let far = make();
    let d = counted(&p, &mut s);
    assert_eq!((&d.ids, &d.folder), (&vec![here], &Some(short("work"))));
    let step = s.delete_agreed(d, None);
    assert!(matches!(p.drive(&mut s, step), Step::None));
    assert_eq!(ids(&s), [far]);
    // 고른 폴더에 남은 것이 없으면 묻지 않고 그렇다고 답한다.
    let step = s.delete_all(None);
    assert!(matches!(p.drive(&mut s, step), Step::None));
    let none = Deleted {
        folder: Some(short("work")),
        ..Deleted::default()
    };
    assert_eq!(view(&s).deleted, Some(none));
}

/// 화면으로 가는 값의 꼴.
#[test]
fn what_the_screen_gets() {
    let p = pc("json");
    let id = p.saved(0, &["질문"]);
    let mut v = serde_json::to_value(view(&p.listed())).unwrap();
    v["rows"][0]["when"] = json!("12/29 00:43");
    assert_eq!(
        v,
        json!({"folder": "~/work", "opening": null, "deleting": false, "asking": false, "opened": 0, "deleted": null, "gone": [], "all": false, "words": "", "more": false, "loading": false, "skipped": 0, "error": null, "rows": [
            {"id": id, "folder": {"name": "work", "short": short("work")}, "title": "질문", "when": "12/29 00:43", "turns": 1, "state": "ok", "why": null, "hit": null}
        ]})
    );
    assert_eq!(
        serde_json::to_value([State::Now, State::Busy, State::Broken]).unwrap(),
        json!(["now", "busy", "broken"])
    );
}

/// 이름이 `local` 인 서버의 대화를 이 PC 의 것이라고 하지 않는다.
#[test]
fn a_past_chat_with_a_server_named_local_is_not_from_this_pc() {
    let p = pc("named-local");
    let host = |url: &str| {
        let (id, mut journal) = p.store.start().unwrap();
        for line in [
            json!({"type": "link", "provider": "a", "dest": url}),
            json!({"type": "user", "n": 0, "text": "하나"}),
        ] {
            journal(&line.to_string()).unwrap();
        }
        drop(journal);
        let Done::Read(Ok(shown)) = p.run(Job::Read(id, None)) else {
            panic!("읽지 못했다");
        };
        serde_json::to_value(&shown).unwrap()["head"]["host"].take()
    };
    assert_eq!(host("http://127.0.0.1:1/v1"), "local");
    assert_eq!(host("https://local/v1"), "local.");
}

/// 모든 폴더의 것을 최근에 쓴 것부터 준다. 없어진 폴더의 것은 볼 수만 있다.
#[test]
fn every_folder_in_one_list() {
    let p = pc("every");
    let there = p.root.join("blog");
    fs::create_dir(&there).unwrap();
    let store = Store::new(&p.ctx.dir, there.to_str().unwrap()).unwrap();
    let here = p.saved(60, &["여기"]);
    let (far, mut journal) = store.start().unwrap();
    for line in [
        json!({"type": "link", "provider": "a", "dest": "https://a.example.com:8443/v1"}),
        json!({"type": "user", "n": 0, "text": "저기 sk-test-SYNTH", "model": "m-sk-test-SYNTH"}),
        json!({"type": "assistant", "n": 1, "text": "답 sk-test-SYNTH\u{202e}", "tool_calls": [
            {"id": "c1", "name": "exec", "arguments": "{\"command\":\"echo sk-test-SYNTH\"}"}
        ]}),
        json!({"type": "tool", "n": 2, "call_id": "c1", "content": "종료 코드: 0\nsk-test-SYNTH"}),
        json!({"type": "end", "how": "stopped"}),
        json!({"type": "todo", "items": [{"state": "doing", "text": "할 일 sk-test-SYNTH"}]}),
    ] {
        journal(&line.to_string()).unwrap();
    }
    let mut s = Sessions::default();
    let list = |s: &mut Sessions, words: &str, all| {
        let step = s.find(words, all);
        assert!(matches!(p.drive(s, step), Step::None));
        view(s)
    };
    assert_eq!(list(&mut s, "", false).rows.len(), 1);
    let v = list(&mut s, "", true);
    let got: Vec<_> = v.rows.iter().map(|r| (&*r.id, r.state)).collect();
    assert_eq!(got, [(&*far, State::Busy), (&*here, State::Ok)]);
    let place = |n: usize| v.rows[n].folder.clone().unwrap();
    assert_eq!((&*place(0).name, &*place(1).name), ("blog", "work"));
    assert!(v.all && !place(0).gone);
    assert_eq!(ids(&s).len(), 2);
    assert_eq!(list(&mut s, "저기", true).rows.len(), 1);
    // 고른 폴더가 바뀌어도 모든 폴더의 목록은 그대로다.
    assert!(matches!(s.moved(), Step::None));
    assert_eq!(view(&s).words, "저기");

    let read = |id: &str, before| match p.run(Job::Read(id.to_owned(), before)) {
        Done::Read(r) => r,
        _ => panic!("읽기의 답이 아니다"),
    };
    // 쓰는 중인 것도 읽는다(Windows 는 쓰는 중인 파일을 읽지 못한다).
    if cfg!(not(windows)) {
        assert!(read(&far, None).is_ok());
    }
    drop(journal);
    fs::remove_dir(&there).unwrap();
    let shown = read(&far, None).unwrap();
    let v = serde_json::to_value(&shown).unwrap();
    let text = v.to_string();
    assert!(
        !text.contains("SYNTH") && !text.contains('\u{202e}'),
        "{text}"
    );
    assert_eq!(
        (&v["head"]["short"], &v["head"]["host"], &v["head"]["gone"]),
        (&json!(short("blog")), &json!("a.example.com"), &json!(true))
    );
    let model = v["head"]["model"].as_str().unwrap();
    assert!(model.starts_with("m-"), "{model}");
    assert_eq!((&v["ended"], v.get("error")), (&json!("stopped"), None));
    assert_eq!(
        (shown.blocks.len(), shown.more, shown.todos.len()),
        (3, false, 1)
    );
    // 한 일도 이어 연 대화와 같은 줄로 보인다.
    assert_eq!(v["blocks"][2]["name"], "exec", "{text}");
    assert!(v["blocks"][2]["shown"].as_str().unwrap().contains("echo"));
    assert_eq!(v["blocks"][2]["code"], 0);
    assert_eq!(v["blocks"][2]["detail"], true);
    // 펴 본 것에서도 비밀을 가린다.
    let part = Part::Tool(v["blocks"][2]["id"].as_u64().unwrap());
    let open = |id: &str, part| p.run(Job::Open(id.to_owned(), part, Strings::new(Lang::Ko)));
    let Done::Open(Ok(Got::Tool(work))) = open(&far, part.clone()) else {
        panic!("펴지 못했다");
    };
    let output = work.output.unwrap();
    assert!(
        output.starts_with("종료 코드: 0") && !output.contains("SYNTH"),
        "{output}"
    );

    let step = s.open(&far);
    assert!(matches!(p.drive(&mut s, step), Step::None));
    assert_eq!(view(&s).error, Some(german("said.sessionFolderGone")));
    let v = list(&mut s, "", true);
    assert!(v.rows[0].folder.as_ref().unwrap().gone);
    for none in ["../../etc/passwd", "00000000-0000-4000-8000-000000000000"] {
        assert!(read(none, None).is_err());
        assert!(matches!(open(none, part.clone()), Done::Open(Err(_))));
    }
}

/// 긴 대화는 뒤에서부터 나눠 읽는다. 나누는 크기는 열린 대화와 같다.
#[test]
fn a_long_conversation_is_read_in_pages() {
    let p = pc("long");
    let said: Vec<String> = (0..450).map(|n| format!("글 {n}")).collect();
    let said: Vec<&str> = said.iter().map(String::as_str).collect();
    let id = p.saved(0, &said);
    let (mut before, mut sizes, mut all) = (None, vec![], 0);
    loop {
        let Done::Read(Ok(shown)) = p.run(Job::Read(id.clone(), before)) else {
            panic!("읽지 못했다");
        };
        sizes.push(shown.blocks.len());
        all += shown.blocks.len();
        before = shown.blocks.first().map(Block::id);
        if !shown.more {
            break;
        }
    }
    assert_eq!((sizes, all), (vec![200, 100, 100, 50], 450));
}

/// 대화 1,000개(하나에 약 18KB)의 시간 — `--ignored --nocapture` 로 잰다.
#[test]
#[ignore = "시간을 재는 것"]
fn a_thousand_conversations() {
    let p = pc("thousand");
    let answer = "긴 답입니다. ".repeat(500);
    let talk = ["질문", &answer, "또", &answer];
    (0..1000).for_each(|n| drop(p.saved(n, &talk)));
    let size = fs::metadata(p.path(&p.store.last().unwrap().unwrap()))
        .unwrap()
        .len();
    let mut s = Sessions::default();
    let mut timed = |what: &str, step: fn(&mut Sessions) -> Step| {
        let at = Instant::now();
        let step = step(&mut s);
        let _ = p.drive(&mut s, step);
        eprintln!(
            "TIME {what}: {:?} ({}개)",
            at.elapsed(),
            view(&s).rows.len()
        );
    };
    eprintln!("TIME 파일 하나 {size} 바이트");
    timed("첫 50개", |s| s.find("", false));
    timed("더 보기", Sessions::more);
    timed("맞는 것이 없는 찾기(모두 읽음)", |s| {
        s.find("없는말", false)
    });
}
