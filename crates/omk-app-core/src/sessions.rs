//! 이 폴더의 대화 목록 — 보고, 찾고, 이어 열 것을 고른다. 목록과 찾기의 규칙은 CLI 와 한 벌이다([`omk_desk::find`]·[`omk_desk::sessions`]).
//!
//! [`Sessions`] 는 조율 스레드가 쥐는 상태이고 파일을 보지 않는다. 파일은 [`Reader`] 가 일꾼 스레드에서 읽는다. 대화를 실제로 여는 것은
//! `Desk` 다 — 여기서는 세션 파일에 아무것도 쓰지 않는다.

use omk_agent::Speaker;
use omk_bridge_host::visible;
use omk_desk::context::Context;
use omk_desk::desk::{hiding, known_secrets, moving};
use omk_desk::early::Move;
use omk_desk::find::{Item, QUESTION_SHOWN, Query, Search};
use omk_desk::front::{Env, Note, Notes};
use omk_desk::private_file::IN_USE;
use omk_desk::sessions::{Store, unopened};
use omk_desk::{config, providers, text};
use serde::Serialize;

use crate::controller::Ready;
use crate::l10n::{Given, Line, Strings, Text, Told};
use crate::{key, said};

/// 한 번에 주는 대화의 수.
pub const PAGE: usize = 50;
/// 찾는 말의 길이(UTF-16 단위).
const WORDS_MAX: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Ok,
    /// 이 창의 대화다.
    Now,
    /// 다른 창이 쓰는 중이다.
    Busy,
    Broken,
}

/// 찾는 말이 맞은 자리.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hit {
    /// `user` 나 `model`.
    pub who: &'static str,
    pub before: String,
    /// 맞은 말.
    pub word: String,
    pub after: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub id: String,
    /// 첫 질문. 읽지 못했거나 보일 글자가 없으면 비어 있다.
    pub title: String,
    /// 시작한 때(이 PC 의 시간). 읽지 못했으면 비어 있다.
    pub when: String,
    pub turns: usize,
    pub state: State,
    /// 읽지 못한 까닭 — 엔진의 글이다. 화면이 이름을 달아 인용한다.
    pub why: Option<String>,
    pub hit: Option<Hit>,
}

/// 화면으로 가는 값.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct View {
    /// 비면 고른 폴더가 없다.
    pub folder: String,
    /// 찾은 말. 비어 있으면 모두다.
    pub words: String,
    pub rows: Vec<Row>,
    pub more: bool,
    /// 읽는 중이다.
    pub loading: bool,
    /// 찾을 때 읽지 못해 건너뛴 것의 수.
    pub skipped: usize,
    /// 여는 중인 대화.
    pub opening: Option<String>,
    /// 그것을 확인 창에 묻고 있다.
    pub asking: bool,
    /// 이 판에서 연 횟수 — 늘었으면 화면이 판을 닫는다.
    pub opened: u64,
    pub error: Option<Line>,
}

/// 읽다 멈춘 자리.
pub struct Rest {
    /// 더 있는지 보려고 미리 읽은 것.
    ahead: Row,
    search: Search,
}

pub struct Page {
    rows: Vec<Row>,
    skipped: usize,
    /// 더 없으면 `None`.
    rest: Option<Rest>,
}

/// 일꾼이 할 일.
pub enum Job {
    /// 처음부터. 말이 없으면 모두다.
    List(Option<Query>),
    More(Box<Rest>),
    /// 이어 열어도 되는가 — 읽기만 한다.
    Look(String),
}

/// 이어 열 수 있는 대화.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Looked {
    /// 지금 고른 연결과 폴더의 준비.
    pub ready: Ready,
    /// 그 연결로 이으면 물을 것. 같은 곳이면 `None`.
    pub moves: Option<Move>,
}

/// 하지 못했으면 앱의 말과 까닭.
pub enum Done {
    Page(Result<Page, Told>),
    Looked(Result<Looked, Told>),
}

/// 앱이 아는 까닭은 앱의 말로 하고, 모르는 것은 엔진의 글을 인용한다.
fn not_opened(why: String) -> Told {
    said::told(&unopened(why)).unwrap_or_else(|| Text::key(key!("chat.past.openFailed")).into())
}

