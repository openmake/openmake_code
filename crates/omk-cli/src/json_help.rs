//! 사람이 손으로 고친 JSON 설정을 읽는다 — 틀리면 어디를 어떻게 고칠지 말한다. 파일의 글은 오류에 적지 않는다(키가 있을 수 있다).

use std::collections::HashSet;

use serde_json::Value;

pub(crate) fn read(text: &str) -> Result<Value, String> {
    // 메모장이 앞에 붙인다.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err("빈 파일입니다 — {} 를 적거나 파일을 지우세요".to_owned());
    }
    let v = serde_json::from_str(text).map_err(|e| {
        let fix = fix(text, &e).map(|f| format!(" — {f}")).unwrap_or_default();
        format!("JSON 이 아닙니다({}행 {}열){fix}", e.line(), e.column())
    })?;
    match twice(text) {
        None => Ok(v),
        Some(line) => Err(format!(
            "같은 이름이 한 자리에 두 번 있습니다({line}행) — 하나를 지우거나 이름을 바꾸세요"
        )),
    }
}

fn fix(text: &str, e: &serde_json::Error) -> Option<&'static str> {
    let line = text
        .split('\n')
        .nth(e.line().saturating_sub(1))
        .unwrap_or("");
    let mut at = e.column().saturating_sub(1).min(line.len());
    while !line.is_char_boundary(at) {
        at -= 1;
    }
    let told = e.to_string();
    match line[at..].chars().next() {
        _ if e.is_eof() => Some("닫는 괄호나 따옴표가 빠졌습니다"),
        _ if told.starts_with("trailing comma") => Some("마지막 항목 뒤의 쉼표를 지우세요"),
        Some('/' | '#') => Some("주석은 쓸 수 없습니다. 지우세요"),
        Some('\'') => Some("작은따옴표 대신 큰따옴표(\")를 쓰세요"),
        Some('“' | '”' | '‘' | '’') => Some("둥근 따옴표 대신 곧은 큰따옴표(\")를 쓰세요"),
        _ if told.starts_with("expected `,` or") => Some("앞 항목 뒤에 쉼표가 빠졌습니다"),
        _ if told.starts_with("key must be a string") => Some("이름은 큰따옴표(\")로 묶으세요"),
        _ if told.starts_with("trailing characters") => {
            Some("맨 바깥의 {} 뒤에 다른 것이 있습니다")
        }
        _ => None,
    }
}

/// 한 객체 안에 같은 이름이 둘인 곳의 줄 — serde_json 은 뒤의 것만 말없이 남긴다. `text` 는 이미 맞는 JSON 이다.
fn twice(text: &str) -> Option<usize> {
    let mut names: Vec<HashSet<String>> = Vec::new();
    let mut at = 0;
    while let Some(c) = text.as_bytes().get(at) {
        let start = at;
        at += 1;
        match c {
            b'{' => names.push(HashSet::new()),
            b'}' => drop(names.pop()),
            b'"' => {
                while text.as_bytes().get(at).is_some_and(|c| *c != b'"') {
                    at += if text.as_bytes()[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
                let name = serde_json::from_str(text.get(start..at)?).ok()?;
                let is_name = text[at..].trim_start().starts_with(':');
                if is_name && !names.last_mut()?.insert(name) {
                    return Some(text[..start].matches('\n').count() + 1);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::read;

    /// 처음 쓰는 사람이 하기 쉬운 실수마다 고칠 곳과 고치는 법을 안다.
    #[test]
    fn a_mistake_says_how_to_fix_it() {
        for (text, told) in [
            ("", "빈 파일"),
            (" \n", "빈 파일"),
            ("{\"a\":1,}", "(1행 8열) — 마지막 항목 뒤의 쉼표"),
            ("[1,]", "마지막 항목 뒤의 쉼표"),
            ("// 글\n{}", "(1행 1열) — 주석"),
            ("{\n  # 글\n  \"a\": 1}", "(2행 3열) — 주석"),
            ("{\"a\": 1, /* 글 */ \"b\": 2}", "주석"),
            ("{'a':1}", "작은따옴표"),
            ("{\"a\":'b'}", "작은따옴표"),
            ("{“a”:1}", "둥근 따옴표"),
            ("{\"a\": “b”}", "둥근 따옴표"),
            ("{\"가\": ‘나’}", "둥근 따옴표"),
            ("{\"a\":1", "빠졌습니다"),
            ("{\"a\":\"b}", "빠졌습니다"),
            ("{\"a\":1\n\"b\":2}", "(2행 1열) — 앞 항목 뒤에 쉼표"),
            ("{a:1}", "이름은 큰따옴표"),
            ("{}{}", "뒤에 다른 것"),
            ("{\"a\":1,\n\"a\":2}", "두 번 있습니다(2행)"),
            ("{\"b\":[{\"a\":1,\"\\u0061\":2}]}", "두 번 있습니다(1행)"),
            ("{\"a\": tru}", "JSON 이 아닙니다(1행"),
        ] {
            let e = read(text).unwrap_err();
            assert!(e.contains(told), "{text:?} → {e}");
        }
        // 파일의 글은 적지 않는다.
        assert!(!read("{\"k\": sk-secret}").unwrap_err().contains("secret"));
    }

    #[test]
    fn a_right_file_is_read_as_it_is() {
        for text in [
            "\u{feff}{\"a\":{\"a\":1},\"b\":[{\"a\":1},{\"a\":2}]}",
            r#"{"a":"a\":\"","b":"a","\\":1,"c":"a"}"#,
            r#"{"a":"{\"a\":1,\"a\":2}"}"#,
        ] {
            let want: serde_json::Value =
                serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap();
            assert_eq!(read(text), Ok(want), "{text}");
        }
    }
}
