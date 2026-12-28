//! 되돌리기 — 계획은 순수 함수이고, 실행은 도구의 경로 검사를 그대로 지난다.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use omk_agent::{FILES_MOVED, Restored};
use omk_bridge_conn::sha256_hex;
use omk_bridge_host::visible;

use crate::undo_store::Entry;
use omk_desk::desk::Session;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    /// 그 조각으로 되돌린다(None이면 지운다).
    Put {
        path: String,
        sha: Option<String>,
        /// 지금 있어야 할 내용 — 쓰기 직전에 다시 견준다.
        from: Option<String>,
    },
    /// 이미 그 내용이다.
    Same { path: String },
    Skip {
        path: String,
        why: &'static str,
        /// 사용자가 직접 찾아볼 조각 — (무엇, sha).
        kept: Vec<(&'static str, String)>,
    },
}

pub(crate) const CHANGED_SINCE: &str = "그 뒤에 바뀌어 건드리지 않았습니다";
pub(crate) const CHANGED_BETWEEN: &str = "사이에 다른 변경이 있어 건드리지 않았습니다";
pub(crate) const UNREADABLE: &str = "읽지 못해 건드리지 않았습니다";
pub(crate) const NOT_KEPT: &str = "되돌릴 자료가 없어 건드리지 않았습니다";

/// 한 파일에 한 일을 접은 것.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) path: String,
    pub(crate) before: Option<String>,
    pub(crate) after: Option<String>,
    /// 에이전트가 지웠으면 그때의 권한.
    mode: Option<u32>,
    /// 도중에 지운 적이 있다.
    deleted: bool,
    /// 앞 변경의 뒤 내용과 다음 변경의 앞 내용이 다르다 — 그 사이에 사람이나 셸이 바꿨다. 다음 변경의 앞 내용들.
    between: Vec<Option<String>>,
    /// 담지 못한 변경이 있다.
    pub(crate) lost: bool,
}

