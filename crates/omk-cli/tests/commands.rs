//! 연결 없는 명령 — 도움말·인자, login, status, tasks, show, share. 표준 출력·오류와 종료 코드를 글자까지 고정한다.
//! 기대값은 Node 판(openmake_llm 의 `apps/cli`)의 출력이다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use serde_json::{Value, json};
use support::{DROP, HOST_ID, Hello, KEY, Pc, Server, detail, failed, ok, task};

const NOT_LOGGED_IN: &str = "먼저 `openmake-code login` 을 실행하세요.\n";

fn pc() -> (Server, Pc) {
    let s = Server::start(Hello::Ready);
    let pc = Pc::logged_in(&s.url());
    (s, pc)
}

#[test]
fn help_is_shown_without_login() {
    let pc = Pc::new();
    for args in [&[][..], &["help"], &["--help"], &["-h"], &[""]] {
        let r = pc.run(args);
        assert_eq!((r.code, r.err.as_str()), (Some(0), ""));
        assert!(r.out.starts_with("OpenMake Code — 로컬 코딩 에이전트 CLI\n\n사용법:\n  openmake-code login              API key·서버 URL 저장\n"));
        assert!(r.out.ends_with("나갑니다. OMK_INSECURE_HTTP=1 과 같음)\n"));
        for cmd in [
            "connect [dir]",
            "status",
            "tasks",
            "show",
            "resume",
            "share",
        ] {
            assert!(r.out.contains(&format!("\n  openmake-code {cmd}")), "{cmd}");
        }
    }
}

/// 로그인한 PC 에서도 판과 도움말을 묻거나 옵션을 잘못 친 것이 서버에 닿지 않는다. Node 판은 작업을 만들거나 그 옵션을 무시한다.
#[test]
fn a_mistyped_option_never_reaches_the_server() {
    if support::on_node() {
        return;
    }
    let (s, pc) = pc();
    let version = format!("openmake-code {}\n", env!("CARGO_PKG_VERSION"));
    for args in [&["--version"][..], &["-V"], &["--insecure-http", "-V"]] {
        assert_eq!(pc.run(args), ok(version.clone()), "{args:?}");
    }
    for (args, word, see) in [
        (&["--versoin"][..], "--versoin", "help"),
        (&["--versoin", "가"], "--versoin", "help"),
        (&["--yes", "--versoin"], "--versoin", "help"),
        (&["agent", "--versoin"], "--versoin", "agent --help"),
        (&["agent", "rsi", "--versoin"], "--versoin", "agent --help"),
        // 무시하면 diff 까지 공개된다.
        (
            &["share", "t1", "--no-dif", "--yes"],
            "--no-dif",
            "share --help",
        ),
        (&["show", "t1", "--step"], "--step", "show --help"),
        (&["resume", "t1", "--ye"], "--ye", "resume --help"),
        (&["tasks", "--al"], "--al", "help"),
        (&["status", "--al"], "--al", "help"),
        (&["login", "--url"], "--url", "help"),
        (&["connect", "--dir", "."], "--dir", "help"),
        // 글에 붙이면 지금 폴더에서 돈다.
        (&["가", "--dir=w"], "--dir=w", "help"),
        (&["agent", "가", "--pla"], "--pla", "agent --help"),
        // 한글 자판으로 친 `-y`·`-h`.
        (&["-ㅛ", "가"], "-ㅛ", "help"),
        (&["agent", "-ㅗ"], "-ㅗ", "agent --help"),
        (&["-5"], "-5", "help"),
        (&["-"], "-", "help"),
    ] {
        let want = format!(
            "\x1b[31m오류: 모르는 옵션입니다: {word}. `openmake-code {see}` 참고.\n쓸 수 있는 옵션: --"
        );
        let r = pc.run(args);
        assert_eq!((r.code, r.out.as_str()), (Some(1), ""), "{args:?}");
        assert!(r.err.starts_with(&want), "{args:?}: {}", r.err);
    }
    let r = pc.run(&["--versoin"]);
    let want = "쓸 수 있는 옵션: --dir --yes --resume --version --insecure-http --help\n\
                옵션이 아니라 할 일의 글이면 `--` 뒤에 적으세요.\x1b[0m\n";
    assert!(r.err.ends_with(want), "{}", r.err);
    // `=` 로 붙인 값은 어떻게 적는지까지 알린다. 그 명령이 받지 않는 옵션이면 권하지 않는다.
    for (args, hint) in [
        (&["가", "--dir=w"][..], Some("--dir <폴더>")),
        (&["tasks", "--dir=w"], Some("--dir <폴더>")),
        (&["agent", "--model=m"], Some("--model <id>")),
        (&["connect", "--dir=w"], None),
        (&["가", "--yes=1"], None),
    ] {
        let r = pc.run(args);
        let got = r
            .err
            .lines()
            .find_map(|l| l.strip_prefix("값은 `=` 없이 띄어 적으세요: "));
        let got = got.map(|g| g.trim_end_matches("\x1b[0m"));
        assert_eq!((r.code, got), (Some(1), hint), "{args:?}: {}", r.err);
    }
    let r = pc.run(&["login", "--url"]);
    let want = "쓸 수 있는 옵션: --insecure-http --help\x1b[0m\n";
    assert!(r.err.ends_with(want), "{}", r.err);
    let r = pc.run(&["share", "t1", "no-diff", "--yes"]);
    let want = "\x1b[31m오류: 받지 않는 인자입니다: \"no-diff\". `openmake-code share --help` 참고.\x1b[0m\n";
    assert_eq!(r, failed("", want));
    let help = pc.run(&["help"]);
    for line in ["agent              터미널에서 말로 시킨다", "--version "] {
        let line = format!("\n  openmake-code {line}");
        assert!(help.out.contains(&line), "{line}");
    }
    for args in [
        &["login", "--help"][..],
        &["status", "-h"],
        &["tasks", "--help"],
    ] {
        assert_eq!(pc.run(args), help, "{args:?}");
    }
    let r = pc.run(&["agent", "--help"]);
    assert_eq!((r.code, r.err.as_str()), (Some(0), ""));
    assert!(
        r.out.starts_with("사용법: openmake-code agent "),
        "{}",
        r.out
    );
    assert!(s.all_requests().is_empty() && s.hellos().is_empty());
}

