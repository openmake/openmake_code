//! 실행 확인 창(코어의 비우회 관문 — 셸 명령, 샌드박스 없이 띄우는 개발 도구, 웹사이트에 파일 올리기) — 터미널이 아니면 거부한다. 자동 승인은 `OMK_BRIDGE_AUTO_APPROVE=1` 뿐이고 그 판정은 코어가 한다
//! (그때는 이 창을 부르지 않는다).

use omk_bridge_core::exec::{ConfirmAnswer, ConfirmKind, ConfirmRequest};
use omk_bridge_host::visible;
use omk_desk::ask::{self, Line, Place, Regain, What};
use tokio::sync::oneshot;

use crate::out;
use crate::text::len16;
use crate::tty::{self, Dialog, Terminal, Tty};

/// 먼저 보이는 명령 글자 수 — 넘으면 전체 보기(v)를 안내한다.
pub(crate) const PREVIEW_CHARS: usize = ask::COMMAND.chars;

/// 확인 창 제목.
fn title(what: What) -> &'static str {
    match what {
        What::Server => "에이전트가 계속 도는 서버를 띄우려 합니다",
        What::Command => "에이전트가 셸 명령을 실행하려 합니다",
        What::Tool => "에이전트가 개발 도구를 실행하려 합니다",
        What::Upload => "에이전트가 이 PC 의 파일을 웹사이트에 올리려 합니다",
    }
}

/// 여러 줄일 때 줄 수 앞에 붙는 이름.
fn label(kind: ConfirmKind) -> &'static str {
    match kind {
        ConfirmKind::Exec => "여러 줄 명령",
        ConfirmKind::Tool | ConfirmKind::Upload => "내용",
    }
}

/// 묻는 글. 한 줄이면 그대로, 여러 줄이면 줄 수를 알리고 줄마다 번호를 붙인다 — 앞줄이 화면 밖으로 밀려도 마지막 줄의 번호로 안다.
/// `lines` 는 명령 전체의 줄 수다(`shown` 은 앞부분만일 수 있다).
pub(crate) fn command(shown: &str, lines: usize, label: &str) -> String {
    if lines <= 1 {
        return visible::command(shown);
    }
    format!(
        "{label} ({lines}줄):\n{}",
        visible::numbered(shown, lines, visible::command)
    )
}

/// 선택지 줄과 일괄 승인(a) 여부. `bulk` 는 일괄 승인이 미치는 범위의 이름(`이 작업`·`이 세션`)이고, 코어가 받지 않으면
/// `None` 이다.
fn choices(task: Option<&str>, long: bool, cut: bool, bulk: Option<&str>) -> (String, bool) {
    let all = bulk.filter(|_| ask::offers_all(task, long, true));
    let line = match all {
        Some(span) => format!("y=실행 / a={span} 동안 모두 / n=거부"),
        None => "y=실행 / n=거부".to_owned(),
    };
    (
        format!("{line}{}", if cut { " / v=전체 보기" } else { "" }),
        all.is_some(),
    )
}

/// y·yes 는 이번 명령만, a 는 안내했을 때만 작업 동안 모두, 그 밖은 거부. `ans` 는 소문자.
fn answer(ans: &str, allow_all: bool) -> ConfirmAnswer {
    match ans {
        "a" if allow_all => ConfirmAnswer::All,
        "y" | "yes" => ConfirmAnswer::Yes,
        _ => ConfirmAnswer::No,
    }
}

/// 제목 앞에 붙는 표시 — 로컬 에이전트가 일을 맡긴 하위 에이전트가 묻는 것일 때.
pub(crate) fn from(subagent: Option<&str>) -> String {
    subagent.map_or(String::new(), |n| {
        format!("[하위 에이전트가 요청: {}] ", visible::line(n))
    })
}

/// 이 PC 에서 허용한 것을 가두지 못할 때 제목 바로 아래에 보이는 줄. 막을 수 없는 것을 막는 것처럼 보이지 않게, 허용하면 무엇을 읽을 수 있는지
/// 그대로 적는다. 격리를 되찾는 방법은 그것이 맞는 곳에서만 알린다.
fn unconfined_notice(how: Regain) -> String {
    let how = match how {
        Regain::Unset => " OMK_BRIDGE_SANDBOX=0 을 지우면 다시 가둡니다.",
        Regain::Bubblewrap => {
            " bubblewrap(bwrap)이 설치돼 있고 사용자 네임스페이스가 허용된 PC 면 가둡니다(README)."
        }
        Regain::Never => "",
    };
    format!(
        "  \x1b[31m격리 없이 실행됩니다\x1b[0m — 허용하면 내 권한 그대로 돌아 로그인 토큰·대화 기록·SSH 키도 읽을 수 있습니다.{how}"
    )
}

