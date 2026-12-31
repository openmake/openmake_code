//! 도구 호출과 그 결과를 한 줄로 — 모델과 도구가 준 글이라 보이는 꼴(`visible`)로 바꿔 내준다. 색과 표시는 화면이 붙인다.

use omk_agent::{ToolCall, ToolResult};
use omk_bridge_host::visible;
use serde_json::Value;

use crate::text::head16;

/// 한 줄에 보이는 길이(UTF-16 단위).
pub const SHOWN: usize = 160;
/// 무엇이 핵심인지 아는 인자 — 이 차례로 잇는다.
const KEYS: [&str; 10] = [
    "action", "name", "command", "op", "pattern", "glob", "path", "offset", "agent", "prompt",
];

/// `<서버>__<도구>` — 내장 도구의 이름에는 `__` 가 없다.
pub fn is_mcp(c: &ToolCall) -> bool {
    c.name.contains("__")
}

/// 파일을 바꾸는 도구인가.
pub fn is_change(c: &ToolCall) -> bool {
    ["write", "edit", "delete"].contains(&c.name.as_str())
}

/// 핵심 인자. 파일의 내용은 싣지 않는다.
pub fn args(c: &ToolCall) -> String {
    cut(&key_args(c))
}

/// 자르지 않은 핵심 인자. JSON 의 이스케이프를 모두 풀어, 가릴 값을 적힌 그대로 찾을 수 있다. 보이는 꼴이 아니다 — 가린 뒤에 [`cut`] 한다.
pub fn whole(c: &ToolCall) -> String {
    match serde_json::from_str::<Value>(&c.arguments) {
        Ok(v) if v.is_object() && is_mcp(c) => {
            let mut out = String::new();
            unescaped(&v, &mut out);
            out
        }
        _ => key_args(c),
    }
}

/// 한 줄로 자르고 보이는 꼴로 바꾼다.
pub fn cut(args: &str) -> String {
    visible::line(&head16(args, SHOWN))
}

/// JSON 과 닮은 글 — 문자열을 이스케이프하지 않는다.
fn unescaped(v: &Value, out: &mut String) {
    let between = |out: &mut String, i: usize| out.push_str(if i > 0 { "," } else { "" });
    match v {
        Value::String(s) => {
            out.push('"');
            out.push_str(s);
            out.push('"');
        }
        Value::Array(all) => {
            out.push('[');
            for (i, v) in all.iter().enumerate() {
                between(out, i);
                unescaped(v, out);
            }
            out.push(']');
        }
        Value::Object(all) => {
            out.push('{');
            for (i, (k, v)) in all.iter().enumerate() {
                between(out, i);
                out.push('"');
                out.push_str(k);
                out.push_str("\":");
                unescaped(v, out);
            }
            out.push('}');
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => out.push_str(&v.to_string()),
    }
}

/// 도구 이름과 핵심 인자.
pub fn call(c: &ToolCall) -> String {
    let all = format!("{} {}", c.name, key_args(c));
    visible::line(&head16(all.trim_end(), SHOWN))
}

fn key_args(c: &ToolCall) -> String {
    match serde_json::from_str::<Value>(&c.arguments) {
        // 무엇이 핵심인지 모르는 도구다.
        Ok(v) if v.is_object() && is_mcp(c) => c.arguments.clone(),
        Ok(v) if v.is_object() => {
            let known = KEYS.iter().filter_map(|k| match &v[*k] {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(format!("{k}={n}")),
                _ => None,
            });
            known.collect::<Vec<_>>().join(" ")
        }
        _ => "(깨진 인자)".to_owned(),
    }
}

/// 결과에서 보일 것. 읽은 내용은 보이지 않는다 — `None` 이다. 명령은 첫 줄이 종료 코드다.
pub fn result(c: &ToolCall, r: &ToolResult) -> Option<String> {
    let told = !r.ok || is_change(c) || ["exec", "server"].contains(&c.name.as_str());
    told.then(|| first_line(&r.text))
}

/// 결과 글의 첫 줄.
pub fn first_line(s: &str) -> String {
    let line = s.split('\n').next().unwrap_or_default();
    visible::line(&head16(line, SHOWN))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, arguments: &str) -> ToolCall {
        ToolCall {
            id: "1".into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    #[test]
    fn whole_arguments_are_unescaped_and_uncut() {
        let long = "가".repeat(1000);
        for (name, arguments, want) in [
            (
                "s__t",
                r#"{"a \"b\"":["c\\d\u0065",1,null,{"x":true}]}"#.to_owned(),
                r#"{"a "b"":["c\de",1,null,{"x":true}]}"#.to_owned(),
            ),
            (
                "exec",
                format!(r#"{{"command":"{long}\n"}}"#),
                format!("{long}\n"),
            ),
            ("s__t", "{".to_owned(), "(깨진 인자)".to_owned()),
        ] {
            assert_eq!(whole(&tool(name, &arguments)), want);
        }
    }

    #[test]
    fn only_the_key_arguments_are_shown() {
        for (name, arguments, want) in [
            (
                "read",
                r#"{"offset":3,"path":"a.txt"}"#,
                "read a.txt offset=3",
            ),
            ("write", r#"{"path":"a","content":"SECRET"}"#, "write a"),
            ("todo", r#"{"items":[]}"#, "todo"),
            ("s__t", r#"{"x":1}"#, r#"s__t {"x":1}"#),
            ("read", "{", "read (깨진 인자)"),
            ("read", "[]", "read (깨진 인자)"),
            (
                "exec",
                "{\"command\":\"a\\nb\\u001b[2J\"}",
                r"exec a\nb\x1b[2J",
            ),
        ] {
            assert_eq!(call(&tool(name, arguments)), want);
        }
        let long = format!(r#"{{"command":"{}"}}"#, "a".repeat(1000));
        assert_eq!(call(&tool("exec", &long)).len(), SHOWN);
        assert_eq!(args(&tool("exec", &long)).len(), SHOWN);
        assert_eq!(args(&tool("read", r#"{"path":"a.txt"}"#)), "a.txt");
    }

    #[test]
    fn what_was_read_is_not_shown() {
        let of = |name: &str, ok| {
            let r = ToolResult {
                ok,
                text: "첫 줄\u{1b}\n둘째".into(),
                cause: None,
            };
            result(&tool(name, "{}"), &r)
        };
        let first = Some(r"첫 줄\x1b".to_owned());
        for name in ["exec", "server", "write", "edit", "delete"] {
            assert_eq!(of(name, true), first, "{name}");
        }
        for name in ["read", "s__t", "todo"] {
            assert_eq!(of(name, true), None, "{name}");
            assert_eq!(of(name, false), first, "{name}");
        }
    }
}
