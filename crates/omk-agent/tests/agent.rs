//! 로컬 가짜 서버(127.0.0.1:0)로 도는 루프·읽기 시험. 외부 서버·실키 없음.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use omk_agent::{Access, AgentError, ChangePolicy, Outcome, Tools, external_provider, find_model};
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use serde_json::{Value, json};
use support::*;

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
            cut_off: false,
            whole: omk_agent::Whole::Yes,
            why_empty: None,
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
    assert_eq!(
        names,
        [
            "read",
            "list",
            "code_nav",
            "edit",
            "write",
            "delete",
            "exec",
            "diagnostics",
            "test_detect"
        ]
    );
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
        "(자격증명 항목 1개 건너뜀)\nsrc/b.rs:1:fn main() {}"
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
        assert_eq!(format!("{:?}", r.unwrap_err()), "Api(Cut)");
    }
}

#[test]
fn turns_are_limited_and_the_last_calls_do_not_run() {
    let again = || asks(&[call("c", "read", json!({"path": "a.txt"}))]);
    let (r, log, seen) = go((0..5).map(|_| again()).collect(), 3, false);
    assert!(matches!(r, Err(AgentError::StepLimit(3))));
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
        let tools = tools(&t).await;
        for name in ["browser", "worktree", "listAll", "task_end", "READ", ""] {
            let args = json!({"command": "touch made", "path": "made", "contentB64": "eA==", "kind": name});
            let r = tools.call(Access::Full, name, &args.to_string()).await;
            assert!(!r.ok && r.text.contains("쓸 수 없는 도구"), "{name}: {r:?}");
        }
        // 실행 호스트가 없는 코어는 확인도 실행도 하지 않는다.
        let r = tools
            .call(Access::Full, "exec", r#"{"command":"touch made"}"#)
            .await;
        assert!(!r.ok && r.text.contains("거부"), "{r:?}");
        // 허용한 도구의 인자로 다른 종류나 폴더를 끼워 넣지 못한다.
        let args =
            json!({"kind": "delete", "command": "touch made", "folder": "src", "path": "a.txt"});
        let r = tools.call(Access::Full, "read", &args.to_string()).await;
        assert_eq!((r.ok, r.text.as_str()), (true, "판 1.2.3\n"));
        for bad in [
            "",
            "[]",
            "{",
            "{}",
            r#"{"path":1}"#,
            r#"{"path":["a.txt"]}"#,
        ] {
            assert!(!tools.call(Access::Full, "read", bad).await.ok, "{bad}");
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
        let tools = tools(&t).await;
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
                let r = tools.call(Access::Full, name, &args.to_string()).await;
                assert!(!r.ok && r.text.contains("거부"), "{name} {p}: {r:?}");
                assert!(!r.text.contains("OUTSIDE"));
            }
        }
    });
}

/// 사용자의 자동완성에 내는 이름 — 도구가 거절할 자리는 나오지 않는다.
#[test]
fn entries_hide_what_the_tools_refuse() {
    let t = folder();
    std::fs::write(t.0.join("w/보임.txt"), "").unwrap();
    std::fs::create_dir_all(t.0.join("w/src/.git")).unwrap();
    std::fs::write(t.0.join("w/src/b.rs"), "").unwrap();
    #[cfg(unix)]
    for (to, name) in [("밖.txt", "outside"), ("w/.env", "notes.txt")] {
        std::os::unix::fs::symlink(t.0.join(to), t.0.join("w").join(name)).unwrap();
    }
    block(async {
        let tools = tools(&t).await;
        let names = tools.entries("").await.unwrap();
        for n in ["보임.txt", "src/"] {
            assert!(names.iter().any(|x| x == n), "{n}: {names:?}");
        }
        for n in [".env", ".git/", ".openmake/", "outside", "notes.txt"] {
            assert!(!names.iter().any(|x| x == n), "{n}: {names:?}");
        }
        let names = tools.entries("src").await.unwrap();
        assert!(names.contains(&"b.rs".to_owned()) && !names.contains(&".git/".to_owned()));
        for bad in ["..", "/", ".git", ".openmake", "src/../..", "없음"] {
            assert!(tools.entries(bad).await.is_err(), "{bad}");
        }
    });
}

