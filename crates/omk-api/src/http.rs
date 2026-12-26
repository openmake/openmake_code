//! 전송 — 기존 브리지 접속부(OS 신뢰 TLS·ring)로 스트림을 열고 hyper HTTP/1 요청 하나를 보낸다(D-203).
//!
//! - 시간 제한은 접속·TLS·헤더·본문 전체에 건다. 본문은 상한까지만 받는다.
//! - 리디렉션을 따르지 않는다(키가 다른 origin 으로 넘어가지 않게). 3xx 는 오류다.
//! - 연결 driver 는 성공·실패·시간 초과·future 취소 모두에서 abort-on-drop 으로 정리한다.
//! - 풀·HTTP/2·프록시·자동 재시도 없음.

use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{CONTENT_TYPE, HOST, HeaderMap, HeaderName, HeaderValue, RETRY_AFTER};
use hyper_util::rt::TokioIo;
use omk_bridge_conn::transport::{open_stream, tls_config};
use tokio::task::AbortHandle;
use url::Url;

use crate::error::{ApiError, ServerError};

/// 요청 한도 — 호출자가 반드시 정한다(제품 기본값은 소비자가 정한다). 0 은 거부한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestLimits {
    /// 접속부터 본문 끝까지 전체 시간.
    pub timeout: Duration,
    /// 응답 본문 상한(bytes).
    pub body_max_bytes: usize,
}

pub(crate) struct RawResponse {
    pub(crate) status: u16,
    /// `Retry-After` 머리말의 초.
    pub(crate) retry_after: Option<u64>,
    pub(crate) body: Bytes,
}

/// `Retry-After` 의 초 — 날짜로 온 것은 읽지 않는다.
pub(crate) fn retry_after(headers: &HeaderMap) -> Option<u64> {
    headers.get(RETRY_AFTER)?.to_str().ok()?.trim().parse().ok()
}

pub(crate) struct Transport {
    tls: Arc<rustls::ClientConfig>,
    limits: RequestLimits,
    /// 연결(TLS 까지)을 맺는 상한 — 없으면 요청 전체의 상한만 있다.
    pub(crate) connect: Option<Duration>,
}

/// 연결 driver task 를 drop 때 끊는다 — future 가 취소돼도 연결이 남지 않는다.
pub(crate) struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) struct Outgoing<'a> {
    pub(crate) method: &'static str,
    pub(crate) url: &'a Url,
    pub(crate) headers: Vec<(HeaderName, HeaderValue)>,
    pub(crate) json_body: Option<Vec<u8>>,
}

impl Transport {
    /// TLS 설정은 여기서 한 번 만들고 요청마다 재사용한다.
    pub(crate) fn new(limits: RequestLimits) -> Result<Transport, ApiError> {
        if limits.timeout.is_zero() || limits.body_max_bytes == 0 {
            return Err(ApiError::InvalidInput("요청 한도는 0 보다 커야 합니다"));
        }
        let tls =
            tls_config().map_err(|_| ApiError::InvalidInput("TLS 설정을 만들지 못했습니다"))?;
        Ok(Transport {
            tls,
            limits,
            connect: None,
        })
    }

    pub(crate) fn connect_within(self, max: Duration) -> Transport {
        Transport {
            connect: Some(max),
            ..self
        }
    }

    pub(crate) async fn send(&self, req: Outgoing<'_>) -> Result<RawResponse, ApiError> {
        tokio::time::timeout(self.limits.timeout, self.send_inner(req))
            .await
            .map_err(|_| ApiError::Timeout)?
    }

    pub(crate) fn limits(&self) -> RequestLimits {
        self.limits
    }

    async fn send_inner(&self, req: Outgoing<'_>) -> Result<RawResponse, ApiError> {
        let (res, _driver) = self.open(req).await?;
        let status = res.status().as_u16();
        let retry_after = retry_after(res.headers());
        let body = collect(res.into_body(), status, self.limits.body_max_bytes).await?;
        Ok(RawResponse {
            status,
            retry_after,
            body,
        })
    }

    /// 요청을 보내고 응답 헤더까지 받는다 — 3xx 는 오류다. 시간 제한은 부르는 쪽이 건다. 돌려준 driver 를 놓으면 연결이 끊긴다.
    pub(crate) async fn open(
        &self,
        req: Outgoing<'_>,
    ) -> Result<(hyper::Response<Incoming>, AbortOnDrop), ApiError> {
        let u = req.url;
        let tls = match u.scheme() {
            "https" => Some(&self.tls),
            _ => None,
        };
        let host = u.host().ok_or(ApiError::Network)?.to_owned();
        let port = u.port_or_known_default().ok_or(ApiError::Network)?;
        let stream = open_stream(&host, port, tls);
        let stream = match self.connect {
            Some(max) => tokio::time::timeout(max, stream)
                .await
                .map_err(|_| ApiError::ConnectTimeout)?,
            None => stream.await,
        }
        .map_err(|_| ApiError::Network)?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|_| ApiError::Network)?;
        let driver = AbortOnDrop(tokio::spawn(conn).abort_handle());

        let host_str = u.host_str().ok_or(ApiError::Network)?;
        let authority = match u.port() {
            Some(p) => format!("{host_str}:{p}"),
            None => host_str.to_owned(),
        };
        let target = &u[url::Position::BeforePath..url::Position::AfterQuery];
        let mut builder = hyper::Request::builder()
            .method(req.method)
            .uri(target)
            .header(HOST, authority);
        for (k, v) in req.headers {
            builder = builder.header(k, v);
        }
        let body = match req.json_body {
            Some(b) => {
                builder =
                    builder.header(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                Full::new(Bytes::from(b))
            }
            None => Full::new(Bytes::new()),
        };
        let request = builder
            .body(body)
            .map_err(|_| ApiError::InvalidInput("요청을 만들지 못했습니다"))?;
        let res = sender
            .send_request(request)
            .await
            .map_err(|_| ApiError::Network)?;
        let status = res.status().as_u16();
        if (300..400).contains(&status) {
            return Err(ApiError::from_status(ServerError::new(status, None, None)));
        }
        Ok((res, driver))
    }
}

/// 본문을 상한까지 모은다.
pub(crate) async fn collect(body: Incoming, status: u16, max: usize) -> Result<Bytes, ApiError> {
    let body = Limited::new(body, max).collect().await.map_err(|e| {
        if e.downcast_ref::<LengthLimitError>().is_some() {
            // 비-2xx 는 본문이 커도 status 범주를 지킨다(D-205).
            if (200..300).contains(&status) {
                ApiError::ResponseTooLarge
            } else {
                ApiError::from_status(ServerError::new(status, None, None))
            }
        } else {
            ApiError::Network
        }
    })?;
    Ok(body.to_bytes())
}
