//! 자식 프로세스 하나 — Node `execFile`·`execFileSync` 에 해당한다. 이 크레이트에서 프로세스를 띄우는 유일한 자리.
//!
//! 끝나는 조건은 Node 와 같다: 자식이 끝나고 **두 파이프가 모두 닫혀야** 끝난다(뒤에 남긴 프로세스가 stdout 을
//! 쥐고 있으면 그것을 기다린다). 시간 초과·출력 상한이면 자식을 끝내고(SIGKILL — Node 는 SIGTERM, 설계 D-31),
//! 파이프가 닫히기를 기다리지 않고 그때까지 읽은 것으로 답한다.
//! 프로세스 그룹(unix): 자식은 자기 그룹의 우두머리로 뜬다(`process_group(0)`, 그룹 번호 = 자식 pid). 코어가 끊을 때
//! 직접 자식을 아직 거두지 않았으면(`child.id()` 가 `Some`) 그 그룹 전체에 `/bin/kill` 로 SIGKILL 을 보낸다 — 손자도
//! 끝난다. 이미 거뒀으면(명령이 끝났고 뒤에 일부러 남긴 프로세스만 있다) 아무것도 끝내지 않는다(거둔 pid 는 다시 쓰일
//! 수 있다). TS 는 직접 자식만 끝낸다(설계 2026-11-15 D-2). Linux 의 bwrap 안은 다른 그룹이라 그 그룹도 함께 끝낸다([`inside_bwrap`]).
//! Windows: 프로세스 그룹이 없다 — 같은 때(직접 자식을 아직 거두지 않았을 때) `%SystemRoot%\System32\taskkill.exe /T /F /PID`
//! 로 자식과 그 자손 트리를 끝낸다(`unsafe`(Job Object)도 새 크레이트도 쓰지 않는다). 자식이 이미 끝나 부모를 잃은 손자는
//! 트리에서 찾지 못한다 — Unix 의 그룹 kill 과 달리 잡히지 않는다.
//! 기다리던 쪽이 [`run`] 을 도중에 버려도 같다 — 직접 자식을 거두기 전이면 그룹(트리)째 끝낸다.
//! 시간 초과 때 직접 자식이 이미 끝나 있었으면 그 종료 코드를 [`ProcEnd::TimedOut`] 에 싣는다 — `execFile` 은 그것을
//! 결과로 내고 `execFileSync` 는 실패로 던지므로, 판정(종료 코드를 무엇으로 볼지)은 부르는 자리가 한다.
//! 끝나기를 기다리지 않는 자식(개발 서버)은 [`LongChild`] 다 — 같은 그룹으로 뜨고 같은 길로 끝낸다.
//! tokio 런타임(시간 + I/O)이 켜져 있어야 한다.

use std::collections::{BTreeMap, VecDeque};
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, ReadBuf};
use tokio::task::JoinHandle;

use crate::console;

/// 자식의 stdin. Node `execFile` 은 쓰지 않는 파이프를 연 채로 두고(입력을 기다리는 명령은 시간 초과까지 멈춘다),
/// `execFileSync` 는 바로 닫는다.
pub enum Stdin {
    HeldOpen,
    Null,
}

pub enum Stderr {
    Capture,
    Null,
}

pub struct ProcSpec {
    pub file: String,
    pub args: Vec<String>,
    /// 없으면 이 프로세스의 cwd(Node 의 cwd 생략과 같다).
    pub cwd: Option<String>,
    /// 자식의 환경 전체 — 부모 환경은 넘기지 않는다. 실행 파일은 이 맵의 PATH 에서 찾는다.
    pub env: BTreeMap<String, String>,
    pub timeout_ms: u64,
    /// 스트림마다의 바이트 상한(D-32).
    pub max_buffer: usize,
    pub stdin: Stdin,
    pub stderr: Stderr,
    /// Node `windowsVerbatimArguments` — Windows 에서 인자를 따옴표·이스케이프 없이 공백으로만 이어 명령줄에 싣는다
    /// (`cmd.exe /d /s /c <명령>` 이 명령 글자를 그대로 받게). 다른 OS 에서는 뜻이 없다.
    pub verbatim: bool,
}

