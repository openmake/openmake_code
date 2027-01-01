//! 이 PC 의 대화를 조율 스레드에 잇는다 — 화면의 말, 상태기계([`crate::chat::model`]), 엔진([`crate::agent`]), 확인 창의 답.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Component, Path};
use std::sync::Arc;
use std::time::Instant;

use omk_agent::Redactor;
use omk_api::host_of;
use omk_bridge_host::visible;
use omk_desk::called::split as called_split;
use omk_desk::commands::COMMANDS;
use omk_desk::context::realpath;
use omk_desk::desk::Start;
use omk_desk::early::Move;
use omk_desk::providers::{self, Provider};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::oneshot;

use super::sessions::Found;
use super::{Controller, Handle, Msg, Shell};
use crate::agent::{self, End, FindKey, Open, Talk, last_name, where_it_is};
use crate::chat::blocks;
use crate::chat::called::unknown;
use crate::chat::compare::{Changed, Diff};
use crate::chat::model::{
    Block, Finished, In, Model, Out, Over, SEND_MAX, Setup, State, Update, View,
};
use crate::chat::tools::ToolList;
use crate::chat::work::Work;
use crate::connect::{CLI_GUIDE, Key, KeyState};
use crate::dialog::{Answer, Hide, Message, Seat, hidden};
use crate::key;
use crate::keys::Secret;
use crate::l10n::{Line, Strings, Text};
use crate::look::{Look, Lost};
use crate::notice::{self, CHAT_ASKS, CHAT_END};
use crate::sessions::{Got, Part};

/// 다른 화면에 주는 대화. [`View`] 에서 하나씩 옮긴다 — `View` 에 새 칸이 생겨도 저절로 나가지 않는다.
/// 폴더의 경로, 모델, 호스트, 띄운 서버, 새 판, 부를 수 있는 이름은 싣지 않는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AwayView {
    pub seq: u64,
    /// 화면은 가진 조각 가운데 번호가 이것 이상인 것을 버리고 `blocks` 를 잇는다.
    pub from: u64,
    pub state: State,
    /// 폴더의 끝 이름.
    pub title: Option<String>,
    /// 대화 조각([`Block`])의 글을 가린 것. 답의 `open` 은 그 차례가 아직 돈다는 뜻이고, 그동안 글(`parts`)은 비어 있다.
    /// 정상으로 끝나지 않은 차례의 답에는 글 대신 `held` 가 있다 — `stopped`·`failed`·`cut`(길이 상한 따위로 끊김)·`unknown`(온전한지 모르거나 다 받지 못함).
    /// 다시 연 대화의 답은 모두 그렇다. 그 글은 PC 에서만 본다.
    /// 수는 모두 0 이상의 정수다. 명령의 종료 코드(`code`)가 음수면 그 칸이 없다.
    pub blocks: Value,
    /// 마지막 질문에서 바뀐 파일의 수.
    pub changed_files: usize,
    pub can_stop: bool,
}

impl AwayView {
    /// `view` 는 `model` 의 것. 무엇을 가려야 하는지 모르면 `None`.
    fn of(mut view: View, model: &Model, hide: Hide<'_>) -> Option<AwayView> {
        // 도는 차례의 답은 글 없이 자리만 준다 — 반쯤 온 비밀은 아직 비밀로 보이지 않는다.
        // 정상으로 끝난 차례의 답은 모두 이어 놓고 가린 뒤에 나눈다. 알림이 답을 끊기도 하고, 꾸밈과 색이 토막을 내기도 한다.
        let mut told = BTreeMap::new();
        for turn in model.told(view.from) {
            let (ids, texts): (Vec<u64>, Vec<&str>) = turn.into_iter().unzip();
            told.extend(ids.into_iter().zip(blocks::hide_across(&texts, hide)?));
        }
        let mut held = BTreeMap::new();
        for block in &mut view.blocks {
            match block {
                Block::Answer { id, open, parts } => {
                    let over = model.over(*id);
                    *open = over.is_none();
                    let text = told.get(id).map_or("", String::as_str);
                    *parts = blocks::split_hidden(text, hide)?;
                    held.extend(over.filter(|o| *o != Over::Done).map(|o| (*id, o)));
                }
                // 가린 뒤에 자른다. 책상의 줄은 자른 뒤라, 끝에 걸친 비밀의 앞부분이 남아 있을 수 있다.
                Block::Tool {
                    op,
                    shown,
                    whole,
                    code,
                    ..
                } => {
                    *shown = agent::away_line(*op, &hide(whole)?);
                    // 다른 화면으로 가는 수는 0 이상이다. Windows 에서 죽은 명령의 코드는 음수로 읽힌다 — 실패한 것은 `state` 로 안다.
                    *code = code.filter(|c| *c >= 0);
                }
                _ => {}
            }
        }
        let mut blocks = hidden(&serde_json::to_value(&view.blocks).ok()?, hide)?;
        for block in blocks.as_array_mut()? {
            let over = block["id"].as_u64().and_then(|id| held.get(&id));
            if let Some(over) = over {
                block["held"] = serde_json::to_value(over).ok()?;
            }
        }
        Some(AwayView {
            seq: view.seq,
            from: view.from,
            state: view.state,
            title: match view.head {
                Some(h) => Some(hide(&h.name)?),
                None => None,
            },
            blocks,
            changed_files: model.changed_files(),
            can_stop: match view.state {
                State::Opening | State::Running | State::Asking => true,
                State::None | State::Idle | State::Stopping => false,
            },
        })
    }
}

