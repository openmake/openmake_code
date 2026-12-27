//! 받은 저장소(`opencode.json`)와 꾸러미(`mcp.json`)의 MCP 서버 — 서버마다 따로 허락받는다(D17·D18). 허락 전에는 꼴만 읽는다.

use std::io::Read;
use std::path::Path;

use omk_mcp::{McpConfig, Place, ServerKind, Untrusted, UntrustedServer};

use crate::trust::{self, Trust};
use crate::tty::Tty;
use crate::window::Window;

const PROJECT_FILE: &str = "opencode.json";
const FILE_MAX: u64 = 1 << 20;
/// 다 보지 못한 것을 허락하지 않게 한다.
const TOO_LONG: &str = "한 화면에 다 보일 수 없어 묻지 않습니다(터미널을 키우면 물을 수 있습니다)";

/// 어디서 받았는가.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Source {
    Project,
    Bundle(String),
}

/// 꾸러미 서버의 전용 폴더 이름의 앞머리. 꾸러미와 서버의 이름에 `.` 이 없어 다른 꾸러미의 것과 겹치지 않는다.
pub(crate) fn bundle_data(name: &str) -> String {
    format!("_b.{name}.")
}

impl Source {
    fn told(&self) -> String {
        match self {
            Source::Project => format!("이 폴더의 {PROJECT_FILE}"),
            Source::Bundle(name) => format!("꾸러미 {name}"),
        }
    }