/// 파일별로 처음 앞 내용과 마지막 뒤 내용 — 경로의 첫 등장 차례.
pub(crate) fn span(entries: &[Entry]) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for e in entries {
        let i = match out.iter().position(|s| s.path == e.path) {
            Some(i) => {
                let s = &mut out[i];
                if !s.lost && !e.lost && s.after != e.before {
                    s.between.push(e.before.clone());
                }
                i
            }
            None => {
                out.push(Span {
                    path: e.path.clone(),
                    before: e.before.clone(),
                    ..Span::default()
                });
                out.len() - 1
            }
        };
        let s = &mut out[i];
        s.after = e.after.clone();
        s.lost |= e.lost;
        if e.after.is_none() && !e.lost {
            (s.mode, s.deleted) = (e.mode, true);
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
    let one = |s: Span| {
        let (from, to) = if redo {
            (s.before, s.after)
        } else {
            (s.after, s.before)
        };
        let skip = |path, why| Step::Skip {
            path,
            why,
            kept: Vec::new(),
        };
        if s.lost {
            return skip(s.path, NOT_KEPT);
        }
        if !s.between.is_empty() {
            // 되돌리면 남의 글이 함께 사라진다. 그 글과 질문 앞의 글이 어디 있는지만 알린다.
            let before = if redo { &from } else { &to };
            let mut kept: Vec<_> = before
                .iter()
                .map(|sha| ("질문 앞의 내용", sha.clone()))
                .collect();
            let between = s.between.into_iter().flatten();
            kept.extend(between.map(|sha| ("사이에 바뀐 내용", sha)));
            return Step::Skip {
                path: s.path,
                why: CHANGED_BETWEEN,
                kept,
            };
        }
        match now.get(&s.path) {
            None => skip(s.path, UNREADABLE),
            Some(current) if *current == to => Step::Same { path: s.path },
            Some(current) if *current == from => Step::Put {
                path: s.path,
                sha: to,
                from,
            },
            Some(_) => skip(s.path, CHANGED_SINCE),
        }
    };
    span(entries).into_iter().map(one).collect()
}

/// 다음 질문 앞에 붙일 줄(영어).
pub(crate) fn note(paths: &[String], redo: bool) -> String {
    let what = if redo { "redid" } else { "undid" };
    format!(
        "{FILES_MOVED}{what} the file changes of the previous request: {}]",
        paths.join(", ")
    )
}

/// 끝까지 가지 못한 질문이 이미 바꾼 파일이 있으면 알릴 줄. `before` 는 부르기 전의 질문 번호 — 질문이 아니었으면 그대로다.
pub(crate) fn left_behind(session: &Session, before: usize) -> Option<String> {
    let now = session.question.load(Ordering::SeqCst);
    if now == before {
        return None;
    }
    let n = span(&session.store().left(now, false)).len();
    (n > 0).then(|| format!("파일 {n}개가 바뀌었습니다 — /undo 로 되돌립니다."))
}

fn sha(content: Option<&str>) -> Option<String> {
    content.map(|c| sha256_hex(c.as_bytes()))
}

/// 계획을 세우고 실행한다 — 한 일을 줄마다 돌려준다(화면에 찍을 글). 묻지 않는다.
pub(crate) async fn run(session: &mut Session, redo: bool) -> Vec<String> {
    let (question, entries) = {
        let mut store = session.store();
        match store.next(redo) {
            Some(q) => (q, store.left(q, redo)),
            None => {
                return vec![if redo {
                    "다시 할 것이 없습니다".to_owned()
                } else {
                    "되돌릴 것이 없습니다".to_owned()
                }];
            }
        }
    };
    let spans = span(&entries);
    let mut now = BTreeMap::new();
    for s in &spans {
        if let Ok(content) = session.tools.text(&s.path).await {
            now.insert(s.path.clone(), sha(content.as_deref()));
        }
    }
    let mut lines = Vec::new();
    // 끝난 것(이미 그 내용이던 것까지)과 실제로 바꾼 것.
    let (mut settled, mut changed) = (Vec::new(), Vec::new());
    let mut modes = BTreeMap::new();
    let mut failed = false;
    for step in plan(&entries, &now, redo) {
        match step {
            Step::Same { path } => settled.push(path),
            Step::Skip { path, why, kept } => {
                failed = true;
                lines.push(format!(
                    "건드리지 않았습니다: {} — {why}",
                    visible::line(&path)
                ));
                for (what, sha) in kept {
                    let at = session.store().blob_path(&sha);
                    if let Some(at) = at {
                        lines.push(format!(
                            "  {what}: {}",
                            visible::line(&at.to_string_lossy())
                        ));
                    }
                }
            }
            Step::Put {
                path,
                sha: to,
                from,
            } => {
                let s = spans.iter().find(|s| s.path == path);
                let content = match &to {
                    None => Ok(None),
                    Some(sha) => session.store().blob(sha).map(Some),
                };
                let gone = match to {
                    None => session.tools.mode(&path).await,
                    Some(_) => None,
                };
                let known = session.store().mode(question, &path);
                let result = match content {
                    Ok(content) => {
                        let shape = Restored {
                            content: content.as_deref(),
                            mode: known.or(s.and_then(|s| s.mode)),
                            remade: !redo && s.is_some_and(|s| s.deleted),
                        };
                        let still = |now: Option<&str>| sha(now) == from;
                        session.tools.restore(&path, shape, still).await
                    }
                    Err(why) => Err(why),
                };
                match result {
                    Ok(()) => {
                        lines.push(format!(
                            "{}: {}{}",
                            if redo {
                                "다시 했습니다"
                            } else {
                                "되돌렸습니다"
                            },
                            visible::line(&path),
                            match (&to, redo) {
                                (None, false) => " — 새로 만든 파일이라 지웠습니다",
                                (None, true) => " — 지웠습니다",
                                _ => "",
                            }
                        ));
                        if let Some(mode) = gone {
                            modes.insert(path.clone(), mode);
                        }
                        settled.push(path.clone());
                        changed.push(path);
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
    let again = if redo { "/redo" } else { "/undo" };
    if settled.is_empty() {
        if session.store().pass(question, redo) {
            let next = if redo { "그다음" } else { "더 앞의" };
            lines.push(format!("{next} 질문으로 가려면 {again} 를 한 번 더 치세요"));
        }
    } else {
        let marked = session.store().mark(question, !redo, settled, modes);
        if let Err(why) = marked {
            lines.push(format!("기록하지 못했습니다 — {}", visible::line(&why)));
        }
        if failed {
            lines.push(format!(
                "남은 파일은 {again} 를 다시 치면 한 번 더 해 봅니다"
            ));
        } else if changed.is_empty() {
            lines.push("이미 그 내용이라 바꾼 것이 없습니다".to_owned());
        }
    }
    if !changed.is_empty() {
        let shown: Vec<String> = changed.iter().map(|p| visible::line(p)).collect();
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
    for Span {
        path, before, lost, ..
    } in span(&entries)
    {
        if lost {
            lines.push(format!("── {} (자료가 없습니다)", visible::line(&path)));
            continue;
        }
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
            mode: None,
            lost: false,
        }
    }

    fn now(pairs: &[(&str, Option<&str>)]) -> BTreeMap<String, Option<String>> {
        pairs
            .iter()
            .map(|(p, s)| (p.to_string(), s.map(str::to_owned)))
            .collect()
    }

    fn put(path: &str, sha: Option<&str>, from: Option<&str>) -> Step {
        Step::Put {
            path: path.into(),
            sha: sha.map(str::to_owned),
            from: from.map(str::to_owned),
        }
    }

    fn skip(path: &str, why: &'static str) -> Step {
        Step::Skip {
            path: path.into(),
            why,
            kept: Vec::new(),
        }
    }

    #[test]
    fn the_table_decides_each_file() {
        let entries = [entry("a", Some("b"), Some("a2"))];
        let same = || [Step::Same { path: "a".into() }];
        for (disk, redo, want) in [
            (Some("a2"), false, [put("a", Some("b"), Some("a2"))]),
            (Some("b"), false, same()),
            (Some("x"), false, [skip("a", CHANGED_SINCE)]),
            (Some("b"), true, [put("a", Some("a2"), Some("b"))]),
            (Some("a2"), true, same()),
            (Some("x"), true, [skip("a", CHANGED_SINCE)]),
        ] {
            assert_eq!(plan(&entries, &now(&[("a", disk)]), redo), want);
        }
        assert_eq!(plan(&entries, &now(&[]), false), [skip("a", UNREADABLE)]);
    }

    #[test]
    fn span_collapses_repeated_changes() {
        let entries = [
            entry("a", None, Some("1")),
            entry("b", Some("x"), None),
            entry("a", Some("1"), Some("2")),
            entry("a", Some("2"), Some("3")),
        ];
        let spans = span(&entries);
        assert_eq!(spans.len(), 2);
        assert_eq!(
            (&spans[0].before, &spans[0].after),
            (&None, &Some("3".into()))
        );
        assert_eq!(
            (&spans[1].before, &spans[1].after),
            (&Some("x".into()), &None)
        );
        // 새로 만든 파일은 지우고, 지운 파일은 되살린다.
        assert_eq!(
            plan(&entries, &now(&[("a", Some("3")), ("b", None)]), false),
            [put("a", None, Some("3")), put("b", Some("x"), None)]
        );
        assert_eq!(
            note(&["a".into(), "b".into()], false),
            "[The user undid the file changes of the previous request: a, b]"
        );
        assert!(note(&["a".into()], true).contains("redid"));
    }

    /// 두 변경 사이에 든 남의 글 — 되돌리면 함께 사라지므로 건드리지 않는다.
    #[test]
    fn a_change_from_outside_between_two_of_ours_stops_that_file() {
        let edited = [
            entry("a", Some("0"), Some("1")),
            entry("a", Some("1 사람"), Some("2")),
            entry("b", Some("x"), Some("y")),
        ];
        let disk = now(&[("a", Some("2")), ("b", Some("y"))]);
        let stopped = |kept: &[(&'static str, &str)]| Step::Skip {
            path: "a".into(),
            why: CHANGED_BETWEEN,
            kept: kept.iter().map(|(w, s)| (*w, (*s).to_owned())).collect(),
        };
        assert_eq!(
            plan(&edited, &disk, false),
            [
                stopped(&[("질문 앞의 내용", "0"), ("사이에 바뀐 내용", "1 사람")]),
                put("b", Some("x"), Some("y")),
            ]
        );
        // 새로 만든 파일은 통째로 지워진다. 사이에 지워진 것도 남의 변경이다.
        let made = [
            entry("a", None, Some("1")),
            entry("a", Some("1 사람"), Some("2")),
        ];
        assert_eq!(
            plan(&made, &disk, false),
            [stopped(&[("사이에 바뀐 내용", "1 사람")])]
        );
        let removed = [entry("a", None, Some("1")), entry("a", None, Some("2"))];
        assert_eq!(plan(&removed, &disk, false), [stopped(&[])]);
        assert_eq!(plan(&made, &now(&[("a", None)]), true).len(), 1);
        assert!(matches!(
            plan(&made, &now(&[("a", None)]), true)[0],
            Step::Skip { .. }
        ));
    }

    #[test]
    fn a_change_that_was_not_kept_stops_that_file() {
        let mut lost = entry("a", None, None);
        lost.lost = true;
        let entries = [entry("a", Some("0"), Some("1")), lost];
        assert_eq!(
            plan(&entries, &now(&[("a", None)]), false),
            [skip("a", NOT_KEPT)]
        );
    }
}
