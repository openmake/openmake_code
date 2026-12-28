//! 확인 창과 바뀐 파일 목록이 함께 쓰는 바뀐 줄 — 두 곳의 수가 같다.
//!
//! 코어는 글을 줄바꿈으로 나눠 견주므로, 줄바꿈으로 끝나는 파일의 끝에 빈 줄이 하나 더 나온다. 여기서 그것을 빼고, 끝의 줄바꿈이 달라지면 말로
//! 알린다.

use std::borrow::Cow;

use omk_agent::ChangeKind;
use omk_desk::ask::{self, Mark, Row};

use crate::key;
use crate::l10n::Strings;

/// 줄 끝에 대해 말로 알릴 것.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// 새 내용이 줄바꿈으로 끝나지 않는다.
    Missing,
    Gone,
    Added,
    /// 보이는 줄이 모두 CRLF 로 끝난다. 줄마다 적으면 Windows 의 파일을 읽을 수 없다.
    Crlf,
}

impl End {
    pub fn text(self, s: &Strings) -> &str {
        s.get(match self {
            End::Missing => key!("confirm.endMissing"),
            End::Gone => key!("confirm.endGone"),
            End::Added => key!("confirm.endAdded"),
            End::Crlf => key!("confirm.endCrlf"),
        })
    }
}

pub fn lines(what: &ChangeKind) -> (Vec<Row<'_>>, Vec<End>) {
    let mut rows = ask::rows(what);
    // 끝이 보이지 않으면 두 쪽의 끝은 같다.
    if rows.is_empty() || matches!(rows.last(), Some(r) if matches!(r.mark, Mark::Skipped(_))) {
        let crlf = crlf(&mut rows, true, true);
        return (rows, crlf.into_iter().collect());
    }
    let old = cut(&mut rows, Mark::Removed, Mark::Added);
    let new = cut(&mut rows, Mark::Added, Mark::Removed);
    let has = |side| {
        rows.iter()
            .any(|r| r.mark == side || !matches!(r.mark, Mark::Added | Mark::Removed))
    };
    let end = match (has(Mark::Removed), has(Mark::Added)) {
        (_, false) => None,
        (false, true) => (!new).then_some(End::Missing),
        (true, true) => match (old, new) {
            (true, false) => Some(End::Gone),
            (false, true) => Some(End::Added),
            _ => None,
        },
    };
    let crlf = crlf(&mut rows, old, new);
    (rows, end.into_iter().chain(crlf).collect())
}

