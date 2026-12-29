//! 바뀐 파일의 목록과 파일 하나의 비교 — 화면이 줄 번호를 붙여 한 단이나 두 단으로 그린다.
//!
//! 이름은 바뀐 기록에 있는 것만 듣는다. 다른 파일의 내용은 이 길로 나가지 않는다.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use omk_agent::{ChangeKind, DiffLine, line_diff};
use omk_bridge_host::visible;
use omk_desk::ask::{self, Mark, Room, Row};
use omk_desk::changes::{self, File, Miss, Now, Sides};
use omk_desk::undo_store::UndoStore;
use serde::Serialize;

use super::changes::{FileState, failed, name};
use crate::changed::{self, End};
use crate::code::{self, Kind, Lang, Span, View};
use crate::key;
use crate::l10n::Strings;
use crate::look::{Look, aside};

/// 파일 하나에서 보일 만큼.
const FILE: Room = Room {
    lines: 2_000,
    chars: 100_000,
};

/// 한 줄에서 보일 글자. 넘으면 바뀐 자리의 둘레만 보인다.
const WIDE: usize = 2_000;
/// 그때 바뀐 자리의 앞에 남기는 글자.
const LEAD: usize = 200;
const CUT: char = '⋯';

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
    /// 대화가 바꾼 뒤에 대화 밖에서도 바뀌었다 — 수와 비교에 그 줄도 들어 있다.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub outside: bool,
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
    /// 길어서 일부만 있다 — 앞부분이거나, 아주 긴 줄의 바뀐 둘레(`⋯`)다.
    pub cut: bool,
    /// 너무 많이 달라 줄마다 견주지 못했다 — 바뀌지 않은 줄도 지우고 더한 것으로 있고, 수도 그만큼 많다.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub rough: bool,
}

/// `old`·`new` 는 그쪽 파일의 줄 번호(1부터). `code` 는 색을 입힌 토막이다 — 이으면 `s` 와 같고, 입힐 색이 없으면 없다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Line {
    Same {
        old: usize,
        new: usize,
        s: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<code::Line>,
    },
    Add {
        new: usize,
        s: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<code::Line>,
    },
    Del {
        old: usize,
        s: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<code::Line>,
    },
    /// 같아서 건너뛴 줄의 수.
    Skip { n: usize },
    /// 줄이 아니라 알리는 말 — 줄 끝 문자, 읽지 못한 까닭.
    Note { s: String },
}

impl Line {
    /// 이 줄이 있는 쪽과 그 번호, 글, 색을 넣을 자리.
    fn on(&mut self, side: Side) -> Option<(usize, &str, &mut Option<code::Line>)> {
        match (self, side) {
            (Line::Same { new, s, code, .. } | Line::Add { new, s, code }, Side::New) => {
                Some((*new, s, code))
            }
            (Line::Del { old, s, code }, Side::Old) => Some((*old, s, code)),
            _ => None,
        }
    }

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
        let mut files = Vec::new();
        for span in changes::spans(&look.desk, all) {
            let sides = changes::read(&look.desk, span).await;
            let tools = look.desk.tools.clone();
            let of = move |f| ChangedFile::of(f, &|t| tools.clean(t));
            files.extend(aside(move || sides.file().map(of)).await);
        }
        let store = look.desk.store();
        Changed {
            accepted: true,
            undo: store.next_undo().is_some(),
            redo: store.next_redo().is_some(),
            files,
            ..Changed::default()
        }
    }

    /// 열지 않은 대화의 것. 되돌리기는 열어야 할 수 있다.
    pub fn stored(store: &UndoStore, all: bool, clean: &dyn Fn(&str) -> String) -> Changed {
        let files = changes::stored(store, all).into_iter();
        Changed {
            accepted: true,
            files: files.map(|f| ChangedFile::of(f, clean)).collect(),
            ..Changed::default()
        }
    }
}

