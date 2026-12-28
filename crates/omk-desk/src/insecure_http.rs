//! 암호화 없는 원격 서버 주소의 거절.

use omk_bridge_conn::endpoints::{PLAIN_REMOTE_REFUSED_ERROR, is_plain_remote_bridge};

/// CLI 에서 이번 실행만 허용하는 옵션과 환경 변수.
pub const FLAG: &str = "--insecure-http";
pub const ENV: &str = "OMK_INSECURE_HTTP";

/// 이 주소로 API key 를 보내면 안 되는 이유 — 보내도 되면 `None`.
pub fn refusal(server_url: &str, allowed: bool) -> Option<String> {
    if allowed || !is_plain_remote_bridge(server_url) {
        return None;
    }
    Some(format!(
        "{PLAIN_REMOTE_REFUSED_ERROR}.\n믿을 수 있는 망이라 그대로 쓰려면 {FLAG} 를 붙이거나 {ENV}=1 로 실행하세요."
    ))
}
