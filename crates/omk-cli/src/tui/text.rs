//! 화면에 놓을 글 — 보이는 꼴로 바꾸고 폭에 맞춰 접는다. 화면의 모든 글은 [`styled`]·[`plain`] 을 지난다: 모델·도구·MCP·파일에서 온 글의
//! 제어 문자가 터미널에 닿지 않게.

use omk_bridge_host::visible;
use ratatui_core::buffer::CellWidth;
use ratatui_core::style::{Color, Modifier, Style};
use unicode_segmentation::UnicodeSegmentation;

/// 접힌 줄의 둘째 줄부터 앞에 붙는 표 — 긴 줄의 뒷부분이 새 줄로 보이지 않게(확인 창).
pub(crate) const FOLDED: &str = "↳ ";
const TAB: &str = "    ";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) style: Style,
    /// 제어 문자가 없는 글.
    pub(crate) text: String,
}

/// 한 줄.
pub(crate) type Spans = Vec<Span>;

pub(crate) fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

pub(crate) fn color(c: Color) -> Style {
    Style::new().fg(c)
}

/// 이 CLI 가 스스로 붙이는 색 표시 — 모르는 것은 `None`.
fn sgr(codes: &str, now: Style) -> Option<Style> {
    let mut style = now;
    for code in codes.split(';') {
        style = match code {
            "0" => Style::new(),
            "1" => style.add_modifier(Modifier::BOLD),
            "2" => style.add_modifier(Modifier::DIM),
            "7" => style.add_modifier(Modifier::REVERSED),
            "27" => style.remove_modifier(Modifier::REVERSED),
            "31" => style.fg(Color::Red),
            "32" => style.fg(Color::Green),
            "33" => style.fg(Color::Yellow),
            "36" => style.fg(Color::Cyan),
            _ => return None,
        };
    }
    Some(style)
}

/// CLI 의 문구(색 표시가 든 여러 줄)를 줄로 나눈다. 아는 색 표시만 색이 되고 나머지 제어 문자는 보이는 꼴이 된다. 문구 안의 바깥 글은 이미
/// 보이는 꼴이어야 하지만, 빠뜨렸더라도 색을 바꾸는 것 말고는 하지 못한다.
pub(crate) fn styled(s: &str) -> Vec<Spans> {
    let mut style = Style::new();
    let mut out = Vec::new();
    for line in s.split('\n') {
        let mut spans = Spans::new();
        let mut push = |style: Style, text: &str| {
            if !text.is_empty() {
                spans.push(Span {
                    style,
                    text: visible::drawn(text),
                });
            }
        };
        let (mut rest, mut from) = (line, 0);
        while let Some(i) = rest[from..].find("\x1b[").map(|i| i + from) {
            let codes = &rest[i + 2..];
            let end = codes.find('m');
            match end.and_then(|e| Some((e, sgr(&codes[..e], style)?))) {
                Some((e, next)) => {
                    push(style, &rest[..i]);
                    style = next;
                    rest = &codes[e + 1..];
                    from = 0;
                }
                // 색 표시가 아니다 — 글로 두고 그 뒤를 찾는다.
                None => from = i + 2,
            }
        }
        push(style, rest);
        out.push(spans);
    }
    out
}

/// 바깥에서 온 글 한 토막 — 줄바꿈은 `\n` 으로 보인다. 탭은 칸으로 바꾼다(칸 단위로 그려 앞 글자를 덮지 않는다).
pub(crate) fn plain(s: &str) -> String {
    let parts: Vec<String> = s.split('\t').map(visible::line).collect();
    parts.join(TAB)
}

pub(crate) fn width(s: &str) -> usize {
    s.graphemes(true).map(cells).sum()
}

/// 글자 묶음 하나가 차지하는 칸 — `ratatui` 가 그릴 때 세는 것과 같다. `s` 에 제어 문자가 없어야 한다.
fn cells(s: &str) -> usize {
    usize::from(s.cell_width())
}

