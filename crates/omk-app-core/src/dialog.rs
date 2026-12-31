//! 앱이 띄우는 창의 차례와 답의 판정 — 서버 작업과 이 PC 의 대화가 묻는 확인, 안내, 업데이트 물음. 한 번에 하나만 보인다.
//!
//! 답은 화면이 아니라 여기서 정한다. 화면이 보낸 답은 (1) 지금 보이는 그 창의 번호이고 (2) 그 창이 내놓은 단추이며 (3) 창이 보인 뒤
//! [`ARM`] 이 지났을 때만 받는다. 그 밖은 아무 일도 하지 않는다 — 앞 창에 답하던 손이나 다른 데 치던 손이 보지 못한 물음에 답하지 않는다.
//! 거부·닫기도 같다: 거부된 명령은 사람이 보지 못한 채 끝난다.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use omk_agent::{Change, ChangeKind, McpCall};
use omk_bridge_core::exec::{ConfirmAnswer, ConfirmKind};
use omk_bridge_host::visible;
use omk_desk::ask::{self, Mark};
use omk_desk::early::{Early, Move};
use omk_desk::extensions::SkillFile;
use omk_desk::undo::Step;
use serde::Serialize;

use crate::changed::{self, End};
use crate::chat::changes;
use crate::identity::APP_NAME;
use crate::key;
use crate::l10n::{Given, Line, Strings, Text, Told};
use crate::sessions::Doomed;
use crate::update::UpdateBlock;

mod away;
mod early;

pub(crate) use away::hidden;
pub use away::{Asks, Hide, Piece};

pub use early::FactView;

/// 창이 보인 뒤 답을 받기까지. 이보다 빠른 답은 앞 창을 누르던 손이거나 다른 데 치던 손이다.
pub const ARM: Duration = Duration::from_millis(500);
/// 이보다 긴 명령은 끝까지 내려 보라고 알린다(0.7.2 가 앞부분만 보이던 길이).
const LONG_CHARS: usize = 800;

/// 누가 물었는가 — 거두는 일도 답도 물은 쪽의 것에만 미친다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asker {
    /// 서버에 이은 호스트. 번호는 호스트마다 새로 세므로 세대와 함께 본다. 폴더를 끊으면 그 폴더의 것을 거둔다.
    Host {
        generation: u64,
        id: u64,
        folder: String,
    },
    /// 이 PC 의 대화. 번호는 앱이 도는 동안 되풀이되지 않는다.
    Chat(u64),
}

/// 사람의 허락을 기다리는 물음 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirm {
    pub asker: Asker,
    /// 일을 맡은 하위 에이전트가 물었으면 그 이름.
    pub subagent: Option<String>,
    pub ask: Ask,
}

/// 무엇을 묻는가.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Exec(Exec),
    Change(Change),
    Mcp(McpCall),
    /// 대화를 준비하는 동안의 예/아니오.
    Early(Early),
    /// 사용자가 시킨 되돌리기(`redo` 면 다시 하기). 파일마다 할 일이다.
    Undo {
        redo: bool,
        /// 마지막 질문이 아니라 더 앞의 질문이 바꾼 것이다.
        earlier: bool,
        steps: Vec<Step>,
    },
}

/// 명령 실행.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exec {
    pub command: String,
    pub task_id: Option<String>,
    pub base: String,
    pub sandbox: bool,
    /// 무엇을 묻는가 — 제목은 이것과 `long` 으로만 정한다(명령의 글은 서버가 정할 수 있다).
    pub kind: ConfirmKind,
    /// 끝낼 때까지 도는 명령인가.
    pub long: bool,
    /// 스킬에 딸린 파일을 부르는 명령이면 그 파일. 경계가 아니라 알림이다.
    pub skill: Option<SkillFile>,
}

/// 어디에서 답할 수 있는가 — 다른 화면(같은 사용자의 두 번째 화면)이 답해도 되는 물음인가.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reach {
    Anywhere,
    DeskOnly,
}

/// 물음을 보는 화면 — 책상과, 멀리 있는 화면마다 따로 센다. 번호를 아는 것이 곧 그 자리다.
/// 자리 값은 연결 계층이 쥔다 — 상대가 보낸 값으로 받지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Seat {
    Desk,
    Away(u64),
}

impl Ask {
    /// 갈래를 모두 적는다 — 새 종류가 생기면 컴파일이 멈춰 여기서 정하게 한다.
    /// 가둔 명령은 네트워크를 쓸 수 있다 — 멀리서 허락을 열기 전에 정한다.
    pub fn reach(&self) -> Reach {
        match self {
            Ask::Exec(e) => match e.kind {
                ConfirmKind::Exec if e.sandbox && !e.long => Reach::Anywhere,
                ConfirmKind::Exec => Reach::DeskOnly,
                ConfirmKind::Tool => Reach::DeskOnly,
                ConfirmKind::Upload => Reach::DeskOnly,
            },
            Ask::Change(_) => Reach::Anywhere,
            Ask::Mcp(_) => Reach::DeskOnly,
            Ask::Early(_) => Reach::DeskOnly,
            Ask::Undo { .. } => Reach::DeskOnly,
        }
    }

