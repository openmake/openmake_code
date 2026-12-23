//! 컨텍스트 압축 — 1차로 오래된 도구 결과를 줄이고, 그래도 넘으면 2차로 앞부분을 모델의 요약 하나로 바꾼다. 원문은 [`Conversation`] 과 세션
//! 파일에 남는다.

use crate::chat::{ChatClient, Message};
use crate::conversation::{Conversation, text_tokens, tokens_of};
use crate::run::{AgentError, AgentOptions, Event, tell_save_error};
use crate::tools::{Tools, cut_middle};

/// 그대로 두는 최근 모델 턴의 수.
const KEEP_TURNS: usize = 4;
/// 요약에 넘기는 도구 결과·인자 하나의 상한(bytes).
const PART_MAX_BYTES: usize = 2000;
const PROMPT: &str = include_str!("compact.md");

/// 압축 한 번의 결과(토큰 수는 어림).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compacted {
    pub before: usize,
    pub after: usize,
    pub summarized: bool,
}

/// 이만큼 차면 압축한다 — 나머지는 모델의 답이 쓴다.
fn limit(opts: &AgentOptions) -> usize {
    opts.context_tokens / 4 * 3
}

pub(crate) fn definitions_tokens() -> usize {
    Tools::definitions()
        .iter()
        .map(|d| text_tokens(&d.to_string()))
        .sum()
}

/// 요약할 글 — 도구 호출이 든 메시지 열을 그대로 보내면 모델이 이어서 일하려 한다.
fn transcript(messages: &[Message], max_bytes: usize) -> String {
    let mut parts = Vec::new();
    for m in messages {
        match m {
            Message::System(_) => {}
            Message::User(t) => parts.push(format!("## user\n{t}")),
            Message::Assistant { text, tool_calls } => {
                parts.push(format!("## assistant\n{text}"));
                for c in tool_calls {
                    let args = cut_middle(&c.arguments, PART_MAX_BYTES);
                    parts.push(format!("## tool call: {}\n{args}", c.name));
                }
            }
            Message::Tool { content, .. } => {
                let content = cut_middle(content, PART_MAX_BYTES);
                parts.push(format!("## tool result\n{content}"));
            }
        }
    }
    cut_middle(&parts.join("\n\n"), max_bytes)
}

/// `at` 앞을 요약으로 바꾼다. 쓸 만한 요약을 받지 못했으면 그대로 두고 `false`.
async fn summarize(
    client: &ChatClient,
    opts: &AgentOptions,
    talk: &mut Conversation,
    at: usize,
    on_event: &mut (dyn FnMut(Event<'_>) + Send),
) -> Result<bool, AgentError> {
    on_event(Event::Summarizing);
    let old = talk.messages_before(at);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    // 한글은 3 bytes 가 토큰 하나쯤이다.
    let max_bytes = (limit(opts) as f64 / talk.scale().max(1.0)) as usize * 3;
    let ask = [
        Message::System(PROMPT.to_owned()),
        Message::User(transcript(&old, max_bytes)),
    ];
    let done = client
        .complete(&opts.model, &ask, &[], opts.stream, &mut |_| {})
        .await?;
    let text = client.redact(done.text.trim());
    if text.is_empty() || text_tokens(&text) >= tokens_of(&old) {
        return Ok(false);
    }
    talk.summarize(at, text);
    Ok(true)
}

async fn squeeze(
    client: &ChatClient,
    opts: &AgentOptions,
    talk: &mut Conversation,
    asked: bool,
    on_event: &mut (dyn FnMut(Event<'_>) + Send),
) -> Result<Option<Compacted>, AgentError> {
    let base = definitions_tokens();
    let limit = limit(opts);
    let before = talk.tokens(base);
    if !asked && before <= limit {
        return Ok(None);
    }
    let (mut changed, mut summarized) = (false, false);
    if let Some(at) = talk.recent(KEEP_TURNS) {
        changed = talk.trim(at);
        // 앞부분이 작으면 요약해도 줄지 않는다 — 턴마다 요약을 되풀이하지 않게.
        let worth = || tokens_of(&talk.messages_before(at)) >= limit / 4;
        if talk.can_summarize(at) && (asked || (talk.tokens(base) > limit && worth())) {
            summarized = summarize(client, opts, talk, at, on_event).await?;
        }
    }
    if talk.tokens(base) > limit {
        changed |= talk.trim_to_fit(base, limit);
    }
    tell_save_error(talk, on_event);
    if !changed && !summarized {
        return Ok(None);
    }
    let done = Compacted {
        before,
        after: talk.tokens(base),
        summarized,
    };
    on_event(Event::Compacted(done));
    Ok(Some(done))
}

/// 임계를 넘었을 때만 압축한다.
pub(crate) async fn fit(
    client: &ChatClient,
    opts: &AgentOptions,
    talk: &mut Conversation,
    on_event: &mut (dyn FnMut(Event<'_>) + Send),
) -> Result<(), AgentError> {
    squeeze(client, opts, talk, false, on_event).await.map(drop)
}

/// 사용자가 시킨 압축 — 크기와 상관없이 한다. 줄일 것이 없으면 `None`. 도중에 버리면 요약은 적용되지 않는다.
pub async fn compact(
    client: &ChatClient,
    opts: &AgentOptions,
    talk: &mut Conversation,
    on_event: &mut (dyn FnMut(Event<'_>) + Send),
) -> Result<Option<Compacted>, AgentError> {
    squeeze(client, opts, talk, true, on_event).await
}
