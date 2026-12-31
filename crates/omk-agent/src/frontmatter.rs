//! 프론트매터 — 글 맨 앞 `---` 사이의 `키: 값`만 읽는다. 추측하지 않는다: 읽지 못한 키는 건너뛰고 이름만 알린다.

use std::collections::BTreeMap;

pub const FRONTMATTER_MAX: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frontmatter {
    pub fields: BTreeMap<String, String>,
    pub body: String,
    /// `---` 사이의 줄마다 적으려 한 키([`meant_key`]) — [`Frontmatter::unread`] 가 본다.
    meant: Vec<String>,
}

impl Frontmatter {
    /// `key` 를 적으려 한 줄이 있는데 읽지 못했는가 — 대문자(`Agent: plan`), 앞의 빈칸, 전각 쌍점, 따옴표(`"agent": plan`), 모르는 꼴의 값.
    /// 없는 것으로 보면 뜻이 달라지는 키에 쓴다.
    pub fn unread(&self, key: &str) -> bool {
        !self.fields.contains_key(key) && self.meant.iter().any(|k| k == key)
    }
}

/// 줄에 적으려 한 키 — 소문자로, 글자·숫자와 `-` 만 남긴다(`_` 는 `-` 로 본다). 주석이면 없다.
fn meant_key(line: &str) -> Option<String> {
    let line = line.trim();
    let (key, _) = line.split_once([':', '：'])?;
    let key = key.replace('_', "-").to_lowercase();
    let kept = key.chars().filter(|c| c.is_alphanumeric() || *c == '-');
    (!line.starts_with('#')).then(|| kept.collect())
}

/// 빈 줄 뒤의 `---` 는 가로줄일 수 있다 — 그 뒤의 첫 글이 `키: 값` 꼴일 때만 머리말이다.
fn starts_with_a_key(rest: &str) -> bool {
    let line = rest
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'));
    let parts = line.and_then(|l| l.split_once([':', '：']));
    parts.is_some_and(|(key, value)| {
        let named =
            meant_key(line.unwrap_or_default()).is_some_and(|k| !k.is_empty() && k.is_ascii());
        named && !key.trim().contains(char::is_whitespace) && !value.starts_with("//")
    })
}

/// 프론트매터를 읽지 못한 까닭.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unparsed {
    NotClosed,
    TooBig,
}

impl std::fmt::Display for Unparsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Unparsed::NotClosed => "프론트매터가 닫히지 않았습니다",
            Unparsed::TooBig => "프론트매터가 너무 큽니다",
        })
    }
}

