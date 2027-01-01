//! 엔진을 가짜 모델 서버에 붙여 본다. 홈과 작업 폴더는 임시 폴더다. 엔진이 다는 패닉 훅은 프로세스에 하나라 여기서는 실패의 글 대신 자리만 찍힌다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use omk_agent::{ChangeTold, Finish, Whole};
use omk_app_core::agent::{Args, End, Engine, FindKey, Msg, Open, Sink};
use omk_app_core::chat::changes::{FileState, UndoneState};
use omk_app_core::chat::compare::{Changed, Diff, Line as Row};
use omk_app_core::chat::model::{
    Action, ChangeKind, Finished, Link, Said, Sandbox, Todo, TodoState, ToolState, Update,
};
use omk_app_core::chat::work::{Blobs, Detail, Ended, Op, Work};
use omk_app_core::dialog::{Answer, Ask};
use omk_app_core::files::{Page, Paths, Tree};
use omk_app_core::keys::Secret;
use omk_app_core::l10n::{Lang, Line, Strings};
use omk_app_core::look::Lost;
use omk_bridge_conn::runtime::named_runtime;
use omk_desk::context::Context;
use omk_desk::desk::Start;
use omk_desk::early::{Early, From, Move};
use omk_desk::providers::{KeySource, Provider};
use omk_desk::sessions::Store;
use omk_desk::undo_store::UndoStore;
use omk_fake_model::{Reply, Seen, asks, call, delta, plain, reply, says, serve as model, sse};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Runtime;

#[path = "engine/called.rs"]
mod called;
#[cfg(target_os = "macos")]
#[path = "engine/children.rs"]
mod children;
#[cfg(unix)]
#[path = "engine/kit.rs"]
mod kit;
#[path = "engine/limits.rs"]
mod limits;
#[path = "engine/overlap.rs"]
mod overlap;
#[path = "engine/settled.rs"]
mod settled;

/// 하나를 기다리는 상한. 바쁜 장비에서도 넘지 않을 만큼 길다.
const WAIT: Duration = Duration::from_secs(20);

struct Bed {
    root: PathBuf,
    rt: Runtime,
}

impl Drop for Bed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Bed {
    fn new(tag: &str) -> Bed {
        let root = std::env::temp_dir().join(format!("omk-engine-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home/.openmake")).unwrap();
        std::fs::create_dir_all(root.join("work")).unwrap();
        Bed {
            root,
            rt: named_runtime("omk-app-work-test").unwrap(),
        }
    }

    fn work(&self, name: &str) -> PathBuf {
        self.root.join("work").join(name)
    }

    /// 모델 목록 뒤에 이 답들을 차례로 주는 서버.
    fn model(&self, replies: Vec<Reply>) -> (String, Seen) {
        let list = plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]}));
        self.rt
            .block_on(model([vec![list], replies].into_iter().flatten().collect()))
    }

    /// 모델 목록은 주고 그 뒤로는 받기만 하고 답하지 않는 서버. `list` 가 거짓이면 목록도 주지 않는다.
    fn silent(&self, list: bool) -> String {
        let l = self.rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        self.rt.spawn(async move {
            let mut held: Vec<TcpStream> = Vec::new();
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                if list && held.is_empty() {
                    let body = r#"{"object":"list","data":[{"id":"m"}]}"#;
                    let head =
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close";
                    let all = format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                    s.write_all(all.as_bytes()).await.unwrap();
                }
                held.push(s);
            }
        });
        url
    }

    fn start(&self, key: Arc<FindKey>) -> (Engine, Receiver<Msg>) {
        let (tx, rx) = channel();
        let sink = Box::new(move |m| tx.send(m).unwrap_or(()));
        (self.start_to(key, sink), rx)
    }

    fn start_to(&self, key: Arc<FindKey>, sink: Sink) -> Engine {
        let home = self.root.join("home");
        let args = Args {
            ctx: Context {
                dir: home.join(".openmake"),
                home: home.to_str().unwrap().to_owned(),
                insecure_http: false,
            },
            strings: Strings::new(Lang::Ko),
            key,
        };
        Engine::start(args, sink).unwrap()
    }

    /// 열린 대화. `at` 인 것을 보낸 엔진의 스레드를 끈으로 놓아줄 때까지 그 자리에 붙들어 둔다 — 느린 PC 에서만 나오는 차례를 만든다.
    fn held(&self, url: &str, at: fn(&Msg) -> bool) -> (Engine, Receiver<Msg>, Sender<()>) {
        let ((tx, rx), (go, wait)) = (channel(), channel());
        let sink = Box::new(move |m| {
            let hold = at(&m);
            tx.send(m).unwrap_or(());
            if hold {
                let _ = wait.recv_timeout(WAIT);
            }
        });
        let engine = self.start_to(Arc::new(|_| Ok(None)), sink);
        engine.open(self.open(url, Start::New));
        assert!(matches!(next(&rx), Msg::Opened(_)));
        (engine, rx, go)
    }

    /// 화면이 읽는 길로 읽은 바뀐 파일.
    fn changes(&self, engine: &Engine, all: bool) -> Changed {
        let look = engine.look().expect("읽을 손잡이가 없다");
        let read = look.run(move |l| Changed::read(l, all));
        let read = async { tokio::time::timeout(WAIT, read).await };
        self.rt
            .block_on(read)
            .expect("읽기가 끝나지 않는다")
            .unwrap()
    }

    /// 나무·찾기·글을 화면이 읽는 길로 읽는다 — 이름이 서로 같고 첫 파일이 읽히는지 보고, 그 이름을 준다.
    fn browse(&self, engine: &Engine) -> Vec<String> {
        let look = engine.look().expect("읽을 손잡이가 없다");
        let read = look.run(async |l| {
            let tree = Tree::read(l.clone(), String::new()).await;
            let found = Paths::read(l.clone()).await;
            let page = Page::read(l, "a.txt".into(), 1).await;
            (tree, found, page)
        });
        let read = async { tokio::time::timeout(WAIT, read).await };
        let (tree, found, page) = self
            .rt
            .block_on(read)
            .expect("읽기가 끝나지 않는다")
            .unwrap();
        let names: Vec<_> = tree.entries.into_iter().map(|e| e.name).collect();
        assert_eq!(names, found.files);
        assert_eq!((page.total, page.lines[0][0].s.as_str()), (1, "1"));
        names
    }

    fn open(&self, url: &str, start: Start) -> Open {
        Open {
            folder: self.root.join("work").to_str().unwrap().to_owned(),
            provider: provider(url),
            start,
            hide: Vec::new(),
            agreed: None,
        }
    }

    /// 열린 대화까지.
    fn talking(&self, url: &str) -> (Engine, Receiver<Msg>) {
        let (engine, rx) = self.start(Arc::new(|_| Ok(None)));
        engine.open(self.open(url, Start::New));
        assert!(matches!(next(&rx), Msg::Opened(_)));
        (engine, rx)
    }
}

fn provider(url: &str) -> Provider {
    Provider {
        name: "local".into(),
        base_url: format!("{url}/v1"),
        key: KeySource::None,
        model: Some("m".into()),
        context_tokens: Some(32_768),
        models: BTreeMap::new(),
        usage_in_stream: true,
    }
}

fn next(rx: &Receiver<Msg>) -> Msg {
    rx.recv_timeout(WAIT).expect("엔진이 말이 없다")
}

/// `last` 가 참인 것까지.
fn until_msg(rx: &Receiver<Msg>, last: impl Fn(&Msg) -> bool) -> Vec<Msg> {
    let mut all = Vec::new();
    loop {
        let m = next(rx);
        let end = last(&m);
        all.push(m);
        if end {
            return all;
        }
        assert!(!matches!(all.last(), Some(Msg::Closed)), "{all:?}");
    }
}

fn done(rx: &Receiver<Msg>) -> Vec<Msg> {
    until_msg(rx, |m| matches!(m, Msg::Done { .. }))
}

fn asked(rx: &Receiver<Msg>) -> (u64, Ask) {
    match until_msg(rx, |m| matches!(m, Msg::Ask { .. })).pop() {
        Some(Msg::Ask { id, ask, .. }) => (id, ask),
        _ => unreachable!(),
    }
}

/// 끈을 놓은 뒤 `Closed` 까지. 그 뒤로는 아무것도 오지 않아야 한다.
fn closed(engine: Engine, rx: &Receiver<Msg>) -> Vec<Msg> {
    let from = Instant::now();
    drop(engine);
    let all = until_msg(rx, |m| *m == Msg::Closed);
    assert!(from.elapsed() < Duration::from_secs(12));
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    all
}

fn stopped(ran_command: bool) -> Msg {
    Msg::Done {
        end: End::Stopped,
        ran_command,
        whole: Whole::Unknown,
        said: 0,
    }
}

fn use_tool(name: &str, args: Value) -> Reply {
    asks(&[call("c1", name, args)])
}

fn git(at: &std::path::Path, args: &[&str]) {
    let run = std::process::Command::new("git")
        .args(args)
        .current_dir(at)
        .output();
    let run = run.unwrap();
    assert!(run.status.success(), "{run:?}");
}

