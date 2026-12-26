//! 명령을 가두지 못하는 PC 에서 세션을 시작할 때 한 번 알리는 글. 명령마다 되풀이하지 않는다.

use std::sync::atomic::{AtomicBool, Ordering};

use omk_bridge_core::exec::auto_approve_from_env;

use crate::link::Link;
use crate::out;
use crate::providers::KeySource;

/// 한 실행에 한 번 — `/clear` 로 도구를 다시 만들어도 되풀이하지 않는다.
pub(crate) fn tell_once(confined: bool, link: &Link) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if TOLD.swap(true, Ordering::Relaxed) {
        return;
    }
    let key_in_file = matches!(link, Link::Direct(p) if matches!(p.key, KeySource::Value(_)));
    // 실제로 자동 승인하는 값과 같은 판정이다.
    let auto = auto_approve_from_env(std::env::var("OMK_BRIDGE_AUTO_APPROVE").ok().as_deref());
    for line in unconfined_notices(confined, key_in_file, auto) {
        out::err(&line);
    }
}

fn unconfined_notices(confined: bool, key_in_file: bool, auto: bool) -> Vec<String> {
    let mut out = Vec::new();
    if confined {
        return out;
    }
    if key_in_file {
        out.push("이 PC 에서는 허용한 명령이 키 파일(~/.openmake/providers.json)을 읽을 수 있습니다 — 명령마다 내용을 보고 허용하세요.".to_owned());
    }
    if auto {
        out.push("\x1b[31m자동 승인이 켜져 있고 이 PC 는 명령을 가두지 못합니다 — 모델이 낸 명령이 묻지 않고 그대로 실행됩니다.\x1b[0m".to_owned());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::unconfined_notices;

    #[test]
    fn notices_only_when_unconfined() {
        for (key, auto) in [(false, false), (true, false), (false, true), (true, true)] {
            assert!(unconfined_notices(true, key, auto).is_empty());
        }
        assert!(unconfined_notices(false, false, false).is_empty());
        let both = unconfined_notices(false, true, true);
        assert!(both[0].contains("providers.json") && both[1].contains("묻지 않고"));
        assert_eq!(unconfined_notices(false, true, false), both[..1]);
        assert_eq!(unconfined_notices(false, false, true), both[1..]);
    }
}
