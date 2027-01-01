//! OpenAI 호환 두 경로(`GET /api/v1/models`·`POST /api/v1/chat/completions`)의 전송 — 본문 해석은 소비자(`omk-agent`) 몫이다.
//!
//! 키를 이 크레이트 밖으로 내지 않으려고 여기에 둔다. [`crate::ApiClient`] 와 다른 점:
//! - 평문 http 는 이 PC(`localhost`·`127.0.0.1`·`[::1]`)에만 허용한다 — openmake_llm 의 `apps/cli/src/insecure-http.ts` 와 같은 범위.
//!   사용자가 그 밖도 허용했으면(`--insecure-http`) 부르는 쪽이 `plain_remote` 로 알린다.
//! - 응답을 조각으로 받는다(SSE). 시간·크기 상한은 요청 하나 전체에 건다.
//! - 실패 본문이 두 꼴이다 — 인증·스코프는 표준 envelope, 라우트는 OpenAI 꼴(`{error:{message,type,code?}}`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use http_body_util::BodyExt;
use hyper::body::{Bytes, Incoming};
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, HeaderName, HeaderValue};
use serde_json::Value;
use tokio::time::Instant;
use url::{Host, Url};

use crate::client::API_KEY_HEADER;
use crate::endpoints::parse_base;
use crate::error::{ApiError, ServerError};
use crate::http::{AbortOnDrop, Outgoing, RequestLimits, Transport, collect, retry_after};
use crate::secret::ApiKey;

/// 원본 호출 모드 — 서버의 채팅 파이프라인(페르소나·내장 도구·세션 저장)을 건너뛰고 messages·tools 를 그대로 모델에 준다.
const RAW_HEADER: &str = "x-openmake-raw";

/// 키를 담으므로 Debug 를 두지 않는다.
pub struct OpenAiClient {
    base: Url,
    key: Option<ApiKey>,
    /// 직접 연결(OpenAI 호환 서버)인가 — 아니면 OpenMake 방언이다.
    direct: bool,
    /// 직접 연결한 서버가 [`RAW_HEADER`] 를 아는가.
    raw: AtomicBool,
    transport: Transport,
}

/// 2xx 응답 — 본문을 조각으로 읽는다. 놓으면 연결이 끊긴다.
pub struct OpenAiResponse {
    event_stream: bool,
    body: Incoming,
    deadline: Instant,
    left: usize,
    _driver: AbortOnDrop,
}

/// 직접 연결에서 연결(TLS 까지)을 맺는 상한 — 답을 기다리는 상한은 길어, 주소가 틀리면 그동안 말이 없다.
const CONNECT_MAX: Duration = Duration::from_secs(15);

/// `probe` 의 답은 짧은 상태 글이다.
const PROBE_BODY_MAX: usize = 1024 * 1024;

fn plain_http_allowed(u: &Url) -> bool {
    match u.host() {
        Some(Host::Domain(d)) => d == "localhost",
        Some(Host::Ipv4(ip)) => ip == std::net::Ipv4Addr::LOCALHOST,
        Some(Host::Ipv6(ip)) => ip == std::net::Ipv6Addr::LOCALHOST,
        None => false,
    }
}

/// 주소를 읽고 평문 http 규칙을 건다 — 두 방언이 함께 쓴다.
/// 저장해 둔 주소의 호스트와, 그것이 이 PC 인가. 주소가 아니면 `None`.
pub fn host_of(base_url: &str) -> Option<(String, bool)> {
    let base = parse_base(base_url).ok()?;
    Some((base.host_str()?.to_owned(), plain_http_allowed(&base)))
}

fn checked_base(url: &str, plain_remote: bool) -> Result<Url, ApiError> {
    let base = parse_base(url)?;
    if base.scheme() != "https" && !plain_remote && !plain_http_allowed(&base) {
        return Err(ApiError::InvalidInput(
            "평문 http 서버는 localhost·127.0.0.1·[::1] 만 쓸 수 있습니다 — https 주소를 쓰세요",
        ));
    }
    Ok(base)
}

