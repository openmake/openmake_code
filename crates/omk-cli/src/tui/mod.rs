//! 로컬 에이전트 대화형의 전체 화면. 명령과 턴은 줄 단위 대화형(`repl`)의 것을 그대로 쓰고, 여기서는 보이는 것과 받는 것만 바꾼다.
//!
//! 화면에 닿는 길은 하나다([`Msg`]) — 진행(`Progress`), 확인(`ask`), 그리고 누가 찍든 `out` 을 지나는 줄. 상태(`app`)와 그리기(`draw`)는
//! 터미널 없이 돌고, 터미널을 만지는 것은 `term` 뿐이다.

mod app;
mod complete;
mod draw;
mod input;
pub(crate) mod setup;
mod talk;
mod term;
#[cfg(test)]
mod tests;
mod text;

use std::future::Future;
use std::io::IsTerminal;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use omk_agent::{Access, Event, Speaker, Told, Tools};
use omk_bridge_host::visible;
use tokio::sync::{mpsc, oneshot};
use tokio::time::sleep_until;

use crate::context::Stop;
use crate::link::Link;
use crate::repl::{self, Input};
use crate::run::{SIGINT_EXIT, Signals};
use crate::screen::{note, todo_line, tool_line};
use crate::{change_confirm, out, tty};
use app::{Act, App, Status};
use omk_desk::desk::{Desk, Session};
use omk_desk::front::Progress;
use omk_desk::shown;
use term::{Full, Keys};

/// 글이 쏟아질 때 다시 그리는 간격.
const FRAME: Duration = Duration::from_millis(33);
/// 도는 서버를 다시 보는 간격.
const SERVERS_EVERY: Duration = Duration::from_secs(1);
/// 하위 에이전트의 진행을 들여 쓰는 칸.
const NESTED: usize = 4;

/// 확인 하나 — 글은 이미 보이는 꼴이다.
pub(crate) struct Ask {
    /// 첫 줄은 무엇을 묻는지, 그 아래는 내용의 전문.
    pub(crate) what: String,
    pub(crate) yes: &'static str,
    /// 한꺼번에 허용하는 범위 — 내놓지 않으면 `None`.
    pub(crate) all: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Yes,
    All,
    No,
}

/// 화면에 닿는 것.
pub(crate) enum Msg {
    /// CLI 의 문구(색 표시가 들 수 있다).
    Said(String),
    /// 진행 문구와 들여쓰기.
    Note(String, usize),
    /// 모델의 답 한 토막.
    Text(String),
    TurnEnd,
    ToolStart(String, usize),
    ToolEnd(String),
    Used(usize),
    /// 할 일 한 줄 — 비었으면 줄을 두지 않는다.
    Todo(String),
    /// 묻지 않고 바꾼 것의 요약과 접어 둘 줄들.
    Changed(String, Vec<String>),
    Ask(Ask, oneshot::Sender<Answer>),
}

pub(crate) type Wire = mpsc::UnboundedSender<Msg>;
pub(crate) type Wires = (Wire, mpsc::UnboundedReceiver<Msg>);

pub(crate) fn channel() -> Wires {
    mpsc::unbounded_channel()
}

/// 화면에 묻는다. 화면이 끝났거나 답하지 않고 닫았으면 거절이다.
pub(crate) async fn ask(wire: &Wire, ask: Ask) -> Answer {
    let (tx, rx) = oneshot::channel();
    if wire.send(Msg::Ask(ask, tx)).is_err() {
        return Answer::No;
    }
    rx.await.unwrap_or(Answer::No)
}

/// 전체 화면을 그릴 수 있는 터미널인가. `term` 은 `TERM` — Windows 콘솔에는 없다.
fn drawable(term: Option<&str>, off: Option<&str>) -> bool {
    let known = match term {
        None | Some("") => cfg!(windows),
        Some(t) => t != "dumb",
    };
    known && off != Some("1")
}

