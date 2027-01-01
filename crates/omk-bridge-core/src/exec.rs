//! exec 3단 방어(차단 → 확인 → 샌드박스)와 일괄 승인 — TS `core.ts` 의 `confirmExec`·`case 'exec'`·`prepare`·
//! `clearAutoApprove`·`autoApprovedCount`.
//!
//! - 차단 목록은 확인 없이 즉시 거부한다(가드레일 — 보안 경계 아님).
//! - 나머지는 실행 전 사용자 확인(비우회). 'all' 은 그 작업 동안만 유효하고 `task_end`·해제 때 회수한다. 서버는 켤 수 없다.
//!   exec 샌드박스가 꺼져 있으면(`ExecHost::sandbox_enabled` 거짓) 'all' 은 이번 명령만 허용이다(`platform::bulk_approval_allowed`).
//! - macOS 는 sandbox-exec 로, Linux 는 (쓸 수 있으면) bwrap 으로 감싼다. macOS 에서 프로파일을 준비하지 못했으면 실행을 거부한다
//!   (fail-closed). 가두지 못하면 확인 창이 그렇게 알린다([`ConfirmRequest::confined`]).
//! - 가둔 명령의 도구 캐시는 연결 폴더마다 따로다(`exec_cache`).
//!
//! 코어는 프로세스 환경을 읽지 않는다 — 호스트가 [`ExecHost`] 로 한 번 준다(D-33).

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::sync::{Arc, OnceLock};
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;

use crate::closed::Closed;
use crate::console;
use crate::constants::{
    CLOSED_UNKNOWN_ERROR, EXEC_CACHE_DIR_ENV, ExecStop, MAX_BUFFER, SANDBOX_BIN, exec_stop_notice,
};
use crate::denylist::match_denylist;
use crate::exec_cache;
use crate::exec_env::build_exec_env;
use crate::exec_path::{env_get, resolve_exec_path, unsandboxed_exec_path};
use crate::git_trust::{GitPaths, detect_git_top, git_config_reads, protected_git_dirs};
#[cfg(unix)]
use crate::linux_sandbox::{self, Bwrap, LinuxSandboxSpec, Looked};
use crate::msg::{BridgeMsg, BridgeResult};
use crate::node_error;
use crate::pending_exec::{Gone, Ticket};
use crate::platform::{Platform, bulk_approval_allowed, quoted_for_cmd, shell_invocation};
use crate::proc::{self, LongChild, LongSpec, ProcEnd, ProcSpec, Stderr, Stdin};
use crate::request_guard::{abandoned, expired, wall_clock_ms};
#[cfg(unix)]
use crate::sandbox::linux_sandbox_requested;
use crate::sandbox::{ReadInputs, mise_env_dirs, sandbox_profiles};
use crate::sandbox_profile::ReadScope;
use crate::timed_fs::FsGate;
use crate::tool_env::{ToolEnv, ToolSandbox};
use crate::tool_gate::{ToolCommand, confirm_text, upload_confirm_text};
use crate::turn::Turn;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmAnswer {
    Yes,
    /// 이번 한 번, 네트워크 없이 — 다른 화면에서 명령을 허락하면 온다. 명령에만 있는 답이라 다른 물음에 오면 거절한다.
    YesOffline,
    All,
    No,
    /// 답이 아니다 — 묻던 요청이 사라져([`ConfirmRequest::gone`]) 묻는 쪽이 물음을 거뒀다. 실행하지 않고 만료와 같은 값으로 답한다.
    Withdrawn,
}

/// 확인 창이 묻는 것(제목 문구용). 명령의 글은 서버가 정할 수 있어 그것으로 구분하면 셸 명령이 업로드 안내로 보이게 꾸밀 수 있다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConfirmKind {
    /// 셸 명령
    #[default]
    Exec,
    /// 샌드박스 없이 띄우는 개발 도구
    Tool,
    /// 폴더 파일을 웹사이트에 올리기 — 일괄 승인 대상이 아니라 작업 없이 묻는다.
    Upload,
}

/// 확인 창에 보일 것 — 명령 글자 그대로, 작업, 유효 실행 폴더(어느 폴더에서 도는지 투명하게).
pub struct ConfirmRequest {
    pub command: String,
    pub task_id: Option<String>,
    pub base: String,
    pub kind: ConfirmKind,
    /// 허용한 것이 가두어진 채 도는가 — 거짓이면 이 사용자 권한 그대로 돌아 로그인 토큰·대화 기록·SSH 키도 읽을 수 있다. 업로드는 띄우는
    /// 것이 없어 언제나 참이다.
    pub confined: bool,
    /// 끝나기를 기다리지 않고 계속 도는 명령인가([`crate::core::BridgeCore::start_long`]). "모두 허용"을 듣지 않고, 그렇게 답해도 이번 것만 허용한다.
    pub long: bool,
    /// 답을 받은 코어가 실행할지 정하면 닫힌다(값은 오지 않는다). 정하기 전에 [`ExecAbandonedFn`] 을 부르므로, 이때까지 다음 질문을 미루면
    /// 실행하지 않았다는 안내가 그 질문보다 먼저 보인다. 기다리지 않아도 된다.
    pub settled: oneshot::Receiver<()>,
    /// 묻는 동안 작업이 끝나거나 연결이 끊기는지. 그 뒤에는 허용해도 실행하지 않는다.
    pub gone: Gone,
}

/// 사용자 확인(비우회 관문)의 호스트 구현. 시간 제한이 없다(사용자가 답할 때까지 기다린다 — TS 와 같다). 그동안 만료되거나
/// 취소된(작업이 끝났거나 연결이 끊긴) 요청은 허용해도 실행하지 않는다(`run_exec`).
/// 돌려준 future 가 panic 하거나 취소되면 거부로 본다.
pub type ConfirmFn = Box<
    dyn Fn(ConfirmRequest) -> Pin<Box<dyn Future<Output = ConfirmAnswer> + Send>> + Send + Sync,
>;

/// 사용자가 허용했는데 만료·취소로 실행하지 않았다(TS `onExecAbandoned`). 받는 글은 서버로 보내는 응답의 `error` 와 같고, 응답을 보내기 바로
/// 앞에 요청마다 많아야 한 번 부른다. 묻지 않고 지나간 요청과 거부에는 부르지 않는다. 기다리지 않아야 한다.
pub type ExecAbandonedFn = Box<dyn Fn(&str) + Send + Sync>;

