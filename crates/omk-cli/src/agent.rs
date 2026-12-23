//! 실험 명령 `agent` — 이 PC 에서 도는 에이전트 루프(`omk-agent`)에 일을 맡긴다. 질문을 주면 한 번, 없으면 대화형(`repl`)이다. Node 판에는
//! 없다.
//!
//! 답은 표준 출력, 고른 모델과 도구 진행은 표준 오류로 낸다. 모델이 준 글은 모두 보이는 꼴(`visible`)로 찍는다. 코어는 서버에 연결할 때와
//! 같은 값(`omk-bridge-host` 의 `Host`)으로 만들고 브라우저만 뺀다.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use omk_agent::{
    AgentError, AgentOptions, ChangePolicy, ChatClient, Conversation, Event, Model, ToolCall,
    ToolResult, Tools, external_provider, find_model, run,
};
use omk_api::{ApiError, ApiKey, OpenAiClient, RequestLimits};
use omk_bridge_core::exec::{ConfirmAnswer, ConfirmFn};
use omk_bridge_core::timed_fs::fs_timeout_from_env;
use omk_bridge_host::host::{Host, env_snapshot};
use omk_bridge_host::visible;
use serde_json::Value;

use crate::args::AGENT_USAGE;
use crate::context::{self, Context, Stop, fail};
use crate::run::interrupted;
use crate::sessions::Store;
use crate::tty::{self, Tty};
use crate::{change_confirm, confirm, out, repl, text};

/// 모델 호출 하나의 전체 시간 — 추론 모델은 첫 글자까지 오래 걸리고, 그동안 서버는 아무것도 보내지 않는다.
const CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// 모델 응답 하나의 상한(bytes) — SSE 껍데기까지 센다.
const RESPONSE_MAX: usize = 16 * 1024 * 1024;
const MAX_STEPS: usize = 50;
/// 서버가 모델의 컨텍스트 크기를 주지 않을 때 — openmake_llm 의 기본값(`DEFAULT_NUM_CTX`)과 같다.
const CONTEXT_DEFAULT: usize = 32_768;
/// 시스템 프롬프트와 도구 정의만으로 2천 토큰쯤 쓴다.
pub(crate) const CONTEXT_MIN: usize = 4096;
const CHANGES: [&str; 3] = ["write", "edit", "delete"];
/// 세션 목록에 보이는 첫 질문의 길이(UTF-16 단위).
const QUESTION_SHOWN: usize = 60;
/// 진행 줄에 보이는 도구 인자의 길이(UTF-16 단위).
const ARGS_SHOWN: usize = 160;
const NOT_A_TERMINAL: &str = "표준 입력이 터미널이 아니라 물을 수 없어 파일 변경을 거절했습니다(--auto-edit 를 주면 묻지 않고 고칩니다)";

