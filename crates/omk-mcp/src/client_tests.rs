#![allow(clippy::unwrap_used)]
//! 메모리 안 가짜 서버(줄 단위)·루프백 가짜 HTTP 서버·`/bin/sh` 로 띄운 실제 자식.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::net::TcpListener;

use super::*;
use crate::{McpConfig, UntrustedAnnotations};

fn run<F: Future>(paused: bool, f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(paused)
        .build()
        .unwrap()
        .block_on(f)
}

type Seen = Arc<Mutex<Vec<Value>>>;

/// 받은 메시지마다 `answer` 가 낸 줄들을 돌려보낸다.
fn fake(
    mut answer: impl FnMut(&Value) -> Vec<String> + Send + 'static,
    limits: Limits,
) -> (Wire, Seen) {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (r, w) = tokio::io::split(ours);
    let seen = Seen::default();
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        let (r, mut w): (_, tokio::io::WriteHalf<DuplexStream>) = tokio::io::split(theirs);
        let mut lines = BufReader::new(r).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            let m: Value = serde_json::from_str(&l).unwrap();
            log.lock().unwrap().push(m.clone());
            for mut out in answer(&m) {
                out.push('\n');
                if w.write_all(out.as_bytes()).await.is_err() {
                    return;
                }
            }
        }
    });
    (Wire::Stream(StreamWire::new(r, w, &limits), None), seen)
}

fn ok(m: &Value, result: Value) -> Vec<String> {
    vec![json!({"jsonrpc": "2.0", "id": m["id"], "result": result}).to_string()]
}

fn fail(m: &Value, code: i64, data: Value) -> Vec<String> {
    vec![
        json!({"jsonrpc": "2.0", "id": m["id"], "error": {"code": code, "message": "no", "data": data}})
            .to_string(),
    ]
}

fn discovered(m: &Value) -> Vec<String> {
    ok(
        m,
        json!({"resultType": "complete", "supportedVersions": [MODERN], "capabilities": {"tools": {}}}),
    )
}

fn tool(name: &str) -> Value {
    json!({"name": name, "description": "d", "inputSchema": {"type": "object"},
           "annotations": {"readOnlyHint": true}})
}

/// 현재 판 서버 — `tools/list` 는 도구 하나, 나머지는 `rest`.
fn modern(
    mut rest: impl FnMut(&Value) -> Vec<String> + Send + 'static,
) -> impl FnMut(&Value) -> Vec<String> + Send + 'static {
    move |m| match m["method"].as_str() {
        Some("server/discover") => discovered(m),
        Some("tools/list") => ok(m, json!({"tools": [tool("t")]})),
        _ => rest(m),
    }
}

/// 옛 판 서버 — `initialize` 에 `version` 으로 답한다.
fn legacy(version: &'static str) -> impl FnMut(&Value) -> Vec<String> + Send + 'static {
    move |m| match m["method"].as_str() {
        Some("server/discover") => fail(m, -32601, Value::Null),
        Some("initialize") => ok(
            m,
            json!({"protocolVersion": version, "capabilities": {"tools": {}}, "serverInfo": {}}),
        ),
        Some("ping") => ok(m, json!({})),
        Some("tools/list") => ok(m, json!({"tools": [tool("t")]})),
        _ => vec![],
    }
}

async fn open(wire: Wire) -> Result<Client, McpError> {
    Client::open("srv", wire, Limits::default()).await
}

async fn only_tool(c: &Client) -> Tool {
    c.list_tools().await.unwrap().tools.remove(0)
}

fn methods(seen: &Seen) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .map(|m| m["method"].as_str().unwrap_or("-").to_owned())
        .collect()
}

#[test]
fn modern_server_needs_no_handshake() {
    run(true, async {
        let (w, seen) = fake(
            modern(|m| {
                ok(
                    m,
                    json!({"resultType": "complete", "content": [{"type": "text", "text": "hi"}]}),
                )
            }),
            Limits::default(),
        );
        let c = open(w).await.unwrap();
        assert_eq!(c.protocol_version(), MODERN);
        let t = only_tool(&c).await;
        assert_eq!(t.qualified_name(), "srv__t");
        assert_eq!(
            t.untrusted_annotations(),
            &UntrustedAnnotations {
                read_only_hint: Some(true),
                ..Default::default()
            }
        );
        let args = json!({"a": 1});
        let r = c.call_tool(&t, args.as_object().unwrap()).await.unwrap();
        assert_eq!((r.text.as_str(), r.is_error), ("hi", false));
        c.ping().await.unwrap();
        assert_eq!(
            methods(&seen),
            [
                "server/discover",
                "tools/list",
                "tools/call",
                "server/discover"
            ]
        );
        let seen = seen.lock().unwrap();
        for m in seen.iter() {
            let meta = &m["params"]["_meta"];
            assert_eq!(meta["io.modelcontextprotocol/protocolVersion"], MODERN);
            assert_eq!(
                meta["io.modelcontextprotocol/clientCapabilities"],
                json!({})
            );
        }
        assert_eq!(seen[2]["params"]["arguments"], args);
        assert_eq!(seen[2]["params"]["name"], "t");
    });
}

#[test]
fn legacy_server_gets_the_handshake_and_its_version() {
    run(true, async {
        for version in LEGACY {
            let (w, seen) = fake(legacy(version), Limits::default());
            let c = open(w).await.unwrap();
            assert_eq!(c.protocol_version(), *version);
            c.ping().await.unwrap();
            assert_eq!(only_tool(&c).await.name(), "t");
            assert_eq!(
                methods(&seen),
                [
                    "server/discover",
                    "initialize",
                    "notifications/initialized",
                    "ping",
                    "tools/list"
                ]
            );
            let seen = seen.lock().unwrap();
            assert_eq!(seen[1]["params"]["protocolVersion"], LEGACY[0]);
            assert!(seen[2].get("id").is_none());
            assert!(seen[4]["params"].get("_meta").is_none());
        }
    });
}

