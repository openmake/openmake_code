//! 바뀐 파일의 상태와 되돌린 결과를 화면의 값으로 — 하는 일은 [`omk_desk::undo`] 에 있고, 비교는 [`super::compare`] 다.

use omk_bridge_host::visible;
use omk_desk::undo::{End, Kept, Moved, Step, Undone, Why};
use serde::Serialize;

use crate::key;
use crate::l10n::{Strings, Text};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileState {
    Edited,
    New,
    Deleted,
    /// 바꾸기 전 내용이 남아 있지 않다.
    NoRecord,
    /// 지금 내용을 읽지 못했다.
    Unread,
}

impl FileState {
    pub(super) fn of(new: bool, deleted: bool) -> FileState {
        match (new, deleted) {
            (_, true) => FileState::Deleted,
            (true, false) => FileState::New,
            (false, false) => FileState::Edited,
        }
    }
}

/// 되돌린(다시 한) 파일 하나.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UndoneFile {
    pub path: String,
    pub state: UndoneState,
    /// 건드리지 않은 까닭.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// 사용자가 직접 찾아볼 파일.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UndoneState {
    Done,
    /// 지웠다.
    Removed,
    Skipped,
}

/// 화면에 보이는 파일 이름. 도구의 줄, 바뀐 것 조각, 목록, 비교, 되돌린 것이 모두 이 이름을 쓰고, 화면은 이 이름으로 비교를 연다.
pub(crate) fn name(path: &str, clean: &dyn Fn(&str) -> String) -> String {
    visible::name_plain(&clean(path))
}

/// 파일을 다루지 못한 까닭. Windows 는 다른 프로그램이 연 파일을 읽거나 바꾸거나 지우지 못하게 한다.
pub(super) fn failed(why: &str, s: &Strings) -> String {
    if why.contains("EBUSY") {
        return s.get(key!("undo.why.busy")).to_owned();
    }
    visible::line(why)
}

pub fn why(why: &Why, s: &Strings) -> String {
    let k = match why {
        Why::ChangedSince => key!("undo.why.since"),
        Why::ChangedBetween => key!("undo.why.between"),
        Why::Unreadable => key!("undo.why.unreadable"),
        Why::NotKept => key!("undo.why.notKept"),
        Why::Failed(why) => return failed(why, s),
    };
    s.get(k).to_owned()
}

/// 확인 창의 줄 — 하려는 일을 파일마다. 이미 그 내용인 파일은 없다.
pub fn asked(steps: &[Step], redo: bool, s: &Strings) -> Vec<String> {
    let line = |k, args: Vec<String>| {
        let args = args.into_iter().map(Text::Raw).collect();
        s.text(&Text::Key(k, args))
    };
    let one = |step: &Step| {
        Some(match step {
            Step::Same { .. } => return None,
            Step::Put { path, sha, .. } => {
                let k = match (sha, redo) {
                    (None, _) => key!("undo.ask.remove"),
                    (Some(_), false) => key!("undo.ask.undo"),
                    (Some(_), true) => key!("undo.ask.redo"),
                };
                line(k, vec![visible::name_plain(path)])
            }
            Step::Skip { path, why: w, .. } => line(
                key!("undo.ask.skip"),
                vec![visible::name_plain(path), why(w, s)],
            ),
        })
    };
    steps.iter().filter_map(one).collect()
}

/// 한 일과 그 아래의 한 줄.
pub fn undone(
    done: Undone,
    redo: bool,
    clean: &dyn Fn(&str) -> String,
    s: &Strings,
) -> (Vec<UndoneFile>, Option<String>) {
    let kept = |(what, at): (Kept, std::path::PathBuf)| {
        let k = match what {
            Kept::Before => key!("undo.kept.before"),
            Kept::Between => key!("undo.kept.between"),
        };
        s.text(&Text::with(k, visible::name_plain(&at.to_string_lossy())))
    };
    let one = |m| match m {
        Moved::Put { path, removed } => UndoneFile {
            path: name(&path, clean),
            state: match removed {
                true => UndoneState::Removed,
                false => UndoneState::Done,
            },
            why: None,
            kept: Vec::new(),
        },
        Moved::Skip {
            path,
            why: w,
            kept: at,
        } => UndoneFile {
            path: name(&path, clean),
            state: UndoneState::Skipped,
            why: Some(why(&w, s)),
            kept: at.into_iter().map(kept).collect(),
        },
    };
    let end = match (done.end, redo) {
        (End::All | End::Stuck, _) => None,
        (End::Same, _) => Some(key!("undo.end.same")),
        (End::Part, _) => Some(key!("undo.end.part")),
        (End::Next, false) => Some(key!("undo.end.earlier")),
        (End::Next, true) => Some(key!("undo.end.later")),
    };
    let lost = done
        .not_recorded
        .map(|w| s.text(&Text::with(key!("undo.end.notRecorded"), visible::line(&w))));
    let text: Vec<String> = lost
        .into_iter()
        .chain(end.map(|k| s.get(k).to_owned()))
        .collect();
    let text = (!text.is_empty()).then(|| text.join("\n"));
    (done.files.into_iter().map(one).collect(), text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::l10n::Lang;

    #[test]
    fn what_was_not_done_says_why_and_where_it_is() {
        let s = Strings::new(Lang::En);
        let done = Undone {
            files: vec![
                Moved::Put {
                    path: "a".into(),
                    removed: true,
                },
                Moved::Skip {
                    path: "b".into(),
                    why: Why::ChangedBetween,
                    kept: vec![(Kept::Between, "/k/1".into())],
                },
            ],
            not_recorded: Some("full".into()),
            end: End::Part,
        };
        let (files, text) = undone(done, false, &str::to_owned, &s);
        assert_eq!(files[0].state, UndoneState::Removed);
        assert_eq!(files[1].state, UndoneState::Skipped);
        assert_eq!(
            files[1].why.as_deref(),
            Some(s.get(key!("undo.why.between")))
        );
        assert!(files[1].kept[0].ends_with("/k/1"));
        let busy = Why::Failed("EBUSY: resource busy or locked, unlink 'a'".into());
        assert_eq!(super::why(&busy, &s), s.get(key!("undo.why.busy")));
        assert_eq!(super::why(&Why::Failed("x".into()), &s), "x");
        let text = text.unwrap_or_default();
        assert!(text.contains("full") && text.lines().count() == 2, "{text}");
    }
}
