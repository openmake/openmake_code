//! 이 PC 의 대화를 앱 프로세스 안의 스레드 하나에서 돌린다 — 앱과는 채널 하나로 잇는다. 한 번에 대화 하나다.
//!
//! - 받는 쪽에는 일어난 차례대로 간다. 끝은 언제나 [`Msg::Closed`] 하나이고 그 뒤로는 아무것도 가지 않는다.
//! - 멈추기는 도는 질문의 future 를 버리는 것이다 — 모델 호출은 끊기고, 돌던 명령은 코어가 그룹째 끝낸다.
//! - 스레드와 런타임 일꾼의 이름이 [`WORKER_THREAD`] 로 시작한다. 여기서 난 패닉은 앱도 브리지 호스트도 내리지 않는다.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::future::{Future, pending, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use omk_agent::{
    Began, Cause, Change, ChangeAnswer, Commands, Conversation, Event, Finish, McpAnswer, McpCall,
    Reach, Reached, Speaker, TodoItem, Told as Once, ToolCall, Tools, Whole, exit_code,
};
use omk_bridge_conn::runtime::named_runtime;
use omk_bridge_core::exec::{ConfirmAnswer, ConfirmRequest};
use omk_bridge_host::visible;
use omk_desk::ask;
use omk_desk::called::Called;
use omk_desk::context::{Context, Stop};
use omk_desk::desk::{Desk, Session, Start, Wants, hiding, known_secrets};
use omk_desk::early::{Early, Move};
use omk_desk::front::{
    Asked, ExecMore, Front, Given, Level, Note, Notes, Progress, Said as Notice,
};
use omk_desk::link::Link;
use omk_desk::providers::{self, Provider};
use omk_desk::undo_store::UndoStore;
use omk_desk::{config, shown, undo};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tokio::task::spawn_blocking;
use tokio::time::{MissedTickBehavior, interval, timeout};

use crate::changed;
use crate::chat::called::{CalledNames, unknown};
use crate::chat::changes as seen;
use crate::chat::compare;
use crate::chat::model::{
    ChangeKind, Finished, Head, Link as Linked, Said, Sandbox, Todo, TodoState, ToolState, Update,
};
use crate::chat::tools::Count;
use crate::chat::work::{self, Blobs, Detail, Ended, Op, Tally, Touched, Works};
use crate::dialog::{Answer, Ask, Exec};
use crate::host::{WORKER_THREAD, install_panic_hook};
use crate::keys::Secret;
use crate::l10n::{Given as Beside, Line, Strings, Text, Told as Words};
use crate::look::Look;
use crate::sessions::Quiet;
use crate::{key, said, spawn};

/// 흘러오는 답을 모으는 시간 — 화면은 받을 때마다 답 전체를 다시 나눈다.
const GATHER: Duration = Duration::from_millis(50);
/// 대화를 닫는 상한과 그 뒤 런타임을 내리는 상한. 더해도 앱이 기다리는 시간(12초)보다 짧다.
const CLOSE: Duration = Duration::from_secs(8);
const SHUTDOWN: Duration = Duration::from_secs(2);
/// 질문 하나에 모델을 부르는 횟수의 상한. 보는 사람이 멈출 수 있어 터미널보다 길다.
const MAX_STEPS: usize = 200;

/// 묻지 않고 알릴 것 — 모르는 이름과 내장 이름. 물을 것이면 `None` 이다.
fn refused(called: &Called, text: &str, strings: &Strings) -> Option<Line> {
    match called {
        Called::Unknown(_) => Some(unknown(text, strings).into()),
        Called::Builtin => Some(strings.get(key!("chat.notSent.command")).into()),
        Called::Plain | Called::Filled(_) => None,
    }
}

/// 엔진이 알리는 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    /// 이어 연 대화의 앞의 글과 그 뒤에 적을 줄, 마지막 질문의 끝. [`Msg::Opened`] 바로 앞에 온다.
    Past(Vec<Said>, String, Option<Finished>),
    Opened(Head),
    /// 대화를 열지 못했다. 까닭이 비었으면 사용자가 멈춘 것이다.
    Failed(Line),
    Update(Update),
    /// 허락을 묻는다. 번호는 앱이 도는 동안 되풀이되지 않는다.
    Ask {
        id: u64,
        subagent: Option<String>,
        ask: Ask,
    },
    /// 묻던 까닭이 사라졌다 — 답할 곳이 없다.
    Withdrawn(u64),
    /// 질문 하나가 끝났다.
    Done {
        end: End,
        /// 이 질문에서 명령을 부른 적이 있다.
        ran_command: bool,
        /// 모델이 이 질문의 답을 끝까지 말했나. `end` 가 [`End::Finished`] 가 아니면 뜻이 없다.
        whole: Whole,
        /// 앞의 끝 뒤로 보낸 답의 글([`Update::Text`])의 바이트 수. 받는 쪽이 빠짐없이 받았는지 이것으로 안다.
        said: usize,
    },
    /// 스레드가 끝났다. 언제나 마지막이다.
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Finished,
    /// 질문이 아니라 되돌리기가 끝났다 — 했든 하지 않았든.
    Undone,
    /// 앱이 스스로 거절했다 — 모르는 이름, 앱에서 쓰지 않는 명령. 까닭은 앞서 [`Update::Note`] 로 갔다.
    Refused,
    /// 까닭은 앞서 [`Update::Error`] 로 갔다.
    Failed,
    /// 사용자가 멈췄다.
    Stopped,
}

/// 받는 쪽 — 막지 않아야 한다(엔진의 스레드들에서 불린다).
pub type Sink = Box<dyn Fn(Msg) + Send>;
/// 제공자의 키를 찾는다. 키체인 창이 뜨면 답할 때까지 막히므로 따로 둔 스레드에서 부른다.
pub type FindKey = dyn Fn(&Provider) -> Result<Option<Secret>, String> + Send + Sync;

pub struct Args {
    pub ctx: Context,
    pub strings: Strings,
    pub key: Arc<FindKey>,
}

/// 여는 대화 하나.
#[derive(Debug)]
pub struct Open {
    pub folder: String,
    pub provider: Provider,
    pub start: Start,
    /// 명령의 출력에서 더 가릴 값 — 앱이 쥔 서버의 키.
    pub hide: Vec<Secret>,
    /// 다른 곳으로 이어도 된다고 이미 허락한 것. 같은 것을 물을 때 한 번만 쓴다.
    pub agreed: Option<Move>,
}

/// 엔진에 닿는 끈 — 조율 스레드는 이것만 안다(시험은 가짜를 준다). 놓으면 도는 질문을 멈추고 정리한 뒤 끝난다.
pub trait Talk: Send {
    fn open(&self, open: Open);
    fn send(&self, text: String);
    fn stop(&self);
    fn answer(&self, id: u64, answer: Answer);
    fn undo(&self, redo: bool);
    /// 밖에서 바뀌었을 수 있는 것(지금 가지)을 다시 읽는다. 달라졌으면 [`Update::Branch`] 로 알린다. 막지 않는다.
    fn refresh(&self);
    /// 열린 대화를 읽는 손잡이. 열린 것이 없으면 `None`. 막지 않는다.
    fn look(&self) -> Option<Look>;
}

impl Talk for Engine {
    fn open(&self, open: Open) {
        Engine::open(self, open);
    }
    fn send(&self, text: String) {
        Engine::send(self, text);
    }
    fn stop(&self) {
        Engine::stop(self);
    }
    fn answer(&self, id: u64, answer: Answer) {
        Engine::answer(self, id, answer);
    }
    fn undo(&self, redo: bool) {
        Engine::undo(self, redo);
    }
    fn refresh(&self) {
        Engine::refresh(self);
    }
    fn look(&self) -> Option<Look> {
        Engine::look(self)
    }
}

