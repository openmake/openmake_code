//! 글에서 값을 찾는다 — 표의 칸에서는 `|` 를 `\|` 로 적으므로, 그렇게 적힌 것도 같은 값으로 본다.

use std::ops::Range;

/// `value` 가 처음 나오는 자리. 값의 `|` 는 글에 `\|` 로 적혀 있어도 맞는다.
pub fn find(text: &str, value: &str) -> Option<Range<usize>> {
    let Some((head, _)) = value.split_once('|') else {
        return text.find(value).map(|at| at..at + value.len());
    };
    // 첫 조각이 비면(`|` 로 시작하는 값) `|` 가 있는 곳을 본다.
    let first = if head.is_empty() { "|" } else { head };
    let mut from = 0;
    loop {
        let at = from + text.get(from..)?.find(first)?;
        if let Some(n) = matched(text.get(at..)?, value) {
            return Some(at..at + n);
        }
        from = at + text.get(at..)?.chars().next()?.len_utf8();
    }
}

/// `text` 가 `value` 로 시작하면 그 길이.
fn matched(text: &str, value: &str) -> Option<usize> {
    let mut parts = value.split('|');
    let mut rest = text.strip_prefix(parts.next()?)?;
    for part in parts {
        rest = rest
            .strip_prefix("\\|")
            .or_else(|| rest.strip_prefix('|'))?;
        rest = rest.strip_prefix(part)?;
    }
    Some(text.len() - rest.len())
}

/// `value` 를 모두 `with` 로 바꾼다. 바꿔 넣은 글 안은 다시 보지 않는다.
pub fn replace(text: &str, value: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = find(rest, value).filter(|at| !at.is_empty()) {
        out.push_str(&rest[..at.start]);
        out.push_str(with);
        rest = &rest[at.end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::{find, replace};

    #[test]
    fn a_table_cell_reads_like_any_other_text() {
        for (text, value) in [
            ("x a|b y", "a|b"),
            ("x a\\|b y", "a|b"),
            ("x |a|\\|b y", "|a||b"),
            ("x a\\|b|c y", "a|b|c"),
            // 값에 `\` 가 들어 있어도 적힌 그대로와 칸의 것이 모두 맞는다.
            ("x a\\|b y", "a\\|b"),
            ("x a\\\\|b y", "a\\|b"),
            ("x 가|나 y", "가|나"),
        ] {
            assert_eq!(replace(text, value, "#"), "x # y", "{text} {value}");
        }
    }

    #[test]
    fn other_text_stays_as_it_is() {
        for text in ["", "a b", "a\\b", "a\\ |b", "a||b", "a|", "가a\\|"] {
            assert_eq!(replace(text, "a|b", "#"), text);
        }
        // `|` 가 없는 값은 글자 그대로만 찾는다.
        assert_eq!(replace("a\\|b ab", "ab", "#"), "a\\|b #");
        assert_eq!(replace("글", "", "#"), "글");
    }

    #[test]
    fn a_false_start_does_not_hide_the_next_one() {
        assert_eq!(find("aaa\\|b", "aa|b"), Some(1..6));
        assert_eq!(find("가가가|나", "가가|나"), Some(3..13));
        assert_eq!(replace("a|a|b a\\|b", "a|b", "|"), "a|| |");
    }
}
