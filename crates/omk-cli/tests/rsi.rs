//! `agent` 가 서버의 자기개선(RSI) 경로와 주고받는 것 — 실행 파일을 띄워서. 모델과 RSI 를 함께 답하는 가짜 서버를 쓴다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::agent::{asks, listed, says};
use support::{KEY, Pc};

type Reply = (u16, &'static str, String);

#[derive(Debug, Clone)]
struct Seen {
    /// `POST /api/rsi/evidence`.
    line: String,
    head: String,
    body: Value,
}

#[derive(Default)]
struct State {
    model: VecDeque<Reply>,
    /// RSI 요청의 답 — 없으면 답하지 않고 붙들고 있는다.
    rsi: Option<Reply>,
    /// 모델이 답하기 전에 기다릴 파일.
    wait: Option<PathBuf>,
    seen: Vec<Seen>,
}

#[derive(Clone)]
struct Fake {
    url: String,
    state: Arc<Mutex<State>>,
}

fn request(s: &mut TcpStream) -> Option<Seen> {
    let mut buf = Vec::new();
    loop {
        let mut b = [0u8; 4096];
        let n = s.read(&mut b).ok()?;
        buf.extend_from_slice(&b[..n]);
        let text = String::from_utf8_lossy(&buf);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let len = head
                .to_lowercase()
                .lines()
                .find_map(|l| l.strip_prefix("content-length: ")?.parse().ok())
                .unwrap_or(0);
            if body.len() >= len {
                return Some(Seen {
                    line: head.lines().next()?.replace(" HTTP/1.1", ""),
                    head: head.to_lowercase(),
                    body: serde_json::from_str(body).unwrap_or_default(),
                });
            }
        }
        if n == 0 {
            return None;
        }
    }
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "시간 초과: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl Fake {
    fn new() -> Fake {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let fake = Fake {
            url: format!("http://{}", l.local_addr().unwrap()),
            state: Arc::default(),
        };
        let me = fake.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let me = me.clone();
                std::thread::spawn(move || me.answer(s));
            }
        });
        fake
    }

    fn answer(&self, mut s: TcpStream) {
        let Some(q) = request(&mut s) else { return };
        let line = q.line.clone();
        self.state.lock().unwrap().seen.push(q);
        let reply = if line == "GET /api/v1/models" {
            Some(listed(&[("m", "openmake")]))
        } else if line.contains("/api/rsi/") {
            self.state.lock().unwrap().rsi.clone()
        } else {
            let wait = self.state.lock().unwrap().wait.clone();
            if let Some(p) = wait {
                until("올리기", || p.exists());
            }
            self.state.lock().unwrap().model.pop_front()
        };
        let Some((status, kind, body)) = reply else {
            std::thread::sleep(Duration::from_secs(30));
            return;
        };
        let _ = write!(
            s,
            "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
    }

    fn set(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
    }

    fn rsi(&self) -> Vec<Seen> {
        let seen = self.state.lock().unwrap().seen.clone();
        seen.into_iter()
            .filter(|q| q.line.contains("/api/rsi/"))
            .collect()
    }
}

