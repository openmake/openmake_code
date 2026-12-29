//! 저장된 대화의 목록 — 이 폴더의 것이나 모든 폴더의 것을 보고, 찾고, 이어 열거나 지울 것을 고른다. 열지 않고 읽기만 할 수도 있다. 목록과 찾기의 규칙은 CLI 와 한 벌이다([`omk_desk::find`]·[`omk_desk::sessions`]).
//!
//! [`Sessions`] 는 조율 스레드가 쥐는 상태이고 파일을 보지 않는다. 파일은 [`Reader`] 가 일꾼 스레드에서 읽고 지운다. 대화를 실제로 여는
//! 것은 `Desk` 다 — 여기서는 세션 파일에 아무것도 쓰지 않는다.

use omk_agent::{Conversation, Speaker};
use omk_api::host_of;
use omk_bridge_host::visible;
use omk_desk::context::Context;
use omk_desk::desk::{hiding, known_secrets, moving};
use omk_desk::early::Move;
use omk_desk::find::{Item, QUESTION_SHOWN, Query, Search};
use omk_desk::front::{Env, Note, Notes};
use omk_desk::link::OPENMAKE;
use omk_desk::private_file::IN_USE;
use omk_desk::sessions::{Everywhere, NONE_HERE, Store, linked, unopened};
use omk_desk::undo_store::UndoStore;
use omk_desk::{config, providers, text};
use serde::Serialize;

use crate::agent::{last_name, todos, told, where_it_is};
use crate::chat::compare::{Changed, Diff};
use crate::chat::model::{Block, Finished, Head, Model, Todo};
use crate::chat::work::{Work, Works};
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

/// 대화를 나눈 폴더.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Place {
    /// 끝 이름.
    pub name: String,
    /// 홈을 `~` 로 줄인 경로.
    pub short: String,
    /// 그 폴더가 없어졌다 — 볼 수는 있고 이어 열 수는 없다. 있으면 자리째 없다.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub id: String,
    /// 모든 폴더를 볼 때, 읽지 못해 어디 것인지 모르면 없다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<Place>,
    /// 첫 질문. 읽지 못했거나 보일 글자가 없으면 비어 있다.
    pub title: String,
    /// 시작한 때(이 PC 의 시간). 읽지 못했으면 비어 있다.
    pub when: String,
    pub turns: usize,
    pub state: State,
    /// 읽지 못한 까닭 — 엔진의 글이다. 화면이 이름을 달아 인용한다.
    pub why: Option<String>,
    pub hit: Option<Hit>,
    /// 든 곳 — 지울 때 쓴다. 화면으로 가지 않는다.
    #[serde(skip)]
    pub at: Store,
}

/// 지울 대화 — 확인 창이 이것을 묻고, 허락하면 이것만 지운다. 묻는 사이에 고른 폴더가 바뀌거나 대화가 새로 생겨도 물은 것과 지우는 것이
/// 같도록 든 곳과 id 를 함께 묶는다. 든 곳은 그 대화의 것이다 — 고른 폴더와 다를 수 있다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doomed {
    pub at: Store,
    /// 그 폴더의 [`Place::short`]. 읽지 못해 모르면 없다.
    pub folder: Option<String>,
    pub ids: Vec<String>,
    /// 하나를 골랐으면 그 대화. 폴더의 것 모두면 `None`.
    pub one: Option<One>,
    /// 셀 때 다른 창이 쓰고 있어 넣지 않은 것의 수.
    pub busy: usize,
}

/// 지울 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct One {
    /// [`Row::title`].
    pub title: String,
    /// [`Row::when`].
    pub when: String,
}

/// 지운 결과. 수가 모두 0 이면 지울 것이 없었다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Deleted {
    /// 지운 폴더의 [`Place::short`] — 지우는 사이에 고른 폴더가 바뀔 수 있다. 모르면 없다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// 이제 없는 대화 — 화면에는 [`View::gone`] 으로 준다.
    #[serde(skip)]
    pub ids: Vec<String>,
    pub gone: usize,
    /// 다른 창이 먼저 지워 이미 없던 것.
    pub missing: usize,
    /// 다른 창이 쓰고 있어 남긴 것.
    pub busy: usize,
    /// 그 밖의 까닭으로 지우지 못한 것.
    pub failed: usize,
    /// 그 첫 까닭.
    pub why: Option<String>,
}

