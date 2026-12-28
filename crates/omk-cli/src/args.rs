//! 인자 해석 — Node 판 `main()` 의 갈래를 옮긴다. 다른 것은 모르는 옵션이다: 목표의 첫 낱말이 옵션처럼 생겼거나 명령 뒤에 모르는 옵션이 있으면
//! 오류로 끝내고 서버에 닿지 않는다. 잘못 친 옵션이 작업이 되어 돌거나(`--versoin`), 말없이 무시되어 빼려던 것이 공개되지(`share t --no-dif`)
//! 않게 한다. 목표 글 뒤에서는 아는 옵션을 잘못 친 것만 거절하고, 그 밖의 것은 Node 판처럼 목표 글의 일부다. `--` 뒤는 모두 글이다.

use omk_bridge_conn::js_string;

use crate::agent::{AgentArgs, SessionsCommand, Start};
use crate::agent_config::CONTEXT_MIN;
use crate::browser_owner::is_uuid;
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
  openmake-code agent              터미널에서 말로 시킨다(서버 없이도 된다 — agent setup)
  openmake-code --version          버전 표시

모든 명령에 쓰는 옵션:
  --                               이 뒤는 옵션으로 보지 않음 (예: openmake-code -- --force 옵션 더하기)
  --insecure-http                  이 PC 밖의 서버에 http:// 로 연결하는 것을 허용 (기본은 거절 — API key 가 암호화 없이
                                   나갑니다. OMK_INSECURE_HTTP=1 과 같음)";

/// 실험 명령이라 도움말(`HELP`)에는 한 줄만 싣는다.
pub(crate) const AGENT_USAGE: &str = "사용법: openmake-code agent [\"질문\"] [--continue | --resume [세션 id]] [--dir .] [--model <id>] [--provider <이름>] [--plan] [--auto-edit | --ask-edit] [--max-steps <n>] [--context-tokens <n>] [--no-tui]
        openmake-code agent setup
        openmake-code agent bundle add <폴더> | bundle remove <이름>
        openmake-code agent trust [forget <폴더>]
        openmake-code agent sessions [--find <말> | --delete <세션 id> | --delete-all] [--dir .]
        openmake-code agent rsi [--dir .]
        (질문이 없으면 대화형 — 표준 입력이 터미널일 때만)
  --resume            id 를 적지 않으면 최근 대화를 번호로 보이고 고르게 한다(터미널에서만)
  --find <말>         이 폴더의 대화에서 질문과 답을 찾는다. 띄어 쓴 말은 모두 있어야 하고, 빈칸까지 맞추려면 '\"말 그대로\"' 처럼 따옴표째 적는다
  --provider <이름>   providers.json 의 제공자로 붙는다(openmake = 로그인한 서버)";
/// 거두려던 것이 모델에 보내는 질문이 되지 않게, 모르는 꼴은 모두 이것을 보인다.
const TRUST_USAGE: &str = "사용법: openmake-code agent trust [forget <폴더>]
  빈칸이 든 폴더는 따옴표로 묶으세요: openmake-code agent trust forget \"./내 프로젝트\"
  trust 로 시작하는 질문은 통째로 묶으세요: openmake-code agent \"trust 가 무엇인지 알려 줘\"";
const SHOW_USAGE: &str = "사용법: openmake-code show <taskId> [--steps] [--diff]";
const SHARE_USAGE: &str = "사용법: openmake-code share <taskId> [--link] [--no-steps] [--no-diff] [--no-artifacts] [--preview] [--republish] [--open] [--off] [--yes]";
const RESUME_USAGE: &str = "사용법: openmake-code resume <taskId> [--dir .] [--yes]";

