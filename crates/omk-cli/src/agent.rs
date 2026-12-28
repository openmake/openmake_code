//! 실험 명령 `agent` — 이 PC 에서 도는 에이전트 루프(`omk-agent`)에 일을 맡긴다. 질문을 주면 한 번, 없으면 대화형(`repl`)이다. Node 판에는
//! 없다.
//!
//! 답은 표준 출력, 고른 모델과 도구 진행은 표준 오류로 낸다. 모델이 준 글은 모두 보이는 꼴(`visible`)로 찍는다. 코어는 서버에 연결할 때와
//! 같은 값(`omk-bridge-host` 의 `Host`)으로 만들고 브라우저만 뺀다.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use omk_agent::{
    Access, AgentError, AgentOptions, Asker, Began, ChangePolicy, ChatClient, Conversation, Event,
    Evidence, McpGrant, McpPolicy, McpServers, McpState, McpStatus, Model, Redactor, Tools,
    Withdrawn, external_provider, find_model, instructions, overhead, run,
};
use omk_api::{ApiError, ApiKey, OpenAiClient, Reason, RequestLimits};
use omk_bridge_conn::device_id::uuid_v4;
use omk_bridge_core::exec::{ConfirmAnswer, ConfirmFn, KeptSandbox, auto_approve_from_env};
use omk_bridge_core::timed_fs::fs_timeout_from_env;
use omk_bridge_host::host::{Host, env_snapshot};
use omk_bridge_host::visible;
use omk_mcp::{Broken, Isolation, LaunchContext, Limits, ServerKind};

use crate::agent_config::{self, Settings};
use crate::args::AGENT_USAGE;
use crate::config::{self, Config};
use crate::context::{self, Context, Stop, fail};
use crate::extensions::{self, Gathered};
use crate::find::{self, Hide, Query};
use crate::front::{self, Front};
use crate::guidance::Advisor;
use crate::link::{self, Link, NoLink};
use crate::providers;
use crate::run::interrupted;
use crate::screen::{Progress, Screen};
use crate::server_log::{self, ServerLog};
use crate::sessions::{Store, linked, unix_now};
use crate::setup;
use crate::tty::{self, Tty};
use crate::undo_store::{self, UndoStore};
use crate::upload::{Rest, Uploader};
use crate::{
    api, confirm, evidence, open_url, out, private_file, received, received_mcp, repl, text, tui,
    unconfined, update_notice, window,
};

/// 모델 호출 하나의 전체 시간 — 추론 모델은 첫 글자까지 오래 걸리고, 그동안 서버는 아무것도 보내지 않는다.
const CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// 모델 응답 하나의 상한(bytes) — SSE 껍데기까지 센다.
const RESPONSE_MAX: usize = 16 * 1024 * 1024;
const MAX_STEPS: usize = 50;
/// 서버가 모델의 컨텍스트 크기를 주지 않을 때 — openmake_llm 의 기본값(`DEFAULT_NUM_CTX`)과 같다.
const CONTEXT_DEFAULT: usize = 32_768;
const NOT_A_TERMINAL: &str = "표준 입력이 터미널이 아니라 물을 수 없어 파일 변경을 거절했습니다(--auto-edit 를 주면 묻지 않고 고칩니다)";
const NO_ONE_TO_ASK_MCP: &str = "표준 입력이 터미널이 아니라 물을 수 없어 MCP 도구를 거절했습니다(설정의 permissions.mcp 에서 allow 로 둔 것만 부릅니다)";
/// `/mcp` 와 시작 알림에 보이는 서버 글의 길이(UTF-16 단위).
const MCP_SHOWN: usize = 400;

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

pub(crate) fn reason(e: &ApiError) -> String {
    let said = e.server().and_then(|s| s.server_message()).unwrap_or("");
    let said = match said {
        "" => String::new(),
        m => format!(": {}", visible::line(m)),
    };
    match e {
        // 스코프 거절은 까닭 코드 없이 표준 envelope(`code: FORBIDDEN`)로 온다. 외부 provider 키가 없다는 403 은 OpenAI 꼴이라 code 가 없다.
        ApiError::Forbidden(s) if s.server_code() == Some("FORBIDDEN") && !s.is_coded() => format!(
            "이 API 키로는 모델을 부를 수 없습니다 — `agent` 에는 `chat` 스코프가 필요합니다(`bridge` 만 있는 키로는 안 됩니다). `chat` 스코프가 있는 키로 다시 로그인하세요 (HTTP 403){said}"
        ),
        ApiError::Authentication(_) => format!(
            "API 키가 받아들여지지 않았습니다 — 키가 폐기됐을 수 있으니 `openmake-code login` 으로 다시 로그인하세요 (HTTP 401){said}"
        ),
        _ => match e.server().and_then(|s| Some((s.reason()?, api::known(s)?))) {
            // 어느 한도를 얼마나 썼는지는 서버의 글에만 있다.
            Some((Reason::QuotaExceeded, own)) => format!("{own}{said}"),
            Some((_, own)) => own,
            None => format!("{e}{said}"),
        },
    }
}