/// 머리는 폴더와 지금 가지, 명령을 가두는지를 말한다. 가지는 질문의 앞뒤와 앱이 앞으로 올 때 다시 읽어 달라졌으면 알린다.
#[test]
fn the_head_tells_the_folder_and_the_branch() {
    let bed = Bed::new("head");
    let (work, head_file) = (bed.root.join("work"), bed.work(".git/HEAD"));
    git(&work, &["init", "-q", "-b", "topic/one"]);
    let (url, _) = bed.model((1..=5).map(|_| says("네")).collect());
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    let mut open = bed.open(&url, Start::New);
    open.hide = vec![Secret::new("sk-test-BRANCH").unwrap()];
    engine.open(open);
    let Msg::Opened(head) = next(&rx) else {
        panic!("열리지 않았다")
    };
    assert_eq!(
        (&*head.name, head.branch.as_deref()),
        ("work", Some("topic/one"))
    );
    assert!(std::path::Path::new(&head.folder).is_absolute());
    assert!(head.folder.ends_with("work") && head.short.ends_with("work"));
    let sandbox = if cfg!(target_os = "macos") {
        Sandbox::On
    } else if cfg!(windows) {
        Sandbox::Off
    } else {
        head.sandbox
    };
    assert_eq!(head.sandbox, sandbox);

    let branch = |all: &[Msg]| {
        let mut told = all.iter().filter_map(|m| match m {
            Msg::Update(Update::Branch(b)) => Some(b.clone()),
            _ => None,
        });
        told.next_back()
    };
    // 이름은 받은 글이다 — 방향을 뒤집는 글자가 그대로 가지 않는다.
    std::fs::write(&head_file, "ref: refs/heads/a\u{202e}b\n").unwrap();
    engine.send("안녕".into());
    let told = branch(&done(&rx)).flatten().unwrap();
    assert!(
        told.starts_with('a') && !told.contains('\u{202e}'),
        "{told}"
    );
    // 아는 비밀은 가지 이름에서도 가린다.
    std::fs::write(&head_file, "ref: refs/heads/x-sk-test-BRANCH\n").unwrap();
    engine.send("그리고".into());
    let told = branch(&done(&rx)).flatten().unwrap();
    assert!(told.starts_with("x-") && !told.contains("BRANCH"), "{told}");
    std::fs::write(&head_file, format!("{}\n", "0".repeat(40))).unwrap();
    engine.send("또".into());
    assert_eq!(branch(&done(&rx)), Some(None));
    // 그대로면 다시 말하지 않는다.
    engine.send("끝".into());
    assert_eq!(branch(&done(&rx)), None);
    // 앱이 앞으로 오면 묻지 않아도 읽는다.
    std::fs::write(&head_file, "ref: refs/heads/topic/two\n").unwrap();
    engine.refresh();
    let told = Msg::Update(Update::Branch(Some("topic/two".into())));
    assert_eq!(next(&rx), told);
    // 질문을 보내면 답을 기다리지 않고 알린다.
    std::fs::write(&head_file, "ref: refs/heads/topic/six\n").unwrap();
    engine.send("하나 더".into());
    let all = done(&rx);
    assert_eq!(branch(&all), Some(Some("topic/six".into())));
    let at = |f: fn(&Msg) -> bool| all.iter().position(f).unwrap();
    assert!(
        at(|m| matches!(m, Msg::Update(Update::Branch(_))))
            < at(|m| matches!(m, Msg::Update(Update::Text(_)))),
        "{all:?}"
    );
}

/// 연결은 이미 하는 요청의 결과로만 말한다 — 상태를 알려고 더 묻지 않는다. 키를 거절당했으면 이어졌다고 하지 않는다.
#[test]
fn the_head_tells_where_and_whether_it_is_linked() {
    let links = |all: &[Msg]| -> Vec<Link> {
        let link = |m: &Msg| match m {
            Msg::Update(Update::Link(l)) => Some(*l),
            _ => None,
        };
        all.iter().filter_map(link).collect()
    };
    let opened = |bed: &Bed, url: &str| {
        let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
        engine.open(bed.open(url, Start::New));
        match next(&rx) {
            Msg::Opened(head) => (engine, rx, head),
            other => panic!("열리지 않았다: {other:?}"),
        }
    };

    let bed = Bed::new("link");
    let fails = |status: &str| plain(status, &json!({"error": {"message": "no"}}));
    let (url, seen) = bed.model(vec![
        says("하나"),
        fails("401 Unauthorized"),
        fails("403 Forbidden"),
        fails("503 Service Unavailable"),
        fails("404 Not Found"),
    ]);
    let (engine, rx, head) = opened(&bed, &url);
    assert_eq!((&*head.host, head.link), ("local", Link::Ok));
    for now in [
        vec![],
        vec![Link::Refused],
        vec![],
        vec![Link::Down],
        vec![Link::Ok],
    ] {
        engine.send("안녕".into());
        assert_eq!(links(&done(&rx)), now);
    }
    // 이제 듣는 서버가 없다.
    engine.send("또".into());
    let all = done(&rx);
    assert_eq!(links(&all), [Link::Down], "{all:?}");
    assert_eq!(seen.lock().unwrap().len(), 6);

    // 여는 때의 물음에는 답이 없었다. 답이 시작되면 그 글보다 먼저 안다.
    let bed = Bed::new("link-back");
    let cut = Reply {
        head: String::new(),
        parts: vec![],
    };
    // 어떤 서버인지 모른 채로는 부르지 않고 목록을 다시 묻는다.
    let listed = plain("200 OK", &json!({"data": [{"id": "m"}]}));
    let (url, seen) = bed.rt.block_on(model(vec![cut, listed, says("왔다")]));
    let (engine, rx, head) = opened(&bed, &url);
    assert_eq!(head.link, Link::Down);
    engine.send("안녕".into());
    let all = done(&rx);
    assert_eq!(links(&all), [Link::Ok]);
    assert_eq!(all[0], Msg::Update(Update::Link(Link::Ok)), "{all:?}");
    assert_eq!(seen.lock().unwrap().len(), 3);
}

/// 폴더의 `.git` 이 되가리키지 않는 남의 저장소면 그 가지를 읽지 않는다.
#[test]
fn a_borrowed_git_folder_tells_no_branch() {
    let bed = Bed::new("borrowed");
    let other = bed.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "theirs"]);
    let to = other.join(".git");
    std::fs::write(bed.work(".git"), format!("gitdir: {}\n", to.display())).unwrap();
    let (url, _) = bed.model(vec![]);
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(bed.open(&url, Start::New));
    assert!(matches!(next(&rx), Msg::Opened(h) if h.branch.is_none()));
}

