//! 부를 수 있는 이름(`/이름`)의 목록 — 입력 칸의 고르는 목록이 보인다. 부르면 무엇이 되는지는 엔진이 정한다.

use std::sync::Arc;

use omk_agent::Origin;
use omk_bridge_host::visible;
use omk_desk::called::{Name, NameKind, split};
use serde::Serialize;

use crate::key;
use crate::l10n::{Strings, Text};

/// 설명의 글자. 스킬의 설명에는 상한이 없다.
const DESCRIPTION_MAX: usize = 200;
/// 모르는 이름을 되풀이해 말할 때의 글자.
const NAME_MAX: usize = 80;

/// 이름 하나. 온 곳과 갈래는 화면이 제 언어로 바꾼다(`chat.called.from.*`·`chat.called.command`·`chat.called.skill`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalledName {
    pub name: String,
    pub description: String,
    /// `mine`(내 것)·`bundle`(꾸러미)·`folder`(이 폴더).
    pub from: &'static str,
    /// `command`·`skill`.
    pub kind: &'static str,
    /// 읽기만 하는 명령이다.
    pub read_only: bool,
    /// 직접 부를 때만 되는 스킬이다.
    pub direct: bool,
}

/// 열린 세션의 이름들.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CalledNames {
    pub list: Arc<[CalledName]>,
    /// 목록에 싣지 못한 이름이 있다 — 없다고 해서 모르는 이름이 아니다.
    pub hidden: bool,
}

impl CalledNames {
    /// 이름과 설명은 받은 글이다 — 아는 비밀을 가리고 숨은 글자를 드러낸다. 가려진 이름은 골라도 부르지 못하므로 싣지 않는다.
    pub fn of(names: Vec<Name>, clean: &dyn Fn(&str) -> String) -> CalledNames {
        let all = names.len();
        let list: Arc<[CalledName]> = names
            .into_iter()
            .filter(|n| visible::line(&clean(&n.name)) == n.name)
            .map(|n| CalledName {
                description: short(visible::line(&clean(&n.description)), DESCRIPTION_MAX),
                name: n.name,
                from: match n.origin {
                    Origin::User => "mine",
                    Origin::Bundle => "bundle",
                    Origin::Project => "folder",
                },
                kind: match n.kind {
                    NameKind::Command => "command",
                    NameKind::Skill => "skill",
                },
                read_only: n.read_only,
                direct: n.direct,
            })
            .collect();
        CalledNames {
            hidden: list.len() < all,
            list,
        }
    }

    /// 그런 이름이 없다고 말할 수 있다.
    pub fn lacks(&self, name: &str) -> bool {
        !self.hidden && !self.list.iter().any(|n| n.name == name)
    }
}

/// 친 글이 모르는 이름으로 시작한다는 말.
pub fn unknown(text: &str, strings: &Strings) -> String {
    let name = split(text).map_or("", |(name, _)| name);
    let name = short(visible::line(&format!("/{name}")), NAME_MAX);
    strings.text(&Text::with(key!("chat.called.unknown"), name))
}

fn short(text: String, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(name: &str, description: &str, origin: Origin, kind: NameKind) -> Name {
        Name {
            name: name.into(),
            description: description.into(),
            origin,
            kind,
            read_only: false,
            direct: false,
        }
    }

    /// 온 곳·갈래·읽기만·직접 부를 때만이 그대로 가고, 설명은 가리고 드러내고 자른다.
    #[test]
    fn called_names_carry_where_and_how() {
        let mut review = name("review", "비밀\u{202e}", Origin::User, NameKind::Command);
        review.read_only = true;
        let mut deep = name("deep", &"가".repeat(500), Origin::Bundle, NameKind::Skill);
        deep.direct = true;
        let test = name("test", "시험", Origin::Project, NameKind::Command);
        let got = CalledNames::of(vec![review, deep, test], &|t| t.replace("비밀", "***"));
        let rows: Vec<_> = got
            .list
            .iter()
            .map(|n| (n.from, n.kind, n.read_only, n.direct))
            .collect();
        assert_eq!(
            rows,
            [
                ("mine", "command", true, false),
                ("bundle", "skill", false, true),
                ("folder", "command", false, false),
            ]
        );
        let review = &got.list[0].description;
        assert!(
            review.starts_with("***") && !review.contains('\u{202e}'),
            "{review}"
        );
        assert_eq!(got.list[1].description, format!("{}…", "가".repeat(200)));
        assert!(got.lacks("none") && !got.lacks("deep"));
    }

    /// 아는 비밀과 같은 이름은 싣지 않되, 모르는 이름이라고도 하지 않는다.
    #[test]
    fn a_name_that_is_a_secret_is_not_listed_or_denied() {
        let names = vec![name("sk-key", "", Origin::User, NameKind::Command)];
        let got = CalledNames::of(names, &|t| t.replace("sk-key", "***"));
        assert!(got.list.is_empty() && !got.lacks("sk-key"));
    }
}
