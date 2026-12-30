//! 자동완성 — `/` 명령과 `@` 파일 이름. 이름은 도구(`Tools::entries`)가 폴더 하나씩 준다: 폴더 밖과 가려진 파일은 나오지 않는다.

use omk_bridge_host::visible;

use crate::commands::COMMANDS;

/// 고를 수 있는 것의 상한.
const ITEMS_MAX: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Item {
    pub(crate) show: String,
    pub(crate) help: std::borrow::Cow<'static, str>,
    /// 입력에 넣을 글.
    pub(crate) insert: String,
}

/// 무엇을 찾는 중인가.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Wanted<'a> {
    Command(&'a str),
    /// `@` 의 자리, 볼 폴더(비면 작업 폴더), 이름의 앞부분.
    File {
        at: usize,
        folder: &'a str,
        name: &'a str,
    },
}

/// 커서 앞의 글에서 찾는 것을 읽는다. `@` 는 낱말의 처음일 때만이다(메일 주소가 아니게).
pub(crate) fn wanted(before: &str, at_end: bool) -> Option<Wanted<'_>> {
    if before.starts_with('/') && at_end && !before.contains(char::is_whitespace) {
        return Some(Wanted::Command(before));
    }
    let line = before.rfind('\n').map_or(0, |i| i + 1);
    let at = line + before[line..].rfind('@')?;
    if !before[..at].is_empty() && !before[..at].ends_with(char::is_whitespace) {
        return None;
    }
    let path = &before[at + 1..];
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    // 절대 경로는 도구도 받지 않는다.
    (!path.starts_with('/')).then_some(Wanted::File { at, folder, name })
}

pub(crate) fn commands(typed: &str, custom: &[(String, String)]) -> Vec<Item> {
    let mut out: Vec<Item> = COMMANDS
        .iter()
        .filter(|(n, _)| n.starts_with(typed))
        .map(|(n, help)| Item {
            show: (*n).to_owned(),
            help: (*help).into(),
            insert: (*n).to_owned(),
        })
        .collect();
    out.extend(
        custom
            .iter()
            .map(|(name, description)| (format!("/{name}"), description))
            .filter(|(n, _)| n.starts_with(typed))
            .map(|(n, description)| Item {
                show: n.clone(),
                help: visible::line(description).into(),
                insert: n,
            }),
    );
    out
}

/// `names`(하위 폴더는 `/` 로 끝난다)에서 `name` 으로 시작하는 것. 폴더를 고르면 `@` 를 남겨 그 안을 이어 찾고, 파일을 고르면 경로만 남긴다.
pub(crate) fn files(names: &[String], folder: &str, name: &str) -> Vec<Item> {
    let typed = name.to_lowercase();
    let fits = |n: &&String| {
        n.to_lowercase().starts_with(&typed)
            && (name.starts_with('.') || !n.starts_with('.'))
            // 보이는 것과 넣는 것이 다른 이름은 내놓지 않는다.
            && visible::line(n) == **n
    };
    names
        .iter()
        .filter(fits)
        .take(ITEMS_MAX)
        .map(|n| {
            let path = if folder.is_empty() {
                n.clone()
            } else {
                format!("{folder}/{n}")
            };
            Item {
                show: n.clone(),
                help: "".into(),
                insert: if path.ends_with('/') {
                    format!("@{path}")
                } else if path.contains(char::is_whitespace) {
                    format!("`{path}` ")
                } else {
                    format!("{path} ")
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Wanted, commands, files, wanted};

    #[test]
    fn what_is_wanted_depends_on_the_word_before_the_cursor() {
        let file = |at, folder, name| Some(Wanted::File { at, folder, name });
        for (before, want) in [
            ("", None),
            ("/", Some(Wanted::Command("/"))),
            ("/mo", Some(Wanted::Command("/mo"))),
            ("/model ", None),
            ("가 /mo", None),
            ("@", file(0, "", "")),
            ("가 @src/ma", file(4, "src", "ma")),
            ("가\n@a b", file(4, "", "a b")),
            ("@a\n가", None),
            ("name@example.com", None),
            ("@/etc/pa", None),
        ] {
            assert_eq!(wanted(before, true), want, "{before:?}");
        }
        assert_eq!(wanted("/mo", false), None);
    }

    #[test]
    fn matching_names_are_offered() {
        let show = |v: Vec<super::Item>| -> Vec<(String, String)> {
            v.into_iter().map(|i| (i.show, i.insert)).collect()
        };
        assert_eq!(commands("/mo", &[]).len(), 1);
        assert!(commands("/없음", &[]).is_empty());
        let names: Vec<String> = ["src/", "Sub dir.txt", ".github/", "s\x1b[2K", "a"]
            .map(str::to_owned)
            .into();
        assert_eq!(
            show(files(&names, "", "s")),
            [
                ("src/".into(), "@src/".into()),
                ("Sub dir.txt".into(), "`Sub dir.txt` ".into())
            ]
        );
        assert_eq!(show(files(&names, "x", "a")), [("a".into(), "x/a ".into())]);
        assert_eq!(files(&names, "", "").len(), 3);
        assert_eq!(files(&names, "", ".").len(), 1);
        let custom = vec![("review".to_owned(), "검토한다".to_owned())];
        let offered = commands("/re", &custom);
        assert_eq!(offered.len(), 2);
        assert_eq!(offered[1].show, "/review");
        // 스킬도 같은 목록에 나온다(부르는 쪽이 명령 뒤에 잇는다).
        let with_skill = vec![
            ("review".to_owned(), "검토한다".to_owned()),
            ("deep".to_owned(), "깊이 본다".to_owned()),
        ];
        let offered = commands("/de", &with_skill);
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].show, "/deep");
    }
}