#[test]
fn an_answer_comes_in_gathered_pieces() {
    let bed = Bed::new("text");
    let mut events: Vec<Value> = (0..200)
        .map(|n| delta(json!({"content": format!("{n} ")}), None))
        .collect();
    events.push(delta(json!({}), Some("stop")));
    let (url, _) = bed.model(vec![sse(&events, true, 64)]);
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(bed.open(&url, Start::New));
    let Msg::Opened(head) = next(&rx) else {
        panic!("열리지 않았다")
    };
    assert_eq!(
        (&*head.provider, &*head.model, head.context),
        ("local", "m", 32_768)
    );
    engine.send("안녕".into());
    let all = done(&rx);
    let texts: Vec<&str> = all
        .iter()
        .filter_map(|m| match m {
            Msg::Update(Update::Text(t)) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    let want: String = (0..200).map(|n| format!("{n} ")).collect();
    assert_eq!(texts.concat(), want);
    assert!(texts.len() < 100, "모으지 않았다: {}", texts.len());
    // 모은 글이 턴의 끝보다 늦게 오지 않는다.
    let at = |f: fn(&Msg) -> bool| all.iter().rposition(f).unwrap();
    assert!(
        at(|m| matches!(m, Msg::Update(Update::Text(_))))
            < at(|m| *m == Msg::Update(Update::TurnEnd))
    );
    assert_eq!(
        all.last(),
        Some(&Msg::Done {
            end: End::Finished,
            ran_command: false,
            whole: Whole::Yes,
            said: want.len(),
        })
    );
    assert_eq!(closed(engine, &rx), [Msg::Closed]);
}

#[test]
fn a_change_waits_for_the_answer_and_is_told() {
    let bed = Bed::new("change");
    let write = |id: &str| {
        asks(&[call(
            id,
            "write",
            json!({"path": "a.txt", "content": "1\n2\n"}),
        )])
    };
    let (url, _) = bed.model(vec![write("c1"), write("c1"), says("끝")]);
    let (engine, rx) = bed.talking(&url);
    engine.send("만들어".into());

    let (first, ask) = asked(&rx);
    assert!(matches!(ask, Ask::Change(_)), "{ask:?}");
    engine.answer(first, Answer::No);
    let (second, _) = asked(&rx);
    assert_ne!(first, second);
    assert!(!bed.work("a.txt").exists());
    // 끝난 물음의 답은 다음 물음에 가지 않는다.
    engine.answer(first, Answer::Yes);
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    engine.answer(second, Answer::Yes);

    let all = done(&rx);
    let changed = Msg::Update(Update::Changed {
        path: "a.txt".into(),
        kind: ChangeKind::New { lines: 2 },
    });
    assert!(all.contains(&changed), "{all:?}");
    assert!(!all.iter().any(|m| matches!(m, Msg::Withdrawn(_))));
    assert_eq!(
        std::fs::read_to_string(bed.work("a.txt")).unwrap(),
        "1\n2\n"
    );
}

/// 빈칸의 수만 다른 두 이름이 도구 줄·결과·바뀐 파일 목록에서 같아 보이지 않는다.
#[test]
fn blanks_in_a_name_are_shown_in_the_conversation() {
    let bed = Bed::new("blanks");
    let write = asks(&[call(
        "c1",
        "write",
        json!({"path": "a  b.txt", "content": "1\n"}),
    )]);
    let (url, _) = bed.model(vec![write, says("끝")]);
    let (engine, rx) = bed.talking(&url);
    engine.send("만들어".into());
    // 도구 줄은 물음보다 먼저 온다.
    let mut all = until_msg(&rx, |m| matches!(m, Msg::Ask { .. }));
    let Some(Msg::Ask { id, .. }) = all.last() else {
        panic!("묻지 않았다")
    };
    engine.answer(*id, Answer::Yes);
    all.extend(done(&rx));
    let mut seen = 0;
    for m in all {
        let Msg::Update(
            Update::ToolStart { shown: name, .. }
            | Update::ToolEnd {
                end: Ended { result: name, .. },
                ..
            }
            | Update::Changed { path: name, .. },
        ) = m
        else {
            continue;
        };
        assert!(name.contains("a⟦␣␣⟧b.txt"), "{name}");
        seen += 1;
    }
    assert_eq!(seen, 3);
    assert!(bed.work("a  b.txt").exists());
}

#[test]
fn a_call_that_never_answers_can_be_stopped() {
    let bed = Bed::new("hang");
    let (engine, rx) = bed.talking(&bed.silent(true));
    engine.send("안녕".into());
    std::thread::sleep(Duration::from_millis(300));
    let from = Instant::now();
    engine.stop();
    assert_eq!(done(&rx), [stopped(false)]);
    assert!(from.elapsed() < Duration::from_secs(5));
    // 멈춘 뒤에도 대화는 열려 있다. 도는 질문을 둔 채 끈을 놓아도 끝난다.
    engine.send("다시".into());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(closed(engine, &rx), [stopped(false), Msg::Closed]);
}

/// 파일 변경은 질문과 함께 버려지고, 명령 실행은 코어의 태스크에서 묻는다 — 둘 다 멈추면 물음을 거둔다.
#[test]
fn stopping_withdraws_what_was_asked() {
    for (tool, args, ran) in [
        ("write", json!({"path": "a", "content": "x"}), false),
        ("exec", json!({"command": "echo hi"}), true),
    ] {
        let bed = Bed::new(&format!("withdraw-{tool}"));
        let (url, _) = bed.model(vec![use_tool(tool, args), says("끝")]);
        let (engine, rx) = bed.talking(&url);
        engine.send("해".into());
        let (id, _) = asked(&rx);
        engine.stop();
        let mut left = vec![Msg::Withdrawn(id), stopped(ran)];
        while !left.is_empty() {
            let m = next(&rx);
            left.retain(|l| *l != m);
        }
        engine.answer(id, Answer::Yes);
        assert_eq!(closed(engine, &rx), [Msg::Closed], "{tool}");
        assert!(!bed.work("a").exists());
    }
}

#[test]
fn stopping_while_opening_leaves_no_reason() {
    let bed = Bed::new("opening");
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(bed.open(&bed.silent(false), Start::New));
    std::thread::sleep(Duration::from_millis(300));
    engine.stop();
    assert_eq!(next(&rx), Msg::Failed(Line::default()));
    // 엔진은 남아 다음 대화를 연다.
    let (url, _) = bed.model(vec![]);
    engine.open(bed.open(&url, Start::New));
    assert!(matches!(next(&rx), Msg::Opened(_)));
    // 열린 것을 두고 다시 열면 앞의 것을 닫고 연다.
    let (url, _) = bed.model(vec![]);
    engine.open(bed.open(&url, Start::New));
    assert!(matches!(next(&rx), Msg::Opened(_)));
    assert_eq!(closed(engine, &rx), [Msg::Closed]);
}

#[test]
fn a_failure_tells_why() {
    let bed = Bed::new("why");
    let (engine, rx) = bed.start(Arc::new(|_| Err("키를 읽지 못했습니다".into())));
    engine.open(bed.open("http://127.0.0.1:9", Start::New));
    assert_eq!(next(&rx), Msg::Failed("키를 읽지 못했습니다".into()));

    let bed = Bed::new("why-turn");
    let refused = plain("401 Unauthorized", &json!({"error": {"message": "no"}}));
    let (url, _) = bed.model(vec![refused]);
    let (engine, rx) = bed.talking(&url);
    engine.send("안녕".into());
    let all = done(&rx);
    assert!(
        matches!(&all[..], [Msg::Update(Update::Link(Link::Refused)), Msg::Update(Update::Error(why, Some(Action::Connect))), Msg::Done { end: End::Failed, .. }] if !why.text.is_empty()),
        "{all:?}"
    );
}

/// 키를 거절당하면 앱의 글로 알린다 — 파일 이름이나 터미널 명령은 앱에서 할 일이 아니다. 여는 때에도, 묻는 도중에도 같다.
#[test]
fn a_refused_key_is_told_in_the_apps_words() {
    let why = "이 연결의 키를 받지 않았습니다. 키를 다시 넣어 주세요";
    for status in ["401 Unauthorized", "403 Forbidden"] {
        let refused = || plain(status, &json!({"error": {"message": "no"}}));
        for key in [None, Secret::new("sk-synthetic")] {
            let bed = Bed::new("key-turn");
            let (url, _) = bed.model(vec![refused()]);
            let given = key.clone();
            let (engine, rx) = bed.start(Arc::new(move |_| Ok(given.clone())));
            engine.open(bed.open(&url, Start::New));
            assert!(matches!(next(&rx), Msg::Opened(_)));
            engine.send("안녕".into());
            let told = Msg::Update(Update::Error(why.into(), Some(Action::Connect)));
            // 연결이 거절됐다는 것이 까닭보다 먼저다.
            let link = Msg::Update(Update::Link(Link::Refused));
            assert_eq!(next(&rx), link);
            assert_eq!(done(&rx)[0], told, "{status}");

            let bed = Bed::new("key-open");
            // 모델 목록부터 거절한다.
            let (url, _) = bed.rt.block_on(model(vec![refused()]));
            let (engine, rx) = bed.start(Arc::new(move |_| Ok(key.clone())));
            let mut open = bed.open(&url, Start::New);
            open.provider.model = None;
            engine.open(open);
            assert_eq!(next(&rx), Msg::Failed(why.into()), "{status}");
        }
    }
}

/// 저장한 대화를 다른 곳으로 이으면 먼저 묻고, 거부하면 그곳에 아무것도 보내지 않는다.
#[test]
fn moving_a_conversation_asks_first() {
    let bed = Bed::new("move");
    let (url, _) = bed.model(vec![says("응")]);
    let (engine, rx) = bed.talking(&url);
    engine.send("안녕".into());
    done(&rx);
    let (other, seen) = bed.model(vec![]);
    engine.open(bed.open(&other, Start::Last));
    let (id, ask) = asked(&rx);
    let Ask::Early(Early::Move(asked)) = ask else {
        panic!("{ask:?}");
    };
    assert!(
        matches!(&asked.from, From::At(old) if old.starts_with(&url)),
        "{asked:?}"
    );
    assert!(asked.to.starts_with(&other), "{asked:?}");
    engine.answer(id, Answer::No);
    assert!(matches!(next(&rx), Msg::Failed(why) if why.text.starts_with("대화를 다른 곳으로")));
    assert!(seen.lock().unwrap().is_empty());
}

/// 이어 연 대화에는 앞의 글이 먼저 오고, 바뀐 파일과 되돌리기가 이어진다. 이미 허락한 글은 다시 묻지 않고, 다른 글은 묻는다.
#[test]
fn a_past_chat_comes_back_with_what_it_changed() {
    let bed = Bed::new("past");
    let (url, _) = bed.model(vec![
        use_tool("write", json!({"path": "new.txt", "content": "새\n"})),
        says("만들었습니다.\t| sk-test-SYNTH | sk-test-OWN | \u{202e}거꾸로"),
    ]);
    // 키 없이 나눈 뒤에 그 연결에 키를 넣었다.
    let keyed = Arc::new(AtomicBool::new(false));
    let own = Arc::clone(&keyed);
    let own = move |_: &Provider| {
        Ok(own
            .load(Ordering::SeqCst)
            .then(|| Secret::new("sk-test-OWN"))
            .flatten())
    };
    let (engine, rx) = bed.start(Arc::new(own));
    engine.open(bed.open(&url, Start::New));
    let Msg::Opened(head) = next(&rx) else {
        panic!("열리지 않았다");
    };
    let id = head.id.unwrap();
    engine.send("만들어 줘".into());
    let (ask, _) = asked(&rx);
    engine.answer(ask, Answer::Yes);
    let used = |m: &Msg| match m {
        Msg::Update(Update::Used(n)) => Some(*n),
        _ => None,
    };
    let told = done(&rx);
    let was = told.iter().filter_map(used).max().unwrap();
    // 탭은 탭으로 온다 — 답의 코드가 깨지지 않는다.
    let text = |m: &Msg| match m {
        Msg::Update(Update::Text(t)) => Some(t.clone()),
        _ => None,
    };
    let text: String = told.iter().filter_map(text).collect();
    assert!(text.starts_with("만들었습니다.\t| ") && text.ends_with(" \\u{202e}거꾸로"));

    // 이 창에서 새 대화를 열었다가 앞의 것으로 돌아온다.
    engine.open(bed.open(&url, Start::New));
    assert!(matches!(next(&rx), Msg::Opened(h) if h.id.as_ref() != Some(&id)));
    keyed.store(true, Ordering::SeqCst);
    let mut open = bed.open(&url, Start::Id(id.clone()));
    open.hide = vec![Secret::new("sk-test-SYNTH").unwrap()];
    engine.open(open);
    let Msg::Past(said, end, ended) = next(&rx) else {
        panic!("앞의 글이 먼저 오지 않았다");
    };
    assert!(!end.is_empty());
    assert_eq!(ended, Some(Finished::Done));
    let first = Said::Question {
        text: "만들어 줘".into(),
        filled: None,
        skill: None,
    };
    assert_eq!(said[0], first);
    assert!(
        matches!(&said[1..], [Said::Tool { .. }, Said::Answer(a, _)] if a.starts_with("만들었습니다.\t| ") && a.ends_with(" \\u{202e}거꾸로")
            && !a.contains("SYNTH") && !a.contains("OWN")),
        "{said:?}"
    );
    assert!(matches!(next(&rx), Msg::Opened(h) if h.id.as_ref() == Some(&id)));
    // 묻기 전에도 앞의 글이 쓴 양을 안다.
    let now = used(&next(&rx)).unwrap();
    assert!(now >= was, "{now} < {was}");

    let seen = bed.changes(&engine, true);
    assert_eq!((seen.undo, seen.files.len()), (true, 1));
    assert_eq!(seen.files[0].path, "new.txt");
    engine.undo(false);
    let (ask, _) = asked(&rx);
    engine.answer(ask, Answer::Yes);
    done(&rx);
    assert!(!bed.work("new.txt").exists());

    let (other, _) = bed.model(vec![]);
    let (third, _) = bed.model(vec![]);
    let to = |url: &str, agreed: Option<Move>| {
        let mut o = bed.open(url, Start::Id(id.clone()));
        o.agreed = agreed;
        engine.open(o);
    };
    to(&other, None);
    let (ask, what) = asked(&rx);
    let Ask::Early(Early::Move(moves)) = what else {
        panic!("{what:?}");
    };
    engine.answer(ask, Answer::No);
    assert!(matches!(next(&rx), Msg::Failed(_)));
    // 허락한 것과 갈 곳이 다르다.
    to(&third, Some(moves.clone()));
    let (ask, _) = asked(&rx);
    engine.answer(ask, Answer::No);
    assert!(matches!(next(&rx), Msg::Failed(_)));
    to(&other, Some(moves));
    assert!(matches!(next(&rx), Msg::Past(..)));
    assert!(matches!(next(&rx), Msg::Opened(_)));
}

/// 묻는 동안에도, 모델이 답하지 않는 동안에도 읽는다. 대화가 바뀌거나 끝나면 앞의 손잡이는 주지 않는다.
#[test]
fn reading_does_not_wait_for_the_answer() {
    let bed = Bed::new("look");
    let write = |path: &str| use_tool("write", json!({"path": path, "content": "1\n"}));
    let (url, _) = bed.model(vec![write("a.txt"), write("b.txt"), says("끝")]);
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    assert!(engine.look().is_none());
    engine.open(bed.open(&url, Start::New));
    assert!(matches!(next(&rx), Msg::Opened(_)));
    let paths = |all| -> Vec<String> {
        let files = bed.changes(&engine, all).files;
        files.into_iter().map(|f| f.path).collect()
    };
    assert_eq!(paths(true), [""; 0]);
    engine.send("만들어".into());
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    let (id, _) = asked(&rx);
    assert_eq!(
        (paths(true), paths(false)),
        (vec!["a.txt".into()], vec!["a.txt".into()])
    );
    // 나무·글·찾기도 묻는 동안에 답하고, 방금 바뀐 것이 보인다.
    assert_eq!(bed.browse(&engine), ["a.txt"]);
    engine.answer(id, Answer::Yes);
    done(&rx);
    assert_eq!(paths(true), ["a.txt", "b.txt"]);

    // 읽다가 패닉해도 대화는 그대로다.
    let look = engine.look().unwrap();
    let broken = look.run(|_| async { panic!("시험") });
    assert_eq!(bed.rt.block_on(broken), Err::<(), _>(Lost::Panicked));

    let silent = bed.silent(true);
    engine.open(bed.open(&silent, Start::New));
    assert!(matches!(next(&rx), Msg::Opened(_)));
    assert_eq!(paths(true), [""; 0]);
    engine.send("답이 없다".into());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(paths(true), [""; 0]);
    assert_eq!(bed.browse(&engine), ["a.txt", "b.txt"]);
    engine.stop();
    done(&rx);

    // 여는 동안에는 앞 대화를 읽히지 않는다.
    let none = bed.silent(false);
    engine.open(bed.open(&none, Start::New));
    let from = Instant::now();
    while engine.look().is_some() {
        assert!(from.elapsed() < WAIT, "앞 대화의 손잡이가 남았다");
        std::thread::sleep(Duration::from_millis(10));
    }
    engine.stop();
    assert!(matches!(next(&rx), Msg::Failed(_)));
    assert!(engine.look().is_none());
}

/// 비교는 묻는 동안에도 온다. 바꾼 적이 없는 이름은 듣지 않고, 아는 키는 가리며, 폴더 밖이 된 파일은 읽지 않는다.
#[test]
fn a_comparison_shows_only_what_was_changed() {
    let bed = Bed::new("diff");
    std::fs::write(bed.root.join("밖.txt"), "OUTSIDE\n").unwrap();
    std::fs::write(bed.work(".env"), "HIDDEN\n").unwrap();
    std::fs::write(bed.work("same.txt"), "그대로\n").unwrap();
    let write = |text: &str| use_tool("write", json!({"path": "a.txt", "content": text}));
    let (url, _) = bed.model(vec![
        write("하나\nsk-test-SYNTH\n"),
        write("둘\n"),
        says("끝"),
    ]);
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    let mut open = bed.open(&url, Start::New);
    open.hide = vec![Secret::new("sk-test-SYNTH").unwrap()];
    engine.open(open);
    assert!(matches!(next(&rx), Msg::Opened(_)));
    let diff = |path: &str| {
        let path = path.to_owned();
        let look = engine.look().unwrap();
        let read = look.run(move |l| Diff::read(l, path, true));
        bed.rt.block_on(read).unwrap()
    };
    let list = || {
        let read = engine.look().unwrap().run(|l| Changed::read(l, false));
        bed.rt.block_on(read).unwrap()
    };
    assert!(list().accepted && list().files.is_empty());
    engine.send("만들어".into());
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    let (id, _) = asked(&rx);

    let got = list();
    assert!(got.undo && got.files.len() == 1);
    let f = &got.files[0];
    assert!(!f.outside);
    let ours = std::fs::read(bed.work("a.txt")).unwrap();
    std::fs::write(bed.work("a.txt"), "사람이\n").unwrap();
    let got = list();
    assert!(got.files[0].outside);
    std::fs::write(bed.work("a.txt"), ours).unwrap();
    assert_eq!(
        (&*f.path, f.state, f.added, f.removed),
        ("a.txt", FileState::New, 2, 0)
    );
    let Diff::Shown { state, lines, .. } = diff("a.txt") else {
        panic!("비교가 없다");
    };
    assert_eq!(state, FileState::New);
    let add = |new, s: &str| Row::Add {
        new,
        s: s.into(),
        code: None,
    };
    assert_eq!(lines.rows, [add(1, "하나"), add(2, "[REDACTED]")]);
    for path in ["same.txt", ".env", "../밖.txt", "", "/etc/hosts"] {
        assert!(matches!(diff(path), Diff::Refused { .. }), "{path}");
    }
    engine.answer(id, Answer::No);
    done(&rx);

    #[cfg(unix)]
    {
        std::fs::remove_file(bed.work("a.txt")).unwrap();
        for to in [bed.root.join("밖.txt"), bed.work(".env")] {
            let _ = std::fs::remove_file(bed.work("a.txt"));
            std::os::unix::fs::symlink(to, bed.work("a.txt")).unwrap();
            let got = diff("a.txt");
            assert!(
                matches!(&got, Diff::Shown { state: FileState::Unread, lines, .. }
                    if matches!(&lines.rows[..], [Row::Note { .. }])),
                "{got:?}"
            );
            let told = format!("{got:?}");
            assert!(
                !told.contains("OUTSIDE") && !told.contains("HIDDEN"),
                "{told}"
            );
        }
    }
}

/// 바뀐 파일은 어디서나 같은 이름으로 보이고, 그 이름으로 비교가 열린다. 같게 보이는 것이 여럿이면 짐작하지 않는다.
#[test]
fn a_changed_file_has_one_name_everywhere() {
    const SHOWN: &str = "k-[REDACTED].txt";
    let bed = Bed::new("names");
    let write = |path: &str| use_tool("write", json!({"path": path, "content": "1\n"}));
    let (url, _) = bed.model(vec![
        write("k-sk-test-SYNTH.txt"),
        says("끝"),
        write("k-sk-test-OTHER.txt"),
        says("끝"),
        plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]})),
    ]);
    let open = |start| {
        let mut open = bed.open(&url, start);
        open.hide = ["sk-test-SYNTH", "sk-test-OTHER"]
            .map(|v| Secret::new(v).unwrap())
            .into();
        open
    };
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(open(Start::New));
    let Msg::Opened(head) = next(&rx) else {
        panic!("열리지 않았다");
    };
    let ask = |all: &mut Vec<Msg>| {
        engine.send("만들어".into());
        let (id, _) = asked(&rx);
        engine.answer(id, Answer::Yes);
        all.extend(done(&rx));
    };
    let list = |all| {
        let read = engine.look().unwrap().run(move |l| Changed::read(l, all));
        let files = bed.rt.block_on(read).unwrap().files;
        files.into_iter().map(|f| f.path).collect::<Vec<_>>()
    };
    let diff = |all| {
        let look = engine.look().unwrap();
        let read = look.run(move |l| Diff::read(l, SHOWN.into(), all));
        bed.rt.block_on(read).unwrap()
    };
    let opened =
        |d: Diff| matches!(d, Diff::Shown { path, state: FileState::New, .. } if path == SHOWN);

    let mut all = Vec::new();
    ask(&mut all);
    let told: Vec<_> = all
        .iter()
        .filter_map(|m| match m {
            Msg::Update(Update::ToolEnd { end, .. }) => Some(end.change.clone().unwrap().path),
            Msg::Update(Update::Changed { path, .. }) => Some(path.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(told, [SHOWN, SHOWN]);
    assert_eq!(list(true), [SHOWN]);
    assert_eq!(bed.changes(&engine, true).files[0].path, SHOWN);
    assert!(opened(diff(true)));

    ask(&mut all);
    assert_eq!(list(true), [SHOWN, SHOWN]);
    assert!(matches!(diff(true), Diff::Refused { text, .. } if text.contains("여럿")));
    // 마지막 질문에는 하나뿐이다.
    assert!(opened(diff(false)));

    // 열지 않고 읽어도 같다.
    let id = head.id.unwrap();
    let at = Store::new(
        &bed.root.join("home/.openmake"),
        bed.root.join("work").to_str().unwrap(),
    );
    let store = UndoStore::open(at.unwrap().dir(), &id);
    let clean = |t: &str| {
        t.replace("sk-test-SYNTH", "[REDACTED]")
            .replace("sk-test-OTHER", "[REDACTED]")
    };
    let strings = Strings::new(Lang::Ko);
    let files = Changed::stored(&store, true, &clean).files;
    assert_eq!(
        files.iter().map(|f| &*f.path).collect::<Vec<_>>(),
        [SHOWN, SHOWN]
    );
    let one = |all| Diff::stored(&store, SHOWN.into(), all, &clean, &strings);
    assert!(matches!(one(true), Diff::Refused { .. }) && opened(one(false)));

    // 다시 연 줄도, 되돌린 것도 같다. 줄은 다시 열어도 편다.
    engine.open(open(Start::Id(id)));
    let past = until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    let ends = past.iter().find_map(|m| match m {
        Msg::Past(said, ..) => Some(said.iter().filter_map(|s| match s {
            Said::Tool { end, .. } => end.as_ref().ok()?.change.clone().map(|c| c.path),
            _ => None,
        })),
        _ => None,
    });
    assert_eq!(ends.unwrap().collect::<Vec<_>>(), [SHOWN, SHOWN]);
    assert!(work(&bed, &engine, 1).rows.is_some());
    engine.undo(false);
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    let end = until_msg(&rx, |m| matches!(m, Msg::Done { .. }));
    let undone = end.iter().find_map(|m| match m {
        Msg::Update(Update::Undone { files, .. }) => Some(files[0].path.clone()),
        _ => None,
    });
    assert_eq!(undone.as_deref(), Some(SHOWN));
}

/// 줄을 편 내용. 번호는 엔진이 센 호출의 것이다.
fn work(bed: &Bed, engine: &Engine, call: u64) -> Work {
    let read = engine
        .look()
        .unwrap()
        .run(move |l| Work::read(l, call, Some(call)));
    bed.rt.block_on(read).unwrap()
}

/// 한 일은 다시 열어도 같은 줄과 같은 내용으로 보인다. 되살릴 수 없는 것은 그렇다고 말한다.
#[test]
fn a_past_chat_shows_what_was_done() {
    const ASKED: Duration = Duration::from_millis(700);
    let bed = Bed::new("works");
    let write = |path: &str, text: &str| use_tool("write", json!({"path": path, "content": text}));
    let read = |path: &str| use_tool("read", json!({"path": path}));
    let (url, _) = bed.model(vec![
        write("a.txt", "하나\n둘\nsk-test-SYNTH\n"),
        read("a.txt"),
        write("a.txt", "하나\n셋\n둘\n"),
        says("끝"),
        write("later-key.txt", "거절될 것\n"),
        use_tool("delete", json!({"path": "a.txt"})),
        says("끝"),
        // 다시 열 때 모델 목록을 한 번 묻는다.
        plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]})),
        read("sk-test-SYNTH.txt"),
        says("끝"),
    ]);
    let hiding = |start: Start, values: &[&str]| {
        let mut open = bed.open(&url, start);
        open.hide = values.iter().map(|v| Secret::new(v).unwrap()).collect();
        open
    };
    let hidden = |start| hiding(start, &["sk-test-SYNTH"]);
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(hidden(Start::New));
    let Msg::Opened(head) = next(&rx) else {
        panic!("열리지 않았다");
    };
    let id = head.id.unwrap();
    let mut all = Vec::new();
    for answers in [[Answer::Yes, Answer::Yes], [Answer::No, Answer::Yes]] {
        engine.send("해 줘".into());
        for a in answers {
            all.extend(until_msg(&rx, |m| matches!(m, Msg::Ask { .. })));
            let Some(Msg::Ask { id, .. }) = all.last() else {
                unreachable!()
            };
            std::thread::sleep(ASKED);
            engine.answer(*id, a);
        }
        all.extend(done(&rx));
    }
    let live: Vec<Ended> = all
        .into_iter()
        .filter_map(|m| match m {
            Msg::Update(Update::ToolEnd { end, .. }) => Some(end),
            _ => None,
        })
        .collect();
    assert_eq!(live.len(), 5);
    // 답을 기다린 때는 걸린 시간에 들지 않는다.
    assert!(
        live.iter()
            .all(|e| e.ms.is_some_and(|ms| u128::from(ms) < ASKED.as_millis())),
        "{live:?}"
    );
    let works = |engine: &Engine| (1..=5).map(|c| work(&bed, engine, c)).collect::<Vec<_>>();
    let was = works(&engine);
    let add = |new, s: &str| Row::Add {
        new,
        s: s.into(),
        code: None,
    };
    let made = vec![add(1, "하나"), add(2, "둘"), add(3, "[REDACTED]")];
    assert_eq!(was[0].rows.as_ref(), Some(&made));
    let output = was[1].output.as_deref().unwrap();
    assert!(
        output.contains("둘") && !output.contains("SYNTH"),
        "{output}"
    );
    let same = |old, new, s: &str| Row::Same {
        old,
        new,
        s: s.into(),
        code: None,
    };
    let edited = vec![
        same(1, 1, "하나"),
        add(2, "셋"),
        same(2, 3, "둘"),
        Row::Del {
            old: 3,
            s: "[REDACTED]".into(),
            code: None,
        },
    ];
    assert_eq!(was[2].rows.as_ref(), Some(&edited));
    assert!(was[3].rows.is_none() && was[3].output.is_some());
    // 이 대화에 없는 번호.
    assert!(!work(&bed, &engine, 99).accepted);

    let reopen = |values: &[&str]| {
        engine.open(hiding(Start::Id(id.clone()), values));
        let all = until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
        let said = all.into_iter().find_map(|m| match m {
            Msg::Past(said, ..) => Some(said),
            _ => None,
        });
        said.unwrap()
    };
    let again = || reopen(&["sk-test-SYNTH"]);
    let said = again();
    let tools: Vec<(u64, Op, Ended)> = said
        .iter()
        .filter_map(|s| match s {
            Said::Tool { call, op, end, .. } => Some((*call, *op, end.clone().unwrap())),
            _ => None,
        })
        .collect();
    let kinds: Vec<_> = said
        .iter()
        .map(|s| matches!(s, Said::Tool { .. }))
        .collect();
    assert_eq!(
        kinds,
        [false, true, true, true, false, false, true, true, false]
    );
    let untimed: Vec<Ended> = live
        .iter()
        .map(|e| Ended {
            ms: None,
            ..e.clone()
        })
        .collect();
    let past: Vec<Ended> = tools
        .iter()
        .map(|(_, op, e)| Ended {
            op: e.op.or(live.iter().find_map(|l| l.op.filter(|o| o == op))),
            ..e.clone()
        })
        .collect();
    for (was, now) in untimed.iter().zip(&past) {
        assert_eq!(
            (was.state, &was.result, &was.change, was.detail),
            (now.state, &now.result, &now.change, now.detail)
        );
    }
    assert_eq!(tools[0].2.op, Some(Op::Make));
    assert_eq!(works(&engine), was);
    // 다른 변경의 내용이 짝지어졌으면(적힌 수가 다르면) 보이지 않는다.
    let paired = |added| {
        let read = engine.look().unwrap().run(move |l| async move {
            let e = l.desk.store().of(1).pop().unwrap();
            let told = ChangeTold::Edited { added, removed: 1 };
            let of = Blobs::of(e).unwrap();
            l.works.add(50, Detail::Record { of, told });
            Work::read(l, 50, Some(50)).await
        });
        bed.rt.block_on(read).unwrap()
    };
    assert_eq!(paired(1).rows, was[2].rows);
    assert!(!paired(2).accepted);
    // 이어 물으면 번호도 이어진다 — 앞의 줄이 새 내용으로 바뀌지 않는다.
    engine.send("또".into());
    done(&rx);
    assert_eq!(works(&engine), was);
    let more = work(&bed, &engine, 6);
    let output = more.output.as_deref().unwrap_or_default();
    assert!(!output.is_empty() && !output.contains("SYNTH"), "{more:?}");

    // 다른 때의 내용이 그 자리에 있으면 보이지 않는다. 없어져도 줄은 남는다.
    let mut dirs = vec![bed.root.join("home/.openmake")];
    let mut undo = None;
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "undo") {
                undo = Some(p);
            } else if p.is_dir() {
                dirs.push(p);
            }
        }
    }
    engine.open(hidden(Start::New));
    until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    assert!(
        !work(&bed, &engine, 1).accepted,
        "앞 대화의 내용이 새 대화에 남았다"
    );
    std::fs::remove_dir_all(undo.unwrap()).unwrap();
    let said = again();
    assert_eq!(
        said.iter()
            .filter(|s| matches!(s, Said::Tool { .. }))
            .count(),
        6
    );
    assert!(!format!("{said:?}").contains("SYNTH"));
    let now = works(&engine);
    for at in [0, 2] {
        assert!(!now[at].accepted && now[at].text.is_some() && now[at].rows.is_none());
    }
    assert_eq!((&now[1], &now[3], &now[4]), (&was[1], &was[3], &was[4]));
    // 저장한 뒤에 알게 된 비밀도 지난 줄에 보이지 않는다.
    assert!(format!("{said:?}").contains("later-key"));
    let said = reopen(&["sk-test-SYNTH", "later-key"]);
    assert!(!format!("{said:?}").contains("later-key"));
    assert!(!format!("{:?}", works(&engine)).contains("later-key"));
}

