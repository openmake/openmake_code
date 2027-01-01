//! `/이름` 으로 묻는 일 — 표시와 모드가 그 질문에만 붙는다.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;

use omk_agent::{Access, Began, Change, ChangeAnswer, Event, McpAnswer, McpCall, Place, Received};
use omk_bridge_conn::runtime::host_runtime;
use omk_bridge_core::exec::{ConfirmAnswer, ConfirmRequest};
use omk_desk::called::{Called, Filled};
use omk_desk::context::{Context, Stop};
use omk_desk::desk::{Desk, Session, Wants};
use omk_desk::early::Early;
use omk_desk::front::{Asked, ExecMore, Front, Given, Note, Notes, Progress, Said};
use omk_desk::link::Link;
use omk_desk::providers::{KeySource, Provider};

struct App;

impl Front for App {
    fn can_ask(&self) -> bool {
        true
    }
    fn can_grant(&self) -> bool {
        false
    }
    fn exec(&self, _: ConfirmRequest, _: ExecMore) -> Asked<ConfirmAnswer> {
        Box::pin(async { ConfirmAnswer::No })
    }
    fn change(&self, _: Change, _: Option<String>) -> Asked<ChangeAnswer> {
        Box::pin(async { ChangeAnswer::No })
    }
    fn mcp(&self, _: McpCall, _: Option<String>) -> Asked<McpAnswer> {
        Box::pin(async { McpAnswer::No })
    }
    fn early(&self, _: Early) -> Asked<Option<bool>> {
        Box::pin(async { Some(false) })
    }
    fn abandoned(&self, _: &str) {}
}

struct Quiet;

impl Notes for Quiet {
    fn say(&self, _: Note) {}
    fn received(&self, text: &str) -> String {
        text.to_owned()
    }
}

struct Screen;

