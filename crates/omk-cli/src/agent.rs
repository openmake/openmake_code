//! 실험 명령 `agent` — 이 PC 에서 도는 에이전트 루프(`omk-agent`)에 일을 맡긴다. 질문을 주면 한 번, 없으면 대화형(`repl`)이다. Node 판에는
//! 없다.
//!
//! 답은 표준 출력, 고른 모델과 도구 진행은 표준 오류로 낸다. 모델이 준 글은 모두 보이는 꼴(`visible`)로 찍는다. 코어는 서버에 연결할 때와
//! 같은 값(`omk-bridge-host` 의 `Host`)으로 만들고 브라우저만 뺀다.

use std::future::Future;
use std::sync::Arc;

use omk_agent::{Began, Redactor};
use omk_bridge_core::exec::auto_approve_from_env;
use omk_bridge_host::visible;
use omk_desk::desk::{self, Desk, Wants, known_secrets};
use omk_desk::front::Given;

use crate::agent_config::{self, Settings};
use crate::args::AGENT_USAGE;
use crate::around::Rounds;
use crate::config;
use crate::context::{self, Context, Stop, fail};
use crate::find::{self, Hide, Query};
use crate::front::{Printed, Screens};
use crate::link::{self, Link, NoLink};
use crate::providers;
use crate::run::interrupted;
use crate::screen::Screen;
use crate::sessions::{Store, unix_now};
use crate::setup;
use crate::tty::{self, Tty};
use crate::{out, repl, tui, update_notice};

pub(crate) fn var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// 어느 대화에 이을지.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) enum Start {
    #[default]
    New,
    /// 이 폴더에서 마지막으로 쓴 세션.
    Last,
    /// 터미널에서 고른다. 연결하기 전에 `Id` 가 된다([`agent`]).
    Pick,
    Id(String),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SessionsCommand {
    List,
    Find(String),
    Delete(String),
    /// 이 폴더의 세션 모두.
    DeleteAll,
}

/// 비운 것은 설정(`agent_config`), 그다음 기본값을 따른다.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct AgentArgs {
    pub(crate) model: Option<String>,
    pub(crate) provider: Option<String>,
    /// 파일 변경을 묻지 않는다. 셸 실행은 그대로 묻는다.
    pub(crate) auto_edit: Option<bool>,
    pub(crate) max_steps: Option<usize>,
    pub(crate) context_tokens: Option<usize>,
    /// 계획 모드로 시작한다.
    pub(crate) plan: bool,
    /// 대화형이라도 전체 화면을 쓰지 않는다.
    pub(crate) no_tui: bool,
    pub(crate) start: Start,
}

impl AgentArgs {
    /// 대화를 여는 쪽에 넘길 것. `Pick` 은 그 앞에 `Id` 가 된다.
    fn wants(self) -> Wants {
        Wants {
            model: self.model,
            chosen: self.provider.is_some(),
            auto_edit: self.auto_edit,
            max_steps: self.max_steps,
            context_tokens: self.context_tokens,
            plan: self.plan,
            start: match self.start {
                Start::New | Start::Pick => desk::Start::New,
                Start::Last => desk::Start::Last,
                Start::Id(id) => desk::Start::Id(id),
            },
        }
    }
}

/// 종료 신호가 오면 하던 일을 버린다 — 모델 호출은 끊기고, 실행 중인 명령은 코어가 그룹째 끝낸다. 대화형에서는 Ctrl+C 가 도는 턴만 멈춘다
/// (`repl`).
pub(crate) async fn agent(
    ctx: &Context,
    tty: &Arc<Tty>,
    question: Option<&str>,
    dir: &str,
    mut args: AgentArgs,
) -> Result<u8, Stop> {
    // 한 번 묻는 꼴은 여기서 시작한다 — 연결하고 MCP 서버를 띄우는 동안도 이 질문이 도는 시간이다.
    let mut began = Began::at(unix_now());
    if (question.is_none() || args.start == Start::Pick) && !tty::interactive() {
        return Err(fail(AGENT_USAGE));
    }
    let loaded = providers::load(&ctx.dir);
    let login = config::load(&ctx.dir);
    let mut secrets = known_secrets(ctx, &loaded, login.as_ref(), &var, &Printed);
    let link = match link::choose(args.provider.as_deref(), loaded, login) {
        Ok(link) => link,
        Err(NoLink::Nothing) if question.is_none() && tty::interactive() => {
            match setup::open(ctx, tty, !args.no_tui, true).await? {
                Some(p) => {
                    if let Ok(Some(key)) = p.key(&var) {
                        secrets.push(key);
                    }
                    Link::Direct(p)
                }
                None => return Ok(0),
            }
        }
        Err(e) => return Err(fail(&e.told())),
    };
    if args.start == Start::Pick {
        match stoppable(pick_session(ctx, tty, dir, secrets.clone())).await? {
            Some(id) => args.start = Start::Id(id),
            None => return Ok(0),
        }
        // 고르는 동안은 질문이 도는 시간이 아니다.
        began = Began::at(unix_now());
    }
    // 전체 화면은 준비가 끝난 뒤에 띄운다 — 준비하다 실패한 까닭은 보통 화면에 남아야 한다. 그때까지 알린 것은 모아서 화면에도 보인다.
    let full = (question.is_none() && !args.no_tui && tui::usable()).then(tui::channel);
    let front = match &full {
        Some((tx, _)) => {
            out::keep();
            Screens::full(tty, tx.clone())
        }
        None => Screens::lines(tty),
    };
    let given = Given {
        front: Arc::new(front),
        notes: Arc::new(Printed),
        key: Box::new(move |p| p.key(&var)),
        env: Box::new(var),
        auto_approve: auto_approve_from_env(var("OMK_BRIDGE_AUTO_APPROVE").as_deref()),
        sandbox: var("OMK_BRIDGE_SANDBOX").as_deref() != Some("0"),
        around: Some(Box::new(Rounds::new(&ctx.dir))),
    };
    match &link {
        Link::OpenMake(_) => update_notice::tell(ctx).await,
        Link::Direct(_) => {
            if let Some(told) = link.told() {
                out::err(&told);
            }
        }
    }
    let dir = context::resolve(dir)?;
    let mut desk = stoppable(Desk::new(ctx, given, &dir, args.wants(), link, secrets)).await?;
    // 도중에 멈추면 띄우던 MCP 서버는 버려지며 끝난다. 한 번 묻는 꼴은 잇는 세션이 있을 때만 저장한다.
    let mut session = stoppable(desk.begin(question.is_none())).await?;
    let done = match question {
        Some(q) => {
            let mut screen = Screen::default();
            stoppable(desk.ask(&mut session, q, began, &mut screen))
                .await
                .map(|()| 0)
        }
        None => match full {
            Some(wires) => tui::run(&desk, session, wires).await,
            None => repl::repl(&desk, tty, session).await,
        },
    };
    desk.close().await;
    done
}

