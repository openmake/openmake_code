//! 인자 해석 — Node 판 `main()` 의 갈래를 옮긴다. 다른 것은 하나다: 목표의 첫 낱말이 옵션처럼 생겼으면 작업을 만들지 않고 오류로 끝낸다. 잘못 친
//! 옵션 하나가 서버의 작업이 되어 돌지 않게 한다. 그 뒤의 모르는 옵션은 Node 판처럼 목표 글의 일부다.

use omk_bridge_conn::js_string;

use crate::agent::{AgentArgs, CONTEXT_MIN, SessionsCommand, Start};
use crate::share::ShareOptions;

pub(crate) const HELP: &str = "OpenMake Code — 로컬 코딩 에이전트 CLI

사용법:
  openmake-code login              API key·서버 URL 저장
  openmake-code connect [dir]      폴더 상주 연결 (웹에서 작업을 시작할 수 있게 됨)
  openmake-code status             연결 상태·디바이스 조회
  openmake-code \"목표\" [--dir .] [--yes]   로컬 에이전트 작업 1회 실행
                                   (--yes: 이 작업의 서버 도구 승인을 묻지 않고 넘김. 질문(답 필요)과
                                    자격증명·지시 파일 쓰기, 외부 MCP 도구, 메모리 저장, 허용 목록 밖 사이트로
                                    보내기·PC 파일 올리기는 계속 묻고, 셸 실행은 따로 확인.
                                    비대화형 실행은 --yes 와 같고, 묻는 항목과 셸 실행은 거절됨)
  openmake-code tasks [--all] [--dir .]   이 폴더의 로컬 작업 목록 (종료 작업은 --all)
  openmake-code show <taskId> [--steps] [--diff]   작업 결과 다시 보기 (실행 없음·연결 불필요)
  openmake-code resume <taskId> [--dir .] [--yes]   checkpoint 에서 이어하기 (같은 worktree 재부착, --yes 는 위와 같음)
  openmake-code share <taskId> [--link] [--preview] [--off]   결과를 읽기 전용 링크로 공유
                                   (미리보기 출력 → 확인 후 게시. 기본 공개 범위는 로그인 사용자,
                                    --link 는 링크를 아는 누구나. --no-steps/--no-diff/--no-artifacts 로 범위 축소,
                                    --open 은 공유된 산출물의 열람 URL 발급)
  openmake-code \"목표\" --resume    재개 가능한 최근 작업이 있으면 그것을 이어감 (없으면 새 작업)
  openmake-code agent [\"할 일\"]    (실험) 서버에 작업을 만들지 않고 이 PC 에서 도는 에이전트 (옵션은 agent --help)
  openmake-code --version          버전 표시

모든 명령에 쓰는 옵션:
  --insecure-http                  이 PC 밖의 서버에 http:// 로 연결하는 것을 허용 (기본은 거절 — API key 가 암호화 없이
                                   나갑니다. OMK_INSECURE_HTTP=1 과 같음)";

/// 실험 명령이라 도움말(`HELP`)에는 한 줄만 싣는다.
pub(crate) const AGENT_USAGE: &str = "사용법: openmake-code agent [\"질문\"] [--continue | --resume <세션 id>] [--dir .] [--model <id>] [--plan] [--auto-edit | --ask-edit] [--max-steps <n>] [--context-tokens <n>] [--no-tui]
        openmake-code agent sessions [--delete <세션 id> | --delete-all] [--dir .]
        openmake-code agent rsi [--dir .]
        (질문이 없으면 대화형 — 표준 입력이 터미널일 때만)";
