//! Streamable HTTP 전송 — 메시지마다 POST 하나, 답은 JSON 하나 또는 그 요청의 SSE 스트림.
//!
//! - 요청 하나에 HTTP/1 연결 하나. 연결 driver 는 future 를 버리면 끊긴다 — 현재 판에서는 이것이 곧 취소다. 옛 판에서는 끊긴 것이
//!   취소가 아니라서 `notifications/cancelled` 를 따로 보낸다.
//! - 리디렉션을 따르지 않는다. 평문은 루프백에만 붙는다 — `localhost` 는 이름을 풀지 않고 루프백 주소로 바로 붙는다.
//! - GET 스트림·이어 받기(`Last-Event-ID`)는 쓰지 않는다.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::Response;
use hyper::body::{Bytes, Incoming as Body};
use hyper::header::{ACCEPT, CONTENT_TYPE, HOST, HeaderName, HeaderValue};
use hyper_util::rt::TokioIo;
use omk_bridge_conn::transport::{BoxStream, open_stream, tls_config};
use tokio::task::{AbortHandle, JoinSet};
use url::{Host, Url};

use crate::config::{RemoteServer, is_loopback};
use crate::error::McpError;
use crate::limits::Limits;
use crate::protocol;
use crate::rpc::{self, Failure, Incoming, Outcome};
use crate::sse::Decoder;

const SESSION: HeaderName = HeaderName::from_static("mcp-session-id");
const PROTOCOL_VERSION: HeaderName = HeaderName::from_static("mcp-protocol-version");
const METHOD: HeaderName = HeaderName::from_static("mcp-method");
const NAME: HeaderName = HeaderName::from_static("mcp-name");
const SESSION_MAX: usize = 1024;
/// 응답 하나 동안 서버의 요청에 답하는 수.
const REPLIES_MAX: usize = 16;
/// 취소 알림·세션 끝내기처럼 답이 필요 없는 요청.
const SIDE_TIMEOUT: Duration = Duration::from_secs(5);

/// 요청 하나의 HTTP 쪽 정보.
pub(crate) struct Post<'a> {
    pub(crate) id: u64,
    pub(crate) method: &'static str,
    /// 정해진 판. `initialize` 는 아직 없다.
    pub(crate) version: Option<&'static str>,
    pub(crate) tool: Option<&'a str>,
    pub(crate) params: Vec<(HeaderName, HeaderValue)>,
    pub(crate) body: Vec<u8>,
}

struct Inner {
    url: Url,
    tls: Option<Arc<rustls::ClientConfig>>,
    headers: Vec<(HeaderName, HeaderValue)>,
    message_max: usize,
    stream_max: usize,
    session: Mutex<Option<HeaderValue>>,
}

pub(crate) struct HttpWire(Arc<Inner>);

struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 옛 판의 요청이 답을 받기 전에 버려지면 취소를 알린다.
struct CancelOnDrop {
    inner: Arc<Inner>,
    id: u64,
    version: &'static str,
    session: Option<HeaderValue>,
    armed: bool,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let inner = Arc::clone(&self.inner);
            let (id, version, session) = (self.id, self.version, self.session.take());
            rt.spawn(async move {
                inner.side_post(rpc::cancelled(id), version, session).await;
            });
        }
    }
}

impl Inner {
    fn session(&self) -> MutexGuard<'_, Option<HeaderValue>> {
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn connect(&self) -> Result<BoxStream, McpError> {
        let port = self.url.port_or_known_default().ok_or(McpError::Network)?;
        let open = |host: Host<String>| async move {
            open_stream(&host, port, self.tls.as_ref())
                .await
                .map_err(|_| McpError::Network)
        };
        match self.url.host().ok_or(McpError::Network)? {
            Host::Domain("localhost") if self.tls.is_none() => {
                match open(Host::Ipv4(Ipv4Addr::LOCALHOST)).await {
                    Ok(s) => Ok(s),
                    Err(_) => open(Host::Ipv6(Ipv6Addr::LOCALHOST)).await,
                }
            }
            host => open(host.to_owned()).await,
        }
    }