#[test]
fn credential_files_are_refused() {
    let t = folder();
    #[cfg(unix)]
    std::os::unix::fs::symlink(t.0.join("w/.env"), t.0.join("w/notes.txt")).unwrap();
    block(async {
        let tools = tools(&t).await;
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
                let r = tools.call(Access::Full, name, &args.to_string()).await;
                assert!(!r.ok && r.text.contains("자격증명"), "{name} {p}: {r:?}");
            }
        }
        let r = tools
            .call(
                Access::Full,
                "code_nav",
                r#"{"op":"grep","pattern":"SECRET"}"#,
            )
            .await;
        assert!(r.ok && !r.text.contains("SECRETVALUE"), "{r:?}");
    });
    let inside = t.0.join("w/.openmake");
    let opts = BridgeCoreOptions {
        folder: inside.to_str().unwrap().to_owned(),
        fs_timeout_ms: 5000,
        on_task_end: None,
    };
    let core = BridgeCore::new(opts).unwrap();
    assert!(block(Tools::new(core, 5000, ChangePolicy::Allow)).is_err());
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
        let tools = tools(&t).await;
        let r = tools
            .call(Access::Full, "read", r#"{"path":"long.txt"}"#)
            .await;
        assert!(r.ok && r.text.len() < 66_000 && r.text.contains("300000 bytes"));
        let r = tools
            .call(Access::Full, "read", r#"{"path":"huge.bin"}"#)
            .await;
        assert!(!r.ok && r.text.contains("너무 큽니다"), "{r:?}");
        let r = tools.call(Access::Full, "read", r#"{"path":"src"}"#).await;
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

fn refused(error: &Value, wait: Option<u64>) -> Reply {
    let body = json!({"success": false, "error": error});
    let mut r = plain("429 Too Many Requests", &body);
    if let Some(s) = wait {
        r.head = r
            .head
            .replacen("\r\n", &format!("\r\nRetry-After: {s}\r\n"), 1);
    }
    r
}

/// 너무 잦다는 거절은 서버가 말한 만큼 기다렸다가 다시 부른다. 까닭을 주지 않는 옛 서버는 머리말로 안다.
#[test]
fn a_brief_refusal_is_waited_out() {
    let often = json!({"details": {"reason": "TOO_MANY_REQUESTS", "retryAfter": 1}});
    let old = json!({"code": "RATE_LIMITED", "message": "Rate limit exceeded."});
    for stream in [true, false] {
        let began = std::time::Instant::now();
        let replies = vec![
            refused(&often, None),
            refused(&old, Some(1)),
            says("다 했다"),
        ];
        let (r, log, seen) = go(replies, 5, stream);
        assert_eq!(r.unwrap().answer, "다 했다");
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0], seen[2], "같은 것을 다시 묻는다");
        assert_eq!(log.matches("Waiting(1)").count(), 2, "{log}");
        assert!(began.elapsed().as_secs() >= 2);
    }
    // 두 번까지다.
    let (r, _, seen) = go(
        vec![
            refused(&often, None),
            refused(&often, None),
            refused(&often, None),
        ],
        5,
        true,
    );
    assert_eq!(seen.len(), 3);
    assert!(matches!(r, Err(AgentError::Api(e)) if e.status() == Some(429)));
}

/// 곧 풀리지 않는 것은 기다리지 않고 바로 알린다 — 다 쓴 한도, 모르는 까닭, 오래 걸리는 것, 시간을 모르는 것.
#[test]
fn a_refusal_that_does_not_pass_soon_is_told_at_once() {
    let because = |reason: &str| json!({"details": {"reason": reason, "retryAfter": 1}});
    let mut cases: Vec<Reply> = [
        "API_KEY_LIMIT",
        "LIVE_VIEW_LIMIT",
        "TASK_INSTRUCTIONS_FULL",
        "DAILY_CHAT_LIMIT",
        "QUOTA_EXCEEDED",
        "BRAND_NEW",
    ]
    .iter()
    .map(|r| refused(&because(r), Some(1)))
    .collect();
    let openai = json!({"type": "insufficient_quota", "code": "insufficient_quota"});
    cases.push(refused(&openai, Some(1)));
    let long = json!({"details": {"reason": "TOO_MANY_REQUESTS", "retryAfter": 91}});
    cases.push(refused(&long, None));
    cases.push(refused(&json!({"code": "RATE_LIMITED"}), None));
    for r in cases {
        let what = String::from_utf8_lossy(&r.parts.concat()).into_owned();
        let (r, log, seen) = go(vec![r], 5, true);
        assert!(matches!(r, Err(AgentError::Api(e)) if e.status() == Some(429)));
        assert_eq!((seen.len(), log.contains("Waiting")), (1, false), "{what}");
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
            .complete(
                "m",
                &[],
                &[],
                false,
                &mut sink,
                &omk_agent::Tally::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(e.status(), Some(307));
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert!(
            c.complete(
                "m",
                &[],
                &[],
                false,
                &mut sink,
                &omk_agent::Tally::default()
            )
            .await
            .is_ok()
        );
        let e = c
            .complete(
                "m",
                &[],
                &[],
                false,
                &mut sink,
                &omk_agent::Tally::default(),
            )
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
        {"id": "own", "owned_by": "openmake", "context_length": 8192},
        {"id": "own:7b", "owned_by": "openmake"},
        {"id": "unknown"},
    ]});
    block(async {
        let (url, seen) = serve(vec![plain("200 OK", &list)]).await;
        let c = chat(&url, 1000);
        let models = c.models().await.unwrap();
        let got: Vec<_> = models.iter().map(|m| (m.id.as_str(), m.is_own())).collect();
        assert_eq!(
            got,
            [
                ("openrouter:a/b:free", false),
                ("own", true),
                ("own:7b", true),
                ("unknown", false)
            ]
        );
        let size = |id: &str| find_model(&models, id).unwrap().context_tokens;
        assert_eq!((size("local-llm:own"), size("unknown")), (Some(8192), None));
        assert!(seen.lock().unwrap()[0].0.starts_with("get /api/v1/models "));
        for (id, want) in [
            ("own", None),
            ("local-llm:own", None),
            ("own:7b", None),
            ("openrouter:a/b:free", Some("openrouter")),
            ("chatgpt:없는것", Some("chatgpt")),
        ] {
            let got = external_provider(&models, id);
            assert_eq!(got.as_deref(), want, "{id}");
        }
    });
}