enum Cmd {
    Open(Box<Open>),
    Send(String),
    Stop,
    Undo(bool),
}

/// 엔진에 할 일을 보내는 끈. 놓으면 도는 질문을 멈추고 정리한 뒤 끝난다.
pub struct Engine {
    tx: UnboundedSender<Cmd>,
    asks: Arc<Asks>,
    look: Arc<Slot>,
}

/// 열린 대화의 읽기 손잡이. [`Msg::Opened`] 보다 먼저 차고, 대화를 닫기 전에 빈다.
#[derive(Default)]
struct Slot(Mutex<Option<Look>>);

impl Slot {
    fn set(&self, look: Option<Look>) {
        let old = std::mem::replace(&mut *self.lock(), look);
        // 잠금을 놓은 뒤에 버린다 — 마지막 손잡이면 도구가 함께 버려진다.
        drop(old);
    }

    fn lock(&self) -> MutexGuard<'_, Option<Look>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 대화가 어떻게 끝나든(패닉도) 손잡이를 거둔다.
struct Lent<'a>(&'a Slot);

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        self.0.set(None);
    }
}

impl Engine {
    pub fn start(args: Args, sink: Sink) -> std::io::Result<Engine> {
        // 서버에 잇지 않고 쓰면 호스트가 뜨지 않는다 — 훅은 먼저 뜨는 쪽이 단다.
        install_panic_hook();
        spawn::install();
        let out = Arc::new(Out(Mutex::new(Gate {
            sink: Some(sink),
            text: String::new(),
            said: 0,
        })));
        let asks = Arc::new(Asks {
            waits: Mutex::default(),
            out: Arc::clone(&out),
        });
        let (tx, mut rx) = unbounded_channel();
        let name = format!("{WORKER_THREAD}-agent");
        let kept = Arc::clone(&asks);
        let look = Arc::<Slot>::default();
        let lent = Arc::clone(&look);
        std::thread::Builder::new()
            .name(name.clone())
            .spawn(move || {
                if let Ok(rt) = named_runtime(&name) {
                    // 패닉은 훅이 자리만 찍었다. 받는 쪽은 `Closed` 로 안다.
                    let _ = catch_unwind(AssertUnwindSafe(|| {
                        rt.block_on(serve(&args, &mut rx, &out, &kept, &lent));
                    }));
                    rt.shutdown_timeout(SHUTDOWN);
                }
                out.close();
            })?;
        Ok(Engine { tx, asks, look })
    }

    /// 대화를 연다. 열린 것이 있으면 그것을 닫고 연다. 돌아온 뒤에 온 앞 대화의 답은 버린다.
    pub fn open(&self, open: Open) {
        self.asks.cut();
        self.send_cmd(Cmd::Open(Box::new(open)));
    }

    pub fn send(&self, text: String) {
        self.send_cmd(Cmd::Send(text));
    }

    /// 여는 일이나 도는 질문을 멈춘다. 쉬고 있으면 아무 일도 없다. 돌아온 뒤에 온 답은 버린다.
    pub fn stop(&self) {
        self.asks.cut();
        self.send_cmd(Cmd::Stop);
    }

    /// 열린 대화를 읽는 손잡이 — 질문이 도는 동안에도 준다. 열린 것이 없으면 `None`.
    pub fn look(&self) -> Option<Look> {
        self.look.lock().clone()
    }

    /// 지금 가지를 다시 읽는다 — 질문이 도는 동안에도 읽는다.
    pub fn refresh(&self) {
        let Some(look) = self.look() else { return };
        let (slot, asks) = (self.look.clone(), self.asks.clone());
        look.start(|look| async move {
            let now = branch(&look.desk.tools).await;
            // 읽는 사이에 다른 대화가 열렸으면 그 대화의 가지가 아니다.
            let open = slot.lock();
            if matches!(&*open, Some(l) if Arc::ptr_eq(&l.branch, &look.branch)) {
                tell_branch(&look, &asks.out, now);
            }
        });
    }

    /// 마지막 질문이 바꾼 파일을 되돌린다(`redo` 면 다시 한다). 바꿀 파일이 있으면 먼저 묻는다. 끝나면 [`End::Undone`].
    pub fn undo(&self, redo: bool) {
        self.send_cmd(Cmd::Undo(redo));
    }

    /// 물음에 답한다. 거둔 물음이면 버린다.
    pub fn answer(&self, id: u64, answer: Answer) {
        if let Some(tx) = self.asks.take(id) {
            let _ = tx.send(answer);
        }
    }

    fn send_cmd(&self, c: Cmd) {
        // 닫힌 엔진이면 `Closed` 가 이미 갔다.
        let _ = self.tx.send(c);
    }
}

/// 받는 쪽으로 가는 하나뿐인 길 — 모은 글이 뒤의 것보다 늦게 가지 않는다.
struct Out(Mutex<Gate>);

struct Gate {
    /// 닫으면 없다 — 버려진 태스크의 늦은 말이 끝 뒤에 가지 않는다.
    sink: Option<Sink>,
    text: String,
    /// 마지막 [`Msg::Done`] 뒤로 보낸 글의 바이트 수.
    said: usize,
}

impl Out {
    fn gate(&self) -> MutexGuard<'_, Gate> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, m: Msg) {
        let mut g = self.gate();
        g.flush();
        if let Some(s) = &g.sink {
            s(m);
        }
    }

    fn update(&self, u: Update) {
        self.send(Msg::Update(u));
    }

    fn text(&self, t: &str) {
        self.gate().text.push_str(t);
    }

    /// 모은 글을 다 보내고, 보낸 만큼을 적어 끝을 알린다.
    fn done(&self, end: End, ran_command: bool, whole: Whole) {
        let mut g = self.gate();
        g.flush();
        let said = std::mem::take(&mut g.said);
        if let Some(s) = &g.sink {
            s(Msg::Done {
                end,
                ran_command,
                whole,
                said,
            });
        }
    }

    fn close(&self) {
        self.send(Msg::Closed);
        self.gate().sink = None;
    }
}

impl Gate {
    fn flush(&mut self) {
        if self.text.is_empty() {
            return;
        }
        let text = visible::page(&std::mem::take(&mut self.text));
        self.said += text.len();
        if let Some(s) = &self.sink {
            s(Msg::Update(Update::Text(text)));
        }
    }
}

/// 답을 기다리는 물음들.
struct Asks {
    waits: Mutex<Waits>,
    out: Arc<Out>,
}

#[derive(Default)]
struct Waits {
    /// 끈이 없는 것은 답을 받지 않는다 — 기다리던 쪽이 버려지며 물음을 거둔다.
    by: BTreeMap<u64, Option<oneshot::Sender<Answer>>>,
    /// 불렀으나 엔진이 아직 듣지 못한 멈추기와 열기. 있는 동안에는 답을 받지도 새로 묻지도 않는다.
    cuts: usize,
    /// 물음이 하나라도 떠 있기 시작한 때와, 그렇게 보낸 시간의 합.
    since: Option<Instant>,
    waited: Duration,
}

impl Waits {
    /// 물음이 생기거나 없어진 뒤에 부른다.
    fn count(&mut self) {
        if !self.by.is_empty() {
            self.since.get_or_insert_with(Instant::now);
        } else if let Some(from) = self.since.take() {
            self.waited += from.elapsed();
        }
    }
}

/// 물음의 번호 — 엔진을 다시 띄워도 이어 센다. 늦은 답이 다음 엔진의 물음에 가지 않는다.
static NEXT: AtomicU64 = AtomicU64::new(1);

