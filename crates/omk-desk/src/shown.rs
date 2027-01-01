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
    visible::line(&head16(&key_args(c), SHOWN))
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
