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

/// 작업 id 의 짧은 표시 — 12자를 넘으면 앞 8자.
pub(crate) fn short_id(id: &str) -> String {
    if len16(id) > 12 {
        format!("{}…", head16(id, 8))
    } else {
        id.to_owned()
    }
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
    use super::{head16, len16, one_line, pad_end, pad_start, percent, short_id, when};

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
    fn short_ids_and_unreadable_times() {
        assert_eq!(short_id("task-1234567"), "task-1234567");
        assert_eq!(short_id("task-12345678"), "task-123…");
        assert_eq!(when(None), "-");
        assert_eq!(when(Some("")), "-");
        assert_eq!(when(Some("어제")), "-");
    }
}