/// 대화 창에서 온 말과 엔진·일꾼의 말.
pub(super) enum Say {
    View(Option<String>, u64, oneshot::Sender<Option<View>>),
    /// 다른 화면은 세션의 이름을 꼭 댄다.
    AwayView(Seat, String, u64, oneshot::Sender<Option<AwayView>>),
    More(Option<String>, u64, oneshot::Sender<Option<Vec<Block>>>),
    /// 뒤의 글은 화면이 보고 있는 세션이다. 열린 세션과 다르면 하지 않는다. 없으면 가리지 않는다([`Say::Undo`]·[`Say::Stop`] 도 같다).
    Send(String, Option<String>, oneshot::Sender<Sent>),
    /// 열린 대화를 읽는 손잡이, 또는 없는 까닭(화면의 언어).
    Look(oneshot::Sender<Result<Look, String>>),
    Undo(bool, Option<String>, oneshot::Sender<Sent>),
    Stop(Option<String>),
    New,
    PickFolder,
    Folder(String),
    OpenConnect,
    Guide,
    Update,
    ShowDialog,
    Visible(bool),
    Focused(bool),
    Writing(bool),
    /// 앞의 수는 [`Chat::look`].
    Ready(u64, By, String, Ready),
    /// 앞의 수는 [`Chat::engine_no`].
    Engine(u64, agent::Msg),
}

/// 대화를 열려는 까닭 — 모자란 것이 있을 때 무엇을 보일지가 다르다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum By {
    /// 창을 열거나 연결을 저장했다. 모자란 것은 대화 창의 처음 화면이 보인다.
    Window,
    /// 폴더를 골랐다. 폴더가 없으면 다시 고르게 하고, 연결이 없으면 처음 화면을 보인다.
    Folder,
    /// 새 대화나 지난 대화를 골랐다. 모자란 것을 고르는 창을 바로 띄운다.
    Chat,
}

/// 질문을 받았는가.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Sent {
    pub accepted: bool,
    /// 받지 않은 까닭. 화면의 언어로 되어 있다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// 대화를 열 준비.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ready {
    /// 폴더가 없다.
    NoFolder,
    /// `.openmake`·`.git` 의 안이라 파일 도구가 듣지 않는다.
    Private,
    /// 고른 연결이 없다. 연결의 파일을 읽지 못한 것도 이것이다 — 까닭은 연결 창이 보인다.
    NoProvider,
    Go {
        provider: Provider,
        /// 홈 폴더 전체다.
        home: bool,
        /// 서버에도 이어 둔 폴더다.
        shared: bool,
    },
}

pub(super) struct Chat {
    pub(super) model: Model,
    engine: Option<Box<dyn Talk>>,
    /// 지금 엔진의 번호 — 끝낸 엔진의 늦은 말을 버린다.
    engine_no: u64,
    /// 마지막으로 시작한 준비 확인의 번호. 그 전 것의 답은 버린다.
    look: u64,
    /// 지난번 폴더. 비면 없다.
    pub(super) folder: String,
    /// 그 폴더가 없어졌다 — 고른 것으로 보이지 않는다.
    lost: bool,
    /// 엔진에 넘길 다음 대화와, 그 머리에 더할 줄.
    next: Option<(Open, Vec<Line>)>,
    lines: Vec<Line>,
    /// 답을 기다리는 물음.
    asks: BTreeSet<u64>,
    /// 물음이 있다고 알림을 냈다.
    noticed: bool,
    visible: bool,
    /// 이 앱의 창이 앞에 있다.
    focused: bool,
    /// 첫 실행 이전이 끝나기 전에 메뉴에서 골랐다.
    early: bool,
}

impl Chat {
    pub(super) fn new(folder: String) -> Chat {
        Chat {
            model: Model::new(),
            engine: None,
            engine_no: 0,
            look: 0,
            folder,
            lost: false,
            next: None,
            lines: Vec::new(),
            asks: BTreeSet::new(),
            noticed: false,
            visible: false,
            focused: false,
            early: false,
        }
    }

    /// 여는 중이거나 도는 중이다.
    pub(super) fn is_busy(&self) -> bool {
        !matches!(self.model.state(), State::None | State::Idle)
    }

    /// 열린 대화가 있다 — 쉬고 있어도 띄워 둔 서버가 있을 수 있다.
    pub(super) fn is_open(&self) -> bool {
        self.model.state() != State::None
    }