#[derive(Debug)]
pub enum ProcEnd {
    Exited(i32),
    /// 신호로 끝났거나 종료 상태를 알 수 없다.
    Signaled,
    /// 시간 초과. `exited` 는 그 전에 직접 자식이 종료 코드로 끝나 있었을 때 그 코드(뒤에 남긴 프로세스가 파이프를
    /// 쥐어 끝나지 못한 경우) — Node `execFile` 은 이때 그 코드를 낸다(실측: `sleep 3 & echo fg; exit 3` → 3).
    TimedOut {
        exited: Option<i32>,
    },
    Overflow,
    SpawnFailed(std::io::Error),
}

pub struct ProcOutput {
    pub stdout: String,
    /// stdout 의 바이트 그대로 — 글(`stdout`)은 UTF-8 이 아닌 바이트를 다른 글자로 바꾼다.
    pub stdout_bytes: Vec<u8>,
    pub stderr: String,
    /// stderr 의 바이트 그대로([`ProcOutput::stdout_bytes`] 와 같다).
    pub stderr_bytes: Vec<u8>,
    pub end: ProcEnd,
}

/// 신호를 보낸 뒤 직접 자식이 끝나기를 기다리는 상한 — 끝낼 수 없는 상태(막힌 볼륨의 D 상태)여도 답은 나간다.
const REAP_WAIT: Duration = Duration::from_secs(1);
/// 그룹째 끝낼 때 띄우는 것 — `unsafe`(`killpg`)도 새 크레이트도 쓰지 않는다. 인자 꼴 `-KILL -- -<pgid>` 는 macOS·Linux 같다.
#[cfg(not(windows))]
const KILL_BIN: &str = "/bin/kill";
const CHUNK: usize = 16 * 1024;