const SHARE_OPTIONS: &[&str] = &[
    "--link",
    "--no-steps",
    "--no-diff",
    "--no-artifacts",
    "--preview",
    "--republish",
    "--open",
    "--off",
    "--yes",
    "-y",
];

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
    /// 모델 서버 설정 마법사.
    AgentSetup,
    /// 확장 꾸러미를 더한다.
    BundleAdd {
        from: String,
    },
    BundleRemove {
        name: String,
    },
    /// 받은 것에 준 허락을 보인다.
    Trust,
    TrustForget {
        folder: String,
    },
    /// 자기개선(RSI)의 상태.
    AgentRsi {
        dir: String,
    },
    /// 도움말 글을 stdout 으로 내고 0. 서버도 설정도 보지 않는다.
    Help(&'static str),
    Version,
    /// 모르는 옵션 — stderr 로 내고 1. 서버에 닿지 않는다.
    Unknown {
        word: String,
        /// 옵션 목록을 내는 명령(`openmake-code` 뒤의 글).
        help: &'static str,
        /// 그 자리에서 쓸 수 있는 옵션.
        options: String,
        /// 글을 받는 명령이다 — `--` 뒤에 적으면 글로 받는다.
        text: bool,
    },
    /// 이 명령이 받지 않는 낱말 — stderr 로 내고 1. 서버에 닿지 않는다.
    Extra {
        word: String,
        help: &'static str,
    },
    /// 필수 인자가 빠졌다 — 사용법을 stderr 로 내고 1.
    Usage(&'static str),
    /// `--dir` 뒤에 폴더가 없다 — 그렇다고 말하고 사용법을 낸다. 1.
    NoDir(&'static str),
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

/// 옵션 앞의 줄표. 문서에서 옮기면 `--` 가 긴 줄표로 바뀌어 온다.
const DASHES: [char; 5] = ['-', '–', '—', '―', '−'];

/// `--`(옵션 끝)의 앞과 뒤. 뒤의 낱말은 옵션처럼 생겨도 글·폴더·작업 id 다.
pub(crate) fn split_end(argv: &[String]) -> (&[String], &[String]) {
    match argv.iter().position(|a| a == "--") {
        Some(i) => (&argv[..i], &argv[i + 1..]),
        None => (argv, &[]),
    }
}

/// 할 일이 아니라 잘못 친 옵션으로 보이는 낱말 — 줄표로 시작하면 모두다. 한글 자판으로 친 `-ㅛ`(`-y`)도 있다. 빈칸이 든 글
/// (`"- 오타 고치기"`)은 할 일이다.
fn like_option(a: &str) -> bool {
    a.starts_with(DASHES) && !a.contains(char::is_whitespace)
}

/// 빈 글 — 값이 없는 셸 변수(`"$X"`)가 남긴 자리다. 글의 맨 앞에서는 없는 것으로 본다: 그 뒤의 명령 이름이나 옵션이 글이 되지 않게.
fn blank(a: &str) -> bool {
    js_string::trim(a).is_empty()
}

/// 폴더로 볼 수밖에 없는 낱말 — `.`, `./a`, `../a`, `/a`, `~/a`, `C:\a`.
fn surely_path(a: &str) -> bool {
    let root = |r: &str| r.is_empty() || r.starts_with(['/', '\\']);
    let drive = a.split_once(':').filter(|(d, _)| d.len() == 1);
    a.starts_with('/')
        || ["..", ".", "~"]
            .iter()
            .any(|p| a.strip_prefix(p).is_some_and(root))
        || drive.is_some_and(|(_, r)| root(r))
}

/// 폴더 이름일 수 없는 옵션 — `--무엇`, `-v`, `—yes`. `—` 나 `-5` 라는 폴더는 있을 수 있다.
fn surely_option(a: &str) -> bool {
    let short = |r: &str| r.starts_with(|c: char| c == '-' || c.is_ascii_alphabetic());
    like_option(a) && a.strip_prefix(DASHES).is_some_and(short)
}

/// 글 뒤에 붙은 낱말이 아는 옵션을 잘못 친 것인가 — `--dir=w`, `--ye`, `-yes`, `—yes`, `--reusme`. 말없이 글에 붙이면 다른 폴더에서
/// 돌거나 빼려던 일을 한다. 그 밖의 옵션 같은 낱말은 글의 일부다.
fn mistyped(a: &str, known: &[&str]) -> bool {
    let name = a.trim_start_matches(DASHES).to_lowercase();
    let name = name.split('=').next().unwrap_or_default();
    // 줄표 하나면 한 글자 옵션의 묶음(`-re`)일 수 있어 이름이 똑같을 때만 본다.
    let long = a.starts_with("--") || !a.starts_with('-');
    let close = |k: &str| long && (k.starts_with(name) || near(name, k));
    like_option(a) && name.len() > 1 && known.iter().any(|k| name == *k || close(k))
}

/// `--dir=w` 처럼 값을 `=` 로 붙인 낱말이면 그 옵션과 값의 자리. `options` 는 그 자리에서 쓸 수 있는 옵션이다([`Command::Unknown`]).
pub(crate) fn joined(word: &str, options: &str) -> Option<(&'static str, &'static str)> {
    const VALUED: [(&str, &str); 5] = [
        ("--dir", "<폴더>"),
        ("--model", "<id>"),
        ("--provider", "<이름>"),
        ("--max-steps", "<수>"),
        ("--context-tokens", "<수>"),
    ];
    let (name, _) = word.split_once('=')?;
    let usable = |o: &str| options.split(' ').any(|k| k == o);
    VALUED.into_iter().find(|(o, _)| *o == name && usable(o))
}

/// 한 글자를 더하거나 빼거나 바꾸거나, 이웃한 두 글자를 바꾸면 같은가.
fn near(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[same..], &b[same..]);
    let (a1, b1) = (a.get(1..), b.get(1..));
    let swapped = |a: &[char], b: &[char]| a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..];
    a == b
        || a1 == Some(b)
        || b1 == Some(a)
        || (a1.is_some() && a1 == b1)
        || (a.len() > 1 && b.len() > 1 && swapped(a, b))
}

/// 목표 글 뒤에 올 수 있는 옵션의 이름.
const GOAL_OPTIONS: &[&str] = &["dir", "yes", "resume", "insecure-http"];
const AGENT_OPTIONS: &[&str] = &[
    "dir",
    "model",
    "provider",
    "plan",
    "no-tui",
    "auto-edit",
    "ask-edit",
    "max-steps",
    "context-tokens",
    "continue",
    "resume",
    "insecure-http",
];

/// 글을 받지 않는 명령. 여기서 `-` 로 시작하는 모르는 낱말은 모두 잘못 친 것이다 — 한 낱말로 묶여 온 옵션 여럿(zsh 의 `$OPTS`)도.
/// 남는 낱말도 거절한다(`share t no-diff` 가 diff 를 공개하지 않게).
fn parse_plain(cmd: &str, rest: &[String], literal: &[String]) -> Option<Command> {
    let none: &[&str] = &[];
    let (known, takes_dir, takes_task, usage, see) = match cmd {
        "login" | "status" => (none, false, false, HELP, "help"),
        "tasks" => (&["--all"][..], true, false, HELP, "help"),
        "show" => (
            &["--steps", "--diff"][..],
            false,
            true,
            SHOW_USAGE,
            "show --help",
        ),
        "share" => (SHARE_OPTIONS, false, true, SHARE_USAGE, "share --help"),
        "resume" => (
            &["--yes", "-y"][..],
            true,
            true,
            RESUME_USAGE,
            "resume --help",
        ),
        _ => return None,
    };
    let (mut opts, mut words, mut stray) = (Vec::new(), Vec::new(), None);
    let mut dir = Some(".");
    let mut it = rest.iter().map(String::as_str);
    while let Some(a) = it.next() {
        match a {
            "--dir" if takes_dir => dir = it.next(),
            a if asks_help(a) => return Some(Command::Help(usage)),
            a if known.contains(&a) => opts.push(a),
            a if a.starts_with(DASHES) => stray = stray.or(Some(a)),
            a => words.push(a),
        }
    }
    if let Some(word) = stray {
        let dir = takes_dir.then_some("--dir");
        let known: Vec<&str> = dir.into_iter().chain(known.iter().copied()).collect();
        return Some(unknown(word, see, &known, false));
    }
    // 작업 id 는 Node 판처럼 옵션보다 앞이다.
    let late = !words.is_empty() && rest.first().is_some_and(|a| a.starts_with('-'));
    words.extend(literal.iter().map(String::as_str));
    let mut words = words.into_iter();
    let task = if takes_task {
        words.next().filter(|t| !t.is_empty() && !late)
    } else {
        Some("")
    };
    let Some(dir) = dir else {
        return Some(Command::NoDir(usage));
    };
    let Some(task) = task else {
        return Some(Command::Usage(usage));
    };
    if let Some(word) = words.next() {
        return Some(Command::Extra {
            word: word.to_owned(),
            help: see,
        });
    }
    let (task, dir) = (task.to_owned(), dir.to_owned());
    let has = |f: &str| opts.contains(&f);
    let yes = has("--yes") || has("-y");
    Some(match cmd {
        "login" => Command::Login,
        "status" => Command::Status,
        "tasks" => Command::Tasks {
            all: has("--all"),
            dir,
        },
        "show" => Command::Show {
            task,
            steps: has("--steps"),
            diff: has("--diff"),
        },
        "resume" => Command::Resume { task, dir, yes },
        _ => Command::Share {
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
                yes,
            },
        },
    })
}

