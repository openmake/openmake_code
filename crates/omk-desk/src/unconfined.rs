//! 명령을 가두지 못하는 PC 에서 세션을 시작할 때 한 번 알리는 글. 명령마다 되풀이하지 않는다.

use crate::front::{Notes, Said};
use crate::link::Link;
use crate::providers::KeySource;

/// `auto` 는 실제로 자동 승인하는 값이어야 한다.
pub fn tell(notes: &dyn Notes, confined: bool, link: &Link, auto: bool) {
    let key_in_file = matches!(link, Link::Direct(p) if matches!(p.key, KeySource::Value(_)));
    for said in unconfined_notices(confined, key_in_file, auto) {
        notes.warned(said);
    }
}

fn unconfined_notices(confined: bool, key_in_file: bool, auto: bool) -> Vec<Said> {
    let mut out = Vec::new();
    if confined {
        return out;
    }
    if key_in_file {
        out.push(Said::new("unconfined_key", &[], "이 PC 에서는 허용한 명령이 키 파일(~/.openmake/providers.json)을 읽을 수 있습니다 — 명령마다 내용을 보고 허용하세요."));
    }
    if auto {
        out.push(Said::new("unconfined_auto", &[], "\x1b[31m자동 승인이 켜져 있고 이 PC 는 명령을 가두지 못합니다 — 모델이 낸 명령이 묻지 않고 그대로 실행됩니다.\x1b[0m"));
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
        assert!(both[0].text.contains("providers.json") && both[1].text.contains("묻지 않고"));
        assert_eq!(unconfined_notices(false, true, false), both[..1]);
        assert_eq!(unconfined_notices(false, false, true), both[1..]);
    }
}
