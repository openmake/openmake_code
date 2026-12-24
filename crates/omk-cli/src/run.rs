//! 연결이 필요한 명령 — `connect`(상주), 목표 실행, `resume`. 작업은 서버가 몰고 여기서는 승인 대기를 받고 진행을 보인다.

use std::collections::HashSet;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use omk_api::types::{CreateResult, Task};
use omk_api::{ApiClient, ApiError, CreateSubmission};

use crate::bridge::CliBridge;
use crate::config::Config;
use crate::context::{self, Context, Stop, fail};
use crate::register::Outcome;
use crate::text::{head16, percent, short_id};
use crate::tty::{self, Tty};
use crate::{api, out, pending};

/// 자기 소켓이 등록되기를 기다리는 한도.
const REGISTER_WAIT_MS: u64 = 15_000;
const POLL_INTERVAL_MS: u64 = 2_000;
/// 끝나지 않는 작업을 무기한 따라가지 않는다 — 넘으면 CLI 만 끝나고 작업은 서버에서 이어진다.
const POLL_DEADLINE_MS: u64 = 60 * 60 * 1_000;
/// 작업 생성의 재전송 횟수·간격 — 결과를 모르는 실패(접속 끊김·시간 초과)와 "같은 키 처리 중"(409)에만, 같은 제출로 다시 보낸다.
const CREATE_RESENDS: u32 = 2;
const CREATE_RESEND_MS: u64 = 1_000;

const AUTO_APPROVE_ACTIVE: &str = "서버 도구 승인 자동화 활성(--yes/비대화형) — 질문과 자격증명·지시 파일 쓰기·외부 MCP 도구 등은 자동 승인하지 않습니다(비대화형이면 거절)";

/// 진행 중인가 — 재개하지 않고 따라간다.
pub(crate) fn is_live(status: &str) -> bool {
    matches!(status, "running" | "paused" | "queued")
}

/// `connect [dir]` — Ctrl+C 까지 상주한다.
pub(crate) async fn connect(ctx: &Context, tty: &Arc<Tty>, dirs: &[String]) -> Result<u8, Stop> {
    let cfg = ctx.require_config()?;
    if dirs.len() > 1 {
        return Err(fail(
            "폴더는 하나만 지정할 수 있습니다 — 여러 폴더는 별도 터미널에서 각각 connect 하세요.",
        ));
    }
    let folder = context::resolve(dirs.first().map_or(".", String::as_str))?;
    let slot = OnceLock::new();
    let work = async {
        let bridge = CliBridge::new(ctx, tty, &cfg, &folder).await?;
        out::say(&format!("연결 폴더: {folder}\n종료: Ctrl+C"));
        slot.get_or_init(|| bridge).connect();
        std::future::pending::<Result<u8, Stop>>().await
    };
    match guarded(&slot, work).await {
        Err(Stop::Exit(SIGINT_EXIT)) => {
            out::say("\n연결을 종료합니다.");
            Ok(0)
        }
        r => r,
    }
}

/// 목표 실행. `resume` 이면 재개·진행 중인 최근 작업이 있을 때 그것을 잇는다.
pub(crate) async fn goal(
    ctx: &Context,
    tty: &Arc<Tty>,
    goal: &str,
    dir: &str,
    yes: bool,
    resume_latest: bool,
) -> Result<u8, Stop> {
    if resume_latest {
        let api = ctx.require_config()?.client()?;
        let folder = context::resolve(dir)?;
        if let Some((id, live)) = resume_target(ctx, &api, &folder).await? {
            let (which, how) = if live {
                ("진행 중인", "따라갑니다")
            } else {
                ("재개 가능한", "이어합니다")
            };
            let ignored = if goal.is_empty() {
                ""
            } else {
                " (입력한 목표는 무시)"
            };
            out::say(&format!(
                "\x1b[2m--resume: {which} 작업 {} 을 {how}{ignored}\x1b[0m",
                short_id(&id)
            ));
            return resume(ctx, tty, &id, dir, yes).await;
        }
        if goal.is_empty() {
            return Err(fail("재개 가능한 작업이 없고 새 목표도 없습니다."));
        }
        out::say("\x1b[2m--resume: 재개 가능한 작업이 없어 새 작업을 만듭니다.\x1b[0m");
    }
    if goal.is_empty() {
        return Err(fail("목표를 입력하세요. `openmake-code help` 참고."));
    }
    let cfg = ctx.require_config()?;
    let folder = context::resolve(dir)?;
    let api = cfg.client()?;
    let slot = OnceLock::new();
    let work = async {
        register(ctx, tty, &cfg, &api, &folder, &slot).await?;
        out::say("\x1b[32m✓ 연결됨\x1b[0m — 작업을 생성합니다.");
        // 제출은 한 번 만들고 재전송에도 같은 것을 쓴다 — 서버가 같은 키로 알아보고 작업을 둘 만들지 않는다.
        let submission = CreateSubmission::new(goal, &ctx.device_id_for(&folder)?, None)?;
        let created = create(&api, &submission).await?;
        let id = created.task.id;
        if yes || !tty::interactive() {
            auto_approve(&api, &id).await?;
        }
        // 서버가 이미 시작된 기존 작업을 돌려줬으면 다시 실행하지 않고(400) 진행만 따라간다.
        if !created.deduplicated || created.task.status == "pending" {
            api.execute_task(&id).await?;
        }
        out::say(&format!(
            "\x1b[36m작업 {id} 실행 중…\x1b[0m (Ctrl+C 로 CLI 종료)"
        ));
        follow(&api, tty, &id).await
    };
    guarded(&slot, work).await
}

