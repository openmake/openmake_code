//! 실험 명령 `agent` — Node 판에 없으므로 대조 시험(`commands`·`bridge`)과 따로 둔다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::JoinHandle;

use serde_json::{Value, json};
use support::{KEY, Pc, Run, failed};

/// 정해 둔 (상태, 종류, 본문)을 차례로 주고 받은 요청 글을 돌려준다.
fn serve(replies: Vec<(u16, &'static str, String)>) -> (String, JoinHandle<Vec<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for (status, kind, body) in replies {
            let (mut s, _) = l.accept().unwrap();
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
            seen.push(String::from_utf8(buf).unwrap());
            write!(
                s,
                "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        seen
    });
    (url, h)
}

fn sse(events: &[(Value, Option<&str>)]) -> (u16, &'static str, String) {
    let mut s = String::new();
    for (d, f) in events {
        let e = json!({"choices": [{"index": 0, "delta": d, "finish_reason": f}]});
        s.push_str(&format!("data: {e}\n\n"));
    }
    s.push_str("data: [DONE]\n\n");
    (200, "text/event-stream", s)
}

fn models() -> (u16, &'static str, String) {
    // 외부 모델이 앞에 와도 고르지 않는다.
    listed(&[("hasa:x", "hasa"), ("first", "openmake")])
}

fn listed(models: &[(&str, &str)]) -> (u16, &'static str, String) {
    let data: Vec<Value> = models
        .iter()
        .map(|(id, by)| json!({"id": id, "object": "model", "owned_by": by}))
        .collect();
    let v = json!({"object": "list", "data": data});
    (200, "application/json", v.to_string())
}

#[test]
fn answers_a_question_about_the_folder() {
    let call = json!({"tool_calls": [{"id": "c", "type": "function",
        "function": {"name": "read", "arguments": "{\"path\":\"a.txt\"}"}}]});
    let exec = json!({"tool_calls": [{"id": "d", "type": "function",
        "function": {"name": "exec", "arguments": "{\"command\":\"touch made\"}"}}]});
    let (url, server) = serve(vec![
        models(),
        sse(&[(call, None), (exec, None), (json!({}), Some("tool_calls"))]),
        // 모델이 준 제어 문자는 보이는 꼴로 찍힌다.
        sse(&[
            (json!({"content": "답은 7\u{1b}[2K\n"}), None),
            (json!({"content": "끝"}), None),
            (json!({}), Some("stop")),
        ]),
    ]);
    let pc = Pc::logged_in(&url);
    std::fs::write(pc.work.join("a.txt"), "값 7").unwrap();
    assert_eq!(
        pc.run(&["agent", "값이 뭐야"]),
        Run {
            out: "답은 7\\x1b[2K\n끝\n".into(),
            err: "모델: first\n· read {\"path\":\"a.txt\"}\n· exec {\"command\":\"touch made\"}\n  실패: 쓸 수 없는 도구입니다 — read 와 code_nav 만 있습니다\n".into(),
            code: Some(0),
        }
    );
    assert!(!pc.work.join("made").exists());
    let seen = server.join().unwrap();
    assert!(seen[1].contains("값이 뭐야") && seen[2].contains("값 7"));
}

#[test]
fn an_external_model_is_used_only_when_named() {
    let external = [("hasa:x", "hasa")];
    let (url, server) = serve(vec![listed(&external)]);
    assert_eq!(
        Pc::logged_in(&url).run(&["agent", "가"]),
        failed(
            "",
            "\u{1b}[31m오류: 서버에 자체 운영 모델이 없습니다 — 외부 모델을 쓰려면 --model 로 지정하세요\u{1b}[0m\n"
        )
    );
    server.join().unwrap();

    let answer = || sse(&[(json!({"content": "답"}), None), (json!({}), Some("stop"))]);
    for (model, replies, notice) in [
        (
            "hasa:x",
            vec![listed(&external), answer()],
            "주의: 외부 모델입니다 — 읽은 파일 내용이 hasa 로 나갑니다.\n",
        ),
        ("first", vec![answer()], ""),
    ] {
        let (url, server) = serve(replies);
        assert_eq!(
            Pc::logged_in(&url).run(&["agent", "가", "--model", model]),
            Run {
                out: "답\n".into(),
                err: format!("{notice}모델: {model}\n"),
                code: Some(0),
            }
        );
        let seen = server.join().unwrap();
        assert!(
            seen.last()
                .unwrap()
                .contains(&format!("\"model\":\"{model}\""))
        );
    }
}

#[test]
fn a_key_without_the_chat_scope_is_explained() {
    let said = format!("이 API key 는 'chat' 스코프가 없습니다. {KEY}");
    let scope = json!({"success": false, "error": {"code": "FORBIDDEN", "message": said}});
    let provider =
        json!({"error": {"message": "needs a provider key", "type": "invalid_request_error"}});
    for (body, scoped) in [(scope, true), (provider, false)] {
        let (url, server) = serve(vec![(403, "application/json", body.to_string())]);
        let r = Pc::logged_in(&url).run(&["agent", "가", "--model", "m"]);
        server.join().unwrap();
        assert_eq!((r.code, r.out.as_str()), (Some(1), ""));
        assert_eq!(
            r.err.contains("`chat` 스코프가 있는 키로"),
            scoped,
            "{}",
            r.err
        );
        assert!(
            r.err.contains("HTTP 403") && !r.err.contains(KEY),
            "{}",
            r.err
        );
    }
}

#[test]
fn refusals_before_any_request() {
    assert_eq!(
        Pc::new().run(&["agent"]),
        failed(
            "",
            "사용법: openmake-code agent \"질문\" [--dir .] [--model <id>]\n"
        )
    );
    assert_eq!(
        Pc::new().run(&["agent", "가"]),
        failed("", "먼저 `openmake-code login` 을 실행하세요.\n")
    );
    let r = Pc::logged_in("http://example.invalid").run(&["agent", "가"]);
    assert_eq!(r.code, Some(1));
    assert!(
        r.err.contains("평문 http") && !r.err.contains(KEY),
        "{}",
        r.err
    );
}