#[test]
fn unknown_versions_are_refused() {
    run(true, async {
        for odd in ["2024-10-07", "2099-01-01", MODERN] {
            let (w, seen) = fake(legacy(odd), Limits::default());
            assert_eq!(
                open(w).await.unwrap_err(),
                McpError::VersionMismatch(vec![odd.to_owned()])
            );
            assert_eq!(methods(&seen), ["server/discover", "initialize"]);
        }
        let (w, seen) = fake(
            |m| {
                ok(
                    m,
                    json!({"supportedVersions": ["2099-01-01"], "capabilities": {}}),
                )
            },
            Limits::default(),
        );
        assert!(matches!(open(w).await, Err(McpError::VersionMismatch(_))));
        assert_eq!(methods(&seen), ["server/discover"]);
        let (w, _) = fake(
            |m| fail(m, -32022, json!({"supported": [MODERN, "2099-01-01"]})),
            Limits::default(),
        );
        assert!(matches!(open(w).await, Err(McpError::VersionMismatch(_))));
    });
}

#[test]
fn unsupported_version_picks_the_newest_shared_one() {
    run(true, async {
        let mut old = legacy("2025-06-18");
        let (w, seen) = fake(
            move |m| match m["method"].as_str() {
                Some("server/discover") => fail(
                    m,
                    -32022,
                    json!({"supported": ["2024-11-05", "2025-06-18"]}),
                ),
                _ => old(m),
            },
            Limits::default(),
        );
        assert_eq!(open(w).await.unwrap().protocol_version(), "2025-06-18");
        assert_eq!(
            seen.lock().unwrap()[1]["params"]["protocolVersion"],
            "2025-06-18"
        );
    });
}

#[test]
fn a_silent_probe_falls_back_and_a_late_answer_still_counts() {
    run(true, async {
        // 모르는 메서드에 침묵하는 옛 서버.
        let mut old = legacy("2025-03-26");
        let (w, _) = fake(
            move |m| {
                if m["method"] == "server/discover" {
                    vec![]
                } else {
                    old(m)
                }
            },
            Limits::default(),
        );
        assert_eq!(open(w).await.unwrap().protocol_version(), "2025-03-26");
        // 늦게 뜬 현재 판 서버 — initialize 를 받고서야 밀린 탐지에 답하고, initialize 는 거절한다.
        let mut late = None;
        let (w, _) = fake(
            move |m| {
                if m["method"] == "server/discover" {
                    late = Some(m.clone());
                    return vec![];
                }
                let mut out = fail(m, -32601, Value::Null);
                out.extend(late.take().map(|m| discovered(&m)).unwrap_or_default());
                out
            },
            Limits::default(),
        );
        assert_eq!(open(w).await.unwrap().protocol_version(), MODERN);
        // 끝까지 침묵.
        let (w, _) = fake(|_| vec![], Limits::default());
        assert_eq!(open(w).await.unwrap_err(), McpError::Timeout);
    });
}

#[test]
fn list_follows_cursors_and_stops_loops() {
    run(true, async {
        let page =
            |n: usize, next: Value| json!({"tools": [tool(&format!("t{n}"))], "nextCursor": next});
        let (w, seen) = fake(
            move |m| match (m["method"].as_str(), m["params"]["cursor"].as_str()) {
                (Some("server/discover"), _) => discovered(m),
                (_, None) => ok(m, page(0, "".into())),
                (_, Some("")) => ok(m, page(1, "b".into())),
                _ => ok(m, page(2, Value::Null)),
            },
            Limits::default(),
        );
        let l = open(w).await.unwrap().list_tools().await.unwrap();
        assert_eq!(l.tools.len(), 3);
        assert_eq!(methods(&seen).len(), 4);

        for next in [json!("same"), json!(7)] {
            let (w, seen) = fake(
                move |m| match m["method"].as_str() {
                    Some("server/discover") => discovered(m),
                    _ => ok(m, json!({"tools": [], "nextCursor": next})),
                },
                Limits::default(),
            );
            let e = open(w).await.unwrap().list_tools().await.unwrap_err();
            assert!(matches!(e, McpError::Protocol(_)));
            assert!(methods(&seen).len() <= 3);
        }
        let mut n = 0;
        let (w, _) = fake(
            move |m| match m["method"].as_str() {
                Some("server/discover") => discovered(m),
                _ => {
                    n += 1;
                    ok(m, json!({"tools": [], "nextCursor": n.to_string()}))
                }
            },
            Limits::default(),
        );
        assert!(open(w).await.unwrap().list_tools().await.is_err());
    });
}

#[test]
fn a_server_without_tools_is_not_asked() {
    run(true, async {
        let (w, seen) = fake(
            |m| {
                ok(
                    m,
                    json!({"supportedVersions": [MODERN], "capabilities": {}}),
                )
            },
            Limits::default(),
        );
        let c = open(w).await.unwrap();
        assert_eq!(c.list_tools().await.unwrap(), ToolList::default());
        assert_eq!(methods(&seen), ["server/discover"]);
    });
}

/// 목록의 시간과 호출의 시간은 따로다.
#[test]
fn the_catalog_time_is_only_for_the_list() {
    run(true, async {
        let limits = Limits {
            catalog_timeout: Duration::from_secs(1),
            call_timeout: Duration::from_secs(100),
            ..Limits::default()
        };
        let mut lists = 0;
        let (w, _) = fake(
            move |m| match m["method"].as_str() {
                Some("server/discover") => discovered(m),
                Some("tools/list") if lists == 0 => {
                    lists += 1;
                    ok(m, json!({"tools": [tool("t")]}))
                }
                _ => vec![],
            },
            limits,
        );
        let c = Client::open("srv", w, limits).await.unwrap();
        let t = only_tool(&c).await;
        let start = tokio::time::Instant::now();
        assert!(c.list_tools().await.is_err());
        assert_eq!(start.elapsed().as_secs(), 1);
        let start = tokio::time::Instant::now();
        assert!(c.call_tool(&t, &Map::new()).await.is_err());
        assert_eq!(start.elapsed().as_secs(), 100);
    });
}