#[test]
fn every_command_needs_login() {
    let pc = Pc::new();
    for args in [
        &["status"][..],
        &["connect"],
        &["connect", "a", "b"],
        &["tasks"],
        &["show", "t"],
        &["share", "t"],
        &["resume", "t"],
        &["목표"],
        &["--resume"],
    ] {
        assert_eq!(pc.run(args), failed("", NOT_LOGGED_IN), "{args:?}");
    }
}

#[test]
fn missing_arguments_print_usage() {
    let pc = Pc::new();
    for (args, want) in [
        (
            &["show"][..],
            "사용법: openmake-code show <taskId> [--steps] [--diff]\n",
        ),
        (
            &["share", "--link"],
            "사용법: openmake-code share <taskId> [--link] [--no-steps] [--no-diff] [--no-artifacts] [--preview] [--republish] [--open] [--off] [--yes]\n",
        ),
        (
            &["resume", "--yes"],
            "사용법: openmake-code resume <taskId> [--dir .] [--yes]\n",
        ),
        (
            &["--yes"],
            "목표를 입력하세요. `openmake-code help` 참고.\n",
        ),
    ] {
        assert_eq!(pc.run(args), failed("", want), "{args:?}");
    }
    // 사용법만 내면 무엇이 틀렸는지 알 수 없다.
    for (args, usage) in [
        (&["가", "--dir"][..], "OpenMake Code"),
        (&["resume", "t", "--dir"], "사용법: openmake-code resume "),
        (&["agent", "--dir"], "사용법: openmake-code agent "),
    ] {
        let r = pc.run(args);
        assert_eq!((r.code, r.out.as_str()), (Some(1), ""), "{args:?}");
        let rest = r
            .err
            .strip_prefix("`--dir` 뒤에 폴더를 적으세요. 예: --dir ./내-프로젝트\n\n");
        assert!(
            rest.is_some_and(|u| u.starts_with(usage)),
            "{args:?}: {}",
            r.err
        );
    }
}

// ── login ──────────────────────────────────────────────────────

