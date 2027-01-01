//! 읽거나 찾은 결과의 글에서 센 수 — 화면의 한 줄에 적는다. 세션 파일에는 글만 남으므로, 도는 중에도 다시 열어도 같은 글에서 센다.
//!
//! 틀린 수를 말하지 않는다. 잘렸거나, 가린 값이 몇 줄이었는지 모르면 세지 않는다.

use serde_json::{Map, Value};

use crate::read::Notice;
use crate::redact::REDACTED;
use crate::repeat::without_hint;
use crate::spec::{CODE_NAV, LIMIT, LINE_NUMBERS, LIST, OFFSET, READ, text};
use crate::tools::{EMPTY_FOLDER, NOT_FOUND, PARTLY, RESULT_MAX_BYTES, is_cut, is_skipped};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToldCount {
    /// 읽은 줄.
    Lines(usize),
    /// 찾은 곳 — 줄 하나가 한 곳이다.
    Places(usize),
    /// 폴더의 항목이나 파일.
    Items(usize),
}

/// 성공한 호출의 결과 글에서 센다. 셀 것이 없는 도구이거나 셀 수 없으면 `None`.
pub fn told_count(tool: &str, arguments: &str, told: &str) -> Option<ToldCount> {
    let args: Map<String, Value> = serde_json::from_str(arguments).ok()?;
    let told = without_hint(told);
    if is_cut(told) {
        return None;
    }
    match tool {
        READ => lines(&args, told).map(ToldCount::Lines),
        LIST => rows(told, EMPTY_FOLDER).map(ToldCount::Items),
        CODE_NAV if text(&args, "op") == "grep" => rows(told, NOT_FOUND).map(ToldCount::Places),
        CODE_NAV => rows(told, NOT_FOUND).map(ToldCount::Items),
        _ => None,
    }
}

/// 한 줄에 하나씩 적은 결과. `none` 은 없다는 말의 앞이다 — 뒤의 글이 다른 판이 남긴 세션도 있다.
fn rows(told: &str, none: &str) -> Option<usize> {
    let mut rows = told.split('\n').peekable();
    // 일부만 나왔으면 모두 몇인지 모른다.
    if rows.next_if_eq(&PARTLY).is_some() {
        return None;
    }
    rows.next_if(|l| is_skipped(l));
    let n = rows.clone().count();
    let empty = rows.next_if(|l| l.starts_with(none)).is_some() && n == 1;
    Some(if empty { 0 } else { n })
}