/// 이 PC 의 주소인데 포트가 없는가 — 모델 서버는 거의 80 이 아닌 포트를 쓴다.
fn without_port(url: &str) -> bool {
    let host = url.split("://").nth(1).and_then(|r| r.split('/').next());
    host.is_some_and(|h| h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1" || h == "[::1]")
}

/// 모델 서버의 오류를 연결에 맞는 글로 — 로그인·스코프 안내는 OpenMake 연결에서만 한다. 직접 연결은 서버마다 `code` 가 달라 상태 코드로만
/// 가른다.
fn link_reason(link: &Link, e: &ApiError, model: Option<&str>) -> String {
    let Link::Direct(p) = link else {
        return reason(e);
    };
    let said = match e.server().and_then(|s| s.server_message()).unwrap_or("") {
        "" => format!("{e}"),
        m => format!("{e}: {}", visible::line(m)),
    };
    if matches!(e, ApiError::ConnectTimeout) {
        return format!(
            "{e} — 주소와 http/https 를 확인하세요: {}",
            visible::line(&p.base_url)
        );
    }
    if matches!(e, ApiError::Network) {
        let port = match without_port(&p.base_url) {
            true => " (포트가 없습니다. 예: http://127.0.0.1:11434/v1)",
            false => "",
        };
        return format!(
            "{e} — 모델 서버가 켜져 있는지 확인하세요: {}{port}",
            visible::line(&p.base_url)
        );
    }
    match e.status() {
        Some(401 | 403) => format!(
            "키가 받아들여지지 않았습니다 — providers.json 의 {} 을 확인하세요",
            p.name
        ),
        Some(404) => {
            let model = model.map_or(String::new(), |m| format!(", 모델 {}", visible::line(m)));
            let v1 = match p.base_url.contains("/v1") {
                true => "",
                false => ". 주소는 보통 /v1 로 끝납니다",
            };
            format!(
                "주소나 모델 이름이 맞지 않습니다 — {}{model}{v1}",
                visible::line(&p.base_url)
            )
        }
        Some(400 | 413 | 422) => format!(
            "{said} — 컨텍스트를 넘었다면 providers.json 의 context_tokens 를 서버의 실제 크기로 적으세요"
        ),
        _ => said,
    }
}

/// 읽은 것이 이 PC 밖으로 나간다고 알리는 글.
fn remote_notice(base_url: &str, going: bool) -> String {
    let talk = if going {
        "지금까지의 대화와 "
    } else {
        ""
    };
    format!(
        "주의: {talk}읽은 파일 내용이 {} 로 나갑니다.",
        visible::line(base_url)
    )
}

/// 에이전트를 돌리는 데 드는 것 한 벌.
pub(crate) struct Desk<'a> {
    /// 무엇으로 붙었는가.
    pub(crate) link: Link,
    /// 원격 목적지 알림을 이미 찍었는가.
    told_remote: AtomicBool,
    ctx: &'a Context,
    pub(crate) tty: &'a Arc<Tty>,
    /// 허용을 묻는 자리.
    front: Front,
    folder: String,
    /// 이 폴더의 샌드박스로 정한 것 — `/clear` 뒤에도 잇는다.
    sandbox: KeptSandbox,
    pub(crate) client: ChatClient,
    pub(crate) models: Vec<Model>,
    args: AgentArgs,
    settings: Settings,
    pub(crate) mcp: Arc<McpServers>,
    pub(crate) store: Store,
    /// 이을 세션이 마지막으로 붙은 곳 — 지금과 다르면 옮겨도 되는지 이미 물었다.
    last_link: Option<(String, String)>,
    /// 지금 쓰는 도구 — 띄운 서버를 끝낼 때 찾는다.
    live: Mutex<Option<Arc<Tools>>>,
    servers: Arc<ServerLog>,
    /// `/open` 이 복사한 것.
    pub(crate) shelf: open_url::Shelf,
    /// 도구가 결과를 자르기 전에 가릴 값.
    secrets: Redactor,
    /// 설정이 켰을 때만.
    evidence: Option<Evidence>,
    /// 증거를 올리도록 설정했을 때만.
    upload: Option<Arc<Uploader>>,
    /// 서버의 지침을 받도록 설정했을 때만.
    advisor: Option<Arc<Advisor>>,
    /// 사용자 확장 — 확인 창의 닫힘도 쥔다.
    pub(crate) gathered: Arc<Gathered>,
    /// 허락된 꾸러미의 `mcp.json` — 서버마다 따로 묻는다.
    bundle_mcp: Vec<(String, String)>,
}

/// 세션이 마지막으로 붙은 곳(`last`)과 지금(`now`)이 다르면 알리고 묻는다 — 지금까지의 대화가 그리로 나간다.
async fn agree_to_move(
    tty: &Arc<Tty>,
    chosen: bool,
    last: Option<(String, String)>,
    now: &(String, String),
) -> Result<(), Stop> {
    // 주소를 모르는 OpenMake 의 세션은 지금도 OpenMake 이면 같은 곳으로 본다.
    let same = |l: &(String, String)| l == now || (l.1.is_empty() && l.0 == now.0);
    let Some((from, old)) = last.filter(|l| !same(l)) else {
        return Ok(());
    };
    let was = if from.is_empty() {
        "이 세션은 마지막에 어느 서버와 나눈 대화인지 알 수 없습니다(기록이 깨졌습니다).".to_owned()
    } else if old.is_empty() {
        "이 세션은 OpenMake 서버와 나눈 대화입니다(다른 서버와 나눴다는 기록이 없습니다)."
            .to_owned()
    } else {
        format!("이 세션은 {} 로 나눈 대화입니다.", visible::line(&old))
    };
    let notice = format!(
        "{was} 이어 가면 지금까지의 대화(읽은 파일 내용 포함)가 {} 로 나갑니다.",
        visible::line(&now.1)
    );
    if tty::interactive() {
        return match front::early(tty, &notice, "계속").await {
            true => Ok(()),
            false => Err("그만두었습니다".to_owned().into()),
        };
    }
    out::err(&notice);
    if chosen {
        return Ok(());
    }
    Err("다른 곳으로 이으려면 --provider 를 주세요"
        .to_owned()
        .into())
}

/// 이어지는 대화 하나 — "모두 허용"은 `tools` 에 있어 세션과 함께 끝나고, 재개한 세션도 물려받지 않는다.
pub(crate) struct Session {
    /// 저장하지 않는 대화면 `None`.
    pub(crate) id: Option<String>,
    pub(crate) talk: Conversation,
    /// 전체 화면은 턴이 도는 동안에도 파일 이름을 여기서 찾는다.
    pub(crate) tools: Arc<Tools>,
    pub(crate) opts: AgentOptions,
    pub(crate) undo: Arc<Mutex<UndoStore>>,
    /// 지금 질문의 번호 — 변경 기록의 닫힘이 읽는다.
    pub(crate) question: Arc<AtomicUsize>,
    /// 다음 질문 앞에 붙일 줄.
    pub(crate) undone_note: Option<String>,
    /// 셸 명령 안내를 이미 했는가.
    pub(crate) undo_told: bool,
    /// 같은 망에 열렸다고 이미 알린 서버의 pid.
    exposed_told: BTreeSet<u32>,
}

impl Session {
    pub(crate) fn store(&self) -> MutexGuard<'_, UndoStore> {
        self.undo.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set_access(&mut self, access: Access) {
        if std::mem::replace(&mut self.opts.access, access) != access {
            // 도구 정의와 시스템 프롬프트가 달라졌다.
            self.talk.forget_usage();
        }
    }
}

