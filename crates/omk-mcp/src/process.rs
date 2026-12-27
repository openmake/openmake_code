//! stdio 서버의 자식 프로세스.
//!
//! - 명령은 [`LocalServer`](crate::LocalServer), 환경은 저장소의 허용 목록 + 설정의 `environment` 뿐이다.
//! - 가둘 수 있으면([`Isolation::On`]) `sandbox-exec`(Linux 는 bwrap)로 감싼다. 설정이 푼 서버만 그냥 띄우고, 가두지 못하면 띄우지 않는다.
//! - fd: 띄우기 직전 이 프로세스의 fd 3 이상에 `FD_CLOEXEC` 를 건다(`omk-app-core` 의 `spawn` 과 같은 방식·같은 한계 — 표시를 건 뒤
//!   자식이 뜨기까지의 짧은 틈에 다른 스레드가 연 fd 는 막지 못한다).
//! - 끝내기: stdin 을 닫고 기다린다 → 남아 있으면 SIGTERM → 그룹째 SIGKILL. 직접 자식을 **거두기 전에** 그룹을 끝낸다 — 거두지 않은
//!   동안은 그 pid(= 그룹 번호)가 다시 쓰이지 않아 남의 프로세스를 끝낼 수 없다. 스스로 끝난 서버가 남긴 손자도 이때 끝난다.
//! - 자기 그룹을 새로 만든 손자(`setsid`)는 잡지 못한다. bwrap 으로 가둔 서버는 예외다 — bwrap 이 끝나면 커널이 안의 것을 모두 끝낸다. 대신
//!   SIGTERM 도 bwrap 만 받으므로 안의 서버는 stdin 이 닫힌 뒤의 기다림 안에 스스로 정리해야 한다. Windows 는 `taskkill /T` 라 부모를 잃은 손자를 잡지 못한다.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use omk_bridge_core::exec_env::build_exec_env;
use omk_bridge_core::platform::{Platform, path_list_separator};
use omk_bridge_core::proc::spawn_lock;
use omk_bridge_core::server_sandbox::ServerSandbox;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;

use crate::config::{LocalServer, ServerConfig, ServerKind};
use crate::error::McpError;
use crate::limits::{STDERR_KEPT, STDERR_SHOWN};

const PLATFORM: Platform = if cfg!(windows) {
    Platform::Win32
} else if cfg!(target_os = "macos") {
    Platform::Darwin
} else {
    Platform::Linux
};

/// 로컬 서버를 가두는 방법.
#[derive(Debug, Clone, Default)]
pub enum Isolation {
    /// 가둘 수단이 없는 OS 이거나 사용자가 샌드박스를 껐다.
    #[default]
    Off,
    On(ServerSandbox),
    /// 준비하지 못한 까닭 — 격리를 푼 서버만 뜬다.
    Broken(String),
}

/// 자식이 뜨는 자리 — 작업 폴더와 바탕 환경. 환경은 이 프로세스의 것에서 허용 목록만 고른다(다른 값을 넣을 길은 설정뿐이다).
#[derive(Clone)]
pub struct LaunchContext {
    cwd: PathBuf,
    env: BTreeMap<String, String>,
    isolation: Isolation,
}

impl std::fmt::Debug for LaunchContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaunchContext")
            .field("cwd", &self.cwd)
            .field("env", &self.env.keys())
            .finish()
    }
}