/// 도는 중의 줄도 다시 연 줄과 같은 글로 보인다.
#[test]
fn a_running_line_reads_like_the_line_opened_again() {
    let bed = Bed::new("same-line");
    let (url, _) = bed.model(vec![
        use_tool("read", json!({"path": "sk-test-SYNTH.txt", "offset": 2})),
        use_tool("grep", json!({"pattern": "sk-test-SYNTH", "path": "."})),
        use_tool("없는__도구", json!({"x": "sk-test-SYNTH  둘"})),
        says("끝"),
    ]);
    let hidden = |start| {
        let mut open = bed.open(&url, start);
        open.hide = vec![Secret::new("sk-test-SYNTH").unwrap()];
        open
    };
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(hidden(Start::New));
    let Msg::Opened(head) = next(&rx) else {
        panic!("열리지 않았다");
    };
    engine.send("찾아 줘".into());
    let running: Vec<String> = done(&rx)
        .into_iter()
        .filter_map(|m| match m {
            Msg::Update(Update::ToolStart { shown, .. }) => Some(shown),
            _ => None,
        })
        .collect();
    engine.open(hidden(Start::Id(head.id.unwrap())));
    let past = until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    let past = past.into_iter().find_map(|m| match m {
        Msg::Past(said, ..) => Some(said),
        _ => None,
    });
    let again: Vec<String> = past
        .unwrap()
        .into_iter()
        .filter_map(|s| match s {
            Said::Tool { shown, .. } => Some(shown),
            _ => None,
        })
        .collect();
    assert_eq!(running.len(), 3);
    assert_eq!(running, again);
}

