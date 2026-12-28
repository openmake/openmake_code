//! 명령 시험의 공통 부분 — 가짜 서버(REST 와 브리지 소켓을 한 포트에서, 실 TCP)와 CLI 실행기.
//!
//! 기본은 이 크레이트가 만든 실행 파일이다. `OMK_CLI_NODE=<Node 판 dist/index.js>` 를 주면 같은 시험을 Node 판에 돌린다 — 두 판의
//! 대조에 쓴다(README "Node 판과 대조").
#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

pub mod agent;
pub mod rsi;

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

pub const KEY: &str = "omk_live_SYNTHETIC_TEST_KEY";
const WAIT: Duration = Duration::from_secs(30);
const LIVE_MAX: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub struct Req {
    /// `GET /api/…?…`
    pub line: String,
    pub headers: HashMap<String, String>,
    pub body: Value,
}

/// hello 에 답하는 법.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hello {
    Ready,
    Conflict,
    Revoked,
    DeviceLimit,
}

#[derive(Default)]
struct State {
    replies: HashMap<String, VecDeque<(u16, Value)>>,
    reqs: Vec<Req>,
    hellos: Vec<(Value, Option<String>)>,
    results: Vec<Value>,
    sock: Option<mpsc::UnboundedSender<Message>>,
}

type Shared = Arc<(Mutex<State>, Condvar)>;

pub struct Server {
    port: u16,
    state: Shared,
}

/// 연결을 답 없이 끊는다.
pub const DROP: u16 = 0;

impl Server {
    pub fn start(hello: Hello) -> Server {
        let state: Shared = Arc::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let st = Arc::clone(&state);
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
                tx.send(l.local_addr().unwrap().port()).unwrap();
                while let Ok((tcp, _)) = l.accept().await {
                    tokio::spawn(accept(tcp, Arc::clone(&st), hello));
                }
            });
        });
        let s = Server {
            port: rx.recv().unwrap(),
            state,
        };
        s.on(
            "GET /api/local-bridge/status",
            200,
            json!({"enabled": true, "connected": false, "devices": []}),
        );
        s.on(
            "GET /api/agent-tasks/approvals/pending",
            200,
            json!({"pending": []}),
        );
        s
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// 그 요청의 답을 줄 세운다 — 마지막 답은 되풀이한다. 2xx 면 `body` 가 data, 아니면 오류 문구다.
    pub fn on(&self, line: &str, status: u16, body: Value) {
        let mut st = self.state.0.lock().unwrap();
        st.replies
            .entry(line.to_owned())
            .or_default()
            .push_back((status, body));
    }

    pub fn reset(&self, line: &str) {
        self.state.0.lock().unwrap().replies.remove(line);
    }

    /// 받은 요청 줄(폴링 — 상태·승인 대기 — 은 뺀다).
    pub fn lines(&self) -> Vec<String> {
        self.requests().into_iter().map(|r| r.line).collect()
    }

    pub fn requests(&self) -> Vec<Req> {
        let st = self.state.0.lock().unwrap();
        st.reqs
            .iter()
            .filter(|r| {
                r.line != "GET /api/local-bridge/status"
                    && r.line != "GET /api/agent-tasks/approvals/pending"
            })
            .cloned()
            .collect()
    }

    pub fn all_requests(&self) -> Vec<Req> {
        self.state.0.lock().unwrap().reqs.clone()
    }

    /// (hello 프레임, Authorization 헤더)
    pub fn hellos(&self) -> Vec<(Value, Option<String>)> {
        self.state.0.lock().unwrap().hellos.clone()
    }

    fn until<T>(&self, what: &str, f: impl Fn(&State) -> Option<T>) -> T {
        let end = Instant::now() + WAIT;
        let mut g = self.state.0.lock().unwrap();
        loop {
            if let Some(v) = f(&g) {
                return v;
            }
            let left = end.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "서버 시간 초과: {what}");
            g = self.state.1.wait_timeout(g, left).unwrap().0;
        }
    }

    pub fn wait_hello(&self) {
        self.until("hello", |s| s.sock.as_ref().map(|_| ()));
    }

    /// 기기에 셸 명령을 시킨다(결과를 기다리지 않는다).
    pub fn send_exec(&self, id: &str, command: &str) {
        let f = json!({"type": "bridge_exec", "reqId": id, "kind": "exec", "command": command, "taskId": "t1"});
        let sock = self.until("소켓", |s| s.sock.clone());
        sock.send(Message::text(f.to_string())).unwrap();
    }

    /// [`Server::send_exec`] 의 작업이 끝났다고 알리고, 기기가 처리하기를 기다린다.
    pub fn task_end(&self, id: &str) {
        let f = json!({"type": "bridge_exec", "reqId": id, "kind": "task_end", "taskId": "t1"});
        let sock = self.until("소켓", |s| s.sock.clone());
        sock.send(Message::text(f.to_string())).unwrap();
        assert_eq!(self.result(id)["ok"], true);
    }

    /// 기기에 셸 명령을 시키고 결과를 받는다.
    pub fn exec(&self, id: &str, command: &str) -> Value {
        self.send_exec(id, command);
        self.result(id)
    }

    /// 이미 온 결과 — 기다리지 않는다.
    pub fn arrived(&self, id: &str) -> Option<Value> {
        let g = self.state.0.lock().unwrap();
        let r = g.results.iter().find(|r| r["reqId"] == id)?;
        Some(r["result"].clone())
    }

    /// 시킨 명령의 결과를 기다린다.
    pub fn result(&self, id: &str) -> Value {
        self.until("exec 결과", |s| {
            s.results
                .iter()
                .find(|r| r["reqId"] == id)
                .map(|r| r["result"].clone())
        })
    }
}