/// `agent rsi` 뒤의 인자.
fn parse_rsi(argv: &[String]) -> Command {
    let mut dir = ".".to_owned();
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match (a.as_str(), it.as_slice().first()) {
            ("--dir", Some(v)) => {
                dir.clone_from(v);
                it.next();
            }
            (a, _) if asks_help(a) => return Command::Help(AGENT_USAGE),
            ("--dir", None) => return Command::NoDir(AGENT_USAGE),
            (a, _) if like_option(a) => {
                return unknown(a, "agent --help", &["dir"], false);
            }
            _ => return Command::Usage(AGENT_USAGE),
        }
    }
    Command::AgentRsi { dir }
}

/// `known` 은 줄표가 있어도 없어도 된다. 모든 명령이 받는 옵션은 뒤에 붙인다.
fn unknown(word: &str, help: &'static str, known: &[&str], text: bool) -> Command {
    let common = ["insecure-http", "help"];
    let names = known.iter().map(|k| k.trim_start_matches('-'));
    let options: Vec<String> = names
        // 한 글자는 긴 이름의 줄임이다.
        .filter(|n| n.len() > 1 && !common.contains(n))
        .chain(common)
        .map(|n| format!("--{n}"))
        .collect();
    Command::Unknown {
        word: word.to_owned(),
        help,
        options: options.join(" "),
        text,
    }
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
            ("--find", Some(v)) if first => {
                what = SessionsCommand::Find(v.clone());
                it.next();
            }
            ("--delete-all", _) if first => what = SessionsCommand::DeleteAll,
            ("--dir", None) => return Command::NoDir(AGENT_USAGE),
            ("--find" | "--delete" | "--delete-all", _) => return Command::Usage(AGENT_USAGE),
            (a, _) if asks_help(a) => return Command::Help(AGENT_USAGE),
            (a, _) if like_option(a) => {
                let known = ["dir", "find", "delete", "delete-all"];
                return unknown(a, "agent --help", &known, false);
            }
            // 따옴표 없이 띄어 쓴 말.
            (a, _) if let SessionsCommand::Find(words) = &mut what => {
                words.push(' ');
                words.push_str(a);
            }
            _ => return Command::Usage(AGENT_USAGE),
        }
    }
    Command::AgentSessions { dir, what }
}

fn bundle(what: &str, value: String) -> Command {
    match what {
        "add" => Command::BundleAdd { from: value },
        "remove" => Command::BundleRemove { name: value },
        _ => Command::Usage(AGENT_USAGE),
    }
}

/// `agent trust` 뒤의 인자 — 모르는 낱말은 질문으로 보지 않고 사용법을 낸다.
fn parse_trust(argv: &[String], literal: &[String]) -> Command {
    let option = |a: &String| match a {
        a if asks_help(a) => Command::Help(AGENT_USAGE),
        a => unknown(a, "agent --help", &[], false),
    };
    match (argv, literal) {
        ([], []) => Command::Trust,
        ([a, ..], _) if like_option(a) => option(a),
        ([forget, a, ..], _) if forget == "forget" && like_option(a) => option(a),
        ([forget, v], []) | ([forget], [v]) if forget == "forget" => {
            Command::TrustForget { folder: v.clone() }
        }
        _ => Command::Usage(TRUST_USAGE),
    }
}

/// `agent` 의 하위 명령 — 이름은 여기서만 읽는다. 더하면 옵션 뒤에 온 것도 함께 막힌다([`AgentCommand::late`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgentCommand {
    Bundle,
    Rsi,
    Sessions,
    Setup,
    Trust,
}

impl AgentCommand {
    fn named(word: &str) -> Option<Self> {
        Some(match word {
            "bundle" => Self::Bundle,
            "rsi" => Self::Rsi,
            "sessions" => Self::Sessions,
            "setup" => Self::Setup,
            "trust" => Self::Trust,
            _ => return None,
        })
    }

    /// 앞뒤에 빈칸이 있거나 대문자로 적은 이름(`"trust "`, `Trust forget w`). 대문자는 `Trust 모델이 뭐야` 같은 질문의 첫 낱말일 수 있어, 혼자이거나
    /// 뒤가 옵션이거나 그 명령의 말일 때만이다.
    fn loosely_named(word: &str, after: Option<&str>) -> Option<Self> {
        let word = js_string::trim(word);
        let used = |w: &str| like_option(w) || matches!(w, "forget" | "add" | "remove");
        Self::named(word).or_else(|| {
            let lower = Self::named(&word.to_ascii_lowercase())?;
            after.is_none_or(used).then_some(lower)
        })
    }

    /// `agent --plan sessions` 처럼 다른 옵션 뒤에 왔을 때 명령으로 볼 것이면 그 사용법. `after` 는 바로 뒤의 낱말이다.
    /// 허락을 다루는 둘은 언제나 명령이다. 나머지는 혼자이거나 옵션이 붙었을 때만이다 — 그 밖에는 질문의 첫 낱말일 수 있다.
    fn late(self, after: Option<&str>) -> Option<&'static str> {
        let alone = after.is_none_or(like_option);
        match self {
            Self::Trust => Some(TRUST_USAGE),
            Self::Bundle => Some(AGENT_USAGE),
            Self::Rsi | Self::Sessions | Self::Setup => alone.then_some(AGENT_USAGE),
        }
    }
}