    /// 화면이 말한 세션이 지금 열린 것이 아니다. 화면이 말하지 않았으면 가리지 않는다.
    fn is_other(&self, session: Option<&str>) -> bool {
        session.is_some() && self.session() != session
    }

    /// 창을 보고 있지 않다 — 창이 닫혔거나 앱이 앞에 있지 않다.
    fn is_away(&self) -> bool {
        !self.visible || !self.focused
    }
}

/// 바뀐 것은 [`Shell::changed`] 로 알린다. 화면은 [`Handle::chat`] 으로 다시 읽는다.
impl Handle {
    /// 칸에 쓰던 글이 있는지만 받는다 — 글은 받지 않는다. 쓰는 중에는 묻는 창이 끼어들지 않는다.
    pub fn writing(&self, on: bool) {
        self.send(Msg::Chat(Say::Writing(on)));
    }

    /// `since` 는 앞서 받은 값의 `seq`. 처음이면 0. `session` 을 주면 그 세션이 열려 있을 때만 보낸다.
    pub async fn chat(&self, since: u64, session: Option<String>) -> Option<View> {
        self.ask(|tx| Msg::Chat(Say::View(session, since, tx)))
            .await
            .flatten()
    }

    /// 다른 화면이 보는 대화. 열린 세션의 이름이 아니거나, 준 적 없거나 떠난 자리면 `None`. `since` 는 [`Handle::chat`] 과 같다.
    /// 자리 값은 연결 계층이 쥔다 — 상대가 보낸 값으로 받지 않는다.
    pub async fn away_chat(&self, seat: Seat, session: String, since: u64) -> Option<AwayView> {
        self.ask(|tx| Msg::Chat(Say::AwayView(seat, session, since, tx)))
            .await
            .flatten()
    }

    /// 번호가 `before` 보다 작은 옛 조각. `session` 규칙은 [`Handle::chat`] 과 같다.
    pub async fn chat_more(&self, before: u64, session: Option<String>) -> Option<Vec<Block>> {
        self.ask(|tx| Msg::Chat(Say::More(session, before, tx)))
            .await
            .flatten()
    }

    /// `session` 을 주면 그 세션이 열려 있을 때만 보낸다.
    pub async fn chat_send(&self, text: String, session: Option<String>) -> Option<Sent> {
        self.ask(|tx| Msg::Chat(Say::Send(text, session, tx))).await
    }

    /// 열린 대화에서 하나를 읽는다 — 질문이 도는 동안에도 답한다. 열린 대화가 없거나 그사이 끝나면 `refuse` 가 까닭으로 답을 만든다.
    pub(super) async fn read<T, F>(
        &self,
        refuse: impl FnOnce(String) -> T,
        read: impl FnOnce(Look) -> F,
    ) -> Option<T>
    where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
    {
        match self.ask(|tx| Msg::Chat(Say::Look(tx))).await? {
            Ok(look) => Self::read_by(look, refuse, read).await,
            Err(why) => Some(refuse(why)),
        }
    }

    async fn read_by<T, F>(
        look: Look,
        refuse: impl FnOnce(String) -> T,
        read: impl FnOnce(Look) -> F,
    ) -> Option<T>
    where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
    {
        let closed = look.strings.get(key!("chat.closed")).to_owned();
        match look.run(read).await {
            Ok(got) => Some(got),
            Err(Lost::Closed) => Some(refuse(closed)),
            Err(Lost::Panicked) => None,
        }
    }

    /// 바뀐 파일의 이름과 줄 수. `all` 이면 이 대화, 아니면 마지막으로 변경이 있던 질문. `session` 은 열지 않은 대화다.
    pub async fn chat_changed(&self, all: bool, session: Option<String>) -> Option<Changed> {
        let refuse = Changed::refused;
        match self.session_part(session, Part::Changed { all }).await? {
            Found::Stored(Got::Changed(got)) => Some(got),
            Found::Stored(_) => None,
            Found::Here(Ok((look, _))) => {
                Self::read_by(look, refuse, move |look| Changed::read(look, all)).await
            }
            Found::Here(Err(why)) => Some(refuse(why)),
        }
    }

    /// 도구의 줄을 편 내용. `id` 는 조각의 번호다. `session` 은 열지 않은 대화이고, 번호는 그것을 볼 때 받은 것이다.
    pub async fn chat_tool(&self, id: u64, session: Option<String>) -> Option<Work> {
        let refuse = move |why| Work::refused(id, why);
        match self.session_part(session, Part::Tool(id)).await? {
            Found::Stored(Got::Tool(got)) => Some(got),
            Found::Stored(_) => None,
            Found::Here(Ok((look, call))) => {
                Self::read_by(look, refuse, move |look| Work::read(look, id, call)).await
            }
            Found::Here(Err(why)) => Some(refuse(why)),
        }
    }

    /// 이 대화가 지금 쓸 수 있는 도구.
    pub async fn chat_tools(&self) -> Option<ToolList> {
        self.read(ToolList::refused, ToolList::read).await
    }