impl OpenAiClient {
    pub fn new(
        server_url: &str,
        key: ApiKey,
        limits: RequestLimits,
        plain_remote: bool,
    ) -> Result<OpenAiClient, ApiError> {
        let base = checked_base(server_url, plain_remote)?;
        Ok(OpenAiClient {
            base,
            key: Some(key),
            direct: false,
            raw: AtomicBool::new(false),
            transport: Transport::new(limits)?,
        })
    }

    /// OpenAI 호환 서버에 직접 붙는다 — `<base>/models`·`<base>/chat/completions` 로 보내고,
    /// 키가 있으면 `Authorization: Bearer` 를 싣는다. 원본 호출 모드는 [`OpenAiClient::set_raw`] 로 켠다. 평문 http 규칙은 [`OpenAiClient::new`] 와 같다.
    pub fn direct(
        base_url: &str,
        key: Option<ApiKey>,
        limits: RequestLimits,
        plain_remote: bool,
    ) -> Result<OpenAiClient, ApiError> {
        let base = checked_base(base_url, plain_remote)?;
        Ok(OpenAiClient {
            base,
            key,
            direct: true,
            raw: AtomicBool::new(false),
            transport: Transport::new(limits)?.connect_within(CONNECT_MAX),
        })
    }

    pub fn is_direct(&self) -> bool {
        self.direct
    }

    /// 직접 연결한 서버를 원본 호출 모드로 부를지 — OpenMake 서버면 켠다. 켜지 않으면 서버가 마지막 질문 뒤의 도구 차례를 모델에 주지 않는다.
    pub fn set_raw(&self, on: bool) {
        self.raw.store(on, Ordering::Relaxed);
    }

    /// `scheme://호스트[:포트]` — 키를 보내기 전의 확인 글에 쓴다.
    pub fn origin(&self) -> String {
        self.base.origin().ascii_serialization()
    }

    /// 주소의 호스트만 — 사용자 정보와 포트, 경로는 뺀다.
    pub fn host(&self) -> &str {
        self.base.host_str().unwrap_or_default()
    }

    /// `plain_http_allowed` 와 같은 판정.
    pub fn is_loopback(&self) -> bool {
        plain_http_allowed(&self.base)
    }

