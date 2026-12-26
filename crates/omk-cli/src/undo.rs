//! 되돌리기 — 계획은 순수 함수이고, 실행은 도구의 경로 검사를 그대로 지난다.

use std::collections::BTreeMap;

use omk_bridge_conn::sha256_hex;
use omk_bridge_host::visible;

use crate::agent::Session;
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

/// 계획을 세우고 실행한다 — 한 일을 줄마다 돌려준다(화면에 찍을 글). 묻지 않는다.
pub(crate) async fn run(session: &mut Session, redo: bool) -> Vec<String> {
    let (question, entries) = {
        let store = session.store();
        let q = if redo {
            store.next_redo()
        } else {
            store.next_undo()
        };
        match q {
            Some(q) => (q, store.of(q)),
            None => {
                return vec![if redo {
                    "다시 할 것이 없습니다".to_owned()
                } else {
                    "되돌릴 것이 없습니다".to_owned()
                }];
            }
        }
    };
    let mut now = BTreeMap::new();
    for (path, _, _) in span(&entries) {
        if let Ok(content) = session.tools.text(&path).await {
            now.insert(path, content.map(|c| sha256_hex(c.as_bytes())));
        }
    }
    let mut lines = Vec::new();
    let mut done_paths = Vec::new();
    let mut failed = false;
    for step in plan(&entries, &now, redo) {
        match step {
            Step::Skip { path, why } => {
                failed = true;
                lines.push(format!(
                    "건드리지 않았습니다: {} — {why}",
                    visible::line(&path)
                ));
            }
            Step::Put { path, sha } => {
                let content = match &sha {
                    None => Ok(None),
                    Some(sha) => session.store().blob(sha).map(Some),
                };
                let result = match content {
                    Ok(content) => session.tools.restore(&path, content.as_deref()).await,
                    Err(why) => Err(why),
                };
                match result {
                    Ok(()) => {
                        lines.push(format!(
                            "{}: {}",
                            if redo {
                                "다시 했습니다"
                            } else {
                                "되돌렸습니다"
                            },
                            visible::line(&path)
                        ));
                        done_paths.push(path);
                    }
                    Err(why) => {
                        failed = true;
                        lines.push(format!(
                            "건드리지 않았습니다: {} — {}",
                            visible::line(&path),
                            visible::line(&why)
                        ));
                    }
                }
            }
        }
    }
    if !done_paths.is_empty() || !failed {
        let marked = session.store().mark(question, !redo);
        if let Err(why) = marked {
            lines.push(format!("기록하지 못했습니다 — {}", visible::line(&why)));
        }
    }
    if !done_paths.is_empty() {
        let shown: Vec<String> = done_paths.iter().map(|p| visible::line(p)).collect();
        // 되돌리기를 거듭했으면 앞의 알림도 남긴다.
        let line = note(&shown, redo);
        session.undone_note = Some(match session.undone_note.take() {
            Some(before) => format!("{before}\n{line}"),
            None => line,
        });
    }
    lines
}

/// `all`이면 세션 전체, 아니면 마지막으로 변경이 있던 질문. 찍을 줄들.
pub(crate) async fn diff(session: &Session, all: bool) -> Vec<String> {
    let entries = {
        let store = session.store();
        if all {
            store.all().to_vec()
        } else {
            store.of(store.last_question())
        }
    };
    let mut lines = Vec::new();
    for (path, before, _after) in span(&entries) {
        let old = match &before {
            None => None,
            Some(sha) => {
                let blob = session.store().blob(sha);
                match blob {
                    Ok(content) => Some(content),
                    Err(_) => {
                        lines.push(format!("── {} (자료가 없습니다)", visible::line(&path)));
                        continue;
                    }
                }
            }
        };
        let now = match session.tools.text(&path).await {
            Ok(content) => content,
            Err(why) => {
                lines.push(format!(
                    "── {} (읽지 못했습니다: {})",
                    visible::line(&path),
                    visible::line(&why)
                ));
                continue;
            }
        };
        if old == now {
            continue;
        }
        let diff_lines = omk_agent::line_diff(&old.unwrap_or_default(), &now.unwrap_or_default());
        let added = diff_lines
            .iter()
            .filter(|l| matches!(l, omk_agent::DiffLine::Added(_)))
            .count();
        let removed = diff_lines
            .iter()
            .filter(|l| matches!(l, omk_agent::DiffLine::Removed(_)))
            .count();
        lines.push(format!("── {} (+{added} -{removed})", visible::line(&path)));
        let rows = crate::change_confirm::rows(&omk_agent::ChangeKind::Edit(diff_lines));
        let (shown, cut) = crate::change_confirm::preview(&rows);
        if !shown.is_empty() {
            lines.push(shown);
        }
        if cut {
            lines.push("  ⋯".to_owned());
        }
    }
    if lines.is_empty() {
        lines.push("바뀐 파일이 없습니다".to_owned());
    }
    lines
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