struct Pipe<R> {
    reader: Option<R>,
    buf: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Pipe<R> {
    fn new(reader: Option<R>) -> Pipe<R> {
        Pipe {
            reader,
            buf: Vec::new(),
        }
    }

    /// 지금 읽을 수 있는 것을 모두 읽는다. 상한을 넘으면 `true`.
    fn drain(&mut self, cx: &mut Context<'_>, max: usize) -> bool {
        let mut chunk = [0u8; CHUNK];
        while let Some(r) = self.reader.as_mut() {
            let mut rb = ReadBuf::new(&mut chunk);
            match Pin::new(r).poll_read(cx, &mut rb) {
                Poll::Pending => return false,
                Poll::Ready(Ok(())) if !rb.filled().is_empty() => {
                    self.buf.extend_from_slice(rb.filled());
                    if self.buf.len() > max {
                        return true;
                    }
                }
                // EOF 또는 읽기 오류 — 이 스트림은 닫힌 것으로 본다.
                Poll::Ready(_) => self.reader = None,
            }
        }
        false
    }

    fn bytes(mut self, max: usize) -> Vec<u8> {
        cut_at_char_boundary(&mut self.buf, max);
        self.buf
    }
}

/// 상한 이하에서 가장 긴 UTF-8 글자 경계까지 남긴다. 상한 자리가 글자 한가운데면 그 글자의 첫 바이트까지 물러난다
/// (UTF-8 글자는 4바이트 이하 — 3번까지만). 깨진 바이트 열이면 상한 그대로 자른다.
fn cut_at_char_boundary(buf: &mut Vec<u8>, max: usize) {
    if buf.len() <= max {
        return;
    }
    let is_cont = |b: u8| b & 0xC0 == 0x80;
    let mut end = max;
    while end > 0 && max - end < 3 && is_cont(buf[end]) {
        end -= 1;
    }
    if is_cont(buf[end]) {
        end = max;
    }
    buf.truncate(end);
}

enum Outcome {
    Done(std::io::Result<ExitStatus>),
    TimedOut(Option<i32>),
    Overflow,
}

fn exit_code(status: std::io::Result<ExitStatus>) -> Option<i32> {
    status.ok().and_then(|s| s.code())
}

fn exit_end(status: std::io::Result<ExitStatus>) -> ProcEnd {
    match exit_code(status) {
        Some(n) => ProcEnd::Exited(n),
        None => ProcEnd::Signaled,
    }
}

impl ProcEnd {
    /// `execFile` 콜백의 종료 코드 판정(TS `err ? (typeof err.code === 'number' ? err.code : 1) : 0`) — 끝난 코드,
    /// 끝난 뒤의 시간 초과면 그 코드, 그 밖(신호·시간 초과·상한 초과·띄우기 실패)은 1.
    pub fn exec_file_code(&self) -> i32 {
        match self {
            ProcEnd::Exited(n) | ProcEnd::TimedOut { exited: Some(n) } => *n,
            _ => 1,
        }
    }
}

/// "파이프 만들기 → 띄우기" 구간을 프로세스 전체에서 하나씩 지나게 한다. macOS 에는 `pipe2` 가 없어 표준 라이브러리가
/// `pipe()` 뒤에 따로 `FD_CLOEXEC` 를 건다 — 그 사이 다른 스레드가 띄운 자식이 이 파이프의 쓰는 쪽을 물려받으면 짧은
/// 명령이 끝나도 파이프가 그 자식이 끝날 때까지 닫히지 않는다(설계 2026-11-15 D-5, `tests/exec_spawn_race.rs`).
/// 이 크레이트에서 자식을 띄우는 모든 자리(`run`·`kill_group`·Chrome)와 MCP 서버(`omk-mcp`)가 이것을 거친다 — 잠금이 둘이면 서로를 막지
/// 못한다. `spawn()` 호출 동안만 쥔다.
/// 알려진 범위: `spawn` 이 막히면(막힌 볼륨의 cwd 등) 그동안 다른 띄우기도 모두 기다린다.
/// 소켓(`socket()` 뒤 `FD_CLOEXEC`)의 같은 창과 호스트(헬퍼·FFI) 기동 때 `hostname`(`omk-bridge-host`)은 다루지 않는다 —
/// `hostname` 은 이 잠금·[`SpawnHook`] 밖이라 앱 안에서는 앱의 비-CLOEXEC fd 를 잠깐 물려받지만, 시스템 바이너리(절대경로,
/// 환경 없음)가 곧 끝나므로 위험을 무시한다.
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// 자식을 직접 띄우는 자리가 `spawn()` 동안 쥔다 — 까닭은 `SPAWN_LOCK` 에.
pub fn spawn_lock() -> MutexGuard<'static, ()> {
    SPAWN_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 띄우기 직전 `std::process::Command` 를 고치는 훅(PR-3.2 D-241(r3)) — 앱 프로세스 안에서 띄울 때 앱이 연 비-CLOEXEC
/// fd 가 자식(샌드박스 명령·Chrome)에 넘어가지 않게 `omk-app-core` 가 단다. 비-CLOEXEC fd 는 프로세스 전체의 성질이라 전역 하나다.
/// 헬퍼와 터미널 CLI 는 달지 않는다.
pub type SpawnHook = Arc<dyn Fn(&mut std::process::Command) + Send + Sync>;

static SPAWN_HOOK: OnceLock<SpawnHook> = OnceLock::new();

/// 띄우기 훅을 단다 — 프로세스에서 한 번만. 이미 있으면 `false`(바꾸지 않는다).
pub fn set_spawn_hook(hook: SpawnHook) -> bool {
    SPAWN_HOOK.set(hook).is_ok()
}

pub(crate) fn spawn(cmd: &mut tokio::process::Command) -> std::io::Result<tokio::process::Child> {
    let _held = spawn_lock();
    // 호출부가 환경·stdio·그룹을 다 정한 뒤 — 훅이 그 위에 덧댄다.
    if let Some(hook) = SPAWN_HOOK.get() {
        hook(cmd.as_std_mut());
    }
    cmd.spawn()
}

/// 자기 그룹의 우두머리로 뜰 명령 — stdin 과 stderr 는 부르는 자리가 정한다.
fn command(
    file: &str,
    args: &[String],
    verbatim: bool,
    env: &BTreeMap<String, String>,
    cwd: Option<&str>,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(file);
    push_args(&mut cmd, args, verbatim);
    cmd.env_clear()
        .envs(env)
        .kill_on_drop(true)
        .stdout(Stdio::piped());
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    cmd
}

pub async fn run(spec: ProcSpec) -> ProcOutput {
    let cwd = spec.cwd.as_deref();
    let mut cmd = command(&spec.file, &spec.args, spec.verbatim, &spec.env, cwd);
    cmd.stdin(match spec.stdin {
        Stdin::HeldOpen => Stdio::piped(),
        Stdin::Null => Stdio::null(),
    })
    .stderr(match spec.stderr {
        Stderr::Capture => Stdio::piped(),
        Stderr::Null => Stdio::null(),
    });
    let mut child = match spawn(&mut cmd) {
        Ok(c) => c,
        Err(e) => {
            return ProcOutput {
                stdout: String::new(),
                stdout_bytes: Vec::new(),
                stderr: String::new(),
                stderr_bytes: Vec::new(),
                end: ProcEnd::SpawnFailed(e),
            };
        }
    };
    // `child` 뒤에 둔다 — 먼저 버려지므로 그때 직접 자식은 아직 거두지 않은 것이다.
    let mut group = GroupOnDrop(child.id());
    // 자식이 끝날 때까지 쥔다 — 쓰지 않는다.
    let held_stdin = child.stdin.take();
    let mut out = Pipe::new(child.stdout.take());
    let mut err = Pipe::new(child.stderr.take());
    let max = spec.max_buffer;
    let outcome = {
        let mut wait = pin!(child.wait());
        let mut timer = pin!(tokio::time::sleep(Duration::from_millis(spec.timeout_ms)));
        let mut status = None;
        poll_fn(|cx| {
            if out.drain(cx, max) || err.drain(cx, max) {
                return Poll::Ready(Outcome::Overflow);
            }
            if status.is_none()
                && let Poll::Ready(s) = wait.as_mut().poll(cx)
            {
                status = Some(s);
                group.0 = None;
            }
            if out.reader.is_none()
                && err.reader.is_none()
                && let Some(s) = status.take()
            {
                return Poll::Ready(Outcome::Done(s));
            }
            if timer.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Outcome::TimedOut(status.take().and_then(exit_code)));
            }
            Poll::Pending
        })
        .await
    };
    let end = match outcome {
        Outcome::Done(s) => exit_end(s),
        cut_short => {
            // tokio 는 `wait` 가 끝까지 poll 된 뒤 `id()` 를 `None` 으로 낸다 — `Some` 이면 아직 거두지 않아 pid(= 그룹 번호)가
            // 예약돼 있다(좀비 포함).
            if let Some(pgid) = child.id() {
                kill_group(pgid).await;
            }
            let _ = child.start_kill();
            let _ = tokio::time::timeout(REAP_WAIT, child.wait()).await;
            match cut_short {
                Outcome::TimedOut(exited) => ProcEnd::TimedOut { exited },
                _ => ProcEnd::Overflow,
            }
        }
    };
    group.0 = None;
    drop(held_stdin);
    let (stdout_bytes, stderr_bytes) = (out.bytes(max), err.bytes(max));
    ProcOutput {
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stdout_bytes,
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        stderr_bytes,
        end,
    }
}