/// 어느 대화에 이을지.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Start {
    New,
    /// 이 폴더에서 마지막으로 쓴 세션.
    Last,
    Id(String),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SessionsCommand {
    List,
    Delete(String),
    /// 이 폴더의 세션 모두.
    DeleteAll,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct AgentArgs {
    pub(crate) model: Option<String>,
    /// 파일 변경을 묻지 않는다. 셸 실행은 그대로 묻는다.
    pub(crate) auto_edit: bool,
    pub(crate) max_steps: usize,
    pub(crate) context_tokens: Option<usize>,
    pub(crate) start: Start,
}

impl Default for AgentArgs {
    fn default() -> AgentArgs {
        AgentArgs {
            model: None,
            auto_edit: false,
            max_steps: MAX_STEPS,
            context_tokens: None,
            start: Start::New,
        }
    }
}

pub(crate) fn reason(e: &ApiError) -> String {
    let said = e.server().and_then(|s| s.server_message()).unwrap_or("");
    let said = match said {
        "" => String::new(),
        m => format!(": {}", visible::line(m)),
    };
    match e {
        // 스코프 거절은 표준 envelope(`code: FORBIDDEN`)로 온다. 외부 provider 키가 없다는 403 은 OpenAI 꼴이라 code 가 없다.
        ApiError::Forbidden(s) if s.server_code() == Some("FORBIDDEN") => format!(
            "이 API 키로는 모델을 부를 수 없습니다 — `agent` 에는 `chat` 스코프가 필요합니다(`bridge` 만 있는 키로는 안 됩니다). `chat` 스코프가 있는 키로 다시 로그인하세요 (HTTP 403){said}"
        ),
        ApiError::Authentication(_) => format!(
            "API 키가 받아들여지지 않았습니다 — 키가 폐기됐을 수 있으니 `openmake-code login` 으로 다시 로그인하세요 (HTTP 401){said}"
        ),
        _ => format!("{e}{said}"),
    }
}

pub(crate) fn stop(e: AgentError) -> Stop {
    Stop::Error(match e {
        AgentError::Api(e) => reason(&e),
        e @ AgentError::StepLimit(_) => format!("{e} — 더 돌리려면 --max-steps 를 늘리세요"),
        e @ AgentError::SameFailure { .. } => visible::line(&e.to_string()),
    })
}

/// 진행 줄에 보일 인자 — 파일 내용은 싣지 않는다(확인 창이 보인다).
fn shown_args(c: &ToolCall) -> String {
    let args = match serde_json::from_str::<Value>(&c.arguments) {
        Ok(v) if v.is_object() && ["write", "edit"].contains(&c.name.as_str()) => {
            v["path"].as_str().unwrap_or("").to_owned()
        }
        Err(_) if !c.arguments.is_empty() => "(깨진 인자)".to_owned(),
        _ => c.arguments.clone(),
    };
    visible::line(&text::head16(&args, ARGS_SHOWN))
}

/// 결과 글의 첫 줄.
fn first_line(s: &str) -> String {
    let line = s.split('\n').next().unwrap_or("");
    visible::line(&text::head16(line, ARGS_SHOWN))
}

async fn tools(
    ctx: &Context,
    tty: &Arc<Tty>,
    folder: &str,
    auto_edit: bool,
) -> Result<Tools, Stop> {
    let host = Host::new(
        ctx.home.clone(),
        &ctx.dir,
        ctx.identity()?,
        false,
        env_snapshot(),
    );
    // 일괄 승인은 exec 샌드박스가 켜졌을 때만(코어도 같은 값으로 거른다).
    let bulk = host.sandbox_enabled.then_some("이 세션");
    let t = Arc::clone(tty);
    let ask: ConfirmFn = Box::new(move |req| {
        let tty = Arc::clone(&t);
        Box::pin(async move {
            if !tty::interactive() {
                out::err("  표준 입력이 터미널이 아니라 물을 수 없어 명령을 거절합니다.");
                return ConfirmAnswer::No;
            }
            confirm::ask(&tty, req, bulk).await
        })
    });
    let core = host
        .build_core(folder, ask, Box::new(|| {}), Box::new(|_, _| {}))?
        .on_exec_abandoned(Box::new(confirm::abandoned));
    let changes = if auto_edit {
        ChangePolicy::Allow
    } else if tty::interactive() {
        let tty = Arc::clone(tty);
        ChangePolicy::Ask(Box::new(move |c| {
            let tty = Arc::clone(&tty);
            Box::pin(async move { change_confirm::ask(&tty, c).await })
        }))
    } else {
        ChangePolicy::Refuse(NOT_A_TERMINAL.to_owned())
    };
    let fs_ms = fs_timeout_from_env(std::env::var("OMK_BRIDGE_FS_TIMEOUT_MS").ok().as_deref());
    Ok(Tools::new(core, fs_ms, changes).await?)
}

/// 에이전트를 돌리는 데 드는 것 한 벌.
pub(crate) struct Desk<'a> {
    ctx: &'a Context,
    pub(crate) tty: &'a Arc<Tty>,
    folder: String,
    pub(crate) client: ChatClient,
    pub(crate) models: Vec<Model>,
    args: AgentArgs,
    pub(crate) store: Store,
}

/// 이어지는 대화 하나 — "모두 허용"은 `tools` 에 있어 세션과 함께 끝나고, 재개한 세션도 물려받지 않는다.
pub(crate) struct Session {
    /// 저장하지 않는 대화면 `None`.
    pub(crate) id: Option<String>,
    pub(crate) talk: Conversation,
    pub(crate) tools: Tools,
    pub(crate) opts: AgentOptions,
}

