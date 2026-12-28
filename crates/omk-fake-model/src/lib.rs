//! 시험에만 쓰는 가짜 모델 서버 — 정해 둔 응답을 차례로 주고 받은 요청을 모은다. 배포하지 않는다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 합성 키 — 출력·오류에 나오면 안 되는 표식.
pub const KEY: &str = "omk_test_SYNTHKEY_marker";

/// 응답 하나 — 본문을 이 조각들로 나눠 보낸다.
pub struct Reply {
    pub head: String,
    pub parts: Vec<Vec<u8>>,
}

pub fn reply(status: &str, kind: &str, body: Vec<u8>, part: usize) -> Reply {
    Reply {
        head: format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        ),
        parts: body.chunks(part).map(<[u8]>::to_vec).collect(),
    }
}

pub fn plain(status: &str, v: &Value) -> Reply {
    reply(status, "application/json", v.to_string().into_bytes(), 4096)
}

pub fn sse(events: &[Value], done: bool, part: usize) -> Reply {
    let mut s: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    if done {
        s.push_str("data: [DONE]\n\n");
    }
    reply("200 OK", "text/event-stream", s.into_bytes(), part)
}

pub fn delta(d: Value, finish: Option<&str>) -> Value {
    json!({"choices": [{"index": 0, "delta": d, "finish_reason": finish}]})
}

pub fn call(id: &str, name: &str, args: Value) -> Value {
    json!({"id": id, "type": "function", "function": {"name": name, "arguments": args.to_string()}})
}

pub fn asks(calls: &[Value]) -> Reply {
    plain(
        "200 OK",
        &json!({"choices": [{"message": {"role": "assistant", "content": null, "tool_calls": calls}, "finish_reason": "tool_calls"}]}),
    )
}

pub fn says(text: &str) -> Reply {
    plain(
        "200 OK",
        &json!({"choices": [{"message": {"role": "assistant", "content": text}, "finish_reason": "stop"}]}),
    )
}

pub type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// 정해 둔 응답을 차례로 준다. 받은 요청(헤더 글, 본문)을 모은다.
pub async fn serve(replies: Vec<Reply>) -> (String, Seen) {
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
