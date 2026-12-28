//! OpenMake Code CLI — 로컬 코딩 에이전트 클라이언트. 기준은 Node 판(openmake_llm 의 `apps/cli/src`)이고 명령·옵션·문구·종료 코드가
//! 같다. 다르게 한 곳은 이 크레이트의 README 에 적는다.
//!
//! 턴은 서버(`AgentTaskService`)가 몬다. 이 실행 파일은 브리지 기기(도구 실행)와 터미널 표시만 맡는다.
//! 예외는 실험 명령 `agent` 하나다 — 루프가 이 PC 에서 돈다(`omk-agent`).

mod agent;
mod agent_config;
mod api;
mod approval_args;
mod approval_question;
mod approval_redact;
mod args;
mod ask_human;
mod backoff;
mod bridge;
mod browser_owner;
mod bundle;
mod change_confirm;
#[cfg(test)]
mod change_shown_tests;
mod commands;
mod config;
mod confirm;
mod context;
mod evidence;
mod extensions;
mod find;
mod front;
mod guidance;
mod insecure_http;
mod link;
mod login;
mod mcp_confirm;
mod open_url;
mod out;
mod pending;
mod providers;
mod received;
mod received_mcp;
mod register;
mod repl;
mod rsi;
mod run;
mod screen;
mod server_log;
mod sessions;
mod setup;
mod share;
#[cfg(test)]
mod shell_shown_tests;
mod show;
mod tasks;
mod trust;
mod trust_cmd;
mod tty;
mod tui;
mod unconfined;
mod undo;
mod undo_store;
mod update_notice;
mod upload;
mod window;

use std::sync::Arc;
use std::time::Duration;

use omk_bridge_conn::runtime::host_runtime;
use omk_bridge_host::visible;
use omk_desk::{json_help, private_file, text};

use args::Command;
use context::{Context, Stop};
use tty::Tty;

/// 끝낼 때 남은 태스크를 버리고 블록된 작업을 기다리는 한도 — 실행 중인 exec 자식은 `kill_on_drop` 으로 꺼진다.
const RUNTIME_SHUTDOWN_MS: u64 = 1000;

/// 명령 하나를 돌고 종료 코드를 돌려준다. `args` 는 실행 파일 이름을 뺀 인자.
pub fn run(args: Vec<String>) -> u8 {
    out::enable_ansi();
    let rt = match host_runtime() {
        Ok(rt) => rt,
        Err(_) => return report(&Stop::Error("런타임을 만들지 못했습니다".to_owned())),
    };
    let (args, insecure_http) = insecure_http::take_flag(args);
    let code = match rt.block_on(Box::pin(dispatch(args::parse(&args), insecure_http))) {
        Ok(code) => code,
        Err(stop) => report(&stop),
    };
    rt.shutdown_timeout(Duration::from_millis(RUNTIME_SHUTDOWN_MS));
    code
}

fn report(stop: &Stop) -> u8 {
    match stop {
        Stop::Exit(code) => *code,
        Stop::Error(m) => {
            out::err(&format!("\x1b[31m오류: {m}\x1b[0m"));
            1
        }
    }
}

async fn dispatch(cmd: Command, insecure_http: bool) -> Result<u8, Stop> {
    let tty = Arc::new(Tty::default());
    let ctx = match cmd {
        Command::Help(text) => {
            out::say(text);
            return Ok(0);
        }
        Command::Version => {
            out::say(&format!("openmake-code {}", env!("CARGO_PKG_VERSION")));
            return Ok(0);
        }
        Command::Unknown {
            word,
            help,
            options,
            text,
        } => {
            let apart = args::joined(&word, &options)
                .map(|(o, v)| format!("\n값은 `=` 없이 띄어 적으세요: {o} {v}"))
                .unwrap_or_default();
            let word = visible::line(&word);
            let or = if text {
                "\n옵션이 아니라 할 일의 글이면 `--` 뒤에 적으세요."
            } else {
                ""
            };
            return Err(Stop::Error(format!(
                "모르는 옵션입니다: {word}. `openmake-code {help}` 참고.\n쓸 수 있는 옵션: {options}{apart}{or}"
            )));
        }
        Command::Extra { word, help } => {
            let word = visible::line(&word);
            return Err(Stop::Error(format!(
                "받지 않는 인자입니다: \"{word}\". `openmake-code {help}` 참고."
            )));
        }
        Command::Usage(text) => {
            out::err(text);
            return Ok(1);
        }
        Command::NoDir(text) => {
            out::err("`--dir` 뒤에 폴더를 적으세요. 예: --dir ./내-프로젝트\n");
            out::err(text);
            return Ok(1);
        }
        _ => Context::new(insecure_http)?,
    };
    match cmd {
        Command::Help(_)
        | Command::Version
        | Command::Unknown { .. }
        | Command::Extra { .. }
        | Command::Usage(_)
        | Command::NoDir(_) => Ok(0),
        Command::Login => login::login(&ctx, &tty).await,
        Command::Status => {
            update_notice::tell(&ctx).await;
            login::status(&ctx).await
        }
        Command::Agent {
            question,
            dir,
            opts,
        } => agent::agent(&ctx, &tty, question.as_deref(), &dir, opts).await,
        Command::BundleAdd { from } => bundle::add(&ctx, &tty, &from).await,
        Command::BundleRemove { name } => bundle::remove(&ctx, &name),
        Command::Trust => trust_cmd::list(&ctx),
        Command::TrustForget { folder } => trust_cmd::forget(&ctx, &folder),
        Command::AgentSetup => setup::open(&ctx, &tty, true, false).await.map(|_| 0),
        Command::AgentSessions { dir, what } => agent::sessions(&ctx, &dir, &what),
        Command::AgentRsi { dir } => rsi::status(&ctx, &dir),
        Command::Connect(dirs) => {
            update_notice::tell(&ctx).await;
            run::connect(&ctx, &tty, &dirs).await
        }
        Command::Tasks { all, dir } => tasks::tasks(&ctx, all, &dir).await,
        Command::Show { task, steps, diff } => show::show(&ctx, &task, steps, diff).await,
        Command::Share { task, opts } => share::share(&ctx, &tty, &task, &opts).await,
        Command::Resume { task, dir, yes } => run::resume(&ctx, &tty, &task, &dir, yes).await,
        Command::Goal {
            goal,
            dir,
            yes,
            resume,
        } => run::goal(&ctx, &tty, &goal, &dir, yes, resume).await,
    }
}