/// 확인 관문을 지난 결과.
enum Gate {
    Refused,
    Withdrawn,
    /// 묻지 않고 지나갔다(일괄 승인·자동 승인).
    Unasked,
    /// 사용자가 허용했다 — 이 값을 버리면 [`ConfirmRequest::settled`] 가 닫힌다. 둘째는 네트워크 없이 도는가.
    Allowed(oneshot::Sender<()>, bool),
}

/// exec·worktree 를 처리하는 호스트가 주는 것.
pub struct ExecHost {
    pub confirm: ConfirmFn,
    /// 호스트 프로세스 환경 사본 — 자식에는 허용 목록만 간다(exec_env).
    pub env: Vec<(String, String)>,
    /// `os.homedir()` 에 해당.
    pub home: String,
    pub platform: Platform,
    /// 호스트가 `sandbox::sandbox_enabled(platform, OMK_BRIDGE_SANDBOX)` 로 채운다.
    pub sandbox_enabled: bool,
    pub sandbox_profile_dir: String,
    /// 개발·테스트 훅 — 호스트가 `auto_approve_from_env(OMK_BRIDGE_AUTO_APPROVE) || 자기 옵션` 으로 채운다.
    pub auto_approve_all: bool,
    /// 일괄 승인 집합이 바뀔 때(메뉴 표시용). 자물쇠 밖에서 부른다 — 안에서 `auto_approved_count()` 를 불러도 된다.
    pub on_auto_approve_change: Option<Box<dyn Fn() + Send + Sync>>,
    /// exec·worktree git 1회 시간 제한 — 기본 `EXEC_TIMEOUT_MS`(TS 는 둘 다 이 상수). 테스트가 줄인다.
    pub exec_timeout_ms: u64,
}

/// `OMK_BRIDGE_AUTO_APPROVE` 해석 — 정확히 `"1"` 일 때만.
pub fn auto_approve_from_env(v: Option<&str>) -> bool {
    v == Some("1")
}

/// 확인에서 거절된 응답의 `error` — 이 글자와 같은가로 거절을 가린다.
pub const REJECTED: &str = "사용자가 명령 실행을 거부했습니다";
const UPLOAD_REJECTED: &str = "사용자가 파일 업로드를 거부했습니다";
/// `command` 가 JS 거짓 값이면 차단 검사·확인 창 앞에서 이 문구로 거절한다(TS `EXEC_NO_COMMAND_ERROR` 와 같은 글자).
const NO_COMMAND: &str = "실행할 명령이 없습니다";
/// 네트워크를 끊을 수 없을 때(Linux·Windows, 샌드박스를 끈 macOS, 준비하지 못한 프로파일, 명령이 아닌 물음) — 네트워크를 켠 채로는 돌리지 않는다.
const OFFLINE_UNAVAILABLE: &str =
    "네트워크를 끊고 실행할 수 없어 실행하지 않았습니다. 이 PC 의 화면에서 허락해야 합니다.";
/// 네트워크 없이 돌아 실패한 명령의 stderr 끝에 붙인다 — 모델이 같은 것을 되풀이하지 않게.
const OFFLINE_NOTICE: &str = "[다른 화면에서 허락해 네트워크 없이 실행했습니다 — 네트워크가 필요한 명령이면 되풀이하지 말고, 이 PC 의 화면에서 허락해야 한다고 사용자에게 알리세요]";
pub(crate) const FAIL_CLOSED: &str = "exec 샌드박스 프로파일을 준비하지 못해 실행을 거부했습니다(폴더 재연결 필요). 비격리 실행이 필요하면 OMK_BRIDGE_SANDBOX=0 으로 실행하세요.";
const EXIT_REFUSED: i32 = 126;
/// 계속 도는 명령의 출력에서 들고 있을 끝부분(bytes).
const LONG_TAIL_MAX: usize = 256 * 1024;

/// 이 폴더의 전용 캐시 자리 — 모으는 폴더를 만들어 푼다(샌드박스가 있는 OS 만). FS 를 보므로 관문 안에서 부른다.
fn cache_dir(home: &str, moved: Option<&str>, root: &str) -> String {
    #[cfg(unix)]
    return exec_cache::locate(home, moved, root);
    #[cfg(not(unix))]
    exec_cache::dir(&exec_cache::base(home, moved), root)
}

/// 자물쇠가 오염돼도 안쪽 값을 그대로 쓴다 — 집합은 한 줄 연산만 하므로 깨진 상태가 남지 않는다.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn refused(error: impl Into<String>) -> BridgeResult {
    BridgeResult {
        exit_code: Some(EXIT_REFUSED),
        ..BridgeResult::failure(error)
    }
}

/// 코어 하나의 exec 상태.
pub(crate) struct ExecState {
    pub(crate) host: ExecHost,
    auto_tasks: Mutex<HashSet<String>>,
    /// 첫 exec 가 자물쇠를 쥔 채 계산한다 — 동시에 온 요청은 기다렸다가 같은 값을 쓴다(탐지를 두 번 돌리지 않는다).
    path_cache: tokio::sync::Mutex<Option<String>>,
    /// exec 프로파일 **텍스트** — 파일로 쓰지 않고 `sandbox-exec -p` 로 넘긴다(리뷰 F1: 파일은 샌드박스 안 자식이 덮어쓸 수 있었다).
    profile: Mutex<Option<String>>,
    /// 확인 없이 뜨는 자식(worktree git·tsc·py_compile·pytest 탐지)용 도구 프로파일 텍스트 — exec 프로파일 + 네트워크 차단(D-1).
    tool_profile: Mutex<Option<String>>,
    /// 네트워크 없이 도는 명령의 프로파일 텍스트 — exec 프로파일 + 네트워크 차단.
    offline_profile: Mutex<Option<String>>,
    /// 다른 화면이 시킨 차례가 도는가 — 코어가 얹을 때 자기 칸으로 바꾼다.
    pub(crate) turn: Turn,
    /// 도구 프로파일이 홈에서 읽기를 여는 범위 — 프로파일을 만들 때 쓴 값(진단 실행 전 훑기, 설계 2026-11-16 D-22).
    tool_scope: Mutex<Option<ReadScope>>,
    /// 연결 때 믿기로 한 git 디렉터리(`git_trust`) — 없으면 git 없음(쓰기 허용 줄 없음, worktree 거절).
    git: Mutex<Option<GitPaths>>,
    /// 금지 줄·파일 kind 가드를 걸 git 디렉터리 — 믿는 git 과 연결 폴더의 `.git`(디렉터리, 또는 폴더 안을 가리키는 gitfile·
    /// 심링크의 대상)(리뷰 F2·N2).
    protect: Mutex<Vec<GitPaths>>,
    /// 파일 도구가 다루지 않는 자리 — 연결할 때 정한다. 정하지 못했으면 까닭이고, 파일을 다루지 않는다.
    closed: Mutex<Option<Result<Closed, String>>>,
    /// 준비가 시간을 넘겼다 — 다음 명령이나 파일 요청 앞에서 준비를 다시 한다.
    late: AtomicBool,
    kept: KeptSandbox,
    /// 다시 살피는 것은 한 번에 하나다.
    again: tokio::sync::Mutex<()>,
}

