//! 에이전트 루프.

use std::fmt;

use omk_api::ApiError;
use serde_json::Value;

use crate::chat::{ChatClient, Message, ToolCall};
use crate::tools::{ToolResult, Tools};

/// 한 턴에 실행하는 도구 호출 수 — 넘는 것은 실행하지 않고 그렇게 알린다.
const CALLS_PER_TURN_MAX: usize = 8;

/// 같은 도구를 같은 인자로 불러 잇달아 이만큼 실패하면 멈춘다.
const SAME_FAILURES_MAX: usize = 3;

const SYSTEM: &str = include_str!("prompt.md");

#[derive(Debug, Clone)]
pub struct AgentOptions {
    pub model: String,
    /// 모델을 부르는 횟수의 상한.
    pub max_steps: usize,
    pub stream: bool,
}

/// 진행 알림 — 글은 모두 믿지 않는 입력이다.
#[derive(Debug)]
pub enum Event<'a> {
    Text(&'a str),
    /// 모델의 한 턴이 끝났다.
    TurnEnd,
    ToolStart(&'a ToolCall),
    ToolEnd(&'a ToolCall, &'a ToolResult),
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

/// 질문 하나를 끝까지 돌린다. 도중에 버리면 모델 호출은 끊기고 실행 중인 명령은 그룹째 끝난다.
pub async fn run(
    client: &ChatClient,
    tools: &Tools,
    opts: &AgentOptions,
    question: &str,
    on_event: &mut (dyn FnMut(Event<'_>) + Send),
) -> Result<Outcome, AgentError> {
    let defs = Tools::definitions();
    let mut messages = vec![
        Message::System(SYSTEM.to_owned()),
        Message::User(question.to_owned()),
    ];
    let mut failures = Failures::default();
    for turn in 1..=opts.max_steps {
        let mut done = client
            .complete(&opts.model, &messages, &defs, opts.stream, &mut |t| {
                on_event(Event::Text(t));
            })
            .await?;
        on_event(Event::TurnEnd);
        if done.tool_calls.is_empty() {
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
                c.id = format!("call_{turn}_{i}");
            }
        }
        let cut_off = done.finish_reason.as_deref() == Some("length");
        messages.push(Message::Assistant {
            text: done.text,
            tool_calls: done.tool_calls.iter().map(sendable).collect(),
        });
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
            messages.push(Message::Tool {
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