    async fn send(
        &self,
        method: hyper::Method,
        extra: Vec<(HeaderName, HeaderValue)>,
        body: Vec<u8>,
    ) -> Result<(Response<Body>, AbortOnDrop), McpError> {
        let stream = self.connect().await?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|_| McpError::Network)?;
        let driver = AbortOnDrop(tokio::spawn(conn).abort_handle());
        let host = self.url.host_str().ok_or(McpError::Network)?;
        let authority = match self.url.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_owned(),
        };
        let mut req = hyper::Request::builder()
            .method(method)
            .uri(&self.url[url::Position::BeforePath..url::Position::AfterQuery])
            .header(HOST, authority)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream");
        for (k, v) in self.headers.iter().cloned().chain(extra) {
            req = req.header(k, v);
        }
        let req = req
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| McpError::Network)?;
        let res = sender
            .send_request(req)
            .await
            .map_err(|_| McpError::Network)?;
        let status = res.status();
        if status.is_redirection() {
            return Err(McpError::Redirect(status.as_u16()));
        }
        Ok((res, driver))
    }

    /// 답을 읽지 않는 메시지(알림, 서버 요청의 답). 상태만 본다.
    async fn post_only(
        &self,
        body: Vec<u8>,
        version: &'static str,
        session: Option<HeaderValue>,
    ) -> Result<(), McpError> {
        let headers = legacy_headers(Some(version), session);
        let (res, _driver) = self.send(hyper::Method::POST, headers, body).await?;
        if res.status().is_success() {
            Ok(())
        } else {
            Err(McpError::HttpStatus(res.status().as_u16()))
        }
    }

    async fn side_post(&self, body: Vec<u8>, version: &'static str, session: Option<HeaderValue>) {
        let _ = tokio::time::timeout(SIDE_TIMEOUT, self.post_only(body, version, session)).await;
    }

    async fn collect(&self, body: Body) -> Result<Bytes, McpError> {
        match Limited::new(body, self.message_max).collect().await {
            Ok(b) => Ok(b.to_bytes()),
            Err(e) if e.downcast_ref::<LengthLimitError>().is_some() => {
                Err(McpError::MessageTooLarge)
            }
            Err(_) => Err(McpError::Network),
        }
    }
}

fn legacy_headers(
    version: Option<&'static str>,
    session: Option<HeaderValue>,
) -> Vec<(HeaderName, HeaderValue)> {
    let mut out = Vec::new();
    if let Some(v) = version.filter(|v| protocol::sends_version_header(v)) {
        out.push((PROTOCOL_VERSION, HeaderValue::from_static(v)));
    }
    out.extend(session.map(|s| (SESSION, s)));
    out
}

/// 이 요청의 답이 있으면 꺼낸다. id 없는 오류는 이 요청의 것으로 본다(응답 하나에 요청 하나다).
fn answer(messages: &mut Vec<Incoming>, want: u64) -> Option<Outcome> {
    let at = messages.iter().position(|m| match m {
        Incoming::Response { id, .. } => id.is_none_or(|i| i == want),
        _ => false,
    })?;
    match messages.swap_remove(at) {
        Incoming::Response { outcome, .. } => Some(outcome),
        _ => None,
    }
}

impl HttpWire {
    pub(crate) fn new(server: &RemoteServer, limits: &Limits) -> Result<HttpWire, McpError> {
        let tls = if server.url.scheme() == "https" {
            Some(tls_config().map_err(|_| McpError::Network)?)
        } else if is_loopback(&server.url) {
            None
        } else {
            return Err(McpError::Network);
        };
        Ok(HttpWire(Arc::new(Inner {
            url: server.url.clone(),
            tls,
            headers: server.headers.clone(),
            message_max: limits.message_max_bytes,
            stream_max: limits.stream_max_bytes,
            session: Mutex::new(None),
        })))
    }

    pub(crate) async fn exchange(&self, post: Post<'_>) -> Outcome {
        let inner = &self.0;
        let modern = post.version.is_some_and(protocol::is_modern);
        let opening = post.version.is_none();
        let session = if modern || opening {
            None
        } else {
            inner.session().clone()
        };
        let headers = if modern {
            let mut h = vec![
                (PROTOCOL_VERSION, HeaderValue::from_static(protocol::MODERN)),
                (METHOD, HeaderValue::from_static(post.method)),
            ];
            if let Some(tool) = post.tool {
                h.push((NAME, encode_value(tool)?));
            }
            h.extend(post.params);
            h
        } else {
            legacy_headers(post.version, session.clone())
        };
        let mut cancel = post
            .version
            .filter(|_| !modern)
            .map(|version| CancelOnDrop {
                inner: Arc::clone(inner),
                id: post.id,
                version,
                session: session.clone(),
                armed: true,
            });
        let out = self
            .receive(post.id, post.version, session, headers, post.body)
            .await;
        if let Some(c) = &mut cancel {
            c.armed = false;
        }
        out
    }

