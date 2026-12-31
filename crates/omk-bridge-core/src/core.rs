//! 브리지 실행 코어 — TS `core.ts` `BridgeCore` 의 생성자·`capabilities`·`handleExec`.
//!
//! 고정 kind 화이트리스트만 처리한다(임의 RPC 거부). 파일 kind 경로는 연결 폴더 realpath 스코프 안에서만 푼다.
//! `BRIDGE_KINDS` 12종(PR-1.4)과 browser(PR-1.6). exec·worktree·lsp_diagnostics·test_runner 는 호스트가
//! [`BridgeCore::with_exec_host`] 로 확인 창·환경을 얹어야 실제로 돈다. code_nav 는 호스트 없이도 돈다. browser 는 호스트가
//! [`BridgeCore::with_browser_profile`] 로 전용 프로필을 얹고 Chrome 이 있을 때만 능력 목록에 들고 처리한다(`core_browser.rs`).
//!
//! **런타임**: `handle_exec`·`prepare` 는 시간 + I/O 가 켜진(`enable_all()`) tokio 런타임 안에서 불러야 한다(자식 프로세스). 런타임은 drop 때
//! `spawn_blocking` 작업이 끝나기를 기다리므로, 영영 블록된 FS 호출이 있으면 종료가 멈춘다 — 호스트는
//! `shutdown_background()` 또는 `shutdown_timeout()` 으로 끝낸다.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::browser::constants::BROWSER_UPLOAD_CAPABILITY;
use crate::browser::local_browser::LocalBrowser;
use crate::closed::Closed;
use crate::code_nav;
use crate::constants::{
    BRIDGE_KINDS, BROWSER_KIND, CODE_NAV_MAX_CONCURRENT, CODE_NAV_TIMEOUT_MS, DIAG_TIMEOUT_MS,
    WORKTREE_KEEP_IGNORED_CAPABILITY, code_nav_budget_ms,
};
use crate::diagnostics;
use crate::exec::{self, Asking, ExecAbandonedFn, ExecHost, ExecState, KeptSandbox};
use crate::fs_kinds;
use crate::fs_kinds::open_from;
use crate::git_trust::GitGuard;
use crate::msg::{BridgeMsg, BridgeResult, Kind, ToolOutput};
use crate::node_error;
use crate::pending_exec::{PendingExecs, Ticket};
use crate::proc::LongChild;
use crate::scope::safe_from;
use crate::scoped_file::assert_not_moved;
use crate::test_runner;
use crate::timed_fs::FsGate;
use crate::tool_env::{NO_HOST, tool_failure};
use crate::tool_gate::{DIAG_CONFIRM_TITLE, TEST_RUNNER_CONFIRM_TITLE};
use crate::turn::Turn;
use crate::worktree;

#[path = "core_browser.rs"]
mod browser_kind;

/// `task_end` 때 부르는 호스트 정리 훅(데스크톱 = 브라우저 패널 닫기) — 작업 번호, 앞서 온 종료의 되풀이인가(취소한 작업은 서버가 두 번
/// 끝낸다).
pub type TaskEndHook = Box<dyn Fn(Option<&str>, bool) + Send + Sync>;

pub struct BridgeCoreOptions {
    /// 연결 폴더 — 코어가 realpath 로 확정한다.
    pub folder: String,
    /// 파일 kind 시간 제한(ms) — 호스트가 `timed_fs::fs_timeout_from_env` 로 채운다.
    pub fs_timeout_ms: u64,
    pub on_task_end: Option<TaskEndHook>,
}

/// 읽기 전용 도구의 시간 제한(ms) — 호스트가 `timed_fs::ms_from_env` 로 `OMK_BRIDGE_CODE_NAV_TIMEOUT_MS`·
/// `OMK_BRIDGE_DIAG_TIMEOUT_MS` 를 채운다(D-63). 얹지 않으면 둘 다 15000.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolTimeouts {
    /// code_nav 시간 예산 — 요청을 받은 때부터 센다.
    pub code_nav_ms: u64,
    /// tsc·py_compile 자식 1회 시간 제한.
    pub diag_ms: u64,
}

