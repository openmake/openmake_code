//! 이 PC 에서 도는 에이전트 한 벌 — 연결·도구·MCP 서버·세션을 붙여 루프(`omk-agent`)를 돌린다. 묻고 알리는 것은 [`Given`] 으로 받는다.
//!
//! 코어는 서버에 연결할 때와 같은 값(`omk-bridge-host` 의 `Host`)으로 만들고 브라우저만 뺀다.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use omk_agent::{
    Access, AgentError, AgentOptions, Asker, Began, ChangePolicy, ChatClient, Compacted,
    Conversation, Event, Finish, McpGrant, McpPolicy, McpServers, McpState, McpStatus, Model,
    Reached, Redactor, Tools, Whole, Withdrawn, compact, external_provider, find_model,
    instructions, overhead, run, usage,
};
use omk_api::{ApiError, ApiKey, OpenAiClient, Reason, RequestLimits};
use omk_bridge_core::exec::{ConfirmAnswer, ConfirmFn, KeptSandbox};
use omk_bridge_core::timed_fs::fs_timeout_from_env;
use omk_bridge_host::host::{Host, env_snapshot};
use omk_bridge_host::visible;
use omk_mcp::{Broken, Isolation, LaunchContext, Limits, ServerKind};

use crate::agent_config::{self, Settings};
use crate::config::Config;
use crate::context::{self, Context, Stop};
use crate::early::{Early, From, Move};
use crate::extensions::{self, Gathered};
use crate::front::{Around, Env, ExecMore, Front, Given, Notes, Progress, Question, Said};
use crate::link::Link;
use crate::server_log::{self, ServerLog};
use crate::sessions::{Store, linked};
use crate::undo_store::{self, UndoStore};
use crate::{
    api, insecure_http, open_url, private_file, providers, received, received_mcp, text, unconfined,
};

/// 모델 호출 하나의 전체 시간 — 추론 모델은 첫 글자까지 오래 걸리고, 그동안 서버는 아무것도 보내지 않는다.
const CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// 모델 응답 하나의 상한(bytes) — SSE 껍데기까지 센다.
const RESPONSE_MAX: usize = 16 * 1024 * 1024;
/// 서버가 모델의 컨텍스트 크기를 주지 않을 때 — openmake_llm 의 기본값(`DEFAULT_NUM_CTX`)과 같다.
pub const CONTEXT_DEFAULT: usize = 32_768;
const NOT_A_TERMINAL: &str = "표준 입력이 터미널이 아니라 물을 수 없어 파일 변경을 거절했습니다(--auto-edit 를 주면 묻지 않고 고칩니다)";
const NO_ONE_TO_ASK_MCP: &str = "표준 입력이 터미널이 아니라 물을 수 없어 MCP 도구를 거절했습니다(설정의 permissions.mcp 에서 allow 로 둔 것만 부릅니다)";
/// `/mcp` 와 시작 알림에 보이는 서버 글의 길이(UTF-16 단위).
const MCP_SHOWN: usize = 400;

/// 어느 대화에 이을지.
#[derive(Debug, Default, PartialEq, Eq)]
pub enum Start {
    #[default]
    New,
    /// 이 폴더에서 마지막으로 쓴 세션.
    Last,
    Id(String),
}

/// 부르는 쪽이 고른 것. 비운 것은 설정(`agent_config`), 그다음 기본값을 따른다.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Wants {
    pub model: Option<String>,
    /// 붙을 곳을 이번에 직접 골랐다 — 물을 수 없을 때, 세션을 다른 곳으로 잇는 허락으로 본다.
    pub chosen: bool,
    /// 파일 변경을 묻지 않는다. 셸 실행은 그대로 묻는다.
    pub auto_edit: Option<bool>,
    pub max_steps: Option<usize>,
    pub context_tokens: Option<usize>,
    /// 계획 모드로 시작한다.
    pub plan: bool,
    pub start: Start,
}

