//! 로컬 에이전트가 허용을 묻는 자리 — 줄 단위 터미널이거나 전체 화면이다. 묻는 글과 무엇을 허용으로 보는지는 확인 창마다 하나씩 있는
//! 모듈(`confirm`·`change_confirm`·`mcp_confirm`)이 정한다.

use std::sync::Arc;

use omk_agent::{Change, ChangeAnswer, McpAnswer, McpCall};
use omk_bridge_core::exec::{ConfirmAnswer, ConfirmRequest};

use crate::tty::Tty;
use crate::tui::{self, Answer, Ask, Wire};
use crate::{change_confirm, confirm, mcp_confirm};

#[derive(Clone)]
pub(crate) enum Front {
    Lines(Arc<Tty>),
    Full(Wire),
}

impl Front {
    pub(crate) async fn exec(
        &self,
        req: ConfirmRequest,
        bulk: Option<&str>,
        subagent: Option<&str>,
    ) -> ConfirmAnswer {
        let wire = match self {
            Front::Lines(tty) => return confirm::ask(tty, req, bulk, subagent).await,
            Front::Full(wire) => wire,
        };
        let ask = Ask {
            what: confirm::whole(&req, subagent),
            yes: "실행",
            all: confirm::offers_all(&req, bulk).then_some("이 세션 동안 모두"),
        };
        match tui::ask(wire, ask).await {
            Answer::Yes => ConfirmAnswer::Yes,
            Answer::All => ConfirmAnswer::All,
            Answer::No => ConfirmAnswer::No,
        }
    }

    pub(crate) async fn change(&self, change: Change, subagent: Option<&str>) -> ChangeAnswer {
        let wire = match self {
            Front::Lines(tty) => return change_confirm::ask(tty, change, subagent).await,
            Front::Full(wire) => wire,
        };
        let ask = Ask {
            what: change_confirm::described(&change, subagent),
            yes: "허용",
            all: Some("이 세션 동안 파일 변경 모두"),
        };
        match tui::ask(wire, ask).await {
            Answer::Yes => ChangeAnswer::Yes,
            Answer::All => ChangeAnswer::All,
            Answer::No => ChangeAnswer::No,
        }
    }

    pub(crate) async fn mcp(&self, call: &McpCall, subagent: Option<&str>) -> McpAnswer {
        let wire = match self {
            Front::Lines(tty) => return mcp_confirm::ask(tty, call, subagent).await,
            Front::Full(wire) => wire,
        };
        let ask = Ask {
            what: mcp_confirm::whole(call, subagent),
            yes: "허용",
            all: Some("이 세션 동안 이 도구"),
        };
        match tui::ask(wire, ask).await {
            Answer::Yes => McpAnswer::Yes,
            Answer::All => McpAnswer::Always,
            Answer::No => McpAnswer::No,
        }
    }
}
