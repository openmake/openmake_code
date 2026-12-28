//! 바뀐 파일의 비교와 되돌린 결과를 화면의 값으로 — 하는 일은 [`omk_desk::changes`]·[`omk_desk::undo`] 에 있다.

use omk_bridge_host::visible;
use omk_desk::ask::{self, Room};
use omk_desk::changes::{self, File, Now};
use omk_desk::undo::{End, Kept, Moved, Step, Undone, Why};
use serde::Serialize;

use crate::changed;
use crate::dialog::{BlockView, blocks};
use crate::key;
use crate::l10n::{Strings, Text};
use crate::look::Look;

/// 파일 하나에서 보일 만큼.
const FILE: Room = Room {
    lines: 2_000,
    chars: 100_000,
};
/// 비교 전체에서 보일 글자. 넘은 뒤의 파일은 이름과 줄 수만 준다.
const ALL_CHARS: usize = 1_000_000;

/// 바뀐 파일의 비교.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Changes {
    pub accepted: bool,
    /// 받지 않은 까닭. 화면의 언어로 되어 있다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 되돌릴 질문이 있다.
    pub undo: bool,
    /// 다시 할 질문이 있다.
    pub redo: bool,
    pub files: Vec<FileDiff>,
}

impl Changes {
    pub fn refused(text: String) -> Changes {
        Changes {
            text: Some(text),
            ..Changes::default()
        }
    }

    /// `all` 이면 대화 전체, 아니면 마지막으로 변경이 있던 질문.
    pub async fn read(look: Look, all: bool) -> Changes {
        let files = changes::of(&look.desk, all).await;
        let store = look.desk.store();
        Changes {
            accepted: true,
            text: None,
            undo: store.next_undo().is_some(),
            redo: store.next_redo().is_some(),
            files: shown(files, &look.strings),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileDiff {
    pub path: String,
    pub state: FileState,
    /// 읽지 못한 까닭.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub added: usize,
    pub removed: usize,
    pub blocks: Vec<BlockView>,
    /// 길어서 앞부분만 있다.
    pub cut: bool,
}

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

pub fn shown(files: Vec<File>, s: &Strings) -> Vec<FileDiff> {
    let mut left = ALL_CHARS;
    files
        .into_iter()
        .map(|f| {
            let mut d = FileDiff {
                path: visible::name_plain(&f.path),
                state: FileState::NoRecord,
                why: None,
                added: 0,
                removed: 0,
                blocks: Vec::new(),
                cut: false,
            };
            match f.now {
                Now::NoRecord => {}
                Now::Unread(why) => {
                    d.state = FileState::Unread;
                    d.why = Some(failed(&why, s));
                }
                Now::Differs { new, deleted, edit } => {
                    d.state = FileState::of(new, deleted);
                    let (rows, mut ends) = changed::lines(&edit);
                    (d.added, d.removed) = ask::count(&rows);
                    let room = Room {
                        chars: FILE.chars.min(left),
                        ..FILE
                    };
                    let (head, cut) = ask::preview(&rows, room);
                    d.cut = cut;
                    // 앞부분만 보이면 파일의 끝은 말하지 않는다.
                    ends.retain(|e| !cut || *e == changed::End::Crlf);
                    d.blocks = blocks(&head, &ends, s);
                    if edit.rough() {
                        let text = s.get(key!("confirm.rough")).to_owned();
                        d.blocks.insert(0, BlockView { mark: "skip", text });
                    }
                    let used: usize = head.iter().map(|r| r.text.encode_utf16().count()).sum();
                    left = left.saturating_sub(used);
                }
            }
            d
        })
        .collect()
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
pub fn undone(done: Undone, redo: bool, s: &Strings) -> (Vec<UndoneFile>, Option<String>) {
    let kept = |(what, at): (Kept, std::path::PathBuf)| {
        let k = match what {
            Kept::Before => key!("undo.kept.before"),
            Kept::Between => key!("undo.kept.between"),
        };
        s.text(&Text::with(k, visible::name_plain(&at.to_string_lossy())))
    };
    let one = |m| match m {
        Moved::Put { path, removed } => UndoneFile {
            path: visible::name_plain(&path),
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
            path: visible::name_plain(&path),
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
    use omk_agent::{ChangeKind, line_diff};

    use super::*;
    use crate::l10n::Lang;

    fn file(path: &str, old: &str, new: &str) -> File {
        File {
            path: path.into(),
            outside: false,
            now: Now::Differs {
                new: false,
                deleted: false,
                edit: ChangeKind::Edit(line_diff(old, new)),
            },
        }
    }

    #[test]
    fn a_long_comparison_is_cut_but_counted() {
        let s = Strings::new(Lang::En);
        let long = "x\n".repeat(5_000);
        let wide = "가".repeat(99_000);
        let mut files = vec![file("a\u{202e}", "1\n2", "1\n3"), file("long", "", &long)];
        files.extend((0..12).map(|n| file(&n.to_string(), "", &wide)));
        let all = shown(files, &s);
        assert!(!all[0].path.contains('\u{202e}'));
        assert_eq!((all[0].added, all[0].removed, all[0].cut), (1, 1, false));
        let marks: Vec<&str> = all[0].blocks.iter().map(|b| b.mark).collect();
        assert_eq!(marks, ["same", "remove", "add"]);
        assert!(all[1].cut && all[1].added == 5_000);
        let chars: usize = all
            .iter()
            .flat_map(|f| &f.blocks)
            .map(|b| b.text.chars().count())
            .sum();
        assert!(chars < ALL_CHARS + 50_000, "{chars}");
        let last = all.last().map(|f| (f.cut, f.added));
        assert_eq!(last, Some((true, 1)));
    }

    /// 확인 창과 같은 줄을 센다. 끝의 줄바꿈은 줄이 아니라 말로 알리고, 앞부분만 보일 때는 말하지 않는다.
    #[test]
    fn the_end_of_a_file_and_blanks_in_its_name_are_told() {
        let s = Strings::new(Lang::En);
        let long = "x\n".repeat(5_000) + "end";
        let all = shown(
            vec![
                file("a  b", "", "1\n2\n"),
                file("gone", "1\n2\n", "1\n3"),
                file("long", "", &long),
            ],
            &s,
        );
        assert_ne!(all[0].path, "a  b");
        assert_eq!((all[0].added, all[0].removed), (2, 0));
        assert_eq!(all[0].blocks.len(), 1);
        assert_eq!((all[1].added, all[1].removed), (1, 1));
        let last = |f: &FileDiff| f.blocks.last().map(|b| b.text.clone());
        assert_eq!(
            last(&all[1]).as_deref(),
            Some(s.get(key!("confirm.endGone")))
        );
        assert!(all[2].cut);
        assert_ne!(
            last(&all[2]).as_deref(),
            Some(s.get(key!("confirm.endMissing")))
        );
    }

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
        let (files, text) = undone(done, false, &s);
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
        let unread = File {
            path: "a".into(),
            outside: false,
            now: Now::Unread("EBUSY: resource busy or locked, open 'a'".into()),
        };
        let told = shown(vec![unread], &s).remove(0).why;
        assert_eq!(told.as_deref(), Some(s.get(key!("undo.why.busy"))));
        let text = text.unwrap_or_default();
        assert!(text.contains("full") && text.lines().count() == 2, "{text}");
    }
}
