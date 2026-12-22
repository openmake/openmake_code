//! REST 오류를 터미널 문구로 — Node 판은 서버의 `error.message` 를 그대로, 접속 실패는 `fetch failed` 로 보인다.
//! 한도(시간·본문)는 이 소비자가 정한다(`omk-api` README "비동기 소비").

use std::time::Duration;

use omk_api::{ApiError, RequestLimits};

/// 요청 전체 시간 상한 — 산출물을 내보내는 공유 게시가 가장 느리다. Node 판(undici)은 헤더·본문을 300초까지 기다린다.
const TIMEOUT: Duration = Duration::from_secs(60);
/// 응답 본문 상한 — 작업 목록·공유 문서에는 길이 상한이 없다.
const BODY_MAX: usize = 64 * 1024 * 1024;

pub(crate) fn limits() -> RequestLimits {
    RequestLimits {
        timeout: TIMEOUT,
        body_max_bytes: BODY_MAX,
    }
}

pub(crate) fn reason(e: &ApiError) -> String {
    match (e, e.server()) {
        (ApiError::Network | ApiError::Timeout, _) => "fetch failed".to_owned(),
        (_, Some(s)) => match s.server_message() {
            Some(m) if !m.is_empty() => m.to_owned(),
            _ => format!("HTTP {}", s.status()),
        },
        _ => e.to_string(),
    }
}
