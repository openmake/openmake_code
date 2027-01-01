//! RSI 시험의 가짜 서버 — 모델과 `/api/rsi/*` 를 한 포트에서 답한다. RSI 쪽은 정해 둔 답을 그대로 주거나([`State::rsi`]), 계약대로 스스로
//! 정해 답한다([`Contract`]).

use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use omk_bridge_core::js_regex;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::Pc;
use super::agent::listed;

#[path = "../../../omk-api/src/contract_tests/strict.rs"]
mod strict;

pub type Reply = (u16, &'static str, String);
/// 참이 될 때까지 모델이 답하지 않는다.
pub type Wait = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Debug, Clone)]
pub struct Seen {
    /// `POST /api/rsi/evidence`.
    pub line: String,
    pub head: String,
    pub body: Value,
}

#[derive(Default)]
pub struct State {
    /// 모델 목록 — id 와 내놓은 곳. 비면 `m` 하나다.
    pub models: Vec<(&'static str, &'static str)>,
    pub model: VecDeque<Reply>,
    /// RSI 요청의 답 — 없으면 답하지 않고 붙들고 있는다. 2xx 면 옛 서버다: 모으는지를 API 키로는 답하지 않는다(401).
    pub rsi: Option<Reply>,
    /// 지침 요청의 답 — 있으면 `rsi` 보다 먼저다.
    pub guidance: Option<Reply>,
    /// 있으면 RSI 요청은 모두 이것이 답한다.
    pub contract: Option<Contract>,
    /// RSI 요청의 답을 이만큼 늦춘다.
    pub late: Duration,
    /// 시각을 묻는 것에는 모델이 다 답한 조금 뒤에 답한다.
    pub clock_last: bool,
    /// 모델 목록의 답을 이만큼 늦춘다 — 질문을 돌리기 전의 준비가 길어진다.
    pub slow_start: Duration,
    pub wait: Option<Wait>,
    /// 모으는지 묻는 것에는 이것이 참일 때까지 답하지 않는다.
    pub gate: Option<Wait>,
    seen: Vec<Seen>,
    /// 모으는지 물은 것에 답을 다 보낸 수.
    told: usize,
}

#[derive(Clone)]
pub struct Fake {
    pub url: String,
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

pub fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "시간 초과: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 이 파일에 이 글이 있다.
pub fn written(p: PathBuf, text: &'static str) -> Wait {
    Arc::new(move || std::fs::read_to_string(&p).is_ok_and(|t| t.contains(text)))
}

impl Fake {
    pub fn new() -> Fake {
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
        // 받은 것을 본 쪽이 `wait` 를 바로 바꿀 수 있다 — 받은 때의 것을 따른다.
        let wait = {
            let mut s = self.state.lock().unwrap();
            s.seen.push(q.clone());
            s.wait.clone()
        };
        let mut tag = String::new();
        let reply = if line == "GET /api/v1/models" {
            let (slow, models) = {
                let s = self.state.lock().unwrap();
                (s.slow_start, s.models.clone())
            };
            std::thread::sleep(slow);
            Some(match models.is_empty() {
                true => listed(&[("m", "openmake")]),
                false => listed(&models),
            })
        } else if line == "GET /api/health" {
            if self.state.lock().unwrap().clock_last {
                until("모델의 답", || {
                    self.state.lock().unwrap().model.is_empty()
                });
                std::thread::sleep(Duration::from_millis(100));
            }
            let s = self.state.lock().unwrap();
            let now = s.contract.as_ref().map_or_else(unix_now, Contract::now);
            tag = format!("date: {}\r\n", http_date(now));
            Some((200, "application/json", "{}".to_owned()))
        } else if line.contains("/api/rsi/") {
            let late = self.state.lock().unwrap().late;
            std::thread::sleep(late);
            let gate = self.state.lock().unwrap().gate.clone();
            if let Some(open) = gate.filter(|_| line == COLLECTION) {
                until("모으는지 묻는 것의 답", || open());
            }
            let mut s = self.state.lock().unwrap();
            if let Some(c) = &mut s.contract {
                let Some(reply) = c.answer(&q) else { return };
                tag = format!("etag: \"{}\"\r\n", c.revision());
                Some(reply)
            } else {
                let guidance = s.guidance.clone();
                let old = |r: Reply| match line == COLLECTION && r.0 < 300 {
                    true => (401, "application/json", "{}".to_owned()),
                    false => r,
                };
                guidance
                    .filter(|_| line.contains("/guidance"))
                    .or(s.rsi.clone().map(old))
            }
        } else {
            if let Some(done) = wait {
                until("RSI 요청의 끝", || done());
            }
            self.state.lock().unwrap().model.pop_front()
        };
        let Some((status, kind, body)) = reply else {
            std::thread::sleep(Duration::from_secs(30));
            return;
        };
        let _ = write!(
            s,
            "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\n{tag}content-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        if line == COLLECTION {
            self.state.lock().unwrap().told += 1;
        }
    }

