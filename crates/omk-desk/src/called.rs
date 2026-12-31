//! `/이름` 을 가르고 묻는다 — CLI 와 앱이 같은 차례로 쓴다. 화면에 찍는 글은 부르는 쪽이 낸다.

use omk_agent::{Access, Began, Origin, Place, Received, Whole};

use crate::commands::{COMMANDS, Custom, expand, has_shell};
use crate::context::Stop;
use crate::desk::{Desk, Session};
use crate::front::{Progress, Said};

/// 친 줄 하나가 무엇인가.
#[derive(Debug, PartialEq, Eq)]
pub enum Called {
    /// 명령이 아니다 — 그대로 묻는다. 빈 줄도 이것이다.
    Plain,
    /// 첫 낱말이 내장 이름이다. 인자가 맞는지는 부른 쪽이 안다.
    Builtin,
    /// 그런 이름이 없다. 친 줄(앞뒤 공백을 뗀 것).
    Unknown(String),
    Filled(Filled),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Filled {
    /// 모델에 갈 글.
    pub question: String,
    /// 친 줄(앞뒤 공백을 뗀 것).
    pub typed: String,
    /// 받은 것이면 온 곳.
    pub place: Option<Place>,
    /// 이 질문만의 모드.
    pub mode: Option<Access>,
    /// 실행하지 않는 셸 자리가 있다.
    pub shell: bool,
    /// 스킬이면 그 id.
    pub skill: Option<String>,
}

/// 부를 수 있는 이름 하나 — 고르는 목록이 보인다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub name: String,
    pub description: String,
    pub origin: Origin,
    pub kind: NameKind,
    /// 읽기만 하는 명령이다(`agent: plan`).
    pub read_only: bool,
    /// 모델이 스스로 부르지 못하고 사람이 직접 부를 때만 된다.
    pub direct: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameKind {
    Command,
    Skill,
}

/// `/이름` 꼴이면 (이름, 나머지). 이름에 `/` 가 또 있으면 경로다.
pub fn split(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    let (word, rest) = line
        .split_once(char::is_whitespace)
        .map_or((line, ""), |(w, r)| (w, r.trim()));
    let name = word.strip_prefix('/')?;
    if name.contains('/') {
        return None;
    }
    Some((name, rest))
}

/// 명령 목록에서 찾는다.
pub fn find(line: &str, commands: &[Custom]) -> Called {
    let Some((name, rest)) = split(line) else {
        return Called::Plain;
    };
    if COMMANDS
        .iter()
        .any(|(n, _)| n.strip_prefix('/') == Some(name))
    {
        return Called::Builtin;
    }
    match commands.iter().find(|c| c.name == name) {
        Some(command) => Called::Filled(Filled {
            question: expand(&command.template, rest),
            typed: line.trim().to_owned(),
            place: command.place.clone(),
            mode: command.mode,
            shell: has_shell(&command.template),
            skill: None,
        }),
        None => Called::Unknown(line.trim().to_owned()),
    }
}

/// 이 질문만 다른 범위로 돌린다. Ctrl+C 는 질문을 도중에 버리므로 되돌리는 일은 `Drop` 이 한다 — 계획 모드가 풀린 채로 남지 않는다.
struct Scoped<'a> {
    s: &'a mut Session,
    before: Access,
}

impl<'a> Scoped<'a> {
    fn enter(s: &'a mut Session, mode: Option<Access>) -> Scoped<'a> {
        let before = s.opts().access;
        let scoped = Scoped { s, before };
        scoped.s.set_access(mode.unwrap_or(before));
        scoped
    }
}

impl Drop for Scoped<'_> {
    fn drop(&mut self) {
        self.s.set_access(self.before);
    }
}

