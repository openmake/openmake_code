//! 물음을 조각으로 — 다른 화면(같은 사용자의 두 번째 화면)이 같은 물음을 보고 답할 수 있게 하는 이음매.
//! 이 단계에서는 새 화면이 없다. 시험만 부른다. 책상 화면의 동작과 글은 바뀌지 않는다.

use std::time::{Duration, Instant};

use omk_agent::{Change, ChangeKind, DiffLine};
use serde::Serialize;
use serde_json::Value;

use super::{
    ARM, Answer, Ask, Asker, CommandView, Confirm, DetailView, Dialogs, Kind, Outcome, Reach, Seat,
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

/// 다른 화면이 볼 물음들.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Asks {
    pub pieces: Vec<Piece>,
    /// 무엇을 가려야 하는지 몰라 내지 않은 물음의 수. 화면은 "PC 에서 확인하세요"만 보인다.
    pub untold: usize,
}

/// 다른 화면에 나갈 글을 가린다. 무엇을 가려야 하는지 알 수 없으면 `None` — 그 글은 내보내지 않는다.
pub type Hide<'a> = &'a dyn Fn(&str) -> Option<String>;

/// 물음 하나의 보일 것 — 명령이거나 파일 고침이다.
type Shown = (Option<CommandView>, Option<DetailView>);

/// 다른 화면에서도 답할 수 있는 물음이면 그 화면이 보일 것 전부. 가리면(`hide`) 한 글자라도 달라지는 물음은 책상에서만 답한다 —
/// 가린 글을 보이고 허락받지 않고, 키를 내보내지도 않는다. 책상에서만 답하면 안쪽이, 무엇을 가려야 하는지 모르면 바깥쪽이 `None` 이다.
fn open(c: &Confirm, s: &Strings, hide: Hide<'_>) -> Option<Option<Shown>> {
    // 물음의 글을 볼 것 없이 갈래로 정해지는 것도, 가릴 것을 모르면 내지 않는다.
    hide("")?;
    if c.ask.reach() != Reach::Anywhere {
        return Some(None);
    }
    // 보이는 글은 숨은 글자를 바꿔 적고 줄마다 표시를 붙인다 — 바꾸기 전의 글에서도 찾는다.
    for text in raw(&c.ask) {
        if hide(&text)? != text {
            return Some(None);
        }
    }
    let shown = match &c.ask {
        Ask::Exec(e) => {
            let mut view = command_view(c, e, s);
            view.notes.push(s.get(key!("confirm.offline")).to_owned());
            view.sandbox_note = s.get(key!("confirm.sandboxOffline")).to_owned();
            view.all_hint = None;
            (Some(view), None)
        }
        Ask::Change(change) => {
            let mut view = change_view(c, change, s);
            view.all_hint = None;
            (None, Some(view))
        }
        Ask::Mcp(_) | Ask::Early(_) | Ask::Undo { .. } => return Some(None),
    };
    // 나갈 글을 통째로 훑는다 — 보이는 칸이 늘어도 빠지지 않는다.
    let all = serde_json::to_value(&shown).ok()?;
    Some((hidden(&all, hide)? == all).then_some(shown))
}

/// 보이는 꼴로 바꾸기 전의 글. 파일 고침은 앞뒤의 글을 줄바꿈으로 이어, 여러 줄에 걸친 것도 찾는다.
fn raw(ask: &Ask) -> Vec<String> {
    match ask {
        Ask::Exec(e) => vec![e.command.clone(), e.base.clone()],
        Ask::Change(Change { path, real, what }) => {
            let mut all = vec![path.clone()];
            all.extend(real.clone());
            match what {
                ChangeKind::New(text) => all.push(text.clone()),
                ChangeKind::Edit(diff) => {
                    let (mut old, mut new) = (Vec::new(), Vec::new());
                    for line in &diff.lines {
                        match line {
                            DiffLine::Same(l) => {
                                old.push(l.as_str());
                                new.push(l.as_str());
                            }
                            DiffLine::Removed(l) => old.push(l),
                            DiffLine::Added(l) => new.push(l),
                            DiffLine::Skipped(_) => {}
                        }
                    }
                    all.extend([old.join("\n"), new.join("\n")]);
                }
                ChangeKind::Delete(_) | ChangeKind::Unlink => {}
            }
            all
        }
        // 책상에서만 답한다 — 글을 내지 않는다.
        Ask::Mcp(_) | Ask::Early(_) | Ask::Undo { .. } => Vec::new(),
    }
}