impl<'a> Desk<'a> {
    async fn new(
        ctx: &'a Context,
        tty: &'a Arc<Tty>,
        front: Front,
        dir: &str,
        args: AgentArgs,
        link: Link,
        secrets: Vec<String>,
    ) -> Result<Desk<'a>, Stop> {
        match &link {
            Link::OpenMake(cfg) => ctx.refuse_insecure_http(&cfg.server_url)?,
            Link::Direct(p) => ctx.refuse_insecure_http(&p.base_url)?,
        }
        let folder = context::realpath(&context::resolve(dir)?)?;
        let (settings, notice) = agent_config::load(&ctx.dir, &folder)?;
        if let Some(n) = notice {
            out::err(&format!("주의: {n}"));
        }
        // 서버에 닿기 전에 한다 — 연결하지 못하고 끝나도 끈 것이 남는다.
        if !settings.rsi.upload {
            evidence::forget_queues(&ctx.dir, settings.told);
        }
        if !settings.mcp.broken().is_empty() && !settings_are_closed(ctx, &settings)? {
            return Err(broken_servers(settings.mcp.broken()).into());
        }
        let limits = RequestLimits {
            timeout: CALL_TIMEOUT,
            body_max_bytes: RESPONSE_MAX,
        };
        let env = |name: &str| std::env::var(name).ok();
        let secrets = Redactor::new(secrets);
        let client = match &link {
            Link::OpenMake(cfg) => {
                warn_short(&cfg.api_key);
                ApiKey::new(cfg.api_key.as_str())
                    .and_then(|k| OpenAiClient::new(&cfg.server_url, k, limits, ctx.insecure_http))
                    .map(ChatClient::new)
                    .map_err(|e| reason(&e))?
            }
            Link::Direct(p) => {
                let key = p.key(&env)?;
                if let Some(k) = &key {
                    warn_short(k);
                }
                let key = key
                    .map(|k| ApiKey::new(&k))
                    .transpose()
                    .map_err(|e| reason(&e))?;
                OpenAiClient::direct(&p.base_url, key, limits, ctx.insecure_http)
                    .map(|http| ChatClient::new(http).usage_in_stream(p.usage_in_stream))
                    .map_err(|e| reason(&e))?
            }
        }
        .redacting(secrets.clone());
        let determined = args
            .model
            .as_deref()
            .or(settings.model.as_deref())
            .or(match &link {
                Link::Direct(p) => p.model.as_deref(),
                Link::OpenMake(_) => None,
            });
        // 다른 서버로 이을 세션이면 그 서버에 아무것도 보내기 전에 묻는다.
        let store = Store::new(&ctx.dir, &folder)?;
        let last_link = match &args.start {
            Start::New | Start::Pick => None,
            Start::Id(id) => store.last_link(id),
            Start::Last => store.last()?.and_then(|id| store.last_link(&id)),
        };
        agree_to_move(
            tty,
            args.provider.is_some(),
            last_link.clone(),
            &link.dest(),
        )
        .await?;
        let models = match client.models().await {
            Ok(models) => models,
            // 붙지도 못했으면 대화도 같은 까닭으로 오래 기다린다.
            Err(e)
                if link.is_direct()
                    && determined.is_some()
                    && !matches!(e, ApiError::ConnectTimeout) =>
            {
                Vec::new()
            }
            Err(e) => {
                return Err(link_reason(&link, &e, determined).into());
            }
        };
        let (evidence, upload, advisor) = match &link {
            Link::OpenMake(cfg) => {
                let (evidence, upload) = open_evidence(&ctx.dir, &folder, &settings, cfg);
                let advisor = match settings.rsi.inject {
                    true => {
                        out::err(
                            "설정에 따라 서버의 지침을 받아 참고로 씁니다(도구 권한과 확인은 그대로).",
                        );
                        Some(Arc::new(Advisor::new(&ctx.dir, cfg)?))
                    }
                    false => None,
                };
                (evidence, upload, advisor)
            }
            Link::Direct(_) => {
                if settings.rsi.record || settings.rsi.upload || settings.rsi.inject {
                    // 올리기를 껐으면 위에서 대기열을 비웠다.
                    let kept = if settings.rsi.upload {
                        "설정과 대기열은"
                    } else {
                        "설정은"
                    };
                    out::err(&format!(
                        "직접 연결에서는 증거를 기록하거나 올리지 않고 서버 지침을 받지 않습니다({kept} 그대로입니다)."
                    ));
                }
                (None, None, None)
            }
        };
        let skills_on = extra_tools(settings.tools, link.is_direct()).skill;
        let auto = std::env::var("OMK_BRIDGE_AUTO_APPROVE").ok();
        let auto = auto_approve_from_env(auto.as_deref());
        let auto_edit = args.auto_edit.unwrap_or(settings.auto_edit);
        let (project, told) = received::allowed_project(
            &ctx.dir,
            &ctx.home,
            &folder,
            skills_on,
            (auto, auto_edit),
            tty,
        )
        .await;
        let (mut bundles, bundles_told) =
            received::allowed_bundles(&ctx.dir, &ctx.home, &folder, skills_on, auto);
        let places = received::places(
            &ctx.dir,
            &ctx.home,
            &folder,
            (skills_on, auto),
            project.is_some(),
            &bundles,
        );
        let bundle_mcp = bundles.iter_mut().filter_map(|b| b.mcp.take()).collect();
        let received = bundles.into_iter().chain(project).collect();
        let mut gathered = extensions::gather(&ctx.home, &folder, skills_on, received);
        gathered.places = places;
        gathered.notices.extend(bundles_told);
        // 알림이 많으면 뒤의 것은 수만 보인다 — 이 폴더의 것을 쓰는지가 먼저다.
        gathered.notices.splice(0..0, told);
        let mut agents = settings.subagents.clone();
        let lost = extensions::add_agents(&mut agents, &gathered.agents);
        gathered.notices.extend(
            lost.iter()
                .map(|n| format!("에이전트 {n}: 같은 이름이 이미 있어 파일의 것은 쓰지 않습니다")),
        );
        extensions::tell(&gathered.notices);
        Ok(Desk {
            servers: Arc::new(ServerLog::new(store.dir().to_owned())),
            shelf: open_url::Shelf::new(store.dir()),
            secrets,
            live: Mutex::default(),
            gathered: Arc::new(gathered),
            bundle_mcp,
            store,
            last_link,
            link,
            told_remote: AtomicBool::new(false),
            ctx,
            tty,
            front,
            folder,
            sandbox: KeptSandbox::default(),
            client,
            models,
            args,
            settings,
            mcp: Arc::default(),
            evidence,
            upload,
            advisor,
        })
    }

    /// 스킬 도구가 켜져 있는가 — 꺼져 있으면 스킬을 찾지 않았다.
    pub(crate) fn skills_on(&self) -> bool {
        extra_tools(self.settings.tools, self.link.is_direct()).skill
    }

    /// 상태 줄에 보일 폴더 — 홈은 `~` 로 줄인다.
    pub(crate) fn short_folder(&self) -> String {
        self.short(&self.folder)
    }

    fn short(&self, path: &str) -> String {
        match path.strip_prefix(&self.ctx.home) {
            Some("") => "~".to_owned(),
            Some(rest) if rest.starts_with(std::path::is_separator) => format!("~{rest}"),
            _ => path.to_owned(),
        }
    }

    fn context_of(&self, model: &str) -> usize {
        find_model(&self.models, model)
            .and_then(|m| m.context_tokens)
            .unwrap_or(CONTEXT_DEFAULT)
    }

    /// 직접 연결의 컨텍스트 크기 — D7의 차례. 알릴 글이 있으면 함께 돌려준다.
    async fn direct_context(&self, model: &str) -> (usize, Option<String>) {
        let Link::Direct(p) = &self.link else {
            return (self.context_of(model), None);
        };
        let known = self
            .args
            .context_tokens
            .or(self.settings.context_tokens)
            .or_else(|| p.context_of(model))
            .or_else(|| find_model(&self.models, model).and_then(|m| m.context_tokens));
        let (n, notice) = match known {
            Some(n) => (n, None),
            None => match self.client.local_context(model).await {
                Some(n) => (n, None),
                None => (
                    CONTEXT_DEFAULT,
                    Some(
                        "컨텍스트 크기를 알아내지 못해 32,768 로 둡니다 — providers.json 의 context_tokens 로 정할 수 있습니다."
                            .to_owned(),
                    ),
                ),
            },
        };
        if n < 16_000 {
            (
                n,
                Some(format!(
                    "컨텍스트가 작습니다({n}) — 긴 작업은 자주 요약됩니다."
                )),
            )
        } else {
            (n, notice)
        }
    }

    /// 턴이 끝난 까닭 — 연결에 맞는 안내를 붙인다.
    pub(crate) fn stop(&self, e: AgentError, model: &str) -> Stop {
        Stop::Error(match e {
            AgentError::Api(e) => link_reason(&self.link, &e, Some(model)),
            e @ AgentError::StepLimit(_) => format!("{e} — 더 돌리려면 --max-steps 를 늘리세요"),
            e @ AgentError::SameFailure { .. } => visible::line(&e.to_string()),
        })
    }

    /// 쓸 모델을 정하고 알린다. OpenMake 연결에서는 외부 모델을 고르지 않는다 — 파일 내용이 밖으로 나가는 것은 사용자가 id로 정한다.
    /// `going`은 이미 나눈 대화가 있는가다.
    pub(crate) async fn choose(
        &self,
        opts: &mut AgentOptions,
        id: Option<&str>,
        going: bool,
    ) -> Result<(), String> {
        if let Link::Direct(p) = &self.link {
            let model = match id
                .map(str::to_owned)
                .or_else(|| p.model.clone())
                .or_else(|| match self.models.as_slice() {
                    [only] => Some(only.id.clone()),
                    _ => None,
                }) {
                Some(model) => model,
                None if self.models.is_empty() => {
                    return Err(
                        "모델을 알아내지 못했습니다 — providers.json 의 model 이나 --model 로 정하세요"
                            .to_owned(),
                    );
                }
                None => {
                    let names: Vec<String> =
                        self.models.iter().map(|m| visible::line(&m.id)).collect();
                    return Err(format!(
                        "모델이 여럿입니다: {} — providers.json 의 model 이나 --model 로 정하세요",
                        names.join(", ")
                    ));
                }
            };
            if !self.client.is_local() && !self.told_remote.swap(true, Ordering::Relaxed) {
                out::err(&remote_notice(&p.base_url, going));
            }
            out::err(&format!("모델: {}", visible::line(&model)));
            let (context, notice) = self.direct_context(&model).await;
            if let Some(notice) = notice {
                out::err(&notice);
            }
            opts.context_tokens = context;
            opts.model = model;
            return Ok(());
        }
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
        let set = self.args.context_tokens.or(self.settings.context_tokens);
        opts.context_tokens = set.unwrap_or_else(|| self.context_of(&model));
        opts.model = model;
        Ok(())
    }

    /// 모델 말고 나머지 — 하위 에이전트가 외부 모델을 쓰면 알린다.
    fn options(&self) -> AgentOptions {
        let mut subagents = self.settings.subagents.clone();
        extensions::add_agents(&mut subagents, &self.gathered.agents);
        for a in &mut subagents {
            let Some(model) = &a.model else { continue };
            a.context_tokens = a.context_tokens.or_else(|| match &self.link {
                // 없으면 비워 둔다 — 주 모델과 같은 크기로 돈다.
                Link::Direct(p) => p.context_of(model),
                Link::OpenMake(_) => Some(self.context_of(model)),
            });
            if matches!(self.link, Link::OpenMake(_))
                && let Some(p) = external_provider(&self.models, model)
            {
                out::err(&format!(
                    "주의: 하위 에이전트 {} 은 외부 모델입니다 — 맡긴 일과 읽은 파일 내용이 {} 로 나갑니다.",
                    a.name,
                    visible::line(&p)
                ));
            }
        }
        AgentOptions {
            max_steps: self
                .args
                .max_steps
                .or(self.settings.max_steps)
                .unwrap_or(MAX_STEPS),
            stream: true,
            access: if self.args.plan {
                Access::ReadOnly
            } else {
                Access::Full
            },
            subagents,
            guidance: self.advisor.as_ref().map(|a| a.slot()).unwrap_or_default(),
            ..AgentOptions::default()
        }
    }

    /// `/provider`의 글 — 키 값은 없다.
    pub(crate) fn provider_lines(&self) -> String {
        let mut lines = vec![match self.link.told() {
            Some(told) => told,
            None => format!("OpenMake 연결 — {}", visible::line(&self.link.dest().1)),
        }];
        match providers::load(&self.ctx.dir) {
            Ok(Some(all)) => {
                for p in &all.all {
                    lines.push(format!(
                        "{} — {} ({})",
                        visible::line(&p.name),
                        visible::line(&p.base_url),
                        visible::line(&p.key_shown())
                    ));
                }
            }
            Ok(None) => {}
            Err(why) => lines.push(format!("providers.json 을 읽지 못했습니다 — {why}")),
        }
        lines.push("바꾸려면 끝내고 --provider <이름> 으로 다시 시작하세요.".to_owned());
        lines.join("\n")
    }

    /// 설정의 MCP 서버를 띄우고 알린다. 서버의 현재 폴더는 사용자 홈이다 — 받은 저장소에서 띄우면 그 안의 설정(`.npmrc` 등)이 서버의
    /// 명령을 바꿀 수 있다.
    async fn connect(&mut self) {
        let auto = std::env::var("OMK_BRIDGE_AUTO_APPROVE").ok();
        let home_inside = crate::trust::within(&self.ctx.dir, &self.ctx.home, &self.folder);
        let received = received_mcp::read(
            &self.folder,
            &self.bundle_mcp,
            auto_approve_from_env(auto.as_deref()),
            home_inside,
        );
        let isolation = self.isolation(received.has_local()).await;
        let confined = matches!(isolation, Isolation::On(_));
        let (more, told) = received_mcp::allowed(
            received,
            &self.settings.mcp,
            &self.ctx.dir,
            &self.folder,
            confined,
            self.tty,
        )
        .await;
        for t in told {
            out::err(&window::notice(&format!("주의: {t}")));
        }
        self.settings.mcp = std::mem::take(&mut self.settings.mcp).merged(more);
        let mcp = &self.settings.mcp;
        if mcp.servers().is_empty() && mcp.broken().is_empty() && mcp.notes().is_empty() {
            return;
        }
        for note in mcp.notes() {
            out::err(&window::notice(&format!("MCP {note}")));
        }
        for s in mcp.servers() {
            for note in Limits::default().with(s.timeouts()).1 {
                out::err(&visible::line(&format!("MCP {}: {note}", s.name())));
            }
        }
        self.mcp = Arc::new(McpServers::unstarted(mcp));
        if !mcp.servers().is_empty() {
            self.start_servers(isolation).await;
        }
        for s in self.mcp.status() {
            if s.state != McpState::Off {
                out::err(&mcp_line(&s));
            }
        }
        self.check_grants();
    }

    async fn start_servers(&mut self, isolation: Isolation) {
        out::err("MCP 서버를 띄우는 중…");
        let launch = match LaunchContext::from_process(self.ctx.home.clone().into()) {
            Ok(l) => l.with_isolation(isolation),
            Err(e) => {
                out::err(&format!("주의: MCP 서버를 쓰지 않습니다 — {e}"));
                return;
            }
        };
        for s in self.settings.mcp.servers().iter().filter(|s| s.enabled()) {
            if let Some(dir) = launch.new_data_dir(s) {
                out::err(&first_isolated(s.name(), &self.short(&dir), s.received()));
            }
        }
        self.mcp = Arc::new(McpServers::start(&self.settings.mcp, &launch).await);
    }

    /// 설정이 허용한 도구 이름의 오타를 알린다.
    fn check_grants(&self) {
        for (server, grant) in &self.settings.mcp_allow {
            let McpGrant::Tools(names) = grant else {
                continue;
            };
            for n in names {
                if self.mcp.has_tool(server, n) == Some(false) {
                    out::err(&format!(
                        "주의: 설정의 permissions.mcp.{server} 에 있는 {} 은 그 서버에 없는 도구입니다.",
                        visible::line(n)
                    ));
                }
            }
        }
    }

    /// MCP 서버를 가둘 방법 — 띄울 로컬 서버가 있을 때만 알아본다. `more` 는 받은 것 가운데 있는가.
    async fn isolation(&self, more: bool) -> Isolation {
        let servers = self.settings.mcp.servers().iter();
        if !more
            && !servers
                .filter(|s| s.enabled())
                .any(|s| matches!(s.kind(), ServerKind::Local(_)))
        {
            return Isolation::Off;
        }
        let sandbox = match self.host() {
            Ok(h) => h.server_sandbox(&self.folder).await,
            Err(e) => Err(e),
        };
        match sandbox {
            Ok(Some(s)) => Isolation::On(s),
            Ok(None) => Isolation::Off,
            Err(e) => Isolation::Broken(e),
        }
    }

    fn host(&self) -> Result<Host, String> {
        host(self.ctx)
    }

    /// 도구 한 벌 — "모두 허용"의 상태는 여기 있어 새로 만들면 풀린다.
    pub(crate) async fn tools(
        &self,
        undo: Arc<Mutex<UndoStore>>,
        question: Arc<AtomicUsize>,
    ) -> Result<Arc<Tools>, Stop> {
        // `/clear` — 옛 도구가 띄운 서버는 새 세션이 끝낼 수 없다.
        self.close_servers().await;
        let host = self.host()?;
        let asker = Asker::default();
        // 일괄 승인은 exec 샌드박스가 켜졌을 때만(코어도 같은 값으로 거른다).
        let sandboxed = host.sandbox_enabled;
        let bulk = sandboxed.then_some("이 세션");
        let (t, who, gathered) = (
            self.front.clone(),
            asker.clone(),
            Arc::clone(&self.gathered),
        );
        let ask: ConfirmFn = Box::new(move |req| {
            let note = extensions::skill_note(&req.command, &gathered.skills);
            let (front, who) = (t.clone(), who.subagent());
            Box::pin(async move {
                if !tty::interactive() {
                    out::err("  표준 입력이 터미널이 아니라 물을 수 없어 명령을 거절합니다.");
                    return ConfirmAnswer::No;
                }
                front.exec(req, bulk, who.as_deref(), note).await
            })
        });
        let core = host
            .build_core(&self.folder, ask, Box::new(|| {}), Box::new(|_, _| {}))?
            .with_kept_sandbox(&self.sandbox)
            .on_exec_abandoned(Box::new(confirm::abandoned));
        let changes = if self.args.auto_edit.unwrap_or(self.settings.auto_edit) {
            ChangePolicy::Allow
        } else if tty::interactive() {
            let (front, who) = (self.front.clone(), asker.clone());
            ChangePolicy::Ask(Box::new(move |c| {
                let (front, who) = (front.clone(), who.subagent());
                Box::pin(async move { front.change(c, who.as_deref()).await })
            }))
        } else {
            ChangePolicy::Refuse(NOT_A_TERMINAL.to_owned())
        };
        let mcp = McpPolicy {
            allow: self.settings.mcp_allow.clone(),
            ask: if tty::interactive() {
                let (front, who) = (self.front.clone(), asker.clone());
                Ok(Box::new(move |c| {
                    let (front, who) = (front.clone(), who.subagent());
                    Box::pin(async move { front.mcp(&c, who.as_deref()).await })
                }))
            } else {
                Err(NO_ONE_TO_ASK_MCP.to_owned())
            },
        };
        let fs_ms = fs_timeout_from_env(std::env::var("OMK_BRIDGE_FS_TIMEOUT_MS").ok().as_deref());
        let tools = Tools::new(core, fs_ms, changes).await?;
        if let Some(why) = tools.notice() {
            out::err(&format!("주의: {}", visible::line(&why)));
        }
        // 명령을 거절하고 있으면 가두지 않은 채 도는 것이 없다.
        if !tools.refuses_commands() {
            unconfined::tell_once(sandboxed || tools.uses_bwrap(), &self.link);
        }
        let tools = tools.log_changes(Box::new(move |r| {
            undo.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .add(question.load(Ordering::SeqCst), r);
        }));
        let log = Arc::clone(&self.servers);
        let tools = Arc::new(
            tools
                .on_server(Arc::new(move |e| log.see(e)))
                .hiding(self.secrets.clone())
                .asked_by(asker)
                .with_mcp(Arc::clone(&self.mcp), mcp)
                .with_extras(extra_tools(self.settings.tools, self.link.is_direct()))
                .with_skills(self.gathered.skills.clone()),
        );
        *self.live.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&tools));
        Ok(tools)
    }

    /// 띄운 서버를 모두 끝낸다.
    async fn close_servers(&self) {
        let live = self
            .live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(tools) = live {
            tools.close_servers().await;
        }
    }

    /// 같은 망에 열린 서버를 서버마다 한 번 알린다.
    async fn tell_exposed(tools: &Tools, told: &mut BTreeSet<u32>) {
        for server in tools.servers().await {
            if server.exposed && server.pid.is_some_and(|pid| told.insert(pid)) {
                out::err(&format!(
                    "주의: 서버 {} 는 같은 망의 다른 기기에서도 보일 수 있습니다.",
                    visible::line(&server.name)
                ));
            }
        }
    }

    /// 지침 파일을 읽어 시스템 프롬프트에 붙일 글로 만든다. 쓰지 못하는 것은 알리고 넘어간다.
    pub(crate) async fn guide(&self, tools: &Tools) -> String {
        let mut found = Vec::new();
        for g in [
            agent_config::user_guide(&self.ctx.dir, &self.folder),
            tools.project_guide().await,
        ] {
            match g {
                Ok(g) => found.extend(g),
                Err(e) => out::err(&format!("주의: {}", visible::line(&e))),
            }
        }
        if !found.is_empty() {
            let names: Vec<&str> = found.iter().map(|g| g.name.as_str()).collect();
            out::err(&format!("지침: {}", names.join(", ")));
        }
        instructions(&found)
    }

    /// 새로 시작하거나 저장한 것을 잇는다. `save` 는 새 대화를 저장할지다.
    async fn begin(&mut self, save: bool) -> Result<Session, Stop> {
        let id = match &self.args.start {
            Start::New | Start::Pick => None,
            Start::Id(id) => Some(id.clone()),
            Start::Last => Some(
                self.store
                    .last()?
                    .ok_or_else(|| "이 폴더에 이어 할 세션이 없습니다".to_owned())?,
            ),
        };
        let resumed = id.is_some();
        let (id, mut talk) = match id {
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
                let gone = talk.withdraw(|p| self.gathered.places.contains(p));
                for line in withdrawn(&gone) {
                    out::err(&line);
                }
                (Some(id), talk)
            }
            None if save => self.fresh()?,
            None => (None, Conversation::default()),
        };
        self.check_link(&mut talk, resumed).await?;
        let mut opts = self.options();
        let model = self.args.model.as_deref();
        let model = model.or(self.settings.model.as_deref());
        self.choose(&mut opts, model, talk.questions() > 0).await?;
        if self.args.auto_edit.is_none() && self.settings.auto_edit {
            out::err("설정에 따라 파일 변경을 묻지 않습니다(--ask-edit 를 주면 묻습니다).");
        }
        // 한 번 묻는 계획 모드에서는 MCP 도구를 쓸 일이 없다.
        if save || !self.args.plan {
            self.connect().await;
        }
        undo_store::sweep(self.store.dir());
        open_url::sweep(self.store.dir());
        for told in server_log::leftovers(self.store.dir()) {
            out::err(&told);
        }
        let (undo, question) = self.undo_of(id.as_deref());
        let tools = self.tools(Arc::clone(&undo), Arc::clone(&question)).await?;
        opts.instructions = self.guide(&tools).await;
        let fixed = overhead(&self.client, &tools, &opts);
        if fixed > opts.context_tokens / 2 {
            out::err(&format!(
                "주의: 지침과 도구 정의만 약 {fixed} 토큰입니다(컨텍스트 {} 토큰) — 지침을 줄이거나 MCP 서버를 끄세요.",
                opts.context_tokens
            ));
        }
        Ok(Session {
            id,
            undone_note: talk.servers_gone().map(str::to_owned),
            talk,
            tools,
            opts,
            undo,
            question,
            undo_told: false,
            exposed_told: BTreeSet::new(),
        })
    }

    /// 이어 여는 세션의 연결을 지금 연결로 바꾼다 — 묻는 일은 [`Desk::new`] 가 서버에 붙기 전에 끝냈다. 그사이에 달라졌으면 다시 묻는다.
    async fn check_link(&self, talk: &mut Conversation, resumed: bool) -> Result<(), Stop> {
        let last = resumed.then(|| linked(talk));
        let now = self.link.dest();
        if last != self.last_link {
            agree_to_move(self.tty, self.args.provider.is_some(), last, &now).await?;
        }
        talk.set_link(&now.0, &now.1);
        Ok(())
    }

    /// 그 세션의 되돌리기 저장소와 질문 번호 — 저장하지 않는 대화면 메모리에만 둔다.
    pub(crate) fn undo_of(&self, id: Option<&str>) -> (Arc<Mutex<UndoStore>>, Arc<AtomicUsize>) {
        let mut store = match id {
            Some(id) => UndoStore::open(self.store.dir(), id),
            None => UndoStore::in_memory(),
        };
        if let Some(notice) = store.take_notice() {
            out::err(&notice);
        }
        let question = store.last_question();
        (
            Arc::new(Mutex::new(store)),
            Arc::new(AtomicUsize::new(question)),
        )
    }

    /// 저장하는 빈 대화.
    pub(crate) fn fresh(&self) -> Result<(Option<String>, Conversation), String> {
        let (id, journal) = self.store.start()?;
        let mut talk = Conversation::default();
        talk.save_to(journal);
        let (provider, dest) = self.link.dest();
        talk.set_link(&provider, &dest);
        Ok((Some(id), talk))
    }

    /// 증거를 올리는 것 — 창이 뜬 뒤에 올리기를 껐으면 `None` 이고, 한 번 알린다. 동의를 거두는 설정이라 질문마다 다시 읽는다.
    fn uploads(&self) -> Option<&Arc<Uploader>> {
        let u = self.upload.as_ref()?;
        match agent_config::load(&self.ctx.dir, &self.folder) {
            Ok((s, _)) if s.rsi.upload => {}
            Ok((s, _)) => {
                evidence::forget_queues(&self.ctx.dir, s.told);
                u.stop();
            }
            // 껐는지 알 수 없다.
            Err(_) => u.stop(),
        }
        if !u.queue.turned_off() {
            return Some(u);
        }
        if u.untold() {
            out::err(
                "올리기를 껐거나 설정을 읽지 못해, 이 창에서는 증거를 더 올리지 않습니다. 다시 올리려면 창을 새로 띄우세요.",
            );
        }
        None
    }

    /// 질문 하나 — 알릴 것은 `screen` 이 찍는다. `began` 은 사용자가 이 질문을 시작한 때다.
    pub(crate) async fn ask(
        &self,
        s: &mut Session,
        question: &str,
        began: Began,
        screen: &mut dyn Progress,
    ) -> Result<(), Stop> {
        // 도중에 버려지면 `asked` 도 버려지며 중단으로 남는다. 지침을 기다리는 동안도 이 질문이 도는 시간이다.
        let mut asked = self.evidence.as_ref().map(|e| {
            // 저장하지 않는 대화는 이번 질문뿐이다.
            let id = s.id.clone().or_else(|| uuid_v4().ok()).unwrap_or_default();
            e.asked(&s.opts, &id, s.talk.questions() + 1, began)
        });
        if let Some(u) = self.uploads() {
            u.start(began);
        }
        let _watch = match &self.advisor {
            Some(a) => Some(a.ready(s.opts.access.agent_id(), &s.opts.model).await),
            None => None,
        };
        s.question.fetch_add(1, Ordering::SeqCst);
        let sent = match s.undone_note.take() {
            Some(note) => {
                s.talk.keep_note(&note);
                format!("{note}\n{question}")
            }
            None => question.to_owned(),
        };
        let done = run(
            &self.client,
            &s.tools,
            &s.opts,
            &mut s.talk,
            &sent,
            &mut |e| {
                if let (Event::Guided(g), Some(a)) = (&e, &self.advisor) {
                    screen.close_line();
                    a.tell(g);
                }
                if let Some(a) = &mut asked {
                    a.see(&e);
                }
                screen.show(&e);
            },
        )
        .await;
        if let Some(a) = asked {
            a.end(&done);
        }
        screen.close_line();
        if let Some(notice) = s.store().take_notice() {
            out::err(&notice);
        }
        Self::tell_exposed(&s.tools, &mut s.exposed_told).await;
        let done = done.map_err(|e| self.stop(e, &s.opts.model))?;
        if done.cut_off {
            out::err("모델의 길이 상한에 걸려 답이 잘렸습니다.");
        }
        if done.answer.trim().is_empty() {
            let why = done.why_empty.unwrap_or("모델이 빈 답을 돌려주었습니다");
            return Err(why.to_owned().into());
        }
        Ok(())
    }
}

