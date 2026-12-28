//! 앱이 띄우는 창의 차례와 답의 판정 — 셸 실행 확인, 안내, 업데이트 물음. 한 번에 하나만 보인다.
//!
//! 답은 화면이 아니라 여기서 정한다. 화면이 보낸 답은 (1) 지금 보이는 그 창의 번호이고 (2) 그 창이 내놓은 단추이며 (3) 창이 보인 뒤
//! [`ARM`] 이 지났을 때만 받는다. 그 밖은 아무 일도 하지 않는다 — 앞 창에 답하던 손이나 다른 데 치던 손이 보지 못한 물음에 답하지 않는다.
//! 거부·닫기도 같다: 거부된 명령은 사람이 보지 못한 채 끝난다.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use omk_bridge_core::exec::{ConfirmAnswer, ConfirmKind};
use omk_bridge_host::visible;
use serde::Serialize;

use crate::identity::APP_NAME;
use crate::key;
use crate::l10n::{Strings, Text};
use crate::update::UpdateBlock;

/// 창이 보인 뒤 답을 받기까지. 이보다 빠른 답은 앞 창을 누르던 손이거나 다른 데 치던 손이다.
pub const ARM: Duration = Duration::from_millis(500);
/// 이보다 긴 명령은 끝까지 내려 보라고 알린다(0.7.2 가 앞부분만 보이던 길이).
const LONG_CHARS: usize = 800;

/// 호스트가 물은 셸 실행 확인.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirm {
    /// 물은 호스트의 세대와 그 호스트 안의 번호 — 답은 물은 호스트에만 간다.
    pub generation: u64,
    pub id: u64,
    pub command: String,
    pub task_id: Option<String>,
    pub base: String,
    pub folder: String,
    pub sandbox: bool,
    /// 무엇을 묻는가 — 제목은 이것으로만 정한다(명령의 글은 서버가 정할 수 있다).
    pub kind: ConfirmKind,
    /// 끝낼 때까지 도는 명령인가.
    pub long: bool,
}

impl Confirm {
    /// "이 작업 동안 모두 실행" 을 내놓는가. Windows 는 샌드박스가 없어 언제나 거짓이다.
    pub fn offers_all(&self) -> bool {
        omk_desk::ask::offers_all(self.task_id.as_deref(), self.long, self.sandbox)
    }
}

/// 안내 창이 닫힌 뒤 할 일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Then {
    Nothing,
    /// 첫 단추면 이 업데이트를 받는다.
    Update(UpdateBlock),
    /// 첫 단추면 옛 앱을 휴지통으로 옮긴다.
    Trash(PathBuf),
    /// 첫 단추면 설정 창을 연다.
    Settings,
    /// 업데이트를 받는 중이라는 안내 — 받기가 실패하면 [`Dialogs::drop_messages`] 로 거둔다.
    Fetching,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub title: Text,
    pub body: Text,
    /// 단추 글. 마지막이 닫기·Esc 의 뜻이다.
    pub buttons: Vec<Text>,
    pub then: Then,
}

impl Message {
    /// 확인 단추 하나짜리 안내.
    pub fn info(title: Text, body: Text) -> Message {
        Message {
            title,
            body,
            buttons: vec![Text::key(key!("dialog.ok"))],
            then: Then::Nothing,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Confirm(Confirm),
    Message(Message),
}

#[derive(Debug)]
struct Item {
    id: u64,
    kind: Kind,
    /// 화면이 이 창을 처음 가져간 때.
    shown: Option<Instant>,
}

impl Item {
    fn is_fetching(&self) -> bool {
        matches!(&self.kind, Kind::Message(m) if m.then == Then::Fetching)
    }
}

/// 화면이 누를 수 있는 것.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Run,
    RunAll,
    Deny,
    /// 안내 창의 n 번째 단추.
    Choice(usize),
    /// 창을 닫음·Esc.
    Close,
}

impl Button {
    pub fn parse(s: &str) -> Option<Button> {
        Some(match s {
            "run" => Button::Run,
            "all" => Button::RunAll,
            "deny" => Button::Deny,
            "close" => Button::Close,
            n => Button::Choice(n.parse().ok()?),
        })
    }
}

/// 창 하나가 끝난 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Confirm {
        generation: u64,
        id: u64,
        answer: Answer,
    },
    /// 첫 단추를 눌렀다.
    Accepted(Then),
    Dismissed,
}