pub fn reason(e: &ApiError) -> String {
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

/// 키를 거절당했을 때의 글. `keyed` 는 키를 보냈는가다.
///
/// 앱에 넣은 키는 `providers.json` 에 없다 — 파일을 보라고만 하면 거기서 틀린 것을 찾지 못한다. 앱에 키가 있는지는 파일로 알 수 없고, 알아보려고
/// 보관함을 열면 창이 뜬다. 그래서 "앱에 넣었다면"이라고 적는다. 파일에 없는 키를 준 쪽(앱)에는 붙이지 않는다.
fn key_refused(p: &providers::Provider, keyed: bool) -> String {
    let said = format!(
        "키가 받아들여지지 않았습니다 — providers.json 의 {} 을 확인하세요",
        p.name
    );
    let more = match &p.key {
        providers::KeySource::None if keyed => return said,
        providers::KeySource::None => "이 연결에는 키가 적혀 있지 않습니다. 앱에서 만든 연결이면 키는 앱에만 있습니다 — openmake-code agent setup 으로 넣으세요".to_owned(),
        providers::KeySource::Value(_) => "파일에 적힌 키를 썼습니다. 앱에 새 키를 넣었다면 그 키는 앱에만 있습니다 — 터미널에서 쓸 키는 openmake-code agent setup 으로 넣으세요".to_owned(),
        providers::KeySource::Env(name) => format!(
            "환경 변수 {} 의 키를 썼습니다. 앱에 새 키를 넣었다면 그 키는 앱에만 있습니다 — 터미널에서 쓸 키는 그 환경 변수에 넣으세요",
            visible::line(name)
        ),
    };
    format!("{said}\n{more}")
}

/// 모델 서버의 오류를 연결에 맞는 글로 — 로그인·스코프 안내는 OpenMake 연결에서만 한다. 직접 연결은 서버마다 `code` 가 달라 상태 코드로만
/// 가른다.
///
/// 이름은 까닭마다 다르고, 따로 부를 것이 없으면 `link` 다.
fn link_reason(link: &Link, e: &ApiError, model: Option<&str>, keyed: bool) -> Said {
    let Link::Direct(p) = link else {
        return Said::new("link", &[], reason(e));
    };
    let url = p.base_url.as_str();
    let server = e.server().and_then(|s| s.server_message()).unwrap_or("");
    let sent = [server];
    let said = match server {
        "" => format!("{e}"),
        m => format!("{e}: {}", visible::line(m)),
    };
    if matches!(e, ApiError::ConnectTimeout) {
        let text = format!(
            "{e} — 주소와 http/https 를 확인하세요: {}",
            visible::line(url)
        );
        return Said::new("offline_slow", &[url], text);
    }
    if matches!(e, ApiError::Network) {
        let (name, port) = match without_port(url) {
            true => (
                "offline_port",
                " (포트가 없습니다. 예: http://127.0.0.1:11434/v1)",
            ),
            false => ("offline", ""),
        };
        let text = format!(
            "{e} — 모델 서버가 켜져 있는지 확인하세요: {}{port}",
            visible::line(url)
        );
        return Said::new(name, &[url], text);
    }
    match e.status() {
        Some(401 | 403) => Said::new("key", &[], key_refused(p, keyed)),
        Some(404) => {
            let (name, v1) = match url.contains("/v1") {
                true => ("not_found", ""),
                false => ("not_found_v1", ". 주소는 보통 /v1 로 끝납니다"),
            };
            let given: Vec<&str> = [Some(url), model].into_iter().flatten().collect();
            let model = model.map_or(String::new(), |m| format!(", 모델 {}", visible::line(m)));
            let text = format!(
                "주소나 모델 이름이 맞지 않습니다 — {}{model}{v1}",
                visible::line(url)
            );
            Said::new(name, &given, text)
        }
        Some(400 | 413 | 422) => Said::new(
            "turned_down",
            if server.is_empty() { &[] } else { &sent },
            format!(
                "{said} — 컨텍스트를 넘었다면 providers.json 의 context_tokens 를 서버의 실제 크기로 적으세요"
            ),
        ),
        Some(status) => {
            let status = status.to_string();
            let given = [status.as_str(), server];
            let sent = if server.is_empty() { 1 } else { 2 };
            Said::new("server_error", &given[..sent], said)
        }
        None => Said::new("link", &[], said),
    }
}

/// 읽은 것이 이 PC 밖으로 나간다고 알리는 글. `going` 은 이미 나눈 대화가 있는가다.
fn remote_notice(base_url: &str, going: bool) -> Said {
    let (name, talk) = match going {
        true => ("remote_talk", "지금까지의 대화와 "),
        false => ("remote", ""),
    };
    let text = format!(
        "주의: {talk}읽은 파일 내용이 {} 로 나갑니다.",
        visible::line(base_url)
    );
    Said::new(name, &[base_url], text)
}

/// 에이전트를 돌리는 데 드는 것 한 벌.
pub struct Desk<'a> {
    /// 무엇으로 붙었는가.
    link: Link,
    /// 원격 목적지 알림을 이미 찍었는가.
    told_remote: AtomicBool,
    ctx: &'a Context,
    /// 허용을 묻는 자리.
    front: Arc<dyn Front>,
    notes: Arc<dyn Notes>,
    env: Box<Env>,
    /// 명령을 묻지 않고 허용하는가.
    auto_approve: bool,
    /// 셸 명령과 로컬 MCP 서버를 가두는가.
    confine: bool,
    around: Option<Box<dyn Around>>,
    /// 가두지 못한다고 이미 알렸는가 — `/clear` 로 도구를 다시 만들어도 되풀이하지 않는다.
    told_unconfined: AtomicBool,
    folder: String,
    /// 이 폴더의 샌드박스로 정한 것 — `/clear` 뒤에도 잇는다.
    sandbox: KeptSandbox,
    client: ChatClient,
    pub models: Vec<Model>,
    /// 키를 보내는가 — 거절당했을 때의 글이 달라진다.
    keyed: bool,
    args: Wants,
    max_steps: usize,
    settings: Settings,
    mcp: Arc<McpServers>,
    /// 띄우지 않은 MCP 서버.
    unused: Vec<UnusedServer>,
    pub store: Store,
    /// 이을 세션이 마지막으로 붙은 곳 — 지금과 다르면 옮겨도 되는지 이미 물었다.
    last_link: Option<(String, String)>,
    /// 지금 쓰는 도구 — 띄운 서버를 끝낼 때 찾는다.
    live: Mutex<Option<Arc<Tools>>>,
    servers: Arc<ServerLog>,
    /// `/open` 이 복사한 것.
    pub shelf: open_url::Shelf,
    /// 도구가 결과를 자르기 전에 가릴 값.
    secrets: Redactor,
    /// 사용자 확장 — 확인 창의 닫힘도 쥔다.
    gathered: Arc<Gathered>,
    /// 허락된 꾸러미의 `mcp.json` — 서버마다 따로 묻는다.
    bundle_mcp: Vec<(String, String)>,
}

/// 되돌리기 자료의 알림 — 하나가 한 줄이다.
fn undo_said(notice: String) -> Said {
    let lines: Vec<&str> = notice.lines().collect();
    Said::new("undo", &lines, notice.as_str())
}

/// `last` 와 나눈 대화를 `now` 로 이으면 물을 것. 같은 곳이면 `None`.
pub fn moving((from, old): (String, String), now: &(String, String)) -> Option<Move> {
    // 주소를 모르는 OpenMake 의 세션은 지금도 OpenMake 이면 같은 곳으로 본다.
    if (&from, &old) == (&now.0, &now.1) || (old.is_empty() && from == now.0) {
        return None;
    }
    Some(Move {
        from: match (from.is_empty(), old.is_empty()) {
            (true, _) => From::Unknown,
            (_, true) => From::OpenMake,
            _ => From::At(old),
        },
        to: now.1.clone(),
    })
}

