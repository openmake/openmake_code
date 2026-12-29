//! 로컬 에이전트(`agent`)의 파일 변경 확인 창 — 바뀔 내용을 보인 뒤 묻는다. 셸 실행 확인(`confirm`)과 같은 차례를 쓴다.

use omk_agent::{Change, ChangeAnswer, ChangeKind};
use omk_bridge_host::visible;
use omk_desk::ask::{self, Mark, Row, rows};

use crate::confirm::from;
use crate::tty::{Terminal, Tty};

/// 화면의 한 줄 — `text` 는 그 줄의 내용(원문)이다.
fn show(r: &Row<'_>) -> String {
    let (color, mark) = match r.mark {
        Mark::Added => ("\x1b[32m", "+ "),
        Mark::Removed => ("\x1b[31m", "- "),
        Mark::Same => return format!("    {}", visible::exact(&r.text)),
        Mark::Skipped(n) => return format!("\x1b[2m  ⋯ 같은 줄 {n}개\x1b[0m"),
    };
    format!("{color}  {mark}{}\x1b[0m", visible::exact(&r.text))
}

/// 접어 둘 비교의 줄 수.
const FOLDED_LINES: usize = 400;

/// 묻지 않고 바꾼 것을 도구 줄 아래에 접어 보일 글 — (요약, 펼친 줄). 지운 것은 보일 줄이 없다.
pub(crate) fn folded(c: &Change) -> Option<(String, Vec<String>)> {
    let all = rows(&c.what);
    let (added, removed) = ask::count(&all);
    if added + removed == 0 {
        return None;
    }
    let mut lines: Vec<String> = all.iter().take(FOLDED_LINES).map(show).collect();
    if let Some(left) = all.len().checked_sub(FOLDED_LINES + 1) {
        lines.push(format!("  \x1b[2m… {}줄 더 있음 (/diff)\x1b[0m", left + 1));
    }
    let rough = rough(&c.what);
    let summary = format!("\x1b[2m  +{added} -{removed}{rough} (Ctrl+O 로 펼치고 접기)\x1b[0m");
    Some((summary, lines))
}

/// 줄마다 견주지 못했으면 수의 뒤에 붙일 말.
pub(crate) fn rough(what: &ChangeKind) -> &'static str {
    match what.rough() {
        true => " · 너무 많이 달라 줄마다 견주지 못함 — 바뀌지 않은 줄도 섞여 있음",
        false => "",
    }
}