pub struct BridgeCore {
    folder_root: String,
    gate: FsGate,
    /// code_nav 전용 관문(D-62) — 느린 판정은 예산까지만 이 칸을 쥔다. 파일 kind 의 칸은 그대로 돈다.
    nav_gate: FsGate,
    /// 두 관문의 시간 제한(ms) — code_nav 예산을 이 값의 4/5 이하로 묶는다(D-3).
    gate_ms: u64,
    timeouts: ToolTimeouts,
    on_task_end: Option<TaskEndHook>,
    exec: Option<Arc<ExecState>>,
    turn: Turn,
    pending: PendingExecs,
    on_exec_abandoned: Option<Arc<ExecAbandonedFn>>,
    /// 전용 프로필 브라우저 — 프로필이 없거나 Chrome 이 없으면 없다
    browser: Option<Arc<LocalBrowser>>,
}

/// 브라우저 없이 처리하는 kind. 와일드카드 없이 적는다 — 종류를 더하면 컴파일이 막힌다. browser 는 브라우저 유무에 달린다.
fn handles(kind: Kind) -> bool {
    match kind {
        Kind::Read
        | Kind::Write
        | Kind::List
        | Kind::ListAll
        | Kind::Delete
        | Kind::TaskEnd
        | Kind::Folders
        | Kind::Exec
        | Kind::Worktree
        | Kind::CodeNav
        | Kind::LspDiagnostics
        | Kind::TestRunner => true,
        Kind::Browser => false,
    }
}

/// list·listAll 에서 뺀 항목 수 — 0 이면 싣지 않는다.
fn skipped(n: usize) -> Option<Box<ToolOutput>> {
    (n > 0).then(|| Box::new(ToolOutput::Skipped(n)))
}

fn unsupported(kind_text: &str) -> String {
    format!("지원하지 않는 kind: {kind_text}")
}

impl BridgeCore {
    pub fn new(opts: BridgeCoreOptions) -> Result<BridgeCore, String> {
        let root = crate::realpath::native(&opts.folder)
            .map_err(|e| node_error::format(&e, "realpath", Some(&opts.folder)))?;
        Ok(BridgeCore {
            // UTF-8 이 아닌 이름은 APFS 에서 생기지 않는다.
            folder_root: root,
            gate: FsGate::new(opts.fs_timeout_ms),
            nav_gate: FsGate::with_permits(opts.fs_timeout_ms, CODE_NAV_MAX_CONCURRENT),
            gate_ms: opts.fs_timeout_ms,
            timeouts: ToolTimeouts {
                code_nav_ms: CODE_NAV_TIMEOUT_MS,
                diag_ms: DIAG_TIMEOUT_MS,
            },
            on_task_end: opts.on_task_end,
            exec: None,
            turn: Turn::default(),
            pending: PendingExecs::default(),
            on_exec_abandoned: None,
            browser: None,
        })
    }

    /// exec·worktree 를 처리하는 호스트를 얹는다(D-33·D-37). 없으면 exec 는 거부, worktree 는 거절한다.
    /// `BridgeCoreOptions` 는 그대로 두고 얹는다 — 병행 PR 의 구조체 리터럴이 어느 쪽이 먼저 머지돼도 컴파일된다(§10-3).
    pub fn with_exec_host(mut self, host: ExecHost) -> BridgeCore {
        let mut exec = ExecState::new(host);
        exec.turn = self.turn.clone();
        self.exec = Some(Arc::new(exec));
        self
    }

    /// 지금 차례의 칸 — 명령의 관문이 보는 것과 같은 칸이다.
    pub fn turn(&self) -> &Turn {
        &self.turn
    }

    /// 같은 폴더의 앞 코어가 정한 샌드박스를 잇는다 — `with_exec_host` 다음에 부른다. 코어마다 같은 값을 준다.
    pub fn with_kept_sandbox(mut self, kept: &KeptSandbox) -> BridgeCore {
        if let Some(e) = self.exec.as_mut().and_then(Arc::get_mut) {
            e.keep(kept.clone(), &self.folder_root);
        }
        self
    }

