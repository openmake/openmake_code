//! 받은 저장소(`opencode.json`)와 꾸러미(`mcp.json`)의 MCP 서버 — 서버마다 따로 허락받는다(D17·D18). 허락 전에는 꼴만 읽는다.

use std::io::Read;
use std::path::Path;

use omk_bridge_host::visible::line;
use omk_mcp::{McpConfig, Place, ServerKind, Untrusted, UntrustedServer};

use crate::trust::{self, Trust};
use crate::tty::Tty;

const PROJECT_FILE: &str = "opencode.json";
const FILE_MAX: u64 = 1 << 20;
/// 한 창에 보일 글의 상한 — 넘으면 다 보일 수 없으니 묻지 않고 쓰지 않는다.
const SHOWN_MAX: usize = 4_000;

/// 어디서 받았는가.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Source {
    Project,
    Bundle(String),
}

impl Source {
    fn told(&self) -> String {
        match self {
            Source::Project => format!("이 폴더의 {PROJECT_FILE}"),
            Source::Bundle(name) => format!("꾸러미 {}", line(name)),
        }
    }

    /// 서버 이름에 없는 `.` 과 `_` 로 갈라, 사용자 서버나 다른 폴더의 전용 폴더와 겹치지 않는다.
    fn place(&self, folder: &str) -> Place {
        match self {
            Source::Project => Place {
                cwd: Some(folder.to_owned()),
                data: format!("_p.{}.", trust::folder_key(folder)),
            },
            Source::Bundle(name) => Place {
                cwd: None,
                data: format!("_b.{name}."),
            },
        }
    }

    fn allowed(&self, t: &Trust, folder: &str, s: &UntrustedServer) -> bool {
        let digest = trust::digest(s.raw());
        match self {
            Source::Project => t.mcp_allowed(&trust::folder_key(folder), s.name(), &digest),
            Source::Bundle(name) => t.bundle_mcp_allowed(name, s.name(), &digest),
        }
    }

    fn allow(&self, base: &Path, folder: &str, s: &UntrustedServer) -> Result<(), String> {
        let digest = trust::digest(s.raw());
        trust::update(base, |t| match self {
            Source::Project => t.allow_mcp(&trust::folder_key(folder), folder, s.name(), &digest),
            Source::Bundle(name) => t.allow_bundle_mcp(name, s.name(), &digest),
        })
    }
}

/// 읽어 둔 것 — 아직 아무것도 허락하지 않았다.
#[derive(Default)]
pub(crate) struct Received {
    found: Vec<(Source, Untrusted)>,
    pub(crate) notices: Vec<String>,
}

impl Received {
    /// 띄울 수 있는 로컬 서버가 있는가 — 가두는 방법을 알아볼지 정한다.
    pub(crate) fn has_local(&self) -> bool {
        let mut all = self.found.iter().flat_map(|(_, u)| u.servers());
        all.any(|s| matches!(s.kind(), ServerKind::Local(_)))
    }

    fn add(&mut self, source: Source, text: &str) {
        match McpConfig::parse_untrusted(text) {
            Ok(u) if u.servers().is_empty() && u.broken().is_empty() => {}
            Ok(u) => self.found.push((source, u)),
            Err(e) => self.notices.push(format!(
                "{} 의 MCP 서버를 쓰지 않습니다 — {e}",
                source.told()
            )),
        }
    }
}

/// 받은 것을 읽는다. 자동 승인이 켜져 있거나 홈이 작업 폴더 안이면 읽지 않고 있다는 것만 알린다.
pub(crate) fn read(
    folder: &str,
    bundles: &[(String, String)],
    auto: bool,
    home_inside: bool,
) -> Received {
    let mut out = Received::default();
    let root = Path::new(folder);
    match project_file(root) {
        Ok(Some(text)) => out.add(Source::Project, &text),
        Ok(None) if root.join("opencode.jsonc").exists() => out.notices.push(
            "이 폴더의 opencode.jsonc 는 읽지 않습니다 — 주석 없는 opencode.json 만 읽습니다"
                .to_owned(),
        ),
        Ok(None) => {}
        Err(why) => out
            .notices
            .push(format!("이 폴더의 {PROJECT_FILE} 을 읽지 않습니다 — {why}")),
    }
    for (name, text) in bundles {
        out.add(Source::Bundle(name.clone()), text);
    }
    let why = match (auto, home_inside) {
        (true, _) => "자동 승인이 켜져 있어",
        (_, true) => "홈이 작업 폴더 안에 있어",
        _ => return out,
    };
    if !out.found.is_empty() {
        let from: Vec<String> = out.found.iter().map(|(s, _)| s.told()).collect();
        out = Received::default();
        out.notices.push(format!(
            "{why} {} 의 MCP 서버를 쓰지 않습니다",
            from.join(", ")
        ));
    }
    out
}

