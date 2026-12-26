//! 연결 하나 — 판을 정하고, 도구 목록을 읽고, 도구를 부른다.
//!
//! 취소: 돌려준 future 를 버리면 된다(`select!`·`timeout`). 서버에 취소를 알리는 일은 전송이 한다.

use std::fmt;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use hyper::header::{HeaderName, HeaderValue};
use serde_json::{Map, Value};
use tokio::time::timeout;

use crate::config::{ServerConfig, ServerKind};
use crate::error::{ConnectError, McpError};
use crate::http::{HttpWire, Post};
use crate::limits::{Limits, PAGES_MAX, TOOLS_MAX};
use crate::process::{self, LaunchContext, ServerProcess, StderrTail};
use crate::protocol::{self, Era, LEGACY, MODERN, Session};
use crate::rpc::{self, Failure, METHOD_NOT_FOUND, Outcome};
use crate::stream::StreamWire;
use crate::tool::{CallResult, Collector, Tool, ToolList};

enum Wire {
    // 필드 순서대로 버려진다 — stdin 을 닫은 뒤 프로세스를 끝낸다.
    Stream(StreamWire, Option<Box<ServerProcess>>),
    Http(HttpWire),
}

/// 연결된 MCP 서버. 동시에 여러 요청을 보내도 된다. 다 쓰면 [`Client::close`] — 그냥 버리면 자식을 바로 강제로 끝낸다.
pub struct Client {
    server: String,
    wire: Wire,
    limits: Limits,
    session: Mutex<Session>,
    next_id: AtomicU64,
    /// 세션이 끝나 다시 여는 일은 한 번에 하나.
    reopening: tokio::sync::Mutex<()>,
    /// 붙은 뒤에는 읽어 버리기만 한다.
    _stderr: Option<StderrTail>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("server", &self.server)
            .field("protocol", &self.protocol_version())
            .finish_non_exhaustive()
    }
}

/// 설정의 서버 하나에 붙는다. 켜져 있지 않으면 [`McpError::Disabled`].
/// tokio 런타임(시간 + I/O) 안에서 부른다.
pub async fn connect(
    server: &ServerConfig,
    launch: &LaunchContext,
    limits: Limits,
) -> Result<Client, ConnectError> {
    let silent = |error| ConnectError {
        error,
        stderr: String::new(),
    };
    if !server.enabled() {
        return Err(silent(McpError::Disabled));
    }
    let (wire, stderr) = match server.kind() {
        ServerKind::Local(local) => {
            let (process, stdin, stdout, stderr) =
                process::spawn(server.data_name(), local, launch).map_err(silent)?;
            let wire = StreamWire::new(stdout, stdin, &limits);
            (Wire::Stream(wire, Some(Box::new(process))), Some(stderr))
        }
        ServerKind::Remote(remote) => {
            let wire = HttpWire::new(remote, &limits).map_err(silent)?;
            (Wire::Http(wire), None)
        }
    };
    match Client::open(server.name(), wire, limits).await {
        Ok(mut client) => {
            client._stderr = stderr;
            Ok(client)
        }
        Err(error) => Err(ConnectError {
            error,
            stderr: match stderr {
                Some(s) => s.finish(|t| server.redact(t)).await,
                None => String::new(),
            },
        }),
    }
}

/// 요청 하나의 전송 쪽 정보.
#[derive(Default, Clone)]
struct Extra {
    tool: Option<String>,
    headers: Vec<(HeaderName, HeaderValue)>,
}

impl Client {
    async fn open(server: &str, wire: Wire, limits: Limits) -> Result<Client, McpError> {
        let client = Client {
            server: server.to_owned(),
            wire,
            limits,
            session: Mutex::new(Session {
                version: MODERN,
                has_tools: false,
            }),
            next_id: AtomicU64::new(1),
            reopening: tokio::sync::Mutex::new(()),
            _stderr: None,
        };
        match timeout(limits.connect_timeout, client.negotiate()).await {
            Ok(Ok(s)) => {
                client.set_session(s);
                Ok(client)
            }
            failed => {
                client.close().await;
                Err(match failed {
                    Ok(Err(e)) => e,
                    _ => McpError::Timeout,
                })
            }
        }
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    /// 정해진 프로토콜 판.
    pub fn protocol_version(&self) -> &'static str {
        self.session().version
    }