impl Desk<'_> {
    /// 지금 부를 수 있는 이름 전부 — [`Desk::called`] 와 같은 차례라, 겹치면 명령이 이긴다. 내장 이름과 가려진 스킬은 없다.
    pub fn called_names(&self) -> Vec<Name> {
        let gathered = self.gathered();
        let commands = gathered.commands.iter().map(|c| Name {
            name: c.name.clone(),
            description: c.description.clone(),
            origin: c.origin,
            kind: NameKind::Command,
            read_only: c.mode == Some(Access::ReadOnly),
            direct: false,
        });
        let skills = gathered.skills.iter().filter(|k| !gathered.shadowed(&k.id));
        let skills = skills.map(|k| Name {
            name: k.id.clone(),
            description: k.description.clone(),
            origin: k.origin,
            kind: NameKind::Skill,
            read_only: false,
            direct: k.hidden,
        });
        commands.chain(skills).collect()
    }

    /// 친 줄을 가른다 — 내장, 명령, 스킬 차례다. 스킬을 읽지 못하면 그 까닭이다.
    pub async fn called(&self, s: &Session, line: &str) -> Result<Called, Said> {
        let found = find(line, &self.gathered().commands);
        let Called::Unknown(typed) = found else {
            return Ok(found);
        };
        let Some((name, _)) = split(&typed) else {
            return Ok(Called::Unknown(typed));
        };
        let Some(skill) = self.gathered().skills.iter().find(|k| k.id == name) else {
            return Ok(Called::Unknown(typed));
        };
        let (id, place) = (skill.id.clone(), skill.place.clone());
        let text = s
            .tools
            .call_skill(&id)
            .await
            .map_err(|why| Said::new(why.name(), &[&id], format!("스킬 {id}: {why}")))?;
        Ok(Called::Filled(Filled {
            question: format!("{typed}\n\n{text}"),
            typed,
            place,
            mode: None,
            shell: has_shell(&text),
            skill: Some(id),
        }))
    }

    /// 채운 글을 묻는다 — 받은 글의 표시와 이 질문만의 모드를 여기서만 정한다.
    pub async fn ask_called(
        &self,
        s: &mut Session,
        f: Filled,
        began: Began,
        screen: &mut dyn Progress,
    ) -> Result<Whole, Stop> {
        let scoped = Scoped::enter(s, f.mode);
        match f.place {
            Some(place) => scoped.s.talk.set_received(Some(Received {
                place,
                typed: Some(f.typed),
            })),
            None => scoped.s.talk.set_typed(f.typed),
        }
        self.put(scoped.s, &f.question, began, screen).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use omk_agent::{Access, Origin, Place};

    use super::{Called, Filled, find};

    fn custom(
        name: &str,
        template: &str,
        mode: Option<Access>,
        place: Option<Place>,
    ) -> super::Custom {
        super::Custom {
            name: name.to_owned(),
            description: String::new(),
            mode,
            template: template.to_owned(),
            origin: Origin::User,
            place,
        }
    }

    #[test]
    fn find_sorts_the_line() {
        let commands = [
            custom("look", "$1 을 살펴봐", Some(Access::ReadOnly), None),
            custom(
                "git:commit",
                "!`git diff` 로 적어",
                None,
                Some(Place::Folder("/w".into())),
            ),
        ];
        for line in ["", "고쳐 /exit", "/usr/bin 을 봐줘", "/tmp/"] {
            assert_eq!(find(line, &commands), Called::Plain, "{line}");
        }
        for line in ["/help", " /plan 고쳐 "] {
            assert_eq!(find(line, &commands), Called::Builtin, "{line}");
        }
        for (line, want) in [("/", "/"), ("/없음 a", "/없음 a"), ("/Look", "/Look")] {
            assert_eq!(
                find(line, &commands),
                Called::Unknown(want.into()),
                "{line}"
            );
        }
        assert_eq!(
            find(" /look  대문 앞 ", &commands),
            Called::Filled(Filled {
                question: "대문 앞 을 살펴봐".into(),
                typed: "/look  대문 앞".into(),
                place: None,
                mode: Some(Access::ReadOnly),
                shell: false,
                skill: None,
            })
        );
        assert_eq!(
            find("/look\n첫 줄\n둘째 줄", &commands),
            Called::Filled(Filled {
                question: "첫 줄 둘째 줄 을 살펴봐".into(),
                typed: "/look\n첫 줄\n둘째 줄".into(),
                place: None,
                mode: Some(Access::ReadOnly),
                shell: false,
                skill: None,
            })
        );
        assert_eq!(
            find("/git:commit\n첫 줄\n둘째 줄\n", &commands),
            Called::Filled(Filled {
                question: "!`git diff` 로 적어\n\n첫 줄\n둘째 줄".into(),
                typed: "/git:commit\n첫 줄\n둘째 줄".into(),
                place: Some(Place::Folder("/w".into())),
                mode: None,
                shell: true,
                skill: None,
            })
        );
    }
}
