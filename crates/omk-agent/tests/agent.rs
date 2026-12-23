//! 로컬 가짜 서버(127.0.0.1:0)로 도는 루프 시험. 외부 서버·실키 없음.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use omk_agent::{AgentError, AgentOptions, ChatClient, Event, Outcome, ReadOnlyTools, run};
use omk_api::{ApiKey, OpenAiClient, RequestLimits};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 합성 키 — 출력·오류에 나오면 안 되는 표식.
const KEY: &str = "omk_test_SYNTHKEY_marker";

/// 응답 하나 — 본문을 이 조각들로 나눠 보낸다.
struct Reply {
    head: String,
    parts: Vec<Vec<u8>>,
}

fn reply(status: &str, kind: &str, body: Vec<u8>, part: usize) -> Reply {
    Reply {
        head: format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        ),
        parts: body.chunks(part).map(<[u8]>::to_vec).collect(),
    }
}

fn plain(status: &str, v: &Value) -> Reply {
    reply(status, "application/json", v.to_string().into_bytes(), 4096)
}

fn sse(events: &[Value], done: bool, part: usize) -> Reply {
    let mut s: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    if done {
        s.push_str("data: [DONE]\n\n");
    }
    reply("200 OK", "text/event-stream", s.into_bytes(), part)
}

fn delta(d: Value, finish: Option<&str>) -> Value {
    json!({"choices": [{"index": 0, "delta": d, "finish_reason": finish}]})
}

fn call(id: &str, name: &str, args: Value) -> Value {
    json!({"id": id, "type": "function", "function": {"name": name, "arguments": args.to_string()}})
}

fn asks(calls: &[Value]) -> Reply {
    plain(
        "200 OK",
        &json!({"choices": [{"message": {"role": "assistant", "content": null, "tool_calls": calls}, "finish_reason": "tool_calls"}]}),
    )
}

fn says(text: &str) -> Reply {
    plain(
        "200 OK",
        &json!({"choices": [{"message": {"role": "assistant", "content": text}, "finish_reason": "stop"}]}),
    )
}

type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// 정해 둔 응답을 차례로 준다. 받은 요청(헤더 글, 본문)을 모은다.
async fn serve(replies: Vec<Reply>) -> (String, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let seen = Seen::default();
    let sink = Arc::clone(&seen);
    tokio::spawn(async move {
        for r in replies {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = Vec::new();
            let (head, body) = loop {
                let mut b = [0u8; 4096];
                let n = s.read(&mut b).await.unwrap();
                assert!(n > 0, "요청이 끊겼다");
                buf.extend_from_slice(&b[..n]);
                let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8(buf[..end].to_vec())
                    .unwrap()
                    .to_lowercase();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .map_or(0, |v| v.parse().unwrap());
                if buf.len() >= end + 4 + len {
                    break (head, buf[end + 4..].to_vec());
                }
            };
            let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
            sink.lock().unwrap().push((head, body));
            s.write_all(r.head.as_bytes()).await.unwrap();
            for p in r.parts {
                if s.write_all(&p).await.is_err() {
                    break;
                }
                let _ = s.flush().await;
                tokio::task::yield_now().await;
            }
        }
    });
    (url, seen)
}