impl Asks {
    fn waits(&self) -> MutexGuard<'_, Waits> {
        self.waits.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self, id: u64) -> Option<oneshot::Sender<Answer>> {
        let mut w = self.waits();
        let tx = w.by.get_mut(&id)?.take()?;
        w.by.remove(&id);
        w.count();
        Some(tx)
    }

    /// 멈추기나 열기를 불렀다. 명령을 보내는 것만으로는 늦다 — 엔진이 그것을 듣기 전에 답을 먼저 볼 수 있다.
    fn cut(&self) {
        let mut w = self.waits();
        w.cuts += 1;
        for tx in w.by.values_mut() {
            *tx = None;
        }
    }

    /// 그 하나를 엔진이 들었다. 하던 일을 버린 뒤에 부른다 — 먼저 부르면 버려지기 전의 일이 다시 묻는다.
    fn heard(&self) {
        let mut w = self.waits();
        w.cuts = w.cuts.saturating_sub(1);
    }

    /// 지금까지 사용자의 답을 기다린 시간.
    fn waited(&self) -> Duration {
        let w = self.waits();
        w.waited + w.since.map_or(Duration::ZERO, |s| s.elapsed())
    }

    fn ask(self: &Arc<Self>, subagent: Option<String>, ask: Ask) -> Waiting {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let (tx, answer) = oneshot::channel();
        let open = {
            let mut w = self.waits();
            let open = w.cuts == 0;
            if open {
                w.by.insert(id, Some(tx));
                w.count();
            }
            open
        };
        if open {
            self.out.send(Msg::Ask { id, subagent, ask });
        }
        Waiting {
            id,
            answer,
            asks: Arc::clone(self),
        }
    }
}

/// 떠 있는 물음 하나. 답을 받지 못한 채 버려지면 물음을 거둔다.
struct Waiting {
    id: u64,
    answer: oneshot::Receiver<Answer>,
    asks: Arc<Asks>,
}

impl Waiting {
    async fn answer(&mut self) -> Answer {
        match (&mut self.answer).await {
            Ok(a) => a,
            // 멈추기나 열기가 끈을 놓았다. 곧 통째로 버려진다 — 거부로 돌려주면 사용자가 거절한 것으로 대화에 적힌다.
            Err(_) => pending().await,
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let left = {
            let mut w = self.asks.waits();
            let left = w.by.remove(&self.id);
            w.count();
            left
        };
        if left.is_some() {
            self.asks.out.send(Msg::Withdrawn(self.id));
        }
    }
}

/// 묻는 자리 — 물음은 모두 앱의 확인 창으로 간다.
struct Window {
    asks: Arc<Asks>,
    abandoned: String,
    agreed: Mutex<Option<Move>>,
}

impl Window {
    fn ask<T: 'static>(
        &self,
        subagent: Option<String>,
        ask: Ask,
        read: fn(Answer) -> T,
    ) -> Asked<T> {
        let asks = Arc::clone(&self.asks);
        Box::pin(async move { read(asks.ask(subagent, ask).answer().await) })
    }
}

/// 준비하는 동안의 물음이 넘지 않을 크기(칸, 줄).
const SCREEN: (usize, usize) = (80, 24);

impl Front for Window {
    fn can_ask(&self) -> bool {
        true
    }

    /// 받은 확장의 허락은 이 앱의 창이 아직 보이지 못한다.
    fn can_grant(&self) -> bool {
        false
    }

    fn exec(&self, mut req: ConfirmRequest, more: ExecMore) -> Asked<ConfirmAnswer> {
        let asks = Arc::clone(&self.asks);
        Box::pin(async move {
            // 이 태스크는 질문을 멈춰도 남는다 — 이미 끝난 것이면 창을 띄우지 않는다.
            if !matches!(
                req.settled.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ) {
                return ConfirmAnswer::No;
            }
            let ask = Ask::Exec(Exec {
                command: req.command,
                task_id: req.task_id,
                base: req.base,
                sandbox: req.confined && more.bulk.is_some(),
                kind: req.kind,
                long: req.long,
                skill: more.skill,
            });
            let mut waiting = asks.ask(more.subagent, ask);
            tokio::select! {
                biased;
                _ = &mut req.settled => ConfirmAnswer::No,
                a = waiting.answer() => a.into(),
            }
        })
    }

    fn change(&self, change: Change, subagent: Option<String>) -> Asked<ChangeAnswer> {
        self.ask(subagent, Ask::Change(change), |a| match a {
            Answer::Yes => ChangeAnswer::Yes,
            Answer::All => ChangeAnswer::All,
            // 네트워크 없이 하라는 답은 명령에만 있다.
            Answer::YesOffline | Answer::No => ChangeAnswer::No,
        })
    }

    fn mcp(&self, call: McpCall, subagent: Option<String>) -> Asked<McpAnswer> {
        self.ask(subagent, Ask::Mcp(call), |a| match a {
            Answer::Yes => McpAnswer::Yes,
            Answer::All => McpAnswer::Always,
            Answer::YesOffline | Answer::No => McpAnswer::No,
        })
    }

    /// 내려 볼 수 있는 창이지만, 터미널의 한 화면을 넘는 것은 여기서도 묻지 않는다 — 진짜 내용이 아래로 밀려 보지 못한 채 허락하지 않게.
    fn early(&self, what: Early) -> Asked<Option<bool>> {
        // 허락한 것과 다르면 그사이 갈 곳이 달라진 것이다 — 다시 묻는다.
        if let Early::Move(to) = &what {
            let mut agreed = self.agreed.lock().unwrap_or_else(PoisonError::into_inner);
            if agreed.take().as_ref() == Some(to) {
                return Box::pin(async { Some(true) });
            }
        }
        if what.told(SCREEN).is_none() {
            return Box::pin(async { None });
        }
        self.ask(None, Ask::Early(what), |a| {
            Some(matches!(a, Answer::Yes | Answer::All))
        })
    }

    fn abandoned(&self, _: &str) {
        self.asks
            .out
            .update(Update::Note(self.abandoned.as_str().into()));
    }
}

/// 알리는 자리. 여는 동안의 것은 모아 두었다가 머리에 싣는다.
struct Told {
    out: Arc<Out>,
    strings: Strings,
    opening: Mutex<Option<Vec<Note>>>,
}

impl Told {
    fn opening(&self) -> MutexGuard<'_, Option<Vec<Note>>> {
        self.opening.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 여는 일이 끝났다. 뒤에도 늘 보일 줄을 돌려준다 — 조심할 것과, 묻지 않는 것이 있다는 알림.
    /// 작은 창에서는 앞의 것만 보이므로, 자료가 이 PC 밖으로 나간다는 것을 맨 앞에 둔다. 나머지는 받은 차례대로다.
    fn opened(&self) -> Vec<Line> {
        let notes = self.opening().take().unwrap_or_default();
        let (leaving, rest): (Vec<_>, Vec<_>) = notes
            .iter()
            .filter(|n| n.level == Level::Warn || n.said.name == "auto_edit")
            .partition(|n| said::leaves_this_pc(n.said.name));
        let mut lines = Vec::new();
        for n in leaving.into_iter().chain(rest) {
            let line = said::line(&n.said, &self.strings);
            // 터미널의 글 여럿이 앱에서는 한 말일 수 있다.
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
        said::needs_cli(&mut lines, &self.strings);
        lines
    }

    /// 멈춘 까닭. 이미 알린 것이면 마지막 알림이 까닭이다.
    fn reason(&self, why: Stop) -> Line {
        match why {
            Stop::Error(text) => said::line(&text.into(), &self.strings),
            Stop::Named(said) => said::line(&said, &self.strings),
            Stop::Exit(_) => {
                let told = self.opening();
                let last = told.iter().flatten().rfind(|n| n.level == Level::Warn);
                match last {
                    Some(n) => said::line(&n.said, &self.strings),
                    None => self.strings.get(key!("chat.failed")).into(),
                }
            }
        }
    }
}

impl Notes for Told {
    fn say(&self, note: Note) {
        if let Some(kept) = self.opening().as_mut() {
            kept.push(note);
            return;
        }
        let line = said::line(&note.said, &self.strings);
        self.out.update(Update::Note(line));
    }