fn not_listed(why: String) -> Told {
    Told {
        text: Text::key(key!("chat.past.failed")),
        given: vec![Given::Got(Some(key!("said.from.why")), why)],
    }
}

/// 일꾼 스레드에서 이 폴더의 세션 파일을 읽는다.
pub struct Reader<'a> {
    pub ctx: &'a Context,
    pub folder: &'a str,
    /// 앱이 아는 비밀(서버의 키, 이미 읽은 연결의 키) — 파일과 환경의 것은 스스로 모은다.
    pub secrets: Vec<String>,
    pub env: &'a Env,
    pub notes: &'a dyn Notes,
}

/// 목록을 읽는 동안의 알림은 보일 자리가 없다 — 대화를 열 때 같은 것이 다시 온다.
pub struct Quiet;

impl Notes for Quiet {
    fn say(&self, _: Note) {}

    fn received(&self, text: &str) -> String {
        visible::line(text)
    }
}

impl Reader<'_> {
    /// `ready` 는 대화를 열 준비를 본다 — 이어 열 것을 볼 때만 부른다.
    pub fn run(self, job: Job, ready: impl FnOnce() -> Ready) -> Done {
        let store = Store::new(&self.ctx.dir, self.folder);
        match job {
            Job::Look(id) => {
                let looked = store.and_then(|s| {
                    if s.is_open(&id) {
                        return Err(IN_USE.to_owned());
                    }
                    let from = s.linked_to(&id)?;
                    let ready = ready();
                    let moves = match &ready {
                        Ready::Go { provider: p, .. } => {
                            moving(from, &(p.name.clone(), p.base_url.clone()))
                        }
                        _ => None,
                    };
                    Ok(Looked { ready, moves })
                });
                Done::Looked(looked.map_err(not_opened))
            }
            Job::List(query) => {
                let page = store.and_then(|s| {
                    let search = Search::new(&s, query)?;
                    Ok(self.page(&s, None, search))
                });
                Done::Page(page.map_err(not_listed))
            }
            Job::More(rest) => {
                let page = store.map(|s| self.page(&s, Some(rest.ahead), rest.search));
                Done::Page(page.map_err(not_listed))
            }
        }
    }

    fn page(mut self, store: &Store, ahead: Option<Row>, mut search: Search) -> Page {
        let login = config::load(&self.ctx.dir);
        let listed = providers::load(&self.ctx.dir);
        let mut secrets = std::mem::take(&mut self.secrets);
        secrets.extend(known_secrets(
            self.ctx,
            &listed,
            login.as_ref(),
            self.env,
            self.notes,
        ));
        let hide = hiding(self.ctx, store.folder(), secrets, self.env, self.notes);
        // 숨은 글자가 낀 비밀은 그 글자를 빼면 온전해진다 — 빼고 한 번 더 가린다. 빼기만 먼저 하면 숨은 글자가 든 채로 적힌 비밀을 놓친다.
        let hide = |s: &str| hide(&visible::stripped(&text::one_line(&hide(s))));
        let finding = search.finding();
        let mut page = Page {
            rows: ahead.into_iter().collect(),
            skipped: 0,
            rest: None,
        };
        while let Some(item) = search.next(&hide) {
            if finding && matches!(item, Item::Broken(..)) {
                page.skipped += 1;
                continue;
            }
            let ahead = row(store, item);
            if page.rows.len() == PAGE {
                page.rest = Some(Rest { ahead, search });
                break;
            }
            page.rows.push(ahead);
        }
        page
    }
}