/// Linux 의 샌드박스로 정한 것 — 소켓이 끊겨 저절로 다시 붙거나 같은 폴더의 코어를 새로 만들어도(`/clear`) 기준과 거절을
/// 잇는다.
#[derive(Clone, Default)]
pub struct KeptSandbox {
    #[cfg(unix)]
    of: Arc<Kept>,
}

#[cfg(unix)]
struct Kept {
    /// 처음 쓴 코어의 연결 폴더.
    root: OnceLock<String>,
    /// 이 연결의 전용 도구 캐시 — 가두지 못하는 PC 면 없다.
    cache: Mutex<Option<Cache>>,
    /// 이 PC 에서 쓸 수 있는 bwrap — 연결할 때 안다. 가둘 수 있는 PC 인데 뜨지 않으면 까닭이고, 명령을 거절한다.
    bwrap: Mutex<Result<Option<Bwrap>, String>>,
    /// `bwrap` 이 정해졌다. 가두지 못하는 PC 는 정하지 않고 연결할 때마다 본다.
    settled: AtomicBool,
    /// 시간이 모자라 알지 못했다 — 다음 명령 앞에서 다시 본다.
    late: AtomicBool,
    /// 그때 이미 본 것. 다시 볼 때 이것을 기준으로 쓴다.
    first: Mutex<Option<Bwrap>>,
    /// 명령을 돌린 적이 있다 — 그 뒤의 늦음은 정한 것으로 친다.
    ran: AtomicBool,
}

#[cfg(unix)]
impl Default for Kept {
    fn default() -> Kept {
        Kept {
            root: OnceLock::new(),
            cache: Mutex::new(None),
            bwrap: Mutex::new(Ok(None)),
            settled: AtomicBool::new(false),
            late: AtomicBool::new(false),
            first: Mutex::new(None),
            ran: AtomicBool::new(false),
        }
    }
}

#[cfg(unix)]
#[derive(Clone)]
struct Cache {
    dir: String,
    /// 이번 연결에서 오래된 것을 치웠다(또는 치우는 중이다).
    pruned: bool,
}

impl ExecState {
    pub(crate) fn new(host: ExecHost) -> ExecState {
        ExecState {
            host,
            auto_tasks: Mutex::new(HashSet::new()),
            path_cache: tokio::sync::Mutex::new(None),
            profile: Mutex::new(None),
            tool_profile: Mutex::new(None),
            offline_profile: Mutex::new(None),
            turn: Turn::default(),
            tool_scope: Mutex::new(None),
            git: Mutex::new(None),
            protect: Mutex::new(Vec::new()),
            closed: Mutex::new(None),
            late: AtomicBool::new(false),
            kept: KeptSandbox::default(),
            again: tokio::sync::Mutex::new(()),
        }
    }

    /// 앞 코어가 정한 것을 잇는다. 연결 폴더가 다르면 잇지 않는다.
    pub(crate) fn keep(&mut self, kept: KeptSandbox, root: &str) {
        #[cfg(unix)]
        if kept.of.root.get_or_init(|| root.to_owned()) != root {
            return;
        }
        let _ = root;
        self.kept = kept;
    }

    /// 시간이 모자라 알지 못한 것이 있으면 다시 본다 — 명령마다 앞에서 부른다. 누가 보고 있으면 기다렸다가 그 결과를 쓴다.
    pub(crate) async fn look_again(&self, root: &str, gate: &FsGate) {
        if !self.unsure() {
            return;
        }
        let Ok(_one) = self.again.try_lock() else {
            drop(self.again.lock().await);
            return;
        };
        if self.unsure() {
            self.prepare(root, gate).await;
        }
    }

    fn unsure(&self) -> bool {
        #[cfg(unix)]
        if self.kept.of.late.load(Ordering::SeqCst) {
            return true;
        }
        self.late.load(Ordering::SeqCst)
    }

    fn changed(&self) {
        if let Some(hook) = &self.host.on_auto_approve_change {
            hook();
        }
    }

    pub(crate) fn count(&self) -> usize {
        lock(&self.auto_tasks).len()
    }

    /// 전부 회수 — 집합이 비어 있어도 알린다(TS 그대로).
    pub(crate) fn clear(&self) {
        lock(&self.auto_tasks).clear();
        self.changed();
    }

    /// `task_end` — 그 작업의 일괄 승인을 회수한다. 승인하지 않은 작업이면 알리지 않는다.
    pub(crate) fn revoke(&self, task_id: &str) {
        let removed = lock(&self.auto_tasks).remove(task_id);
        if removed {
            self.changed();
        }
    }

