//! 실험 명령 `agent` — 이 PC 에서 도는 에이전트 루프(`omk-agent`)에 일 하나를 맡긴다. Node 판에는 없다.
//!
//! 답은 표준 출력, 고른 모델과 도구 진행은 표준 오류로 낸다. 모델이 준 글은 모두 보이는 꼴(`visible`)로 찍는다. 코어는 서버에 연결할 때와
//! 같은 값(`omk-bridge-host` 의 `Host`)으로 만들고 브라우저만 뺀다.

use std::sync::Arc;
use std::time::Duration;

use omk_agent::{
    AgentError, AgentOptions, ChangePolicy, ChatClient, Event, Model, ToolCall, Tools, run,
};
use omk_api::{ApiError, ApiKey, OpenAiClient, RequestLimits};
use omk_bridge_core::exec::{ConfirmAnswer, ConfirmFn};
use omk_bridge_core::timed_fs::fs_timeout_from_env;
use omk_bridge_host::host::{Host, env_snapshot};
use omk_bridge_host::visible;
use serde_json::Value;

use crate::context::{self, Context, Stop};
use crate::run::interrupted;
use crate::tty::{self, Tty};
use crate::{change_confirm, confirm, out, text};

/// 모델 호출 하나의 전체 시간 — 추론 모델은 첫 글자까지 오래 걸리고, 그동안 서버는 아무것도 보내지 않는다.
const CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// 모델 응답 하나의 상한(bytes) — SSE 껍데기까지 센다.
const RESPONSE_MAX: usize = 16 * 1024 * 1024;
const MAX_STEPS: usize = 50;
/// 진행 줄에 보이는 도구 인자의 길이(UTF-16 단위).
const ARGS_SHOWN: usize = 160;
const NOT_A_TERMINAL: &str = "표준 입력이 터미널이 아니라 물을 수 없어 파일 변경을 거절했습니다(--auto-edit 를 주면 묻지 않고 고칩니다)";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct AgentArgs {
    pub(crate) model: Option<String>,
    /// 파일 변경을 묻지 않는다. 셸 실행은 그대로 묻는다.
    pub(crate) auto_edit: bool,
    pub(crate) max_steps: usize,
}

impl Default for AgentArgs {
    fn default() -> AgentArgs {
        AgentArgs {
            model: None,
            auto_edit: false,
            max_steps: MAX_STEPS,
        }
    }
}

fn reason(e: &ApiError) -> String {
    let said = e.server().and_then(|s| s.server_message()).unwrap_or("");
    let said = match said {
        "" => String::new(),
        m => format!(": {}", visible::line(m)),
    };
    match e {
        // 스코프 거절은 표준 envelope(`code: FORBIDDEN`)로 온다. 외부 provider 키가 없다는 403 은 OpenAI 꼴이라 code 가 없다.
        ApiError::Forbidden(s) if s.server_code() == Some("FORBIDDEN") => format!(
            "이 API 키로는 모델을 부를 수 없습니다 — `agent` 에는 `chat` 스코프가 필요합니다(`bridge` 만 있는 키로는 안 됩니다). `chat` 스코프가 있는 키로 다시 로그인하세요 (HTTP 403){said}"
        ),
        ApiError::Authentication(_) => format!(
            "API 키가 받아들여지지 않았습니다 — 키가 폐기됐을 수 있으니 `openmake-code login` 으로 다시 로그인하세요 (HTTP 401){said}"
        ),
        _ => format!("{e}{said}"),
    }
}

fn stop(e: AgentError) -> Stop {
    Stop::Error(match e {
        AgentError::Api(e) => reason(&e),
        e @ AgentError::StepLimit(_) => format!("{e} — 더 돌리려면 --max-steps 를 늘리세요"),
        e @ AgentError::SameFailure { .. } => visible::line(&e.to_string()),
    })
}

/// 진행 줄에 보일 인자 — 파일 내용은 싣지 않는다(확인 창이 보인다).
fn shown_args(c: &ToolCall) -> String {
    let args = match serde_json::from_str::<Value>(&c.arguments) {
        Ok(v) if v.is_object() && ["write", "edit"].contains(&c.name.as_str()) => {
            v["path"].as_str().unwrap_or("").to_owned()
        }
        Err(_) if !c.arguments.is_empty() => "(깨진 인자)".to_owned(),
        _ => c.arguments.clone(),
    };
    visible::line(&text::head16(&args, ARGS_SHOWN))
}

/// 결과 글의 첫 줄.
fn first_line(s: &str) -> String {
    let line = s.split('\n').next().unwrap_or("");
    visible::line(&text::head16(line, ARGS_SHOWN))
}