struct Tmp(PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `밖.txt` 와 작업 폴더 `w`(파일 몇 개).
fn folder() -> Tmp {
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

fn tools(t: &Tmp) -> ReadOnlyTools {
    ReadOnlyTools::new(t.0.join("w").to_str().unwrap(), 5000).unwrap()
}

fn chat(url: &str, body_max_bytes: usize) -> ChatClient {
    let limits = RequestLimits {
        timeout: Duration::from_secs(5),
        body_max_bytes,
    };
    ChatClient::new(OpenAiClient::new(url, ApiKey::new(KEY).unwrap(), limits).unwrap())
}

fn block<T>(f: impl Future<Output = T>) -> T {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async { tokio::time::timeout(Duration::from_secs(20), f).await })
        .expect("시간 초과")
}

/// 루프를 한 번 돌린다 — 결과, 알림을 적은 글, 서버가 받은 요청.
fn go(
    replies: Vec<Reply>,
    max_turns: usize,
    stream: bool,
) -> (Result<Outcome, AgentError>, String, Vec<(String, Value)>) {
    let t = folder();
    block(async {
        let (url, seen) = serve(replies).await;
        let opts = AgentOptions {
            model: "m".into(),
            max_turns,
            stream,
        };
        let mut log = String::new();
        let r = run(
            &chat(&url, 1 << 20),
            &tools(&t),
            &opts,
            "질문",
            &mut |e: Event<'_>| log.push_str(&format!("{e:?}\n")),
        )
        .await;
        let seen = seen.lock().unwrap().clone();
        (r, log, seen)
    })
}

#[test]
fn one_round_of_tool_calls() {
    let (r, _, seen) = go(
        vec![
            asks(&[
                call("c1", "read", json!({"path": "a.txt"})),
                call(
                    "c2",
                    "code_nav",
                    json!({"op": "grep", "pattern": "main", "glob": "*.rs"}),
                ),
                call("c3", "code_nav", json!({"op": "files"})),
            ]),
            says("1.2.3 입니다"),
        ],
        5,
        false,
    );
    assert_eq!(
        r.unwrap(),
        Outcome {
            answer: "1.2.3 입니다".into(),
            turns: 2,
            cut_off: false
        }
    );
    let (head, first) = &seen[0];
    assert!(head.starts_with("post /api/v1/chat/completions http/1.1\r\n"));
    assert!(head.contains(&format!("\r\nx-api-key: {}", KEY.to_lowercase())));
    assert!(head.contains("\r\nx-openmake-raw: 1"));
    assert_eq!(
        (&first["model"], &first["stream"]),
        (&json!("m"), &json!(false))
    );
    let names: Vec<_> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["read", "code_nav"]);
    let m = seen[1].1["messages"].as_array().unwrap();
    assert_eq!(m.len(), 6);
    assert_eq!(
        m[2]["tool_calls"][0]["function"]["arguments"],
        r#"{"path":"a.txt"}"#
    );
    assert_eq!(
        m[3],
        json!({"role": "tool", "tool_call_id": "c1", "content": "판 1.2.3\n"})
    );
    assert_eq!(
        m[4]["content"],
        "(자격증명 파일 1개 건너뜀)\nsrc/b.rs:1:fn main() {}"
    );
    let files = m[5]["content"].as_str().unwrap();
    assert!(
        files.contains("a.txt (1줄)") && !files.contains("config"),
        "{files}"
    );
}

/// 서버의 꼴(`index` 없이 한 조각)과 OpenAI 의 꼴(`index` 로 나눔), 어떤 바이트 경계로 와도 같다.
#[test]
fn stream_pieces_are_joined() {
    let whole = vec![
        delta(json!({"role": "assistant"}), None),
        delta(json!({"content": "봅니다 😀"}), None),
        delta(
            json!({"tool_calls": [call("x", "read", json!({"path": "a.txt"})), call("y", "read", json!({"path": "src/b.rs"}))]}),
            None,
        ),
        delta(json!({}), Some("tool_calls")),
    ];
    let split = vec![
        delta(json!({"content": "봅니다"}), None),
        delta(json!({"content": " 😀"}), None),
        delta(
            json!({"tool_calls": [{"index": 0, "id": "x", "function": {"name": "read", "arguments": ""}}]}),
            None,
        ),
        delta(
            json!({"tool_calls": [{"index": 1, "id": "y", "function": {"name": "read", "arguments": "{\"path\":"}}]}),
            None,
        ),
        delta(
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "{\"path\":\"a.txt\"}"}}]}),
            None,
        ),
        delta(
            json!({"tool_calls": [{"index": 1, "function": {"arguments": "\"src/b.rs\"}"}}]}),
            None,
        ),
        delta(json!({}), Some("tool_calls")),
        json!({"choices": [], "usage": {}}),
    ];
    for events in [whole, split] {
        for part in [1, 7, 4096] {
            let end = [
                delta(json!({"content": "끝"}), None),
                delta(json!({}), Some("length")),
            ];
            let (r, _, seen) = go(
                vec![sse(&events, true, part), sse(&end, true, part)],
                5,
                true,
            );
            let r = r.unwrap();
            assert_eq!((r.answer.as_str(), r.cut_off), ("끝", true));
            let m = &seen[1].1["messages"];
            assert_eq!(m[2]["content"], "봅니다 😀");
            assert_eq!(m[3]["content"], "판 1.2.3\n");
            assert_eq!(m[4]["tool_call_id"], "y");
            assert_eq!(m[4]["content"], "fn main() {}\n");
        }
    }
}

/// 도중에 끊긴 스트림의 반쪽 답·반쪽 인자를 쓰지 않는다.
#[test]
fn a_cut_stream_is_an_error() {
    let half = [delta(json!({"content": "반쪽"}), None)];
    for done in [false, true] {
        let (r, _, _) = go(vec![sse(&half, done, 4096)], 5, true);
        assert_eq!(format!("{:?}", r.unwrap_err()), "Api(Network)");
    }
}