    /// 직접 연결이고 루프백일 때만 — 주소의 출처에 `path` 를 붙여 GET 한다. 주소의 경로와
    /// 쿼리는 버린다. 조각은 `[A-Za-z0-9._-]` 만이고 `.`·`..` 는 거절한다. 키는 싣는다(그 서버의 키다).
    pub async fn probe(&self, path: &[&str]) -> Result<OpenAiResponse, ApiError> {
        let ok = |s: &str| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        };
        if !self.direct || !self.is_loopback() || path.is_empty() || !path.iter().all(|s| ok(s)) {
            return Err(ApiError::InvalidInput("확인할 수 없는 주소입니다"));
        }
        let mut url = self.base.clone();
        url.set_path("/");
        url.path_segments_mut()
            .map_err(|()| ApiError::InvalidInput("서버 주소가 올바르지 않습니다"))?
            .pop_if_empty()
            .extend(path);
        self.send_url("GET", url, None, PROBE_BODY_MAX).await
    }

    pub async fn models(&self) -> Result<OpenAiResponse, ApiError> {
        self.send("GET", &["models"], None).await
    }

    pub async fn chat_completions(&self, body: &Value) -> Result<OpenAiResponse, ApiError> {
        let body = serde_json::to_vec(body)
            .map_err(|_| ApiError::InvalidInput("요청 본문을 만들지 못했습니다"))?;
        self.send("POST", &["chat", "completions"], Some(body))
            .await
    }

    /// 200 을 받은 뒤 본문으로 온 실패(`{error:{…}}`)를 오류로 바꾼다.
    pub fn failure(&self, body: &Value) -> ApiError {
        ApiError::ApiFailure(self.server_error(200, None, body))
    }

    /// 글에 든 API 키를 가린다 — 이 PC 의 명령 출력에 키가 섞여도 모델·화면으로 나가지 않게.
    pub fn redact(&self, text: &str) -> String {
        match &self.key {
            Some(key) => key.redact(text),
            None => text.to_owned(),
        }
    }

    fn server_error(&self, status: u16, retry_after: Option<u64>, body: &Value) -> ServerError {
        let error = &body["error"];
        // 까닭의 자리가 서버마다 다르다 — `error.message`, 글 하나인 `error`, 맨 바깥의 `message`·`detail`.
        let said = [&error["message"], error, &body["message"], &body["detail"]];
        let said = said.into_iter().find_map(Value::as_str);
        let shown = |s: Option<&str>| s.map(|s| self.redact(s));
        ServerError::new(status, shown(error["code"].as_str()), shown(said))
            .because(error, retry_after)
    }

    async fn send(
        &self,
        method: &'static str,
        path: &[&str],
        json_body: Option<Vec<u8>>,
    ) -> Result<OpenAiResponse, ApiError> {
        let mut url = self.base.clone();
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|()| ApiError::InvalidInput("서버 주소가 올바르지 않습니다"))?;
            segments.pop_if_empty();
            if !self.direct {
                segments.extend(["api", "v1"]);
            }
            segments.extend(path);
        }
        self.send_url(method, url, json_body, usize::MAX).await
    }

    async fn send_url(
        &self,
        method: &'static str,
        url: Url,
        json_body: Option<Vec<u8>>,
        body_max: usize,
    ) -> Result<OpenAiResponse, ApiError> {
        let mut headers = Vec::new();
        if self.direct {
            if let Some(key) = &self.key {
                headers.push((AUTHORIZATION, key.bearer_value()));
            }
        } else if let Some(key) = &self.key {
            headers.push((HeaderName::from_static(API_KEY_HEADER), key.header_value()));
        }
        if json_body.is_some() && (!self.direct || self.raw.load(Ordering::Relaxed)) {
            headers.push((
                HeaderName::from_static(RAW_HEADER),
                HeaderValue::from_static("1"),
            ));
        }
        let limits = self.transport.limits();
        let body_max = body_max.min(limits.body_max_bytes);
        let now = Instant::now();
        let deadline = now
            .checked_add(limits.timeout)
            .ok_or(ApiError::InvalidInput("요청 시간 상한이 너무 큽니다"))?;
        let out = Outgoing {
            method,
            url: &url,
            headers,
            json_body,
        };
        let (res, driver) = tokio::time::timeout_at(deadline, self.transport.open(out))
            .await
            .map_err(|_| ApiError::Timeout)??;
        let status = res.status().as_u16();
        if !(200..300).contains(&status) {
            let wait = retry_after(res.headers());
            let read = collect(res.into_body(), status, body_max);
            // 상태는 이미 안다 — 본문을 다 못 받아도 상태로 알린다.
            let body = match tokio::time::timeout_at(deadline, read).await {
                Ok(Ok(b)) => serde_json::from_slice(&b).unwrap_or(Value::Null),
                _ => Value::Null,
            };
            return Err(ApiError::from_status(
                self.server_error(status, wait, &body),
            ));
        }
        let event_stream = res
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/event-stream"));
        Ok(OpenAiResponse {
            event_stream,
            body: res.into_body(),
            deadline,
            left: body_max,
            _driver: driver,
        })
    }
}

impl OpenAiResponse {
    /// 본문이 SSE 인가(`Content-Type: text/event-stream`).
    pub fn is_event_stream(&self) -> bool {
        self.event_stream
    }

