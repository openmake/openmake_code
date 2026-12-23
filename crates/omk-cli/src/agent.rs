//! 실험 명령 `agent` — 이 PC 에서 도는 에이전트 루프(`omk-agent`)로 질문 하나에 답한다. 읽기 전용이다. Node 판에는 없다.
//!
//! 답은 표준 출력, 고른 모델과 도구 진행은 표준 오류로 낸다. 모델이 준 글은 모두 보이는 꼴(`visible`)로 찍는다.

use std::time::Duration;

use omk_agent::{AgentError, AgentOptions, ChatClient, Event, Model, ReadOnlyTools, run};
use omk_api::{ApiError, ApiKey, OpenAiClient, RequestLimits};
use omk_bridge_core::timed_fs::fs_timeout_from_env;
use omk_bridge_host::visible;

use crate::context::{self, Context, Stop};
use crate::{out, text};

/// 모델 호출 하나의 전체 시간 — 추론 모델은 첫 글자까지 오래 걸리고, 그동안 서버는 아무것도 보내지 않는다.
const CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// 모델 응답 하나의 상한(bytes) — SSE 껍데기까지 센다.
const RESPONSE_MAX: usize = 16 * 1024 * 1024;
const MAX_TURNS: usize = 16;
/// 진행 줄에 보이는 도구 인자의 길이(UTF-16 단위).
const ARGS_SHOWN: usize = 160;

fn reason(e: &ApiError) -> String {
    let said = e.server().and_then(|s| s.server_message()).unwrap_or("");
    let said = match said {
        "" => String::new(),
        m => format!(": {}", visible::line(m)),
    };
    match e {
        // 스코프 거절은 표준 envelope(`code: FORBIDDEN`)로 온다. 외부 provider 키가 없다는 403 은 OpenAI 꼴이라 code 가 없다.
        ApiError::Forbidden(s) if s.server_code() == Some("FORBIDDEN") => format!(
            "이 API 키로는 모델을 부를 수 없습니다 — `chat` 스코프가 있는 키로 다시 로그인하세요 (HTTP 403){said}"
        ),
        _ => format!("{e}{said}"),
    }
}

fn stop(e: AgentError) -> Stop {
    Stop::Error(match e {
        AgentError::Api(e) => reason(&e),
        e => e.to_string(),
    })
}

pub(crate) async fn agent(
    ctx: &Context,
    question: &str,
    dir: &str,
    model: Option<String>,
) -> Result<u8, Stop> {
    let cfg = ctx.require_config()?;
    let folder = context::realpath(&context::resolve(dir)?)?;
    let fs_ms = fs_timeout_from_env(std::env::var("OMK_BRIDGE_FS_TIMEOUT_MS").ok().as_deref());
    let tools = ReadOnlyTools::new(&folder, fs_ms)?;
    let limits = RequestLimits {
        timeout: CALL_TIMEOUT,
        body_max_bytes: RESPONSE_MAX,
    };
    let client = ApiKey::new(cfg.api_key)
        .and_then(|k| OpenAiClient::new(&cfg.server_url, k, limits))
        .map(ChatClient::new)
        .map_err(|e| reason(&e))?;
    let model = match model {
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
    let opts = AgentOptions {
        model,
        max_turns: MAX_TURNS,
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
            visible::line(&text::head16(&c.arguments, ARGS_SHOWN))
        )),
        Event::ToolEnd(_, r) => {
            if !r.ok {
                out::err(&format!(
                    "  실패: {}",
                    visible::line(&text::head16(&r.text, ARGS_SHOWN))
                ));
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