fn notify(st: &Shared, f: impl FnOnce(&mut State)) {
    f(&mut st.0.lock().unwrap());
    st.1.notify_all();
}

async fn accept(tcp: TcpStream, st: Shared, hello: Hello) {
    let mut buf = [0u8; 4096];
    let n = tcp.peek(&mut buf).await.unwrap_or(0);
    if String::from_utf8_lossy(&buf[..n])
        .to_lowercase()
        .contains("upgrade: websocket")
    {
        socket(tcp, st, hello).await;
    } else {
        rest(tcp, st).await;
    }
}

async fn rest(mut tcp: TcpStream, st: Shared) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    let end = loop {
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        match tcp.read(&mut buf).await {
            Ok(n) if n > 0 => raw.extend_from_slice(&buf[..n]),
            _ => return,
        }
    };
    let head = String::from_utf8_lossy(&raw[..end]).into_owned();
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let line = first.trim_end_matches(" HTTP/1.1").trim_end().to_owned();
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.to_lowercase(), v.trim().to_owned()))
        .collect();
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while raw.len() < end + len {
        match tcp.read(&mut buf).await {
            Ok(n) if n > 0 => raw.extend_from_slice(&buf[..n]),
            _ => return,
        }
    }
    let body = serde_json::from_slice(&raw[end..]).unwrap_or(Value::Null);
    let mut reply = (404, json!("없는 경로"));
    notify(&st, |s| {
        if let Some(q) = s.replies.get_mut(&line) {
            reply = if q.len() > 1 {
                q.pop_front().unwrap()
            } else {
                q[0].clone()
            };
        }
        s.reqs.push(Req {
            line,
            headers,
            body,
        });
    });
    let (status, data) = reply;
    if status == DROP {
        return;
    }
    let meta = json!({"timestamp": "2026-01-01T00:00:00.000Z"});
    let body = if status < 300 {
        json!({"success": true, "data": data, "meta": meta})
    } else {
        // 객체를 주면 그것이 `error` 다(까닭 코드가 든 것).
        let error = match data {
            Value::Object(_) => data,
            said => json!({"code": "TEST", "message": said}),
        };
        json!({"success": false, "error": error, "meta": meta})
    }
    .to_string();
    let head = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = tcp.write_all(head.as_bytes()).await;
    let _ = tcp.write_all(body.as_bytes()).await;
    let _ = tcp.shutdown().await;
}