fn host(ctx: &Context) -> Result<Host, String> {
    let id = ctx.identity()?;
    Ok(Host::new(
        ctx.home.clone(),
        &ctx.dir,
        id,
        false,
        env_snapshot(),
    ))
}

/// 허락한 명령도 MCP 서버도 설정 파일을 읽지 못하는가. 틀린 서버에 적힌 비밀은 가리지 못하므로, 틀린 서버가 있으면 이럴 때만 나머지로 시작한다.
/// macOS 에서만 그렇다 — Linux 의 bwrap 은 셸 명령만 가두고 진단은 가두지 않는다. 이 PC 의 원격 서버는 가두지 않은 서버와 같다.
/// 파일의 다른 이름(하드 링크)은 샌드박스가 막지 못한다.
fn settings_are_closed(ctx: &Context, settings: &Settings) -> Result<bool, String> {
    let mut on = settings.mcp.servers().iter().filter(|s| s.enabled());
    Ok(cfg!(target_os = "macos")
        && host(ctx)?.sandbox_enabled
        && on.all(|s| match s.kind() {
            ServerKind::Local(l) => l.sandboxed(),
            ServerKind::Remote(r) => !r.on_this_pc(),
            _ => false,
        })
        && private_file::one_name(&ctx.dir, agent_config::FILE))
}