fn row(store: &Store, item: Item) -> Row {
    let mut r = match item {
        Item::Found(f) => Row {
            title: title(&f.about.question),
            when: f.about.when,
            turns: f.about.turns,
            state: State::Ok,
            why: None,
            hit: f.hit.map(|(who, near)| Hit {
                who: match who {
                    Speaker::User => "user",
                    Speaker::Model => "model",
                },
                before: visible::stripped(&near.before),
                word: visible::stripped(&near.word),
                after: visible::stripped(&near.after),
            }),
            id: f.id,
        },
        Item::Broken(id, why) => Row {
            id,
            title: String::new(),
            when: String::new(),
            turns: 0,
            state: State::Broken,
            why: Some(visible::line(&why)),
            hit: None,
        },
    };
    // Windows 에서는 쓰는 중인 파일을 읽지도 못해 까닭으로 온다.
    if store.is_open(&r.id) {
        r.state = State::Busy;
        r.why = None;
    }
    r
}

/// 대화에서 온 글을 한 줄로 — 줄바꿈과 보이지 않는 글자(제어·글 방향)를 뺀다.
fn one_line(s: &str) -> String {
    text::one_line(&visible::stripped(&text::one_line(s)))
        .trim()
        .to_owned()
}

fn title(question: &str) -> String {
    let whole = one_line(question);
    let mut units = 0;
    let fits = |c: &char| {
        units += c.len_utf16();
        units <= QUESTION_SHOWN
    };
    let cut: String = whole.chars().take_while(fits).collect();
    if cut.len() == whole.len() {
        return whole;
    }
    // 이은 그림의 가운데서 잘리면 잇는 글자가 남는다.
    format!("{}…", cut.trim_end_matches([' ', '\u{200d}']))
}

/// 부르는 쪽이 할 일.
#[must_use]
pub enum Step {
    None,
    /// 일꾼에게 맡기고 결과를 같은 번호로 [`Sessions::done`] 에 준다.
    Work(u64, Job),
    /// 확인 창에 이것을 묻는다 — 답은 [`Sessions::agreed`] 나 [`Sessions::refused`].
    Ask(Move),
    /// 이 대화를 연다.
    Open(Opened),
}

/// 여는 대화. `agreed` 는 사용자가 이미 허락한 것이다 — 엔진이 같은 것을 물으면 다시 묻지 않고, 다르면(그사이 붙은 곳이
/// 바뀌었다) 묻는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub id: String,
    pub ready: Ready,
    pub agreed: Option<Move>,
}

/// 이어 열려는 대화.
struct Opening {
    id: String,
    /// 확인 창에 묻고 있는 글.
    asked: Option<Move>,
    /// 허락한 것.
    agreed: Option<Move>,
}

/// 목록의 상태.
#[derive(Default)]
pub struct Sessions {
    words: String,
    rows: Vec<Row>,
    rest: Option<Rest>,
    skipped: usize,
    error: Option<Told>,
    opening: Option<Opening>,
    opened: u64,
    listed: bool,
    turn: u64,
    /// 기다리는 목록과 열기의 번호 — 0 은 없다. 다른 번호로 온 결과는 버린다.
    list_turn: u64,
    open_turn: u64,
    /// 오는 것이 처음부터 읽은 것이다 — 앞의 목록을 버린다.
    fresh: bool,
}

impl Sessions {
    /// 폴더가 바뀌었다 — 가진 것을 버리고 처음부터 읽는다.
    pub fn moved(&mut self) -> Step {
        *self = Sessions {
            turn: self.turn,
            ..Sessions::default()
        };
        self.list(None)
    }

    /// 빈 말이면 모두 보인다.
    pub fn find(&mut self, words: &str) -> Step {
        let words = text::head16(words.trim(), WORDS_MAX);
        let query = Query::parse(&words);
        self.error = None;
        if query.is_none() && !words.is_empty() {
            self.error = Some(Text::key(key!("chat.past.noWords")).into());
            return Step::None;
        }
        self.words = words;
        self.list(query)
    }

    /// 앞의 목록은 새 것이 올 때까지 남긴다.
    fn list(&mut self, query: Option<Query>) -> Step {
        self.rest = None;
        self.fresh = true;
        self.listed = true;
        self.list_turn = self.next_turn();
        Step::Work(self.list_turn, Job::List(query))
    }

    fn next_turn(&mut self) -> u64 {
        self.turn += 1;
        self.turn
    }

