//! 물음을 조각으로 — 다른 화면(같은 사용자의 두 번째 화면)이 같은 물음을 보고 답할 수 있게 하는 이음매.
//! 이 단계에서는 새 화면이 없다. 시험만 부른다. 책상 화면의 동작과 글은 바뀌지 않는다.

use std::time::Instant;

use serde::Serialize;

use super::{
    ARM, Answer, Ask, Asker, CommandView, DetailView, Dialogs, Kind, Outcome, Reach, Seat,
    change_view, command_view, words,
};
use crate::key;
use crate::l10n::Strings;

/// 물음 하나를 다른 화면에 보이는 꼴. "모두"·"계속 허용"에 해당하는 것은 없다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Piece {
    pub id: u64,
    pub reach: Reach,
    pub title: String,
    /// `DeskOnly` 면 "PC 에서 답하세요"만이다 — 명령·파일 내용은 담지 않는다.
    pub body: String,
    pub command: Option<CommandView>,
    pub detail: Option<DetailView>,
    /// 단추를 열기까지 남은 시간(ms) — 이 화면이 처음 받은 때부터 센다.
    pub arm_ms: u64,
}

impl Dialogs {
    /// 대화가 물은 확인을 모두 조각으로 낸다(줄의 맨 앞이 아니어도). 서버 작업의 물음은 나오지 않는다.
    /// 받은 때는 여기서 적지 않는다 — 화면이 받고 나서 [`Dialogs::handed`] 로 적는다.
    /// 책상에는 내지 않는다 — 화면에 뜨지 않은 물음의 [`ARM`] 이 책상에서 흐르기 시작한다.
    pub fn pieces(&self, seat: Seat, s: &Strings, now: Instant) -> Vec<Piece> {
        let mut out = Vec::new();
        if seat == Seat::Desk {
            return out;
        }
        for item in &self.queue {
            let Kind::Confirm(c) = &item.kind else {
                continue;
            };
            if !matches!(c.asker, Asker::Chat(_)) {
                continue;
            }
            let shown = item.shown_at(seat).unwrap_or(now);
            let left = ARM.saturating_sub(now.saturating_duration_since(shown));
            let arm_ms = u64::try_from(left.as_millis()).unwrap_or(0);
            let title = s.get(words(c).title).to_owned();
            let piece = match c.ask.reach() {
                Reach::DeskOnly => Piece {
                    id: item.id,
                    reach: Reach::DeskOnly,
                    title,
                    body: s.get(key!("confirm.deskOnly")).to_owned(),
                    command: None,
                    detail: None,
                    arm_ms,
                },
                Reach::Anywhere => {
                    let mut command = match &c.ask {
                        Ask::Exec(e) => Some(command_view(c, e, s)),
                        _ => None,
                    };
                    if let Some(command) = &mut command {
                        command
                            .notes
                            .push(s.get(key!("confirm.offline")).to_owned());
                        command.sandbox_note = s.get(key!("confirm.sandboxOffline")).to_owned();
                        command.all_hint = None;
                    }
                    let mut detail = match &c.ask {
                        Ask::Change(change) => Some(change_view(c, change, s)),
                        _ => None,
                    };
                    if let Some(detail) = &mut detail {
                        detail.all_hint = None;
                    }
                    Piece {
                        id: item.id,
                        reach: Reach::Anywhere,
                        title,
                        body: s.get(key!("confirm.fromChat")).to_owned(),
                        command,
                        detail,
                        arm_ms,
                    }
                }
            };
            out.push(piece);
        }
        out
    }

    /// 다른 화면이 조각 `ids` 를 `at` 에 받았다 — 답은 처음 받은 때부터 [`ARM`] 이 지나야 받는다.
    /// 건네지 못한 조회는 여기에 오지 않으므로 [`ARM`] 이 흐르지 않는다.
    pub fn handed(&mut self, seat: Seat, ids: &[u64], at: Instant) {
        if seat == Seat::Desk {
            return;
        }
        for item in &mut self.queue {
            if ids.contains(&item.id) {
                item.mark_shown(seat, at);
            }
        }
    }