#[test]
fn turns_are_limited_and_the_last_calls_do_not_run() {
    let again = || asks(&[call("c", "read", json!({"path": "a.txt"}))]);
    let (r, log, seen) = go((0..5).map(|_| again()).collect(), 3, false);
    assert!(matches!(r, Err(AgentError::TurnLimit(3))));
    assert_eq!(seen.len(), 3);
    assert_eq!(log.matches("ToolEnd").count(), 2);
}

#[test]
fn calls_in_one_turn_are_limited() {
    let many: Vec<_> = (0..10)
        .map(|i| call(&format!("c{i}"), "read", json!({"path": "a.txt"})))
        .collect();
    let (r, _, seen) = go(vec![asks(&many), says("끝")], 5, false);
    r.unwrap();
    let m = seen[1].1["messages"].as_array().unwrap();
    // 부른 것마다 답이 있어야 한다.
    assert_eq!(m.len(), 3 + 10);
    assert_eq!(m[10]["content"], "판 1.2.3\n");
    assert!(m[11]["content"].as_str().unwrap().contains("8개까지만"));
}

#[test]
fn tools_that_were_not_offered_never_run() {
    let t = folder();
    block(async {
        let tools = tools(&t);
        for name in [
            "exec",
            "write",
            "delete",
            "browser",
            "worktree",
            "list",
            "test_runner",
            "READ",
            "",
        ] {
            let args = json!({"command": "touch made", "path": "made", "contentB64": "eA==", "kind": name});
            let r = tools.call(name, &args.to_string()).await;
            assert!(!r.ok && r.text.contains("쓸 수 없는 도구"), "{name}: {r:?}");
        }
        // 허용한 도구의 인자로 다른 종류나 폴더를 끼워 넣지 못한다.
        let args =
            json!({"kind": "delete", "command": "touch made", "folder": "src", "path": "a.txt"});
        let r = tools.call("read", &args.to_string()).await;
        assert_eq!((r.ok, r.text.as_str()), (true, "판 1.2.3\n"));
        for bad in [
            "",
            "[]",
            "{",
            "{}",
            r#"{"path":1}"#,
            r#"{"path":["a.txt"]}"#,
        ] {
            assert!(!tools.call("read", bad).await.ok, "{bad}");
        }
    });
    let w = t.0.join("w");
    assert!(w.join("a.txt").exists() && !w.join("made").exists());
}

#[test]
fn paths_outside_the_folder_are_refused() {
    let t = folder();
    let outside = t.0.join("밖.txt").to_str().unwrap().to_owned();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, t.0.join("w/link")).unwrap();
    block(async {
        let tools = tools(&t);
        let mut paths = vec!["../밖.txt", "src/../../밖.txt", outside.as_str()];
        if cfg!(unix) {
            paths.push("link");
        }
        for p in paths {
            for (name, args) in [
                ("read", json!({"path": p})),
                (
                    "code_nav",
                    json!({"op": "grep", "pattern": "OUT", "path": p}),
                ),
            ] {
                let r = tools.call(name, &args.to_string()).await;
                assert!(!r.ok && r.text.contains("거부"), "{name} {p}: {r:?}");
                assert!(!r.text.contains("OUTSIDE"));
            }
        }
    });
}