/// `resume <taskId>` — checkpoint 에서 이어하기. 진행 중이면 따라가기만 한다.
pub(crate) async fn resume(
    ctx: &Context,
    tty: &Arc<Tty>,
    id: &str,
    dir: &str,
    yes: bool,
) -> Result<u8, Stop> {
    let cfg = ctx.require_config()?;
    let folder = context::resolve(dir)?;
    let api = cfg.client()?;
    // 서버는 상대경로만 안다 — 루트는 사용자가 준 폴더(--dir·현재 폴더)만 쓴다.
    let task = api.get_task(id).await?.task;
    check_resumable_here(ctx, &task, &folder)?;
    let slot = OnceLock::new();
    let work = async {
        register(ctx, tty, &cfg, &api, &folder, &slot).await?;
        if is_live(&task.status) {
            out::say(&format!(
                "\x1b[36m작업 {id} 는 진행 중 — 재개 대신 진행을 따라갑니다.\x1b[0m"
            ));
            return follow(&api, tty, id).await;
        }
        if yes || !tty::interactive() {
            auto_approve(&api, id).await?;
        }
        // 서버의 거절 사유(디바이스 미연결·checkpoint 없음·이미 완료 등)를 그대로 보인다.
        let r = api
            .resume_task(id)
            .await
            .map_err(|e| fail(&format!("\x1b[31m재개 실패: {}\x1b[0m", api::reason(&e))))?;
        let at = match task.folder_rel.as_deref() {
            Some(f) if !f.is_empty() => format!(", 폴더 {f}"),
            _ => String::new(),
        };
        out::say(&format!("\x1b[32m✓ {}\x1b[0m ({id}{at})", r.message));
        follow(&api, tty, id).await
    };
    guarded(&slot, work).await
}

fn check_resumable_here(ctx: &Context, task: &Task, folder: &str) -> Result<(), Stop> {
    if task.executor.as_deref() != Some("local") {
        return Err(fail("로컬 실행 작업이 아닙니다 — 웹에서 이어하세요."));
    }
    let Some(device) = task.device_id.as_deref().filter(|d| !d.is_empty()) else {
        return Ok(());
    };
    if device == ctx.device_id_for(folder)? {
        return Ok(());
    }
    // 옛 id(폴더 없이 PC id 만)로 만든 작업은 --dir 로도 맞출 수 없다.
    if device == ctx.identity()?.base() {
        return Err(fail(
            "이 작업은 폴더별 디바이스 id 를 쓰기 전의 CLI 로 만든 것이라 이어할 수 없습니다. 새 작업으로 다시 시작하세요.",
        ));
    }
    Err(fail(&format!(
        "이 작업은 다른 디바이스({}…)에서 만든 것입니다. 그 디바이스·폴더에서 resume 하세요 (--dir 로 작업 폴더 지정).",
        head16(device, 8)
    )))
}