impl LaunchContext {
    /// `cwd` 는 절대 경로여야 한다.
    pub fn from_process(cwd: PathBuf) -> Result<LaunchContext, McpError> {
        let vars = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)));
        LaunchContext::new(cwd, vars)
    }

    pub(crate) fn new(
        cwd: PathBuf,
        vars: impl IntoIterator<Item = (String, String)>,
    ) -> Result<LaunchContext, McpError> {
        if !cwd.is_absolute() {
            return Err(McpError::Spawn(io::ErrorKind::InvalidInput));
        }
        let vars: Vec<(String, String)> = vars.into_iter().collect();
        let path = vars
            .iter()
            .find(|(k, _)| k == "PATH" || (cfg!(windows) && k.eq_ignore_ascii_case("PATH")))
            .map(|(_, v)| absolute_entries(v))
            .unwrap_or_default();
        Ok(LaunchContext {
            cwd,
            env: build_exec_env(vars, &path, PLATFORM, &[]),
            isolation: Isolation::Off,
        })
    }

    /// 가두는 방법을 정한다. 정하지 않으면 가두지 않는다.
    #[must_use]
    pub fn with_isolation(mut self, isolation: Isolation) -> LaunchContext {
        self.isolation = isolation;
        self
    }

    /// 이 서버를 가둬서 띄우는가. 원격 서버면 `None`.
    pub fn isolates(&self, server: &ServerConfig) -> Option<bool> {
        match server.kind() {
            ServerKind::Local(l) => Some(l.sandbox && !matches!(self.isolation, Isolation::Off)),
            ServerKind::Remote(_) => None,
        }
    }

    /// 가둬서 띄울 서버의 전용 폴더가 아직 없으면 그 자리 — 처음 가두는 서버임을 알리는 데 쓴다.
    pub fn new_data_dir(&self, server: &ServerConfig) -> Option<String> {
        match (&self.isolation, server.kind()) {
            (Isolation::On(s), ServerKind::Local(l)) if l.sandbox => {
                Some(s.data_dir(server.data_name())).filter(|d| !Path::new(d).exists())
            }
            _ => None,
        }
    }
}

/// `sandbox-exec`·bwrap 은 없는 실행 파일을 자기 종료 코드로만 알린다 — 미리 찾아 까닭을 바로 말한다. PATH 의 상대 경로는 보지 않는다.
fn find_program(program: &str, path: Option<&String>) -> Option<PathBuf> {
    let runs = |p: &Path| {
        let Ok(m) = p.metadata() else { return false };
        #[cfg(unix)]
        let marked = std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0;
        #[cfg(not(unix))]
        let marked = true;
        m.is_file() && marked
    };
    let program = Path::new(program);
    if program.is_absolute() {
        return runs(program).then(|| program.to_owned());
    }
    path?
        .split(path_list_separator(PLATFORM))
        .map(Path::new)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(program))
        .find(|p| runs(p))
}

/// 빈 항목과 상대 경로는 작업 폴더를 뜻한다 — 거기 놓인 파일이 `npx` 행세를 하지 못하게 뺀다.
fn absolute_entries(path: &str) -> String {
    let sep = path_list_separator(PLATFORM);
    path.split(sep)
        .filter(|p| std::path::Path::new(p).is_absolute())
        .collect::<Vec<_>>()
        .join(sep)
}

/// 자식의 표준 오류를 계속 읽어 끝부분만 들고 있는다 — 읽지 않으면 파이프가 차서 서버가 멈춘다.
pub(crate) struct StderrTail {
    kept: Arc<Mutex<Vec<u8>>>,
    reader: JoinHandle<()>,
}

/// 자식이 끝난 뒤 남은 출력을 기다리는 상한 — 그룹을 벗어난 손자가 파이프를 쥐고 있을 수 있다.
const STDERR_WAIT: Duration = Duration::from_millis(300);

impl StderrTail {
    fn new(mut from: impl AsyncRead + Unpin + Send + 'static) -> StderrTail {
        let kept = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&kept);
        let reader = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = from.read(&mut buf).await {
                let mut kept = sink.lock().unwrap_or_else(PoisonError::into_inner);
                kept.extend_from_slice(&buf[..n]);
                let over = kept.len().saturating_sub(STDERR_KEPT);
                kept.drain(..over);
            }
        });
        StderrTail { kept, reader }
    }

    /// 자식을 끝낸 뒤 부른다. `redact` 로 가린 다음 끝부분만 남긴다.
    pub(crate) async fn finish(mut self, redact: impl Fn(&str) -> String) -> String {
        let _ = tokio::time::timeout(STDERR_WAIT, &mut self.reader).await;
        let kept = std::mem::take(&mut *self.kept.lock().unwrap_or_else(PoisonError::into_inner));
        let mut text = String::from_utf8_lossy(&kept).into_owned();
        if kept.len() >= STDERR_KEPT {
            // 첫 줄은 앞이 잘렸을 수 있다 — 반쪽 비밀을 보이지 않는다.
            text = text
                .split_once('\n')
                .map_or_else(String::new, |(_, rest)| rest.to_owned());
        }
        let text = redact(&text);
        let text = text.trim();
        text[text.ceil_char_boundary(text.len().saturating_sub(STDERR_SHOWN))..].to_owned()
    }
}

