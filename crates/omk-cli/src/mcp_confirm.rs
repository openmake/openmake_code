//! MCP 도구 호출의 확인 창 — 어느 서버의 어떤 도구에 무엇을 보내는지 보인 뒤 묻는다. 서버가 붙인 설명과 `readOnlyHint` 는 보이지 않는다 —
//! 서버의 주장이라 판단의 근거가 아니다.

use omk_agent::{McpAnswer, McpCall};
use omk_bridge_host::visible;

use crate::confirm::from;
use crate::text::{head16, len16};
use crate::tty::{Terminal, Tty};

/// 먼저 보이는 줄 수와 글자 수 — 넘으면 전체 보기(v)를 안내한다.
const PREVIEW_LINES: usize = 40;
const PREVIEW_CHARS: usize = 2000;

/// 인자의 앞부분과, 잘렸는지.
fn preview(all: &str) -> (String, bool) {
    let head: Vec<&str> = all.split('\n').take(PREVIEW_LINES).collect();
    let head = head.join("\n");
    let cut = head.len() < all.len() || len16(&head) > PREVIEW_CHARS;
    (head16(&head, PREVIEW_CHARS), cut)
}

/// 묻는 글 — `shown` 은 인자 전체이거나 그 앞부분이다.
fn described(c: &McpCall, shown: &str, subagent: Option<&str>) -> String {
    let free = if c.isolated == Some(false) {
        " (격리 없음 — 이 PC 에서 사용자와 같은 권한으로 돕니다)"
    } else {
        ""
    };
    format!(
        "\x1b[33m⚠ {}에이전트가 MCP 도구를 부르려 합니다\x1b[0m\n  서버: {}{free}\n  도구: {}\n  인자:\n{}",
        from(subagent),
        visible::line(&c.server),
        visible::line(&c.tool),
        visible::numbered(shown, c.arguments.split('\n').count(), visible::command)
    )
}

/// 전체 화면의 확인 창에 보일 글 — 자르지 않은 전문이다.
pub(crate) fn whole(c: &McpCall, subagent: Option<&str>) -> String {
    described(c, &c.arguments, subagent)
}

pub(crate) async fn ask(tty: &Tty, call: &McpCall, subagent: Option<&str>) -> McpAnswer {
    ask_on(&mut tty.dialog().await, call, subagent).await
}

async fn ask_on(term: &mut impl Terminal, c: &McpCall, subagent: Option<&str>) -> McpAnswer {
    if !term.interactive() {
        return McpAnswer::No;
    }
    let lines = c.arguments.split('\n').count();
    let (shown, cut) = preview(&c.arguments);
    term.say(&format!("\n{}", described(c, &shown, subagent)));
    if cut {
        term.say(&format!(
            "  \x1b[33m… 전체 {lines}줄 중 앞부분만 표시 (v=전체 보기)\x1b[0m"
        ));
    }
    let more = if cut { " / v=전체 보기" } else { "" };
    let question = format!("  y=허용 / a=이 세션 동안 이 도구 / n=거부{more}: ");
    loop {
        // 입력이 끝났으면 답할 사람이 없다 — 거부.
        let Some(a) = term.ask(&question).await else {
            return McpAnswer::No;
        };
        return match a.to_lowercase().as_str() {
            "v" if cut => {
                term.say(&format!(
                    "\n{}\n",
                    visible::numbered(&c.arguments, lines, visible::command)
                ));
                continue;
            }
            "y" | "yes" => McpAnswer::Yes,
            "a" => McpAnswer::Always,
            _ => McpAnswer::No,
        };
    }
}

#[cfg(test)]
mod tests {
    use omk_agent::{McpAnswer, McpCall};

    use super::ask_on;
    use crate::pending::testing::{FakeTerm, run};

    fn call(arguments: &str) -> McpCall {
        McpCall {
            server: "files".into(),
            tool: "rm".into(),
            arguments: arguments.into(),
            isolated: Some(true),
        }
    }

    #[test]
    fn what_is_sent_is_shown_and_only_y_and_a_allow() {
        for (input, want) in [
            ("Y", McpAnswer::Yes),
            ("a", McpAnswer::Always),
            ("", McpAnswer::No),
            ("v", McpAnswer::No),
            ("ㅛ", McpAnswer::No),
        ] {
            let mut t = FakeTerm::new(&[input]);
            let got = run(ask_on(
                &mut t,
                &call("{\n  \"p\": \"a\u{202e}\u{1b}[2K\"\n}"),
                Some("general"),
            ));
            assert_eq!(got, want, "{input}");
            assert_eq!(
                t.said,
                [
                    "\n\x1b[33m⚠ [하위 에이전트가 요청: general] 에이전트가 MCP 도구를 부르려 합니다\x1b[0m\n  서버: files\n  도구: rm\n  인자:\n  1 │ {\n  2 │   \"p\": \"a\x1b[7m\\u{202e}\\x1b\x1b[27m[2K\"\n  3 │ }"
                ]
            );
        }
        let mut t = FakeTerm::new(&[]);
        assert_eq!(run(ask_on(&mut t, &call("{}"), None)), McpAnswer::No);
        assert!(!t.said[0].contains("하위"));
        // 가두지 않은 서버는 그렇다고 알린다.
        let free = McpCall {
            isolated: Some(false),
            ..call("{}")
        };
        let mut t = FakeTerm::new(&["y"]);
        assert_eq!(run(ask_on(&mut t, &free, None)), McpAnswer::Yes);
        assert!(t.said[0].contains("서버: files (격리 없음"), "{:?}", t.said);
        let mut t = FakeTerm::new(&["y"]);
        t.tty = false;
        assert_eq!(run(ask_on(&mut t, &call("{}"), None)), McpAnswer::No);
    }

    #[test]
    fn long_arguments_say_they_are_cut_and_v_shows_all() {
        for long in [
            format!("{}끝", "가".repeat(3000)),
            format!("{}끝", "x\n".repeat(50)),
        ] {
            let mut t = FakeTerm::new(&["v", "y"]);
            assert_eq!(run(ask_on(&mut t, &call(&long), None)), McpAnswer::Yes);
            assert!(!t.said[0].contains('끝') && t.said[1].contains("앞부분만"));
            assert!(t.said[2].contains('끝'));
        }
    }
}