/// 이 폴더의 최근 작업에서 이을 것 — 진행 중이면 그것(`true`), 아니면 서버가 재개 가능하다고 한 것.
async fn resume_target(
    ctx: &Context,
    api: &ApiClient,
    folder: &str,
) -> Result<Option<(String, bool)>, Stop> {
    let device = ctx.device_id_for(folder)?;
    let tasks = api.list_tasks(Some(&device), None).await?.tasks;
    let live = tasks.iter().find(|t| is_live(&t.status));
    let pick = live.or_else(|| tasks.iter().find(|t| t.resumable == Some(true)));
    Ok(pick.map(|t| (t.id.clone(), live.is_some())))
}

/// 폴더를 연결하고 **자기 소켓**이 등록될 때까지 기다린다. 충돌·인증 실패·시간 초과면 작업을 만들지 않고 1 로 끝낸다.
async fn register(
    ctx: &Context,
    tty: &Arc<Tty>,
    cfg: &Config,
    api: &ApiClient,
    folder: &str,
    slot: &OnceLock<CliBridge>,
) -> Result<(), Stop> {
    // 기능 꺼짐만 본다 — 조회가 실패하면 넘어가고 등록 대기가 판정한다.
    if let Ok(s) = api.bridge_status().await
        && !s.enabled
    {
        return Err(fail("서버에서 로컬 실행 기능이 비활성화되어 있습니다."));
    }
    let bridge = CliBridge::new(ctx, tty, cfg, folder).await?;
    let bridge = slot.get_or_init(|| bridge);
    bridge.connect();
    let limit = Duration::from_millis(REGISTER_WAIT_MS);
    Err(match bridge.wait_registered(limit).await {
        Outcome::Ok => return Ok(()),
        Outcome::Conflict => fail(
            "같은 기기 id 로 다른 OpenMake Companion·CLI 가 이미 연결돼 있어 작업을 시작하지 않았습니다 — 그쪽을 종료한 뒤 다시 실행하세요.",
        ),
        Outcome::Auth(text) => fail(&text),
        Outcome::Timeout(None) => fail("브리지 연결에 실패했습니다."),
        Outcome::Timeout(Some(m)) => fail(&format!("브리지 연결에 실패했습니다. 서버 오류: {m}")),
    })
}

async fn create(api: &ApiClient, submission: &CreateSubmission) -> Result<CreateResult, ApiError> {
    let mut resends = CREATE_RESENDS;
    loop {
        match api.create_task(submission).await {
            Err(ApiError::Network | ApiError::Timeout | ApiError::Conflict(_)) if resends > 0 => {
                resends -= 1;
                tokio::time::sleep(Duration::from_millis(CREATE_RESEND_MS)).await;
            }
            r => return r,
        }
    }
}

/// 서버 도구 승인을 작업 단위로 자동화한다. 질문과 바닥 호출(자격증명·지시 파일 쓰기, 외부 MCP 도구 등)은 서버가 빼고, 셸 실행은
/// 따로 확인한다(`confirm`).
async fn auto_approve(api: &ApiClient, id: &str) -> Result<(), ApiError> {
    api.set_auto_approve(id, true).await?;
    out::say(&format!("\x1b[2m{AUTO_APPROVE_ACTIVE}\x1b[0m"));
    Ok(())
}

/// 끝날 때까지 폴링한다 — 승인 대기는 바로 받고 상태는 바뀔 때만 보인다. 완료면 0, 그 밖은 1.
async fn follow(api: &ApiClient, tty: &Tty, id: &str) -> Result<u8, Stop> {
    let started = Instant::now();
    let mut seen = HashSet::new();
    let mut last = None;
    loop {
        if started.elapsed() > Duration::from_millis(POLL_DEADLINE_MS) {
            return Err(fail(
                "\n\x1b[33m폴링 상한(1시간) 도달 — CLI 를 종료합니다. 작업은 서버에서 계속되며 웹에서 확인할 수 있습니다.\x1b[0m",
            ));
        }
        tokio::time::sleep(Duration::from_millis(POLL_INTERVAL_MS)).await;
        for p in api.list_pending().await.unwrap_or_default() {
            if p.task_id != id || !seen.insert(p.approval_id.clone()) {
                continue;
            }
            if let Err(e) = pending::handle(&p, api, tty).await {
                // 보내지 못했다 — 다음 폴링에서 다시 묻는다. 이미 닫힌 항목은 목록에 다시 오지 않는다.
                seen.remove(&p.approval_id);
                out::err(&format!(
                    "  \x1b[31m답을 보내지 못했습니다: {}\x1b[0m",
                    api::reason(&e)
                ));
            }
        }
        let Ok(detail) = api.get_task(id).await else {
            continue;
        };
        let task = detail.task;
        let now = (task.status.clone(), task.progress.unwrap_or(0.0));
        if last.as_ref() != Some(&now) {
            out::say(&format!("  [{}] {}%", task.status, percent(task.progress)));
            last = Some(now);
        }
        if matches!(task.status.as_str(), "completed" | "failed" | "cancelled") {
            out::say(&format!("\n\x1b[1m결과 ({})\x1b[0m", task.status));
            if let Some(r) = task.result.filter(|r| !r.is_empty()) {
                out::say(&r);
            }
            if let Some(e) = task.error.filter(|e| !e.is_empty()) {
                out::err(&format!("\x1b[31m{e}\x1b[0m"));
            }
            return Ok(u8::from(task.status != "completed"));
        }
    }
}

