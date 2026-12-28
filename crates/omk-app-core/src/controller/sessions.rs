//! 지난 대화의 목록([`crate::sessions`])을 조율 스레드에 잇는다 — 화면의 말, 일꾼에게 맡기는 일, 확인 창의 답.

use omk_bridge_host::visible;
use omk_desk::desk::Start;
use tokio::sync::oneshot;

use super::{Controller, Handle, Msg, Ready, Shell};
use crate::chat::model::State;
use crate::dialog::{Message, Then};
use crate::key;
use crate::l10n::Text;
use crate::sessions::{Done, Job, Opened, Step, View};

/// 대화 창의 판에서 온 말과 일꾼의 결과.
pub(super) enum Say {
    View(oneshot::Sender<View>),
    Find(String),
    More,
    Open(String),
    Done(u64, Box<Done>),
}

/// 결과는 모두 [`Handle::sessions_view`] 의 값으로 온다 — 바뀌면 [`Shell::chat_changed`] 가 불린다.
impl Handle {
    pub async fn sessions_view(&self) -> Option<View> {
        self.ask(|tx| Msg::Sessions(Say::View(tx))).await
    }

    /// 처음부터 다시 읽는다. 빈 말이면 모두다.
    pub fn sessions_find(&self, text: String) {
        self.send(Msg::Sessions(Say::Find(text)));
    }

    pub fn sessions_more(&self) {
        self.send(Msg::Sessions(Say::More));
    }

    /// 이어 연다. 앞의 대화가 다른 곳으로 가게 되면 확인 창에서 먼저 묻는다.
    pub fn sessions_open(&self, id: String) {
        self.send(Msg::Sessions(Say::Open(id)));
    }
}

impl<S: Shell> Controller<S> {
    pub(super) fn sessions_said(&mut self, m: Say) {
        let step = match m {
            Say::View(tx) => {
                let folder = visible::line(&self.backend.short(self.chat.folder()));
                let _ = tx.send(self.sessions.view(&folder, self.chat.session()));
                return;
            }
            // 고른 폴더가 없으면 볼 것도 없다.
            Say::Find(_) if self.chat.folder().is_empty() => return,
            Say::Find(text) => self.sessions.find(&text),
            Say::More => self.sessions.more(),
            Say::Open(id) => {
                self.sessions_unask();
                if self.cannot_open() || self.chat.session() == Some(&id) {
                    self.sessions
                        .cannot_open(self.strings.get(key!("chat.notNow")));
                    Step::None
                } else {
                    self.sessions.open(&id)
                }
            }
            Say::Done(turn, d) => self.sessions.done(turn, *d),
        };
        self.sessions_step(step);
    }

    /// 확인 창에서 이어 가도 된다고 했다.
    pub(super) fn sessions_agreed(&mut self) {
        let step = self.sessions.agreed();
        self.sessions_step(step);
    }

    /// 할 일을 모두 한 뒤 부른다 — 묻던 창이 허락 없이 사라졌으면 여는 것도 그만둔다.
    pub(super) fn sessions_settled(&mut self) {
        let shown = |t: &Then| matches!(t, Then::Session(_));
        if self.sessions.is_asking() && !self.model.dialogs().asks(shown) {
            self.sessions.refused();
            self.shell.chat_changed();
        }
    }

    /// 고른 폴더가 바뀌었다 — 앞 폴더의 목록은 버린다.
    pub(super) fn sessions_moved(&mut self) {
        self.sessions_unask();
        if self.sessions.is_listed() {
            let step = self.sessions.moved();
            self.sessions_step(step);
        }
    }

    /// 앞의 것을 묻던 창에 답하면 그 답이 다른 대화의 것이 된다.
    fn sessions_unask(&mut self) {
        self.sessions.refused();
        self.model.drop_messages(|t| matches!(t, Then::Session(_)));
    }

    fn cannot_open(&self) -> bool {
        self.chat.is_busy() || self.model.is_stopping()
    }

    fn sessions_step(&mut self, step: Step) {
        match step {
            Step::None => {}
            Step::Work(turn, job) => {
                let (why, lost): (_, fn(String) -> Done) = match &job {
                    Job::Look(_) => (key!("chat.past.openFailed"), |e| Done::Looked(Err(e))),
                    _ => (key!("chat.past.failed"), |e| Done::Page(Err(e))),
                };
                let lost = lost(self.strings.get(why).to_owned());
                let folder = self.chat.folder().to_owned();
                let served = self.model.saved_folders().to_vec();
                let hide = self.chat_hide();
                self.work_or(
                    Some(Msg::Sessions(Say::Done(turn, Box::new(lost)))),
                    move |b| {
                        Msg::Sessions(Say::Done(
                            turn,
                            Box::new(b.sessions(&folder, &served, hide, job)),
                        ))
                    },
                );
            }
            Step::Ask(to) => self.model.show(Message {
                title: Text::key(key!("confirm.titleMove")),
                body: Text::Raw(String::new()),
                buttons: vec![
                    Text::key(key!("confirm.go")),
                    Text::key(key!("confirm.deny")),
                ],
                then: Then::Session(to),
            }),
            // 보거나 묻는 사이에 질문을 보냈다.
            Step::Open(_) if self.cannot_open() => {
                self.sessions
                    .cannot_open(self.strings.get(key!("chat.notNow")));
            }
            Step::Open(Opened { id, ready, agreed }) => {
                if matches!(ready, Ready::Go { .. }) {
                    self.sessions.opened();
                }
                let folder = self.chat.folder().to_owned();
                self.chat_ready(folder, ready, Start::Id(id), agreed);
            }
        }
        self.shell.chat_changed();
    }
}

impl super::chat::Chat {
    pub(super) fn folder(&self) -> &str {
        &self.folder
    }

    /// 이 창에 열려 있는 대화.
    pub(super) fn session(&self) -> Option<&str> {
        (self.model.state() != State::None).then(|| self.model.session())?
    }
}