/// 화면으로 가는 값.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct View {
    /// 비면 고른 폴더가 없다.
    pub folder: String,
    /// 모든 폴더의 것이다.
    pub all: bool,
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
    /// 지울 것을 세거나, 묻거나, 지우는 중이다 — 끝날 때까지 다른 것을 열거나 지우지 않는다.
    pub deleting: bool,
    /// 확인 창에 묻고 있다.
    pub asking: bool,
    /// 이 판에서 연 횟수 — 늘었으면 화면이 판을 닫는다.
    pub opened: u64,
    /// 마지막으로 지운 결과.
    pub deleted: Option<Deleted>,
    /// 마지막으로 지운 대화들 — 화면은 이것의 탭을 닫는다. `deleted` 는 새로 찾으면 없어지므로 따로 늘 준다.
    pub gone: Vec<String>,
    pub error: Option<Line>,
}

/// 읽다 멈춘 자리.
pub struct Rest {
    /// 더 있는지 보려고 미리 읽은 것.
    ahead: Row,
    search: Search,
    all: bool,
}

/// 열지 않고 읽은 대화의 한 쪽. 화면으로 간다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shown {
    /// 읽지 못했으면 거짓이고 `error` 가 까닭이다.
    pub accepted: bool,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<Then>,
    pub blocks: Vec<Block>,
    /// `blocks` 의 맨 앞보다 옛 것이 더 있다.
    pub more: bool,
    pub todos: Vec<Todo>,
    /// 마지막으로 맡긴 일의 끝([`crate::chat::model::View::ended`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<Finished>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Line>,
}

/// 그 대화의 머리 — 세션 파일이 아는 것만.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Then {
    /// 전체 경로.
    pub folder: String,
    #[serde(flatten)]
    pub place: Place,
    /// 마지막으로 붙은 연결.
    pub provider: String,
    /// [`Head::host`] 와 같다. 적힌 주소가 없으면 자리째 없다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// 마지막 질문에 답한 모델. 적어 두지 않은 옛 파일이면 자리째 없다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl Shown {
    /// 이 창에 열려 있는 대화 — 파일을 다시 읽지 않는다.
    pub fn live(id: String, head: &Head, m: &Model, before: Option<u64>) -> Shown {
        let leaf = m.leaf(before);
        Shown {
            accepted: true,
            id,
            head: Some(Then {
                folder: head.folder.clone(),
                place: Place {
                    name: head.name.clone(),
                    short: head.short.clone(),
                    gone: false,
                },
                provider: head.provider.clone(),
                host: Some(head.host.clone()),
                model: Some(head.model.clone()),
            }),
            blocks: leaf.blocks,
            more: leaf.more,
            todos: m.todos().to_vec(),
            ended: m.ended(),
            error: None,
        }
    }

    pub fn refused(id: String, why: Line) -> Shown {
        Shown {
            accepted: false,
            id,
            head: None,
            blocks: vec![],
            more: false,
            todos: vec![],
            ended: None,
            error: Some(why),
        }
    }
}

pub struct Page {
    rows: Vec<Row>,
    skipped: usize,
    /// 더 없으면 `None`.
    rest: Option<Rest>,
}

/// 일꾼이 할 일.
pub enum Job {
    /// 처음부터. 말이 없으면 모두 보인다. `all` 이면 모든 폴더에서.
    List {
        query: Option<Query>,
        all: bool,
    },
    More(Box<Rest>),
    /// 이어 열어도 되는가 — 읽기만 한다.
    Look(String),
    /// 열지 않고 읽는다. 번호가 이보다 작은 조각의 한 쪽이고, 없으면 맨 끝의 것이다.
    Read(String, Option<u64>),
    /// 열지 않은 대화에서 하나를 펴 본다.
    Open(String, Part, Strings),
    /// 모두 지울 때 지울 것을 센다. 앞의 것(이 창의 대화)은 빼고 센다.
    Count(Option<String>),
    Delete(Doomed),
}