/// 첫 줄이(빈 줄은 건너뛴다) `---`면 다음 `---`까지를 `키: 값`으로 읽는다. 없으면 fields가 비고 body가 전문이다.
/// 둘째는 읽지 못해 건너뛴 키의 이름(값은 없다).
pub fn split_frontmatter(text: &str) -> Result<(Frontmatter, Vec<String>), Unparsed> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut start = text;
    while let Some(("", rest)) = first_line(start).filter(|_| !start.is_empty()) {
        start = rest;
    }
    let Some(rest) = first_line(start)
        .filter(|(line, _)| *line == "---")
        .filter(|(_, rest)| start.len() == text.len() || starts_with_a_key(rest))
        .map(|(_, r)| r)
    else {
        return Ok((
            Frontmatter {
                fields: BTreeMap::new(),
                body: text.to_owned(),
                meant: Vec::new(),
            },
            Vec::new(),
        ));
    };
    let mut head_end = None;
    let mut body = "";
    let mut at = 0;
    for chunk in rest.split_inclusive('\n') {
        let line = chunk.trim_end_matches(['\n', '\r']);
        if line.trim_end() == "---" {
            head_end = Some(at);
            body = &rest[at + chunk.len()..];
            break;
        }
        at += chunk.len();
    }
    let Some(head_end) = head_end else {
        return Err(Unparsed::NotClosed);
    };
    let head = &rest[..head_end];
    if head.len() > FRONTMATTER_MAX {
        return Err(Unparsed::TooBig);
    }
    let lines: Vec<&str> = head.lines().collect();
    let mut fields = BTreeMap::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut meant = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        meant.extend(meant_key(line));
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with([' ', '\t']) {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || key.contains(char::is_whitespace) {
            continue;
        }
        let value = value.trim();
        // 값 자리의 `# …` 는 주석이다 — 값은 뒤에 온다.
        let value = without_comment(value);
        let read = match value {
            // 끝의 줄바꿈은 어차피 남기지 않아 `-` 가 붙은 것도 같은 뜻이다.
            ">" | "|" | ">-" | "|-" => {
                let (block, next) = block_lines(&lines, i);
                i = next;
                Some(if value.starts_with('>') {
                    let filled: Vec<String> = block.into_iter().filter(|l| !l.is_empty()).collect();
                    filled.join(" ")
                } else {
                    block.join("\n")
                })
            }
            // 끝의 줄바꿈까지 뜻이 있는 꼴은 읽지 않고 건너뛴다.
            ">+" | "|+" => None,
            // 들여 쓰지 않은 목록도 이 키의 값이다.
            "" if list_item(&lines, i) => None,
            "" => Some(String::new()),
            _ if value.starts_with('[') || value.starts_with('{') => None,
            _ if value.starts_with('\'') => single_quoted(value),
            _ if value.starts_with('"') => double_quoted(value),
            _ => Some(value.to_owned()),
        };
        // 들여 쓴 줄이 남아 있으면 이 키의 값이 이어지는 것이다 — 한 줄만 읽으면 뜻이 달라진다.
        let (rest, next) = block_lines(&lines, i);
        meant.extend(lines[i..next].iter().filter_map(|l| meant_key(l)));
        i = next;
        let read = read.filter(|_| rest.is_empty());
        // 같은 키가 두 번이면 뒤의 것 — 뒤의 것을 읽지 못했으면 앞의 값도 쓰지 않는다.
        match read {
            Some(v) => {
                skipped.retain(|k| k != key);
                fields.insert(key.to_owned(), v);
            }
            None => {
                fields.remove(key);
                if !skipped.iter().any(|k| k == key) {
                    skipped.push(key.to_owned());
                }
            }
        }
    }
    Ok((
        Frontmatter {
            fields,
            body: body.to_owned(),
            meant,
        },
        skipped,
    ))
}

fn first_line(text: &str) -> Option<(&str, &str)> {
    let (line, rest) = match text.split_once('\n') {
        Some((line, rest)) => (line, rest),
        None => (text, ""),
    };
    Some((line.trim_end_matches('\r').trim_end(), rest))
}

/// `i` 뒤의 첫 글이 들여 쓰지 않은 목록(`- a`)인가.
fn list_item(lines: &[&str], i: usize) -> bool {
    lines[i..]
        .iter()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| *l == "-" || l.starts_with("- "))
}

/// 다음의 들여 쓴 줄들 — 공통 들여쓰기를 뗀다. 사이의 빈 줄은 빈 글로 남기고 끝의 빈 줄은 뺀다. (줄들, 다음 자리)
fn block_lines(lines: &[&str], start: usize) -> (Vec<String>, usize) {
    let mut end = start;
    for (i, line) in lines.iter().enumerate().skip(start) {
        if blank(line) {
            continue;
        }
        if !line.starts_with([' ', '\t']) {
            break;
        }
        end = i + 1;
    }
    let raw: Vec<&str> = lines[start..end]
        .iter()
        .copied()
        .skip_while(|l| blank(l))
        .collect();
    // 들여쓰기는 빈칸과 탭뿐이다 — 다른 공백은 글이다.
    let indent = raw
        .iter()
        .filter(|l| !blank(l))
        .map(|l| l.len() - l.trim_start_matches([' ', '\t']).len())
        .min()
        .unwrap_or(0);
    (
        raw.iter()
            .map(|l| l.get(indent..).unwrap_or("").trim_end().to_owned())
            .collect(),
        end,
    )
}