    /// 바뀐 파일 하나의 비교. `path` 는 [`Handle::chat_changed`] 가 준 이름이다.
    pub async fn chat_diff(
        &self,
        path: String,
        all: bool,
        session: Option<String>,
    ) -> Option<Diff> {
        let part = Part::Diff {
            path: path.clone(),
            all,
        };
        let refuse = Diff::refused;
        match self.session_part(session, part).await? {
            Found::Stored(Got::Diff(got)) => Some(got),
            Found::Stored(_) => None,
            Found::Here(Ok((look, _))) => {
                Self::read_by(look, refuse, move |look| Diff::read(look, path, all)).await
            }
            Found::Here(Err(why)) => Some(refuse(why)),
        }
    }

    /// 마지막 질문이 바꾼 파일을 되돌린다(`redo` 면 다시 한다). 확인 창을 거치고, 결과는 대화의 조각으로 온다. `session` 을 주면 그 세션이 열려 있을 때만 한다.
    pub async fn chat_undo(&self, redo: bool, session: Option<String>) -> Option<Sent> {
        self.ask(|tx| Msg::Chat(Say::Undo(redo, session, tx))).await
    }

    /// `session` 을 주면 그 세션이 열려 있을 때만 멈춘다. 여는 중에는 세션이 아직 없으니 주지 않고 부른다.
    pub fn chat_stop(&self, session: Option<String>) {
        self.send(Msg::Chat(Say::Stop(session)));
    }

    /// 같은 폴더에서 새 대화를 연다.
    pub fn chat_new(&self) {
        self.send(Msg::Chat(Say::New));
    }

    /// 폴더 고르기 창을 띄운다 — 고르면 [`Handle::chat_folder`].
    pub fn chat_pick_folder(&self) {
        self.send(Msg::Chat(Say::PickFolder));
    }

    pub fn chat_folder(&self, path: String) {
        self.send(Msg::Chat(Say::Folder(path)));
    }

    pub fn chat_open_connect(&self) {
        self.send(Msg::Chat(Say::OpenConnect));
    }

    /// 터미널용 실행 파일을 받는 법.
    pub fn chat_guide(&self) {
        self.send(Msg::Chat(Say::Guide));
    }

    /// 메뉴의 업데이트와 같다 — 받기 전에 확인 창이 묻는다.
    pub fn chat_update(&self) {
        self.send(Msg::Chat(Say::Update));
    }

    /// 확인 창을 앞으로 가져온다.
    pub fn chat_show_dialog(&self) {
        self.send(Msg::Chat(Say::ShowDialog));
    }

    /// 대화 창이 열렸거나 닫혔다.
    pub fn chat_visible(&self, visible: bool) {
        self.send(Msg::Chat(Say::Visible(visible)));
    }

    /// 이 앱의 창 가운데 하나가 앞에 있는가.
    pub fn focused(&self, focused: bool) {
        self.send(Msg::Chat(Say::Focused(focused)));
    }
}

/// 엔진에 넘길 키, 또는 보낼 수 없는 까닭. 키가 있어야 하는데 없으면 키 없이 보내지 않는다.
fn to_send(strings: &Strings, k: Key) -> Result<Option<Secret>, String> {
    match k.state {
        KeyState::None => Ok(None),
        KeyState::Stored | KeyState::File | KeyState::Env { .. } => Ok(k.value),
        KeyState::EnvMissing { .. } | KeyState::Elsewhere | KeyState::Unseen => {
            Err(strings.get(key!("connect.has.needed")).to_owned())
        }
        KeyState::Failed => Err(strings.get(key!("chat.key.failed")).to_owned()),
    }
}

/// 도구가 파일을 바꿨다 — 하위 에이전트가 바꾼 것은 한 겹 싸여 온다.
fn wrote(u: &Update) -> bool {
    match u {
        Update::Changed { .. } => true,
        Update::Task { inner, .. } => wrote(inner),
        _ => false,
    }
}

