//! 에이전트 루프.

use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use omk_api::ApiError;
use serde_json::Value;

use crate::again;
use crate::agents::{self, Access, Subagent};
use crate::change::Change;
use crate::chat::{ChatClient, Message, Tally, ToolCall, Whole, is_object};
use crate::compact::{self, Compacted};
use crate::conversation::{Conversation, Halt, How, Settled, text_tokens};
use crate::extras::MAIN_ONLY;
use crate::guidance::{Guidance, GuidanceSlot};
use crate::repeat::{self, Repeat, Repeats};
use crate::spec::TASK;
use crate::todo::{TODO, TodoItem};
use crate::tools::{Cause, ToolResult, Tools};

/// 한 턴에 실행하는 도구 호출 수 — 넘는 것은 실행하지 않고 그렇게 알린다.
const CALLS_PER_TURN_MAX: usize = 8;

#[derive(Debug, Clone, Default)]
pub struct AgentOptions {
    pub model: String,
    /// 모델을 부르는 횟수의 상한.
    pub max_steps: usize,
    pub stream: bool,
    /// 모델의 컨텍스트 크기(토큰) — 3/4 이 차면 압축한다.
    pub context_tokens: usize,
    /// 계획 모드면 [`Access::ReadOnly`].
    pub access: Access,
    /// 시스템 프롬프트 끝에 붙일 글([`instructions`](crate::instructions)).
    pub instructions: String,
    /// 서버가 준 지침 — 하위 에이전트에는 넣지 않는다.
    pub guidance: GuidanceSlot,
    /// `task` 로 부를 수 있는 것 — 비면 `task` 를 내지 않는다.
    pub subagents: Vec<Subagent>,
}