fn blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// 따옴표 없는 값의 끝에 붙은 ` # …` 는 값이 아니다.
fn without_comment(value: &str) -> &str {
    if value.starts_with(['\'', '"']) {
        return value;
    }
    let mut marks = value.match_indices('#').map(|(i, _)| i);
    let at = marks.find(|i| *i == 0 || value[..*i].ends_with([' ', '\t']));
    at.map_or(value, |i| value[..i].trim_end())
}

fn single_quoted(value: &str) -> Option<String> {
    let inner = value.strip_prefix('\'')?.strip_suffix('\'')?;
    // 닫는 따옴표가 중간에 있으면 읽지 않는다(`''`는 따옴표 하나다).
    let mut out = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.next() != Some('\'') {
                return None;
            }
            out.push('\'');
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn double_quoted(value: &str) -> Option<String> {
    let inner = value.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return None,
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                't' => out.push('\t'),
                _ => return None,
            },
            c => out.push(c),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn split(text: &str) -> (Frontmatter, Vec<String>) {
        split_frontmatter(text).unwrap()
    }

    #[test]
    fn each_shape_is_read() {
        let (f, skipped) = split(
            "---\ndescription: 바뀐 곳을 검토한다\nname: 'a: b'\nquoted: \"a\\nb\"\nfolded: >\n  첫 줄\n  둘째 줄\nliteral: |\n  첫 줄\n  둘째 줄\n# 주석\ndisable-model-invocation: true\ntools:\n  - read\nnested:\n  inner: x\n---\n본문\n---\n끝\n",
        );
        assert_eq!(f.fields["description"], "바뀐 곳을 검토한다");
        assert_eq!(f.fields["name"], "a: b");
        assert_eq!(f.fields["quoted"], "a\nb");
        assert_eq!(f.fields["folded"], "첫 줄 둘째 줄");
        assert_eq!(f.fields["literal"], "첫 줄\n둘째 줄");
        assert_eq!(f.fields["disable-model-invocation"], "true");
        assert_eq!(skipped, ["tools", "nested"]);
        assert_eq!(f.body, "본문\n---\n끝\n");
    }

    #[test]
    fn quotes_and_duplicates() {
        let (f, _) = split("---\na: 'it''s'\na: 뒤의 것\nb: \"x\\ty\\\\z\\\"w\"\n---\n");
        assert_eq!(f.fields["a"], "뒤의 것");
        assert_eq!(f.fields["b"], "x\ty\\z\"w");
        let (_, skipped) = split("---\na: \"\\q\"\nb: '열린\n---\n");
        assert_eq!(skipped, ["a", "b"]);
    }

    #[test]
    fn block_variants_and_continuations_are_skipped() {
        let (f, skipped) = split(
            "---\na: >+\n  여러 줄\nb: 보통 값\n  이어짐\nc: 값\nd: >-\n  첫\n  둘\ne: |-\n  첫\n  둘\n---\n",
        );
        assert!(!f.fields.contains_key("a") && !f.fields.contains_key("b"));
        assert_eq!(f.fields["c"], "값");
        assert_eq!((&*f.fields["d"], &*f.fields["e"]), ("첫 둘", "첫\n둘"));
        assert_eq!(skipped, ["a", "b"]);
    }

    /// 목록은 들여 쓰지 않아도 목록이다. 앞의 값이 남으면 뒤에 적은 것과 다른 값을 쓴다.
    #[test]
    fn a_comment_after_a_value_is_not_the_value() {
        let (f, unread) = split_frontmatter(
            "---\na: plan # 읽기만\nb: C# 과 #1\nc: 'x # y'\nd: >- # 접는다\n  한\n  줄\ne: 'x' # 뒤\nf: # 빈 값\n---\n글",
        )
        .unwrap();
        let get = |k: &str| f.fields.get(k).map(String::as_str);
        assert_eq!(get("a"), Some("plan"));
        assert_eq!(get("b"), Some("C# 과"));
        assert_eq!(get("c"), Some("x # y"));
        assert_eq!(get("d"), Some("한 줄"));
        assert_eq!(get("f"), Some(""));
        // 따옴표 뒤의 것은 읽지 않는다 — 없는 값이 아니라 읽지 못한 값이다.
        assert_eq!((get("e"), unread), (None, vec!["e".to_owned()]));
    }

    #[test]
    fn unread_values_leave_nothing_behind() {
        let (f, skipped) = split(
            "---\ntools: # 목록\n- read\n- write\na: 앞\na: [뒤]\nb: [앞]\nb: 뒤\nempty:\n---\n",
        );
        assert_eq!(skipped, ["tools", "a"]);
        assert!(!f.fields.contains_key("tools") && !f.fields.contains_key("a"));
        assert_eq!(f.fields["b"], "뒤");
        assert_eq!(f.fields["empty"], "");
    }

    #[test]
    fn blank_lines_inside_a_block() {
        let (f, _) =
            split("---\na: |\n  하나\n\n    둘\n\nb: >\n  셋\n\n  넷\nc: |\n  \u{3000}글\n---\n");
        assert_eq!(f.fields["a"], "하나\n\n  둘");
        assert_eq!(f.fields["b"], "셋 넷");
        assert_eq!(f.fields["c"], "\u{3000}글");
    }

    #[test]
    fn no_frontmatter_and_broken_input() {
        let (f, skipped) = split("본문만\n---\n");
        assert!(f.fields.is_empty() && skipped.is_empty());
        assert_eq!(f.body, "본문만\n---\n");
        assert!(split_frontmatter("---\na: b\n").is_err());
        let big = format!("---\na: {}\n---\n", "x".repeat(FRONTMATTER_MAX));
        assert!(split_frontmatter(&big).is_err());
        for text in ["", "\n", "\n \n본문"] {
            let (f, _) = split(text);
            assert_eq!((f.fields.len(), f.body.as_str()), (0, text));
        }
        let (f, _) = split("\n \r\n---\na: b\n---\n본문");
        assert_eq!((f.fields["a"].as_str(), f.body.as_str()), ("b", "본문"));
        // 빈 줄 뒤의 가로줄은 본문이다.
        for text in [
            "\n---\n글을 봐 줘\n---\n더\n",
            "\n---\n글을 봐 줘\n",
            "\n---\n---\n글\n",
            "\n---\nhttps://example.com 을 봐 줘\n---\n",
            "\n---\n주의: 고치지 마\n---\n",
            "\n---\nsee this: x\n---\n",
        ] {
            let (f, _) = split(text);
            assert_eq!((f.fields.len(), f.body.as_str()), (0, text));
        }
        let (f, _) = split("\n---\n# 적은 것\n\n\"agent\": plan\n---\n본문");
        assert!(f.unread("agent") && f.body == "본문");
        let (f, _) = split("\u{feff}---\r\na: b\r\n---\r\n본문\r\n");
        assert_eq!(f.fields["a"], "b");
        assert_eq!(f.body, "본문\r\n");
    }

    #[test]
    fn a_key_that_was_meant_but_not_read_is_known() {
        for line in [
            "Agent: plan",
            " agent: plan",
            "\tagent: plan",
            "agent：plan",
            "AGENT : plan",
            "\"agent\": plan",
            "'agent': plan",
            "\u{200b}agent: plan",
            "agent: [plan]",
        ] {
            for head in ["", "description: d\n"] {
                let (f, _) = split(&format!("---\n{head}{line}\n---\n본문\n"));
                assert!(f.unread("agent"), "{head}{line}");
            }
        }
        for head in [
            "agent: plan",
            "agents: x",
            "description: agent: x",
            "# agent: x",
            "a: b",
            // 여러 줄로 적은 값의 글이다.
            "description: |\n  Agent: x",
            "description: >-\n  글\n  agent: x",
        ] {
            let (f, _) = split(&format!("---\n{head}\n---\nagent: 본문\n"));
            assert!(!f.unread("agent"), "{head}");
        }
        assert!(!split("Agent: x\n").0.unread("agent"));
    }
}