async fn socket(tcp: TcpStream, st: Shared, hello: Hello) {
    let auth = Arc::new(Mutex::new(None));
    let a = Arc::clone(&auth);
    // 크기를 줄일 수 없다 — tungstenite 콜백의 오류 형이다.
    #[allow(clippy::result_large_err)]
    let cb = move |req: &Request, res: Response| {
        *a.lock().unwrap() = req
            .headers()
            .get("authorization")
            .map(|v| v.to_str().unwrap_or("").to_owned());
        Ok(res)
    };
    let Ok(ws) = tokio_tungstenite::accept_hdr_async(tcp, cb).await else {
        return;
    };
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
    tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if sink.send(m).await.is_err() {
                return;
            }
        }
    });
    let close = |reason: &str| {
        Message::Close(Some(CloseFrame {
            code: CloseCode::Policy,
            reason: reason.to_owned().into(),
        }))
    };
    let error = |m: &str| Message::text(json!({"type": "error", "message": m}).to_string());
    while let Some(Ok(m)) = stream.next().await {
        let t = match m {
            Message::Text(t) => t,
            // 실제 서버처럼 닫기에 바로 답한다 — 그래야 끊는 쪽이 `종료` 를 본다.
            Message::Close(_) => {
                let _ = tx.send(Message::Close(None));
                continue;
            }
            _ => continue,
        };
        let f: Value = serde_json::from_str(t.as_str()).unwrap_or(Value::Null);
        if f["type"] == "bridge_result" {
            notify(&st, |s| s.results.push(f));
        } else if f["type"] == "bridge_hello" {
            let ready = json!({"type": "bridge_ready", "deviceId": f["deviceId"]});
            let who = auth.lock().unwrap().clone();
            let out = match hello {
                Hello::Ready => vec![Message::text(ready.to_string())],
                Hello::Conflict => vec![error("이미 연결돼 있습니다"), close("device_conflict")],
                Hello::Revoked => vec![close("api_key_revoked")],
                Hello::DeviceLimit => vec![
                    error("브리지 디바이스 상한(3대)을 초과했습니다"),
                    close("bridge_device_limit"),
                ],
            };
            for m in out {
                let _ = tx.send(m);
            }
            notify(&st, |s| {
                s.hellos.push((f, who));
                if hello == Hello::Ready {
                    s.sock = Some(tx.clone());
                }
            });
        }
    }
}

// ── CLI 실행 ───────────────────────────────────────────────────

#[derive(Debug, PartialEq, Eq)]
pub struct Run {
    pub out: String,
    pub err: String,
    pub code: Option<i32>,
}

/// 홈·작업 폴더 한 벌.
pub struct Pc {
    root: PathBuf,
    pub home: PathBuf,
    /// 현재 폴더로 쓸 작업 폴더(realpath).
    pub work: PathBuf,
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Node 판에 돌리는 중인가.
pub fn on_node() -> bool {
    std::env::var_os("OMK_CLI_NODE").is_some()
}

fn real(p: &Path) -> PathBuf {
    let s = p.canonicalize().unwrap().to_string_lossy().into_owned();
    PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
}

impl Pc {
    /// 로그인하지 않은 PC.
    pub fn new() -> Pc {
        static N: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "omk-cli-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::create_dir_all(root.join("작업 폴더")).unwrap();
        let root = real(&root);
        Pc {
            home: root.join("home"),
            work: root.join("작업 폴더"),
            root,
        }
    }

    /// 로그인한 PC — PC id 는 정해진 값이다.
    pub fn logged_in(url: &str) -> Pc {
        let pc = Pc::new();
        let dir = pc.home.join(".openmake");
        std::fs::create_dir_all(&dir).unwrap();
        // Node 판이 쓰는 모양 그대로.
        std::fs::write(
            dir.join("config.json"),
            format!("{{\n  \"serverUrl\": \"{url}\",\n  \"apiKey\": \"{KEY}\"\n}}"),
        )
        .unwrap();
        std::fs::write(dir.join("device-id"), HOST_ID).unwrap();
        pc
    }

    pub fn config(&self) -> String {
        std::fs::read_to_string(self.home.join(".openmake/config.json")).unwrap()
    }

    pub fn work_str(&self) -> String {
        self.work.to_string_lossy().into_owned()
    }

    /// 이 폴더의 기기 id.
    pub fn device(&self) -> String {
        omk_bridge_conn::device_id::root_device_id(HOST_ID, &self.work_str())
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut c = match std::env::var_os("OMK_CLI_NODE") {
            Some(js) => {
                let mut c = Command::new("node");
                c.arg(js);
                c
            }
            None => Command::new(BIN),
        };
        c.args(args);
        self.dress(c)
    }

    /// 표준 입출력이 터미널인 실행 — macOS 의 `script` 가 의사 터미널을 준다. 입력은 [`Live::enter`].
    #[cfg(target_os = "macos")]
    pub fn terminal(&self, args: &[&str]) -> Live {
        self.terminal_in(args, "TERM", "xterm-256color")
    }