    /// 다음 조각 — 끝이면 `None`. 끝나기 전에 끊기면 `Network` 다.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, ApiError> {
        loop {
            let frame = tokio::time::timeout_at(self.deadline, self.body.frame())
                .await
                .map_err(|_| ApiError::Timeout)?;
            let Some(frame) = frame else { return Ok(None) };
            if let Ok(data) = frame.map_err(|_| ApiError::Network)?.into_data() {
                self.left = self
                    .left
                    .checked_sub(data.len())
                    .ok_or(ApiError::ResponseTooLarge)?;
                return Ok(Some(data));
            }
        }
    }

    /// 본문 전체.
    pub async fn bytes(mut self) -> Result<Vec<u8>, ApiError> {
        let mut all = Vec::new();
        while let Some(b) = self.chunk().await? {
            all.extend_from_slice(&b);
        }
        Ok(all)
    }

    /// 본문 전체를 JSON 하나로 읽는다.
    pub async fn json(self) -> Result<Value, ApiError> {
        serde_json::from_slice(&self.bytes().await?).map_err(|_| ApiError::Decode)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::time::Duration;

    use super::OpenAiClient;
    use crate::{ApiError, ApiKey, RequestLimits};

    /// 붙기는 하는데 TLS 에 답하지 않는 서버(http 포트에 https) — 답을 기다리는 상한까지 가지 않는다.
    #[test]
    fn a_direct_connection_gives_up_on_connecting_early() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}/v1", l.local_addr().unwrap());
        let limits = RequestLimits {
            timeout: Duration::from_secs(600),
            body_max_bytes: 1024,
        };
        let mut client = OpenAiClient::direct(&url, None, limits, false).unwrap();
        assert_eq!(client.transport.connect, Some(super::CONNECT_MAX));
        client.transport = client.transport.connect_within(Duration::from_millis(50));
        let asked = async { tokio::time::timeout(Duration::from_secs(30), client.models()).await };
        let e = run(asked).unwrap().err().unwrap();
        assert!(matches!(e, ApiError::ConnectTimeout), "{e}");
    }

    /// 상태를 묻는 답은 요청의 상한보다 작게 받는다.
    #[test]
    fn a_probe_reads_only_a_short_answer() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for size in [1000, super::PROBE_BODY_MAX + 1] {
                let (mut s, _) = l.accept().unwrap();
                let _ = s.read(&mut [0; 4096]).unwrap();
                let body = format!("\"{}\"", "a".repeat(size));
                let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
                // 다 받지 않고 끊는 것이 맞다.
                let _ = s.write_all(format!("{head}{body}").as_bytes());
            }
        });
        let limits = RequestLimits {
            timeout: Duration::from_secs(30),
            body_max_bytes: 16 * 1024 * 1024,
        };
        let client = OpenAiClient::direct(&url, None, limits, false).unwrap();
        let ask = || run(async { client.probe(&["props"]).await?.json().await });
        assert!(ask().is_ok());
        assert!(matches!(ask(), Err(ApiError::ResponseTooLarge)));
        server.join().unwrap();
    }

    fn run<T>(work: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(work)
    }

    #[test]
    fn plain_http_is_only_for_this_machine() {
        let make_with = |url: &str, plain_remote| {
            let limits = RequestLimits {
                timeout: Duration::from_secs(1),
                body_max_bytes: 1,
            };
            OpenAiClient::new(
                url,
                ApiKey::new("omk_test_SYNTH").unwrap(),
                limits,
                plain_remote,
            )
            .map(|_| ())
        };
        let make = |url: &str| make_with(url, false);
        assert!(make_with("http://10.0.0.2:52416", true).is_ok());
        assert!(make_with("http://u:p@10.0.0.2", true).is_err());
        for ok in [
            "http://localhost:1",
            "http://127.0.0.1",
            "http://[::1]:52416",
            "http://[0:0:0:0:0:0:0:1]",
            "https://example.com",
        ] {
            assert!(make(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://example.com",
            "http://10.0.0.2:52416",
            "http://localhost.example.com",
            "http://127.0.0.1.example.com",
            "http://0.0.0.0",
            "http://[::]",
            "http://[::2]",
            "http://[fe80::1]",
            "http://[::ffff:10.0.0.2]",
            "http://u:p@localhost",
        ] {
            let e = make(bad).unwrap_err();
            assert!(!format!("{e} {e:?}").contains("example"), "{bad}");
        }
    }
}
