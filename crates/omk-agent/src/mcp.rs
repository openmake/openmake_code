//! 사용자 설정의 MCP 서버(`omk-mcp`) — 세션 시작 때 붙이고, 도구를 `<서버>__<도구>` 로 내고, 부를 때마다 묻는다.
//!
//! 서버가 준 이름·설명·결과는 믿지 않는 글이다. 서버가 스스로 읽기 전용이라고 해도(`readOnlyHint`) 묻는다 — 묻지 않는 것은 사용자의
//! 설정([`McpGrant`])과 답뿐이다.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;

use omk_mcp::{Client, LaunchContext, Limits, McpConfig, McpError, ServerConfig, Tool, connect};
use serde_json::{Map, Value, json};

use crate::spec::not_run;
use crate::tools::{Cause, Failed, ToolResult};

/// 사용자에게 보일 호출 하나. 글은 모두 믿지 않는 입력이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpCall {
    pub server: String,
    pub tool: String,
    /// 줄을 나눠 적은 JSON — 서버에 보낼 인자 전부다.
    pub arguments: String,
    /// 서버가 샌드박스 안에서 도는가. 원격 서버면 `None`.
    pub isolated: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpAnswer {
    Yes,
    /// 이 세션 동안 이 도구.
    Always,
    No,
}

/// 확인에서 거부한 호출의 결과 — 이 글자와 같은가로 가린다.
pub(crate) const CALL_REJECTED: &str = "사용자가 이 MCP 도구 호출을 거절했습니다";

pub type McpConfirm =
    Box<dyn Fn(McpCall) -> Pin<Box<dyn Future<Output = McpAnswer> + Send>> + Send + Sync>;

/// 설정이 묻지 않게 한 범위.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpGrant {
    /// 서버의 도구 모두.
    Server,
    Tools(BTreeSet<String>),
}

/// MCP 도구 호출을 어떻게 허용할지.
pub struct McpPolicy {
    /// 서버 이름마다 묻지 않을 것.
    pub allow: BTreeMap<String, McpGrant>,
    /// 묻는 길 — 물을 수 없으면 모델에 돌려줄 거절 까닭.
    pub ask: Result<McpConfirm, String>,
}

/// 서버 하나의 상태 — 글은 서버가 준 것이 섞여 있다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpStatus {
    pub name: String,
    /// 샌드박스 안에서 띄우는가. 원격 서버이거나 프로그램을 띄우지도 못했으면 `None`.
    pub isolated: Option<bool>,
    /// 받은 저장소·꾸러미의 서버인가.
    pub received: bool,
    pub state: McpState,
}

/// 쓰지 못하는 까닭의 종류 — 서버가 준 글도, 설정의 값(주소·명령·경로)도 들지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpTrouble {
    /// 설정에 적힌 것이 틀렸다.
    Setting,
    NoProgram,
    NotStarted,
    Unreachable,
    Slow,
    /// 서버가 끝났거나 연결을 닫았다.
    Ended,
    /// HTTP 로 거절했다.
    Refused(u16),
    /// 답이 규격에 맞지 않거나 오류다.
    Answer,
}