/// 오래 도는 자식 하나 — [`ProcSpec`] 에서 시간·크기 상한을 뺀 것. stdin 은 닫혀 있다.
pub struct LongSpec {
    pub file: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    /// 자식의 환경 전체([`ProcSpec::env`] 와 같다).
    pub env: BTreeMap<String, String>,
    /// 출력에서 끝의 몇 바이트를 들고 있을지.
    pub tail_max: usize,
    /// [`ProcSpec::verbatim`] 과 같다.
    pub verbatim: bool,
}

/// 자식이 끝난 뒤 남은 출력을 읽기를 기다리는 상한 — 그룹을 벗어난 손자가 파이프를 쥐고 있을 수 있다.
const OUTPUT_WAIT: Duration = Duration::from_millis(300);
/// 앞이 잘린 첫 줄에서 뺄 바이트의 상한 — 키는 이보다 짧다.
const HALF_LINE_MAX: usize = 4 * 1024;
/// 끝내 달라고 한 뒤 그룹이 비었는지 보는 간격.
#[cfg(not(windows))]
const STOP_POLL: Duration = Duration::from_millis(50);

/// 띄우고 기다리지 않는 자식. 버리면 그룹(Windows 는 트리)째 끝난다 — 다만 스스로 세션을 바꾼 것(`setsid`)은 닿지 않고, Windows 와 bwrap
/// 안에서는 직접 자식이 먼저 끝난 뒤에 남은 것을 찾지 못한다.
pub struct LongChild {
    // 필드는 적힌 차례로 버려진다 — 그룹을 끝낼 때 직접 자식은 아직 거두지 않은 것이어야 한다.
    group: GroupOnDrop,
    child: tokio::process::Child,
    kept: Arc<Mutex<VecDeque<u8>>>,
    tail_max: usize,
    readers: Vec<JoinHandle<()>>,
    /// 종료 코드와 그것을 안 때.
    ended: Option<(i32, Instant)>,
}