    fn received(&self, text: &str) -> String {
        visible::received(text)
    }
}

/// 도는 질문의 진행을 소유한 값으로 바꿔 보낸다.
struct Screen<'a> {
    out: &'a Out,
    strings: &'a Strings,
    asks: &'a Asks,
    look: &'a Look,
    /// 도구 호출의 번호 — 모델이 준 id 는 겹칠 수 있다. 앞에 나눈 글의 것에 이어 센다.
    calls: u64,
    running: Vec<Running>,
    /// 방금 끝난 호출이 바꾼 것. 바로 뒤에 그 끝이 온다.
    changed: Option<(Op, Touched, Detail)>,
    ran_command: bool,
    reached: Reached,
    /// 화면에 알린 연결.
    link: Linked,
    /// 화면에 알린 MCP 서버의 수. 상태는 부를 때만 달라진다.
    counted: Count,
}

struct Running {
    id: String,
    call: u64,
    from: Instant,
    /// 그때까지 사용자의 답을 기다린 시간.
    waited: Duration,
}

impl Screen<'_> {
    /// 고친 줄은 확인 창과 같은 것이고, 그 밖은 모델이 받은 글이다.
    fn ended(&mut self, r: Running, c: &ToolCall, got: &omk_agent::ToolResult) -> Ended {
        let waited = self.asks.waited().saturating_sub(r.waited);
        let took = r.from.elapsed().saturating_sub(waited);
        let (op, change, detail) = match self.changed.take() {
            Some((op, change, detail)) => (Some(op), Some(change), Some(detail)),
            None => (None, None, None),
        };
        let clean = |t: &str| self.look.desk.tools.clean(t);
        let detail = match detail {
            // 지운 것에는 줄이 없다.
            None | Some(Detail::Gone) => Detail::output(&got.text, &clean),
            some => some,
        };
        let end = Ended {
            state: match got.cause {
                _ if got.ok => ToolState::Done,
                Some(Cause::Rejected) => ToolState::Denied,
                _ => ToolState::Failed,
            },
            op,
            result: visible::name_plain(&shown::result(c, got).unwrap_or_default()),
            count: (got.ok)
                .then(|| Tally::told(&c.name, &c.arguments, &got.text))
                .flatten(),
            ms: u64::try_from(took.as_millis()).ok(),
            code: (Op::of(&c.name) == Op::Cmd)
                .then(|| exit_code(&got.text))
                .flatten(),
            change,
            detail: detail.is_some(),
        };
        if let Some(detail) = detail {
            self.look.works.add(r.call, detail);
        }
        end
    }

    fn touched(&self, c: &Change) -> (Op, Touched, Detail) {
        use omk_agent::ChangeKind as Kind;
        let clean = |t: &str| self.look.desk.tools.clean(t);
        let rows = compare::change(&c.what, &clean, self.strings);
        let change = Touched {
            path: seen::name(c.changed(), &clean),
            added: rows.added,
            removed: rows.removed,
        };
        // 기록은 이 알림보다 먼저 남는다. 기록하지 못했으면 앞의 것이 남아 있다.
        let last = self.look.desk.store().all().last().cloned();
        let of = last.filter(|e| e.path == c.changed()).and_then(Blobs::of);
        match c.what {
            Kind::New(_) => (Op::Make, change, Detail::Rows(rows, of)),
            Kind::Edit(_) => (Op::Edit, change, Detail::Rows(rows, of)),
            Kind::Delete(_) | Kind::Unlink => (Op::Delete, change, Detail::Gone),
        }
    }

    /// 연결이 달라졌으면 알린다.
    fn tell_link(&mut self) {
        let now = linked(&self.reached);
        if now != self.link {
            self.link = now;
            self.out.update(Update::Link(now));
        }
    }

    fn say(&self, k: &'static str, args: Vec<String>) -> Update {
        let args = args.into_iter().map(Text::Raw).collect();
        Update::Note(self.strings.text(&Text::Key(k, args)).into())
    }

    /// 화면이 보일 것이 없으면 `None`. 이름의 겹친 빈칸은 확인 창처럼 드러낸다 — 화면은 이어진 빈칸을 하나로 그린다.
    fn owned(&mut self, e: &Event<'_>) -> Option<Update> {
        Some(match e {
            Event::TurnEnd => Update::TurnEnd,
            Event::ToolStart(c) => {
                self.calls += 1;
                self.running.push(Running {
                    id: c.id.clone(),
                    call: self.calls,
                    from: Instant::now(),
                    waited: self.asks.waited(),
                });
                self.ran_command |= ["exec", "server"].contains(&c.name.as_str());
                Update::ToolStart {
                    call: self.calls,
                    op: Op::of(&c.name),
                    name: visible::name_plain(&c.name),
                    shown: line(c, &|t| self.look.desk.tools.clean(t)),
                    whole: whole(c, &|t| self.look.desk.tools.clean(t)),
                    since: now_ms(),
                }
            }
            Event::ToolEnd(c, r) => {
                let at = self.running.iter().rposition(|r| r.id == c.id)?;
                let running = self.running.remove(at);
                Update::ToolEnd {
                    call: running.call,
                    end: self.ended(running, c, r),
                }
            }
            Event::Changed(c) => {
                let touched = self.touched(c);
                let path = touched.1.path.clone();
                self.changed = Some(touched);
                Update::Changed {
                    path,
                    kind: counted(c),
                }
            }
            Event::Used(n) => Update::Used(*n),
            Event::Todo(items) => listed(items),
            Event::Waiting(secs) => self.say(key!("chat.waiting"), vec![secs.to_string()]),
            Event::Summarizing => self.say(key!("chat.summarizing"), vec![]),
            Event::Compacted(c) => self.say(
                key!("chat.compacted"),
                vec![c.before.to_string(), c.after.to_string()],
            ),
            Event::NotSaved(why) => self.say(key!("chat.notSaved"), vec![visible::line(why)]),
            Event::Task(name, inner) => {
                // 하위 에이전트의 글과 쓴 양은 부모가 받는다.
                if matches!(inner, Event::Text(_) | Event::TurnEnd | Event::Used(_)) {
                    return None;
                }
                Update::Task {
                    name: visible::name_plain(name),
                    inner: Box::new(self.owned(inner)?),
                }
            }
            _ => return None,
        })
    }
}

fn linked(reached: &Reached) -> Linked {
    match reached.now() {
        Reach::Unknown => Linked::Unknown,
        Reach::Ok => Linked::Ok,
        Reach::Refused => Linked::Refused,
        Reach::Down => Linked::Down,
    }
}

fn listed(items: &[TodoItem]) -> Update {
    Update::Todo(todos(items))
}

pub(crate) fn todos(items: &[TodoItem]) -> Vec<Todo> {
    let one = |i: &TodoItem| Todo {
        state: match i.state {
            omk_agent::TodoState::Pending => TodoState::Pending,
            omk_agent::TodoState::Doing => TodoState::Doing,
            omk_agent::TodoState::Done => TodoState::Done,
        },
        text: visible::line(&i.text),
    };
    items.iter().map(one).collect()
}