    pub fn more(&mut self) -> Step {
        // 읽는 중이면 `rest` 가 없다.
        let Some(rest) = self.rest.take() else {
            return Step::None;
        };
        self.list_turn = self.next_turn();
        Step::Work(self.list_turn, Job::More(Box::new(rest)))
    }

    /// 앞서 열려던 것은 거둔다.
    pub fn open(&mut self, id: &str) -> Step {
        self.error = None;
        self.look(Opening {
            id: id.to_owned(),
            asked: None,
            agreed: None,
        })
    }

    fn look(&mut self, o: Opening) -> Step {
        let id = o.id.clone();
        self.opening = Some(o);
        self.open_turn = self.next_turn();
        Step::Work(self.open_turn, Job::Look(id))
    }

    /// [`Step::Open`] 대로 대화를 열었다.
    pub fn opened(&mut self) {
        self.opened += 1;
    }

    /// 지금은 열 수 없다.
    pub fn cannot_open(&mut self) {
        self.opening = None;
        self.error = Some(Text::key(key!("chat.notNow")).into());
    }

    /// 묻고 있는가 — 다른 것을 열면 부르는 쪽이 그 확인 창을 거둔다.
    pub fn is_asking(&self) -> bool {
        self.opening.as_ref().is_some_and(|o| o.asked.is_some())
    }

    /// 확인 창에서 허락했다. 묻는 사이에 고른 연결이나 그 대화가 달라졌을 수 있어 다시 보고 연다.
    pub fn agreed(&mut self) -> Step {
        match self.opening.take() {
            Some(Opening {
                id,
                asked: Some(moves),
                ..
            }) => self.look(Opening {
                id,
                asked: None,
                agreed: Some(moves),
            }),
            other => {
                self.opening = other;
                Step::None
            }
        }
    }

    /// 거절했거나 창이 거두어졌다. 세션 파일은 그대로다.
    pub fn refused(&mut self) {
        self.opening = None;
    }

    pub fn done(&mut self, turn: u64, done: Done) -> Step {
        match done {
            Done::Page(r) if turn == self.list_turn => {
                self.list_turn = 0;
                self.paged(r);
                Step::None
            }
            Done::Looked(r) if turn == self.open_turn => {
                self.open_turn = 0;
                self.looked(r)
            }
            _ => Step::None,
        }
    }

    fn paged(&mut self, r: Result<Page, Told>) {
        if std::mem::take(&mut self.fresh) {
            self.rows.clear();
            self.skipped = 0;
        }
        match r {
            Ok(p) => {
                self.rows.extend(p.rows);
                self.skipped += p.skipped;
                self.rest = p.rest;
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn looked(&mut self, r: Result<Looked, Told>) -> Step {
        let Some(o) = self.opening.take() else {
            return Step::None;
        };
        match r {
            Ok(Looked {
                moves: Some(moves), ..
            }) if o.agreed.as_ref() != Some(&moves) => {
                self.opening = Some(Opening {
                    id: o.id,
                    asked: Some(moves.clone()),
                    agreed: None,
                });
                Step::Ask(moves)
            }
            Ok(l) => Step::Open(Opened {
                id: o.id,
                ready: l.ready,
                agreed: l.moves,
            }),
            Err(e) => {
                self.error = Some(e);
                Step::None
            }
        }
    }

    /// 목록을 읽은 적이 있다.
    pub fn is_listed(&self) -> bool {
        self.listed
    }

    /// `now` 는 이 창의 대화다.
    pub fn view(&self, folder: &str, now: Option<&str>, s: &Strings) -> View {
        let mut rows = self.rows.clone();
        for r in rows.iter_mut().filter(|r| Some(&*r.id) == now) {
            (r.state, r.why) = (State::Now, None);
        }
        View {
            folder: folder.to_owned(),
            words: self.words.clone(),
            rows,
            more: self.rest.is_some(),
            loading: self.list_turn != 0,
            skipped: self.skipped,
            opening: self.opening.as_ref().map(|o| o.id.clone()),
            asking: self.is_asking(),
            opened: self.opened,
            error: self.error.as_ref().map(|e| s.line(e)),
        }
    }
}

#[cfg(test)]
mod tests;