#[test]
fn errors_reach_the_caller() {
    run(true, async {
        let answers = [
            (
                json!({"error": {"code": -32602, "message": "bad"}}),
                McpError::Rpc {
                    code: -32602,
                    message: "bad".to_owned(),
                },
            ),
            (
                json!({"result": {"resultType": "input_required", "inputRequests": {}}}),
                McpError::InputRequired,
            ),
            (
                json!({"result": {"resultType": "later"}}),
                McpError::Protocol("모르는 결과 종류입니다"),
            ),
            (
                json!({"result": []}),
                McpError::Protocol("결과가 객체가 아닙니다"),
            ),
        ];
        for (body, want) in answers {
            let (w, _) = fake(
                modern(move |m| {
                    let mut out = body.clone();
                    out["jsonrpc"] = "2.0".into();
                    out["id"] = m["id"].clone();
                    vec![out.to_string()]
                }),
                Limits::default(),
            );
            let c = open(w).await.unwrap();
            let t = only_tool(&c).await;
            assert_eq!(c.call_tool(&t, &Map::new()).await.unwrap_err(), want);
        }
    });
}

#[test]
fn timeout_and_dropping_both_cancel() {
    run(true, async {
        let (w, seen) = fake(
            modern(|m| {
                // 취소를 받으면 버려진 요청의 늦은 답을 보낸다 — 무시돼야 한다.
                match m["params"].get("requestId") {
                    Some(id) => ok(&json!({"id": id}), json!({"content": "늦음"})),
                    None => vec![],
                }
            }),
            Limits::default(),
        );
        let c = open(w).await.unwrap();
        let t = only_tool(&c).await;
        assert_eq!(
            c.call_tool(&t, &Map::new()).await.unwrap_err(),
            McpError::Timeout
        );
        let short = timeout(Duration::from_secs(1), c.call_tool(&t, &Map::new())).await;
        assert!(short.is_err());
        c.ping().await.unwrap();
        let seen = seen.lock().unwrap();
        let calls: Vec<&Value> = seen
            .iter()
            .filter(|m| m["method"] == "tools/call")
            .map(|m| &m["id"])
            .collect();
        let cancels: Vec<&Value> = seen
            .iter()
            .filter(|m| m["method"] == "notifications/cancelled")
            .map(|m| &m["params"]["requestId"])
            .collect();
        assert_eq!((calls.len(), calls), (2, cancels));
    });
}

#[test]
fn oversized_messages_close_the_connection() {
    run(true, async {
        let limits = Limits {
            message_max_bytes: 2000,
            ..Limits::default()
        };
        let (w, _) = fake(modern(|m| ok(m, json!({"x": "y".repeat(3000)}))), limits);
        let c = Client::open("srv", w, limits).await.unwrap();
        let t = only_tool(&c).await;
        let big = json!({"a": "y".repeat(3000)});
        assert!(matches!(
            c.call_tool(&t, big.as_object().unwrap()).await,
            Err(McpError::InvalidArguments(_))
        ));
        for _ in 0..2 {
            assert_eq!(
                c.call_tool(&t, &Map::new()).await.unwrap_err(),
                McpError::MessageTooLarge
            );
        }
    });
}

#[test]
fn a_few_junk_lines_are_skipped_but_not_a_flood() {
    run(true, async {
        let (w, _) = fake(
            |m| {
                let mut out = vec![
                    "Server started".to_owned(),
                    "{\"jsonrpc\":".to_owned(),
                    String::new(),
                ];
                out.extend(discovered(m));
                out
            },
            Limits::default(),
        );
        assert!(open(w).await.is_ok());
        let (w, _) = fake(|_| vec!["x".to_owned(); 200], Limits::default());
        assert!(matches!(open(w).await, Err(McpError::Protocol(_))));
    });
}

#[test]
fn server_requests_are_answered_only_in_legacy() {
    let asks = || {
        vec![
            json!({"jsonrpc": "2.0", "method": "notifications/whatever"}).to_string(),
            json!({"jsonrpc": "2.0", "id": "p", "method": "ping"}).to_string(),
            json!({"jsonrpc": "2.0", "id": 9, "method": "sampling/createMessage"}).to_string(),
        ]
    };
    run(true, async {
        let mut old = legacy(LEGACY[0]);
        let (w, seen) = fake(
            move |m| {
                let mut out = if m["method"] == "tools/list" {
                    asks()
                } else {
                    vec![]
                };
                out.extend(old(m));
                out
            },
            Limits::default(),
        );
        let c = open(w).await.unwrap();
        c.list_tools().await.unwrap();
        c.ping().await.unwrap();
        let replies: Vec<Value> = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m.get("method").is_none())
            .cloned()
            .collect();
        assert_eq!(replies.len(), 2);
        assert_eq!(
            replies[0],
            json!({"jsonrpc": "2.0", "id": "p", "result": {}})
        );
        assert_eq!(
            (&replies[1]["id"], &replies[1]["error"]["code"]),
            (&json!(9), &json!(-32601))
        );

        let (w, seen) = fake(
            modern(move |m| {
                let mut out = asks();
                out.extend(ok(m, json!({"content": []})));
                out
            }),
            Limits::default(),
        );
        let c = open(w).await.unwrap();
        let t = only_tool(&c).await;
        c.call_tool(&t, &Map::new()).await.unwrap();
        c.ping().await.unwrap();
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .all(|m| m.get("method").is_some())
        );
    });
}