fn lines(args: &Map<String, Value>, told: &str) -> Option<usize> {
    // 여러 줄의 값도 한 낱말로 가려진다.
    if told.contains(REDACTED) {
        return None;
    }
    let all = told.split_inclusive('\n').count();
    let from = args.get(OFFSET).and_then(Value::as_u64).unwrap_or(1);
    match Notice::of(told) {
        None => Some(all),
        Some(Notice::Half) => None,
        // 안내는 읽은 줄이 아니다. 부른 범위나 줄 수와 맞지 않으면 파일에 적힌 글이다.
        Some(Notice::Range(first, end)) => {
            let read = all.saturating_sub(1);
            let next = first.checked_add(read).zip(end.checked_add(1));
            let ours = u64::try_from(first) == Ok(from) && next.is_some_and(|(a, b)| a == b);
            if !ours {
                return Some(all);
            }
            // 줄 수까지 맞는 글이 파일에 적혀 있을 수도 있다. 자를 까닭이 있었을 때만 안내로 본다 — 줄 번호를 붙인 줄은 `…` 로 시작하지 않는다.
            let limit = args.get(LIMIT).and_then(Value::as_u64);
            let cut = args.get(LINE_NUMBERS) == Some(&Value::Bool(true))
                || limit.is_some_and(|n| u64::try_from(read) == Ok(n))
                || told.len() > RESULT_MAX_BYTES / 2;
            cut.then_some(read)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::ToldCount::{Items, Lines, Places};
    use super::*;
    use crate::read::window;
    use crate::tools::{RESULT_MAX_BYTES, ToolResult};

    fn of_read(content: &str, args: Value) -> Option<ToldCount> {
        let told = window(content, args.as_object()?).ok()?;
        told_count(READ, &args.to_string(), &told)
    }

    #[test]
    fn what_was_read_is_counted_in_lines() {
        for (content, args, want) in [
            ("a\nb\nc\n", json!({}), Some(3)),
            ("a\r\nb\r\nc", json!({}), Some(3)),
            ("", json!({}), Some(0)),
            ("\n", json!({}), Some(1)),
            ("a\nb\nc\n", json!({"line_numbers": true}), Some(3)),
            // 안내는 세지 않는다.
            ("a\nb\nc\nd\n", json!({"offset": 2, "limit": 2}), Some(2)),
            ("a\nb\nc\nd\n", json!({"limit": 1}), Some(1)),
            ("a\nb\nc\nd\n", json!({"offset": 3}), Some(2)),
            // 가린 값이 몇 줄이었는지는 모른다.
            ("a\n[REDACTED]\n", json!({}), None),
        ] {
            assert_eq!(
                of_read(content, args.clone()),
                want.map(Lines),
                "{content:?} {args}"
            );
        }
    }

    #[test]
    fn a_long_file_is_counted_only_as_far_as_it_was_read() {
        let long = "가나다라\n".repeat(RESULT_MAX_BYTES / 8);
        let Some(Lines(n)) = of_read(&long, json!({})) else {
            panic!("세지 못했다");
        };
        let told = window(&long, &Map::new()).unwrap_or_default();
        assert_eq!(n, told.matches("가나다라").count());
        assert!(n < RESULT_MAX_BYTES / 8);
        // 한 줄이 넘쳐 반쪽만 받은 것은 세지 않는다.
        let wide = "x".repeat(RESULT_MAX_BYTES * 2);
        assert_eq!(of_read(&wide, json!({})), None);
    }

    /// 파일 안에 안내와 같은 글이 있어도 속지 않는다.
    #[test]
    fn a_file_that_looks_like_the_notice_is_not_miscounted() {
        let odd = "a\n…(전체 9줄 중 1–7줄 — 이어서 읽으려면 offset=8)";
        assert_eq!(of_read(odd, json!({})), Some(Lines(2)));
        let inside = format!("{odd}\nb\n");
        assert_eq!(of_read(&inside, json!({})), Some(Lines(3)));
        // 줄 수까지 맞으면 글만으로는 가릴 수 없다. 틀린 수 대신 세지 않는다.
        let same = "a\nb\n…(전체 9줄 중 1–2줄 — 이어서 읽으려면 offset=3)";
        for args in [
            json!({}),
            json!({"limit": 5}),
            json!({"line_numbers": false}),
        ] {
            assert_eq!(of_read(same, args.clone()), None, "{args}");
        }
        assert_eq!(of_read(same, json!({"line_numbers": true})), Some(Lines(3)));
        assert_eq!(of_read(same, json!({"limit": 2})), Some(Lines(2)));
        // 다음 줄이 아주 길어 일찍 잘린 것도 같은 꼴이다.
        let wide = format!("a\nb\n{}\nc\n", "x".repeat(RESULT_MAX_BYTES));
        assert_eq!(of_read(&wide, json!({})), None);
        assert_eq!(
            of_read(&wide, json!({"line_numbers": true})),
            Some(Lines(2))
        );
    }

    #[test]
    fn what_was_found_and_listed_is_counted() {
        let grep = r#"{"op":"grep","pattern":"x"}"#;
        let files = r#"{"op":"files"}"#;
        for (tool, args, told, want) in [
            (CODE_NAV, grep, "a:1:x\nb:2:x", Some(Places(2))),
            (CODE_NAV, grep, "(결과 없음)", Some(Places(0))),
            (
                CODE_NAV,
                grep,
                "(자격증명 항목 2개 건너뜀)\na:1:x",
                Some(Places(1)),
            ),
            (
                CODE_NAV,
                grep,
                "(자격증명 항목 2개 건너뜀)\n(결과 없음)",
                Some(Places(0)),
            ),
            (CODE_NAV, grep, "(상한에 걸려 일부만 나옴)\na:1:x", None),
            (CODE_NAV, files, "a (3줄)\nb (4줄)", Some(Items(2))),
            (LIST, "{}", "a\nb/\nc", Some(Items(3))),
            (LIST, "{}", "(빈 폴더)", Some(Items(0))),
            (LIST, "{}", "(빈 폴더) 다음에 할 것", Some(Items(0))),
            (LIST, "{}", "a\nb\n\n(되풀이) 앞에서 본 것", Some(Items(2))),
            (LIST, "{}", "(자격증명 항목 1개 건너뜀)\na", Some(Items(1))),
            (LIST, "[]", "a", None),
            ("exec", "{}", "종료 코드: 0", None),
            ("s__list", "{}", "a\nb", None),
        ] {
            assert_eq!(told_count(tool, args, told), want, "{tool} {told}");
        }
        let long = ToolResult::done("a\n".repeat(RESULT_MAX_BYTES)).text;
        assert_eq!(told_count(LIST, "{}", &long), None);
    }
}
