//! 되돌리기와 다시 하기 — 계획은 순수 함수이고, 실행은 도구의 경로 검사를 그대로 지난다. 보일 글은 부르는 쪽이 만든다.
//!
//! 여기서는 묻지 않는다. 사용자가 시킨 것만, 질문이 돌지 않을 때 부른다.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use omk_agent::{FILES_MOVED, Restored};
use omk_bridge_conn::sha256_hex;
use omk_bridge_host::visible;

use crate::changes::{Span, span};
use crate::desk::Session;
use crate::undo_store::{Entry, UndoStore};

/// 한 파일에 할 일. 내용은 sha256 으로 말한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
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
        why: Why,
        /// 사용자가 직접 찾아볼 조각.
        kept: Vec<(Kept, String)>,
    },
}

/// 그 파일을 건드리지 않은 까닭.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// 우리가 쓴 뒤에 바뀌었다.
    ChangedSince,
    /// 우리의 두 변경 사이에 다른 변경이 있다.
    ChangedBetween,
    /// 지금 내용을 읽지 못했다.
    Unreadable,
    /// 되돌릴 자료가 없다.
    NotKept,
    /// 하려 했으나 못 했다.
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// 질문 앞의 내용.
    Before,
    /// 사이에 바뀐 내용.
    Between,
}

/// 한 파일에 한 일. 이미 그 내용이던 파일은 없다. 글은 온 그대로다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Moved {
    /// `removed` 면 파일을 지웠다.
    Put { path: String, removed: bool },
    Skip {
        path: String,
        why: Why,
        kept: Vec<(Kept, PathBuf)>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undone {
    pub files: Vec<Moved>,
    /// 파일은 바꿨으나 되돌렸다는 것을 적지 못했다.
    pub not_recorded: Option<String>,
    pub end: End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// 모두 했다.
    All,
    /// 모두 이미 그 내용이었다.
    Same,
    /// 하지 못한 파일이 있다 — 다시 부르면 그것만 한 번 더 한다.
    Part,
    /// 하나도 못 했다. 다음에는 그다음 질문을 본다.
    Next,
    /// 하나도 못 했고 더 볼 질문도 없다.
    Stuck,
}

/// 세운 계획. 물어본 것과 하는 것이 같도록 [`run`] 은 이것만 한다.
#[derive(Debug, Clone)]
pub struct Plan {
    question: usize,
    redo: bool,
    earlier: bool,
    spans: Vec<Span>,
    steps: Vec<Step>,
}

impl Plan {
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// 마지막 질문이 아니라 더 앞의 질문이 바꾼 것이다.
    pub fn earlier(&self) -> bool {
        self.earlier
    }

    /// 바꿀 파일이 있다.
    pub fn writes(&self) -> bool {
        self.steps.iter().any(|s| matches!(s, Step::Put { .. }))
    }
}

/// 이번에 볼 질문에 할 일을 지금 디스크로 정한다. 아무것도 바꾸지 않는다. 할 질문이 없으면 `None`.
pub async fn plan(session: &Session, redo: bool) -> Option<Plan> {
    let (question, entries) = {
        let mut store = session.store();
        let q = store.next(redo)?;
        (q, store.left(q, redo))
    };
    let spans = span(&entries);
    let mut now = BTreeMap::new();
    for s in &spans {
        if session.tools.relinked(&s.path).await {
            // 어느 내용과도 같지 않다 — 그 뒤에 바뀐 것이다.
            now.insert(s.path.clone(), Some(String::new()));
        } else if let Ok(content) = session.tools.text(&s.path).await {
            now.insert(s.path.clone(), sha(content.as_deref()));
        }
    }
    let steps = decide(&entries, &now, redo);
    Some(Plan {
        question,
        redo,
        earlier: question < session.question.load(Ordering::SeqCst),
        spans,
        steps,
    })
}

/// `entries`는 한 질문의 것(쓴 차례). `now`는 경로 → 지금 디스크 내용의 sha256(없는 파일이면 None).
fn decide(entries: &[Entry], now: &BTreeMap<String, Option<String>>, redo: bool) -> Vec<Step> {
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
            return skip(s.path, Why::NotKept);
        }
        if !s.between.is_empty() {
            // 되돌리면 남의 글이 함께 사라진다. 그 글과 질문 앞의 글이 어디 있는지만 알린다.
            let before = if redo { &from } else { &to };
            let mut kept: Vec<_> = before
                .iter()
                .map(|sha| (Kept::Before, sha.clone()))
                .collect();
            let between = s.between.into_iter().flatten();
            kept.extend(between.map(|sha| (Kept::Between, sha)));
            return Step::Skip {
                path: s.path,
                why: Why::ChangedBetween,
                kept,
            };
        }
        match now.get(&s.path) {
            None => skip(s.path, Why::Unreadable),
            Some(current) if *current == to => Step::Same { path: s.path },
            Some(current) if *current == from => Step::Put {
                path: s.path,
                sha: to,
                from,
            },
            Some(_) => skip(s.path, Why::ChangedSince),
        }
    };
    span(entries).into_iter().map(one).collect()
}

/// 다음 질문 앞에 붙일 줄(영어).
fn note(paths: &[String], redo: bool) -> String {
    let what = if redo { "redid" } else { "undid" };
    let paths: Vec<String> = paths.iter().map(|p| visible::line(p)).collect();
    format!(
        "{FILES_MOVED}{what} the file changes of the previous request: {}]",
        paths.join(", ")
    )
}