#[test]
fn stream_usage_option_only_for_direct() {
    use std::time::Duration;

    use omk_agent::{ChatClient, Message};
    use omk_api::{OpenAiClient, RequestLimits};

    block(async {
        let events = [
            delta(json!({"content": "답"}), None),
            delta(json!({}), Some("stop")),
            json!({"choices": [], "usage": {"prompt_tokens": 3, "completion_tokens": 4, "total_tokens": 7}}),
        ];
        let (url, seen) = serve(vec![
            sse(&events, true, 4096),
            sse(&events, true, 4096),
            sse(&events, true, 4096),
            plain(
                "200 OK",
                &json!({"choices": [{"message": {"role": "assistant", "content": "답"}, "finish_reason": "stop"}], "usage": {"total_tokens": 7}}),
            ),
        ])
        .await;
        let limits = || RequestLimits {
            timeout: Duration::from_secs(5),
            body_max_bytes: 1 << 20,
        };
        let direct = |on: bool| {
            ChatClient::new(OpenAiClient::direct(&url, None, limits(), false).unwrap())
                .usage_in_stream(on)
        };
        let messages = [Message::User("질문".into())];
        let mut sink = |_: &str| {};
        let done = direct(true)
            .complete(
                "m",
                &messages,
                &[],
                true,
                &mut sink,
                &omk_agent::Tally::default(),
            )
            .await
            .unwrap();
        assert_eq!(done.used_tokens, 7);
        direct(false)
            .complete(
                "m",
                &messages,
                &[],
                true,
                &mut sink,
                &omk_agent::Tally::default(),
            )
            .await
            .unwrap();
        chat(&url, 1 << 20)
            .complete(
                "m",
                &messages,
                &[],
                true,
                &mut sink,
                &omk_agent::Tally::default(),
            )
            .await
            .unwrap();
        direct(true)
            .complete(
                "m",
                &messages,
                &[],
                false,
                &mut sink,
                &omk_agent::Tally::default(),
            )
            .await
            .unwrap();
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen[0].1["stream_options"], json!({"include_usage": true}));
        for (head, body) in &seen[1..] {
            assert!(body.get("stream_options").is_none(), "{head} {body}");
        }
        assert!(seen[0].0.starts_with("post /chat/completions "));
        assert!(seen[2].0.starts_with("post /api/v1/chat/completions "));
    });
}

