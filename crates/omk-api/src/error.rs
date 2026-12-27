//! 오류 — 범주와 HTTP status 를 보존하고, 서버 문구는 명시 접근자로만 꺼낸다(D-205).
//!
//! Display/Debug 에는 범주·status·고정 문구만 나온다. 서버 `code` 도 출력하지 않는다(미지 문자열을 허용하므로
//! 로그 안전성을 그 내용에 맡기지 않는다). 서버 raw body·URL·헤더·serde/transport 원문은 버린다. `error.details` 에서는 아는 까닭 코드와
//! 기다릴 초만 꺼낸다 — 서버의 글은 담지 않는다.

use std::fmt;

use serde_json::Value;

/// 서버 message 보존 상한(bytes) — 전송 body 상한과 별개다.
pub const SERVER_MESSAGE_MAX_BYTES: usize = 4096;

/// 기다릴 시간의 상한(초) — 가장 긴 한도가 달마다 풀린다. 넘는 값은 믿지 않는다.
const RETRY_AFTER_MAX: u64 = 31 * 24 * 60 * 60;

/// 서버가 코드로 말한 까닭(openmake_llm 의 `ApiErrorReason`). 화면이 제 글로 적을 것만 담는다 — 모르는 코드는 까닭이 없는 것과 같다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// 로그인하지 않았다.
    AuthRequired,
    /// 짧은 동안 너무 자주 불렀다.
    TooManyRequests,
    /// 토큰이나 비용의 한도를 다 썼다.
    QuotaExceeded,
    /// 작업의 목표가 너무 길다 — 적을 수 있는 글자 수.
    GoalTooLong(u64),
}

impl Reason {
    /// `error` 의 까닭 — `details.reason` 이 있으면 그것만 본다. `/api/v1` 의 한도 오류는 OpenAI 꼴이라 `type`·`code` 로 온다.
    fn of(error: &Value) -> Option<Reason> {
        match error["details"]["reason"].as_str() {
            Some("AUTH_REQUIRED") => Some(Reason::AuthRequired),
            Some("TOO_MANY_REQUESTS") => Some(Reason::TooManyRequests),
            Some("QUOTA_EXCEEDED") => Some(Reason::QuotaExceeded),
            Some("INVALID_FIELDS") => Reason::goal_too_long(&error["details"]["fields"]),
            Some(_) => None,
            None => match (error["type"].as_str(), error["code"].as_str()) {
                (Some("tokens"), Some("rate_limit_exceeded"))
                | (Some("insufficient_quota"), Some("insufficient_quota")) => {
                    Some(Reason::QuotaExceeded)
                }
                _ => None,
            },
        }
    }

    /// 틀린 값이 목표의 길이 하나일 때만 — 서버의 글이 검증기의 영어다. 다른 값은 서버의 글에 까닭이 더 있다.
    fn goal_too_long(fields: &Value) -> Option<Reason> {
        match fields.as_array()?.as_slice() {
            [f] if f["field"] == "goal" && f["issue"] == "too_big" => {
                f["maximum"].as_u64().map(Reason::GoalTooLong)
            }
            _ => None,
        }
    }
}

/// 서버가 돌려준 실패 — status 와 실패 envelope 의 문자열 code/message, 아는 까닭과 기다릴 시간.
pub struct ServerError {
    status: u16,
    code: Option<String>,
    message: Option<String>,
    reason: Option<Reason>,
    /// 까닭 코드가 왔다 — 모르는 코드여도 참이다.
    coded: bool,
    retry_after: Option<u64>,
}

impl ServerError {
    pub(crate) fn new(status: u16, code: Option<String>, message: Option<String>) -> ServerError {
        ServerError {
            status,
            code,
            message: message.map(|m| sanitize_message(&m)),
            reason: None,
            coded: false,
            retry_after: None,
        }
    }

    /// 본문의 `error` 에서 까닭과 기다릴 시간을 읽는다 — 시간은 `details.retryAfter` 가 먼저고, 없으면 `Retry-After` 머리말의 초다.
    pub(crate) fn because(mut self, error: &Value, header: Option<u64>) -> ServerError {
        self.reason = Reason::of(error);
        self.coded = error["details"]["reason"].is_string();
        self.retry_after = error["details"]["retryAfter"]
            .as_u64()
            .or(header)
            .filter(|s| (1..=RETRY_AFTER_MAX).contains(s));
        self
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    /// 서버 `error.code`(예: `BAD_REQUEST`). 같은 code 라도 사유가 다를 수 있다 — 사유는 message 로 본다.
    pub fn server_code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    /// 서버 `error.message` — 제어 문자를 지우고 4096 bytes 로 자른 원문. 번역·치환하지 않는다.
    /// 비밀값이 없다는 보장은 없으므로 화면 표시에만 쓰고 자동 로깅하지 않는다.
    pub fn server_message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// 서버가 코드로 말한 까닭. 옛 서버이거나 모르는 코드면 `None` 이다 — 그때는 [`Self::server_message`] 를 보인다.
    pub fn reason(&self) -> Option<Reason> {
        self.reason
    }

    /// 서버가 까닭 코드를 주었는가 — 모르는 코드여도 참이다.
    pub fn is_coded(&self) -> bool {
        self.coded
    }

    /// 다시 해 볼 수 있을 때까지 남은 초.
    pub fn retry_after(&self) -> Option<u64> {
        self.retry_after
    }

    /// 한도나 자리를 다 써서 거절했다 — 잠깐 기다려도 풀리지 않는다. 429 면 너무 잦다는 것 말고는 모르는 코드도 여기로 본다. 까닭을 주지
    /// 않는 옛 서버의 429 는 아니다.
    pub fn is_spent(&self) -> bool {
        match self.reason {
            Some(Reason::TooManyRequests) => false,
            Some(Reason::QuotaExceeded) => true,
            _ => self.status == 429 && self.coded,
        }
    }
}

impl fmt::Debug for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ServerError {{ status: {} }}", self.status)
    }
}