/// `agent` 뒤의 인자 — 아는 옵션과 그 값을 뺀 나머지가 질문이다.
fn parse_agent(argv: &[String], literal: &[String]) -> Command {
    // `agent --dir w rsi` 도 `agent rsi --dir w` 다.
    let at = if argv.first().is_some_and(|a| a == "--dir") {
        2
    } else {
        0
    };
    let without = |i: usize| [&argv[..i], &argv[i + 1..]].concat();
    match argv.get(at).and_then(|a| AgentCommand::named(a)) {
        // 언제나 명령이다 — 뒤에 낱말이 더 있으면 사용법 오류다.
        Some(AgentCommand::Setup) if literal.is_empty() && argv.len() == at + 1 => {
            return Command::AgentSetup;
        }
        Some(AgentCommand::Setup) => return Command::Usage(AGENT_USAGE),
        Some(AgentCommand::Bundle) => {
            let value = |v: &String| v.clone();
            return match (&argv[at + 1..], literal) {
                ([what, v], []) if !like_option(v) => bundle(what, value(v)),
                ([what], [v]) => bundle(what, value(v)),
                _ => Command::Usage(AGENT_USAGE),
            };
        }
        Some(AgentCommand::Sessions) if literal.is_empty() => {
            return parse_sessions(&without(at));
        }
        Some(AgentCommand::Sessions) => return Command::Usage(AGENT_USAGE),
        Some(AgentCommand::Trust) => return parse_trust(&argv[at + 1..], literal),
        // 뒤에 다른 말이 붙으면 질문이다. 옵션이 붙으면 명령이다 — 잘못 친 옵션을 모델에 보내지 않는다.
        Some(AgentCommand::Rsi)
            if literal.is_empty() && argv.get(at + 1).is_none_or(|a| like_option(a)) =>
        {
            return parse_rsi(&without(at));
        }
        Some(AgentCommand::Rsi) | None => {}
    }
    let (mut words, mut dir, mut opts) = (Vec::new(), ".".to_owned(), AgentArgs::default());
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--dir" => match it.next() {
                Some(v) => dir.clone_from(v),
                None => return Command::NoDir(AGENT_USAGE),
            },
            "--model" => match it.next() {
                Some(v) => opts.model = Some(v.clone()),
                None => return Command::Usage(AGENT_USAGE),
            },
            "--provider" => match it.next() {
                Some(v) => opts.provider = Some(v.clone()),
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
            "--resume" if opts.start == Start::New => match it.as_slice().first() {
                Some(v) if !v.starts_with("--") => {
                    opts.start = Start::Id(v.clone());
                    it.next();
                }
                _ => opts.start = Start::Pick,
            },
            "--continue" | "--resume" => return Command::Usage(AGENT_USAGE),
            w if words.is_empty() && blank(w) => {}
            // 질문으로 여겨 모델에 보내지 않는다.
            w if words.is_empty() && asks_help(w) => return Command::Help(AGENT_USAGE),
            w if (words.is_empty() && like_option(w)) || mistyped(w, AGENT_OPTIONS) => {
                return unknown(w, "agent --help", AGENT_OPTIONS, true);
            }
            w => words.push(w),
        }
    }
    if words == ["help"] && literal.is_empty() {
        return Command::Help(AGENT_USAGE);
    }
    // `agent --plan trust forget w` — 옵션 뒤에 와도 명령의 이름이다.
    let named = !words.is_empty();
    words.extend(literal.iter().map(String::as_str));
    let after = words.get(1).copied();
    let named = words.first().filter(|_| named);
    let named = named.and_then(|w| AgentCommand::loosely_named(w, after));
    if let Some(usage) = named.and_then(|c| c.late(after)) {
        return Command::Usage(usage);
    }
    let question = js_string::trim(&words.join(" ")).to_owned();
    Command::Agent {
        question: Some(question).filter(|q| !q.is_empty()),
        dir,
        opts,
    }
}

/// `--dir w status` 처럼 옵션 뒤에 온 명령이면 그 사용법 — 할 일로 서버에 보내지 않는다. 명령 이름으로 시작하는 할 일
/// (`--yes show 화면을 고쳐`)은 막지 않는다: 이름 뒤가 비었거나 옵션이거나 작업 id 하나일 때, `connect` 는
/// 모두 폴더로 볼 수밖에 없을 때만 명령이다. 이름의 대소문자와 앞뒤 빈칸은 가리지 않는다.
fn late_command(words: &[&str]) -> Option<&'static str> {
    let (name, after) = words.split_first()?;
    let name = js_string::trim(name).to_ascii_lowercase();
    let alone = |after: &[&str]| after.first().is_none_or(|w| like_option(w));
    let (usage, takes_task) = match name.as_str() {
        "connect" | "help" | "login" | "status" | "tasks" => (HELP, false),
        "show" => (SHOW_USAGE, true),
        "share" => (SHARE_USAGE, true),
        "resume" => (RESUME_USAGE, true),
        "agent" => (AGENT_USAGE, false),
        _ => return None,
    };
    let more = after.split_first().is_some_and(|(next, rest)| {
        let command = name == "agent" && AgentCommand::named(next).is_some();
        (command || takes_task && is_uuid(next)) && alone(rest)
    });
    let folders = name == "connect" && after.iter().all(|w| surely_path(w));
    (alone(after) || more || folders).then_some(usage)
}

/// 명령이 아니면 목표다 — 아는 옵션과 그 값을 뺀 나머지가 목표 글이다.
fn parse_goal(argv: &[String], literal: &[String]) -> Command {
    let (mut words, mut dir, mut yes, mut resume) = (Vec::new(), ".", false, false);
    let mut it = argv.iter().map(String::as_str);
    while let Some(a) = it.next() {
        match a {
            "--dir" => match it.next() {
                Some(v) => dir = v,
                None => return Command::NoDir(HELP),
            },
            "--yes" | "-y" => yes = true,
            "--resume" => resume = true,
            w if words.is_empty() && blank(w) => {}
            w if words.is_empty() && asks_help(w) => return Command::Help(HELP),
            "--version" | "-V" if words.is_empty() => return Command::Version,
            w if (words.is_empty() && like_option(w)) || mistyped(w, GOAL_OPTIONS) => {
                return unknown(w, "help", &[GOAL_OPTIONS, &["version"]].concat(), true);
            }
            w => words.push(w),
        }
    }
    // `-- status` 는 할 일이다.
    let named = !words.is_empty();
    words.extend(literal.iter().map(String::as_str));
    if let Some(usage) = late_command(&words).filter(|_| named) {
        return Command::Usage(usage);
    }
    Command::Goal {
        goal: js_string::trim(&words.join(" ")).to_owned(),
        dir: dir.to_owned(),
        yes,
        resume,
    }
}

