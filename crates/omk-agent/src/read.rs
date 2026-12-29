//! `read` 결과의 줄 범위 — 크기 상한에 걸려도 줄 경계에서 자르고 다음에 읽을 자리를 알린다.

use serde_json::{Map, Value};

use crate::spec::{LIMIT, LINE_NUMBERS, OFFSET};
use crate::tools::RESULT_MAX_BYTES;

/// 끝의 안내가 쓸 자리(bytes).
const NOTICE_MAX: usize = 512;

/// 1 이상의 정수 인자.
fn count(args: &Map<String, Value>, name: &str) -> Result<Option<usize>, String> {
    let Some(v) = args.get(name) else {
        return Ok(None);
    };
    v.as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0)
        .map(Some)
        .ok_or_else(|| format!("{name} 은 1 이상의 정수여야 합니다"))
}

/// 결과의 끝에 붙은 안내.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Notice {
    /// 읽은 첫 줄과 끝 줄.
    Range(usize, usize),
    /// 줄 하나가 넘쳐 앞부분만 보냈다.
    Half,
}

impl Notice {
    /// 꼴만 본다 — 파일에 적힌 같은 글일 수도 있다.
    pub(crate) fn of(told: &str) -> Option<Notice> {
        let last = told.rsplit('\n').next().unwrap_or_default();
        let said = last.strip_prefix("…(")?.strip_suffix(')')?;
        if let Some((n, _)) = said.split_once("번째 줄이 길어 ") {
            return n.parse::<usize>().ok().map(|_| Notice::Half);
        }
        let (_, said) = said.strip_prefix("전체 ")?.split_once("줄 중 ")?;
        let (range, _) = said.split_once("줄 — 이어서 읽으려면 ")?;
        let (first, end) = range.split_once('–')?;
        Some(Notice::Range(first.parse().ok()?, end.parse().ok()?))
    }
}

pub(crate) fn window(content: &str, args: &Map<String, Value>) -> Result<String, String> {
    let (offset, limit) = (count(args, OFFSET)?, count(args, LIMIT)?);
    let numbered = args.get(LINE_NUMBERS) == Some(&Value::Bool(true));
    if offset.is_none() && limit.is_none() && !numbered && content.len() <= RESULT_MAX_BYTES {
        return Ok(content.to_owned());
    }
    let total = content.split_inclusive('\n').count();
    let first = offset.unwrap_or(1);
    if first > total.max(1) {
        return Err(format!("파일은 {total}줄까지입니다"));
    }
    let room = RESULT_MAX_BYTES - NOTICE_MAX;
    let mut out = String::new();
    let mut last = first - 1;
    let lines = content.split_inclusive('\n').skip(first - 1);
    for line in lines.take(limit.unwrap_or(usize::MAX)) {
        let label = if numbered {
            format!("{}\t", last + 1)
        } else {
            String::new()
        };
        if out.len() + label.len() + line.len() > room {
            break;
        }
        out.push_str(&label);
        out.push_str(line);
        last += 1;
    }
    if last < first && total > 0 {
        // 한 줄이 상한보다 길다 — 줄로는 더 나눌 수 없다.
        let line = content
            .split_inclusive('\n')
            .nth(first - 1)
            .unwrap_or_default();
        let next = if first < total {
            format!(", 다음 줄은 offset={}", first + 1)
        } else {
            String::new()
        };
        return Ok(format!(
            "{}\n…({first}번째 줄이 길어 {} bytes 중 앞부분만 보냄 — 나머지는 code_nav 의 grep 으로 찾을 것{next})",
            &line[..line.floor_char_boundary(room)],
            line.len()
        ));
    }
    if last < total {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!(
            "…(전체 {total}줄 중 {first}–{last}줄 — 이어서 읽으려면 offset={})",
            last + 1
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use serde_json::json;

    use super::window;
    use crate::tools::RESULT_MAX_BYTES;

    fn read(content: &str, args: serde_json::Value) -> Result<String, String> {
        window(content, args.as_object().unwrap())
    }

    #[test]
    fn a_range_of_lines_says_where_to_go_on() {
        let f = "가\r\n나\n다";
        assert_eq!(read(f, json!({})).unwrap(), f);
        assert_eq!(
            read(f, json!({"offset": 2, "limit": 1})).unwrap(),
            "나\n…(전체 3줄 중 2–2줄 — 이어서 읽으려면 offset=3)"
        );
        // 끝까지 읽었으면 안내하지 않는다.
        assert_eq!(read(f, json!({"offset": 3})).unwrap(), "다");
        assert_eq!(
            read(f, json!({"line_numbers": true})).unwrap(),
            "1\t가\r\n2\t나\n3\t다"
        );
        assert_eq!(read("", json!({"offset": 1})).unwrap(), "");
        assert!(read(f, json!({"offset": 4})).unwrap_err().contains("3줄"));
        for bad in [
            json!({"offset": 0}),
            json!({"limit": 0}),
            json!({"limit": 1.5}),
            json!({"offset": -1}),
        ] {
            assert!(read(f, bad.clone()).is_err(), "{bad}");
        }
    }

    /// 안내한 자리로 이어 읽으면 빠지거나 겹치는 줄이 없다.
    #[test]
    fn parts_join_back_into_the_file() {
        let file: String = (0..9000).map(|i| format!("줄 {i} 내용\n")).collect();
        let (mut all, mut offset, mut parts) = (String::new(), 1, 0);
        loop {
            let got = read(&file, json!({"offset": offset})).unwrap();
            assert!(got.len() <= RESULT_MAX_BYTES);
            parts += 1;
            let Some((body, note)) = got.split_once("…(전체") else {
                all.push_str(&got);
                break;
            };
            all.push_str(body);
            let next = note.split("offset=").nth(1).unwrap();
            offset = next.trim_end_matches(')').parse().unwrap();
        }
        assert!(parts > 1);
        assert_eq!(all, file);
    }

    #[test]
    fn a_line_longer_than_the_limit_is_cut_inside() {
        let f = format!("{}\n끝\n", "가".repeat(100_000));
        let got = read(&f, json!({})).unwrap();
        assert!(got.len() <= RESULT_MAX_BYTES);
        assert!(got.contains("300001 bytes") && got.ends_with("offset=2)"));
        assert_eq!(read(&f, json!({"offset": 2})).unwrap(), "끝\n");
    }
}
