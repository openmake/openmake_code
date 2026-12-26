//! `server` 도구의 알맹이 — 인자를 읽고 상태를 모델에 돌려줄 글로 만든다. I/O는 부르는 쪽 몫이다.

#![allow(dead_code)] // P20b 가 잇고 뗀다

use std::time::Duration;

use serde_json::{Value, json};

use crate::server_url::FoundUrl;
use crate::spec::not_run;

pub(crate) const SERVER: &str = "server";
pub(crate) const SERVERS_MAX: usize = 4;
pub(crate) const TAIL_MAX: usize = 256 * 1024;
pub(crate) const START_WAIT: Duration = Duration::from_secs(10);
pub(crate) const LINES_DEFAULT: usize = 80;
pub(crate) const LINES_MAX: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    Start { name: String, command: String },
    Logs { name: String, lines: usize },
    Stop { name: String },
    List,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerStatus {
    pub name: String,
    pub command: String,
    pub pid: Option<u32>,
    pub urls: Vec<FoundUrl>,
    pub exposed: bool,
    pub exited: Option<i32>,
}

/// `spec::definition`과 같은 꼴 — `action`(enum)·`name`·`command`·`lines` 모두 평평하다.
pub(crate) fn definition() -> Value {
    json!({"type": "function", "function": {
        "name": SERVER,
        "description": "Run a long-lived program such as a dev server. Use it instead of exec for anything that does not exit by itself. start returns the first output and any local URL; logs returns the recent output; stop ends it. The user opens the URL in a browser; you cannot.",
        "parameters": {"type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["start", "logs", "stop", "list"],
                    "description": "What to do"},
                "name": {"type": "string",
                    "description": "Server name: lowercase letters, digits and -, up to 32 characters"},
                "command": {"type": "string",
                    "description": "Command to run (start only)"},
                "lines": {"type": "integer",
                    "description": "How many recent output lines to return (logs only, default 80, max 400)"},
            },
            "required": ["action"]},
    }})
}

/// `[a-z0-9-]{1,32}`.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(crate) fn parse(arguments: &str) -> Result<Action, String> {
    let given: Value = serde_json::from_str(arguments)
        .map_err(|_| not_run("인자가 온전한 JSON 객체가 아닙니다"))?;
    let name = || -> Result<String, String> {
        match given.get("name").and_then(Value::as_str) {
            Some(name) if valid_name(name) => Ok(name.to_owned()),
            Some(_) => {
                Err("name must be lowercase letters, digits and -, up to 32 characters".to_owned())
            }
            None => Err("name is required".to_owned()),
        }
    };
    match given.get("action").and_then(Value::as_str) {
        Some("start") => {
            let command = match given.get("command").and_then(Value::as_str) {
                Some(c) if !c.trim().is_empty() => c.to_owned(),
                _ => return Err("command is required for start".to_owned()),
            };
            Ok(Action::Start {
                name: name()?,
                command,
            })
        }
        Some("logs") => Ok(Action::Logs {
            name: name()?,
            lines: lines(&given)?,
        }),
        Some("stop") => Ok(Action::Stop { name: name()? }),
        Some("list") => Ok(Action::List),
        _ => Err("action must be one of start, logs, stop, list".to_owned()),
    }
}

/// 1–400, 없으면 80. 범위 밖·정수가 아닌 수는 가까운 끝으로 맞춘다. 글이면 오류다.
fn lines(given: &Value) -> Result<usize, String> {
    match given.get("lines") {
        None | Some(Value::Null) => Ok(LINES_DEFAULT),
        Some(Value::Number(n)) => {
            let n = n.as_f64().unwrap_or(LINES_DEFAULT as f64);
            Ok((n as i64).clamp(1, LINES_MAX as i64) as usize)
        }
        Some(_) => Err("lines must be a number".to_owned()),
    }
}

