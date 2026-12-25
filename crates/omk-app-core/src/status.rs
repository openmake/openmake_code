//! 호스트 상태 코드 → 문구 키(0.7.2 `HelperManager.statusKeys` 와 같은 표). 모르는 코드는 원문을 보인다.

use omk_bridge_conn::endpoints::PLAIN_REMOTE_REFUSED_ERROR;
use omk_bridge_host::visible;

use crate::key;
use crate::l10n::Text;

fn status_key(code: &str) -> Option<&'static str> {
    Some(match code {
        "connecting" => key!("status.connecting"),
        "connected" => key!("status.connected"),
        "server_error" => key!("status.serverError"),
        "reconnecting" => key!("status.reconnecting"),
        "closed" => key!("status.closed"),
        "idle" => key!("status.idle"),
        "api_key_required" => key!("status.apiKeyRequired"),
        "folder_open_failed" => key!("status.folderOpenFailed"),
        "instance_conflict" => key!("status.instance_conflict"),
        "instance_lock_failed" => key!("status.instance_lock_failed"),
        "api_key_revoked" => key!("status.auth.apiKeyRevoked"),
        "api_key_invalid" => key!("status.auth.apiKeyInvalid"),
        "api_key_expired" => key!("status.auth.apiKeyExpired"),
        "api_key_inactive" => key!("status.auth.apiKeyInactive"),
        "account_disabled" => key!("status.auth.accountDisabled"),
        "account_deleted" => key!("status.auth.accountDeleted"),
        "bridge_scope_required" => key!("status.auth.scopeRequired"),
        "device_conflict" => key!("status.deviceConflict"),
        _ => return None,
    })
}

/// 상태 글. 서버가 준 글이 섞일 수 있어 숨은 글자는 보이는 꼴로 바꾼다.
pub fn text(code: &str, arg: Option<&str>, fallback: &str) -> Text {
    // 연결이 스스로 거절한 것이라 코드가 따로 없다 — 푸는 길(설정)을 함께 말한다.
    if code == "auth_error" && fallback == PLAIN_REMOTE_REFUSED_ERROR {
        return Text::key(key!("status.insecureRefused"));
    }
    if code == "server_error"
        && let Some(k) = arg.and_then(server_error_key)
    {
        return Text::key(k);
    }
    match status_key(code) {
        Some(k) => Text::with(k, visible::line(arg.unwrap_or(""))),
        None => Text::Raw(visible::line(fallback)),
    }
}

/// 연결을 받아 주지 않는 까닭 — 서버가 코드 없이 한국어 글로만 말해 글의 바뀌지 않을 부분으로 알아본다. 글이 바뀌면 서버의 글이 보인다.
fn server_error_key(said: &str) -> Option<&'static str> {
    if said.contains("(LOCAL_EXECUTOR_ENABLED)") {
        Some(key!("status.localExecutorOff"))
    } else if said.starts_with("브리지 디바이스 상한(") {
        Some(key!("status.deviceLimit"))
    } else {
        None
    }
}

/// 다시 연결하는 동안에도 남길 글인가 — 서버가 까닭을 말하고 바로 닫아, 덮으면 왜 붙지 않는지 볼 수 없다.
pub fn outlives_reconnecting(t: &Text) -> bool {
    matches!(t, Text::Key(k, _) if *k == key!("status.deviceLimit"))
}

pub fn is_connected(t: &Text) -> bool {
    matches!(t, Text::Key(k, _) if *k == key!("status.connected"))
}

/// 서버가 인증 사유로 닫았다 — 코어는 긴 간격으로만 다시 시도하므로 설정을 저장하면 바로 다시 연결한다.
pub fn is_auth_closed(code: &str) -> bool {
    status_key(code).is_some_and(|k| k.starts_with("status.auth."))
}

/// 다른 호스트가 지원 폴더를 쥐었거나 잠그지 못했다 — 사용자가 "다시 시도" 를 누를 때까지 새로 띄우지 않는다.
pub fn is_blocked(code: &str) -> bool {
    matches!(code, "instance_conflict" | "instance_lock_failed")
}

/// 잠금 주인의 실행 파일 경로 → 그 `.app` 경로(번들 밖이면 그대로).
pub fn app_path(exe: &str) -> String {
    match exe.find(".app/Contents/MacOS/") {
        Some(i) => format!("{}.app", &exe[..i]),
        None => exe.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use omk_bridge_conn::endpoints::PLAIN_REMOTE_REFUSED_ERROR;

    use super::{app_path, is_auth_closed, is_blocked, is_connected, text};
    use crate::l10n::Text;

    #[test]
    fn codes_become_keys_and_unknown_codes_stay_raw() {
        assert_eq!(
            text("connected", Some("repo"), "연결됨: repo"),
            Text::with("status.connected", "repo")
        );
        assert_eq!(
            text("new_code", None, "원문\u{202e}"),
            Text::Raw("원문\\u{202e}".into())
        );
        assert!(is_auth_closed("account_disabled") && is_auth_closed("bridge_scope_required"));
        assert!(!is_auth_closed("device_conflict") && !is_auth_closed("auth_error"));
        assert!(is_blocked("instance_conflict") && !is_blocked("closed"));
        assert!(is_connected(&text("connected", None, "")));
        assert!(!is_connected(&text("reconnecting", None, "")));
        // 서버가 코드 없이 한국어 글로만 말한 것 — 아는 글은 그 언어의 글로, 모르는 글은 그대로.
        for (said, want) in [
            (
                "로컬 실행 기능이 비활성화되어 있습니다 (LOCAL_EXECUTOR_ENABLED)",
                Text::key("status.localExecutorOff"),
            ),
            (
                "브리지 디바이스 상한(5대)을 초과했습니다 — 다른 디바이스 연결을 해제하세요",
                Text::key("status.deviceLimit"),
            ),
            ("새 오류", Text::with("status.serverError", "새 오류")),
        ] {
            assert_eq!(text("server_error", Some(said), ""), want);
        }
        // 원문(한국어)이 아니라 그 언어의 글로, 설정에서 풀 수 있다고 말한다.
        assert_eq!(
            text(
                "auth_error",
                Some(PLAIN_REMOTE_REFUSED_ERROR),
                PLAIN_REMOTE_REFUSED_ERROR
            ),
            Text::key("status.insecureRefused")
        );
        assert_eq!(
            text("auth_error", None, "키 없음"),
            Text::Raw("키 없음".into())
        );
    }

    #[test]
    fn the_owner_is_shown_as_its_app() {
        assert_eq!(
            app_path("/Applications/OpenMake Code.app/Contents/MacOS/omk-app"),
            "/Applications/OpenMake Code.app"
        );
        assert_eq!(app_path("/usr/bin/x"), "/usr/bin/x");
    }
}