/// 바뀐 파일 목록에 보일 수 — 확인 창의 줄 수와 같다.
pub(crate) fn counted(c: &Change) -> ChangeKind {
    use omk_agent::ChangeKind as Kind;
    let n = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    match &c.what {
        Kind::New(_) => ChangeKind::New {
            lines: n(changed::lines(&c.what).0.len()),
        },
        Kind::Edit(_) => {
            let (added, removed) = ask::count(&changed::lines(&c.what).0);
            ChangeKind::Edit {
                added: n(added),
                removed: n(removed),
            }
        }
        Kind::Delete(_) => ChangeKind::Delete,
        Kind::Unlink => ChangeKind::Unlink,
    }
}

impl Progress for Screen<'_> {
    fn show(&mut self, e: &Event<'_>) {
        self.tell_link();
        if let Event::Text(t) = e {
            self.out.text(t);
        } else if let Some(u) = self.owned(e) {
            self.out.update(u);
        }
        let ended = match e {
            Event::Task(_, inner) => inner,
            e => e,
        };
        if matches!(ended, Event::ToolEnd(..)) {
            let now = Count::of(&self.look.desk);
            if now != self.counted {
                self.counted = now;
                self.out.update(Update::Tools(now));
            }
        }
    }

    fn close_line(&mut self) {}
}

/// 하던 일을 버리게 한 것.
enum Cut {
    Stop,
    Open(Box<Open>),
    /// 끈을 놓았다.
    End,
}

/// 일이 끝나거나 버릴 때까지. 그동안 모인 글을 내보낸다. 도는 동안 온 질문은 받지 않는다.
async fn until<T>(
    rx: &mut UnboundedReceiver<Cmd>,
    asks: &Asks,
    work: impl Future<Output = T>,
) -> Result<T, Cut> {
    let got = first(rx, &asks.out, work).await;
    if matches!(got, Err(Cut::Stop | Cut::Open(_))) {
        asks.heard();
    }
    got
}

/// [`until`] 의 몸 — 돌아왔을 때 `work` 는 이미 버려져 있다.
async fn first<T>(
    rx: &mut UnboundedReceiver<Cmd>,
    out: &Out,
    work: impl Future<Output = T>,
) -> Result<T, Cut> {
    let mut work = pin!(work);
    let mut tick = interval(GATHER);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            c = rx.recv() => match c {
                None => return Err(Cut::End),
                Some(Cmd::Stop) => return Err(Cut::Stop),
                Some(Cmd::Open(o)) => return Err(Cut::Open(o)),
                Some(Cmd::Send(_) | Cmd::Undo(_)) => {}
            },
            r = &mut work => return Ok(r),
            _ = tick.tick() => out.gate().flush(),
        }
    }
}

/// 패닉을 값으로 — 도는 질문이 패닉해도 띄운 것을 닫을 수 있게.
async fn guarded<T>(work: impl Future<Output = T>) -> Option<T> {
    let mut work = pin!(work);
    poll_fn(
        |cx| match catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(cx))) {
            Ok(Poll::Ready(v)) => Poll::Ready(Some(v)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(_) => Poll::Ready(None),
        },
    )
    .await
}

async fn serve(
    args: &Args,
    rx: &mut UnboundedReceiver<Cmd>,
    out: &Arc<Out>,
    asks: &Arc<Asks>,
    look: &Slot,
) {
    let mut next = None;
    // 앞 세션을 닫으며 끈 서버 — 다음 세션이 열리거나 열지 못했을 때 한 번 말한다.
    let mut gone = Vec::new();
    loop {
        let open = match next.take() {
            Some(open) => open,
            None => match rx.recv().await {
                None => return,
                Some(Cmd::Open(open)) => {
                    asks.heard();
                    open
                }
                Some(Cmd::Stop) => {
                    asks.heard();
                    continue;
                }
                Some(Cmd::Send(_) | Cmd::Undo(_)) => continue,
            },
        };
        match talk(args, *open, rx, out, asks, look, &mut gone).await {
            Cut::Stop => tell_gone(out, &args.strings, &mut gone),
            Cut::Open(open) => next = Some(open),
            Cut::End => return,
        }
    }
}

/// 대화 하나 — 열고, 질문을 차례로 돌리고, 닫는다. [`Cut::Stop`] 은 열지 못한 것이다. `gone` 은 앞 세션과 함께 꺼진 서버이고, 닫을 때는 이 세션의
/// 것을 담는다.
async fn talk(
    args: &Args,
    open: Open,
    rx: &mut UnboundedReceiver<Cmd>,
    out: &Arc<Out>,
    asks: &Arc<Asks>,
    look: &Slot,
    gone: &mut Vec<String>,
) -> Cut {
    let notes = Arc::new(Told {
        out: Arc::clone(out),
        strings: args.strings.clone(),
        opening: Mutex::new(Some(Vec::new())),
    });
    let find = Arc::clone(&args.key);
    let to = open.provider.clone();
    // 기다리는 동안에도 멈추기와 끝내기를 듣는다. 버린 뒤에 온 키는 아무도 받지 않고 지워진다.
    let own = match until(rx, asks, spawn_blocking(move || find(&to))).await {
        Ok(Ok(Ok(own))) => own,
        Ok(Ok(Err(why))) => return failed(out, why.into()),
        // 찾다가 패닉했다.
        Ok(Err(_)) => return Cut::End,
        Err(cut) => return unopened(out, cut),
    };
    let env = |name: &str| std::env::var(name).ok();
    let mut secrets = known_secrets(
        &args.ctx,
        &providers::load(&args.ctx.dir),
        config::load(&args.ctx.dir).as_ref(),
        &env,
        &*notes,
    );
    secrets.extend(open.hide.iter().map(|s| s.expose().to_owned()));
    // 새 답에서는 `Desk` 가 이 연결의 키를 스스로 더해 가린다. 앞의 글은 여기서 더해야 한다.
    let known = own.iter().map(|k| k.expose().to_owned());
    let known = secrets.iter().cloned().chain(known).collect();
    let hide = hiding(&args.ctx, &open.folder, known, &env, &Quiet);
    let past = !matches!(open.start, Start::New);
    let given = Given {
        front: Arc::new(Window {
            asks: Arc::clone(asks),
            abandoned: args.strings.get(key!("chat.abandoned")).to_owned(),
            agreed: Mutex::new(open.agreed),
        }),
        notes: Arc::clone(&notes) as Arc<dyn Notes>,
        key: Box::new(move |_| Ok(own.as_ref().map(|k| k.expose().to_owned()))),
        env: Box::new(env),
        // 앱의 대화는 언제나 묻고 언제나 가둔다 — 환경 변수로 바뀌지 않는다.
        auto_approve: false,
        sandbox: true,
        max_steps: MAX_STEPS,
        around: None,
    };
    let provider = visible::line(&open.provider.name);
    let wants = Wants {
        start: open.start,
        ..Wants::default()
    };
    let link = Link::Direct(open.provider);
    let made = Desk::new(&args.ctx, given, &open.folder, wants, link, secrets);
    let mut desk = match until(rx, asks, made).await {
        Ok(Ok(desk)) => desk,
        Ok(Err(why)) => return failed(out, notes.reason(why)),
        Err(cut) => return unopened(out, cut),
    };
    let begun = until(rx, asks, guarded(desk.begin(true))).await;
    let mut session = match begun {
        Ok(Some(Ok(session))) => session,
        Ok(Some(Err(why))) => {
            close(&desk).await;
            return failed(out, notes.reason(why));
        }
        Ok(None) => {
            close(&desk).await;
            return Cut::End;
        }
        Err(cut) => {
            close(&desk).await;
            return unopened(out, cut);
        }
    };
    let reader = Look::new(session.look(), args.strings.clone(), Handle::current());
    let mut calls = 0;
    if past {
        let said;
        let clean = |t: &str| reader.desk.tools.clean(&hide(t));
        (said, calls) = told(
            &session.talk,
            &session.store(),
            &reader.works,
            &hide,
            &clean,
        );
        let end = args.strings.get(key!("chat.past.end")).to_owned();
        let ended = session.talk.last_finish().map(Finished::from);
        out.send(Msg::Past(said, end, ended));
    }
    let at = branch(&session.tools).await;
    reader
        .branch
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone_from(&at);
    let away = desk.away().map(|h| visible::line(&session.tools.clean(h)));
    let host = where_it_is(away);
    let link = linked(&desk.reached());
    let lent = Lent(look);
    look.set(Some(reader.clone()));
    let counted = Count::of(&reader.desk);
    let called = CalledNames::of(desk.called_names(), &|t| session.tools.clean(t));
    out.send(Msg::Opened(Head {
        folder: visible::line(desk.folder()),
        name: visible::line(last_name(desk.folder())),
        short: visible::line(&desk.short_folder()),
        branch: at,
        sandbox: match session.tools.commands() {
            Commands::Confined => Sandbox::On,
            Commands::Loose => Sandbox::Off,
            Commands::Refused => Sandbox::None,
        },
        tools: counted,
        provider,
        host,
        link,
        model: visible::line(&session.opts().model),
        context: session.opts().context_tokens,
        lines: notes.opened(),
        id: session.id.clone(),
        called,
    }));
    // 앞의 글이 이미 자리를 쓴다. 쓴 양은 답이 도는 동안에만 오므로, 다음 질문까지 0% 로 보이지 않게 먼저 알린다.
    if past {
        out.update(Update::Used(desk.usage(&mut session)));
    }
    tell_gone(out, &args.strings, gone);
    // 이어 연 대화가 남긴 것.
    let left = session.talk.todos();
    if !left.is_empty() {
        out.update(listed(left));
    }
    let tools = Arc::clone(&session.tools);
    let asked = questions(
        &desk,
        &mut session,
        (&notes, &reader, calls),
        link,
        asks,
        rx,
    );
    // 같은 태스크에서 지켜본다 — 닫은 뒤에 늦은 말이 다음 세션으로 가지 않는다.
    let cut = tokio::select! {
        biased;
        cut = asked => cut,
        never = watch_servers(&tools, out) => match never {},
    };
    let up = shown(&tools, &tools.servers_up().await);
    drop(lent);
    // 닫지 못했으면 껐다고 하지 않는다.
    if close(&desk).await && matches!(cut, Cut::Open(_)) {
        *gone = up;
    }
    cut
}

