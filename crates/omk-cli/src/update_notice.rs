//! 새 판이 나왔으면 한 줄로 알린다 — 받거나 바꾸지 않는다.
//!
//! 연결한 서버가 게시한 판만 본다(상주 앱이 묻는 자리, 앱과 CLI 는 판을 함께 쓴다). 다른 곳으로 나가는 요청은 없고 키도 싣지 않는다. 사람이 터미널에서
//! 쓸 때만, 하루에 한 번만 묻고 1초 안에 답이 없으면 그만둔다.

use std::io::IsTerminal;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use omk_api::{ApiClient, RequestLimits};

use crate::config;
use crate::context::Context;
use crate::{insecure_http, out, private_file};

/// 켜면 묻지도 알리지도 않는다 — `1`·`true` 처럼 비거나 `0`·`false`·`no`·`off` 가 아닌 값.
const OFF: &str = "OMK_NO_UPDATE_NOTICE";
/// 마지막으로 물은 때(유닉스 초) — `~/.openmake` 안.
const FILE: &str = "update-notice";
const FILE_MAX: u64 = 64;
const DAY: u64 = 24 * 60 * 60;
const LIMITS: RequestLimits = RequestLimits {
    timeout: Duration::from_secs(1),
    body_max_bytes: 1024 * 1024,
};
/// 서버가 준 주소를 보이지 않는다 — 설치 명령은 여기에만 있다.
const GUIDE: &str = "https://github.com/openmake/openmake_code#readme";

/// 물을 때가 되었으면 묻고, 새 판이 있으면 알린다. 무엇이 잘못되어도 명령을 막지 않는다.
pub(crate) async fn tell(ctx: &Context) {
    if std::env::var(OFF).is_ok_and(|v| on(&v))
        || !std::io::stdout().is_terminal()
        || !std::io::stderr().is_terminal()
    {
        return;
    }
    let Some(cfg) = config::load(&ctx.dir) else {
        return;
    };
    if insecure_http::refusal(&cfg.server_url, ctx.insecure_http).is_some() || !due(&ctx.dir) {
        return;
    }
    let Ok(client) = cfg.client_with(LIMITS) else {
        return;
    };
    let current = env!("CARGO_PKG_VERSION");
    if let Some(v) = newest(&client, current).await {
        out::err(&format!(
            "\x1b[33m새 판이 나왔습니다: {v} (지금 {current}).\x1b[0m 설치 명령을 다시 돌리면 바뀝니다 — {GUIDE}"
        ));
    }
}

fn on(v: &str) -> bool {
    let v = v.trim().to_ascii_lowercase();
    !["", "0", "false", "no", "off"].contains(&v.as_str())
}

/// 하루가 지났는가. 묻기 전에 적는다 — 답하지 않는 서버를 명령마다 기다리지 않는다. 적지 못하면 묻지 않는다.
fn due(dir: &Path) -> bool {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |d| d.as_secs());
    let last = private_file::read_text(dir, FILE, FILE_MAX, false);
    let last = last.ok().flatten().and_then(|t| t.trim().parse().ok());
    // 시계가 뒤로 갔으면 적힌 때가 앞날이다 — 그날까지 기다리지 않는다.
    let rested = last.is_none_or(|t: u64| t > now || now - t >= DAY);
    rested && private_file::replace(dir, FILE, &format!("{now}\n")).is_ok()
}

/// 서버가 게시한 것 가운데 `current` 보다 새 판.
async fn newest(client: &ApiClient, current: &str) -> Option<String> {
    let all = client.published_versions().await.ok()?;
    let newest = all.iter().filter_map(|v| parse(v)).max()?;
    (newest > parse(current)?).then(|| newest.map(|n| n.to_string()).join("."))
}

/// `1.2.3` — 숫자 셋만 받고, 보일 때도 이 숫자로 다시 적는다(서버의 글을 그대로 찍지 않는다).
fn parse(v: &str) -> Option<[u32; 3]> {
    let mut parts = v.split('.').map(|p| {
        let digits = (1..=9).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| p.parse().ok()).flatten()
    });
    let out = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn only_plain_versions_are_read() {
        assert_eq!(parse("0.10.1"), Some([0, 10, 1]));
        for v in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "1.2.3-rc1",
            "1..3",
            "+1.2.3",
            "1.2.\u{1b}[2J",
            "1.2.9999999999",
        ] {
            assert_eq!(parse(v), None, "{v}");
        }
    }

    #[test]
    fn any_word_for_yes_turns_it_off() {
        assert!(["1", "true", "YES", " on "].into_iter().all(on));
        assert!(!["", " ", "0", "False", "no", "off"].into_iter().any(on));
    }

    #[test]
    fn asked_once_a_day() {
        let dir = std::env::temp_dir().join(format!("omk-cli-notice-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let again = |text: &str| {
            std::fs::write(dir.join(FILE), text).unwrap();
            due(&dir)
        };
        assert!(due(&dir) && !due(&dir));
        assert!(!again(&(now - DAY + 60).to_string()));
        assert!(again(&(now - DAY).to_string()) && !due(&dir));
        assert!(again(&(now + DAY).to_string()) && again("글"));
        std::fs::remove_dir_all(&dir).unwrap();
        // 적을 곳이 없으면 묻지 않는다.
        assert!(!due(&dir.join("none")));
    }

    /// 받아 두고 답하지 않는 서버를 오래 기다리지 않는다.
    #[tokio::test]
    async fn a_silent_server_does_not_hold_the_command() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let key = omk_api::ApiKey::new("omk_test_0123456789").unwrap();
        let client = ApiClient::new(&url, key, LIMITS).unwrap();
        let from = std::time::Instant::now();
        assert_eq!(newest(&client, "0.0.1").await, None);
        assert!(from.elapsed() < Duration::from_secs(5));
    }
}