/// 진행 알림 — 글은 모두 믿지 않는 입력이다.
#[derive(Debug)]
#[non_exhaustive]
pub enum Event<'a> {
    Text(&'a str),
    /// 모델의 한 턴이 끝났다.
    TurnEnd,
    ToolStart(&'a ToolCall),
    /// 방금 호출이 파일을 바꿨다 — `ToolEnd` 바로 앞.
    Changed(&'a Change),
    /// 할 일 목록이 바뀌었다 — `ToolEnd` 바로 앞.
    Todo(&'a [TodoItem]),
    ToolEnd(&'a ToolCall, &'a ToolResult),
    /// 서버가 너무 잦다고 해 이만큼(초) 기다렸다가 다시 부른다.
    Waiting(u64),
    /// 앞부분의 요약을 모델에게 맡겼다 — 시간이 걸린다.
    Summarizing,
    Compacted(Compacted),
    /// 대화를 저장하지 못했다 — 이 뒤로는 저장하지 않는다.
    NotSaved(&'a str),
    /// 지금까지의 대화가 쓰는 컨텍스트(토큰 어림) — 모델이 답할 때마다.
    Used(usize),
    /// 이번 모델 호출부터 이 서버 지침을 넣는다 — 바뀌었을 때만. 빠진 것은 알리지 않는다.
    Guided(&'a Guidance),
    /// 하위 에이전트(이름)의 진행. 그 안에 다시 `Task` 는 없다.
    Task(&'a str, &'a Event<'a>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub answer: String,
    pub turns: usize,
    /// 모델의 길이 상한에 걸려 답이 잘렸다.
    pub cut_off: bool,
    /// 이 질문에서 모델이 한 말이 도구만 부른 것, 하위 에이전트와 요약의 것까지 모두 온전한가 — 가장 믿지 못할 것을 따른다.
    pub whole: Whole,
    /// 답이 비었으면 그 까닭 — 모르면 `None`.
    pub why_empty: Option<&'static str>,
}

#[derive(Debug)]
pub enum AgentError {
    Api(ApiError),
    /// 상한까지 불렀는데 모델이 계속 도구를 부른다.
    StepLimit(usize),
    /// 같은 호출이 잇달아 실패했다. `what` 은 그 호출 한 줄이다 — 모델이 준 글이고, 키는 가렸다.
    SameFailure {
        what: String,
        times: usize,
    },
    /// 이미 본 결과만 잇달아 나왔다.
    SameResult {
        what: String,
        times: usize,
    },
}

impl AgentError {
    /// 엔진이 스스로 멈춘 것이면 그 까닭.
    pub fn halt(&self) -> Option<Halt> {
        match self {
            AgentError::Api(_) => None,
            AgentError::StepLimit(_) => Some(Halt::StepLimit),
            AgentError::SameFailure { .. } => Some(Halt::SameFailure),
            AgentError::SameResult { .. } => Some(Halt::SameResult),
        }
    }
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
            AgentError::SameFailure { what, times } => {
                write!(f, "같은 호출이 잇달아 {times}번 실패해 멈췄습니다: {what}")
            }
            AgentError::SameResult { what, times } => {
                write!(f, "같은 결과만 잇달아 {times}번 나와 멈췄습니다: {what}")
            }
        }
    }
}

impl std::error::Error for AgentError {}

/// 요청에 적을 수 있는 도구 이름의 길이.
const NAME_MAX: usize = 64;

/// 대화에 남길 호출 — 깨진 인자나 이름에 쓸 수 없는 글자를 되돌려 보내면 서버가 요청 전체를 거절할 수 있다.
fn sendable(call: &ToolCall) -> ToolCall {
    let known = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let name = call.name.chars().take(NAME_MAX);
    let name: String = name.map(|c| if known(c) { c } else { '_' }).collect();
    ToolCall {
        name: if name.is_empty() {
            "unknown".to_owned()
        } else {
            name
        },
        arguments: if is_object(&call.arguments) {
            call.arguments.clone()
        } else {
            "{}".to_owned()
        },
        ..call.clone()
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

/// 한 루프가 쓰는 것 한 벌.
pub(crate) struct Runner<'a> {
    pub(crate) client: &'a ChatClient,
    pub(crate) tools: &'a Tools,
    pub(crate) opts: &'a AgentOptions,
    sub: Option<&'a Subagent>,
    /// 이 질문의 것 — 하위 에이전트도 같은 것을 쓴다.
    pub(crate) tally: &'a Tally,
}

type Running<'a> = Pin<Box<dyn Future<Output = Result<Outcome, AgentError>> + Send + 'a>>;

impl<'a> Runner<'a> {
    fn access(&self) -> Access {
        self.sub.map_or(self.opts.access, |s| s.access)
    }

    /// 맡길 수 있는 것 — 하위 에이전트와 계획 모드에는 없다.
    fn subagents(&self) -> &'a [Subagent] {
        if self.sub.is_none() && self.access() == Access::Full {
            &self.opts.subagents
        } else {
            &[]
        }
    }

    fn definitions(&self) -> Vec<Value> {
        let mut defs = self
            .tools
            .definitions(self.access(), self.opts.context_tokens);
        if self.sub.is_some() {
            defs.retain(|d| {
                !d["function"]["name"]
                    .as_str()
                    .is_some_and(|n| MAIN_ONLY.contains(&n))
            });
        }
        defs.extend(agents::task_definition(self.subagents()));
        defs
    }

    /// 모델이나 세션 파일로 가는 글에서 API 키와 MCP 설정의 비밀을 가린다.
    fn hide(&self, text: &str) -> String {
        self.tools.hide(self.client.redact(text))
    }

    /// 지금 넣을 서버 지침.
    fn guidance(&self) -> Option<Arc<Guidance>> {
        match self.sub {
            None => self.opts.guidance.get(),
            Some(_) => None,
        }
    }

    fn system(&self, guidance: Option<&Guidance>) -> String {
        self.hide(&agents::system(
            self.opts,
            self.sub,
            guidance,
            &self.tools.extra_prompt(self.access(), self.sub.is_none()),
        ))
    }

    /// `task` 하나(`turn` 은 맡긴 `assistant` 의 기록 번호) — 실패도 부모에게 돌려줄 글이다. 부모의 모델 호출이 아니라서 부모를 멈추지 않는다.
    async fn task(
        &self,
        talk: &Conversation,
        turn: usize,
        call: &ToolCall,
        on_event: &mut (dyn FnMut(Event<'_>) + Send),
    ) -> ToolResult {
        let (kind, prompt) = match agents::parse_task(self.subagents(), &call.arguments) {
            Ok(t) => t,
            Err(e) => return ToolResult::failed(Cause::BadCall, e),
        };
        let opts = AgentOptions {
            model: kind.model.as_ref().unwrap_or(&self.opts.model).clone(),
            max_steps: kind.max_steps,
            context_tokens: kind.context_tokens.unwrap_or(self.opts.context_tokens),
            ..self.opts.clone()
        };
        let child = Runner {
            opts: &opts,
            sub: Some(kind),
            ..*self
        };
        let mut sub_talk = talk.child(turn, &call.id, &kind.name);
        let _asking = self.tools.asker.enter(&kind.name);
        let mut tell = |e: Event<'_>| on_event(Event::Task(&kind.name, &e));
        let done = drive(&child, &mut sub_talk, &prompt, &mut tell).await;
        let why = match done {
            Ok(o) if !o.answer.trim().is_empty() => {
                let cut = if o.cut_off {
                    "\n(길이 상한에 걸려 여기서 잘렸습니다)"
                } else {
                    ""
                };
                return ToolResult::done(format!("{}{cut}", o.answer));
            }
            Ok(o) => o.why_empty.unwrap_or("빈 답을 돌려주었습니다").to_owned(),
            Err(e) => e.to_string(),
        };
        let last = sub_talk
            .last_text()
            .map_or(String::new(), |t| format!("\n마지막으로 한 말:\n{t}"));
        ToolResult::failed(
            Cause::Other,
            format!("하위 에이전트가 끝내지 못했습니다: {why}{last}"),
        )
    }
}

/// 도구 정의의 토큰 수 어림.
fn tokens_of_definitions(defs: &[Value]) -> usize {
    defs.iter().map(|d| text_tokens(&d.to_string())).sum()
}

/// 대화가 비어 있어도 턴마다 보내는 것(시스템 프롬프트·지침·도구 정의)의 토큰 수 어림.
pub fn overhead(client: &ChatClient, tools: &Tools, opts: &AgentOptions) -> usize {
    let me = Runner {
        client,
        tools,
        opts,
        sub: None,
        tally: &Tally::default(),
    };
    tokens_of_definitions(&me.definitions()) + text_tokens(&me.system(me.guidance().as_deref()))
}

/// 다음 질문을 보내기 전의 대화가 쓰는 컨텍스트(토큰 어림) — [`Event::Used`] 와 같은 셈이다.
pub fn usage(
    client: &ChatClient,
    tools: &Tools,
    opts: &AgentOptions,
    talk: &mut Conversation,
) -> usize {
    let me = Runner {
        client,
        tools,
        opts,
        sub: None,
        tally: &Tally::default(),
    };
    talk.set_system(me.system(me.guidance().as_deref()));
    talk.tokens(tokens_of_definitions(&me.definitions()))
}

/// 사용자가 시킨 압축 — 크기와 상관없이 한다. 줄일 것이 없으면 `None`. 도중에 버리면 요약은 적용되지 않는다.
pub async fn compact(
    client: &ChatClient,
    tools: &Tools,
    opts: &AgentOptions,
    talk: &mut Conversation,
    on_event: &mut (dyn FnMut(Event<'_>) + Send),
) -> Result<Option<Compacted>, AgentError> {
    let me = Runner {
        client,
        tools,
        opts,
        sub: None,
        tally: &Tally::default(),
    };
    talk.set_system(me.system(me.guidance().as_deref()));
    let base = tokens_of_definitions(&me.definitions());
    compact::squeeze(&me, base, talk, true, on_event).await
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
    let me = Runner {
        client,
        tools,
        opts,
        sub: None,
        tally: &Tally::default(),
    };
    drive(&me, talk, question, on_event).await
}

/// 하위 에이전트가 같은 루프를 다시 도므로 상자에 담는다.
fn drive<'a>(
    me: &'a Runner<'a>,
    talk: &'a mut Conversation,
    question: &'a str,
    on_event: &'a mut (dyn FnMut(Event<'_>) + Send),
) -> Running<'a> {
    Box::pin(turns(me, talk, question, on_event))
}

async fn turns(
    me: &Runner<'_>,
    talk: &mut Conversation,
    question: &str,
    on_event: &mut (dyn FnMut(Event<'_>) + Send),
) -> Result<Outcome, AgentError> {
    let Runner { client, opts, .. } = *me;
    let defs = me.definitions();
    let base = tokens_of_definitions(&defs);
    let mut guidance = me.guidance();
    talk.set_system(me.system(guidance.as_deref()));
    if let Some(g) = &guidance {
        on_event(Event::Guided(g));
    }
    talk.push_question(question, &opts.model, |t| me.hide(t));
    let mut repeats = Repeats::default();
    for turn in 1..=opts.max_steps {
        // 도는 동안에도 서버가 끄거나 바꿀 수 있다.
        let now = me.guidance();
        if now != guidance {
            guidance = now;
            talk.set_system(me.system(guidance.as_deref()));
            if let Some(g) = &guidance {
                on_event(Event::Guided(g));
            }
        }
        tell_save_error(talk, on_event);
        compact::squeeze(me, base, talk, false, on_event).await?;
        let mut done = again::call(
            client,
            opts,
            &talk.messages(),
            &defs,
            true,
            me.tally,
            on_event,
        )
        .await?;
        on_event(Event::TurnEnd);
        if done.tool_calls.is_empty() {
            // 빈 답은 남기지 않는다 — 빈 assistant 메시지를 받지 않는 서버가 있다.
            if !done.text.trim().is_empty() {
                talk.push(Message::Assistant {
                    text: me.hide(&done.text),
                    tool_calls: Vec::new(),
                });
                tell_save_error(talk, on_event);
            }
            talk.measured(base, done.used_tokens);
            on_event(Event::Used(talk.tokens(base)));
            return Ok(Outcome {
                why_empty: done.why_empty().filter(|_| done.text.trim().is_empty()),
                answer: done.text,
                turns: turn,
                cut_off: done.finish_reason.as_deref() == Some("length"),
                whole: me.tally.worst(),
            });
        }
        // 마지막 턴의 도구는 결과를 볼 모델이 없다 — 실행하지 않는다.
        if turn == opts.max_steps {
            break;
        }
        // 결과는 `id` 로 짝을 찾는다 — 비었거나 겹치면 새로 준다.
        let mut ids = HashSet::new();
        for (i, c) in done.tool_calls.iter_mut().enumerate() {
            if c.id.is_empty() {
                c.id = format!("call_{}_{i}", talk.len());
            }
            while !ids.insert(c.id.clone()) {
                c.id.push('_');
            }
        }
        let cut_off = done.finish_reason.as_deref() == Some("length");
        let asked_at = talk.len();
        let stored = |c: &ToolCall| {
            let c = sendable(c);
            ToolCall {
                arguments: me.hide(&c.arguments),
                ..c
            }
        };
        talk.push(Message::Assistant {
            text: me.hide(&done.text),
            tool_calls: done.tool_calls.iter().map(stored).collect(),
        });
        talk.measured(base, done.used_tokens);
        on_event(Event::Used(talk.tokens(base)));
        for (i, call) in done.tool_calls.iter().enumerate() {
            // 앞 호출의 것이 다음 호출의 것으로 새지 않게 비운다.
            let _ = me.tools.take_change();
            let _ = me.tools.take_todos();
            on_event(Event::ToolStart(call));
            let (began, before) = (Instant::now(), me.tools.asker.waits());
            let mut repeat = Repeat::No;
            let result = if cut_off {
                ToolResult::failed(
                    Cause::BadCall,
                    "실행하지 않았습니다 — 답이 길이 상한에 잘렸습니다. 인자를 작게 나눠 다시 부르세요",
                )
            } else if i >= CALLS_PER_TURN_MAX {
                ToolResult::failed(
                    Cause::BadCall,
                    format!("한 번에 {CALLS_PER_TURN_MAX}개까지만 실행합니다 — 다시 요청하세요"),
                )
            } else {
                let mut r = if me.sub.is_some()
                    && MAIN_ONLY.contains(&call.name.as_str())
                    && me.tools.has_extra(&call.name)
                {
                    ToolResult::failed(Cause::BadCall, "this tool is not available to sub-agents")
                } else if call.name == TASK && !me.subagents().is_empty() {
                    me.task(talk, asked_at, call, on_event).await
                } else if call.name == TODO && me.tools.has_extra(TODO) {
                    // 긴 글은 잘리므로 먼저 가린다 — 잘린 키는 키로 보이지 않는다.
                    let args = me.hide(&call.arguments);
                    me.tools.call(me.access(), &call.name, &args).await
                } else {
                    me.tools
                        .call(me.access(), &call.name, &call.arguments)
                        .await
                };
                if r.cause == Some(Cause::Denied) && me.tools.asker.waits().asked > before.asked {
                    r.cause = Some(Cause::Rejected);
                }
                r.text = me.hide(&r.text);
                repeat = repeats.note(call, &r);
                r
            };
            let change = me.tools.take_change();
            if let Some(change) = &change {
                on_event(Event::Changed(change));
            }
            if let Some(mut items) = me.tools.take_todos() {
                // 세션 파일에 남고 압축 뒤의 요청에 다시 실린다 — 다른 도구 결과처럼 가린다.
                for item in &mut items {
                    item.text = crate::todo::fit(&me.hide(&item.text));
                }
                on_event(Event::Todo(&items));
                talk.set_todos(items);
            }
            let waited = me.tools.asker.waits().took.saturating_sub(before.took);
            let took = began.elapsed().saturating_sub(waited);
            let settled = Settled {
                how: match result.cause {
                    _ if result.ok => How::Done,
                    Some(Cause::Rejected) => How::Denied,
                    _ => How::Failed,
                },
                ms: u64::try_from(took.as_millis()).ok(),
                path: change.map(|c| me.hide(c.changed())),
            };
            on_event(Event::ToolEnd(call, &result));
            let from = me.tools.received(call).filter(|_| result.ok);
            let mut content = result.text;
            if let Repeat::Hint(hint) = &repeat {
                content.push_str(hint);
            }
            let m = Message::Tool {
                call_id: call.id.clone(),
                content,
            };
            talk.push_result(m, from, settled);
            if let Repeat::Failed(times) = repeat {
                return Err(AgentError::SameFailure {
                    what: repeat::shown(&[stored(call)]),
                    times,
                });
            }
        }
        if let Some(times) = repeats.answered() {
            let calls: Vec<ToolCall> = done.tool_calls.iter().map(stored).collect();
            return Err(AgentError::SameResult {
                what: repeat::shown(&calls),
                times,
            });
        }
    }
    Err(AgentError::StepLimit(opts.max_steps))
}