/// 펴 볼 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// 도구의 줄 — 조각의 번호.
    Tool(u64),
    /// 바뀐 파일의 이름과 줄 수.
    Changed { all: bool },
    /// 바뀐 파일 하나의 비교.
    Diff { path: String, all: bool },
}

/// [`Part`] 의 답 — 같은 이름끼리 짝이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Got {
    Tool(Work),
    Changed(Changed),
    Diff(Diff),
}

impl Got {
    pub fn refused(part: &Part, why: String) -> Got {
        match part {
            Part::Tool(id) => Got::Tool(Work::refused(*id, why)),
            Part::Changed { .. } => Got::Changed(Changed::refused(why)),
            Part::Diff { .. } => Got::Diff(Diff::refused(why)),
        }
    }
}

/// 이어 열 수 있는 대화.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Looked {
    /// 그 대화의 폴더 — 고른 폴더와 다르면 그리로 옮겨 연다.
    pub folder: String,
    /// 지금 고른 연결과 그 폴더의 준비.
    pub ready: Ready,
    /// 그 연결로 이으면 물을 것. 같은 곳이면 `None`.
    pub moves: Option<Move>,
}

/// 하지 못했으면 앱의 말과 까닭.
pub enum Done {
    Page(Result<Page, Told>),
    Looked(Result<Looked, Told>),
    Read(Result<Shown, Told>),
    Open(Result<Got, Told>),
    Counted(Result<Doomed, Told>),
    Deleted(Result<Deleted, Told>),
}

/// 앱이 아는 까닭은 앱의 말로 하고, 모르는 것은 엔진의 글을 인용한다.
fn not_opened(why: String) -> Told {
    said::told(&unopened(why)).unwrap_or_else(|| Text::key(key!("chat.past.openFailed")).into())
}

fn quoted(text: Text, why: String) -> Told {
    Told {
        text,
        given: vec![Given::Got(Some(key!("said.from.why")), why)],
    }
}

fn not_listed(why: String) -> Told {
    quoted(Text::key(key!("chat.past.failed")), why)
}

fn not_deleted(why: String) -> Told {
    quoted(Text::key(key!("chat.past.deleteFailed")), why)
}