/// 입력과 출력이 모두 터미널이고 끄지(`NO_TUI=1`) 않았는가.
pub(crate) fn usable() -> bool {
    let var = |k: &str| std::env::var(k).ok();
    tty::interactive()
        && std::io::stdout().is_terminal()
        && drawable(var("TERM").as_deref(), var("NO_TUI").as_deref())
}

/// 에이전트의 진행을 화면으로 — 줄 단위 화면(`Screen`)과 같은 문구다.
struct Feed(Wire);

impl Feed {
    fn send(&self, m: Msg) {
        // 화면이 끝났으면 보일 곳이 없다.
        let _ = self.0.send(m);
    }

    fn progress(&self, e: &Event<'_>, indent: usize) {
        match e {
            Event::ToolStart(c) => {
                let line = format!("\x1b[2m· {}\x1b[0m", shown::call(c));
                self.send(Msg::ToolStart(line, indent));
            }
            Event::ToolEnd(c, r) => self.send(Msg::ToolEnd(tool_line(c, r))),
            Event::Todo(items) => self.send(Msg::Todo(todo_line(items))),
            Event::Changed(c) => {
                if let Some((summary, lines)) = change_confirm::folded(c) {
                    self.send(Msg::Changed(summary, lines));
                }
            }
            e => {
                if let Some(n) = note(e) {
                    self.send(Msg::Note(n, indent));
                }
            }
        }
    }
}

impl Progress for Feed {
    fn show(&mut self, e: &Event<'_>) {
        match e {
            Event::Text(t) => self.send(Msg::Text((*t).to_owned())),
            Event::TurnEnd => self.close_line(),
            Event::Used(n) => self.send(Msg::Used(*n)),
            Event::Task(_, e) => self.progress(e, NESTED),
            e => self.progress(e, 0),
        }
    }

    fn close_line(&mut self) {
        self.send(Msg::TurnEnd);
    }
}

/// `pump` 가 돌아온 까닭.
enum Woke<T> {
    Done(T),
    Submit(String),
    Stop,
    Quit,
    /// 종료 신호 — 끝낼 코드.
    Signal(u8),
}

type Listing = Pin<Box<dyn Future<Output = (String, Vec<String>)>>>;

struct Ui {
    full: Full,
    keys: Keys,
    msgs: mpsc::UnboundedReceiver<Msg>,
    signals: Signals,
    app: App,
    listing: Option<Listing>,
    drawn: Option<Instant>,
    /// 도는 서버를 다시 볼 때.
    servers_due: Instant,
}

/// 이미 읽는 중인 폴더 목록 — 없으면 끝나지 않는다.
async fn listed(l: &mut Option<Listing>) -> (String, Vec<String>) {
    match l {
        Some(f) => f.as_mut().await,
        None => std::future::pending().await,
    }
}

impl Ui {
    fn draw(&mut self) -> std::io::Result<()> {
        let now = Instant::now();
        let app = &mut self.app;
        self.full.draw(|f| draw::draw(app, f, now))?;
        let now = Instant::now();
        self.app.drawn(now);
        self.drawn = Some(now);
        Ok(())
    }

    /// 기다리지 않고 받을 수 있는 것을 모두 받는다.
    fn drain(&mut self) {
        while let Ok(m) = self.msgs.try_recv() {
            self.app.take(m);
        }
    }