/// [`ConfirmAnswer`] 의 비교할 수 있는 꼴.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    All,
    No,
}

impl From<Answer> for ConfirmAnswer {
    fn from(a: Answer) -> ConfirmAnswer {
        match a {
            Answer::Yes => ConfirmAnswer::Yes,
            Answer::All => ConfirmAnswer::All,
            Answer::No => ConfirmAnswer::No,
        }
    }
}

/// 화면이 그리는 값 — 글자만 있다(HTML 아님).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub id: u64,
    /// 제목 줄 — 실행 확인이 아닌 안내를 실행 확인으로 읽지 않게 창마다 다르다.
    pub window: String,
    pub title: String,
    pub body: String,
    /// 셸 실행 확인일 때만.
    pub command: Option<CommandView>,
    pub buttons: Vec<ButtonView>,
    /// 단추를 열기까지 남은 시간(ms).
    pub arm_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandView {
    /// 명령 전문 — 숨은 글자는 보이는 꼴, 여러 줄이면 줄마다 번호.
    pub text: String,
    /// 여러 줄·긴 명령 안내.
    pub notes: Vec<String>,
    pub folder: String,
    pub sandbox: bool,
    pub sandbox_note: String,
    pub all_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ButtonView {
    pub id: String,
    pub label: String,
    /// 무엇을 하게 하는 단추 — 강조하지 않는다.
    pub arms: bool,
}

#[derive(Debug, Default)]
pub struct Dialogs {
    queue: VecDeque<Item>,
    seq: u64,
}

impl Dialogs {
    /// 줄 끝에 세운다. 확인은 받는 중이라는 안내보다 앞에 선다 — 닫을 때까지 떠 있는 안내가 답을 기다리는 확인을 막지 않는다.
    pub fn push(&mut self, kind: Kind) {
        self.seq += 1;
        let at = match kind {
            Kind::Confirm(_) => self.queue.iter().position(Item::is_fetching),
            Kind::Message(_) => None,
        };
        let item = Item {
            id: self.seq,
            kind,
            shown: None,
        };
        if let Some(i) = at {
            // 물러난 안내는 다시 보일 때부터 [`ARM`] 을 센다.
            self.queue[i].shown = None;
            self.queue.insert(i, item);
        } else {
            self.queue.push_back(item);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// 지금 보일 창의 번호 — 바뀌면 화면이 다시 그린다.
    pub fn front_id(&self) -> Option<u64> {
        self.queue.front().map(|i| i.id)
    }

    /// 업데이트를 묻는 창이 줄에 있는가 — 겹쳐 묻지 않는다.
    pub fn offers_update(&self) -> bool {
        self.queue
            .iter()
            .any(|i| matches!(&i.kind, Kind::Message(m) if matches!(m.then, Then::Update(_))))
    }

    /// 받는 중이라는 안내가 줄에 있는가.
    pub fn tells_fetching(&self) -> bool {
        self.queue.iter().any(Item::is_fetching)
    }

    /// 뜻이 없어진 안내·물음을 거둔다.
    pub fn drop_messages(&mut self, gone: impl Fn(&Then) -> bool) {
        self.queue
            .retain(|i| !matches!(&i.kind, Kind::Message(m) if gone(&m.then)));
    }

    /// 화면이 지금 창을 가져간다 — 이때부터 [`ARM`] 을 센다.
    pub fn view(&mut self, s: &Strings, now: Instant) -> Option<View> {
        let item = self.queue.front_mut()?;
        let shown = *item.shown.get_or_insert(now);
        let left = ARM.saturating_sub(now.saturating_duration_since(shown));
        let arm_ms = u64::try_from(left.as_millis()).unwrap_or(0);
        let button = |id: &str, label: String, arms: bool| ButtonView {
            id: id.to_owned(),
            label,
            arms,
        };
        Some(match &item.kind {
            Kind::Confirm(c) => {
                let mut buttons = vec![button("run", s.get(key!("confirm.run")).to_owned(), true)];
                if c.offers_all() {
                    buttons.push(button(
                        "all",
                        s.get(key!("confirm.runAll")).to_owned(),
                        true,
                    ));
                }
                buttons.push(button(
                    "deny",
                    s.get(key!("confirm.deny")).to_owned(),
                    false,
                ));
                View {
                    id: item.id,
                    window: s.get(key!("confirm.window")).to_owned(),
                    title: s
                        .get(match c.kind {
                            ConfirmKind::Exec => key!("confirm.title"),
                            ConfirmKind::Tool => key!("confirm.titleTool"),
                            ConfirmKind::Upload => key!("confirm.titleUpload"),
                        })
                        .to_owned(),
                    body: String::new(),
                    command: Some(command_view(c, s)),
                    buttons,
                    arm_ms,
                }
            }
            Kind::Message(m) => View {
                id: item.id,
                window: APP_NAME.to_owned(),
                title: s.text(&m.title),
                body: s.text(&m.body),
                command: None,
                buttons: m
                    .buttons
                    .iter()
                    .enumerate()
                    .map(|(i, b)| button(&i.to_string(), s.text(b), i == 0 && m.buttons.len() > 1))
                    .collect(),
                arm_ms,
            },
        })
    }

    /// 화면의 답. 받을 수 없는 답(다른 창의 번호·내놓지 않은 단추·너무 이른 답)은 `None` 이고 창은 그대로 남는다.
    pub fn answer(&mut self, id: u64, button: Button, now: Instant) -> Option<Outcome> {
        let front = self.queue.front()?;
        if front.id != id {
            return None;
        }
        let armed = front
            .shown
            .is_some_and(|t| now.saturating_duration_since(t) >= ARM);
        if !armed {
            return None;
        }
        let outcome = match (&front.kind, button) {
            (Kind::Confirm(c), b) => {
                let answer = match b {
                    Button::Run => Answer::Yes,
                    Button::RunAll if c.offers_all() => Answer::All,
                    Button::Deny | Button::Close => Answer::No,
                    _ => return None,
                };
                Outcome::Confirm {
                    generation: c.generation,
                    id: c.id,
                    answer,
                }
            }
            (Kind::Message(m), Button::Choice(0)) if m.buttons.len() > 1 => {
                Outcome::Accepted(m.then.clone())
            }
            (Kind::Message(m), Button::Choice(n)) if n < m.buttons.len() => Outcome::Dismissed,
            (Kind::Message(_), Button::Close) => Outcome::Dismissed,
            (Kind::Message(_), _) => return None,
        };
        self.queue.pop_front();
        Some(outcome)
    }

    /// 창이 내용을 보이지 못하고 끝났다(못 띄움, 빈 채로 닫힘) — 맨 앞의 것을 닫는다. 보이기를 기다리면 물음이 창 없이 남는다.
    pub fn close_front(&mut self) -> Option<Outcome> {
        Some(match self.queue.pop_front()?.kind {
            Kind::Confirm(c) => Outcome::Confirm {
                generation: c.generation,
                id: c.id,
                answer: Answer::No,
            },
            Kind::Message(_) => Outcome::Dismissed,
        })
    }

    /// 조건에 맞는 확인을 거둔다 — 호스트가 끝났거나 폴더가 끊겼다. 거둔 것을 돌려준다(부르는 쪽이 거부로 답한다).
    pub fn withdraw(&mut self, gone: impl Fn(&Confirm) -> bool) -> Vec<Confirm> {
        let mut out = Vec::new();
        self.queue.retain(|i| match &i.kind {
            Kind::Confirm(c) if gone(c) => {
                out.push(c.clone());
                false
            }
            _ => true,
        });
        out
    }

    /// 앱이 끝난다 — 모두 거둔다.
    pub fn clear(&mut self) -> Vec<Confirm> {
        let c = self.withdraw(|_| true);
        self.queue.clear();
        c
    }
}

fn command_view(c: &Confirm, s: &Strings) -> CommandView {
    let lines = c.command.split('\n').count();
    let chars = c.command.chars().count();
    let mut notes = Vec::new();
    if lines > 1 {
        notes.push(s.text(&Text::with(key!("confirm.lines"), lines.to_string())));
    }
    if chars > LONG_CHARS {
        notes.push(s.text(&Text::with(key!("confirm.long"), chars.to_string())));
    }
    CommandView {
        text: if lines > 1 {
            visible::numbered(&c.command, lines, visible::command_plain)
        } else {
            visible::command_plain(&c.command)
        },
        notes,
        folder: s.text(&Text::with(
            key!("confirm.folder"),
            visible::name_plain(&c.base),
        )),
        sandbox: c.sandbox,
        sandbox_note: s
            .get(if c.sandbox {
                key!("confirm.sandboxOn")
            } else {
                key!("confirm.sandboxOff")
            })
            .to_owned(),
        all_hint: c
            .offers_all()
            .then(|| s.get(key!("confirm.allHint")).to_owned()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::time::{Duration, Instant};

    use super::{ARM, Answer, Button, Confirm, Dialogs, Kind, Message, Outcome, Then};
    use crate::l10n::{Lang, Strings, Text};

    fn confirm(id: u64, command: &str, task: Option<&str>, sandbox: bool) -> Confirm {
        Confirm {
            generation: 1,
            id,
            command: command.into(),
            task_id: task.map(str::to_owned),
            base: "/w".into(),
            folder: "/w".into(),
            sandbox,
            kind: omk_bridge_core::exec::ConfirmKind::Exec,
            long: false,
        }
    }

    fn ko() -> Strings {
        Strings::new(Lang::Ko)
    }

    fn yes(id: u64, answer: Answer) -> Option<Outcome> {
        Some(Outcome::Confirm {
            generation: 1,
            id,
            answer,
        })
    }

    #[test]
    fn only_the_dialog_on_screen_can_be_allowed() {
        let mut d = Dialogs::default();
        let t = Instant::now();
        d.push(Kind::Confirm(confirm(7, "ls", Some("t"), true)));
        d.push(Kind::Confirm(confirm(8, "rm -rf x", Some("t"), true)));
        let first = d.view(&ko(), t).unwrap().id;
        let late = t + ARM;
        // 뒤에 기다리는 창·없는 창·화면이 가져가지 않은 창의 허용은 받지 않는다.
        assert_eq!(d.answer(first + 1, Button::Run, late), None);
        assert_eq!(d.answer(99, Button::Run, late), None);
        assert_eq!(d.answer(first, Button::Run, late), yes(7, Answer::Yes));
        let second = d.front_id().unwrap();
        assert_eq!(d.answer(second, Button::Run, late), None);
        // 같은 번호로 두 번 허용하지 못한다.
        assert_eq!(d.answer(first, Button::Run, late), None);
        d.view(&ko(), late);
        assert_eq!(d.answer(second, Button::Run, late), None, "너무 이르다");
        assert_eq!(
            d.answer(second, Button::Run, late + ARM - Duration::from_millis(1)),
            None
        );
        assert_eq!(
            d.answer(second, Button::Run, late + ARM),
            yes(8, Answer::Yes)
        );
        assert!(d.is_empty());
    }

    /// 앞 창에 답한 손(두 번째 클릭·닫기, 치던 엔터)이 이어서 뜬 창까지 거부하지 않는다.
    #[test]
    fn the_next_in_line_waits_for_its_own_answer() {
        let t = Instant::now();
        for (first, again) in [
            (Button::Run, Button::Deny),
            (Button::Deny, Button::Deny),
            (Button::Close, Button::Close),
        ] {
            let mut d = Dialogs::default();
            d.push(Kind::Confirm(confirm(7, "ls", Some("t"), true)));
            d.push(Kind::Confirm(confirm(8, "rm -rf x", Some("t"), true)));
            let id = d.view(&ko(), t).unwrap().id;
            assert!(d.answer(id, first, t + ARM).is_some());
            let next = d.front_id().unwrap();
            assert_eq!(d.answer(next, again, t + ARM), None, "아직 안 보였다");
            let seen = t + ARM;
            d.view(&ko(), seen);
            let early = seen + ARM - Duration::from_millis(1);
            assert_eq!(d.answer(next, again, early), None, "{again:?}");
            assert_eq!(d.front_id(), Some(next));
            assert_eq!(d.answer(next, again, seen + ARM), yes(8, Answer::No));
        }
    }

    /// 창을 못 띄웠으면 보이기를 기다릴 수 없다 — 줄에 선 것까지 차례로 거부한다.
    #[test]
    fn a_window_that_cannot_open_denies_without_a_wait() {
        let mut d = Dialogs::default();
        d.push(Kind::Confirm(confirm(7, "ls", None, true)));
        d.push(Kind::Confirm(confirm(8, "ls", None, true)));
        assert_eq!(d.close_front(), yes(7, Answer::No));
        assert_eq!(d.close_front(), yes(8, Answer::No));
        assert_eq!(d.close_front(), None);
    }

    /// 새로 뜬 창도 초점을 가져온다 — 다른 데 치던 손이 읽지 않은 물음을 거부하지 않는다.
    #[test]
    fn denying_waits_until_the_dialog_was_seen() {
        for b in [Button::Deny, Button::Close] {
            let mut d = Dialogs::default();
            d.push(Kind::Confirm(confirm(1, "ls", None, false)));
            let id = d.front_id().unwrap();
            let t = Instant::now();
            assert_eq!(d.answer(id, b, t + ARM), None, "아직 안 보였다");
            d.view(&ko(), t);
            let early = t + ARM - Duration::from_millis(1);
            assert_eq!(d.answer(id, b, early), None, "{b:?}");
            assert_eq!(d.answer(id, b, t + ARM), yes(1, Answer::No));
        }
    }

    #[test]
    fn bulk_needs_a_task_a_sandbox_and_a_command_that_ends() {
        for (task, sandbox, long, offers) in [
            (Some("t"), true, false, true),
            (Some("t"), true, true, false),
            (Some("t"), false, false, false),
            (None, true, false, false),
            (Some(""), true, false, false),
        ] {
            let mut d = Dialogs::default();
            let asked = Confirm {
                long,
                ..confirm(1, "ls", task, sandbox)
            };
            d.push(Kind::Confirm(asked));
            let t = Instant::now();
            let v = d.view(&ko(), t).unwrap();
            assert_eq!(v.buttons.iter().any(|b| b.id == "all"), offers);
            assert_eq!(v.command.unwrap().all_hint.is_some(), offers);
            // 화면이 내놓지 않은 단추를 보내도 허용이 아니다.
            let got = d.answer(v.id, Button::RunAll, t + ARM);
            assert_eq!(got, if offers { yes(1, Answer::All) } else { None });
        }
    }

    #[test]
    fn the_whole_command_is_shown_with_hidden_characters() {
        let mut d = Dialogs::default();
        let long = format!("echo \u{1b}[2K\r{}\nls <b>\u{202e}", "가".repeat(900));
        d.push(Kind::Confirm(confirm(1, &long, None, true)));
        let c = d.view(&ko(), Instant::now()).unwrap().command.unwrap();
        assert!(
            c.text.starts_with("  1 │ echo ⟦\\x1b⟧[2K⟦\\r⟧가"),
            "{}",
            c.text
        );
        assert!(c.text.ends_with("\n  2 │ ls <b>⟦\\u{202e}⟧"), "{}", c.text);
        assert_eq!(c.notes.len(), 2);
        assert_eq!(c.notes[0], "여러 줄 명령 (2줄)");
        assert!(!c.text.contains(['\u{1b}', '\r', '\u{202e}']));
    }

    /// 한 줄 명령도 진짜 탭과 글자로 적은 `\t` 가 다르게 보인다.
    #[test]
    fn a_tab_is_told_apart_from_its_spelling() {
        let shown = |command: &str| {
            let mut d = Dialogs::default();
            d.push(Kind::Confirm(confirm(1, command, None, true)));
            d.view(&ko(), Instant::now()).unwrap().command.unwrap().text
        };
        assert_eq!(shown("echo a\tb"), "echo a⟦\\t⟧b");
        assert_eq!(shown("echo a\\tb"), "echo a\\tb");
    }

    #[test]
    fn the_folder_shows_every_blank() {
        let mut d = Dialogs::default();
        let mut c = confirm(1, "ls", None, true);
        c.base = "/a  b ".into();
        d.push(Kind::Confirm(c));
        let got = d.view(&ko(), Instant::now()).unwrap().command.unwrap();
        assert!(got.folder.contains("/a⟦␣␣⟧b⟦␣⟧"), "{}", got.folder);
    }

    #[test]
    fn a_message_acts_only_on_its_first_of_several_buttons() {
        let ask = Message {
            title: Text::Raw("t".into()),
            body: Text::Raw("b".into()),
            buttons: vec![Text::Raw("옮기기".into()), Text::Raw("두기".into())],
            then: Then::Trash("/old".into()),
        };
        for (b, want) in [
            (Button::Choice(0), Some(Outcome::Accepted(ask.then.clone()))),
            (Button::Choice(1), Some(Outcome::Dismissed)),
            (Button::Close, Some(Outcome::Dismissed)),
            (Button::Choice(2), None),
            (Button::Run, None),
        ] {
            let mut d = Dialogs::default();
            d.push(Kind::Message(ask.clone()));
            let t = Instant::now();
            let id = d.view(&ko(), t).unwrap().id;
            if b == Button::Choice(0) {
                assert_eq!(d.answer(id, b, t), None, "너무 이르다");
            }
            assert_eq!(d.answer(id, b, t + ARM), want, "{b:?}");
        }
        let mut d = Dialogs::default();
        d.push(Kind::Message(Message::info(ask.title, ask.body)));
        let t = Instant::now();
        let id = d.view(&ko(), t).unwrap().id;
        assert_eq!(d.answer(id, Button::Choice(0), t), None, "너무 이르다");
        assert_eq!(
            d.answer(id, Button::Choice(0), t + ARM),
            Some(Outcome::Dismissed)
        );
    }

    #[test]
    fn withdrawn_confirms_leave_the_rest() {
        let mut d = Dialogs::default();
        d.push(Kind::Confirm(confirm(1, "a", None, true)));
        d.push(Kind::Message(Message::info(
            Text::Raw("t".into()),
            Text::Raw("b".into()),
        )));
        d.push(Kind::Confirm(confirm(2, "b", None, true)));
        let now = Instant::now();
        assert_eq!(d.view(&ko(), now).unwrap().window, "명령 실행 확인");
        assert_eq!(d.withdraw(|c| c.id == 1).len(), 1);
        assert_eq!(d.front_id(), Some(2));
        // 안내를 실행 확인으로 읽지 않게 제목 줄이 다르다.
        assert_eq!(d.view(&ko(), now).unwrap().window, "OpenMake Code");
        assert_eq!(d.clear().len(), 1);
        assert!(d.is_empty());
    }

    #[test]
    fn buttons_are_a_closed_list() {
        assert_eq!(Button::parse("all"), Some(Button::RunAll));
        assert_eq!(Button::parse("1"), Some(Button::Choice(1)));
        for s in ["", "yes", "Run", "-1"] {
            assert_eq!(Button::parse(s), None, "{s}");
        }
    }
}