impl<'a> Desk<'a> {
    async fn new(
        ctx: &'a Context,
        tty: &'a Arc<Tty>,
        dir: &str,
        args: AgentArgs,
    ) -> Result<Desk<'a>, Stop> {
        let cfg = ctx.require_config()?;
        let folder = context::realpath(&context::resolve(dir)?)?;
        let limits = RequestLimits {
            timeout: CALL_TIMEOUT,
            body_max_bytes: RESPONSE_MAX,
        };
        let client = ApiKey::new(cfg.api_key)
            .and_then(|k| OpenAiClient::new(&cfg.server_url, k, limits, ctx.insecure_http))
            .map(ChatClient::new)
            .map_err(|e| reason(&e))?;
        let models = client.models().await.map_err(|e| reason(&e))?;
        Ok(Desk {
            store: Store::new(&ctx.dir, &folder)?,
            ctx,
            tty,
            folder,
            client,
            models,
            args,
        })
    }

    /// 쓸 모델을 정하고 알린다. 외부 모델은 고르지 않는다 — 파일 내용이 밖으로 나가는 것은 사용자가 id 로 정한다. `going` 은 이미 나눈
    /// 대화가 있는가다.
    pub(crate) fn choose(&self, id: Option<&str>, going: bool) -> Result<AgentOptions, String> {
        let model = match id {
            Some(id) => {
                if let Some(p) = external_provider(&self.models, id) {
                    out::err(&format!(
                        "주의: 외부 모델입니다 — {}읽은 파일 내용이 {} 로 나갑니다.",
                        if going {
                            "지금까지의 대화와 "
                        } else {
                            ""
                        },
                        visible::line(&p)
                    ));
                }
                id.to_owned()
            }
            None => self
                .models
                .iter()
                .find(|m| m.is_own())
                .map(|m| m.id.clone())
                .ok_or(
                    "서버에 자체 운영 모델이 없습니다 — 외부 모델을 쓰려면 --model 로 지정하세요",
                )?,
        };
        out::err(&format!("모델: {}", visible::line(&model)));
        let told = find_model(&self.models, &model).and_then(|m| m.context_tokens);
        Ok(AgentOptions {
            model,
            max_steps: self.args.max_steps,
            stream: true,
            context_tokens: self.args.context_tokens.or(told).unwrap_or(CONTEXT_DEFAULT),
        })
    }

    pub(crate) async fn tools(&self) -> Result<Tools, Stop> {
        tools(self.ctx, self.tty, &self.folder, self.args.auto_edit).await
    }

    /// 새로 시작하거나 저장한 것을 잇는다. `save` 는 새 대화를 저장할지다.
    async fn begin(&self, save: bool) -> Result<Session, Stop> {
        let id = match &self.args.start {
            Start::New => None,
            Start::Id(id) => Some(id.clone()),
            Start::Last => Some(
                self.store
                    .last()?
                    .ok_or_else(|| "이 폴더에 이어 할 세션이 없습니다".to_owned())?,
            ),
        };
        let (id, talk) = match id {
            Some(id) => {
                let (loaded, journal) = self
                    .store
                    .resume(&id)
                    .map_err(|e| format!("세션 {} 을 열지 못했습니다: {e}", visible::line(&id)))?;
                for n in &loaded.notices {
                    out::err(&format!("주의: 세션 파일 — {}", visible::line(n)));
                }
                let mut talk = loaded.conversation;
                talk.save_to(journal);
                out::err(&format!(
                    "세션 {id} 을 이어 합니다(질문 {}개).",
                    talk.questions()
                ));
                (Some(id), talk)
            }
            None if save => self.fresh()?,
            None => (None, Conversation::default()),
        };
        let opts = self.choose(self.args.model.as_deref(), talk.questions() > 0)?;
        Ok(Session {
            id,
            talk,
            tools: self.tools().await?,
            opts,
        })
    }

    /// 저장하는 빈 대화.
    pub(crate) fn fresh(&self) -> Result<(Option<String>, Conversation), String> {
        let (id, journal) = self.store.start()?;
        let mut talk = Conversation::default();
        talk.save_to(journal);
        Ok((Some(id), talk))
    }

    /// 질문 하나 — 알릴 것은 `screen` 이 찍는다.
    pub(crate) async fn ask(
        &self,
        s: &mut Session,
        question: &str,
        screen: &mut Screen,
    ) -> Result<(), Stop> {
        let done = run(
            &self.client,
            &s.tools,
            &s.opts,
            &mut s.talk,
            question,
            &mut |e| screen.show(&e),
        )
        .await;
        screen.close_line();
        let done = done.map_err(stop)?;
        if done.cut_off {
            out::err("모델의 길이 상한에 걸려 답이 잘렸습니다.");
        }
        if done.answer.trim().is_empty() {
            return Err("모델이 빈 답을 돌려주었습니다".to_owned().into());
        }
        Ok(())
    }
}

/// 진행을 찍는다 — 답은 표준 출력, 나머지는 표준 오류.
#[derive(Default)]
pub(crate) struct Screen {
    open_line: bool,
    /// 대화형 — 도구 호출마다 끝난 뒤 한 줄(성공·실패)로 보인다.
    live: bool,
}

impl Screen {
    pub(crate) fn live() -> Screen {
        Screen {
            live: true,
            ..Screen::default()
        }
    }

    /// 줄바꿈 없이 끝난 답 뒤에 다른 글이 붙지 않게 한다.
    pub(crate) fn close_line(&mut self) {
        if std::mem::take(&mut self.open_line) {
            out::say("");
        }
    }