    /// Linux 의 `script`(util-linux)는 명령을 글자 하나로 받는다.
    #[cfg(target_os = "linux")]
    pub fn terminal(&self, args: &[&str]) -> Live {
        let mut c = Command::new("script");
        c.args(["-q", "-e", "-c", &format!("'{BIN}' {}", args.join(" "))]);
        c.arg("/dev/null");
        let mut c = self.dress(c);
        c.env("TERM", "xterm-256color").stdin(Stdio::piped());
        Live::spawn(c)
    }

    /// 환경 변수 하나를 바꿔서.
    #[cfg(target_os = "macos")]
    pub fn terminal_in(&self, args: &[&str], key: &str, value: &str) -> Live {
        let mut c = Command::new("/usr/bin/script");
        c.args(["-q", "/dev/null", BIN]).args(args);
        let mut c = self.dress(c);
        c.env(key, value).stdin(Stdio::piped());
        Live::spawn(c)
    }

    /// 80×24 터미널에서 — 끝난 뒤 터미널 모드가 처음과 같으면 `TTY-SAME` 을 찍는다. 실행 파일의 pid 는 홈의 `pid` 에 있다.
    #[cfg(target_os = "macos")]
    pub fn full_terminal(&self, args: &[&str]) -> Live {
        self.full_terminal_in(args, "TERM", "xterm-256color")
    }

    #[cfg(target_os = "macos")]
    pub fn full_terminal_in(&self, args: &[&str], key: &str, value: &str) -> Live {
        const RUN: &str = r#"stty rows 24 cols 80; b=$(stty -g)
/bin/sh -c 'echo $$ > "$HOME/pid"; exec "$0" "$@"' "$0" "$@"; c=$?
[ "$b" = "$(stty -g)" ] && echo TTY-SAME; exit $c"#;
        let mut c = Command::new("/usr/bin/script");
        c.args(["-q", "/dev/null", "/bin/sh", "-c", RUN, BIN])
            .args(args);
        let mut c = self.dress(c);
        c.env(key, value).stdin(Stdio::piped());
        Live::spawn(c)
    }

    /// 이 PC 의 홈·작업 폴더로, 사용자의 설정 없이.
    pub fn dress(&self, mut c: Command) -> Command {
        c.current_dir(&self.work)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("TZ", "Asia/Seoul")
            .env("TERM", "xterm-256color")
            // 새 판 알림은 `update_notice.rs` 만 켠다 — 다른 시험의 요청 수가 달라지지 않게.
            .env("OMK_NO_UPDATE_NOTICE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for k in [
            "OMK_BRIDGE_AUTO_APPROVE",
            "OMK_BRIDGE_BROWSER",
            "OMK_BRIDGE_CHROME",
            "OMK_BRIDGE_SANDBOX",
            "OMK_INSECURE_HTTP",
            "NO_TUI",
        ] {
            c.env_remove(k);
        }
        c
    }

    pub fn run(&self, args: &[&str]) -> Run {
        finish(self.command(args).spawn().unwrap())
    }

    /// 표준 입력으로 줄을 하나씩 준다.
    pub fn run_with(&self, args: &[&str], input: &[&str]) -> Run {
        let mut child = self.command(args).stdin(Stdio::piped()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        for l in input {
            // Node 판은 묻기 전에 온 줄을 버린다 — 물을 때까지 조금 기다린다.
            if on_node() {
                std::thread::sleep(Duration::from_millis(700));
            }
            let _ = stdin.write_all(format!("{l}\n").as_bytes());
            let _ = stdin.flush();
        }
        drop(stdin);
        finish(child)
    }
}

pub const HOST_ID: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

fn finish(child: Child) -> Run {
    let o = child.wait_with_output().unwrap();
    Run {
        out: String::from_utf8(o.stdout).unwrap(),
        err: String::from_utf8(o.stderr).unwrap(),
        code: o.status.code(),
    }
}

const BIN: &str = env!("CARGO_BIN_EXE_openmake-code");

/// 상주하는 CLI — 표준 출력을 줄 단위로 읽는다.
pub struct Live {
    child: Child,
    lines: BufReader<std::process::ChildStdout>,
    pub seen: Vec<String>,
    /// 버려지면 [`limit`] 의 실이 끝난다.
    _limit: std::sync::mpsc::Sender<()>,
}

/// 멈춘 CLI 를 끝낸다 — 기다리는 글이 나오지 않거나 뜻밖의 것을 물으면 시험이 멈추지 않고 본 것을 보이며 떨어지게.
fn limit(pid: u32) -> std::sync::mpsc::Sender<()> {
    use std::sync::mpsc;
    let (alive, over) = mpsc::channel();
    std::thread::spawn(move || {
        if over.recv_timeout(LIVE_MAX) == Err(mpsc::RecvTimeoutError::Timeout) && cfg!(unix) {
            let _ = Command::new("/bin/kill")
                .args(["-9", &pid.to_string()])
                .status();
        }
    });
    alive
}

impl Live {
    pub fn spawn(mut c: Command) -> Live {
        let mut child = c.spawn().unwrap();
        Live {
            lines: BufReader::new(child.stdout.take().unwrap()),
            _limit: limit(child.id()),
            child,
            seen: Vec::new(),
        }
    }