impl ChangedFile {
    fn of(f: File, clean: &dyn Fn(&str) -> String) -> ChangedFile {
        let (state, (added, removed)) = match &f.now {
            Now::NoRecord => (FileState::NoRecord, (0, 0)),
            Now::Unread(_) => (FileState::Unread, (0, 0)),
            Now::Differs { new, deleted, edit } => (
                FileState::of(*new, *deleted),
                ask::count(&changed::lines(edit).0),
            ),
        };
        ChangedFile {
            path: name(&f.path, clean),
            state,
            added,
            removed,
            outside: f.outside,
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
        let named = |p: &str| name(p, &|t| look.desk.tools.clean(t)) == path;
        let sides = changes::one(&look.desk, all, named).await;
        let compared = move || {
            let clean = |t: &str| look.desk.tools.clean(t);
            Diff::of(sides, path, &clean, &look.strings)
        };
        aside(compared).await
    }

    /// 열지 않은 대화의 것. `path` 는 [`Changed::stored`] 가 준 이름이다.
    pub fn stored(
        store: &UndoStore,
        path: String,
        all: bool,
        clean: &dyn Fn(&str) -> String,
        s: &Strings,
    ) -> Diff {
        let named = |p: &str| name(p, clean) == path;
        let sides = changes::stored_one(store, all, named);
        Diff::of(sides, path, clean, s)
    }

    fn of(
        sides: Result<Sides, Miss>,
        path: String,
        clean: &dyn Fn(&str) -> String,
        s: &Strings,
    ) -> Diff {
        let sides = match sides {
            Ok(sides) => sides,
            Err(Miss::None) => return Diff::refused(s.get(key!("chat.side.none")).to_owned()),
            Err(Miss::Several) => {
                return Diff::refused(s.get(key!("chat.side.several")).to_owned());
            }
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
                let lang = code::of_path(&path);
                (state, compare(&old, &now, lang, clean, s))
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
    lang: Option<Lang>,
    clean: &dyn Fn(&str) -> String,
    s: &Strings,
) -> Compared {
    let edit = ChangeKind::Edit(line_diff(old, new));
    let (old, new) = (cleaned(old, clean), cleaned(new, clean));
    let mut got = rows(&edit, &old, &new, s);
    paint(&mut got.rows, lang, &old, &new);
    got
}

/// 이미 있는 줄들에 색을 입힌다. `old`·`new` 는 앞뒤 글 전체다 — 바뀐 곳만으로는 여러 줄의 주석과 문자열을 모른다.
pub(super) fn painted(
    got: &mut Compared,
    old: &str,
    new: &str,
    lang: Option<Lang>,
    clean: &dyn Fn(&str) -> String,
) {
    if lang.is_some() {
        paint(
            &mut got.rows,
            lang,
            &cleaned(old, clean),
            &cleaned(new, clean),
        );
    }
}

#[derive(Clone, Copy)]
enum Side {
    Old,
    New,
}

fn paint(rows: &mut [Line], lang: Option<Lang>, old: &[String], new: &[String]) {
    if lang.is_none() {
        return;
    }
    for (side, lines) in [(Side::Old, old), (Side::New, new)] {
        paint_side(rows, side, lang, lines);
    }
}

/// 한쪽의 줄들. 보이는 줄에는 화면의 글을 그대로 칠한다 — 빈칸까지 드러낸 줄도 토막을 이으면 그 글이다. 앞뒤 글과 맞지 않는 줄과
/// 줄여서 보인 줄에는 색이 없다.
fn paint_side(rows: &mut [Line], side: Side, lang: Option<Lang>, lines: &[String]) {
    // 어느 쪽이든 한도를 넘으면 앞부분에도 색이 없다. 파일을 보일 때와 같다.
    if lines.iter().map(|l| l.len() + 1).sum::<usize>() > code::COLOR_MAX {
        return;
    }
    let mut shown: HashMap<usize, &mut Option<code::Line>> = HashMap::new();
    let mut text: HashMap<usize, String> = HashMap::new();
    let (mut first, mut last) = (usize::MAX, 0);
    for (n, s, code) in rows.iter_mut().filter_map(|r| r.on(side)) {
        let Some(own) = n.checked_sub(1).and_then(|i| lines.get(i)) else {
            continue;
        };
        let bare = own.strip_suffix('\r').unwrap_or(own);
        let is = |own: &str| visible::code(own) == s || visible::command_plain(own) == s;
        if is(own) || is(bare) {
            text.insert(n, s.to_owned());
            shown.insert(n, code);
            (first, last) = (first.min(n), last.max(n));
        }
    }
    if shown.is_empty() {
        return;
    }
    // 앞의 줄들도 읽어야 여러 줄의 주석과 문자열을 안다. 뒤의 줄은 읽지 않아도 된다.
    let mut all = String::new();
    for (n, line) in (1..).zip(lines.iter().take(last)) {
        if n > 1 {
            all.push('\n');
        }
        match text.get(&n) {
            Some(s) => all.push_str(s),
            None => all.push_str(&visible::code(line)),
        }
    }
    let view = View {
        from: first - 1,
        ..View::ALL
    };
    let got = code::paint(lang, &all, view);
    for (n, line) in (first..).zip(got.lines) {
        let Some(code) = shown.remove(&n) else {
            continue;
        };
        let whole = |s: &String| *s == line.iter().map(|x: &Span| x.s.as_str()).collect::<String>();
        if line.iter().any(|x| x.k != Kind::Plain) && text.get(&n).is_some_and(whole) {
            *code = Some(line);
        }
    }
}

/// 도구가 한 변경 하나. 고친 것은 바뀐 곳의 앞뒤만 있으므로 이어진 줄끼리 가린다. 지운 것에는 줄이 없다.
pub fn change(what: &ChangeKind, clean: &dyn Fn(&str) -> String, s: &Strings) -> Compared {
    let lines = match what {
        ChangeKind::New(content) => return rows(what, &[], &cleaned(content, clean), s),
        ChangeKind::Edit(diff) => &diff.lines,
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
    let narrow = narrowed(&mut shown);
    let (head, cut) = ask::preview(&shown, FILE);
    let alike = alike(&head);
    let mut out: Vec<Line> = head
        .iter()
        .zip(at)
        .enumerate()
        .map(|(i, (r, (old, new)))| {
            let s = match alike.contains(&i) {
                true => visible::command_plain(&r.text),
                false => visible::code(&r.text),
            };
            match r.mark {
                Mark::Same => Line::Same {
                    old,
                    new,
                    s,
                    code: None,
                },
                Mark::Added => Line::Add { new, s, code: None },
                Mark::Removed => Line::Del { old, s, code: None },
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
        cut: cut || narrow,
        rough: edit.rough(),
    }
}

/// 아주 긴 줄은 바뀐 자리의 둘레만 남긴다 — 한 줄로 된 파일에서도 지운 쪽과 더한 쪽이 다 보인다. 줄인 것이 있으면 참.
fn narrowed(rows: &mut [Row<'_>]) -> bool {
    // 이어서 바뀐 줄들은 차례대로 짝을 짓는다.
    let mut from = vec![0; rows.len()];
    let (mut gone, mut made) = (Vec::new(), Vec::new());
    for (i, r) in rows.iter().enumerate() {
        match r.mark {
            Mark::Removed => gone.push(i),
            Mark::Added => made.push(i),
            Mark::Same | Mark::Skipped(_) => {}
        }
        let next = rows.get(i + 1).map(|r| r.mark);
        if !matches!(next, Some(Mark::Removed | Mark::Added)) {
            for (a, b) in gone.drain(..).zip(made.drain(..)) {
                let (x, y) = (rows[a].text.chars(), rows[b].text.chars());
                let same = x.zip(y).take_while(|(x, y)| x == y).count();
                (from[a], from[b]) = (same, same);
            }
        }
    }
    let mut any = false;
    for (r, from) in rows.iter_mut().zip(from) {
        // 바이트로 먼저 거른다 — 대개의 줄은 짧다.
        if r.text.len() <= WIDE || r.text.chars().nth(WIDE).is_none() {
            continue;
        }
        let from = from.saturating_sub(LEAD);
        let mut rest = r.text.chars().skip(from);
        let mut text = String::new();
        text.extend((from > 0).then_some(CUT));
        text.extend(rest.by_ref().take(WIDE));
        text.extend(rest.next().map(|_| CUT));
        r.text = text.into();
        any = true;
    }
    any
}

/// 이어서 바뀐 줄들에서 지운 줄과 더한 줄이 눈으로 같은 것 — 무엇이 달라졌는지 보이게 빈칸까지 드러낼 줄의 자리.
fn alike(rows: &[Row<'_>]) -> HashSet<usize> {
    let mut out = HashSet::new();
    let changed = |r: &Row<'_>| matches!(r.mark, Mark::Added | Mark::Removed);
    let mut at = 0;
    for part in rows.chunk_by(|a, b| changed(a) == changed(b)) {
        let mut seen: HashMap<String, Vec<usize>> = HashMap::new();
        // 한쪽만 있으면 견줄 것이 없다.
        if changed(&part[0]) && part.iter().any(|r| r.mark != part[0].mark) {
            for (i, r) in part.iter().enumerate() {
                seen.entry(visible::look(&r.text)).or_default().push(i);
            }
        }
        for same in seen.into_values() {
            let first = &part[same[0]];
            let differs =
                |f: fn(&Row<'_>, &Row<'_>) -> bool| same.iter().any(|i| f(&part[*i], first));
            // 가린 값만 다른 두 줄은 드러낼 것이 없다.
            if differs(|a, b| a.mark != b.mark) && differs(|a, b| a.text != b.text) {
                out.extend(same.iter().map(|i| at + i));
            }
        }
        at += part.len();
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::l10n::Lang as Speech;

    fn plain(old: &str, new: &str) -> Compared {
        compare(old, new, None, &str::to_owned, &Strings::new(Speech::En))
    }

    fn told(c: &Compared) -> Vec<String> {
        let one = |l: &Line| match l {
            Line::Same { old, new, s, .. } => format!("{old} {new} {s}"),
            Line::Add { new, s, .. } => format!("+{new} {s}"),
            Line::Del { old, s, .. } => format!("-{old} {s}"),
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

    /// 눈으로 같은 두 줄은 무엇이 다른지 보이고, 다른 줄의 들여쓰기는 그대로다.
    #[test]
    fn lines_that_look_alike_show_their_difference() {
        for (old, new, want) in [
            ("f(a)\n", "f(a)  \n", ["-1 f(a)", "+1 f(a)⟦␣␣⟧"]),
            ("a b\n", "a\u{a0}b\n", ["-1 a b", "+1 a⟦\\u{a0}⟧b"]),
            (
                "a\u{200b}\n",
                "a\\u{200b}\n",
                ["-1 a⟦\\u{200b}⟧", "+1 a\\u{200b}"],
            ),
            ("a\n", "a\u{3164}\n", ["-1 a", "+1 a\\u{3164}"]),
            ("  a  b\n", "    a  b\n", ["-1   a  b", "+1     a  b"]),
        ] {
            assert_eq!(told(&plain(old, new)), want);
        }
        // 이어진 바뀐 줄 가운데 짝이 있는 것만이다.
        let c = plain("x\n\ta  b\nc  d\n", "x\nc  d \nz  z\n");
        let want = ["1 1 x", "-2 \ta  b", "-3 c⟦␣␣⟧d", "+2 c⟦␣␣⟧d⟦␣⟧", "+3 z  z"];
        assert_eq!(told(&c), want);
    }

    #[test]
    fn a_long_file_shows_its_two_far_changes() {
        let old: String = (1..=2_500).map(|n| format!("{n}\n")).collect();
        let new = old.replacen("2\n", "둘\n", 1).replace("2499\n", "끝\n");
        let c = plain(&old, &new);
        assert_eq!((c.added, c.removed, c.cut, c.rough), (2, 2, false, false));
        let want = [
            "1 1 1",
            "-2 2",
            "+2 둘",
            "3 3 3",
            "4 4 4",
            "5 5 5",
            "…2490",
            "2496 2496 2496",
            "2497 2497 2497",
            "2498 2498 2498",
            "-2499 2499",
            "+2499 끝",
            "2500 2500 2500",
        ];
        assert_eq!(told(&c), want);
        // 차례를 뒤집으면 줄마다 견주지 못한다.
        let lines: Vec<String> = (1..=6_000).map(|n| format!("{n}\n")).collect();
        let back: String = lines.iter().rev().map(String::as_str).collect();
        let c = plain(&lines.concat(), &back);
        assert_eq!((c.added, c.removed, c.rough), (6_000, 6_000, true));
    }

    #[test]
    fn a_long_file_is_cut_but_counted() {
        let c = plain("", &"x\n".repeat(5_000));
        assert_eq!((c.added, c.rows.len(), c.cut), (5_000, FILE.lines, true));
        // 한 줄로 된 파일은 두 쪽의 바뀐 둘레가 보인다.
        let long = "가".repeat(150_000);
        let c = plain(&format!("{long}나{long}"), &format!("{long}다{long}"));
        let [Line::Del { s: old, .. }, Line::Add { s: new, .. }] = &c.rows[..] else {
            panic!("{:?}", c.rows.len());
        };
        assert!(c.cut && old.contains('나') && new.contains('다'));
        for s in [old, new] {
            assert_eq!(s.chars().count(), WIDE + 2);
            assert!(s.starts_with(CUT) && s.ends_with(CUT));
        }
        // 짝이 없으면 앞부분이다. 꼭 맞는 줄은 그대로다.
        let c = plain("", &format!("{long}\n"));
        assert!(c.cut && matches!(&c.rows[..], [Line::Add { s, .. }] if s.starts_with('가')));
        let c = plain("", &format!("{}\n", "가".repeat(WIDE)));
        assert!(!c.cut);
    }

    /// 가린 값만 바뀌어도 바뀐 줄이고, 여러 줄에 걸친 값도 새지 않으며, 번호는 어긋나지 않는다.
    #[test]
    fn known_secrets_are_hidden_without_moving_lines() {
        let hide = |t: &str| {
            let t = t.replace("KEY-1\nKEY-2\nKEY-3", "[REDACTED]");
            t.replace("sk-one", "[REDACTED]")
                .replace("sk-two", "[REDACTED]")
        };
        let s = Strings::new(Speech::En);
        let c = compare("a\nk=sk-one\n", "a\nk=sk-two\n", None, &hide, &s);
        assert_eq!((c.added, c.removed), (1, 1));
        assert_eq!(told(&c), ["1 1 a", "-2 k=[REDACTED]", "+2 k=[REDACTED]"]);
        let c = compare("a\nz\n", "a\nb KEY-1\nKEY-2\nKEY-3 c\nz\n", None, &hide, &s);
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
        let s = Strings::new(Speech::En);
        let hide = |t: &str| t.replace("K1\nK2", "[REDACTED]");
        let what = ChangeKind::Edit(line_diff(&old, &new));
        let got = change(&what, &hide, &s);
        assert_eq!(got, compare(&old, &new, None, &hide, &s));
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

    /// 토막을 이으면 줄의 글과 같다. 색이 있는 토막만 `번호 종류:글` 로 준다.
    fn inked(c: &Compared) -> Vec<String> {
        let mut out = Vec::new();
        for l in &c.rows {
            let (Line::Same {
                new: n, s, code, ..
            }
            | Line::Add { new: n, s, code }
            | Line::Del { old: n, s, code }) = l
            else {
                continue;
            };
            let Some(code) = code else { continue };
            assert_eq!(&code.iter().map(|x| x.s.as_str()).collect::<String>(), s);
            for x in code.iter().filter(|x| x.k != Kind::Plain) {
                let k = serde_json::to_value(x.k).unwrap();
                out.push(format!("{n} {}:{}", k.as_str().unwrap(), x.s));
            }
        }
        out
    }

    fn rust(old: &str, new: &str, clean: &dyn Fn(&str) -> String) -> Compared {
        compare(old, new, Some(Lang::Rust), clean, &Strings::new(Speech::En))
    }

    #[test]
    fn the_whole_file_decides_the_colours() {
        let same = &str::to_owned;
        // 주석이 보이지 않는 줄에서 시작해도 안다. 지운 쪽과 더한 쪽은 따로 읽는다.
        let body = "가\n".repeat(20);
        let old = format!("/*\n{body}fn a\n*/\nlet x = 1;\n");
        let new = format!("/*\n{body}fn b\n*/\nlet x = 1;\n");
        let got = inked(&rust(&old, &new, same));
        for want in ["22 com:fn a", "22 com:fn b", "24 kw:let", "24 num:1"] {
            assert!(got.contains(&want.to_owned()), "{want}: {got:?}");
        }
        assert!(!got.iter().any(|x| x.contains("kw:fn")), "{got:?}");
        let got = inked(&rust("/*\nfn a\n", "fn a\nfn b\n", same));
        assert!(got.contains(&"1 com:/*".to_owned()), "{got:?}");
        assert!(got.contains(&"2 kw:fn".to_owned()), "{got:?}");
        // 색이 있든 없든 글과 번호는 같다.
        assert_eq!(told(&rust(&old, &new, same)), told(&plain(&old, &new)));
        assert!(inked(&plain(&old, &new)).is_empty());
    }

    #[test]
    fn what_is_painted_is_what_is_shown() {
        let same = &str::to_owned;
        // 빈칸만 다른 줄은 드러낸 글을 칠한다.
        let c = rust("let a = 1;\n", "let a = 1; \n", same);
        assert!(told(&c).iter().any(|l| l.contains('␣')), "{:?}", told(&c));
        assert_eq!(inked(&c), ["1 kw:let", "1 num:1", "1 kw:let", "1 num:1"]);
        // 숨은 글자와 CRLF.
        let c = rust("let a = 1;\r\n", "let a = \"\u{202e}\";\r\n", same);
        assert!(
            inked(&c)
                .iter()
                .any(|x| x.starts_with("1 str:\"") && !x.contains('\u{202e}'))
        );
        // 가린 값은 토막에도 없다. 값이 여러 줄이어도 뒤의 줄 번호가 밀리지 않는다.
        let hide = |t: &str| {
            t.replace("KEY-1\nKEY-2", "[REDACTED]")
                .replace("sk-one", "[REDACTED]")
        };
        let c = rust(
            "let z = 0;\n",
            "let a = \"KEY-1\nKEY-2\";\nlet k = \"sk-one\";\nlet z = 0;\n",
            &hide,
        );
        let all = serde_json::to_string(&c).unwrap();
        assert!(!all.contains("KEY-") && !all.contains("sk-one"), "{all}");
        assert!(inked(&c).contains(&"4 num:0".to_owned()), "{:?}", inked(&c));
        // 줄여서 보인 줄에는 색이 없다.
        let long = format!("let a = \"{}\";", "x".repeat(WIDE));
        let c = rust("", &format!("{long}\nlet b = 2;\n"), same);
        assert_eq!(inked(&c), ["2 kw:let", "2 num:2"]);
    }

    #[test]
    fn a_file_over_the_limit_has_no_colours() {
        let same = &str::to_owned;
        let line = "let a = 1;\n";
        let big = line.repeat(code::COLOR_MAX / line.len() + 1);
        assert!(inked(&rust(&big, &format!("let b = 2;\n{big}"), same)).is_empty());
        let fits = line.repeat(code::COLOR_MAX / line.len() - 1);
        assert!(!inked(&rust(&fits, &format!("let b = 2;\n{fits}"), same)).is_empty());
    }

    /// 도는 중의 것은 바뀐 곳만 안다. 앞뒤 글이 그 줄과 맞지 않으면 색을 입히지 않는다.
    #[test]
    fn lines_already_shown_are_painted_from_the_whole() {
        let s = Strings::new(Speech::En);
        let same = &str::to_owned;
        let body = "가\n".repeat(20);
        let (old, new) = (format!("/*\n{body}fn a\n"), format!("/*\n{body}fn b\n"));
        let mut c = change(&ChangeKind::Edit(line_diff(&old, &new)), same, &s);
        assert!(inked(&c).is_empty());
        let before = told(&c);
        painted(&mut c, &old, &new, Some(Lang::Rust), same);
        assert!(
            inked(&c).contains(&"22 com:fn b".to_owned()),
            "{:?}",
            inked(&c)
        );
        assert_eq!(told(&c), before);
        let mut c = change(&ChangeKind::Edit(line_diff("fn a\n", "fn b\n")), same, &s);
        painted(&mut c, "", "let other = 1;\n", Some(Lang::Rust), same);
        assert!(inked(&c).is_empty());
    }

    /// 재어 볼 때만: `cargo test -p omk-app-core --lib how_long -- --ignored --nocapture`.
    #[test]
    #[ignore = "시간을 재기만 한다"]
    fn how_long_painting_takes() {
        let same = &str::to_owned;
        for (name, line, lines) in [
            ("50000줄", "let a=1;", 50_000),
            ("512KB", "    let value = call(\"text\", 12); // 말", 11_000),
            ("1MB", "    let value = call(\"text\", 12); // 말", 25_000),
        ] {
            let old = format!("{line}\n").repeat(lines);
            let new = format!("{old}fn last() {{}}\n");
            for lang in [None, Some(Lang::Rust)] {
                let from = std::time::Instant::now();
                let c = compare(&old, &new, lang, same, &Strings::new(Speech::En));
                eprintln!(
                    "{name} {} bytes {lang:?} {:?} 색 {}",
                    old.len(),
                    from.elapsed(),
                    inked(&c).len()
                );
            }
        }
    }
}
