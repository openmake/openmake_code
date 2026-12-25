//! REST 오류를 터미널 문구로 — 서버가 까닭 코드로 말한 것은 이 터미널의 글로, 그 밖은 서버의 `error.message` 를 그대로 보인다. 접속 실패는
//! `fetch failed` 다.
//! 한도(시간·본문)는 이 소비자가 정한다(`omk-api` README "비동기 소비").

use std::time::Duration;

use omk_api::{ApiError, Reason, RequestLimits, ServerError};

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
        (_, Some(s)) => known(s).unwrap_or_else(|| match s.server_message() {
            Some(m) if !m.is_empty() => m.to_owned(),
            _ => format!("HTTP {}", s.status()),
        }),
        _ => e.to_string(),
    }
}

/// 서버가 까닭 코드로 말한 실패의 글. 옛 서버이거나 모르는 코드면 `None` 이다.
pub(crate) fn known(s: &ServerError) -> Option<String> {
    let wait = s.retry_after().map(span);
    Some(match (s.reason()?, wait) {
        (Reason::AuthRequired, _) => {
            "로그인이 필요합니다 — `openmake-code login` 으로 다시 로그인하세요".to_owned()
        }
        (Reason::TooManyRequests, Some(w)) => {
            format!("요청이 너무 잦습니다 — {w} 뒤에 다시 하세요")
        }
        (Reason::TooManyRequests, None) => {
            "요청이 너무 잦습니다 — 잠시 뒤에 다시 하세요".to_owned()
        }
        (Reason::QuotaExceeded, Some(w)) => {
            format!("사용 한도를 다 썼습니다 — {w} 뒤에 풀립니다")
        }
        (Reason::QuotaExceeded, None) => "사용 한도를 다 썼습니다".to_owned(),
        (Reason::GoalTooLong(max), _) => {
            format!("목표가 너무 깁니다 — {max}자까지 적을 수 있습니다")
        }
    })
}

/// 기다릴 시간 — 큰 단위 하나로 올림한다(일찍 다시 해 또 거절당하지 않게).
fn span(secs: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    match secs {
        0..MINUTE => format!("{secs}초"),
        MINUTE..HOUR => format!("약 {}분", secs.div_ceil(MINUTE)),
        HOUR..DAY => format!("약 {}시간", secs.div_ceil(HOUR)),
        _ => format!("약 {}일", secs.div_ceil(DAY)),
    }
}

#[cfg(test)]
mod tests {
    use super::span;

    #[test]
    fn a_wait_is_rounded_up_to_one_unit() {
        for (secs, want) in [
            (1, "1초"),
            (59, "59초"),
            (60, "약 1분"),
            (61, "약 2분"),
            (3_600, "약 1시간"),
            (3_601, "약 2시간"),
            (86_400, "약 1일"),
            (600_000, "약 7일"),
        ] {
            assert_eq!(span(secs), want, "{secs}");
        }
    }
}