pub(crate) fn parse(argv: &[String]) -> Command {
    let (argv, literal) = split_end(argv);
    let Some((cmd, rest)) = argv.split_first() else {
        return if literal.is_empty() {
            Command::Help(HELP)
        } else {
            parse_goal(argv, literal)
        };
    };
    match cmd.as_str() {
        "" | "help" => Command::Help(HELP),
        "agent" => parse_agent(rest, literal),
        "connect" if rest.iter().any(|a| asks_help(a)) => Command::Help(HELP),
        // 폴더 이름이 오는 자리다 — 옵션으로 볼 수밖에 없는 것만 거절한다. 그런 이름의 폴더는 `./--이름` 이나 `-- --이름` 으로 준다.
        "connect" => match rest.iter().find(|a| surely_option(a)) {
            Some(word) => unknown(word, "help", &[], false),
            None => Command::Connect([rest, literal].concat()),
        },
        cmd => parse_plain(cmd, rest, literal).unwrap_or_else(|| parse_goal(argv, literal)),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AGENT_USAGE, AgentArgs, Command, HELP, RESUME_USAGE, SHARE_USAGE, SHOW_USAGE,
        SessionsCommand, Start, TRUST_USAGE, parse,
    };

    fn p(a: &[&str]) -> Command {
        parse(&a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    }

    /// 거절한 낱말과 도움말을 내는 명령.
    fn refused(a: &[&str]) -> (String, &'static str) {
        match p(a) {
            Command::Unknown { word, help, .. } => (word, help),
            c => panic!("{a:?} 를 받았다: {c:?}"),
        }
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
        // 할 일 뒤의 모르는 옵션은 목표 글이다.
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
            (&["agent", "--resume"], Start::Pick),
            (&["agent", "--resume", "--plan"], Start::Pick),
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
            &["agent", "--resume", "--continue"],
            &["agent", "--continue", "--resume", "x"],
            &["agent", "--context-tokens", "100"],
            &["agent", "sessions", "정리해"],
            &["agent", "sessions", "--delete"],
            &["agent", "sessions", "--delete", "x", "--delete-all"],
            &["agent", "sessions", "--find"],
            &["agent", "sessions", "--find", "x", "--delete-all"],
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
    fn agent_takes_a_provider() {
        for a in [
            &["agent", "--provider", "x", "질문"][..],
            &["agent", "질문", "--provider", "x"][..],
        ] {
            let Command::Agent { question, opts, .. } = p(a) else {
                panic!("{a:?}");
            };
            assert_eq!(question.as_deref(), Some("질문"), "{a:?}");
            assert_eq!(opts.provider.as_deref(), Some("x"), "{a:?}");
        }
        // `--model` 과 같이 `=` 꼴은 받지 않는다.
        assert_eq!(
            refused(&["agent", "가", "--provider=x"]),
            ("--provider=x".to_owned(), "agent --help")
        );
        assert_eq!(
            p(&["agent", "가", "--provider"]),
            Command::Usage(AGENT_USAGE)
        );
        // `--` 뒤의 `--provider` 는 질문이다.
        let Command::Agent { question, opts, .. } = p(&["agent", "--", "--provider", "x"]) else {
            panic!("질문이어야 한다");
        };
        assert_eq!(question.as_deref(), Some("--provider x"));
        assert_eq!(opts.provider, None);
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
        for (a, words) in [
            (&["--find", "로그인 오류"][..], "로그인 오류"),
            (&["--find", "로그인", "오류"], "로그인 오류"),
            (&["--find", "--find"], "--find"),
            (&["--find", ""], ""),
        ] {
            let a = [&["agent", "sessions", "--dir", "w"], a].concat();
            let find = SessionsCommand::Find(words.into());
            assert_eq!(p(&a), want("w", find), "{a:?}");
        }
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
                    &["agent", "help"],
                    &["agent", "--plan", "help"],
                    &["agent", "", "--help"],
                ],
            ),
        ] {
            for a in all {
                assert_eq!(p(a), Command::Help(text), "{a:?}");
            }
        }
        // 옵션이 앞에 없어도 같다.
        assert_eq!(p(&["STATUS"]), Command::Usage(HELP));
        assert_eq!(p(&["agent", "trust "]), Command::Usage(TRUST_USAGE));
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
            (&["--모름", "가"], "--모름"),
            (&["--dir=w", "가"], "--dir=w"),
            (&["--yes", "--dir", "w", "--모름"], "--모름"),
            (&["agent", "--versoin"], "--versoin"),
            (&["agent", "--version"], "--version"),
            (&["agent", "--plan", "-x", "가"], "-x"),
            // 한글 자판으로 친 `-y`·`-h`.
            (&["-ㅛ", "가"], "-ㅛ"),
            (&["-ㅗ"], "-ㅗ"),
            (&["agent", "-ㅗ"], "-ㅗ"),
            (&["-5"], "-5"),
            (&["agent", "-5", "가"], "-5"),
            (&["-", "가"], "-"),
            (&["—"], "—"),
        ] {
            let see = if a[0] == "agent" {
                "agent --help"
            } else {
                "help"
            };
            assert_eq!(refused(a), (word.to_owned(), see), "{a:?}");
        }
        // 할 일로 볼 수 있는 글은 그대로 할 일이다.
        let texts = ["- 오타 고치기", "-5 를 0 으로", "--모름 옵션 더하기"];
        let same = |a: &[&str], text: &str| {
            assert_eq!(p(a), goal(text, ".", false, false));
            let q = p(&[&["agent"], a].concat());
            assert!(matches!(q, Command::Agent { question: Some(q), .. } if q == text));
        };
        for text in texts {
            same(&[text], text);
        }
        // 옵션처럼 보이는 할 일을 보낼 길.
        for text in ["--version", "-ㅛ", "-5", "-"] {
            same(&["--", text], text);
        }
    }

    /// 거절할 때 알려 주는 옵션은 그 자리에서 정말 받는 것이다.
    #[test]
    fn a_refusal_names_the_options_that_work_there() {
        for (at, want, says_text) in [
            (
                &[][..],
                "--dir --yes --resume --version --insecure-http --help",
                true,
            ),
            (&["tasks"], "--dir --all --insecure-http --help", false),
            (
                &["show", "t"],
                "--steps --diff --insecure-http --help",
                false,
            ),
            (
                &["resume", "t"],
                "--dir --yes --insecure-http --help",
                false,
            ),
            (&["login"], "--insecure-http --help", false),
            (&["connect"], "--insecure-http --help", false),
            (&["agent", "rsi"], "--dir --insecure-http --help", false),
            (
                &["agent", "sessions"],
                "--dir --find --delete --delete-all --insecure-http --help",
                false,
            ),
        ] {
            let Command::Unknown { options, text, .. } = p(&[at, &["--모름"]].concat()) else {
                panic!("{at:?}");
            };
            assert_eq!((options.as_str(), text), (want, says_text), "{at:?}");
        }
        for at in [
            &[][..],
            &["tasks"],
            &["show", "t"],
            &["share", "t"],
            &["resume", "t"],
            &["agent"],
        ] {
            let Command::Unknown { options, .. } = p(&[at, &["--모름"]].concat()) else {
                panic!("{at:?}");
            };
            // `--insecure-http` 는 여기 오기 전에 뺀다.
            for o in options.split(' ').filter(|o| *o != "--insecure-http") {
                let got = p(&[at, &[o, "9999999"]].concat());
                assert!(!matches!(got, Command::Unknown { .. }), "{at:?} {o}");
            }
        }
    }

    /// 말없이 무시하면 빼려던 것이 공개되고(`share --no-dif`) 다른 폴더를 본다(`tasks --dir=w`).
    #[test]
    fn an_unknown_option_after_a_command_is_refused() {
        for (a, word, see) in [
            (&["share", "t", "--no-dif"][..], "--no-dif", "share --help"),
            (&["share", "t", "--yes", "-x"], "-x", "share --help"),
            // 옵션 자리의 모르는 것이 작업 id 가 없다는 말보다 먼저다.
            (&["share", "--no-dif", "t"], "--no-dif", "share --help"),
            (&["share", "-x"], "-x", "share --help"),
            (
                &["share", "t", "--no-diff --no-steps"],
                "--no-diff --no-steps",
                "share --help",
            ),
            (&["share", "t", "—no-diff"], "—no-diff", "share --help"),
            (&["show", "t", "--step"], "--step", "show --help"),
            (&["show", "t", "--dir", "w"], "--dir", "show --help"),
            (&["resume", "t", "--ye"], "--ye", "resume --help"),
            (
                &["resume", "t", "--dir", "w", "--link"],
                "--link",
                "resume --help",
            ),
            (&["tasks", "--dir=w"], "--dir=w", "help"),
            (&["tasks", "--dir", "w", "--al"], "--al", "help"),
            (&["login", "--url"], "--url", "help"),
            (&["status", "--all"], "--all", "help"),
            (&["connect", "a", "--dir"], "--dir", "help"),
            (&["connect", "-y"], "-y", "help"),
            (&["connect", "a", "—name"], "—name", "help"),
            (&["agent", "rsi", "--versoin"], "--versoin", "agent --help"),
            (&["agent", "rsi", "—dir", "w"], "—dir", "agent --help"),
            (&["agent", "sessions", "--all"], "--all", "agent --help"),
            (
                &["agent", "rsi", "--dir", "w", "--plan"],
                "--plan",
                "agent --help",
            ),
        ] {
            assert_eq!(refused(a), (word.to_owned(), see), "{a:?}");
        }
        for a in [
            &["agent", "rsi", "--dir", "w", "가"][..],
            &["agent", "sessions", "가"],
            &["agent", "sessions", "--delete"],
            &["agent", "sessions", "--", "가"],
        ] {
            assert_eq!(p(a), Command::Usage(AGENT_USAGE), "{a:?}");
        }
        // 값이 없는 --dir 로 엉뚱한 폴더를 보지 않는다.
        for (a, usage) in [
            (&["tasks", "--dir"][..], HELP),
            (&["resume", "t", "--dir"], RESUME_USAGE),
            (&["resume", "--dir"], RESUME_USAGE),
            (&["가", "--dir"], HELP),
            (&["agent", "가", "--dir"], AGENT_USAGE),
            (&["agent", "rsi", "--dir"], AGENT_USAGE),
            (&["agent", "sessions", "--dir"], AGENT_USAGE),
        ] {
            assert_eq!(p(a), Command::NoDir(usage), "{a:?}");
        }
        // 도움말을 찾으면 도움말이다.
        assert_eq!(
            p(&["share", "t", "--no-dif", "-h"]),
            Command::Help(SHARE_USAGE)
        );
    }

    /// 사용법에 적은 옵션은 모두 받는다 — 목록 한쪽만 고치면 여기서 안다.
    #[test]
    fn every_documented_option_is_known() {
        let mut seen = 0;
        for line in HELP.lines().chain([SHOW_USAGE, SHARE_USAGE, RESUME_USAGE]) {
            let Some((_, rest)) = line.split_once("openmake-code ") else {
                continue;
            };
            let cmd = rest.split(' ').next().unwrap_or_default();
            if !["show", "share", "resume", "tasks"].contains(&cmd) {
                continue;
            }
            for opt in rest.split('[').skip(1).filter_map(|o| o.split(']').next()) {
                let mut argv = vec![cmd];
                argv.extend((cmd != "tasks").then_some("t"));
                argv.extend(opt.split(' '));
                let got = p(&argv);
                assert!(!matches!(got, Command::Unknown { .. }), "{argv:?}");
                seen += 1;
            }
        }
        assert!(seen > 12, "{seen}");
        for cmd in ["share", "resume"] {
            assert!(!matches!(p(&[cmd, "t", "-y"]), Command::Unknown { .. }));
        }
    }

    /// `share t no-diff` 가 diff 를 공개하지 않는다.
    #[test]
    fn a_word_that_a_command_does_not_take_is_refused() {
        for (a, word, help) in [
            (
                &["share", "t", "no-diff", "--yes"][..],
                "no-diff",
                "share --help",
            ),
            (
                &["share", "t", "--", "--no-diff"],
                "--no-diff",
                "share --help",
            ),
            (&["show", "t", "u"], "u", "show --help"),
            (
                &["resume", "t", "--dir", "w", "yes"],
                "yes",
                "resume --help",
            ),
            (&["tasks", "all"], "all", "help"),
            (&["login", "https://a"], "https://a", "help"),
            (&["status", ""], "", "help"),
        ] {
            let word = word.to_owned();
            assert_eq!(p(a), Command::Extra { word, help }, "{a:?}");
        }
    }

    /// 목표·질문 뒤에서 아는 옵션을 잘못 치면 글에 붙여 다른 폴더에서 돌리지 않는다.
    #[test]
    fn a_mistyped_option_after_the_text_is_refused() {
        for word in [
            "--dir=w",
            "--yes=1",
            "--ye",
            "--yess",
            "--yse",
            "--YES",
            "-yes",
            "—yes",
            "—dir",
            "--di",
            "--resum",
            "--reusme",
            "--insecure",
            "--insecure-htp",
        ] {
            assert_eq!(refused(&["가", word]), (word.to_owned(), "help"));
            assert_eq!(
                refused(&["--yes", "가", "나", word]),
                (word.to_owned(), "help")
            );
        }
        for word in [
            "--dir=w",
            "--pla",
            "--plam",
            "--modle",
            "--model=x",
            "--autoedit",
            "--ask",
            "--max-step=3",
            "--contineu",
            "–plan",
        ] {
            assert_eq!(
                refused(&["agent", "가", word]),
                (word.to_owned(), "agent --help")
            );
        }
        // 닮지 않은 것, 한 글자 옵션, 빈칸이 든 글은 할 일의 일부다.
        for word in [
            "--force",
            "--verbose",
            "--dry-run",
            "--d",
            "-d",
            "-re",
            "-rf",
            "-5",
            "—",
            "dir=w",
            "yes",
            "--ye 옵션",
        ] {
            let text = format!("가 {word}");
            assert_eq!(p(&["가", word]), goal(&text, ".", false, false));
            let q = p(&["agent", "가", word]);
            assert!(matches!(q, Command::Agent { question: Some(q), .. } if q == text));
        }
    }

    #[test]
    fn everything_after_the_end_mark_is_text() {
        assert_eq!(p(&["--"]), Command::Help(HELP));
        assert_eq!(
            p(&["--dir", "w", "--", "--yes", "가"]),
            goal("--yes 가", "w", false, false)
        );
        assert_eq!(p(&["--", "login"]), goal("login", ".", false, false));
        assert_eq!(
            p(&["가", "-y", "--", "--dir=w"]),
            goal("가 --dir=w", ".", true, false)
        );
        assert_eq!(
            p(&["--", "가", "--", "나"]),
            goal("가 -- 나", ".", false, false)
        );
        assert_eq!(
            p(&["connect", "a", "--", "--name", "-h"]),
            Command::Connect(vec!["a".into(), "--name".into(), "-h".into()])
        );
        for a in [
            &["resume", "--", "-t"][..],
            &["resume", "--yes", "--", "-t"],
        ] {
            let yes = a.len() == 4;
            let (task, dir) = ("-t".into(), ".".into());
            assert_eq!(p(a), Command::Resume { task, dir, yes });
        }
        for a in [&["agent", "--", "--plan"][..], &["agent", "--", "rsi"]] {
            let want = a[2];
            let q = p(a);
            assert!(
                matches!(&q, Command::Agent { question: Some(q), opts, .. } if q == want && !opts.plan),
                "{q:?}"
            );
        }
        // `--dir` 의 값도 아니다.
        assert_eq!(p(&["가", "--dir", "--", "w"]), Command::NoDir(HELP));
    }

    #[test]
    fn a_folder_before_an_agent_command_is_its_folder() {
        let dir = "w".to_owned();
        assert_eq!(
            p(&["agent", "--dir", "w", "rsi"]),
            Command::AgentRsi { dir }
        );
        assert_eq!(
            p(&["agent", "--dir", "w", "sessions", "--delete-all"]),
            Command::AgentSessions {
                dir: "w".into(),
                what: SessionsCommand::DeleteAll
            }
        );
        let q = p(&["agent", "--dir", "w", "rsi", "가"]);
        assert!(
            matches!(q, Command::Agent { question: Some(q), dir, .. } if q == "rsi 가" && dir == "w")
        );
    }

    #[test]
    fn connect_takes_every_word_as_a_folder() {
        for dirs in [&["a", "b"][..], &["- 폴더"], &["./--이름"], &["—"]] {
            let want = dirs.iter().map(|d| (*d).to_owned()).collect();
            assert_eq!(p(&[&["connect"], dirs].concat()), Command::Connect(want));
        }
    }

    /// `--dir` 의 값은 옵션처럼 생겨도 폴더다(Node 판과 같다).
    #[test]
    fn the_value_of_dir_is_not_an_option() {
        assert_eq!(
            p(&["resume", "t", "--dir", "-w"]),
            Command::Resume {
                task: "t".into(),
                dir: "-w".into(),
                yes: false
            }
        );
        for (value, a) in [("-y", "resume"), ("--yes", "resume")] {
            let (task, dir) = ("t".into(), value.into());
            assert_eq!(
                p(&[a, "t", "--dir", value]),
                Command::Resume {
                    task,
                    dir,
                    yes: false
                }
            );
        }
        assert_eq!(
            p(&["가", "--dir", "--resume"]),
            goal("가", "--resume", false, false)
        );
        assert_eq!(
            p(&["--dir", "a", "가", "--dir", "b"]),
            goal("가", "b", false, false)
        );
        let dir = "—w".to_owned();
        assert_eq!(
            p(&["tasks", "--dir", "—w", "--all"]),
            Command::Tasks { all: true, dir }
        );
    }

    #[test]
    fn agent_setup_is_always_a_command() {
        assert_eq!(p(&["agent", "setup"]), Command::AgentSetup);
        assert_eq!(p(&["agent", "setup", "해줘"]), Command::Usage(AGENT_USAGE));
        let add = |from: &str| Command::BundleAdd {
            from: from.to_owned(),
        };
        assert_eq!(p(&["agent", "bundle", "add", "./b"]), add("./b"));
        for bad in [
            &["agent", "bundle"][..],
            &["agent", "bundle", "add"],
            &["agent", "bundle", "add", "a", "b"],
            &["agent", "bundle", "add", "--dir"],
            &["agent", "bundle", "remove"],
            &["agent", "bundle", "drop", "a"],
            &["agent", "bundle", "add", "a", "--", "b"],
        ] {
            assert_eq!(p(bad), Command::Usage(AGENT_USAGE), "{bad:?}");
        }
        let remove = |name: &str| Command::BundleRemove { name: name.into() };
        assert_eq!(p(&["agent", "bundle", "remove", "a"]), remove("a"));
        assert_eq!(p(&["agent", "bundle", "remove", "--", "-a"]), remove("-a"));
        assert!(HELP.contains("agent setup"));
    }

    /// 옵션 뒤에 온 명령이 할 일로 서버에 가지 않는다. 명령 이름으로 시작하는 할 일은 그대로 간다.
    #[test]
    fn a_late_command_never_turns_into_a_goal() {
        const ID: &str = "11111111-2222-4333-8444-555555555555";
        let before: [(&[&str], bool, bool); 4] = [
            (&["--dir", "w"], false, false),
            (&["--yes", "--dir", "w"], true, false),
            (&["-y", "--dir", "w"], true, false),
            (&["--resume", "--dir", "w"], false, true),
        ];
        // 도움말에 있는 명령은 모두.
        let listed: Vec<&str> = HELP
            .lines()
            .filter_map(|l| l.strip_prefix("  openmake-code ")?.split(' ').next())
            .filter(|w| w.starts_with(|c: char| c.is_ascii_lowercase()))
            .collect();
        assert_eq!(listed.len(), 8, "{listed:?}");
        for (options, yes, resume) in before {
            for name in &listed {
                for after in [&[][..], &["--help"], &["--steps"]] {
                    let a = [options, &[*name], after].concat();
                    assert!(matches!(p(&a), Command::Usage(_)), "{a:?} {:?}", p(&a));
                }
            }
            for (command, usage) in [
                (&["help"][..], HELP),
                (&["tasks", "--all"], HELP),
                (&["show", ID], SHOW_USAGE),
                (&["show", ID, "--diff"], SHOW_USAGE),
                (&["share", ID, "--no-diff"], SHARE_USAGE),
                (&["resume", ID], RESUME_USAGE),
                (&["connect", "."], HELP),
                (&["connect", "./a", "../b", "/c", "~/d", "C:\\e"], HELP),
                (&["", "status"], HELP),
                (&[" ", "show", ID], SHOW_USAGE),
                (&["STATUS"], HELP),
                (&[" status "], HELP),
                (&["Resume", ID], RESUME_USAGE),
                (&["agent", "setup"], AGENT_USAGE),
                (&["agent", "sessions", "--delete-all"], AGENT_USAGE),
            ] {
                let a = [options, command].concat();
                assert_eq!(p(&a), Command::Usage(usage), "{a:?}");
            }
            for text in [
                &["status", "화면을", "고쳐줘"][..],
                &["show", "logs"],
                &["show", ID, "의", "결과를", "고쳐줘"],
                &["resume", "work"],
                &["share", "버튼"],
                &["connect", "the", "db"],
                &["connect", "/api", "를", "고쳐"],
                &["connect", "...", "/a"],
                &["connect", ".env"],
                &["show", "./a"],
                &["Status", "화면을", "고쳐줘"],
                &["connect", "a:b"],
                &["connect", "~버튼"],
                &["status", ID],
                &["login", "페이지"],
                &["agent", "고치기"],
                &["agent", "trust", "모델을", "고쳐"],
                &["status 확인"],
                &["고쳐줘", "status"],
            ] {
                let a = [options, text].concat();
                assert_eq!(p(&a), goal(&text.join(" "), "w", yes, resume), "{a:?}");
            }
            let a = [options, &["--", "status"]].concat();
            assert_eq!(p(&a), goal("status", "w", yes, resume));
        }
    }

    /// 다른 옵션 뒤에 온 명령의 이름이 모델에 가지 않는다. 그 낱말로 시작하는 질문은 그대로 간다.
    #[test]
    fn a_late_agent_command_never_turns_into_a_question() {
        let before: [&[&str]; 5] = [
            &["--provider", "l"],
            &["--plan"],
            &["--dir", "w", "--no-tui"],
            &["--model", "m", "--dir", "w"],
            &["--continue"],
        ];
        for options in before {
            for command in [
                &["setup"][..],
                &["setup", "--help"],
                &["sessions"],
                &["sessions", "--delete", "x"],
                &["sessions", "--delete-all"],
                &["sessions", "--dir", "w"],
                &["rsi"],
                &["rsi", "--dir", "w"],
                &["bundle", "add", "a"],
                &["bundle"],
                &["", "setup"],
                &[" ", "", "sessions", "--delete-all"],
                &["Setup"],
                &["sessions "],
                &["Bundle", "add", "a"],
            ] {
                let a = [&["agent"], options, command].concat();
                assert_eq!(p(&a), Command::Usage(AGENT_USAGE), "{a:?}");
            }
            for command in [
                &["trust"][..],
                &["trust", "forget", "a"],
                &["", "trust", "forget", "a"],
                &["TRUST"],
                &[" trust"],
                &["trust ", "forget", "a"],
                &["Trust", "forget", "a"],
            ] {
                let a = [&["agent"], options, command].concat();
                assert_eq!(p(&a), Command::Usage(TRUST_USAGE), "{a:?}");
            }
            for question in [
                &["setup", "해줘"][..],
                &["setup 이 뭐야"],
                &["sessions", "표를", "고쳐줘"],
                &["rsi", "가"],
                &["고쳐줘", "setup"],
                &["고쳐줘", "", "setup"],
                &["help", "me"],
                &["Trust", "모델이", "뭐야"],
                &["Trust 가 뭐야"],
                &["--", "help"],
                &["help", "--", "me"],
                &["--", "setup"],
            ] {
                let a = [&["agent"], options, question].concat();
                let want = question.join(" ");
                let want = want.replacen("-- ", "", 1);
                let got = p(&a);
                assert!(
                    matches!(&got, Command::Agent { question: Some(q), .. } if *q == want),
                    "{a:?} {got:?}"
                );
            }
        }
    }

    /// 거두려던 말이 모델에 가지 않는다. 한 덩이로 묶은 말과 `--` 뒤의 말만 질문이다.
    #[test]
    fn trust_never_turns_into_a_question() {
        let forget = |folder: &str| Command::TrustForget {
            folder: folder.into(),
        };
        for a in [&["agent", "trust"][..], &["agent", "--dir", "w", "trust"]] {
            assert_eq!(p(a), Command::Trust, "{a:?}");
        }
        assert_eq!(p(&["agent", "trust", "forget", "./b"]), forget("./b"));
        assert_eq!(p(&["agent", "trust", "forget", "--", "-b"]), forget("-b"));
        for a in [
            &["agent", "trust", "forget"][..],
            &["agent", "trust", "forget", "a", "b"],
            &["agent", "trust", "forget", "a", "--dir", "w"],
            &["agent", "trust", "forget", "a", "--", "b"],
            &["agent", "trust", "list"],
            &["agent", "trust", "this", "code"],
            &["agent", "trust", "--", "me"],
            &["agent", "--dir", "w", "trust", "forget", "a", "b"],
            &["agent", "--plan", "trust", "forget", "a"],
            &["agent", "--no-tui", "trust"],
        ] {
            assert_eq!(p(a), Command::Usage(TRUST_USAGE), "{a:?}");
        }
        let late = p(&["agent", "--no-tui", "bundle", "remove", "a"]);
        assert_eq!(late, Command::Usage(AGENT_USAGE));
        for a in [
            &["agent", "trust", "--help"][..],
            &["agent", "trust", "forget", "--help"],
        ] {
            assert_eq!(p(a), Command::Help(AGENT_USAGE), "{a:?}");
        }
        for a in [
            &["agent", "trust", "--al"][..],
            &["agent", "trust", "forget", "--al"],
            &["agent", "trust", "forget", "--al", "b"],
        ] {
            assert!(matches!(p(a), Command::Unknown { .. }), "{a:?}");
        }
        for (a, want) in [
            (&["agent", "trust forget a b"][..], "trust forget a b"),
            (&["agent", "--plan", "bundle 이 뭐야"], "bundle 이 뭐야"),
            (&["agent", "--", "trust", "me"], "trust me"),
        ] {
            let got = p(a);
            assert!(
                matches!(&got, Command::Agent { question: Some(q), .. } if *q == want),
                "{got:?}"
            );
        }
    }
}