const SHOW_USAGE: &str = "사용법: openmake-code show <taskId> [--steps] [--diff]";
const SHARE_USAGE: &str = "사용법: openmake-code share <taskId> [--link] [--no-steps] [--no-diff] [--no-artifacts] [--preview] [--republish] [--open] [--off] [--yes]";
const RESUME_USAGE: &str = "사용법: openmake-code resume <taskId> [--dir .] [--yes]";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Login,
    Status,
    Connect(Vec<String>),
    Tasks {
        all: bool,
        dir: String,
    },
    Show {
        task: String,
        steps: bool,
        diff: bool,
    },
    Share {
        task: String,
        opts: ShareOptions,
    },
    Resume {
        task: String,
        dir: String,
        yes: bool,
    },
    /// 이 PC 에서 도는 에이전트(실험) — Node 판에는 없다.
    Agent {
        /// 없으면 대화형이다.
        question: Option<String>,
        dir: String,
        opts: AgentArgs,
    },
    /// 이 PC 에 저장한 에이전트 세션.
    AgentSessions {
        dir: String,
        what: SessionsCommand,
    },
    /// 자기개선(RSI)의 상태.
    AgentRsi {
        dir: String,
    },
    /// 도움말 글을 stdout 으로 내고 0. 서버도 설정도 보지 않는다.
    Help(&'static str),
    Version,
    /// 옵션처럼 생긴 모르는 첫 낱말 — stderr 로 내고 1. 서버에 닿지 않는다.
    Unknown(String),
    /// 필수 인자가 빠졌다 — 사용법을 stderr 로 내고 1.
    Usage(&'static str),
    /// 나머지는 모두 목표 실행이다.
    Goal {
        goal: String,
        dir: String,
        yes: bool,
        resume: bool,
    },
}

fn asks_help(a: &str) -> bool {
    matches!(a, "--help" | "-h")
}

/// 할 일이 아니라 잘못 친 옵션으로 보이는 낱말 — `--무엇`, `-v`. 빈칸이 든 글(`"- 오타 고치기"`)과 `-5` 는 할 일이다.
fn like_option(a: &str) -> bool {
    let short = |r: &str| r.starts_with(|c: char| c == '-' || c.is_ascii_alphabetic());
    a.strip_prefix('-').is_some_and(short) && !a.contains(char::is_whitespace)
}

/// `agent sessions` 뒤의 인자 — 모르는 낱말은 질문으로 보지 않고 사용법을 낸다.
fn parse_sessions(argv: &[String]) -> Command {
    let (mut dir, mut what) = (".".to_owned(), SessionsCommand::List);
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        let first = what == SessionsCommand::List;
        match (a.as_str(), it.as_slice().first()) {
            ("--dir", Some(v)) => {
                dir.clone_from(v);
                it.next();
            }
            ("--delete", Some(v)) if first => {
                what = SessionsCommand::Delete(v.clone());
                it.next();
            }
            ("--delete-all", _) if first => what = SessionsCommand::DeleteAll,
            (a, _) if asks_help(a) => return Command::Help(AGENT_USAGE),
            _ => return Command::Usage(AGENT_USAGE),
        }
    }
    Command::AgentSessions { dir, what }
}

/// `agent` 뒤의 인자 — 아는 옵션과 그 값을 뺀 나머지가 질문이다.
fn parse_agent(argv: &[String]) -> Command {
    if argv.first().is_some_and(|a| a == "sessions") {
        return parse_sessions(&argv[1..]);
    }
    // 뒤에 다른 말이 붙으면 질문이다.
    match argv {
        [a] if a == "rsi" => return Command::AgentRsi { dir: ".".into() },
        [a, d, dir] if a == "rsi" && d == "--dir" => {
            return Command::AgentRsi { dir: dir.clone() };
        }
        [a, h] if a == "rsi" && asks_help(h) => return Command::Help(AGENT_USAGE),
        _ => {}
    }
    let (mut words, mut dir, mut opts) = (Vec::new(), ".".to_owned(), AgentArgs::default());
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--dir" => match it.next() {
                Some(v) => dir.clone_from(v),
                None => return Command::Usage(AGENT_USAGE),
            },
            "--model" => match it.next() {
                Some(v) => opts.model = Some(v.clone()),
                None => return Command::Usage(AGENT_USAGE),
            },
            "--plan" => opts.plan = true,
            "--no-tui" => opts.no_tui = true,
            "--auto-edit" => opts.auto_edit = Some(true),
            "--ask-edit" => opts.auto_edit = Some(false),
            "--max-steps" => match it.next().and_then(|v| v.parse().ok()) {
                Some(n) if n > 0 => opts.max_steps = Some(n),
                _ => return Command::Usage(AGENT_USAGE),
            },
            "--context-tokens" => match it.next().and_then(|v| v.parse().ok()) {
                Some(n) if n >= CONTEXT_MIN => opts.context_tokens = Some(n),
                _ => return Command::Usage(AGENT_USAGE),
            },
            "--continue" if opts.start == Start::New => opts.start = Start::Last,
            "--resume" if opts.start == Start::New => match it.next() {
                Some(v) if !v.starts_with("--") => opts.start = Start::Id(v.clone()),
                _ => return Command::Usage(AGENT_USAGE),
            },
            "--continue" | "--resume" => return Command::Usage(AGENT_USAGE),
            // 질문으로 여겨 모델에 보내지 않는다.
            w if words.is_empty() && asks_help(w) => return Command::Help(AGENT_USAGE),
            w if words.is_empty() && like_option(w) => return Command::Unknown(w.to_owned()),
            w => words.push(w),
        }
    }
    let question = js_string::trim(&words.join(" ")).to_owned();
    Command::Agent {
        question: Some(question).filter(|q| !q.is_empty()),
        dir,
        opts,
    }
}