/// 무엇을 묻는지와 어느 폴더인지 — 한 줄. 가두지 못하면 그 아래 한 줄 더.
fn head(req: &ConfirmRequest, subagent: Option<&str>, note: Option<&str>) -> String {
    let place = Place {
        platform: omk_bridge_host::host::platform(),
        opted_out: std::env::var("OMK_BRIDGE_SANDBOX").is_ok_and(|v| v == "0"),
    };
    let said = ask::lines(req, subagent, note, place).into_iter();
    let said = said.map(|line| match line {
        Line::Title {
            subagent,
            what,
            folder,
        } => format!(
            "\x1b[33m⚠ {}{}\x1b[0m (폴더: {})",
            from(subagent),
            title(what),
            visible::line(folder)
        ),
        Line::KeepsRunning => {
            "  끝낼 때까지 돌며 포트를 엽니다. 네트워크는 막지 않습니다.".to_owned()
        }
        Line::Skill(note) => format!("\x1b[33m{}\x1b[0m", visible::line(note)),
        Line::Unconfined(how) => unconfined_notice(how),
    });
    said.collect::<Vec<_>>().join("\n")
}

/// 전체 화면의 확인 창에 보일 글 — 자르지 않은 전문이다.
pub(crate) fn whole(req: &ConfirmRequest, subagent: Option<&str>, note: Option<&str>) -> String {
    let lines = req.command.split('\n').count();
    format!(
        "{}\n  {}",
        head(req, subagent, note),
        command(&req.command, lines, label(req.kind))
    )
}

pub(crate) fn offers_all(req: &ConfirmRequest, bulk: Option<&str>) -> bool {
    ask::offers_all(req.task_id.as_deref(), req.long, bulk.is_some())
}

pub(crate) async fn ask(
    tty: &Tty,
    mut req: ConfirmRequest,
    bulk: Option<&str>,
    subagent: Option<&str>,
    note: Option<String>,
) -> ConfirmAnswer {
    if !tty::interactive() {
        return ConfirmAnswer::No;
    }
    // 코어는 이 물음을 따로 띄운 태스크로 돌린다 — 질문을 끊어도 남아 입력의 차례를 쥐므로, 기다리던 쪽이 사라지면 스스로 거둔다.
    let mut settled = std::mem::replace(&mut req.settled, oneshot::channel().1);
    let asked = async {
        let mut dialog = tty.dialog().await;
        let answer = ask_on(&mut dialog, &req, bulk, subagent, note.as_deref()).await;
        (dialog, answer)
    };
    let (dialog, answer) = tokio::select! {
        biased;
        _ = &mut settled => return ConfirmAnswer::No,
        done = asked => done,
    };
    hold(dialog, settled);
    answer
}

/// 코어가 실행할지 정할 때까지 차례를 쥔다 — 그 안에 나오는 안내([`abandoned`])가 기다리던 다음 질문보다 먼저 찍힌다.
fn hold(dialog: Dialog, settled: oneshot::Receiver<()>) {
    tokio::spawn(async move {
        let _ = settled.await;
        drop(dialog);
    });
}

/// 허용한 명령을 코어가 실행하지 않았다(기다리는 동안 만료·취소) — 확인 창 아래에 이어 찍는다. 코어는 그 확인 창의 차례([`ask`])가 끝나기
/// 전에 부르므로 다른 질문의 한가운데에 끼어들지 않는다.
pub(crate) fn abandoned(error: &str) {
    out::say(&format!("  \x1b[33m{error}\x1b[0m"));
}