    /// "모두"를 내놓는가. 명령은 Windows 에 샌드박스가 없어 거기서는 언제나 거짓이다.
    pub fn offers_all(&self) -> bool {
        match self {
            Ask::Exec(e) => ask::offers_all(e.task_id.as_deref(), e.long, e.sandbox),
            Ask::Change(_) | Ask::Mcp(_) => true,
            Ask::Early(_) | Ask::Undo { .. } => false,
        }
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
    /// 첫 단추면 받아 둔 업데이트를 설치한다 — 열린 대화가 있어 바로 하지 않았다.
    Install,
    /// 하루에 한 번 공개 릴리스에서 새 판을 확인해도 되는지 물었다. 다른 물음과 달리 거절도 알린다([`Outcome::Declined`]).
    Daily,
    /// 연결 창이 물었다. 첫 단추면 [`crate::connect::Connect::agreed`].
    Connect,
    /// 지난 대화를 이리로 이을지 물었다 — 본문 대신 엔진이 물을 때와 같은 칸으로 보인다. 첫 단추면
    /// [`crate::sessions::Sessions::agreed`].
    Session(Move),
    /// 이 대화들을 지울지 물었다. 첫 단추면 [`crate::sessions::Sessions::delete_agreed`].
    Delete(Doomed),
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
    /// 화면마다 이 창을 처음 가져간 때.
    shown: Vec<(Seat, Instant)>,
    /// 다른 화면마다 조각을 어떤 꼴로 냈는가 — 낸 것만 받았다고 적고, `Anywhere` 로 낸 것만 답을 받는다.
    sent: Vec<(Seat, Reach)>,
}

impl Item {
    fn shown_at(&self, seat: Seat) -> Option<Instant> {
        self.shown.iter().find(|(s, _)| *s == seat).map(|(_, t)| *t)
    }

    fn mark_shown(&mut self, seat: Seat, now: Instant) -> Instant {
        if let Some(t) = self.shown_at(seat) {
            return t;
        }
        self.shown.push((seat, now));
        now
    }

    fn sent_as(&self, seat: Seat) -> Option<Reach> {
        self.sent.iter().find(|(s, _)| *s == seat).map(|(_, r)| *r)
    }

    /// 앞에 낸 것과 꼴이 다르면 받은 때를 지운다 — 새 조각을 그린 때부터 다시 센다.
    fn mark_sent(&mut self, seat: Seat, reach: Reach) {
        if self.sent_as(seat) != Some(reach) {
            self.forget(seat);
            self.sent.push((seat, reach));
        }
    }

    fn forget(&mut self, seat: Seat) {
        self.shown.retain(|(s, _)| *s != seat);
        self.sent.retain(|(s, _)| *s != seat);
    }

    fn is_fetching(&self) -> bool {
        matches!(&self.kind, Kind::Message(m) if m.then == Then::Fetching)
    }

    /// 업데이트의 안내와 물음, 지난 대화를 지울지의 물음인가 — 늦게 답해도 되어, 답을 기다리며 일을 세워 둔 확인에 자리를 내준다.
    fn yields(&self) -> bool {
        matches!(
            &self.kind,
            Kind::Message(m) if matches!(m.then, Then::Update(_) | Then::Fetching | Then::Install | Then::Daily | Then::Delete(_))
        )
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
        asker: Asker,
        answer: Answer,
    },
    /// 첫 단추를 눌렀다.
    Accepted(Then),
    /// 거절했거나 닫았다 — 거절을 적어 두는 물음([`Then::Daily`])만.
    Declined(Then),
    Dismissed,
}

fn dismissed(m: &Message) -> Outcome {
    match m.then {
        Then::Daily => Outcome::Declined(Then::Daily),
        _ => Outcome::Dismissed,
    }
}

/// [`ConfirmAnswer`] 의 비교할 수 있는 꼴.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    /// 이번 한 번, 네트워크 없이 — 다른 화면에서 명령을 허락할 때만 낸다.
    YesOffline,
    All,
    No,
}