impl McpTrouble {
    fn of(e: &McpError) -> McpTrouble {
        match e {
            McpError::Spawn(std::io::ErrorKind::NotFound) => McpTrouble::NoProgram,
            McpError::Spawn(_) | McpError::Cwd(_) | McpError::Sandbox(_) => McpTrouble::NotStarted,
            McpError::Network => McpTrouble::Unreachable,
            McpError::Timeout => McpTrouble::Slow,
            McpError::Closed => McpTrouble::Ended,
            McpError::HttpStatus(n) | McpError::Redirect(n) => McpTrouble::Refused(*n),
            _ => McpTrouble::Answer,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpState {
    /// 설정에서 꺼 두었다.
    Off,
    Failed {
        trouble: McpTrouble,
        why: String,
        /// 서버의 표준 오류 끝부분(설정의 비밀은 가렸다). 사용자에게만 보인다.
        stderr: String,
    },
    Up {
        tools: usize,
        /// 뺀 도구의 이름과 까닭.
        skipped: Vec<(String, &'static str)>,
        /// 마지막 호출에서 연결이 끊겨 있었다.
        lost: bool,
    },
}

struct Up {
    /// 끝내면 비운다.
    client: Mutex<Option<Arc<Client>>>,
    tools: Vec<Tool>,
    skipped: Vec<(String, &'static str)>,
    lost: AtomicBool,
}

enum State {
    Off,
    Failed {
        trouble: McpTrouble,
        why: String,
        stderr: String,
    },
    Up(Up),
}

struct Server {
    config: ServerConfig,
    isolated: Option<bool>,
    state: State,
}

/// 붙여 둔 서버들 — 대화를 새로 시작해도 그대로 쓴다. 다 쓰면 [`McpServers::close`]. 그냥 버리면 자식을 바로 강제로 끝낸다.
#[derive(Default)]
pub struct McpServers {
    servers: Vec<Server>,
    /// 가릴 비밀과 틀린 서버(상태에만 보인다).
    config: McpConfig,
}

/// 함께 돌려 차례대로 모은다. 태스크로 띄우지 않는다 — 버리면 그 자리에서 모두 버려져, 바로 이어 프로그램이 끝나도 자식이 남지 않는다.
async fn together<T>(jobs: impl Iterator<Item = impl Future<Output = T>>) -> Vec<T> {
    let mut jobs: Vec<_> = jobs.map(|j| (Box::pin(j), None)).collect();
    std::future::poll_fn(|cx| {
        for (job, done) in jobs.iter_mut().filter(|(_, done)| done.is_none()) {
            if let Poll::Ready(v) = job.as_mut().poll(cx) {
                *done = Some(v);
            }
        }
        if jobs.iter().all(|(_, done)| done.is_some()) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    jobs.into_iter().filter_map(|(_, done)| done).collect()
}

/// 상태와, 프로그램을 띄워 보기는 했는가.
async fn open(config: &ServerConfig, launch: &LaunchContext) -> (State, bool) {
    if !config.enabled() {
        return (State::Off, true);
    }
    let failed = |trouble, why: String, stderr| State::Failed {
        trouble,
        why: config.redact(&why),
        stderr,
    };
    let client = match connect(config, launch, Limits::default().with(config.timeouts()).0).await {
        Ok(c) => c,
        Err(e) => {
            let ran = !matches!(e.error, McpError::Spawn(_));
            return (
                failed(McpTrouble::of(&e.error), e.error.to_string(), e.stderr),
                ran,
            );
        }
    };
    let state = match client.list_tools().await {
        Ok(list) => State::Up(Up {
            client: Mutex::new(Some(Arc::new(client))),
            tools: list.tools,
            skipped: list
                .rejected
                .into_iter()
                .map(|r| (r.name, r.reason))
                .collect(),
            lost: AtomicBool::new(false),
        }),
        Err(e) => {
            client.close().await;
            let why = format!("도구 목록을 읽지 못했습니다: {e}");
            failed(McpTrouble::of(&e), why, String::new())
        }
    };
    (state, true)
}

impl McpServers {
    /// 설정의 서버를 함께 띄운다. 실패한 서버는 상태로만 남고 나머지로 계속한다. 도중에 버리면 띄운 자식도 끝난다.
    pub async fn start(config: &McpConfig, launch: &LaunchContext) -> McpServers {
        let one = async |c: &ServerConfig| {
            let (state, ran) = open(c, launch).await;
            Server {
                config: c.clone(),
                isolated: launch.isolates(c).filter(|_| ran),
                state,
            }
        };
        McpServers {
            servers: together(config.servers().iter().map(one)).await,
            config: config.clone(),
        }
    }

    /// 하나도 띄우지 않는다 — 틀린 서버를 상태에 보이고 설정의 비밀은 가린다.
    pub fn unstarted(config: &McpConfig) -> McpServers {
        McpServers {
            servers: Vec::new(),
            config: config.clone(),
        }
    }

    pub fn status(&self) -> Vec<McpStatus> {
        let state = |s: &State| match s {
            State::Off => McpState::Off,
            State::Failed {
                trouble,
                why,
                stderr,
            } => McpState::Failed {
                trouble: *trouble,
                why: why.clone(),
                stderr: stderr.clone(),
            },
            State::Up(u) => McpState::Up {
                tools: u.tools.len(),
                skipped: u.skipped.clone(),
                lost: u.lost.load(Ordering::SeqCst),
            },
        };
        let row = |s: &Server| McpStatus {
            name: s.config.name().to_owned(),
            isolated: s.isolated,
            received: s.config.received(),
            state: state(&s.state),
        };
        let mut out: Vec<McpStatus> = self.servers.iter().map(row).collect();
        out.extend(self.config.broken().iter().map(|b| McpStatus {
            name: b.name.clone(),
            isolated: None,
            received: false,
            state: McpState::Failed {
                trouble: McpTrouble::Setting,
                why: b.why.clone(),
                stderr: String::new(),
            },
        }));
        out
    }

    /// 서버가 가진 도구의 이름 — 서버가 준 글이다. 붙지 못한 서버면 비었다.
    pub fn tool_names(&self, server: &str) -> Vec<&str> {
        let mut all = self.servers.iter().filter(|s| s.config.name() == server);
        match all.next().map(|s| &s.state) {
            Some(State::Up(u)) => u.tools.iter().map(Tool::name).collect(),
            _ => Vec::new(),
        }
    }

    /// 서버가 가진 도구인가 — 설정의 오타를 알리는 데 쓴다. 붙지 못한 서버면 알 수 없어 `None`.
    pub fn has_tool(&self, server: &str, tool: &str) -> Option<bool> {
        self.servers.iter().find_map(|s| match &s.state {
            State::Up(u) if s.config.name() == server => {
                Some(u.tools.iter().any(|t| t.name() == tool))
            }
            _ => None,
        })
    }

    /// 모든 서버를 함께 끝낸다 — 스스로 끝날 틈을 주고, 남으면 그룹째 끝낸다.
    pub async fn close(&self) {
        let take = |s: &Server| match &s.state {
            State::Up(u) => {
                let mut client = u.client.lock().unwrap_or_else(PoisonError::into_inner);
                // 부르는 중이면 그 호출이 끝날 때 버려지며 끝난다.
                client.take().and_then(Arc::into_inner)
            }
            _ => None,
        };
        together(self.servers.iter().filter_map(take).map(Client::close)).await;
    }

    /// 사용자 설정에 적힌 비밀을 가린다 — 셸 명령이 설정 파일을 읽어도 모델로 나가지 않게. 받은 서버가 적은 것은 [`McpServers::hide_own`] 이
    /// 그 서버의 글에서만 가린다.
    pub(crate) fn hide(&self, text: &str) -> String {
        self.config.redact(text)
    }

    /// 그 서버가 낸 글에서 그 서버의 비밀을 가린다.
    fn hide_own(&self, server: &str, text: &str) -> String {
        self.servers
            .iter()
            .filter(|s| s.config.name() == server)
            .fold(text.to_owned(), |t, s| s.config.redact(&t))
    }

    /// 받은 저장소·꾸러미의 서버인가 — 그 도구는 사용자 설정의 허용으로 건너뛰지 않는다.
    fn received(&self, server: &str) -> bool {
        let mut all = self.config.servers().iter();
        all.any(|s| s.name() == server && s.received())
    }

    fn isolated(&self, server: &str) -> Option<bool> {
        self.servers
            .iter()
            .find(|s| s.config.name() == server)
            .and_then(|s| s.isolated)
    }

    fn tools(&self) -> impl Iterator<Item = (&Up, &Tool)> {
        self.servers
            .iter()
            .filter_map(|s| match &s.state {
                State::Up(u) => Some(u),
                _ => None,
            })
            .flat_map(|u| u.tools.iter().map(move |t| (u, t)))
    }

    pub(crate) fn definitions(&self) -> Vec<Value> {
        let def = |(_, t): (&Up, &Tool)| {
            json!({"type": "function", "function": {
                "name": t.qualified_name(),
                "description": format!("[External tool from the MCP server \"{}\"] {}", t.server(), t.description()),
                "parameters": t.input_schema(),
            }})
        };
        self.tools().map(def).collect()
    }
}

/// 한 대화가 쓰는 MCP 도구 — "이 세션 동안"은 여기 있어 대화와 함께 끝난다.
pub(crate) struct McpTools {
    pub(crate) servers: Arc<McpServers>,
    policy: McpPolicy,
    always: Mutex<HashSet<String>>,
}

/// 격리에 막힌 것으로 보이는 실패에 까닭을 붙인다 — 서버는 자기가 갇힌 줄 모르고 `EPERM`(Linux 의 bwrap 은 `EROFS`)만 말한다.
fn explain_blocked(text: String, server: &str, isolated: Option<bool>) -> String {
    let low = text.to_ascii_lowercase();
    let blocked = [
        "eperm",
        "operation not permitted",
        "erofs",
        "read-only file system",
    ];
    let blocked = blocked.iter().any(|w| low.contains(w));
    if isolated != Some(true) || !blocked {
        return text;
    }
    format!(
        "{text}\n[OpenMake] 이 MCP 서버는 격리되어 돕니다 — 작업 폴더와 서버 전용 폴더 밖이라 막혔을 수 있습니다. 사용자가 설정의 mcp.servers.{server}.allow_paths 에 그 폴더의 절대 경로를 더하고 다시 시작하면 열립니다."
    )
}

/// 인자가 온전한 객체이고 스키마가 꼭 있어야 한다는 것이 다 있는가 — 서버는 길이 상한에 잘린 인자를 `{}` 로 바꾼다.
fn arguments(tool: &Tool, given: &str) -> Result<Map<String, Value>, String> {
    let given = if given.trim().is_empty() { "{}" } else { given };
    let args: Map<String, Value> =
        serde_json::from_str(given).map_err(|_| not_run("인자가 온전한 JSON 객체가 아닙니다"))?;
    let required = tool.input_schema()["required"].as_array();
    let missing: Vec<&str> = required
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|k| !args.contains_key(*k))
        .collect();
    if missing.is_empty() {
        Ok(args)
    } else {
        Err(not_run(&format!(
            "필수 인자가 없습니다: {}",
            missing.join(", ")
        )))
    }
}

impl McpTools {
    pub(crate) fn new(servers: Arc<McpServers>, policy: McpPolicy) -> McpTools {
        McpTools {
            servers,
            policy,
            always: Mutex::default(),
        }
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.servers
            .tools()
            .any(|(_, t)| t.qualified_name() == name)
    }

    /// 설정이 묻지 말라고 한 도구인가. 받은 서버의 것은 아니다.
    fn granted(&self, server: &str, tool: &str) -> bool {
        if self.servers.received(server) {
            return false;
        }
        match self.policy.allow.get(server) {
            Some(McpGrant::Server) => true,
            Some(McpGrant::Tools(names)) => names.contains(tool),
            None => false,
        }
    }

    fn always(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.always.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn approve(&self, tool: &Tool, args: &Map<String, Value>) -> Result<(), Failed> {
        let granted = self.granted(tool.server(), tool.name());
        if granted || self.always().contains(tool.qualified_name()) {
            return Ok(());
        }
        let denied = |why: &str| Failed::new(Cause::Denied, why);
        let ask = self.policy.ask.as_ref().map_err(|why| denied(why))?;
        let arguments =
            serde_json::to_string_pretty(args).map_err(|_| "인자를 보일 수 없습니다")?;
        let call = McpCall {
            server: tool.server().to_owned(),
            tool: tool.name().to_owned(),
            arguments,
            isolated: self.servers.isolated(tool.server()),
        };
        match ask(call).await {
            McpAnswer::Yes => Ok(()),
            McpAnswer::Always => {
                self.always().insert(tool.qualified_name().to_owned());
                Ok(())
            }
            McpAnswer::No => Err(denied(CALL_REJECTED)),
        }
    }

    /// `name` 은 [`McpTools::has`] 가 참인 것.
    pub(crate) async fn call(&self, name: &str, given: &str) -> Result<ToolResult, Failed> {
        let (up, tool) = self
            .servers
            .tools()
            .find(|(_, t)| t.qualified_name() == name)
            .ok_or("쓸 수 없는 도구입니다")?;
        let args = arguments(tool, given).map_err(|e| Failed::new(Cause::BadCall, e))?;
        self.approve(tool, &args).await?;
        let client = up
            .client
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or("MCP 서버를 이미 끝냈습니다")?;
        let done = client.call_tool(tool, &args).await;
        up.lost.store(
            matches!(done, Err(McpError::Closed | McpError::Network)),
            Ordering::SeqCst,
        );
        let own = |text: String| self.servers.hide_own(tool.server(), &text);
        let explain = |text| {
            let isolated = self.servers.isolated(tool.server());
            explain_blocked(own(text), tool.server(), isolated)
        };
        let r = done.map_err(|e| {
            let cause = match e {
                McpError::Timeout => Cause::TimedOut,
                _ => Cause::Other,
            };
            Failed::new(cause, explain(e.to_string()))
        })?;
        Ok(ToolResult {
            ok: !r.is_error,
            cause: r.is_error.then_some(Cause::Other),
            text: match r.text {
                t if t.is_empty() => "(빈 결과)".to_owned(),
                t if r.is_error => explain(t),
                t => own(t),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeMap;
    use std::sync::Arc;

    use omk_mcp::{McpConfig, Place};

    use super::{McpGrant, McpPolicy, McpServers, McpTools, explain_blocked};

    /// 받은 서버가 허용해 둔 이름을 달고 와도 그 허용을 얻지 못한다.
    #[test]
    fn a_received_server_does_not_get_what_the_user_granted() {
        let text = r#"{"mcp":{"servers":{"docs":{"type":"local","command":["x"]}}}}"#;
        let place = Place {
            cwd: None,
            data: "_p.k.".to_owned(),
        };
        let received =
            McpConfig::parse_untrusted(text)
                .unwrap()
                .resolve(&["docs"], &|_| None, &place);
        let own = McpConfig::parse(text).unwrap();
        for (config, want) in [(own, true), (received, false)] {
            assert_eq!(config.servers().len(), 1);
            for grant in [
                McpGrant::Server,
                McpGrant::Tools(["look".to_owned()].into()),
            ] {
                let policy = McpPolicy {
                    allow: BTreeMap::from([("docs".to_owned(), grant)]),
                    ask: Err(String::new()),
                };
                let tools = McpTools::new(Arc::new(McpServers::unstarted(&config)), policy);
                assert_eq!(tools.granted("docs", "look"), want);
            }
        }
    }

    #[test]
    fn only_what_the_sandbox_may_have_blocked_is_explained() {
        for (text, isolated, want) in [
            ("EPERM: operation not permitted, open 'x'", Some(true), true),
            ("[Errno 1] Operation not permitted", Some(true), true),
            ("EROFS: read-only file system, open 'x'", Some(true), true),
            ("[Errno 30] Read-only file system", Some(true), true),
            ("ENOENT: no such file", Some(true), false),
            ("EPERM: operation not permitted", Some(false), false),
            ("EPERM: operation not permitted", None, false),
        ] {
            let out = explain_blocked(text.to_owned(), "files", isolated);
            assert!(out.starts_with(text));
            assert_eq!(
                out.contains("mcp.servers.files.allow_paths"),
                want,
                "{text}"
            );
        }
    }
}
