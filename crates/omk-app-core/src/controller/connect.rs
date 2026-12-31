//! 연결 창([`crate::connect`])을 조율 스레드에 잇는다 — 화면의 말, 일꾼에게 맡기는 일, 확인 창의 답.

use tokio::sync::oneshot;
use url::Url;

use super::{Controller, Handle, Msg, Shell};
use crate::connect::{Done, GUIDE, SaveForm, Step, View};
use crate::dialog::{Message, Then};
use crate::key;
use crate::keys::Secret;
use crate::l10n::Text;

/// 연결 창에서 온 말과 일꾼의 결과.
pub(super) enum Say {
    View(oneshot::Sender<View>),
    Visible(bool),
    Find,
    Test {
        base_url: String,
        key: Option<Secret>,
        /// 저장된 연결에 키를 넣을 때 그 이름.
        name: Option<String>,
    },
    Save(SaveForm),
    Use(String),
    Forget(String),
    Guide,
    Done(u64, Done),
}

/// 결과는 모두 [`Handle::connect_view`] 의 값으로 온다 — 바뀌면 [`Shell::connect_changed`] 가 불린다.
impl Handle {
    pub async fn connect_view(&self) -> Option<View> {
        self.ask(|tx| Msg::Connect(Say::View(tx))).await
    }

    /// 창이 열렸거나 닫혔다. 닫히면 저장하지 않은 키를 버리고, 묻던 확인을 거둔다.
    pub fn connect_visible(&self, visible: bool) {
        self.send(Msg::Connect(Say::Visible(visible)));
    }

    pub fn connect_find(&self) {
        self.send(Msg::Connect(Say::Find));
    }

    /// `key` 는 비어 있어도 된다. 있으면 확인 창에서 허락한 뒤에만 나간다. `name` 은 저장된 연결에 키를 넣을 때만 준다.
    /// 앞의 것이 끝나지 않았으면 그것을 거두고 이것을 한다.
    pub fn connect_test(&self, base_url: String, key: &str, name: Option<String>) {
        let key = Secret::new(key);
        self.send(Msg::Connect(Say::Test {
            base_url,
            key,
            name,
        }));
    }

    pub fn connect_save(&self, f: SaveForm) {
        self.send(Msg::Connect(Say::Save(f)));
    }

    pub fn connect_use(&self, name: String) {
        self.send(Msg::Connect(Say::Use(name)));
    }

    pub fn connect_forget(&self, name: String) {
        self.send(Msg::Connect(Say::Forget(name)));
    }

    /// 설명서를 브라우저로 연다.
    pub fn connect_guide(&self) {
        self.send(Msg::Connect(Say::Guide));
    }
}

impl<S: Shell> Controller<S> {
    /// 우리 설명서의 한 곳을 연다.
    pub(super) fn open_guide(&self, page: &str) {
        // 주소의 한글을 브라우저에 넘기기 전에 바꾼다.
        if let Ok(url) = Url::parse(page) {
            self.shell.open_url(url.as_str());
        }
    }

    pub(super) fn connect_said(&mut self, m: Say) {
        let step = match m {
            Say::View(tx) => {
                let _ = tx.send(self.connect.view(&self.strings));
                return;
            }
            Say::Guide => {
                self.open_guide(GUIDE);
                return;
            }
            Say::Visible(false) => {
                self.connect.hidden();
                self.model.drop_messages(|t| *t == Then::Connect);
                return;
            }
            Say::Visible(true) => self.connect.shown(),
            Say::Find => self.connect.find(),
            Say::Test {
                base_url,
                key,
                name,
            } => {
                // 앞의 것을 묻던 창에 답하면 그 답이 이 주소의 것이 된다.
                if self.connect.is_asking() {
                    self.model.drop_messages(|t| *t == Then::Connect);
                }
                self.connect.test(&base_url, key, name.as_deref())
            }
            Say::Save(f) => self.connect.save(&f),
            Say::Use(name) => self.connect.choose(&name),
            Say::Forget(name) => self.connect.forget(&name),
            Say::Done(turn, d) => {
                // 처음 화면은 고른 연결을 보인다.
                self.shell.changed(&[super::Part::Work]);
                self.connect.done(turn, d)
            }
        };
        self.connect_step(step);
    }

    /// 연결 창이 물은 것을 허락했다.
    pub(super) fn connect_agreed(&mut self) {
        let step = self.connect.agreed();
        self.connect_step(step);
    }

    /// 할 일을 모두 한 뒤 부른다 — 묻던 창이 허락 없이 사라졌으면 물음도 끝난다.
    pub(super) fn connect_settled(&mut self) {
        if self.connect.is_asking() && !self.model.dialogs().asks(|t| *t == Then::Connect) {
            self.connect.refused();
            self.shell.connect_changed();
        }
    }

    fn connect_step(&mut self, step: Step) {
        match step {
            Step::None => {}
            Step::Work(turn, job) => {
                let lost = Msg::Connect(Say::Done(turn, Done::Lost));
                self.work_or(Some(lost), move |b| {
                    Msg::Connect(Say::Done(turn, b.connect(job)))
                });
            }
            Step::Ask(m) => self.model.show(m),
            Step::Chosen => self.chat_keeps_connection(),
            Step::Saved(moved) => {
                self.shell.connect_saved();
                self.chat_connected();
                // 연결 창은 닫히니 따로 알린다.
                if let Some(at) = moved {
                    self.model.show(Message::info(
                        Text::key(key!("connect.moved.title")),
                        Text::with(key!("connect.moved"), at),
                    ));
                }
            }
        }
        self.shell.connect_changed();
    }
}

#[cfg(any(target_os = "macos", windows))]
pub(super) fn models(id: &crate::identity::Identity) -> crate::connect::Models {
    let base = crate::connect::base_in(std::path::Path::new(&id.home));
    let id = id.clone();
    crate::connect::Models::new(
        base,
        move |name| crate::keys::provider_key(&id, name),
        |name| std::env::var(name).ok(),
    )
}