    /// 연결 때 — PATH 캐시를 비우고, git 디렉터리를 판정하고(샌드박스가 꺼져도 — worktree 대조·파일 kind 가드),
    /// 지킬 git 디렉터리를 정하고, 프로파일 텍스트 두 개(exec·도구)를 만든다(파일로 쓰지 않는다). 실패·시간 초과는 프로파일
    /// 없음(exec·도구가 fail-closed). 호스트의 `sandbox_profile_dir` 은 더 쓰지 않는다.
    pub(crate) async fn prepare(&self, root: &str, gate: &FsGate) {
        *self.path_cache.lock().await = None;
        let h = &self.host;
        let found = detect_git_top(root, &h.env, h.platform, h.sandbox_enabled, gate).await;
        let (git, top) = match found {
            Some((g, t)) => (Some(g), t),
            None => (None, None),
        };
        *lock(&self.git) = git.clone();
        let sandbox = h.sandbox_enabled;
        // 도구 프로파일 홈 읽기 입력(설계 2026-11-16 D-18·D-19·§8 M2) — git 설정 탐지는 믿는 git 이 있을 때만.
        let git_config = match (&git, sandbox) {
            (Some(_), true) => git_config_reads(root, &h.env, h.platform, &h.home).await,
            _ => Vec::new(),
        };
        let inputs = ReadInputs {
            top,
            env_dirs: mise_env_dirs(&h.env),
            git_config,
        };
        let (root, home) = (root.to_owned(), h.home.clone());
        // 가둘 수 있는 PC 만 전용 캐시를 쓴다.
        #[cfg(unix)]
        let wanted = sandbox || linux_sandbox_requested(h.platform, &h.env);
        #[cfg(not(unix))]
        let wanted = sandbox;
        let moved = env_get(&h.env, EXEC_CACHE_DIR_ENV).map(str::to_owned);
        #[cfg(unix)]
        let (at, real_home) = (root.clone(), h.home.clone());
        let build = move || {
            let protect = protected_git_dirs(git.as_ref(), &root);
            let closed = Closed::find(&home, &root);
            let cache = wanted.then(|| cache_dir(&home, moved.as_deref(), &root));
            let built = cache.as_deref().filter(|_| sandbox).and_then(|cache| {
                sandbox_profiles(&root, git.as_ref(), &protect, &home, &inputs, cache)
            });
            Ok((protect, built, cache, closed))
        };
        let built = gate.run("샌드박스 준비", build).await;
        let unprepared = built.is_err();
        let (protect, built, cache, closed) =
            built.unwrap_or_else(|e| (Vec::new(), None, None, Err(e)));
        #[cfg(unix)]
        if !self.kept.of.settled.load(Ordering::SeqCst) {
            let kept = &self.kept.of;
            let first = lock(&kept.first).take();
            let looked = match first {
                _ if sandbox || !wanted => Looked {
                    found: None,
                    works: Ok(false),
                },
                Some(first) => first.again().await,
                None => {
                    let home = crate::realpath::native(&real_home).unwrap_or(real_home);
                    let spec = cache.clone().map(|cache| LinuxSandboxSpec {
                        root: at,
                        protect: protect.clone(),
                        home: home.clone(),
                        cache,
                    });
                    linux_sandbox::find(&home, spec).await
                }
            };
            let late =
                matches!(&looked.works, Err(r) if r.late) && !kept.ran.load(Ordering::SeqCst);
            let settled = !late && !matches!(looked.works, Ok(false));
            let bwrap = match looked.works {
                Ok(works) => Ok(looked.found.filter(|_| works)),
                Err(r) => {
                    *lock(&kept.first) = looked.found.filter(|_| late);
                    Err(r.why)
                }
            };
            *lock(&kept.cache) = match &bwrap {
                Ok(Some(b)) => Some(b.cache().to_owned()),
                _ => cache.filter(|_| sandbox),
            }
            .map(|dir| Cache { dir, pruned: false });
            *lock(&kept.bwrap) = bwrap;
            kept.late.store(late, Ordering::SeqCst);
            kept.settled.store(settled, Ordering::SeqCst);
        }
        #[cfg(not(unix))]
        let _ = cache;
        *lock(&self.protect) = protect;
        *lock(&self.closed) = Some(closed);
        *lock(&self.profile) = built.as_ref().map(|b| b.exec.clone());
        *lock(&self.tool_profile) = built.as_ref().map(|b| b.tool.clone());
        *lock(&self.offline_profile) = built.as_ref().map(|b| b.offline.clone());
        *lock(&self.tool_scope) = built.map(|b| b.scope);
        self.late.store(unprepared, Ordering::SeqCst);
    }

    /// 연결 때 믿기로 한 git 디렉터리.
    pub(crate) fn git_paths(&self) -> Option<GitPaths> {
        lock(&self.git).clone()
    }

    /// 연결 때 만든 exec 프로파일 텍스트.
    pub(crate) fn exec_profile(&self) -> Option<String> {
        lock(&self.profile).clone()
    }

    /// 금지 줄·파일 kind 가드를 거는 git 디렉터리들(믿는 git 과 연결 폴더의 `.git` 쪽).
    pub(crate) fn protect_paths(&self) -> Vec<GitPaths> {
        lock(&self.protect).clone()
    }

    /// 파일 도구가 다루지 않는 자리 — 준비 전이면 지금 보고 정한다. 정하지 못했으면 명령처럼 거절한다. 준비가 늦었으면 git 가드까지 갖추도록 준비를
    /// 다시 한다.
    pub(crate) async fn closed(&self, root: &str, gate: &FsGate) -> Result<Closed, String> {
        if self.late.load(Ordering::SeqCst) {
            self.look_again(root, gate).await;
        }
        let ready = lock(&self.closed).clone();
        let found = match ready {
            Some(r) => r,
            None => {
                let (home, root) = (self.host.home.clone(), root.to_owned());
                gate.run("닫힌 자리 확인", move || Closed::find(&home, &root))
                    .await
            }
        };
        found.map_err(|e| format!("{CLOSED_UNKNOWN_ERROR}{e}"))
    }

    /// 도구 프로파일의 읽기 범위 — 샌드박스가 켜지고 프로파일이 있을 때만(진단이 닿지 않는 의존을 거른다, 설계 D-22).
    pub(crate) fn tool_reach(&self) -> Option<ReadScope> {
        if !self.host.sandbox_enabled {
            return None;
        }
        lock(&self.tool_scope).clone()
    }

    /// 확인 없이 뜨는 자식을 감쌀 도구 프로파일 — 꺼짐, 프로파일, 켜졌는데 없음(fail-closed).
    pub(crate) fn tool_sandbox(&self) -> ToolSandbox {
        match lock(&self.tool_profile).clone() {
            _ if !self.host.sandbox_enabled => ToolSandbox::Off,
            Some(p) => ToolSandbox::Profile(p),
            None => ToolSandbox::Missing,
        }
    }