/// 세션이 마지막으로 붙은 곳(`last`)과 지금(`now`)이 다르면 알리고 묻는다 — 지금까지의 대화가 그리로 나간다.
async fn agree_to_move(
    (front, notes): (&dyn Front, &dyn Notes),
    chosen: bool,
    last: Option<(String, String)>,
    now: &(String, String),
) -> Result<(), Stop> {
    let Some(moving) = last.and_then(|l| moving(l, now)) else {
        return Ok(());
    };
    if front.can_ask() {
        return match front.early(Early::Move(moving)).await {
            Some(true) => Ok(()),
            _ => Err(Said::new("not_moved", &[], "그만두었습니다").into()),
        };
    }
    notes.warn("moving", &moving.told());
    if chosen {
        return Ok(());
    }
    Err("다른 곳으로 이으려면 --provider 를 주세요"
        .to_owned()
        .into())
}

/// 이어지는 대화 하나 — "모두 허용"은 `tools` 에 있어 세션과 함께 끝나고, 재개한 세션도 물려받지 않는다.
pub struct Session {
    /// 저장하지 않는 대화면 `None`.
    pub id: Option<String>,
    pub talk: Conversation,
    /// 전체 화면은 턴이 도는 동안에도 파일 이름을 여기서 찾는다.
    pub tools: Arc<Tools>,
    opts: AgentOptions,
    pub undo: Arc<Mutex<UndoStore>>,
    /// 지금 질문의 번호 — 변경 기록의 닫힘이 읽는다.
    pub question: Arc<AtomicUsize>,
    /// 다음 질문 앞에 붙일 줄.
    pub undone_note: Option<String>,
    /// 셸 명령 안내를 이미 했는가.
    pub undo_told: bool,
    /// 같은 망에 열렸다고 이미 알린 서버의 pid.
    exposed_told: BTreeSet<u32>,
    unused: Arc<[UnusedServer]>,
}

/// 대화를 붙들지 않고 읽는 손잡이 — 질문이 도는 동안에도 다른 태스크에서 쓴다. 파일은 대화와 같은 [`Tools`] 로만 읽어 경계도 같다.
#[derive(Clone)]
pub struct Look {
    pub tools: Arc<Tools>,
    pub undo: Arc<Mutex<UndoStore>>,
    /// 띄우지 않은 MCP 서버. 띄운 것과 띄우다 실패한 것은 `tools` 에 있다.
    pub unused: Arc<[UnusedServer]>,
    /// 하위 에이전트를 부를 수 있다.
    pub subagents: bool,
}

/// 띄우지 않은 MCP 서버 하나와 그 까닭. 이름은 받은 글이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnusedServer {
    pub name: String,
    /// 허락하지 않아서인가. 아니면 띄울 수 없어서다.
    pub refused: bool,
    pub why: Said,
}