/// 이어 연 대화에서 모델이 아직 모르는 되돌리기 — `asked` 는 그 대화에서 물은 수다.
pub(crate) fn untold(store: &UndoStore, asked: usize) -> Vec<String> {
    let moved = store.moved_after(asked);
    moved.map(|m| note(&m.paths, m.redo)).collect()
}

/// 끝까지 가지 못한 질문이 이미 바꾼 파일의 수. `before` 는 부르기 전의 질문 번호 — 질문이 아니었으면 그대로다.
pub fn left_behind(session: &Session, before: usize) -> usize {
    let now = session.question.load(Ordering::SeqCst);
    if now == before {
        return 0;
    }
    span(&session.store().left(now, false)).len()
}

pub(crate) fn sha(content: Option<&str>) -> Option<String> {
    content.map(|c| sha256_hex(c.as_bytes()))
}

/// 계획대로 한다. 세운 뒤에 바뀐 파일은 건드리지 않는다. 바꾼 것이 있으면 다음 질문에 그 사실이 실린다.
/// 도중에 버리지 않는다 — 바꾼 파일이 기록되지 않는다.
pub async fn run(session: &mut Session, plan: Plan) -> Undone {
    let Plan {
        question,
        redo,
        spans,
        steps,
        ..
    } = plan;
    let mut files = Vec::new();
    // 끝난 것(이미 그 내용이던 것까지)과 실제로 바꾼 것.
    let (mut settled, mut changed) = (Vec::new(), Vec::new());
    let mut modes = BTreeMap::new();
    for step in steps {
        match step {
            Step::Same { path } => settled.push(path),
            Step::Skip { path, why, kept } => {
                let store = session.store();
                let kept = kept.into_iter();
                let kept = kept.filter_map(|(what, sha)| Some((what, store.blob_path(&sha)?)));
                files.push(Moved::Skip {
                    path,
                    why,
                    kept: kept.collect(),
                });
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
                        if let Some(mode) = gone {
                            modes.insert(path.clone(), mode);
                        }
                        settled.push(path.clone());
                        changed.push(path.clone());
                        files.push(Moved::Put {
                            path,
                            removed: to.is_none(),
                        });
                    }
                    Err(why) => files.push(Moved::Skip {
                        path,
                        why: Why::Failed(why),
                        kept: Vec::new(),
                    }),
                }
            }
        }
    }
    let mut not_recorded = None;
    let end = if settled.is_empty() {
        match session.store().pass(question, redo) {
            true => End::Next,
            false => End::Stuck,
        }
    } else {
        not_recorded = {
            let seen = (session.talk.questions(), changed.as_slice());
            let mut store = session.store();
            store.mark(question, !redo, settled, modes, seen).err()
        };
        if files.iter().any(|f| matches!(f, Moved::Skip { .. })) {
            End::Part
        } else if changed.is_empty() {
            End::Same
        } else {
            End::All
        }
    };
    if !changed.is_empty() {
        // 되돌리기를 거듭했으면 앞의 알림도 남긴다.
        let line = note(&changed, redo);
        session.undone_note = Some(match session.undone_note.take() {
            Some(before) => format!("{before}\n{line}"),
            None => line,
        });
    }
    Undone {
        files,
        not_recorded,
        end,
    }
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

    fn skip(path: &str, why: Why) -> Step {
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
            (Some("x"), false, [skip("a", Why::ChangedSince)]),
            (Some("b"), true, [put("a", Some("a2"), Some("b"))]),
            (Some("a2"), true, same()),
            (Some("x"), true, [skip("a", Why::ChangedSince)]),
        ] {
            assert_eq!(decide(&entries, &now(&[("a", disk)]), redo), want);
        }
        assert_eq!(
            decide(&entries, &now(&[]), false),
            [skip("a", Why::Unreadable)]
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
            decide(&entries, &now(&[("a", Some("3")), ("b", None)]), false),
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
        let stopped = |kept: &[(Kept, &str)]| Step::Skip {
            path: "a".into(),
            why: Why::ChangedBetween,
            kept: kept.iter().map(|(w, s)| (*w, (*s).to_owned())).collect(),
        };
        assert_eq!(
            decide(&edited, &disk, false),
            [
                stopped(&[(Kept::Before, "0"), (Kept::Between, "1 사람")]),
                put("b", Some("x"), Some("y")),
            ]
        );
        // 새로 만든 파일은 통째로 지워진다. 사이에 지워진 것도 남의 변경이다.
        let made = [
            entry("a", None, Some("1")),
            entry("a", Some("1 사람"), Some("2")),
        ];
        assert_eq!(
            decide(&made, &disk, false),
            [stopped(&[(Kept::Between, "1 사람")])]
        );
        let removed = [entry("a", None, Some("1")), entry("a", None, Some("2"))];
        assert_eq!(decide(&removed, &disk, false), [stopped(&[])]);
        assert_eq!(decide(&made, &now(&[("a", None)]), true).len(), 1);
        assert!(matches!(
            decide(&made, &now(&[("a", None)]), true)[0],
            Step::Skip { .. }
        ));
    }

    #[test]
    fn a_change_that_was_not_kept_stops_that_file() {
        let mut lost = entry("a", None, None);
        lost.lost = true;
        let entries = [entry("a", Some("0"), Some("1")), lost];
        assert_eq!(
            decide(&entries, &now(&[("a", None)]), false),
            [skip("a", Why::NotKept)]
        );
    }
}