async fn stoppable<T>(work: impl Future<Output = Result<T, Stop>>) -> Result<T, Stop> {
    tokio::select! {
        r = work => r,
        code = interrupted() => {
            // 묻던 줄이나 찍던 글 뒤에 셸의 줄이 붙지 않게.
            out::err("");
            Err(Stop::Exit(code))
        }
    }
}

/// 이 폴더의 세션 목록을 찍는다. `now` 는 지금 세션이다.
pub(crate) fn show_sessions(
    store: &Store,
    now: Option<&str>,
    hide: Hide<'_>,
) -> Result<(), String> {
    let mut none = true;
    for r in store.rows()? {
        none = false;
        let mark = if now == Some(r.id.as_str()) {
            " (지금)"
        } else {
            ""
        };
        out::say(&format!("{}{mark}", find::row(&r, hide)));
    }
    if none {
        out::say("이 폴더에 저장된 세션이 없습니다.");
    }
    Ok(())
}

/// 이 폴더의 세션에서 찾아 찍는다. 이어 열 수 있는 가장 최근 것의 id 를 돌려준다.
pub(crate) fn find_sessions(
    store: &Store,
    words: &str,
    now: Option<&str>,
    hide: Hide<'_>,
) -> Result<Option<String>, String> {
    let query = Query::parse(words).ok_or(find::NO_WORDS)?;
    let hits = find::search(store, Some(&query), hide)?;
    for line in hits.lines(false, now) {
        out::say(&line);
    }
    Ok(hits.other(now).map(str::to_owned))
}

/// 대화를 열지 않고 저장된 것을 보일 때 가리는 것 — 아는 비밀과 MCP 설정의 비밀.
fn hiding(ctx: &Context, folder: &str, secrets: Vec<String>) -> impl Fn(&str) -> String {
    let secrets = Redactor::new(secrets);
    let settings = match agent_config::load(&ctx.dir, folder, &var) {
        Ok((s, _)) => {
            let broken: Vec<&str> = s.mcp.broken().iter().map(|b| b.name.as_str()).collect();
            if !broken.is_empty() {
                out::err(&format!(
                    "주의: 설정이 틀린 MCP 서버({})에 적힌 비밀은 가리지 못합니다 — ~/.openmake/agent.json 에서 고치거나 빼세요",
                    visible::line(&broken.join(", "))
                ));
            }
            s
        }
        Err(e) => {
            out::err(&format!(
                "주의: 설정을 읽지 못해 거기 적힌 비밀은 가리지 못합니다. {}",
                visible::line(&e)
            ));
            Settings::default()
        }
    };
    move |t| settings.mcp.redact(&secrets.hide(t))
}

/// `agent sessions` — 로그인하지 않아도 된다.
pub(crate) fn sessions(ctx: &Context, dir: &str, what: &SessionsCommand) -> Result<u8, Stop> {
    let store = Store::new(&ctx.dir, &context::resolve(dir)?)?;
    let hide = || {
        let login = config::load(&ctx.dir);
        let secrets = known_secrets(
            ctx,
            &providers::load(&ctx.dir),
            login.as_ref(),
            &var,
            &Printed,
        );
        hiding(ctx, store.folder(), secrets)
    };
    match what {
        SessionsCommand::List => show_sessions(&store, None, &hide())?,
        SessionsCommand::Find(words) => {
            find_sessions(&store, words, None, &hide())?;
        }
        SessionsCommand::Delete(id) => {
            store.delete(id)?;
            out::say("지웠습니다.");
        }
        SessionsCommand::DeleteAll => {
            let (gone, kept) = store.delete_all()?;
            out::say(&format!("이 폴더의 세션 {gone}개를 지웠습니다."));
            for (id, why) in &kept {
                out::err(&format!("지우지 못함: {id} — {}", visible::line(why)));
            }
            return Ok(u8::from(!kept.is_empty()));
        }
    }
    Ok(0)
}

/// 이어 할 세션을 터미널에서 고른다. 그만두면 `None`.
async fn pick_session(
    ctx: &Context,
    tty: &Tty,
    dir: &str,
    secrets: Vec<String>,
) -> Result<Option<String>, Stop> {
    let store = Store::new(&ctx.dir, &context::resolve(dir)?)?;
    let hide = hiding(ctx, store.folder(), secrets);
    Ok(find::pick(&mut tty.dialog().await, &store, &hide).await?)
}
