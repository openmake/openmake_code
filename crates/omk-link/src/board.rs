//! 물음의 줄과 폰의 허락 사이 — 이음매의 조각을 규격 5.1절의 틀로 옮기고, [`Approvals`] 가 묻는 [`Line`] 이 된다.

use std::collections::BTreeMap;
use std::time::Duration;

use omk_app_core::controller::AwayLine;
use omk_app_core::dialog::{CommandView, DetailView, Piece, Reach};
use omk_remote::{Approvals, Line, Now, Out, Shown};
use serde::Serialize;

/// 폰에 보일 물음 하나. 칸을 더하거나 빼려면 `v` 를 올린다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Seen {
    v: u8,
    id: u64,
    title: String,
    body: String,
    command: Option<Command>,
    detail: Option<Detail>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Command {
    text: String,
    notes: Vec<String>,
    skill: Option<String>,
    folder: String,
    sandbox: bool,
    sandbox_note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Detail {
    notes: Vec<String>,
    lines: Vec<String>,
    blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Block {
    mark: &'static str,
    text: String,
}

/// 이음매의 칸을 하나씩 댄다 — 거기에 칸이 늘면 여기서 컴파일되지 않는다. 보이지 않고 허락받는 칸이 생기지 않게 한다.
impl Seen {
    fn of(piece: &Piece) -> Option<Seen> {
        let Piece {
            id,
            reach: Reach::Anywhere,
            title,
            body,
            command,
            detail,
            // 부를 때마다 다르다.
            arm_ms: _,
        } = piece
        else {
            return None;
        };
        Some(Seen {
            v: 1,
            id: *id,
            title: title.clone(),
            body: body.clone(),
            command: command.clone().map(Command::from),
            detail: detail.clone().map(Detail::from),
        })
    }
}

impl From<CommandView> for Command {
    fn from(c: CommandView) -> Command {
        let CommandView {
            text,
            notes,
            skill,
            folder,
            sandbox,
            sandbox_note,
            // 다른 화면에는 "모두"가 없다.
            all_hint: _,
        } = c;
        Command {
            text,
            notes,
            skill: skill.map(|l| {
                let given = l
                    .given
                    .into_iter()
                    .flat_map(|b| b.from.into_iter().chain([b.text]));
                let lines: Vec<String> = [l.text].into_iter().chain(given).collect();
                lines.join("\n")
            }),
            folder,
            sandbox,
            sandbox_note,
        }
    }
}

impl From<DetailView> for Detail {
    fn from(d: DetailView) -> Detail {
        let DetailView {
            notes,
            lines,
            blocks,
            all_hint: _,
        } = d;
        let blocks = blocks.into_iter().map(|b| Block {
            mark: b.mark,
            text: b.text,
        });
        Detail {
            notes,
            lines,
            blocks: blocks.collect(),
        }
    }
}

/// 조율 스레드의 한 걸음 동안의 줄.
pub(crate) struct Desk<'a, 'b>(&'a mut AwayLine<'b>);

impl Desk<'_, '_> {
    /// 열린 세션의 이름.
    pub(crate) fn session(&self) -> Option<&str> {
        self.0.session()
    }
}

impl Line for Desk<'_, '_> {
    type Seen = Seen;

    fn waiting(&self) -> Vec<u64> {
        self.0.asks().pieces.iter().map(|p| p.id).collect()
    }

    fn show(&self, id: u64) -> Option<Shown<Seen>> {
        let session = self.0.session()?.to_owned();
        let piece = self.0.asks().pieces.iter().find(|p| p.id == id)?;
        let seen = Seen::of(piece)?;
        let bytes = serde_json::to_vec(&seen).ok()?;
        Some(Shown {
            session,
            seen,
            bytes,
        })
    }

    fn allow(&mut self, id: u64, waited: Duration) -> bool {
        self.0.answer(id, true, waited)
    }

    fn deny(&mut self, id: u64, waited: Duration) -> bool {
        self.0.answer(id, false, waited)
    }
}

/// 물음 말고, 줄에서 폰이 알아야 할 것.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Around {
    pub(crate) session: Option<String>,
    /// 물음의 번호, 책상에서만 답하는가.
    pub(crate) asks: Vec<(u64, bool)>,
    /// 가릴 것을 몰라 내지 않은 물음의 수.
    pub(crate) untold: usize,
}

/// 마지막으로 본 줄이거나, 그 뒤에 폰에 낸 물음 — 세션과 보인 값.
type Known = BTreeMap<u64, Option<(String, Seen)>>;

/// 허락의 상태. 조율 스레드로 넘어갔다가 돌아온다 — 상태를 만지는 동안 줄이 바뀌지 않는다.
pub(crate) struct Board {
    pub(crate) approvals: Approvals<Seen>,
    known: Known,
}

/// 한 걸음의 결과.
pub(crate) struct Stepped {
    pub(crate) board: Board,
    pub(crate) out: Vec<Out>,
    pub(crate) around: Around,
}

fn seen(desk: &Desk<'_, '_>, id: u64) -> Option<(String, Seen)> {
    desk.show(id).map(|s| (s.session, s.seen))
}

fn known(desk: &Desk<'_, '_>) -> Known {
    let all = desk.waiting().into_iter();
    all.map(|id| (id, seen(desk, id))).collect()
}

fn around(line: &AwayLine<'_>) -> Around {
    let asks = line.asks();
    let each = asks.pieces.iter();
    Around {
        session: line.session().map(str::to_owned),
        asks: each.map(|p| (p.id, p.reach != Reach::Anywhere)).collect(),
        untold: asks.untold,
    }
}

impl Board {
    /// 연결을 시작한다. 조율 스레드에서 부른다.
    pub(crate) fn start(
        line: &mut AwayLine<'_>,
        start: impl FnOnce(&Desk<'_, '_>) -> (Approvals<Seen>, Vec<Out>),
    ) -> Stepped {
        let desk = Desk(line);
        let (approvals, out) = start(&desk);
        let known = known(&desk);
        Stepped {
            board: Board { approvals, known },
            out,
            around: around(line),
        }
    }

    /// 상태를 한 걸음 옮긴다. 조율 스레드에서 부른다.
    pub(crate) fn step(
        mut self,
        line: &mut AwayLine<'_>,
        f: impl FnOnce(&mut Approvals<Seen>, &mut Desk<'_, '_>) -> Vec<Out>,
    ) -> Stepped {
        let mut desk = Desk(line);
        let out = f(&mut self.approvals, &mut desk);
        // 방금 낸 것을 다음 살핌이 새것으로 보고 다시 내면 앞의 것이 없던 일이 된다. 낸 것만 적는다 — 나머지가 바뀐 것은 살핌이 알린다.
        for o in &out {
            if let Out::Ask { id, .. } = o {
                self.known.insert(*id, seen(&desk, *id));
            }
        }
        Stepped {
            board: self,
            out,
            around: around(line),
        }
    }

    /// 줄이 바뀌었을 수 있다. 서거나 달라진 것과 사라진 것을 알린다.
    pub(crate) fn look(mut self, line: &mut AwayLine<'_>, now: Now) -> Stepped {
        let desk = Desk(line);
        let new = known(&desk);
        let old = std::mem::replace(&mut self.known, new);
        let mut out = vec![];
        for (id, seen) in &self.known {
            if old.get(id) != Some(seen) {
                out.extend(self.approvals.asked(*id, now, &desk));
            }
        }
        for id in old.keys().filter(|id| !self.known.contains_key(id)) {
            out.extend(self.approvals.gone(*id, now));
        }
        // 바뀐 것이 없어도 잠글 때인지는 본다.
        out.extend(self.approvals.tick(now));
        Stepped {
            board: self,
            out,
            around: around(line),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(reach: Reach) -> Piece {
        Piece {
            id: 7,
            reach,
            title: "이 명령을 실행할까요?".into(),
            body: "b".into(),
            command: Some(CommandView {
                text: "ls".into(),
                notes: vec!["n".into()],
                folder: "f".into(),
                sandbox: true,
                sandbox_note: "s".into(),
                all_hint: Some("모두".into()),
                skill: None,
            }),
            detail: None,
            arm_ms: 500,
        }
    }

    /// 폰이 서명하는 바이트다. 꼴이 바뀌면 `v` 를 올린다.
    #[test]
    fn the_phone_gets_every_field_it_signs() {
        let seen = Seen::of(&piece(Reach::Anywhere));
        let text = seen.and_then(|s| serde_json::to_string(&s).ok());
        let want = concat!(
            r#"{"v":1,"id":7,"title":"이 명령을 실행할까요?","body":"b","#,
            r#""command":{"text":"ls","notes":["n"],"skill":null,"folder":"f","sandbox":true,"sandboxNote":"s"},"#,
            r#""detail":null}"#
        );
        assert_eq!(text.as_deref(), Some(want));
    }

    #[test]
    fn a_desk_only_piece_is_never_shown_even_with_a_command() {
        assert_eq!(Seen::of(&piece(Reach::DeskOnly)), None);
    }
}
