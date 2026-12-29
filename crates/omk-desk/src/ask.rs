//! 허락을 물을 때 무엇을 보이고 무엇을 내놓는가 — CLI 의 확인 창과 앱의 확인 창이 같은 판정을 쓴다. 글이 아니라 값을 내준다: 글과 색은
//! 화면마다 만든다. 여기의 글(명령·인자·파일 내용)은 모델이나 서버가 준 원문이므로, 보이는 쪽이 보이는 꼴(`visible`)로 바꾼다.

use std::borrow::Cow;

use omk_agent::{ChangeKind, DiffLine, McpCall};
use omk_bridge_core::exec::{ConfirmKind, ConfirmRequest};
use omk_bridge_core::platform::Platform;

use crate::text::{head16, len16};

/// 명령 실행을 물을 때 명령 앞에 보일 줄. 차례대로 보인다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line<'a> {
    /// 누가 무엇을 하려 하는가. 코어가 알려 주는 종류로만 정한다 — 명령의 글은 서버가 정할 수 있다.
    Title {
        subagent: Option<&'a str>,
        what: What,
        folder: &'a str,
    },
    /// 끝낼 때까지 돌며 포트를 연다. 네트워크는 막지 않는다.
    KeepsRunning,
    /// 스킬이 시켰다는 알림 — 경계가 아니다.
    Skill(&'a str),
    /// 가두지 못한다. 허용하면 무엇을 읽을 수 있는지 그대로 알린다.
    Unconfined(Regain),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    Command,
    /// 계속 도는 서버.
    Server,
    /// 샌드박스 없이 띄우는 개발 도구.
    Tool,
    Upload,
}

/// 격리를 되찾는 방법 — 그것이 맞는 곳에서만 알린다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Regain {
    /// 끈 환경 변수를 지운다.
    Unset,
    /// bubblewrap 을 쓸 수 있게 한다.
    Bubblewrap,
    Never,
}

/// 이 PC 의 사정.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub platform: Platform,
    /// 샌드박스를 스스로 껐는가(`OMK_BRIDGE_SANDBOX=0`).
    pub opted_out: bool,
}

pub fn lines<'a>(
    req: &'a ConfirmRequest,
    subagent: Option<&'a str>,
    skill: Option<&'a str>,
    place: Place,
) -> Vec<Line<'a>> {
    let what = match req.kind {
        ConfirmKind::Exec if req.long => What::Server,
        ConfirmKind::Exec => What::Command,
        ConfirmKind::Tool => What::Tool,
        ConfirmKind::Upload => What::Upload,
    };
    let title = Line::Title {
        subagent,
        what,
        folder: &req.base,
    };
    let unconfined = (!req.confined).then(|| Line::Unconfined(regain(place)));
    std::iter::once(title)
        .chain(req.long.then_some(Line::KeepsRunning))
        .chain(skill.map(Line::Skill))
        .chain(unconfined)
        .collect()
}

pub fn regain(place: Place) -> Regain {
    match place {
        Place {
            opted_out: true, ..
        } => Regain::Unset,
        Place {
            platform: Platform::Linux,
            ..
        } => Regain::Bubblewrap,
        _ => Regain::Never,
    }
}

/// "모두 허용"을 내놓는가. 작업 안의 명령이고 코어가 받을 때(`taken` — 샌드박스가 켜진 macOS)만이다. 계속 도는 명령은 코어가 이번 것만
/// 허용한 것으로 낮추므로 내놓지 않는다.
pub fn offers_all(task: Option<&str>, long: bool, taken: bool) -> bool {
    taken && !long && task.is_some_and(|t| !t.is_empty())
}

/// 바뀔 내용의 한 줄.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row<'a> {
    pub mark: Mark,
    pub text: Cow<'a, str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Added,
    Removed,
    Same,
    /// 같아서 보이지 않는 줄의 수. 글은 비었다.
    Skipped(usize),
}

