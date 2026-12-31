//! 지난 대화의 목록([`crate::sessions`])을 조율 스레드에 잇는다 — 화면의 말, 일꾼에게 맡기는 일, 확인 창의 답.

use omk_bridge_host::visible;
use omk_desk::desk::Start;
use tokio::sync::oneshot;

use super::chat::By;
use super::{Controller, Handle, Msg, Ready, Shell};
use crate::chat::model::STORED;
use crate::chat::model::State;
use crate::dialog::{Message, Then};
use crate::key;
use crate::l10n::{Text, Told};
use crate::look::Look;
use crate::sessions::{Done, Doomed, Got, Job, Opened, Part, Shown, Step, View};

/// 대화 창의 판에서 온 말과 일꾼의 결과.
pub(super) enum Say {
    View(oneshot::Sender<View>),
    Find(String, bool),
    More,
    Open(String),
    Read(String, Option<u64>, oneshot::Sender<Shown>),
    Shown(String, Box<Result<Shown, Told>>, oneshot::Sender<Shown>),
    /// 그 세션에서 하나를 펴 본다. 없으면 이 창에 열린 것에서다.
    Part(Option<String>, Part, oneshot::Sender<Found>),
    Got(Part, Box<Result<Got, Told>>, oneshot::Sender<Found>),
    Delete(String),
    DeleteAll,
    Done(u64, Box<Done>),
}

/// 결과는 모두 [`Handle::sessions_view`] 의 값으로 온다 — 바뀌면 [`Shell::changed`] 가 불린다.
/// 펴 볼 것이 어디에 있나.
pub(super) enum Found {
    /// 이 창에 열린 대화 — 읽는 손잡이와 그 조각의 호출 번호. 따로 물으면 그사이 열린 다른 대화의 것과 섞인다. 읽을 수 없으면 까닭(화면의 언어).
    Here(Result<(Look, Option<u64>), String>),
    /// 열지 않은 대화의 파일에서 읽은 것.
    Stored(Got),
}

impl Handle {
    pub async fn sessions_view(&self) -> Option<View> {
        self.ask(|tx| Msg::Sessions(Say::View(tx))).await
    }

    /// 처음부터 다시 읽는다. 빈 말이면 모두 보인다. `all` 이면 모든 폴더의 것이다.
    pub fn sessions_find(&self, text: String, all: bool) {
        self.send(Msg::Sessions(Say::Find(text, all)));
    }

    /// 열지 않고 읽는다 — 다른 대화가 도는 동안에도 답한다. `before` 는 가진 조각의 가장 작은 번호.
    pub async fn session_look(&self, id: String, before: Option<u64>) -> Option<Shown> {
        self.ask(|tx| Msg::Sessions(Say::Read(id, before, tx)))
            .await
    }

    pub fn sessions_more(&self) {
        self.send(Msg::Sessions(Say::More));
    }

    /// `session` 에서 하나를 펴 본다. 말하지 않았으면 이 창에 열린 대화다.
    pub(super) async fn session_part(&self, session: Option<String>, part: Part) -> Option<Found> {
        self.ask(|tx| Msg::Sessions(Say::Part(session, part, tx)))
            .await
    }

    /// 이어 연다. 다른 폴더의 것이면 그 폴더로 옮겨 간다. 앞의 대화가 다른 곳으로 가게 되면 확인 창에서 먼저 묻는다.
    pub fn sessions_open(&self, id: String) {
        self.send(Msg::Sessions(Say::Open(id)));
    }

    /// 목록의 하나를 그 대화의 폴더에서 지운다 — 확인 창에서 먼저 묻는다.
    pub fn sessions_delete(&self, id: String) {
        self.send(Msg::Sessions(Say::Delete(id)));
    }

    /// 고른 폴더의 것을 모두 지운다 — 세어서 묻고, 물을 때 센 것만 지운다.
    pub fn sessions_delete_all(&self) {
        self.send(Msg::Sessions(Say::DeleteAll));
    }
}

impl<S: Shell> Controller<S> {
    pub(super) fn sessions_said(&mut self, m: Say) {
        let step = match m {
            Say::View(tx) => {
                let folder = visible::line(&self.backend.short(self.chat.folder()));
                let _ = tx.send(
                    self.sessions
                        .view(&folder, self.chat.session(), &self.strings),
                );
                return;
            }
            // 고른 폴더가 없으면 볼 것도 없다.
            Say::Find(_, false) if self.chat.folder().is_empty() => return,
            Say::Find(text, all) => self.sessions.find(&text, all),
            Say::Read(id, before, tx) => return self.session_read(id, before, tx),
            Say::Part(id, part, tx) => return self.session_part(id, part, tx),
            Say::Got(part, r, tx) => {
                let got = r.unwrap_or_else(|why| Got::refused(&part, self.strings.line(&why).text));
                let _ = tx.send(Found::Stored(got));
                return;
            }
            Say::Shown(id, r, tx) => {
                let shown = r.unwrap_or_else(|why| Shown::refused(id, self.strings.line(&why)));
                let _ = tx.send(shown);
                return;
            }
            Say::More => self.sessions.more(),
            // 지우는 동안에는 화면도 막는다.
            Say::Open(_) | Say::Delete(_) | Say::DeleteAll if self.sessions.is_deleting() => return,
            Say::Open(id) => {
                self.sessions_unask();
                if self.cannot_open() || self.chat.session() == Some(&id) {
                    self.sessions.cannot(Text::key(key!("chat.notNow")));
                    Step::None
                } else {
                    self.sessions.open(&id)
                }
            }
            Say::Delete(id) if self.chat.session() == Some(&id) => {
                self.sessions.cannot(Text::key(key!("chat.past.nowWhy")));
                Step::None
            }
            Say::Delete(id) => {
                self.sessions_unask();
                self.sessions.delete(&id)
            }
            Say::DeleteAll if self.chat.folder().is_empty() => return,
            Say::DeleteAll => {
                self.sessions_unask();
                self.sessions.delete_all(self.chat.session())
            }
            Say::Done(turn, d) => {
                let step = self.sessions.done(turn, *d);
                self.sessions.here(self.chat.session());
                step
            }
        };
        self.sessions_step(step);
    }