/// 끝의 `lines` 줄. 끝의 줄바꿈 하나는 줄로 세지 않는다.
pub(crate) fn last_lines(text: &str, lines: usize) -> &str {
    if lines == 0 {
        return "";
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    let body = body.strip_suffix('\r').unwrap_or(body);
    let mut seen = 0;
    for (i, b) in body.bytes().enumerate().rev() {
        if b == b'\n' {
            seen += 1;
            if seen == lines {
                return &body[i + 1..];
            }
        }
    }
    body
}

/// 모델에 돌려줄 글 — 상태 한 줄과 주소들. 줄바꿈은 공백으로 바꿔 한 줄이 깨지지 않게 한다.
pub(crate) fn shown(s: &ServerStatus) -> String {
    let one_line = |t: &str| t.replace(['\n', '\r'], " ");
    let state = match (s.exited, s.pid) {
        (Some(code), _) => format!("exited with code {code}"),
        (None, Some(pid)) => format!("running (pid {pid})"),
        (None, None) => "not running".to_owned(),
    };
    let mut out = format!(
        "{}: {} — {}",
        one_line(&s.name),
        state,
        one_line(&s.command)
    );
    for url in &s.urls {
        out.push_str(&format!("\n  {}", one_line(&url.url)));
    }
    if s.exposed {
        out.push_str("\n  Also reachable from other devices on the same network.");
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn actions_are_parsed() {
        assert_eq!(
            parse(r#"{"action":"start","name":"web","command":"npm run dev"}"#).unwrap(),
            Action::Start {
                name: "web".into(),
                command: "npm run dev".into()
            }
        );
        assert_eq!(
            parse(r#"{"action":"logs","name":"web"}"#).unwrap(),
            Action::Logs {
                name: "web".into(),
                lines: LINES_DEFAULT
            }
        );
        for (given, want) in [("0", 1), ("-5", 1), ("401", LINES_MAX), ("12.9", 12)] {
            let a = parse(&format!(
                r#"{{"action":"logs","name":"web","lines":{given}}}"#
            ))
            .unwrap();
            assert_eq!(
                a,
                Action::Logs {
                    name: "web".into(),
                    lines: want
                },
                "{given}"
            );
        }
        assert!(parse(r#"{"action":"logs","name":"web","lines":"80"}"#).is_err());
        assert_eq!(
            parse(r#"{"action":"stop","name":"web"}"#).unwrap(),
            Action::Stop { name: "web".into() }
        );
        assert_eq!(
            parse(r#"{"action":"list","name":"무시"}"#).unwrap(),
            Action::List
        );
        for bad in [
            r#"{"action":"start","name":"web"}"#,
            r#"{"action":"start","command":"x"}"#,
            r#"{"action":"start","name":"Web","command":"x"}"#,
            r#"{"action":"logs"}"#,
            r#"{"action":"stop","name":""}"#,
            "{",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse(r#"{"action":"restart"}"#).unwrap_err(),
            "action must be one of start, logs, stop, list"
        );
        assert!(valid_name("web-2") && !valid_name("web_2") && !valid_name(&"a".repeat(33)));
    }

    #[test]
    fn last_lines_keeps_the_tail() {
        assert_eq!(last_lines("a\nb\nc\n", 2), "b\nc");
        assert_eq!(last_lines("a\nb\nc", 2), "b\nc");
        assert_eq!(last_lines("a\nb", 5), "a\nb");
        assert_eq!(last_lines("a\r\nb\r\nc\r\n", 1), "c");
        assert_eq!(last_lines("a\nb", 0), "");
        assert_eq!(last_lines("", 3), "");
    }

    #[test]
    fn shown_is_one_status_line_plus_urls() {
        let s = ServerStatus {
            name: "web".into(),
            command: "npm run\ndev".into(),
            pid: Some(42),
            urls: vec![FoundUrl {
                url: "http://localhost:3000/".into(),
                loopback: true,
            }],
            exposed: true,
            exited: None,
        };
        let out = shown(&s);
        assert!(
            out.starts_with("web: running (pid 42) — npm run dev\n"),
            "{out}"
        );
        assert!(out.contains("http://localhost:3000/"), "{out}");
        assert!(out.contains("same network"), "{out}");
        let s = ServerStatus {
            exited: Some(1),
            pid: None,
            urls: Vec::new(),
            exposed: false,
            ..s
        };
        assert!(shown(&s).contains("exited with code 1"));
    }
}
