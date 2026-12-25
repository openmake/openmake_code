#![allow(clippy::unwrap_used)]
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use omk_api::rsi::{
    BATCH_MAX, EvidenceEvent, SECONDS_MAX, Scope, ScopeType, SignalOutcome, SignalType, Surface,
};
use omk_api::{ApiClient, ApiKey};
use serde_json::{Value, json};
use time::OffsetDateTime;

use super::{
    BATCHES_MAX, BUSY, LIMITS, QUEUE, QUEUE_LOCK, QUEUE_MAX, Queue, Rest, SEND_LOCK, STATE, State,
    Uploader,
};
use crate::backoff::{DAY, HOUR, MINUTE};
use crate::private_file::PAUSE;
use crate::sessions::stamp;

/// 2026-01-01T00:00:00Z.
const NOW: i64 = 1_767_225_600;
/// `NOW` 과, 이 PC 의 시계가 2분 앞서거나 늦을 때의 서버의 시각.
const SAME: &str = "Thu, 01 Jan 2026 00:00:00 GMT";
const BEHIND: &str = "Wed, 31 Dec 2025 23:58:00 GMT";
const AHEAD: &str = "Thu, 01 Jan 2026 00:02:00 GMT";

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
        id: Some(format!("id-{n}")),
        ts: stamp(OffsetDateTime::from_unix_timestamp(at).unwrap()),
        signal_type: SignalType::ToolError,
        outcome: SignalOutcome::Failure,
        surface: Surface::CodeAgent,
        scope: Scope {
            kind: ScopeType::Repo,
            id: "r".into(),
        },
        agent_id: Some("build".into()),
        model_id: "m".into(),
        task_ref: "t".into(),
        detail: [("n", n), ("seconds", 0)]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), Value::from(v)))
            .collect(),
    }
}

fn numbers(q: &Queue) -> Vec<u64> {
    let text = q.text().unwrap();
    text.lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["detail"]["n"].as_u64())
        .map(Option::unwrap)
        .collect()
}

/// 받은 것 — 묶음마다의 이벤트.
type Got<T> = Arc<Mutex<Vec<Vec<T>>>>;

/// 정한 상태로 차례로 답하고, 받은 본문의 이벤트 번호를 모은다.
fn server(statuses: Vec<u16>) -> (String, Got<u64>) {
    let taken = |s| (s, json!({"accepted": 1, "dropped": 0}));
    answering(statuses.into_iter().map(taken).collect())
}

fn answering(replies: Vec<(u16, Value)>) -> (String, Got<u64>) {
    let (url, _, got) = clocked(vec![], replies);
    (url, got)
}