#[test]
fn login_saves_the_node_config_file() {
    let pc = Pc::new();
    let r = pc.run_with(&["login"], &["https://example.invalid:1//", KEY]);
    let id = std::fs::read_to_string(pc.home.join(".openmake/device-id")).unwrap();
    assert_eq!(
        r,
        ok(format!(
            "서버 URL [http://localhost:52416]: API key (omk_live_...): \x1b[32m✓ 저장됨\x1b[0m (~/.openmake/config.json, PC id={}…)\n",
            &id[..8]
        ))
    );
    assert_eq!(
        pc.config(),
        format!("{{\n  \"serverUrl\": \"https://example.invalid:1\",\n  \"apiKey\": \"{KEY}\"\n}}")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(pc.home.join(".openmake/config.json")).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn login_keeps_saved_values_on_empty_input() {
    let pc = Pc::logged_in("https://saved.invalid");
    let before = pc.config();
    let r = pc.run_with(&["login"], &["", ""]);
    assert!(
        r.out.starts_with("서버 URL [https://saved.invalid]: "),
        "{}",
        r.out
    );
    assert!(r.out.contains("PC id=aaaaaaaa…"), "{}", r.out);
    assert!(!r.out.contains(KEY), "저장된 키를 보이지 않는다");
    assert_eq!(pc.config(), before);
}

#[test]
fn login_refuses_a_wrong_key_and_end_of_input() {
    let pc = Pc::new();
    let r = pc.run_with(&["login"], &["", "wrong"]);
    assert_eq!(
        r,
        failed(
            "서버 URL [http://localhost:52416]: API key (omk_live_...): ",
            "\x1b[31mAPI key 형식이 올바르지 않습니다 (omk_live_ 로 시작). 설정에서 발급하세요.\x1b[0m\n"
        )
    );
    assert_eq!(
        pc.run(&["login"]),
        ok("서버 URL [http://localhost:52416]: ")
    );
    assert!(!pc.home.join(".openmake/config.json").exists());
}

// ── 암호화 없는 원격 서버 ──────────────────────────────────────

const REMOTE: &str = "http://bridge.invalid:52416";
const REFUSED: &str = "\x1b[31m서버 주소가 암호화되지 않은 http:// 입니다 — 인증 정보와 파일 내용이 그대로 드러나 연결하지 않습니다. https:// 주소를 쓰세요.\n믿을 수 있는 망이라 그대로 쓰려면 --insecure-http 를 붙이거나 OMK_INSECURE_HTTP=1 로 실행하세요.\x1b[0m\n";

#[test]
fn every_command_refuses_a_plain_remote_server() {
    let pc = Pc::logged_in(REMOTE);
    for args in [
        &["status"][..],
        &["connect"],
        &["tasks"],
        &["show", "x"],
        &["share", "x"],
        &["resume", "x"],
        &["목표"],
        &["목표", "--resume"],
    ] {
        assert_eq!(pc.run(args), failed("", REFUSED), "{args:?}");
    }
}

/// 키를 묻기 전에 거절하고 아무것도 저장하지 않는다.
#[test]
fn login_refuses_a_plain_remote_server() {
    let pc = Pc::new();
    let r = pc.run_with(&["login"], &[REMOTE]);
    assert_eq!(r, failed("서버 URL [http://localhost:52416]: ", REFUSED));
    assert!(!pc.home.join(".openmake/config.json").exists());
}

#[test]
fn the_option_or_the_variable_lets_a_plain_remote_server_through() {
    let pc = Pc::logged_in(REMOTE);
    for args in [
        &["status", "--insecure-http"][..],
        &["--insecure-http", "status"],
    ] {
        let r = pc.run(args);
        assert!(r.err.starts_with("상태 조회 실패"), "{args:?}: {}", r.err);
    }
    for (value, through) in [("1", true), ("0", false)] {
        let out = pc
            .command(&["status"])
            .env("OMK_INSECURE_HTTP", value)
            .output()
            .unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(err.starts_with("상태 조회 실패"), through, "{value}: {err}");
    }
    // `--` 뒤의 것은 목표 글이지 허용이 아니다.
    if !support::on_node() {
        let r = pc.run(&["가", "--", "--insecure-http"]);
        assert_eq!((r.code, r.err.as_str()), (Some(1), REFUSED));
    }
}

#[test]
fn https_and_this_pc_are_not_refused() {
    for url in [
        "https://bridge.invalid",
        "http://127.0.0.1:1",
        "http://localhost:1",
    ] {
        let r = Pc::logged_in(url).run(&["status"]);
        assert!(r.err.starts_with("상태 조회 실패"), "{url}: {}", r.err);
    }
}

// ── status ─────────────────────────────────────────────────────

#[test]
fn status_shows_ids_and_devices() {
    let (s, pc) = pc();
    let head = format!(
        "서버: {}\n로컬 실행 기능: 활성\n이 PC id(hostId): {HOST_ID}\n현재 폴더의 디바이스 id: {} ({})\n",
        s.url(),
        pc.device(),
        pc.work_str()
    );
    assert_eq!(
        pc.run(&["status"]),
        ok(format!(
            "{head}접속 디바이스: 없음 — `openmake-code connect` 로 연결하세요.\n"
        ))
    );
    s.reset("GET /api/local-bridge/status");
    s.on(
        "GET /api/local-bridge/status",
        200,
        json!({"enabled": false, "connected": true, "devices": [
            {"deviceId": "0123456789", "hostId": "h", "label": "PC · repo", "folderName": "repo", "connectedAt": 1}
        ]}),
    );
    assert_eq!(
        pc.run(&["status"]),
        ok(format!(
            "{}접속 디바이스:\n  - PC · repo (01234567…) → repo\n",
            head.replace("활성", "비활성(LOCAL_EXECUTOR_ENABLED=false)")
        ))
    );
    // 키는 헤더로만 간다.
    let r = &s.all_requests()[0];
    assert_eq!(r.headers["x-api-key"], KEY);
    assert!(!r.line.contains(KEY));
}

#[test]
fn status_failures() {
    let (s, pc) = pc();
    for (code, body, want) in [
        (401, json!("인증이 필요합니다"), "인증이 필요합니다"),
        (DROP, json!(null), "fetch failed"),
    ] {
        s.reset("GET /api/local-bridge/status");
        s.on("GET /api/local-bridge/status", code, body);
        assert_eq!(
            pc.run(&["status"]),
            failed("", format!("상태 조회 실패: {want}\n"))
        );
    }
}

/// 까닭 코드로 온 것은 이 터미널의 글로, 모르는 코드와 옛 서버의 것은 서버의 글로 보인다.
#[test]
fn a_known_reason_is_told_in_our_own_words() {
    let (s, pc) = pc();
    let error = |details: Value| json!({"code": "X", "message": "서버의 글", "details": details});
    for (code, details, want) in [
        (
            401,
            json!({"reason": "AUTH_REQUIRED"}),
            "로그인이 필요합니다 — `openmake-code login` 으로 다시 로그인하세요",
        ),
        (
            429,
            json!({"reason": "TOO_MANY_REQUESTS", "retryAfter": 700}),
            "요청이 너무 잦습니다 — 약 12분 뒤에 다시 하세요",
        ),
        (
            429,
            json!({"reason": "TOO_MANY_REQUESTS"}),
            "요청이 너무 잦습니다 — 잠시 뒤에 다시 하세요",
        ),
        (
            429,
            json!({"reason": "QUOTA_EXCEEDED", "quotaType": "weekly", "retryAfter": 200_000}),
            "사용 한도를 다 썼습니다 — 약 3일 뒤에 풀립니다",
        ),
        (
            429,
            json!({"reason": "BRAND_NEW", "retryAfter": 5}),
            "서버의 글",
        ),
        // 코드와 상태가 어긋나면 코드를 믿는다.
        (
            401,
            json!({"reason": "TOO_MANY_REQUESTS", "retryAfter": 5}),
            "요청이 너무 잦습니다 — 5초 뒤에 다시 하세요",
        ),
        // 목표의 길이가 아닌 값이 틀렸으면 서버의 글에 까닭이 있다.
        (
            400,
            json!({"reason": "INVALID_FIELDS", "fields": [{"field": "goal", "issue": "custom"}]}),
            "서버의 글",
        ),
        (
            400,
            json!({"reason": "INVALID_FIELDS", "fields": [
                {"field": "goal", "issue": "too_big", "maximum": 9}, {"field": "deviceId", "issue": "too_big", "maximum": 64}]}),
            "서버의 글",
        ),
        (429, json!(null), "서버의 글"),
    ] {
        s.reset("GET /api/local-bridge/status");
        s.on("GET /api/local-bridge/status", code, error(details));
        assert_eq!(
            pc.run(&["status"]),
            failed("", format!("상태 조회 실패: {want}\n"))
        );
    }
}

// ── tasks ──────────────────────────────────────────────────────

fn list_line(pc: &Pc) -> String {
    format!(
        "GET /api/agent-tasks?executor=local&deviceId={}",
        pc.device()
    )
}

#[test]
fn tasks_lists_this_folder() {
    let (s, pc) = pc();
    let tasks = json!({"total": 4, "tasks": [
        task("0123456789abcdef", "failed", json!({"resumable": true, "progress": 41.5, "folder_rel": "sub", "goal": format!("줄\n 바꿈  {}", "가".repeat(80))})),
        task("t2", "running", json!({"progress": 7, "goal": ""})),
        task("t3", "completed", json!({"progress": 100})),
        task("t4", "cancelled", json!({}))
    ]});
    s.on(&list_line(&pc), 200, tasks);
    let (work, device) = (pc.work_str(), &pc.device()[..8]);
    let first = format!(
        "  0123456789abcdef failed     42%  -  omk-task/01234567 · 폴더 sub \x1b[32m[resume 가능]\x1b[0m\n             줄 바꿈 {}\n  t2         running     7%  -  omk-task/t2 \x1b[36m[진행 중]\x1b[0m\n",
        "가".repeat(55)
    );
    let last = "  t4         cancelled   0%  -  omk-task/t4\n             합성 목표\n";
    assert_eq!(
        pc.run(&["tasks"]),
        ok(format!(
            "이 폴더({work}, 디바이스 {device}…)의 로컬 작업 3건 — 종료 작업은 --all:\n{first}{last}"
        ))
    );
    assert_eq!(
        pc.run(&["tasks", "--all"]),
        ok(format!(
            "이 폴더({work}, 디바이스 {device}…)의 로컬 작업 4건:\n{first}  t3         completed 100%  -  omk-task/t3\n             합성 목표\n{last}"
        ))
    );
}

/// 목록에서 옮겨 적은 ID 로 그 작업을 찾는다 — 서버는 전체 ID 로만 찾는다. `show` 의 머리와 `--resume` 의 안내도 같은 ID 다.
#[test]
fn a_listed_id_opens_the_task() {
    const ID: &str = "3f2b8c1e-7a4d-4e09-9b56-0c1d2e3f4a5b";
    let (s, pc) = pc();
    let one = || task(ID, "failed", json!({"resumable": true}));
    s.on(&list_line(&pc), 200, json!({"total": 1, "tasks": [one()]}));
    s.on(&format!("GET /api/agent-tasks/{ID}"), 200, detail(one()));
    let none = json!({"total": 0, "steps": []});
    s.on(&format!("GET /api/agent-tasks/{ID}/steps"), 200, none);
    let listed = pc.run(&["tasks"]).out;
    let id = listed.lines().nth(1).unwrap().split_whitespace().next();
    assert_eq!(id, Some(ID), "{listed}");
    let shown = pc.run(&["show", id.unwrap()]);
    assert_eq!(shown.code, Some(0), "{}", shown.err);
    assert!(shown.out.contains(ID), "{}", shown.out);
    let resumed = pc.run(&["--resume"]).out;
    let hint = format!("--resume: 재개 가능한 작업 {ID} 을 이어합니다");
    assert!(resumed.contains(&hint), "{resumed}");
}

#[test]
fn tasks_empty_and_other_folder() {
    let (s, pc) = pc();
    s.on(&list_line(&pc), 200, json!({"total": 0, "tasks": []}));
    let work = pc.work_str();
    let none = format!(
        "이 폴더({work})에 미종료·재개 가능한 로컬 작업이 없습니다. (`--all` 로 종료 작업 포함, 다른 폴더는 `--dir`)\n"
    );
    assert_eq!(pc.run(&["tasks"]), ok(none.as_str()));
    assert_eq!(
        pc.run(&["tasks", "--all"]),
        ok(format!("이 폴더({work})의 로컬 작업이 없습니다.\n"))
    );
    // --dir 는 그 폴더의 기기 id 로 묻는다.
    let mut c = pc.command(&["tasks", "--dir", &work]);
    c.current_dir(&pc.home);
    let o = c.output().unwrap();
    assert_eq!(String::from_utf8(o.stdout).unwrap(), none);

    let missing = pc.work.join("없음").to_string_lossy().into_owned();
    assert_eq!(
        pc.run(&["tasks", "--dir", "없음"]),
        failed(
            "",
            format!("\x1b[31m오류: 폴더가 존재하지 않습니다: {missing}\x1b[0m\n")
        )
    );
}

/// 같은 폴더는 심링크로 와도 같은 기기 id 다.
#[cfg(unix)]
#[test]
fn a_symlinked_folder_has_the_same_device_id() {
    let (s, pc) = pc();
    s.on(&list_line(&pc), 200, json!({"total": 0, "tasks": []}));
    let link = pc.home.join("link");
    std::os::unix::fs::symlink(&pc.work, &link).unwrap();
    let r = pc.run(&["tasks", "--all", "--dir", &link.to_string_lossy()]);
    assert_eq!(
        r,
        ok(format!(
            "이 폴더({})의 로컬 작업이 없습니다.\n",
            pc.work_str()
        ))
    );
}

/// 시각은 이 PC 의 시간대로 — `TZ` 를 따르는 OS 에서만 정한 값을 볼 수 있다.
#[cfg(unix)]
#[test]
fn task_time_is_local() {
    let (s, pc) = pc();
    let t = json!({"created_at": "2026-01-31T15:04:05.000Z"});
    s.on(
        &list_line(&pc),
        200,
        json!({"total": 1, "tasks": [task("t1", "failed", t)]}),
    );
    let r = pc.run(&["tasks"]);
    assert!(
        r.out.contains("  0%  2/1 00:04  omk-task/t1\n"),
        "{}",
        r.out
    );
}

#[test]
fn server_error_text_is_shown() {
    let (s, pc) = pc();
    s.on(&list_line(&pc), 403, json!("권한이 없습니다"));
    assert_eq!(
        pc.run(&["tasks"]),
        failed("", "\x1b[31m오류: 권한이 없습니다\x1b[0m\n")
    );
    assert_eq!(
        pc.run(&["show", "t9"]),
        failed("", "\x1b[31m오류: 없는 경로\x1b[0m\n")
    );
}

// ── show ───────────────────────────────────────────────────────

fn step(kind: &str, tool: Option<&str>, content: &str) -> Value {
    json!({"step_number": 1, "step_type": kind, "tool_name": tool, "content": content, "created_at": null})
}

#[test]
fn show_summary_steps_and_diff() {
    let (s, pc) = pc();
    let t = json!({"progress": 100, "goal": "나".repeat(201), "folder_rel": "sub", "result": "끝\n둘째 줄", "error": "옛 사유"});
    s.on(
        "GET /api/agent-tasks/0123456789abcdef",
        200,
        detail(task("0123456789abcdef", "completed", t)),
    );
    s.on(
        "GET /api/agent-tasks/0123456789abcdef/steps",
        200,
        json!({"total": 8, "steps": [
            step("assistant_tool_call", Some("read_file"), "x"),
            step("tool_result", Some("read_file"), &format!(" a\n b {}", "다".repeat(120))),
            step("tool_result", None, "  "),
            step("judge", None, "통과"),
            step("retry", None, "다시"),
            step("hitl_degrade", None, ""),
            step("diff", None, "--- a\n+++ b"),
            step("diff", None, "--- c")
        ]}),
    );
    s.on(
        "GET /api/agent-tasks/0123456789abcdef/subagents",
        200,
        json!({"traces": [
            {"traceId": "1", "origin": "spawn_agents", "subIndex": 1, "label": "조사", "status": "completed", "startedAt": "", "finishedAt": null, "steps": [
                {"seq": 1, "type": "tool_call", "tool": "grep", "content": "a\nb", "at": ""},
                {"seq": 2, "type": "final", "tool": null, "content": "끝", "at": ""}
            ]},
            {"traceId": "2", "origin": "delegate", "subIndex": 0, "label": null, "status": "failed", "startedAt": "", "finishedAt": null, "steps": [
                {"seq": 1, "type": "error", "tool": null, "content": null, "at": ""}
            ]}
        ]}),
    );
    let head = format!(
        "\x1b[1m0123456789abcdef\x1b[0m  \x1b[32mcompleted\x1b[0m 100%  -\n목표: {}… (201자)\n폴더: sub\n브랜치: omk-task/01234567\n\x1b[2m스텝 8개 · 도구 호출 1회 · 재시도 1회 · diff 2건\x1b[0m\n\n\x1b[1m결과\x1b[0m\n끝\n둘째 줄\n\n\x1b[2m(이전 시도 사유: 옛 사유)\x1b[0m\n",
        "나".repeat(200)
    );
    let steps = format!(
        "\n\x1b[1m진행 기록\x1b[0m\n  read_file: a b {}\n  \x1b[35m판정\x1b[0m: 통과\n  \x1b[33m재시도\x1b[0m: 다시\n  \x1b[33m승인 무응답 강등\x1b[0m\n\n\x1b[1m서브에이전트 활동\x1b[0m (2건)\n  \x1b[36m병렬 서브 #2\x1b[0m · 조사 (2단계)\n    \x1b[2mgrep\x1b[0m: a b\n    \x1b[32mfinal\x1b[0m: 끝\n  \x1b[36m전문가 위임\x1b[0m (1단계)\n    \x1b[31merror\x1b[0m: \n",
        "다".repeat(96)
    );
    let diff = "\n\x1b[1m변경분\x1b[0m\n--- a\n+++ b\n--- c\n";
    let id = "0123456789abcdef";
    assert_eq!(
        pc.run(&["show", id]),
        ok(format!(
            "{head}\n\x1b[2m--steps 로 진행 기록, --diff 로 변경분을 볼 수 있습니다.\x1b[0m\n"
        ))
    );
    assert_eq!(
        pc.run(&["show", id, "--steps", "--diff"]),
        ok(format!("{head}{steps}{diff}"))
    );
}

/// 한도에 가까워져 바뀐 단계는 이름과 까닭을 보이고, 모르는 단계는 넘긴다.
#[test]
fn show_names_the_steps_near_the_limit() {
    let (s, pc) = pc();
    let t = json!({"goal": "", "executor": "server"});
    s.on(
        "GET /api/agent-tasks/t1",
        200,
        detail(task("t1", "running", t)),
    );
    let bare = json!({"step_number": 5, "step_type": "deliver_first"});
    s.on(
        "GET /api/agent-tasks/t1/steps",
        200,
        json!({"total": 5, "steps": [
            step("deliver_first", None, "실행 한도의 70%를 넘김(토큰)"),
            step("brand_new_step", None, "모르는 단계"),
            step("", None, ""),
            step("final_turn", None, "자원 상한 임박(남은 턴)\n— 최종 정리로 전환"),
            bare
        ]}),
    );
    let r = pc.run(&["show", "t1", "--steps"]);
    assert_eq!((r.code, r.err.as_str()), (Some(0), ""));
    let want = "\n\x1b[1m진행 기록\x1b[0m\n  \x1b[33m산출물부터 만들기\x1b[0m: 실행 한도의 70%를 넘김(토큰)\n  \x1b[33m마무리\x1b[0m: 자원 상한 임박(남은 턴) — 최종 정리로 전환\n  \x1b[33m산출물부터 만들기\x1b[0m: \n";
    assert!(r.out.ends_with(want), "{}", r.out);
    assert!(r.out.contains("스텝 5개"), "{}", r.out);
}

#[test]
fn show_without_records() {
    let (s, pc) = pc();
    let t = json!({"goal": "", "error": "시간 초과", "executor": "server"});
    s.on(
        "GET /api/agent-tasks/t1",
        200,
        detail(task("t1", "failed", t)),
    );
    let head = "\x1b[1mt1\x1b[0m  \x1b[31mfailed\x1b[0m 0%  -\n\x1b[2m스텝 0개 · 도구 호출 0회\x1b[0m\n\n\x1b[31m오류: 시간 초과\x1b[0m\n";
    // 기록 조회가 404 여도 작업은 보인다.
    assert_eq!(pc.run(&["show", "t1"]), ok(head));
    assert_eq!(
        pc.run(&["show", "t1", "--steps", "--diff"]),
        ok(format!(
            "{head}\n\x1b[1m진행 기록\x1b[0m\n  (표시할 기록 없음)\n\n\x1b[1m변경분\x1b[0m\n  (변경분 없음 — worktree 격리가 없었거나 변경이 없었다)\n"
        ))
    );
}

// ── share ──────────────────────────────────────────────────────

const SHARE: &str = "GET /api/agent-tasks/t1/share";
const PREVIEW: &str = "POST /api/agent-tasks/t1/share/preview";
const PUBLISH: &str = "POST /api/agent-tasks/t1/share";

fn shared(visibility: &str) -> Value {
    json!({"share": {
        "shareId": "s1", "visibility": visibility, "shareToken": "tok", "includeSteps": true, "includeDiff": true,
        "includeArtifacts": true, "sharedAt": null, "path": "/shared/task/s1"
    }})
}

fn document(steps: usize) -> Value {
    let steps: Vec<Value> = (1..=steps)
        .map(|n| json!({"n": n, "type": "final", "text": format!("글{n}")}))
        .collect();
    json!({
        "taskId": "t1", "goal": "공유 목표", "result": "공유 결과", "status": "completed",
        "summary": {"turns": 3, "toolCalls": 5, "retries": 1, "diffs": 1, "artifacts": 3},
        "steps": steps, "diffs": ["가나", "다"],
        "artifacts": [
            {"id": "a", "title": "문서", "kind": "markdown", "body": "본문"},
            {"id": "b", "title": "화면", "kind": "html", "body": null, "viewerId": "v1"},
            {"id": "c", "title": "그림", "kind": "svg", "viewerId": "v2"}
        ],
        "createdAt": null, "completedAt": null
    })
}

fn preview_text() -> String {
    let steps: String = (1..=20)
        .map(|n| format!("  \x1b[2m{n}\x1b[0m final: 글{n}\n"))
        .collect();
    format!(
        "\x1b[1m─ 공개될 내용 ─────────────────────────\x1b[0m\n상태: completed · 턴 3 · 도구 호출 5회 · 재시도 1회 · diff 1건\n\n\x1b[1m목표\x1b[0m\n공유 목표\n\n\x1b[1m결과\x1b[0m\n공유 결과\n\n\x1b[1m진행 기록\x1b[0m (21건)\n{steps}  \x1b[2m… 외 1건\x1b[0m\n\n\x1b[1m산출물\x1b[0m (3건)\n  문서 \x1b[2m(markdown, 본문 2자)\x1b[0m\n  화면 \x1b[2m(html, 본문 제외)\x1b[0m\n  그림 \x1b[2m(svg, 본문 제외)\x1b[0m\n\n\x1b[1m변경분\x1b[0m 2건 (3자)\n\x1b[1m──────────────────────────────────────\x1b[0m\n\x1b[2m경로·자격증명은 자동 정화되지만 완전하지 않습니다 — 위 내용을 직접 확인하세요.\x1b[0m\n"
    )
}

fn sharing(share: Value) -> (Server, Pc) {
    let (s, pc) = pc();
    s.on(SHARE, 200, share);
    s.on(PREVIEW, 200, json!({"preview": document(21)}));
    s.on(
        PUBLISH,
        200,
        json!({"shareId": "s1", "visibility": "link", "shareToken": null, "path": "/shared/task/s1"}),
    );
    (s, pc)
}

#[test]
fn share_previews_then_needs_yes_without_a_terminal() {
    let (s, pc) = sharing(json!({"share": null}));
    assert_eq!(
        pc.run(&["share", "t1", "--preview"]),
        ok(format!(
            "{}\x1b[2m(미리보기만 — 게시되지 않았습니다)\x1b[0m\n",
            preview_text()
        ))
    );
    assert_eq!(
        pc.run(&["share", "t1"]),
        failed(
            preview_text(),
            "\n비대화형에서는 --yes 가 필요합니다 (공개 범위: 이 서버에 로그인한 사용자).\n"
        )
    );
    assert!(!s.lines().contains(&PUBLISH.to_owned()));
}

/// 게시할지 이 글을 보고 정한다 — 앞 글자를 지우는 제어 문자는 보이는 꼴이다. Node 판은 그대로 찍어 건너뛴다.
#[test]
fn share_preview_cannot_hide_what_is_published() {
    if support::on_node() {
        return;
    }
    let (s, pc) = sharing(json!({"share": null}));
    let mut doc = document(1);
    let bad = "비밀\x1b[1A\x1b[2K\r\u{202e}끝";
    let seen = "비밀\\x1b[1A\\x1b[2K\\r\\u{202e}끝";
    doc["goal"] = json!(bad);
    doc["result"] = json!(format!("첫 줄\n{bad}"));
    doc["steps"][0]["text"] = json!(bad);
    doc["artifacts"][0]["title"] = json!(bad);
    s.reset(PREVIEW);
    s.on(PREVIEW, 200, json!({"preview": doc}));
    let r = pc.run(&["share", "t1", "--preview"]);
    assert_eq!((r.code, r.err.as_str()), (Some(0), ""));
    for part in [
        format!("목표\x1b[0m\n{seen}\n"),
        format!("결과\x1b[0m\n첫 줄\n{seen}\n"),
        format!("final: {seen}\n"),
        format!("  {seen} \x1b[2m(markdown"),
    ] {
        assert!(r.out.contains(&part), "{part:?}\n{:?}", r.out);
    }
    assert!(!r.out.contains(['\r', '\u{202e}']), "{:?}", r.out);
}

#[test]
fn share_publishes_with_yes() {
    let (s, pc) = sharing(json!({"share": null}));
    let r = pc.run(&["share", "t1", "--link", "--no-diff", "--yes"]);
    assert_eq!(
        r,
        ok(format!(
            "{}\x1b[32m✓ 공유됨\x1b[0m (링크를 아는 누구나(로그인 불필요))\n  {}/shared/task/s1\n\x1b[2m산출물 3건 열람 URL: openmake-code share t1 --open\x1b[0m\n\x1b[2m해제: openmake-code share t1 --off\x1b[0m\n",
            preview_text(),
            s.url()
        ))
    );
    let sent = s.requests().pop().unwrap();
    assert_eq!(sent.line, PUBLISH);
    assert_eq!(
        sent.body,
        json!({"visibility": "link", "includeSteps": true, "includeDiff": false, "includeArtifacts": true})
    );
}

/// 이미 공유 중이면 링크만 보이고, --republish 는 지금의 공개 범위를 지킨다.
#[test]
fn share_again_shows_the_link_or_republishes() {
    let (s, pc) = sharing(shared("link"));
    assert_eq!(
        pc.run(&["share", "t1"]),
        ok(format!(
            "\x1b[32m이미 공유 중\x1b[0m (link, diff 포함)\n  {}/shared/task/s1\n\x1b[2m산출물 열람: `--open` · 최신 내용으로 다시 게시: `--republish` · 해제: `--off`\x1b[0m\n",
            s.url()
        ))
    );
    assert_eq!(s.lines(), [SHARE]);
    let r = pc.run(&["share", "t1", "--republish", "-y"]);
    assert!(r.out.contains(
        "\x1b[2m재게시 — 기존 링크는 그대로 유지되고 내용만 갱신됩니다.\x1b[0m\n\x1b[32m✓ 공유됨\x1b[0m (링크를 아는 누구나(로그인 불필요))\n"
    ), "{}", r.out);
    assert_eq!(s.requests().pop().unwrap().body["visibility"], "link");
}

#[test]
fn share_open_lists_artifact_links() {
    let (s, pc) = sharing(shared("link"));
    s.on(
        "GET /api/shared-tasks/s1?token=tok",
        200,
        json!({"shareId": "s1", "visibility": "link", "sharedAt": null, "document": document(0)}),
    );
    s.on(
        "GET /api/shared-tasks/s1/artifacts/1/open?token=tok",
        200,
        json!({"url": "https://viewer.invalid/v1"}),
    );
    s.on(
        "GET /api/shared-tasks/s1/artifacts/2/open?token=tok",
        404,
        json!("산출물이 없습니다"),
    );
    assert_eq!(
        pc.run(&["share", "t1", "--open"]),
        ok(
            "\x1b[1m산출물 열람 URL\x1b[0m \x1b[2m(발급 토큰은 유효기간이 있습니다)\x1b[0m\n  0. 문서 \x1b[2m(markdown — 뷰어 없음, 본문 2자는 공유 페이지에서)\x1b[0m\n  1. 화면 \x1b[2m(html)\x1b[0m\n     https://viewer.invalid/v1\n  2. 그림 \x1b[31m— URL 발급 실패: 산출물이 없습니다\x1b[0m\n"
        )
    );
}

#[test]
fn share_off_and_open_without_a_share() {
    let (s, pc) = sharing(json!({"share": null}));
    let off = "DELETE /api/agent-tasks/t1/share";
    s.on(off, 200, json!({"unshared": true}));
    s.on(off, 200, json!({"unshared": false}));
    assert_eq!(
        pc.run(&["share", "t1", "--off"]),
        ok("\x1b[32m✓ 공유를 해제했습니다 — 링크는 더 이상 열리지 않습니다.\x1b[0m\n")
    );
    assert_eq!(
        pc.run(&["share", "t1", "--off"]),
        ok("공유 중이 아닙니다.\n")
    );
    assert_eq!(
        pc.run(&["share", "t1", "--open"]),
        failed(
            "",
            "공유 중이 아닙니다 — 먼저 `openmake-code share <taskId>` 로 게시하세요.\n"
        )
    );
}
