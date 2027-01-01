//! 부르는 쪽이 준 것([`Given`])이 지켜지는가 — 앱처럼 공개 API 만 쓴다. 서버에는 붙지 않는다.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

use omk_agent::{Access, Change, ChangeAnswer, ChangeRecord, McpAnswer, McpCall};
use omk_bridge_conn::runtime::host_runtime;
use omk_bridge_core::exec::{ConfirmAnswer, ConfirmRequest};
use omk_desk::ask::{Mark, count, rows};
use omk_desk::changes::{self, Now};
use omk_desk::context::{Context, Stop};
use omk_desk::desk::{Desk, Session, Wants};
use omk_desk::early::Early;
use omk_desk::front::{Asked, ExecMore, Front, Given, Note, Notes, Said};
use omk_desk::link::Link;
use omk_desk::providers::{KeySource, Provider};

const KEY: &str = "sk-synthetic-0123456789abcdef";

/// 명령마다 같은 답을 주고, 물음마다 일괄 승인이 나왔는지 적는다.
struct App {
    yes: bool,
    asked: Mutex<Vec<bool>>,
}

impl Front for App {
    fn can_ask(&self) -> bool {
        true
    }
    fn can_grant(&self) -> bool {
        false
    }
    fn exec(&self, _: ConfirmRequest, more: ExecMore) -> Asked<ConfirmAnswer> {
        self.asked.lock().unwrap().push(more.bulk.is_some());
        let yes = self.yes;
        Box::pin(async move {
            match yes {
                true => ConfirmAnswer::Yes,
                false => ConfirmAnswer::No,
            }
        })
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

struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Root {
        let d = std::env::temp_dir().join(format!("omk-given-{tag}-{}", std::process::id()));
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

/// 파일에 키 칸이 없는 연결.
fn keyless(base_url: &str, model: Option<&str>) -> Link {
    Link::Direct(Provider {
        name: "local".into(),
        base_url: base_url.into(),
        key: KeySource::None,
        model: model.map(str::to_owned),
        context_tokens: Some(32_768),
        models: BTreeMap::new(),
        usage_in_stream: true,
    })
}

/// 묻고 가두라고 준다. `key` 는 파일에 없는 키다.
fn given(app: &Arc<App>, key: Option<&'static str>) -> Given {
    Given {
        front: Arc::clone(app) as Arc<dyn Front>,
        notes: Arc::new(Quiet),
        key: Box::new(move |_| Ok(key.map(str::to_owned))),
        env: Box::new(|_| None),
        auto_approve: false,
        sandbox: true,
        max_steps: 50,
        around: None,
    }
}

/// 대화를 열어 쓴다.
fn open<T>(root: &Root, app: &Arc<App>, f: impl AsyncFnOnce(&Session) -> T) -> T {
    let ctx = context(root);
    let link = keyless("http://127.0.0.1:9/v1", Some("m"));
    // 가릴 값(`Desk::new` 의 마지막 인자)으로는 주지 않는다.
    let given = given(app, Some(KEY));
    let work = root.0.join("work").to_str().unwrap().to_owned();
    host_runtime().unwrap().block_on(async {
        let desk = Desk::new(&ctx, given, &work, Wants::default(), link, Vec::new()).await;
        let mut desk = desk.map_err(told).unwrap();
        let session = desk.begin(false).await.map_err(told).unwrap();
        let done = f(&session).await;
        desk.close().await;
        done
    })
}

/// 명령 하나를 부르고 결과의 글을 돌려준다.
fn exec(root: &Root, app: &Arc<App>, command: &str) -> String {
    let args = format!(r#"{{"command":"{command}"}}"#);
    open(root, app, async |s| {
        s.tools.call(Access::Full, "exec", &args).await.text
    })
}

#[test]
fn the_given_key_is_hidden_without_being_listed() {
    let root = Root::new("key");
    let app = Arc::new(App {
        yes: true,
        asked: Mutex::default(),
    });
    let text = exec(&root, &app, &format!("echo {KEY}"));
    assert!(text.contains("[REDACTED]") && !text.contains(KEY), "{text}");
}

/// 키 칸이 없는 연결이 거절당하면 키가 앱에 있을 수 있다고 알린다. 앱처럼 키를 준 쪽에는 말하지 않는다.
#[test]
fn a_refused_connection_without_a_key_is_told_where_the_key_may_be() {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", l.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let mut s = l.accept().unwrap().0;
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut b = [0; 1];
                s.read_exact(&mut b).unwrap();
                head.push(b[0]);
            }
            let refused = "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}";
            s.write_all(refused.as_bytes()).unwrap();
        }
    });
    let root = Root::new("refused");
    let app = Arc::new(App {
        yes: false,
        asked: Mutex::default(),
    });
    let said = |key| {
        let (ctx, link) = (context(&root), keyless(&url, None));
        let work = root.0.join("work").to_str().unwrap().to_owned();
        host_runtime().unwrap().block_on(async {
            let desk = Desk::new(
                &ctx,
                given(&app, key),
                &work,
                Wants::default(),
                link,
                Vec::new(),
            );
            told(desk.await.err().unwrap())
        })
    };
    let before = "키가 받아들여지지 않았습니다 — providers.json 의 local 을 확인하세요";
    assert_eq!(said(Some(KEY)), before);
    let without = said(None);
    assert!(
        without.starts_with(before) && without.contains("키는 앱에만"),
        "{without}"
    );
    server.join().unwrap();
}