/// 일꾼 스레드에서 세션 파일을 읽고 지운다. `folder` 는 고른 폴더다 — 고르지 않았으면 비어 있다.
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
    /// `ready` 는 그 폴더에서 대화를 열 준비를 본다 — 이어 열 것을 볼 때만 부른다.
    pub fn run(self, job: Job, ready: impl FnOnce(&str) -> Ready) -> Done {
        let store = Store::new(&self.ctx.dir, self.folder);
        let all = Everywhere::new(&self.ctx.dir);
        match job {
            Job::Look(id) => {
                let looked = all.find(&id).and_then(|s| {
                    if s.is_open(&id) {
                        return Err(IN_USE.to_owned());
                    }
                    s.check_there()?;
                    let from = s.linked_to(&id)?;
                    // 고른 폴더면 고른 그대로 쓴다 — 링크를 푼 경로를 다른 폴더로 읽지 않는다.
                    let folder = match &store {
                        Ok(here) if here.folder() == s.folder() => self.folder,
                        _ => s.folder(),
                    };
                    let ready = ready(folder);
                    let moves = match &ready {
                        Ready::Go { provider: p, .. } => {
                            moving(from, &(p.name.clone(), p.base_url.clone()))
                        }
                        _ => None,
                    };
                    Ok(Looked {
                        folder: folder.to_owned(),
                        ready,
                        moves,
                    })
                });
                // 쓰는 중인 파일은 읽다가 막히거나 아직 비어 있을 수 있다.
                let looked = looked.map_err(|why| match all.is_open(&id) {
                    true => IN_USE.to_owned(),
                    false => why,
                });
                Done::Looked(looked.map_err(not_opened))
            }
            Job::Read(id, before) => {
                let read = all.find(&id).and_then(|s| {
                    let loaded = s.read(&id)?;
                    Ok(self.shown(&s, id, &loaded.conversation, before))
                });
                Done::Read(read.map_err(not_opened))
            }
            Job::Open(id, part, strings) => {
                let got = all
                    .find(&id)
                    .and_then(|s| self.open(&s, &id, part, &strings));
                Done::Open(got.map_err(not_opened))
            }
            Job::List { query, all: true } => {
                let search = Search::everywhere(&all, query);
                let page = search.map(|s| self.page(None, None, s));
                Done::Page(page.map_err(not_listed))
            }
            Job::More(rest) if rest.all => {
                Done::Page(Ok(self.page(None, Some(rest.ahead), rest.search)))
            }
            Job::List { query, .. } => {
                let page = store.and_then(|s| {
                    let search = Search::new(&s, query)?;
                    Ok(self.page(Some(&s), None, search))
                });
                Done::Page(page.map_err(not_listed))
            }
            Job::More(rest) => {
                let page = store.map(|s| self.page(Some(&s), Some(rest.ahead), rest.search));
                Done::Page(page.map_err(not_listed))
            }
            Job::Count(now) => {
                let short = visible::line(&self.ctx.short(self.folder));
                let counted = store.and_then(|s| {
                    let all = s.ids()?.into_iter().filter(|id| Some(id) != now.as_ref());
                    let (busy, ids): (Vec<_>, Vec<_>) = all.partition(|id| s.is_open(id));
                    Ok(Doomed {
                        at: s,
                        folder: Some(short),
                        ids,
                        one: None,
                        busy: busy.len(),
                    })
                });
                Done::Counted(counted.map_err(not_deleted))
            }
            Job::Delete(d) => Done::Deleted(Ok(delete(d))),
        }
    }

    /// 가리는 것. 숨은 글자가 낀 비밀까지 가리지는 않는다.
    fn hide(&mut self, folder: &str) -> impl Fn(&str) -> String + use<> {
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
        hiding(self.ctx, folder, secrets, self.env, self.notes)
    }

    /// 여러 폴더의 것을 가릴 때 쓰는 자리 — 작업 폴더에 따라 설정의 비밀을 빼고 가리는 일이 없다.
    fn every(&self) -> String {
        self.ctx.dir.join("sessions").to_string_lossy().into_owned()
    }

    fn shown(mut self, at: &Store, id: String, talk: &Conversation, before: Option<u64>) -> Shown {
        let hide = self.hide(&self.every());
        let line = |s: &str| visible::line(&hide(s));
        let (provider, dest) = linked(talk);
        let host = host_of(&dest).map(|(host, here)| {
            let away = !here || provider == OPENMAKE;
            where_it_is(away.then(|| line(&host)))
        });
        let changed = UndoStore::open(at.dir(), &id);
        let (said, _) = told(talk, &changed, &Works::default(), &hide, &hide);
        let leaf = Model::of_past(said).leaf(before);
        let mut todos = todos(talk.todos());
        for t in &mut todos {
            t.text = line(&t.text);
        }
        Shown {
            accepted: true,
            id,
            head: Some(Then {
                folder: visible::line(at.folder()),
                place: self.place(at),
                provider: line(&provider),
                host,
                model: talk.last_model().map(line),
            }),
            blocks: leaf.blocks,
            more: leaf.more,
            todos,
            ended: talk.last_finish().map(Finished::from),
            error: None,
        }
    }

    /// 그 세션의 파일과 되돌리기 저장소만 읽는다 — 작업 폴더의 파일은 보지 않는다.
    fn open(mut self, at: &Store, id: &str, part: Part, s: &Strings) -> Result<Got, String> {
        let hide = self.hide(&self.every());
        let store = UndoStore::open(at.dir(), id);
        Ok(match part {
            Part::Tool(block) => {
                let works = Works::default();
                let talk = at.read(id)?.conversation;
                let (said, _) = told(&talk, &store, &works, &hide, &hide);
                let call = Model::of_past(said).call(block);
                Got::Tool(Work::stored(&works, block, call, &store, &hide, s))
            }
            Part::Changed { all } => Got::Changed(Changed::stored(&store, all, &hide)),
            Part::Diff { path, all } => Got::Diff(Diff::stored(&store, path, all, &hide, s)),
        })
    }

    fn place(&self, at: &Store) -> Place {
        Place {
            name: visible::line(last_name(at.folder())),
            short: visible::line(&self.ctx.short(at.folder())),
            gone: !at.is_there(),
        }
    }

    /// `here` 가 없으면 모든 폴더의 것이다.
    fn page(mut self, here: Option<&Store>, ahead: Option<Row>, mut search: Search) -> Page {
        let hide = match here {
            Some(s) => self.hide(s.folder()),
            None => self.hide(&self.every()),
        };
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
            let ahead = self.row(item);
            if page.rows.len() == PAGE {
                page.rest = Some(Rest {
                    ahead,
                    search,
                    all: here.is_none(),
                });
                break;
            }
            page.rows.push(ahead);
        }
        page
    }

    fn row(&self, item: Item) -> Row {
        let mut r = row(item);
        r.folder = (!r.at.folder().is_empty()).then(|| self.place(&r.at));
        // Windows 에서는 쓰는 중인 파일을 읽지도 못해 까닭으로 온다.
        if r.at.is_open(&r.id) {
            r.state = State::Busy;
            r.why = None;
        }
        r
    }
}