impl<S: Shell> Controller<S> {
    pub(super) fn chat_said(&mut self, m: Say, now: Instant) {
        match m {
            Say::View(session, since, tx) => {
                if self.chat.is_other(session.as_deref()) {
                    let _ = tx.send(None);
                } else {
                    let mut v = self.chat.model.view(since);
                    self.explain(&mut v.blocks);
                    v.setup = v.head.is_none().then(|| self.chat_setup());
                    v.update = self.new_version();
                    let _ = tx.send(Some(v));
                }
            }
            Say::AwayView(seat, session, since, tx) => {
                let known = self.seats.has(seat) && !self.chat.is_other(Some(&session));
                let mut got = None;
                if known {
                    let mut v = self.chat.model.away_view(since);
                    self.explain(&mut v.blocks);
                    let hide = self.hiding();
                    got = AwayView::of(v, &self.chat.model, &hide);
                }
                let _ = tx.send(got);
            }
            Say::More(session, before, tx) => {
                if self.chat.is_other(session.as_deref()) {
                    let _ = tx.send(None);
                } else {
                    let mut blocks = self.chat.model.more(before);
                    self.explain(&mut blocks);
                    let _ = tx.send(Some(blocks));
                }
            }
            Say::Send(text, session, tx) => {
                let why = self.chat_send(text, session.as_deref());
                let _ = tx.send(Sent {
                    accepted: why.is_none(),
                    text: why,
                });
            }
            Say::Look(tx) => {
                let _ = tx.send(self.chat_reader());
            }
            Say::Undo(redo, session, tx) => {
                let why = self.chat_undo(redo, session.as_deref());
                let _ = tx.send(Sent {
                    accepted: why.is_none(),
                    text: why.map(|k| self.strings.get(k).to_owned()),
                });
            }
            Say::Stop(session) if self.chat.is_other(session.as_deref()) => {}
            Say::Stop(_) => self.chat_stop(),
            Say::New => self.chat_look(By::Chat, self.chat.folder.clone()),
            Say::PickFolder => self.chat_pick_folder(),
            Say::Folder(f) => self.chat_look(By::Folder, f),
            Say::OpenConnect => self.shell.show_connect(),
            Say::Guide => self.open_guide(CLI_GUIDE),
            Say::Update => {
                // 이미 묻고 있으면 다시 묻지 않으므로, 그 창을 앞으로 가져온다.
                self.raise_dialog();
                self.check_update(true);
            }
            Say::ShowDialog => self.raise_dialog(),
            Say::Visible(on) => {
                self.chat.visible = on;
                if on {
                    self.shell.remove_notice(CHAT_END);
                    self.changed(&[super::Part::Work]);
                }
            }
            Say::Writing(on) => self.daily.set_writing(on),
            Say::Focused(on) => {
                self.chat.focused = on;
                // 앱이 뒤에 있는 동안 터미널에서 가지를 바꿨을 수 있다.
                if on {
                    self.engine(|e| e.refresh());
                }
            }
            Say::Ready(look, by, folder, r) if look == self.chat.look => {
                self.chat_ready(by, folder, r, Start::New, None);
            }
            Say::Ready(..) => {}
            Say::Engine(no, m) if no == self.chat.engine_no => self.chat_heard(m, now),
            // 끝낸 엔진이 정리하며 한 말이다.
            Say::Engine(..) => {}
        }
    }

    /// 열린 대화를 읽는 손잡이, 또는 없는 까닭.
    pub(super) fn chat_reader(&self) -> Result<Look, String> {
        let engine = self.chat.engine.as_ref();
        let look = engine
            .filter(|_| self.chat.model.is_talking())
            .and_then(|e| e.look());
        look.ok_or_else(|| self.strings.get(key!("chat.noFolder")).to_owned())
    }

    /// 처음 화면에 보일 것 — 부를 때마다 지금 값을 읽는다.
    fn chat_setup(&self) -> Setup {
        let held = self.backend.held();
        let held = Redactor::new(held.iter().map(|k| k.expose().to_owned()));
        let line = |s: &str| visible::line(&held.hide(s));
        let chosen = self.backend.chosen();
        let folder = Some(self.chat.folder.as_str()).filter(|f| !f.is_empty() && !self.chat.lost);
        Setup {
            model: chosen.as_ref().and_then(|p| p.model.as_deref()).map(line),
            host: chosen
                .and_then(|p| host_of(&p.base_url))
                .map(|(host, here)| where_it_is((!here).then(|| line(&host)))),
            name: folder.map(|f| visible::line(last_name(f))),
            short: folder.map(|f| visible::line(&self.backend.short(f))),
        }
    }

    /// 처음 화면이 있는 대화 창을 보인다.
    fn chat_first(&self) {
        self.changed(&[super::Part::Sessions]);
        self.shell.show_chat();
    }

    /// 메뉴에서 — 연 적이 있으면 그것을 보이고(끝났으면 까닭이 거기 있다), 없으면 지난번 폴더와 고른 연결로 연다. 둘 가운데 없는 것이 있으면 처음 화면을 보인다.
    pub(super) fn chat_open(&mut self) {
        if self.early.is_some() {
            self.chat.early = true;
        } else if self.chat.model.is_unused() {
            self.chat_look(By::Window, self.chat.folder.clone());
        } else {
            self.shell.show_chat();
        }
    }

    /// 연결을 저장했다 — 고른 폴더에서 그 연결로 대화를 연다. 열려 있는 대화는 버리지 않는다. 그 대화는 열 때의
    /// 주소와 키를 끝까지 쓰므로, 새 연결은 새 대화부터라고 알린다.
    pub(super) fn chat_connected(&mut self) {
        if self.early.is_some() {
            return self.chat_open();
        }
        if self.chat.model.state() == State::None {
            return self.chat_look(By::Window, self.chat.folder.clone());
        }
        self.chat_keeps_connection();
        self.shell.show_chat();
    }

    /// 쓸 연결이 바뀌었다 — 열린 대화가 있으면 그 대화는 앞의 것을 그대로 쓴다고 알린다.
    pub(super) fn chat_keeps_connection(&mut self) {
        if self.chat.model.state() != State::None {
            let text = self.strings.get(key!("chat.connection.later"));
            self.chat.model.remark(text);
            self.changed(&[super::Part::Work]);
        }
    }