/// 바뀔 내용의 줄들. 지우는 것에는 없다.
pub fn rows(what: &ChangeKind) -> Vec<Row<'_>> {
    let row = |mark, text| Row {
        mark,
        text: Cow::Borrowed(text),
    };
    match what {
        ChangeKind::New(content) => content.split('\n').map(|l| row(Mark::Added, l)).collect(),
        ChangeKind::Edit(diff) => diff
            .lines
            .iter()
            .map(|l| match l {
                DiffLine::Same(s) => row(Mark::Same, s.as_str()),
                DiffLine::Removed(s) => row(Mark::Removed, s),
                DiffLine::Added(s) => row(Mark::Added, s),
                DiffLine::Skipped(n) => row(Mark::Skipped(*n), ""),
            })
            .collect(),
        ChangeKind::Delete(_) | ChangeKind::Unlink => Vec::new(),
    }
}

/// 더한 줄과 뺀 줄의 수.
pub fn count(rows: &[Row<'_>]) -> (usize, usize) {
    let of = |mark| rows.iter().filter(|r| r.mark == mark).count();
    (of(Mark::Added), of(Mark::Removed))
}

/// 먼저 보일 만큼. 글자는 UTF-16 단위로 센다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    pub lines: usize,
    pub chars: usize,
}

/// 파일 변경.
pub const CHANGE: Room = Room {
    lines: 40,
    chars: 4000,
};
/// MCP 도구의 인자.
pub const ARGUMENTS: Room = Room {
    lines: 40,
    chars: 2000,
};
/// 명령. 줄의 수는 전체의 것을 따로 알린다.
pub const COMMAND: Room = Room {
    lines: usize::MAX,
    chars: 800,
};

/// 앞부분과, 잘렸는가. 잘렸으면 보이는 쪽은 그것을 알리고 전문을 볼 길을 준다 — 뒤쪽을 못 본 채 허용하지 않게.
pub fn preview<'a>(rows: &[Row<'a>], room: Room) -> (Vec<Row<'a>>, bool) {
    let mut left = room.chars;
    let mut head = Vec::new();
    for r in rows.iter().take(room.lines) {
        let len = len16(&r.text);
        if len > left {
            head.push(Row {
                mark: r.mark,
                text: head16(&r.text, left).into(),
            });
            return (head, true);
        }
        left -= len;
        head.push(r.clone());
    }
    (head, rows.len() > room.lines)
}

/// 글의 앞부분과, 잘렸는가 — [`preview`] 와 같다.
pub fn head(all: &str, room: Room) -> (String, bool) {
    let end = all.match_indices('\n').nth(room.lines.saturating_sub(1));
    let lines = end.and_then(|(at, _)| all.get(..at)).unwrap_or(all);
    let cut = lines.len() < all.len() || len16(lines) > room.chars;
    (head16(lines, room.chars), cut)
}

/// 이 MCP 서버가 이 PC 에서 가두지 않은 채 도는가. 원격 서버는 이 PC 에서 돌지 않는다.
pub fn runs_free(call: &McpCall) -> bool {
    call.isolated == Some(false)
}

#[cfg(test)]
mod tests {
    use omk_bridge_core::pending_exec::Gone;
    use tokio::sync::oneshot;

    use super::*;

    fn req(kind: ConfirmKind, long: bool, confined: bool) -> ConfirmRequest {
        ConfirmRequest {
            command: "rm -rf x".into(),
            task_id: None,
            base: "/w".into(),
            kind,
            confined,
            long,
            settled: oneshot::channel().1,
            gone: Gone::never(),
        }
    }

    const MAC: Place = Place {
        platform: Platform::Darwin,
        opted_out: false,
    };

    #[test]
    fn the_title_follows_the_kind_and_the_rest_keeps_its_order() {
        for (kind, long, what) in [
            (ConfirmKind::Exec, false, What::Command),
            (ConfirmKind::Exec, true, What::Server),
            (ConfirmKind::Tool, false, What::Tool),
            (ConfirmKind::Upload, false, What::Upload),
        ] {
            for confined in [true, false] {
                for (subagent, skill) in [(None, None), (Some("general"), Some("스킬"))] {
                    let req = req(kind, long, confined);
                    let mut want = vec![Line::Title {
                        subagent,
                        what,
                        folder: "/w",
                    }];
                    if long {
                        want.push(Line::KeepsRunning);
                    }
                    if let Some(s) = skill {
                        want.push(Line::Skill(s));
                    }
                    if !confined {
                        want.push(Line::Unconfined(Regain::Never));
                    }
                    assert_eq!(lines(&req, subagent, skill, MAC), want);
                }
            }
        }
    }