/// 쓰는 중인지는 여기서 엔진의 잠금이 정한다 — 목록과 물을 때의 상태는 옛것일 수 있다.
fn delete(d: Doomed) -> Deleted {
    let (gone, kept) = d.at.delete_these(d.ids.clone());
    if d.one.is_none() {
        d.at.sweep();
    }
    let mut done = Deleted {
        folder: d.folder,
        ids: d.ids,
        gone,
        busy: d.busy,
        ..Deleted::default()
    };
    for (id, why) in kept {
        if why == NONE_HERE {
            done.missing += 1;
            continue;
        }
        done.ids.retain(|i| *i != id);
        if why == IN_USE {
            done.busy += 1;
        } else {
            done.failed += 1;
            done.why.get_or_insert_with(|| visible::line(&why));
        }
    }
    done
}

fn row(item: Item) -> Row {
    match item {
        Item::Found(f) => Row {
            folder: None,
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
            at: f.at,
        },
        Item::Broken(id, at, why) => Row {
            id,
            at,
            folder: None,
            title: String::new(),
            when: String::new(),
            turns: 0,
            state: State::Broken,
            why: Some(visible::line(&why)),
            hit: None,
        },
    }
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
    /// 확인 창에 이것을 지울지 묻는다 — 답은 [`Sessions::delete_agreed`] 나 [`Sessions::refused`].
    AskDelete(Doomed),
    /// 이 대화를 연다.
    Open(Box<Opened>),
}

/// 여는 대화. `agreed` 는 사용자가 이미 허락한 것이다 — 엔진이 같은 것을 물으면 다시 묻지 않고, 다르면(그사이 붙은 곳이
/// 바뀌었다) 묻는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub id: String,
    pub folder: String,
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

/// 지우기의 어디인가.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Deleting {
    Counting,
    Asked,
    Working,
}

/// 목록의 상태.
#[derive(Default)]
pub struct Sessions {
    /// 모든 폴더의 것을 본다.
    all: bool,
    words: String,
    rows: Vec<Row>,
    rest: Option<Rest>,
    skipped: usize,
    error: Option<Told>,
    opening: Option<Opening>,
    opened: u64,
    deleting: Option<Deleting>,
    deleted: Option<Deleted>,
    /// 마지막으로 지운 대화들의 번호 — 다음에 지울 때까지 남는다.
    gone: Vec<String>,
    listed: bool,
    turn: u64,
    /// 기다리는 목록과 열기, 지우기의 번호 — 0 은 없다. 다른 번호로 온 결과는 버린다.
    list_turn: u64,
    open_turn: u64,
    delete_turn: u64,
    /// 오는 것이 처음부터 읽은 것이다 — 앞의 목록을 버린다.
    fresh: bool,
}