#[test]
fn tool_call_pieces_of_three_shapes_agree() {
    use omk_agent::{ChatClient, Message, ToolCall};
    use omk_api::{OpenAiClient, RequestLimits};
    use std::time::Duration;

    block(async {
        let whole = vec![
            delta(
                json!({"tool_calls": [call("x", "read", json!({"path": "a.txt"}))]}),
                None,
            ),
            delta(json!({}), Some("tool_calls")),
        ];
        let by_index = vec![
            delta(
                json!({"tool_calls": [{"index": 0, "id": "x", "function": {"name": "read", "arguments": "{\"path\":"}}]}),
                None,
            ),
            delta(
                json!({"tool_calls": [{"index": 0, "function": {"arguments": "\"a.txt\"}"}}]}),
                None,
            ),
            delta(json!({}), Some("tool_calls")),
        ];
        let by_id = vec![
            delta(
                json!({"tool_calls": [{"id": "x", "function": {"name": "read", "arguments": "{\"path\":"}}]}),
                None,
            ),
            delta(
                json!({"tool_calls": [{"id": "x", "function": {"arguments": "\"a.txt\"}"}}]}),
                None,
            ),
            delta(json!({}), Some("tool_calls")),
        ];
        let (url, _seen) = serve(vec![
            sse(&whole, true, 4096),
            sse(&by_index, true, 4096),
            sse(&by_id, true, 4096),
        ])
        .await;
        let limits = RequestLimits {
            timeout: Duration::from_secs(5),
            body_max_bytes: 1 << 20,
        };
        let client = ChatClient::new(OpenAiClient::direct(&url, None, limits, false).unwrap());
        assert!(client.is_direct());
        let messages = [Message::User("질문".into())];
        let want = vec![ToolCall {
            id: "x".into(),
            name: "read".into(),
            arguments: r#"{"path":"a.txt"}"#.into(),
        }];
        for _ in 0..3 {
            let mut sink = |_: &str| {};
            let done = client
                .complete(
                    "m",
                    &messages,
                    &[],
                    true,
                    &mut sink,
                    &omk_agent::Tally::default(),
                )
                .await
                .unwrap();
            assert_eq!(done.tool_calls, want);
        }
    });
}

