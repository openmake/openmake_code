//! 컨텍스트 압축 — 1차로 오래된 도구 결과를 줄이고, 그래도 넘으면 2차로 앞부분을 모델의 요약 하나로 바꾼다. 원문은 [`Conversation`] 과 세션
//! 파일에 남는다.

use serde_json::Value;

use crate::again;
use crate::chat::{ChatClient, Message};
use crate::conversation::{Conversation, text_tokens, tokens_of};
use crate::run::{AgentError, AgentOptions, Event, tell_save_error};
use crate::skill::SKILL;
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
/// 요약이 빠뜨려도 이어 가는 데 드는 것 — 할 일, 읽은 스킬과 떠 있는 서버의 이름.
async fn kept(tools: &Tools, talk: &Conversation, at: usize) -> String {
    let mut out = String::new();
    if !talk.todos().is_empty() {
        out.push_str("\n\nCurrent todo list:\n");
        out.push_str(&crate::todo::shown(talk.todos()));
    }
    let mut read: Vec<&str> = Vec::new();
    // 스킬이 없어졌거나 읽지 못했으면 부를 이름이 아니다.
    for s in tools.skills() {
        let this = |(asked, _): (&str, &str)| {
            serde_json::from_str::<Value>(asked).is_ok_and(|v| v["id"] == s.id.as_str())
        };
        let head = format!("[Skill {} from ", s.id);
        // 원문에서 찾는다 — 앞의 요약은 원문을 대신해, 두 번째 요약부터 이름을 잃는다.
        let called = talk
            .asked(at)
            .any(|t| t.lines().any(|l| l.starts_with(&head)));
        if (talk.calls(at, SKILL).any(this) || called) && tools.skill_open(s) {
            read.push(&s.id);
        }
    }
    if !read.is_empty() {
        out.push_str("\n\nSkills read earlier, no longer shown here (read again with the skill tool if still needed): ");
        out.push_str(&read.join(", "));
    }
    // 하위 에이전트에는 `server` 도구가 없다.
    if !talk.is_child() {
        let servers = tools.servers().await;
        let up = servers.iter().filter(|s| s.exited.is_none());
        let up: Vec<&str> = up.map(|s| s.name.as_str()).collect();
        if !up.is_empty() {
            out.push_str("\n\nServers running now (server tool): ");
            out.push_str(&up.join(", "));
        }
    }
    out
}

async fn summarize(
    client: &ChatClient,
    tools: &Tools,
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
    let done = again::call(client, opts, &ask, &[], false, on_event).await?;
    let text = client.redact(done.text.trim());
    if text.is_empty() || text_tokens(&text) >= tokens_of(&old) {
        return Ok(false);
    }
    let text = text + &kept(tools, talk, at).await;
    talk.summarize(at, text);
    Ok(true)
}

/// `asked` 가 아니면 임계를 넘었을 때만 압축한다. `base` 는 도구 정의의 토큰 수. 줄일 것이 없으면 `None`. 도중에 버리면 요약은 적용되지
/// 않는다.
pub(crate) async fn squeeze(
    client: &ChatClient,
    tools: &Tools,
    opts: &AgentOptions,
    base: usize,
    talk: &mut Conversation,
    asked: bool,
    on_event: &mut (dyn FnMut(Event<'_>) + Send),
) -> Result<Option<Compacted>, AgentError> {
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
            summarized = summarize(client, tools, opts, talk, at, on_event).await?;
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
