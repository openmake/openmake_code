//! OpenAI 호환 두 경로(`GET /api/v1/models`·`POST /api/v1/chat/completions`)의 전송 — 본문 해석은 소비자(`omk-agent`) 몫이다.
//!
//! 키를 이 크레이트 밖으로 내지 않으려고 여기에 둔다. [`crate::ApiClient`] 와 다른 점:
//! - 평문 http 는 이 PC(`localhost`·`127.0.0.1`·`[::1]`)에만 허용한다 — openmake_llm 의 `apps/cli/src/insecure-http.ts` 와 같은 범위.
//!   사용자가 그 밖도 허용했으면(`--insecure-http`) 부르는 쪽이 `plain_remote` 로 알린다.
//! - 응답을 조각으로 받는다(SSE). 시간·크기 상한은 요청 하나 전체에 건다.
//! - 실패 본문이 두 꼴이다 — 인증·스코프는 표준 envelope, 라우트는 OpenAI 꼴(`{error:{message,type,code?}}`).

use http_body_util::BodyExt;
use hyper::body::{Bytes, Incoming};
use hyper::header::{CONTENT_TYPE, HeaderName, HeaderValue};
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
    key: ApiKey,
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

fn plain_http_allowed(u: &Url) -> bool {
    match u.host() {
        Some(Host::Domain(d)) => d == "localhost",
        Some(Host::Ipv4(ip)) => ip == std::net::Ipv4Addr::LOCALHOST,
        Some(Host::Ipv6(ip)) => ip == std::net::Ipv6Addr::LOCALHOST,
        None => false,
    }
}

impl OpenAiClient {
    pub fn new(
        server_url: &str,
        key: ApiKey,
        limits: RequestLimits,
        plain_remote: bool,
    ) -> Result<OpenAiClient, ApiError> {
        let base = parse_base(server_url)?;
        if base.scheme() != "https" && !plain_remote && !plain_http_allowed(&base) {
            return Err(ApiError::InvalidInput(
                "평문 http 서버는 localhost·127.0.0.1·[::1] 만 쓸 수 있습니다 — https 주소를 쓰세요",
            ));
        }
        Ok(OpenAiClient {
            base,
            key,
            transport: Transport::new(limits)?,
        })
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
        self.key.redact(text)
    }

    fn server_error(&self, status: u16, retry_after: Option<u64>, body: &Value) -> ServerError {
        let text = |k: &str| body["error"][k].as_str().map(|s| self.key.redact(s));
        ServerError::new(status, text("code"), text("message")).because(&body["error"], retry_after)
    }

    async fn send(
        &self,
        method: &'static str,
        path: &[&str],
        json_body: Option<Vec<u8>>,
    ) -> Result<OpenAiResponse, ApiError> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|()| ApiError::InvalidInput("서버 주소가 올바르지 않습니다"))?
            .pop_if_empty()
            .extend(["api", "v1"])
            .extend(path);
        let mut headers = vec![(
            HeaderName::from_static(API_KEY_HEADER),
            self.key.header_value(),
        )];
        if json_body.is_some() {
            headers.push((
                HeaderName::from_static(RAW_HEADER),
                HeaderValue::from_static("1"),
            ));
        }
        let limits = self.transport.limits();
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
            let read = collect(res.into_body(), status, limits.body_max_bytes);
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
            left: limits.body_max_bytes,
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

    /// 본문 전체를 JSON 하나로 읽는다.
    pub async fn json(mut self) -> Result<Value, ApiError> {
        let mut all = Vec::new();
        while let Some(b) = self.chunk().await? {
            all.extend_from_slice(&b);
        }
        serde_json::from_slice(&all).map_err(|_| ApiError::Decode)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::time::Duration;

    use super::OpenAiClient;
    use crate::{ApiKey, RequestLimits};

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
