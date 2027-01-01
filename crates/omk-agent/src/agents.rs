//! 누가 무엇을 쓸 수 있는가 — 도구 범위([`Access`]), 하위 에이전트의 종류([`Subagent`])와 `task` 도구, 시스템 프롬프트 고르기.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use omk_bridge_core::platform::Platform;
use serde_json::{Map, Value};

use crate::guidance::Guidance;
use crate::run::AgentOptions;
use crate::spec;

const BUILD_PROMPT: &str = include_str!("prompt.md");
const PLAN_PROMPT: &str = include_str!("plan.md");
const EXPLORE_PROMPT: &str = include_str!("explore.md");
/// 하위 에이전트의 프롬프트 뒤에 붙는 글.
const SUBAGENT_NOTE: &str = "\n\nYou are a subagent: another agent gave you this task and the user does not see your messages. You do not know the earlier conversation. Only your final message is returned to that agent, so put everything it needs there, with file paths and line numbers. You cannot ask questions; if something is unclear, choose the most cautious reading and say so.";

const EXPLORE_STEPS: usize = 20;
const GENERAL_STEPS: usize = 30;

/// 모델에 내는 도구의 범위.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Access {
    #[default]
    Full,
    /// 파일을 읽고 찾는 것만 — 쓰기·실행·MCP·`task` 는 정의에도 없고, 불러도 거절한다.
    ReadOnly,
}

impl Access {
    /// 이 범위로 도는 주 에이전트를 서버에 알릴 이름(RSI).
    pub fn agent_id(self) -> &'static str {
        match self {
            Access::Full => "build",
            Access::ReadOnly => "plan",
        }
    }
}

/// 하위 에이전트의 종류 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subagent {
    /// `task` 의 `agent` 값.
    pub name: String,
    /// 언제 쓰는지 — 부모 모델이 읽는다.
    pub description: String,
    /// 시스템 프롬프트 뒤에 덧붙일 글(비어도 된다).
    pub prompt: String,
    pub access: Access,
    /// 없으면 부모와 같은 모델.
    pub model: Option<String>,
    /// `model` 의 컨텍스트 크기 — 없으면 부모와 같은 값.
    pub context_tokens: Option<usize>,
    /// 모델을 부르는 횟수의 상한.
    pub max_steps: usize,
}

impl Subagent {
    /// 기본 종류 둘.
    pub fn defaults() -> Vec<Subagent> {
        let kind = |name: &str, description: &str, access, max_steps| Subagent {
            name: name.to_owned(),
            description: description.to_owned(),
            prompt: String::new(),
            access,
            model: None,
            context_tokens: None,
            max_steps,
        };
        vec![
            kind(
                "explore",
                "Finds and reads code to answer a question. It cannot change files or run commands.",
                Access::ReadOnly,
                EXPLORE_STEPS,
            ),
            kind(
                "general",
                "Carries out a self-contained task with the same tools as you.",
                Access::Full,
                GENERAL_STEPS,
            ),
        ]
    }
}

/// 지금 허용을 묻는 것이 하위 에이전트인가 — 확인 창을 만드는 쪽과 [`Tools`](crate::Tools) 가 하나를 나눠 갖는다. 셸 확인은 코어가 부르므로
/// 물음에 실어 보낼 자리가 없다. 도구는 한 번에 하나씩 돌아 값이 섞이지 않는다.
#[derive(Clone, Default)]
pub struct Asker(Arc<Mutex<Option<String>>>, Arc<Mutex<Waits>>);

/// 지금까지 사용자에게 물은 것.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Waits {
    pub(crate) asked: usize,
    /// 답을 기다린 시간.
    pub(crate) took: Duration,
}

/// 묻는 동안 쥐는 것 — 버리면 기다린 시간을 더한다.
pub struct Waiting(Asker, Instant);

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut waits = self.0.1.lock().unwrap_or_else(PoisonError::into_inner);
        waits.asked += 1;
        waits.took += self.1.elapsed();
    }
}

