//! `agent` 의 대화형 — 질문을 받아 돌리고 다시 묻는다. `/` 로 시작하는 말은 명령이다.
//!
//! Ctrl+C 는 도는 턴만 멈춘다. 입력을 기다리는 중에는 두 번 잇달아 눌러야 끝난다. 입력은 확인 창과 같은 터미널 차례(`tty`)를 쓰므로, 턴이
//! 도는 동안 친 글은 다음 질문이 되지 않는다.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use omk_agent::{Access, Began, Event, Received, compact};
use omk_bridge_host::visible;

use crate::agent::{Desk, Session, find_sessions, mcp_line, show_sessions};
use crate::context::Stop;
use crate::run::{SIGINT_EXIT, Signals};
use crate::screen::{Progress, Screen, todo_lines};
use crate::sessions::unix_now;
use crate::tty::Terminal;
use crate::tty::Tty;
use crate::{open_url, out, text, undo};

const PROMPT: &str = "\n> ";
const PLAN_PROMPT: &str = "\n계획> ";
pub(crate) const PLANNING: &str =
    "계획 모드입니다 — 읽기만 하고 고치거나 실행하지 않습니다. /build 로 돌아옵니다.";
const HELP: &str = "명령:
  /help         이 도움말
  /model [id]   모델 목록을 보거나 바꾼다
  /plan         계획 모드 — 읽기 전용 도구만 쓴다
  /build        계획 모드를 끝낸다
  /mcp          MCP 서버의 상태와 도구 수
  /clear        새 세션을 시작한다(\"모두 허용\"도 풀린다). 지금까지의 대화는 저장돼 있다
  /compact      대화의 앞부분을 요약해 컨텍스트를 비운다
  /sessions [말]  이 폴더에 저장된 세션. 말을 적으면 질문과 답에서 찾는다
  /provider     지금 연결과 저장된 제공자
  /undo         마지막 질문에서 바뀐 파일을 되돌린다(셸 명령이 바꾼 것은 못 한다)
  /redo         되돌린 것을 다시 한다
  /diff [all]   마지막 질문에서(all: 이 세션에서) 바뀐 파일의 차이
  /skills       설치된 스킬
  /todo         모델이 적은 할 일
  /servers      모델이 띄운 서버. /servers stop <이름> 은 끝낸다
  /open [주소|파일]  띄운 서버의 주소나, 이 PC 의 주소·폴더 안 파일을 연다
  /exit         끝낸다
  그 밖에 ~/.openmake/commands/<이름>.md 와, 허락한 폴더·꾸러미의 명령을 /<이름> 으로 부른다
Ctrl+C 는 도는 턴을 멈춘다. 입력을 기다릴 때는 Ctrl+C 두 번이나 Ctrl+D 로 끝낸다.";

/// 전체 화면의 자동완성에 보이는 명령과 짧은 설명 — `HELP` 와 같은 것이어야 한다(시험이 본다).
pub(crate) const COMMANDS: [(&str, &str); 17] = [
    ("/help", "명령 목록"),
    ("/model", "모델 목록을 보거나 바꾼다"),
    ("/plan", "계획 모드 — 읽기만 한다"),
    ("/build", "계획 모드를 끝낸다"),
    ("/mcp", "MCP 서버의 상태"),
    ("/clear", "새 세션을 시작한다"),
    ("/compact", "앞부분을 요약해 컨텍스트를 비운다"),
    (
        "/sessions",
        "이 폴더에 저장된 세션. /sessions <말> 은 찾는다",
    ),
    ("/provider", "지금 연결과 저장된 제공자"),
    ("/undo", "마지막 질문에서 바뀐 파일을 되돌린다"),
    ("/redo", "되돌린 것을 다시 한다"),
    ("/diff", "바뀐 파일의 차이"),
    ("/todo", "모델이 적은 할 일"),
    ("/skills", "설치된 스킬"),
    ("/servers", "띄운 서버. /servers stop <이름> 은 끝낸다"),
    ("/open", "띄운 서버의 주소를 연다. /open <주소나 파일>"),
    ("/exit", "끝낸다"),
];
pub(crate) const STOPPED: &str = "멈췄습니다 — 이어서 말하면 지금까지의 대화에 잇습니다.";
pub(crate) const WELCOME: &str = "대화형입니다 — /help 로 명령을 봅니다. 대화는 읽은 파일 내용·명령 출력과 함께 ~/.openmake/sessions 에 저장됩니다.";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Input<'a> {
    Empty,
    Help,
    Model(Option<&'a str>),
    Plan,
    Build,
    Mcp,
    Clear,
    Compact,
    Sessions,
    FindSessions(&'a str),
    Provider,
    Skills,
    Undo,
    Redo,
    Diff(bool),
    Todo,
    Servers,
    StopServer(&'a str),
    Open(&'a str),
    Exit,
    /// 명령처럼 생겼지만 없는 것.
    Unknown(&'a str),
    Ask(&'a str),
}

/// `/이름` 꼴만 명령이다 — `/usr/bin 을 봐줘` 같은 경로는 질문이다.
pub(crate) fn parse(line: &str) -> Input<'_> {
    let line = line.trim();
    if line.is_empty() {
        return Input::Empty;
    }
    let (word, rest) = line
        .split_once(char::is_whitespace)
        .map_or((line, ""), |(w, r)| (w, r.trim()));
    let name = word.strip_prefix('/').filter(|n| !n.contains('/'));
    match (name, rest) {
        (None, _) => Input::Ask(line),
        (Some("model"), "") => Input::Model(None),
        (Some("model"), id) if !id.contains(char::is_whitespace) => Input::Model(Some(id)),
        (Some("help"), "") => Input::Help,
        (Some("plan"), "") => Input::Plan,
        (Some("build"), "") => Input::Build,
        (Some("mcp"), "") => Input::Mcp,
        (Some("clear"), "") => Input::Clear,
        (Some("compact"), "") => Input::Compact,
        (Some("sessions"), "") => Input::Sessions,
        (Some("sessions"), words) => Input::FindSessions(words),
        (Some("provider"), _) => Input::Provider,
        (Some("skills"), "") => Input::Skills,
        (Some("undo"), "") => Input::Undo,
        (Some("redo"), "") => Input::Redo,
        (Some("diff"), "") => Input::Diff(false),
        (Some("diff"), "all") => Input::Diff(true),
        (Some("todo"), "") => Input::Todo,
        (Some("servers"), "") => Input::Servers,
        (Some("servers"), rest) => match rest.split_once(char::is_whitespace) {
            Some(("stop", name)) if !name.trim().is_empty() => Input::StopServer(name.trim()),
            _ => Input::Unknown(line),
        },
        (Some("open"), rest) => Input::Open(rest),
        (Some("exit"), "") => Input::Exit,
        _ => Input::Unknown(line),
    }
}

/// 서버 하나 — 이름, 상태, 주소, 명령. 이름과 명령은 모델이 정한 글이다.
fn server_line(s: &omk_agent::ServerStatus) -> String {
    let state = match (s.exited, s.pid) {
        (Some(code), _) => format!("끝남({code})"),
        (None, Some(pid)) => format!("도는 중 pid {pid}"),
        (None, None) => "도는 중".to_owned(),
    };
    let urls: Vec<String> = s.urls.iter().map(|u| visible::line(&u.url)).collect();
    let urls = match urls.is_empty() {
        true => "주소를 찾지 못함".to_owned(),
        false => urls.join(" "),
    };
    let wide = if s.exposed {
        " (같은 망에서도 보임)"
    } else {
        ""
    };
    format!(
        "{}  {state}  {urls}{wide}  {}",
        visible::line(&s.name),
        visible::line(&text::head16(&text::one_line(&s.command), 80))
    )
}

fn show_models(desk: &Desk<'_>, now: &str) {
    for m in &desk.models {
        let mark = if m.id == now { "*" } else { " " };
        let by = if desk.link.is_direct() || m.is_own() {
            ""
        } else {
            "  (외부)"
        };
        out::say(&format!("{mark} {}{by}", visible::line(&m.id)));
    }
}

/// 이 질문만 다른 범위로 돌린다. Ctrl+C 는 질문을 도중에 버리므로 되돌리는 일은 `Drop` 이 한다 — 계획 모드가 풀린 채로 남지 않는다.
struct Scoped<'a> {
    s: &'a mut Session,
    before: Access,
}

impl<'a> Scoped<'a> {
    fn enter(s: &'a mut Session, mode: Option<Access>) -> Scoped<'a> {
        let before = s.opts.access;
        let scoped = Scoped { s, before };
        scoped.s.set_access(mode.unwrap_or(before));
        scoped
    }
}

impl Drop for Scoped<'_> {
    fn drop(&mut self) {
        self.s.set_access(self.before);
    }
}

/// 한 줄을 처리한다. 끝낼 것이면 `true`.
pub(crate) async fn handle(
    desk: &Desk<'_>,
    s: &mut Session,
    line: &str,
    screen: &mut dyn Progress,
) -> Result<bool, Stop> {
    // 앞의 질문이 보내기 전에 멈췄으면 그 표시가 남아 있다.
    s.talk.set_received(None);
    match parse(line) {
        Input::Open(arg) => {
            let servers = s.tools.servers().await;
            let (name, what) = match wish(arg, &servers) {
                Wish::Url(url) => {
                    let what = open_url::url(&url);
                    (url, what)
                }
                Wish::File(name) => {
                    // 이름은 그림인데 스크립트를 가리키는 링크가 있을 수 있어 실제 경로로 가른다.
                    let real = s.tools.real_file(&name).await;
                    let what = real.and_then(|p| desk.shelf.file(&p, open_url::here()));
                    (name, what)
                }
                Wish::Refused(why) => (String::new(), Err(why.to_owned())),
            };
            let open = |t| match open_url::open(&t) {
                Ok(()) => Ok(t),
                Err(why) => Err(format!("{why} — 직접 여세요: {name}")),
            };
            match what.and_then(open) {
                Ok(t) => {
                    let copied = match t {
                        open_url::Target::Copy(_) => " (읽기만 되는 복사본)",
                        _ => "",
                    };
                    out::say(&format!("열었습니다: {}{copied}", visible::line(&name)));
                }
                Err(why) => out::err(&visible::line(&why)),
            }
        }
        Input::Empty => {}
        Input::Exit => return Ok(true),
        Input::Help => out::say(HELP),
        Input::Skills => {
            if !desk.skills_on() {
                out::say("스킬 도구가 꺼져 있습니다 — agent.json 의 tools.skill 로 켭니다");
            } else if desk.gathered.skills.is_empty() {
                out::say("스킬이 없습니다 — ~/.agents/skills 나 ~/.claude/skills 에 둡니다");
            }
            for skill in &desk.gathered.skills {
                let origin = match skill.origin {
                    omk_agent::Origin::User => "사용자",
                    omk_agent::Origin::Bundle => "꾸러미",
                    omk_agent::Origin::Project => "프로젝트",
                };
                out::say(&format!(
                    "{} ({origin}) — {}",
                    visible::line(&skill.id),
                    visible::line(&skill.description)
                ));
            }
        }
        Input::Unknown(w) => {
            let (word, rest) = w
                .split_once(char::is_whitespace)
                .map_or((w, ""), |(a, b)| (a, b.trim_start()));
            let name = word.strip_prefix('/').unwrap_or(word);
            match desk.gathered.commands.iter().find(|c| c.name == name) {
                Some(command) => {
                    if crate::commands::has_shell(&command.template) {
                        out::err("이 명령의 !`…` 는 실행하지 않고 글자 그대로 둡니다");
                    }
                    let question = crate::commands::expand(&command.template, rest);
                    out::say(&visible::line(&question));
                    let from = command.place.clone().map(|place| Received {
                        place,
                        typed: Some(w.to_owned()),
                    });
                    s.talk.set_received(from);
                    let scoped = Scoped::enter(s, command.mode);
                    if scoped.s.opts.access == Access::Full && scoped.before == Access::ReadOnly {
                        out::err(
                            "이 명령은 계획 모드 밖에서 돕니다 — 이 질문만 고치고 실행할 수 있습니다.",
                        );
                    }
                    desk.ask(scoped.s, &question, Began::at(unix_now()), screen)
                        .await?;
                }
                None => out::err(&format!(
                    "모르는 명령입니다: {} — /help 로 볼 수 있습니다",
                    visible::line(w)
                )),
            }
        }
        Input::Model(None) => show_models(desk, &s.opts.model),
        Input::Model(Some(id)) => {
            desk.choose(&mut s.opts, Some(id), s.talk.questions() > 0)
                .await?;
            s.talk.forget_usage();
        }
        Input::Plan | Input::Build => {
            let plan = parse(line) == Input::Plan;
            s.set_access(if plan { Access::ReadOnly } else { Access::Full });
            out::err(if plan {
                PLANNING
            } else {
                "계획 모드를 끝냈습니다 — 고치고 실행할 수 있습니다."
            });
        }
        Input::Mcp => {
            let all = desk.mcp.status();
            if all.is_empty() {
                out::say("설정된 MCP 서버가 없습니다(~/.openmake/agent.json 의 mcp.servers).");
            }
            for m in &all {
                out::say(&mcp_line(m));
            }
        }
        Input::Clear => {
            // 새 id와 새 저장소를 먼저 만들고 도구를 만든다 — 변경이 새 세션의 저장소에 간다.
            let (id, talk) = desk.fresh()?;
            let (kept, question) = desk.undo_of(id.as_deref());
            let tools = desk.tools(Arc::clone(&kept), Arc::clone(&question)).await?;
            s.opts.instructions = desk.guide(&tools).await;
            (s.id, s.talk, s.tools) = (id, talk, tools);
            (s.undo, s.question) = (kept, question);
            s.undone_note = None;
            out::err("새 세션을 시작합니다.");
        }
        what @ (Input::Undo | Input::Redo) => {
            if !s.undo_told {
                s.undo_told = true;
                out::err("셸 명령이 바꾼 것은 되돌리지 못합니다.");
            }
            for line in undo::run(s, what == Input::Redo).await {
                out::say(&line);
            }
        }
        Input::Todo => {
            if s.talk.todos().is_empty() {
                out::say("적어 둔 할 일이 없습니다.");
            }
            for line in todo_lines(s.talk.todos()) {
                out::say(&line);
            }
        }
        Input::Servers => {
            let all = s.tools.servers().await;
            if all.is_empty() {
                out::say("띄운 서버가 없습니다.");
            }
            for server in &all {
                out::say(&server_line(server));
            }
        }
        Input::StopServer(name) => match s.tools.stop_server(name).await {
            Ok(()) => out::say(&format!("서버 {} 를 끝냈습니다.", visible::line(name))),
            Err(why) => out::err(&visible::line(&why)),
        },
        Input::Diff(all) => {
            for line in undo::diff(s, all).await {
                out::say(&line);
            }
        }
        Input::Compact => {
            let mut show = |e: Event<'_>| screen.show(&e);
            let done = compact(&desk.client, &s.tools, &s.opts, &mut s.talk, &mut show).await;
            if done.map_err(|e| desk.stop(e, &s.opts.model))?.is_none() {
                out::err("줄일 것이 없습니다 — 최근 턴은 그대로 둡니다.");
            }
        }
        Input::Sessions => {
            show_sessions(&desk.store, s.id.as_deref(), &|t| s.tools.clean(t))?;
        }
        Input::FindSessions(words) => {
            let hide = |t: &str| s.tools.clean(t);
            if let Some(id) = find_sessions(&desk.store, words, s.id.as_deref(), &hide)? {
                out::say(&format!(
                    "이어 열려면 이 폴더에서: openmake-code agent --resume {id}"
                ));
            }
        }
        Input::Provider => out::say(&desk.provider_lines()),
        Input::Ask(q) => desk.ask(s, q, Began::at(unix_now()), screen).await?,
    }
    Ok(false)
}

/// 끊기거나 오류로 끝난 질문이 바꾼 파일이 있으면 알린다.
pub(crate) fn tell_left(s: &Session, before: usize) {
    if let Some(l) = undo::left_behind(s, before) {
        out::err(&l);
    }
}

pub(crate) async fn repl(desk: &Desk<'_>, tty: &Tty, mut s: Session) -> Result<u8, Stop> {
    let mut signals = Signals::new();
    let mut screen = Screen::live();
    out::err(WELCOME);
    if s.opts.access == Access::ReadOnly {
        out::err(PLANNING);
    }
    let mut once = false;
    loop {
        let prompt = match s.opts.access {
            Access::ReadOnly => PLAN_PROMPT,
            Access::Full => PROMPT,
        };
        let typed = async { tty.dialog().await.ask(prompt).await };
        let line = tokio::select! {
            l = typed => l,
            code = signals.next() => {
                out::say("");
                if code != SIGINT_EXIT {
                    return Err(Stop::Exit(code));
                }
                if std::mem::replace(&mut once, true) {
                    break;
                }
                out::err("한 번 더 누르면 끝냅니다.");
                continue;
            }
        };
        once = false;
        let Some(line) = line else {
            out::say("");
            break;
        };
        let before = s.question.load(Ordering::SeqCst);
        let done = tokio::select! {
            r = handle(desk, &mut s, &line, &mut screen) => r,
            code = signals.next() => {
                screen.close_line();
                out::err("");
                if code != SIGINT_EXIT {
                    return Err(Stop::Exit(code));
                }
                out::err(STOPPED);
                tell_left(&s, before);
                continue;
            }
        };
        match done {
            Ok(true) => break,
            Ok(false) => {}
            Err(Stop::Error(m)) => {
                out::err(&format!("\x1b[31m오류: {m}\x1b[0m"));
                tell_left(&s, before);
            }
            // 이미 알렸다.
            Err(Stop::Exit(_)) => {}
        }
    }
    farewell(&s);
    Ok(0)
}

/// 저장된 대화면 잇는 방법을 알린다.
pub(crate) fn farewell(s: &Session) {
    if let Some(id) = &s.id
        && s.talk.questions() > 0
        && s.talk.is_saving()
    {
        out::err(&format!("이어 하려면: openmake-code agent --resume {id}"));
    }
}

#[cfg(test)]
mod tests {
    use super::{COMMANDS, HELP, Input, parse};

    #[test]
    fn completed_commands_are_the_ones_in_the_help() {
        for (name, _) in COMMANDS {
            assert!(HELP.contains(&format!("\n  {name} ")), "{name}");
            assert!(!matches!(parse(name), Input::Unknown(_)), "{name}");
        }
        assert_eq!(HELP.matches("\n  /").count(), COMMANDS.len());
    }

    #[test]
    fn slash_words_are_commands_and_paths_are_not() {
        for (line, want) in [
            ("", Input::Empty),
            (" /help ", Input::Help),
            ("/model", Input::Model(None)),
            ("/model  hasa:x", Input::Model(Some("hasa:x"))),
            ("/model a b", Input::Unknown("/model a b")),
            ("/plan", Input::Plan),
            ("/plan 고쳐", Input::Unknown("/plan 고쳐")),
            ("/build", Input::Build),
            ("/mcp", Input::Mcp),
            ("/clear", Input::Clear),
            ("/compact", Input::Compact),
            ("/sessions", Input::Sessions),
            ("/sessions  로그인 오류", Input::FindSessions("로그인 오류")),
            ("/provider", Input::Provider),
            ("/provider local", Input::Provider),
            ("/undo", Input::Undo),
            ("/redo", Input::Redo),
            ("/diff", Input::Diff(false)),
            ("/diff all", Input::Diff(true)),
            ("/diff x", Input::Unknown("/diff x")),
            ("/todo", Input::Todo),
            ("/servers", Input::Servers),
            ("/servers stop web", Input::StopServer("web")),
            ("/servers stop", Input::Unknown("/servers stop")),
            ("/servers web", Input::Unknown("/servers web")),
            ("/open", Input::Open("")),
            ("/open a b.html", Input::Open("a b.html")),
            ("/exit", Input::Exit),
            ("/exit 지금", Input::Unknown("/exit 지금")),
            ("/quit", Input::Unknown("/quit")),
            ("/", Input::Unknown("/")),
            ("/usr/bin 을 봐줘", Input::Ask("/usr/bin 을 봐줘")),
            ("고쳐 /exit", Input::Ask("고쳐 /exit")),
        ] {
            assert_eq!(parse(line), want, "{line}");
        }
    }
}

/// 무엇을 열지 — 주소 / 파일 이름 / 거절 글.
#[derive(Debug, PartialEq, Eq)]
enum Wish {
    Url(String),
    File(String),
    Refused(&'static str),
}

/// 인자가 없으면 도는 서버의 첫 이 PC 주소다.
fn wish(arg: &str, servers: &[omk_agent::ServerStatus]) -> Wish {
    let arg = arg.trim();
    if arg.is_empty() {
        let first = servers
            .iter()
            .filter(|s| s.exited.is_none())
            .flat_map(|s| s.urls.iter())
            .find(|u| u.loopback);
        return first.map_or(Wish::Refused("열 주소가 없습니다"), |u| {
            Wish::Url(u.url.clone())
        });
    }
    let lower = arg.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Wish::Url(arg.to_owned());
    }
    // `file:`·`javascript:` 따위. 한 글자는 Windows 의 드라이브다.
    let scheme = arg.split_once(':').map_or("", |(s, _)| s);
    if scheme.len() > 1
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    {
        return Wish::Refused(open_url::NOT_HERE);
    }
    match open_url::shows(arg) {
        true => Wish::File(arg.to_owned()),
        false => Wish::Refused(open_url::NOT_SHOWN),
    }
}

#[cfg(test)]
mod open_tests {
    use omk_agent::{FoundUrl, ServerStatus};

    use super::{Wish, wish};
    use crate::open_url::NOT_SHOWN;

    fn server(url: &str, loopback: bool, exited: Option<i32>) -> ServerStatus {
        ServerStatus {
            name: "web".into(),
            command: "x".into(),
            pid: Some(1),
            urls: vec![FoundUrl {
                url: url.into(),
                loopback,
            }],
            exposed: false,
            exited,
        }
    }

    #[test]
    fn only_addresses_and_things_to_look_at_are_opened() {
        let none = Wish::Refused("열 주소가 없습니다");
        assert_eq!(wish("", &[]), none);
        let all = [
            server("http://localhost:1/", true, Some(0)),
            server("http://192.0.2.1:2/", false, None),
        ];
        assert_eq!(wish(" ", &all), none);
        let up = server("http://localhost:3/", true, None);
        assert_eq!(wish("", &[up]), Wish::Url("http://localhost:3/".into()));
        // 다른 호스트는 `open_url::url` 이 거절한다.
        let far = "http://example.com/";
        assert_eq!(wish(far, &[]), Wish::Url(far.into()));
        assert_eq!(
            crate::open_url::url(far),
            Err(crate::open_url::NOT_HERE.to_owned())
        );
        for bad in ["file:///etc/passwd", "javascript:alert(1)", "x-app:go.html"] {
            assert_eq!(
                wish(bad, &[]),
                Wish::Refused(crate::open_url::NOT_HERE),
                "{bad}"
            );
        }
        assert_eq!(wish("a b.HTML", &[]), Wish::File("a b.HTML".into()));
        for bad in ["run.sh", "Makefile", "a.command", "b.html.app"] {
            assert_eq!(wish(bad, &[]), Wish::Refused(NOT_SHOWN), "{bad}");
        }
    }
}