impl Progress for Screen {
    fn show(&mut self, _: &Event<'_>) {}
    fn close_line(&mut self) {}
}

struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Root {
        let d = std::env::temp_dir().join(format!("omk-called-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("home/.openmake")).unwrap();
        std::fs::create_dir_all(d.join("work")).unwrap();
        Root(d)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn told(why: Stop) -> String {
    match why {
        Stop::Exit(code) => format!("exit {code}"),
        Stop::Error(m) | Stop::Named(Said { text: m, .. }) => m,
    }
}

fn context(root: &Root) -> Context {
    let home = root.0.join("home");
    Context {
        dir: home.join(".openmake"),
        home: home.to_str().unwrap().to_owned(),
        insecure_http: false,
    }
}

fn keyless(base_url: &str) -> Link {
    Link::Direct(Provider {
        name: "local".into(),
        base_url: base_url.into(),
        key: KeySource::None,
        model: Some("m".into()),
        context_tokens: Some(32_768),
        models: BTreeMap::new(),
        usage_in_stream: true,
    })
}

fn given() -> Given {
    Given {
        front: Arc::new(App) as Arc<dyn Front>,
        notes: Arc::new(Quiet),
        key: Box::new(|_| Ok(None)),
        env: Box::new(|_| None),
        auto_approve: false,
        sandbox: true,
        max_steps: 50,
        around: None,
    }
}

fn says(text: &str) -> String {
    let mut s = String::new();
    for (delta, finish) in [
        (format!(r#"{{"content":"{text}"}}"#), "null"),
        ("{}".to_owned(), r#""stop""#),
    ] {
        s.push_str(&format!(
            "data: {{\"choices\":[{{\"index\":0,\"delta\":{delta},\"finish_reason\":{finish}}}] }}\n\n"
        ));
    }
    s.push_str("data: [DONE]\n\n");
    s
}

/// 답을 차례로 주고 받은 요청 글을 모은다. 모델 목록 물음은 세지 않는다.
fn serve(replies: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for body in replies {
            loop {
                let (mut s, _) = l.accept().unwrap();
                let asked = read_request(&mut s);
                if asked.starts_with("GET /v1/models ") || asked.starts_with("GET /api/v1/models ")
                {
                    let list = r#"{"object":"list","data":[{"id":"m","object":"model","owned_by":"openmake"}]}"#;
                    write!(
                        s,
                        "HTTP/1.1 200 X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{list}",
                        list.len()
                    )
                    .unwrap();
                    continue;
                }
                seen.push(asked);
                write!(
                    s,
                    "HTTP/1.1 200 X\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                break;
            }
        }
        seen
    });
    (url, h)
}

fn read_request(s: &mut std::net::TcpStream) -> String {
    let mut buf = Vec::new();
    loop {
        let mut b = [0u8; 4096];
        let n = s.read(&mut b).unwrap();
        buf.extend_from_slice(&b[..n]);
        let text = String::from_utf8_lossy(&buf);
        let Some((head, _)) = text.split_once("\r\n\r\n") else {
            assert!(n > 0, "요청이 끊겼다");
            continue;
        };
        let len: usize = head
            .to_lowercase()
            .lines()
            .find_map(|l| l.strip_prefix("content-length: ").map(str::to_owned))
            .map_or(0, |v| v.parse().unwrap());
        if buf.len() >= head.len() + 4 + len {
            break;
        }
        assert!(n > 0, "요청이 끊겼다");
    }
    String::from_utf8(buf).unwrap()
}

fn open<T>(root: &Root, url: &str, f: impl AsyncFnOnce(&Desk<'_>, &mut Session) -> T) -> T {
    let ctx = context(root);
    let work = root.0.join("work").to_str().unwrap().to_owned();
    let url = url.to_owned();
    host_runtime().unwrap().block_on(async {
        let mut desk = Desk::new(
            &ctx,
            given(),
            &work,
            Wants::default(),
            keyless(&url),
            Vec::new(),
        )
        .await
        .map_err(told)
        .unwrap();
        let mut session = desk.begin(false).await.map_err(told).unwrap();
        let done = f(&desk, &mut session).await;
        desk.close().await;
        done
    })
}

#[test]
fn a_plain_question_does_not_keep_an_earlier_mark() {
    let (url, server) = serve(vec![says("답")]);
    let root = Root::new("plain");
    open(&root, &url, async |desk, s| {
        s.talk.set_received(Some(Received {
            place: Place::Folder("/w".into()),
            typed: Some("/look 대문".into()),
        }));
        desk.ask(s, "질문", Began::at(0), &mut Screen)
            .await
            .map_err(told)
            .unwrap();
        assert_eq!(s.talk.withdraw(|_| false).count, 0);
    });
    server.join().unwrap();
}

#[test]
fn a_called_question_is_marked_and_scoped() {
    let (url, server) = serve(vec![says("하나"), says("둘")]);
    let root = Root::new("called");
    open(&root, &url, async |desk, s| {
        let f = Filled {
            question: "대문 을 살펴봐".into(),
            typed: "/look 대문".into(),
            place: Some(Place::Folder("/w".into())),
            mode: Some(Access::ReadOnly),
            shell: false,
            skill: None,
        };
        desk.ask_called(s, f, Began::at(0), &mut Screen)
            .await
            .map_err(told)
            .unwrap();
        assert_eq!(s.opts().access, Access::Full);
        assert_eq!(s.talk.withdraw(|_| false).count, 1);
        desk.ask(s, "그냥 질문", Began::at(0), &mut Screen)
            .await
            .map_err(told)
            .unwrap();
    });
    let seen = server.join().unwrap();
    assert!(!seen[0].contains(r#""name":"edit""#), "{}", seen[0]);
    assert!(seen[1].contains(r#""name":"edit""#), "{}", seen[1]);
}

/// 계획 모드 밖에서 도는 명령을 멈추면 계획 모드로 돌아온다.
#[test]
fn a_dropped_question_gives_the_access_back() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", l.local_addr().unwrap());
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = std::thread::spawn(move || {
        loop {
            let (mut s, _) = l.accept().unwrap();
            let asked = read_request(&mut s);
            if asked.starts_with("GET ") {
                let list = r#"{"object":"list","data":[{"id":"m","object":"model","owned_by":"openmake"}]}"#;
                write!(
                s,
                "HTTP/1.1 200 X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{list}",
                list.len()
            )
            .unwrap();
                continue;
            }
            tx.send(()).unwrap();
            // 답하지 않고, 버린 쪽이 연결을 닫을 때까지 붙든다.
            let _ = s.read(&mut [0]);
            break;
        }
    });
    let root = Root::new("dropped");
    let ctx = context(&root);
    let work = root.0.join("work").to_str().unwrap().to_owned();
    host_runtime().unwrap().block_on(async {
        let mut desk = Desk::new(&ctx, given(), &work, Wants::default(), keyless(&url), Vec::new())
            .await
            .map_err(told)
            .unwrap();
        let mut s = desk.begin(false).await.map_err(told).unwrap();
        let f = Filled {
            question: "대문 을 살펴봐".into(),
            typed: "/look 대문".into(),
            place: None,
            mode: Some(Access::Full),
            shell: false,
            skill: None,
        };
        s.set_access(Access::ReadOnly);
        let mut screen = Screen;
        tokio::select! {
            _ = desk.ask_called(&mut s, f, Began::at(0), &mut screen) => panic!("답이 오면 안 된다"),
            _ = rx => {}
        }
        assert_eq!(s.opts().access, Access::ReadOnly);
        desk.close().await;
    });
    server.join().unwrap();
}

#[test]
fn called_goes_builtin_then_command_then_skill() {
    let (url, server) = serve(vec![says("답"), says("답2")]);
    let root = Root::new("order");
    let home = root.0.join("home");
    let put = |path: &str, text: &str| {
        let file = home.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    put(".openmake/commands/look.md", "명령 글 $1\n");
    for (id, hidden) in [("look", false), ("open", false), ("deep", true)] {
        let mark = if hidden {
            "disable-model-invocation: true\n"
        } else {
            ""
        };
        put(
            &format!(".agents/skills/{id}/SKILL.md"),
            &format!("---\nname: {id}\ndescription: {id} 설명\n{mark}---\n{id} 본문\n"),
        );
    }
    open(&root, &url, async |desk, s| {
        match desk.called(s, "/look 대문").await.unwrap() {
            Called::Filled(f) => {
                assert_eq!(f.skill, None);
                assert!(f.question.contains("명령 글"), "{}", f.question);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(desk.called(s, "/open").await.unwrap(), Called::Builtin);
        assert_eq!(
            desk.called(s, "/none").await.unwrap(),
            Called::Unknown("/none".into())
        );
        let Called::Filled(f) = desk.called(s, "/deep 대문").await.unwrap() else {
            panic!("스킬이어야 한다");
        };
        assert_eq!(f.skill.as_deref(), Some("deep"));
        desk.ask_called(s, f, Began::at(0), &mut Screen)
            .await
            .map_err(told)
            .unwrap();
        assert_eq!(s.talk.first_question(), Some("/deep 대문"));
        // 받은 스킬이면 빼는 표시가 붙는다.
        let f = Filled {
            question: "받은 글".into(),
            typed: "/deep 대문".into(),
            place: Some(Place::Folder("/w".into())),
            mode: None,
            shell: false,
            skill: Some("deep".into()),
        };
        desk.ask_called(s, f, Began::at(0), &mut Screen)
            .await
            .map_err(told)
            .unwrap();
        assert_eq!(s.talk.withdraw(|_| false).count, 1);
    });
    let seen = server.join().unwrap();
    assert!(
        seen[0].contains(r#""content":"/deep 대문\n\n[Skill deep from user files."#),
        "{}",
        seen[0]
    );
}