/// 제어 문자(`char::is_control`) 제거 후 UTF-8 경계에서 [`SERVER_MESSAGE_MAX_BYTES`] 까지 자른다.
pub(crate) fn sanitize_message(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > SERVER_MESSAGE_MAX_BYTES {
            break;
        }
        out.push(c);
    }
    out
}

pub enum ApiError {
    /// 네트워크 이전 입력 오류 — 고정 문구만 담는다(입력 값은 싣지 않는다).
    InvalidInput(&'static str),
    /// 401
    Authentication(ServerError),
    /// 403
    Forbidden(ServerError),
    /// 409 — 생성의 "같은 키 처리 중"을 포함한다. 중복 성공은 200 + `deduplicated` 다.
    Conflict(ServerError),
    /// 429, 또는 서버가 한도라고 코드로 말한 것
    RateLimited(ServerError),
    /// 그 밖의 3xx(리디렉션은 따르지 않는다)·4xx
    Http(ServerError),
    /// 5xx
    Server(ServerError),
    /// 2xx 인데 `success:false`
    ApiFailure(ServerError),
    /// 접속·TLS·전송 실패(결과 불명일 수 있다)
    Network,
    /// 답을 받기 시작한 뒤 끝나기 전에 끊겼다
    Cut,
    /// 요청 전체 시간 초과(결과 불명일 수 있다)
    Timeout,
    /// 연결을 맺다가 시간 초과 — 요청은 보내지 않았다. 직접 연결에서만 난다.
    ConnectTimeout,
    /// 응답이 계약과 다르다(JSON 아님·envelope 위반·필수 필드 누락/타입 오류)
    Decode,
    /// 응답 본문이 상한을 넘었다
    ResponseTooLarge,
}

impl ApiError {
    /// 서버 응답 오류면 그 내용.
    pub fn server(&self) -> Option<&ServerError> {
        match self {
            ApiError::Authentication(s)
            | ApiError::Forbidden(s)
            | ApiError::Conflict(s)
            | ApiError::RateLimited(s)
            | ApiError::Http(s)
            | ApiError::Server(s)
            | ApiError::ApiFailure(s) => Some(s),
            _ => None,
        }
    }

    /// 서버 응답 오류의 HTTP status.
    pub fn status(&self) -> Option<u16> {
        self.server().map(ServerError::status)
    }

    /// 너무 잦다는 거절이 풀릴 때까지 남은 초. 기다려도 풀리지 않는 것과 시간을 주지 않은 것은 `None` 이다.
    pub fn retry_in(&self) -> Option<u64> {
        match self {
            ApiError::RateLimited(s) if !s.is_spent() => s.retry_after(),
            _ => None,
        }
    }

    /// 범주를 정한다(2xx 는 호출하지 않는다) — 한도라는 코드가 있으면 그것이 먼저고, 없으면 HTTP status 다. 401·403 에 실려 와도 키를
    /// 바꾸라고 하지 않게 한다.
    pub(crate) fn from_status(e: ServerError) -> ApiError {
        if let Some(Reason::TooManyRequests | Reason::QuotaExceeded) = e.reason {
            return ApiError::RateLimited(e);
        }
        match e.status {
            401 => ApiError::Authentication(e),
            403 => ApiError::Forbidden(e),
            409 => ApiError::Conflict(e),
            429 => ApiError::RateLimited(e),
            500..=599 => ApiError::Server(e),
            _ => ApiError::Http(e),
        }
    }

    fn label(&self) -> &'static str {
        match self {
            ApiError::InvalidInput(_) => "InvalidInput",
            ApiError::Authentication(_) => "Authentication",
            ApiError::Forbidden(_) => "Forbidden",
            ApiError::Conflict(_) => "Conflict",
            ApiError::RateLimited(_) => "RateLimited",
            ApiError::Http(_) => "Http",
            ApiError::Server(_) => "Server",
            ApiError::ApiFailure(_) => "ApiFailure",
            ApiError::Network => "Network",
            ApiError::Cut => "Cut",
            ApiError::Timeout => "Timeout",
            ApiError::ConnectTimeout => "ConnectTimeout",
            ApiError::Decode => "Decode",
            ApiError::ResponseTooLarge => "ResponseTooLarge",
        }
    }

