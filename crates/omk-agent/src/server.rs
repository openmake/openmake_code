//! `server` 도구 — 계속 도는 프로그램(개발 서버)을 띄우고, 출력을 보고, 끝낸다. 띄우는 관문은 `exec` 와 같다
//! ([`BridgeCore::start_long`]).

use std::time::Duration;

use omk_bridge_core::core::BridgeCore;
use omk_bridge_core::proc::LongChild;
use serde_json::{Value, json};

use crate::server_url::{FoundUrl, find_urls, is_exposed};
use crate::spec::not_run;
use crate::tools::{Failed, RESULT_MAX_BYTES, ToolResult, cut_middle};

pub(crate) const SERVER: &str = "server";
pub(crate) const SERVERS_MAX: usize = 4;
pub(crate) const START_WAIT: Duration = Duration::from_secs(10);
const START_STEP: Duration = Duration::from_millis(100);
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

/// 다시 연 대화의 첫 질문 앞에 붙일 줄(영어) — 띄운 서버는 대화를 닫을 때 함께 끝난다.
pub(crate) const SERVERS_GONE: &str = "[This conversation was reopened. Servers started earlier are no longer running; start them again if you need them.]";

/// 서버를 띄운 호출인가 — 거절되거나 바로 끝난 것은 아니다.
pub(crate) fn started(arguments: &str, result: &str) -> bool {
    matches!(parse(arguments), Ok(Action::Start { name, .. })
        if result.starts_with(&format!("{name}: running (pid ")))
}

/// 떠 있는 것이 스스로 끝났는지 보는 틈.
const WATCH_STEP: Duration = Duration::from_secs(1);
/// `stop` 이 정리할 틈으로 주는 시간.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// 가릴 값을 지운 글 — 자르기 전에 부른다. 잘린 키는 키로 보이지 않는다.
pub(crate) type Clean<'a> = &'a (dyn Fn(&str) -> String + Send + Sync);
/// 기억할 주소의 수 — 이 PC 의 것과 바깥의 것을 따로 센다.
const URLS_MAX: usize = 8;

/// 띄우거나 끝낸 서버 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerEvent {
    Up { pid: u32, command: String },
    Down { pid: u32 },
}

pub type ServerHook = std::sync::Arc<dyn Fn(ServerEvent) + Send + Sync>;

/// 뜬 동안의 표시 — 어떤 길로 버려지든 끝났다고 알린다.
struct Mark {
    pid: u32,
    hook: ServerHook,
}

impl Drop for Mark {
    fn drop(&mut self) {
        (self.hook)(ServerEvent::Down { pid: self.pid });
    }
}

struct Running {
    name: String,
    command: String,
    child: LongChild,
    /// 한 번 본 주소 — 출력이 길어지면 끝부분만 남아 처음에 찍은 주소가 밀려난다.
    urls: Vec<FoundUrl>,
    exposed: bool,
    /// `child` 뒤에 버려진다 — 끝낸 다음에 알린다. 스스로 끝난 것은 그것을 안 때 버린다.
    mark: Option<Mark>,
}

impl Running {
    fn new(
        name: String,
        command: String,
        child: LongChild,
        hook: Option<&ServerHook>,
        clean: Clean<'_>,
    ) -> Running {
        let mark = child.pid().zip(hook).map(|(pid, hook)| {
            hook(ServerEvent::Up {
                pid,
                command: clean(&command),
            });
            Mark {
                pid,
                hook: ServerHook::clone(hook),
            }
        });
        Running {
            mark,
            name,
            command,
            child,
            urls: Vec::new(),
            exposed: false,
        }
    }

    fn status(&mut self) -> ServerStatus {
        let exited = self.exited();
        let tail = self.child.tail();
        for u in find_urls(&tail) {
            let same = self
                .urls
                .iter()
                .filter(|k| k.loopback == u.loopback)
                .count();
            if same < URLS_MAX && !self.urls.contains(&u) {
                self.urls.push(u);
            }
        }
        self.exposed |= is_exposed(&tail);
        ServerStatus {
            name: self.name.clone(),
            command: self.command.clone(),
            pid: self.child.pid(),
            urls: self.urls.clone(),
            exposed: self.exposed,
            exited,
        }
    }

    /// 끝났으면 종료 코드. 끝난 것의 기록은 남기지 않는다 — 그 pid 는 다른 프로그램의 것이 될 수 있다.
    fn exited(&mut self) -> Option<i32> {
        let code = self.child.exited()?;
        self.mark = None;
        Some(code)
    }

    fn runs(&mut self) -> bool {
        self.exited().is_none()
    }

    fn output(&self, lines: usize, clean: Clean<'_>) -> String {
        let text = clean(last_lines(&self.child.tail(), lines));
        cut_middle(&text, RESULT_MAX_BYTES)
    }
}

/// 띄운 서버들 — 자물쇠를 쥔 채 확인이나 출력을 기다리지 않는다(화면이 상태를 물으면 멈춘다).
#[derive(Default)]
pub(crate) struct Servers {
    list: tokio::sync::Mutex<Vec<Running>>,
    pub(crate) hook: std::sync::OnceLock<ServerHook>,
    /// 띄우거나 끝냈다 — [`Servers::changed`] 를 깨운다.
    moved: tokio::sync::Notify,
}

fn done(text: String) -> ToolResult {
    ToolResult {
        ok: true,
        text,
        cause: None,
    }
}

fn unknown(list: &[Running], name: &str) -> String {
    let names: Vec<&str> = list.iter().map(|r| r.name.as_str()).collect();
    if names.is_empty() {
        format!("no server named {name}; there are no servers")
    } else {
        format!("no server named {name}; servers: {}", names.join(", "))
    }
}