    /// 그 글이 든 줄까지 읽는다.
    pub fn until(&mut self, text: &str) {
        loop {
            // Ctrl+C 를 받은 터미널은 밀린 출력을 버려, 글자 가운데서 끊길 수 있다.
            let mut l = Vec::new();
            let n = self.lines.read_until(b'\n', &mut l).unwrap();
            assert!(n > 0, "'{text}' 전에 끝났다: {:?}", self.seen);
            let l = String::from_utf8_lossy(&l);
            self.seen.push(l.trim_end_matches(['\r', '\n']).to_owned());
            if l.contains(text) {
                return;
            }
        }
    }

    /// 줄바꿈 없이 끝나는 글(질문·친 글자의 메아리)이 나올 때까지 읽는다. 읽은 것을 돌려준다.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn shown(&mut self, text: &str) -> String {
        let mut got = Vec::new();
        while !got.ends_with(text.as_bytes()) {
            let mut b = [0];
            let n = self.lines.read(&mut b).unwrap();
            assert!(n > 0, "'{text}' 전에 끝났다: {:?}", self.seen);
            got.push(b[0]);
        }
        String::from_utf8_lossy(&got).into_owned()
    }

    /// 터미널에서 글자를 친다.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn keys(&mut self, text: &str) {
        let stdin = self.child.stdin.as_mut().unwrap();
        stdin.write_all(text.as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    /// `question` 이 뜬 뒤에 한 줄을 친다 — 그 전에 친 글은 답이 아니다.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn answer(&mut self, question: &str, line: &str) {
        self.shown(question);
        self.keys(&format!("{line}\n"));
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    #[cfg(unix)]
    pub fn signal(&self, name: &str) {
        let ok = Command::new("/bin/kill")
            .args([&format!("-{name}"), &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(ok.success());
    }

    /// 끝나기를 기다린다 — 남은 출력과 함께.
    pub fn end(mut self) -> Run {
        let mut out: String = self.seen.iter().map(|l| format!("{l}\n")).collect();
        self.lines.read_to_string(&mut out).unwrap();
        let mut err = String::new();
        if let Some(mut e) = self.child.stderr.take() {
            e.read_to_string(&mut err).unwrap();
        }
        let code = self.child.wait().unwrap().code();
        Run { out, err, code }
    }

    pub fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ── 서버가 주는 값 ─────────────────────────────────────────────

/// 작업 한 건 — `over` 가 기본값을 덮는다.
pub fn task(id: &str, status: &str, over: Value) -> Value {
    let mut t = json!({
        "id": id, "status": status, "goal": "합성 목표", "progress": 0, "result": null, "error": null,
        "executor": "local", "device_id": null, "folder_rel": null, "created_at": null,
        "updated_at": null, "resumable": false, "isolation": null
    });
    for (k, v) in over.as_object().unwrap() {
        t[k] = v.clone();
    }
    t
}

pub fn detail(t: Value) -> Value {
    json!({"task": t, "steps": []})
}

pub fn ok(out: impl Into<String>) -> Run {
    Run {
        out: out.into(),
        err: String::new(),
        code: Some(0),
    }
}

pub fn failed(out: impl Into<String>, err: impl Into<String>) -> Run {
    Run {
        out: out.into(),
        err: err.into(),
        code: Some(1),
    }
}