    /// `work` 를 돌리며 화면을 산다 — 끝나거나 사용자가 무언가를 정할 때까지. `work` 는 그때 버려진다.
    async fn pump<T>(
        &mut self,
        tools: &Arc<Tools>,
        work: impl Future<Output = T>,
    ) -> Result<Woke<T>, Stop> {
        tokio::pin!(work);
        let mut dirty = true;
        loop {
            let now = Instant::now();
            let due = self.drawn.map_or(now, |d| d + FRAME);
            if dirty && now >= due {
                self.draw()
                    .map_err(|e| format!("화면을 그리지 못했습니다: {e}"))?;
                dirty = false;
            }
            let wake = if dirty {
                Some(due)
            } else {
                self.app.next_change(Instant::now())
            };
            let timer = async {
                match wake {
                    Some(t) => sleep_until(t.into()).await,
                    None => std::future::pending().await,
                }
            };
            let act = tokio::select! {
                r = &mut work => {
                    self.drain();
                    return Ok(Woke::Done(r));
                }
                m = self.msgs.recv() => {
                    if let Some(m) = m {
                        self.app.take(m);
                    }
                    Act::None
                }
                e = self.keys.recv() => match e {
                    Some((e, at)) => self.app.event(e, at),
                    None => return Err(Stop::Error("터미널 입력이 끊겼습니다".to_owned())),
                },
                code = self.signals.next() => {
                    if code != SIGINT_EXIT {
                        return Ok(Woke::Signal(code));
                    }
                    self.app.interrupt()
                }
                (folder, names) = listed(&mut self.listing) => {
                    self.listing = None;
                    self.app.listed(&folder, names);
                    Act::None
                }
                () = self.app.abandoned() => {
                    self.app.drop_abandoned();
                    Act::None
                }
                () = timer => Act::None,
                now = running(tools, self.servers_due) => {
                    self.servers_due = Instant::now() + SERVERS_EVERY;
                    if now == self.app.status.servers {
                        continue;
                    }
                    self.app.status.servers = now;
                    Act::None
                }
            };
            dirty = true;
            match act {
                Act::None => {}
                Act::Submit(s) => return Ok(Woke::Submit(s)),
                Act::Stop => return Ok(Woke::Stop),
                Act::Quit => return Ok(Woke::Quit),
                Act::List(folder) => {
                    let tools = Arc::clone(tools);
                    self.listing = Some(Box::pin(async move {
                        // 없는 폴더나 도구가 거절하는 자리면 내놓을 것이 없다.
                        let names = tools.entries(&folder).await.unwrap_or_default();
                        (folder, names)
                    }));
                }
            }
        }
    }
}

fn status(desk: &Desk<'_>, s: &mut Session) -> Status {
    Status {
        model: match desk.link() {
            Link::Direct(p) => format!("{} ({})", s.opts().model, p.name),
            Link::OpenMake(_) => s.opts().model.clone(),
        },
        folder: desk.short_folder(),
        plan: s.opts().access == Access::ReadOnly,
        used: desk.usage(s),
        limit: s.opts().context_tokens,
        session: s.id.clone().filter(|_| s.talk.is_saving()),
        servers: String::new(),
    }
}

/// 도는 서버의 이름과 주소.
async fn running(tools: &Tools, at: Instant) -> String {
    sleep_until(at.into()).await;
    let all = tools.servers().await;
    let up: Vec<String> = all
        .iter()
        .filter(|s| s.exited.is_none())
        .map(|s| {
            // `/open` 이 여는 것과 같은 주소.
            let url = s.urls.iter().find(|u| u.loopback).or(s.urls.first());
            let url = url.map_or("", |u| u.url.as_str());
            visible::line(format!("{} {url}", s.name).trim_end())
        })
        .collect();
    match up.is_empty() {
        true => String::new(),
        false => format!("서버: {}", up.join(" · ")),
    }
}

/// 이어 하는 세션의 지난 대화를 싣는다. 도구 결과는 싣지 않는다.
fn show_past(app: &mut App, past: Vec<Told<'_>>) {
    for m in past {
        match m {
            Told::Said(Speaker::User, q) | Told::Asked { typed: q, .. } => app.past_question(q),
            Told::Said(Speaker::Model, text) => {
                app.talk.answer(text);
                app.talk.end_answer();
            }
            Told::Called(c) if !c.inner => {
                let line = format!("\x1b[2m· {}\x1b[0m", shown::call(c.call));
                app.talk.say(&line, 0);
            }
            Told::Called(_) => {}
        }
    }
}

