//! 확인 창과 바뀐 파일 목록이 함께 쓰는 바뀐 줄 — 두 곳의 수가 같다.
//!
//! 코어는 글을 줄바꿈으로 나눠 견주므로, 줄바꿈으로 끝나는 파일의 끝에 빈 줄이 하나 더 나온다. 여기서 그것을 빼고, 끝의 줄바꿈이 달라지면 말로
//! 알린다.

use omk_agent::ChangeKind;
use omk_desk::ask::{self, Mark, Row};

/// 파일 끝의 줄바꿈에 대해 알릴 것.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// 새 내용이 줄바꿈으로 끝나지 않는다.
    Missing,
    Gone,
    Added,
}

pub fn lines(what: &ChangeKind) -> (Vec<Row<'_>>, Option<End>) {
    let mut rows = ask::rows(what);
    // 끝이 보이지 않으면 두 쪽의 끝은 같다.
    if rows.is_empty() || matches!(rows.last(), Some(r) if matches!(r.mark, Mark::Skipped(_))) {
        return (rows, None);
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
    (rows, end)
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
        (all.collect::<Vec<_>>().join("|"), end)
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
