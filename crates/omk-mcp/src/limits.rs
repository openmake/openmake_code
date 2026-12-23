//! 시간·크기 상한. 기본값은 여기 한 곳에만 있다.

use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// 띄우기·접속부터 판을 정할 때까지. `npx` 처럼 첫 실행에 내려받는 서버가 있어 길다.
    pub connect_timeout: Duration,
    /// 현재 규격의 탐지 요청에 답이 없을 때 옛 핸드셰이크로 넘어가기까지.
    pub probe_timeout: Duration,
    /// 요청 하나(응답 본문 끝까지). 목록은 모든 페이지를 합쳐 이 시간이다.
    pub call_timeout: Duration,
    /// 끝낼 때 자식이 스스로 끝나기를 기다리는 시간.
    pub shutdown_grace: Duration,
    /// 메시지 하나(stdio 한 줄, HTTP JSON 본문, SSE 이벤트 하나, 보내는 요청)의 바이트.
    pub message_max_bytes: usize,
    /// SSE 응답 하나의 전체 바이트.
    pub stream_max_bytes: usize,
    /// 도구 결과 글의 바이트 — 넘으면 자르고 표시한다.
    pub result_max_bytes: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            connect_timeout: Duration::from_secs(60),
            probe_timeout: Duration::from_secs(5),
            call_timeout: Duration::from_secs(120),
            shutdown_grace: Duration::from_secs(2),
            message_max_bytes: 4 << 20,
            stream_max_bytes: 32 << 20,
            result_max_bytes: 256 << 10,
        }
    }
}

/// 도구 설명의 바이트 — 넘으면 자른다.
pub(crate) const DESCRIPTION_MAX: usize = 4096;
/// 입력 스키마의 직렬화 바이트와 깊이 — 넘으면 그 도구를 뺀다.
pub(crate) const SCHEMA_MAX_BYTES: usize = 64 << 10;
pub(crate) const SCHEMA_MAX_DEPTH: usize = 32;
/// 한 서버의 도구 수와 목록 페이지 수.
pub(crate) const TOOLS_MAX: usize = 512;
pub(crate) const PAGES_MAX: usize = 64;
/// `<서버>__<도구>` 전체 길이 — 모델 API 들의 함수 이름 상한.
pub(crate) const QUALIFIED_NAME_MAX: usize = 64;
pub(crate) const SERVER_NAME_MAX: usize = 32;
/// 서버가 준 오류 글·판 문자열처럼 짧아야 하는 글.
pub(crate) const SHORT_TEXT_MAX: usize = 1024;
/// 자식의 표준 오류에서 들고 있는 끝부분과, 그중 보이는 부분(bytes). 비밀을 가린 뒤에 줄인다 — 반쪽만 남은 값은 가리지 못한다.
pub(crate) const STDERR_KEPT: usize = 16 << 10;
pub(crate) const STDERR_SHOWN: usize = 1024;

/// 글자 경계에서 자른다. 잘랐으면 `true`.
pub(crate) fn cut(s: &mut String, max: usize) -> bool {
    if s.len() <= max {
        return false;
    }
    s.truncate(s.floor_char_boundary(max));
    true
}

pub(crate) fn short(s: &str) -> String {
    s[..s.floor_char_boundary(SHORT_TEXT_MAX)].to_owned()
}