fn configure(pc: &Pc, v: &Value) {
    let p = pc.home.join(".openmake/agent.json");
    std::fs::write(&p, v.to_string()).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

/// 올릴 것을 모으는 폴더 — 있으면.
fn upload_dir(pc: &Pc) -> Option<PathBuf> {
    let all = std::fs::read_dir(pc.home.join(".openmake/evidence")).ok()?;
    all.flatten().map(|e| e.path()).find(|p| {
        p.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("upload-")
    })
}

fn lines(p: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(p).unwrap_or_default();
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn accepted() -> Reply {
    let v = json!({"accepted": 2, "dropped": 0});
    (202, "application/json", v.to_string())
}

/// 앞 실행에서 모은 것이 다음 실행의 뒤에서 한 묶음으로 올라간다.
#[test]
fn evidence_goes_up_behind_the_next_question() {
    let fake = Fake::new();
    let pc = Pc::logged_in(&fake.url);
    configure(
        &pc,
        &json!({"rsi": {"record_evidence": true, "upload_evidence": true}}),
    );
    fake.set(|s| {
        s.rsi = Some(accepted());
        s.model = [
            asks("read", json!({"path": "SECRET-FILE.rs"})),
            says("SECRET-ANSWER"),
        ]
        .into();
    });
    let r = pc.run(&["agent", "SECRET-QUESTION"]);
    assert_eq!((r.code, r.out.as_str()), (Some(0), "SECRET-ANSWER\n"));
    assert!(r.err.contains("서버에 올립니다"), "{}", r.err);
    // 아직 보낼 것이 없었다.
    assert!(fake.rsi().is_empty());
    let dir = upload_dir(&pc).unwrap();
    let waiting = lines(&dir.join("queue.jsonl"));
    assert_eq!(waiting.len(), 2);

    fake.set(|s| {
        s.wait = Some(dir.join("state.json"));
        s.model = [says("답")].into();
    });
    assert_eq!(pc.run(&["agent", "가"]).code, Some(0));
    let sent = fake.rsi();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].line, "POST /api/rsi/evidence");
    assert!(
        sent[0]
            .head
            .contains(&format!("x-api-key: {}", KEY.to_lowercase()))
    );
    assert_eq!(sent[0].body["client"], "omk-code");
    assert_eq!(sent[0].body["events"], Value::from(waiting));
    let text = sent[0].body.to_string();
    for never in ["SECRET", KEY, pc.home.to_str().unwrap()] {
        assert!(!text.contains(never), "{never}: {text}");
    }
}

/// 서버에 기능이 없거나 답이 없어도 본작업은 그대로고, 물러난 뒤에는 다시 묻지 않는다.
#[test]
fn a_server_without_it_changes_nothing() {
    for rsi in [None, Some((404, "text/html", "없음".to_owned()))] {
        let fake = Fake::new();
        let pc = Pc::logged_in(&fake.url);
        configure(
            &pc,
            &json!({"rsi": {"record_evidence": true, "upload_evidence": true}}),
        );
        fake.set(|s| s.model = [says("하나"), says("둘"), says("셋")].into());
        let first = pc.run(&["agent", "가"]);
        let state = upload_dir(&pc).unwrap().join("state.json");
        let answers = rsi.is_some();
        fake.set(|s| {
            s.wait = answers.then(|| state.clone());
            s.rsi = rsi;
        });
        let began = Instant::now();
        let second = pc.run(&["agent", "가"]);
        // 답 없는 올리기를 기다렸다면 10초가 넘는다.
        assert!(began.elapsed() < Duration::from_secs(8));
        assert_eq!((second.code, second.out.as_str()), (Some(0), "둘\n"));
        assert_eq!(second.err, first.err);
        if answers {
            assert_eq!(fake.rsi().len(), 1);
            assert_eq!(pc.run(&["agent", "가"]).err, first.err);
            assert_eq!(fake.rsi().len(), 1);
        }
        // 못 보낸 것은 남아 있다.
        let left = lines(&state.with_file_name("queue.jsonl"));
        assert_eq!(left.len(), if answers { 3 } else { 2 });
    }
}

/// 기록만 켜면 모으지도 보내지도 않는다.
#[test]
fn nothing_goes_up_unless_told() {
    let fake = Fake::new();
    let pc = Pc::logged_in(&fake.url);
    configure(&pc, &json!({"rsi": {"record_evidence": true}}));
    fake.set(|s| s.model = [says("하나"), says("둘")].into());
    for _ in 0..2 {
        assert_eq!(pc.run(&["agent", "가"]).code, Some(0));
    }
    assert!(fake.rsi().is_empty());
    assert!(upload_dir(&pc).is_none());
}