/// `name` 을 새로 띄울 자리가 있는가.
fn room(list: &mut [Running], name: &str) -> Result<(), String> {
    if list.iter_mut().any(|r| r.name == name && r.runs()) {
        return Err(format!(
            "a server named {name} is already running; stop it first"
        ));
    }
    if list
        .iter_mut()
        .filter_map(|r| r.runs().then_some(()))
        .count()
        >= SERVERS_MAX
    {
        return Err(format!("at most {SERVERS_MAX} servers; stop one first"));
    }
    Ok(())
}

impl Servers {
    pub(crate) async fn call(
        &self,
        core: &BridgeCore,
        a: Action,
        clean: Clean<'_>,
    ) -> Result<ToolResult, Failed> {
        match a {
            Action::List => {
                let all: Vec<String> = self.status().await.iter().map(shown).collect();
                Ok(done(if all.is_empty() {
                    "no servers".to_owned()
                } else {
                    all.join("\n")
                }))
            }
            Action::Logs { name, lines } => {
                let mut list = self.list.lock().await;
                let Some(at) = list.iter().position(|r| r.name == name) else {
                    return Err(unknown(&list, &name).into());
                };
                let exited = list[at].exited();
                let mut text = list[at].output(lines, clean);
                if let Some(code) = exited {
                    text.push_str(&format!("\n(exited with code {code})"));
                }
                Ok(done(text))
            }
            Action::Stop { name } => {
                self.stop(&name).await?;
                Ok(done(format!("stopped {name}")))
            }
            Action::Start { name, command } => self.start(core, name, command, clean).await,
        }
    }

    async fn start(
        &self,
        core: &BridgeCore,
        name: String,
        command: String,
        clean: Clean<'_>,
    ) -> Result<ToolResult, Failed> {
        room(&mut self.list.lock().await, &name)?;
        let child = core.start_long(&command).await?;
        let mut new = Running::new(name, command, child, self.hook.get(), clean);
        // 목록에는 기다린 뒤에 넣는다 — 턴이 취소돼 이 미래가 버려지면 띄운 것도 함께 끝난다.
        let deadline = tokio::time::Instant::now() + START_WAIT;
        let status = loop {
            let s = new.status();
            if let Some(code) = s.exited {
                // `&` 로 뒤에 돌리면 셸이 바로 끝난다.
                let hint = if code == 0 {
                    " (the command must stay in the foreground; do not use &)"
                } else {
                    ""
                };
                return Err(format!(
                    "the server exited with code {code}{hint}\n{}",
                    new.output(LINES_DEFAULT, clean)
                )
                .into());
            }
            if s.urls.iter().any(|u| u.loopback) || tokio::time::Instant::now() >= deadline {
                break s;
            }
            tokio::time::sleep(START_STEP).await;
        };
        let text = format!("{}\n{}", shown(&status), new.output(LINES_DEFAULT, clean));
        let mut list = self.list.lock().await;
        // 기다리는 동안 다른 것이 떴을 수 있다.
        if let Err(why) = room(&mut list, &new.name) {
            drop(list);
            new.child.stop(STOP_GRACE).await;
            return Err(why.into());
        }
        list.retain(|r| r.name != new.name);
        // 끝난 것이 쌓이지 않게 오래된 것부터 치운다.
        let mut over = list
            .iter_mut()
            .filter_map(|r| (!r.runs()).then_some(()))
            .count()
            .saturating_sub(SERVERS_MAX);
        list.retain_mut(|r| {
            let drop_it = over > 0 && !r.runs();
            over -= usize::from(drop_it);
            !drop_it
        });
        list.push(new);
        self.moved.notify_one();
        Ok(done(text))
    }

    pub(crate) async fn status(&self) -> Vec<ServerStatus> {
        let mut list = self.list.lock().await;
        list.iter_mut().map(Running::status).collect()
    }

    /// 지금 떠 있는 것의 이름. 먼저 띄운 것이 앞에 온다.
    pub(crate) async fn up(&self) -> Vec<String> {
        let mut list = self.list.lock().await;
        let up = list.iter_mut().filter_map(|r| r.runs().then_some(&r.name));
        up.cloned().collect()
    }

    /// 떠 있는 것이 `seen` 과 달라지면 그 이름들. 기다리는 쪽은 하나여야 한다. 떠 있는 것이 없으면 띄울 때까지 깨지 않는다.
    pub(crate) async fn changed(&self, seen: &[String]) -> Vec<String> {
        loop {
            let up = self.up().await;
            if up != seen {
                return up;
            }
            let moved = self.moved.notified();
            if up.is_empty() {
                moved.await;
            } else {
                let _ = tokio::time::timeout(WATCH_STEP, moved).await;
            }
        }
    }

    pub(crate) async fn stop(&self, name: &str) -> Result<(), String> {
        let mut found = {
            let mut list = self.list.lock().await;
            let Some(at) = list.iter().position(|r| r.name == name) else {
                return Err(unknown(&list, name));
            };
            list.remove(at)
        };
        self.moved.notify_one();
        found.child.stop(STOP_GRACE).await;
        Ok(())
    }

    /// 모두 한꺼번에 끝낸다.
    pub(crate) async fn close(&self) {
        let all = std::mem::take(&mut *self.list.lock().await);
        self.moved.notify_one();
        let mut ending = tokio::task::JoinSet::new();
        for mut r in all {
            ending.spawn(async move { r.child.stop(STOP_GRACE).await });
        }
        while ending.join_next().await.is_some() {}
    }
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