    async fn look_again(&self) {
        if let Some(e) = &self.exec {
            e.look_again(&self.folder_root, &self.gate).await;
        }
    }

    /// 허용한 명령이 만료·취소로 실행되지 않았을 때의 알림을 얹는다. 없으면 알리지 않는다.
    pub fn on_exec_abandoned(mut self, f: ExecAbandonedFn) -> BridgeCore {
        self.on_exec_abandoned = Some(Arc::new(f));
        self
    }

    /// 읽기 전용 도구의 시간 제한을 얹는다 — `with_exec_host` 와 같은 방식(`BridgeCoreOptions` 는 그대로).
    pub fn with_tool_timeouts(mut self, timeouts: ToolTimeouts) -> BridgeCore {
        self.timeouts = timeouts;
        self
    }

    /// 연결할 때마다 — PATH 캐시를 비우고(폴더가 바뀌면 mise 프로젝트 버전도 바뀐다) 샌드박스 프로파일을 쓴다(D-35).
    /// TS 는 동기라 그동안 프로세스 전체가 멈췄다. 부르는 쪽은 소켓을 열기 전에 기다린다.
    pub async fn prepare(&self) {
        if let Some(e) = &self.exec {
            e.prepare(&self.folder_root, &self.gate).await;
        }
    }

    /// 일괄 승인 전체 회수 — 연결 해제·사용자 명시 해제 때. 집합이 비어 있어도 변화를 알린다(TS 그대로).
    pub fn clear_auto_approve(&self) {
        if let Some(e) = &self.exec {
            e.clear();
        }
    }

    /// 확인을 기다리는 요청(exec·샌드박스 없는 도구·업로드)을 모두 취소한다 — 연결이 끊기면 서버는 이 기기의 요청을 모두 포기한다(연결부가 부른다). 떠 있는 확인 창은
    /// 닫지 않는다. 나중에 허용해도 실행하지 않는다. 일괄 승인도 회수하는 쪽은 이것을 **먼저** 부른다.
    pub fn cancel_pending_execs(&self) {
        self.pending.cancel_all();
    }

    /// 일괄 승인 중인 작업 수 — 호스트 UI 표시용.
    pub fn auto_approved_count(&self) -> usize {
        self.exec.as_deref().map_or(0, ExecState::count)
    }

    /// 파일 kind 가드 — 연결 폴더 루트의 `.git` 은 호스트가 없어도·준비 전에도·없어도 이름으로 지킨다(리뷰 N1). 지킬 git
    /// 디렉터리(믿는 git 과 연결 폴더의 `.git` 쪽, 리뷰 F2·N2)는 준비 뒤에 붙는다.
    fn git_guard(&self) -> GitGuard {
        GitGuard {
            root: self.folder_root.clone(),
            dirs: self
                .exec
                .as_deref()
                .map(ExecState::protect_paths)
                .unwrap_or_default(),
        }
    }

    /// 파일 도구가 다루지 않는 자리 — 연결할 때 이 PC 의 홈을 보고 정한다. 정하지 못했으면 까닭이다. 실행 호스트가 없으면 홈을 몰라 비어 있다.
    pub async fn closed(&self) -> Result<Closed, String> {
        match self.exec.as_deref() {
            Some(e) => e.closed(&self.folder_root, &self.gate).await,
            None => Ok(Closed::default()),
        }
    }

    /// 연결 때 만든 exec 프로파일 텍스트 — 샌드박스 꺼짐·준비 전·만들지 못함이면 `None`. 프로파일은 파일로 쓰지 않으므로
    /// (리뷰 F1) 호스트·테스트가 준비 여부와 경계를 이것으로 본다.
    pub fn sandbox_profile(&self) -> Option<String> {
        self.exec.as_deref().and_then(ExecState::exec_profile)
    }

    /// 이 PC 에서 exec 를 bubblewrap 으로 가두는가(Linux, 연결 뒤에 안다).
    pub fn uses_bwrap(&self) -> bool {
        self.exec.as_deref().is_some_and(ExecState::uses_bwrap)
    }