/// `max` 칸까지만 — 넘으면 끝을 `…` 로 바꾼다.
pub(crate) fn fit(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_owned();
    }
    let (mut out, mut x) = (String::new(), 1);
    for g in s.graphemes(true) {
        x += cells(g);
        if x > max {
            break;
        }
        out.push_str(g);
    }
    if max > 0 {
        out.push('…');
    }
    out
}

/// [`fit`] 과 같지만 끝을 남긴다(경로).
pub(crate) fn fit_end(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_owned();
    }
    let mut x = 1;
    let mut from = s.len();
    for (i, g) in s.grapheme_indices(true).rev() {
        x += cells(g);
        if x > max {
            break;
        }
        from = i;
    }
    if max == 0 {
        String::new()
    } else {
        format!("…{}", &s[from..])
    }
}

/// `width` 칸에 맞춰 접는다 — 낱말 사이에서 접되 글자를 버리지 않는다. 언제나 한 줄은 돌려준다. `mark` 면 둘째 줄부터 [`FOLDED`] 가 붙는다.
pub(crate) fn wrap(line: &[Span], width: usize, mark: bool) -> Vec<Spans> {
    let all: Vec<(Style, &str, usize)> = line
        .iter()
        .flat_map(|s| s.text.graphemes(true).map(|g| (s.style, g, cells(g))))
        .collect();
    let hang = if mark { cells("↳") + 1 } else { 0 };
    let mut cuts = Vec::new();
    let (mut start, mut x, mut gap) = (0, 0, None);
    for (i, (_, g, w)) in all.iter().enumerate() {
        let limit = |first: bool| {
            if first {
                width
            } else {
                width.saturating_sub(hang)
            }
        };
        while x + w > limit(start == 0) && i > start {
            // 낱말째 내린다. 그 낱말이 한 줄보다 길면 그 자리에서 자른다.
            let cut = gap.take().filter(|c| *c > start).unwrap_or(i);
            cuts.push(start..cut);
            start = cut;
            x = all[start..i].iter().map(|c| c.2).sum();
        }
        x += w;
        if *g == " " {
            gap = Some(i + 1);
        }
    }
    cuts.push(start..all.len());
    let row = |(n, cut): (usize, std::ops::Range<usize>)| {
        let mut out = Spans::new();
        if mark && n > 0 {
            out.push(Span {
                style: dim(),
                text: FOLDED.to_owned(),
            });
        }
        for (style, g, _) in &all[cut] {
            match out.last_mut() {
                Some(s) if s.style == *style => s.text.push_str(g),
                _ => out.push(Span {
                    style: *style,
                    text: (*g).to_owned(),
                }),
            }
        }
        out
    };
    cuts.into_iter().enumerate().map(row).collect()
}

#[cfg(test)]
mod tests {
    use ratatui_core::style::{Color, Style};

    use super::{Span, Spans, fit, fit_end, plain, styled, width, wrap};

    fn text(line: &[Span]) -> String {
        line.iter().map(|s| s.text.as_str()).collect()
    }

    fn folded(s: &str, width: usize, mark: bool) -> Vec<String> {
        let line = [Span {
            style: Style::new(),
            text: s.to_owned(),
        }];
        wrap(&line, width, mark).iter().map(|r| text(r)).collect()
    }

    /// 확인 창이 그대로 둔 이모지를 화면이 다시 풀지 않고, 칸도 한 글자로 센다.
    #[test]
    fn a_joined_picture_stays_one() {
        let family = "👨\u{200d}👩\u{200d}👧";
        let got = styled(&format!("\x1b[32m| {family} | ⚠\u{fe0f} |\x1b[0m"));
        assert_eq!(text(&got[0]), format!("| {family} | ⚠\u{fe0f} |"));
        assert_eq!((width(family), width("⚠\u{fe0f}")), (2, 2));
        assert_eq!(text(&styled("a\u{200d}b")[0]), "a\\u{200d}b");
    }