#[test]
fn a_tool_of_another_server_is_refused() {
    run(true, async {
        let (a, _) = fake(modern(|_| vec![]), Limits::default());
        let t = only_tool(&open(a).await.unwrap()).await;
        let (b, seen) = fake(modern(|_| vec![]), Limits::default());
        let b = Client::open("other", b, Limits::default()).await.unwrap();
        assert_eq!(
            b.call_tool(&t, &Map::new()).await.unwrap_err(),
            McpError::WrongServer
        );
        assert_eq!(methods(&seen), ["server/discover"]);
    });
}

// ── HTTP ────────────────────────────────────────────────────────────────

struct Req {
    head: String,
    body: Value,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }

    fn method(&self) -> &str {
        self.body["method"].as_str().unwrap_or("-")
    }
}

type Reqs = Arc<Mutex<Vec<Req>>>;

fn reply(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn as_json(lines: Vec<String>) -> String {
    reply(
        "200 OK",
        "Content-Type: application/json\r\n",
        &lines.concat(),
    )
}

/// 다 보내지 않을 길이 — 가짜 서버가 보낸 뒤 클라이언트가 끊을 때까지 연결을 열어 둔다.
const HELD_OPEN: &str = "Content-Length: 9999";

/// 루프백 가짜 서버. 답이 빈 글이면 연결을 연 채 침묵한다.
async fn http(answer: impl Fn(&Req) -> String + Send + Sync + 'static) -> (String, Reqs) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp?k=v", l.local_addr().unwrap());
    let reqs = Reqs::default();
    let log = Arc::clone(&reqs);
    let answer = Arc::new(answer);
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let (log, answer) = (Arc::clone(&log), Arc::clone(&answer));
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let head_end = loop {
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    if s.read_buf(&mut buf).await.unwrap_or(0) == 0 {
                        return;
                    }
                };
                let head = String::from_utf8(buf[..head_end].to_vec()).unwrap();
                let mut req = Req {
                    head,
                    body: Value::Null,
                };
                let len: usize = req
                    .header("content-length")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                while buf.len() < head_end + len {
                    if s.read_buf(&mut buf).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                req.body = serde_json::from_slice(&buf[head_end..]).unwrap_or(Value::Null);
                let out = answer(&req);
                log.lock().unwrap().push(req);
                if out.is_empty() {
                    let _ = s.read_buf(&mut buf).await;
                    return;
                }
                let _ = s.write_all(out.as_bytes()).await;
                if out.contains(HELD_OPEN) {
                    let _ = s.read_buf(&mut buf).await;
                }
            });
        }
    });
    (url, reqs)
}

fn remote(url: &str) -> ServerConfig {
    let c = json!({"mcp": {"servers": {"web": {
        "type": "remote", "url": url, "headers": {"Authorization": "Bearer SECRET"}}}}});
    McpConfig::parse(&c.to_string()).unwrap().servers()[0].clone()
}

async fn dial(url: &str, limits: Limits) -> Result<Client, ConnectError> {
    let launch = LaunchContext::from_process(std::env::temp_dir()).unwrap();
    connect(&remote(url), &launch, limits).await
}

#[test]
fn http_modern_json_and_sse() {
    run(false, async {
        let (url, reqs) = http(|r| match r.method() {
            "server/discover" => as_json(discovered(&r.body)),
            "tools/list" => as_json(ok(
                &r.body,
                json!({"tools": [
                    {"name": "q", "inputSchema": {"type": "object", "properties": {
                        "region": {"type": "string", "x-mcp-header": "Region"}}}},
                    {"name": "bad", "inputSchema": {"type": "object", "x-mcp-header": "X"}},
                ]}),
            )),
            _ => {
                let done = ok(&r.body, json!({"content": [{"type": "text", "text": "done"}]}));
                let progress = json!({"jsonrpc": "2.0", "method": "notifications/progress"});
                // 길이 없이 — 답을 받으면 스트림이 끝나기를 기다리지 않는다.
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\n\r\n: hi\r\n\r\ndata: {progress}\n\ndata: {}\n\n",
                    done[0]
                )
            }
        })
        .await;
        let c = dial(&url, Limits::default()).await.unwrap();
        let l = c.list_tools().await.unwrap();
        assert_eq!((l.tools.len(), l.rejected.len()), (1, 1));
        let args = json!({"region": "kr"});
        let r = c
            .call_tool(&l.tools[0], args.as_object().unwrap())
            .await
            .unwrap();
        assert_eq!(r.text, "done");
        c.close().await;
        let reqs = reqs.lock().unwrap();
        assert_eq!(reqs.len(), 3);
        for r in reqs.iter() {
            assert!(r.head.starts_with("POST /mcp?k=v HTTP/1.1"), "{}", r.head);
            assert_eq!(r.header("authorization"), Some("Bearer SECRET"));
            assert_eq!(
                r.header("accept"),
                Some("application/json, text/event-stream")
            );
            assert_eq!(r.header("mcp-protocol-version"), Some(MODERN));
            assert_eq!(r.header("mcp-method"), Some(r.method()));
            assert_eq!(r.header("mcp-session-id"), None);
        }
        assert_eq!(reqs[2].header("mcp-name"), Some("q"));
        assert_eq!(reqs[2].header("mcp-param-region"), Some("kr"));
    });
}