pub(crate) fn parse(argv: &[String]) -> Command {
    let has = |f: &str| argv.iter().any(|a| a == f);
    let dir_at = argv.iter().position(|a| a == "--dir");
    let dir = || {
        dir_at
            .and_then(|i| argv.get(i + 1))
            .cloned()
            .unwrap_or_else(|| ".".to_owned())
    };
    let yes = || has("--yes") || has("-y");
    let task = || {
        argv.get(1)
            .filter(|t| !t.is_empty() && !t.starts_with("--"))
            .cloned()
    };
    // 폴더나 작업 id 로 여겨 실행하지 않는다. `agent` 뒤에는 할 일의 글이 올 수 있어 따로 본다.
    let help = match argv.first().map(String::as_str) {
        Some("login" | "status" | "connect" | "tasks") => Some(HELP),
        Some("show") => Some(SHOW_USAGE),
        Some("share") => Some(SHARE_USAGE),
        Some("resume") => Some(RESUME_USAGE),
        _ => None,
    };
    if let Some(text) = help.filter(|_| argv.iter().any(|a| asks_help(a))) {
        return Command::Help(text);
    }
    match argv.first().map(String::as_str) {
        None | Some("" | "help") => Command::Help(HELP),
        Some("login") => Command::Login,
        Some("status") => Command::Status,
        Some("agent") => parse_agent(&argv[1..]),
        Some("connect") => Command::Connect(argv[1..].to_vec()),
        Some("tasks") => Command::Tasks {
            all: has("--all"),
            dir: dir(),
        },
        Some("show") => match task() {
            None => Command::Usage(SHOW_USAGE),
            Some(task) => Command::Show {
                task,
                steps: has("--steps"),
                diff: has("--diff"),
            },
        },
        Some("share") => match task() {
            None => Command::Usage(SHARE_USAGE),
            Some(task) => Command::Share {
                task,
                opts: ShareOptions {
                    link: has("--link"),
                    steps: !has("--no-steps"),
                    diff: !has("--no-diff"),
                    artifacts: !has("--no-artifacts"),
                    off: has("--off"),
                    preview_only: has("--preview"),
                    open_artifacts: has("--open"),
                    republish: has("--republish"),
                    yes: yes(),
                },
            },
        },
        Some("resume") => match task() {
            None => Command::Usage(RESUME_USAGE),
            Some(task) => Command::Resume {
                task,
                dir: dir(),
                yes: yes(),
            },
        },
        Some(_) => {
            let words: Vec<&str> = argv
                .iter()
                .enumerate()
                .filter(|(i, a)| {
                    dir_at.is_none_or(|d| *i != d + 1)
                        && !matches!(a.as_str(), "--dir" | "--yes" | "-y" | "--resume")
                })
                .map(|(_, a)| a.as_str())
                .collect();
            match words.first() {
                Some(w) if asks_help(w) => return Command::Help(HELP),
                Some(&("--version" | "-V")) => return Command::Version,
                Some(w) if like_option(w) => return Command::Unknown((*w).to_owned()),
                _ => {}
            }
            Command::Goal {
                goal: js_string::trim(&words.join(" ")).to_owned(),
                dir: dir(),
                yes: yes(),
                resume: has("--resume"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AGENT_USAGE, AgentArgs, Command, HELP, RESUME_USAGE, SHARE_USAGE, SHOW_USAGE,
        SessionsCommand, Start, parse,
    };

    fn p(a: &[&str]) -> Command {
        parse(&a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    }

    fn goal(goal: &str, dir: &str, yes: bool, resume: bool) -> Command {
        Command::Goal {
            goal: goal.into(),
            dir: dir.into(),
            yes,
            resume,
        }
    }

    #[test]
    fn goal_keeps_everything_but_known_flags() {
        assert_eq!(p(&["파일 만들기"]), goal("파일 만들기", ".", false, false));
        assert_eq!(
            p(&["--dir", "w", "가", "나", "-y"]),
            goal("가 나", "w", true, false)
        );
        // 값 없는 --dir 는 현재 폴더, 할 일 뒤의 모르는 옵션은 목표 글이다.
        assert_eq!(p(&["가", "--dir"]), goal("가", ".", false, false));
        assert_eq!(p(&["가", "--모름"]), goal("가 --모름", ".", false, false));
        assert_eq!(p(&["--resume"]), goal("", ".", false, true));
        // 명령 이름이 목표 글 안에 있으면 명령이 아니다.
        assert_eq!(p(&["status 확인"]), goal("status 확인", ".", false, false));
    }

    #[test]
    fn task_id_is_the_second_word_and_not_an_option() {
        assert_eq!(p(&["show"]), Command::Usage(SHOW_USAGE));
        assert_eq!(p(&["show", "--steps", "t1"]), Command::Usage(SHOW_USAGE));
        assert_eq!(p(&["share", ""]), Command::Usage(SHARE_USAGE));
        assert_eq!(p(&["resume", "--yes"]), Command::Usage(RESUME_USAGE));
        assert_eq!(
            p(&["resume", "t1", "--dir", "w", "--yes"]),
            Command::Resume {
                task: "t1".into(),
                dir: "w".into(),
                yes: true
            }
        );
    }

    #[test]
    fn agent_takes_a_question_and_options() {
        let want = |q: &str, dir: &str, model: Option<&str>| Command::Agent {
            question: Some(q.into()),
            dir: dir.into(),
            opts: AgentArgs {
                model: model.map(Into::into),
                ..AgentArgs::default()
            },
        };
        assert_eq!(p(&["agent", "가 나"]), want("가 나", ".", None));
        assert_eq!(
            p(&["agent", "--model", "m", "가", "--dir", "w", "나"]),
            want("가 나", "w", Some("m"))
        );
        assert_eq!(
            p(&["agent", "가", "--auto-edit", "--plan", "--max-steps", "3"]),
            Command::Agent {
                question: Some("가".into()),
                dir: ".".into(),
                opts: AgentArgs {
                    model: None,
                    plan: true,
                    auto_edit: Some(true),
                    max_steps: Some(3),
                    ..AgentArgs::default()
                },
            }
        );
        // 질문이 없으면 대화형이다.
        for a in [&["agent"][..], &["agent", " "]] {
            assert!(
                matches!(p(a), Command::Agent { question: None, .. }),
                "{a:?}"
            );
        }
        assert!(matches!(
            p(&["agent", "--no-tui"]),
            Command::Agent { question: None, opts, .. } if opts.no_tui
        ));
        for (a, start) in [
            (&["agent", "--continue"][..], Start::Last),
            (
                &["agent", "--resume", "x", "--context-tokens", "4096"],
                Start::Id("x".into()),
            ),
        ] {
            let Command::Agent { opts, .. } = p(a) else {
                panic!("{a:?}");
            };
            assert_eq!(opts.start, start);
        }
        for a in [
            &["agent", "가", "--model"][..],
            &["agent", "--resume"],
            &["agent", "--resume", "--continue"],
            &["agent", "--continue", "--resume", "x"],
            &["agent", "--context-tokens", "100"],
            &["agent", "sessions", "정리해"],
            &["agent", "sessions", "--delete"],
            &["agent", "sessions", "--delete", "x", "--delete-all"],
            &["agent", "가", "--max-steps"],
            &["agent", "가", "--max-steps", "0"],
            &["agent", "가", "--max-steps", "많이"],
        ] {
            assert_eq!(p(a), Command::Usage(AGENT_USAGE), "{a:?}");
        }
        // 첫 낱말이 정확히 agent 일 때만 명령이다.
        assert_eq!(
            p(&["agent 고치기"]),
            goal("agent 고치기", ".", false, false)
        );
    }

    #[test]
    fn agent_sessions_is_a_command() {
        let rsi = |dir: &str| Command::AgentRsi { dir: dir.into() };
        assert_eq!(p(&["agent", "rsi"]), rsi("."));
        assert_eq!(p(&["agent", "rsi", "--dir", "a"]), rsi("a"));
        let q = p(&["agent", "rsi", "가", "뭐야"]);
        assert!(matches!(q, Command::Agent { question: Some(q), .. } if q == "rsi 가 뭐야"));
        let want = |dir: &str, what| Command::AgentSessions {
            dir: dir.into(),
            what,
        };
        assert_eq!(p(&["agent", "sessions"]), want(".", SessionsCommand::List));
        assert_eq!(
            p(&["agent", "sessions", "--dir", "w", "--delete", "x"]),
            want("w", SessionsCommand::Delete("x".into()))
        );
        assert_eq!(
            p(&["agent", "sessions", "--delete-all"]),
            want(".", SessionsCommand::DeleteAll)
        );
        assert!(matches!(
            p(&["agent", "sessions 정리"]),
            Command::Agent {
                question: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn help_forms() {
        for (text, all) in [
            (
                HELP,
                &[
                    &[][..],
                    &[""],
                    &["help"],
                    &["--help"],
                    &["-h"],
                    &["--yes", "--help"],
                    &["--dir", "w", "-h", "가"],
                    &["login", "--help"],
                    &["status", "-h"],
                    &["connect", "a", "--help"],
                    &["tasks", "--all", "--help"],
                ][..],
            ),
            (SHOW_USAGE, &[&["show", "--help"], &["show", "t", "-h"]]),
            (SHARE_USAGE, &[&["share", "t", "--yes", "--help"]]),
            (RESUME_USAGE, &[&["resume", "t", "--help"]]),
            (
                AGENT_USAGE,
                &[
                    &["agent", "--help"],
                    &["agent", "--plan", "-h"],
                    &["agent", "sessions", "--help"],
                    &["agent", "rsi", "--help"],
                ],
            ),
        ] {
            for a in all {
                assert_eq!(p(a), Command::Help(text), "{a:?}");
            }
        }
        // 할 일의 글에 든 것은 도움말을 찾는 것이 아니다.
        assert_eq!(p(&["가", "--help"]), goal("가 --help", ".", false, false));
        let q = p(&["agent", "가", "--help"]);
        assert!(matches!(q, Command::Agent { question: Some(q), .. } if q == "가 --help"));
    }

    /// 잘못 친 옵션 하나로 작업이 돌거나 모델에 가지 않는다.
    #[test]
    fn a_word_that_looks_like_an_option_is_not_a_goal() {
        for a in [&["--version"][..], &["-V"], &["--dir", "w", "--version"]] {
            assert_eq!(p(a), Command::Version, "{a:?}");
        }
        for (a, word) in [
            (&["--versoin"][..], "--versoin"),
            (&["-v"], "-v"),
            (&["--"], "--"),
            (&["--모름", "가"], "--모름"),
            (&["--dir=w", "가"], "--dir=w"),
            (&["--yes", "--dir", "w", "--모름"], "--모름"),
            (&["agent", "--versoin"], "--versoin"),
            (&["agent", "--version"], "--version"),
            (&["agent", "--plan", "-x", "가"], "-x"),
        ] {
            assert_eq!(p(a), Command::Unknown(word.into()), "{a:?}");
        }
        // 할 일로 볼 수 있는 글은 그대로 할 일이다.
        for text in [
            "- 오타 고치기",
            "-5 를 0 으로",
            "-5",
            "-",
            "—",
            "--모름 옵션 더하기",
        ] {
            assert_eq!(p(&[text]), goal(text, ".", false, false));
            let q = p(&["agent", text]);
            assert!(matches!(q, Command::Agent { question: Some(q), .. } if q == text));
        }
    }

    #[test]
    fn connect_takes_every_word_as_a_folder() {
        assert_eq!(
            p(&["connect", "a", "--dir"]),
            Command::Connect(vec!["a".into(), "--dir".into()])
        );
    }
}
