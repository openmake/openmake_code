//! 로컬 에이전트 루프(실험, 2단계) — 메시지 → 모델 → 도구 호출 → 결과를 붙여 다시 모델. 도구 호출이 없으면 끝난다.
//!
//! 서버가 턴을 모는 기존 작업(`openmake-code "목표"`)과 별개다. 여기서는 루프가 이 PC 에서 돌고, 서버는 모델 호출
//! (`/api/v1/chat/completions` 원본 호출 모드)만 맡는다.
//!
//! - 도구는 [`BridgeCore`](omk_bridge_core::core::BridgeCore) 를 거친다. 파일 변경은 [`ChangePolicy`], 셸 실행은 코어의 확인을 지나야 한다.
//! - 모델 글과 도구 결과는 믿지 않는 입력이다 — 크기를 자르고, 화면에 찍는 쪽은 `omk_bridge_host::visible` 을 거친다.
//! - 런타임을 소유하지 않는다. 도구는 시간·I/O 가 켜진 tokio 런타임을 요구한다(`BridgeCore`).

mod change;
mod chat;
mod diff;
mod paths;
mod run;
mod spec;
mod sse;
mod tools;

pub use change::{Change, ChangeAnswer, ChangeConfirm, ChangeKind, ChangePolicy};
pub use chat::{ChatClient, Completion, Message, Model, ToolCall};
pub use diff::DiffLine;
pub use run::{AgentError, AgentOptions, Event, Outcome, run};
pub use tools::{ToolResult, Tools};