impl Sessions {
    /// 폴더가 바뀌었다 — 가진 것을 버리고 처음부터 읽는다. 모든 폴더의 목록은 그대로다.
    pub fn moved(&mut self) -> Step {
        if self.all {
            return Step::None;
        }
        // 이미 지우는 중인 것은 끝까지 가고, 그 결과는 새 목록 위에서 말한다.
        let (deleting, delete_turn) = match self.is_deleting() {
            true => (self.deleting, self.delete_turn),
            false => (None, 0),
        };
        *self = Sessions {
            turn: self.turn,
            opened: self.opened,
            deleting,
            delete_turn,
            gone: std::mem::take(&mut self.gone),
            ..Sessions::default()
        };
        self.list(None)
    }

    /// 빈 말이면 모두 보인다. `all` 이면 모든 폴더에서 찾는다.
    pub fn find(&mut self, words: &str, all: bool) -> Step {
        let words = text::head16(words.trim(), WORDS_MAX);
        let query = Query::parse(&words);
        self.clear();
        if query.is_none() && !words.is_empty() {
            self.error = Some(Text::key(key!("chat.past.noWords")).into());
            return Step::None;
        }
        if self.all != all {
            self.rows.clear();
        }
        self.all = all;
        self.words = words;
        self.list(query)
    }

    /// 앞의 일이 남긴 말을 지운다.
    fn clear(&mut self) {
        (self.error, self.deleted) = (None, None);
    }

