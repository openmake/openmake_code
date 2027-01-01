//! 로컬 에이전트 루프(실험, 4단계) — 메시지 → 모델 → 도구 호출 → 결과를 붙여 다시 모델. 도구 호출이 없으면 끝난다.
//!
//! 서버가 턴을 모는 기존 작업(`openmake-code "목표"`)과 별개다. 여기서는 루프가 이 PC 에서 돌고, 서버는 모델 호출
//! (`/api/v1/chat/completions` 원본 호출 모드)만 맡는다.
//!
//! - 도구는 [`BridgeCore`](omk_bridge_core::core::BridgeCore) 를 거친다. 파일 변경은 [`ChangePolicy`], 셸 실행은 코어의 확인을 지나야 한다.
//! - 모델 글과 도구 결과는 믿지 않는 입력이다 — 크기를 자르고, 화면에 찍는 쪽은 `omk_bridge_host::visible` 을 거친다.
//! - 대화는 [`Conversation`] 이 들고 있고, 컨텍스트가 차면 줄여 보낸다([`compact`]). 원문은 [`load`] 로 다시 읽을 수 있는 줄(JSONL)로 나간다.
//! - 외부 도구 서버는 사용자 설정에만 있고([`McpServers`]) 부를 때마다 묻는다([`McpPolicy`]). 받은 저장소의 `AGENTS.md` 는 글로만 쓴다([`Guide`]).
//! - 실행의 신호를 증거 이벤트로 바꾼다([`Evidence`]) — 글은 싣지 않는다. 쓰는 쪽이 켰을 때만 만든다.
//! - `task` 로 맡긴 일은 새 대화에서 돈다([`Subagent`]). 하위 에이전트는 다시 맡기지 못한다.
//! - 런타임을 소유하지 않는다. 도구는 시간·I/O 가 켜진 tokio 런타임을 요구한다(`BridgeCore`).

mod again;
mod agents;
mod browse;
mod change;
mod chat;
mod compact;
mod conversation;
mod diff;
mod evidence;
mod extras;
mod frontmatter;
mod guidance;
mod guide;
mod mask;
mod mcp;
mod paths;
mod probe;
mod read;
mod received;
mod record;
#[cfg(test)]
mod record_tests;
mod redact;
mod repeat;
mod run;
mod server;
mod server_url;
mod skill;
mod spec;
mod sse;
mod strict;
mod todo;
mod told_count;
mod tools;
mod undo;

pub use agents::{Access, Asker, Subagent};
pub use browse::{Body, Entry, Found, Listed, Unread};
pub use change::{
    Change, ChangeAnswer, ChangeConfirm, ChangeKind, ChangePolicy, ChangeTold, ToldChange,
    told_change,
};
pub use chat::{
    ChatClient, Completion, Message, Model, Reach, Reached, Tally, ToolCall, Whole,
    external_provider, find_model,
};
pub use compact::Compacted;
pub use conversation::{
    Called, Conversation, Ending, FILES_MOVED, Finish, Halt, How, Journal, Settled, Speaker, Told,
};
pub use diff::{Diff as LineDiff, DiffLine, diff as line_diff};
pub use evidence::{Asked, Began, Clock, Evidence, EvidenceSink};
pub use extras::ExtraTools;
pub use frontmatter::{FRONTMATTER_MAX, Frontmatter, Unparsed, split_frontmatter};
pub use guidance::{GUIDANCE_ITEM_MAX_BYTES, Guidance, GuidanceSlot};
pub use guide::{GUIDE_MAX_BYTES, Guide, instructions};
pub use mask::{Mask, model_name};
pub use mcp::{
    McpAnswer, McpCall, McpConfirm, McpGrant, McpPolicy, McpServers, McpState, McpStatus,
    McpTrouble,
};
pub use received::{Place, Received, Withdrawn};
pub use record::{Header, Loaded, load};
pub use redact::Redactor;
pub use run::{AgentError, AgentOptions, Event, Outcome, compact, overhead, run, usage};
pub use server::{ServerEvent, ServerHook, ServerStatus};
pub use server_url::{FoundUrl, find_urls, is_exposed};
pub use skill::{Origin, Skill, SkillNotice, SkillWhy, scan_skills};
pub use todo::{TodoItem, TodoState};
pub use told_count::{ToldCount, told_count};
pub use tools::{Cause, Commands, ToolResult, Tools, exit_code, was_rejected};
pub use undo::{ChangeLog, ChangeRecord, Restored};