impl LongChild {
    /// 띄운다. 출력은 지금 도는 런타임에서 계속 읽는다 — 읽지 않으면 파이프가 차서 자식이 멈춘다.
    pub fn start(spec: &LongSpec) -> std::io::Result<LongChild> {
        let cwd = spec.cwd.as_deref();
        let mut cmd = command(&spec.file, &spec.args, spec.verbatim, &spec.env, cwd);
        cmd.stdin(Stdio::null()).stderr(Stdio::piped());
        let mut child = spawn(&mut cmd)?;
        let group = GroupOnDrop(child.id());
        let kept = Arc::new(Mutex::new(VecDeque::new()));
        let out = child.stdout.take().map(|p| keep(p, &kept, spec.tail_max));
        let err = child.stderr.take().map(|p| keep(p, &kept, spec.tail_max));
        Ok(LongChild {
            group,
            child,
            kept,
            tail_max: spec.tail_max,
            readers: out.into_iter().chain(err).collect(),
            ended: None,
        })
    }

    /// 직접 자식의 pid — 끝난 것을 안 뒤에는 없다.
    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// 표준 출력과 오류를 온 차례로 — 끝의 `tail_max` 바이트. 앞을 잘랐으면 반쪽 줄은 뺀다: 키의 뒷부분만 남으면 부르는 쪽이 가리지 못한다.
    pub fn tail(&self) -> String {
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes: Vec<u8> = kept.iter().copied().collect();
        drop(kept);
        let from = if bytes.len() < self.tail_max {
            0
        } else {
            // 줄이 아주 길면 이만큼만 뺀다. 그 자리는 글자의 가운데(많아야 3바이트)일 수 있다.
            let edge = HALF_LINE_MAX.min(bytes.len() / 4);
            match bytes[..edge].iter().position(|b| *b == b'\n') {
                Some(end) => end + 1,
                None => {
                    let half = bytes[edge..].iter().take(3);
                    edge + half.take_while(|b| **b & 0xC0 == 0x80).count()
                }
            }
        };
        console::text(&bytes[from..])
    }

    /// 끝났으면 종료 코드(신호로 끝났으면 1). 끝나기 직전의 출력까지 읽은 뒤에 알린다 — 그래서 [`OUTPUT_WAIT`] 만큼 늦을 수 있다.
    /// 직접 자식(셸)만 끝났으면 뒤에 남긴 것(`npm run dev &`)도 이때 끝낸다 — 끝낼 손잡이가 없는 서버를 남기지 않는다.
    pub fn exited(&mut self) -> Option<i32> {
        if self.ended.is_none() {
            let status = self.child.try_wait().ok().flatten()?;
            self.ended = Some((status.code().unwrap_or(1), Instant::now()));
            // 거둔 pid 는 다시 쓰일 수 있지만, 그룹에 남은 것이 있으면 그 번호는 새 프로세스에 가지 않는다. 비었어도 거둔 바로 뒤라 번호가 한 바퀴
            // 돌 틈이 없다. Windows 에는 그룹이 없다 — 끝난 자식의 자손은 찾지 못한다.
            #[cfg(windows)]
            {
                self.group.0 = None;
            }
            drop(std::mem::replace(&mut self.group, GroupOnDrop(None)));
        }
        let (code, at) = self.ended?;
        let read = self.readers.iter().all(JoinHandle::is_finished);
        (read || at.elapsed() >= OUTPUT_WAIT).then_some(code)
    }