/// 떠 있는 서버가 달라질 때마다 알린다.
async fn watch_servers(tools: &Tools, out: &Out) -> Infallible {
    let mut up = Vec::new();
    loop {
        up = tools.servers_changed(&up).await;
        out.update(Update::Servers(shown(tools, &up)));
    }
}

/// 화면에 보일 서버의 이름. 도구의 줄과 같게 보인다.
fn shown(tools: &Tools, names: &[String]) -> Vec<String> {
    names.iter().map(|n| tools.clean(n)).collect()
}

/// 앞 세션과 함께 꺼진 서버를 한 번 말한다. 세션 파일에는 남지 않는다.
fn tell_gone(out: &Out, s: &Strings, gone: &mut Vec<String>) {
    if gone.is_empty() {
        return;
    }
    let names = Text::Raw(std::mem::take(gone).join(", "));
    let text = Text::Key(key!("chat.servers.gone"), vec![names]);
    out.update(Update::ServersGone(s.text(&text).into()));
}

/// 저장된 대화의 앞의 글과 한 일. 내용은 살아 있는 대화와 같은 한도로 `works` 에 담고, 쓴 호출의 수를 함께 돌려준다. 읽기만 하므로 열지 않은 대화에도 쓴다.
///
/// `hide` 는 글에, `clean` 은 도구의 인자와 결과에 건다. 저장할 때 이미 가렸으나, 그 뒤에 알게 된 비밀은 여기서 가려진다.
pub(crate) fn told(
    talk: &Conversation,
    store: &UndoStore,
    works: &Works,
    hide: &dyn Fn(&str) -> String,
    clean: &dyn Fn(&str) -> String,
) -> (Vec<Said>, u64) {
    let (mut calls, mut question, mut entries) = (0, 0, Vec::new());
    let one = |(t, finish): (Once<'_>, Option<Finish>)| match t {
        // 친 글과 채운 글 — 채운 글도 아는 비밀을 가리고 숨은 글자를 드러낸다.
        Once::Asked {
            typed,
            filled,
            skill,
        } => Said::Question {
            text: hide(typed),
            filled: filled
                .filter(|f| *f != typed)
                .map(|f| visible::page(&hide(f))),
            skill: skill.map(|id| visible::line(&hide(id))),
        },
        Once::Said(Speaker::User, text) => Said::Question {
            text: hide(text),
            filled: None,
            skill: None,
        },
        // 흐르는 답과 같게 — 숨은 글자와 글 방향 문자를 드러낸다.
        Once::Said(Speaker::Model, text) => Said::Answer(visible::page(&hide(text)), finish),
        Once::Called(c) => {
            if c.question != question {
                question = c.question;
                entries = store.of(question);
            }
            calls += 1;
            let (name, arguments) = (&c.call.name, &c.call.arguments);
            let end = c.result.map(|text| {
                let (end, detail) =
                    work::revived(name, arguments, text, c.settled, &mut entries, clean);
                if let Some(detail) = detail {
                    works.add(calls, detail);
                }
                end
            });
            let end = end.ok_or(match c.finish {
                Some(Finish::Stopped) => ToolState::Stopped,
                Some(Finish::Failed | Finish::Halted(_)) => ToolState::Failed,
                _ => ToolState::Unknown,
            });
            Said::Tool {
                call: calls,
                depth: u8::from(c.inner),
                op: Op::of(name),
                name: visible::name_plain(name),
                shown: line(c.call, clean),
                whole: whole(c.call, clean),
                end,
            }
        }
    };
    let said = talk.told_with_finish().into_iter().map(one).collect();
    (said, calls)
}

/// 도구의 줄에 보일 인자 — 도는 중에도, 다시 열어도 같은 글이다.
fn line(c: &ToolCall, clean: &dyn Fn(&str) -> String) -> String {
    let call = ToolCall {
        arguments: clean(&c.arguments),
        ..c.clone()
    };
    line_of(Op::of(&c.name), shown::args(&call))
}

/// 다른 화면에 보일 인자의 자르지 않은 글. 이스케이프를 푼 뒤에 가린다 — 이스케이프된 채로는 비밀이 비밀로 보이지 않고, 풀기 전에 가리면
/// JSON 이 깨질 수 있다.
fn whole(c: &ToolCall, clean: &dyn Fn(&str) -> String) -> String {
    clean(&shown::whole(c))
}

/// [`whole`] 을 가린 글로 만든 도구의 줄. 가린 뒤에 자르므로 비밀의 앞부분만 남지 않는다.
pub(crate) fn away_line(op: Op, hidden: &str) -> String {
    line_of(op, shown::cut(hidden))
}

fn line_of(op: Op, args: String) -> String {
    // `grep`·`files` 는 모델이 고르는 말이다. 무엇을 찾는지만 보인다.
    let args = match op {
        Op::Find => match args.split_once(' ').unwrap_or((&args, "")) {
            // 폴더 전체의 파일을 찾는 것이다. 찾는 말이 `.` 인 `grep` 과 다르다.
            ("files", ".") => "",
            ("grep" | "files", rest) => rest,
            _ => &args,
        },
        _ => &args,
    };
    visible::name_plain(args)
}