    pub(crate) fn show(&mut self, e: &Event<'_>) {
        match e {
            Event::Text(t) => {
                out::raw(&visible::text(t));
                self.open_line = true;
            }
            Event::TurnEnd => self.close_line(),
            Event::ToolStart(c) if self.live => {
                // 오래 걸릴 수 있는 것만 시작을 알린다.
                if ["exec", "diagnostics"].contains(&c.name.as_str()) {
                    out::err(&format!("\x1b[2m· {}\x1b[0m", shown_call(c)));
                }
            }
            Event::ToolEnd(c, r) if self.live => out::err(&tool_line(c, r)),
            Event::ToolStart(c) => out::err(&format!(
                "· {} {}",
                visible::line(&text::head16(&c.name, ARGS_SHOWN)),
                shown_args(c)
            )),
            Event::ToolEnd(c, r) => {
                if !r.ok {
                    out::err(&format!("  실패: {}", first_line(&r.text)));
                } else if CHANGES.contains(&c.name.as_str()) {
                    out::err(&format!("  {}", first_line(&r.text)));
                }
            }
            Event::Summarizing => out::err("대화의 앞부분을 요약하는 중…"),
            Event::Compacted(c) => out::err(&format!(
                "컨텍스트를 줄였습니다: 약 {} → {} 토큰({})",
                c.before,
                c.after,
                if c.summarized {
                    "앞부분을 요약으로 바꿈"
                } else {
                    "오래된 도구 결과 생략"
                }
            )),
            Event::NotSaved(e) => out::err(&format!(
                "\x1b[33m주의: 이 대화는 이제 저장되지 않습니다 — {}\x1b[0m",
                visible::line(e)
            )),
        }
    }
}

/// 도구 이름과 핵심 인자.
fn shown_call(c: &ToolCall) -> String {
    let args = match serde_json::from_str::<Value>(&c.arguments) {
        Ok(v) if v.is_object() => ["command", "op", "pattern", "glob", "path", "offset"]
            .iter()
            .filter_map(|k| match &v[*k] {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(format!("{k}={n}")),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => "(깨진 인자)".to_owned(),
    };
    let all = format!("{} {args}", c.name);
    visible::line(&text::head16(all.trim_end(), ARGS_SHOWN))
}

fn tool_line(c: &ToolCall, r: &ToolResult) -> String {
    let mark = if r.ok {
        "\x1b[32m✓\x1b[0m"
    } else {
        "\x1b[31m✗\x1b[0m"
    };
    // 읽은 내용은 찍지 않는다. 명령은 첫 줄이 종료 코드다.
    let told = !r.ok || c.name == "exec" || CHANGES.contains(&c.name.as_str());
    let more = if told {
        format!(" — {}", first_line(&r.text))
    } else {
        String::new()
    };
    format!("{mark} {}{more}", shown_call(c))
}

/// 종료 신호가 오면 하던 일을 버린다 — 모델 호출은 끊기고, 실행 중인 명령은 코어가 그룹째 끝낸다. 대화형에서는 Ctrl+C 가 도는 턴만 멈춘다
/// (`repl`).
pub(crate) async fn agent(
    ctx: &Context,
    tty: &Arc<Tty>,
    question: Option<&str>,
    dir: &str,
    args: AgentArgs,
) -> Result<u8, Stop> {
    if question.is_none() && !tty::interactive() {
        return Err(fail(AGENT_USAGE));
    }
    let begin = async {
        let desk = Desk::new(ctx, tty, dir, args).await?;
        // 한 번 묻는 꼴은 잇는 세션이 있을 때만 저장한다.
        let session = desk.begin(question.is_none()).await?;
        Ok::<_, Stop>((desk, session))
    };
    let (desk, mut session) = stoppable(begin).await?;
    match question {
        Some(q) => {
            let mut screen = Screen::default();
            stoppable(desk.ask(&mut session, q, &mut screen)).await?;
            Ok(0)
        }
        None => repl::repl(&desk, session).await,
    }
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
pub(crate) fn show_sessions(store: &Store, now: Option<&str>) -> Result<(), String> {
    let rows = store.list()?;
    if rows.is_empty() {
        out::say("이 폴더에 저장된 세션이 없습니다.");
    }
    for r in rows {
        let mark = if now == Some(r.id.as_str()) {
            " (지금)"
        } else {
            ""
        };
        out::say(&match &r.loaded {
            Ok(l) => format!(
                "{}  {}  {}턴  {}{mark}",
                r.id,
                text::when(Some(&l.header.created)),
                l.conversation.questions(),
                visible::line(&text::head16(
                    &text::one_line(l.conversation.first_question().unwrap_or("")),
                    QUESTION_SHOWN
                )),
            ),
            Err(e) => format!("{}  읽지 못함: {}{mark}", r.id, visible::line(e)),
        });
    }
    Ok(())
}

/// `agent sessions` — 로그인하지 않아도 된다.
pub(crate) fn sessions(ctx: &Context, dir: &str, what: &SessionsCommand) -> Result<u8, Stop> {
    let store = Store::new(&ctx.dir, &context::resolve(dir)?)?;
    match what {
        SessionsCommand::List => show_sessions(&store, None)?,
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