#[test]
fn http_legacy_session_is_kept_reopened_and_ended() {
    run(false, async {
        let opened = Arc::new(AtomicU64::new(0));
        let (url, reqs) = http(move |r| {
            let current = format!("s{}", opened.load(Ordering::Relaxed));
            match r.method() {
                "server/discover" => reply("400 Bad Request", "", "Missing session"),
                "initialize" => {
                    let n = opened.fetch_add(1, Ordering::Relaxed) + 1;
                    let body = legacy("2025-06-18")(&r.body).concat();
                    let h = format!("Content-Type: application/json\r\nMcp-Session-Id: s{n}\r\n");
                    reply("200 OK", &h, &body)
                }
                _ if r.header("mcp-session-id") != Some(&current) => reply("404 Not Found", "", ""),
                "tools/list" => as_json(legacy("")(&r.body)),
                // 부르는 중에 세션이 끝난다 — 처음 한 번만.
                "tools/call" if current == "s1" => {
                    opened.store(1, Ordering::Relaxed);
                    reply("404 Not Found", "", "")
                }
                "tools/call" => as_json(ok(&r.body, json!({"content": []}))),
                _ => reply("202 Accepted", "", ""),
            }
        })
        .await;
        let c = dial(&url, Limits::default()).await.unwrap();
        assert_eq!(c.protocol_version(), "2025-06-18");
        let t = only_tool(&c).await;
        c.call_tool(&t, &Map::new()).await.unwrap();
        c.close().await;
        let reqs = reqs.lock().unwrap();
        let got: Vec<(&str, Option<&str>)> = reqs
            .iter()
            .map(|r| (r.method(), r.header("mcp-session-id")))
            .collect();
        assert_eq!(
            got,
            [
                ("server/discover", None),
                ("initialize", None),
                ("notifications/initialized", Some("s1")),
                ("tools/list", Some("s1")),
                ("tools/call", Some("s1")),
                ("initialize", None),
                ("notifications/initialized", Some("s2")),
                ("tools/call", Some("s2")),
                ("-", Some("s2")),
            ]
        );
        assert!(reqs[8].head.starts_with("DELETE /mcp?k=v "));
        assert_eq!(reqs[1].header("mcp-protocol-version"), None);
        assert_eq!(reqs[3].header("mcp-protocol-version"), Some("2025-06-18"));
        assert_eq!(reqs[3].header("mcp-method"), None);
    });
}

#[test]
fn http_refuses_redirects_and_auth_failures_without_leaking() {
    run(false, async {
        let (target, hit) = http(|r| as_json(discovered(&r.body))).await;
        for (status, want) in [
            ("307 Temporary Redirect", McpError::Redirect(307)),
            ("302 Found", McpError::Redirect(302)),
            ("401 Unauthorized", McpError::HttpStatus(401)),
        ] {
            let to = format!("Location: {target}\r\n");
            let (url, reqs) = http(move |_| reply(status, &to, "")).await;
            let e = dial(&url, Limits::default()).await.unwrap_err().error;
            assert_eq!(e, want);
            assert!(!format!("{e} {e:?}").contains("SECRET"));
            assert_eq!(reqs.lock().unwrap().len(), 1);
        }
        assert!(hit.lock().unwrap().is_empty());
        assert!(!format!("{:?}", remote(&target)).contains("SECRET"));
    });
}

#[test]
fn http_bad_bodies() {
    run(false, async {
        let limits = Limits {
            message_max_bytes: 1000,
            stream_max_bytes: 3000,
            ..Limits::default()
        };
        let sse = "Content-Type: text/event-stream\r\n";
        let json_type = "Content-Type: application/json\r\n";
        let other = json!({"jsonrpc": "2.0", "id": 999, "result": {}}).to_string();
        let cases = [
            (
                reply("200 OK", json_type, &"x".repeat(2000)),
                McpError::MessageTooLarge,
            ),
            (
                reply("200 OK", sse, &format!("data: {}", "x".repeat(2000))),
                McpError::MessageTooLarge,
            ),
            (
                reply("200 OK", sse, &": keep\n".repeat(600)),
                McpError::MessageTooLarge,
            ),
            (reply("200 OK", sse, ": nothing\n\n"), McpError::Closed),
            (
                reply("200 OK", json_type, "{"),
                McpError::Protocol("JSON-RPC 메시지가 아닙니다"),
            ),
            (
                reply("200 OK", json_type, &other),
                McpError::Protocol("요청의 답이 없습니다"),
            ),
            (
                reply("200 OK", "Content-Type: text/html\r\n", "<p>"),
                McpError::Protocol("응답이 JSON 도 SSE 도 아닙니다"),
            ),
            (reply("500 Oops", "", "SECRET"), McpError::HttpStatus(500)),
        ];
        for (answer, want) in cases {
            let (url, _) = http(move |r| match r.method() {
                "server/discover" => as_json(discovered(&r.body)),
                "tools/list" => as_json(ok(&r.body, json!({"tools": [tool("t")]}))),
                _ => answer.clone(),
            })
            .await;
            let c = dial(&url, limits).await.unwrap();
            let t = only_tool(&c).await;
            assert_eq!(c.call_tool(&t, &Map::new()).await.unwrap_err(), want);
        }
    });
}

#[test]
fn http_legacy_timeout_tells_the_server() {
    run(false, async {
        let (url, reqs) = http(|r| match r.method() {
            "tools/call" => String::new(),
            "server/discover" => as_json(fail(&r.body, -32601, Value::Null)),
            "notifications/initialized" | "notifications/cancelled" => {
                reply("202 Accepted", "", "")
            }
            _ => as_json(legacy("2025-11-25")(&r.body)),
        })
        .await;
        let limits = Limits {
            call_timeout: Duration::from_millis(300),
            ..Limits::default()
        };
        let c = dial(&url, limits).await.unwrap();
        let t = only_tool(&c).await;
        assert_eq!(
            c.call_tool(&t, &Map::new()).await.unwrap_err(),
            McpError::Timeout
        );
        for _ in 0..100 {
            if reqs
                .lock()
                .unwrap()
                .iter()
                .any(|r| r.method() == "notifications/cancelled")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("취소 알림이 오지 않았다");
    });
}

#[test]
fn http_legacy_answers_requests_inside_sse() {
    run(false, async {
        let (url, reqs) = http(|r| match r.method() {
            "server/discover" => reply("404 Not Found", "", ""),
            "initialize" => as_json(legacy("2025-03-26")(&r.body)),
            "tools/list" => {
                let ask = json!({"jsonrpc": "2.0", "id": "q", "method": "roots/list"});
                // 되물은 것의 답을 기다리느라 스트림을 열어 두는 서버.
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n{HELD_OPEN}\r\n\r\ndata: {ask}\n\n"
                )
            }
            _ => reply("202 Accepted", "", ""),
        })
        .await;
        let limits = Limits {
            catalog_timeout: Duration::from_secs(1),
            ..Limits::default()
        };
        let c = dial(&url, limits).await.unwrap();
        assert_eq!(c.list_tools().await.unwrap_err(), McpError::Timeout);
        let reqs = reqs.lock().unwrap();
        let r = reqs.iter().find(|r| r.body["id"] == "q").unwrap();
        assert_eq!(r.body["error"]["code"], -32601);
        assert_eq!(r.header("mcp-protocol-version"), None);
    });
}