impl From<Answer> for ConfirmAnswer {
    fn from(a: Answer) -> ConfirmAnswer {
        match a {
            Answer::Yes => ConfirmAnswer::Yes,
            Answer::YesOffline => ConfirmAnswer::YesOffline,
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
    /// 명령 실행의 확인일 때만.
    pub command: Option<CommandView>,
    /// 파일 변경과 MCP 호출의 확인일 때만.
    pub detail: Option<DetailView>,
    /// 준비하는 동안 묻는 것일 때만.
    pub facts: Vec<FactView>,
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
    /// 스킬에 딸린 파일을 부르면 그 말과, 스킬의 이름과 파일.
    pub skill: Option<Line>,
    pub folder: String,
    pub sandbox: bool,
    pub sandbox_note: String,
    pub all_hint: Option<String>,
}

/// 무엇이 바뀌는가, 무엇을 보내는가 — 전부다. 숨은 글자는 보이는 꼴이다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetailView {
    /// 먼저 읽을 것.
    pub notes: Vec<String>,
    /// 어느 파일·어느 서버의 어떤 도구.
    pub lines: Vec<String>,
    pub blocks: Vec<BlockView>,
    pub all_hint: Option<String>,
}

/// 같은 꼴의 이어진 줄들. 앞의 `+`·`-` 가 글에 들어 있어 색을 보지 못해도 갈린다. 화면은 줄마다 나눠 그리고 접힌 줄을 들여 쓴다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BlockView {
    pub mark: &'static str,
    pub text: String,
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
    /// 줄 끝에 세운다. 확인과 대화를 이을지 묻는 것은 늦게 답해도 되는 것([`Item::yields`])보다 앞에 선다 — 닫을 때까지 떠 있는 것이
    /// 답을 기다리는 물음을 막지 않는다.
    pub fn push(&mut self, kind: Kind) {
        self.seq += 1;
        let waits = match &kind {
            Kind::Confirm(_) => true,
            Kind::Message(m) => matches!(m.then, Then::Session(_)),
        };
        let first = || self.queue.iter().position(Item::yields);
        let at = waits.then(first).flatten();
        let item = Item {
            id: self.seq,
            kind,
            shown: Vec::new(),
            sent: Vec::new(),
        };
        if let Some(i) = at {
            // 물러난 것은 다시 보일 때부터 [`ARM`] 을 센다.
            self.queue[i].shown.clear();
            self.queue[i].sent.clear();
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

    /// 이런 물음이 줄에 있는가.
    pub fn asks(&self, what: impl Fn(&Then) -> bool) -> bool {
        self.queue
            .iter()
            .any(|i| matches!(&i.kind, Kind::Message(m) if what(&m.then)))
    }

    /// 뜻이 없어진 안내·물음을 거둔다.
    pub fn drop_messages(&mut self, gone: impl Fn(&Then) -> bool) {
        self.queue
            .retain(|i| !matches!(&i.kind, Kind::Message(m) if gone(&m.then)));
    }

    /// 화면이 지금 창을 가져간다 — 이때부터 [`ARM`] 을 센다.
    pub fn view(&mut self, s: &Strings, now: Instant) -> Option<View> {
        let item = self.queue.front_mut()?;
        let shown = item.mark_shown(Seat::Desk, now);
        let left = ARM.saturating_sub(now.saturating_duration_since(shown));
        let arm_ms = u64::try_from(left.as_millis()).unwrap_or(0);
        let button = |id: &str, label: String, arms: bool| ButtonView {
            id: id.to_owned(),
            label,
            arms,
        };
        Some(match &item.kind {
            Kind::Confirm(c) => {
                let words = words(c);
                let label = |k| s.get(k).to_owned();
                let mut buttons = vec![button("run", label(words.yes), true)];
                if c.ask.offers_all() {
                    buttons.push(button("all", label(words.all), true));
                }
                buttons.push(button("deny", label(key!("confirm.deny")), false));
                View {
                    id: item.id,
                    window: label(match c.ask {
                        Ask::Exec(_) => key!("confirm.window"),
                        _ => key!("confirm.windowAllow"),
                    }),
                    title: label(words.title),
                    body: match &c.ask {
                        // 대화가 아니라 사용자가 시킨 것이다.
                        Ask::Undo { .. } => String::new(),
                        _ if matches!(c.asker, Asker::Chat(_)) => label(key!("confirm.fromChat")),
                        _ => String::new(),
                    },
                    command: match &c.ask {
                        Ask::Exec(e) => Some(command_view(c, e, s)),
                        _ => None,
                    },
                    detail: match &c.ask {
                        Ask::Change(change) => Some(change_view(c, change, s)),
                        Ask::Mcp(call) => Some(call_view(c, call, s)),
                        Ask::Undo {
                            redo,
                            earlier,
                            steps,
                        } => Some(DetailView {
                            notes: earlier
                                .then(|| label(key!("undo.ask.earlier")))
                                .into_iter()
                                .chain([label(key!("undo.ask.commands"))])
                                .collect(),
                            lines: changes::asked(steps, *redo, s),
                            ..DetailView::default()
                        }),
                        _ => None,
                    },
                    facts: match &c.ask {
                        Ask::Early(what) => early::facts(what, s),
                        _ => Vec::new(),
                    },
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
                detail: None,
                facts: match &m.then {
                    Then::Session(to) => early::moving(to, s),
                    Then::Delete(d) => early::deleting(d, s),
                    _ => Vec::new(),
                },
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
            .shown_at(Seat::Desk)
            .is_some_and(|t| now.saturating_duration_since(t) >= ARM);
        if !armed {
            return None;
        }
        let outcome = match (&front.kind, button) {
            (Kind::Confirm(c), b) => {
                let answer = match b {
                    Button::Run => Answer::Yes,
                    Button::RunAll if c.ask.offers_all() => Answer::All,
                    Button::Deny | Button::Close => Answer::No,
                    _ => return None,
                };
                Outcome::Confirm {
                    asker: c.asker.clone(),
                    answer,
                }
            }
            (Kind::Message(m), Button::Choice(0)) if m.buttons.len() > 1 => {
                Outcome::Accepted(m.then.clone())
            }
            (Kind::Message(m), Button::Choice(n)) if n < m.buttons.len() => dismissed(m),
            (Kind::Message(m), Button::Close) => dismissed(m),
            (Kind::Message(_), _) => return None,
        };
        self.queue.pop_front();
        Some(outcome)
    }

    /// 창이 내용을 보이지 못하고 끝났다(못 띄움, 빈 채로 닫힘) — 맨 앞의 것을 닫는다. 보이기를 기다리면 물음이 창 없이 남는다.
    pub fn close_front(&mut self) -> Option<Outcome> {
        Some(match self.queue.pop_front()?.kind {
            Kind::Confirm(c) => Outcome::Confirm {
                asker: c.asker,
                answer: Answer::No,
            },
            Kind::Message(_) => Outcome::Dismissed,
        })
    }

    /// 조건에 맞는 쪽이 물은 확인을 거둔다. 거둔 것의 물은 쪽을 돌려준다(부르는 쪽이 거부로 답한다).
    pub fn withdraw(&mut self, gone: impl Fn(&Asker) -> bool) -> Vec<Asker> {
        let mut out = Vec::new();
        self.queue.retain(|i| match &i.kind {
            Kind::Confirm(c) if gone(&c.asker) => {
                out.push(c.asker.clone());
                false
            }
            _ => true,
        });
        out
    }

    /// 앱이 끝난다 — 모두 거둔다.
    pub fn clear(&mut self) -> Vec<Asker> {
        let c = self.withdraw(|_| true);
        self.queue.clear();
        c
    }
}

/// 확인 하나의 제목과 단추 글.
struct Words {
    title: &'static str,
    yes: &'static str,
    all: &'static str,
}

fn words(c: &Confirm) -> Words {
    let (title, yes) = match &c.ask {
        Ask::Exec(e) => (
            match e.kind {
                ConfirmKind::Exec if e.long => key!("confirm.titleServer"),
                ConfirmKind::Exec => key!("confirm.title"),
                ConfirmKind::Tool => key!("confirm.titleTool"),
                ConfirmKind::Upload => key!("confirm.titleUpload"),
            },
            key!("confirm.run"),
        ),
        Ask::Change(change) => (
            match change.what {
                ChangeKind::New(_) => key!("confirm.titleNew"),
                ChangeKind::Edit(_) => key!("confirm.titleEdit"),
                ChangeKind::Delete(_) => key!("confirm.titleDelete"),
                ChangeKind::Unlink => key!("confirm.titleUnlink"),
            },
            key!("confirm.allow"),
        ),
        Ask::Mcp(_) => (key!("confirm.titleMcp"), key!("confirm.allow")),
        Ask::Undo { redo: false, .. } => (key!("undo.ask.title"), key!("undo.ask.yes")),
        Ask::Undo { redo: true, .. } => (key!("undo.ask.titleRedo"), key!("undo.ask.yesRedo")),
        Ask::Early(Early::Move(_)) => (key!("confirm.titleMove"), key!("confirm.go")),
        Ask::Early(Early::Project(_) | Early::Mcp(_)) => {
            (key!("confirm.titleReceived"), key!("confirm.allow"))
        }
    };
    let all = match (&c.ask, &c.asker) {
        (Ask::Change(_), _) => key!("confirm.allChanges"),
        (Ask::Mcp(_), _) => key!("confirm.allTool"),
        (_, Asker::Chat(_)) => key!("confirm.runAllChat"),
        (_, Asker::Host { .. }) => key!("confirm.runAll"),
    };
    Words { title, yes, all }
}

/// "모두"를 고르면 어디까지인가 — 내놓을 때만.
fn all_hint(c: &Confirm, s: &Strings) -> Option<String> {
    let key = match c.asker {
        Asker::Host { .. } => key!("confirm.allHint"),
        Asker::Chat(_) => key!("confirm.allHintChat"),
    };
    c.ask.offers_all().then(|| s.get(key).to_owned())
}

/// 하위 에이전트가 물었으면 그 이름을 적은 줄.
fn asked_by(c: &Confirm, s: &Strings) -> Vec<String> {
    let name = c.subagent.as_deref().map(visible::name_plain);
    name.map(|n| s.text(&Text::with(key!("confirm.subagent"), n)))
        .into_iter()
        .collect()
}

fn command_view(c: &Confirm, e: &Exec, s: &Strings) -> CommandView {
    let lines = e.command.split('\n').count();
    let chars = e.command.chars().count();
    let mut notes = asked_by(c, s);
    if e.long {
        notes.push(s.get(key!("confirm.keepsRunning")).to_owned());
    }
    if lines > 1 {
        notes.push(s.text(&Text::with(key!("confirm.lines"), lines.to_string())));
    }
    if chars > LONG_CHARS {
        notes.push(s.text(&Text::with(key!("confirm.long"), chars.to_string())));
    }
    CommandView {
        text: if lines > 1 {
            visible::numbered(&e.command, lines, visible::command_plain)
        } else {
            visible::command_plain(&e.command)
        },
        notes,
        skill: e.skill.as_ref().map(|f| {
            s.line(&Told {
                text: Text::key(key!("confirm.skill")),
                given: [&f.skill, &f.path]
                    .map(|g| Given::Got(None, g.clone()))
                    .to_vec(),
            })
        }),
        folder: s.text(&Text::with(
            key!("confirm.folder"),
            visible::name_plain(&e.base),
        )),
        sandbox: e.sandbox,
        sandbox_note: s
            .get(if e.sandbox {
                key!("confirm.sandboxOn")
            } else {
                key!("confirm.sandboxOff")
            })
            .to_owned(),
        all_hint: all_hint(c, s),
    }
}

/// 바뀐 줄들을 같은 꼴끼리 묶고, 줄 끝에 대해 알릴 것이 있으면 한 줄씩 붙인다.
pub(crate) fn blocks(rows: &[ask::Row<'_>], ends: &[End], s: &Strings) -> Vec<BlockView> {
    let mut blocks: Vec<BlockView> = Vec::new();
    for r in rows {
        let (mark, text) = match r.mark {
            Mark::Added => ("add", format!("+ {}", visible::command_plain(&r.text))),
            Mark::Removed => ("remove", format!("- {}", visible::command_plain(&r.text))),
            Mark::Same => ("same", format!("· {}", visible::command_plain(&r.text))),
            Mark::Skipped(n) => (
                "skip",
                s.text(&Text::with(key!("confirm.sameLines"), n.to_string())),
            ),
        };
        match blocks.last_mut() {
            Some(b) if b.mark == mark => {
                b.text.push('\n');
                b.text.push_str(&text);
            }
            _ => blocks.push(BlockView { mark, text }),
        }
    }
    for end in ends {
        blocks.push(BlockView {
            mark: "skip",
            text: end.text(s).to_owned(),
        });
    }
    blocks
}

fn change_view(c: &Confirm, change: &Change, s: &Strings) -> DetailView {
    let of = |key, arg: String| s.text(&Text::with(key, arg));
    let mut lines = vec![of(key!("confirm.file"), visible::name_plain(&change.path))];
    if let Some(real) = &change.real {
        let key = match change.what {
            ChangeKind::Unlink => key!("confirm.keptFile"),
            _ => key!("confirm.realFile"),
        };
        lines.push(of(key, visible::name_plain(real)));
    }
    if let ChangeKind::Delete(bytes) = change.what {
        lines.push(of(key!("confirm.bytes"), bytes.to_string()));
    }
    let (rows, ends) = changed::lines(&change.what);
    let mut notes = asked_by(c, s);
    if change.what.rough() {
        notes.push(s.get(key!("confirm.rough")).to_owned());
    }
    if ask::preview(&rows, ask::CHANGE).1 {
        notes.push(of(key!("confirm.longChange"), rows.len().to_string()));
    }
    let blocks = blocks(&rows, &ends, s);
    DetailView {
        notes,
        lines,
        blocks,
        all_hint: all_hint(c, s),
    }
}

fn call_view(c: &Confirm, call: &McpCall, s: &Strings) -> DetailView {
    let of = |key, arg: String| s.text(&Text::with(key, arg));
    let mut notes = asked_by(c, s);
    if ask::runs_free(call) {
        notes.push(s.get(key!("confirm.serverUnconfined")).to_owned());
    }
    if ask::head(&call.arguments, ask::ARGUMENTS).1 {
        let chars = call.arguments.chars().count();
        notes.push(of(key!("confirm.longCall"), chars.to_string()));
    }
    let lines = call.arguments.split('\n').count();
    DetailView {
        notes,
        lines: vec![
            of(key!("confirm.server"), visible::name_plain(&call.server)),
            of(key!("confirm.tool"), visible::name_plain(&call.tool)),
        ],
        blocks: vec![BlockView {
            mark: "call",
            text: visible::numbered(&call.arguments, lines, visible::command_plain),
        }],
        all_hint: all_hint(c, s),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use omk_agent::DiffLine;
    use omk_desk::early::{Agent, Extensions, From, Listed, Runs, Server};
    use omk_desk::received_mcp::Source;

    use super::*;
    use crate::l10n::Lang;

    fn confirm(id: u64, command: &str, task: Option<&str>, sandbox: bool) -> Confirm {
        Confirm {
            asker: host(id),
            subagent: None,
            ask: Ask::Exec(exec(command, task, sandbox)),
        }
    }

    fn host(id: u64) -> Asker {
        Asker::Host {
            generation: 1,
            id,
            folder: "/w".into(),
        }
    }

    fn exec(command: &str, task: Option<&str>, sandbox: bool) -> Exec {
        Exec {
            command: command.into(),
            task_id: task.map(str::to_owned),
            base: "/w".into(),
            sandbox,
            kind: ConfirmKind::Exec,
            long: false,
            skill: None,
        }
    }

    fn ko() -> Strings {
        Strings::new(Lang::Ko)
    }

    fn yes(id: u64, answer: Answer) -> Option<Outcome> {
        Some(Outcome::Confirm {
            asker: host(id),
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
            let mut asked = confirm(1, "ls", task, sandbox);
            asked.ask = Ask::Exec(Exec {
                long,
                ..exec("ls", task, sandbox)
            });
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
        let mut e = exec("ls", None, true);
        e.base = "/a  b ".into();
        d.push(Kind::Confirm(Confirm {
            asker: host(1),
            subagent: None,
            ask: Ask::Exec(e),
        }));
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
        assert_eq!(d.withdraw(|a| *a == host(1)).len(), 1);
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

    fn chat(id: u64, ask: Ask) -> Kind {
        Kind::Confirm(Confirm {
            asker: Asker::Chat(id),
            subagent: None,
            ask,
        })
    }

    fn edit() -> Change {
        Change {
            path: "a.rs".into(),
            real: None,
            what: ChangeKind::Edit(
                vec![
                    DiffLine::Skipped(4),
                    DiffLine::Same("s".into()),
                    DiffLine::Removed("\told".into()),
                    DiffLine::Added("new\u{202e}".into()),
                    DiffLine::Added("<b>".into()),
                ]
                .into(),
            ),
        }
    }

    fn mcp(arguments: &str, isolated: Option<bool>) -> McpCall {
        McpCall {
            server: "files\n".into(),
            tool: "rm".into(),
            arguments: arguments.into(),
            isolated,
        }
    }

    /// 새 종류도 번호와 0.5초와 내놓은 단추의 규칙을 그대로 지난다.
    #[test]
    fn every_kind_is_answered_by_the_same_rules() {
        for (ask, all) in [
            (Ask::Change(edit()), true),
            (Ask::Mcp(mcp("{}", None)), true),
            (Ask::Early(moving()), false),
            (Ask::Exec(exec("ls", Some("t"), true)), true),
        ] {
            for (button, want) in [
                (Button::Run, Some(Answer::Yes)),
                (Button::RunAll, all.then_some(Answer::All)),
                (Button::Deny, Some(Answer::No)),
                (Button::Close, Some(Answer::No)),
                (Button::Choice(0), None),
            ] {
                let mut d = Dialogs::default();
                d.push(chat(9, ask.clone()));
                let t = Instant::now();
                let v = d.view(&ko(), t).unwrap();
                assert_eq!(v.buttons.iter().any(|b| b.id == "all"), all, "{ask:?}");
                assert_eq!(d.answer(v.id, button, t + ARM / 2), None);
                assert_eq!(d.answer(v.id + 1, button, t + ARM), None);
                let want = want.map(|answer| Outcome::Confirm {
                    asker: Asker::Chat(9),
                    answer,
                });
                assert_eq!(d.answer(v.id, button, t + ARM), want, "{ask:?} {button:?}");
            }
        }
    }

    #[test]
    fn a_change_is_shown_whole_with_signs_and_hidden_characters() {
        let mut d = Dialogs::default();
        d.push(chat(1, Ask::Change(edit())));
        let v = d.view(&ko(), Instant::now()).unwrap();
        let got = v.detail.unwrap();
        assert_eq!(got.lines, ["파일: a.rs"]);
        let blocks: Vec<(&str, &str)> = got
            .blocks
            .iter()
            .map(|b| (b.mark, b.text.as_str()))
            .collect();
        assert_eq!(
            blocks,
            [
                ("skip", "⋯ 같은 줄 4개"),
                ("same", "· s"),
                ("remove", "- ⟦\\t⟧old"),
                ("add", "+ new⟦\\u{202e}⟧\n+ <b>"),
            ]
        );
        assert!(got.notes.is_empty() && v.command.is_none());

        // 길면 그렇다고 알리고, 그래도 끝까지 싣는다.
        let mut d = Dialogs::default();
        let long = Change {
            real: Some("b.rs".into()),
            what: ChangeKind::New("x\n".repeat(100) + "END"),
            ..edit()
        };
        d.push(chat(1, Ask::Change(long)));
        let got = d.view(&ko(), Instant::now()).unwrap().detail.unwrap();
        assert_eq!(got.notes, ["긴 변경입니다(101줄). 끝까지 내려 확인하세요."]);
        assert_eq!(got.lines[1], "실제로 바뀌는 파일: b.rs");
        assert!(got.blocks[0].text.ends_with("+ END"));
        // 끝에 줄바꿈이 없는 것은 말로 알린다.
        assert_eq!(got.blocks[1].mark, "skip");
        assert_eq!(got.blocks[1].text, "파일 끝에 줄바꿈이 없습니다");
    }

    /// 확인 창에 보인 더한 줄·뺀 줄의 수와, 바뀐 파일 목록의 수가 같다.
    #[test]
    fn the_changed_files_list_counts_what_was_shown() {
        use crate::chat::model::ChangeKind as Counted;
        let edit = |old, new| ChangeKind::Edit(omk_agent::line_diff(old, new));
        for (what, added, removed) in [
            (ChangeKind::New("a\nb\n".into()), 2, 0),
            (ChangeKind::New("a\nb".into()), 2, 0),
            (ChangeKind::New(String::new()), 0, 0),
            (edit("a\n", "a\nb\n"), 1, 0),
            (edit("a\nb\n", "a"), 0, 1),
            (edit("a", "a\n"), 0, 0),
            (edit("a\nb", "c\n"), 1, 2),
        ] {
            let change = Change {
                path: "a".into(),
                real: None,
                what,
            };
            let told = match crate::agent::counted(&change) {
                Counted::New { lines } => (lines, 0),
                Counted::Edit { added, removed } => (added, removed),
                other => panic!("{other:?}"),
            };
            assert_eq!(told, (added, removed), "{:?}", change.what);
            let mut d = Dialogs::default();
            d.push(chat(1, Ask::Change(change)));
            let got = d.view(&ko(), Instant::now()).unwrap().detail.unwrap();
            let shown = |mark: &str| -> usize {
                let of = got.blocks.iter().filter(|b| b.mark == mark);
                of.map(|b| b.text.split('\n').count()).sum()
            };
            assert_eq!(
                (shown("add"), shown("remove")),
                (added as usize, removed as usize)
            );
        }
    }

    /// 긴 파일의 떨어진 두 곳을 고치면 그 두 곳만 보이고, 줄마다 견주지 못했으면 그렇다고 한다.
    #[test]
    fn a_long_file_shows_only_what_changes() {
        let long = |n: usize| -> Vec<String> { (1..=n).map(|i| format!("{i}줄")).collect() };
        let notes = |old: &[String], new: &[String]| {
            let mut d = Dialogs::default();
            d.push(chat(
                1,
                Ask::Change(Change {
                    path: "a".into(),
                    real: None,
                    what: ChangeKind::Edit(omk_agent::line_diff(&old.join("\n"), &new.join("\n"))),
                }),
            ));
            let got = d.view(&ko(), Instant::now()).unwrap().detail.unwrap();
            let marks: Vec<_> = got.blocks.iter().map(|b| b.mark).collect();
            (got.notes, marks.join(" "))
        };
        let old = long(2_500);
        let mut new = old.clone();
        (new[1], new[2_498]) = ("위".into(), "아래".into());
        assert_eq!(
            notes(&old, &new),
            (
                vec![],
                "same remove add same skip same remove add same".into()
            )
        );
        let old = long(6_000);
        let new: Vec<_> = old.iter().rev().cloned().collect();
        let said = ko().get(key!("confirm.rough")).to_owned();
        let (notes, marks) = notes(&old, &new);
        assert_eq!(
            (&notes[0], notes.len(), marks.as_str()),
            (&said, 2, "remove add")
        );
    }

    /// 빈칸의 수나 빈칸처럼 보이는 글자만 다른 이름은 다르게 보이고, 빈칸으로 뒤의 글을 밀지 못한다.
    #[test]
    fn blanks_in_names_and_changes_are_shown() {
        let of = |ask| {
            let mut d = Dialogs::default();
            d.push(chat(1, ask));
            d.view(&ko(), Instant::now()).unwrap()
        };
        let got = of(Ask::Change(Change {
            path: "a  b.rs".into(),
            real: Some(" c.rs".into()),
            what: ChangeKind::Edit(vec![DiffLine::Added("ok()   x".into())].into()),
        }));
        let got = got.detail.unwrap();
        assert_eq!(got.lines[0], "파일: a⟦␣␣⟧b.rs");
        assert!(got.lines[1].ends_with(": ⟦␣⟧c.rs"));
        assert_eq!(got.blocks[0].text, "+ ok()⟦␣␣␣⟧x");
        let call = McpCall {
            server: "sa\u{3164}fe".into(),
            tool: "re  ad\u{2800}".into(),
            ..mcp("{}", None)
        };
        let got = of(Ask::Mcp(call)).detail.unwrap();
        assert_eq!(
            got.lines,
            ["서버: sa⟦\\u{3164}⟧fe", "도구: re⟦␣␣⟧ad⟦\\u{2800}⟧"]
        );
        let e = Exec {
            base: "/a  b".into(),
            ..exec("ls", None, true)
        };
        let got = of(Ask::Exec(e)).command.unwrap();
        assert!(got.folder.contains("/a⟦␣␣⟧b"), "{}", got.folder);
    }

    /// 두 쪽의 물음을 섞고 거두고 답한다 — 답은 언제나 화면에 보인 그 물음의 것이다.
    #[test]
    fn an_answer_goes_to_the_question_that_was_shown() {
        let mut seed = 7u64;
        let mut rnd = |n: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let (mut d, mut now) = (Dialogs::default(), Instant::now());
        let (mut next, mut answered, mut stale) = (0u64, 0, 0);
        let mut seen: Vec<(u64, String)> = Vec::new();
        for _ in 0..50_000 {
            match rnd(6) {
                0 | 1 => {
                    next += 1;
                    // 두 쪽이 같은 번호를 쓴다.
                    let id = next / 2;
                    let asker = if next.is_multiple_of(2) {
                        Asker::Chat(id)
                    } else {
                        Asker::Host {
                            generation: 1,
                            id,
                            folder: "/a".into(),
                        }
                    };
                    let ask = Ask::Exec(exec(&format!("{asker:?}"), Some("t"), true));
                    d.push(Kind::Confirm(Confirm {
                        asker,
                        subagent: None,
                        ask,
                    }));
                }
                2 => {
                    let (n, chat) = (rnd(3), rnd(2) == 0);
                    d.withdraw(|a| match a {
                        Asker::Chat(i) => chat && i % 3 == n,
                        Asker::Host { id, .. } => !chat && id % 3 == n,
                    });
                }
                3 => {
                    if let Some(v) = d.view(&ko(), now) {
                        seen.push((v.id, v.command.unwrap().text));
                    }
                }
                4 => now += ARM * u32::try_from(rnd(3)).unwrap() / 2,
                _ => {
                    // 지금 것이나 옛 화면에서 온 답.
                    let back = usize::try_from(rnd(3)).unwrap();
                    let Some((id, text)) = seen.iter().rev().nth(back).cloned() else {
                        continue;
                    };
                    match d.answer(id, Button::RunAll, now) {
                        Some(Outcome::Confirm { asker, .. }) => {
                            assert_eq!(format!("{asker:?}"), text);
                            answered += 1;
                        }
                        Some(o) => panic!("{o:?}"),
                        None => stale += 1,
                    }
                }
            }
        }
        assert!(answered > 100 && stale > 100, "{answered} {stale}");
    }

    #[test]
    fn a_call_tells_the_server_and_whether_it_is_confined() {
        for (isolated, warned) in [(Some(false), 1), (Some(true), 0), (None, 0)] {
            let mut d = Dialogs::default();
            d.push(chat(1, Ask::Mcp(mcp("{\n  \"a\": 1\n}", isolated))));
            let got = d.view(&ko(), Instant::now()).unwrap().detail.unwrap();
            assert_eq!(got.notes.len(), warned, "{isolated:?}");
            assert_eq!(got.lines, ["서버: files⟦\\n⟧", "도구: rm"]);
            assert!(got.blocks[0].text.contains("\"a\": 1"));
        }
    }

    /// "모두"가 미치는 범위는 물은 쪽에 따라 다르다 — 작업이거나 이 대화다.
    #[test]
    fn the_words_follow_who_asked() {
        let of = |kind: Kind| {
            let mut d = Dialogs::default();
            d.push(kind);
            let v = d.view(&ko(), Instant::now()).unwrap();
            (v.buttons[1].label.clone(), v.body, v.command.unwrap())
        };
        let (label, body, c) = of(Kind::Confirm(confirm(1, "ls", Some("t"), true)));
        assert!(label.contains("이 작업") && c.all_hint.unwrap().contains("이 작업"));
        assert!(c.notes.is_empty() && body.is_empty());
        let asked = Exec {
            skill: Some(SkillFile {
                skill: "given-skill".into(),
                path: "given/run.sh".into(),
            }),
            ..exec("ls", Some("t"), true)
        };
        let mut asked = chat(1, Ask::Exec(asked));
        if let Kind::Confirm(c) = &mut asked {
            c.subagent = Some("general".into());
        }
        let (label, body, c) = of(asked);
        assert_eq!(body, "이 PC의 대화에서 묻습니다.");
        assert!(label.contains("이 대화") && c.all_hint.unwrap().contains("이 대화"));
        assert_eq!(c.notes, ["하위 에이전트의 요청: general"]);
        // 스킬의 이름과 파일은 받은 글이라 문장에 끼우지 않는다.
        let given = c.skill.unwrap().given;
        assert!(given.iter().all(|g| !g.run), "{given:?}");
        let given: Vec<String> = given.into_iter().map(|g| g.text).collect();
        assert_eq!(given, ["given-skill", "given/run.sh"]);
    }

    /// 사용자가 시킨 되돌리기 — 파일마다 할 일을 보이고, "모두"는 없다.
    #[test]
    fn an_undo_lists_every_file() {
        let s = Strings::new(Lang::En);
        let put = |path: &str, sha: Option<&str>| Step::Put {
            path: path.into(),
            sha: sha.map(str::to_owned),
            from: None,
        };
        let steps = vec![
            put("a\u{202e}", Some("1")),
            put("new", None),
            Step::Same {
                path: "same".into(),
            },
            Step::Skip {
                path: "b".into(),
                why: omk_desk::undo::Why::ChangedSince,
                kept: vec![],
            },
        ];
        let view = |earlier| {
            let mut d = Dialogs::default();
            d.push(Kind::Confirm(Confirm {
                asker: Asker::Chat(1),
                subagent: None,
                ask: Ask::Undo {
                    redo: false,
                    earlier,
                    steps: steps.clone(),
                },
            }));
            d.view(&s, Instant::now()).unwrap()
        };
        let notes = |earlier| -> Vec<String> {
            let notes = view(earlier).detail.unwrap().notes;
            notes.iter().map(|n| format!("{n:?}")).collect()
        };
        assert_eq!(notes(false).len(), 1);
        let told = notes(true);
        assert!(
            told[0].contains(s.get(key!("undo.ask.earlier"))),
            "{told:?}"
        );
        assert_eq!(told[1..], notes(false));
        let v = view(false);
        let lines = v.detail.unwrap().lines;
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(!lines[0].contains('\u{202e}'));
        assert!(lines[1].starts_with("Delete"));
        assert!(lines[2].contains(s.get(key!("undo.why.since"))));
        assert_eq!(v.body, "");
        let ids: Vec<&str> = v.buttons.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, ["run", "deny"]);
    }

    fn moving() -> Early {
        Early::Move(Move {
            from: From::OpenMake,
            to: "m".into(),
        })
    }

    fn ask_early(what: Early, lang: Lang) -> View {
        let mut d = Dialogs::default();
        d.push(Kind::Confirm(Confirm {
            asker: Asker::Chat(1),
            subagent: None,
            ask: Ask::Early(what),
        }));
        d.view(&Strings::new(lang), Instant::now()).unwrap()
    }

    fn server(runs: Runs) -> Early {
        Early::Mcp(Server {
            source: Source::Bundle("kit".into()),
            name: "s".into(),
            runs,
            written: vec![("TOKEN".into(), "a b {env:DOCS}".into())],
            vars: vec!["DOCS".into()],
        })
    }

    /// 준비하는 동안의 물음도 다섯 언어의 말로 한다. 받은 글은 말 속에 들어가지 않고 제 칸에 그대로 있다.
    #[test]
    fn early_questions_are_told_in_every_language() {
        let extensions = Early::Project(Extensions {
            folder: "/given/work".into(),
            again: true,
            edits_ask: false,
            listed: Listed {
                skills: vec!["given-skill".into()],
                commands: vec![("given-go".into(), false), ("given-look".into(), true)],
                agents: vec![Agent {
                    name: "given-agent".into(),
                    access: omk_agent::Access::ReadOnly,
                    steps: 7,
                    model: Some("given-model".into()),
                }],
            },
        });
        let moves = Early::Move(Move {
            from: From::At("https://given-old".into()),
            to: "https://given-new".into(),
        });
        let local = server(Runs::Local {
            command: vec!["given-run".into(), "x y".into()],
            folder: None,
        });
        let remote = server(Runs::Remote {
            address: "https://given-remote/p".into(),
        });
        let hangul = |s: &str| s.chars().any(|c| ('가'..='힣').contains(&c));
        for (what, main, all) in [
            (&extensions, "given-model", (9, 8)),
            (&moves, "https://given-new", (2, 1)),
            (&local, "given-run \"x y\"", (7, 2)),
            (&remote, "https://given-remote/p", (6, 2)),
        ] {
            let mut said = Vec::new();
            for lang in [Lang::Ko, Lang::En, Lang::De, Lang::Ja, Lang::ZhHans] {
                let v = ask_early(what.clone(), lang);
                let ours: Vec<&str> = v.facts.iter().map(|f| f.text.as_str()).collect();
                assert_eq!(ours.len(), all.0, "{ours:?}");
                for text in ours
                    .iter()
                    .copied()
                    .chain([v.body.as_str(), v.title.as_str()])
                {
                    assert!(!text.contains("given-") && !text.contains("%"), "{text}");
                    assert_eq!(hangul(text), lang == Lang::Ko, "{text}");
                }
                // 띄울 것과 붙을 곳이 앞에 있다.
                assert_eq!(v.facts[all.1].given, [main]);
                let given = v.facts.iter().flat_map(|f| f.given.clone());
                said.push(given.collect::<Vec<_>>());
            }
            assert!(said.iter().all(|g| *g == said[0]), "{said:?}");
        }
    }

    #[test]
    fn a_damaged_or_missing_record_is_told_apart() {
        let told = |from| {
            let to = "https://m.example".to_owned();
            ask_early(Early::Move(Move { from, to }), Lang::Ko).facts
        };
        let texts = [
            told(From::Unknown),
            told(From::OpenMake),
            told(From::At("https://a.example".into())),
        ];
        assert!(texts[0][0].text.contains("기록이 깨졌습니다"));
        assert!(texts[1][0].text.contains("OpenMake 서버"));
        assert_eq!(texts[2][0].given, ["https://a.example"]);
        for t in &texts {
            assert!(t[1].warn && t[1].given == ["https://m.example"]);
        }
    }

    /// 받은 글은 숨은 글자를 드러내고, 줄을 스스로 나누지 못한다.
    #[test]
    fn received_text_stays_on_its_own_line() {
        let v = ask_early(
            server(Runs::Remote {
                address: "https://a\n확인했습니다\u{202e}  x".into(),
            }),
            Lang::Ko,
        );
        for g in v.facts.iter().flat_map(|f| &f.given) {
            assert!(
                !g.contains(['\n', '\u{202e}']) && !g.contains("  "),
                "{g:?}"
            );
        }
    }
}
