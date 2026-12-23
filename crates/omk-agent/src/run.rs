//! 에이전트 루프.

use std::fmt;

use omk_api::ApiError;
use serde_json::Value;

use crate::chat::{ChatClient, Message, ToolCall};
use crate::compact::{self, Compacted};
use crate::conversation::Conversation;
use crate::tools::{ToolResult, Tools};

/// 한 턴에 실행하는 도구 호출 수 — 넘는 것은 실행하지 않고 그렇게 알린다.
const CALLS_PER_TURN_MAX: usize = 8;

/// 같은 도구를 같은 인자로 불러 잇달아 이만큼 실패하면 멈춘다.
const SAME_FAILURES_MAX: usize = 3;

#[derive(Debug, Clone)]
pub struct AgentOptions {
    pub model: String,
    /// 모델을 부르는 횟수의 상한.
    pub max_steps: usize,
    pub stream: bool,
    /// 모델의 컨텍스트 크기(토큰) — 3/4 이 차면 압축한다.
    pub context_tokens: usize,
}

/// 진행 알림 — 글은 모두 믿지 않는 입력이다.
#[derive(Debug)]
pub enum Event<'a> {
    Text(&'a str),
    /// 모델의 한 턴이 끝났다.
    TurnEnd,
    ToolStart(&'a ToolCall),
    ToolEnd(&'a ToolCall, &'a ToolResult),
    /// 앞부분의 요약을 모델에게 맡겼다 — 시간이 걸린다.
    Summarizing,
    Compacted(Compacted),
    /// 대화를 저장하지 못했다 — 이 뒤로는 저장하지 않는다.
    NotSaved(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub answer: String,
    pub turns: usize,
    /// 모델의 길이 상한에 걸려 답이 잘렸다.
    pub cut_off: bool,
}

#[derive(Debug)]
pub enum AgentError {
    Api(ApiError),
    /// 상한까지 불렀는데 모델이 계속 도구를 부른다.
    StepLimit(usize),
    /// 같은 호출이 잇달아 실패했다 — 도구 이름은 모델이 준 글이다.
    SameFailure {
        tool: String,
        times: usize,
    },
}

impl From<ApiError> for AgentError {
    fn from(e: ApiError) -> AgentError {
        AgentError::Api(e)
    }
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentError::Api(e) => e.fmt(f),
            AgentError::StepLimit(n) => {
                write!(f, "모델을 {n}번 불렀지만 끝나지 않아 멈췄습니다")
            }
            AgentError::SameFailure { tool, times } => {
                write!(f, "같은 {tool} 호출이 잇달아 {times}번 실패해 멈췄습니다")
            }
        }
    }
}

impl std::error::Error for AgentError {}

/// 대화에 남길 호출 — 깨진 인자를 되돌려 보내면 서버가 요청 전체를 거절할 수 있다.
fn sendable(call: &ToolCall) -> ToolCall {
    let whole = serde_json::from_str::<Value>(&call.arguments).is_ok_and(|v| v.is_object());
    ToolCall {
        arguments: if whole {
            call.arguments.clone()
        } else {
            "{}".to_owned()
        },
        ..call.clone()
    }
}

/// 잇달아 실패한 같은 호출 세기.
#[derive(Default)]
struct Failures {
    last: Option<(String, Value)>,
    times: usize,
}

impl Failures {
    fn note(&mut self, call: &ToolCall, ok: bool) -> usize {
        if ok {
            *self = Failures::default();
            return 0;
        }
        // 띄어쓰기만 다른 인자는 같은 것이다.
        let args = serde_json::from_str(&call.arguments)
            .unwrap_or_else(|_| Value::String(call.arguments.clone()));
        let this = Some((call.name.clone(), args));
        if self.last == this {
            self.times += 1;
        } else {
            self.last = this;
            self.times = 1;
        }
        self.times
    }
}

pub(crate) fn tell_save_error(
    talk: &mut Conversation,
    on_event: &mut (dyn FnMut(Event<'_>) + Send),
) {
    if let Some(e) = talk.take_save_error() {
        on_event(Event::NotSaved(&e));
    }
}

/// 질문 하나를 끝까지 돌리며 `talk` 에 잇는다. 도중에 버리면 모델 호출은 끊기고 실행 중인 명령은 그룹째 끝난다. 그때까지의 기록은 `talk` 에
/// 남아 다음 질문이 잇는다. API 키는 기록에 넣기 전에 가린다.
pub async fn run(
    client: &ChatClient,
    tools: &Tools,
    opts: &AgentOptions,
    talk: &mut Conversation,
    question: &str,
    on_event: &mut (dyn FnMut(Event<'_>) + Send),
) -> Result<Outcome, AgentError> {
    let defs = Tools::definitions();
    let base = compact::definitions_tokens();
    talk.push(Message::User(client.redact(question)));
    let mut failures = Failures::default();
    for turn in 1..=opts.max_steps {
        tell_save_error(talk, on_event);
        compact::fit(client, opts, talk, on_event).await?;
        let mut done = client
            .complete(
                &opts.model,
                &talk.messages(),
                &defs,
                opts.stream,
                &mut |t| {
                    on_event(Event::Text(t));
                },
            )
            .await?;
        on_event(Event::TurnEnd);
        if done.tool_calls.is_empty() {
            // 빈 답은 남기지 않는다 — 빈 assistant 메시지를 받지 않는 서버가 있다.
            if !done.text.trim().is_empty() {
                talk.push(Message::Assistant {
                    text: client.redact(&done.text),
                    tool_calls: Vec::new(),
                });
                tell_save_error(talk, on_event);
            }
            talk.measured(base, done.used_tokens);
            return Ok(Outcome {
                answer: done.text,
                turns: turn,
                cut_off: done.finish_reason.as_deref() == Some("length"),
            });
        }
        // 마지막 턴의 도구는 결과를 볼 모델이 없다 — 실행하지 않는다.
        if turn == opts.max_steps {
            break;
        }
        for (i, c) in done.tool_calls.iter_mut().enumerate() {
            if c.id.is_empty() {
                c.id = format!("call_{}_{i}", talk.len());
            }
        }
        let cut_off = done.finish_reason.as_deref() == Some("length");
        let stored = |c: &ToolCall| {
            let c = sendable(c);
            ToolCall {
                arguments: client.redact(&c.arguments),
                ..c
            }
        };
        talk.push(Message::Assistant {
            text: client.redact(&done.text),
            tool_calls: done.tool_calls.iter().map(stored).collect(),
        });
        talk.measured(base, done.used_tokens);
        for (i, call) in done.tool_calls.iter().enumerate() {
            on_event(Event::ToolStart(call));
            let mut same = 0;
            let result = if cut_off {
                ToolResult::failed(
                    "실행하지 않았습니다 — 답이 길이 상한에 잘렸습니다. 인자를 작게 나눠 다시 부르세요",
                )
            } else if i >= CALLS_PER_TURN_MAX {
                ToolResult::failed(format!(
                    "한 번에 {CALLS_PER_TURN_MAX}개까지만 실행합니다 — 다시 요청하세요"
                ))
            } else {
                let mut r = tools.call(&call.name, &call.arguments).await;
                r.text = client.redact(&r.text);
                same = failures.note(call, r.ok);
                r
            };
            on_event(Event::ToolEnd(call, &result));
            talk.push(Message::Tool {
                call_id: call.id.clone(),
                content: result.text,
            });
            if same >= SAME_FAILURES_MAX {
                return Err(AgentError::SameFailure {
                    tool: call.name.clone(),
                    times: same,
                });
            }
        }
    }
    Err(AgentError::StepLimit(opts.max_steps))
}