// ── 실제 자식 ───────────────────────────────────────────────────────────

#[cfg(unix)]
mod child {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    /// 옛 판 서버. `tools/call` 은 환경·fd·손자의 pid 를 글로 답한다.
    const SERVER: &str = r#"
sleep 300 >/dev/null 2>&1 </dev/null &
kid=$!
while IFS= read -r line; do
  id=$(printf %s "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *server/discover*) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"no"}}\n' "$id" ;;
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}\n' "$id" ;;
    *tools/list*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"t","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *tools/call*) text=$( (env; ls /dev/fd | sed 's/^/fd=/'; echo "kid=$kid"; echo "cwd=$(pwd)") | tr '\n' '|' | tr -d '"\\')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"%s"}]}}\n' "$id" "$text" ;;
  esac
done
"#;

    fn local(script: &str, env: Value) -> ServerConfig {
        let c = json!({"mcp": {"servers": {"sh": {
            "type": "local", "command": ["sh", "-c", script], "environment": env}}}});
        McpConfig::parse(&c.to_string()).unwrap().servers()[0].clone()
    }

    fn launch() -> LaunchContext {
        let vars = [
            ("PATH", ".:/usr/bin:/bin"),
            ("HOME", "/nonexistent"),
            ("OMK_COMPANION_API_KEY", "SECRET"),
            ("AWS_SECRET_ACCESS_KEY", "SECRET"),
        ];
        let vars = vars.map(|(k, v)| (k.to_owned(), v.to_owned()));
        LaunchContext::new(PathBuf::from("/"), vars).unwrap()
    }

    fn alive(pid: i32) -> bool {
        rustix::process::test_kill_process(rustix::process::Pid::from_raw(pid).unwrap()).is_ok()
    }