    fn session(&self) -> Session {
        *self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_session(&self, s: Session) {
        *self.session.lock().unwrap_or_else(PoisonError::into_inner) = s;
    }

    /// 요청 하나를 그대로 주고받는다. `version` 이 없으면 `initialize`.
    async fn exchange(
        &self,
        method: &'static str,
        mut params: Map<String, Value>,
        version: Option<&'static str>,
        extra: Extra,
    ) -> Outcome {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if version.is_some_and(protocol::is_modern) {
            protocol::add_meta(&mut params);
        }
        let body = rpc::request(id, method, params);
        if body.len() > self.limits.message_max_bytes {
            return Err(McpError::InvalidArguments("요청이 너무 큽니다").into());
        }
        match &self.wire {
            Wire::Stream(s, _) => {
                // 판을 정하는 요청은 취소를 알리지 않는다 — 옛 규격은 initialize 의 취소를 금한다.
                let opening = version.is_none() || method == "server/discover";
                s.exchange(id, body, !opening).await
            }
            Wire::Http(h) => {
                h.exchange(Post {
                    id,
                    method,
                    version,
                    tool: extra.tool.as_deref(),
                    params: extra.headers,
                    body,
                })
                .await
            }
        }
    }

    /// 규격의 호환 절차 — `server/discover` 로 현재 판인지 보고, 아니면 `initialize` 로 옛 판을 맞춘다.
    async fn negotiate(&self) -> Result<Session, McpError> {
        let mut probe = pin!(self.exchange(
            "server/discover",
            Map::new(),
            Some(MODERN),
            Extra::default()
        ));
        if let Ok(answer) = timeout(self.limits.probe_timeout, &mut probe).await {
            return match era(answer)? {
                Era::Modern(s) => Ok(s),
                Era::Legacy(v) => self.initialize(v).await,
            };
        }
        // 답이 없다 — 모르는 메서드에 침묵하는 옛 서버이거나, 아직 뜨는 중인 서버다. 둘 다 기다린다.
        let mut init = pin!(self.initialize(LEGACY[0]));
        let mut probing = true;
        let mut init_failed = None;
        loop {
            tokio::select! {
                answer = &mut probe, if probing => {
                    probing = false;
                    if let Ok(Era::Modern(s)) = era(answer) {
                        return Ok(s);
                    }
                    if let Some(e) = init_failed {
                        return Err(e);
                    }
                }
                done = &mut init, if init_failed.is_none() => match done {
                    Err(e) if probing => init_failed = Some(e),
                    done => return done,
                },
            }
        }
    }

    async fn initialize(&self, version: &'static str) -> Result<Session, McpError> {
        let params = protocol::initialize_params(version);
        let result = self
            .exchange("initialize", params, None, Extra::default())
            .await?;
        let session = protocol::from_initialize(&result)?;
        self.set_session(session);
        let ready = rpc::notification("notifications/initialized", Map::new());
        match &self.wire {
            Wire::Stream(s, _) => {
                s.answer_requests();
                s.send(ready).await?;
            }
            Wire::Http(h) => h.notify(ready, session.version).await?,
        }
        Ok(session)
    }

    /// 정해진 판으로 요청한다. 옛 판의 HTTP 세션이 끝났으면 한 번 다시 열고 다시 보낸다 — 404 는 서버가 요청을 처리하지 않았다는 뜻이다.
    async fn request(
        &self,
        method: &'static str,
        params: Map<String, Value>,
        extra: Extra,
    ) -> Result<Value, McpError> {
        let send = || {
            let version = Some(self.session().version);
            self.exchange(method, params.clone(), version, extra.clone())
        };
        let Wire::Http(http) = &self.wire else {
            return protocol::completed(send().await?);
        };
        let before = http.session_mark();
        let mut answer = send().await;
        if answer == Err(Failure::SessionGone) {
            {
                let _one = self.reopening.lock().await;
                if http.session_mark() == before {
                    self.initialize(self.session().version).await?;
                }
            }
            answer = send().await;
        }
        protocol::completed(answer?)
    }

    async fn within<T>(
        &self,
        limit: Duration,
        work: impl Future<Output = Result<T, McpError>>,
    ) -> Result<T, McpError> {
        timeout(limit, work).await.unwrap_or(Err(McpError::Timeout))
    }

    /// 모든 페이지의 도구. 검증에 걸린 도구는 빼고 까닭을 함께 낸다.
    pub async fn list_tools(&self) -> Result<ToolList, McpError> {
        let session = self.session();
        if !session.has_tools {
            return Ok(ToolList::default());
        }
        let mirrors = session.modern() && matches!(self.wire, Wire::Http(_));
        self.within(self.limits.catalog_timeout, async {
            let mut found = Collector::new(&self.server, mirrors);
            let mut cursor: Option<String> = None;
            for _ in 0..PAGES_MAX {
                let mut params = Map::new();
                if let Some(c) = &cursor {
                    params.insert("cursor".to_owned(), c.as_str().into());
                }
                let mut page = self.request("tools/list", params, Extra::default()).await?;
                let Value::Array(tools) = page["tools"].take() else {
                    return Err(McpError::Protocol("도구 목록이 배열이 아닙니다"));
                };
                if found.len() + tools.len() > TOOLS_MAX {
                    return Err(McpError::Protocol("도구가 너무 많습니다"));
                }
                tools.into_iter().for_each(|t| found.add(t));
                // 빈 글자열도 다음 페이지가 있다는 뜻이다(규격).
                let next = match page["nextCursor"].take() {
                    Value::Null => return Ok(found.list),
                    Value::String(s) => s,
                    _ => return Err(McpError::Protocol("nextCursor 가 문자열이 아닙니다")),
                };
                if cursor.as_ref() == Some(&next) {
                    return Err(McpError::Protocol("도구 목록의 페이지가 되풀이됩니다"));
                }
                cursor = Some(next);
            }
            Err(McpError::Protocol("도구 목록의 페이지가 너무 많습니다"))
        })
        .await
    }

    /// 도구를 부른다. 권한 확인은 부르는 쪽이 먼저 한다 — 이 크레이트는 묻지 않는다.
    pub async fn call_tool(
        &self,
        tool: &Tool,
        arguments: &Map<String, Value>,
    ) -> Result<CallResult, McpError> {
        if tool.server() != self.server {
            return Err(McpError::WrongServer);
        }
        let mut params = Map::new();
        params.insert("name".to_owned(), tool.name().into());
        params.insert("arguments".to_owned(), arguments.clone().into());
        let extra = Extra {
            tool: Some(tool.name().to_owned()),
            headers: tool.mirrored_headers(arguments)?,
        };
        let result = self
            .within(
                self.limits.call_timeout,
                self.request("tools/call", params, extra),
            )
            .await?;
        CallResult::from_result(&result, self.limits.result_max_bytes)
    }

    /// 서버가 살아 있는지 본다. 현재 판에는 `ping` 이 없어 모든 서버가 답해야 하는 `server/discover` 로 본다.
    pub async fn ping(&self) -> Result<(), McpError> {
        let method = if self.session().modern() {
            "server/discover"
        } else {
            "ping"
        };
        let answer = self
            .within(
                self.limits.call_timeout,
                self.request(method, Map::new(), Extra::default()),
            )
            .await;
        match answer {
            // ping 을 모른다고 답한 것도 답이다.
            Ok(_)
            | Err(McpError::Rpc {
                code: METHOD_NOT_FOUND,
                ..
            }) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// 연결을 끝낸다 — 자식은 stdin 을 닫아 스스로 끝나게 하고, 남으면 그룹째 끝낸다. 옛 판의 HTTP 세션은 서버에 끝났다고 알린다.
    pub async fn close(self) {
        let version = self.protocol_version();
        match self.wire {
            Wire::Stream(mut s, process) => {
                s.close_input().await;
                if let Some(p) = process {
                    p.shutdown(self.limits.shutdown_grace).await;
                }
            }
            Wire::Http(h) => h.end_session(version).await,
        }
    }
}

/// 탐지 요청의 답으로 서버의 세대를 정한다. 특정 오류 코드로 옛 서버를 알아보지 않는다(규격) — 현재 판의 오류가 아니면 옛 서버다.
fn era(answer: Outcome) -> Result<Era, McpError> {
    match answer {
        Ok(result) => protocol::from_discover(&result),
        Err(Failure::Rpc { code, data, .. }) if code == protocol::UNSUPPORTED_VERSION => {
            protocol::from_unsupported(&data)
        }
        Err(f @ Failure::Rpc { code, .. }) if protocol::MODERN_ONLY_ERRORS.contains(&code) => {
            Err(f.into())
        }
        Err(Failure::Rpc { .. } | Failure::Other(McpError::Protocol(_))) => {
            Ok(Era::Legacy(LEGACY[0]))
        }
        Err(Failure::Other(McpError::HttpStatus(s))) if s != 401 && s != 403 => {
            Ok(Era::Legacy(LEGACY[0]))
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