    /// 첫 실행 이전이 끝났다.
    pub(super) fn chat_migrated(&mut self) {
        if std::mem::take(&mut self.chat.early) {
            self.chat_open();
        }
    }

    /// 대화의 알림을 눌렀다.
    pub(super) fn chat_clicked(&mut self) {
        self.shell.show_chat();
        self.raise_dialog();
    }

    pub(super) fn chat_stop(&mut self) {
        self.chat_step(In::Stop);
    }

    /// 확인 창의 답.
    pub(super) fn chat_answered(&mut self, id: u64, a: Answer) {
        if let Some(e) = &self.chat.engine {
            e.answer(id, a);
        }
        self.chat.asks.remove(&id);
        self.chat_step(In::Answered(id));
    }

    /// 종료나 업데이트의 교체 — 끈을 놓으면 엔진이 정리하고 `Closed` 를 보낸다.
    pub(super) fn chat_close(&mut self) {
        self.chat.engine = None;
    }

    fn raise_dialog(&mut self) {
        if !self.model.dialogs().is_empty() {
            self.shell.raise_dialog();
        }
    }

    fn chat_pick_folder(&self) {
        self.shell
            .pick_chat_folder(self.strings.get(key!("panel.chat")).to_owned());
    }

    /// 여는 데 드는 것을 일꾼이 본다. 도는 동안에는 열지 않는다.
    fn chat_look(&mut self, by: By, folder: String) {
        if self.chat.is_busy() || self.model.is_stopping() {
            return;
        }
        if folder.is_empty() {
            return match by {
                By::Window => self.chat_first(),
                By::Folder | By::Chat => self.chat_pick_folder(),
            };
        }
        self.chat.look += 1;
        let look = self.chat.look;
        let served = self.model.saved_folders().to_vec();
        self.work(move |b| {
            let r = b.chat_ready(&folder, &served);
            Msg::Chat(Say::Ready(look, by, folder, r))
        });
    }

    /// `agreed` 는 [`Open::agreed`].
    pub(super) fn chat_ready(
        &mut self,
        by: By,
        folder: String,
        r: Ready,
        start: Start,
        agreed: Option<Move>,
    ) {
        if self.chat.is_busy() || self.model.is_stopping() {
            return;
        }
        let (provider, home, shared) = match r {
            Ready::NoFolder => {
                self.chat.lost |= folder == self.chat.folder;
                self.changed(&[super::Part::Sessions]);
                return match by {
                    By::Window => self.chat_first(),
                    By::Folder | By::Chat => self.chat_pick_folder(),
                };
            }
            Ready::Private => {
                return self.model.show(Message::info(
                    Text::key(key!("chat.folder.title")),
                    Text::key(key!("chat.folder.private")),
                ));
            }
            Ready::NoProvider => {
                self.keep_chat_folder(folder);
                return match by {
                    By::Window | By::Folder => self.chat_first(),
                    By::Chat => self.shell.show_connect(),
                };
            }
            Ready::Go {
                provider,
                home,
                shared,
            } => (provider, home, shared),
        };
        let mut lines = Vec::new();
        if home {
            lines.push(self.strings.get(key!("chat.folder.home")).into());
        }
        if shared {
            lines.push(self.strings.get(key!("chat.folder.shared")).into());
        }
        let open = Open {
            folder: folder.clone(),
            provider,
            start,
            hide: self.chat_hide(),
            agreed,
        };
        self.keep_chat_folder(folder);
        self.chat.next = Some((open, lines));
        self.chat_step(In::Open);
        self.shell.show_chat();
    }

    fn keep_chat_folder(&mut self, folder: String) {
        self.chat.lost = false;
        if folder != self.chat.folder {
            self.settings.save_chat_folder(&folder);
            self.chat.folder = folder;
            self.sessions_moved();
        }
    }

    /// 화면에서 가릴 키 — 앱이 쥔 연결의 것과 서버의 것. 서버의 키가 없는데 보관함을 보면 까닭 없이 키체인 창이 뜬다.
    pub(super) fn chat_hide(&mut self) -> Vec<Secret> {
        let mut all = self.backend.held();
        if self.model.has_key {
            all.extend(self.keys.load());
        }
        all
    }