    /// 끝낸다 — SIGTERM, 그룹에 남은 것이 없거나 `grace` 가 지날 때까지 기다림, 그룹째 강제 종료. SIGTERM 이 안까지 닿지 않는 bwrap 과 그런
    /// 신호가 없는 Windows 는 바로 강제로 끝낸다. 도중에 버려도 [`LongChild`] 를 버릴 때 끝난다.
    pub async fn stop(&mut self, grace: Duration) {
        // 기다리는 동안 직접 자식을 거두지 않는다 — 거두면 그룹 번호가 풀려 마지막 강제 종료가 엉뚱한 곳에 갈 수 있다.
        if let Some(id) = self.child.id() {
            #[cfg(not(windows))]
            if !is_bwrap(id) {
                let _ = tokio::time::timeout(grace, ask_to_end(id)).await;
            }
            #[cfg(windows)]
            let _ = grace;
            kill_group(id).await;
            let _ = self.child.start_kill();
            if let Ok(Ok(status)) = tokio::time::timeout(REAP_WAIT, self.child.wait()).await {
                self.ended = Some((status.code().unwrap_or(1), Instant::now()));
            }
            self.group.0 = None;
        }
        let read = async {
            for r in &mut self.readers {
                if !r.is_finished() {
                    let _ = r.await;
                }
            }
        };
        let _ = tokio::time::timeout(OUTPUT_WAIT, read).await;
    }
}

impl Drop for LongChild {
    /// 그룹은 `group` 이, 직접 자식은 `child` 가 버려지며 끝낸다.
    fn drop(&mut self) {
        for r in &self.readers {
            r.abort();
        }
    }
}

/// `from` 을 끝까지 읽어 끝의 `max` 바이트만 `kept` 에 둔다.
fn keep(
    mut from: impl AsyncRead + Unpin + Send + 'static,
    kept: &Arc<Mutex<VecDeque<u8>>>,
    max: usize,
) -> JoinHandle<()> {
    let kept = Arc::clone(kept);
    tokio::spawn(async move {
        let mut chunk = [0u8; 4096];
        while let Ok(n @ 1..) = from.read(&mut chunk).await {
            let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
            kept.extend(&chunk[..n]);
            let over = kept.len().saturating_sub(max);
            kept.drain(..over);
        }
    })
}

/// 그룹에 SIGTERM 을 보내고 모두 끝나기를 기다린다.
#[cfg(not(windows))]
async fn ask_to_end(pgid: u32) {
    let mut cmd = std::process::Command::new(KILL_BIN);
    cmd.args(["-TERM", "--", &format!("-{pgid}")]).env_clear();
    let mut cmd = tokio::process::Command::from(quiet(cmd));
    if let Ok(mut k) = spawn(cmd.kill_on_drop(true)) {
        let _ = k.wait().await;
    }
    while living(pgid).await {
        tokio::time::sleep(STOP_POLL).await;
    }
}

/// 그룹에 도는 것이 있는가 — 거두지 않은 좀비는 끝난 것이다. 볼 수 없으면 있다고 본다.
#[cfg(not(windows))]
async fn living(pgid: u32) -> bool {
    let all = run(ProcSpec {
        file: "/bin/ps".to_owned(),
        args: ["-A", "-o", "pgid=,stat="].map(str::to_owned).to_vec(),
        cwd: None,
        env: BTreeMap::new(),
        timeout_ms: 1_000,
        max_buffer: 1024 * 1024,
        stdin: Stdin::Null,
        stderr: Stderr::Null,
        verbatim: false,
    })
    .await;
    let id = pgid.to_string();
    let runs = |l: &str| {
        let mut w = l.split_whitespace();
        w.next() == Some(&id) && w.next().is_some_and(|s| !s.starts_with('Z'))
    };
    !matches!(all.end, ProcEnd::Exited(0)) || all.stdout.lines().any(runs)
}

