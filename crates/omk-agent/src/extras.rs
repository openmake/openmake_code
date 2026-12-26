//! 기본 도구 밖에 켜서 쓰는 도구(todo 등)가 끼어드는 자리. 끈 도구만 있으면 지금과 같다.

use std::sync::{Mutex, PoisonError};

use omk_bridge_core::core::BridgeCore;
use serde_json::Value;

use crate::agents::Access;
use crate::spec::not_run;
use crate::todo::{self, TodoItem};
use crate::tools::{Cause, Failed, ToolResult};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExtraTools {
    pub skill: bool,
    pub todo: bool,
    pub server: bool,
}

/// 하위 에이전트에는 내지도, 부르게 하지도 않는 도구.
pub(crate) const MAIN_ONLY: [&str; 2] = ["todo", "server"];

const PROMPT: &str = include_str!("extras.md");

#[derive(Default)]
pub(crate) struct Extras {
    on: ExtraTools,
    new_todos: Mutex<Option<Vec<TodoItem>>>,
}

impl Extras {
    pub(crate) fn new(on: ExtraTools) -> Extras {
        Extras {
            on,
            new_todos: Mutex::new(None),
        }
    }

    pub(crate) fn definitions(&self, _access: Access) -> Vec<Value> {
        // todo는 계획 모드(ReadOnly)에서도 낸다.
        if self.on.todo {
            vec![todo::definition()]
        } else {
            Vec::new()
        }
    }

    /// 켜진 도구의 이름인가. skill·server는 아직 정의도 호출도 없어 거짓이다.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.on.todo && name == todo::TODO
    }

    pub(crate) async fn call(
        &self,
        _core: &BridgeCore,
        _access: Access,
        name: &str,
        arguments: &str,
    ) -> Result<ToolResult, Failed> {
        if !self.has(name) {
            return Err(Failed::new(Cause::BadCall, not_run("unknown tool")));
        }
        let (items, cut) = todo::parse(arguments).map_err(|e| Failed::new(Cause::BadCall, e))?;
        let mut text = todo::shown(&items);
        if cut {
            text.push_str(todo::CUT);
        }
        *self
            .new_todos
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(items);
        Ok(ToolResult {
            ok: true,
            text,
            cause: None,
        })
    }

    /// 방금 끝난 호출이 목록을 바꿨으면 그 목록 — 한 번 꺼내면 비운다.
    pub(crate) fn take_todos(&self) -> Option<Vec<TodoItem>> {
        self.new_todos
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// 기본 지시문 뒤에 붙일 글 — 켜진 것이 없으면 빈 글.
    pub(crate) fn prompt(&self, _access: Access, main: bool) -> String {
        let mut parts = Vec::new();
        for (name, on) in [
            ("todo", self.on.todo),
            ("skill", self.on.skill),
            ("server", self.on.server),
        ] {
            if !on || (!main && MAIN_ONLY.contains(&name)) {
                continue;
            }
            if let Some(paragraph) = section(name)
                && !paragraph.is_empty()
            {
                parts.push(paragraph);
            }
        }
        parts.join("\n\n")
    }
}

/// `extras.md`에서 `## <name>` 아래 문단.
fn section(name: &str) -> Option<String> {
    let head = format!("## {name}");
    let mut lines = PROMPT.lines();
    lines.find(|l| l.trim() == head)?;
    let mut out = Vec::new();
    for line in lines {
        if line.starts_with("## ") {
            break;
        }
        out.push(line);
    }
    Some(out.join("\n").trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_only_for_enabled_tools() {
        let off = Extras::default();
        assert_eq!(off.prompt(Access::Full, true), "");
        assert!(!off.has("todo"));
        let on = Extras::new(ExtraTools {
            todo: true,
            skill: true,
            server: true,
        });
        assert!(on.prompt(Access::Full, true).contains("todo tool"));
        assert_eq!(on.prompt(Access::Full, false), "");
        assert!(on.has("todo"));
        assert!(!on.has("skill") && !on.has("server"));
        assert_eq!(on.definitions(Access::ReadOnly).len(), 1);
    }
}