    /// 허용한 셸 명령을 가두는가(연결 뒤에 안다). 가둘 수 있는데 프로파일을 만들지 못했으면 `None` — 그때 명령은 거절된다.
    pub fn confines_commands(&self) -> Option<bool> {
        self.exec
            .as_deref()
            .map_or(Some(false), ExecState::confines_commands)
    }

    /// 연결할 때 믿기로 한 git 디렉터리.
    pub fn git_dir(&self) -> Option<String> {
        Some(self.exec.as_deref()?.git_paths()?.git_dir)
    }

    /// 가둘 수 있는 PC 인데 이 폴더에서만 샌드박스가 뜨지 않아 명령을 거절하는 까닭(Linux, 연결 뒤에 안다).
    pub fn blocked(&self) -> Option<String> {
        self.exec.as_deref().and_then(ExecState::blocked)
    }

    /// 명령을 거절하는 까닭이나 다 지키지 못하는 것 — 연결부와 화면이 사용자에게 보인다.
    pub fn notice(&self) -> Option<String> {
        self.exec.as_deref().and_then(ExecState::notice)
    }

    pub fn folder_root(&self) -> &str {
        &self.folder_root
    }

    /// 서버에 알리는 능력 목록 — 실제로 처리하는 kind 만 `BRIDGE_KINDS` 순서로, 그 뒤 `worktree_keep_ignored`. 브라우저가 있으면
    /// 끝에 `browser`·`browser_upload`(TS `[...BRIDGE_KINDS, WORKTREE_KEEP_IGNORED_CAPABILITY, BROWSER_KIND, BROWSER_UPLOAD_CAPABILITY]`).
    pub fn capabilities(&self) -> Vec<&'static str> {
        let mut caps: Vec<&'static str> = BRIDGE_KINDS
            .iter()
            .copied()
            .filter(|k| Kind::parse(k).is_some_and(handles))
            .collect();
        caps.push(WORKTREE_KEEP_IGNORED_CAPABILITY);
        if self.browser.is_some() {
            caps.extend([BROWSER_KIND, BROWSER_UPLOAD_CAPABILITY]);
        }
        caps
    }

    /// 요청 하나를 처리해 결과 하나를 돌려준다. TS 가 예외로 내던 실패도 연결부가 바꾸던 모양
    /// `{ok:false, error}` 로 돌려준다(D-19). 어떤 kind 든 먼저 `folder` 를 푼다(TS 와 같은 순서).
    pub async fn handle_exec(&self, m: &BridgeMsg) -> BridgeResult {
        self.handle_arrived(m, &self.arrive(m)).await
    }

    /// 요청이 도착했다 — 처리를 태스크로 띄우는 쪽은 띄우기 **전에** 온 차례대로 부르고 [`BridgeCore::handle_arrived`] 에 넘긴다. 그
    /// 사이에 온 취소도 놓치지 않는다.
    pub fn arrive(&self, m: &BridgeMsg) -> Ticket {
        self.pending.arrive(m)
    }

    /// [`BridgeCore::handle_exec`] 와 같다 — 도착은 이미 알렸다.
    pub async fn handle_arrived(&self, m: &BridgeMsg, ticket: &Ticket) -> BridgeResult {
        self.dispatch(m, ticket)
            .await
            .unwrap_or_else(BridgeResult::failure)
    }

    fn asking<'a>(&'a self, msg: &'a BridgeMsg, base: &'a str, ticket: &'a Ticket) -> Asking<'a> {
        Asking {
            msg,
            base,
            ticket,
            on_abandoned: self.on_exec_abandoned.as_deref(),
            long: false,
        }
    }

    /// 요청의 실행 폴더. 연결 폴더 자신이 심링크로 바뀌었으면 어느 kind 도 처리하지 않는다. `task_end`(`ends`)는 폴더를 쓰지 않는다 —
    /// 일괄 승인 회수가 막히지 않게 지나간다.
    async fn base(&self, folder: Option<String>, ends: bool) -> Result<String, String> {
        let root = self.folder_root.clone();
        if ends && folder.is_none() {
            return Ok(root);
        }
        self.gate
            .run("실행 폴더 확인", move || {
                if !ends {
                    assert_not_moved(&root)?;
                }
                fs_kinds::resolve_base(&root, folder.as_deref())
            })
            .await
    }

    /// 계속 도는 명령(개발 서버)을 연결 폴더에서 띄우고 기다리지 않는다. `exec` 와 같은 문(차단 → 확인 → 닫힌 채 실패 → PATH → 샌드박스)을
    /// 지난다. 작업의 일괄 승인은 듣지 않고 매번 묻는다(자동 승인은 듣는다). 거절·차단이면 그 까닭(`exec` 의 문구 그대로). 브리지로 오가는
    /// 메시지는 없다. 돌려준 손잡이를 버리면 끝난다.
    pub async fn start_long(&self, command: &str) -> Result<LongChild, String> {
        // 작업 번호를 싣지 않는다 — 있으면 그 작업의 일괄 승인이 듣는다.
        let m = BridgeMsg {
            kind: Some(Kind::Exec),
            command: Some(command.to_owned()).filter(|c| !c.is_empty()),
            ..BridgeMsg::default()
        };
        let ticket = self.arrive(&m);
        let base = self.base(None, false).await?;
        let asking = Asking {
            long: true,
            ..self.asking(&m, &base, &ticket)
        };
        self.look_again().await;
        exec::start_long(self.exec.as_deref(), &self.folder_root, &asking).await
    }

    async fn dispatch(&self, m: &BridgeMsg, ticket: &Ticket) -> Result<BridgeResult, String> {
        // code_nav 시간 예산의 시작점 — TS 와 같이 요청을 받은 때(관문 자리를 기다린 시간도 센다).
        let received = Instant::now();
        if let Some(field) = m.invalid_field {
            return Err(format!("요청 필드 형식이 올바르지 않습니다: {field}"));
        }
        let ends = m.kind == Some(Kind::TaskEnd);
        let base = self.base(m.folder.clone(), ends).await?;
        let Some(kind) = m.kind else {
            return Err(unsupported(&m.kind_text));
        };
        let (path, root) = (m.path.clone(), self.folder_root.clone());
        let ok = BridgeResult::success();
        // 파일을 보지 않는 것과 스스로 거절하는 것은 닫힌 자리를 묻지 않는다.
        let closed = match kind {
            Kind::TaskEnd | Kind::Exec | Kind::Worktree => Closed::default(),
            _ => self.closed().await?,
        };
        match kind {
            Kind::Read => {
                let content = self
                    .gate
                    .run("read", move || {
                        fs_kinds::read(&root, &base, path.as_deref(), &closed)
                    })
                    .await?;
                Ok(BridgeResult {
                    content: Some(content),
                    ..ok
                })
            }
            Kind::Write => {
                let b64 = m.content_b64.clone();
                let git = self.git_guard();
                self.gate
                    .run("write", move || {
                        let b64 = b64.as_deref();
                        fs_kinds::write(&root, &base, path.as_deref(), b64, &git, &closed)
                    })
                    .await?;
                Ok(ok)
            }
            Kind::List => {
                let found = self
                    .gate
                    .run("list", move || {
                        fs_kinds::list(&base, path.as_deref(), &closed)
                    })
                    .await?;
                Ok(BridgeResult {
                    entries: Some(found.entries),
                    tool: skipped(found.skipped),
                    ..ok
                })
            }
            Kind::ListAll => {
                let found = self
                    .gate
                    .run("listAll", move || fs_kinds::list_all(&base, &closed))
                    .await?;
                Ok(BridgeResult {
                    entries: Some(found.entries),
                    tool: skipped(found.skipped),
                    ..ok
                })
            }
            Kind::Delete => {
                let git = self.git_guard();
                self.gate
                    .run("delete", move || {
                        fs_kinds::delete(&root, &base, path.as_deref(), &git, &closed)
                    })
                    .await?;
                Ok(ok)
            }
            Kind::Folders => {
                // folder 는 위에서 검증만 하고, 열거는 연결 루트 기준이다(TS 그대로).
                let (entries, truncated) = self
                    .gate
                    .run("folders", move || {
                        fs_kinds::folders(&root, path.as_deref(), &closed)
                    })
                    .await?;
                Ok(BridgeResult {
                    entries: Some(entries),
                    truncated: Some(truncated),
                    ..ok
                })
            }
            Kind::TaskEnd => {
                // 호스트 정리를 먼저, 그다음 그 작업의 일괄 승인 회수, 그 작업의 브라우저 탭 닫기(기다리지 않는다 — TS 순서 그대로).
                if let Some(hook) = &self.on_task_end {
                    hook(m.task_id.as_deref(), ticket.repeated);
                }
                // 확인을 기다리던 이 작업의 exec 를 취소한다 — 일괄 승인 회수보다 먼저여야 늦은 'all' 이 회수 뒤에 등록되지 않는다.
                ticket.end_task();
                if let (Some(e), Some(t)) = (&self.exec, &m.task_id) {
                    e.revoke(t);
                }
                self.close_browser_task(m.task_id.as_deref());
                Ok(ok)
            }
            Kind::Exec => {
                self.look_again().await;
                let asking = self.asking(m, &base, ticket);
                exec::run_exec(self.exec.as_deref(), &self.folder_root, &asking).await
            }
            Kind::Worktree => {
                let st = self.exec.as_deref();
                Ok(worktree::handle(st, &self.folder_root, &base, m, &self.gate).await)
            }
            Kind::CodeNav => {
                // 예산이 Instant 범위를 넘으면 끝나지 않는 예산이다.
                let budget = code_nav_budget_ms(self.timeouts.code_nav_ms, self.gate_ms);
                let deadline = received.checked_add(Duration::from_millis(budget));
                let req = m.clone();
                let nav = self
                    .nav_gate
                    .run("code_nav", move || {
                        let start = safe_from(&base, req.path.as_deref())?;
                        let expired = || deadline.is_some_and(|d| Instant::now() >= d);
                        code_nav::run(&base, &start, &req, &closed, &expired)
                    })
                    .await?;
                Ok(BridgeResult {
                    tool: Some(Box::new(ToolOutput::CodeNav(nav))),
                    ..ok
                })
            }
            Kind::LspDiagnostics => {
                // 자식에 줄 환경 사본이 없는 코어는 거절한다(worktree 와 같은 이유). 폴더 확인 뒤, 스코프 확인 앞.
                let Some(st) = self.exec.as_deref() else {
                    return Err(NO_HOST.to_owned());
                };
                let (b, rels) = (base.clone(), m.paths.clone());
                let abs = self
                    .gate
                    .run("lsp_diagnostics", move || {
                        rels.iter()
                            .map(|r| open_from(&b, r.as_deref(), &closed))
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .await?;
                let tool = st.tool_env(&self.folder_root).await;
                let ms = self.timeouts.diag_ms;
                let reach = st.tool_reach();
                let jobs = match diagnostics::jobs(&base, &abs, &tool, &self.gate).await {
                    Ok(j) => j,
                    Err(e) => return Ok(tool_failure(e)),
                };
                let asking = self.asking(m, &base, ticket);
                let title = DIAG_CONFIRM_TITLE;
                if let Some(no) = st.approve_tools(title, &jobs.commands(), &asking).await {
                    return Ok(no);
                }
                let collected =
                    diagnostics::run_jobs(&base, &jobs, &tool, ms, &self.gate, reach.as_ref());
                let r = match collected.await {
                    Ok(r) => r,
                    Err(e) => return Ok(tool_failure(e)),
                };
                Ok(BridgeResult {
                    tool: Some(Box::new(ToolOutput::Diagnostics {
                        diagnostics: r.diagnostics,
                        unchecked: r.unchecked,
                        server_kind: r.server_kind,
                    })),
                    truncated: Some(r.truncated),
                    ..ok
                })
            }
            Kind::TestRunner => {
                let Some(st) = self.exec.as_deref() else {
                    return Err(NO_HOST.to_owned());
                };
                let b = base.clone();
                let dir = self
                    .gate
                    .run("test_runner", move || {
                        open_from(&b, path.as_deref(), &closed)
                    })
                    .await?;
                // npm 으로 끝날 탐지에서도 exec PATH 를 먼저 계산한다(TS 그대로 — 첫 요청이면 로그인 셸이 돈다).
                let tool = st.tool_env(&self.folder_root).await;
                let probe = match test_runner::probe(&dir, &tool, &self.gate).await {
                    Ok(p) => p,
                    Err(e) => return Ok(tool_failure(e)),
                };
                let asking = self.asking(m, &base, ticket);
                let (title, python) = (TEST_RUNNER_CONFIRM_TITLE, probe.python.as_slice());
                if let Some(no) = st.approve_tools(title, python, &asking).await {
                    return Ok(no);
                }
                let found = match test_runner::finish(&dir, &probe, &tool, &self.gate).await {
                    Ok(f) => f,
                    Err(e) => return Ok(tool_failure(e)),
                };
                Ok(BridgeResult {
                    tool: Some(Box::new(ToolOutput::TestRunner(found))),
                    ..ok
                })
            }
            Kind::Browser => self.handle_browser(m, base, closed, ticket).await,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::sync::{Arc, Mutex};

    use super::{BridgeCore, BridgeCoreOptions, handles};
    use crate::constants::BRIDGE_KINDS;
    use crate::msg::{BridgeMsg, Kind};
    use serde_json::json;

    fn core(hook: Option<super::TaskEndHook>) -> BridgeCore {
        let dir = std::env::temp_dir().to_string_lossy().into_owned();
        let opts = BridgeCoreOptions {
            folder: dir,
            fs_timeout_ms: 15_000,
            on_task_end: hook,
        };
        BridgeCore::new(opts).unwrap()
    }

    fn run(c: &BridgeCore, v: serde_json::Value) -> serde_json::Value {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(c.handle_exec(&BridgeMsg::from_json(&v)))
            .to_json()
    }

    /// 브라우저가 없는 코어의 능력 목록은 BRIDGE_KINDS 12종 + `worktree_keep_ignored`(브라우저 있는 코어는 tests/browser_core.rs).
    #[test]
    fn capabilities_are_all_bridge_kinds() {
        let c = core(None);
        let mut want = BRIDGE_KINDS.to_vec();
        want.push("worktree_keep_ignored");
        assert_eq!(c.capabilities(), want);
        assert!(!handles(Kind::Browser));
    }

    /// 브라우저가 없는 코어는 TS 와 같은 글자로 거절한다. 어떤 kind 든 folder 를 먼저 푼다.
    #[test]
    fn browser_is_rejected_and_folder_comes_first() {
        let c = core(None);
        let got = run(
            &c,
            json!({"kind": "browser", "command": "touch should-not-exist"}),
        );
        assert_eq!(
            got,
            json!({"ok": false, "error": "이 디바이스는 브라우저를 쓸 수 없습니다(전용 프로필 미설정 또는 Chrome 없음)"})
        );
        assert!(!c.browser_user_control());
        c.set_browser_user_control(true);
        c.stop_browser();
        assert!(
            !c.browser_user_control(),
            "브라우저가 없으면 제어권 상태도 없다"
        );
        for k in Kind::ALL {
            let got = run(&c, json!({"kind": k.as_str(), "folder": "../.."}));
            assert_eq!(
                got["error"], "폴더 스코프 밖 경로 거부: ../..",
                "{k:?}: folder 를 먼저 푼다"
            );
        }
    }

    #[test]
    fn task_end_calls_host_hook_with_task_id() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let hook =
            Box::new(move |t: Option<&str>, _| sink.lock().unwrap().push(t.map(str::to_owned)));
        let c = core(Some(hook));
        assert_eq!(
            run(&c, json!({"kind": "task_end", "taskId": "t-1"})),
            json!({"ok": true})
        );
        assert_eq!(run(&c, json!({"kind": "task_end"})), json!({"ok": true}));
        assert_eq!(*seen.lock().unwrap(), [Some("t-1".to_owned()), None]);
    }
}