/// 이 PC 면 `local`. 이름이 `local` 인 다른 PC 는 끝에 점을 찍는다 — DNS 에서 같은 이름을 뜻하고, 이 PC 로 읽히지 않는다.
pub(crate) fn where_it_is(away: Option<String>) -> String {
    match away {
        None => "local".to_owned(),
        Some(host) if host == "local" => "local.".to_owned(),
        Some(host) => host,
    }
}

/// 경로의 끝 이름 — 뿌리면 그대로다.
pub(crate) fn last_name(folder: &str) -> &str {
    let last = std::path::Path::new(folder).file_name();
    last.and_then(|n| n.to_str()).unwrap_or(folder)
}

/// 이름은 받은 글이다 — 아는 비밀을 가리고, 숨은 글자와 방향 문자를 드러낸다.
async fn branch(tools: &Tools) -> Option<String> {
    let name = tools.branch().await?;
    Some(visible::line(&tools.clean(&name)))
}

/// 화면에 알린 것과 다를 때만 다시 알린다.
fn tell_branch(look: &Look, out: &Out, now: Option<String>) {
    let mut told = look.branch.lock().unwrap_or_else(PoisonError::into_inner);
    if *told != now {
        told.clone_from(&now);
        out.update(Update::Branch(now));
    }
}

fn failed(out: &Out, why: Line) -> Cut {
    out.send(Msg::Failed(why));
    Cut::Stop
}

/// 여는 동안 버렸다. 다시 여는 것이면 앞의 것은 말없이 버린다.
fn unopened(out: &Out, cut: Cut) -> Cut {
    if matches!(cut, Cut::Stop) {
        out.send(Msg::Failed(Line::default()));
    }
    cut
}

/// 띄운 서버와 명령을 닫는다. 닫히지 않는 것은 런타임과 함께 버린다. 다 닫았으면 참이다.
async fn close(desk: &Desk<'_>) -> bool {
    matches!(timeout(CLOSE, guarded(desk.close())).await, Ok(Some(())))
}

/// 질문 하나의 끝 — 거절한 것과 스킬을 읽지 못한 것은 묻지 않은 것이다.
enum Turn {
    Done(Whole),
    Refused,
    Unread,
    Failed(Stop),
}

/// 질문을 차례로 돌린다. 다른 대화를 열거나 끝낼 때까지. `link` 는 화면에 알린 연결이다 — 달라졌을 때만 다시 알린다.
async fn questions(
    desk: &Desk<'_>,
    session: &mut Session,
    (notes, look, calls): (&Told, &Look, u64),
    link: Linked,
    asks: &Arc<Asks>,
    rx: &mut UnboundedReceiver<Cmd>,
) -> Cut {
    let out = &*notes.out;
    let mut screen = Screen {
        out,
        strings: &notes.strings,
        asks,
        look,
        calls,
        running: Vec::new(),
        changed: None,
        ran_command: false,
        reached: desk.reached(),
        link,
        counted: Count::of(&look.desk),
    };
    loop {
        let text = match rx.recv().await {
            None => return Cut::End,
            Some(Cmd::Open(open)) => {
                asks.heard();
                return Cut::Open(open);
            }
            // 멈추기와 끝이 엇갈렸다.
            Some(Cmd::Stop) => {
                asks.heard();
                continue;
            }
            Some(Cmd::Send(text)) => text,
            Some(Cmd::Undo(redo)) => {
                let Some((end, cut)) = undo_files(session, notes, asks, redo, rx).await else {
                    return Cut::End;
                };
                out.done(end, false, Whole::Unknown);
                match cut {
                    Some(cut) => return cut,
                    None => continue,
                }
            }
        };
        screen.running.clear();
        screen.changed = None;
        screen.ran_command = false;
        tell_branch(look, out, branch(&session.tools).await);
        // 판정은 언제나 여기서 한다 — 첫 질문이면 폴더를 열고 허락을 받은 뒤에야 이름을 안다. 모르는 이름과 읽지 못한 스킬은 모델에
        // 묻지 않고 알린다.
        let strings = &notes.strings;
        let turn = async {
            let begun = Began::at(unix_now());
            let filled = match desk.called(session, &text).await {
                Ok(Called::Plain) => None,
                Ok(Called::Filled(f)) => Some(f),
                Ok(other) => {
                    if let Some(line) = refused(&other, &text, strings) {
                        out.update(Update::Note(line));
                    }
                    return Turn::Refused;
                }
                Err(why) => {
                    let clean = |t: &String| session.tools.clean(t);
                    let why = Notice {
                        given: why.given.iter().map(clean).collect(),
                        text: clean(&why.text),
                        ..why
                    };
                    let words = said::told(&why).unwrap_or_else(|| Words {
                        text: Text::key(key!("chat.called.skillUnread")),
                        given: vec![Beside::Got(None, why.text)],
                    });
                    let line = strings.line(&words);
                    out.update(Update::Error(line, None));
                    return Turn::Unread;
                }
            };
            let asked = match filled {
                None => desk.ask(session, &text, begun, &mut screen).await,
                Some(f) => {
                    if f.shell {
                        let k = if f.skill.is_some() {
                            key!("chat.called.shellSkill")
                        } else {
                            key!("chat.called.shellCommand")
                        };
                        out.update(Update::Note(strings.get(k).into()));
                    }
                    // 질문 조각에는 친 글이 있고, 채운 글은 접어 보일 것으로 붙인다.
                    out.update(Update::Filled {
                        filled: (f.question != f.typed)
                            .then(|| visible::page(&session.tools.clean(&f.question))),
                        skill: f
                            .skill
                            .as_deref()
                            .map(|id| visible::line(&session.tools.clean(id))),
                    });
                    desk.ask_called(session, f, begun, &mut screen).await
                }
            };
            match asked {
                Ok(whole) => Turn::Done(whole),
                Err(why) => Turn::Failed(why),
            }
        };
        let ended = until(rx, asks, guarded(turn)).await;
        // 까닭보다 먼저 — 키를 거절당했다는 글 옆에 이어졌다고 보이지 않게.
        screen.tell_link();
        let mut whole = Whole::Unknown;
        let (end, cut) = match ended {
            Ok(Some(Turn::Done(all))) => {
                whole = all;
                (End::Finished, None)
            }
            // 까닭은 앞서 `Update::Error` 로 갔다.
            Ok(Some(Turn::Refused)) => (End::Refused, None),
            Ok(Some(Turn::Unread)) => (End::Failed, None),
            Ok(Some(Turn::Failed(why))) => {
                let action = match &why {
                    Stop::Named(s) => said::action(s.name),
                    _ => None,
                };
                out.update(Update::Error(notes.reason(why), action));
                (End::Failed, None)
            }
            // 대화가 어떤 꼴로 남았는지 모른다 — 스레드를 끝내고 `Closed` 로 알린다.
            Ok(None) => return Cut::End,
            Err(Cut::Stop) => (End::Stopped, None),
            Err(cut) => (End::Stopped, Some(cut)),
        };
        tell_branch(look, out, branch(&session.tools).await);
        out.done(end, screen.ran_command, whole);
        if let Some(cut) = cut {
            return cut;
        }
    }
}

