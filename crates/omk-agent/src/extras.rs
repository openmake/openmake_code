//! 기본 도구 밖에 켜서 쓰는 도구(todo 등)가 끼어드는 자리. 끈 도구만 있으면 지금과 같다.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use omk_bridge_core::core::BridgeCore;
use serde_json::Value;

use crate::agents::Access;
use crate::received::Place;
use crate::server::{self, Servers};
use crate::skill::{self, Skill, SkillWhy};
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
    pub(crate) servers: Servers,
    skills: Vec<Skill>,
    /// 사람이 직접 불러 모델에도 열린 숨긴 스킬.
    called: Mutex<BTreeSet<String>>,
}

impl Extras {
    pub(crate) fn new(on: ExtraTools) -> Extras {
        Extras {
            on,
            new_todos: Mutex::new(None),
            servers: Servers::default(),
            skills: Vec::new(),
            called: Mutex::new(BTreeSet::new()),
        }
    }

    pub(crate) fn with_skills(&mut self, skills: Vec<Skill>) {
        self.skills = skills;
    }

    pub(crate) fn skills(&self) -> &[Skill] {
        &self.skills
    }

    /// 모델에 열려 있는가 — 숨긴 것은 사람이 부른 뒤에만.
    pub(crate) fn open(&self, s: &Skill) -> bool {
        !s.hidden
            || self
                .called
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&s.id)
    }

    async fn read_skill(
        &self,
        core: &BridgeCore,
        found: Skill,
        file: Option<String>,
        offset: Option<usize>,
        limit: Option<usize>,
    ) -> Result<Result<String, SkillWhy>, Failed> {
        // 닫힌 자리를 모르면 읽지 않는다.
        let closed = core.closed().await;
        let closed = closed.map_err(|e| Failed::new(Cause::Other, e))?;
        tokio::task::spawn_blocking(move || {
            skill::read(&found, &closed, file.as_deref(), offset, limit)
        })
        .await
        .map_err(|_| Failed::new(Cause::BadCall, "skill read failed".to_owned()))
    }

    /// 사람이 직접 부른 스킬 — 읽으면 모델에도 열린다.
    pub(crate) async fn call_skill(&self, core: &BridgeCore, id: &str) -> Result<String, SkillWhy> {
        if !self.on.skill {
            return Err(SkillWhy::Other("스킬 도구가 꺼져 있습니다".to_owned()));
        }
        let Some(found) = self.skills.iter().find(|s| s.id == id).cloned() else {
            return Err(SkillWhy::Other(format!("그런 스킬이 없습니다: {id}")));
        };
        let text = self
            .read_skill(core, found, None, None, None)
            .await
            .map_err(|e| SkillWhy::Other(e.text))??;
        self.called
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned());
        Ok(text)
    }

    pub(crate) fn skill_place(&self, name: &str, arguments: &str) -> Option<Place> {
        let (id, ..) = skill_call(arguments)
            .ok()
            .filter(|_| name == skill::SKILL)?;
        let found = self.skills.iter().find(|s| s.id == id)?;
        found.place.clone()
    }

    pub(crate) fn definitions(&self, access: Access, context_tokens: usize) -> Vec<Value> {
        // todo는 계획 모드(ReadOnly)에서도 낸다. server는 계획 모드에 내지 않는다.
        let mut out = Vec::new();
        if self.on.todo {
            out.push(todo::definition());
        }
        if self.has(skill::SKILL) {
            // 컨텍스트의 1/20 까지 — 토큰 하나를 4바이트로 본다.
            out.push(skill::definition(&self.skills, context_tokens / 5));
        }
        if self.on.server && access != Access::ReadOnly {
            out.push(server::definition());
        }
        out
    }

    pub(crate) fn shown(&self) -> ExtraTools {
        ExtraTools {
            skill: self.has(skill::SKILL),
            ..self.on
        }
    }

    /// 켜진 도구의 이름인가. skill은 스킬이 하나라도 있으면 낸다 — 도중에 정의가 바뀌지 않게.
    pub(crate) fn has(&self, name: &str) -> bool {
        (self.on.todo && name == todo::TODO)
            || (self.on.skill && name == skill::SKILL && !self.skills.is_empty())
            || (self.on.server && name == server::SERVER)
    }

    pub(crate) async fn call(
        &self,
        core: &BridgeCore,
        access: Access,
        name: &str,
        arguments: &str,
        clean: server::Clean<'_>,
    ) -> Result<ToolResult, Failed> {
        if !self.has(name) {
            return Err(Failed::new(Cause::BadCall, not_run("unknown tool")));
        }
        if name == server::SERVER {
            if access == Access::ReadOnly {
                return Err(Failed::new(Cause::BadCall, not_run("unknown tool")));
            }
            let action = server::parse(arguments).map_err(|e| Failed::new(Cause::BadCall, e))?;
            return self.servers.call(core, action, clean).await;
        }
        if name == skill::SKILL {
            let (id, file, offset, limit) =
                skill_call(arguments).map_err(|why| Failed::new(Cause::BadCall, why))?;
            let Some(found) = self
                .skills
                .iter()
                .find(|s| s.id == id && self.open(s))
                .cloned()
            else {
                let ids: Vec<&str> = self
                    .skills
                    .iter()
                    .filter(|s| self.open(s))
                    .map(|s| s.id.as_str())
                    .collect();
                return Err(Failed::new(
                    Cause::BadCall,
                    format!("no skill named {id}; available: {}", ids.join(", ")),
                ));
            };
            let text = self.read_skill(core, found, file, offset, limit).await?;
            let text = text.map_err(|why| Failed::new(Cause::BadCall, why.to_string()))?;
            return Ok(ToolResult {
                ok: true,
                text,
                cause: None,
            });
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
    pub(crate) fn prompt(&self, access: Access, main: bool) -> String {
        let mut parts = Vec::new();
        for (name, on) in [
            ("todo", self.on.todo),
            ("skill", self.has(skill::SKILL)),
            // 계획 모드에는 도구가 없으니 말도 하지 않는다.
            ("server", self.on.server && access != Access::ReadOnly),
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

type SkillCall = (String, Option<String>, Option<usize>, Option<usize>);

/// `skill` 의 인자 — id, 파일, 첫 줄, 줄 수. 틀린 값을 없는 것으로 보면 다른 글을 주므로 거절한다.
fn skill_call(arguments: &str) -> Result<SkillCall, String> {
    let v: Value =
        serde_json::from_str(arguments).map_err(|_| not_run("arguments are not JSON"))?;
    let given = |k: &str| v.get(k).filter(|x| !x.is_null());
    let text = |k: &str| match given(k) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("`{k}` must be a string")),
    };
    let number = |k: &str| match given(k) {
        None => Ok(None),
        Some(n) => match n.as_u64() {
            Some(n) if n > 0 => Ok(Some(usize::try_from(n).unwrap_or(usize::MAX))),
            _ => Err(format!("`{k}` must be an integer of 1 or more")),
        },
    };
    let id = text("id")?.unwrap_or_default();
    Ok((id, text("file")?, number("offset")?, number("limit")?))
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
        assert!(on.prompt(Access::Full, true).contains("server tool"));
        assert!(!on.prompt(Access::ReadOnly, true).contains("server tool"));
        assert!(on.has("todo"));
        assert!(!on.has("skill") && on.has("server"));
        assert_eq!(on.definitions(Access::ReadOnly, 1000).len(), 1);
        assert_eq!(on.definitions(Access::Full, 1000).len(), 2);
    }

    #[test]
    fn wrong_skill_arguments_are_refused() {
        assert_eq!(
            skill_call(r#"{"id":"a","file":null,"offset":3}"#),
            Ok(("a".into(), None, Some(3), None))
        );
        for bad in [
            r#"{"id":"a","file":7}"#,
            r#"{"id":"a","offset":"3"}"#,
            r#"{"id":"a","limit":0}"#,
            r#"{"id":["a"]}"#,
            "a",
        ] {
            assert!(skill_call(bad).is_err(), "{bad}");
        }
    }
}