impl Look {
    pub fn store(&self) -> MutexGuard<'_, UndoStore> {
        self.undo.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Session {
    pub fn store(&self) -> MutexGuard<'_, UndoStore> {
        self.undo.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn look(&self) -> Look {
        Look {
            tools: Arc::clone(&self.tools),
            undo: Arc::clone(&self.undo),
            unused: Arc::clone(&self.unused),
            subagents: !self.opts.subagents.is_empty(),
        }
    }

    pub fn opts(&self) -> &AgentOptions {
        &self.opts
    }

    pub fn set_access(&mut self, access: Access) {
        if std::mem::replace(&mut self.opts.access, access) != access {
            // 도구 정의와 시스템 프롬프트가 달라졌다.
            self.talk.forget_usage();
        }
    }
}

impl<'a> Desk<'a> {
    pub async fn new(
        ctx: &'a Context,
        given: Given,
        dir: &str,
        args: Wants,
        link: Link,
        mut secrets: Vec<String>,
    ) -> Result<Desk<'a>, Stop> {
        let Given {
            front,
            notes,
            key,
            env,
            auto_approve,
            sandbox,
            max_steps,
            mut around,
        } = given;
        let url = match &link {
            Link::OpenMake(cfg) => &cfg.server_url,
            Link::Direct(p) => &p.base_url,
        };
        if let Some(why) = insecure_http::refusal(url, ctx.insecure_http) {
            let why = format!("\x1b[31m{why}\x1b[0m");
            notes.warned(Said::new("insecure_http", &[url], why));
            return Err(Stop::Exit(1));
        }
        let folder = context::realpath(dir)?;
        let (settings, notice) = agent_config::load(&ctx.dir, &folder, &*env)?;
        if let Some(n) = notice {
            notes.warn("settings", &format!("주의: {n}"));
        }
        // 서버에 닿기 전에 한다 — 연결하지 못하고 끝나도 끈 것이 남는다.
        if let Some(a) = &around {
            a.settled(&settings);
        }
        if !settings.mcp.broken().is_empty() && !settings_are_closed(ctx, &settings)? {
            return Err(broken_servers(settings.mcp.broken()).into());
        }
        let limits = RequestLimits {
            timeout: CALL_TIMEOUT,
            body_max_bytes: RESPONSE_MAX,
        };
        let own = match &link {
            Link::OpenMake(cfg) => Some(cfg.api_key.clone()),
            Link::Direct(p) => key(p)?,
        };
        if let Some(k) = &own {
            warn_short(&*notes, k);
        }
        let keyed = own.is_some();
        // 부르는 쪽이 `secrets` 에 넣었는지에 기대지 않는다.
        secrets.extend(own.clone());
        let secrets = Redactor::new(secrets);
        let client = match &link {
            Link::OpenMake(cfg) => ApiKey::new(cfg.api_key.as_str())
                .and_then(|k| OpenAiClient::new(&cfg.server_url, k, limits, ctx.insecure_http))
                .map(ChatClient::new),
            Link::Direct(p) => own
                .map(|k| ApiKey::new(&k))
                .transpose()
                .and_then(|k| OpenAiClient::direct(&p.base_url, k, limits, ctx.insecure_http))
                .map(|http| ChatClient::new(http).usage_in_stream(p.usage_in_stream)),
        }
        .map_err(|e| reason(&e))?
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
            Start::New => None,
            Start::Id(id) => store.last_link(id),
            Start::Last => store.last()?.and_then(|id| store.last_link(&id)),
        };
        agree_to_move(
            (&*front, &*notes),
            args.chosen,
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
                return Err(link_reason(&link, &e, determined, keyed).into());
            }
        };
        if let Some(a) = &mut around {
            a.open(&folder, &settings, &link)?;
        }
        let skills_on = extra_tools(settings.tools, link.is_direct()).skill;
        let auto_edit = args.auto_edit.unwrap_or(settings.auto_edit);
        let (project, told) = received::allowed_project(
            &ctx.dir,
            &ctx.home,
            &folder,
            skills_on,
            (auto_approve, auto_edit),
            &*front,
        )
        .await;
        let kits = (ctx.home.as_str(), env("LOCALAPPDATA"));
        let (mut bundles, bundles_told) =
            received::allowed_bundles(&ctx.dir, &kits, &folder, (skills_on, auto_approve));
        let places = received::places(
            &ctx.dir,
            &ctx.home,
            &folder,
            (skills_on, auto_approve),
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
                .map(|n| format!("에이전트 {n}: 같은 이름이 이미 있어 파일의 것은 쓰지 않습니다"))
                .map(Said::from),
        );
        extensions::tell(&*notes, &gathered.notices);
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
            keyed,
            told_remote: AtomicBool::new(false),
            ctx,
            front,
            notes,
            env,
            auto_approve,
            confine: sandbox,
            max_steps,
            around,
            told_unconfined: AtomicBool::new(false),
            folder,
            sandbox: KeptSandbox::default(),
            client,
            models,
            args,
            settings,
            mcp: Arc::default(),
            unused: Vec::new(),
        })
    }

    /// 무엇으로 붙었는가.
    pub fn link(&self) -> &Link {
        &self.link
    }

    /// 허락받은 것까지 모은 확장.
    pub fn gathered(&self) -> &Gathered {
        &self.gathered
    }

    pub fn mcp_status(&self) -> Vec<McpStatus> {
        self.mcp.status()
    }

    /// 다음 질문에 보낼 컨텍스트가 몇 토큰인가.
    pub fn usage(&self, s: &mut Session) -> usize {
        usage(&self.client, &s.tools, &s.opts, &mut s.talk)
    }

    /// 앞의 대화를 줄인다. 줄일 것이 없으면 `None`.
    pub async fn compact(
        &self,
        s: &mut Session,
        on_event: &mut (dyn FnMut(Event<'_>) + Send),
    ) -> Result<Option<Compacted>, Stop> {
        compact(&self.client, &s.tools, &s.opts, &mut s.talk, on_event)
            .await
            .map_err(|e| self.stop(e, &s.opts.model))
    }

    /// 도는 대화의 모델을 바꾼다.
    pub async fn change_model(&self, s: &mut Session, id: &str) -> Result<(), String> {
        self.choose(&mut s.opts, Some(id), s.talk.questions() > 0)
            .await?;
        s.talk.forget_usage();
        Ok(())
    }

    /// 새 대화로 갈아 끼운다. 되지 않으면 하던 대화가 그대로다.
    pub async fn renew(&self, s: &mut Session) -> Result<(), Stop> {
        // 새 id 와 새 저장소를 먼저 만들고 도구를 만든다 — 변경이 새 세션의 저장소에 간다.
        let (id, talk) = self.fresh()?;
        let (undo, question) = self.undo_of(id.as_deref(), &talk);
        let tools = self.tools(Arc::clone(&undo), Arc::clone(&question)).await?;
        s.opts.instructions = self.guide(&tools).await;
        (s.id, s.talk, s.tools) = (id, talk, tools);
        (s.undo, s.question) = (undo, question);
        s.undone_note = None;
        Ok(())
    }

    /// 스킬 도구가 켜져 있는가 — 꺼져 있으면 스킬을 찾지 않았다.
    pub fn skills_on(&self) -> bool {
        extra_tools(self.settings.tools, self.link.is_direct()).skill
    }

    /// 모델 서버가 있는 곳 — 이 PC 면 `None`, 아니면 호스트 이름.
    pub fn away(&self) -> Option<&str> {
        (!self.client.is_local()).then(|| self.client.host())
    }

    /// 모델 서버에 닿는가.
    pub fn reached(&self) -> Reached {
        self.client.reached()
    }

    /// 작업 폴더의 전체 경로.
    pub fn folder(&self) -> &str {
        &self.folder
    }

    /// 상태 줄에 보일 폴더 — 홈은 `~` 로 줄인다.
    pub fn short_folder(&self) -> String {
        self.ctx.short(&self.folder)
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
    fn stop(&self, e: AgentError, model: &str) -> Stop {
        let text = visible::line(&e.to_string());
        Stop::Named(match e {
            AgentError::Api(e) => link_reason(&self.link, &e, Some(model), self.keyed),
            AgentError::StepLimit(_) => Said::new(
                "step_limit",
                &[],
                format!("{text} — 더 돌리려면 --max-steps 를 늘리세요"),
            ),
            AgentError::SameFailure { what, times } => {
                Said::new("same_failure", &[&what, &times.to_string()], text)
            }
            AgentError::SameResult { what, times } => {
                Said::new("same_result", &[&what, &times.to_string()], text)
            }
        })
    }

    /// 쓸 모델을 정하고 알린다. OpenMake 연결에서는 외부 모델을 고르지 않는다 — 파일 내용이 밖으로 나가는 것은 사용자가 id로 정한다.
    /// `going`은 이미 나눈 대화가 있는가다.
    async fn choose(
        &self,
        opts: &mut AgentOptions,
        id: Option<&str>,
        going: bool,
    ) -> Result<(), Said> {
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
                    return Err(Said::new(
                        "no_model",
                        &[],
                        "모델을 알아내지 못했습니다 — providers.json 의 model 이나 --model 로 정하세요",
                    ));
                }
                None => {
                    let names: Vec<String> =
                        self.models.iter().map(|m| visible::line(&m.id)).collect();
                    return Err(Said::new(
                        "many_models",
                        &[],
                        format!(
                            "모델이 여럿입니다: {} — providers.json 의 model 이나 --model 로 정하세요",
                            names.join(", ")
                        ),
                    ));
                }
            };
            if !self.client.is_local() && !self.told_remote.swap(true, Ordering::Relaxed) {
                self.notes.warned(remote_notice(&p.base_url, going));
            }
            self.notes
                .info("model", &format!("모델: {}", visible::line(&model)));
            let (context, notice) = self.direct_context(&model).await;
            if let Some(notice) = notice {
                self.notes.info("context", &notice);
            }
            opts.context_tokens = context;
            opts.model = model;
            return Ok(());
        }
        let model = match id {
            Some(id) => {
                if let Some(p) = external_provider(&self.models, id) {
                    let (name, talk) = match going {
                        true => ("external_model_talk", "지금까지의 대화와 "),
                        false => ("external_model", ""),
                    };
                    let text = format!(
                        "주의: 외부 모델입니다 — {talk}읽은 파일 내용이 {} 로 나갑니다.",
                        visible::line(&p)
                    );
                    self.notes.warned(Said::new(name, &[&p], text));
                }
                id.to_owned()
            }
            None => self
                .models
                .iter()
                .find(|m| m.is_own())
                .map(|m| m.id.clone())
                .ok_or_else(|| {
                    "서버에 자체 운영 모델이 없습니다 — 외부 모델을 쓰려면 --model 로 지정하세요"
                        .to_owned()
                })?,
        };
        self.notes
            .info("model", &format!("모델: {}", visible::line(&model)));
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
                let text = format!(
                    "주의: 하위 에이전트 {} 은 외부 모델입니다 — 맡긴 일과 읽은 파일 내용이 {} 로 나갑니다.",
                    a.name,
                    visible::line(&p)
                );
                self.notes
                    .warned(Said::new("external_subagent", &[&a.name, &p], text));
            }
        }
        AgentOptions {
            max_steps: self
                .args
                .max_steps
                .or(self.settings.max_steps)
                .unwrap_or(self.max_steps),
            stream: true,
            access: if self.args.plan {
                Access::ReadOnly
            } else {
                Access::Full
            },
            subagents,
            guidance: (self.around.as_ref())
                .map(|a| a.guidance())
                .unwrap_or_default(),
            ..AgentOptions::default()
        }
    }

    /// `/provider`의 글 — 키 값은 없다.
    pub fn provider_lines(&self) -> String {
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
                for u in &all.unusable {
                    let (name, why) = (visible::line(&u.name), visible::line(&u.why));
                    lines.push(format!("{name} — 쓸 수 없습니다: {why}"));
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
        let home_inside = crate::trust::within(&self.ctx.dir, &self.ctx.home, &self.folder);
        let received = received_mcp::read(
            &self.folder,
            &self.bundle_mcp,
            self.auto_approve,
            home_inside,
        );
        let isolation = self.isolation(received.has_local()).await;
        let confined = matches!(isolation, Isolation::On(_));
        let received_mcp::Allowed {
            config: more,
            notices: told,
            unused,
        } = received_mcp::allowed(
            received,
            &self.settings.mcp,
            &self.ctx.dir,
            &self.folder,
            confined,
            (&*self.front, &self.env),
        )
        .await;
        for t in told {
            let shown = |t| self.notes.received(&format!("주의: {t}"));
            self.notes.warned(t.told(shown));
        }
        self.unused = unused;
        self.settings.mcp = std::mem::take(&mut self.settings.mcp).merged(more);
        let mcp = &self.settings.mcp;
        if mcp.servers().is_empty() && mcp.broken().is_empty() && mcp.notes().is_empty() {
            return;
        }
        for note in mcp.notes() {
            self.notes
                .warn("mcp_setting", &self.notes.received(&format!("MCP {note}")));
        }
        for s in mcp.servers() {
            for note in Limits::default().with(s.timeouts()).1 {
                self.notes.warn(
                    "mcp_limit",
                    &visible::line(&format!("MCP {}: {note}", s.name())),
                );
            }
        }
        self.mcp = Arc::new(McpServers::unstarted(mcp));
        if !mcp.servers().is_empty() {
            self.start_servers(isolation).await;
        }
        for s in self.mcp.status() {
            if s.state != McpState::Off {
                self.notes.info("mcp_state", &mcp_line(&*self.notes, &s));
            }
        }
        self.check_grants();
    }

    async fn start_servers(&mut self, isolation: Isolation) {
        self.notes.info("mcp_starting", "MCP 서버를 띄우는 중…");
        let launch = match LaunchContext::from_process(self.ctx.home.clone().into()) {
            Ok(l) => l.with_isolation(isolation),
            Err(e) => {
                let text = format!("주의: MCP 서버를 쓰지 않습니다 — {e}");
                let why = Said::new("mcp_off", &[&e.to_string()], text);
                let servers = self.settings.mcp.servers().iter();
                let left = servers.filter(|s| s.enabled()).map(|s| UnusedServer {
                    name: s.name().to_owned(),
                    refused: false,
                    why: why.clone(),
                });
                self.unused.extend(left);
                self.notes.warned(why);
                return;
            }
        };
        for s in self.settings.mcp.servers().iter().filter(|s| s.enabled()) {
            if let Some(dir) = launch.new_data_dir(s) {
                self.notes.info(
                    "mcp_isolated",
                    &first_isolated(s.name(), &self.ctx.short(&dir), s.received()),
                );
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
                    self.notes.warn("mcp_unknown_tool", &format!(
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
        Ok(host(self.ctx)?
            .with_auto_approve(self.auto_approve)
            .with_sandbox(self.confine))
    }

    /// 도구 한 벌 — "모두 허용"의 상태는 여기 있어 새로 만들면 풀린다.
    async fn tools(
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
            (Arc::clone(&self.front), Arc::clone(&self.notes)),
            asker.clone(),
            Arc::clone(&self.gathered),
        );
        let ask: ConfirmFn = Box::new(move |req| {
            let skill = extensions::skill_file(&req.command, &gathered.skills);
            let ((front, notes), asker) = (t.clone(), who.clone());
            let who = who.subagent();
            Box::pin(async move {
                if !front.can_ask() {
                    notes.warn(
                        "cannot_ask",
                        "  표준 입력이 터미널이 아니라 물을 수 없어 명령을 거절합니다.",
                    );
                    return ConfirmAnswer::No;
                }
                let more = ExecMore {
                    bulk,
                    subagent: who,
                    skill,
                };
                let _waiting = asker.waiting();
                front.exec(req, more).await
            })
        });
        let front = Arc::clone(&self.front);
        let core = host
            .build_core(&self.folder, ask, Box::new(|| {}), Box::new(|_, _| {}))?
            .with_kept_sandbox(&self.sandbox)
            .on_exec_abandoned(Box::new(move |error| front.abandoned(error)));
        let changes = if self.args.auto_edit.unwrap_or(self.settings.auto_edit) {
            ChangePolicy::Allow
        } else if self.front.can_ask() {
            let (front, who) = (Arc::clone(&self.front), asker.clone());
            ChangePolicy::Ask(Box::new(move |c| {
                let (asked, waiting) = (front.change(c, who.subagent()), who.waiting());
                Box::pin(async move {
                    let _waiting = waiting;
                    asked.await
                })
            }))
        } else {
            ChangePolicy::Refuse(NOT_A_TERMINAL.to_owned())
        };
        let mcp = McpPolicy {
            allow: self.settings.mcp_allow.clone(),
            ask: if self.front.can_ask() {
                let (front, who) = (Arc::clone(&self.front), asker.clone());
                Ok(Box::new(move |c| {
                    let (asked, waiting) = (front.mcp(c, who.subagent()), who.waiting());
                    Box::pin(async move {
                        let _waiting = waiting;
                        asked.await
                    })
                }))
            } else {
                Err(NO_ONE_TO_ASK_MCP.to_owned())
            },
        };
        let fs_ms = fs_timeout_from_env((self.env)("OMK_BRIDGE_FS_TIMEOUT_MS").as_deref());
        let tools = Tools::new(core, fs_ms, changes).await?;
        if let Some(why) = tools.notice() {
            self.notes
                .warn("tools", &format!("주의: {}", visible::line(&why)));
        }
        // 명령을 거절하고 있으면 가두지 않은 채 도는 것이 없다.
        if !tools.refuses_commands() && !self.told_unconfined.swap(true, Ordering::Relaxed) {
            let confined = sandboxed || tools.uses_bwrap();
            unconfined::tell(&*self.notes, confined, &self.link, self.auto_approve);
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

    /// 끝낸다 — MCP 서버와 띄운 서버를 닫고, 둘러싼 것의 끝을 기다린다.
    pub async fn close(&self) {
        let around = async {
            if let Some(a) = &self.around {
                a.finish().await;
            }
        };
        tokio::join!(self.mcp.close(), self.close_servers(), around);
    }

    /// 같은 망에 열린 서버를 서버마다 한 번 알린다.
    async fn tell_exposed(&self, tools: &Tools, told: &mut BTreeSet<u32>) {
        for server in tools.servers().await {
            if server.exposed && server.pid.is_some_and(|pid| told.insert(pid)) {
                let text = format!(
                    "주의: 서버 {} 는 같은 망의 다른 기기에서도 보일 수 있습니다.",
                    visible::line(&server.name)
                );
                self.notes
                    .warned(Said::new("server_exposed", &[&server.name], text));
            }
        }
    }

    /// 지침 파일을 읽어 시스템 프롬프트에 붙일 글로 만든다. 쓰지 못하는 것은 알리고 넘어간다.
    async fn guide(&self, tools: &Tools) -> String {
        let mut found = Vec::new();
        for g in [
            agent_config::user_guide(&self.ctx.dir, &self.folder),
            tools.project_guide().await,
        ] {
            match g {
                Ok(g) => found.extend(g),
                Err(e) => self
                    .notes
                    .warn("guide_unreadable", &format!("주의: {}", visible::line(&e))),
            }
        }
        if !found.is_empty() {
            let names: Vec<&str> = found.iter().map(|g| g.name.as_str()).collect();
            self.notes
                .info("guides", &format!("지침: {}", names.join(", ")));
        }
        instructions(&found)
    }

    /// 새로 시작하거나 저장한 것을 잇는다. `save` 는 새 대화를 저장할지다.
    pub async fn begin(&mut self, save: bool) -> Result<Session, Stop> {
        let id = match &self.args.start {
            Start::New => None,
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
                let (loaded, journal) = self.store.resume(&id).map_err(|e| {
                    e.told(|e| format!("세션 {} 을 열지 못했습니다: {e}", visible::line(&id)))
                })?;
                for n in &loaded.notices {
                    let n = visible::line(n);
                    let text = format!("주의: 세션 파일 — {n}");
                    self.notes.warned(Said::new("session", &[&n], text));
                }
                let mut talk = loaded.conversation;
                talk.save_to(&loaded.header.id, journal);
                self.notes.info(
                    "resumed",
                    &format!("세션 {id} 을 이어 합니다(질문 {}개).", talk.questions()),
                );
                let gone = talk.withdraw(|p| self.gathered.places.contains(p));
                for line in withdrawn(&gone) {
                    self.notes.info("withdrawn", &line);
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
            self.notes.info(
                "auto_edit",
                "설정에 따라 파일 변경을 묻지 않습니다(--ask-edit 를 주면 묻습니다).",
            );
        }
        // 한 번 묻는 계획 모드에서는 MCP 도구를 쓸 일이 없다.
        if save || !self.args.plan {
            self.connect().await;
        }
        undo_store::sweep(self.store.dir());
        open_url::sweep(self.store.dir());
        for told in server_log::leftovers(self.store.dir()) {
            self.notes.info("server_leftover", &told);
        }
        let (undo, question) = self.undo_of(id.as_deref(), &talk);
        let tools = self.tools(Arc::clone(&undo), Arc::clone(&question)).await?;
        opts.instructions = self.guide(&tools).await;
        let fixed = overhead(&self.client, &tools, &opts);
        if fixed > opts.context_tokens / 2 {
            self.notes.warn("guide_large", &format!(
                "주의: 지침과 도구 정의만 약 {fixed} 토큰입니다(컨텍스트 {} 토큰) — 지침을 줄이거나 MCP 서버를 끄세요.",
                opts.context_tokens
            ));
        }
        let mut untold: Vec<String> = talk.servers_gone().into_iter().map(Into::into).collect();
        untold.extend(crate::undo::untold(
            &undo.lock().unwrap_or_else(PoisonError::into_inner),
            talk.questions(),
        ));
        Ok(Session {
            id,
            undone_note: (!untold.is_empty()).then(|| untold.join("\n")),
            talk,
            tools,
            opts,
            undo,
            question,
            undo_told: false,
            exposed_told: BTreeSet::new(),
            unused: self.unused.clone().into(),
        })
    }

    /// 이어 여는 세션의 연결을 지금 연결로 바꾼다 — 묻는 일은 [`Desk::new`] 가 서버에 붙기 전에 끝냈다. 그사이에 달라졌으면 다시 묻는다.
    async fn check_link(&self, talk: &mut Conversation, resumed: bool) -> Result<(), Stop> {
        let last = resumed.then(|| linked(talk));
        let now = self.link.dest();
        if last != self.last_link {
            agree_to_move((&*self.front, &*self.notes), self.args.chosen, last, &now).await?;
        }
        talk.set_link(&now.0, &now.1);
        Ok(())
    }

    /// 그 세션의 되돌리기 저장소와 질문 번호 — 저장하지 않는 대화면 메모리에만 둔다. 저장소는 파일을 바꾼 질문만 알아, 답만 한 질문은
    /// 대화에서 센다.
    fn undo_of(
        &self,
        id: Option<&str>,
        talk: &Conversation,
    ) -> (Arc<Mutex<UndoStore>>, Arc<AtomicUsize>) {
        let mut store = match id {
            Some(id) => UndoStore::open(self.store.dir(), id),
            None => UndoStore::in_memory(),
        };
        if let Some(notice) = store.take_notice() {
            self.notes.warned(undo_said(notice));
        }
        let question = store.last_question().max(talk.questions());
        (
            Arc::new(Mutex::new(store)),
            Arc::new(AtomicUsize::new(question)),
        )
    }

    /// 저장하는 빈 대화.
    fn fresh(&self) -> Result<(Option<String>, Conversation), String> {
        let (id, journal) = self.store.start()?;
        let mut talk = Conversation::default();
        talk.save_to(&id, journal);
        let (provider, dest) = self.link.dest();
        talk.set_link(&provider, &dest);
        Ok((Some(id), talk))
    }

    /// 질문 하나 — 알릴 것은 `screen` 이 찍는다. `began` 은 사용자가 이 질문을 시작한 때다. 답이 온전한지를 돌려준다.
    pub async fn ask(
        &self,
        s: &mut Session,
        question: &str,
        began: Began,
        screen: &mut dyn Progress,
    ) -> Result<Whole, Stop> {
        // 앞의 질문이 대화에 적히기 전에 멈추면 표시가 남는다.
        s.talk.set_received(None);
        self.put(s, question, began, screen).await
    }

    /// 받은 글의 표시를 정한 뒤에 묻는다 — [`Desk::ask`] 와 `ask_called` 의 몸이다.
    pub(crate) async fn put(
        &self,
        s: &mut Session,
        question: &str,
        began: Began,
        screen: &mut dyn Progress,
    ) -> Result<Whole, Stop> {
        // 도중에 버려지면 `round` 도 버려지며 중단으로 남는다.
        let mut round = match &self.around {
            Some(a) => {
                let q = Question {
                    opts: &s.opts,
                    session: s.id.as_deref(),
                    nth: s.talk.questions() + 1,
                    began,
                };
                Some(a.begin(q).await)
            }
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
        // 도중에 버려지면 멈춘 것으로 적힌다.
        let mut ending = s.talk.ending();
        let done = run(
            &self.client,
            &s.tools,
            &s.opts,
            &mut s.talk,
            &sent,
            &mut |e| {
                if let Some(r) = &mut round {
                    r.see(&e, &mut || screen.close_line());
                }
                screen.show(&e);
            },
        )
        .await;
        let how = match &done {
            Ok(d) if !d.answer.trim().is_empty() => Finish::Done(d.whole),
            Ok(_) => Finish::Failed,
            Err(e) => e.halt().map_or(Finish::Failed, Finish::Halted),
        };
        ending.set(how, &s.talk);
        drop(ending);
        if let Some(r) = &mut round {
            r.end(&done);
        }
        screen.close_line();
        if let Some(notice) = s.store().take_notice() {
            self.notes.warned(undo_said(notice));
        }
        self.tell_exposed(&s.tools, &mut s.exposed_told).await;
        let done = done.map_err(|e| self.stop(e, &s.opts.model))?;
        if done.cut_off {
            self.notes
                .warn("cut_off", "모델의 길이 상한에 걸려 답이 잘렸습니다.");
        }
        if done.answer.trim().is_empty() {
            let why = done.why_empty.unwrap_or("모델이 빈 답을 돌려주었습니다");
            return Err(why.to_owned().into());
        }
        Ok(done.whole)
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

fn broken_servers(broken: &[Broken]) -> Said {
    let each: Vec<String> = (broken.iter())
        .map(|b| format!("{}: {}", b.name, b.why))
        .collect();
    let mut out =
        "MCP 서버의 설정이 틀려 시작하지 않습니다 — 허락한 명령이나 서버가 설정 파일을 읽을 수 있어, 틀린 서버에 적힌 비밀을 지키지 못합니다."
            .to_owned();
    for b in &each {
        out.push_str("\n  ");
        out.push_str(&visible::line(b));
    }
    out += "\n그 서버를 고치거나 빼면 시작합니다(~/.openmake/agent.json).";
    let each: Vec<&str> = each.iter().map(String::as_str).collect();
    Said::new("mcp_broken", &each, out)
}

/// `Redactor` 가 가리지 않는 길이의 키를 쓰면 알린다.
fn warn_short(notes: &dyn Notes, key: &str) {
    if key.len() < omk_api::REDACT_MIN_BYTES {
        notes.warn(
            "short_key",
            "이 키는 짧아 가리지 못합니다 — 화면과 기록에 그대로 남을 수 있습니다.",
        );
    }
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
pub fn mcp_line(notes: &dyn Notes, s: &McpStatus) -> String {
    let short = |t: &str| visible::line(&text::head16(t, MCP_SHOWN));
    match &s.state {
        McpState::Off => format!("MCP {}: 꺼짐(설정)", s.name),
        McpState::Failed { why, stderr, .. } => {
            let mut out = format!(
                "\x1b[33m{}\x1b[0m",
                notes.received(&format!(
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

/// 대화를 열지 않고 저장된 것을 보일 때 가리는 것 — 아는 비밀과 MCP 설정의 비밀.
pub fn hiding(
    ctx: &Context,
    folder: &str,
    secrets: Vec<String>,
    env: &Env,
    notes: &dyn Notes,
) -> impl Fn(&str) -> String + use<> {
    let secrets = Redactor::new(secrets);
    let settings = match agent_config::load(&ctx.dir, folder, env) {
        Ok((s, _)) => {
            let broken: Vec<&str> = s.mcp.broken().iter().map(|b| b.name.as_str()).collect();
            if !broken.is_empty() {
                notes.warn("unhidden", &format!(
                    "주의: 설정이 틀린 MCP 서버({})에 적힌 비밀은 가리지 못합니다 — ~/.openmake/agent.json 에서 고치거나 빼세요",
                    visible::line(&broken.join(", "))
                ));
            }
            s
        }
        Err(e) => {
            notes.warn(
                "unhidden",
                &format!(
                    "주의: 설정을 읽지 못해 거기 적힌 비밀은 가리지 못합니다. {}",
                    visible::line(&e)
                ),
            );
            Settings::default()
        }
    };
    move |t| settings.mcp.redact(&secrets.hide(t))
}

/// 이 PC 가 아는 비밀 — 로그인 키와 모든 제공자의 키, 읽지 못해 옮겨 둔 설정의 키(옛 판이 남긴 것은 여기서 옮긴다). 고르지 않은 제공자의 키도 명령의 출력에 섞일 수 있다.
pub fn known_secrets(
    ctx: &Context,
    loaded: &Result<Option<providers::Providers>, String>,
    login: Option<&Config>,
    env: &Env,
    notes: &dyn Notes,
) -> Vec<String> {
    let listed = loaded.as_ref().ok().and_then(Option::as_ref);
    let mut secrets = listed.map(|p| p.secrets(env)).unwrap_or_default();
    let (moved, stuck) = providers::gather(&ctx.dir);
    if moved > 0 {
        let text = format!(
            "옛 판이 남긴 읽지 못하는 providers.json {moved}개를 ~/.openmake/broken 폴더로 옮겼습니다. API 키가 있을 수 있으니 필요 없으면 지우세요."
        );
        notes.warned(Said::new("old_providers", &[&moved.to_string()], text));
    }
    if let Some(why) = stuck {
        let text = format!(
            "주의: 옛 판이 남긴 providers.json.broken-… 을 ~/.openmake/broken 폴더로 옮기지 못했습니다. API 키가 있을 수 있으니 필요 없으면 지우세요. {}",
            visible::line(&why)
        );
        notes.warned(Said::new("old_providers_stuck", &[&why], text));
    }
    secrets.extend(providers::spilled(&ctx.dir, loaded.is_err()));
    secrets.extend(login.map(|cfg| cfg.api_key.clone()));
    secrets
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
    use super::{key_refused, without_port};
    use crate::providers::{KeySource, Provider};

    /// 쓴 키가 어디 것인지와, 앱에 넣은 키는 앱에만 있다는 것을 말한다. 키의 값은 말하지 않는다. 파일에 없는 키를 준 쪽(앱)의 글은 한 줄이다.
    #[test]
    fn a_refused_key_is_told_with_where_it_came_from() {
        let said = |key: KeySource, keyed| {
            let p = Provider {
                name: "local".to_owned(),
                base_url: "https://api.example.com/v1".to_owned(),
                key,
                model: None,
                context_tokens: None,
                models: std::collections::BTreeMap::new(),
                usage_in_stream: true,
            };
            key_refused(&p, keyed)
        };
        let before = "키가 받아들여지지 않았습니다 — providers.json 의 local 을 확인하세요";
        assert_eq!(said(KeySource::None, true), before);
        // 터미널은 파일이나 환경 변수의 키를 보낸 뒤다.
        for (key, from) in [
            (
                KeySource::Value("sk-in-file".to_owned()),
                "파일에 적힌 키를",
            ),
            (
                KeySource::Env("MY_KEY".to_owned()),
                "환경 변수 MY_KEY 의 키를",
            ),
        ] {
            let all = said(key, true);
            let added = all.strip_prefix(before).unwrap_or_default();
            assert!(added.starts_with(&format!("\n{from}")), "{all}");
            assert!(added.contains("그 키는 앱에만 있습니다"), "{all}");
            assert!(!all.contains("sk-in-file"), "{all}");
        }
        let without = said(KeySource::None, false);
        let added = without.strip_prefix(before).unwrap_or_default();
        assert_eq!(
            added,
            "\n이 연결에는 키가 적혀 있지 않습니다. 앱에서 만든 연결이면 키는 앱에만 있습니다 — openmake-code agent setup 으로 넣으세요"
        );
    }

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