/// 바꿀 파일이 있으면 물은 뒤 그 계획대로 한다. 허락한 뒤에는 멈추지 않는다 — 도중에 버리면 바꾼 파일이 기록되지 않는다. 패닉하면 `None`.
async fn undo_files(
    session: &mut Session,
    notes: &Told,
    asks: &Arc<Asks>,
    redo: bool,
    rx: &mut UnboundedReceiver<Cmd>,
) -> Option<(End, Option<Cut>)> {
    let out = &*notes.out;
    let s = &notes.strings;
    let Some(plan) = guarded(undo::plan(session, redo)).await? else {
        let none = match redo {
            true => key!("undo.none.redo"),
            false => key!("undo.none"),
        };
        out.update(Update::Note(s.get(none).into()));
        return Some((End::Undone, None));
    };
    if plan.writes() {
        let steps = plan.steps().to_vec();
        let earlier = plan.earlier();
        let ask = Ask::Undo {
            redo,
            earlier,
            steps,
        };
        let mut waiting = asks.ask(None, ask);
        match until(rx, asks, waiting.answer()).await {
            Ok(Answer::Yes) => {}
            Ok(_) => return Some((End::Undone, None)),
            Err(Cut::Stop) => return Some((End::Stopped, None)),
            Err(cut) => return Some((End::Stopped, Some(cut))),
        }
    }
    let done = guarded(undo::run(session, plan)).await?;
    let (files, text) = seen::undone(done, redo, &|t| session.tools.clean(t), s);
    out.update(Update::Undone { redo, files, text });
    Some((End::Undone, None))
}

/// 화면의 시계와 견줄 지금.
fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok();
    now.and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or_default()
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::l10n::Lang;
    use omk_desk::front::Said;

    /// 모르는 이름은 경로로 적는 법까지 알리고, 내장 이름은 단추를 쓰라고 한다. 물을 것은 거절하지 않는다.
    #[test]
    fn unknown_and_builtin_names_are_refused_before_asking() {
        let ko = Strings::new(Lang::Ko);
        let unknown = refused(&Called::Unknown("/없음 a".into()), "/없음 a", &ko).unwrap();
        assert!(unknown.text.contains("/없음"), "{unknown:?}");
        assert!(unknown.text.contains("/tmp/"), "{unknown:?}");
        let builtin = refused(&Called::Builtin, "/undo 지금", &ko).unwrap();
        assert!(builtin.text.contains("단추"), "{builtin:?}");
        assert!(refused(&Called::Plain, "/etc/hosts 를 봐줘", &ko).is_none());
        let en = Strings::new(Lang::En);
        let unknown = refused(&Called::Unknown("/nope".into()), "/nope", &en).unwrap();
        assert!(unknown.text.contains("/nope") && unknown.text.contains("/tmp/"));
        assert!(!unknown.text.contains("chat.called"), "{unknown:?}");
    }

    /// 이름이 `local` 인 서버를 이 PC 라고 하지 않는다.
    #[test]
    fn a_server_named_local_is_not_this_pc() {
        assert_eq!(where_it_is(None), "local");
        assert_eq!(where_it_is(Some("local".into())), "local.");
        assert_eq!(where_it_is(Some("api.example".into())), "api.example");
    }

    /// 끝은 모아 둔 글을 다 보낸 뒤에 가고, 그것까지 센 수를 싣는다. 다음 차례의 수에 넘어가지 않는다.
    #[test]
    fn the_end_counts_the_text_still_held() {
        let heard = Arc::<Mutex<Vec<Msg>>>::default();
        let to = Arc::clone(&heard);
        let out = Out(Mutex::new(Gate {
            sink: Some(Box::new(move |m| to.lock().unwrap().push(m))),
            text: String::new(),
            said: 0,
        }));
        let done = |said| Msg::Done {
            end: End::Stopped,
            ran_command: false,
            whole: Whole::Unknown,
            said,
        };
        let text = |t: &str| Msg::Update(Update::Text(t.into()));
        out.text("보낸 것");
        out.update(Update::TurnEnd);
        out.text("모은 것");
        out.done(End::Stopped, false, Whole::Unknown);
        out.done(End::Stopped, false, Whole::Unknown);
        let want = [
            text("보낸 것"),
            Msg::Update(Update::TurnEnd),
            text("모은 것"),
            done("보낸 것모은 것".len()),
            done(0),
        ];
        assert_eq!(*heard.lock().unwrap(), want);
    }

    #[test]
    fn terminal_words_do_not_reach_the_app() {
        let told = Told {
            out: Arc::new(Out(Mutex::new(Gate {
                sink: None,
                text: String::new(),
                said: 0,
            }))),
            strings: Strings::new(Lang::En),
            opening: Mutex::new(Some(Vec::new())),
        };
        told.info("model", "모델: m");
        let trust = || Said::new("folder_trust", &["까닭"], "trust.json: 까닭");
        told.warned(trust());
        told.warned(trust());
        told.warn("settings", "\x1b[33m받은 글\x1b[0m");
        told.info("auto_edit", "--ask-edit");
        assert_eq!(told.reason(Stop::Exit(1)), "받은 글".into());
        let lines = told.opened();
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(lines[0].given[0].text, "까닭");
        assert_eq!(lines[1], "받은 글".into());
        assert_eq!(lines[2].text, told.strings.get("chat.autoEdit"));
        let limit = Said::new("step_limit", &[], "--max-steps").into();
        assert!(!told.reason(limit).text.contains("--"));
    }

    /// 작은 창에서 굴리지 않고 보이는 것은 앞의 것뿐이다.
    #[test]
    fn data_leaving_this_pc_is_told_first() {
        let told = Told {
            out: Arc::new(Out(Mutex::new(Gate {
                sink: None,
                text: String::new(),
                said: 0,
            }))),
            strings: Strings::new(Lang::En),
            opening: Mutex::new(Some(Vec::new())),
        };
        for name in [
            "folder_unasked",
            "remote",
            "short_key",
            "external_subagent",
            "remote_talk",
        ] {
            told.warned(Said::new(name, &["값"], name));
        }
        let lines: Vec<_> = told.opened().into_iter().map(|l| l.text).collect();
        let want = [
            "said.remote",
            "said.remoteSubagent",
            "said.remoteTalk",
            "said.folderUnasked",
            "said.needsCli",
            "said.shortKey",
        ];
        assert_eq!(lines, want.map(|k| told.strings.get(k)));
    }

    #[tokio::test]
    async fn an_early_question_longer_than_a_screen_is_not_asked() {
        use omk_desk::early::{Runs, Server};
        use omk_desk::received_mcp::Source;

        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        let sink: Sink = Box::new(move |m| {
            if let Msg::Ask { id, .. } = m {
                seen.lock().unwrap().push(id);
            }
        });
        let window = Window {
            asks: Arc::new(Asks {
                waits: Mutex::default(),
                out: Arc::new(Out(Mutex::new(Gate {
                    sink: Some(sink),
                    text: String::new(),
                    said: 0,
                }))),
            }),
            abandoned: String::new(),
            agreed: Mutex::default(),
        };
        let server = |args: usize| {
            Early::Mcp(Server {
                source: Source::Project,
                name: "s".into(),
                runs: Runs::Local {
                    command: vec!["a-long-argument".into(); args],
                    folder: None,
                },
                written: Vec::new(),
                vars: Vec::new(),
            })
        };
        // 물으면 답을 기다린다 — 기다리지 않고 바로 끝나야 한다.
        let said = tokio::select! {
            biased;
            said = window.early(server(500)) => said,
            () = std::future::ready(()) => panic!("한 화면을 넘는데 물었다"),
        };
        assert_eq!(said, None);
        assert!(asked.lock().unwrap().is_empty());
        for (answer, allowed) in [(Answer::Yes, true), (Answer::No, false)] {
            let answered = async {
                let id = asked.lock().unwrap().pop().unwrap();
                window.asks.take(id).unwrap().send(answer).unwrap();
            };
            let (said, ()) = tokio::join!(biased; window.early(server(1)), answered);
            assert_eq!(said, Some(allowed));
        }
    }
}