/// 기다리던 쪽이 [`run`] 을 도중에 버렸을 때(Ctrl+C·런타임 종료) 그룹째 끝낸다 — `kill_on_drop` 은 직접 자식만 끝내 손자가 남았다.
/// 직접 자식을 거뒀으면 `None` 으로 바꿔 둔다(거둔 pid 는 다시 쓰일 수 있다). 버리는 자리는 기다릴 수 없어 동기로 띄운다.
struct GroupOnDrop(Option<u32>);

impl Drop for GroupOnDrop {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            let mut cmd = kill_command(id);
            let child = {
                let _held = spawn_lock();
                if let Some(hook) = SPAWN_HOOK.get() {
                    hook(&mut cmd);
                }
                cmd.spawn()
            };
            if let Ok(mut k) = child {
                let _ = k.wait();
            }
        }
    }
}

#[cfg(windows)]
fn push_args(cmd: &mut tokio::process::Command, args: &[String], verbatim: bool) {
    if verbatim {
        for a in args {
            cmd.raw_arg(a);
        }
    } else {
        cmd.args(args);
    }
}

#[cfg(not(windows))]
fn push_args(cmd: &mut tokio::process::Command, args: &[String], _verbatim: bool) {
    cmd.args(args);
}

/// 그룹 `pgid` 전체에 SIGKILL 을 보내는 명령.
#[cfg(not(windows))]
fn kill_command(pgid: u32) -> std::process::Command {
    let mut cmd = std::process::Command::new(KILL_BIN);
    cmd.args(["-KILL", "--", &format!("-{pgid}")])
        .args(inside_bwrap(pgid).iter().map(|g| format!("-{g}")))
        .env_clear();
    quiet(cmd)
}

/// `pid` 가 bwrap 이면 안에서 도는 그룹 — `--new-session` 이 안의 셸을 새 세션·새 그룹으로 옮겨 바깥 그룹의 신호가 닿지 않는다. bwrap 만 끝내면
/// 셸은 따라 끝나지만 셸이 띄운 것(`npm test` 의 node)은 계속 돈다. 그 그룹 번호는 bwrap 의 자식 pid 다(pid 네임스페이스를 나누지 않는다).
#[cfg(target_os = "linux")]
fn inside_bwrap(pid: u32) -> Vec<u32> {
    if !is_bwrap(pid) {
        return Vec::new();
    }
    std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|p| p.parse().ok())
        .collect()
}
#[cfg(not(any(target_os = "linux", windows)))]
fn inside_bwrap(_: u32) -> Vec<u32> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn is_bwrap(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.trim_end() == "bwrap")
}
#[cfg(not(any(target_os = "linux", windows)))]
fn is_bwrap(_: u32) -> bool {
    false
}

/// 자식 `pid` 와 그 자손 트리를 강제로 끝내는 명령(`taskkill /T /F`). 환경은 `SystemRoot` 하나만 남긴다.
#[cfg(windows)]
fn kill_command(pid: u32) -> std::process::Command {
    let root = std::env::var("SystemRoot")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "C:\\Windows".to_owned());
    let bin = std::path::Path::new(&root)
        .join("System32")
        .join("taskkill.exe");
    let mut cmd = std::process::Command::new(bin);
    cmd.args(["/T", "/F", "/PID", &pid.to_string()])
        .env_clear()
        .env("SystemRoot", &root);
    quiet(cmd)
}

