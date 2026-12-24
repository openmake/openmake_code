#![allow(clippy::unwrap_used)]
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use omk_api::rsi::{EvidenceEvent, Scope, ScopeType, SignalOutcome, SignalType, Surface};
use omk_api::{ApiClient, ApiKey};
use serde_json::{Value, json};
use time::OffsetDateTime;

use super::{BATCHES_MAX, LIMITS, QUEUE, QUEUE_MAX, Queue, State, Uploader};
use crate::backoff::{DAY, HOUR, MINUTE};
use crate::sessions::stamp;

/// 2026-01-01T00:00:00Z.
const NOW: i64 = 1_767_225_600;

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 아직 없는 대기열 폴더의 자리.
fn queue(tag: &str) -> (Tmp, Queue) {
    let d = std::env::temp_dir().join(format!("omk-cli-upload-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let q = Queue::new(d.join("upload-x"));
    (Tmp(d), q)
}

fn event(at: i64, n: usize) -> EvidenceEvent {
    EvidenceEvent {
        ts: stamp(OffsetDateTime::from_unix_timestamp(at).unwrap()),
        signal_type: SignalType::ToolError,
        outcome: SignalOutcome::Failure,
        surface: Surface::CodeAgent,
        scope: Scope {
            kind: ScopeType::Repo,
            id: "r".into(),
        },
        agent_id: "build".into(),
        model_id: "m".into(),
        task_ref: "t".into(),
        detail: [("n".to_owned(), Value::from(n))].into_iter().collect(),
    }
}

fn numbers(q: &Queue) -> Vec<u64> {
    let text = q.text().unwrap();
    text.lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["detail"]["n"].as_u64())
        .map(Option::unwrap)
        .collect()
}

/// 정한 상태로 차례로 답하고, 받은 본문의 이벤트 번호를 모은다.
fn server(statuses: Vec<u16>) -> (String, Arc<Mutex<Vec<Vec<u64>>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let got: Arc<Mutex<Vec<Vec<u64>>>> = Arc::default();
    let seen = Arc::clone(&got);
    std::thread::spawn(move || {
        for status in statuses {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = Vec::new();
            let body: Value = loop {
                let mut b = [0; 4096];
                let n = s.read(&mut b).unwrap();
                buf.extend_from_slice(&b[..n]);
                let text = String::from_utf8_lossy(&buf);
                let body = text.split_once("\r\n\r\n").map(|(_, b)| b);
                match body.and_then(|b| serde_json::from_str(b).ok()) {
                    Some(v) => break v,
                    None => assert!(n > 0),
                }
            };
            let events = body["events"].as_array().unwrap().iter();
            let numbers = events.map(|e| e["detail"]["n"].as_u64().unwrap()).collect();
            seen.lock().unwrap().push(numbers);
            let body = json!({"accepted": 1}).to_string();
            write!(
                s,
                "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (url, got)
}

fn uploader(q: &Queue, url: &str) -> Uploader {
    let key = ApiKey::new("omk_test_SYNTHKEY").unwrap();
    Uploader::new(q.clone(), ApiClient::new(url, key, LIMITS).unwrap())
}

fn run(u: &Uploader, now: i64) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(u.round(now)).unwrap();
}

#[test]
fn everything_waiting_is_sent_in_batches_and_forgotten() {
    let (_t, q) = queue("batches");
    for n in 0..205 {
        q.push(&event(NOW, n)).unwrap();
    }
    let (url, got) = server(vec![202; 3]);
    let u = uploader(&q, &url);
    run(&u, NOW);
    let got = got.lock().unwrap();
    assert_eq!(got.iter().map(Vec::len).collect::<Vec<_>>(), [100, 100, 5]);
    assert!(got.iter().flatten().copied().eq(0..205));
    assert!(numbers(&q).is_empty());
    let s = State::load(&q.dir);
    assert_eq!((s.wait.fails, s.wait.next_at, s.sent_at), (0, 0, Some(NOW)));
}

/// 서버가 돌려준 것마다 — 남기는가, 얼마나 물러나는가. 물러난 동안에는 보내지 않는다.
#[test]
fn it_backs_off_quietly_and_longer_each_time() {
    for (status, first, kept) in [
        (404, HOUR, 1),
        (501, HOUR, 1),
        (401, HOUR, 1),
        (302, HOUR, 1),
        (500, MINUTE, 1),
        (429, MINUTE, 1),
        (400, HOUR, 0),
        (413, HOUR, 0),
    ] {
        let (_t, q) = queue(&format!("status-{status}"));
        q.push(&event(NOW, 7)).unwrap();
        let (url, got) = server(vec![status; 2]);
        let u = uploader(&q, &url);
        run(&u, NOW);
        assert_eq!(State::load(&q.dir).wait.next_at, NOW + first, "{status}");
        assert_eq!(numbers(&q).len(), kept, "{status}");
        run(&u, NOW + first - 1);
        assert_eq!(got.lock().unwrap().len(), 1, "{status}");
        if kept == 1 {
            run(&u, NOW + first);
            assert_eq!(got.lock().unwrap().len(), 2, "{status}");
            let s = State::load(&q.dir);
            assert_eq!((s.wait.fails, s.wait.next_at), (2, NOW + first + 2 * first));
        }
    }
}

#[test]
fn offline_it_keeps_the_queue_and_waits_at_most_a_day() {
    let (_t, q) = queue("offline");
    q.push(&event(NOW, 1)).unwrap();
    // 닿자마자 끊는다 — 포트를 놓아 버리면 옆 시험의 서버가 그 포트를 받을 수 있다.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || l.incoming().for_each(drop));
    let u = uploader(&q, &url);
    let mut now = NOW;
    let mut waits = Vec::new();
    for _ in 0..14 {
        run(&u, now);
        let next = State::load(&q.dir).wait.next_at;
        waits.push(next - now);
        now = next;
    }
    assert_eq!(waits[..3], [MINUTE, 2 * MINUTE, 4 * MINUTE]);
    assert!(waits.is_sorted() && waits[13] == DAY, "{waits:?}");
    // 시계가 뒤로 가도 영영 기다리지 않는다.
    assert!(State::load(&q.dir).wait.due(NOW - DAY));
}

#[test]
fn the_queue_is_limited_by_size_and_age() {
    let (_t, q) = queue("limits");
    let line = serde_json::to_string(&event(NOW, 1000)).unwrap().len() as u64 + 1;
    let many = usize::try_from(QUEUE_MAX / line).unwrap() + 50;
    // 하나씩 넣으면 느리다 — 거의 찬 파일에서 시작한다.
    q.push(&event(NOW, 1000)).unwrap();
    let full: String = (1000..1000 + many - 60)
        .map(|n| serde_json::to_string(&event(NOW, n)).unwrap() + "\n")
        .collect();
    std::fs::write(q.dir.join(QUEUE), full).unwrap();
    for n in 1000 + many - 60..1000 + many {
        q.push(&event(NOW, n)).unwrap();
    }
    let left = numbers(&q);
    assert!(q.text().unwrap().len() as u64 <= QUEUE_MAX);
    // 새것이 남고 오래된 것이 버려진다.
    assert_eq!(left.last(), Some(&(1000 + many as u64 - 1)));
    assert!(left[0] > 1000 && left.windows(2).all(|w| w[0] + 1 == w[1]));

    let (_t, q) = queue("age");
    q.push(&event(NOW - 8 * DAY, 1)).unwrap();
    q.push(&event(NOW - 6 * DAY, 2)).unwrap();
    let file = q.dir.join(QUEUE);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("깨진 줄\n{text}")).unwrap();
    let batch = q.first(NOW).unwrap();
    assert_eq!(batch.len(), 1);
    assert_eq!(numbers(&q), [2]);
}

/// 보내는 동안 앞이 잘리고 새것이 들어와도, 보낸 것만 지운다.
#[test]
fn only_what_was_sent_is_removed() {
    let (_t, q) = queue("remove");
    for n in 0..4 {
        q.push(&event(NOW, n)).unwrap();
    }
    let sent = q.first(NOW).unwrap().into_iter().map(|(l, _)| l);
    let sent = sent.take(3).collect();
    let text = q.text().unwrap();
    let (_, rest) = text.split_once('\n').unwrap();
    std::fs::write(q.dir.join(QUEUE), rest).unwrap();
    q.push(&event(NOW, 9)).unwrap();
    q.remove(&sent).unwrap();
    assert_eq!(numbers(&q), [3, 9]);
}

#[test]
fn an_empty_queue_leaves_nothing_behind_and_a_round_is_limited() {
    let (_t, q) = queue("empty");
    run(&uploader(&q, "http://127.0.0.1:9"), NOW);
    assert!(!q.dir.exists());

    let all = BATCHES_MAX * 100 + 1;
    q.push(&event(NOW, 0)).unwrap();
    let text: String = (0..all)
        .map(|n| serde_json::to_string(&event(NOW, n)).unwrap() + "\n")
        .collect();
    std::fs::write(q.dir.join(QUEUE), text).unwrap();
    let (url, got) = server(vec![202; BATCHES_MAX + 1]);
    run(&uploader(&q, &url), NOW);
    assert_eq!(got.lock().unwrap().len(), BATCHES_MAX);
    assert_eq!(numbers(&q).len(), 1);
}

/// 다른 창이 올리는 중이면 이번에는 넘긴다. 잠깐 쥐었다 놓은 것이면 기다렸다 올린다.
#[test]
fn only_one_window_sends_at_a_time() {
    let (_t, q) = queue("sole");
    q.push(&event(NOW, 1)).unwrap();
    let (url, got) = server(vec![202]);
    let u = uploader(&q, &url);
    let other = super::lock_file(&q.dir.join(super::SEND_LOCK)).unwrap();
    other.lock().unwrap();
    run(&u, NOW);
    assert!(got.lock().unwrap().is_empty());
    assert_eq!(numbers(&q), [1]);

    let release = std::thread::spawn(move || {
        std::thread::sleep(super::LOCK_WAIT * 3);
        drop(other);
    });
    run(&u, NOW);
    release.join().unwrap();
    assert_eq!(*got.lock().unwrap(), [[1]]);
}