pub(crate) const SIGINT_EXIT: u8 = 130;

/// 일하는 동안 종료 신호를 받는다. 어느 쪽으로 끝나든 연결·Chrome·브라우저 잠금을 정리한다. exec 자식은 자기 프로세스 그룹에서 돌아
/// 터미널의 Ctrl+C 가 닿지 않는다 — 신호로 그냥 죽으면 자식이 남는다.
async fn guarded(
    slot: &OnceLock<CliBridge>,
    work: impl Future<Output = Result<u8, Stop>>,
) -> Result<u8, Stop> {
    let r = tokio::select! {
        r = work => r,
        code = interrupted() => Err(Stop::Exit(code)),
    };
    if let Some(b) = slot.get() {
        b.close().await;
    }
    r
}

/// 종료 신호 — 만든 뒤에 온 것은 기다리지 않는 동안 와도 잃지 않는다.
#[cfg(unix)]
pub(crate) struct Signals([(Option<tokio::signal::unix::Signal>, u8); 3]);

#[cfg(unix)]
impl Signals {
    pub(crate) fn new() -> Signals {
        use tokio::signal::unix::{SignalKind, signal};
        let on = |kind, code| (signal(kind).ok(), code);
        Signals([
            on(SignalKind::interrupt(), SIGINT_EXIT),
            on(SignalKind::terminate(), 143),
            on(SignalKind::hangup(), 129),
        ])
    }

    /// 다음 신호의 종료 코드(128+신호).
    pub(crate) async fn next(&mut self) -> u8 {
        async fn on((s, code): &mut (Option<tokio::signal::unix::Signal>, u8)) -> u8 {
            match s {
                Some(s) => {
                    s.recv().await;
                    *code
                }
                None => std::future::pending().await,
            }
        }
        let [int, term, hup] = &mut self.0;
        tokio::select! {
            c = on(int) => c,
            c = on(term) => c,
            c = on(hup) => c,
        }
    }
}

#[cfg(windows)]
pub(crate) struct Signals(Option<tokio::signal::windows::CtrlC>);

#[cfg(windows)]
impl Signals {
    pub(crate) fn new() -> Signals {
        Signals(tokio::signal::windows::ctrl_c().ok())
    }

    pub(crate) async fn next(&mut self) -> u8 {
        match &mut self.0 {
            Some(s) => {
                s.recv().await;
                SIGINT_EXIT
            }
            None => std::future::pending().await,
        }
    }
}

/// 종료 신호를 기다려 셸이 보는 종료 코드(128+신호)를 돌려준다.
///
/// 받을 준비는 기다릴 때가 아니라 부르는 순간에 한다 — `select!` 는 아무 가지나 먼저 시작하므로, 기다릴 때 하면 일이 먼저 나간 사이에 온
/// 신호가 정리 없이 이 프로세스를 죽인다.
pub(crate) fn interrupted() -> impl Future<Output = u8> {
    let mut signals = Signals::new();
    async move { signals.next().await }
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::process::Command;
    use std::time::Duration;

    use super::{SIGINT_EXIT, interrupted};

    /// 틀리면 이 시험 프로세스가 SIGINT 로 죽는다.
    #[tokio::test]
    async fn a_signal_before_the_first_wait_is_not_lost() {
        let wait = interrupted();
        let me = std::process::id().to_string();
        let sent = Command::new("/bin/kill").args(["-INT", &me]).status();
        assert!(sent.unwrap().success());
        let code = tokio::time::timeout(Duration::from_secs(20), wait).await;
        assert_eq!(code.unwrap(), SIGINT_EXIT);
    }
}