/// 시각을 물으면 `dates` 를 차례로 알리고, 다 쓰면 [`SAME`] 이다. 빈 글이면 알리지 않는다. (보낸 때, 번호)를 모은다.
fn clocked(
    dates: Vec<&'static str>,
    replies: Vec<(u16, Value)>,
) -> (String, Got<String>, Got<u64>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let (times, got) = (Got::<String>::default(), Got::<u64>::default());
    let (at, seen) = (Arc::clone(&times), Arc::clone(&got));
    let (mut dates, mut replies) = (dates.into_iter(), replies.into_iter());
    std::thread::spawn(move || {
        loop {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = Vec::new();
            let body: Value = loop {
                let mut b = [0; 4096];
                let n = s.read(&mut b).unwrap();
                buf.extend_from_slice(&b[..n]);
                let text = String::from_utf8_lossy(&buf);
                let body = text.split_once("\r\n\r\n").map(|(_, b)| b);
                if body.is_some() && text.starts_with("GET /api/health ") {
                    break Value::Null;
                }
                match body.and_then(|b| serde_json::from_str(b).ok()) {
                    Some(v) => break v,
                    None => assert!(n > 0),
                }
            };
            if body.is_null() {
                let date = match dates.next().unwrap_or(SAME) {
                    "" => String::new(),
                    d => format!("date: {d}\r\n"),
                };
                let end = "content-length: 0\r\nconnection: close\r\n\r\n";
                write!(s, "HTTP/1.1 200 X\r\n{date}{end}").unwrap();
                continue;
            }
            let Some((status, data)) = replies.next() else {
                panic!("더 보내지 않아야 한다: {body}");
            };
            let events = body["events"].as_array().unwrap();
            let time = |e: &Value| e["ts"].as_str().unwrap().to_owned();
            at.lock().unwrap().push(events.iter().map(time).collect());
            let number = |e: &Value| e["detail"]["n"].as_u64().unwrap();
            seen.lock()
                .unwrap()
                .push(events.iter().map(number).collect());
            let body = json!({"success": true, "data": data}).to_string();
            write!(
                s,
                "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (url, times, got)
}

fn uploader(q: &Queue, url: &str) -> Uploader {
    let key = ApiKey::new("omk_test_SYNTHKEY").unwrap();
    Uploader::new(q.clone(), ApiClient::new(url, key, LIMITS).unwrap())
}

fn wait<T>(f: impl Future<Output = T>) -> T {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(f)
}

fn block<T>(f: impl Future<Output = Result<T, String>>) -> T {
    wait(f).unwrap()
}

/// 다른 창이 쥔 잠금.
fn lock(p: PathBuf) -> super::Lock {
    super::lock(&p).unwrap().unwrap()
}

fn run(u: &Uploader, now: i64) {
    block(u.round(|| now));
}

#[test]
fn everything_waiting_is_sent_in_batches_and_forgotten() {
    let (_t, q) = queue("batches");
    for n in 0..205 {
        q.push(&event(NOW, n)).unwrap();
    }
    let (url, got) = server(vec![202; 4]);
    let u = uploader(&q, &url);
    run(&u, NOW);
    let got = got.lock().unwrap();
    // 받는 서버인지 아직 모른다 — 하나만 보내 답을 보고 나머지를 보낸다.
    let sizes: Vec<_> = got.iter().map(Vec::len).collect();
    assert_eq!(sizes, [1, 100, 100, 4]);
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

/// 서버가 모으지 않으면 모아 둔 것을 버리고 하루 동안 더 내보내지 않는다. 다른 창도 다음 질문에서 안다. 하루 뒤에는 다시 해 본다.
#[test]
fn a_server_that_takes_nothing_is_left_alone_for_a_day() {
    let none = json!({"accepted": 0, "dropped": 150});
    for (reply, why) in [
        (none.clone(), Rest::Refused),
        (
            json!({"accepted": 0, "dropped": 1, "collecting": false}),
            Rest::NotCollecting,
        ),
    ] {
        let (_t, q) = queue("rest");
        let other = Queue::new(q.dir.clone());
        for n in 0..150 {
            q.push(&event(NOW, n)).unwrap();
        }
        let some = json!({"accepted": 1, "dropped": 0});
        let (url, got) = answering(vec![(202, reply), (202, some.clone()), (202, some)]);
        let (u, theirs) = (uploader(&q, &url), uploader(&other, &url));
        run(&u, NOW);
        assert_eq!(*got.lock().unwrap(), [[0]]);
        assert_eq!(q.rest(), Some(why));
        // 받아들여진 적은 없다.
        assert_eq!(State::load(&q.dir).sent_at, None);

        other.push(&event(NOW, 200)).unwrap();
        run(&theirs, NOW + DAY - 1);
        assert_eq!(other.rest(), Some(why));
        for w in [&q, &other] {
            w.push(&event(NOW, 201)).unwrap();
        }
        // 버리기 전에 이미 없다 — 쉬는 동안에는 모으지 않는다.
        assert!(numbers(&q).is_empty());
        run(&u, NOW + DAY - 1);
        assert!(numbers(&q).is_empty());
        assert_eq!(got.lock().unwrap().len(), 1);

        // 쉬는 것이 끝난 질문부터 다시 모아, 그다음 질문에서 보낸다. 지금은 모으는지 하나로 먼저 묻는다.
        run(&u, NOW + DAY);
        assert_eq!(q.rest(), None);
        for n in 7..10 {
            q.push(&event(NOW + DAY, n)).unwrap();
        }
        run(&u, NOW + DAY + 1);
        assert_eq!(got.lock().unwrap()[1..], [vec![7], vec![8, 9]]);
        let s = State::load(&q.dir);
        assert_eq!((s.sent_at, s.rest), (Some(NOW + DAY + 1), None));
    }
    // 시계가 뒤로 가도 영영 쉬지 않는다.
    let s = State {
        rest: Some((Rest::Refused, NOW + DAY)),
        ..State::default()
    };
    assert_eq!((s.rest(NOW), s.rest(NOW - 1)), (Some(Rest::Refused), None));
}

/// 모으는 서버도 묶음을 통째로 버릴 수 있다(고지를 보기 전에 시작한 일). 그것으로 쉬지 않는다 — 다음 묶음은 받는다.
#[test]
fn a_batch_a_collecting_server_threw_away_stops_nothing() {
    let (_t, q) = queue("thrown");
    let thrown = json!({"accepted": 0, "dropped": 1, "collecting": true});
    let taken = json!({"accepted": 1, "dropped": 0, "collecting": true});
    let (url, got) = answering(vec![(202, thrown), (202, taken)]);
    let u = uploader(&q, &url);
    for (n, sent_at) in [(1, None), (2, Some(NOW))] {
        q.push(&event(NOW, n)).unwrap();
        run(&u, NOW);
        assert_eq!((q.rest(), State::load(&q.dir).sent_at), (None, sent_at));
        // 버린 것은 다시 보내지 않는다.
        assert!(numbers(&q).is_empty());
    }
    assert_eq!(*got.lock().unwrap(), [[1], [2]]);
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
    let batch = block(q.first(NOW, 0, BATCH_MAX));
    assert_eq!(batch.len(), 1);
    assert_eq!(numbers(&q), [2]);
}

/// 시작한 때를 알 수 없는 것은 보내지 않는다 — 서버는 `seconds` 가 없으면 이벤트가 난 때를 시작한 때로 보아, 고지 전에 시작한 일을 가리지 못한다.
/// 앞 판이 쌓아 둔 줄이 그렇다.
#[test]
fn lines_that_do_not_tell_when_they_began_are_thrown_away() {
    let (_t, q) = queue("began");
    for (n, seconds) in [
        (1, None),
        (2, Some(json!("9"))),
        (3, Some(json!(SECONDS_MAX + 1))),
        (4, Some(json!(-1))),
        (5, Some(json!(SECONDS_MAX))),
        (6, None),
        (7, Some(json!(0))),
    ] {
        let mut e = event(NOW, n);
        e.detail.remove("seconds");
        e.detail.extend(seconds.map(|s| ("seconds".to_owned(), s)));
        q.push(&e).unwrap();
    }
    let (url, got) = server(vec![202; 2]);
    run(&uploader(&q, &url), NOW);
    assert_eq!(*got.lock().unwrap(), [[5], [7]]);
    assert!(numbers(&q).is_empty());
}

/// 서버는 이벤트의 때를 자기 시계와 견준다. 이 PC 의 시계가 앞섰으면 그만큼 당기고(잴 수 없는 1초까지), 늦으면 그대로 둔다.
#[test]
fn a_clock_that_runs_ahead_is_taken_back_out() {
    let ts = |back: i64| stamp(OffsetDateTime::from_unix_timestamp(NOW - back).unwrap());
    let taken = || (202, json!({"accepted": 1, "dropped": 0}));
    for (date, back) in [(SAME, 1), (BEHIND, 121), (AHEAD, 0)] {
        let (_t, q) = queue("clock");
        q.push(&event(NOW, 1)).unwrap();
        let (url, times, _) = clocked(vec![date], vec![taken()]);
        run(&uploader(&q, &url), NOW);
        assert_eq!(*times.lock().unwrap(), [[ts(back)]], "{date}");
        assert!(numbers(&q).is_empty());
    }

    // 이벤트가 난 뒤에 시계가 고쳐졌다 — 앞에서 잰 만큼 당긴다. 다 보낸 뒤의 것은 새로 잰 값으로 당긴다.
    let (_t, q) = queue("fixed");
    q.push(&event(NOW, 1)).unwrap();
    let replies = vec![(500, json!({})), taken(), taken()];
    let minute_later = "Thu, 01 Jan 2026 00:01:00 GMT";
    let (url, times, _) = clocked(vec![BEHIND, minute_later, SAME], replies);
    let u = uploader(&q, &url);
    run(&u, NOW);
    run(&u, NOW + MINUTE);
    q.push(&event(NOW, 2)).unwrap();
    run(&u, NOW);
    let at = |back| vec![ts(back)];
    assert_eq!(*times.lock().unwrap(), [at(121), at(121), at(1)]);
}

/// 시계를 재지 못했으면 보내지 않고 두었다가, 잰 뒤에 보낸다.
#[test]
fn nothing_is_sent_until_the_clock_is_known() {
    for (date, wait) in [("", HOUR), ("어제", HOUR)] {
        let (_t, q) = queue("unknown");
        q.push(&event(NOW, 1)).unwrap();
        let taken = (202, json!({"accepted": 1, "dropped": 0}));
        let (url, _, got) = clocked(vec![date], vec![taken]);
        let u = uploader(&q, &url);
        run(&u, NOW);
        assert!(got.lock().unwrap().is_empty());
        assert_eq!(State::load(&q.dir).wait.next_at, NOW + wait);
        assert_eq!(numbers(&q), [1]);
        run(&u, NOW + wait);
        assert_eq!(*got.lock().unwrap(), [[1]]);
    }
}

/// 앞 판은 모으지 않는다는 답을 다른 이름으로 적었다 — 그 하루도 쌓지 않는다.
#[test]
fn a_rest_written_by_an_older_version_is_kept() {
    let (_t, q) = queue("older");
    std::fs::create_dir_all(&q.dir).unwrap();
    for (old, why) in [
        (json!({"opted_out": true}), Rest::NotCollecting),
        (json!({"opted_out": false}), Rest::Refused),
        (json!({}), Rest::Refused),
    ] {
        let mut v = old;
        v["rest_until"] = (NOW + DAY).into();
        std::fs::write(q.dir.join(STATE), v.to_string()).unwrap();
        assert_eq!(State::load(&q.dir).rest(NOW), Some(why), "{v}");
    }
}

/// 보내는 동안 앞이 잘리고 새것이 들어와도, 보낸 것만 지운다.
#[test]
fn only_what_was_sent_is_removed() {
    let (_t, q) = queue("remove");
    for n in 0..4 {
        q.push(&event(NOW, n)).unwrap();
    }
    let sent = block(q.first(NOW, 0, BATCH_MAX))
        .into_iter()
        .map(|(l, _)| l);
    let sent = sent.take(3).collect();
    let text = q.text().unwrap();
    let (_, rest) = text.split_once('\n').unwrap();
    std::fs::write(q.dir.join(QUEUE), rest).unwrap();
    q.push(&event(NOW, 9)).unwrap();
    block(q.remove(&sent));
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
    // 첫 묶음은 하나뿐이다.
    assert_eq!(numbers(&q).len(), 100);
}

/// 다른 창이 올리는 중이면 이번에는 넘긴다. 잠깐 쥐었다 놓은 것이면 기다렸다 올린다.
#[test]
fn only_one_window_sends_at_a_time() {
    let (_t, q) = queue("sole");
    q.push(&event(NOW, 1)).unwrap();
    let (url, got) = server(vec![202]);
    let u = uploader(&q, &url);
    let other = lock(q.dir.join(SEND_LOCK));
    assert_eq!(wait(u.round(|| NOW)), Err(BUSY.to_owned()));
    assert!(got.lock().unwrap().is_empty());
    assert_eq!(numbers(&q), [1]);

    let release = std::thread::spawn(move || {
        std::thread::sleep(PAUSE * 3);
        drop(other);
    });
    run(&u, NOW);
    release.join().unwrap();
    assert_eq!(*got.lock().unwrap(), [[1]]);
}

/// 명령을 띄우는 사이 자식이 잠금 파일을 물려받아도, 놓은 잠금은 남지 않는다.
#[test]
fn a_released_lock_does_not_stay_with_a_child() {
    let (t, _q) = queue("child");
    let p = t.0.join("x.lock");
    let held = lock(p.clone());
    let child = held.0.try_clone().unwrap();
    assert!(super::lock(&p).unwrap().is_none());
    drop(held);
    assert!(super::lock(&p).unwrap().is_some());
    drop(child);
}

/// 대기열이 막혀 있어도 본작업은 기다리지 않는다. 들고 있던 것은 풀린 뒤에 차례대로 적힌다.
#[test]
fn a_busy_queue_is_not_waited_for_and_nothing_is_lost() {
    let (_t, q) = queue("busy");
    q.push(&event(NOW, 1)).unwrap();
    let other = lock(q.dir.join(QUEUE_LOCK));
    let began = std::time::Instant::now();
    for n in 2..22 {
        q.push(&event(NOW, n)).unwrap();
    }
    // 하나에 200ms 씩 기다렸다면 4초다.
    assert!(began.elapsed().as_secs() < 2, "{:?}", began.elapsed());
    assert_eq!(numbers(&q), [1]);
    drop(other);
    q.push(&event(NOW, 22)).unwrap();
    assert_eq!(numbers(&q), (1..=22).collect::<Vec<_>>());

    // 더 올 것이 없으면 올릴 때, 그것도 없으면 끝날 때 적는다.
    let hold = |n: usize| {
        let _other = lock(q.dir.join(QUEUE_LOCK));
        q.push(&event(NOW, n)).unwrap();
    };
    hold(23);
    assert_eq!(block(q.first(NOW, 0, BATCH_MAX)).len(), 23);
    hold(24);
    assert_eq!(numbers(&q).len(), 23);
    let look = Queue::new(q.dir.clone());
    drop(q);
    assert_eq!(numbers(&look).len(), 24);
}

/// 파일을 바꾸지 못해도(Windows 에서 읽는 쪽이 열고 있을 때처럼) 모으기는 이어진다.
#[test]
fn a_blocked_file_is_tried_again() {
    let (_t, q) = queue("blocked");
    let line = serde_json::to_string(&event(NOW, 1000)).unwrap() + "\n";
    let full = line.repeat(usize::try_from(QUEUE_MAX).unwrap() / line.len());
    q.push(&event(NOW, 1000)).unwrap();
    std::fs::write(q.dir.join(QUEUE), full).unwrap();
    // 지울 수도 새로 만들 수도 없는 임시 파일.
    let tmp = q.dir.join(format!("{QUEUE}.tmp"));
    std::fs::create_dir(&tmp).unwrap();
    assert!(q.push(&event(NOW, 1)).is_err());
    assert!(q.push(&event(NOW, 2)).is_err());
    std::fs::remove_dir(&tmp).unwrap();
    q.push(&event(NOW, 3)).unwrap();
    assert!(numbers(&q).ends_with(&[1000, 1, 2, 3]));
    assert!(q.text().unwrap().len() as u64 <= QUEUE_MAX);
}

/// 못 보낸 것은 다음에 같은 id 로 간다.
#[test]
fn an_event_keeps_its_id() {
    let (_t, q) = queue("id");
    q.push(&event(NOW, 7)).unwrap();
    let before = q.text().unwrap();
    assert!(before.contains("\"id\":\"id-7\""));
    let (url, _) = server(vec![500]);
    run(&uploader(&q, &url), NOW);
    assert_eq!(q.text().unwrap(), before);
}

/// 읽는 쪽이 쓰기를 막고 연 동안에도 기록이 멈추지 않는다.
#[cfg(windows)]
#[test]
fn a_reader_that_does_not_share_only_delays_it() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    let (_t, q) = queue("reader");
    q.push(&event(NOW, 1)).unwrap();
    let mut o = std::fs::OpenOptions::new();
    o.read(true).share_mode(FILE_SHARE_READ);
    let reader = o.open(q.dir.join(QUEUE)).unwrap();
    assert!(q.push(&event(NOW, 2)).is_err());
    drop(reader);
    q.push(&event(NOW, 3)).unwrap();
    assert_eq!(numbers(&q), [1, 2, 3]);
}