impl Drop for StderrTail {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

pub(crate) struct ServerProcess {
    child: Child,
    /// 아직 거두지 않은 직접 자식의 pid = 그룹 번호.
    pid: Option<u32>,
}

pub(crate) fn spawn(
    name: &str,
    server: &LocalServer,
    ctx: &LaunchContext,
) -> Result<(ServerProcess, ChildStdin, ChildStdout, StderrTail), McpError> {
    let Some((program, args)) = server.command.split_first() else {
        return Err(McpError::Spawn(io::ErrorKind::InvalidInput));
    };
    let cwd = match server.cwd() {
        Some(cwd) => {
            if !std::path::Path::new(cwd).is_dir() {
                return Err(McpError::Cwd(cwd.to_owned()));
            }
            std::path::PathBuf::from(cwd)
        }
        None => ctx.cwd.clone(),
    };
    let mut env = ctx.env.clone();
    let mut cmd = match &ctx.isolation {
        Isolation::On(sandbox) if server.sandbox => {
            let cwd = cwd
                .to_str()
                .ok_or(McpError::Spawn(io::ErrorKind::InvalidInput))?;
            let confined = sandbox
                .confine(name, &server.allow_paths, cwd, server.only_confined)
                .map_err(McpError::Sandbox)?;
            env.extend(confined.env);
            env.extend(server.environment.clone());
            let program = find_program(program, env.get("PATH"))
                .ok_or(McpError::Spawn(io::ErrorKind::NotFound))?;
            let mut cmd = Command::new(confined.bin);
            cmd.args(confined.args).arg(program);
            cmd
        }
        Isolation::Broken(why) if server.sandbox => return Err(McpError::Sandbox(why.clone())),
        _ if server.only_confined => {
            return Err(McpError::Sandbox(
                "가두지 못하는 곳에서는 띄우지 않습니다".to_owned(),
            ));
        }
        _ => {
            env.extend(server.environment.clone());
            Command::new(program)
        }
    };
    cmd.args(args)
        .current_dir(&cwd)
        .env_clear()
        .envs(&env)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // 서버의 로그 — 토큰이 찍힐 수 있다. 붙지 못했을 때만 끝부분을 가려서 내준다([`StderrTail`]).
        .stderr(Stdio::piped());
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = {
        // 셸 명령과 같은 잠금 — 오래 사는 서버가 그 파이프를 물려받으면 끝난 명령이 끝나지 않은 것으로 보인다.
        let _held = spawn_lock();
        #[cfg(unix)]
        close_fds::set_fds_cloexec_threadsafe(3, &[]);
        cmd.spawn().map_err(|e| McpError::Spawn(e.kind()))?
    };
    let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let process = ServerProcess {
        pid: child.id(),
        child,
    };
    match pipes {
        (Some(i), Some(o), Some(e)) => Ok((process, i, o, StderrTail::new(e))),
        _ => Err(McpError::Spawn(io::ErrorKind::BrokenPipe)),
    }
}

/// 신호를 보낸 뒤 기다리는 상한.
const REAP_WAIT: Duration = Duration::from_secs(1);

#[cfg(unix)]
impl ServerProcess {
    /// 부르기 전에 stdin 을 닫는다.
    pub(crate) async fn shutdown(mut self, grace: Duration) {
        if !self.exited_within(grace).await {
            self.signal_group(rustix::process::Signal::TERM);
            self.exited_within(REAP_WAIT).await;
        }
        self.signal_group(rustix::process::Signal::KILL);
        if tokio::time::timeout(REAP_WAIT, self.child.wait())
            .await
            .is_ok()
        {
            self.pid = None;
        }
    }

    fn rustix_pid(&self) -> Option<rustix::process::Pid> {
        rustix::process::Pid::from_raw(i32::try_from(self.pid?).ok()?)
    }

    /// 직접 자식이 끝났는지 **거두지 않고** 본다.
    fn exited(&self) -> bool {
        use rustix::process::{WaitId, WaitIdOptions, waitid};
        let Some(pid) = self.rustix_pid() else {
            return true;
        };
        let look = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        !matches!(
            waitid(WaitId::Pid(pid), look),
            Ok(None) | Err(rustix::io::Errno::INTR)
        )
    }