    /// 앞의 목록은 새 것이 올 때까지 남긴다.
    fn list(&mut self, query: Option<Query>) -> Step {
        self.rest = None;
        self.fresh = true;
        self.listed = true;
        self.list_turn = self.next_turn();
        Step::Work(
            self.list_turn,
            Job::List {
                query,
                all: self.all,
            },
        )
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
        self.clear();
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

    /// 목록의 하나를 지울지 묻는다. 목록에 없는 id 면 목록이 옛것이다 — 다시 읽는다.
    pub fn delete(&mut self, id: &str) -> Step {
        self.clear();
        let Some(row) = self.rows.iter().find(|r| r.id == id) else {
            return self.again();
        };
        let doomed = Doomed {
            at: row.at.clone(),
            folder: row.folder.as_ref().map(|p| p.short.clone()),
            ids: vec![id.to_owned()],
            one: Some(One {
                title: row.title.clone(),
                when: row.when.clone(),
            }),
            busy: 0,
        };
        self.ask_delete(doomed)
    }

    /// 고른 폴더의 것을 모두 지울지 묻는다 — 먼저 센다. 모든 폴더를 보는 중에도 고른 폴더의 것만이고, 확인 창이 그 폴더를 말한다. 찾는 중에는 찾은 것만 지운다고 읽히므로 하지 않는다.
    pub fn delete_all(&mut self, now: Option<&str>) -> Step {
        self.clear();
        if !self.words.is_empty() {
            return Step::None;
        }
        self.deleting = Some(Deleting::Counting);
        self.delete_turn = self.next_turn();
        Step::Work(self.delete_turn, Job::Count(now.map(str::to_owned)))
    }

    fn ask_delete(&mut self, d: Doomed) -> Step {
        self.deleting = Some(Deleting::Asked);
        Step::AskDelete(d)
    }

    /// 확인 창에서 허락했다 — `d` 는 그 창이 물은 것이다. 묻는 사이에 이 창에서 연 대화(`now`)는 남긴다.
    pub fn delete_agreed(&mut self, mut d: Doomed, now: Option<&str>) -> Step {
        if self.deleting != Some(Deleting::Asked) {
            return Step::None;
        }
        d.ids.retain(|id| Some(id.as_str()) != now);
        if d.ids.is_empty() {
            self.cannot(Text::key(key!("chat.past.nowWhy")));
            self.deleting = None;
            return Step::None;
        }
        self.deleting = Some(Deleting::Working);
        self.delete_turn = self.next_turn();
        Step::Work(self.delete_turn, Job::Delete(d))
    }

    /// 지우는 중인가 — 이때는 다른 일을 받지 않는다. 묻는 중이면 거둘 수 있어 아니다.
    pub fn is_deleting(&self) -> bool {
        self.deleting == Some(Deleting::Working)
    }

    /// 같은 말로 처음부터 다시 읽는다.
    fn again(&mut self) -> Step {
        self.list(Query::parse(&self.words))
    }

    /// 지금은 할 수 없다.
    pub fn cannot(&mut self, why: Text) {
        self.clear();
        self.opening = None;
        self.error = Some(why.into());
    }

    /// 이을지 묻고 있는가 — 다른 것을 열거나 지우면 부르는 쪽이 그 확인 창을 거둔다.
    pub fn is_asking(&self) -> bool {
        self.opening.as_ref().is_some_and(|o| o.asked.is_some())
    }

    /// 지울지 묻고 있는가.
    pub fn is_asking_delete(&self) -> bool {
        self.deleting == Some(Deleting::Asked)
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

    /// 거절했거나 창이 거두어졌다. 세션 파일은 그대로다. 이미 지우는 중인 것은 거둘 수 없다.
    pub fn refused(&mut self) {
        self.opening = None;
        if !self.is_deleting() {
            // 세던 것도 거둔다 — 늦게 온 셈이 뒤에 고른 것의 물음을 건드리지 않는다.
            (self.deleting, self.delete_turn) = (None, 0);
        }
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
            Done::Counted(r) if turn == self.delete_turn => {
                self.delete_turn = 0;
                // 세는 사이에 다른 것을 골랐으면 거둔 것이다.
                match (self.deleting.take(), r) {
                    (None, _) => Step::None,
                    // 지울 것이 없다.
                    (_, Ok(d)) if d.ids.is_empty() => {
                        self.deleted = Some(Deleted {
                            folder: d.folder,
                            busy: d.busy,
                            ..Deleted::default()
                        });
                        self.again()
                    }
                    (_, Ok(d)) => self.ask_delete(d),
                    (_, Err(e)) => {
                        self.error = Some(e);
                        Step::None
                    }
                }
            }
            Done::Deleted(r) if turn == self.delete_turn => {
                (self.delete_turn, self.deleting) = (0, None);
                match r {
                    Ok(d) => {
                        self.gone = d.ids.clone();
                        self.deleted = Some(d);
                    }
                    Err(e) => self.error = Some(e),
                }
                self.again()
            }
            _ => Step::None,
        }
    }

    /// `now`(이 창의 대화)의 잠금은 이 창이 쥔 것이다. 쓰는 중으로 적어 두면 새 대화를 시작한 뒤에도 다른 창이 쓰는 것으로 보여 지울 수
    /// 없다.
    pub fn here(&mut self, now: Option<&str>) {
        let mine = |r: &&mut Row| Some(&*r.id) == now && r.state == State::Busy;
        if let Some(r) = self.rows.iter_mut().find(mine) {
            r.state = State::Ok;
        }
    }

    fn paged(&mut self, r: Result<Page, Told>) {
        if std::mem::take(&mut self.fresh) {
            self.rows.clear();
            self.skipped = 0;
        }
        match r {
            Ok(p) => {
                // 지우기 앞에 읽기 시작한 쪽은 버려지므로, 여기 온 줄은 지운 뒤에 읽은 것이다.
                self.gone.retain(|id| !p.rows.iter().any(|r| &r.id == id));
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
            Ok(l) => Step::Open(Box::new(Opened {
                id: o.id,
                folder: l.folder,
                ready: l.ready,
                agreed: l.moves,
            })),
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
            all: self.all,
            words: self.words.clone(),
            rows,
            more: self.rest.is_some(),
            loading: self.list_turn != 0,
            skipped: self.skipped,
            opening: self.opening.as_ref().map(|o| o.id.clone()),
            deleting: self.deleting.is_some(),
            asking: self.is_asking() || self.is_asking_delete(),
            opened: self.opened,
            deleted: self.deleted.clone(),
            gone: self.gone.clone(),
            error: self.error.as_ref().map(|e| s.line(e)),
        }
    }
}

#[cfg(test)]
mod tests;