fn whole(rows: &[Row<'_>]) -> String {
    let lines: Vec<String> = rows.iter().map(show).collect();
    lines.join("\n")
}

/// 앞부분과, 잘렸는지.
pub(crate) fn preview(rows: &[Row<'_>]) -> (String, bool) {
    let (head, cut) = ask::preview(rows, ask::CHANGE);
    (whole(&head), cut)
}

fn title(c: &Change, subagent: Option<&str>) -> String {
    let what = match &c.what {
        ChangeKind::New(s) => format!(
            "새 파일을 만들려 합니다\x1b[0m ({}줄, {} bytes)",
            s.lines().count(),
            s.len()
        ),
        ChangeKind::Edit(_) => format!("파일을 고치려 합니다\x1b[0m{}", rough(&c.what)),
        ChangeKind::Delete(n) => format!("파일을 지우려 합니다\x1b[0m ({n} bytes)"),
        ChangeKind::Unlink => "링크를 지우려 합니다\x1b[0m (링크만)".to_owned(),
    };
    let real = match &c.real {
        Some(r) if c.what == ChangeKind::Unlink => {
            format!(" (지우지 않는 파일: {})", visible::exact(r))
        }
        Some(r) => format!(" (실제 파일: {})", visible::exact(r)),
        None => String::new(),
    };
    format!(
        "\x1b[33m⚠ {}에이전트가 {what}: {}{real}",
        from(subagent),
        visible::exact(&c.path)
    )
}

/// 전체 화면의 확인 창에 보일 글 — 자르지 않은 전문이다.
pub(crate) fn described(change: &Change, subagent: Option<&str>) -> String {
    let rows = rows(&change.what);
    if rows.is_empty() {
        return title(change, subagent);
    }
    format!("{}\n{}", title(change, subagent), whole(&rows))
}

pub(crate) async fn ask(tty: &Tty, change: Change, subagent: Option<&str>) -> ChangeAnswer {
    ask_on(&mut tty.dialog().await, &change, subagent).await
}

async fn ask_on(term: &mut impl Terminal, change: &Change, subagent: Option<&str>) -> ChangeAnswer {
    if !term.interactive() {
        return ChangeAnswer::No;
    }
    let rows = rows(&change.what);
    let (shown, cut) = preview(&rows);
    term.say(&format!("\n{}", title(change, subagent)));
    if !shown.is_empty() {
        term.say(&shown);
    }
    if cut {
        term.say(&format!(
            "  \x1b[33m… 전체 {}줄 중 앞부분만 표시 (v=전체 보기)\x1b[0m",
            rows.len()
        ));
    }
    let more = if cut { " / v=전체 보기" } else { "" };
    let question = format!("  y=허용 / a=이 세션 동안 파일 변경 모두 / n=거부{more}: ");
    loop {
        // 입력이 끝났으면 답할 사람이 없다 — 거부.
        let Some(a) = term.ask(&question).await else {
            return ChangeAnswer::No;
        };
        return match a.to_lowercase().as_str() {
            "v" if cut => {
                term.say(&format!("\n{}\n", whole(&rows)));
                continue;
            }
            "y" | "yes" => ChangeAnswer::Yes,
            "a" => ChangeAnswer::All,
            _ => ChangeAnswer::No,
        };
    }
}

#[cfg(test)]
mod tests {
    use omk_agent::{Change, ChangeAnswer, ChangeKind, DiffLine};

    use super::ask_on;
    use crate::pending::testing::{FakeTerm, run};

    fn change(path: &str, what: ChangeKind) -> Change {
        Change {
            path: path.into(),
            real: None,
            what,
        }
    }

    fn asked(c: &Change, inputs: &[&str]) -> (ChangeAnswer, FakeTerm) {
        let mut t = FakeTerm::new(inputs);
        (run(ask_on(&mut t, c, None)), t)
    }

    #[test]
    fn only_y_and_a_allow() {
        let c = change("a", ChangeKind::Delete(3));
        for (input, want) in [
            ("Y", ChangeAnswer::Yes),
            ("yes", ChangeAnswer::Yes),
            ("a", ChangeAnswer::All),
            ("", ChangeAnswer::No),
            ("n", ChangeAnswer::No),
            ("v", ChangeAnswer::No),
            ("ㅛ", ChangeAnswer::No),
        ] {
            assert_eq!(asked(&c, &[input]).0, want, "{input}");
        }
        let (got, t) = asked(&c, &[]);
        assert_eq!(got, ChangeAnswer::No, "입력 끝");
        assert_eq!(
            t.said,
            ["\n\x1b[33m⚠ 에이전트가 파일을 지우려 합니다\x1b[0m (3 bytes): a"]
        );
        let mut t = FakeTerm::new(&["y"]);
        run(ask_on(&mut t, &c, Some("general")));
        assert!(t.said[0].contains("⚠ [하위 에이전트가 요청: general] 에이전트가 파일을"));
        let mut t = FakeTerm::new(&["y"]);
        t.tty = false;
        assert_eq!(run(ask_on(&mut t, &c, None)), ChangeAnswer::No);
        assert!(t.asked.is_empty());
    }

    /// 경로와 내용의 제어 문자가 화면을 고치지 못하고, 내용이 다른 줄로 보이지 않는다.
    #[test]
    fn what_is_shown_is_what_changes() {
        let lines = vec![
            DiffLine::Skipped(4),
            DiffLine::Same("같다".into()),
            DiffLine::Removed("a\r".into()),
            DiffLine::Added("b\x1b[2K\u{202e}".into()),
        ];
        let mut c = change("x\n  y\x1b[8m", ChangeKind::Edit(lines.into()));
        c.real = Some("z\r".into());
        let (_, t) = asked(&c, &["n"]);
        assert_eq!(
            t.said,
            [
                "\n\x1b[33m⚠ 에이전트가 파일을 고치려 합니다\x1b[0m: x\x1b[7m\\n\x1b[27m  y\x1b[7m\\x1b\x1b[27m[8m (실제 파일: z\x1b[7m\\r\x1b[27m)",
                "\x1b[2m  ⋯ 같은 줄 4개\x1b[0m\n    같다\n\x1b[31m  - a\x1b[7m\\r\x1b[27m\x1b[0m\n\x1b[32m  + b\x1b[7m\\x1b\x1b[27m[2K\x1b[7m\\u{202e}\x1b[27m\x1b[0m",
            ]
        );
    }

    /// 링크를 지울 때 가리키는 파일이 지워지는 것처럼 보이지 않는다.
    #[test]
    fn removing_a_link_says_what_stays() {
        let mut c = change("l", ChangeKind::Unlink);
        c.real = Some("a.txt ".into());
        assert_eq!(
            super::described(&c, None),
            "\x1b[33m⚠ 에이전트가 링크를 지우려 합니다\x1b[0m (링크만): l (지우지 않는 파일: a.txt\x1b[7m␣\x1b[27m)"
        );
    }

    #[test]
    fn a_long_change_says_it_is_cut_and_v_shows_it_all() {
        let many: Vec<String> = (0..60).map(|i| format!("줄{i}")).collect();
        for (content, last) in [
            (many.join("\n"), "+ 줄59"),
            (format!("{}끝", "가".repeat(5000)), "가끝"),
        ] {
            let c = change("a", ChangeKind::New(content));
            let (got, t) = asked(&c, &["v", "y"]);
            assert_eq!(got, ChangeAnswer::Yes);
            assert!(!t.said[1].contains(last));
            assert!(t.said[2].contains("앞부분만 표시"), "{}", t.said[2]);
            assert!(t.said[3].contains(last));
            assert!(t.asked[0].contains("v=전체 보기"));
        }
    }
}