    #[test]
    fn the_way_back_to_the_sandbox_is_told_only_where_it_is_true() {
        use Platform::{Darwin, Linux, Win32};
        for (platform, opted_out, want) in [
            (Darwin, true, Regain::Unset),
            (Linux, true, Regain::Unset),
            (Win32, true, Regain::Unset),
            (Linux, false, Regain::Bubblewrap),
            (Darwin, false, Regain::Never),
            (Win32, false, Regain::Never),
        ] {
            let place = Place {
                platform,
                opted_out,
            };
            assert_eq!(regain(place), want, "{place:?}");
        }
    }

    #[test]
    fn all_is_offered_only_for_a_short_command_of_a_task() {
        for (task, long, taken, want) in [
            (Some("t"), false, true, true),
            (Some("t"), true, true, false),
            (Some("t"), false, false, false),
            (Some(""), false, true, false),
            (None, false, true, false),
        ] {
            assert_eq!(
                offers_all(task, long, taken),
                want,
                "{task:?} {long} {taken}"
            );
        }
    }

    #[test]
    fn rows_of_each_change() {
        let shown = |what: &ChangeKind| -> Vec<(Mark, String)> {
            let rows = rows(what);
            rows.into_iter().map(|r| (r.mark, r.text.into())).collect()
        };
        assert_eq!(
            shown(&ChangeKind::New("a\n\u{1b}b\n".into())),
            [
                (Mark::Added, "a".to_owned()),
                (Mark::Added, "\u{1b}b".to_owned()),
                (Mark::Added, String::new()),
            ]
        );
        let edit = ChangeKind::Edit(
            vec![
                DiffLine::Skipped(3),
                DiffLine::Same("s".into()),
                DiffLine::Removed("r".into()),
                DiffLine::Added("a".into()),
                DiffLine::Added("b".into()),
            ]
            .into(),
        );
        assert_eq!(
            shown(&edit),
            [
                (Mark::Skipped(3), String::new()),
                (Mark::Same, "s".to_owned()),
                (Mark::Removed, "r".to_owned()),
                (Mark::Added, "a".to_owned()),
                (Mark::Added, "b".to_owned()),
            ]
        );
        assert_eq!(count(&rows(&edit)), (2, 1));
        assert!(rows(&ChangeKind::Delete(9)).is_empty());
        assert!(rows(&ChangeKind::Unlink).is_empty());
    }

    /// 줄이든 글자든 넘으면 잘렸다고 한다. 꼭 맞으면 자르지 않는다.
    #[test]
    fn what_is_left_out_is_always_told() {
        let room = Room { lines: 2, chars: 5 };
        for (all, want, cut) in [
            ("", "", false),
            ("ab\ncd", "ab\ncd", false),
            ("ab\ncd\n", "ab\ncd", true),
            ("ab\nc\nd", "ab\nc", true),
            ("abcdef", "abcde", true),
            ("가나다라마", "가나다라마", false),
            ("\n\n", "\n", true),
        ] {
            assert_eq!(head(all, room), (want.to_owned(), cut), "{all:?}");
        }
        assert_eq!(
            head(
                "a\nb\nc",
                Room {
                    lines: usize::MAX,
                    ..room
                }
            ),
            ("a\nb\nc".to_owned(), false)
        );

        let new = |s: &str| ChangeKind::New(s.into());
        for (all, want, cut) in [
            ("abc\nde", "abc\nde", false),
            ("abc\ndef", "abc\nde", true),
            ("a\nb\n", "a\nb", true),
            ("abcdef\ng", "abcde", true),
        ] {
            let what = new(all);
            let (got, was_cut) = preview(&rows(&what), room);
            let got: Vec<&str> = got.iter().map(|r| r.text.as_ref()).collect();
            assert_eq!((got.join("\n").as_str(), was_cut), (want, cut), "{all:?}");
        }
    }

    #[test]
    fn a_remote_server_does_not_run_here() {
        let call = |isolated| McpCall {
            server: "s".into(),
            tool: "t".into(),
            arguments: "{}".into(),
            isolated,
        };
        assert!(runs_free(&call(Some(false))));
        assert!(!runs_free(&call(Some(true))) && !runs_free(&call(None)));
    }
}