    /// 받지 않았으면 그 까닭의 문구.
    fn chat_undo(&mut self, redo: bool, session: Option<&str>) -> Option<&'static str> {
        if self.chat.model.is_talking() && self.chat.is_other(session) {
            return Some(key!("chat.otherSession"));
        }
        if self.chat.model.state() != State::Idle || self.model.is_stopping() {
            return Some(key!("chat.notNow"));
        }
        self.chat_step(In::Undo(redo));
        None
    }

    /// 받지 않았으면 그 까닭의 문구. 받지 않은 글은 화면의 입력 칸에 그대로 남는다.
    fn chat_send(&mut self, text: String, session: Option<&str>) -> Option<String> {
        let said = |k: &'static str| Some(self.strings.get(k).to_owned());
        if self.chat.model.is_talking() && self.chat.is_other(session) {
            return said(key!("chat.otherSession"));
        }
        let first = text.split_whitespace().next().unwrap_or("");
        if COMMANDS.iter().any(|(name, _)| *name == first) {
            return said(key!("chat.notSent.command"));
        }
        // 목록을 알면 모르는 이름을 보내기 앞에 알린다. 모르면(첫 질문) 보내고, 엔진이 가른다.
        if let Some((name, _)) = called_split(&text)
            && self.chat.model.head().is_some_and(|h| h.called.lacks(name))
        {
            return Some(unknown(&text, &self.strings));
        }
        if text.len() > SEND_MAX {
            return said(key!("chat.notSent.long"));
        }
        if self.chat.model.state() != State::Idle
            || self.model.is_stopping()
            || text.trim().is_empty()
        {
            return said(key!("chat.notSent.now"));
        }
        // 쓰던 글은 이제 보낸 글이다. 답이 화면이 칸을 비우는 것보다 먼저 끝나기도 한다.
        self.daily.set_writing(false);
        self.chat_step(In::Send(text));
        None
    }

    fn chat_step(&mut self, i: In) {
        let files = matches!(&i, In::Update(u) if wrote(u));
        self.chat_step_wrote(i, files);
    }

    /// `files` 는 이 걸음에 파일이 바뀌었는가. 함께 바뀐 갈래는 한 번에 알린다 — 책상은 한 번만 다시 그린다.
    fn chat_step_wrote(&mut self, i: In, files: bool) {
        let asks = matches!(i, In::Ask(_) | In::Answered(_) | In::Withdrawn(_));
        for o in self.chat.model.step(i) {
            match o {
                Out::EngineOpen => self.engine_open(),
                Out::EngineSend(text) => self.engine(|e| e.send(text)),
                Out::EngineUndo(redo) => self.engine(|e| e.undo(redo)),
                Out::EngineStop => self.engine(|e| e.stop()),
                Out::Refuse(id) => self.engine(|e| e.answer(id, Answer::No)),
                Out::WithdrawAll => {
                    self.chat.asks.clear();
                    self.model.deny_chat();
                }
                // 알림은 엔진의 말로 가른다 — 상태기계는 사용자가 멈춘 것을 모른다.
                Out::Rejected | Out::Ended { .. } => {}
            }
        }
        if self.chat.asks.is_empty() && std::mem::take(&mut self.chat.noticed) {
            self.shell.remove_notice(CHAT_ASKS);
        }
        // 보는 화면이 하나라도 있으면 알린다 — 책상 창이 닫혀 있어도 다른 화면이 보고 있을 수 있다.
        if self.chat.visible || !self.seats.is_empty() {
            let mut parts = vec![super::Part::Work];
            if files {
                parts.push(super::Part::Files);
            }
            if asks {
                parts.push(super::Part::Asks);
            }
            self.changed(&parts);
        }
    }

    fn engine(&self, f: impl FnOnce(&dyn Talk)) {
        if let Some(e) = &self.chat.engine {
            f(e.as_ref());
        }
    }

    fn engine_open(&mut self) {
        let Some((open, lines)) = self.chat.next.take() else {
            return;
        };
        self.chat.lines = lines;
        if self.chat.engine.is_none() && !self.engine_start() {
            return self.chat_step(In::Closed);
        }
        self.engine(|e| e.open(open));
    }

    fn engine_start(&mut self) -> bool {
        self.chat.engine_no += 1;
        let (no, tx) = (self.chat.engine_no, self.tx.clone());
        let sink: agent::Sink = Box::new(move |m| {
            let _ = tx.send(Msg::Chat(Say::Engine(no, m)));
        });
        let backend = Arc::clone(&self.backend);
        let strings = self.strings.clone();
        let key: Arc<FindKey> = Arc::new(move |p| to_send(&strings, backend.provider_key(p)));
        match self.backend.start_chat(self.strings.clone(), key, sink) {
            Ok(e) => {
                self.chat.engine = Some(e);
                self.model.chat_started();
                true
            }
            Err(e) => {
                eprintln!("chat: {}", e.kind());
                false
            }
        }
    }

    fn chat_heard(&mut self, m: agent::Msg, now: Instant) {
        match m {
            agent::Msg::Past(said, end, ended) => self.chat_step(In::Past(said, end, ended)),
            agent::Msg::Opened(mut head) => {
                head.lines.append(&mut self.chat.lines);
                self.chat_step(In::Opened(head));
            }
            agent::Msg::Failed(why) => self.chat_step(In::Failed(why)),
            agent::Msg::Update(u) => self.chat_step(In::Update(u)),
            agent::Msg::Ask { id, subagent, ask } => {
                let takes = matches!(
                    self.chat.model.state(),
                    State::Opening | State::Running | State::Asking
                );
                if takes {
                    self.chat.asks.insert(id);
                }
                self.chat_step(In::Ask(id));
                if !takes {
                    return;
                }
                self.model.chat_asks(id, subagent, ask);
                if !self.chat.focused && !self.chat.noticed && !self.model.is_stopping() {
                    self.chat.noticed = true;
                    self.notify(&notice::chat_asks());
                }
            }
            agent::Msg::Withdrawn(id) => {
                self.chat.asks.remove(&id);
                self.model.chat_withdrew(id);
                self.chat_step(In::Withdrawn(id));
            }
            agent::Msg::Done {
                end,
                ran_command,
                whole,
                said,
            } => {
                let done = In::Done {
                    end: match end {
                        End::Finished | End::Undone => Finished::Done,
                        End::Stopped => Finished::Stopped,
                        End::Refused => Finished::Refused,
                        End::Failed => Finished::Failed,
                    },
                    ran_command,
                    whole,
                    said,
                };
                self.chat_step_wrote(done, end == End::Undone);
                // 되돌리기는 사용자가 보고 답한 것이고, 거절은 일을 시작하지 않은 것이라 끝을 알리지 않는다.
                if !matches!(end, End::Stopped | End::Undone | End::Refused) {
                    self.chat_over(end == End::Finished);
                }
                if end == End::Finished {
                    self.offer_daily(self.chat.is_away());
                }
            }
            agent::Msg::Closed => {
                let cut = matches!(self.chat.model.state(), State::Running | State::Asking);
                self.chat.engine = None;
                self.chat_step(In::Closed);
                if cut {
                    self.chat_over(false);
                }
                self.model.chat_ended(now);
            }
        }
    }

    /// 질문이 끝났다 — 보고 있지 않을 때만 알린다.
    fn chat_over(&self, ok: bool) {
        if self.chat.is_away() && !self.model.is_stopping() {
            self.notify(&notice::chat_end(ok));
        }
    }

    /// 엔진이 까닭 없이 끝난 자리에 글을 넣는다.
    pub(super) fn explain(&self, blocks: &mut [Block]) {
        for b in blocks {
            if let Block::Error { line, .. } = b
                && line.text.is_empty()
            {
                self.strings
                    .get(key!("chat.closed"))
                    .clone_into(&mut line.text);
            }
        }
    }
}

