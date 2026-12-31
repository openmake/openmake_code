//! 멈추기·다른 대화 열기·답이 겹칠 때 — 앞의 것이 남아 뒤의 질문을 막지 않는다.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use super::*;

/// 요청 하나의 본문. 도중에 끊기면 없다.
fn body(s: &mut std::net::TcpStream) -> Option<String> {
    let (mut all, mut b) = (Vec::new(), [0u8; 8192]);
    loop {
        let n = s.read(&mut b).ok().filter(|n| *n > 0)?;
        all.extend_from_slice(&b[..n]);
        let Some(end) = all.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&all[..end]).to_lowercase();
        let len = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length: "));
        if all.len() >= end + 4 + len.map_or(0, |n| n.parse().unwrap()) {
            return Some(String::from_utf8_lossy(&all[end + 4..]).into_owned());
        }
    }
}

/// 요청의 본문을 보고 답하는 모델. 목록을 묻는 것은 본문이 비었다. 끊긴 요청은 넘어간다.
pub(super) fn answering(reply: impl Fn(&str) -> Reply + Send + Sync + 'static) -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let reply = Arc::new(reply);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let reply = Arc::clone(&reply);
            std::thread::spawn(move || {
                let mut s = s.unwrap();
                let Some(body) = body(&mut s) else { return };
                let reply = reply(&body);
                let _ = s.write_all(reply.head.as_bytes());
                for p in reply.parts {
                    let _ = s.write_all(&p);
                }
            });
        }
    });
    url
}

/// 물을 도구만 끝없이 부르는 모델 — 파일, 명령, 하위 에이전트(그 안에서는 파일)를 돌아가며.
fn endless() -> String {
    let count = AtomicUsize::new(0);
    answering(move |body| {
        let n = count.fetch_add(1, Ordering::SeqCst);
        if body.is_empty() {
            plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]}))
        } else if n % 3 == 0 || body.contains("You are a subagent") {
            use_tool("write", json!({"path": format!("f{n}"), "content": "x\n"}))
        } else if n % 3 == 1 {
            use_tool("exec", json!({"command": "echo x"}))
        } else {
            use_tool("task", json!({"agent": "general", "prompt": "해"}))
        }
    })
}

/// 세 스레드가 마구 겹쳐 불러도 다음 질문이 묻고, 허락하면 이어 간다. 거두지 않은 창도 없다.
#[test]
fn overlapping_stops_do_not_block_the_next_question() {
    let bed = Bed::new("overlap");
    let url = endless();
    let (engine, rx) = bed.talking(&url);
    let (last, seed) = (AtomicU64::new(0), AtomicU64::new(7));
    let rand = |n: u64| {
        let x = seed.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::SeqCst);
        let x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        (x ^ (x >> 31)) % n
    };
    let pause = || std::thread::sleep(Duration::from_micros(rand(6000)));
    let mut shown = BTreeSet::new();
    let mut see = |m: &Msg| match m {
        Msg::Ask { id, .. } => {
            last.store(*id, Ordering::SeqCst);
            shown.insert(*id);
        }
        Msg::Withdrawn(id) => {
            shown.remove(id);
        }
        _ => {}
    };
    let mut answered = BTreeSet::new();
    let from = Instant::now();
    while from.elapsed() < Duration::from_secs(2) {
        std::thread::scope(|s| {
            let asks = s.spawn(|| {
                for _ in 0..12 {
                    match rand(8) {
                        0 => engine.undo(false),
                        1 => engine.open(bed.open(&url, Start::New)),
                        _ => engine.send("해".into()),
                    }
                    pause();
                }
            });
            let stops = s.spawn(|| {
                for _ in 0..12 {
                    match rand(4) {
                        0 => engine.open(bed.open(&url, Start::New)),
                        1 => engine.stop(),
                        _ => {}
                    }
                    pause();
                }
            });
            let answers = s.spawn(|| {
                let mut ids = Vec::new();
                for _ in 0..12 {
                    ids.push(last.load(Ordering::SeqCst));
                    engine.answer(ids[ids.len() - 1], Answer::Yes);
                    pause();
                }
                ids
            });
            while !(asks.is_finished() && stops.is_finished() && answers.is_finished()) {
                if let Ok(m) = rx.recv_timeout(Duration::from_millis(1)) {
                    see(&m);
                }
            }
            answered.extend(answers.join().unwrap());
        });
        // 이름으로 알아보는 마지막 대화가 열리면 앞의 것은 모두 끝났다.
        let mut open = bed.open(&url, Start::New);
        open.provider.name = "last".into();
        engine.stop();
        engine.stop();
        engine.open(open);
        let opened = |m: &Msg| matches!(m, Msg::Opened(h) if h.provider == "last");
        until_msg(&rx, opened).iter().for_each(&mut see);
        engine.send("해".into());
        for _ in 0..2 {
            let told = until_msg(&rx, |m| matches!(m, Msg::Ask { .. }));
            told.iter().for_each(&mut see);
            let id = last.load(Ordering::SeqCst);
            engine.answer(id, Answer::Yes);
            answered.insert(id);
        }
        engine.stop();
        done(&rx).iter().for_each(&mut see);
    }
    closed(engine, &rx).iter().for_each(&mut see);
    let left: Vec<_> = shown.difference(&answered).collect();
    assert!(left.is_empty(), "거두지 않은 창 {left:?}");
}

/// 되돌리기의 물음도 같다 — 엔진이 답을 보기 바로 전이든 기다리는 중이든, 멈추거나 다른 대화를 연 뒤의 허락은 버린다.
#[test]
fn an_undo_is_not_done_after_stopping() {
    for (n, (waiting, open)) in [(false, false), (false, true), (true, false), (true, true)]
        .into_iter()
        .enumerate()
    {
        let bed = Bed::new(&format!("overlap-undo-{n}"));
        let write = use_tool("write", json!({"path": "a", "content": "x\n"}));
        let list = plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]}));
        let (url, _) = bed.model(vec![write, says("끝"), list]);
        let (engine, rx, go) = bed.held(&url, |m| matches!(m, Msg::Ask { .. }));
        engine.send("해".into());
        let (id, _) = asked(&rx);
        engine.answer(id, Answer::Yes);
        go.send(()).unwrap();
        done(&rx);

        engine.undo(false);
        let (id, ask) = asked(&rx);
        assert!(matches!(ask, Ask::Undo { .. }));
        if waiting {
            go.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(30));
        }
        match open {
            true => engine.open(bed.open(&url, Start::New)),
            false => engine.stop(),
        }
        engine.answer(id, Answer::Yes);
        if !waiting {
            go.send(()).unwrap();
        }
        assert_eq!(done(&rx), [Msg::Withdrawn(id), stopped(false)]);
        assert!(bed.work("a").exists(), "{waiting} {open}");
        if open {
            continue;
        }
        engine.undo(false);
        let (id, _) = asked(&rx);
        engine.answer(id, Answer::Yes);
        go.send(()).unwrap();
        done(&rx);
        assert!(!bed.work("a").exists());
    }
}
