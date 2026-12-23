//! `agent` 시험의 가짜 모델 서버.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::JoinHandle;

use serde_json::{Value, json};

/// 정해 둔 (상태, 종류, 본문)을 차례로 주고 받은 요청 글을 돌려준다. 시작할 때 묻는 모델 목록은 정해 두지 않았으면 자체 모델 `m` 하나로
/// 답하고 세지 않는다.
pub fn serve(replies: Vec<(u16, &'static str, String)>) -> (String, JoinHandle<Vec<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        let mut seen = Vec::new();
        let mut replies = replies.into_iter().peekable();
        while replies.peek().is_some() {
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
            let asked = String::from_utf8(buf).unwrap();
            let listing = |b: &str| b.contains("\"object\":\"list\"");
            let unlisted = replies
                .peek()
                .is_some_and(|(s, _, b)| *s == 200 && !listing(b));
            let (status, kind, body) = if asked.starts_with("GET /api/v1/models ") && unlisted {
                listed(&[("m", "openmake")])
            } else {
                seen.push(asked);
                replies.next().unwrap()
            };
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

pub fn sse(events: &[(Value, Option<&str>)]) -> (u16, &'static str, String) {
    let mut s = String::new();
    for (d, f) in events {
        let e = json!({"choices": [{"index": 0, "delta": d, "finish_reason": f}]});
        s.push_str(&format!("data: {e}\n\n"));
    }
    s.push_str("data: [DONE]\n\n");
    (200, "text/event-stream", s)
}

pub fn models() -> (u16, &'static str, String) {
    // 외부 모델이 앞에 와도 고르지 않는다.
    listed(&[("hasa:x", "hasa"), ("first", "openmake")])
}

pub fn listed(models: &[(&str, &str)]) -> (u16, &'static str, String) {
    let data: Vec<Value> = models
        .iter()
        .map(|(id, by)| json!({"id": id, "object": "model", "owned_by": by}))
        .collect();
    let v = json!({"object": "list", "data": data});
    (200, "application/json", v.to_string())
}

/// 도구 호출 하나인 턴.
pub fn asks(name: &str, args: Value) -> (u16, &'static str, String) {
    let call = json!({"tool_calls": [{"id": "c", "type": "function",
        "function": {"name": name, "arguments": args.to_string()}}]});
    sse(&[(call, None), (json!({}), Some("tool_calls"))])
}

pub fn says(text: &str) -> (u16, &'static str, String) {
    sse(&[(json!({"content": text}), None), (json!({}), Some("stop"))])
}