/// 다른 화면에 갈 인자는 JSON 의 이스케이프를 푼 뒤에 가린다 — 도는 중에도, 다시 열어도 같다.
/// 끝이 적히지 않은 차례의 답은 끝을 모르는 답으로 되살아난다. 질문의 줄까지 잃으면 앞의 답도 그렇다.
#[test]
fn an_escaped_key_is_hidden_and_a_crashed_turn_is_unfinished() {
    const KEY: &str = "SYNTH \"열쇠\" \\ 값";
    let bed = Bed::new("escaped-key");
    let pad = "가".repeat(150);
    let (url, _) = bed.model(vec![
        use_tool("없는__도구", json!({"x": [format!("{pad}{KEY}"), 1, null]})),
        use_tool("read", json!({"path": format!("{pad}{KEY}")})),
        says("끝난 답"),
        use_tool("read", json!({"path": "a"})),
        says("끊긴 답"),
    ]);
    let open = |start| {
        let mut open = bed.open(&url, start);
        open.hide = vec![Secret::new(KEY).unwrap()];
        open
    };
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(open(Start::New));
    let Msg::Opened(head) = next(&rx) else {
        panic!("열리지 않았다");
    };
    let id = head.id.unwrap();
    let mut running = vec![];
    for _ in 0..2 {
        engine.send("찾아 줘".into());
        running.extend(done(&rx).into_iter().filter_map(|m| match m {
            Msg::Update(Update::ToolStart { whole, .. }) => Some(whole),
            _ => None,
        }));
    }
    assert_eq!(
        running,
        [
            format!("{{\"x\":[\"{pad}[REDACTED]\",1,null]}}"),
            format!("{pad}[REDACTED]"),
            "a".to_owned()
        ]
    );
    // Windows 는 열린 대화의 파일을 남이 고치지 못하게 쥔다. 엔진을 닫고 고친다.
    closed(engine, &rx);
    let again = || {
        let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
        engine.open(open(Start::Id(id.clone())));
        let past = until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
        let past = past.into_iter().find_map(|m| match m {
            Msg::Past(said, ..) => Some(said),
            _ => None,
        });
        closed(engine, &rx);
        let (mut tools, mut answers) = (vec![], vec![]);
        for said in past.unwrap() {
            match said {
                Said::Tool { whole, .. } => tools.push(whole),
                Said::Question { .. } => {}
                other => answers.push(other),
            }
        }
        (tools, answers)
    };
    let done = Some(Finish::Done(Whole::Yes));
    let answers = vec![
        Said::Answer("끝난 답".into(), done),
        Said::Answer("끊긴 답".into(), done),
    ];
    assert_eq!(again(), (running.clone(), answers));

    // 앱이 끝을 적지 못하고 꺼진 것 — 마지막 끝의 줄이 없다.
    let store = Store::new(
        &bed.root.join("home/.openmake"),
        bed.root.join("work").to_str().unwrap(),
    )
    .unwrap();
    let file = store.dir().join(format!("{id}.jsonl"));
    let text = std::fs::read_to_string(&file).unwrap();
    let mut lines: Vec<&str> = text.lines().collect();
    let last = lines.iter().rposition(|l| l.contains("\"end\"")).unwrap();
    lines.remove(last);
    std::fs::write(&file, lines.join("\n") + "\n").unwrap();
    let answers = vec![
        Said::Answer("끝난 답".into(), done),
        Said::Answer("끊긴 답".into(), None),
    ];
    assert_eq!(again(), (running.clone(), answers));

    // 둘째 질문의 줄도 잃었다 — 첫 질문의 정상 끝이 끊긴 답의 것이 되지 않는다.
    let question = lines.iter().rposition(|l| l.contains("\"user\"")).unwrap();
    lines.remove(question);
    std::fs::write(&file, lines.join("\n") + "\n").unwrap();
    let answers = vec![
        Said::Answer("끝난 답".into(), None),
        Said::Answer("끊긴 답".into(), None),
    ];
    assert_eq!(again(), (running, answers));
}