/// 물려받은 환경 변수가 자동 승인을 켜고 가두기를 꺼도, 받은 값대로 묻고 가둔다. 변수는 자식 프로세스에만 켠다.
#[test]
fn the_given_choices_win_over_the_environment() {
    const INNER: &str = "OMK_TEST_GIVEN_INNER";
    if std::env::var_os(INNER).is_none() {
        let done = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "the_given_choices_win_over_the_environment"])
            .env(INNER, "1")
            .env("OMK_BRIDGE_AUTO_APPROVE", "1")
            .env("OMK_BRIDGE_SANDBOX", "0")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&done.stdout).into_owned();
        assert!(done.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    let root = Root::new("env");
    let app = Arc::new(App {
        yes: false,
        asked: Mutex::default(),
    });
    let text = exec(&root, &app, "echo hi > made");
    // 일괄 승인은 가두는 때만 내놓는다 — macOS 에서만 이것으로 안다.
    let bulk = cfg!(target_os = "macos");
    assert_eq!(*app.asked.lock().unwrap(), [bulk], "{text}");
    assert!(!root.0.join("work/made").exists());
}

/// 처음 바꾸기 전 내용과 지금 디스크를 견준다 — 이번 질문과 대화 전체가 다르다.
#[test]
fn what_changed_is_read_from_the_disk() {
    let root = Root::new("changes");
    let work = root.0.join("work");
    for (name, now) in [("a", "3\n"), ("same", "0\n"), ("new", "n\n"), ("gone", "x")] {
        std::fs::write(work.join(name), now).unwrap();
    }
    std::fs::write(work.join("raw"), [0xff, 0x00]).unwrap();
    let app = Arc::new(App {
        yes: false,
        asked: Mutex::default(),
    });
    let change = |path: &str, before: Option<&str>, after: Option<&str>| ChangeRecord {
        path: path.into(),
        before: before.map(str::to_owned),
        after: after.map(str::to_owned),
        mode: None,
        lost: false,
    };
    let (all, last) = open(&root, &app, async |s| {
        assert_eq!(changes::of(&s.look(), true).await, []);
        let lost = ChangeRecord {
            lost: true,
            ..change("lost", None, None)
        };
        {
            let mut store = s.store();
            for (question, c) in [
                (1, change("a", Some("1\n"), Some("2\n"))),
                (1, change("same", Some("0\n"), Some("9\n"))),
                (1, change("raw", Some("글"), Some("글2"))),
                (1, lost),
                (2, change("a", Some("2\n"), Some("3\n"))),
                (2, change("new", None, Some("n\n"))),
                (2, change("deleted", Some("d"), None)),
                (2, change("gone", Some("x"), Some("y"))),
            ] {
                store.add(question, &c);
            }
        }
        // 우리가 쓴 뒤에 사라진 파일도 지워진 것이다.
        std::fs::remove_file(work.join("gone")).unwrap();
        (
            changes::of(&s.look(), true).await,
            changes::of(&s.look(), false).await,
        )
    });
    let shown = |files: &[changes::File]| -> Vec<String> {
        let one = |f: &changes::File| match &f.now {
            Now::Differs { new, deleted, edit } => {
                let (added, removed) = count(&rows(edit));
                format!("{} +{added} -{removed} {new} {deleted}", f.path)
            }
            Now::NoRecord => format!("{} 기록 없음", f.path),
            Now::Unread(_) => format!("{} 읽지 못함", f.path),
        };
        files.iter().map(one).collect()
    };
    let new = [
        "new +1 -0 true false",
        "deleted +1 -1 false true",
        "gone +1 -1 false true",
    ];
    assert_eq!(
        shown(&all),
        [
            &["a +1 -1 false false", "raw 읽지 못함", "lost 기록 없음"][..],
            &new[..]
        ]
        .concat()
    );
    assert_eq!(
        shown(&last),
        [&["a +1 -1 false false"][..], &new[..]].concat()
    );
    // 이번 질문의 것은 이번 질문 앞의 내용과 견준다.
    let removed = |files: &[changes::File]| match &files[0].now {
        Now::Differs { edit, .. } => rows(edit)
            .iter()
            .find(|r| r.mark == Mark::Removed)
            .map(|r| r.text.to_string()),
        _ => None,
    };
    assert_eq!(removed(&all).as_deref(), Some("1"));
    assert_eq!(removed(&last).as_deref(), Some("2"));
}