    pub fn set(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
    }

    /// 계약대로 답하는 서버를 바꾸거나 본다.
    pub fn contract<T>(&self, f: impl FnOnce(&mut Contract) -> T) -> T {
        f(self.state.lock().unwrap().contract.as_mut().unwrap())
    }

    pub fn seen(&self, path: &str) -> Vec<Seen> {
        let seen = self.state.lock().unwrap().seen.clone();
        seen.into_iter().filter(|q| q.line.contains(path)).collect()
    }

    pub fn rsi(&self) -> Vec<Seen> {
        self.seen("/api/rsi/")
    }

    /// 증거를 보내는 길로 온 것 — 옛 서버에 모으는지 묻는 것([`blank`])도 이 길이다.
    pub fn evidence(&self) -> Vec<Seen> {
        self.seen("POST /api/rsi/evidence")
    }

    /// 모으는지 물은 수.
    pub fn asked(&self) -> usize {
        self.seen(COLLECTION).len()
    }

    /// 모으는지 물은 것에 답을 다 보낸 수 — 받은 수([`Fake::asked`])와 달리, 묻는 쪽이 이제 읽을 수 있다.
    pub fn told(&self) -> usize {
        self.state.lock().unwrap().told
    }

    /// 모델에 보낸 시스템 프롬프트들.
    pub fn prompts(&self) -> Vec<String> {
        let all = self.seen("/chat/completions").into_iter();
        all.map(|q| {
            q.body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
    }
}

pub fn unix_now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

/// 이벤트의 때(초, UNIX).
fn at(e: &Value) -> i64 {
    let ts = OffsetDateTime::parse(e["ts"].as_str().unwrap(), &Rfc3339);
    ts.unwrap().unix_timestamp()
}

/// `Date` 머리말의 꼴(RFC 9110).
fn http_date(at: i64) -> String {
    let t = OffsetDateTime::from_unix_timestamp(at).unwrap();
    let (day, month) = (t.weekday().to_string(), t.month().to_string());
    let (h, m, s) = t.to_hms();
    let (day, month) = (&day[..3], &month[..3]);
    format!(
        "{day}, {:02} {month} {} {h:02}:{m:02}:{s:02} GMT",
        t.day(),
        t.year()
    )
}

/// 서버가 받은 것은 이 PC 의 기록 그대로다 — 때만 이르다. 두 시계가 같아도 1초부터이고, 느린 기계에서는 답을 기다린 만큼 더하다.
#[track_caller]
pub fn arrived(stored: &[Value], recorded: &[Value]) {
    let mut stored = stored.to_vec();
    assert_eq!(stored.len(), recorded.len());
    for (s, r) in stored.iter_mut().zip(recorded) {
        assert!((1..60).contains(&(at(r) - at(s))), "{s} {r}");
        s["ts"] = r["ts"].clone();
    }
    assert_eq!(stored, recorded);
}

/// 서버가 하는 대로 답하는 RSI — 요청과 답을 모두 `contracts/openapi.v1.json` 에 대 보고, 어긋난 것을 `wrong` 에 남긴다. 저장하고
/// 거르는 규칙은 서버의 코드를 따른다.
pub struct Contract {
    api: Value,
    /// 저장한 이벤트.
    pub ledger: Vec<Value>,
    /// 지금 주는 지침.
    pub items: Vec<Value>,
    pub kill_switch: bool,
    /// 서버가 RSI 를 켰는가 — 껐으면 아무것도 저장하지 않고, 수집 설정도 답에 적지 않는다.
    pub on: bool,
    /// 코딩 클라이언트에 지침을 주는가 — 껐어도 증거는 받는다.
    pub surface: bool,
    /// 이 사용자의 신호를 모으는가(수집을 켰고 고지를 보았다).
    pub collecting: bool,
    /// 고지를 본 때(초, UNIX) — 그 전에 시작한 일은 버린다.
    pub noticed_at: i64,
    /// 이 PC 의 시계가 서버보다 앞선 초.
    pub pc_ahead: i64,
    /// 다음 묶음의 앞에서 이만큼을 틀렸다고 버린다.
    pub drops: usize,
    /// 다음 묶음은 저장하고 답 없이 끊는다.
    pub hangs_up: bool,
    /// 지침 요청에 답한 상태들.
    pub guided: Vec<u16>,
    /// 증거 요청에 답한 (받은 수, 버린 수)들.
    pub took: Vec<(usize, usize)>,
    pub wrong: Vec<String>,
}

const COLLECTION: &str = "GET /api/rsi/collection";
const JSON: &str = "application~1json/schema";
const WEEK: u64 = 7 * 24 * 60 * 60;

/// 옛 서버에 이벤트 없이 지금 모으는지 묻는 것인가.
pub fn blank(q: &Seen) -> bool {
    q.body["events"] == json!([{}])
}

impl Contract {
    /// 서버의 시계.
    fn now(&self) -> i64 {
        unix_now() - self.pc_ahead
    }

    /// 서버가 보는, 그 일을 시작한 때(초, UNIX) — 앞선 때는 지금으로 자른다.
    fn began_at(&self, e: &Value) -> i64 {
        at(e).min(self.now()) - e["detail"]["seconds"].as_i64().unwrap_or(0)
    }

    pub fn new() -> Contract {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/openapi.v1.json"
        );
        Contract {
            api: serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap(),
            ledger: Vec::new(),
            items: Vec::new(),
            kill_switch: false,
            on: true,
            surface: true,
            collecting: true,
            noticed_at: 0,
            pc_ahead: 0,
            drops: 0,
            hangs_up: false,
            guided: Vec::new(),
            took: Vec::new(),
            wrong: Vec::new(),
        }
    }

    /// 내용이나 `kill_switch` 가 바뀌면 달라진다.
    pub fn revision(&self) -> String {
        let mut h = DefaultHasher::new();
        self.guidance()["items"].to_string().hash(&mut h);
        self.kill_switch.hash(&mut h);
        format!("{:032x}", h.finish())
    }

    fn guidance(&self) -> Value {
        let items = match self.kill_switch || !self.on || !self.surface {
            true => &[][..],
            false => &self.items,
        };
        json!({"kill_switch": self.kill_switch, "items": items})
    }

    fn check(&mut self, schema: &str, v: &Value, what: &str) {
        let strict = strict::Strict {
            api: &self.api,
            matches: |pattern, text| {
                let units: Vec<u16> = text.encode_utf16().collect();
                let re = js_regex::compile(pattern, false);
                re.unwrap().test_units(&units)
            },
            except: &[],
        };
        let found = self.api.pointer(schema);
        let done = found.ok_or("계약에 없다".to_owned());
        if let Err(why) = done.and_then(|s| strict.check(s, v, "")) {
            self.wrong.push(format!("{what}: {why}"));
        }
    }

    fn replied(&mut self, at: &str, status: u16, data: Value) -> Reply {
        let v = json!({"success": true, "data": data,
            "meta": {"timestamp": "2026-01-01T00:00:00.000Z"}});
        let schema = format!("{at}/responses/{status}/content/{JSON}");
        self.check(&schema, &v, "우리가 만든 답");
        (status, "application/json", v.to_string())
    }

    /// `None` 은 답 없이 끊는다는 뜻이다.
    fn answer(&mut self, q: &Seen) -> Option<Reply> {
        let (path, query) = q.line.split_once('?').unwrap_or((&q.line, ""));
        match path {
            "GET /api/rsi/guidance" => Some(self.guide(q, query)),
            COLLECTION => {
                const AT: &str = "/paths/~1api~1rsi~1collection/get";
                let collecting = self.on && self.collecting;
                // 이 사용자는 고지를 보았다 — 모으지 않으면 수집을 끈 것이다.
                let seen = OffsetDateTime::from_unix_timestamp(self.noticed_at).unwrap();
                let (h, m, s) = seen.to_hms();
                let seen = format!("{}T{h:02}:{m:02}:{s:02}Z", seen.date());
                let data = json!({"collecting": collecting, "active": self.on, "retention_days": 90,
                    "notice": {"version": 1, "seen_at": seen},
                    "notice_enabled": true, "current_notice_version": 1, "notice_due": false});
                Some(self.replied(AT, 200, data))
            }
            "POST /api/rsi/evidence" => self.take(q),
            _ => {
                self.wrong.push(format!("모르는 요청: {}", q.line));
                Some((404, "text/plain", String::new()))
            }
        }
    }

    fn guide(&mut self, q: &Seen, query: &str) -> Reply {
        const AT: &str = "/paths/~1api~1rsi~1guidance/get";
        let sent: Vec<(&str, &str)> = query.split('&').filter_map(|p| p.split_once('=')).collect();
        let params = self.api.pointer(&format!("{AT}/parameters")).unwrap();
        let params: Vec<Value> = params.as_array().unwrap().clone();
        let query = |p: &&Value| p["in"] == "query";
        for (k, v) in &sent {
            match params.iter().filter(query).position(|p| p["name"] == *k) {
                Some(i) => self.check(&format!("{AT}/parameters/{i}/schema"), &json!(v), k),
                None => self.wrong.push(format!("문서에 없는 질의 {k}")),
            }
        }
        for p in params.iter().filter(|p| p["required"] == true) {
            if !sent.iter().any(|(k, _)| p["name"] == *k) {
                self.wrong.push(format!("빠진 질의 {}", p["name"]));
            }
        }
        let known = q
            .head
            .lines()
            .find_map(|l| l.strip_prefix("if-none-match: "));
        if known == Some(&format!("\"{}\"", self.revision())) {
            self.guided.push(304);
            return (304, "text/plain", String::new());
        }
        self.guided.push(200);
        let mut data = self.guidance();
        data["revision"] = self.revision().into();
        self.replied(AT, 200, data)
    }

    fn take(&mut self, q: &Seen) -> Option<Reply> {
        const AT: &str = "/paths/~1api~1rsi~1evidence/post";
        self.check(
            &format!("{AT}/requestBody/content/{JSON}"),
            &q.body,
            "증거 묶음",
        );
        let mut events = q.body["events"].as_array().cloned().unwrap_or_default();
        let sent = events.len();
        if !self.on || !self.collecting {
            events.clear();
        }
        events.drain(..std::mem::take(&mut self.drops).min(events.len()));
        for e in &events {
            // 서버는 보낸 쪽의 이름과 버전을 더해 재고, 넘으면 내용을 통째로 버린다.
            let mut kept = e["detail"].clone();
            for k in ["client", "client_version"] {
                kept[k] = q.body[k].clone();
            }
            if kept.to_string().len() > 2048 {
                self.wrong.push(format!("detail 이 너무 크다: {e}"));
            }
            // 서버는 틀린 것을 조용히 버린다. 없어도 받지만, 그러면 고지 전에 시작한 일을 가리지 못한다.
            if !e["detail"]["seconds"].as_u64().is_some_and(|s| s <= WEEK) {
                self.wrong
                    .push(format!("seconds 가 없거나 범위 밖이다: {e}"));
            }
        }
        events.retain(|e| self.began_at(e) >= self.noticed_at);
        let accepted = events.len();
        for e in events {
            // 응답을 못 받은 클라이언트는 같은 것을 다시 보낸다.
            if !self.ledger.iter().any(|kept| kept["id"] == e["id"]) {
                self.ledger.push(e);
            }
        }
        if std::mem::take(&mut self.hangs_up) {
            return None;
        }
        let dropped = sent - accepted;
        self.took.push((accepted, dropped));
        let mut data = json!({"accepted": accepted, "dropped": dropped});
        if self.on {
            data["collecting"] = self.collecting.into();
        }
        Some(self.replied(AT, 202, data))
    }
}

pub fn configure(pc: &Pc, v: &Value) {
    let p = pc.home.join(".openmake/agent.json");
    std::fs::write(&p, v.to_string()).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

/// 올릴 것을 모으는 폴더들 — 계정마다 하나다.
fn upload_dirs(home: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(home.join(".openmake/evidence"));
    let all = all.into_iter().flatten().flatten().map(|e| e.path());
    all.filter(|p| {
        let name = p.file_name().unwrap().to_str().unwrap();
        name.starts_with("send-")
    })
    .collect()
}

/// 올릴 것을 모으는 폴더 — 있으면.
pub fn upload_dir(home: &Path) -> Option<PathBuf> {
    upload_dirs(home).into_iter().next()
}

/// 올리는 창이 없다 — 올리는 쪽은 묻기부터 끝까지 이 잠금을 쥔다(남이 쥐고 있지 않으면).
pub fn idle(home: &Path) -> bool {
    let free = |d: &PathBuf| {
        let f = std::fs::File::open(d.join("send.lock"));
        f.is_ok_and(|f| f.try_lock().is_ok())
    };
    upload_dirs(home).iter().all(free)
}

/// 올리는 쪽이 이 뒤의 질문에서 모으는지 묻고 할 일을 마쳤다. [`Fake::set`] 의 밖에서 만든다.
pub fn settled(pc: &Pc, fake: &Fake) -> Wait {
    let (home, fake, before) = (pc.home.clone(), fake.clone(), fake.asked());
    Arc::new(move || fake.asked() > before && idle(&home))
}

/// 올리는 쪽이 서버의 답을 적었다 — 파일에 이 글이 있다.
pub fn heard(pc: &Pc, text: &'static str) -> Wait {
    let home = pc.home.clone();
    Arc::new(move || {
        let state = upload_dir(&home).map(|d| d.join("state.json"));
        state.is_some_and(|p| std::fs::read_to_string(p).is_ok_and(|t| t.contains(text)))
    })
}

pub fn lines(p: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(p).unwrap_or_default();
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// 이 PC 에 쌓은 증거 모두 — 도는 사이에 날짜(UTC)가 바뀌면 파일이 둘이다.
pub fn recorded(pc: &Pc) -> Vec<Value> {
    let files = std::fs::read_dir(pc.home.join(".openmake/evidence")).unwrap();
    let mut files: Vec<PathBuf> = files.flatten().map(|e| e.path()).collect();
    files.retain(|p| p.extension().is_some_and(|x| x == "jsonl"));
    files.sort();
    files.iter().flat_map(|p| lines(p)).collect()
}