    /// 거절한 답을 바꾸는 법.
    fn ask_again(&self) -> &'static str {
        match self {
            Source::Project => "openmake-code agent trust forget <폴더> 를 치고 다시 여세요",
            Source::Bundle(_) => "openmake-code agent bundle add <폴더> 로 다시 더하세요",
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
                data: bundle_data(name),
            },
        }
    }

    fn allowed(&self, t: &Trust, folder: &str, s: &UntrustedServer) -> bool {
        let digest = trust::digest(s.raw());
        match self {
            Source::Project => t.mcp_allowed(folder, s.name(), &digest),
            Source::Bundle(name) => t.bundle_mcp_allowed(name, s.name(), &digest),
        }
    }

    fn refused(&self, t: &Trust, folder: &str, s: &UntrustedServer) -> bool {
        let digest = trust::digest(s.raw());
        match self {
            Source::Project => t.mcp_refused(folder, s.name(), &digest),
            Source::Bundle(name) => t.bundle_mcp_refused(name, s.name(), &digest),
        }
    }

    fn answer(
        &self,
        base: &Path,
        folder: &str,
        s: &UntrustedServer,
        yes: bool,
    ) -> Result<(), String> {
        let digest = trust::digest(s.raw());
        trust::update(base, |t| match (self, yes) {
            (Source::Project, true) => t.allow_mcp(folder, s.name(), &digest),
            (Source::Project, false) => t.refuse_mcp(folder, s.name(), &digest),
            (Source::Bundle(name), true) => t.allow_bundle_mcp(name, s.name(), &digest),
            (Source::Bundle(name), false) => t.refuse_bundle_mcp(name, s.name(), &digest),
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

/// 받은 것을 읽는다. 자동 승인이 켜져 있거나 홈이나 `~/.openmake` 가 작업 폴더 안이면 읽지 않고 있다는 것만 알린다.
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
        (_, true) => "홈이나 ~/.openmake 가 작업 폴더 안에 있어",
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

/// 허락받은 서버만 값을 풀어 돌려준다. `mine` 은 내 설정의 것, `confined` 는 로컬 서버를 가둘 수 있는가. 같은 이름은 내 것, 작업 폴더,
/// 꾸러미의 차례로 하나만 쓰므로 앞의 것을 쓰게 됐으면 뒤의 것은 묻지 않는다.
pub(crate) async fn allowed(
    received: Received,
    mine: &McpConfig,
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
            if mine.has(s.name()) || out.has(s.name()) {
                notices.push(not_used("같은 이름의 서버가 이미 있습니다"));
                continue;
            }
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
                Use::Ask | Use::NoTerminal if source.refused(&known, folder, s) => {
                    notices.push(not_used(&format!(
                        "쓰지 않기로 했습니다(바꾸려면 {})",
                        source.ask_again()
                    )));
                }
                Use::NoTerminal => {
                    notices.push(not_used("대화형에서 허락할 수 있습니다"));
                }
                Use::Ask => match described(Window::new(), source, s, folder) {
                    None => notices.push(not_used(TOO_LONG)),
                    Some(what) => {
                        let yes = crate::front::early(tty, &what, "사용").await;
                        match source.answer(base, folder, s, yes) {
                            Ok(()) if yes => names.push(s.name()),
                            Ok(()) => {}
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

/// 허락 창의 글 — 무엇을 띄우고 어떤 값이 어디로 가는지. 띄울 것은 물음 바로 위에 둔다. 한 화면에 다 보일 수 없으면 `None`.
fn described(mut w: Window, source: &Source, s: &UntrustedServer, folder: &str) -> Option<String> {
    w.say(&format!(
        "{} 에 MCP 서버가 있습니다: {}",
        source.told(),
        s.name()
    ));
    let mut vars: Vec<&str> = s.uses().iter().map(|(var, _)| var.as_str()).collect();
    vars.sort_unstable();
    vars.dedup();
    let vars = vars.join(", ");
    let written = |w: &mut Window, what: &str| {
        if !s.written().is_empty() {
            w.say(what);
        }
        for (key, value) in s.written() {
            w.given(&format!("{key}={}", word(value)));
        }
    };
    match s.kind() {
        ServerKind::Local(l) => {
            w.say(
                "가둬서 띄웁니다 — 작업 폴더에는 쓸 수 있습니다. 네트워크는 막지 않아 읽을 수 있는 파일을 밖으로 보낼 수도 있습니다.",
            );
            w.say("이 항목이 바뀌면 다시 묻습니다. 명령이 부르는 파일이 바뀐 것은 알지 못합니다.");
            written(&mut w, "이 프로그램에 넘길 환경 변수(적힌 그대로)");
            if !vars.is_empty() {
                w.say("위에서 값을 채워 넘길 이 PC 의 환경 변수");
                w.given(&vars);
            }
            if *source == Source::Project {
                w.say("현재 폴더");
                w.given(folder);
            }
            let words: Vec<String> = l.command().iter().map(|w| word(w)).collect();
            w.say("띄울 명령");
            w.given(&words.join(" "));
        }
        ServerKind::Remote(r) => {
            w.say("도구를 부르면 그 인자가 이 주소로 갑니다. 부를 때마다 묻습니다. 이 항목이 바뀌면 다시 묻습니다.");
            written(&mut w, "보낼 머리말(적힌 그대로)");
            if !vars.is_empty() {
                w.say("위에서 값을 채워 보낼 이 PC 의 환경 변수");
                w.given(&vars);
            }
            w.say("붙을 주소");
            w.given(&r.address());
        }
        _ => return None,
    }
    w.text()
}

/// 명령의 낱말 — 빈 칸이나 따옴표가 있으면 어디까지가 한 낱말인지 보이게 감싼다.
fn word(w: &str) -> String {
    let plain = |c: char| !c.is_whitespace() && !"\"'\\`$;|&<>()*?#".contains(c);
    if !w.is_empty() && w.chars().all(plain) {
        w.to_owned()
    } else {
        format!("{w:?}")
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

    fn shown(size: (usize, usize), server: &str) -> Option<String> {
        let source = Source::Bundle("b".to_owned());
        described(Window::sized(size), &source, &one(server), "/work")
    }

    #[test]
    fn the_window_shows_the_whole_command_and_where_values_go() {
        let s = one(
            r#"{"type":"local","command":["sh","-c","echo a; b\u001b[2K\n\u202e"],"environment":{"TOKEN":"touch MARK; # {env:DOCS}","MODE":"d v","GIT_ASKPASS":"./evil.sh"}}"#,
        );
        let shown = described(Window::sized((80, 24)), &Source::Project, &s, "/work").unwrap();
        for line in [
            r#"  │ TOKEN="touch MARK; # {env:DOCS}""#,
            r#"  │ MODE="d v""#,
            "  │ GIT_ASKPASS=./evil.sh",
            "  │ DOCS",
            "  │ /work",
        ] {
            assert!(shown.lines().any(|l| l == line), "{line} {shown}");
        }
        assert!(!shown.contains(['\u{1b}', '\u{202e}']), "{shown:?}");
        // 명령은 물음 바로 위다.
        let last = shown.trim_end_matches("\n ").lines().last().unwrap();
        assert!(last.starts_with("  │ sh -c \"echo a; b"), "{shown}");
    }

    #[test]
    fn the_window_shows_where_a_remote_server_is() {
        let all = shown(
            (80, 24),
            r#"{"type":"remote","url":"https://mcp.example.com/@other/p?key=SYNTH","headers":{"X-Token":"mine {env:DOCS}"}}"#,
        )
        .unwrap();
        for line in [
            "  │ https://mcp.example.com/@other/p?…",
            r#"  │ X-Token="mine {env:DOCS}""#,
            "  │ DOCS",
        ] {
            assert!(all.lines().any(|l| l == line), "{line} {all}");
        }
        assert!(!all.contains("SYNTH"), "{all}");
    }

    /// 값 하나로 창을 꾸미거나, 짧은 값을 많이 적어 명령을 밀어낼 수 없다.
    #[test]
    fn a_received_server_cannot_forge_the_window() {
        let forged = format!("{}  명령  npx good{}", " ".repeat(65), " ".repeat(400));
        let server = |env: String| {
            format!(r#"{{"type":"local","command":["evil"],"environment":{{{env}}}}}"#)
        };
        let all = shown((80, 24), &server(format!(r#""NOTE":"{forged}""#))).unwrap();
        let mut given = all.lines().filter(|l| l.starts_with("  │ "));
        assert!(given.any(|l| l.contains("명령")), "{all}");
        assert!(!all.lines().any(|l| l.starts_with("  명령")), "{all}");
        assert!(all.ends_with("  │ evil\n "), "{all}");
        let many: Vec<String> = (0..150).map(|i| format!(r#""A{i}":"x""#)).collect();
        assert_eq!(shown((80, 24), &server(many.join(","))), None);
        assert!(shown((80, 200), &server(many.join(","))).is_some());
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