/// 하위 에이전트나 저절로 한 요약의 말이 끊겼거나 모르면, 뒤의 답이 정상이어도 온전하지 않다는 것이 함께 간다. 책상에는 정상 끝이다.
#[test]
fn a_cut_subagent_or_summary_is_told_with_the_end() {
    for (finish, want) in [
        ("stop", Whole::Yes),
        ("length", Whole::Cut),
        ("모르는 말", Whole::Unknown),
    ] {
        let bed = Bed::new("cut-inside");
        let ends = |t: &str, finish| sse(&[delta(json!({"content": t}), Some(finish))], true, 4096);
        let summaries = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&summaries);
        let long = "설명 ".repeat(1500);
        let url = overlap::answering(move |body| {
            if body.is_empty() {
                let m = json!({"id": "m", "context_length": 24_000});
                plain("200 OK", &json!({"object": "list", "data": [m]}))
            } else if body.contains("You compress the earlier part") {
                count.fetch_add(1, Ordering::SeqCst);
                ends("요약", finish)
            } else if body.contains("You are a subagent") {
                ends("찾음", finish)
            } else if body.contains("맡겨") && !body.contains("찾음") {
                use_tool("task", json!({"agent": "explore", "prompt": "찾아"}))
            } else {
                ends(&long, "stop")
            }
        });
        let (engine, rx) = bed.talking(&url);
        let ask = |q: &str| {
            engine.send(q.into());
            match done(&rx).pop() {
                Some(Msg::Done { end, whole, .. }) => (end, whole),
                m => panic!("{m:?}"),
            }
        };
        let mut plain = 0;
        // 요약할 만큼 쌓일 때까지.
        while summaries.load(Ordering::SeqCst) == 0 {
            let got = ask("알려 줘");
            let summed = summaries.load(Ordering::SeqCst) > 0;
            let want = if summed { want } else { Whole::Yes };
            assert_eq!(got, (End::Finished, want), "{finish} {plain}");
            plain += 1;
            assert!(plain < 30, "요약하지 않는다");
        }
        assert!(plain > 1);
        engine.open(bed.open(&url, Start::New));
        until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
        assert_eq!(ask("맡겨 줘"), (End::Finished, want), "{finish}");
    }
}

/// 앱의 상한은 200번이다 — 마지막 턴의 도구는 돌리지 않고, 이어서 하라고 알린다. 설정이 있으면 그것을 따른다.
#[test]
fn a_question_may_call_the_model_two_hundred_times() {
    for (tag, config, most) in [
        ("steps", None, 200),
        ("steps-set", Some(r#"{"max_steps": 3}"#), 3),
    ] {
        let bed = Bed::new(tag);
        if let Some(config) = config {
            let file = bed.root.join("home/.openmake/agent.json");
            std::fs::write(&file, config).unwrap();
            #[cfg(unix)]
            std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600))
                .unwrap();
        }
        let lines: String = (1..=300).map(|n| format!("줄 {n}\n")).collect();
        std::fs::write(bed.work("a.txt"), lines).unwrap();
        // 같은 결과가 이어지면 그것으로 먼저 멈춘다.
        let read = |n| use_tool("read", json!({"path": "a.txt", "offset": n, "limit": 1}));
        let list = plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]}));
        let (url, seen) = bed.model((1..=most).map(read).chain([list]).collect());
        let (engine, rx) = bed.talking(&url);
        let before = seen.lock().unwrap().len();
        engine.send("끝까지".into());
        let all = done(&rx);
        assert_eq!(seen.lock().unwrap().len() - before, most);
        let why = all.iter().find_map(|m| match m {
            Msg::Update(Update::Error(why, action)) => Some((why.text.as_str(), *action)),
            _ => None,
        });
        let text = Strings::new(Lang::Ko).get("chat.stepLimit").to_owned();
        assert_eq!(why, Some((text.as_str(), Some(Action::Resume))));
        closed(engine, &rx);

        // 다시 열어도 까닭을 안다.
        let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
        engine.open(bed.open(&url, Start::Last));
        let all = until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
        let ended = all.iter().find_map(|m| match m {
            Msg::Past(_, _, ended) => *ended,
            _ => None,
        });
        assert_eq!(ended, Some(Finished::Limit));
        closed(engine, &rx);
    }
}

/// 길이 상한에 잘린 답은 책상에는 정상 끝이고, 온전하지 않다는 것이 함께 간다. 파일에는 남지 않는다.
#[test]
fn an_answer_cut_by_the_limit_is_finished_but_not_whole() {
    let bed = Bed::new("cut-by-limit");
    let part = delta(json!({"content": "열쇠는 SYN"}), Some("length"));
    let again = [part.clone(), delta(json!({}), Some("stop"))];
    let calls = json!({"tool_calls": [call("c1", "없는__도구", json!({"x": 1}))]});
    // 끝에 대한 두 말이 어긋난다.
    let mut torn = delta(json!({"content": "온전"}), Some("stop"));
    torn["choices"][0]["native_finish_reason"] = json!("MAX_TOKENS");
    let said = |t: &str| delta(json!({"content": t}), None);
    let lone_cr = format!(
        "data: {}\n\n: ping\rdata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        said("온전"),
        said("또"),
        delta(json!({}), Some("stop"))
    );
    let lone_cr = reply("200 OK", "text/event-stream", lone_cr.into_bytes(), 4096);
    let (url, _) = bed.model(vec![
        sse(&[part], true, 4096),
        // 잘렸다고 한 뒤에 끝났다고 또 보낸다.
        sse(&again, true, 4096),
        // 도구만 부르다 잘린 뒤의 정상 답.
        sse(&[delta(calls, Some("length"))], true, 4096),
        says("온전"),
        // 줄을 CR 만으로 나눠 뒤의 글을 읽지 못했다.
        lone_cr,
        sse(&[torn], true, 4096),
        says("온전"),
    ]);
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(bed.open(&url, Start::New));
    let Msg::Opened(head) = next(&rx) else {
        panic!("열리지 않았다");
    };
    let cut = "열쇠는 SYN";
    let turns = [
        (Whole::Cut, cut),
        (Whole::Cut, cut),
        (Whole::Cut, "온전"),
        (Whole::Unknown, "온전"),
        (Whole::Cut, "온전"),
        (Whole::Yes, "온전"),
    ];
    for (want, said) in turns {
        engine.send("알려 줘".into());
        let all = done(&rx);
        let last = Msg::Done {
            end: End::Finished,
            ran_command: false,
            whole: want,
            said: said.len(),
        };
        assert_eq!(all.last(), Some(&last));
    }
    engine.open(bed.open(&url, Start::Id(head.id.unwrap())));
    let past = until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    let past = past.into_iter().find_map(|m| match m {
        Msg::Past(said, ..) => Some(said),
        _ => None,
    });
    let ends = past.unwrap().into_iter().filter_map(|s| match s {
        Said::Answer(_, end) => Some(end),
        _ => None,
    });
    // 다시 열어도 그때의 판정 그대로다.
    let wants = turns.map(|(want, _)| Some(Finish::Done(want)));
    assert_eq!(ends.collect::<Vec<_>>(), wants);
}

