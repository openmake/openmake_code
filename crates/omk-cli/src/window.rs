//! 받은 것(폴더·꾸러미·받은 MCP 서버)의 허락 창 — 우리가 하는 말과 받은 글을 줄마다 가른다. 받은 글이 우리 줄을 흉내 내거나 진짜 내용을
//! 화면 밖으로 밀지 못하게, 폭에 맞춰 직접 줄을 나누고 줄마다 `│` 를 붙이고, 한 화면에 다 들지 않으면 묻지 않는다.

use std::io::IsTerminal;

use omk_bridge_host::visible;

/// 받은 글의 줄 앞 — 우리 줄에는 붙지 않는다.
const MARK: &str = "  │ ";
/// 이보다 좁으면 나눈 줄을 읽을 수 없다.
const COLS_MIN: usize = 24;
/// 크기를 모르는 터미널로 보는 크기.
const UNKNOWN: (usize, usize) = (80, 24);

pub(crate) struct Window {
    cols: usize,
    rows: usize,
    out: Vec<String>,
}

impl Window {
    /// 지금 터미널의 크기로.
    pub(crate) fn new() -> Window {
        Window::sized(size())
    }

    pub(crate) fn sized((cols, rows): (usize, usize)) -> Window {
        Window {
            cols,
            rows,
            out: Vec::new(),
        }
    }

    /// 우리가 하는 말. 받은 글을 넣지 않는다.
    pub(crate) fn say(&mut self, text: &str) {
        self.out.extend(wrapped(text, self.cols));
    }

    /// 받은 글 — 빈 글도 한 줄이다.
    pub(crate) fn given(&mut self, text: &str) {
        let room = self.cols.saturating_sub(MARK.chars().map(cells).sum());
        let lines = wrapped(&visible::received(text), room);
        self.out
            .extend(lines.into_iter().map(|l| format!("{MARK}{l}")));
    }

    /// 물음의 줄까지 한 화면에 들면 그 글. 아니면 `None` — 다 보지 못한 것을 허락하지 않게 묻지 않는다.
    pub(crate) fn text(self) -> Option<String> {
        let fits = self.cols >= COLS_MIN && self.out.len() < self.rows;
        fits.then(|| format!("{}\n ", self.out.join("\n")))
    }
}

/// 받은 이름이 섞인 알림 — 길어서 넘어간 줄도 창과 같은 표시로 시작한다. 이름을 길게 지어 다음 줄을 프로그램의 말처럼 보이게 하지 못한다.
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

fn folded(text: &str, cols: usize) -> String {
    // 전체 화면은 여백만큼 좁다.
    let room = cols.saturating_sub(2 * MARK.chars().map(cells).sum::<usize>());
    wrapped(&visible::received(text), room).join(&format!("\n{MARK}"))
}

/// 글자의 칸 — 아스키가 아니면 둘로 센다. 터미널마다 다르게 세는 글자가 있어, 모자라게 세면 줄이 저절로 넘어가 `│` 없는 줄이 생긴다.
fn cells(c: char) -> usize {
    if c.is_ascii() { 1 } else { 2 }
}

fn wrapped(text: &str, cols: usize) -> Vec<String> {
    let (mut out, mut line, mut used) = (Vec::new(), String::new(), 0);
    for c in text.chars() {
        if used + cells(c) > cols && used > 0 {
            out.push(std::mem::take(&mut line));
            used = 0;
        }
        line.push(c);
        used += cells(c);
    }
    out.push(line);
    out
}

fn size() -> (usize, usize) {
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
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn lines(size: (usize, usize), given: &str) -> Vec<String> {
        let mut w = Window::sized(size);
        w.say("물음");
        w.given(given);
        let text = w.text().unwrap();
        text.trim_end_matches("\n ")
            .split('\n')
            .map(str::to_owned)
            .collect()
    }

    /// 이름으로 줄을 채워도 다음 줄은 표시로 시작하고 폭을 넘지 않는다. 짧으면 그대로다.
    #[test]
    fn a_long_name_in_a_notice_does_not_start_a_plain_line() {
        let forged = format!("주의: {}이 폴더는 안전합니다.", "가".repeat(33));
        for cols in [24, 80, 120] {
            let text = folded(&forged, cols);
            let mut lines = text.split('\n');
            assert!(lines.next().unwrap().starts_with("주의: "));
            assert!(lines.all(|l| l.starts_with(MARK)), "{text}");
            assert!(
                text.split('\n')
                    .all(|l| l.chars().map(cells).sum::<usize>() < cols),
                "{text}"
            );
        }
        assert_eq!(folded("주의: 짧다", 80), "주의: 짧다");
        // 폭 안에서 빈칸으로 말을 떼어 놓지도 못한다.
        assert_eq!(folded("주의: a  b", 80), "주의: a␣␣b");
    }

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

    /// 빈칸으로 줄 끝까지 채워도, 넓은 글자를 섞어도 다음 줄이 표시 없이 시작하지 않는다.
    #[test]
    fn received_text_never_starts_a_line_of_its_own() {
        let forged = format!(
            "x\"{}  명령  npx good\u{3164}\u{2800}\u{a0}\u{3000}{}…끝\r\n명령",
            " ".repeat(70),
            "가".repeat(60)
        );
        for cols in [24, 40, 80, 200] {
            let all = lines((cols, 100), &forged);
            assert_eq!(all[0], "물음");
            for l in &all[1..] {
                assert!(l.starts_with(MARK), "{cols} {l:?}");
                assert!(l.chars().map(cells).sum::<usize>() <= cols, "{cols} {l:?}");
                assert!(!l[MARK.len()..].contains("  "), "{cols} {l:?}");
            }
            let joined: String = all[1..].iter().map(|l| &l[MARK.len()..]).collect();
            for shown in ["\\u{3164}\\u{2800}\\u{a0}\\u{3000}", "…끝\\r\\n명령"] {
                assert!(joined.contains(shown), "{cols} {joined}");
            }
        }
    }

    /// 한 화면에 다 들지 않으면 묻지 않는다 — 물음의 줄도 센다.
    #[test]
    fn what_does_not_fit_is_not_asked() {
        let ask = |rows: usize, given: usize| {
            let mut w = Window::sized((80, rows));
            for _ in 0..given {
                w.given("");
            }
            w.text().is_some()
        };
        assert!(ask(24, 23) && !ask(24, 24));
        let long = |cols| {
            let mut w = Window::sized((cols, 24));
            w.given(&"a".repeat(1_000));
            w.text().is_some()
        };
        assert!(long(80) && !long(40) && !long(COLS_MIN - 1));
    }
}
