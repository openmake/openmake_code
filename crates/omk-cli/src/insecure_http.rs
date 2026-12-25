//! 암호화 없는 원격 서버 주소의 거절과 명시 허용 — TS `insecure-http.ts`.
//!
//! API key 는 모든 요청의 헤더에 실린다. 서버 주소가 `http://` 이고 이 PC(localhost·127.0.0.1·[::1])가 아니면 같은 망의 누구나 읽을 수
//! 있어 로그인·조회·연결을 모두 거절한다. 허용은 저장하지 않는다 — 실행할 때마다 옵션으로 주거나 환경변수로 켜 둔다.

use omk_bridge_conn::endpoints::{PLAIN_REMOTE_REFUSED_ERROR, is_plain_remote_bridge};

use crate::args::split_end;

const FLAG: &str = "--insecure-http";
const ENV: &str = "OMK_INSECURE_HTTP";

/// 옵션을 떼고 (나머지 인자, 허용하는가)를 돌려준다 — 명령마다 자리가 다른 인자(목표 글·폴더)에 섞이지 않게 맨 앞에서 뗀다.
/// `--` 뒤의 것은 글이라 허용이 아니다.
pub(crate) fn take_flag(mut args: Vec<String>) -> (Vec<String>, bool) {
    let end = split_end(&args).0.len();
    let given = args[..end].iter().any(|a| a == FLAG);
    let mut at = 0;
    args.retain(|a| {
        at += 1;
        at > end || a != FLAG
    });
    (args, given || std::env::var(ENV).is_ok_and(|v| v == "1"))
}

/// 이 주소로 API key 를 보내면 안 되는 이유 — 보내도 되면 `None`.
pub(crate) fn refusal(server_url: &str, allowed: bool) -> Option<String> {
    if allowed || !is_plain_remote_bridge(server_url) {
        return None;
    }
    Some(format!(
        "{PLAIN_REMOTE_REFUSED_ERROR}.\n믿을 수 있는 망이라 그대로 쓰려면 {FLAG} 를 붙이거나 {ENV}=1 로 실행하세요."
    ))
}
