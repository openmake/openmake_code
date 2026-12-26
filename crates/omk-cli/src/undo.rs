//! 되돌리기 계획 — 순수 함수. 디스크를 읽고 쓰는 일은 부르는 쪽 몫이다.

#![allow(dead_code)] // P14b·P14c 가 잇고 뗀다

use std::collections::BTreeMap;

use crate::undo_store::Entry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    /// 그 조각으로 되돌린다(None이면 지운다).
    Put {
        path: String,
        sha: Option<String>,
    },
    Skip {
        path: String,
        why: &'static str,
    },
}

pub(crate) const CHANGED_SINCE: &str = "그 뒤에 바뀌어 건드리지 않았습니다";
pub(crate) const UNREADABLE: &str = "읽지 못해 건드리지 않았습니다";

/// 파일별로 (경로, 처음 앞 내용, 마지막 뒤 내용) — 경로의 첫 등장 차례.
pub(crate) fn span(entries: &[Entry]) -> Vec<(String, Option<String>, Option<String>)> {
    let mut out: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    for e in entries {
        match out.iter_mut().find(|(path, _, _)| *path == e.path) {
            Some((_, _, after)) => *after = e.after.clone(),
            None => out.push((e.path.clone(), e.before.clone(), e.after.clone())),
        }
    }
    out
}

/// `entries`는 한 질문의 것(쓴 차례). `now`는 경로 → 지금 디스크 내용의 sha256(없는 파일이면 None).
pub(crate) fn plan(
    entries: &[Entry],
    now: &BTreeMap<String, Option<String>>,
    redo: bool,
) -> Vec<Step> {
    let mut steps = Vec::new();
    for (path, before, after) in span(entries) {
        let (from, to) = if redo {
            (&before, &after)
        } else {
            (&after, &before)
        };
        match now.get(&path) {
            None => steps.push(Step::Skip {
                path,
                why: UNREADABLE,
            }),
            Some(current) if current == to => {}
            Some(current) if current == from => steps.push(Step::Put {
                path,
                sha: to.clone(),
            }),
            Some(_) => steps.push(Step::Skip {
                path,
                why: CHANGED_SINCE,
            }),
        }
    }
    steps
}

/// 다음 질문 앞에 붙일 줄(영어).
pub(crate) fn note(paths: &[String], redo: bool) -> String {
    let what = if redo { "redid" } else { "undid" };
    format!(
        "[The user {what} the file changes of the previous request: {}]",
        paths.join(", ")
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn entry(path: &str, before: Option<&str>, after: Option<&str>) -> Entry {
        Entry {
            question: 1,
            path: path.into(),
            before: before.map(str::to_owned),
            after: after.map(str::to_owned),
        }
    }

    fn now(pairs: &[(&str, Option<&str>)]) -> BTreeMap<String, Option<String>> {
        pairs
            .iter()
            .map(|(p, s)| (p.to_string(), s.map(str::to_owned)))
            .collect()
    }

    #[test]
    fn the_table_decides_each_file() {
        let entries = [entry("a", Some("b"), Some("a2"))];
        assert_eq!(
            plan(&entries, &now(&[("a", Some("a2"))]), false),
            [Step::Put {
                path: "a".into(),
                sha: Some("b".into())
            }]
        );
        assert!(plan(&entries, &now(&[("a", Some("b"))]), false).is_empty());
        assert_eq!(
            plan(&entries, &now(&[("a", Some("x"))]), false),
            [Step::Skip {
                path: "a".into(),
                why: CHANGED_SINCE
            }]
        );
        assert_eq!(
            plan(&entries, &now(&[("a", Some("b"))]), true),
            [Step::Put {
                path: "a".into(),
                sha: Some("a2".into())
            }]
        );
        assert!(plan(&entries, &now(&[("a", Some("a2"))]), true).is_empty());
        assert_eq!(
            plan(&entries, &now(&[("a", Some("x"))]), true),
            [Step::Skip {
                path: "a".into(),
                why: CHANGED_SINCE
            }]
        );
        assert_eq!(
            plan(&entries, &now(&[]), false),
            [Step::Skip {
                path: "a".into(),
                why: UNREADABLE
            }]
        );
    }

    #[test]
    fn span_collapses_repeated_changes() {
        let entries = [
            entry("a", None, Some("1")),
            entry("b", Some("x"), None),
            entry("a", Some("1"), Some("2")),
            entry("a", Some("2"), Some("3")),
        ];
        assert_eq!(
            span(&entries),
            [
                ("a".into(), None, Some("3".into())),
                ("b".into(), Some("x".into()), None),
            ]
        );
        // 새로 만든 파일은 지우고, 지운 파일은 되살린다.
        assert_eq!(
            plan(&entries, &now(&[("a", Some("3")), ("b", None)]), false),
            [
                Step::Put {
                    path: "a".into(),
                    sha: None
                },
                Step::Put {
                    path: "b".into(),
                    sha: Some("x".into())
                },
            ]
        );
        assert_eq!(
            note(&["a".into(), "b".into()], false),
            "[The user undid the file changes of the previous request: a, b]"
        );
        assert!(note(&["a".into()], true).contains("redid"));
    }
}