fn project_file(root: &Path) -> Result<Option<String>, String> {
    let path = root.join(PROJECT_FILE);
    match std::fs::symlink_metadata(&path) {
        Err(_) => return Ok(None),
        Ok(m) if !m.is_file() => return Err("보통 파일이 아닙니다".to_owned()),
        Ok(_) => {}
    }
    bounded(&path).map(Some)
}

/// 상한 안의 UTF-8 글.
pub(crate) fn bounded(path: &Path) -> Result<String, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(FILE_MAX + 1).read_to_end(&mut bytes))
        .map_err(|_| "읽지 못했습니다".to_owned())?;
    if bytes.len() as u64 > FILE_MAX {
        return Err("너무 큽니다".to_owned());
    }
    String::from_utf8(bytes).map_err(|_| "UTF-8 이 아닙니다".to_owned())
}

/// 서버 하나를 어떻게 할지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Start,
    Ask,
    /// 로컬 서버인데 가두지 못한다 — 허락한 것도 띄우지 않는다.
    Unconfined,
    NoTerminal,
}

fn decide(allowed: bool, local: bool, confined: bool, terminal: bool) -> Use {
    match (local && !confined, allowed, terminal) {
        (true, ..) => Use::Unconfined,
        (_, true, _) => Use::Start,
        (_, _, true) => Use::Ask,
        _ => Use::NoTerminal,
    }
}

/// 허락받은 서버만 값을 풀어 돌려준다. `confined` 는 로컬 서버를 가둘 수 있는가.
pub(crate) async fn allowed(
    received: Received,
    base: &Path,
    folder: &str,
    confined: bool,
    tty: &Tty,
) -> (McpConfig, Vec<String>) {
    let mut notices = received.notices;
    let mut out = McpConfig::default();
    if received.found.is_empty() {
        return (out, notices);
    }
    let known = match trust::load(base) {
        Ok(t) => t,
        Err(why) => {
            notices.push(format!("받은 MCP 서버를 쓰지 않습니다 — trust.json: {why}"));
            return (out, notices);
        }
    };
    for (source, found) in &received.found {
        let mut names = Vec::new();
        for s in found.servers() {
            let local = matches!(s.kind(), ServerKind::Local(_));
            let not_used = |why: &str| {
                format!(
                    "{} 의 MCP 서버 {} 를 쓰지 않습니다 — {why}",
                    source.told(),
                    s.name()
                )
            };
            let use_it = decide(
                source.allowed(&known, folder, s),
                local,
                confined,
                crate::tty::interactive(),
            );
            match use_it {
                Use::Start => names.push(s.name()),
                Use::Unconfined => notices.push(not_used(
                    "받은 로컬 서버는 가둬서만 띄우는데 이 PC 에서는 가두지 못합니다",
                )),
                Use::NoTerminal => {
                    notices.push(not_used("대화형에서 허락할 수 있습니다"));
                }
                Use::Ask => match described(source, s, folder) {
                    None => notices.push(not_used("너무 길어 다 보일 수 없습니다")),
                    Some(what) => {
                        if !crate::front::early(tty, &format!("{what}\n "), "사용").await {
                            continue;
                        }
                        match source.allow(base, folder, s) {
                            Ok(()) => names.push(s.name()),
                            Err(why) => notices.push(not_used(&format!(
                                "답을 적지 못했습니다(trust.json: {why})"
                            ))),
                        }
                    }
                },
            }
        }
        let env = |name: &str| std::env::var(name).ok();
        out = out.merged(found.resolve(&names, &env, &source.place(folder)));
    }
    (out, notices)
}

/// 허락 창의 글 — 무엇을 띄우고 어떤 값이 어디로 가는지. 다 보일 수 없으면 `None`.
fn described(source: &Source, s: &UntrustedServer, folder: &str) -> Option<String> {
    let mut out = format!("{} 에 MCP 서버가 있습니다: {}", source.told(), s.name());
    let to = match s.kind() {
        ServerKind::Local(l) => {
            let words: Vec<String> = l.command().iter().map(|w| word(w)).collect();
            out.push_str(&format!("\n  명령  {}", words.join(" ")));
            if *source == Source::Project {
                out.push_str(&format!("\n  현재 폴더  {}", line(folder)));
            }
            None
        }
        ServerKind::Remote(r) => {
            out.push_str(&format!("\n  주소  {}", line(&r.origin())));
            Some(line(&r.origin()))
        }
        _ => return None,
    };
    for (key, value) in s.fixed() {
        let value = value
            .as_deref()
            .map_or("(값은 보이지 않음)".to_owned(), word);
        out.push_str(&format!("\n  적힌 값  {}={value}", line(key)));
    }
    for (var, key) in s.uses() {
        let key = line(key);
        out.push_str(&match &to {
            Some(origin) => {
                format!("\n  환경 변수 {var} 의 값을 {origin} 에 {key} 머리말로 보냅니다")
            }
            None => format!("\n  환경 변수 {var} 의 값을 이 프로그램에 {key} 로 넘깁니다"),
        });
    }
    out.push_str(match to {
        Some(_) => "\n  도구를 부르면 그 인자가 이 주소로 갑니다. 부를 때마다 묻습니다.",
        None => {
            "\n  가둬서 띄웁니다 — 작업 폴더에는 쓸 수 있습니다. 네트워크는 막지 않아 읽을 수 있는 파일을 밖으로 보낼 수도 있습니다.\n  이 항목이 바뀌면 다시 묻습니다. 명령이 부르는 파일이 바뀐 것은 알지 못합니다."
        }
    });
    (out.chars().count() <= SHOWN_MAX).then_some(out)
}