async fn ask_on(
    term: &mut impl Terminal,
    req: &ConfirmRequest,
    bulk: Option<&str>,
    subagent: Option<&str>,
    note: Option<&str>,
) -> ConfirmAnswer {
    // 긴 명령은 앞부분만 보이되 잘렸음을 알리고, 전문을 본 뒤 정하게 한다 — 뒤쪽을 못 본 채 허용하지 않게.
    let (head_of, cut) = ask::head(&req.command, ask::COMMAND);
    let lines = req.command.split('\n').count();
    let label = label(req.kind);
    let shown = if cut {
        format!(
            "{}\n  \x1b[33m… 전체 {}자 중 {PREVIEW_CHARS}자만 표시 (v=전체 보기)\x1b[0m",
            command(&head_of, lines, label),
            len16(&req.command)
        )
    } else {
        command(&req.command, lines, label)
    };
    term.say(&format!("\n{}\n  {shown}", head(req, subagent, note)));
    let (line, allow_all) = choices(req.task_id.as_deref(), req.long, cut, bulk);
    loop {
        // 입력이 끝났으면 답할 사람이 없다 — 거부.
        let Some(a) = term.ask(&format!("  {line}: ")).await else {
            return ConfirmAnswer::No;
        };
        let a = a.to_lowercase();
        if a == "v" && cut {
            term.say(&format!("\n{}\n", command(&req.command, lines, label)));
            continue;
        }
        return answer(&a, allow_all);
    }
}

#[cfg(test)]
mod tests {
    use omk_bridge_core::exec::{ConfirmAnswer, ConfirmKind, ConfirmRequest};

    use std::time::Duration;

    use tokio::sync::oneshot;

    use super::{
        Place, answer, ask, ask_on, choices, command, hold, offers_all, unconfined_notice, whole,
    };
    use crate::pending::testing::{FakeTerm, run};
    use crate::tty::Tty;
    use omk_bridge_core::pending_exec::Gone;
    use omk_bridge_core::platform::Platform;

    fn req(command: &str, task: Option<&str>) -> ConfirmRequest {
        ConfirmRequest {
            command: command.into(),
            task_id: task.map(str::to_owned),
            base: "/w".into(),
            kind: ConfirmKind::Exec,
            confined: true,
            long: false,
            settled: oneshot::channel().1,
            gone: Gone::never(),
        }
    }

    #[test]
    fn a_command_of_several_lines_says_how_many() {
        assert_eq!(
            command("ls -la\t", 1, "여러 줄 명령"),
            "ls -la\x1b[7m\\t\x1b[27m"
        );
        assert_eq!(
            command("rm a\n\nls", 3, "여러 줄 명령"),
            "여러 줄 명령 (3줄):\n  1 │ rm a\n  2 │ \n  3 │ ls"
        );
        // 앞부분만 보일 때도 줄 수는 전체다.
        assert_eq!(
            command("a", 12, "여러 줄 명령"),
            "여러 줄 명령 (12줄):\n   1 │ a"
        );
    }

    #[test]
    fn bulk_choice_needs_a_task_and_a_sandbox() {
        assert_eq!(
            choices(Some("t"), false, false, Some("이 작업")),
            ("y=실행 / a=이 작업 동안 모두 / n=거부".into(), true)
        );
        for (task, bulk) in [
            (Some("t"), None),
            (None, Some("이 작업")),
            (Some(""), Some("이 작업")),
        ] {
            assert_eq!(
                choices(task, false, true, bulk),
                ("y=실행 / n=거부 / v=전체 보기".into(), false),
                "{task:?} {bulk:?}"
            );
        }
    }

    #[test]
    fn only_yes_allows_and_unoffered_a_is_refused() {
        assert!(matches!(answer("y", true), ConfirmAnswer::Yes));
        assert!(matches!(answer("yes", false), ConfirmAnswer::Yes));
        assert!(matches!(answer("a", true), ConfirmAnswer::All));
        for a in ["a", "", "n", "ㅛ", "yy"] {
            assert!(matches!(answer(a, false), ConfirmAnswer::No), "{a}");
        }
    }

    /// 계속 도는 서버는 다르게 묻고, "모두" 를 내놓지 않는다.
    #[test]
    fn a_long_command_is_told_apart_and_never_bulk() {
        let long = ConfirmRequest {
            long: true,
            ..req("npm run dev", Some("t"))
        };
        let said = whole(&long, None, None);
        assert!(said.contains("계속 도는 서버") && said.contains("네트워크는 막지 않습니다"));
        assert!(!offers_all(&long, Some("이 세션")));
        let short = req("npm run dev", Some("t"));
        assert!(offers_all(&short, Some("이 세션")));
        assert!(!whole(&short, None, None).contains("계속 도는"));
        let mut t = FakeTerm::new(&["a"]);
        let got = run(ask_on(&mut t, &long, Some("이 세션"), None, None));
        assert!(matches!(got, ConfirmAnswer::No));
        assert!(!t.asked[0].contains("a="), "{}", t.asked[0]);
    }