    /// 이 창에 열려 있는 세션인가.
    fn is_here(&self, id: &str) -> bool {
        self.chat.model.is_talking() && self.chat.session() == Some(id)
    }

    fn session_part(&mut self, id: Option<String>, part: Part, tx: oneshot::Sender<Found>) {
        // 열기 전에 보던 화면이 그때의 번호로 물을 수 있다 — 그 번호는 파일의 것이다.
        let stored = matches!(part, Part::Tool(block) if block >= STORED);
        let Some(id) = id.filter(|id| stored || !self.is_here(id)) else {
            let call = match part {
                Part::Tool(block) => self.chat.model.call(block),
                _ => None,
            };
            let _ = tx.send(Found::Here(self.chat_reader().map(|look| (look, call))));
            return;
        };
        let folder = self.chat.folder().to_owned();
        let (hide, strings) = (self.chat_hide(), self.strings.clone());
        self.work(move |b| {
            let job = Job::Open(id, part.clone(), strings);
            let r = match b.sessions(&folder, &[], hide, job) {
                Done::Open(r) => r,
                _ => Err(Text::key(key!("chat.past.openFailed")).into()),
            };
            Msg::Sessions(Say::Got(part, Box::new(r), tx))
        });
    }

    fn session_read(&mut self, id: String, before: Option<u64>, tx: oneshot::Sender<Shown>) {
        // 이 창의 대화는 쥐고 있는 것이 가장 새 것이다. Windows 는 쓰는 중인 파일을 읽지도 못한다.
        if self.is_here(&id)
            && let Some(head) = self.chat.model.head()
        {
            let mut shown = Shown::live(id, head, &self.chat.model, before);
            self.explain(&mut shown.blocks);
            let _ = tx.send(shown);
            return;
        }
        let folder = self.chat.folder().to_owned();
        let hide = self.chat_hide();
        self.work(move |b| {
            let r = match b.sessions(&folder, &[], hide, Job::Read(id.clone(), before)) {
                Done::Read(r) => r,
                _ => Err(Text::key(key!("chat.past.openFailed")).into()),
            };
            Msg::Sessions(Say::Shown(id, Box::new(r), tx))
        });
    }

    /// 확인 창에서 이어 가도 된다고 했다.
    pub(super) fn sessions_agreed(&mut self) {
        let step = self.sessions.agreed();
        self.sessions_step(step);
    }

    /// 확인 창에서 지워도 된다고 했다. `d` 는 그 창이 물은 것이다.
    pub(super) fn sessions_delete_agreed(&mut self, d: Doomed) {
        let step = self.sessions.delete_agreed(d, self.chat.session());
        self.sessions_step(step);
    }

    /// 할 일을 모두 한 뒤 부른다 — 묻던 창이 허락 없이 사라졌으면 열거나 지우는 것도 그만둔다.
    pub(super) fn sessions_settled(&mut self) {
        let asks = self.model.dialogs();
        let gone = self.sessions.is_asking() && !asks.asks(|t| matches!(t, Then::Session(_)))
            || self.sessions.is_asking_delete() && !asks.asks(|t| matches!(t, Then::Delete(_)));
        if gone {
            self.sessions.refused();
            self.shell.changed(&[super::Part::Sessions]);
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
        self.model
            .drop_messages(|t| matches!(t, Then::Session(_) | Then::Delete(_)));
    }

    fn cannot_open(&self) -> bool {
        self.chat.is_busy() || self.model.is_stopping()
    }

    fn sessions_step(&mut self, step: Step) {
        match step {
            Step::None => {}
            Step::Work(turn, job) => {
                let (why, lost): (_, fn(Told) -> Done) = match &job {
                    Job::Look(_) => (key!("chat.past.openFailed"), |e| Done::Looked(Err(e))),
                    Job::Count(_) => (key!("chat.past.deleteFailed"), |e| Done::Counted(Err(e))),
                    Job::Delete(_) => (key!("chat.past.deleteFailed"), |e| Done::Deleted(Err(e))),
                    _ => (key!("chat.past.failed"), |e| Done::Page(Err(e))),
                };
                let lost = lost(Text::key(why).into());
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
            Step::AskDelete(d) => {
                let n = d.ids.len().to_string();
                let (title, yes) = match d.one {
                    Some(_) => (
                        Text::key(key!("chat.delete.one")),
                        Text::key(key!("chat.delete.go")),
                    ),
                    None => (
                        Text::with(key!("chat.delete.all"), n.clone()),
                        Text::with(key!("chat.delete.goAll"), n),
                    ),
                };
                self.model.show(Message {
                    title,
                    body: Text::Raw(String::new()),
                    buttons: vec![yes, Text::key(key!("chat.delete.cancel"))],
                    then: Then::Delete(d),
                });
            }
            // 보거나 묻는 사이에 질문을 보냈다.
            Step::Open(_) if self.cannot_open() => {
                self.sessions.cannot(Text::key(key!("chat.notNow")));
            }
            Step::Open(opened) => {
                let Opened {
                    id,
                    folder,
                    ready,
                    agreed,
                } = *opened;
                if matches!(ready, Ready::Go { .. }) {
                    self.sessions.opened();
                }
                self.chat_ready(By::Chat, folder, ready, Start::Id(id), agreed);
            }
        }
        self.shell.changed(&[super::Part::Sessions]);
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