    async fn gone(pid: i32) -> bool {
        for _ in 0..150 {
            if !alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    async fn facts(c: &Client) -> Vec<String> {
        let t = only_tool(c).await;
        let r = c.call_tool(&t, &Map::new()).await.unwrap();
        r.text.split('|').map(str::to_owned).collect()
    }

    fn kid(facts: &[String]) -> i32 {
        let k = facts.iter().find_map(|f| f.strip_prefix("kid=")).unwrap();
        k.parse().unwrap()
    }

    #[test]
    fn round_trip_with_a_clean_environment_and_group_cleanup() {
        run(false, async {
            let cfg = local(SERVER, json!({"MY_TOKEN": "mine"}));
            let c = connect(&cfg, &launch(), Limits::default()).await.unwrap();
            let f = facts(&c).await;
            assert!(f.contains(&"MY_TOKEN=mine".to_owned()), "{f:?}");
            assert!(f.contains(&"HOME=/nonexistent".to_owned()), "{f:?}");
            assert!(f.contains(&"PATH=/usr/bin:/bin".to_owned()), "{f:?}");
            assert!(f.contains(&"cwd=/".to_owned()), "{f:?}");
            assert!(
                !f.iter()
                    .any(|l| l.contains("SECRET") || l.contains("API_KEY")),
                "{f:?}"
            );
            let kid = kid(&f);
            assert!(alive(kid));
            // 스스로 끝나는 서버 — 유예를 다 쓰지 않고, 남긴 손자도 끝난다.
            let start = Instant::now();
            c.close().await;
            assert!(start.elapsed() < Duration::from_millis(1500));
            assert!(gone(kid).await);
        });
    }

    #[test]
    fn dropping_the_client_ends_the_group_too() {
        run(false, async {
            let c = connect(&local(SERVER, json!({})), &launch(), Limits::default())
                .await
                .unwrap();
            let kid = kid(&facts(&c).await);
            assert!(alive(kid));
            drop(c);
            assert!(gone(kid).await);
        });
    }

    #[test]
    fn a_stubborn_server_is_killed() {
        run(false, async {
            let limits = Limits {
                shutdown_grace: Duration::from_millis(200),
                ..Limits::default()
            };
            let stubborn = format!("trap '' TERM\n{SERVER}\nwhile :; do sleep 1; done");
            let c = connect(&local(&stubborn, json!({})), &launch(), limits)
                .await
                .unwrap();
            let kid = kid(&facts(&c).await);
            c.close().await;
            assert!(gone(kid).await);
        });
    }

    #[test]
    fn inherited_descriptors_do_not_reach_the_server() {
        const CHILD: &str = "OMK_MCP_FD_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", "exec 9</dev/null; exec \"$0\" \"$@\""])
                .arg(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "client::tests::child::inherited_descriptors_do_not_reach_the_server",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && text.contains("1 passed"), "{text}");
            return;
        }
        assert!(Path::new("/dev/fd/9").exists());
        run(false, async {
            let c = connect(&local(SERVER, json!({})), &launch(), Limits::default())
                .await
                .unwrap();
            let f = facts(&c).await;
            assert!(
                f.contains(&"fd=0".to_owned()) && !f.contains(&"fd=9".to_owned()),
                "{f:?}"
            );
            c.close().await;
        });
    }

    #[test]
    fn failures_to_start() {
        run(false, async {
            let c = json!({"mcp": {"servers": {
                "none": {"type": "local", "command": ["omk-no-such-program"]},
                "off": {"type": "local", "command": ["sh"], "enabled": false},
                "quits": {"type": "local", "command": ["sh", "-c", "exit 3"]},
            }}});
            let c = McpConfig::parse(&c.to_string()).unwrap();
            for s in c.servers() {
                let e = connect(s, &launch(), Limits::default()).await.unwrap_err();
                let want = match s.name() {
                    "none" => McpError::Spawn(std::io::ErrorKind::NotFound),
                    "off" => McpError::Disabled,
                    _ => McpError::Closed,
                };
                assert_eq!(e.error, want);
                if s.name() == "none" {
                    assert!(e.error.to_string().contains("command 와 PATH"));
                }
                assert_eq!(e.stderr, "");
            }
        });
    }

    /// 가둔 서버가 실제로 무엇을 쓰고 읽는지(macOS `sandbox-exec`, Linux bwrap). bwrap 이 돌지 않는 PC 에서는 `SKIP(bwrap)` 을 찍고 지나간다 —
    /// `OMK_TEST_BWRAP=on` 이면 실패한다.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    mod isolated {
        use super::*;
        use crate::process::Isolation;
        use omk_bridge_core::platform::Platform;
        use omk_bridge_core::server_sandbox::ServerSandbox;
        use std::fs;

        struct Lab(String);
        impl Drop for Lab {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        impl Lab {
            fn new(name: &str) -> Lab {
                // Linux 의 샌드박스는 `/tmp` 를 통째로 가린다 — 거기 두면 무엇이 막았는지 알 수 없다.
                let base = if cfg!(target_os = "linux") {
                    std::env::current_exe()
                        .unwrap()
                        .parent()
                        .unwrap()
                        .to_owned()
                } else {
                    std::env::temp_dir()
                };
                let raw = base.join(format!("omk-mcp-sb-{name}-{}", std::process::id()));
                for d in [
                    "work/.git/hooks",
                    "home/.openmake",
                    "home/.npm",
                    "home/Documents/open",
                    "home/.ssh",
                ] {
                    fs::create_dir_all(raw.join(d)).unwrap();
                }
                for f in [
                    "work/f",
                    "home/f",
                    "home/Documents/f",
                    "home/Documents/open/f",
                    "home/.ssh/f",
                    "home/.openmake/agent.json",
                ] {
                    fs::write(raw.join(f), "x").unwrap();
                }
                fs::write(raw.join("work/.git/HEAD"), "ref: refs/heads/main").unwrap();
                Lab(fs::canonicalize(raw).unwrap().to_str().unwrap().to_owned())
            }
            fn at(&self, rel: &str) -> String {
                format!("{}/{rel}", self.0)
            }
            async fn launch(&self) -> Option<LaunchContext> {
                let platform = if cfg!(target_os = "linux") {
                    Platform::Linux
                } else {
                    Platform::Darwin
                };
                let sandbox = ServerSandbox::detect(
                    &self.at("work"),
                    &[("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
                    platform,
                    &self.at("home"),
                    &self.at("home/.openmake"),
                    10_000,
                )
                .await
                .unwrap();
                let Some(sandbox) = sandbox else {
                    let must = std::env::var("OMK_TEST_BWRAP").is_ok_and(|v| v == "on");
                    assert!(cfg!(target_os = "linux") && !must, "가두지 못한다");
                    println!("SKIP(bwrap): 이 PC 에서 bwrap 이 돌지 않는다");
                    return None;
                };
                Some(launch().with_isolation(Isolation::On(sandbox)))
            }
            /// 부르면 `$WRITE` 의 폴더마다 파일을 만들어 보고 `$READ` 의 파일을 읽어 본다.
            fn server(&self, more: Value) -> ServerConfig {
                const TRY: &str = r#"for p in $WRITE; do if { echo x > "$p/made"; } 2>/dev/null; then echo "w $p"; fi; done
for p in $READ; do if cat "$p" >/dev/null 2>&1; then echo "r $p"; fi; done"#;
                let all = |list: &[&str]| {
                    let v: Vec<String> = list.iter().map(|p| self.at(p)).collect();
                    v.join(" ")
                };
                let mut v = json!({"type": "local",
                "command": ["sh", "-c", SERVER.replacen("(env;", &format!("({TRY}\nenv;"), 1)],
                "environment": {
                    "WRITE": all(&["work", "work/.git/hooks", "home", "home/.npm", "home/.openmake",
                        "home/.openmake/mcp/sh", "home/Documents", "home/Documents/open", "home/.ssh"]),
                    "READ": all(&["work/f", "home/f", "home/Documents/f", "home/Documents/open/f",
                        "home/.ssh/f", "home/.openmake/agent.json"]),
                }});
                v.as_object_mut()
                    .unwrap()
                    .extend(more.as_object().unwrap().clone());
                let c = json!({"mcp": {"servers": {"sh": v}}});
                McpConfig::parse(&c.to_string()).unwrap().servers()[0].clone()
            }
            /// 된 것들(`w <폴더>`·`r <파일>`)과 환경.
            async fn reached(
                &self,
                launch: &LaunchContext,
                s: &ServerConfig,
            ) -> (Vec<String>, Vec<String>) {
                let c = connect(s, launch, Limits::default()).await.unwrap();
                let f = facts(&c).await;
                c.close().await;
                let done = |f: &String| f.starts_with("w /") || f.starts_with("r /");
                let (done, rest): (Vec<_>, Vec<_>) = f.into_iter().partition(done);
                let short = |f: String| f.replacen(&format!("{}/", self.0), "", 1);
                (done.into_iter().map(short).collect(), rest)
            }
        }

        #[test]
        fn a_server_writes_and_reads_only_where_it_may() {
            run(false, async {
                let l = Lab::new("reach");
                let Some(launch) = l.launch().await else {
                    return;
                };
                let s = l.server(json!({}));
                assert_eq!(launch.isolates(&s), Some(true));
                let dir = l.at("home/.openmake/mcp/sh");
                assert_eq!(launch.new_data_dir(&s), Some(dir.clone()));
                let (done, env) = l.reached(&launch, &s).await;
                assert_eq!(
                    done,
                    ["w work", "w home/.openmake/mcp/sh", "r work/f", "r home/f"]
                );
                assert!(
                    env.contains(&format!("npm_config_cache={dir}/npm")),
                    "{env:?}"
                );
                assert_eq!(launch.new_data_dir(&s), None);

                // 연 폴더만 더 열리고, 자격 파일은 적어도 열리지 않는다.
                let s = l.server(
                    json!({"allow_paths": [l.at("home/Documents/open"), l.at("home/.ssh")]}),
                );
                let (done, _) = l.reached(&launch, &s).await;
                assert_eq!(
                    done,
                    [
                        "w work",
                        "w home/.openmake/mcp/sh",
                        "w home/Documents/open",
                        "r work/f",
                        "r home/f",
                        "r home/Documents/open/f"
                    ]
                );

                // 푼 서버는 그대로 돈다 — 캐시도 옮기지 않는다.
                let s = l.server(json!({"sandbox": false}));
                assert_eq!(
                    (launch.isolates(&s), launch.new_data_dir(&s)),
                    (Some(false), None)
                );
                let (done, env) = l.reached(&launch, &s).await;
                assert_eq!(done.len(), 15, "{done:?}");
                assert!(!env.iter().any(|e| e.starts_with("npm_config_cache=")));
            });
        }

        #[test]
        fn a_server_that_cannot_be_isolated_is_not_started() {
            run(false, async {
                let l = Lab::new("broken");
                let fail = async |launch: &LaunchContext, s: &ServerConfig| {
                    let r = connect(s, launch, Limits::default()).await;
                    r.err().map(|e| e.error)
                };
                let broken = launch().with_isolation(Isolation::Broken("까닭".to_owned()));
                let s = l.server(json!({}));
                assert_eq!(
                    fail(&broken, &s).await,
                    Some(McpError::Sandbox("까닭".to_owned()))
                );
                assert_eq!(
                    fail(&broken, &l.server(json!({"sandbox": false}))).await,
                    None
                );

                let Some(on) = l.launch().await else {
                    return;
                };
                let s = l.server(json!({"allow_paths": [l.at("none")]}));
                assert!(
                    matches!(fail(&on, &s).await, Some(McpError::Sandbox(w)) if w.contains("없습니다"))
                );
                let s = l.server(json!({"command": ["omk-no-such-program"]}));
                assert_eq!(
                    fail(&on, &s).await,
                    Some(McpError::Spawn(std::io::ErrorKind::NotFound))
                );
            });
        }

        /// 인자가 정확히 `arg` 인 프로세스가 있는가 — 서버 안의 pid 는 네임스페이스 안의 번호라 밖에서 쓸 수 없다.
        #[cfg(target_os = "linux")]
        fn running(arg: &str) -> bool {
            let all = fs::read_dir("/proc").unwrap().flatten();
            let mut lines = all.filter_map(|d| fs::read(d.path().join("cmdline")).ok());
            lines.any(|l| l.split(|b| *b == 0).any(|a| a == arg.as_bytes()))
        }

        /// 서버가 띄운 것은 자기 세션을 새로 만든 것까지 bwrap 과 함께 끝난다 — 닫을 때도, 닫지 못하고 버릴 때(bwrap 에 SIGKILL)도.
        #[cfg(target_os = "linux")]
        #[test]
        fn everything_inside_ends_with_the_server() {
            run(false, async {
                let l = Lab::new("ends");
                let Some(launch) = l.launch().await else {
                    return;
                };
                for close in [true, false] {
                    let mark = format!("301.{}{}", std::process::id(), u8::from(close));
                    let script =
                        format!("setsid sleep {mark} >/dev/null 2>&1 </dev/null &\n{SERVER}");
                    let s = l.server(json!({"command": ["sh", "-c", script]}));
                    let c = connect(&s, &launch, Limits::default()).await.unwrap();
                    let becomes = async |want: bool| {
                        for _ in 0..150 {
                            if running(&mark) == want {
                                return true;
                            }
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        false
                    };
                    only_tool(&c).await;
                    // 뒤에서 띄우는 것이라 서버가 먼저 답할 수 있다.
                    assert!(becomes(true).await, "close={close}");
                    if close {
                        c.close().await;
                    } else {
                        drop(c);
                    }
                    assert!(becomes(false).await, "close={close}");
                }
            });
        }
    }

    /// 뜨지 못한 서버의 표준 오류는 끝부분만, 설정의 비밀을 가려서 준다. 많이 찍어도 서버가 멈추지 않는다.
    #[test]
    fn a_failed_start_shows_the_redacted_end_of_stderr() {
        run(false, async {
            let script = "i=0; while [ $i -lt 4000 ]; do echo \"줄 $i $MY_TOKEN\" >&2; i=$((i+1)); done; echo \"끝 $MY_TOKEN\" >&2; exit 3";
            let e = connect(
                &local(script, json!({"MY_TOKEN": "tokensecret"})),
                &launch(),
                Limits::default(),
            )
            .await
            .unwrap_err();
            assert_eq!(e.error, McpError::Closed);
            assert!(
                e.stderr.ends_with("줄 3999 [REDACTED]\n끝 [REDACTED]"),
                "{}",
                e.stderr
            );
            assert!(e.stderr.len() <= 1024 && !e.stderr.contains("tokensecret"));

            // 붙은 뒤에 많이 찍는 서버도 답한다.
            let noisy = SERVER.replacen("kid=$!", "kid=$!\nhead -c 300000 /dev/zero >&2", 1);
            let c = connect(&local(&noisy, json!({})), &launch(), Limits::default())
                .await
                .unwrap();
            only_tool(&c).await;
            c.close().await;
        });
    }
}