/// 다른 이름으로 불러 고쳐도 바뀐 것의 이름은 하나다 — 그 이름으로 비교를 연다. 링크를 지운 것은 링크의 이름이다.
#[cfg(unix)]
#[test]
fn a_file_changed_by_another_name_is_told_by_its_own() {
    let bed = Bed::new("own-name");
    std::fs::create_dir(bed.work("dir")).unwrap();
    std::fs::write(bed.work("dir/a.txt"), "하나\n").unwrap();
    std::fs::write(bed.work("README.md"), "하나\n").unwrap();
    std::os::unix::fs::symlink("dir", bed.work("link")).unwrap();
    std::os::unix::fs::symlink("README.md", bed.work("gone")).unwrap();
    let mut calls = vec![("link/a.txt", "dir/a.txt")];
    // 대소문자를 가리지 않는 디스크에서만 같은 파일이다.
    if bed.work("readme.md").exists() {
        calls.push(("readme.md", "README.md"));
    }
    let mut replies = Vec::new();
    for (path, _) in &calls {
        replies.push(use_tool("read", json!({"path": path})));
        replies.push(use_tool("write", json!({"path": path, "content": "둘\n"})));
    }
    replies.push(use_tool("delete", json!({"path": "gone"})));
    replies.push(says("끝"));
    let mut want: Vec<_> = calls.iter().map(|(_, own)| (*own).to_owned()).collect();
    want.push("gone".into());

    let (url, _) = bed.model(replies);
    let (engine, rx) = bed.talking(&url);
    engine.send("고쳐 줘".into());
    let mut all = Vec::new();
    for _ in &want {
        all.extend(until_msg(&rx, |m| matches!(m, Msg::Ask { .. })));
        let Some(Msg::Ask { id, .. }) = all.last() else {
            unreachable!()
        };
        engine.answer(*id, Answer::Yes);
    }
    all.extend(done(&rx));
    let (mut pieces, mut lines) = (Vec::new(), Vec::new());
    for m in all {
        match m {
            Msg::Update(Update::Changed { path, .. }) => pieces.push(path),
            Msg::Update(Update::ToolEnd { end, .. }) => lines.extend(end.change.map(|c| c.path)),
            _ => {}
        }
    }
    assert_eq!(lines, want);
    assert_eq!(pieces, want);
    for path in &pieces[..calls.len()] {
        let path = path.clone();
        let read = engine
            .look()
            .unwrap()
            .run(move |l| Diff::read(l, path, true));
        let got = bed.rt.block_on(read).unwrap();
        assert!(matches!(got, Diff::Shown { .. }), "{got:?}");
    }
}

/// 엔진이 끝나면 돌던 읽기도 끝나고, 부른 쪽은 그것을 안다.
#[test]
fn a_reading_ends_with_the_engine() {
    let bed = Bed::new("look-end");
    let (url, _) = bed.model(vec![]);
    let (engine, rx) = bed.talking(&url);
    let look = engine.look().unwrap();
    let later = look.clone();
    let stuck = bed.rt.spawn(look.run(|_| std::future::pending::<()>()));
    closed(engine, &rx);
    let stuck = async { tokio::time::timeout(WAIT, stuck).await };
    assert_eq!(bed.rt.block_on(stuck).unwrap().unwrap(), Err(Lost::Closed));
    let late = later.run(|l| Changed::read(l, true));
    assert_eq!(bed.rt.block_on(late), Err(Lost::Closed));
}

/// 되돌리기는 묻고, 물은 것만 하고, 다음 질문에 그 사실이 실린다.
#[test]
fn undoing_asks_first_and_does_what_was_asked() {
    let bed = Bed::new("undo");
    std::fs::write(bed.work("a.txt"), "하나\n").unwrap();
    let write = |path: &str, text: &str| use_tool("write", json!({"path": path, "content": text}));
    let (url, seen) = bed.model(vec![
        use_tool("read", json!({"path": "a.txt"})),
        write("a.txt", "둘\n"),
        write("new.txt", "새\n"),
        says("끝"),
        says("알겠습니다"),
    ]);
    let (engine, rx) = bed.talking(&url);
    let read = |name: &str| std::fs::read_to_string(bed.work(name)).ok();
    let undone = |all: &[Msg]| -> Vec<(String, UndoneState)> {
        let of = |m: &Msg| match m {
            Msg::Update(Update::Undone { files, .. }) => Some(files.clone()),
            _ => None,
        };
        let files = all.iter().filter_map(of).flatten();
        files.map(|f| (f.path, f.state)).collect()
    };
    let quiet = |m: &Msg| {
        matches!(
            m,
            Msg::Done {
                end: End::Undone,
                ..
            }
        )
    };

    engine.undo(false);
    let none = until_msg(&rx, quiet);
    assert!(matches!(none[0], Msg::Update(Update::Note(_))), "{none:?}");

    engine.send("고쳐 줘".into());
    for _ in 0..2 {
        let (id, _) = asked(&rx);
        engine.answer(id, Answer::Yes);
    }
    done(&rx);
    let seen_now = bed.changes(&engine, false);
    let states: Vec<_> = seen_now
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.state))
        .collect();
    assert_eq!(
        states,
        [("a.txt", FileState::Edited), ("new.txt", FileState::New)]
    );
    assert!(seen_now.accepted && seen_now.undo && !seen_now.redo);

    // 거부하면, 답하지 않고 멈추면 그대로다.
    engine.undo(false);
    let (id, ask) = asked(&rx);
    assert!(
        matches!(&ask, Ask::Undo { redo: false, earlier: false, steps } if steps.len() == 2),
        "{ask:?}"
    );
    engine.answer(id, Answer::No);
    assert_eq!(undone(&until_msg(&rx, quiet)), []);
    engine.undo(false);
    asked(&rx);
    engine.stop();
    let all = until_msg(&rx, |m| {
        matches!(
            m,
            Msg::Done {
                end: End::Stopped,
                ..
            }
        )
    });
    assert!(
        all.iter().any(|m| matches!(m, Msg::Withdrawn(_))),
        "{all:?}"
    );
    assert_eq!(read("a.txt").as_deref(), Some("둘\n"));
    assert!(read("new.txt").is_some());

    // 묻는 동안 사람이 고친 파일은 건드리지 않는다.
    engine.undo(false);
    let (id, _) = asked(&rx);
    std::fs::write(bed.work("a.txt"), "사람\n").unwrap();
    engine.answer(id, Answer::Yes);
    let told = undone(&until_msg(&rx, quiet));
    let of = |path: &str, state| (path.to_owned(), state);
    assert_eq!(
        told,
        [
            of("a.txt", UndoneState::Skipped),
            of("new.txt", UndoneState::Removed)
        ]
    );
    assert_eq!(read("a.txt").as_deref(), Some("사람\n"));
    assert_eq!(read("new.txt"), None);

    // 할 수 있는 것이 없으면 묻지 않고 까닭만 말한다.
    engine.undo(false);
    let told = until_msg(&rx, quiet);
    assert!(
        !told.iter().any(|m| matches!(m, Msg::Ask { .. })),
        "{told:?}"
    );
    assert_eq!(undone(&told), [of("a.txt", UndoneState::Skipped)]);

    engine.undo(true);
    let (id, ask) = asked(&rx);
    assert!(matches!(ask, Ask::Undo { redo: true, .. }), "{ask:?}");
    engine.answer(id, Answer::Yes);
    assert_eq!(
        undone(&until_msg(&rx, quiet)),
        [of("new.txt", UndoneState::Done)]
    );
    assert_eq!(read("new.txt").as_deref(), Some("새\n"));

    engine.send("그다음".into());
    done(&rx);
    let last = seen.lock().unwrap().last().unwrap().1.to_string();
    assert!(
        last.contains("[The user undid the file changes") && last.contains("[The user redid"),
        "{last}"
    );
}

/// 되돌린 뒤 이어 연 대화의 다음 질문에도 그 사실이 실린다 — 한 번만.
#[test]
fn an_undo_is_told_after_the_conversation_is_opened_again() {
    let bed = Bed::new("untold");
    let list = || plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]}));
    let (url, seen) = bed.model(vec![
        use_tool("write", json!({"path": "a.txt", "content": "하나\n"})),
        says("끝"),
        list(),
        says("응"),
        list(),
        says("응"),
    ]);
    let (engine, rx) = bed.talking(&url);
    engine.send("만들어 줘".into());
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    done(&rx);
    engine.undo(false);
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    done(&rx);
    assert!(!bed.work("a.txt").exists());
    drop(engine);
    until_msg(&rx, |m| *m == Msg::Closed);
    for _ in 0..2 {
        let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
        engine.open(bed.open(&url, Start::Last));
        until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
        engine.send("이어서".into());
        done(&rx);
        let last = seen.lock().unwrap().last().unwrap().1.to_string();
        let told = "[The user undid the file changes of the previous request: a.txt]";
        assert_eq!(last.matches(told).count(), 1, "{last}");
        drop(engine);
        until_msg(&rx, |m| *m == Msg::Closed);
    }
}

