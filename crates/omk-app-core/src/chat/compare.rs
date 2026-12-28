//! 바뀐 파일의 목록과 파일 하나의 비교 — 화면이 줄 번호를 붙여 한 단이나 두 단으로 그린다.
//!
//! 이름은 바뀐 기록에 있는 것만 듣는다. 다른 파일의 내용은 이 길로 나가지 않는다.

use std::borrow::Cow;

use omk_agent::{ChangeKind, DiffLine, line_diff};
use omk_bridge_host::visible;
use omk_desk::ask::{self, Mark, Room, Row};
use omk_desk::changes::{self, File, Now, Sides};
use omk_desk::undo_store::UndoStore;
use serde::Serialize;

use super::changes::{FileState, failed};
use crate::changed::{self, End};
use crate::key;
use crate::l10n::Strings;
use crate::look::Look;

/// 파일 하나에서 보일 만큼.
const FILE: Room = Room {
    lines: 2_000,
    chars: 100_000,
};

/// 바뀐 파일의 목록 — 이름과 줄 수만.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Changed {
    pub accepted: bool,
    /// 받지 않은 까닭. 화면의 언어로 되어 있다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 되돌릴 질문이 있다.
    pub undo: bool,
    /// 다시 할 질문이 있다.
    pub redo: bool,
    pub files: Vec<ChangedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangedFile {
    pub path: String,
    pub state: FileState,
    pub added: usize,
    pub removed: usize,
}

/// 파일 하나의 비교.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Diff {
    Refused {
        accepted: bool,
        text: String,
    },
    Shown {
        accepted: bool,
        path: String,
        state: FileState,
        #[serde(flatten)]
        lines: Compared,
    },
}

/// 비교의 줄들. 수는 자르기 전의 것이다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Compared {
    pub added: usize,
    pub removed: usize,
    pub rows: Vec<Line>,
    /// 길어서 앞부분만 있다.
    pub cut: bool,
}

/// `old`·`new` 는 그쪽 파일의 줄 번호(1부터).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Line {
    Same {
        old: usize,
        new: usize,
        s: String,
    },
    Add {
        new: usize,
        s: String,
    },
    Del {
        old: usize,
        s: String,
    },
    /// 같아서 건너뛴 줄의 수.
    Skip {
        n: usize,
    },
    /// 줄이 아니라 알리는 말 — 줄 끝 문자, 읽지 못한 까닭.
    Note {
        s: String,
    },
}

impl Line {
    pub(super) fn text(&self) -> &str {
        match self {
            Line::Same { s, .. } | Line::Add { s, .. } | Line::Del { s, .. } | Line::Note { s } => {
                s
            }
            Line::Skip { .. } => "",
        }
    }
}

impl Changed {
    pub fn refused(text: String) -> Changed {
        Changed {
            text: Some(text),
            ..Changed::default()
        }
    }

    /// `all` 이면 대화 전체, 아니면 마지막으로 변경이 있던 질문.
    pub async fn read(look: Look, all: bool) -> Changed {
        let files = changes::of(&look.desk, all).await;
        let store = look.desk.store();
        Changed {
            undo: store.next_undo().is_some(),
            redo: store.next_redo().is_some(),
            ..Changed::of(files)
        }
    }

    /// 열지 않은 대화의 것. 되돌리기는 열어야 할 수 있다.
    pub fn stored(store: &UndoStore, all: bool) -> Changed {
        Changed::of(changes::stored(store, all))
    }

    fn of(files: Vec<File>) -> Changed {
        let files = files.into_iter().map(|f| {
            let (state, (added, removed)) = match &f.now {
                Now::NoRecord => (FileState::NoRecord, (0, 0)),
                Now::Unread(_) => (FileState::Unread, (0, 0)),
                Now::Differs { new, deleted, edit } => (
                    FileState::of(*new, *deleted),
                    ask::count(&changed::lines(edit).0),
                ),
            };
            ChangedFile {
                path: visible::name_plain(&f.path),
                state,
                added,
                removed,
            }
        });
        Changed {
            accepted: true,
            files: files.collect(),
            ..Changed::default()
        }
    }
}

impl Diff {
    pub fn refused(text: String) -> Diff {
        Diff::Refused {
            accepted: false,
            text,
        }
    }

