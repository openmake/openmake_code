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
use crate::tools::ToolResult;

/// 사용자에게 보일 호출 하나. 글은 모두 믿지 않는 입력이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpCall {
    pub server: String,
    pub tool: String,
    /// 줄을 나눠 적은 JSON — 서버에 보낼 인자 전부다.
    pub arguments: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpAnswer {
    Yes,
    /// 이 세션 동안 이 도구.
    Always,
    No,
}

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
    pub state: McpState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpState {
    /// 설정에서 꺼 두었다.
    Off,
    Failed {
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
    Failed { why: String, stderr: String },
    Up(Up),
}

struct Server {
    config: ServerConfig,
    state: State,
}

/// 붙여 둔 서버들 — 대화를 새로 시작해도 그대로 쓴다. 다 쓰면 [`McpServers::close`]. 그냥 버리면 자식을 바로 강제로 끝낸다.
#[derive(Default)]
pub struct McpServers(Vec<Server>);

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

async fn open(config: &ServerConfig, launch: &LaunchContext) -> State {
    if !config.enabled() {
        return State::Off;
    }
    let failed = |why: String, stderr| State::Failed {
        why: config.redact(&why),
        stderr,
    };
    let client = match connect(config, launch, Limits::default()).await {
        Ok(c) => c,
        Err(e) => return failed(e.error.to_string(), e.stderr),
    };
    match client.list_tools().await {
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
            failed(format!("도구 목록을 읽지 못했습니다: {e}"), String::new())
        }
    }
}

impl McpServers {
    /// 설정의 서버를 함께 띄운다. 실패한 서버는 상태로만 남고 나머지로 계속한다. 도중에 버리면 띄운 자식도 끝난다.
    pub async fn start(config: &McpConfig, launch: &LaunchContext) -> McpServers {
        let one = async |c: &ServerConfig| Server {
            config: c.clone(),
            state: open(c, launch).await,
        };
        McpServers(together(config.servers().iter().map(one)).await)
    }

    pub fn status(&self) -> Vec<McpStatus> {
        let state = |s: &State| match s {
            State::Off => McpState::Off,
            State::Failed { why, stderr } => McpState::Failed {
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
            state: state(&s.state),
        };
        self.0.iter().map(row).collect()
    }

    /// 서버가 가진 도구인가 — 설정의 오타를 알리는 데 쓴다. 붙지 못한 서버면 알 수 없어 `None`.
    pub fn has_tool(&self, server: &str, tool: &str) -> Option<bool> {
        self.0.iter().find_map(|s| match &s.state {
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
        together(self.0.iter().filter_map(take).map(Client::close)).await;
    }

    /// 모든 서버의 설정에 적힌 비밀을 가린다 — 셸 명령이 설정 파일을 읽어도 모델로 나가지 않게.
    pub(crate) fn hide(&self, text: String) -> String {
        self.0.iter().fold(text, |t, s| s.config.redact(&t))
    }

    fn tools(&self) -> impl Iterator<Item = (&Up, &Tool)> {
        self.0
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

fn granted(allow: &BTreeMap<String, McpGrant>, tool: &Tool) -> bool {
    match allow.get(tool.server()) {
        Some(McpGrant::Server) => true,
        Some(McpGrant::Tools(names)) => names.contains(tool.name()),
        None => false,
    }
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

    fn always(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.always.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn approve(&self, tool: &Tool, args: &Map<String, Value>) -> Result<(), String> {
        if granted(&self.policy.allow, tool) || self.always().contains(tool.qualified_name()) {
            return Ok(());
        }
        let ask = self.policy.ask.as_ref().map_err(Clone::clone)?;
        let arguments =
            serde_json::to_string_pretty(args).map_err(|_| "인자를 보일 수 없습니다".to_owned())?;
        let call = McpCall {
            server: tool.server().to_owned(),
            tool: tool.name().to_owned(),
            arguments,
        };
        match ask(call).await {
            McpAnswer::Yes => Ok(()),
            McpAnswer::Always => {
                self.always().insert(tool.qualified_name().to_owned());
                Ok(())
            }
            McpAnswer::No => Err("사용자가 이 MCP 도구 호출을 거절했습니다".to_owned()),
        }
    }

    /// `name` 은 [`McpTools::has`] 가 참인 것.
    pub(crate) async fn call(&self, name: &str, given: &str) -> Result<ToolResult, String> {
        let (up, tool) = self
            .servers
            .tools()
            .find(|(_, t)| t.qualified_name() == name)
            .ok_or("쓸 수 없는 도구입니다")?;
        let args = arguments(tool, given)?;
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
        let r = done.map_err(|e| e.to_string())?;
        Ok(ToolResult {
            ok: !r.is_error,
            text: if r.text.is_empty() {
                "(빈 결과)".to_owned()
            } else {
                r.text
            },
        })
    }
}