    /// 허용한 것이 가두어진 채 도는가.
    fn confines(&self, kind: ConfirmKind) -> bool {
        if kind == ConfirmKind::Upload || self.host.sandbox_enabled {
            return true;
        }
        #[cfg(unix)]
        let bwrap = matches!(*lock(&self.kept.of.bwrap), Ok(Some(_)));
        #[cfg(not(unix))]
        let bwrap = false;
        kind == ConfirmKind::Exec && bwrap
    }

    /// 셸 명령을 가두는가. 켜졌는데 프로파일이 없으면 `None`(명령은 fail-closed 로 거절된다).
    pub(crate) fn confines_commands(&self) -> Option<bool> {
        if self.host.sandbox_enabled && self.exec_profile().is_none() {
            return None;
        }
        Some(self.confines(ConfirmKind::Exec))
    }

    /// 명령을 거절하는 까닭 — 가둘 수 있는 PC 인데 이 폴더에서만 샌드박스가 뜨지 않거나, 지킬 git 자리가 연결한 뒤 바뀌었다.
    pub(crate) fn blocked(&self) -> Option<String> {
        #[cfg(unix)]
        {
            let mut bwrap = lock(&self.kept.of.bwrap);
            // 한 번 바뀌었으면 되돌아와도 다시 연결할 때까지 거절한다.
            if let Some(why) = bwrap.as_ref().ok().and_then(|b| b.as_ref()?.changed()) {
                *bwrap = Err(why);
            }
            bwrap.as_ref().err().cloned()
        }
        #[cfg(not(unix))]
        None
    }

    /// 사용자에게 알릴 것 — 명령을 거절하고 있으면 그 까닭, 다 지키지 못하는 것이 있으면 그 글. 새로 살피지는 않는다.
    pub(crate) fn notice(&self) -> Option<String> {
        let missed = match &*lock(&self.closed) {
            Some(Ok(c)) => c.missed().map(str::to_owned),
            _ => None,
        };
        #[cfg(unix)]
        let first = match &*lock(&self.kept.of.bwrap) {
            Err(why) => return Some(why.clone()),
            Ok(b) => b.as_ref().and_then(|b| b.notice()),
        };
        #[cfg(not(unix))]
        let first: Option<&str> = None;
        match (first, missed) {
            (Some(a), Some(b)) => Some(format!("{a} {b}")),
            (a, b) => b.or(a.map(str::to_owned)),
        }
    }

    /// 이 PC 에서 exec 를 bwrap 으로 가두는가(Linux, 연결 뒤에 안다).
    pub(crate) fn uses_bwrap(&self) -> bool {
        !self.host.sandbox_enabled && self.confines(ConfirmKind::Exec)
    }

    /// 전용 캐시를 갖추고 도구를 그리로 보낼 환경변수를 낸다. 이번 연결의 첫 exec 이면 오래된 것을 뒤에서 치운다. 못 갖춰도 명령은 돈다 —
    /// 그 캐시를 쓰는 도구만 실패한다.
    #[cfg(unix)]
    async fn ready_cache(&self) -> Vec<(String, String)> {
        let Some((dir, prune)) = lock(&self.kept.of.cache).as_mut().map(|c| {
            let first = !std::mem::replace(&mut c.pruned, true);
            (c.dir.clone(), first)
        }) else {
            return Vec::new();
        };
        let env = exec_cache::env(&dir);
        let home = self.host.home.clone();
        let made = {
            let dir = dir.clone();
            tokio::task::spawn_blocking(move || exec_cache::ready(&home, &dir))
        };
        let _ = made.await;
        if prune {
            let now = i64::try_from(wall_clock_ms()).unwrap_or(i64::MAX);
            drop(tokio::task::spawn_blocking(move || {
                exec_cache::prune(&dir, now)
            }));
        }
        env
    }
    #[cfg(not(unix))]
    #[allow(clippy::unused_async)]
    async fn ready_cache(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    /// 띄울 파일과 인자를 이 PC 의 bwrap 으로 감싼다 — 없으면 그대로. 감쌀 것을 준비하지 못하면 실패다(가두지 않고 띄우지 않는다).
    #[cfg(unix)]
    fn in_bwrap(
        &self,
        base: &str,
        file: String,
        args: Vec<String>,
    ) -> Result<(String, Vec<String>), String> {
        let Some(b) = lock(&self.kept.of.bwrap).clone()? else {
            return Ok((file, args));
        };
        let mut all = b.args(base).map_err(|e| match e.raw_os_error() {
            Some(_) => node_error::format(&e, "mkdir", None),
            None => e.to_string(),
        })?;
        all.push(file);
        all.extend(args);
        Ok((b.bin, all))
    }
    #[cfg(not(unix))]
    #[allow(clippy::unnecessary_wraps, clippy::unused_self)]
    fn in_bwrap(
        &self,
        _base: &str,
        file: String,
        args: Vec<String>,
    ) -> Result<(String, Vec<String>), String> {
        Ok((file, args))
    }

    async fn confirm(
        &self,
        command: &str,
        task_id: Option<&str>,
        base: &str,
        ticket: &Ticket,
        kind: ConfirmKind,
        long: bool,
    ) -> Gate {
        if self.host.auto_approve_all {
            return Gate::Unasked;
        }
        // 다른 화면이 시킨 차례에서는 듣지 않는다. 지우지도 않으므로 다음 책상의 차례는 전처럼 묻지 않는다.
        if self.turn.hears_all() && task_id.is_some_and(|t| lock(&self.auto_tasks).contains(t)) {
            return Gate::Unasked;
        }
        let (deciding, settled) = oneshot::channel();
        let req = ConfirmRequest {
            command: command.to_owned(),
            task_id: task_id.map(str::to_owned),
            base: base.to_owned(),
            kind,
            confined: self.confines(kind),
            long,
            settled,
            gone: ticket.gone(),
        };
        let answer = match std::panic::catch_unwind(AssertUnwindSafe(|| (self.host.confirm)(req))) {
            // 따로 돌려 panic·취소를 거부로 바꾼다.
            Ok(fut) => tokio::spawn(fut).await.unwrap_or(ConfirmAnswer::No),
            Err(_) => ConfirmAnswer::No,
        };
        match (answer, task_id) {
            // 일괄 승인은 exec 샌드박스가 실제로 켜져 있을 때만(`run_exec` 가 감싸는 것과 같은 `sandbox_enabled`) — 꺼져 있으면
            // (Linux·Windows, OMK_BRIDGE_SANDBOX=0 인 macOS) 이번 명령만 허용으로 낮춘다. 다음 명령은 다시 묻는다.
            (ConfirmAnswer::All, _)
                if !bulk_approval_allowed(self.host.platform, self.host.sandbox_enabled) =>
            {
                Gate::Allowed(deciding, false)
            }
            // 계속 도는 명령은 매번 묻는다 — 등록하지 않는다.
            (ConfirmAnswer::All, _) if long => Gate::Allowed(deciding, false),
            (ConfirmAnswer::All, Some(t)) => {
                // 기다리는 동안 취소됐으면 등록하지 않는다 — 회수(task_end·해제)가 이미 지나가, 같은 작업 번호로 재개된 작업이 묻지 않고
                // 실행하게 된다. 취소 표시는 언제나 회수보다 먼저 서므로 집합의 자물쇠 안에서 보면 그 사이로 새지 않는다.
                let mut tasks = lock(&self.auto_tasks);
                if !ticket.cancelled() {
                    tasks.insert(t.to_owned());
                    drop(tasks);
                    self.changed();
                }
                Gate::Allowed(deciding, false)
            }
            // 'all' 인데 작업이 없으면 TS 는 거부로 끝난다(`ans === 'yes'` 만 남는다) — 그대로 옮긴다.
            (ConfirmAnswer::All, None) | (ConfirmAnswer::No, _) => Gate::Refused,
            (ConfirmAnswer::Withdrawn, _) => Gate::Withdrawn,
            (ConfirmAnswer::Yes, _) => Gate::Allowed(deciding, false),
            (ConfirmAnswer::YesOffline, _) => Gate::Allowed(deciding, true),
        }
    }

    /// 읽기 전용 도구 자식의 실행 조건 — exec 와 같은 PATH 캐시, 도구 프로파일(D-64·D-65, 설계 2026-11-14 D-1).
    pub(crate) async fn tool_env(&self, root: &str) -> ToolEnv {
        let exec_path = self.exec_path(root).await;
        let sandbox = self.tool_sandbox();
        ToolEnv {
            env: self.host.env.clone(),
            platform: self.host.platform,
            exec_path,
            sandbox,
        }
    }

    pub(crate) async fn exec_path(&self, root: &str) -> String {
        let mut cache = self.path_cache.lock().await;
        if let Some(p) = cache.as_ref().filter(|p| !p.is_empty()) {
            return p.clone();
        }
        let h = &self.host;
        let p = match self.tool_sandbox() {
            ToolSandbox::Off => unsandboxed_exec_path(&h.env, &h.home, h.platform).await,
            sandbox => resolve_exec_path(&h.env, &h.home, h.platform, Some(root), &sandbox).await,
        };
        *cache = Some(p.clone());
        p
    }
}

/// 확인을 물을 요청 하나.
pub(crate) struct Asking<'a> {
    pub(crate) msg: &'a BridgeMsg,
    pub(crate) base: &'a str,
    pub(crate) ticket: &'a Ticket,
    pub(crate) on_abandoned: Option<&'a ExecAbandonedFn>,
    /// 계속 도는 명령인가([`ConfirmRequest::long`]).
    pub(crate) long: bool,
}