    /// `path` 는 [`Changed`] 가 준 이름이다.
    pub async fn read(look: Look, path: String, all: bool) -> Diff {
        let named = |p: &str| visible::name_plain(p) == path;
        let sides = changes::one(&look.desk, all, named).await;
        let clean = |t: &str| look.desk.tools.clean(t);
        Diff::of(sides, path, &clean, &look.strings)
    }

    /// 열지 않은 대화의 것. `path` 는 [`Changed::stored`] 가 준 이름이다.
    pub fn stored(
        store: &UndoStore,
        path: String,
        all: bool,
        clean: &dyn Fn(&str) -> String,
        s: &Strings,
    ) -> Diff {
        let named = |p: &str| visible::name_plain(p) == path;
        let sides = changes::stored_one(store, all, named);
        Diff::of(sides, path, clean, s)
    }

    fn of(sides: Option<Sides>, path: String, clean: &dyn Fn(&str) -> String, s: &Strings) -> Diff {
        let Some(sides) = sides else {
            return Diff::refused(s.get(key!("chat.side.none")).to_owned());
        };
        let (state, lines) = match sides {
            Sides { old: None, .. } => (FileState::NoRecord, Compared::default()),
            Sides { now: Err(why), .. } => {
                let why = Line::Note { s: failed(&why, s) };
                let lines = Compared {
                    rows: vec![why],
                    ..Compared::default()
                };
                (FileState::Unread, lines)
            }
            Sides {
                old: Some(old),
                now: Ok(now),
                ..
            } => {
                let state = FileState::of(old.is_none(), now.is_none());
                let (old, now) = (old.unwrap_or_default(), now.unwrap_or_default());
                (state, compare(&old, &now, clean, s))
            }
        };
        Diff::Shown {
            accepted: true,
            path,
            state,
            lines,
        }
    }
}

/// 두 글을 견준다. 수는 온 그대로의 글에서 세고, 보이는 글은 `clean` 을 거친다 — 가린 값만 바뀐 줄도 바뀐 줄로 남는다.
pub(super) fn compare(
    old: &str,
    new: &str,
    clean: &dyn Fn(&str) -> String,
    s: &Strings,
) -> Compared {
    let edit = ChangeKind::Edit(line_diff(old, new));
    rows(&edit, &cleaned(old, clean), &cleaned(new, clean), s)
}

/// 도구가 한 변경 하나. 고친 것은 바뀐 곳의 앞뒤만 있으므로 이어진 줄끼리 가린다. 지운 것에는 줄이 없다.
pub fn change(what: &ChangeKind, clean: &dyn Fn(&str) -> String, s: &Strings) -> Compared {
    let lines = match what {
        ChangeKind::New(content) => return rows(what, &[], &cleaned(content, clean), s),
        ChangeKind::Edit(lines) => lines,
        ChangeKind::Delete(_) | ChangeKind::Unlink => return Compared::default(),
    };
    let side = |own: fn(&DiffLine) -> Option<&str>| {
        let mut out: Vec<String> = Vec::new();
        for part in lines.split_inclusive(|l| matches!(l, DiffLine::Skipped(_))) {
            let near: Vec<&str> = part.iter().filter_map(own).collect();
            if !near.is_empty() {
                out.extend(cleaned(&near.join("\n"), clean));
            }
            if let Some(DiffLine::Skipped(n)) = part.last() {
                out.resize(out.len() + n, String::new());
            }
        }
        out
    };
    let old = side(|l| match l {
        DiffLine::Same(s) | DiffLine::Removed(s) => Some(s),
        DiffLine::Added(_) | DiffLine::Skipped(_) => None,
    });
    let new = side(|l| match l {
        DiffLine::Same(s) | DiffLine::Added(s) => Some(s),
        DiffLine::Removed(_) | DiffLine::Skipped(_) => None,
    });
    rows(what, &old, &new, s)
}