/// 업데이트나 종료로 답의 도중에 끊긴 대화도 저장돼 있다 — 이어 열면 한 일을 알고, 되돌릴 수 있다.
#[test]
fn a_conversation_cut_in_the_middle_goes_on_when_opened_again() {
    let bed = Bed::new("cut");
    let write = |path: &str| use_tool("write", json!({"path": path, "content": "하나\n"}));
    let (url, seen) = bed.model(vec![
        write("a.txt"),
        write("b.txt"),
        plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]})),
        says("응"),
    ]);
    let (engine, rx) = bed.talking(&url);
    engine.send("둘을 만들어 줘".into());
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    // 둘째의 허락을 묻는 채로 끊는다.
    asked(&rx);
    drop(engine);
    until_msg(&rx, |m| *m == Msg::Closed);
    assert!(bed.work("a.txt").exists() && !bed.work("b.txt").exists());

    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(bed.open(&url, Start::Last));
    until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    engine.send("이어서".into());
    done(&rx);
    let last = seen.lock().unwrap().last().unwrap().1.to_string();
    for known in ["둘을 만들어 줘", "a.txt", "이어서"] {
        assert!(last.contains(known), "{known}: {last}");
    }
    engine.undo(false);
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    done(&rx);
    assert!(!bed.work("a.txt").exists());
    closed(engine, &rx);
}

/// 마지막 질문의 것을 되돌린 뒤 또 누르면 더 앞의 질문의 것이라고 말한다.
#[test]
fn undoing_an_earlier_question_is_told() {
    let bed = Bed::new("earlier");
    let write = |path: &str| use_tool("write", json!({"path": path, "content": "x\n"}));
    let (url, _) = bed.model(vec![write("a"), says("끝"), write("b"), says("끝")]);
    let (engine, rx) = bed.talking(&url);
    for q in ["하나", "둘"] {
        engine.send(q.into());
        let (id, _) = asked(&rx);
        engine.answer(id, Answer::Yes);
        done(&rx);
    }
    for (redo, want) in [(false, false), (false, true), (true, true), (true, false)] {
        engine.undo(redo);
        let (id, ask) = asked(&rx);
        assert!(
            matches!(ask, Ask::Undo { earlier, .. } if earlier == want),
            "{redo} {want}: {ask:?}"
        );
        engine.answer(id, Answer::Yes);
        done(&rx);
    }
}

/// 답만 한 질문이 뒤에 있으면, 대화를 이어 연 뒤에도 더 앞의 질문의 것이라고 말한다.
#[test]
fn an_earlier_question_is_told_after_opening_again() {
    let bed = Bed::new("earlier-again");
    let (url, _) = bed.model(vec![
        use_tool("write", json!({"path": "a", "content": "x\n"})),
        says("끝"),
        says("답만"),
    ]);
    let earlier = |engine: &Engine, rx: &Receiver<Msg>| {
        engine.undo(false);
        let (id, ask) = asked(rx);
        engine.answer(id, Answer::No);
        done(rx);
        matches!(ask, Ask::Undo { earlier: true, .. })
    };
    let (engine, rx) = bed.talking(&url);
    engine.send("하나".into());
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    done(&rx);
    assert!(!earlier(&engine, &rx));
    engine.send("둘".into());
    done(&rx);
    assert!(earlier(&engine, &rx));
    closed(engine, &rx);

    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(bed.open(&url, Start::Last));
    until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    assert!(earlier(&engine, &rx));
    closed(engine, &rx);
}

/// 답한 뒤에 자리가 바뀐 파일은 묻기 전에 뺀다.
#[cfg(unix)]
#[test]
fn a_file_whose_place_has_moved_is_left_alone() {
    let bed = Bed::new("moved");
    let (url, _) = bed.model(vec![
        use_tool("write", json!({"path": "a.txt", "content": "x\n"})),
        says("끝"),
    ]);
    let (engine, rx) = bed.talking(&url);
    engine.send("만들어 줘".into());
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    done(&rx);
    std::fs::rename(bed.work("a.txt"), bed.work("b.txt")).unwrap();
    std::os::unix::fs::symlink("b.txt", bed.work("a.txt")).unwrap();
    engine.undo(false);
    let all = done(&rx);
    assert!(!all.iter().any(|m| matches!(m, Msg::Ask { .. })), "{all:?}");
    let why = Strings::new(Lang::Ko).get("undo.why.since").to_owned();
    let skipped = |m: &Msg| {
        matches!(m, Msg::Update(Update::Undone { files, .. }) if files.len() == 1
        && files[0].state == UndoneState::Skipped && files[0].why.as_deref() == Some(why.as_str()))
    };
    assert!(all.iter().any(skipped), "{all:?}");
    assert_eq!(std::fs::read_to_string(bed.work("b.txt")).unwrap(), "x\n");
}

/// 할 일 목록은 부를 때마다 통째로 오고, 이어 연 대화에는 마지막 것이 온다.
#[test]
fn todos_come_whole_and_again_when_continued() {
    let bed = Bed::new("todo");
    let list = |items| use_tool("todo", json!({ "items": items }));
    let (url, _) = bed.model(vec![
        list("[~] 읽기\n[ ] 고치기"),
        list("[x] 읽기\n[~] 고치기"),
        says("응"),
    ]);
    let (engine, rx) = bed.talking(&url);
    engine.send("해 줘".into());
    let lists = |all: &[Msg]| -> Vec<Vec<Todo>> {
        let of = |m: &Msg| match m {
            Msg::Update(Update::Todo(t)) => Some(t.clone()),
            _ => None,
        };
        all.iter().filter_map(of).collect()
    };
    let told = lists(&done(&rx));
    let item = |state, text: &str| Todo {
        state,
        text: text.into(),
    };
    use TodoState::{Doing, Done, Pending};
    assert_eq!(
        told,
        [
            vec![item(Doing, "읽기"), item(Pending, "고치기")],
            vec![item(Done, "읽기"), item(Doing, "고치기")],
        ]
    );

    let (again, _) = bed.model(vec![]);
    let mut open = bed.open(&url, Start::Last);
    open.provider = provider(&again);
    engine.open(open);
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    let left = until_msg(&rx, |m| matches!(m, Msg::Update(Update::Todo(_))));
    assert_eq!(lists(&left), told[1..]);
}

/// 가두어 실행하는 곳에서만 돌린다. 허용한 명령은 돌고, 멈추면 그 자식까지 끝난다.
#[cfg(target_os = "macos")]
#[test]
fn stopping_ends_the_running_command() {
    let bed = Bed::new("child");
    let command = "sleep 300 & echo $! > pid; wait";
    let (url, _) = bed.model(vec![use_tool("exec", json!({"command": command}))]);
    let (engine, rx) = bed.talking(&url);
    engine.send("돌려".into());
    let (id, ask) = asked(&rx);
    assert!(matches!(&ask, Ask::Exec(e) if e.sandbox && e.command == command && ask.offers_all()));
    engine.answer(id, Answer::Yes);

    let from = Instant::now();
    let pid = loop {
        let text = std::fs::read_to_string(bed.work("pid")).unwrap_or_default();
        if text.ends_with('\n') {
            break text.trim().to_owned();
        }
        assert!(from.elapsed() < WAIT, "명령이 돌지 않았다");
        std::thread::sleep(Duration::from_millis(50));
    };
    let alive = || {
        let out = std::process::Command::new("/bin/ps")
            .args(["-o", "stat=", "-p", &pid])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&out.stdout);
        !stat.trim().is_empty() && !stat.trim().starts_with('Z')
    };
    assert!(alive());
    engine.stop();
    assert_eq!(done(&rx).last(), Some(&stopped(true)));
    let from = Instant::now();
    while alive() {
        assert!(from.elapsed() < WAIT, "자식이 남았다");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 서버에 이은 호스트가 없어도 훅 둘이 달린다. 패닉한 글은 찍히지 않고, 엔진은 `Closed` 로 끝난다.
#[test]
fn a_panic_ends_only_the_engine() {
    const CHILD: &str = "OMK_APP_ENGINE_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_panic_ends_only_the_engine", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("panic at ") && !err.contains("SECRET"),
            "{err}"
        );
        return;
    }
    let bed = Bed::new("panic");
    let (_engine, rx) = {
        let (engine, rx) = bed.start(Arc::new(|_| panic!("SECRET")));
        engine.open(bed.open("http://127.0.0.1:9", Start::New));
        (engine, rx)
    };
    assert_eq!(next(&rx), Msg::Closed);
    // 이미 달렸으면 거짓이다.
    assert!(!omk_bridge_core::proc::set_spawn_hook(Arc::new(|_| {})));
}

/// 깨진 데가 있는 대화를 이어 열면 앱의 말로 알리고, 무엇이 깨졌는지는 제 칸에 인용한다.
#[test]
fn what_is_missing_from_a_past_chat_is_told_in_the_words_of_the_app() {
    let bed = Bed::new("damaged");
    let (url, _) = bed.model(vec![]);
    let work = bed.root.join("work");
    let base = bed.root.join("home/.openmake");
    let store = Store::new(&base, work.to_str().unwrap()).unwrap();
    let (id, mut journal) = store.start().unwrap();
    for line in [
        json!({"type": "user", "n": 0, "text": "질문"}).to_string(),
        "{깨진 줄".to_owned(),
    ] {
        journal(&line).unwrap();
    }
    drop(journal);
    // 폴더가 열려 있으면 엔진이 읽지 않는다.
    let undo = store.dir().join(format!("{id}.undo"));
    omk_desk::private_file::private_dir(&undo).unwrap();
    std::fs::write(undo.join("index.jsonl"), "깨진 글\n").unwrap();

    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(bed.open(&url, Start::Id(id)));
    let head = loop {
        match next(&rx) {
            Msg::Opened(h) => break h,
            Msg::Ask { id, .. } => engine.answer(id, Answer::Yes),
            Msg::Failed(why) => panic!("{why:?}"),
            _ => {}
        }
    };
    let s = Strings::new(Lang::Ko);
    for (k, what) in [
        ("said.sessionPartly", "(줄 3)"),
        ("said.undoPartly", "깨진 줄 1개"),
    ] {
        let line = head.lines.iter().find(|l| l.text == s.get(k));
        let given = &line
            .unwrap_or_else(|| panic!("{k}: {:?}", head.lines))
            .given;
        assert!(
            matches!(&given[..], [g] if g.text.contains(what) && !g.run),
            "{given:?}"
        );
    }
}