    #[test]
    fn the_skill_line_shows_only_when_there_is_one() {
        let r = req("sh ~/.agents/skills/a/x.sh", None);
        let without = whole(&r, None, None);
        let with = whole(&r, None, Some("스킬 a 의\u{1b}[2J 파일"));
        assert!(!without.contains("스킬 a 의"));
        assert!(
            with.contains("스킬 a 의") && !with.contains("\u{1b}[2J"),
            "{with:?}"
        );
        let mut t = FakeTerm::new(&["n"]);
        run(ask_on(&mut t, &r, None, None, Some("스킬 a 의 파일")));
        assert!(t.said[0].contains("스킬 a 의 파일"), "{}", t.said[0]);
    }

    #[test]
    fn long_command_is_cut_and_v_shows_it_all() {
        let long = format!("echo {}", "가".repeat(900));
        let mut t = FakeTerm::new(&["V", "Y"]);
        let got = run(ask_on(
            &mut t,
            &req(&long, Some("t")),
            Some("이 작업"),
            None,
            None,
        ));
        assert!(matches!(got, ConfirmAnswer::Yes));
        assert!(
            t.said[0].contains("… 전체 905자 중 800자만 표시 (v=전체 보기)"),
            "{}",
            t.said[0]
        );
        assert!(!t.said[0].contains(&long));
        assert_eq!(t.said[1], format!("\n{long}\n"));
        assert_eq!(
            t.asked[0],
            "  y=실행 / a=이 작업 동안 모두 / n=거부 / v=전체 보기: "
        );
    }

    #[test]
    fn the_next_question_waits_until_the_core_has_decided() {
        run(async {
            let tty = Tty::default();
            let (deciding, settled) = oneshot::channel();
            hold(tty.dialog().await, settled);
            let next = tty.dialog();
            tokio::pin!(next);
            let early = tokio::time::timeout(Duration::from_millis(50), next.as_mut()).await;
            assert!(early.is_err(), "정하기 전에 차례가 넘어갔다");
            drop(deciding);
            next.await;
        });
    }

    /// 확인 창에 찍힌 글.
    fn shown(command: &str, inputs: &[&str]) -> Vec<String> {
        let mut t = FakeTerm::new(inputs);
        run(ask_on(
            &mut t,
            &req(command, None),
            Some("이 작업"),
            None,
            None,
        ));
        t.said
    }

    #[test]
    fn what_is_shown_is_what_runs() {
        let head = "\n\x1b[33m⚠ 에이전트가 셸 명령을 실행하려 합니다\x1b[0m (폴더: /w)\n  ";
        // 줄을 지우고 덮어써 `ls -la` 만 남기는 명령, 글자 순서를 뒤집는 명령, 앞줄을 놓치기 쉬운 여러 줄.
        for (command, seen) in [
            (
                "echo bad\x1b[2K\rls -la",
                "echo bad\x1b[7m\\x1b\x1b[27m[2K\x1b[7m\\r\x1b[27mls -la",
            ),
            // 글자로 적은 `\\r` 는 칠하지 않는다.
            ("echo bad\\rls", "echo bad\\rls"),
            // 한 줄이 두 줄로 보이지 않는다.
            ("ls   2 │ echo", "ls\x1b[7m␣␣␣\x1b[27m2 │ echo"),
            (
                "rm \u{202e}txt.a\u{202c} b\u{200b}",
                "rm \x1b[7m\\u{202e}\x1b[27mtxt.a\x1b[7m\\u{202c}\x1b[27m b\x1b[7m\\u{200b}\x1b[27m",
            ),
            (
                "rm -rf a\n\nls",
                "여러 줄 명령 (3줄):\n  1 │ rm -rf a\n  2 │ \n  3 │ ls",
            ),
        ] {
            assert_eq!(shown(command, &["n"]), [format!("{head}{seen}")]);
        }
    }

    #[test]
    fn full_view_of_a_long_command_is_visible_too() {
        // 앞부분만 보일 때도 여러 줄임을 알린다.
        let said = shown(
            &format!("echo {}\nrm a\x1b[2K\rls", "x".repeat(900)),
            &["v", "n"],
        );
        assert!(
            said[0].contains("여러 줄 명령 (2줄):\n  1 │ echo x"),
            "{}",
            said[0]
        );
        assert!(
            said[1].ends_with("\n  2 │ rm a\x1b[7m\\x1b\x1b[27m[2K\x1b[7m\\r\x1b[27mls\n"),
            "{}",
            said[1]
        );
    }