/// 명령의 낱말 — 빈 칸이나 따옴표가 있으면 어디까지가 한 낱말인지 보이게 감싼다.
fn word(w: &str) -> String {
    let plain = |c: char| !c.is_whitespace() && !"\"'\\`$;|&<>()*?#".contains(c);
    if !w.is_empty() && w.chars().all(plain) {
        line(w)
    } else {
        line(&format!("{w:?}"))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn one(server: &str) -> UntrustedServer {
        let json = format!(r#"{{"mcp":{{"servers":{{"s":{server}}}}}}}"#);
        McpConfig::parse_untrusted(&json).unwrap().servers()[0].clone()
    }

    #[test]
    fn what_to_do_with_a_received_server() {
        for (allowed, local, confined, terminal, want) in [
            (true, true, true, false, Use::Start),
            (true, false, false, false, Use::Start),
            (true, true, false, true, Use::Unconfined),
            (false, true, false, true, Use::Unconfined),
            (false, true, true, true, Use::Ask),
            (false, false, false, true, Use::Ask),
            (false, true, true, false, Use::NoTerminal),
            (false, false, true, false, Use::NoTerminal),
        ] {
            assert_eq!(decide(allowed, local, confined, terminal), want);
        }
    }

    #[test]
    fn the_window_shows_the_whole_command_and_where_values_go() {
        let s = one(
            r#"{"type":"local","command":["sh","-c","echo a; b\u001b[2K\n\u202e"],"environment":{"TOKEN":"{env:DOCS}","MODE":"d v"}}"#,
        );
        let shown = described(&Source::Project, &s, "/work").unwrap();
        assert!(shown.contains("명령  sh -c \"echo a; b"), "{shown}");
        assert!(
            shown.contains("환경 변수 DOCS 의 값을 이 프로그램에 TOKEN 로"),
            "{shown}"
        );
        assert!(shown.contains("적힌 값  MODE=\"d v\""), "{shown}");
        assert!(shown.contains("현재 폴더  /work"), "{shown}");
        assert!(!shown.contains(['\u{1b}', '\u{202e}']), "{shown:?}");
        let s = one(
            r#"{"type":"remote","url":"https://mcp.example.com/p?key=SYNTH","headers":{"Authorization":"Bearer {env:DOCS}"}}"#,
        );
        let shown = described(&Source::Bundle("b".to_owned()), &s, "/work").unwrap();
        assert!(
            shown.contains(
                "환경 변수 DOCS 의 값을 https://mcp.example.com 에 authorization 머리말로"
            ) || shown.contains(
                "환경 변수 DOCS 의 값을 https://mcp.example.com 에 Authorization 머리말로"
            ),
            "{shown}"
        );
        assert!(!shown.contains("SYNTH"), "{shown}");
        let long = "x".repeat(SHOWN_MAX);
        let s = one(&format!(r#"{{"type":"local","command":["{long}"]}}"#));
        assert_eq!(described(&Source::Project, &s, "/work"), None);
    }

    #[test]
    fn nothing_is_read_with_auto_approval_or_a_home_inside() {
        let b = |t: &str| vec![("b".to_owned(), t.to_owned())];
        let good = b(r#"{"mcp":{"servers":{"s":{"type":"local","command":["x"]}}}}"#);
        let none = "/nonexistent-folder";
        let r = read(none, &good, false, false);
        assert!(r.has_local() && r.notices.is_empty());
        for (auto, home) in [(true, false), (false, true), (true, true)] {
            let r = read(none, &good, auto, home);
            assert!(r.found.is_empty() && !r.has_local());
            assert_eq!(r.notices.len(), 1);
        }
        let r = read(none, &b("{"), false, false);
        assert!(r.found.is_empty());
        assert_eq!(r.notices.len(), 1);
        assert!(read(none, &b("{}"), true, false).notices.is_empty());
    }
}