    async fn exited_within(&self, limit: Duration) -> bool {
        const POLL: Duration = Duration::from_millis(20);
        let until = tokio::time::Instant::now() + limit;
        while !self.exited() {
            if tokio::time::Instant::now() >= until {
                return false;
            }
            tokio::time::sleep(POLL).await;
        }
        true
    }

    fn signal_group(&self, signal: rustix::process::Signal) {
        if let Some(pid) = self.rustix_pid() {
            let _ = rustix::process::kill_process_group(pid, signal);
        }
    }
}

#[cfg(windows)]
impl ServerProcess {
    pub(crate) async fn shutdown(mut self, grace: Duration) {
        if tokio::time::timeout(grace, self.child.wait()).await.is_ok() {
            self.pid = None;
            return;
        }
        self.kill_tree();
        if tokio::time::timeout(REAP_WAIT, self.child.wait())
            .await
            .is_ok()
        {
            self.pid = None;
        }
    }

    /// 자식 핸들을 쥐고 있는 동안 부른다 — pid 가 다시 쓰이지 않는다.
    fn kill_tree(&self) {
        let Some(pid) = self.pid else { return };
        let root = std::env::var("SystemRoot")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "C:\\Windows".to_owned());
        let bin = std::path::Path::new(&root)
            .join("System32")
            .join("taskkill.exe");
        let _ = std::process::Command::new(bin)
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .env_clear()
            .env("SystemRoot", &root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// `shutdown` 없이 버려져도 그룹째 끝낸다. 직접 자식은 이어서 `kill_on_drop` 이 끝내고 거둔다.
impl Drop for ServerProcess {
    fn drop(&mut self) {
        #[cfg(unix)]
        self.signal_group(rustix::process::Signal::KILL);
        #[cfg(windows)]
        self.kill_tree();
    }
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn path_keeps_absolute_entries_only() {
        assert_eq!(absolute_entries(":/usr/bin:.:bin::/bin:"), "/usr/bin:/bin");
    }

    #[test]
    fn cwd_must_be_absolute() {
        assert!(LaunchContext::from_process(PathBuf::from("x")).is_err());
    }

    /// 셸 명령과 서버는 같은 잠금으로 하나씩 뜬다. 나란히 뜨면 서버가 명령의 파이프를 물려받아, 끝난 명령이 서버가 끝날 때까지
    /// 끝나지 않은 것으로 보인다(드물어서 그 증상으로는 볼 수 없다).
    #[cfg(unix)]
    #[test]
    fn a_server_and_a_command_are_not_spawned_at_once() {
        use crate::config::McpConfig;
        use omk_bridge_core::proc::{ProcSpec, Stderr, Stdin, run};

        let runtime = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
        };
        let config = McpConfig::parse(
            r#"{"mcp":{"servers":{"s":{"type":"local","command":["/bin/sleep","60"]}}}}"#,
        )
        .unwrap();
        let ServerKind::Local(server) = config.servers()[0].kind() else {
            panic!("{config:?}")
        };
        let held = spawn_lock();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let up = tx.clone();
            s.spawn(move || {
                let rt = runtime();
                let _in = rt.enter();
                let ctx = LaunchContext::new("/".into(), []).unwrap();
                let server = spawn("s", server, &ctx).unwrap();
                up.send("서버").unwrap();
                drop(server);
            });
            s.spawn(move || {
                runtime().block_on(run(ProcSpec {
                    file: "/usr/bin/true".to_owned(),
                    args: Vec::new(),
                    cwd: None,
                    env: BTreeMap::new(),
                    timeout_ms: 10_000,
                    max_buffer: 1024,
                    stdin: Stdin::HeldOpen,
                    stderr: Stderr::Capture,
                    verbatim: false,
                }));
                tx.send("명령").unwrap();
            });
            let early = rx.recv_timeout(Duration::from_millis(500));
            drop(held);
            assert!(early.is_err(), "잠금을 쥔 동안 떴다: {early:?}");
        });
        assert_eq!(rx.iter().count(), 2);
    }
}