fn quiet(mut cmd: std::process::Command) -> std::process::Command {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

/// 자식을 그룹(Windows 는 트리)째 끝낸다. 띄우지 못하거나 실패해도 부르는 자리의 `start_kill` 이 이어진다.
async fn kill_group(id: u32) {
    let mut cmd = tokio::process::Command::from(kill_command(id));
    cmd.kill_on_drop(true);
    if let Ok(mut k) = spawn(&mut cmd) {
        let _ = tokio::time::timeout(REAP_WAIT, k.wait()).await;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    #[cfg(unix)]
    use std::collections::BTreeMap;
    #[cfg(unix)]
    use std::process::Stdio;
    #[cfg(unix)]
    use std::sync::Arc;

    use super::cut_at_char_boundary;
    #[cfg(unix)]
    use super::{ProcEnd, ProcSpec, Stderr, Stdin, run, set_spawn_hook, spawn, spawn_lock};

    #[cfg(unix)]
    const HOOK_CHILD: &str = "OMK_SPAWN_HOOK_CHILD";

    // Unix 전용 — `/usr/bin/env` 를 띄운다.
    #[cfg(unix)]
    /// T-C2(PR-3.2 D-241(r3)) — 띄우기 훅은 exec 경로(`run`, `env_clear` 뒤)와 Chrome 경로 모양(`spawn` 직접) 둘 다에 걸리고,
    /// 두 번째 설정은 거절된다. 전역 `OnceLock` 이라 자식 프로세스(이 테스트 바이너리 재실행)에서 본다.
    #[test]
    fn spawn_hook_applies() {
        if std::env::var_os(HOOK_CHILD).is_none() {
            let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
            cmd.args([
                "--exact",
                "proc::tests::spawn_hook_applies",
                "--test-threads=1",
            ])
            .env(HOOK_CHILD, "1")
            .stdout(std::process::Stdio::piped());
            // 나란히 도는 시험의 자식이 이 파이프를 물려받지 않게.
            let held = spawn_lock();
            let child = cmd.spawn();
            drop(held);
            let out = child.unwrap().wait_with_output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(out.status.success() && text.contains("1 passed"), "{text}");
            return;
        }
        assert!(set_spawn_hook(Arc::new(|cmd| {
            cmd.env("OMK_HOOK_SEEN", "1");
        })));
        assert!(!set_spawn_hook(Arc::new(|_| {})));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (exec, chrome) = rt.block_on(async {
            let exec = run(ProcSpec {
                file: "/usr/bin/env".to_owned(),
                args: Vec::new(),
                cwd: None,
                env: BTreeMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
                timeout_ms: 10_000,
                max_buffer: 1 << 20,
                stdin: Stdin::Null,
                stderr: Stderr::Null,
                verbatim: false,
            })
            .await;
            assert!(matches!(exec.end, ProcEnd::Exited(0)), "{:?}", exec.end);
            let mut cmd = tokio::process::Command::new("/usr/bin/env");
            cmd.kill_on_drop(true)
                .stdin(Stdio::null())
                .stdout(Stdio::piped());
            let chrome = spawn(&mut cmd).unwrap().wait_with_output().await.unwrap();
            (
                exec.stdout,
                String::from_utf8_lossy(&chrome.stdout).into_owned(),
            )
        });
        assert!(exec.lines().any(|l| l == "OMK_HOOK_SEEN=1"), "{exec}");
        assert!(chrome.lines().any(|l| l == "OMK_HOOK_SEEN=1"), "{chrome}");
    }

    #[test]
    fn cut_backs_off_to_char_start() {
        let cut = |s: &[u8], max| {
            let mut b = s.to_vec();
            cut_at_char_boundary(&mut b, max);
            b
        };
        assert_eq!(cut("가나".as_bytes(), 4), "가".as_bytes());
        assert_eq!(cut("가나".as_bytes(), 3), "가".as_bytes());
        assert_eq!(cut("가나".as_bytes(), 2), b"");
        assert_eq!(cut(b"abc", 2), b"ab");
        assert_eq!(cut(b"abc", 5), b"abc");
        // 깨진 열(이어지는 바이트만 이어짐) — 상한 그대로.
        assert_eq!(
            cut(&[b'a', 0x80, 0x80, 0x80, 0x80, 0x80], 5),
            [b'a', 0x80, 0x80, 0x80, 0x80]
        );
    }
}
