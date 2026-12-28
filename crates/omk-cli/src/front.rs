//! 로컬 에이전트가 허용을 묻는 자리 — 줄 단위 터미널이거나 전체 화면이다. 묻는 글과 무엇을 허용으로 보는지는 확인 창마다 하나씩 있는
//! 모듈(`confirm`·`change_confirm`·`mcp_confirm`)이 정한다.

use std::sync::Arc;

use omk_agent::{Change, ChangeAnswer, McpAnswer, McpCall};
use omk_bridge_core::exec::{ConfirmAnswer, ConfirmRequest};
use omk_desk::early::Early;
use omk_desk::front::{Asked, ExecMore, Front, Note, Notes};

use crate::tty::{self, Terminal, Tty};
use crate::tui::{self, Answer, Ask, Wire};
use crate::{change_confirm, confirm, mcp_confirm, out, window};

/// 줄 단위 터미널. 전체 화면을 쓰면 그 화면에 묻는 길도 쥔다.
#[derive(Clone)]
pub(crate) struct Screens {
    tty: Arc<Tty>,
    full: Option<Wire>,
}

impl Screens {
    pub(crate) fn lines(tty: &Arc<Tty>) -> Screens {
        Screens {
            tty: Arc::clone(tty),
            full: None,
        }
    }

    pub(crate) fn full(tty: &Arc<Tty>, wire: Wire) -> Screens {
        Screens {
            tty: Arc::clone(tty),
            full: Some(wire),
        }
    }
}

impl Front for Screens {
    fn can_ask(&self) -> bool {
        tty::interactive()
    }

    fn can_grant(&self) -> bool {
        self.can_ask()
    }

    fn exec(&self, req: ConfirmRequest, more: ExecMore) -> Asked<ConfirmAnswer> {
        let Screens { tty, full } = self.clone();
        Box::pin(async move {
            let subagent = more.subagent.as_deref();
            let note = more.skill.map(|s| s.told());
            let Some(wire) = full else {
                return confirm::ask(&tty, req, more.bulk, subagent, note).await;
            };
            let ask = Ask {
                what: confirm::whole(&req, subagent, note.as_deref()),
                yes: "실행",
                all: confirm::offers_all(&req, more.bulk).then_some("이 세션 동안 모두"),
            };
            match tui::ask(&wire, ask).await {
                Answer::Yes => ConfirmAnswer::Yes,
                Answer::All => ConfirmAnswer::All,
                Answer::No => ConfirmAnswer::No,
            }
        })
    }

    fn change(&self, change: Change, subagent: Option<String>) -> Asked<ChangeAnswer> {
        let Screens { tty, full } = self.clone();
        Box::pin(async move {
            let subagent = subagent.as_deref();
            let Some(wire) = full else {
                return change_confirm::ask(&tty, change, subagent).await;
            };
            let ask = Ask {
                what: change_confirm::described(&change, subagent),
                yes: "허용",
                all: Some("이 세션 동안 파일 변경 모두"),
            };
            match tui::ask(&wire, ask).await {
                Answer::Yes => ChangeAnswer::Yes,
                Answer::All => ChangeAnswer::All,
                Answer::No => ChangeAnswer::No,
            }
        })
    }

    fn mcp(&self, call: McpCall, subagent: Option<String>) -> Asked<McpAnswer> {
        let Screens { tty, full } = self.clone();
        Box::pin(async move {
            let subagent = subagent.as_deref();
            let Some(wire) = full else {
                return mcp_confirm::ask(&tty, &call, subagent).await;
            };
            let ask = Ask {
                what: mcp_confirm::whole(&call, subagent),
                yes: "허용",
                all: Some("이 세션 동안 이 도구"),
            };
            match tui::ask(&wire, ask).await {
                Answer::Yes => McpAnswer::Yes,
                Answer::All => McpAnswer::Always,
                Answer::No => McpAnswer::No,
            }
        })
    }

    fn early(&self, what: Early) -> Asked<Option<bool>> {
        let tty = Arc::clone(&self.tty);
        Box::pin(async move {
            let yes = match what {
                Early::Move(_) => "계속",
                Early::Project(_) | Early::Mcp(_) => "사용",
            };
            Some(early(&tty, &what.told(window::size())?, yes).await)
        })
    }

    fn abandoned(&self, error: &str) {
        confirm::abandoned(error);
    }
}

/// 알림을 표준 오류에 찍는다.
pub(crate) struct Printed;

impl Notes for Printed {
    fn say(&self, note: Note) {
        out::err(&note.said.text);
    }

    fn received(&self, text: &str) -> String {
        window::notice(text)
    }
}

/// 전체 화면이 뜨기 전의 물음(D22) — 어느 화면 방식이든 줄 단위로 묻는다.
/// `what`은 보일 글(이미 visible::line을 지난 것), 끝에 `  <yes>할까요? [y/N]: `를 붙여 묻는다.
/// 터미널이 아니면 묻지 않고 false. 입력이 끝났으면(EOF) false. `y`·`Y`·`yes`만 true.
pub(crate) async fn early(tty: &Tty, what: &str, yes: &str) -> bool {
    if !tty::interactive() {
        return false;
    }
    let mut dialog = tty.dialog().await;
    early_on(&mut dialog, what, yes).await
}

async fn early_on(term: &mut impl Terminal, what: &str, yes: &str) -> bool {
    if !term.interactive() {
        return false;
    }
    let Some(answer) = term.ask(&format!("{what}  {yes}할까요? [y/N]: ")).await else {
        return false;
    };
    matches!(answer.trim(), "y" | "Y" | "yes")
}

#[cfg(test)]
mod tests {
    use super::early_on;
    use crate::pending::testing::{FakeTerm, run};

    #[test]
    fn early_asks_once_and_only_yes_counts() {
        for (inputs, want) in [
            (&["y"][..], true),
            (&["Y"][..], true),
            (&["yes"][..], true),
            (&[""][..], false),
            (&["n"][..], false),
            (&["ㅛ"][..], false),
            (&[][..], false),
        ] {
            let mut term = FakeTerm::new(inputs);
            assert_eq!(
                run(early_on(&mut term, "명령을 실행합니다", "실행")),
                want,
                "{inputs:?}"
            );
            assert_eq!(term.asked, ["명령을 실행합니다  실행할까요? [y/N]: "]);
        }
        let mut term = FakeTerm::new(&["y"]);
        term.tty = false;
        assert!(!run(early_on(&mut term, "명령을 실행합니다", "실행")));
        assert!(term.asked.is_empty(), "터미널이 아니면 묻지 않는다");
    }
}