/// 줄이 모두 CRLF 로 끝나면 `\r` 을 뗀다. 하나라도 다르면 그대로 둬서 어느 줄이 다른지 드러나게 한다.
/// `old`·`new` 는 그 파일이 줄바꿈으로 끝났는가 — 아니면 마지막 줄에는 `\r` 이 없어도 된다.
fn crlf(rows: &mut [Row<'_>], old: bool, new: bool) -> Option<End> {
    let last = |side| {
        rows.iter()
            .rposition(|r| r.mark == side || r.mark == Mark::Same)
    };
    let (last_old, last_new) = (last(Mark::Removed), last(Mark::Added));
    let open = |i: usize, mark: Mark| {
        (mark == Mark::Added || !old && last_old == Some(i))
            && (mark == Mark::Removed || !new && last_new == Some(i))
    };
    let mut any = false;
    for (i, r) in rows.iter().enumerate() {
        if matches!(r.mark, Mark::Skipped(_)) {
            continue;
        }
        match r.text.ends_with('\r') {
            true => any = true,
            false if open(i, r.mark) => {}
            false => return None,
        }
    }
    if !any {
        return None;
    }
    for r in rows {
        if r.text.ends_with('\r') {
            match &mut r.text {
                Cow::Borrowed(t) => *t = &t[..t.len() - 1],
                Cow::Owned(t) => {
                    t.pop();
                }
            }
        }
    }
    Some(End::Crlf)
}

/// 한쪽 파일의 끝에 남은 빈 줄을 뺀다. 두 쪽에 같이 있던 줄이면 다른 쪽의 것으로 남긴다. 그 파일이 줄바꿈으로 끝났으면 참.
fn cut(rows: &mut Vec<Row<'_>>, side: Mark, other: Mark) -> bool {
    let last = rows
        .iter()
        .rposition(|r| r.mark == side || r.mark == Mark::Same);
    let Some(i) = last.filter(|i| rows[*i].text.is_empty()) else {
        return false;
    };
    if rows[i].mark == side {
        rows.remove(i);
    } else {
        rows[i].mark = other;
    }
    true
}

#[cfg(test)]
mod tests {
    use omk_agent::line_diff;

    use super::*;

    fn shown(what: &ChangeKind) -> (String, Option<End>) {
        let (rows, end) = lines(what);
        let all = rows.iter().map(|r| match r.mark {
            Mark::Added => format!("+{}", r.text),
            Mark::Removed => format!("-{}", r.text),
            Mark::Same => format!("={}", r.text),
            Mark::Skipped(_) => "…".to_owned(),
        });
        (all.collect::<Vec<_>>().join("|"), end.first().copied())
    }

    #[test]
    fn a_final_newline_is_not_a_line() {
        for (text, want, end) in [
            ("a\nb\n", "+a|+b", None),
            ("a\n\n", "+a|+", None),
            ("a", "+a", Some(End::Missing)),
            ("\n", "+", None),
            ("", "", None),
        ] {
            assert_eq!(
                shown(&ChangeKind::New(text.into())),
                (want.into(), end),
                "{text:?}"
            );
        }
        for (old, new, want, end) in [
            ("a\n", "a\nb\n", "=a|+b", None),
            ("a\nb\n", "a\n", "=a|-b", None),
            ("a\n\n", "a\n", "=a|-", None),
            ("a\n", "a\n\n", "=a|+", None),
            ("a\n", "a", "=a", Some(End::Gone)),
            ("a", "a\n", "=a", Some(End::Added)),
            ("a\n", "b", "-a|+b", Some(End::Gone)),
            ("a", "b\n", "-a|+b", Some(End::Added)),
            ("a", "b", "-a|+b", None),
            ("", "a\n", "+a", None),
            ("", "a", "+a", Some(End::Missing)),
            ("a\n", "", "-a", None),
            ("a", "", "-a", None),
        ] {
            assert_eq!(
                shown(&ChangeKind::Edit(line_diff(old, new))),
                (want.into(), end),
                "{old:?} → {new:?}"
            );
        }
        // 끝에서 먼 곳만 바뀌면 끝은 말하지 않는다.
        let long = "x\n".repeat(20);
        let (rows, end) = shown(&ChangeKind::Edit(line_diff(
            &format!("a\n{long}"),
            &format!("b\n{long}"),
        )));
        assert!(rows.ends_with('…') && end.is_none(), "{rows}");
    }

    #[test]
    fn lines_that_all_end_in_crlf_say_so_once() {
        use End::{Added, Crlf, Gone, Missing};
        let of = |what: &ChangeKind| (shown(what).0, lines(what).1);
        for (old, new, want, ends) in [
            ("a\r\nb\r\n", "a\r\nc\r\n", "=a|-b|+c", vec![Crlf]),
            ("a\r\nb", "a\r\nc", "=a|-b|+c", vec![Crlf]),
            ("a\r\nb\r\n", "a\r\nb", "=a|-b|+b", vec![Gone, Crlf]),
            ("a\r\nb", "a\r\nb\r\n", "=a|-b|+b", vec![Added, Crlf]),
            // 줄 끝이 바뀌거나 섞였으면 그 줄에서 드러난다.
            ("a\r\n", "a\n", "-a\r|+a", vec![]),
            ("a\r\nb\r\n", "a\r\nb\n", "=a\r|-b\r|+b", vec![]),
            ("a\r\nb\n", "a\r\nc\n", "=a\r|-b|+c", vec![]),
            ("a\nb\n", "a\nc\n", "=a|-b|+c", vec![]),
        ] {
            let what = ChangeKind::Edit(line_diff(old, new));
            assert_eq!(of(&what), (want.into(), ends), "{old:?} → {new:?}");
        }
        assert_eq!(
            of(&ChangeKind::New("a\r\nb".into())),
            ("+a|+b".into(), vec![Missing, Crlf])
        );
        // 멀리 접힌 뒤가 있으면 마지막으로 보인 줄도 파일의 끝이 아니다.
        let long = "x\r\n".repeat(20);
        let what = ChangeKind::Edit(line_diff(&format!("a\r\n{long}"), &format!("b\r\n{long}")));
        let (rows, ends) = of(&what);
        assert!(!rows.contains('\r') && ends == [Crlf], "{rows}");
    }

    /// 보인 줄과 접힌 수에서 두 파일을 되살릴 수 있다 — 빠지거나 더해진 줄이 없다.
    #[test]
    fn nothing_but_the_final_newline_is_left_out() {
        let all: Vec<String> = (0..81u32)
            .map(|n| {
                let of = |i: u32| ["", "a", "\n"][(n / 3u32.pow(i) % 3) as usize];
                (0..4).map(of).collect()
            })
            .collect();
        for old in &all {
            for new in &all {
                let what = ChangeKind::Edit(line_diff(old, new));
                let (rows, _) = lines(&what);
                let folded = matches!(rows.last(), Some(r) if matches!(r.mark, Mark::Skipped(_)));
                for (side, text) in [(Mark::Removed, old), (Mark::Added, new)] {
                    // 끝까지 접혔으면 끝의 빈 줄도 접힌 수에 든다.
                    let want: Vec<&str> = if folded {
                        text.split('\n').collect()
                    } else {
                        text.lines().collect()
                    };
                    let mut got: Vec<&str> = Vec::new();
                    for r in &rows {
                        match r.mark {
                            Mark::Skipped(n) => got.extend(&want[got.len()..got.len() + n]),
                            m if m == side || m == Mark::Same => got.push(&r.text),
                            _ => {}
                        }
                    }
                    assert_eq!(got, want, "{old:?} → {new:?}");
                }
            }
        }
    }
}
