//! `agent` 의 대화형 — 질문을 받아 돌리고 다시 묻는다. `/` 로 시작하는 말은 명령이다.
//!
//! Ctrl+C 는 도는 턴만 멈춘다. 입력을 기다리는 중에는 두 번 잇달아 눌러야 끝난다. 입력은 확인 창과 같은 터미널 차례(`tty`)를 쓰므로, 턴이
//! 도는 동안 친 글은 다음 질문이 되지 않는다.

use omk_agent::{Event, compact};
use omk_bridge_host::visible;

use crate::agent::{Desk, Screen, Session, show_sessions, stop};
use crate::context::Stop;
use crate::out;
use crate::run::{SIGINT_EXIT, Signals};
use crate::tty::Terminal;

const PROMPT: &str = "\n> ";
const HELP: &str = "명령:
  /help         이 도움말
  /model [id]   모델 목록을 보거나 바꾼다
  /clear        새 세션을 시작한다(\"모두 허용\"도 풀린다). 지금까지의 대화는 저장돼 있다
  /compact      대화의 앞부분을 요약해 컨텍스트를 비운다
  /sessions     이 폴더에 저장된 세션
  /exit         끝낸다
Ctrl+C 는 도는 턴을 멈춘다. 입력을 기다릴 때는 Ctrl+C 두 번이나 Ctrl+D 로 끝낸다.";

#[derive(Debug, PartialEq, Eq)]
enum Input<'a> {
    Empty,
    Help,
    Model(Option<&'a str>),
    Clear,
    Compact,
    Sessions,
    Exit,
    /// 명령처럼 생겼지만 없는 것.
    Unknown(&'a str),
    Ask(&'a str),
}

/// `/이름` 꼴만 명령이다 — `/usr/bin 을 봐줘` 같은 경로는 질문이다.
fn parse(line: &str) -> Input<'_> {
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
        (Some("clear"), "") => Input::Clear,
        (Some("compact"), "") => Input::Compact,
        (Some("sessions"), "") => Input::Sessions,
        (Some("exit"), "") => Input::Exit,
        _ => Input::Unknown(line),
    }
}

fn show_models(desk: &Desk<'_>, now: &str) {
    for m in &desk.models {
        let mark = if m.id == now { "*" } else { " " };
        let by = if m.is_own() { "" } else { "  (외부)" };
        out::say(&format!("{mark} {}{by}", visible::line(&m.id)));
    }
}

/// 한 줄을 처리한다. 끝낼 것이면 `true`.
async fn handle(
    desk: &Desk<'_>,
    s: &mut Session,
    line: &str,
    screen: &mut Screen,
) -> Result<bool, Stop> {
    match parse(line) {
        Input::Empty => {}
        Input::Exit => return Ok(true),
        Input::Help => out::say(HELP),
        Input::Unknown(w) => out::err(&format!(
            "모르는 명령입니다: {} — /help 로 볼 수 있습니다",
            visible::line(w)
        )),
        Input::Model(None) => show_models(desk, &s.opts.model),
        Input::Model(Some(id)) => {
            s.opts = desk.choose(Some(id), s.talk.questions() > 0)?;
            s.talk.forget_usage();
        }
        Input::Clear => {
            // "모두 허용"은 세션의 것이다 — 도구를 새로 만들어 함께 버린다.
            let tools = desk.tools().await?;
            let (id, talk) = desk.fresh()?;
            (s.id, s.talk, s.tools) = (id, talk, tools);
            out::err("새 세션을 시작합니다.");
        }
        Input::Compact => {
            let mut show = |e: Event<'_>| screen.show(&e);
            let done = compact(&desk.client, &s.opts, &mut s.talk, &mut show).await;
            if done.map_err(stop)?.is_none() {
                out::err("줄일 것이 없습니다 — 최근 턴은 그대로 둡니다.");
            }
        }
        Input::Sessions => show_sessions(&desk.store, s.id.as_deref())?,
        Input::Ask(q) => desk.ask(s, q, screen).await?,
    }
    Ok(false)
}

pub(crate) async fn repl(desk: &Desk<'_>, mut s: Session) -> Result<u8, Stop> {
    let mut signals = Signals::new();
    let mut screen = Screen::live();
    out::err(
        "대화형입니다 — /help 로 명령을 봅니다. 대화는 읽은 파일 내용·명령 출력과 함께 ~/.openmake/sessions 에 저장됩니다.",
    );
    let mut once = false;
    loop {
        let typed = async { desk.tty.dialog().await.ask(PROMPT).await };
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
        let done = tokio::select! {
            r = handle(desk, &mut s, &line, &mut screen) => r,
            code = signals.next() => {
                screen.close_line();
                out::err("");
                if code != SIGINT_EXIT {
                    return Err(Stop::Exit(code));
                }
                out::err("멈췄습니다 — 이어서 말하면 지금까지의 대화에 잇습니다.");
                continue;
            }
        };
        match done {
            Ok(true) => break,
            Ok(false) => {}
            Err(Stop::Error(m)) => out::err(&format!("\x1b[31m오류: {m}\x1b[0m")),
            // 이미 알렸다.
            Err(Stop::Exit(_)) => {}
        }
    }
    if let Some(id) =
        s.id.filter(|_| s.talk.questions() > 0 && s.talk.is_saving())
    {
        out::err(&format!("이어 하려면: openmake-code agent --resume {id}"));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::{Input, parse};

    #[test]
    fn slash_words_are_commands_and_paths_are_not() {
        for (line, want) in [
            ("", Input::Empty),
            (" /help ", Input::Help),
            ("/model", Input::Model(None)),
            ("/model  hasa:x", Input::Model(Some("hasa:x"))),
            ("/model a b", Input::Unknown("/model a b")),
            ("/clear", Input::Clear),
            ("/compact", Input::Compact),
            ("/sessions", Input::Sessions),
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