impl ExecState {
    /// 띄우기 직전의 확인 — 허용이면 `(None, 네트워크 없이 도는가)`, 아니면 서버로 돌려줄 응답. 명령이 아닌 것은 둘째가 언제나 거짓이다.
    async fn approve(
        &self,
        command: &str,
        kind: ConfirmKind,
        a: &Asking<'_>,
    ) -> (Option<BridgeResult>, bool) {
        // 업로드는 언제나 따로 묻는다 — 셸 명령에 준 일괄 승인이 파일을 웹사이트에 올리는 허락은 아니다.
        let task_id = a
            .msg
            .task_id
            .as_deref()
            .filter(|_| kind != ConfirmKind::Upload);
        let answer = self.confirm(command, task_id, a.base, a.ticket, kind, a.long);
        let (deciding, offline) = match answer.await {
            Gate::Refused if kind == ConfirmKind::Upload => {
                return (Some(refused(UPLOAD_REJECTED)), false);
            }
            Gate::Refused => return (Some(refused(REJECTED)), false),
            Gate::Withdrawn => return (Some(abandoned()), false),
            Gate::Unasked => (None, false),
            // 도구와 업로드에는 네트워크를 끊고 하는 길이 없다.
            Gate::Allowed(_, true) if kind != ConfirmKind::Exec => {
                return (Some(refused(OFFLINE_UNAVAILABLE)), false);
            }
            Gate::Allowed(d, offline) => (Some(d), offline),
        };
        // 확인 창이 떠 있는 동안 서버가 이 요청을 포기했을 수 있다 — 취소와 도착 때의 만료 조건을 보고 같은 응답으로 거절한다. 묻지 않고
        // 지나온 경로도 가르지 않는다. 만료만 됐으면 'all' 의 일괄 승인은 남는다: 거절하는 것은 이 명령뿐이다(TS 와 같다).
        let gone = if a.ticket.cancelled() {
            Some(abandoned())
        } else {
            expired(a.msg, wall_clock_ms())
        };
        if let (Some(_), Some(f), Some(error)) = (
            &deciding,
            a.on_abandoned,
            gone.as_ref().and_then(|g| g.error.as_ref()),
        ) {
            f(error);
        }
        (gone, offline)
    }

    /// 도구 자식의 확인 — 샌드박스가 꺼졌고 띄울 것이 있을 때만 exec 와 같은 확인을 한 번 거친다(`tool_gate`). 켜져 있으면 도구
    /// 프로파일이 가두므로 묻지 않는다.
    pub(crate) async fn approve_tools(
        &self,
        title: &str,
        commands: &[ToolCommand],
        a: &Asking<'_>,
    ) -> Option<BridgeResult> {
        if self.host.sandbox_enabled || commands.is_empty() {
            return None;
        }
        self.approve(&confirm_text(title, commands), ConfirmKind::Tool, a)
            .await
            .0
    }