    #[test]
    fn only_known_colors_are_obeyed_and_the_rest_is_shown() {
        let got = styled("\x1b[33m⚠ 가\x1b[0m 나\n\x1b[31m- 다\n라\x1b[0m");
        let shape = |l: &Spans| -> Vec<(Option<Color>, String)> {
            l.iter().map(|s| (s.style.fg, s.text.clone())).collect()
        };
        assert_eq!(
            shape(&got[0]),
            [(Some(Color::Yellow), "⚠ 가".into()), (None, " 나".into())]
        );
        // 색은 줄을 넘어 이어진다.
        assert_eq!(shape(&got[2]), [(Some(Color::Red), "라".into())]);
        // 반전은 색을 지우지 않고 켜졌다 꺼진다.
        let got = styled("\x1b[31m가\x1b[7m\\t\x1b[27m나\x1b[0m");
        let reversed: Vec<bool> = got[0]
            .iter()
            .map(|s| {
                s.style
                    .add_modifier
                    .contains(ratatui_core::style::Modifier::REVERSED)
            })
            .collect();
        assert_eq!(reversed, [false, true, false]);
        assert!(got[0].iter().all(|s| s.style.fg == Some(Color::Red)));
        for (raw, seen) in [
            ("a\x1b[2Kb", "a\\x1b[2Kb"),
            ("a\x1b[8mb\x1b[0m", "a\\x1b[8mb"),
            ("\x1b]0;제목\x07", "\\x1b]0;제목\\x07"),
            ("\x1b[38;5;1m\r", "\\x1b[38;5;1m\\r"),
            ("\x1b[\x1b[31m가", "\\x1b[가"),
            ("가\u{202e}\u{9b}2J", "가\\u{202e}\\u{9b}2J"),
        ] {
            let got = styled(raw);
            assert_eq!(text(&got[0]), seen, "{raw:?}");
        }
        assert_eq!(plain("a\tb\x1b[2J\n"), "a    b\\x1b[2J\\n");
    }

    #[test]
    fn lines_fold_by_cells_and_lose_nothing() {
        assert_eq!(folded("", 5, false), [""]);
        assert_eq!(folded("가나다", 5, false), ["가나", "다"]);
        assert_eq!(folded("ab cd ef", 5, false), ["ab ", "cd ef"]);
        assert_eq!(folded("abcdefgh", 3, false), ["abc", "def", "gh"]);
        assert_eq!(folded("가 abcdefgh", 4, false), ["가 ", "abcd", "efgh"]);
        // 표가 붙는 만큼 좁아진다.
        assert_eq!(folded("abcdefgh", 5, true), ["abcde", "↳ fgh"]);
        // 한 글자도 못 넣는 폭에서도 끝난다.
        assert_eq!(folded("가나", 1, false), ["가", "나"]);
        assert_eq!(folded("가나", 0, true).len(), 2);
        // 풀어 쓴 한글(자모)과 결합 문자는 한 글자다.
        assert_eq!(
            folded("\u{1112}\u{1161}\u{11ab}e\u{301}", 2, false).len(),
            2
        );
        for w in 0..12 {
            let s = "가나 다라마바사 abc defghijk  x é🙂";
            assert_eq!(folded(s, w, false).concat(), s, "{w}");
        }
    }

    #[test]
    fn long_names_are_cut_by_cells() {
        assert_eq!((width("가a"), width("🙂")), (3, 2));
        assert_eq!(fit("가나다", 6), "가나다");
        assert_eq!(fit("가나다", 5), "가나…");
        assert_eq!(fit("가나다", 4), "가…");
        assert_eq!(fit_end("/가/나다", 5), "…나다");
        assert_eq!(
            (fit("가", 0), fit_end("가", 0)),
            (String::new(), String::new())
        );
    }
}
