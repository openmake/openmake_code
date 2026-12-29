//! `/undo`·`/redo`·`/diff` 의 글 — 하는 일은 `omk_desk::undo`·`omk_desk::changes` 에 있다.

use omk_bridge_host::visible;
use omk_desk::changes::{self, File, Now};
use omk_desk::desk::Session;
use omk_desk::undo::{self, End, Kept, Moved, Why};

/// 끝까지 가지 못한 질문이 이미 바꾼 파일이 있으면 알릴 줄. `before` 는 부르기 전의 질문 번호 — 질문이 아니었으면 그대로다.
pub(crate) fn left_behind(session: &Session, before: usize) -> Option<String> {
    let n = undo::left_behind(session, before);
    (n > 0).then(|| format!("파일 {n}개가 바뀌었습니다 — /undo 로 되돌립니다."))
}

/// 되돌리고(`redo` 면 다시 하고) 한 일을 줄마다 돌려준다. 묻지 않는다.
pub(crate) async fn run(session: &mut Session, redo: bool) -> Vec<String> {
    match undo::plan(session, redo).await {
        Some(plan) => lines(&undo::run(session, plan).await, redo),
        None if redo => vec!["다시 할 것이 없습니다".to_owned()],
        None => vec!["되돌릴 것이 없습니다".to_owned()],
    }
}

fn lines(done: &undo::Undone, redo: bool) -> Vec<String> {
    let mut lines = Vec::new();
    for file in &done.files {
        match file {
            Moved::Put { path, removed } => {
                let did = if redo {
                    "다시 했습니다"
                } else {
                    "되돌렸습니다"
                };
                let how = match (removed, redo) {
                    (true, false) => " — 새로 만든 파일이라 지웠습니다",
                    (true, true) => " — 지웠습니다",
                    _ => "",
                };
                lines.push(format!("{did}: {}{how}", visible::line(path)));
            }
            Moved::Skip { path, why, kept } => {
                let why = match why {
                    Why::ChangedSince => "그 뒤에 바뀌어 건드리지 않았습니다",
                    Why::ChangedBetween => "사이에 다른 변경이 있어 건드리지 않았습니다",
                    Why::Unreadable => "읽지 못해 건드리지 않았습니다",
                    Why::NotKept => "되돌릴 자료가 없어 건드리지 않았습니다",
                    Why::Failed(why) => &visible::line(why),
                };
                lines.push(format!(
                    "건드리지 않았습니다: {} — {why}",
                    visible::line(path)
                ));
                for (what, at) in kept {
                    let what = match what {
                        Kept::Before => "질문 앞의 내용",
                        Kept::Between => "사이에 바뀐 내용",
                    };
                    lines.push(format!(
                        "  {what}: {}",
                        visible::line(&at.to_string_lossy())
                    ));
                }
            }
        }
    }
    if let Some(why) = &done.not_recorded {
        lines.push(format!("기록하지 못했습니다 — {}", visible::line(why)));
    }
    let again = if redo { "/redo" } else { "/undo" };
    match done.end {
        End::Next => {
            let next = if redo { "그다음" } else { "더 앞의" };
            lines.push(format!("{next} 질문으로 가려면 {again} 를 한 번 더 치세요"));
        }
        End::Part => lines.push(format!(
            "남은 파일은 {again} 를 다시 치면 한 번 더 해 봅니다"
        )),
        End::Same => lines.push("이미 그 내용이라 바꾼 것이 없습니다".to_owned()),
        End::All | End::Stuck => {}
    }
    lines
}

/// `all`이면 세션 전체, 아니면 마지막으로 변경이 있던 질문. 찍을 줄들.
pub(crate) async fn diff(session: &Session, all: bool) -> Vec<String> {
    let mut lines = Vec::new();
    for File { path, now, outside } in changes::of(&session.look(), all).await {
        let path = visible::line(&path);
        let edit = match now {
            Now::Differs { edit, .. } => edit,
            Now::NoRecord => {
                lines.push(format!("── {path} (자료가 없습니다)"));
                continue;
            }
            Now::Unread(why) => {
                let why = visible::line(&why);
                lines.push(format!("── {path} (읽지 못했습니다: {why})"));
                continue;
            }
        };
        let rows = omk_desk::ask::rows(&edit);
        let (added, removed) = omk_desk::ask::count(&rows);
        let rough = crate::change_confirm::rough(&edit);
        let outside = match outside {
            true => " · 그 뒤에 대화 밖에서도 바뀜",
            false => "",
        };
        lines.push(format!("── {path} (+{added} -{removed}{rough}{outside})"));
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
    use super::*;
    use omk_desk::undo::Undone;

    #[test]
    fn what_was_done_is_told_line_by_line() {
        let skip = |why| Moved::Skip {
            path: "b\u{202e}".into(),
            why,
            kept: vec![
                (Kept::Before, "/x/1".into()),
                (Kept::Between, "/x/2".into()),
            ],
        };
        let put = |removed| Moved::Put {
            path: "a".into(),
            removed,
        };
        let done = |files, end| Undone {
            files,
            not_recorded: None,
            end,
        };
        let all = lines(
            &done(
                vec![put(false), put(true), skip(Why::ChangedBetween)],
                End::Part,
            ),
            false,
        );
        assert_eq!(
            all,
            [
                "되돌렸습니다: a",
                "되돌렸습니다: a — 새로 만든 파일이라 지웠습니다",
                &format!(
                    "건드리지 않았습니다: {} — 사이에 다른 변경이 있어 건드리지 않았습니다",
                    visible::line("b\u{202e}")
                ),
                "  질문 앞의 내용: /x/1",
                "  사이에 바뀐 내용: /x/2",
                "남은 파일은 /undo 를 다시 치면 한 번 더 해 봅니다",
            ]
        );
        assert_eq!(
            lines(&done(vec![put(false), put(true)], End::All), true),
            ["다시 했습니다: a", "다시 했습니다: a — 지웠습니다"]
        );
        assert_eq!(
            lines(&done(vec![], End::Next), true),
            ["그다음 질문으로 가려면 /redo 를 한 번 더 치세요"]
        );
        assert_eq!(
            lines(&done(vec![], End::Same), false),
            ["이미 그 내용이라 바꾼 것이 없습니다"]
        );
        let lost = Undone {
            not_recorded: Some("꽉 찼습니다".into()),
            ..done(vec![put(false)], End::All)
        };
        assert_eq!(
            lines(&lost, false)[1..],
            ["기록하지 못했습니다 — 꽉 찼습니다"]
        );
    }
}
