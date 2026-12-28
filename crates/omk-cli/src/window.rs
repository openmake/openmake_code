//! 받은 글을 지금 터미널의 폭에 맞춘다.

use std::io::IsTerminal;

use omk_bridge_host::visible;
use omk_desk::window::folded;

/// 크기를 모르는 터미널로 보는 크기.
const UNKNOWN: (usize, usize) = (80, 24);

/// 받은 이름이 섞인 알림을 표준 오류에 찍을 꼴 — [`folded`] 를 본다.
pub(crate) fn notice(text: &str) -> String {
    // 터미널이 아니면 나누지 않는다 — 기록에서 찾을 글이다.
    if !std::io::stderr().is_terminal() {
        return visible::received(text);
    }
    folded(text, size().0)
}

/// 받은 이름이 섞인 표준 출력의 한 줄 — [`notice`] 와 같다. 앞의 들여쓰기는 우리 것이다.
pub(crate) fn listed(text: &str) -> String {
    let body = text.trim_start_matches(' ');
    let shown = if std::io::stdout().is_terminal() {
        folded(body, size().0)
    } else {
        visible::received(body)
    };
    format!("{}{shown}", &text[..text.len() - body.len()])
}

pub(crate) fn size() -> (usize, usize) {
    // `size` 는 알 수 없을 때 다른 프로그램(`tput`)을 띄운다.
    #[cfg(unix)]
    let got = crossterm::terminal::window_size().map(|w| (w.columns, w.rows));
    #[cfg(not(unix))]
    let got = crossterm::terminal::size();
    match got {
        Ok((cols, rows)) if cols > 0 && rows > 0 => (cols.into(), rows.into()),
        _ => UNKNOWN,
    }
}

#[cfg(test)]
mod tests {
    use super::listed;

    /// 목록의 이름도 줄을 만들거나 화면을 지우지 못한다. 우리의 들여쓰기는 남는다.
    #[test]
    fn a_listed_name_stays_on_its_line() {
        let all = listed("  서버: a\nb\u{1b}[2J  c");
        assert!(
            all.starts_with("  서버: a") && all.ends_with("␣␣c"),
            "{all}"
        );
        assert!(!all.contains(['\n', '\u{1b}']), "{all:?}");
    }
}