    /// 다른 화면의 답. 번호로 찾고, `Anywhere` 이고 대화의 물음이며 그 화면에서 조각을 받은 지
    /// [`ARM`] 이 지났을 때만 받는다. 답이 `bool` 이라 "모두"는 보낼 수 없고, `DeskOnly` 는
    /// 허락도 거부도 받지 않는다. 먼저 온 답 하나만 받는다 — 받은 것은 줄에서 빠진다.
    pub fn answer_away(&mut self, seat: Seat, id: u64, yes: bool, now: Instant) -> Option<Outcome> {
        // 책상은 화면에 뜬 것에만 답한다([`Dialogs::answer`]).
        if seat == Seat::Desk {
            return None;
        }
        let at = self.queue.iter().position(|item| {
            item.id == id
                && matches!(&item.kind, Kind::Confirm(c)
                    if matches!(c.asker, Asker::Chat(_)) && c.ask.reach() == Reach::Anywhere)
                && item
                    .shown_at(seat)
                    .is_some_and(|t| now.saturating_duration_since(t) >= ARM)
        })?;
        let item = self.queue.remove(at)?;
        let Kind::Confirm(c) = item.kind else {
            return None;
        };
        // 명령은 언제나 네트워크 없이 한 번이다.
        let answer = match (&c.ask, yes) {
            (Ask::Exec(_), true) => Answer::YesOffline,
            (Ask::Change(_), true) => Answer::Yes,
            // 뒤의 셋은 `DeskOnly` 라 여기까지 오지 않는다. 와도 허락이 되지 않는다.
            (Ask::Exec(_) | Ask::Change(_), false)
            | (Ask::Mcp(_) | Ask::Early(_) | Ask::Undo { .. }, _) => Answer::No,
        };
        Some(Outcome::Confirm {
            asker: c.asker,
            answer,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::time::Instant;

    use omk_agent::{Change, ChangeKind, DiffLine, McpCall};
    use omk_bridge_core::exec::ConfirmKind;
    use omk_desk::early::{Early, From, Move};

    use super::super::Answer;
    use super::super::{Ask, Asker, Button, Confirm, Dialogs, Exec, Kind, Outcome, Reach, Seat};
    use super::{ARM, Piece};
    use crate::l10n::{Lang, Strings};

    fn ko() -> Strings {
        Strings::new(Lang::Ko)
    }

    /// 화면이 조각을 묻고 받았다.
    fn take(d: &mut Dialogs, seat: Seat, t: Instant) -> Vec<Piece> {
        let pieces = d.pieces(seat, &ko(), t);
        let ids: Vec<u64> = pieces.iter().map(|p| p.id).collect();
        d.handed(seat, &ids, t);
        pieces
    }

    fn exec(kind: ConfirmKind, sandbox: bool, long: bool) -> Ask {
        Ask::Exec(Exec {
            command: "비밀 명령 --token=값".into(),
            task_id: None,
            base: "/w".into(),
            sandbox,
            kind,
            long,
            skill: None,
        })
    }

    fn chat(ask: Ask) -> Kind {
        Kind::Confirm(Confirm {
            asker: Asker::Chat(9),
            subagent: None,
            ask,
        })
    }

    fn said(answer: Answer) -> Option<Outcome> {
        let asker = Asker::Chat(9);
        Some(Outcome::Confirm { asker, answer })
    }

    fn change() -> Ask {
        Ask::Change(Change {
            path: "a.rs".into(),
            real: None,
            what: ChangeKind::Edit(vec![DiffLine::Added("새 줄".into())].into()),
        })
    }

    fn desk_only_asks() -> Vec<Ask> {
        vec![
            exec(ConfirmKind::Exec, false, false),
            exec(ConfirmKind::Exec, true, true),
            exec(ConfirmKind::Tool, true, false),
            exec(ConfirmKind::Upload, true, false),
            Ask::Mcp(McpCall {
                server: "files".into(),
                tool: "rm".into(),
                arguments: "{\"path\":\"비밀\"}".into(),
                isolated: None,
            }),
            Ask::Early(Early::Move(Move {
                from: From::OpenMake,
                to: "/b".into(),
            })),
            Ask::Undo {
                redo: false,
                earlier: false,
                steps: Vec::new(),
            },
        ]
    }

    #[test]
    fn two_seats_answer_and_only_the_first_counts() {
        let mut d = Dialogs::default();
        d.push(chat(exec(ConfirmKind::Exec, true, false)));
        let t = Instant::now();
        let desk = d.view(&ko(), t).unwrap().id;
        let away = take(&mut d, Seat::Away(1), t)[0].id;
        assert_eq!(desk, away);
        // 멀리서 먼저 답하면 책상의 답은 받지 않는다.
        assert_eq!(
            d.answer_away(Seat::Away(1), away, true, t + ARM),
            said(Answer::YesOffline)
        );
        assert_eq!(d.answer(desk, Button::Run, t + ARM), None);
        assert!(d.is_empty());

        let mut d = Dialogs::default();
        d.push(chat(change()));
        let id = take(&mut d, Seat::Away(1), t)[0].id;
        d.view(&ko(), t);
        // 책상이 먼저 답하면 멀리서 온 답은 버린다.
        assert!(d.answer(id, Button::Deny, t + ARM).is_some());
        assert_eq!(d.answer_away(Seat::Away(1), id, true, t + ARM), None);
    }

    #[test]
    fn each_seat_waits_for_its_own_half_second() {
        let mut d = Dialogs::default();
        d.push(chat(exec(ConfirmKind::Exec, true, false)));
        let t = Instant::now();
        let id = take(&mut d, Seat::Away(1), t)[0].id;
        // 다른 화면은 아직 조각을 받지 않았다.
        assert_eq!(d.answer_away(Seat::Away(2), id, true, t + ARM), None);
        // 늦게 받은 화면은 받은 때부터 다시 센다.
        take(&mut d, Seat::Away(2), t + ARM);
        assert_eq!(
            d.answer_away(Seat::Away(2), id, true, t + ARM + ARM / 2),
            None
        );
        assert_eq!(
            d.answer_away(Seat::Away(1), id, false, t + ARM),
            said(Answer::No)
        );
    }

    /// 물었으나 받지 못한 조회로는 시간이 흐르지 않는다. 다시 받아도 처음 받은 때부터 센다.
    #[test]
    fn the_half_second_starts_when_the_pieces_arrive() {
        let seat = Seat::Away(1);
        let arm = u64::try_from(ARM.as_millis()).unwrap();
        let mut d = Dialogs::default();
        d.push(chat(exec(ConfirmKind::Exec, true, false)));
        let t = Instant::now();
        let id = d.pieces(seat, &ko(), t)[0].id;
        assert_eq!(d.answer_away(seat, id, true, t + ARM), None);
        assert_eq!(take(&mut d, seat, t + ARM)[0].arm_ms, arm);
        assert_eq!(d.answer_away(seat, id, true, t + ARM + ARM / 2), None);
        assert_eq!(take(&mut d, seat, t + ARM + ARM / 2)[0].arm_ms, arm / 2);
        assert_eq!(
            d.answer_away(seat, id, true, t + ARM * 2),
            said(Answer::YesOffline)
        );
    }

    /// 책상 자리로는 조각도 답도 오가지 않는다 — 책상에는 화면에 뜬 것 하나만 있다.
    #[test]
    fn the_desk_seat_takes_neither_pieces_nor_answers() {
        let mut d = Dialogs::default();
        d.push(chat(change()));
        d.push(chat(change()));
        let t = Instant::now();
        let away = take(&mut d, Seat::Away(1), t);
        assert_eq!(away.len(), 2, "맨 앞이 아니어도 나온다");
        assert_eq!(d.pieces(Seat::Desk, &ko(), t), []);
        d.handed(Seat::Desk, &[away[0].id], t);
        assert_eq!(d.answer(away[0].id, Button::Run, t + ARM), None);
        // 책상의 창에 떴어도 이 길로는 답하지 못한다.
        d.view(&ko(), t);
        assert_eq!(d.answer_away(Seat::Desk, away[0].id, true, t + ARM), None);
        // 뒤에 선 것에 먼저 답해도 책상에 뜬 것은 그대로다.
        assert_eq!(
            d.answer_away(Seat::Away(1), away[1].id, true, t + ARM),
            said(Answer::Yes)
        );
        assert!(d.answer(away[0].id, Button::Run, t + ARM).is_some());
    }

    #[test]
    fn desk_only_asks_take_no_away_answer_and_show_no_contents() {
        for ask in desk_only_asks() {
            assert_eq!(ask.reach(), Reach::DeskOnly, "{ask:?}");
            let mut d = Dialogs::default();
            d.push(chat(ask));
            let t = Instant::now();
            let pieces = take(&mut d, Seat::Away(1), t);
            assert_eq!(pieces.len(), 1);
            let piece = &pieces[0];
            assert_eq!(piece.reach, Reach::DeskOnly);
            assert_eq!(piece.body, "PC 에서 답하세요");
            assert!(piece.command.is_none() && piece.detail.is_none());
            let shown = format!("{piece:?}");
            assert!(!shown.contains("비밀"), "{shown}");
            for yes in [true, false] {
                assert_eq!(
                    d.answer_away(Seat::Away(1), piece.id, yes, t + ARM),
                    None,
                    "{yes}"
                );
            }
            assert!(!d.is_empty(), "줄에 그대로 남는다");
        }
    }

    #[test]
    fn anywhere_pieces_carry_the_ask_without_an_all_button() {
        let mut in_task = exec(ConfirmKind::Exec, true, false);
        if let Ask::Exec(e) = &mut in_task {
            e.task_id = Some("t1".into());
        }
        for ask in [in_task, change()] {
            assert_eq!(ask.reach(), Reach::Anywhere);
            assert!(
                ask.offers_all(),
                "책상에서는 모두 허용을 내놓는 물음이어야 한다"
            );
            let mut d = Dialogs::default();
            d.push(chat(ask));
            let piece = take(&mut d, Seat::Away(1), Instant::now()).remove(0);
            assert_eq!(piece.reach, Reach::Anywhere);
            if let Some(command) = &piece.command {
                assert!(command.text.contains("비밀 명령"));
                assert_eq!(command.all_hint, None);
                // 책상의 창은 네트워크가 된다고 말한다. 여기서 허락하면 되지 않는다.
                assert_eq!(command.notes, ["네트워크 없이 돕니다"]);
                assert!(command.sandbox && command.sandbox_note.contains("네트워크는 차단"));
            }
            if let Some(detail) = &piece.detail {
                assert_eq!(detail.all_hint, None);
            }
        }
    }

    #[test]
    fn host_asks_are_not_pieces_and_a_withdrawn_ask_takes_no_answer() {
        let mut d = Dialogs::default();
        d.push(Kind::Confirm(Confirm {
            asker: Asker::Host {
                generation: 1,
                id: 7,
                folder: "/w".into(),
            },
            subagent: None,
            ask: exec(ConfirmKind::Exec, true, false),
        }));
        d.push(chat(change()));
        let t = Instant::now();
        let pieces = take(&mut d, Seat::Away(1), t);
        assert_eq!(pieces.len(), 1, "서버 작업의 물음은 조각에 나오지 않는다");
        let id = pieces[0].id;
        // 멈춰서 거둔 뒤 온 답은 버린다.
        let gone = d.withdraw(|a| matches!(a, Asker::Chat(_)));
        assert_eq!(gone, [Asker::Chat(9)]);
        assert_eq!(d.answer_away(Seat::Away(1), id, true, t + ARM), None);
    }
}