    fn phrase(&self) -> &'static str {
        match self {
            ApiError::InvalidInput(why) => why,
            ApiError::Authentication(_) => "인증에 실패했습니다",
            ApiError::Forbidden(_) => "권한이 없습니다",
            ApiError::Conflict(_) => "요청이 충돌했습니다",
            ApiError::RateLimited(_) => "요청 한도를 넘었습니다",
            ApiError::Http(_) => "요청이 거절되었습니다",
            ApiError::Server(_) => "서버 오류입니다",
            ApiError::ApiFailure(_) => "서버가 실패를 응답했습니다",
            ApiError::Network => "서버에 연결하지 못했습니다",
            ApiError::Cut => "답이 다 오기 전에 끊겼습니다",
            ApiError::Timeout => "응답 시간이 초과되었습니다",
            ApiError::ConnectTimeout => "서버에 연결하는 시간이 초과되었습니다",
            ApiError::Decode => "응답 형식이 올바르지 않습니다",
            ApiError::ResponseTooLarge => "응답이 너무 큽니다",
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.status() {
            Some(s) => write!(f, "{} (HTTP {s})", self.phrase()),
            None => f.write_str(self.phrase()),
        }
    }
}

impl fmt::Debug for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.status() {
            Some(s) => write!(f, "{}(status={s})", self.label()),
            None => f.write_str(self.label()),
        }
    }
}

impl std::error::Error for ApiError {}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use serde_json::json;

    use super::{ApiError, SERVER_MESSAGE_MAX_BYTES, ServerError, sanitize_message};

    #[test]
    fn status_maps_to_category() {
        let cat = |s| {
            format!(
                "{:?}",
                ApiError::from_status(ServerError::new(s, None, None))
            )
        };
        assert_eq!(cat(401), "Authentication(status=401)");
        assert_eq!(cat(403), "Forbidden(status=403)");
        assert_eq!(cat(409), "Conflict(status=409)");
        assert_eq!(cat(429), "RateLimited(status=429)");
        assert_eq!(cat(500), "Server(status=500)");
        assert_eq!(cat(503), "Server(status=503)");
        assert_eq!(cat(404), "Http(status=404)");
        assert_eq!(cat(302), "Http(status=302)");
    }

    /// 한도라는 코드는 상태값보다 먼저다 — 401·403 에 실려 와도 키가 틀렸다는 범주가 되지 않는다. 다른 코드는 범주를 바꾸지 않는다.
    #[test]
    fn a_limit_is_a_limit_whatever_the_status() {
        let of = |status, reason: &str| {
            let error = json!({"details": {"reason": reason, "retryAfter": 7}});
            let e =
                ApiError::from_status(ServerError::new(status, None, None).because(&error, None));
            (
                format!("{e:?}"),
                e.retry_in(),
                e.server().unwrap().is_spent(),
            )
        };
        for status in [400, 401, 403, 409, 429, 500, 503] {
            let limited = format!("RateLimited(status={status})");
            assert_eq!(
                of(status, "TOO_MANY_REQUESTS"),
                (limited.clone(), Some(7), false)
            );
            assert_eq!(of(status, "QUOTA_EXCEEDED"), (limited, None, true));
        }
        for (status, reason, want, spent) in [
            (401, "AUTH_REQUIRED", "Authentication", false),
            (403, "AUTH_REQUIRED", "Forbidden", false),
            (403, "BRAND_NEW", "Forbidden", false),
            (429, "AUTH_REQUIRED", "RateLimited", true),
            (429, "BRAND_NEW", "RateLimited", true),
            (503, "BRAND_NEW", "Server", false),
        ] {
            let want = format!("{want}(status={status})");
            assert_eq!(of(status, reason), (want, None, spent), "{reason}");
        }
    }

    #[test]
    fn display_and_debug_hide_code_and_message() {
        let e = ApiError::from_status(ServerError::new(
            400,
            Some("CODE_SYNTH_MARKER".to_owned()),
            Some("MSG_SYNTH_MARKER".to_owned()),
        ));
        let shown = format!("{e} {e:?} {:?}", e.server());
        assert!(!shown.contains("SYNTH"), "{shown}");
        let s = e
            .server()
            .map(|s| (s.status(), s.server_code(), s.server_message()));
        assert_eq!(
            s,
            Some((400, Some("CODE_SYNTH_MARKER"), Some("MSG_SYNTH_MARKER")))
        );
    }

    #[test]
    fn message_drops_control_chars_and_truncates_on_utf8_boundary() {
        assert_eq!(sanitize_message("a\u{0}b\r\nc\u{1b}[0m\u{85}d"), "abc[0md");
        let long = "가".repeat(2000); // 6000 bytes
        let cut = sanitize_message(&long);
        assert!(cut.len() <= SERVER_MESSAGE_MAX_BYTES);
        assert_eq!(cut.len(), 4095); // 3 bytes 씩 1365 자
        assert!(cut.chars().all(|c| c == '가'));
    }
}
