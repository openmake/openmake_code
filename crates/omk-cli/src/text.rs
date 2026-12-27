//! 출력 모양을 정하는 JS 연산 — 길이·자르기는 UTF-16 단위, 공백은 JS `\s`, 반올림은 `Math.round`, 시각은 이 PC 의 시간대.

use omk_bridge_conn::js_string::is_js_whitespace;
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

/// `s.length`.
pub(crate) fn len16(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `s.slice(0, n)` 를 출력한 글 — 대리 쌍 한가운데서 잘리면 Node 처럼 U+FFFD 가 남는다.
pub(crate) fn head16(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

/// `s.replace(/\s+/g, ' ')`.
pub(crate) fn one_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_space = false;
    for c in s.chars() {
        let space = is_js_whitespace(c);
        if !space {
            out.push(c);
        } else if !in_space {
            out.push(' ');
        }
        in_space = space;
    }
    out
}

/// 풀어 쓴 한글(NFD)을 완성형으로 모은다. 다른 글자는 그대로다.
pub(crate) fn compose(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last = None;
    for c in s.chars() {
        let whole = last.and_then(|l| join_jamo(l, c));
        if whole.is_some() {
            out.pop();
        }
        let c = whole.unwrap_or(c);
        out.push(c);
        last = Some(c);
    }
    out
}

/// 첫소리에 가운뎃소리를, 받침 없는 글자에 받침을 붙인다.
fn join_jamo(a: char, b: char) -> Option<char> {
    let (a, b) = (u32::from(a), u32::from(b));
    char::from_u32(match (a, b) {
        (0x1100..=0x1112, 0x1161..=0x1175) => 0xAC00 + ((a - 0x1100) * 21 + b - 0x1161) * 28,
        (0xAC00..=0xD7A3, 0x11A8..=0x11C2) if (a - 0xAC00) % 28 == 0 => a + b - 0x11A7,
        _ => return None,
    })
}

/// `s.padEnd(n)`.
pub(crate) fn pad_end(s: &str, n: usize) -> String {
    format!("{s}{}", " ".repeat(n.saturating_sub(len16(s))))
}

/// `s.padStart(n)`.
pub(crate) fn pad_start(s: &str, n: usize) -> String {
    format!("{}{s}", " ".repeat(n.saturating_sub(len16(s))))
}

/// `Math.round(progress ?? 0)`.
pub(crate) fn percent(progress: Option<f64>) -> String {
    // -0 이 `-0` 으로 찍히지 않게 0 을 더한다.
    format!("{}", (progress.unwrap_or(0.0) + 0.5).floor() + 0.0)
}

/// 작업 시각 `월/일 시:분`(이 PC 의 시간대). 없거나 읽지 못하면 `-`.
pub(crate) fn when(iso: Option<&str>) -> String {
    let Some(t) = iso.and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok()) else {
        return "-".to_owned();
    };
    let t = t.to_offset(UtcOffset::local_offset_at(t).unwrap_or(UtcOffset::UTC));
    format!(
        "{}/{} {:02}:{:02}",
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute()
    )
}

#[cfg(test)]
mod tests {
    use super::{compose, head16, len16, one_line, pad_end, pad_start, percent, when};

    #[test]
    fn lengths_are_utf16_units() {
        assert_eq!(len16("가😀"), 3);
        assert_eq!(head16("가😀나", 3), "가😀");
        // Node: '가😀'.slice(0, 2) 를 찍으면 짝 없는 반쪽이 U+FFFD 로 나온다.
        assert_eq!(head16("가😀", 2), "가\u{FFFD}");
        assert_eq!(pad_end("가😀", 5), "가😀  ");
        assert_eq!(pad_start("7", 3), "  7");
        assert_eq!(pad_start("1000", 3), "1000");
    }

    #[test]
    fn whitespace_runs_collapse_like_js() {
        assert_eq!(
            one_line(" a\r\n\tb\u{00A0}\u{3000}c \u{0085}"),
            " a b c \u{0085}"
        );
    }

    #[test]
    fn decomposed_hangul_is_composed() {
        let apart = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af} \u{1100}\u{1161}";
        assert_eq!(compose(apart), "한글 가");
        // 완성형과 섞인 것, 이미 받침이 있는 것, 짝이 없는 것.
        assert_eq!(compose("하\u{11ab}"), "한");
        assert_eq!(compose("한\u{11ab}\u{1161}x"), "한\u{11ab}\u{1161}x");
        assert_eq!(compose("e\u{301} ㅎㅏㄴ"), "e\u{301} ㅎㅏㄴ");
    }

    #[test]
    fn rounding_is_half_up() {
        for (v, want) in [
            (None, "0"),
            (Some(0.4), "0"),
            (Some(0.5), "1"),
            (Some(2.5), "3"),
            (Some(-0.2), "0"),
            (Some(99.5), "100"),
        ] {
            assert_eq!(percent(v), want, "{v:?}");
        }
    }

    #[test]
    fn unreadable_times() {
        assert_eq!(when(None), "-");
        assert_eq!(when(Some("")), "-");
        assert_eq!(when(Some("어제")), "-");
    }
}