/// 줄마다 가린 글 — 줄의 수는 그대로다. 여러 줄에 걸친 값이 있으면 달라진 자리의 줄을 모두 가린다.
fn cleaned(text: &str, clean: &dyn Fn(&str) -> String) -> Vec<String> {
    let after = clean(text);
    let raw: Vec<&str> = text.split('\n').collect();
    let got: Vec<&str> = after.split('\n').collect();
    let own = |l: &&str| (*l).to_owned();
    if got.len() == raw.len() {
        return got.iter().map(own).collect();
    }
    let same = |(a, b): &(&&str, &&str)| a == b;
    let head = raw.iter().zip(&got).take_while(same).count();
    let tail = raw[head..]
        .iter()
        .rev()
        .zip(got[head.min(got.len())..].iter().rev());
    let tail = tail.take_while(same).count();
    let hidden = "[REDACTED]".to_owned();
    let middle = std::iter::repeat_n(hidden, raw.len() - head - tail);
    let ends = raw[raw.len() - tail..].iter().map(own);
    raw[..head]
        .iter()
        .map(own)
        .chain(middle)
        .chain(ends)
        .collect()
}

/// `old`·`new` 는 두 파일의 보일 줄이다.
fn rows(edit: &ChangeKind, old: &[String], new: &[String], s: &Strings) -> Compared {
    let (raw, mut ends) = changed::lines(edit);
    let (added, removed) = ask::count(&raw);
    if added + removed == 0 && ends.is_empty() {
        return Compared::default();
    }
    let crlf = ends.contains(&End::Crlf);
    let (mut a, mut b) = (0, 0);
    let mut at = Vec::with_capacity(raw.len());
    let mut shown = Vec::with_capacity(raw.len());
    for r in &raw {
        let (x, y) = match r.mark {
            Mark::Same => (1, 1),
            Mark::Removed => (1, 0),
            Mark::Added => (0, 1),
            Mark::Skipped(n) => (n, n),
        };
        (a, b) = (a + x, b + y);
        at.push((a, b));
        let line = match r.mark {
            Mark::Skipped(_) => None,
            Mark::Removed => old.get(a - 1),
            Mark::Same | Mark::Added => new.get(b - 1),
        };
        let line = line.map_or("", String::as_str);
        let line = if crlf {
            line.strip_suffix('\r').unwrap_or(line)
        } else {
            line
        };
        shown.push(Row {
            mark: r.mark,
            text: Cow::Borrowed(line),
        });
    }
    // 파일 끝의 줄바꿈 뒤는 줄이 아니다.
    if let Some(Row {
        mark: Mark::Skipped(n),
        ..
    }) = shown.last_mut()
        && new.last().is_some_and(String::is_empty)
    {
        *n = n.saturating_sub(1);
    }
    shown.retain(|r| r.mark != Mark::Skipped(0));
    let (head, cut) = ask::preview(&shown, FILE);
    let mut out: Vec<Line> = head
        .iter()
        .zip(at)
        .map(|(r, (old, new))| {
            let s = visible::code(&r.text);
            match r.mark {
                Mark::Same => Line::Same { old, new, s },
                Mark::Added => Line::Add { new, s },
                Mark::Removed => Line::Del { old, s },
                Mark::Skipped(n) => Line::Skip { n },
            }
        })
        .collect();
    // 앞부분만 보이면 파일의 끝은 말하지 않는다.
    ends.retain(|e| !cut || *e == End::Crlf);
    out.extend(ends.iter().map(|e| Line::Note {
        s: e.text(s).to_owned(),
    }));
    Compared {
        added,
        removed,
        rows: out,
        cut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::l10n::Lang;

    fn plain(old: &str, new: &str) -> Compared {
        compare(old, new, &str::to_owned, &Strings::new(Lang::En))
    }

    fn told(c: &Compared) -> Vec<String> {
        let one = |l: &Line| match l {
            Line::Same { old, new, s } => format!("{old} {new} {s}"),
            Line::Add { new, s } => format!("+{new} {s}"),
            Line::Del { old, s } => format!("-{old} {s}"),
            Line::Skip { n } => format!("…{n}"),
            Line::Note { .. } => "!".to_owned(),
        };
        c.rows.iter().map(one).collect()
    }

    #[test]
    fn every_line_has_its_own_number() {
        let old: String = (1..=20).map(|n| format!("{n}\n")).collect();
        let new = old.replace("10\n", "열\n하나 더\n");
        let c = plain(&old, &new);
        assert_eq!((c.added, c.removed, c.cut), (2, 1, false));
        assert_eq!(
            told(&c),
            [
                "…6",
                "7 7 7",
                "8 8 8",
                "9 9 9",
                "-10 10",
                "+10 열",
                "+11 하나 더",
                "11 12 11",
                "12 13 12",
                "13 14 13",
                "…7"
            ]
        );
        assert_eq!(told(&plain("", "\ta\r\nb\r\n")), ["+1 \ta", "+2 b", "!"]);
        assert_eq!(told(&plain("a\n", "a")), ["1 1 a", "!"]);
        assert_eq!(told(&plain("a\n", "a\n")), [""; 0]);
        // 보이지 않는 글자는 드러난다.
        assert_eq!(told(&plain("", "a\u{202e}b\n")), ["+1 a\\u{202e}b"]);
    }

    #[test]
    fn a_long_file_is_cut_but_counted() {
        let c = plain("", &"x\n".repeat(5_000));
        assert_eq!((c.added, c.rows.len(), c.cut), (5_000, FILE.lines, true));
        let c = plain("", &"가".repeat(FILE.chars + 1));
        assert!(
            c.cut
                && matches!(&c.rows[..], [Line::Add { s, .. }] if s.chars().count() == FILE.chars)
        );
    }

    /// 가린 값만 바뀌어도 바뀐 줄이고, 여러 줄에 걸친 값도 새지 않으며, 번호는 어긋나지 않는다.
    #[test]
    fn known_secrets_are_hidden_without_moving_lines() {
        let hide = |t: &str| {
            let t = t.replace("KEY-1\nKEY-2\nKEY-3", "[REDACTED]");
            t.replace("sk-one", "[REDACTED]")
                .replace("sk-two", "[REDACTED]")
        };
        let s = Strings::new(Lang::En);
        let c = compare("a\nk=sk-one\n", "a\nk=sk-two\n", &hide, &s);
        assert_eq!((c.added, c.removed), (1, 1));
        assert_eq!(told(&c), ["1 1 a", "-2 k=[REDACTED]", "+2 k=[REDACTED]"]);
        let c = compare("a\nz\n", "a\nb KEY-1\nKEY-2\nKEY-3 c\nz\n", &hide, &s);
        assert_eq!(
            told(&c),
            [
                "1 1 a",
                "+2 [REDACTED]",
                "+3 [REDACTED]",
                "+4 [REDACTED]",
                "2 5 z"
            ]
        );
    }

    /// 도구의 변경은 앞뒤만 있어도 두 글을 견준 것과 같다.
    #[test]
    fn a_folded_change_reads_the_same() {
        let old: String = (1..=30).map(|n| format!("{n}\n")).collect();
        let new = old.replacen("5\n", "K1\nK2\n", 1);
        let s = Strings::new(Lang::En);
        let hide = |t: &str| t.replace("K1\nK2", "[REDACTED]");
        let what = ChangeKind::Edit(line_diff(&old, &new));
        let got = change(&what, &hide, &s);
        assert_eq!(got, compare(&old, &new, &hide, &s));
        assert!(!format!("{got:?}").contains("K1"));
        let what = ChangeKind::New("a\nK1\nK2".into());
        assert_eq!(
            told(&change(&what, &hide, &s))[..3],
            ["+1 a", "+2 [REDACTED]", "+3 [REDACTED]"]
        );
        assert_eq!(
            change(&ChangeKind::Delete(3), &hide, &s),
            Compared::default()
        );
    }

    #[test]
    fn json_shape() {
        let shown = Diff::Shown {
            accepted: true,
            path: "a".into(),
            state: FileState::NoRecord,
            lines: plain("a\n", "b\n"),
        };
        let want = serde_json::json!({
            "accepted": true, "path": "a", "state": "norecord", "added": 1, "removed": 1, "cut": false,
            "rows": [{"t": "del", "old": 1, "s": "a"}, {"t": "add", "new": 1, "s": "b"}],
        });
        assert_eq!(serde_json::to_value(shown).ok(), Some(want));
        let no = serde_json::json!({"accepted": false, "text": "x"});
        assert_eq!(
            serde_json::to_value(Diff::refused("x".into())).ok(),
            Some(no)
        );
    }
}