    async fn receive(
        &self,
        id: u64,
        version: Option<&'static str>,
        session: Option<HeaderValue>,
        headers: Vec<(HeaderName, HeaderValue)>,
        body: Vec<u8>,
    ) -> Outcome {
        let inner = &self.0;
        let (res, _driver) = inner.send(hyper::Method::POST, headers, body).await?;
        let status = res.status();
        if !status.is_success() {
            let code = status.as_u16();
            if code == 404 && session.is_some() {
                return Err(Failure::SessionGone);
            }
            let plain = Err(McpError::HttpStatus(code).into());
            if code == 401 || code == 403 {
                return plain;
            }
            // 오류 본문이 JSON-RPC 오류면 그것이 까닭이다. 아니면(너무 큰 것 포함) 상태만 알린다.
            let Ok(bytes) = inner.collect(res.into_body()).await else {
                return plain;
            };
            return match rpc::parse(&bytes).map(|mut m| answer(&mut m, id)) {
                Ok(Some(Err(e))) => Err(e),
                _ => plain,
            };
        }
        if version.is_none() {
            let new = match res.headers().get(SESSION) {
                None => None,
                Some(v)
                    if v.len() <= SESSION_MAX && v.as_bytes().iter().all(u8::is_ascii_graphic) =>
                {
                    let mut v = v.clone();
                    v.set_sensitive(true);
                    Some(v)
                }
                Some(_) => return Err(McpError::Protocol("세션 id 가 올바르지 않습니다").into()),
            };
            *inner.session() = new;
        }
        let kind = res
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .map(|v| v.trim().to_ascii_lowercase());
        match kind.as_deref() {
            Some("application/json") => {
                let bytes = inner.collect(res.into_body()).await?;
                answer(&mut rpc::parse(&bytes)?, id)
                    .unwrap_or(Err(McpError::Protocol("요청의 답이 없습니다").into()))
            }
            Some("text/event-stream") => self.read_events(id, version, res.into_body()).await,
            _ => Err(McpError::Protocol("응답이 JSON 도 SSE 도 아닙니다").into()),
        }
    }

    async fn read_events(&self, id: u64, version: Option<&'static str>, mut body: Body) -> Outcome {
        let inner = &self.0;
        let mut decoder = Decoder::new(inner.message_max);
        let mut total = 0;
        let mut replies = JoinSet::new();
        while let Some(frame) = body.frame().await {
            let Ok(data) = frame.map_err(|_| McpError::Network)?.into_data() else {
                continue;
            };
            total += data.len();
            if total > inner.stream_max {
                return Err(McpError::MessageTooLarge.into());
            }
            for event in decoder.feed(&data)? {
                let mut messages = rpc::parse(&event)?;
                if let Some(outcome) = answer(&mut messages, id) {
                    return outcome;
                }
                for m in messages {
                    // 현재 판에는 서버의 요청이 없다 — 답하지 않는다.
                    if let (Incoming::Request { id, method }, Some(version)) = (m, version)
                        && !protocol::is_modern(version)
                        && replies.len() < REPLIES_MAX
                    {
                        let inner = Arc::clone(inner);
                        let session = inner.session().clone();
                        replies.spawn(async move {
                            inner
                                .side_post(rpc::reply(&id, &method), version, session)
                                .await;
                        });
                    }
                }
                while replies.try_join_next().is_some() {}
            }
        }
        Err(McpError::Closed.into())
    }

    pub(crate) async fn notify(
        &self,
        body: Vec<u8>,
        version: &'static str,
    ) -> Result<(), McpError> {
        let session = self.0.session().clone();
        self.0.post_only(body, version, session).await
    }

    /// 지금 세션 id 가 바뀌었는지 볼 때만 쓴다.
    pub(crate) fn session_mark(&self) -> Option<HeaderValue> {
        self.0.session().clone()
    }

    /// 옛 판의 세션을 끝낸다. 서버가 거절해도(405) 상관없다.
    pub(crate) async fn end_session(&self, version: &'static str) {
        let Some(session) = self.0.session().take() else {
            return;
        };
        let headers = legacy_headers(Some(version), Some(session));
        let _ = tokio::time::timeout(
            SIDE_TIMEOUT,
            self.0.send(hyper::Method::DELETE, headers, Vec::new()),
        )
        .await;
    }
}

/// 헤더에 싣는 값 — 보이는 ASCII 와 가운데 빈칸이면 그대로, 아니면 `=?base64?…?=`.
pub(crate) fn encode_value(s: &str) -> Result<HeaderValue, McpError> {
    use base64::Engine;
    const VALUE_MAX: usize = 4096;
    const BAD: McpError = McpError::InvalidArguments("헤더로 보낼 값이 너무 깁니다");
    if s.len() > VALUE_MAX {
        return Err(BAD);
    }
    let plain = s.bytes().all(|b| (0x20..=0x7e).contains(&b))
        && s.trim_matches(' ') == s
        && !(s.starts_with("=?base64?") && s.ends_with("?="));
    let text = if plain {
        s.to_owned()
    } else {
        let coded = base64::engine::general_purpose::STANDARD.encode(s);
        format!("=?base64?{coded}?=")
    };
    HeaderValue::from_str(&text).map_err(|_| BAD)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::encode_value;

    /// 규격(2026-07-28 streamable-http "Value Encoding")의 예.
    #[test]
    fn encodes_like_the_specification() {
        for (raw, want) in [
            ("us-west1", "us-west1"),
            ("a b", "a b"),
            ("Hello, 世界", "=?base64?SGVsbG8sIOS4lueVjA==?="),
            (" padded ", "=?base64?IHBhZGRlZCA=?="),
            ("line1\nline2", "=?base64?bGluZTEKbGluZTI=?="),
            ("=?base64?literal?=", "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="),
        ] {
            assert_eq!(encode_value(raw).unwrap(), want, "{raw:?}");
        }
        assert!(encode_value(&"a".repeat(5000)).is_err());
    }
}