#[test]
fn credential_files_are_refused() {
    let t = folder();
    #[cfg(unix)]
    std::os::unix::fs::symlink(t.0.join("w/.env"), t.0.join("w/notes.txt")).unwrap();
    block(async {
        let tools = tools(&t);
        let mut paths = vec![
            ".env",
            ".ENV",
            ".openmake/config.json",
            ".openmake",
            ".git/config",
            ".git",
        ];
        if cfg!(unix) {
            paths.push("notes.txt");
        }
        for p in paths {
            for (name, args) in [
                ("read", json!({"path": p})),
                (
                    "code_nav",
                    json!({"op": "grep", "pattern": "SECRET", "path": p}),
                ),
            ] {
                let r = tools.call(name, &args.to_string()).await;
                assert!(!r.ok && r.text.contains("자격증명"), "{name} {p}: {r:?}");
            }
        }
        let r = tools
            .call("code_nav", r#"{"op":"grep","pattern":"SECRET"}"#)
            .await;
        assert!(r.ok && !r.text.contains("SECRETVALUE"), "{r:?}");
    });
    let inside = t.0.join("w/.openmake");
    assert!(ReadOnlyTools::new(inside.to_str().unwrap(), 5000).is_err());
}

#[test]
fn results_are_cut_and_huge_files_or_folders_refused() {
    let t = folder();
    std::fs::write(t.0.join("w/long.txt"), "가".repeat(100_000)).unwrap();
    std::fs::File::create(t.0.join("w/huge.bin"))
        .unwrap()
        .set_len(9 * 1024 * 1024)
        .unwrap();
    block(async {
        let tools = tools(&t);
        let r = tools.call("read", r#"{"path":"long.txt"}"#).await;
        assert!(r.ok && r.text.len() < 66_000 && r.text.contains("300000 bytes"));
        let r = tools.call("read", r#"{"path":"huge.bin"}"#).await;
        assert!(!r.ok && r.text.contains("너무 큽니다"), "{r:?}");
        let r = tools.call("read", r#"{"path":"src"}"#).await;
        assert!(!r.ok && r.text.contains("파일이 아닙니다"), "{r:?}");
    });
}

/// 서버가 키를 되돌려 적어도 오류·알림에 나오지 않는다. 두 실패 꼴의 문구를 모두 읽는다.
#[test]
fn the_key_never_shows_and_both_error_shapes_are_read() {
    let echo = format!("나쁜 키 {KEY}");
    let cases = [
        (
            plain(
                "401 Unauthorized",
                &json!({"success": false, "error": {"code": "UNAUTHORIZED", "message": echo}}),
            ),
            Some(401),
        ),
        (
            plain(
                "502 Bad Gateway",
                &json!({"error": {"message": echo, "type": "upstream_error"}}),
            ),
            Some(502),
        ),
        (
            plain("200 OK", &json!({"error": {"message": echo}})),
            Some(200),
        ),
        (
            sse(&[json!({"error": {"message": echo}})], true, 4096),
            Some(200),
        ),
    ];
    for (r, status) in cases {
        let (r, log, seen) = go(vec![r], 5, true);
        assert_eq!(seen.len(), 1, "다시 보내지 않는다");
        let AgentError::Api(e) = r.unwrap_err() else {
            panic!("Api 오류여야 한다");
        };
        assert_eq!(e.status(), status);
        let said = e.server().unwrap().server_message().unwrap();
        assert_eq!(said, "나쁜 키 [REDACTED]");
        assert!(!format!("{e} {e:?} {log}").contains("SYNTHKEY"));
    }
}

#[test]
fn redirects_are_not_followed_and_size_is_limited() {
    block(async {
        let mut away = plain("307 Temporary Redirect", &json!({}));
        away.head = away
            .head
            .replace("\r\nConnection", "\r\nLocation: /elsewhere\r\nConnection");
        let (url, seen) = serve(vec![away, says("x"), says(&"x".repeat(5000))]).await;
        let c = chat(&url, 1000);
        let mut sink = |_: &str| {};
        let e = c
            .complete("m", &[], &[], false, &mut sink)
            .await
            .unwrap_err();
        assert_eq!(e.status(), Some(307));
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert!(c.complete("m", &[], &[], false, &mut sink).await.is_ok());
        let e = c
            .complete("m", &[], &[], false, &mut sink)
            .await
            .unwrap_err();
        assert_eq!(format!("{e:?}"), "ResponseTooLarge");
    });
}

#[test]
fn own_models_are_told_from_external_ones() {
    let list = json!({"object": "list", "data": [
        {"id": "openrouter:a/b:free", "owned_by": "openrouter"},
        {"x": 1},
        {"id": "own", "owned_by": "openmake"},
        {"id": "own:7b", "owned_by": "openmake"},
        {"id": "unknown"},
    ]});
    block(async {
        let (url, seen) = serve((0..4).map(|_| plain("200 OK", &list)).collect()).await;
        let c = chat(&url, 1000);
        let got = c.models().await.unwrap();
        let got: Vec<_> = got.iter().map(|m| (m.id.as_str(), m.is_own())).collect();
        assert_eq!(
            got,
            [
                ("openrouter:a/b:free", false),
                ("own", true),
                ("own:7b", true),
                ("unknown", false)
            ]
        );
        assert!(seen.lock().unwrap()[0].0.starts_with("get /api/v1/models "));
        for (id, want) in [
            ("own", None),
            ("local-llm:own", None),
            ("own:7b", None),
            ("openrouter:a/b:free", Some("openrouter")),
            ("chatgpt:없는것", Some("chatgpt")),
        ] {
            let got = c.external_provider(id).await.unwrap();
            assert_eq!(got.as_deref(), want, "{id}");
        }
    });
}
