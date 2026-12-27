#![allow(clippy::unwrap_used)]
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use omk_agent::Began;
use omk_api::rsi::{
    BATCH_MAX, EvidenceEvent, EvidenceReceipt, SECONDS_MAX, Scope, ScopeType, SignalOutcome,
    SignalType, Surface,
};
use omk_api::{ApiClient, ApiError, ApiKey};
use serde_json::{Value, json};
use time::OffsetDateTime;

use super::{
    Ahead, BATCHES_MAX, BUSY, LEFT_MAX, LIMITS, ON, PASS, QUEUE, QUEUE_BAD, QUEUE_LOCK, QUEUE_MAX,
    Queue, Rest, SEND_LOCK, STATE, State, Turn, Uploader, held, revoke,
};
use crate::backoff::{DAY, HOUR, MINUTE};
use crate::private_file::PAUSE;
use crate::sessions::{stamp, unix_now};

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
    let q = Queue::new(d.join("send-x"), Turn::on(&d).unwrap());
    (Tmp(d), q)
}

/// 같은 대기열을 쓰는 다른 창.
fn beside(q: &Queue) -> Queue {
    Queue::new(q.dir.clone(), Turn::on(q.dir.parent().unwrap()).unwrap())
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

/// 지금의 허락 — 없으면 서버가 모은다고 답한 것처럼 만든다.
fn pass(q: &Queue) -> String {
    let made = || block(q.permit(|| NOW)).unwrap();
    q.pass().unwrap_or_else(made)
}

/// 시계를 맞춰 둔 이벤트를 대기열에 바로 넣는다.
fn put(q: &Queue, e: &EvidenceEvent) {
    q.add(e, 0, &pass(q)).unwrap();
}

/// 모으지 않는다는 답을 `at` 에 들었을 때의 상태.
fn resting(at: i64) -> State {
    State {
        rest: Some((Rest::NotCollecting, at + DAY)),
        ..State::default()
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

/// 가짜 서버가 차례로 하는 답.
#[derive(Default)]
struct Answers {
    /// 시각을 물으면 — 다 쓰면 [`SAME`] 이다. 빈 글이면 알리지 않는다.
    dates: Vec<&'static str>,
    /// 모으는지 물으면 — 다 쓰면 모은다.
    asks: Vec<(u16, Value)>,
    /// 옛 서버에 빈 항목으로 물으면. 다 쓴 뒤에 오면 실패다.
    blanks: Vec<(u16, Value)>,
    /// 증거를 보내면. 다 쓴 뒤에 오면 실패다.
    replies: Vec<(u16, Value)>,
}

/// 가짜 서버가 받은 것.
#[derive(Default, Clone)]
struct Seen {
    url: String,
    /// 모으는지 물은 수.
    asked: Arc<AtomicUsize>,
    /// 보낸 이벤트의 때와 번호.
    times: Got<String>,
    got: Got<u64>,
}

impl Seen {
    fn at(self, url: &str) -> Seen {
        let url = url.to_owned();
        Seen { url, ..self }
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    fn got(&self) -> Vec<Vec<u64>> {
        self.got.lock().unwrap().clone()
    }
}

fn taken() -> (u16, Value) {
    (202, json!({"accepted": 1, "dropped": 0}))
}

/// 모으는지 묻는 것의 답.
fn told(collecting: bool, active: bool) -> (u16, Value) {
    let v = json!({"collecting": collecting, "active": active, "retention_days": 1});
    (200, v)
}

/// 모으는 서버 — 증거에는 정한 상태로 차례로 답한다.
fn server(statuses: Vec<u16>) -> Seen {
    let replies = statuses.into_iter().map(|s| (s, taken().1)).collect();
    answering(Answers {
        replies,
        ..Answers::default()
    })
}

fn answering(a: Answers) -> Seen {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let mine = Seen {
        url: format!("http://{}", l.local_addr().unwrap()),
        ..Seen::default()
    };
    let seen = mine.clone();
    let (mut dates, mut asks) = (a.dates.into_iter(), a.asks.into_iter());
    let (mut blanks, mut replies) = (a.blanks.into_iter(), a.replies.into_iter());
    std::thread::spawn(move || {
        loop {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = Vec::new();
            let mut ask = false;
            let body: Value = loop {
                let mut b = [0; 4096];
                let n = s.read(&mut b).unwrap();
                buf.extend_from_slice(&b[..n]);
                let text = String::from_utf8_lossy(&buf);
                let body = text.split_once("\r\n\r\n").map(|(_, b)| b);
                if body.is_some() && text.starts_with("GET ") {
                    ask = text.starts_with("GET /api/rsi/collection ");
                    assert!(ask || text.starts_with("GET /api/health "), "{text}");
                    break Value::Null;
                }
                match body.and_then(|b| serde_json::from_str(b).ok()) {
                    Some(v) => break v,
                    None => assert!(n > 0),
                }
            };
            if body.is_null() && !ask {
                let date = match dates.next().unwrap_or(SAME) {
                    "" => String::new(),
                    d => format!("date: {d}\r\n"),
                };
                let end = "content-length: 0\r\nconnection: close\r\n\r\n";
                write!(s, "HTTP/1.1 200 X\r\n{date}{end}").unwrap();
                continue;
            }
            let (status, data) = if ask {
                seen.asked.fetch_add(1, Ordering::SeqCst);
                asks.next().unwrap_or_else(|| told(true, true))
            } else if body["events"] == json!([{}]) {
                blanks.next().unwrap()
            } else {
                let Some(reply) = replies.next() else {
                    panic!("더 보내지 않아야 한다: {body}");
                };
                let events = body["events"].as_array().unwrap();
                let time = |e: &Value| e["ts"].as_str().unwrap().to_owned();
                let number = |e: &Value| e["detail"]["n"].as_u64().unwrap();
                let times = events.iter().map(time).collect();
                seen.times.lock().unwrap().push(times);
                let numbers = events.iter().map(number).collect();
                seen.got.lock().unwrap().push(numbers);
                reply
            };
            // 까닭을 준 것은 오류다.
            let body = match data.get("reason") {
                Some(_) => json!({"success": false, "error": {"details": data}}),
                None => json!({"success": true, "data": data}),
            }
            .to_string();
            write!(
                s,
                "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    mine
}

fn uploader(q: &Queue, s: &Seen) -> Uploader {
    let key = ApiKey::new("omk_test_SYNTHKEY").unwrap();
    Uploader::new(q.clone(), ApiClient::new(&s.url, key, LIMITS).unwrap())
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

/// 여러 스레드가 한 잠금을 다툴 때 — 쥔 쪽이 오래 멈춰 못 잡았으면, 다음 질문이 하듯 새로 한다. 멈춘 PC 에서도 결과가 같다.
fn unless_busy<T, F: Future<Output = Result<T, String>>>(mut f: impl FnMut() -> F) -> T {
    loop {
        match wait(f()) {
            Err(why) if why == BUSY => {}
            done => return done.unwrap(),
        }
    }
}

/// 다른 창이 쥔 잠금.
fn lock(p: PathBuf) -> super::Lock {
    super::lock(&p).unwrap().unwrap()
}

/// 질문 하나를 시작한다 — 시계를 재고, 앞에서 모은 것을 올린다.
fn round(u: &Uploader, now: i64) -> Result<(), String> {
    wait(u.round(&u.queue.begin(), Began::at(now), || now))
}

fn run(u: &Uploader, now: i64) {
    round(u, now).unwrap();
}

#[test]
fn everything_waiting_is_sent_in_batches_and_forgotten() {
    let (_t, q) = queue("batches");
    for n in 0..205 {
        put(&q, &event(NOW, n));
    }
    let s = server(vec![202; 3]);
    run(&uploader(&q, &s), NOW);
    let got = s.got();
    let sizes: Vec<_> = got.iter().map(Vec::len).collect();
    assert_eq!((s.asked(), sizes), (1, vec![100, 100, 5]));
    assert!(got.iter().flatten().copied().eq(0..205));
    assert!(numbers(&q).is_empty());
    let s = State::load(&q.dir);
    assert_eq!((s.wait.fails, s.wait.next_at, s.sent_at), (0, 0, Some(NOW)));
}

/// 서버가 돌려준 것마다 — 남기는가, 얼마나 물러나는가. 물러난 동안에는 묻지도 보내지도 않는다. 받지 않을 것은 지우고 이어서 보낸다.
#[test]
fn it_backs_off_quietly_and_longer_each_time() {
    for (status, first) in [
        (404, HOUR),
        (501, HOUR),
        (401, HOUR),
        (302, HOUR),
        (500, MINUTE),
        (429, MINUTE),
    ] {
        let (_t, q) = queue(&format!("status-{status}"));
        put(&q, &event(NOW, 7));
        let s = server(vec![status; 2]);
        let u = uploader(&q, &s);
        run(&u, NOW);
        assert_eq!(State::load(&q.dir).wait.next_at, NOW + first, "{status}");
        assert_eq!(numbers(&q), [7], "{status}");
        run(&u, NOW + first - 1);
        assert_eq!((s.asked(), s.got().len()), (1, 1), "{status}");
        run(&u, NOW + first);
        assert_eq!(s.got().len(), 2, "{status}");
        let s = State::load(&q.dir);
        assert_eq!((s.wait.fails, s.wait.next_at), (2, NOW + first + 2 * first));
    }
    for replies in [[400, 202], [413, 202], [202, 422]] {
        let (_t, q) = queue("refused");
        for n in 0..150 {
            put(&q, &event(NOW, n));
        }
        let s = server(replies.to_vec());
        run(&uploader(&q, &s), NOW);
        let sizes: Vec<_> = s.got().iter().map(Vec::len).collect();
        assert_eq!(sizes, [100, 50], "{replies:?}");
        assert_eq!(State::load(&q.dir).wait.next_at, 0, "{replies:?}");
        assert!(numbers(&q).is_empty(), "{replies:?}");
    }
}

/// 서버가 말한 시간보다 일찍 하지 않되 하루를 넘기지 않는다. 다 쓴 한도는 잠깐의 장애가 아니다.
#[test]
fn it_waits_at_least_as_long_as_the_server_says() {
    for (reason, secs, want) in [
        ("TOO_MANY_REQUESTS", 900, 900),
        ("TOO_MANY_REQUESTS", 5, MINUTE),
        ("TOO_MANY_REQUESTS", 20 * DAY, DAY),
        ("QUOTA_EXCEEDED", 5, HOUR),
        ("BRAND_NEW_LIMIT", 5, HOUR),
        ("DAILY_CHAT_LIMIT", 5 * HOUR, 5 * HOUR),
    ] {
        let (_t, q) = queue(&format!("told-{reason}-{secs}"));
        put(&q, &event(NOW, 7));
        let s = answering(Answers {
            replies: vec![(429, json!({"reason": reason, "retryAfter": secs}))],
            ..Answers::default()
        });
        run(&uploader(&q, &s), NOW);
        let next = State::load(&q.dir).wait.next_at;
        assert_eq!(next, NOW + want, "{reason} {secs}");
    }
}

/// 서버가 모으지 않으면 이벤트를 하나도 내보내지 않고 모아 둔 것을 버린다. 하루 동안 묻지도 않는다 — 다른 창도 다음 질문에서 안다. 하루 뒤에는
/// 다시 묻는다. 그때도 이벤트는 보내지 않는다.
#[test]
fn a_server_that_takes_nothing_is_sent_nothing_and_left_alone_for_a_day() {
    for (active, why) in [(false, Rest::Refused), (true, Rest::NotCollecting)] {
        let reply = told(false, active);
        let (_t, q) = queue("rest");
        let other = beside(&q);
        for n in 0..150 {
            put(&q, &event(NOW, n));
        }
        let mine = pass(&q);
        let s = answering(Answers {
            asks: vec![reply.clone(), reply],
            replies: vec![taken()],
            ..Answers::default()
        });
        let (u, theirs) = (uploader(&q, &s), uploader(&other, &s));
        run(&u, NOW);
        assert_eq!((q.rest(), numbers(&q).len()), (Some(why), 0));

        // 이미 돌던 창의 것은 적히지 않는다.
        q.add(&event(NOW, 200), 0, &mine).unwrap();
        run(&theirs, NOW + DAY - 1);
        assert_eq!(other.rest(), Some(why));
        for w in [&q, &other] {
            w.add(&event(NOW, 201), 0, &mine).unwrap();
        }
        // 버리기 전에 이미 없다 — 쉬는 동안에는 모으지 않는다.
        assert!(numbers(&q).is_empty());
        run(&u, NOW + DAY - 1);
        assert_eq!((numbers(&q).len(), s.asked()), (0, 1));

        // 하루가 지났다. 모아 둔 것이 없어도 묻는다 — 그래야 이 질문의 것부터 쌓지 않는다.
        run(&u, NOW + DAY);
        assert_eq!((q.rest(), s.asked()), (Some(why), 2));
        run(&u, NOW + 2 * DAY);
        assert_eq!((q.rest(), s.asked()), (None, 3));
        assert!(s.got().is_empty());
        for n in 7..10 {
            q.push(&event(NOW, n)).unwrap();
        }
        run(&u, NOW + 2 * DAY + 1);
        assert_eq!((s.asked(), s.got()), (4, vec![vec![7, 8, 9]]));
        let s = State::load(&q.dir);
        assert_eq!((s.sent_at, s.rest), (Some(NOW + 2 * DAY + 1), None));
    }
    // 시계가 뒤로 가도 영영 쉬지 않는다.
    let s = State {
        rest: Some((Rest::Refused, NOW + DAY)),
        ..State::default()
    };
    assert_eq!((s.rest(NOW), s.rest(NOW - 1)), (Some(Rest::Refused), None));
}

/// 묻는 것은 질문마다다 — 방금 올렸어도 그 사이 사용자가 수집을 껐으면 하나도 나가지 않는다.
#[test]
fn it_asks_before_every_upload() {
    let (_t, q) = queue("again");
    let s = answering(Answers {
        asks: vec![told(true, true), told(false, true)],
        replies: vec![taken()],
        ..Answers::default()
    });
    let u = uploader(&q, &s);
    for n in 1..=2 {
        put(&q, &event(NOW, n));
        run(&u, NOW);
    }
    assert_eq!((s.asked(), s.got()), (2, vec![vec![1]]));
    assert_eq!(
        (q.rest(), numbers(&q).len()),
        (Some(Rest::NotCollecting), 0)
    );
}

/// 키로 묻지 못하는 옛 서버에는 빈 항목 하나로 묻는다 — 거기서도 이벤트는 답을 들은 뒤에만 나간다.
#[test]
fn an_old_server_is_asked_without_an_event() {
    let dropped = |more: Value| {
        let mut v = json!({"accepted": 0, "dropped": 1});
        v.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        (202, v)
    };
    for (status, blank, rest, sent) in [
        (401, dropped(json!({"collecting": true})), None, 1),
        (404, dropped(json!({"collecting": true})), None, 1),
        (
            401,
            dropped(json!({"collecting": false})),
            Some(Rest::NotCollecting),
            0,
        ),
        (401, dropped(json!({})), Some(Rest::Refused), 0),
        (401, (401, json!({})), None, 0),
    ] {
        let (_t, q) = queue("old");
        put(&q, &event(NOW, 1));
        let s = answering(Answers {
            asks: vec![(status, json!({}))],
            blanks: vec![blank.clone()],
            replies: vec![taken()],
            ..Answers::default()
        });
        run(&uploader(&q, &s), NOW);
        assert_eq!((q.rest(), s.got().len()), (rest, sent), "{blank:?}");
        let refused = blank.0 == 401;
        assert_eq!(numbers(&q).len(), usize::from(refused), "{blank:?}");
        assert_eq!(State::load(&q.dir).wait.fails, u32::from(refused));
    }
}

/// 묻지 못했으면 보내지 않고 남겨 둔다.
#[test]
fn nothing_is_sent_when_it_cannot_ask() {
    for (status, first) in [(403, HOUR), (400, HOUR), (500, MINUTE)] {
        let (_t, q) = queue("ask");
        put(&q, &event(NOW, 1));
        let s = answering(Answers {
            asks: vec![(status, json!({}))],
            replies: vec![taken()],
            ..Answers::default()
        });
        let u = uploader(&q, &s);
        run(&u, NOW);
        assert_eq!((s.got().len(), numbers(&q)), (0, vec![1]), "{status}");
        assert_eq!(State::load(&q.dir).wait.next_at, NOW + first, "{status}");
        run(&u, NOW + first);
        assert_eq!(s.got(), [[1]], "{status}");
    }
}

/// 모으는 서버도 묶음을 통째로 버릴 수 있다(고지를 보기 전에 시작한 일). 그것으로 쉬지 않는다 — 다음 묶음은 받는다.
#[test]
fn a_batch_a_collecting_server_threw_away_stops_nothing() {
    let (_t, q) = queue("thrown");
    let thrown = json!({"accepted": 0, "dropped": 1, "collecting": true});
    let s = answering(Answers {
        replies: vec![(202, thrown), taken()],
        ..Answers::default()
    });
    let u = uploader(&q, &s);
    for (n, sent_at) in [(1, None), (2, Some(NOW))] {
        put(&q, &event(NOW, n));
        run(&u, NOW);
        assert_eq!((q.rest(), State::load(&q.dir).sent_at), (None, sent_at));
        // 버린 것은 다시 보내지 않는다.
        assert!(numbers(&q).is_empty());
    }
    assert_eq!(s.got(), [[1], [2]]);
}

#[test]
fn it_waits_longer_each_time_but_at_most_a_day() {
    let (_t, q) = queue("longer");
    put(&q, &event(NOW, 1));
    let s = answering(Answers {
        asks: vec![(500, json!({})); 14],
        ..Answers::default()
    });
    let u = uploader(&q, &s);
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
    put(&q, &event(NOW, 1000));
    let full: String = (1000..1000 + many - 60)
        .map(|n| serde_json::to_string(&event(NOW, n)).unwrap() + "\n")
        .collect();
    std::fs::write(q.dir.join(QUEUE), full).unwrap();
    for n in 1000 + many - 60..1000 + many {
        put(&q, &event(NOW, n));
    }
    let left = numbers(&q);
    assert!(q.text().unwrap().len() as u64 <= QUEUE_MAX);
    // 새것이 남고 오래된 것이 버려진다.
    assert_eq!(left.last(), Some(&(1000 + many as u64 - 1)));
    assert!(left[0] > 1000 && left.windows(2).all(|w| w[0] + 1 == w[1]));

    let (_t, q) = queue("age");
    put(&q, &event(NOW - 8 * DAY, 1));
    put(&q, &event(NOW - 6 * DAY, 2));
    let file = q.dir.join(QUEUE);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("깨진 줄\n{text}")).unwrap();
    let batch = block(q.first(&pass(&q), NOW, BATCH_MAX));
    assert_eq!(batch.len(), 1);
    assert_eq!(numbers(&q), [2]);
}

/// 시작한 때를 알 수 없는 것은 보내지 않는다 — 서버는 `seconds` 가 없으면 이벤트가 난 때를 시작한 때로 보아, 고지 전에 시작한 일을 가리지 못한다.
#[test]
fn lines_that_do_not_tell_when_they_began_are_thrown_away() {
    let (_t, q) = queue("began");
    for (n, seconds) in [
        (1, None),
        (2, Some(json!("9"))),
        (3, Some(json!(SECONDS_MAX + 1))),
        (4, Some(json!(-1))),
        (8, Some(json!(1.5))),
        (5, Some(json!(SECONDS_MAX))),
        (6, None),
        (7, Some(json!(0))),
    ] {
        let mut e = event(NOW, n);
        e.detail.remove("seconds");
        e.detail.extend(seconds.map(|s| ("seconds".to_owned(), s)));
        put(&q, &e);
    }
    let s = server(vec![202]);
    run(&uploader(&q, &s), NOW);
    assert_eq!(s.got(), [[5, 7]]);
    assert!(numbers(&q).is_empty());
}

fn ts(back: i64) -> String {
    stamp(OffsetDateTime::from_unix_timestamp(NOW - back).unwrap())
}

/// 서버는 이벤트의 때를 자기 시계와 견준다. 질문을 시작할 때 이 PC 의 시계가 앞섰으면 그만큼 당기고(잴 수 없는 1초까지), 늦으면 그대로 둔다. 다음
/// 질문 전에 시계를 고쳤어도 앞 질문의 것은 앞 질문에서 잰 만큼 당긴다 — 모아 둔 것이 없던 첫 질문도 그렇다.
#[test]
fn a_clock_that_runs_ahead_is_taken_back_out() {
    let far = "Wed, 24 Dec 2025 00:00:00 GMT";
    for (date, back) in [(SAME, 1), (BEHIND, 121), (AHEAD, 0), (far, 8 * DAY + 1)] {
        let (_t, q) = queue("clock");
        let s = answering(Answers {
            dates: vec![date; 2],
            replies: vec![taken()],
            ..Answers::default()
        });
        let u = uploader(&q, &s);
        run(&u, NOW);
        q.push(&event(NOW, 1)).unwrap();
        // 시계를 서버와 같게 고쳤다.
        run(&u, NOW + 1 - back);
        assert_eq!(*s.times.lock().unwrap(), [[ts(back)]], "{date}");
    }
    // 묻는 사이에 고쳤어도 시작할 때의 것을 잰다.
    let (_t, q) = queue("meanwhile");
    let u = uploader(&q, &server(vec![]));
    block(u.round(&q.begin(), Began::at(NOW + 3600), || NOW));
    q.push(&event(NOW, 1)).unwrap();
    assert!(q.text().unwrap().contains(&ts(3601)));
}

/// 시작할 때 시계를 재지 못한 질문의 것은 올리지 않는다 — 뒤에 재도 그때의 시계는 알 수 없다. 다음 질문부터는 올린다.
#[test]
fn a_question_whose_clock_is_unknown_is_not_sent() {
    for date in ["", "어제"] {
        let (_t, q) = queue("unknown");
        let s = answering(Answers {
            dates: vec![date],
            replies: vec![taken()],
            ..Answers::default()
        });
        let u = uploader(&q, &s);
        for n in [1, 2] {
            run(&u, NOW);
            q.push(&event(NOW, n)).unwrap();
        }
        run(&u, NOW);
        assert_eq!(s.got(), [[2]], "{date}");
    }
}

/// 답을 기다리는 동안 난 것은 들고 있다가 그 질문의 값으로 당긴다. 앞 질문의 답이 다음 질문을 시작한 뒤에 와도 섞이지 않는다.
#[test]
fn events_wait_for_the_clock_of_their_own_question() {
    let (_t, q) = queue("own");
    let mut asking = Vec::new();
    for n in 1..=3 {
        asking.push(q.begin());
        q.push(&event(NOW, n)).unwrap();
    }
    assert!(!q.dir.exists());
    for (question, ahead) in asking.iter().zip([Some(5), None, Some(7)]) {
        if let Some(n) = ahead {
            q.admit(question, n, &pass(&q));
        }
        q.close(question);
    }
    q.push(&event(NOW, 4)).unwrap();
    let text = q.text().unwrap();
    let times: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["ts"].clone())
        .collect();
    assert_eq!(numbers(&q), [1, 3, 4]);
    assert_eq!(times, [ts(5), ts(7), ts(7)]);
}

/// 모은다고 답한 질문의 것만 파일에 적는다. 묻지 못했거나, 물러나 있어 묻지 않았거나, 모으지 않는다고 한 동안의 것은 다시 모으게 된 뒤에도 나가지
/// 않는다.
#[test]
fn only_what_the_server_agreed_to_take_is_written() {
    for (reply, later) in [
        ((500, json!({})), MINUTE),
        (told(false, true), DAY),
        (told(false, false), DAY),
    ] {
        let (_t, q) = queue("agreed");
        let s = answering(Answers {
            asks: vec![reply.clone()],
            replies: vec![taken(); 2],
            ..Answers::default()
        });
        let u = uploader(&q, &s);
        // 답을 듣기 전에 하나, 들은 뒤에 하나.
        let ask = |now: i64, n: usize| {
            let question = q.begin();
            q.push(&event(NOW, n)).unwrap();
            block(u.round(&question, Began::at(now), || now));
            q.push(&event(NOW, n + 1)).unwrap();
            // 더 기다릴 답이 없다 — 끝낼 때 기다리지 않는다.
            assert!(!matches!(*held(&question), Ahead::Asking(_)));
        };
        ask(NOW, 1);
        ask(NOW + later - 1, 3);
        assert_eq!((s.asked(), numbers(&q).len()), (1, 0), "{reply:?}");
        ask(NOW + later, 5);
        assert_eq!((s.got(), numbers(&q)), (vec![vec![5]], vec![6]));
        run(&u, NOW + later);
        assert_eq!(s.got(), [[5], [6]], "{reply:?}");
    }
}

/// 대기열이 막혀 들고 있던 것은, 그 사이 쉬기로 했거나 허락이 없어졌으면 적지 않는다 — 적으면 쉰 뒤에 올라간다. 다른 창이 한 일도 적기 전에 안다.
#[test]
fn what_was_held_back_is_dropped_once_the_rest_begins() {
    let (_t, q) = queue("held");
    let mine = pass(&q);
    let hold = |n: usize| {
        let _busy = lock(q.dir.join(QUEUE_LOCK));
        q.add(&event(NOW, n), 0, &mine).unwrap();
        q.late().lines.len()
    };
    let settle = || q.once(|| q.settle()).unwrap().unwrap();
    put(&q, &event(NOW, 1));
    assert_ne!(hold(2), 0);
    q.set_rest(Some(Rest::Refused));
    settle();
    q.set_rest(None);
    settle();
    assert_eq!(numbers(&q), [1]);

    // 다른 창이 쉬기로 했으면 난 때에 안다.
    resting(unix_now()).save(&q.dir).unwrap();
    assert_eq!((hold(3), q.rest()), (0, Some(Rest::NotCollecting)));
    std::fs::remove_file(q.dir.join(STATE)).unwrap();
    q.set_rest(None);

    // 허락이 없어졌거나 바뀌었어도 같다. 새 허락으로 난 것만 적힌다.
    assert_ne!(hold(4), 0);
    revoke(&q.dir);
    hold(5);
    assert_ne!(mine, pass(&q));
    hold(6);
    settle();
    assert_eq!((numbers(&q).len(), q.late().lines.len()), (0, 0));
    put(&q, &event(NOW, 7));
    assert_eq!(numbers(&q), [7]);
}

/// 끝날 때 서버의 답이 오는 중이면 조금 기다리고, 오지 않으면 그냥 끝낸다. 들고 있는 것이 없으면 기다리지 않는다. 기다릴 일만 남으면 저절로 가는
/// 가짜 시계로 잰다 — 느린 기계에서도 같다.
#[test]
fn the_end_waits_a_little_for_the_answer() {
    let (_t, q) = queue("finish");
    let mine = pass(&q);
    let u = uploader(&q, &Seen::default().at("http://127.0.0.1:9"));
    let took = |held: bool, answers: bool| {
        let question = q.begin();
        if held {
            q.push(&event(NOW, 1)).unwrap();
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        rt.block_on(async {
            let began = tokio::time::Instant::now();
            let answer = async {
                tokio::time::sleep(PAUSE * 5).await;
                if answers {
                    q.admit(&question, 0, &mine);
                }
            };
            let end = async {
                u.finish().await;
                began.elapsed()
            };
            tokio::join!(end, answer).0
        })
    };
    let close = |took: std::time::Duration, pauses: u32| {
        assert!(
            (PAUSE * pauses..PAUSE * (pauses + 3)).contains(&took),
            "{took:?}"
        );
    };
    close(took(true, true), 5);
    assert_eq!(numbers(&q), [1]);
    close(took(true, false), 100);
    assert_eq!(numbers(&q), [1]);
    close(took(false, false), 0);
}

/// 망가진 상태 파일은 없는 것과 같다. 쉬는 날이 적혀 있으면 때가 이상해도 쉰 적이 있는 것이다 — 비우고 이어서 한다.
#[test]
fn a_broken_state_stops_nothing() {
    for (bad, rested) in [
        (
            json!({"rest_until": i64::MIN, "wait": {"next_at": i64::MAX}}),
            true,
        ),
        (
            json!({"rest_until": i64::MAX, "wait": {"next_at": i64::MIN}}),
            true,
        ),
        (json!({"rest_until": "x", "wait": [], "sent_at": {}}), false),
        (json!([1]), false),
    ] {
        let (_t, q) = queue("state");
        put(&q, &event(NOW, 1));
        std::fs::write(q.dir.join(STATE), bad.to_string()).unwrap();
        let s = server(vec![202]);
        let u = uploader(&q, &s);
        run(&u, NOW);
        assert_eq!((s.asked(), s.got().is_empty()), (1, rested), "{bad}");
        if rested {
            put(&q, &event(NOW, 1));
            run(&u, NOW);
        }
        assert_eq!(s.got(), [[1]], "{bad}");
    }
}

/// 대기열을 막고, 푸는 것을 돌려준다.
type Block = fn(&Queue) -> Box<dyn FnOnce()>;

/// 다른 창이 잠금을 쥐고 놓지 않는다.
fn locked(q: &Queue) -> Box<dyn FnOnce()> {
    let other = lock(q.dir.join(QUEUE_LOCK));
    Box::new(move || drop(other))
}

/// 파일의 자리에 지울 수도 바꿀 수도 없는 것이 있다.
fn stuck(p: PathBuf) -> Box<dyn FnOnce()> {
    let aside = p.with_extension("aside");
    let there = std::fs::rename(&p, &aside).is_ok();
    std::fs::create_dir(&p).unwrap();
    Box::new(move || {
        std::fs::remove_dir(&p).unwrap();
        if there {
            std::fs::rename(&aside, &p).unwrap();
        }
    })
}

/// 모으지 않는다고 들은 때 무엇을 못 했든, 하루가 지나 다시 모으게 되어도 그때 있던 것은 나가지 않는다. 그 사이 이미 돌던 창에서 난 것도 같다.
#[test]
fn what_could_not_be_cleared_never_goes_out() {
    let nothing: Block = |_| Box::new(|| {});
    let queue_stuck: Block = |q| stuck(q.dir.join(QUEUE));
    let state_stuck: Block = |q| stuck(q.dir.join(STATE));
    let pass_stuck: Block = |q| stuck(q.dir.join(PASS));
    let both: Block = |q| {
        let (a, b) = (locked(q), stuck(q.dir.join(STATE)));
        Box::new(move || {
            a();
            b();
        })
    };
    let cases = [nothing, locked, queue_stuck, state_stuck, pass_stuck, both];
    for (i, block) in cases.into_iter().enumerate() {
        let (_t, q) = queue("owed");
        let other = beside(&q);
        let mine = pass(&q);
        for n in 0..5 {
            put(&q, &event(NOW, n));
        }
        let s = answering(Answers {
            asks: vec![told(false, true)],
            replies: vec![taken()],
            ..Answers::default()
        });
        let release = block(&q);
        let u = uploader(&q, &s);
        let failed = round(&u, NOW).is_err();
        // 잠금은 기다리다 그냥 하므로 잠겨 있기만 한 것은 실패가 아니다.
        assert_eq!(failed, i > 1, "{i}");
        other.add(&event(NOW, 6), 0, &mine).unwrap();
        // 대기열이나 허락을 아직 버리지 못하면 다음 날도 묻지 않는다.
        if [2, 4].contains(&i) {
            assert!(round(&u, NOW + DAY).is_err());
            assert_eq!(s.asked(), 1);
        }
        release();
        other.add(&event(NOW, 7), 0, &mine).unwrap();
        drop((q, u));

        // 다음 날, 새로 띄운 창. 이미 돌던 창의 질문은 아직 돈다.
        let next = beside(&other);
        let u = uploader(&next, &s);
        let question = next.begin();
        next.push(&event(NOW + DAY, 9)).unwrap();
        block_on_round(&u, &question, NOW + DAY);
        other.set_rest(None);
        other.add(&event(NOW, 8), 0, &mine).unwrap();
        assert_eq!((s.got(), numbers(&next).len()), (vec![vec![9]], 0), "{i}");
        assert!(!next.owes(), "{i}");
    }
}

fn block_on_round(u: &Uploader, question: &super::Question, now: i64) {
    block(u.round(question, Began::at(now), || now));
}

/// 허락을 없애지 못하면 다른 길로 남긴다 — 그 허락으로는 적히지도 나가지도 않고, 다시 모으기 전에 버린다.
#[test]
fn a_pass_that_cannot_be_revoked_is_still_closed() {
    let (_t, q) = queue("unrevoked");
    put(&q, &event(NOW, 1));
    let mine = pass(&q);
    let release = stuck(q.dir.join(PASS));
    revoke(&q.dir);
    release();
    assert_eq!((q.pass().as_ref(), q.closed(&mine)), (Some(&mine), true));
    let s = server(vec![]);
    run(&uploader(&q, &s), NOW);
    assert_eq!((s.asked(), numbers(&q).len()), (1, 0));
    assert_ne!(q.pass(), Some(mine));
}

/// 함께 모은다고 들은 창들은 같은 허락을 갖는다 — 서로의 것을 버리지 않는다.
#[test]
fn windows_told_yes_together_share_one_pass() {
    for round in 0..10 {
        let (_t, q) = queue("shared");
        let go = std::sync::Barrier::new(4);
        let window = |n: usize| {
            let q = beside(&q);
            go.wait();
            let pass = unless_busy(|| q.permit(|| NOW)).unwrap();
            q.add(&event(NOW, n), 0, &pass).unwrap();
            pass
        };
        let window = &window;
        let all: Vec<String> = std::thread::scope(|s| {
            let running: Vec<_> = (0..4).map(|n| s.spawn(move || window(n))).collect();
            running.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(all.iter().all(|p| *p == all[0]), "{round} {all:?}");
        assert_eq!(numbers(&q).len(), 4, "{round}");
    }
}

/// 버리다 끝나도 같다 — 허락만 지웠든, 쉬는 날만 적었든, 대기열은 비웠든.
#[test]
fn a_clearing_that_was_cut_off_is_finished_first() {
    for (revoked, rested, emptied) in [
        (true, false, false),
        (false, true, false),
        (true, true, false),
        (true, true, true),
    ] {
        let (_t, q) = queue("cut");
        put(&q, &event(NOW, 1));
        std::fs::write(q.dir.join(QUEUE_BAD), [0xff]).unwrap();
        if revoked {
            revoke(&q.dir);
        }
        if rested {
            let rest = Some((Rest::Refused, NOW));
            let state = State {
                rest,
                ..State::default()
            };
            state.save(&q.dir).unwrap();
        }
        if emptied {
            std::fs::write(q.dir.join(QUEUE), "").unwrap();
        }
        // 쉬는 날이 끝나기 전에는 그대로 쉬고, 끝나면 이어서 모은다.
        let s = server(vec![]);
        run(&uploader(&beside(&q), &s), NOW + 1);
        assert_eq!((s.asked(), numbers(&q).len(), q.owes()), (1, 0, false));
        assert!(!q.dir.join(QUEUE_BAD).exists());
    }
}

/// 쉬기로 하고 버리기 전에 끝났으면, 쉬는 동안의 다음 질문이 묻지 않고 버린다.
#[test]
fn what_was_left_when_the_rest_began_is_cleared_without_asking() {
    let (_t, q) = queue("began");
    put(&q, &event(NOW, 1));
    resting(NOW).save(&q.dir).unwrap();
    let s = server(vec![]);
    run(&uploader(&beside(&q), &s), NOW + 1);
    assert_eq!((s.asked(), numbers(&q).len(), q.pass()), (0, 0, None));
    assert_eq!(State::load(&q.dir), resting(NOW));
}

/// 지울 수 없는 것이 남아 있으면 버린 것이 아니다 — 묻지도 않는다. 하나를 지우지 못해도 나머지는 지운다.
#[test]
fn it_is_not_cleared_until_everything_is_gone() {
    let (_t, q) = queue("partly");
    put(&q, &event(NOW, 1));
    revoke(&q.dir);
    let release = stuck(q.dir.join(QUEUE_BAD));
    let s = server(vec![]);
    let u = uploader(&q, &s);
    assert!(round(&u, NOW).is_err());
    assert_eq!((s.asked(), numbers(&q).len(), q.owes()), (0, 0, true));
    release();
    run(&u, NOW);
    assert_eq!((s.asked(), q.owes()), (1, false));
}

/// 지울 수 없는 파일은 글이라도 비운다 — 폴더를 고칠 수 없어도 된다.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_removed_is_emptied() {
    use std::os::unix::fs::PermissionsExt;
    let (_t, q) = queue("readonly");
    put(&q, &event(NOW, 1));
    let mode = |m: u32| std::fs::set_permissions(&q.dir, PermissionsExt::from_mode(m)).unwrap();
    mode(0o500);
    q.wipe(|| NOW).unwrap();
    mode(0o700);
    let left = |name| std::fs::read_to_string(q.dir.join(name)).unwrap();
    assert_eq!(
        (left(QUEUE), left(PASS), q.pass()),
        (String::new(), String::new(), None)
    );

    // 다른 곳을 가리키는 링크는 링크만 지운다.
    let theirs = q.dir.join("theirs");
    std::fs::write(&theirs, "남의 것").unwrap();
    std::fs::remove_file(q.dir.join(PASS)).unwrap();
    std::os::unix::fs::symlink(&theirs, q.dir.join(PASS)).unwrap();
    assert_eq!(q.pass(), None);
    q.wipe(|| NOW).unwrap();
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "남의 것");
}

/// 적지 못해 들고 있던 것은 그때의 허락과 함께 버린다 — 새 허락으로 적으면 쉬기 전의 것이 올라간다.
#[test]
fn what_was_held_back_does_not_pass_as_new() {
    let (_t, q) = queue("held-older");
    let old = pass(&q);
    let theirs = lock(q.dir.join(QUEUE_LOCK));
    let _ = q.add(&event(NOW, 1), 0, &old);
    drop(theirs);
    let other = beside(&q);
    other.wipe(|| NOW).unwrap();
    let new = wait(other.permit(|| NOW)).unwrap().unwrap();
    q.add(&event(NOW, 2), 0, &new).unwrap();
    let text = q.text().unwrap();
    assert_eq!(text.lines().count(), 1);
    let left: EvidenceEvent = serde_json::from_str(&text).unwrap();
    assert_eq!(left.id, event(NOW, 2).id);
}

/// 올리기를 끄면 열려 있던 창은 다시 켜도 묻지도 적지도 보내지도 않고, 폴더를 다시 만들지도 않는다.
#[test]
fn an_open_window_stays_off_after_on_again() {
    let (t, q) = queue("turned");
    let s = server(vec![]);
    let old = pass(&q);
    put(&q, &event(NOW, 1));
    Turn::off(&t.0).unwrap();
    std::fs::remove_dir_all(&q.dir).unwrap();
    for on in [false, true] {
        if on {
            Turn::on(&t.0).unwrap();
        }
        assert!(q.turned_off());
        q.add(&event(NOW, 2), 0, &old).unwrap();
        assert!(!wait(q.permit(|| NOW)).is_ok_and(|p| p.is_some()));
        run(&uploader(&q, &s), NOW);
        assert!(!q.dir.exists());
    }
    assert!(!beside(&q).turned_off());
}

/// 끄면서 허락도 대기열도 지우지 못했어도, 다시 켠 창은 그 허락을 쓰지 않고 버린 뒤 시작한다.
#[test]
fn a_pass_from_before_the_turn_off_is_not_used() {
    let (t, q) = queue("older-pass");
    let old = pass(&q);
    put(&q, &event(NOW, 1));
    Turn::off(&t.0).unwrap();
    let next = beside(&q);
    assert!(next.owes() && next.closed(&old));
    let new = wait(next.permit(|| NOW)).unwrap().unwrap();
    assert_ne!(new, old);
    assert_eq!(next.text().unwrap(), "");
}

/// 번호를 읽거나 만들 수 없으면 올리지 않는다. 지우지 못해 비워 둔 것은 새로 만든다.
#[test]
fn without_a_number_nothing_is_sent() {
    let (t, q) = queue("number");
    let p = t.0.join(ON);
    std::fs::write(&p, "").unwrap();
    assert!(q.turned_off() && Turn::look(&t.0).mine().is_none());
    assert!(!beside(&q).turned_off());
    std::fs::remove_file(&p).unwrap();
    std::fs::create_dir(&p).unwrap();
    assert!(q.turned_off() && Turn::on(&t.0).is_err() && Turn::off(&t.0).is_err());
}

/// 버리기를 다시 하려고 잠금을 기다리는 사이 다른 창이 버리고 새로 적었으면, 새로 적은 것은 버리지 않는다.
#[test]
fn clearing_again_spares_what_another_window_just_wrote() {
    let (_t, q) = queue("spared");
    put(&q, &event(NOW, 1));
    revoke(&q.dir);
    let late = beside(&q);
    let theirs = lock(q.dir.join(QUEUE_LOCK));
    // 한 스레드에서 차례로 돈다 — 기다리기 시작한 뒤에 다른 창이 버리고 새로 적는다.
    let other = async {
        q.wipe(|| NOW).unwrap();
        std::fs::write(q.dir.join(PASS), format!("{}.new", q.turn.mine().unwrap())).unwrap();
        std::fs::write(q.dir.join(QUEUE), "{}\n").unwrap();
        drop(theirs);
    };
    let (cleared, ()) = wait(async { tokio::join!(biased; late.clear(|| NOW), other) });
    cleared.unwrap();
    assert_eq!(q.text().unwrap(), "{}\n");
}

/// 올리는 도중에 다른 창이 모으지 않는다고 들었거나 사용자가 올리기를 껐으면 거기서 멈춘다 — 그 창이 아직 버리지 못했어도, 내가 받은 답은 모은다는
/// 것이어도.
#[test]
fn another_window_that_was_told_no_stops_the_upload() {
    let (_t, q) = queue("told");
    put(&q, &event(NOW, 1));
    let mine = pass(&q);
    let next = || block(q.first(&mine, NOW, BATCH_MAX)).len();
    assert_eq!(next(), 1);
    let at = unix_now();
    resting(at).save(&q.dir).unwrap();
    assert_eq!((next(), q.rest()), (0, Some(Rest::NotCollecting)));
    // 모은다는 내 답은 그 창의 답을 이기지 못한다.
    assert_eq!(block(q.permit(|| at)), None);
    std::fs::remove_file(q.dir.join(STATE)).unwrap();
    q.set_rest(None);
    assert_eq!(next(), 1);
    revoke(&q.dir);
    assert_eq!(next(), 0);
}

/// 먼저 물은 창이 답을 기다리는 사이 1초 뒤에 시작한 창이 모으지 않는다고 들었다. 먼저 물은 창이 무슨 답을 듣든 그 쉬는 날은 남고, 이미 돌던 창에서 난
/// 것은 적히지 않는다.
#[test]
fn a_window_that_asked_earlier_does_not_undo_the_rest() {
    for reply in [told(false, true), told(true, true), (500, json!({}))] {
        let (_t, q) = queue("earlier");
        put(&q, &event(NOW, 1));
        let running = beside(&q);
        let mine = pass(&q);
        let s = answering(Answers {
            asks: vec![reply.clone()],
            ..Answers::default()
        });
        // 시작할 때 한 번 보고, 그 뒤에는 다른 창이 이미 들었다.
        let (seen, heard) = (std::cell::Cell::new(0), resting(NOW + 1));
        let clock = || {
            if seen.replace(seen.get() + 1) == 1 {
                heard.save(&q.dir).unwrap();
                revoke(&q.dir);
            }
            NOW + 2 * i64::from(seen.get() > 1)
        };
        let u = uploader(&q, &s);
        block(u.round(&q.begin(), Began::at(NOW), clock));
        let (_, until) = State::load(&q.dir).rest.unwrap();
        assert!(until > NOW + DAY, "{reply:?}");
        running.add(&event(NOW, 2), 0, &mine).unwrap();
        assert_eq!(
            (s.asked(), s.got().len(), q.pass()),
            (1, 0, None),
            "{reply:?}"
        );
        run(&u, NOW + 3);
        assert_eq!((s.asked(), numbers(&q).len()), (1, 0), "{reply:?}");
    }
}

/// 한 창은 오류나 받았다는 답을, 한 창은 모으지 않는다고 같은 때에 듣는다 — 앞의 창이 쉬는 날을 덮어쓰지 않는다.
#[test]
fn another_answer_heard_at_the_same_time_does_not_erase_the_rest() {
    let nowhere = Seen::default().at("http://127.0.0.1:9");
    let took = EvidenceReceipt {
        accepted: 1,
        dropped: 0,
        collecting: Some(true),
    };
    let answers = [Err(ApiError::Timeout), Ok(took)];
    for i in 0..60_usize {
        let sent = &answers[i % 2];
        let (_t, a) = queue("same");
        put(&a, &event(NOW, 1));
        let b = beside(&a);
        let (ua, ub) = (uploader(&a, &nowhere), uploader(&b, &nowhere));
        let go = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            s.spawn(|| {
                go.wait();
                std::thread::sleep(std::time::Duration::from_micros(i as u64 * 10));
                unless_busy(|| ua.heard(|s| s.after(sent, NOW), || NOW));
            });
            s.spawn(|| {
                go.wait();
                block(ub.heard(|_| resting(NOW), || NOW));
            });
        });
        assert_eq!(State::load(&a.dir).rest, resting(NOW).rest, "{i}");
        assert_eq!((a.pass(), numbers(&a).len()), (None, 0), "{i}");
    }
}

/// 읽을 수 없게 망가진 대기열은 옆으로 옮기고 새로 시작한다. 보기만 하는 쪽은 건드리지 않는다.
#[test]
fn a_queue_that_cannot_be_read_is_set_aside() {
    let huge = vec![b'x'; usize::try_from(QUEUE_MAX).unwrap() + 1];
    for bad in [b"\xff\xfe\n".to_vec(), huge] {
        let (_t, q) = queue("bad");
        put(&q, &event(NOW, 1));
        std::fs::write(q.dir.join(QUEUE), &bad).unwrap();
        assert_eq!(q.peek().count, 0);
        assert!(!q.dir.join(QUEUE_BAD).exists());
        assert!(block(q.first(&pass(&q), NOW, BATCH_MAX)).is_empty());
        assert_eq!(std::fs::read(q.dir.join(QUEUE_BAD)).unwrap(), bad);
        put(&q, &event(NOW, 2));
        assert_eq!(numbers(&q), [2]);
    }
}

/// 옮겨 둔 것도 버릴 때 함께 버리고, 그대로 두면 7일 뒤에 지운다.
#[test]
fn what_was_set_aside_does_not_stay() {
    let (_t, q) = queue("aside");
    put(&q, &event(NOW, 1));
    let bad = q.dir.join(QUEUE_BAD);
    std::fs::write(&bad, "x").unwrap();
    block(q.clear(|| NOW));
    assert!(bad.exists());
    revoke(&q.dir);
    block(q.clear(|| NOW));
    assert!(!bad.exists() && numbers(&q).is_empty());

    pass(&q);
    let u = uploader(&q, &server(vec![]));
    for (days, kept) in [(6, true), (8, false)] {
        let f = std::fs::File::create(&bad).unwrap();
        let age = std::time::Duration::from_secs(days * DAY.unsigned_abs());
        f.set_modified(std::time::SystemTime::now() - age).unwrap();
        run(&u, NOW);
        assert_eq!(bad.exists(), kept, "{days}");
    }
}

/// 보내는 동안 앞이 잘리고 새것이 들어와도, 보낸 것만 지운다.
#[test]
fn only_what_was_sent_is_removed() {
    let (_t, q) = queue("remove");
    for n in 0..4 {
        put(&q, &event(NOW, n));
    }
    let sent = block(q.first(&pass(&q), NOW, BATCH_MAX))
        .into_iter()
        .map(|(l, _)| l);
    let sent = sent.take(3).collect();
    let text = q.text().unwrap();
    let (_, rest) = text.split_once('\n').unwrap();
    std::fs::write(q.dir.join(QUEUE), rest).unwrap();
    put(&q, &event(NOW, 9));
    block(q.remove(&sent));
    assert_eq!(numbers(&q), [3, 9]);
}

#[test]
fn an_unreachable_server_leaves_nothing_behind_and_a_round_is_limited() {
    let (_t, q) = queue("empty");
    // 닿자마자 끊는다 — 포트를 놓아 버리면 옆 시험의 서버가 그 포트를 받을 수 있다.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let away = Seen::default().at(&format!("http://{}", l.local_addr().unwrap()));
    std::thread::spawn(move || l.incoming().for_each(drop));
    run(&uploader(&q, &away), NOW);
    q.push(&event(NOW, 1)).unwrap();
    assert!(!q.dir.exists());
    // 앞에서 모은 것은 남는다. 물러나지도 않는다 — 시계는 질문마다 잰다.
    put(&q, &event(NOW, 2));
    run(&uploader(&q, &away), NOW);
    assert_eq!(
        (numbers(&q), State::load(&q.dir)),
        (vec![2], State::default())
    );

    let all = BATCHES_MAX * 100 + 1;
    let text: String = (0..all)
        .map(|n| serde_json::to_string(&event(NOW, n)).unwrap() + "\n")
        .collect();
    std::fs::write(q.dir.join(QUEUE), text).unwrap();
    let s = server(vec![202; BATCHES_MAX + 1]);
    run(&uploader(&q, &s), NOW);
    assert_eq!((s.got().len(), numbers(&q).len()), (BATCHES_MAX, 1));
}

/// 다른 창이 올리는 중이면 이번에는 넘긴다 — 그래도 물어서, 이 질문의 것은 모은다. 잠깐 쥐었다 놓은 것이면 기다렸다 올린다.
#[test]
fn only_one_window_sends_at_a_time() {
    let (_t, q) = queue("sole");
    put(&q, &event(NOW, 1));
    let s = server(vec![202]);
    let u = uploader(&q, &s);
    let other = lock(q.dir.join(SEND_LOCK));
    assert_eq!(round(&u, NOW), Err(BUSY.to_owned()));
    assert_eq!((s.asked(), numbers(&q)), (1, vec![1]));
    q.push(&event(NOW, 2)).unwrap();
    assert_eq!(numbers(&q), [1, 2]);

    // 한 스레드에서 번갈아 돈다 — 이번 물음이 간 뒤에 놓으므로, 처음에는 못 잡고 기다렸다가 잡는다.
    let release = async {
        while s.asked() < 2 {
            tokio::time::sleep(PAUSE).await;
        }
        drop(other);
    };
    let question = u.queue.begin();
    let sent = u.round(&question, Began::at(NOW), || NOW);
    wait(async { tokio::join!(sent, release).0 }).unwrap();
    assert_eq!(s.got(), [[1, 2]]);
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
    put(&q, &event(NOW, 1));
    let other = lock(q.dir.join(QUEUE_LOCK));
    let began = std::time::Instant::now();
    for n in 2..92 {
        put(&q, &event(NOW, n));
    }
    // 하나에 200ms 씩 기다렸다면 18초다.
    assert!(began.elapsed().as_secs() < 15, "{:?}", began.elapsed());
    assert_eq!(numbers(&q), [1]);
    drop(other);
    put(&q, &event(NOW, 92));
    assert_eq!(numbers(&q), (1..=92).collect::<Vec<_>>());

    // 더 올 것이 없으면 올릴 때, 그것도 없으면 끝날 때 적는다.
    let hold = |n: usize| {
        let _other = lock(q.dir.join(QUEUE_LOCK));
        put(&q, &event(NOW, n));
    };
    hold(93);
    assert_eq!(block(q.first(&pass(&q), NOW, BATCH_MAX)).len(), 93);
    hold(94);
    assert_eq!(numbers(&q).len(), 93);
    let look = beside(&q);
    drop(q);
    assert_eq!(numbers(&look).len(), 94);
}

/// 끝날 때까지 다른 창이 대기열을 쥐고 있어도 잃지 않는다 — 남긴 것을 다음에 잠금을 쥔 창이 거둔다.
#[test]
fn what_a_closing_window_could_not_write_is_left_for_the_next() {
    let (_t, q) = queue("left");
    put(&q, &event(NOW, 1));
    let files = |q: &Queue| q.left().len();
    let close = |n: usize| {
        let window = beside(&q);
        let _other = lock(q.dir.join(QUEUE_LOCK));
        put(&window, &event(NOW, n));
        drop(window);
        assert_eq!(numbers(&q).last(), Some(&(n as u64 - 1)));
    };
    close(2);
    assert_eq!(files(&q), 1);
    // 읽지 못하는 것이 섞여도 나머지를 거둔다.
    std::fs::write(q.dir.join("late.bad"), [0xff, b'\n', 0xff]).unwrap();
    assert_eq!(block(q.first(&pass(&q), NOW, BATCH_MAX)).len(), 2);
    assert_eq!((numbers(&q), files(&q)), (vec![1, 2], 0));

    // 쥔 창이 멈춰 있어도 끝없이 쌓이지 않는다.
    for n in 0..LEFT_MAX {
        std::fs::write(q.dir.join(format!("late.{n}")), "").unwrap();
    }
    close(3);
    assert_eq!(files(&q), LEFT_MAX);
}

/// 남긴 것도 대기열의 것과 같이 버린다 — 모으지 않는다고 듣거나, 허락이 바뀌거나, 사용자가 끄면 서버에 가지 않는다.
#[test]
fn what_was_left_is_thrown_away_with_the_queue() {
    let (t, q) = queue("left-gone");
    put(&q, &event(NOW, 1));
    let old = pass(&q);
    let leave = |pass: &str| {
        let line = serde_json::to_string(&event(NOW, 2)).unwrap();
        std::fs::write(q.dir.join("late.a"), format!("{pass}\n{line}\n")).unwrap();
    };
    leave(&old);
    q.wipe(|| NOW).unwrap();
    assert!(q.left().is_empty());

    // 지운 뒤에 늦게 남겼다 — 허락이 없는 동안은 버릴 것으로 보고, 새 허락이 생겨도 옛 것은 옮기지 않는다.
    leave(&old);
    assert!(q.owes());
    let new = block(q.permit(|| NOW)).unwrap();
    assert_ne!(new, old);
    assert!(q.left().is_empty());
    leave(&old);
    assert_eq!(block(q.first(&new, NOW, BATCH_MAX)).len(), 0);
    assert!(q.left().is_empty());

    // 끈 뒤에 끝나는 창은 남기지 않는다.
    let window = beside(&q);
    let other = lock(q.dir.join(QUEUE_LOCK));
    window.add(&event(NOW, 3), 0, &new).unwrap();
    Turn::off(&t.0).unwrap();
    drop(window);
    drop(other);
    assert!(q.left().is_empty());
}

/// 허락을 적은 창이 잠금을 쥔 채 멈춰 있어도, 함께 물은 창은 그 허락으로 모은다.
#[test]
fn a_pass_already_written_is_used_while_the_queue_is_held() {
    let (_t, q) = queue("held-pass");
    std::fs::create_dir_all(&q.dir).unwrap();
    let _other = lock(q.dir.join(QUEUE_LOCK));
    let theirs = format!("{}.x", q.turn.mine().unwrap());
    let write = async { std::fs::write(q.dir.join(PASS), &theirs).unwrap() };
    let (got, ()) = wait(async { tokio::join!(biased; q.permit(|| NOW), write) });
    assert_eq!(got.unwrap(), Some(theirs.clone()));
}

/// 파일을 바꾸지 못해도(Windows 에서 읽는 쪽이 열고 있을 때처럼) 모으기는 이어진다.
#[test]
fn a_blocked_file_is_tried_again() {
    let (_t, q) = queue("blocked");
    let line = serde_json::to_string(&event(NOW, 1000)).unwrap() + "\n";
    let full = line.repeat(usize::try_from(QUEUE_MAX).unwrap() / line.len());
    put(&q, &event(NOW, 1000));
    std::fs::write(q.dir.join(QUEUE), full).unwrap();
    // 읽을 수도 바꿀 수도 없는 것이 그 자리에 있다.
    let (file, aside) = (q.dir.join(QUEUE), q.dir.join("aside"));
    std::fs::rename(&file, &aside).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert!(q.add(&event(NOW, 1), 0, &pass(&q)).is_err());
    assert!(q.add(&event(NOW, 2), 0, &pass(&q)).is_err());
    std::fs::remove_dir(&file).unwrap();
    std::fs::rename(&aside, &file).unwrap();
    put(&q, &event(NOW, 3));
    assert!(numbers(&q).ends_with(&[1000, 1, 2, 3]));
    assert!(q.text().unwrap().len() as u64 <= QUEUE_MAX);
}

/// 못 보낸 것은 다음에 같은 id 로 간다.
#[test]
fn an_event_keeps_its_id() {
    let (_t, q) = queue("id");
    put(&q, &event(NOW, 7));
    let before = q.text().unwrap();
    assert!(before.contains("\"id\":\"id-7\""));
    run(&uploader(&q, &server(vec![500])), NOW);
    assert_eq!(q.text().unwrap(), before);
}

/// 읽는 쪽이 쓰기를 막고 연 동안에도 기록이 멈추지 않는다.
#[cfg(windows)]
#[test]
fn a_reader_that_does_not_share_only_delays_it() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    let (_t, q) = queue("reader");
    put(&q, &event(NOW, 1));
    let mut o = std::fs::OpenOptions::new();
    o.read(true).share_mode(FILE_SHARE_READ);
    let reader = o.open(q.dir.join(QUEUE)).unwrap();
    assert!(q.add(&event(NOW, 2), 0, &pass(&q)).is_err());
    drop(reader);
    put(&q, &event(NOW, 3));
    assert_eq!(numbers(&q), [1, 2, 3]);
}