impl Asker {
    /// 하위 에이전트의 이름 — 부모가 묻는 것이면 `None`.
    pub fn subagent(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 이제 사용자에게 묻는다. 답을 받을 때까지 쥔다. 물을 수 없어 스스로 거절하는 때에는 부르지 않는다.
    pub fn waiting(&self) -> Waiting {
        Waiting(self.clone(), Instant::now())
    }

    pub(crate) fn waits(&self) -> Waits {
        *self.1.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, who: Option<String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = who;
    }

    /// 돌려준 값을 버릴 때까지 하위 에이전트가 묻는 것이다 — 도중에 멈춰도 풀린다.
    pub(crate) fn enter(&self, name: &str) -> Entered {
        self.set(Some(name.to_owned()));
        Entered(self.clone())
    }
}

pub(crate) struct Entered(Asker);

impl Drop for Entered {
    fn drop(&mut self) {
        self.0.set(None);
    }
}

/// 이 프로그램이 도는 곳.
const HERE: Platform = if cfg!(windows) {
    Platform::Win32
} else if cfg!(target_os = "macos") {
    Platform::Darwin
} else {
    Platform::Linux
};

/// `exec` 를 어디에서 무엇이 돌리는가 — [`omk_bridge_core::platform::shell_invocation`] 과 같아야 한다.
fn shell_note(platform: Platform) -> &'static str {
    match platform {
        Platform::Win32 => {
            "\n\nThis computer runs Windows. `exec` runs the command with cmd.exe, so write cmd syntax. Unix tools such as head, grep, sed and cat may be missing. Long output is shortened for you, so do not add `| head`."
        }
        Platform::Darwin => {
            "\n\nThis computer runs macOS. `exec` runs the command with /bin/bash. Long output is shortened for you, so do not add `| head`."
        }
        Platform::Linux => {
            "\n\nThis computer runs Linux. `exec` runs the command with /bin/bash. Long output is shortened for you, so do not add `| head`."
        }
    }
}

/// 명령까지 돌릴 수 있는 루프의 기본 지시문.
pub(crate) fn build_prompt() -> String {
    format!("{BUILD_PROMPT}{}", shell_note(HERE))
}

/// 한 루프의 시스템 프롬프트. 지침은 맨 끝이다 — 지침 글이 자기 끝을 흉내 내도 그 뒤에 오는 우리 글이 없다. 서버의 지침은 그 앞이다(한 줄에
/// 하나라 구획을 흉내 내지 못한다).
pub(crate) fn system(
    opts: &AgentOptions,
    sub: Option<&Subagent>,
    guidance: Option<&Guidance>,
    extra: &str,
) -> String {
    let access = sub.map_or(opts.access, |s| s.access);
    let mut text = match (sub, access) {
        (_, Access::Full) => build_prompt(),
        (None, Access::ReadOnly) => PLAN_PROMPT.to_owned(),
        (Some(_), Access::ReadOnly) => EXPLORE_PROMPT.to_owned(),
    };
    if !extra.is_empty() {
        text.push_str("\n\n");
        text.push_str(extra);
    }
    if let Some(s) = sub {
        text.push_str(SUBAGENT_NOTE);
        if !s.prompt.is_empty() {
            text.push_str("\n\n");
            text.push_str(&s.prompt);
        }
    }
    if let Some(g) = guidance {
        text.push_str(&g.section());
    }
    text.push_str(&opts.instructions);
    text
}

/// `task` 의 정의 — 종류가 없으면 내지 않는다.
pub(crate) fn task_definition(kinds: &[Subagent]) -> Option<Value> {
    if kinds.is_empty() {
        return None;
    }
    let names: Vec<&str> = kinds.iter().map(|k| k.name.as_str()).collect();
    let mut description = "Give a self-contained task to a subagent and get its final report. It starts a new conversation and sees only `prompt`, so include the goal, the relevant paths and what to report. Use it for work whose details you do not need to keep, such as a broad search. Subagents:".to_owned();
    for k in kinds {
        description.push_str(&format!("\n- {}: {}", k.name, k.description));
    }
    let mut def = spec::definition(&spec::TASK_SPEC);
    def["function"]["description"] = description.into();
    def["function"]["parameters"]["properties"]["agent"]["enum"] = names.into();
    Some(def)
}

/// `task` 의 인자 — (종류, 맡길 일).
pub(crate) fn parse_task<'k>(
    kinds: &'k [Subagent],
    arguments: &str,
) -> Result<(&'k Subagent, String), String> {
    let args: Map<String, Value> = spec::check(&spec::TASK_SPEC, arguments)?;
    let name = spec::text(&args, "agent");
    let kind = kinds.iter().find(|k| k.name == name).ok_or_else(|| {
        let names: Vec<&str> = kinds.iter().map(|k| k.name.as_str()).collect();
        format!("없는 하위 에이전트입니다 — 있는 것: {}", names.join(", "))
    })?;
    Ok((kind, spec::text(&args, "prompt").to_owned()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use omk_bridge_core::platform::shell_invocation;

    use super::*;

    #[test]
    fn the_model_is_told_which_shell_runs_its_commands() {
        for p in [Platform::Win32, Platform::Darwin, Platform::Linux] {
            let shell = shell_invocation("", p, None).file;
            assert!(shell_note(p).contains(&format!("with {shell}")), "{p:?}");
        }
        let opts = |access| AgentOptions {
            access,
            ..AgentOptions::default()
        };
        let told = |access| system(&opts(access), None, None, "extra").contains(shell_note(HERE));
        assert!(told(Access::Full));
        // 계획 모드에는 `exec` 가 없다.
        assert!(!told(Access::ReadOnly));
    }
}