/// 실제 서버의 조각(`fixtures/providers`) — 생각 글은 답에 섞이지 않고, 도구 호출과 사용량은 그대로 모인다.
#[test]
fn chunks_of_real_servers_are_read() {
    use omk_agent::{ChatClient, Message, ToolCall};
    use omk_api::{OpenAiClient, RequestLimits};
    use std::time::Duration;

    let called = |arguments: &str| {
        vec![ToolCall {
            id: "call_0".into(),
            name: "read_file".into(),
            arguments: arguments.into(),
        }]
    };
    let cases = [
        (
            include_bytes!("fixtures/providers/llamacpp-text.sse").as_slice(),
            "안녕하세요",
            vec![],
            "stop",
        ),
        (
            include_bytes!("fixtures/providers/llamacpp-reasoning.sse"),
            "안녕하세요",
            vec![],
            "stop",
        ),
        (
            include_bytes!("fixtures/providers/llamacpp-tool.sse"),
            "",
            called(r#"{"path": "a.txt"}"#),
            "tool_calls",
        ),
        (
            include_bytes!("fixtures/providers/ollama-reasoning.sse"),
            "안녕하세요",
            vec![],
            "stop",
        ),
        (
            include_bytes!("fixtures/providers/ollama-tool.sse"),
            "",
            called(r#"{"path":"a.txt"}"#),
            "tool_calls",
        ),
    ];
    block(async {
        for (body, text, calls, finish) in cases {
            // 줄과 글자의 가운데에서 끊겨 온다.
            let (url, _seen) =
                serve(vec![reply("200 OK", "text/event-stream", body.to_vec(), 7)]).await;
            let limits = RequestLimits {
                timeout: Duration::from_secs(5),
                body_max_bytes: 1 << 20,
            };
            let client = ChatClient::new(OpenAiClient::direct(&url, None, limits, false).unwrap());
            let mut shown = String::new();
            let mut sink = |t: &str| shown.push_str(t);
            let messages = [Message::User("질문".into())];
            let done = client
                .complete(
                    "m",
                    &messages,
                    &[],
                    true,
                    &mut sink,
                    &omk_agent::Tally::default(),
                )
                .await
                .unwrap();
            assert_eq!((shown.as_str(), done.text.as_str()), (text, text));
            assert_eq!(done.tool_calls, calls);
            assert_eq!(done.finish_reason.as_deref(), Some(finish));
            // 실제 서버가 주는 칸은 모두 뜻을 안다.
            assert_eq!(done.whole, omk_agent::Whole::Yes);
            assert!(done.used_tokens > 0);
        }
    });
}

/// 확인 창은 가리지 않는다(D21) — 사람이 볼 명령에는 값이 그대로 있고, 대화에 남은 글에서는 가려진다.
#[test]
fn the_confirmation_is_not_redacted_but_the_conversation_is() {
    use omk_agent::{AgentOptions, Conversation, Event, Redactor, run};
    use omk_bridge_core::exec::ConfirmAnswer;

    const SECRET: &str = "omk_test_SYNTH_A1";
    let t = folder();
    block(async {
        let asked = Asked::<ConfirmAnswer>::new([]);
        let tools = Tools::new(exec_core(&t, &asked), 5000, ChangePolicy::Allow)
            .await
            .unwrap();
        let first = sse(
            &[
                delta(json!({"content": "omk_test_"}), None),
                delta(json!({"content": "SYNTH_A1"}), None),
                delta(
                    json!({"tool_calls": [call("c1", "exec", json!({"command": format!("echo {SECRET}")}))]}),
                    None,
                ),
                delta(json!({}), Some("tool_calls")),
            ],
            true,
            4096,
        );
        let (url, seen) = serve(vec![first, says("끝")]).await;
        let client = chat(&url, 1 << 20).redacting(Redactor::new([SECRET.to_owned()]));
        let opts = AgentOptions {
            model: "m".into(),
            max_steps: 5,
            stream: true,
            context_tokens: 1 << 20,
            ..AgentOptions::default()
        };
        let mut talk = Conversation::default();
        let mut note = |_: Event<'_>| {};
        run(
            &client,
            &tools,
            &opts,
            &mut talk,
            &format!("값은 {SECRET} 입니다"),
            &mut note,
        )
        .await
        .unwrap();
        // 확인을 받는 쪽이 본 명령에는 값이 그대로다.
        let asked = asked.seen.lock().unwrap().clone();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].contains(SECRET), "{asked:?}");
        // 요청 본문(질문·인자·결과·조각 둘에 걸쳐 온 답)에는 값이 없다.
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        for (_, body) in &seen {
            let body = body.to_string();
            assert!(!body.contains(SECRET), "{body}");
            assert!(body.contains("[REDACTED]"), "{body}");
        }
    });
}

#[test]
fn a_successful_change_is_announced_before_tool_end() {
    let (r, log, _) = go(
        vec![
            asks(&[call(
                "c1",
                "write",
                json!({"path": "새.txt", "content": "가\n"}),
            )]),
            says("끝"),
        ],
        5,
        false,
    );
    r.unwrap();
    let start = log.find("ToolStart").unwrap();
    let changed = log.find("Changed").unwrap();
    let end = log.find("ToolEnd").unwrap();
    assert!(start < changed && changed < end, "{log}");
    assert!(log.contains("새.txt"), "{log}");
}

#[test]
fn a_refused_change_is_not_announced() {
    let (r, log, _) = go(
        vec![
            asks(&[call("c1", "write", json!({"path": ".env", "content": "x"}))]),
            says("끝"),
        ],
        5,
        false,
    );
    r.unwrap();
    assert!(!log.contains("Changed"), "{log}");
}
