//! 대화가 지금 쓸 수 있는 도구를 화면의 값으로 — 내장 도구의 묶음, MCP 서버와 그 도구, 스킬. 이미 아는 것만 읽는다. 서버를 띄우거나 묻지 않는다.
//!
//! 서버의 주소·명령줄·환경 변수와 서버가 준 오류의 글은 내보내지 않는다 — 까닭은 종류([`McpTrouble`])로만 고른다.

use omk_agent::{Commands, McpState, McpTrouble, Tools};
use omk_bridge_host::visible;
use serde::Serialize;

use crate::key;
use crate::l10n::{Given, Line, Strings, Text, Told};
use crate::look::Look;
use crate::said;

/// 서버마다의 도구, 서버, 스킬을 각각 이만큼까지 준다.
const LIST_MAX: usize = 200;
/// 이름 하나의 글자.
const NAME_MAX: usize = 80;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ToolList {
    pub accepted: bool,
    /// 받지 않은 까닭. 화면의 언어로 되어 있다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 묶음의 이름 — 문구의 키다.
    pub builtin: Vec<&'static str>,
    pub mcp: Vec<Server>,
    pub skills: Vec<Named>,
    /// 서버나 스킬이 더 있다.
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    pub name: String,
    /// 모델이 스스로 부르지 못한다 — 사람이 직접 부를 때만 된다.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub direct: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Server {
    pub name: String,
    pub state: ServerState,
    pub tools: Vec<String>,
    pub more: bool,
    /// 쓰지 못하는 까닭.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<Line>,
}

/// 대화는 서버를 다 띄운 뒤에 열린다 — 띄우는 중인 서버는 여기서 보이지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerState {
    On,
    /// 설정에서 꺼 두었다.
    Off,
    /// 받은 서버를 허락하지 않았다.
    Denied,
    /// 띄우지 못했거나, 띄운 뒤 연결이 끊겼다.
    Failed,
}

/// 머리에 싣는 수.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Count {
    /// 연결된 MCP 서버.
    pub on: usize,
    /// 쓰지 못하는 MCP 서버. 꺼 둔 것과 허락하지 않은 것은 세지 않는다.
    pub bad: usize,
}

impl Count {
    pub fn of(look: &omk_desk::desk::Look) -> Count {
        let mut out = Count::default();
        for (_, state, _) in servers(look) {
            match state {
                ServerState::On => out.on += 1,
                ServerState::Failed => out.bad += 1,
                ServerState::Off | ServerState::Denied => {}
            }
        }
        out
    }
}

impl ToolList {
    pub fn refused(text: String) -> ToolList {
        ToolList {
            text: Some(text),
            ..ToolList::default()
        }
    }

    pub async fn read(look: Look) -> ToolList {
        let tools = &look.desk.tools;
        let all = servers(&look.desk);
        let skills = tools.skills();
        ToolList {
            accepted: true,
            text: None,
            builtin: builtin(&look.desk),
            more: all.len() > LIST_MAX || skills.len() > LIST_MAX,
            mcp: (all.into_iter().take(LIST_MAX))
                .map(|(name, state, why)| {
                    let names = match (state, tools.mcp()) {
                        (ServerState::On, Some(m)) => m.tool_names(&name),
                        _ => Vec::new(),
                    };
                    Server {
                        state,
                        more: names.len() > LIST_MAX,
                        tools: (names.into_iter().take(LIST_MAX))
                            .map(|n| shown(tools, n))
                            .collect(),
                        why: why.map(|w| w.line(&look.strings)),
                        name: shown(tools, &name),
                    }
                })
                .collect(),
            skills: (skills.into_iter().take(LIST_MAX))
                .map(|s| Named {
                    name: shown(tools, &s.id),
                    direct: s.hidden,
                })
                .collect(),
        }
    }
}

enum Why {
    Told(Told),
    Said(omk_desk::front::Said),
}

impl Why {
    fn line(&self, s: &Strings) -> Line {
        match self {
            Why::Told(t) => s.line(t),
            Why::Said(t) => said::line(t, s),
        }
    }
}

/// 받은 글이다 — 아는 비밀을 가리고, 자른 뒤 숨은 글자와 방향 문자를 드러낸다.
fn shown(tools: &Tools, name: &str) -> String {
    let name = tools.clean(name);
    let cut = match name.char_indices().nth(NAME_MAX) {
        Some((at, _)) => format!("{}…", name.get(..at).unwrap_or_default()),
        None => name,
    };
    visible::name_plain(&cut)
}

fn builtin(look: &omk_desk::desk::Look) -> Vec<&'static str> {
    let extra = look.tools.extras();
    let commands = look.tools.commands() != Commands::Refused;
    [
        (true, key!("chat.tools.files")),
        (commands, key!("chat.tools.commands")),
        (commands && extra.server, key!("chat.tools.servers")),
        (look.subagents, key!("chat.tools.subagents")),
        (extra.todo, key!("chat.tools.todo")),
        (extra.skill, key!("chat.tools.skills")),
    ]
    .into_iter()
    .filter_map(|(on, key)| on.then_some(key))
    .collect()
}

/// 띄운 것이 먼저, 띄우지 않은 것이 뒤다. 이름은 받은 그대로다.
fn servers(look: &omk_desk::desk::Look) -> Vec<(String, ServerState, Option<Why>)> {
    let status = look.tools.mcp().map(|m| m.status()).unwrap_or_default();
    let started = status.into_iter().map(|s| {
        let (state, why) = match s.state {
            McpState::Off => (ServerState::Off, None),
            McpState::Up { lost: false, .. } => (ServerState::On, None),
            McpState::Up { .. } => (ServerState::Failed, Some(told(key!("said.mcpLost")))),
            McpState::Failed { trouble, .. } => (ServerState::Failed, Some(failed(trouble))),
        };
        (s.name, state, why.map(Why::Told))
    });
    let unused = look.unused.iter().map(|u| {
        let state = match u.refused {
            true => ServerState::Denied,
            false => ServerState::Failed,
        };
        (u.name.clone(), state, Some(Why::Said(u.why.clone())))
    });
    started.chain(unused).collect()
}

fn told(key: &'static str) -> Told {
    Told {
        text: Text::key(key),
        given: Vec::new(),
    }
}

fn failed(trouble: McpTrouble) -> Told {
    match trouble {
        McpTrouble::Setting => told(key!("said.mcpSetting")),
        McpTrouble::NoProgram => told(key!("said.mcpNoProgram")),
        McpTrouble::NotStarted => told(key!("said.mcpNotStarted")),
        McpTrouble::Unreachable => told(key!("said.mcpUnreachable")),
        McpTrouble::Slow => told(key!("said.mcpSlow")),
        McpTrouble::Ended => told(key!("said.mcpEnded")),
        McpTrouble::Refused(code) => Told {
            given: vec![Given::Got(None, format!("HTTP {code}"))],
            ..told(key!("said.mcpRefused"))
        },
        McpTrouble::Answer => told(key!("said.mcpAnswer")),
    }
}