async fn tools(
    ctx: &Context,
    tty: &Arc<Tty>,
    folder: &str,
    auto_edit: bool,
) -> Result<Tools, Stop> {
    let host = Host::new(
        ctx.home.clone(),
        &ctx.dir,
        ctx.identity()?,
        false,
        env_snapshot(),
    );
    // 일괄 승인은 exec 샌드박스가 켜졌을 때만(코어도 같은 값으로 거른다).
    let bulk = host.sandbox_enabled.then_some("이 세션");
    let t = Arc::clone(tty);
    let ask: ConfirmFn = Box::new(move |req| {
        let tty = Arc::clone(&t);
        Box::pin(async move {
            if !tty::interactive() {
                out::err("  표준 입력이 터미널이 아니라 물을 수 없어 명령을 거절합니다.");
                return ConfirmAnswer::No;
            }
            confirm::ask(&tty, req, bulk).await
        })
    });
    let core = host
        .build_core(folder, ask, Box::new(|| {}), Box::new(|_, _| {}))?
        .on_exec_abandoned(Box::new(confirm::abandoned));
    let changes = if auto_edit {
        ChangePolicy::Allow
    } else if tty::interactive() {
        let tty = Arc::clone(tty);
        ChangePolicy::Ask(Box::new(move |c| {
            let tty = Arc::clone(&tty);
            Box::pin(async move { change_confirm::ask(&tty, c).await })
        }))
    } else {
        ChangePolicy::Refuse(NOT_A_TERMINAL.to_owned())
    };
    let fs_ms = fs_timeout_from_env(std::env::var("OMK_BRIDGE_FS_TIMEOUT_MS").ok().as_deref());
    Ok(Tools::new(core, fs_ms, changes).await?)
}

/// 종료 신호가 오면 하던 일을 버린다 — 모델 호출은 끊기고, 실행 중인 명령은 코어가 그룹째 끝낸다.
pub(crate) async fn agent(
    ctx: &Context,
    tty: &Arc<Tty>,
    question: &str,
    dir: &str,
    args: AgentArgs,
) -> Result<u8, Stop> {
    tokio::select! {
        r = work(ctx, tty, question, dir, args) => r,
        code = interrupted() => {
            // 묻던 줄이나 찍던 글 뒤에 셸의 줄이 붙지 않게.
            out::err("");
            Err(Stop::Exit(code))
        }
    }
}

async fn work(
    ctx: &Context,
    tty: &Arc<Tty>,
    question: &str,
    dir: &str,
    args: AgentArgs,
) -> Result<u8, Stop> {
    let cfg = ctx.require_config()?;
    let folder = context::realpath(&context::resolve(dir)?)?;
    let limits = RequestLimits {
        timeout: CALL_TIMEOUT,
        body_max_bytes: RESPONSE_MAX,
    };
    let client = ApiKey::new(cfg.api_key)
        .and_then(|k| OpenAiClient::new(&cfg.server_url, k, limits))
        .map(ChatClient::new)
        .map_err(|e| reason(&e))?;
    let model = match args.model {
        Some(m) => {
            let provider = client.external_provider(&m).await.map_err(|e| reason(&e))?;
            if let Some(p) = provider {
                out::err(&format!(
                    "주의: 외부 모델입니다 — 읽은 파일 내용이 {} 로 나갑니다.",
                    visible::line(&p)
                ));
            }
            m
        }
        // 외부 모델은 고르지 않는다 — 파일 내용이 밖으로 나가는 것은 사용자가 `--model` 로 정한다.
        None => client
            .models()
            .await
            .map_err(|e| reason(&e))?
            .into_iter()
            .find(Model::is_own)
            .map(|m| m.id)
            .ok_or_else(|| {
                "서버에 자체 운영 모델이 없습니다 — 외부 모델을 쓰려면 --model 로 지정하세요"
                    .to_owned()
            })?,
    };
    out::err(&format!("모델: {}", visible::line(&model)));
    let tools = tools(ctx, tty, &folder, args.auto_edit).await?;
    let opts = AgentOptions {
        model,
        max_steps: args.max_steps,
        stream: true,
    };
    let mut open_line = false;
    let done = run(&client, &tools, &opts, question, &mut |e| match e {
        Event::Text(t) => {
            out::raw(&visible::text(t));
            open_line = true;
        }
        Event::TurnEnd => {
            if std::mem::take(&mut open_line) {
                out::say("");
            }
        }
        Event::ToolStart(c) => out::err(&format!(
            "· {} {}",
            visible::line(&text::head16(&c.name, ARGS_SHOWN)),
            shown_args(c)
        )),
        Event::ToolEnd(c, r) => {
            if !r.ok {
                out::err(&format!("  실패: {}", first_line(&r.text)));
            } else if ["write", "edit", "delete"].contains(&c.name.as_str()) {
                out::err(&format!("  {}", first_line(&r.text)));
            }
        }
    })
    .await;
    if open_line {
        out::say("");
    }
    let done = done.map_err(stop)?;
    if done.cut_off {
        out::err("모델의 길이 상한에 걸려 답이 잘렸습니다.");
    }
    if done.answer.trim().is_empty() {
        return Err("모델이 빈 답을 돌려주었습니다".to_owned().into());
    }
    Ok(0)
}