/// 고른 연결.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(super) fn chosen(base: &Path) -> Option<Provider> {
    let all = providers::load(base).ok().flatten()?;
    all.get(all.default.as_deref()?).cloned()
}

/// 여는 데 드는 것을 본다. `base` 는 `~/.openmake`. 실제 화면이 없는 OS 에서는 시험만 부른다.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(super) fn ready(
    base: &Path,
    home: &str,
    folder: &str,
    is_served: impl FnOnce() -> bool,
) -> Ready {
    let Some(real) = realpath(folder).ok().filter(|f| Path::new(f).is_dir()) else {
        return Ready::NoFolder;
    };
    let private = |c: Component<'_>| {
        let name = c.as_os_str();
        name.eq_ignore_ascii_case(".openmake") || name.eq_ignore_ascii_case(".git")
    };
    if Path::new(&real).components().any(private) {
        return Ready::Private;
    }
    match chosen(base) {
        None => Ready::NoProvider,
        Some(provider) => Ready::Go {
            provider,
            home: realpath(home).is_ok_and(|h| h == real),
            shared: is_served(),
        },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{Ready, ready};

    #[test]
    fn a_chat_opens_only_in_a_folder_the_tools_can_use() {
        let root = std::env::temp_dir().join(format!("omk-chat-ready-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let base = root.join(".openmake");
        for d in ["work/.git/hooks", "work/.github", ".openmake/x"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("file"), "").unwrap();
        let home = root.to_str().unwrap();
        let look = |f: &str| ready(&base, home, root.join(f).to_str().unwrap(), || true);

        assert_eq!(look("none"), Ready::NoFolder);
        assert_eq!(look("file"), Ready::NoFolder);
        assert_eq!(look("work/.git/hooks"), Ready::Private);
        assert_eq!(look(".openmake/x"), Ready::Private);
        assert_eq!(look("work"), Ready::NoProvider);

        let file = base.join("providers.json");
        let write = |text: &str| {
            std::fs::write(&file, text).unwrap();
            // 남이 읽을 수 있는 파일은 읽지 않는다.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&file, PermissionsExt::from_mode(0o600)).unwrap();
            }
        };
        write("{ 깨진 파일");
        assert_eq!(look("work"), Ready::NoProvider);
        write(
            r#"{"version":1,"default":"b","providers":{
                "a":{"base_url":"http://127.0.0.1:1/v1"},
                "b":{"base_url":"http://127.0.0.1:2/v1"}}}"#,
        );
        for (folder, whole) in [("work", false), ("work/.github", false), ("", true)] {
            let Ready::Go {
                provider,
                home,
                shared,
            } = look(folder)
            else {
                panic!("{folder}: {:?}", look(folder));
            };
            assert_eq!((provider.name.as_str(), home, shared), ("b", whole, true));
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
