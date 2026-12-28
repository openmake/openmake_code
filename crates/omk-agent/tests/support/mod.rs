//! 시험의 공통 부분 — 가짜 서버, 작업 폴더, 확인에 답하는 쪽.
#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

#[cfg(unix)]
pub mod mcp;
#[path = "../../../omk-api/src/contract_tests/strict.rs"]
mod strict;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use omk_agent::{
    AgentError, AgentOptions, ChangeAnswer, ChangePolicy, ChatClient, Conversation, Event, Outcome,
    Tools, run,
};
use omk_api::rsi::{EvidenceEvent, ScopeType};
use omk_api::{ApiKey, OpenAiClient, RequestLimits};
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::js_regex;
use omk_bridge_core::platform::Platform;
use serde_json::Value;

// 시험 파일마다 쓰는 것이 다르다.
#[allow(unused_imports)]
pub use omk_fake_model::{KEY, Reply, Seen, asks, call, delta, plain, reply, says, serve, sse};

pub struct Tmp(pub PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `밖.txt` 와 작업 폴더 `w`(파일 몇 개).
pub fn folder() -> Tmp {
    static N: AtomicU32 = AtomicU32::new(0);
    let root = std::env::temp_dir().join(format!(
        "omk-agent-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&root);
    let w = root.join("w");
    for d in ["src", ".openmake", ".git"] {
        std::fs::create_dir_all(w.join(d)).unwrap();
    }
    for (p, text) in [
        ("../밖.txt", "OUTSIDE"),
        ("a.txt", "판 1.2.3\n"),
        ("src/b.rs", "fn main() {}\n"),
        (".env", "SECRETVALUE"),
        (".openmake/config.json", "SECRETVALUE"),
        (".git/config", "SECRETVALUE"),
    ] {
        std::fs::write(w.join(p), text).unwrap();
    }
    Tmp(root)
}

/// 확인 창에 뜬 것을 모으고 정해 둔 답을 차례로 준다 — 다 쓰면 거절.
#[derive(Clone, Default)]
pub struct Asked<A> {
    answers: Arc<Mutex<VecDeque<A>>>,
    pub seen: Arc<Mutex<Vec<String>>>,
}

impl<A> Asked<A> {
    pub fn new(answers: impl IntoIterator<Item = A>) -> Asked<A> {
        Asked {
            answers: Arc::new(Mutex::new(answers.into_iter().collect())),
            seen: Arc::default(),
        }
    }

    pub fn next(&self, what: String) -> Option<A> {
        self.seen.lock().unwrap().push(what);
        self.answers.lock().unwrap().pop_front()
    }

    pub fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

pub fn asking(a: &Asked<ChangeAnswer>) -> ChangePolicy {
    let a = a.clone();
    ChangePolicy::Ask(Box::new(move |c| {
        let answer = a.next(format!("{c:?}")).unwrap_or(ChangeAnswer::No);
        Box::pin(async move { answer })
    }))
}

pub fn core(t: &Tmp) -> BridgeCore {
    BridgeCore::new(BridgeCoreOptions {
        folder: t.0.join("w").to_str().unwrap().to_owned(),
        fs_timeout_ms: 5000,
        on_task_end: None,
    })
    .unwrap()
}

/// 샌드박스를 끈 실행 호스트를 얹은 코어 — 확인은 `a` 가 답한다.
pub fn exec_core(t: &Tmp, a: &Asked<ConfirmAnswer>) -> BridgeCore {
    core(t).with_exec_host(exec_host(t, a))
}

pub fn exec_host(t: &Tmp, a: &Asked<ConfirmAnswer>) -> ExecHost {
    let a = a.clone();
    let home = t.0.to_str().unwrap().to_owned();
    ExecHost {
        confirm: Box::new(move |req| {
            let answer = a.next(req.command).unwrap_or(ConfirmAnswer::No);
            Box::pin(async move { answer })
        }),
        env: vec![
            ("PATH".to_owned(), std::env::var("PATH").unwrap()),
            ("HOME".to_owned(), home.clone()),
        ],
        home: home.clone(),
        platform: if cfg!(windows) {
            Platform::Win32
        } else {
            Platform::Linux
        },
        sandbox_enabled: false,
        sandbox_profile_dir: home,
        auto_approve_all: false,
        on_auto_approve_change: None,
        exec_timeout_ms: 20_000,
    }
}

/// 파일 변경을 묻지 않는 도구(셸 실행 호스트 없음).
pub async fn tools(t: &Tmp) -> Tools {
    Tools::new(core(t), 5000, ChangePolicy::Allow)
        .await
        .unwrap()
}

pub fn chat(url: &str, body_max_bytes: usize) -> ChatClient {
    let limits = RequestLimits {
        timeout: Duration::from_secs(5),
        body_max_bytes,
    };
    ChatClient::new(OpenAiClient::new(url, ApiKey::new(KEY).unwrap(), limits, false).unwrap())
}

pub fn block<T>(f: impl Future<Output = T>) -> T {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async { tokio::time::timeout(Duration::from_secs(20), f).await })
        .expect("시간 초과")
}

/// 루프를 한 번 돌린다 — 결과, 알림을 적은 글, 서버가 받은 요청.
pub async fn go_with(
    tools: &Tools,
    replies: Vec<Reply>,
    max_steps: usize,
    stream: bool,
) -> (Result<Outcome, AgentError>, String, Vec<(String, Value)>) {
    let (url, seen) = serve(replies).await;
    let opts = AgentOptions {
        model: "m".into(),
        max_steps,
        stream,
        context_tokens: 1 << 20,
        ..AgentOptions::default()
    };
    let mut talk = Conversation::default();
    let mut log = String::new();
    let mut note = |e: Event<'_>| log.push_str(&format!("{e:?}\n"));
    let r = run(
        &chat(&url, 1 << 20),
        tools,
        &opts,
        &mut talk,
        "질문",
        &mut note,
    )
    .await;
    let seen = seen.lock().unwrap().clone();
    (r, log, seen)
}

pub fn go(
    replies: Vec<Reply>,
    max_steps: usize,
    stream: bool,
) -> (Result<Outcome, AgentError>, String, Vec<(String, Value)>) {
    let t = folder();
    block(async { go_with(&tools(&t).await, replies, max_steps, stream).await })
}

/// 실제로 만든 증거가 서버의 계약(`contracts/openapi.v1.json`)에 맞는가 — 값의 모양까지 본다.
pub fn keeps_the_contract(all: &[EvidenceEvent]) {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../contracts/openapi.v1.json"
    );
    let api: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let event = api
        .pointer("/paths/~1api~1rsi~1evidence/post/requestBody/content/application~1json/schema/properties/events/items")
        .unwrap();
    let strict = strict::Strict {
        api: &api,
        matches: |pattern, text| {
            let units: Vec<u16> = text.encode_utf16().collect();
            js_regex::compile(pattern, false)
                .unwrap()
                .test_units(&units)
        },
        except: &[],
    };
    for e in all {
        let v = serde_json::to_value(e).unwrap();
        strict.check(event, &v, "events[]").unwrap();
        // 문서의 설명에만 있는 규칙 — 폴더는 해시로만 받는다.
        assert_eq!(e.scope.kind, ScopeType::Repo);
        assert!((strict.matches)("^[0-9a-f]{16,64}$", &e.scope.id));
    }
}