/// 화면이 떠 있는 동안 찍는 것은 모두 화면으로 간다 — 버리면 되돌린다.
struct Diverted;

impl Drop for Diverted {
    fn drop(&mut self) {
        out::direct();
    }
}

/// 끝날 때까지 — 터미널은 어떻게 나가든 돌아온다.
async fn talk(desk: &Desk<'_>, s: &mut Session, (wire, msgs): Wires) -> Result<(), Stop> {
    let sink = wire.clone();
    let kept = out::divert(Box::new(move |l| {
        let _ = sink.send(Msg::Said(l.to_owned()));
    }));
    // `full` 보다 먼저 만들어 나중에 버린다 — 터미널이 돌아온 뒤에 바로 찍게.
    let _diverted = Diverted;
    let (full, keys) = Full::open()
        .map_err(|e| format!("전체 화면을 열지 못했습니다(--no-tui 로 줄 단위): {e}"))?;
    let mut ui = Ui {
        full,
        keys,
        msgs,
        signals: Signals::new(),
        app: App::new(),
        listing: None,
        drawn: None,
        servers_due: Instant::now(),
    };
    for l in kept {
        ui.app.talk.say(&l, 0);
    }
    ui.app.custom_commands = desk
        .gathered()
        .commands
        .iter()
        .map(|c| (c.name.clone(), c.description.clone()))
        .chain(
            desk.gathered()
                .skills
                .iter()
                .filter(|k| !desk.gathered().shadowed(&k.id))
                .map(|k| (k.id.clone(), k.description.clone())),
        )
        .collect();
    show_past(&mut ui.app, s.talk.told());
    out::err(repl::WELCOME);
    if s.opts().access == Access::ReadOnly {
        out::err(repl::PLANNING);
    }
    let mut feed = Feed(wire);
    loop {
        let servers = std::mem::take(&mut ui.app.status.servers);
        ui.app.status = Status {
            servers,
            ..status(desk, s)
        };
        ui.app.todo = todo_line(s.talk.todos());
        let line = match ui.pump(&s.tools, std::future::pending::<()>()).await? {
            Woke::Submit(l) => l,
            Woke::Quit => return Ok(()),
            Woke::Signal(code) => return Err(Stop::Exit(code)),
            Woke::Done(()) | Woke::Stop => continue,
        };
        let what = repl::parse(&line);
        if what == Input::Clear {
            ui.app.talk.clear();
        }
        ui.app.begin(&line, Instant::now());
        let tools = Arc::clone(&s.tools);
        let before = s.question.load(Ordering::SeqCst);
        let done = ui
            .pump(&tools, repl::handle(desk, s, &line, &mut feed))
            .await?;
        ui.drain();
        ui.app.finish();
        match done {
            Woke::Done(Ok(true)) | Woke::Quit => return Ok(()),
            Woke::Done(Ok(false)) if what == Input::Help => ui.app.keys_help(),
            Woke::Done(Ok(false)) | Woke::Submit(_) => {}
            Woke::Done(Err(
                Stop::Error(m) | Stop::Named(omk_desk::front::Said { text: m, .. }),
            )) => {
                out::err(&format!("\x1b[31m오류: {m}\x1b[0m"));
                repl::tell_left(s, before);
            }
            // 이미 알렸다.
            Woke::Done(Err(Stop::Exit(_))) => {}
            Woke::Stop => {
                out::err(&format!("\x1b[33m{}\x1b[0m", repl::STOPPED));
                repl::tell_left(s, before);
            }
            Woke::Signal(code) => return Err(Stop::Exit(code)),
        }
    }
}

pub(crate) async fn run(desk: &Desk<'_>, mut s: Session, wires: Wires) -> Result<u8, Stop> {
    talk(desk, &mut s, wires).await?;
    repl::farewell(&s);
    Ok(0)
}