    /// 파일을 웹사이트에 올리기 전의 확인 — 사이트와 실제 경로를 보인다. 허용이 아니면 그 사유. 호스트가 없는 코어는 거부로 본다.
    pub(crate) async fn approve_upload(
        state: Option<&ExecState>,
        host: Option<&str>,
        paths: &[String],
        a: &Asking<'_>,
    ) -> Result<(), String> {
        let refused = match state {
            Some(st) => {
                let text = upload_confirm_text(host, paths);
                st.approve(&text, ConfirmKind::Upload, a).await.0
            }
            None => Some(refused(UPLOAD_REJECTED)),
        };
        refused.map_or(Ok(()), |r| Err(r.error.unwrap_or_default()))
    }
}

/// 관문을 다 지나 띄우기만 하면 되는 명령.
struct Cleared<'a> {
    host: &'a ExecHost,
    file: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    verbatim: bool,
    /// 네트워크 없이 돈다.
    offline: bool,
}

/// 명령을 띄우기 전의 관문 — 순서: (폴더는 코어가 먼저) → 명령 유무 → 차단 → 확인 → 취소·만료 재확인 → fail-closed → PATH → 감싸기.
/// 호스트가 없는 코어는 확인을 "거부"로 본다(D-37, 비대화형 fail-safe). 지나지 못했으면 안쪽 `Err` 가 요청의 답이다.
async fn clear<'a>(
    state: Option<&'a ExecState>,
    root: &str,
    asking: &Asking<'_>,
) -> Result<Result<Cleared<'a>, Box<BridgeResult>>, String> {
    let no = |r| Ok(Err(Box::new(r)));
    let base = asking.base;
    // 명령이 없으면(JS 거짓 값) 확인 창 앞에서 거절한다. 지난 뒤로는 차단·확인·실행이 같은 글자 하나를 쓴다.
    let Some(command) = asking.msg.command.as_deref() else {
        return no(refused(NO_COMMAND));
    };
    if let Some(why) = match_denylist(command) {
        return no(refused(format!("위험 명령으로 차단됨: {why}")));
    }
    let Some(st) = state else {
        return no(refused(REJECTED));
    };
    if let Some(why) = st.blocked() {
        return no(refused(why));
    }
    // 전용 캐시는 묻기 전에 갖춘다 — 허용과 실행 사이에 기다림을 두지 않는다.
    let cache_env = st.ready_cache().await;
    let (answer, offline) = st.approve(command, ConfirmKind::Exec, asking).await;
    if let Some(answer) = answer {
        return no(answer);
    }
    // 네트워크를 끊는 샌드박스는 macOS 의 것뿐이다. bwrap 이 도는 Linux 에서도 돌리지 않는다: 네트워크 네임스페이스를 나눠도 경로로 여는
    // 유닉스 소켓은 남아, 그 너머의 데몬에게 통신을 시킬 수 있다.
    if offline && !st.host.sandbox_enabled {
        return no(refused(OFFLINE_UNAVAILABLE));
    }
    let (kept, missing) = if offline {
        (&st.offline_profile, OFFLINE_UNAVAILABLE)
    } else {
        (&st.profile, FAIL_CLOSED)
    };
    let profile = lock(kept).clone();
    if st.host.sandbox_enabled && profile.is_none() {
        return no(refused(missing));
    }
    let path = st.exec_path(root).await;
    let h = &st.host;
    let (file, mut args) = match profile.filter(|_| h.sandbox_enabled) {
        Some(p) => {
            let args = ["-p", &p, "/bin/bash", "-c", command]
                .map(str::to_owned)
                .to_vec();
            (SANDBOX_BIN.to_owned(), args)
        }
        None => {
            let com_spec = h
                .env
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("ComSpec"))
                .map(|(_, v)| v.as_str());
            let sh = shell_invocation(command, h.platform, com_spec);
            st.in_bwrap(base, sh.file, sh.args)?
        }
    };
    // Node 는 인자에 NUL 이 있으면 띄우기 전에 던진다(확인은 이미 받았다 — TS 순서 그대로). 명령은 늘 마지막 인자다.
    if command.contains('\0') {
        let arg = format!("args[{}]", args.len() - 1);
        return Err(node_error::null_bytes_arg(&arg, command));
    }
    let verbatim = cfg!(windows);
    if verbatim && let Some(last) = args.last_mut() {
        *last = quoted_for_cmd(last);
    }
    let pairs = h.env.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    let mut env = build_exec_env(pairs, &path, h.platform, &[]);
    env.extend(cache_env);
    #[cfg(unix)]
    st.kept.of.ran.store(true, Ordering::SeqCst);
    Ok(Ok(Cleared {
        host: h,
        file,
        args,
        env,
        verbatim,
        offline,
    }))
}

/// exec 요청 하나 — [`clear`] 를 지나 끝까지 돌린다. 실행 결과는 언제나 `ok: true` 이고 종료 코드로만 성패를 알린다(띄우기 실패·시간 초과·
/// 상한 초과·신호는 1 — TS 그대로).
pub(crate) async fn run_exec(
    state: Option<&ExecState>,
    root: &str,
    asking: &Asking<'_>,
) -> Result<BridgeResult, String> {
    let c = match clear(state, root, asking).await? {
        Ok(c) => c,
        Err(answer) => return Ok(*answer),
    };
    let h = c.host;
    let out = proc::run(ProcSpec {
        file: c.file,
        args: c.args,
        cwd: Some(asking.base.to_owned()),
        env: c.env,
        timeout_ms: h.exec_timeout_ms,
        max_buffer: MAX_BUFFER as usize,
        stdin: Stdin::HeldOpen,
        stderr: Stderr::Capture,
        verbatim: c.verbatim,
    })
    .await;
    let exit_code = out.end.exec_file_code();
    // 코어가 끊었으면 사유를 stderr 끝에 붙이고 표식을 싣는다(설계 2026-11-16 D1·§8 F2). 직접 자식의 종료 코드가 있는
    // 시간 초과·신호·띄우기 실패는 붙이지 않는다(TS 와 구분이 안 된다). 상한 자르기 뒤라 stderr 는 상한 + 문구 길이까지
    // 커질 수 있다. 서버가 stderr 를 앞에서 자르면 문구는 잘려도 표식(`TIMEOUT`·`TRUNCATED`)은 남는다.
    let stop = match out.end {
        ProcEnd::TimedOut { exited: None } => Some(ExecStop::TimedOut),
        ProcEnd::Overflow => Some(ExecStop::Overflow),
        _ => None,
    };
    let stdout = console::text(&out.stdout_bytes);
    let mut stderr = console::text(&out.stderr_bytes);
    if let Some(kind) = stop {
        if !stderr.is_empty() && !stderr.ends_with('\n') {
            stderr.push('\n');
        }
        stderr.push_str(&exec_stop_notice(kind, h.exec_timeout_ms));
    }
    // 이 명령이 바꿨으면 바로 알린다 — 다음 명령이 없을 수도 있다.
    if let Some(why) = state.and_then(ExecState::blocked) {
        if !stderr.is_empty() && !stderr.ends_with('\n') {
            stderr.push('\n');
        }
        stderr.push_str(&why);
        stderr.push('\n');
    }
    if c.offline && exit_code != 0 {
        if !stderr.is_empty() && !stderr.ends_with('\n') {
            stderr.push('\n');
        }
        stderr.push_str(OFFLINE_NOTICE);
    }
    Ok(BridgeResult {
        stdout: Some(stdout),
        stderr: Some(stderr),
        exit_code: Some(exit_code),
        timed_out: (stop == Some(ExecStop::TimedOut)).then_some(true),
        truncated: (stop == Some(ExecStop::Overflow)).then_some(true),
        ..BridgeResult::success()
    })
}