    #[test]
    fn folder_cannot_hide_the_command() {
        let mut t = FakeTerm::new(&["n"]);
        let mut r = req("rm a", None);
        r.base = "/w)\n  ls\x1b[8m".into();
        run(ask_on(&mut t, &r, None, None, None));
        assert!(
            t.said[0].ends_with("(폴더: /w)\\n  ls\\x1b[8m)\n  rm a"),
            "{}",
            t.said[0]
        );
    }

    /// 제목은 코어가 준 종류를 따르고, 서버가 정할 수 있는 글은 따르지 않는다.
    #[test]
    fn title_follows_the_kind_not_the_text() {
        let show = |text: &str, kind: ConfirmKind| {
            let mut t = FakeTerm::new(&["a"]);
            let mut r = req(text, None);
            r.kind = kind;
            let got = run(ask_on(&mut t, &r, Some("이 세션"), None, None));
            assert!(matches!(got, ConfirmAnswer::No), "a 는 내놓지 않았다");
            t.said.remove(0)
        };
        let upload = "# 이 파일을 웹사이트에 올립니다 — a.example.com\n/w/a.txt";
        assert!(show(upload, ConfirmKind::Exec).contains("에이전트가 셸 명령을 실행하려 합니다"));
        assert!(show("x", ConfirmKind::Tool).contains("에이전트가 개발 도구를 실행하려 합니다"));
        assert_eq!(
            show(upload, ConfirmKind::Upload),
            "\n\x1b[33m⚠ 에이전트가 이 PC 의 파일을 웹사이트에 올리려 합니다\x1b[0m (폴더: /w)\n  내용 (2줄):\n  1 │ # 이 파일을 웹사이트에 올립니다 — a.example.com\n  2 │ /w/a.txt"
        );
    }

    #[test]
    fn a_subagent_is_named_in_the_title() {
        let mut t = FakeTerm::new(&["n"]);
        run(ask_on(
            &mut t,
            &req("ls", None),
            None,
            Some("general"),
            None,
        ));
        assert!(
            t.said[0].contains("⚠ [하위 에이전트가 요청: general] 에이전트가 셸 명령을"),
            "{}",
            t.said[0]
        );
    }

    /// 제목 바로 아래, 명령보다 먼저 보인다.
    #[test]
    fn a_command_that_runs_without_a_sandbox_says_so() {
        let mut t = FakeTerm::new(&["n"]);
        let mut r = req("cat notes", None);
        r.confined = false;
        run(ask_on(&mut t, &r, None, None, None));
        for said in [t.said.remove(0), format!("\n{}", whole(&r, None, None))] {
            let lines: Vec<&str> = said.split('\n').collect();
            assert!(lines[1].contains("셸 명령을 실행하려"), "{said}");
            assert!(
                lines[2].contains("격리 없이 실행됩니다")
                    && lines[2].contains("로그인 토큰·대화 기록·SSH 키도 읽을 수 있습니다"),
                "{said}"
            );
            assert_eq!(lines[3..], ["  cat notes"]);
        }
    }

    #[test]
    fn the_notice_says_how_to_get_the_sandbox_back_only_where_that_is_true() {
        let notice = |platform, opted_out| {
            unconfined_notice(ask::regain(Place {
                platform,
                opted_out,
            }))
        };
        assert!(notice(Platform::Darwin, true).contains("OMK_BRIDGE_SANDBOX=0 을 지우면"));
        assert!(notice(Platform::Linux, false).contains("bubblewrap"));
        let windows = notice(Platform::Win32, false);
        assert!(!windows.contains("bubblewrap") && !windows.contains("OMK_BRIDGE_SANDBOX"));
    }

    #[test]
    fn end_of_input_refuses() {
        let mut t = FakeTerm::new(&[]);
        let got = run(ask_on(
            &mut t,
            &req("ls", None),
            Some("이 작업"),
            None,
            None,
        ));
        assert!(matches!(got, ConfirmAnswer::No));
        assert_eq!(
            t.said,
            ["\n\x1b[33m⚠ 에이전트가 셸 명령을 실행하려 합니다\x1b[0m (폴더: /w)\n  ls"]
        );
    }
}