/// 안의 글을 모두 가린 것. 가릴 것을 알 수 없으면 `None`.
pub(crate) fn hidden(v: &Value, hide: Hide<'_>) -> Option<Value> {
    Some(match v {
        Value::String(text) => Value::String(hide(text)?),
        Value::Array(all) => all.iter().map(|v| hidden(v, hide)).collect::<Option<_>>()?,
        Value::Object(all) => {
            let each = all.iter().map(|(k, v)| Some((k.clone(), hidden(v, hide)?)));
            Value::Object(each.collect::<Option<_>>()?)
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => v.clone(),
    })
}

impl Dialogs {
    /// 대화가 물은 확인을 모두 조각으로 낸다(줄의 맨 앞이 아니어도). 서버 작업의 물음은 나오지 않는다.
    /// 냈다고는 적지 않는다 — 화면이 받은 뒤 [`Dialogs::sent`] 로, 그린 뒤 [`Dialogs::handed`] 로 적는다.
    /// 책상에는 내지 않는다 — 화면에 뜨지 않은 물음의 [`ARM`] 이 책상에서 흐르기 시작한다.
    /// `hide` 는 대화 글과 같은 가리기다. 무엇을 가려야 하는지 모르면 번호도 제목도 내지 않고 수만 센다.
    pub fn pieces(&self, seat: Seat, s: &Strings, now: Instant, hide: Hide<'_>) -> Asks {
        let mut out = Asks::default();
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
            let Some(shown) = open(c, s, hide) else {
                out.untold += 1;
                continue;
            };
            let title = s.get(words(c).title).to_owned();
            let (reach, body, (command, detail)) = match shown {
                Some(shown) => (Reach::Anywhere, key!("confirm.fromChat"), shown),
                None => (Reach::DeskOnly, key!("confirm.deskOnly"), (None, None)),
            };
            // 앞에 낸 것과 꼴이 다르면 새로 그린 때부터 센다.
            let same = item.sent_as(seat) == Some(reach);
            let shown = item.shown_at(seat).filter(|_| same).unwrap_or(now);
            let left = ARM.saturating_sub(now.saturating_duration_since(shown));
            out.pieces.push(Piece {
                id: item.id,
                reach,
                title,
                body: s.get(body).to_owned(),
                command,
                detail,
                arm_ms: u64::try_from(left.as_millis()).unwrap_or(0),
            });
        }
        out
    }

    /// 다른 화면이 조각을 받았다 — 이 뒤로만 그 자리가 그렸다고 하거나 답할 수 있다. 받기 전에 그만둔 조회는 여기에 오지 않는다.
    pub fn sent(&mut self, seat: Seat, pieces: &[(u64, Reach)]) {
        if seat == Seat::Desk {
            return;
        }
        for item in &mut self.queue {
            if let Some((_, reach)) = pieces.iter().find(|(id, _)| *id == item.id) {
                item.mark_sent(seat, *reach);
            }
        }
    }

    /// 다른 화면이 조각 `ids` 를 `at` 에 그렸다 — 답은 처음 그린 때부터 [`ARM`] 이 지나야 받는다. 이 자리에 낸 적 없는 번호는 버린다.
    pub fn handed(&mut self, seat: Seat, ids: &[u64], at: Instant) {
        if seat == Seat::Desk {
            return;
        }
        for item in &mut self.queue {
            if ids.contains(&item.id) && item.sent_as(seat).is_some() {
                item.mark_shown(seat, at);
            }
        }
    }

    /// 자리가 떠났다 — 낸 것과 받은 때를 모든 물음에서 지운다.
    pub fn forget_seat(&mut self, seat: Seat) {
        for item in &mut self.queue {
            item.forget(seat);
        }
    }

    /// 다른 화면의 답. 번호로 찾고, 대화의 물음이고 그 화면에 `Anywhere` 로 낸 조각을 그린 지
    /// [`ARM`] 이 지났을 때만 받는다. 낸 뒤에 가릴 것이 생겼으면 받지 않는다. 답이 `bool` 이라 "모두"는 보낼 수 없고,
    /// `DeskOnly` 는 허락도 거부도 받지 않는다. 먼저 온 답 하나만 받는다 — 받은 것은 줄에서 빠진다.
    pub fn answer_away(
        &mut self,
        seat: Seat,
        id: u64,
        yes: bool,
        now: Instant,
        s: &Strings,
        hide: Hide<'_>,
    ) -> Option<Outcome> {
        // 책상은 화면에 뜬 것에만 답한다([`Dialogs::answer`]).
        if seat == Seat::Desk {
            return None;
        }
        let item = self.queue.iter().find(|item| item.id == id)?;
        let drawn = item
            .shown_at(seat)
            .filter(|_| item.sent_as(seat) == Some(Reach::Anywhere))?;
        self.answer_drawn(id, yes, now.saturating_duration_since(drawn), s, hide)
    }

    /// 무엇을 냈고 언제 그렸는지를 스스로 쥔 화면의 답. 그린 지 `waited` 가 지났다. 나머지 규칙은 [`Dialogs::answer_away`] 와 같다.
    pub fn answer_drawn(
        &mut self,
        id: u64,
        yes: bool,
        waited: Duration,
        s: &Strings,
        hide: Hide<'_>,
    ) -> Option<Outcome> {
        if waited < ARM {
            return None;
        }
        let at = self.queue.iter().position(|item| {
            item.id == id
                && matches!(&item.kind, Kind::Confirm(c)
                    if matches!(c.asker, Asker::Chat(_)) && open(c, s, hide).flatten().is_some())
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
    use super::{ARM, Asks, Hide, Piece};
    use crate::l10n::{Lang, Strings};

    fn ko() -> Strings {
        Strings::new(Lang::Ko)
    }

    fn plain(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    /// 가릴 것이 없을 때의 답.
    fn say(d: &mut Dialogs, seat: Seat, id: u64, yes: bool, t: Instant) -> Option<Outcome> {
        d.answer_away(seat, id, yes, t, &ko(), &plain)
    }

    /// 화면이 조각을 묻고 받았다. 아직 그리지 않았다.
    fn got(d: &mut Dialogs, seat: Seat, t: Instant, hide: Hide<'_>) -> Vec<Piece> {
        let pieces = d.pieces(seat, &ko(), t, hide).pieces;
        let sent: Vec<_> = pieces.iter().map(|p| (p.id, p.reach)).collect();
        d.sent(seat, &sent);
        pieces
    }

    /// 화면이 조각을 묻고 받아 그렸다.
    fn take(d: &mut Dialogs, seat: Seat, t: Instant) -> Vec<Piece> {
        let pieces = got(d, seat, t, &plain);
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
            say(&mut d, Seat::Away(1), away, true, t + ARM),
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
        assert_eq!(say(&mut d, Seat::Away(1), id, true, t + ARM), None);
    }

    #[test]
    fn each_seat_waits_for_its_own_half_second() {
        let mut d = Dialogs::default();
        d.push(chat(exec(ConfirmKind::Exec, true, false)));
        let t = Instant::now();
        let id = take(&mut d, Seat::Away(1), t)[0].id;
        // 다른 화면은 아직 조각을 받지 않았다.
        assert_eq!(say(&mut d, Seat::Away(2), id, true, t + ARM), None);
        // 늦게 받은 화면은 받은 때부터 다시 센다.
        take(&mut d, Seat::Away(2), t + ARM);
        assert_eq!(
            say(&mut d, Seat::Away(2), id, true, t + ARM + ARM / 2),
            None
        );
        assert_eq!(
            say(&mut d, Seat::Away(1), id, false, t + ARM),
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
        let id = got(&mut d, seat, t, &plain)[0].id;
        assert_eq!(say(&mut d, seat, id, true, t + ARM), None);
        assert_eq!(take(&mut d, seat, t + ARM)[0].arm_ms, arm);
        assert_eq!(say(&mut d, seat, id, true, t + ARM + ARM / 2), None);
        assert_eq!(take(&mut d, seat, t + ARM + ARM / 2)[0].arm_ms, arm / 2);
        assert_eq!(
            say(&mut d, seat, id, true, t + ARM * 2),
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
        assert_eq!(d.pieces(Seat::Desk, &ko(), t, &plain), Asks::default());
        d.sent(Seat::Desk, &[(away[0].id, Reach::Anywhere)]);
        d.handed(Seat::Desk, &[away[0].id], t);
        assert_eq!(d.answer(away[0].id, Button::Run, t + ARM), None);
        // 책상의 창에 떴어도 이 길로는 답하지 못한다.
        d.view(&ko(), t);
        assert_eq!(say(&mut d, Seat::Desk, away[0].id, true, t + ARM), None);
        // 뒤에 선 것에 먼저 답해도 책상에 뜬 것은 그대로다.
        assert_eq!(
            say(&mut d, Seat::Away(1), away[1].id, true, t + ARM),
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
                    say(&mut d, Seat::Away(1), piece.id, yes, t + ARM),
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
        assert_eq!(say(&mut d, Seat::Away(1), id, true, t + ARM), None);
    }

    #[test]
    fn only_sent_pieces_can_be_marked_seen() {
        let mut d = Dialogs::default();
        d.push(chat(exec(ConfirmKind::Exec, true, false)));
        let t = Instant::now();
        let seat = Seat::Away(1);
        // 내지 않은 조각을 받았다고 하면 아무 일도 없다.
        d.handed(seat, &[1], t);
        assert_eq!(say(&mut d, seat, 1, true, t + ARM), None);
        // 낸 뒤 받았다고 한 때부터 0.5초를 센다.
        let id = got(&mut d, seat, t, &plain)[0].id;
        d.handed(seat, &[id], t + ARM);
        assert_eq!(say(&mut d, seat, id, true, t + ARM + ARM / 2), None);
        assert!(say(&mut d, seat, id, true, t + ARM * 2).is_some());
    }

    #[test]
    fn a_left_seat_takes_no_answer() {
        let mut d = Dialogs::default();
        d.push(chat(change()));
        let t = Instant::now();
        let seat = Seat::Away(1);
        let id = take(&mut d, seat, t)[0].id;
        d.forget_seat(seat);
        assert_eq!(say(&mut d, seat, id, true, t + ARM), None);
        // 다시 받았다고 해도 낸 기록이 없어 아무 일도 없다.
        d.handed(seat, &[id], t + ARM);
        assert_eq!(say(&mut d, seat, id, true, t + ARM * 2), None);
    }

    /// 가리면 달라지는 물음은 다른 화면에 그 글을 내지 않고, 답도 받지 않는다. 책상에는 원문이 그대로 있다.
    #[test]
    fn an_ask_that_hiding_changes_is_desk_only() {
        let named = |path: &str, line: &str| {
            Ask::Change(Change {
                path: path.into(),
                real: None,
                what: ChangeKind::Edit(vec![DiffLine::Added(line.into())].into()),
            })
        };
        let placed = |command: &str, base: &str| {
            let Ask::Exec(mut e) = exec(ConfirmKind::Exec, true, false) else {
                unreachable!()
            };
            e.command = command.into();
            e.base = base.into();
            Ask::Exec(e)
        };
        let hide = |x: &str| Some(x.replace("열쇠", "***"));
        let (seat, t) = (Seat::Away(1), Instant::now());
        for ask in [
            placed("curl -H 열쇠", "/w"),
            placed("echo 1\necho 열쇠", "/w"),
            placed("ls", "/w/열쇠"),
            named("a.rs", "let k = 열쇠;"),
            named("열쇠.rs", "새 줄"),
        ] {
            let mut d = Dialogs::default();
            d.push(chat(ask));
            let piece = got(&mut d, seat, t, &hide).remove(0);
            assert_eq!(piece.reach, Reach::DeskOnly);
            assert!(piece.command.is_none() && piece.detail.is_none());
            assert!(!format!("{piece:?}").contains("열쇠"));
            d.handed(seat, &[piece.id], t);
            for yes in [true, false] {
                let got = d.answer_away(seat, piece.id, yes, t + ARM, &ko(), &hide);
                assert_eq!(got, None);
                // 그 뒤 가릴 것이 없어져도, 보인 것이 없으니 받지 않는다.
                assert_eq!(say(&mut d, seat, piece.id, yes, t + ARM), None);
            }
            assert!(format!("{:?}", d.view(&ko(), t)).contains("열쇠"));
            // 다시 받아 전문을 그린 때부터 새로 센다.
            let piece = take(&mut d, seat, t + ARM).remove(0);
            assert_eq!(piece.reach, Reach::Anywhere);
            let early = t + ARM + ARM / 2;
            assert_eq!(say(&mut d, seat, piece.id, true, early), None);
            assert!(say(&mut d, seat, piece.id, true, t + ARM * 2).is_some());
        }
    }

    /// 숨은 글자가 든 열쇠는 보이는 꼴이 원문과 달라 보이는 글에서는 찾지 못한다 — 명령의 원문에서 찾는다.
    #[test]
    fn a_key_with_a_hidden_character_is_found_in_the_raw_command() {
        let key = "열\u{200b}쇠";
        let Ask::Exec(mut e) = exec(ConfirmKind::Exec, true, false) else {
            unreachable!()
        };
        e.command = format!("echo {key}");
        let mut d = Dialogs::default();
        d.push(chat(Ask::Exec(e)));
        let hide = |x: &str| Some(x.replace(key, "***"));
        let piece = got(&mut d, Seat::Away(1), Instant::now(), &hide).remove(0);
        assert_eq!(piece.reach, Reach::DeskOnly);
    }

    /// 파일 고침도 보이는 꼴로 바꾸기 전의 글에서 찾는다 — 숨은 글자가 든 것과, 여러 줄에 걸친 것.
    #[test]
    fn a_key_in_the_raw_change_is_found() {
        let edit = |lines: Vec<DiffLine>| ChangeKind::Edit(lines.into());
        let (odd, long) = ("열\u{200b}쇠", "첫 줄\n둘째 줄");
        let same = || DiffLine::Same("첫 줄".into());
        for (path, real, what, key) in [
            ("a.rs", None, edit(vec![DiffLine::Added(odd.into())]), odd),
            ("a.rs", None, edit(vec![DiffLine::Removed(odd.into())]), odd),
            (
                "a.rs",
                None,
                edit(vec![same(), DiffLine::Added("둘째 줄".into())]),
                long,
            ),
            (
                "a.rs",
                None,
                edit(vec![same(), DiffLine::Removed("둘째 줄".into())]),
                long,
            ),
            ("a.rs", None, ChangeKind::New(format!("앞\n{long}\n")), long),
            (odd, None, ChangeKind::Delete(1), odd),
            ("a.rs", Some(odd), ChangeKind::Unlink, odd),
        ] {
            let mut d = Dialogs::default();
            d.push(chat(Ask::Change(Change {
                path: path.into(),
                real: real.map(str::to_owned),
                what: what.clone(),
            })));
            let t = Instant::now();
            assert_eq!(
                got(&mut d, Seat::Away(1), t, &plain)[0].reach,
                Reach::Anywhere
            );
            let hide = |x: &str| Some(x.replace(key, "***"));
            let piece = got(&mut d, Seat::Away(1), t, &hide).remove(0);
            assert_eq!(piece.reach, Reach::DeskOnly, "{what:?}");
        }
    }

    /// 무엇을 가려야 하는지 모르면 번호도 제목도 내지 않는다 — 있다는 수만 안다. 책상에서만 답하는 물음도 같다.
    #[test]
    fn not_knowing_what_to_hide_shows_nothing() {
        let mut d = Dialogs::default();
        d.push(chat(change()));
        for ask in desk_only_asks() {
            d.push(chat(ask));
        }
        let (seat, t) = (Seat::Away(1), Instant::now());
        let all = 1 + desk_only_asks().len();
        let asks = d.pieces(seat, &ko(), t, &|_| None);
        let want = Asks {
            pieces: Vec::new(),
            untold: all,
        };
        assert_eq!(asks, want);
        let asks = d.pieces(seat, &ko(), t, &plain);
        assert_eq!((asks.pieces.len(), asks.untold), (all, 0));
        // 앞서 받아 그린 것도, 모르는 동안에는 답을 받지 않는다.
        let id = take(&mut d, seat, t)[0].id;
        assert_eq!(
            d.answer_away(seat, id, true, t + ARM, &ko(), &|_| None),
            None
        );
        assert!(say(&mut d, seat, id, true, t + ARM).is_some());
    }

    /// 조각을 만들기만 하고 건네지 못했으면, 번호를 알아도 그렸다고 하거나 답하지 못한다.
    #[test]
    fn a_piece_that_was_not_taken_takes_no_answer() {
        let mut d = Dialogs::default();
        d.push(chat(change()));
        let (seat, t) = (Seat::Away(1), Instant::now());
        let id = d.pieces(seat, &ko(), t, &plain).pieces[0].id;
        d.handed(seat, &[id], t);
        assert_eq!(say(&mut d, seat, id, true, t + ARM), None);
        // 다른 자리가 받은 것은 이 자리의 것이 아니다.
        take(&mut d, Seat::Away(2), t);
        d.handed(seat, &[id], t);
        assert_eq!(say(&mut d, seat, id, true, t + ARM), None);
        assert!(say(&mut d, Seat::Away(2), id, true, t + ARM).is_some());
    }

    /// 낸 뒤에 가릴 것이 생기면 그 답은 받지 않는다.
    #[test]
    fn a_key_learned_after_the_piece_went_out_closes_it() {
        let mut d = Dialogs::default();
        d.push(chat(exec(ConfirmKind::Exec, true, false)));
        let (seat, t) = (Seat::Away(1), Instant::now());
        let id = take(&mut d, seat, t)[0].id;
        let hide = |x: &str| Some(x.replace("값", "***"));
        assert_eq!(d.answer_away(seat, id, true, t + ARM, &ko(), &hide), None);
        assert_eq!(got(&mut d, seat, t + ARM, &hide)[0].reach, Reach::DeskOnly);
        assert!(!d.is_empty(), "책상에서 답한다");
    }
}