fn broken_servers(broken: &[Broken]) -> String {
    let mut out =
        "MCP 서버의 설정이 틀려 시작하지 않습니다 — 허락한 명령이나 서버가 설정 파일을 읽을 수 있어, 틀린 서버에 적힌 비밀을 지키지 못합니다."
            .to_owned();
    for b in broken {
        out.push_str("\n  ");
        out.push_str(&visible::line(&format!("{}: {}", b.name, b.why)));
    }
    out + "\n그 서버를 고치거나 빼면 시작합니다(~/.openmake/agent.json)."
}

/// `Redactor` 가 가리지 않는 길이의 키를 쓰면 알린다.
fn warn_short(key: &str) {
    if key.len() < omk_api::REDACT_MIN_BYTES {
        out::err("이 키는 짧아 가리지 못합니다 — 화면과 기록에 그대로 남을 수 있습니다.");
    }
}

/// 증거 기록을 연다 — 열지 못해도 알리고 계속한다.
fn open_evidence(
    base: &Path,
    folder: &str,
    settings: &Settings,
    cfg: &Config,
) -> (Option<Evidence>, Option<Arc<Uploader>>) {
    let rsi = settings.rsi;
    if !rsi.record {
        return (None, None);
    }
    match evidence::open(base, folder, rsi.upload.then_some(cfg)) {
        Ok((e, upload)) => {
            let what = "설정에 따라 실행 결과의 증거를 ~/.openmake/evidence 에 기록";
            let how = "(글과 경로는 넣지 않음).";
            out::err(&match upload.as_ref().map(|u| u.queue.rest()) {
                None => format!("{what}합니다{how}"),
                Some(None) => format!("{what}하고 서버에 올립니다{how}"),
                Some(Some(Rest::Refused)) => {
                    format!("{what}합니다{how} 서버가 받지 않아 올리기는 멈춰 두었습니다.")
                }
                Some(Some(Rest::NotCollecting)) => {
                    "웹에서 고지를 확인하지 않았거나 수집을 껐습니다. 증거를 기록하지도 올리지도 않으며, 하루 안에 다시 확인합니다."
                        .to_owned()
                }
            });
            (Some(e), upload)
        }
        Err(e) => {
            out::err(&format!("주의: 증거를 기록하지 않습니다 — {e}"));
            (None, None)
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
    let env = |name: &str| std::env::var(name).ok();
    let loaded = providers::load(&ctx.dir);
    let login = config::load(&ctx.dir);
    let mut secrets = known_secrets(ctx, &loaded, login.as_ref());
    let link = match link::choose(args.provider.as_deref(), loaded, login) {
        Ok(link) => link,
        Err(NoLink::Nothing) if question.is_none() && tty::interactive() => {
            match setup::open(ctx, tty, !args.no_tui, true).await? {
                Some(p) => {
                    if let Ok(Some(key)) = p.key(&env) {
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
            Front::Full(tx.clone())
        }
        None => Front::Lines(Arc::clone(tty)),
    };
    match &link {
        Link::OpenMake(_) => update_notice::tell(ctx).await,
        Link::Direct(_) => {
            if let Some(told) = link.told() {
                out::err(&told);
            }
        }
    }
    let mut desk = stoppable(Desk::new(ctx, tty, front, dir, args, link, secrets)).await?;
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
            None => repl::repl(&desk, session).await,
        },
    };
    let sent = async {
        if let Some(u) = &desk.upload {
            u.finish().await;
        }
    };
    tokio::join!(desk.mcp.close(), desk.close_servers(), sent);
    done
}

/// 처음 가두는 서버에 한 번 — 종전에는 가두지 않았으므로 무엇이 달라지는지와 푸는 법을 알린다.
fn first_isolated(name: &str, dir: &str, received: bool) -> String {
    let how = if received {
        how_to_open_received(name)
    } else {
        how_to_open(name)
    };
    format!(
        "MCP {name}: 처음으로 격리해서 띄웁니다 — 작업 폴더와 {dir} 에만 쓰고, 문서·데스크톱·사진 같은 개인 폴더와 자격 파일은 읽지 못합니다. 패키지는 한 번 다시 받고, 서버가 홈의 다른 곳에 두던 자료는 이어지지 않습니다.\n  {}",
        how
    )
}

fn how_to_open(name: &str) -> String {
    format!(
        "더 열려면 ~/.openmake/agent.json 의 mcp.servers.{name} 에 \"allow_paths\": [\"/절대/경로\"] 를, 격리를 풀려면 \"sandbox\": false 를 적습니다."
    )
}

/// 받은 서버는 사용자가 제 설정에 옮겨 적어야 더 열 수 있다.
fn how_to_open_received(name: &str) -> String {
    format!(
        "받은 서버의 격리는 풀 수 없습니다. 믿는 서버면 ~/.openmake/agent.json 의 mcp.servers.{name} 에 직접 적으세요."
    )
}

/// MCP 서버 하나의 상태 — 이름은 설정이 거른 글자뿐이고, 나머지는 서버가 준 글이다.
pub(crate) fn mcp_line(s: &McpStatus) -> String {
    let short = |t: &str| visible::line(&text::head16(t, MCP_SHOWN));
    match &s.state {
        McpState::Off => format!("MCP {}: 꺼짐(설정)", s.name),
        McpState::Failed { why, stderr } => {
            let mut out = format!(
                "\x1b[33m{}\x1b[0m",
                window::notice(&format!(
                    "MCP {}: 쓰지 못합니다 — {}",
                    s.name,
                    text::head16(why, MCP_SHOWN)
                ))
            );
            for l in stderr.lines() {
                out.push_str(&format!("\n  │ {}", visible::line(l)));
            }
            if s.isolated == Some(true) {
                out.push_str(&format!(
                    "\n  격리해서 띄웠습니다 — 그 때문일 수 있습니다. {}",
                    if s.received {
                        how_to_open_received(&s.name)
                    } else {
                        how_to_open(&s.name)
                    }
                ));
            }
            out
        }
        McpState::Up {
            tools,
            skipped,
            lost,
        } => {
            let isolated = match s.isolated {
                Some(true) => " · 격리",
                Some(false) => " · 격리 없음",
                None => "",
            };
            let mut out = format!("MCP {}: 도구 {tools}개{isolated}", s.name);
            if *lost {
                out.push_str(" — 연결이 끊겼습니다(다시 시작하면 새로 띄웁니다)");
            }
            if !skipped.is_empty() {
                let list: Vec<String> = skipped
                    .iter()
                    .map(|(n, why)| format!("{n}({why})"))
                    .collect();
                out.push_str(&format!(
                    "\n  뺀 도구 {}개: {}",
                    skipped.len(),
                    short(&list.join(", "))
                ));
            }
            out
        }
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

/// 이어 연 대화에서 받은 글을 뺐다고 알릴 글.
fn withdrawn(gone: &Withdrawn) -> Vec<String> {
    let mut out = Vec::new();
    if gone.count > 0 {
        out.push(format!(
            "지금 쓰지 않는 폴더나 꾸러미에서 받은 글 {}개를 빼고 이어 갑니다. 모델이 그 글을 보고 쓴 답은 남아 있습니다.",
            gone.count
        ));
    }
    if gone.summary {
        let what = if gone.count > 0 {
            "앞의 요약에도 그 글이"
        } else {
            "잃은 기록이 받은 글이었을 수 있고 앞의 요약에 그 글이"
        };
        out.push(format!(
            "{what} 섞였을 수 있어 요약 대신 원래 기록을 보냅니다. 길면 다시 요약하며, 아주 긴 대화는 가운데가 빠질 수 있습니다."
        ));
    }
    out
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

/// 이 PC 가 아는 비밀 — 로그인 키와 모든 제공자의 키, 읽지 못해 옮겨 둔 설정의 키(옛 판이 남긴 것은 여기서 옮긴다). 고르지 않은 제공자의 키도 명령의 출력에 섞일 수 있다.
fn known_secrets(
    ctx: &Context,
    loaded: &Result<Option<providers::Providers>, String>,
    login: Option<&Config>,
) -> Vec<String> {
    let env = |name: &str| std::env::var(name).ok();
    let listed = loaded.as_ref().ok().and_then(Option::as_ref);
    let mut secrets = listed.map(|p| p.secrets(&env)).unwrap_or_default();
    let (moved, stuck) = providers::gather(&ctx.dir);
    if moved > 0 {
        out::err(&format!(
            "옛 판이 남긴 읽지 못하는 providers.json {moved}개를 ~/.openmake/broken 폴더로 옮겼습니다. API 키가 있을 수 있으니 필요 없으면 지우세요."
        ));
    }
    if let Some(why) = stuck {
        out::err(&format!(
            "주의: 옛 판이 남긴 providers.json.broken-… 을 ~/.openmake/broken 폴더로 옮기지 못했습니다. API 키가 있을 수 있으니 필요 없으면 지우세요. {}",
            visible::line(&why)
        ));
    }
    secrets.extend(providers::spilled(&ctx.dir, loaded.is_err()));
    secrets.extend(login.map(|cfg| cfg.api_key.clone()));
    secrets
}

/// 대화를 열지 않고 저장된 것을 보일 때 가리는 것 — 아는 비밀과 MCP 설정의 비밀.
fn hiding(ctx: &Context, folder: &str, secrets: Vec<String>) -> impl Fn(&str) -> String {
    let secrets = Redactor::new(secrets);
    let settings = match agent_config::load(&ctx.dir, folder) {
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
        let secrets = known_secrets(ctx, &providers::load(&ctx.dir), login.as_ref());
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

/// 적은 값 그대로. 적지 않은 것은 `direct`(직접 연결이면 true).
fn extra_tools(s: crate::agent_config::ToolSwitches, direct: bool) -> omk_agent::ExtraTools {
    omk_agent::ExtraTools {
        skill: s.skill.unwrap_or(direct),
        todo: s.todo.unwrap_or(direct),
        server: s.server.unwrap_or(direct),
    }
}

#[cfg(test)]
mod extra_tools_tests {
    use super::{Withdrawn, extra_tools, withdrawn};
    use crate::agent_config::ToolSwitches;

    #[test]
    fn a_dropped_summary_is_told_even_when_no_text_was_taken_out() {
        let told = |count, summary| withdrawn(&Withdrawn { count, summary }).join("\n");
        assert_eq!(told(0, false), "");
        assert!(told(0, true).contains("잃은 기록") && told(0, true).contains("요약 대신"));
        assert!(told(2, true).contains("2개") && told(2, true).contains("요약 대신"));
    }

    #[test]
    fn extra_tools_table() {
        let none = ToolSwitches::default();
        assert!(!extra_tools(none, false).todo);
        assert!(extra_tools(none, true).todo);
        let off = ToolSwitches {
            todo: Some(false),
            ..ToolSwitches::default()
        };
        assert!(!extra_tools(off, true).todo);
        let on = ToolSwitches {
            todo: Some(true),
            ..ToolSwitches::default()
        };
        assert!(extra_tools(on, false).todo);
    }
}

#[cfg(test)]
mod tests {
    use super::without_port;

    #[test]
    fn a_local_address_without_a_port_is_noticed() {
        for url in [
            "http://localhost",
            "http://LOCALHOST/v1",
            "http://127.0.0.1/v1",
            "http://[::1]/",
        ] {
            assert!(without_port(url), "{url}");
        }
        for url in [
            "http://localhost:1/v1",
            "http://[::1]:1",
            "https://a.example/v1",
            "http://localhost.example",
        ] {
            assert!(!without_port(url), "{url}");
        }
    }
}