/// 계속 도는 명령 하나 — exec 와 같은 [`clear`] 를 지나 띄우고 기다리지 않는다. 지나지 못했으면 그 까닭(exec 의 `error`).
pub(crate) async fn start_long(
    state: Option<&ExecState>,
    root: &str,
    asking: &Asking<'_>,
) -> Result<LongChild, String> {
    let c = match clear(state, root, asking).await? {
        Ok(c) => c,
        Err(answer) => return Err(answer.error.unwrap_or_default()),
    };
    let mut env = c.env;
    // 파이썬은 파이프로 나가는 글을 모아 두어, 계속 도는 서버가 찍은 주소가 끝날 때까지 보이지 않는다.
    env.entry("PYTHONUNBUFFERED".to_owned())
        .or_insert_with(|| "1".to_owned());
    let spec = LongSpec {
        file: c.file,
        args: c.args,
        cwd: Some(asking.base.to_owned()),
        env,
        tail_max: LONG_TAIL_MAX,
        verbatim: c.verbatim,
    };
    LongChild::start(&spec).map_err(|e| node_error::format(&e, "spawn", Some(&spec.file)))
}

#[cfg(all(test, target_os = "linux"))]
mod late_tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::atomic::Ordering;

    use super::{ConfirmAnswer, ExecHost, ExecState, lock};
    use crate::constants::FS_MAX_CONCURRENT;
    use crate::platform::Platform;
    use crate::timed_fs::FsGate;

    fn state(home: &str) -> ExecState {
        ExecState::new(ExecHost {
            confirm: Box::new(|_| Box::pin(async { ConfirmAnswer::No })),
            env: vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
            home: home.to_owned(),
            platform: Platform::Linux,
            sandbox_enabled: false,
            sandbox_profile_dir: format!("{home}/prof"),
            auto_approve_all: false,
            on_auto_approve_change: None,
            exec_timeout_ms: 15_000,
        })
    }

    /// 준비가 한 번 늦은 것으로 계속 거절하지 않는다. 다만 먼저 본 것이 기준이고, 명령을 돌린 뒤의 늦음은 다시 보지 않는다.
    #[test]
    fn a_late_look_is_taken_again_only_before_any_command() {
        let base = std::env::temp_dir().join(format!("omk-late-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("w/.git/objects")).unwrap();
        std::fs::create_dir_all(base.join("w/.git/refs")).unwrap();
        std::fs::write(base.join("w/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let home = crate::realpath::native(&base).unwrap();
        let root = format!("{home}/w");
        let (none, enough) = (FsGate::new(50), FsGate::new(15_000));
        // 실패해도 쥔 것이 먼저 풀리게 실행기를 채널보다 앞에 둔다.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let wait = std::sync::Arc::new(std::sync::Mutex::new(wait));
        rt.block_on(async {
            // 자리를 모두 쥐어 `none` 으로는 아무것도 시간 안에 끝나지 않는다.
            let hold = (0..FS_MAX_CONCURRENT).map(|_| {
                let wait = std::sync::Arc::clone(&wait);
                none.run("쥐기", move || {
                    let _ = wait.lock().map(|w| w.recv());
                    Ok(())
                })
            });
            for held in hold {
                assert!(held.await.is_err());
            }
            let st = state(&home);
            st.prepare(&root, &none).await;
            let Some(why) = st.blocked() else {
                let on = std::env::var("OMK_TEST_BWRAP").is_ok_and(|v| v == "on");
                assert!(!on, "OMK_TEST_BWRAP=on 인데 거절하지 않는다");
                println!("SKIP(bwrap): 이 PC 에서 bwrap 이 돌지 않는다");
                return;
            };
            assert!(why.contains("시간 안에"), "{why}");
            st.look_again(&root, &none).await;
            assert!(st.blocked().is_some());
            st.look_again(&root, &enough).await;
            assert_eq!(st.blocked(), None);
            assert!(st.uses_bwrap());

            // 이미 본 것이 있으면 그것이 기준이다 — 그 사이 생긴 것을 알린다.
            let kept = &st.kept.of;
            let seen = lock(&kept.bwrap).clone().unwrap();
            *lock(&kept.first) = seen;
            *lock(&kept.bwrap) = Err("늦음".to_owned());
            kept.settled.store(false, Ordering::SeqCst);
            kept.late.store(true, Ordering::SeqCst);
            std::fs::write(format!("{root}/.git/commondir"), "../evil").unwrap();
            st.look_again(&root, &enough).await;
            assert!(st.blocked().unwrap().contains("commondir"));

            let st = state(&home);
            st.kept.of.ran.store(true, Ordering::SeqCst);
            st.prepare(&root, &none).await;
            st.look_again(&root, &enough).await;
            st.prepare(&root, &enough).await;
            assert!(st.blocked().unwrap().contains("시간 안에"));
        });
        drop(done);
        let _ = std::fs::remove_dir_all(&base);
    }
}
