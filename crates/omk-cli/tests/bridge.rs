//! 연결하는 명령 — connect, 목표 실행, resume, `--resume`. 브리지 소켓과 REST 를 같은 가짜 서버가 받는다.
//! 표준 입력이 터미널이 아닌 실행이다. 터미널의 확인 창은 단위 시험이 보고, 표시가 화면까지 그대로 가는지만 끝의 둘이 의사 터미널로 본다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

#[cfg(unix)]
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{DROP, HOST_ID, Hello, KEY, Live, Pc, Server, detail, failed, on_node, task};

const CREATE: &str = "POST /api/agent-tasks";
const EXECUTE: &str = "POST /api/agent-tasks/t1/execute";
const RESUME: &str = "POST /api/agent-tasks/t1/resume";
const GET: &str = "GET /api/agent-tasks/t1";
const AUTO: &str = "POST /api/agent-tasks/t1/approvals/auto-approve";
#[cfg(target_os = "macos")]
const ANSWER: &str = "POST /api/agent-tasks/approvals/a1/answer";
const PENDING: &str = "GET /api/agent-tasks/approvals/pending";

const CONNECTING: &str = "\x1b[36m[bridge]\x1b[0m 연결 중…\n";
const AUTO_TEXT: &str = "\x1b[2m서버 도구 승인 자동화 활성(--yes/비대화형) — 질문과 자격증명·지시 파일 쓰기·외부 MCP 도구 등은 자동 승인하지 않습니다(비대화형이면 거절)\x1b[0m\n";

fn setup(hello: Hello) -> (Server, Pc) {
    let s = Server::start(hello);
    let pc = Pc::logged_in(&s.url());
    s.on(AUTO, 200, json!({"taskId": "t1", "autoApprove": true}));
    s.on(
        EXECUTE,
        202,
        json!({"taskId": "t1", "message": "시작", "queued": false}),
    );
    (s, pc)
}

fn created(status: &str, dedup: bool) -> Value {
    json!({"task": task("t1", status, json!({})), "deduplicated": dedup, "warnings": [], "concurrentActive": 0})
}

/// 등록까지의 출력 — 연결 문구는 연결부의 것이라 앞뒤만 본다.
fn after_connected(out: &str) -> &str {
    let rest = out
        .strip_prefix(CONNECTING)
        .unwrap_or_else(|| panic!("{out}"));
    let (line, rest) = rest.split_once('\n').unwrap();
    assert!(line.starts_with("\x1b[36m[bridge]\x1b[0m 연결됨"), "{line}");
    rest
}

const STARTED: &str = "\x1b[32m✓ 연결됨\x1b[0m — 작업을 생성합니다.\n";
const RUNNING: &str = "\x1b[36m작업 t1 실행 중…\x1b[0m (Ctrl+C 로 CLI 종료)\n";

/// 서버의 글은 검증기의 영어다.
#[test]
fn a_goal_that_is_too_long_says_how_long_it_may_be() {
    let (s, pc) = setup(Hello::Ready);
    s.on(
        CREATE,
        400,
        json!({"code": "BAD_REQUEST", "message": "goal: Too big: expected string to have <=20000 characters",
            "details": {"reason": "INVALID_FIELDS", "fields": [{"field": "goal", "issue": "too_big", "maximum": 20000}]}}),
    );
    let r = pc.run(&["파일", "만들기", "--dir", "."]);
    assert_eq!(r.code, Some(1));
    assert_eq!(
        r.err,
        "\x1b[31m오류: 목표가 너무 깁니다 — 20000자까지 적을 수 있습니다\x1b[0m\n"
    );
}

#[test]
fn goal_runs_to_completion() {
    let (s, pc) = setup(Hello::Ready);
    s.on(CREATE, 201, created("pending", false));
    for (status, p) in [("running", 10.4), ("running", 10.4), ("completed", 100.0)] {
        s.on(
            GET,
            200,
            detail(task(
                "t1",
                status,
                json!({"progress": p, "result": if p > 99.0 { "다 했다" } else { "" }}),
            )),
        );
    }
    let r = pc.run(&["파일", "만들기", "--dir", "."]);
    assert_eq!((r.code, r.err.as_str()), (Some(0), ""));
    assert_eq!(
        after_connected(&r.out),
        format!(
            "{STARTED}{AUTO_TEXT}{RUNNING}  [running] 10%\n  [completed] 100%\n\n\x1b[1m결과 (completed)\x1b[0m\n다 했다\n"
        )
    );
    assert_eq!(s.lines(), [CREATE, AUTO, EXECUTE, GET, GET, GET]);
    let reqs = s.requests();
    assert_eq!(reqs[0].body["goal"], "파일 만들기");
    assert_eq!(reqs[0].body["deviceId"], pc.device());
    assert_eq!(reqs[0].body["executor"], "local");
    assert_eq!(reqs[1].body["enabled"], true);
    assert!(reqs[0].headers.contains_key("idempotency-key"));

    let (hello, auth) = s.hellos().remove(0);
    assert_eq!(hello["deviceId"], pc.device());
    assert_eq!(hello["hostId"], HOST_ID);
    let label = hello["label"].as_str().unwrap();
    assert!(label.ends_with(" · 작업 폴더"), "{label}");
    assert_eq!(auth.unwrap(), format!("Bearer {KEY}"));
    let caps: Vec<&str> = hello["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        caps.contains(&"exec") && !caps.contains(&"browser"),
        "{caps:?}"
    );
    assert!(!r.out.contains(KEY));
}

#[test]
fn failed_goal_exits_one_with_the_error_on_stderr() {
    let (s, pc) = setup(Hello::Ready);
    s.on(CREATE, 201, created("pending", false));
    s.on(
        GET,
        200,
        detail(task("t1", "failed", json!({"error": "모델 오류"}))),
    );
    let r = pc.run(&["목표", "--yes"]);
    assert_eq!(
        (r.code, r.err.as_str()),
        (Some(1), "\x1b[31m모델 오류\x1b[0m\n")
    );
    assert!(
        r.out
            .ends_with("  [failed] 0%\n\n\x1b[1m결과 (failed)\x1b[0m\n"),
        "{}",
        r.out
    );
}

/// 서버가 이미 시작된 기존 작업을 돌려주면 다시 execute 하지 않는다. pending 이면 실행한다.
#[test]
fn deduplicated_creation_executes_only_when_pending() {
    for (status, executes) in [("running", false), ("pending", true)] {
        let (s, pc) = setup(Hello::Ready);
        s.on(CREATE, 200, created(status, true));
        s.on(GET, 200, detail(task("t1", "completed", json!({}))));
        assert_eq!(pc.run(&["목표"]).code, Some(0));
        assert_eq!(
            s.lines().contains(&EXECUTE.to_owned()),
            executes,
            "{status}"
        );
    }
}

/// 생성의 답을 못 받으면 같은 제출 키로 다시 보낸다(Node 판은 한 번만 보내고 끝난다).
#[test]
fn creation_is_resent_with_the_same_key() {
    if on_node() {
        return;
    }
    let (s, pc) = setup(Hello::Ready);
    s.on(CREATE, DROP, json!(null));
    s.on(
        CREATE,
        409,
        json!("같은 작업 생성 요청을 처리하고 있습니다"),
    );
    s.on(CREATE, 200, created("pending", true));
    s.on(GET, 200, detail(task("t1", "completed", json!({}))));
    assert_eq!(pc.run(&["목표"]).code, Some(0));
    let keys: Vec<String> = s
        .requests()
        .iter()
        .filter(|r| r.line == CREATE)
        .map(|r| r.headers["idempotency-key"].clone())
        .collect();
    assert_eq!(keys.len(), 3);
    assert!(keys.iter().all(|k| *k == keys[0]), "{keys:?}");

    // 서버가 거절한 것(그 밖의 4xx)은 다시 보내지 않는다.
    let (s, pc) = setup(Hello::Ready);
    s.on(CREATE, 400, json!("목표가 너무 깁니다"));
    let r = pc.run(&["목표"]);
    assert_eq!(
        (r.code, r.err.as_str()),
        (Some(1), "\x1b[31m오류: 목표가 너무 깁니다\x1b[0m\n")
    );
    assert_eq!(s.lines(), [CREATE]);
}

/// 등록되지 못하면 작업을 만들지 않는다.
#[test]
fn no_task_without_registration() {
    let conflict = "같은 기기 id 로 다른 OpenMake Companion·CLI 가 이미 연결돼 있어 작업을 시작하지 않았습니다 — 그쪽을 종료한 뒤 다시 실행하세요.\n";
    for (hello, want) in [
        (Hello::Conflict, conflict),
        (
            Hello::Revoked,
            "API key 가 폐기되었습니다 — 새 키를 발급해 설정에 넣으세요\n",
        ),
        (
            Hello::DeviceLimit,
            "브리지 연결에 실패했습니다. 서버 오류: 브리지 디바이스 상한(3대)을 초과했습니다\n",
        ),
    ] {
        let (s, pc) = setup(hello);
        let r = pc.run(&["목표"]);
        assert_eq!((r.code, r.err.as_str()), (Some(1), want), "{hello:?}");
        assert!(r.out.starts_with(CONNECTING), "{}", r.out);
        assert!(!r.out.contains("[0m 종료\n"), "{}", r.out);
        assert!(s.lines().is_empty(), "{hello:?}: {:?}", s.lines());
    }
}

#[test]
fn local_execution_turned_off_or_missing_folder() {
    let (s, pc) = setup(Hello::Ready);
    let missing = pc.work.join("없음").to_string_lossy().into_owned();
    let gone = format!("폴더가 존재하지 않습니다: {missing}\n");
    assert_eq!(
        pc.run(&["목표", "--dir", "없음"]),
        failed("", gone.as_str())
    );
    assert_eq!(pc.run(&["connect", "없음"]), failed("", gone));
    s.reset("GET /api/local-bridge/status");
    s.on(
        "GET /api/local-bridge/status",
        200,
        json!({"enabled": false, "connected": false, "devices": []}),
    );
    assert_eq!(
        pc.run(&["목표"]),
        failed("", "서버에서 로컬 실행 기능이 비활성화되어 있습니다.\n")
    );
    assert!(s.hellos().is_empty() && s.lines().is_empty());
}

fn approval(id: &str, task: &str, tool: &str, args: Value) -> Value {
    json!({"approvalId": id, "taskId": task, "userId": "1", "toolName": tool, "args": args,
        "createdAt": 1, "riskClass": "write", "sensitive": false})
}

/// 터미널이 아니면 이 작업의 승인 대기를 모두 거절한다. 보내지 못한 것은 다음 폴링에서 다시 보낸다.
#[test]
fn pending_approvals_are_rejected_without_a_terminal() {
    let (s, pc) = setup(Hello::Ready);
    s.on(CREATE, 201, created("pending", false));
    s.reset(PENDING);
    s.on(
        PENDING,
        200,
        json!({"pending": [
            approval("a1", "t1", "write_file", json!({})),
            approval("other", "t2", "write_file", json!({})),
            approval("a2", "t1", "ask_human", json!({"question": "이름은?"}))
        ]}),
    );
    let reject = |id: &str| format!("POST /api/agent-tasks/approvals/{id}/reject");
    let done = json!({"approvalId": "a", "decision": "reject", "resumed": true});
    s.on(&reject("a1"), 500, json!("잠시 뒤에"));
    s.on(&reject("a1"), 200, done.clone());
    s.on(&reject("a2"), 200, done);
    s.on(GET, 200, detail(task("t1", "running", json!({}))));
    s.on(GET, 200, detail(task("t1", "running", json!({}))));
    s.on(GET, 200, detail(task("t1", "completed", json!({}))));
    let r = pc.run(&["목표"]);
    assert_eq!(r.code, Some(0));
    assert_eq!(
        r.err,
        "  \x1b[31m답을 보내지 못했습니다: 잠시 뒤에\x1b[0m\n"
    );
    let sent: Vec<String> = s
        .lines()
        .into_iter()
        .filter(|l| l.contains("/approvals/a") && !l.contains("auto-approve"))
        .collect();
    assert_eq!(sent, [reject("a1"), reject("a2"), reject("a1")]);
}

// ── resume ─────────────────────────────────────────────────────

fn mine(pc: &Pc, status: &str, over: Value) -> Value {
    let mut t = task("t1", status, over);
    if t["device_id"].is_null() {
        t["device_id"] = json!(pc.device());
    }
    detail(t)
}

#[test]
fn resume_continues_a_task_of_this_folder() {
    let (s, pc) = setup(Hello::Ready);
    s.on(GET, 200, mine(&pc, "failed", json!({"folder_rel": "sub"})));
    s.on(GET, 200, mine(&pc, "completed", json!({"progress": 100})));
    s.on(
        RESUME,
        202,
        json!({"taskId": "t1", "message": "이어서 시작했습니다.", "queued": false}),
    );
    let r = pc.run(&["resume", "t1"]);
    assert_eq!((r.code, r.err.as_str()), (Some(0), ""));
    assert_eq!(
        after_connected(&r.out),
        format!(
            "{AUTO_TEXT}\x1b[32m✓ 이어서 시작했습니다.\x1b[0m (t1, 폴더 sub)\n  [completed] 100%\n\n\x1b[1m결과 (completed)\x1b[0m\n"
        )
    );
    assert_eq!(s.lines(), [GET, AUTO, RESUME, GET]);
}

#[test]
fn resume_refusals() {
    let (s, pc) = setup(Hello::Ready);
    for (over, want) in [
        (
            json!({"executor": "server"}),
            "로컬 실행 작업이 아닙니다 — 웹에서 이어하세요.\n",
        ),
        (
            json!({"device_id": HOST_ID}),
            "이 작업은 폴더별 디바이스 id 를 쓰기 전의 CLI 로 만든 것이라 이어할 수 없습니다. 새 작업으로 다시 시작하세요.\n",
        ),
        (
            json!({"device_id": "0123456789"}),
            "이 작업은 다른 디바이스(01234567…)에서 만든 것입니다. 그 디바이스·폴더에서 resume 하세요 (--dir 로 작업 폴더 지정).\n",
        ),
    ] {
        s.reset(GET);
        s.on(GET, 200, mine(&pc, "failed", over));
        assert_eq!(pc.run(&["resume", "t1"]), failed("", want));
    }
    assert!(s.hellos().is_empty());

    s.reset(GET);
    s.on(GET, 200, mine(&pc, "failed", json!({})));
    s.on(RESUME, 400, json!("checkpoint 가 없습니다"));
    let r = pc.run(&["resume", "t1"]);
    assert_eq!(
        (r.code, r.err.as_str()),
        (
            Some(1),
            "\x1b[31m재개 실패: checkpoint 가 없습니다\x1b[0m\n"
        )
    );
}

/// `--resume` — 진행 중인 것을 먼저, 그다음 재개 가능한 것을 잇는다. 진행 중이면 재개하지 않고 따라간다.
#[test]
fn resume_option_picks_the_latest() {
    let (s, pc) = setup(Hello::Ready);
    let list = format!(
        "GET /api/agent-tasks?executor=local&deviceId={}",
        pc.device()
    );
    s.on(
        &list,
        200,
        json!({"total": 2, "tasks": [
            task("t0", "failed", json!({"resumable": true})),
            task("t1", "running", json!({}))
        ]}),
    );
    s.on(GET, 200, mine(&pc, "running", json!({})));
    s.on(GET, 200, mine(&pc, "cancelled", json!({})));
    let r = pc.run(&["새 목표", "--resume"]);
    assert_eq!((r.code, r.err.as_str()), (Some(1), ""));
    let rest = r
        .out
        .strip_prefix(
            "\x1b[2m--resume: 진행 중인 작업 t1 을 따라갑니다 (입력한 목표는 무시)\x1b[0m\n",
        )
        .unwrap();
    assert_eq!(
        after_connected(rest),
        "\x1b[36m작업 t1 는 진행 중 — 재개 대신 진행을 따라갑니다.\x1b[0m\n  [cancelled] 0%\n\n\x1b[1m결과 (cancelled)\x1b[0m\n"
    );
    assert!(!s.lines().contains(&RESUME.to_owned()));

    s.reset(&list);
    s.on(
        &list,
        200,
        json!({"total": 1, "tasks": [task("t9", "completed", json!({}))]}),
    );
    assert_eq!(
        pc.run(&["--resume"]),
        failed("", "재개 가능한 작업이 없고 새 목표도 없습니다.\n")
    );
    s.on(CREATE, 201, created("pending", false));
    s.reset(GET);
    s.on(GET, 200, detail(task("t1", "completed", json!({}))));
    let r = pc.run(&["새 목표", "--resume"]);
    assert_eq!(r.code, Some(0));
    assert!(
        r.out
            .starts_with("\x1b[2m--resume: 재개 가능한 작업이 없어 새 작업을 만듭니다.\x1b[0m\n")
    );
}

// ── connect ────────────────────────────────────────────────────

/// 상주 연결에서 셸 실행은 터미널이 아니면 거부, `OMK_BRIDGE_AUTO_APPROVE=1` 일 때만 묻지 않고 돈다.
#[test]
fn connect_serves_exec_with_the_confirm_rule() {
    for auto in [false, true] {
        let (s, pc) = setup(Hello::Ready);
        let mut c = pc.command(&["connect"]);
        if auto {
            c.env("OMK_BRIDGE_AUTO_APPROVE", "1");
        }
        let mut live = Live::spawn(c);
        live.until("연결됨");
        assert_eq!(live.seen[0], format!("연결 폴더: {}", pc.work_str()));
        assert_eq!(live.seen[1], "종료: Ctrl+C");
        let r = s.exec("e1", "echo made> made.txt");
        assert_eq!(r["ok"], auto, "{r}");
        assert_eq!(pc.work.join("made.txt").exists(), auto);
        if !auto {
            assert_eq!(r["error"], "사용자가 명령 실행을 거부했습니다");
        }
        live.kill();
    }
}

#[test]
fn connect_takes_one_folder() {
    let (_s, pc) = setup(Hello::Ready);
    assert_eq!(
        pc.run(&["connect", "a", "b"]),
        failed(
            "",
            "폴더는 하나만 지정할 수 있습니다 — 여러 폴더는 별도 터미널에서 각각 connect 하세요.\n"
        )
    );
}

#[cfg(unix)]
#[test]
fn ctrl_c_ends_connect_cleanly_and_stops_running_commands() {
    let (s, pc) = setup(Hello::Ready);
    let mut c = pc.command(&["connect", "."]);
    c.env("OMK_BRIDGE_AUTO_APPROVE", "1");
    let mut live = Live::spawn(c);
    live.until("연결됨");
    // 실행 중인 명령이 있을 때 — 자기 pid 를 남기고 오래 잔다.
    s.send_exec("e1", "echo $$ > pid; exec sleep 60");
    let file = pc.work.join("pid");
    let end = Instant::now() + Duration::from_secs(10);
    let late = loop {
        match std::fs::read_to_string(&file) {
            Ok(p) if p.ends_with('\n') => break p.trim().to_owned(),
            _ => assert!(Instant::now() < end, "명령이 시작되지 않았다"),
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    live.signal("INT");
    let r = live.end();
    assert_eq!((r.code, r.err.as_str()), (Some(0), ""));
    assert!(r.out.ends_with("\n연결을 종료합니다.\n"), "{}", r.out);
    if !on_node() {
        let end = Instant::now() + Duration::from_secs(5);
        while alive(&late) {
            assert!(Instant::now() < end, "명령이 남았다: {late}");
            std::thread::sleep(Duration::from_millis(20));
        }
    } else if alive(&late) {
        let _ = std::process::Command::new("/bin/kill").arg(&late).status();
    }
}

#[cfg(unix)]
fn alive(pid: &str) -> bool {
    std::process::Command::new("/bin/ps")
        .args(["-p", pid])
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// 작업을 따라가는 중의 Ctrl+C — 조용히 끝나고 셸은 130 을 본다. 서버 작업은 그대로다.
#[cfg(unix)]
#[test]
fn ctrl_c_while_following_leaves_the_task() {
    let (s, pc) = setup(Hello::Ready);
    s.on(CREATE, 201, created("pending", false));
    s.on(GET, 200, detail(task("t1", "running", json!({}))));
    let mut live = Live::spawn(pc.command(&["목표"]));
    live.until("[running]");
    live.signal("INT");
    let r = live.end();
    // Node 판은 신호로 죽는다(코드 없음, 셸은 130). 여기서는 정리하고 130 으로 끝난다.
    assert_eq!(r.code, if on_node() { None } else { Some(130) });
    assert_eq!(r.err, "");
    assert!(r.out.ends_with("  [running] 0%\n"), "{}", r.out);
    assert!(!s.lines().iter().any(|l| l.contains("cancel")));
}

/// 한 PC 의 브라우저 주인은 하나 — 잠금을 잡은 CLI 만 능력 목록에 브라우저를 올린다. 끝나면 놓는다.
#[cfg(unix)]
#[test]
fn browser_is_listed_only_by_the_lock_owner() {
    let (s, pc) = setup(Hello::Ready);
    let other = pc.work.join("둘째");
    std::fs::create_dir(&other).unwrap();
    let start = |dir: &str| {
        let mut c = pc.command(&["connect", dir]);
        // 있는 파일이면 된다(띄우지 않는다) — 이 PC 에 Chrome 이 있는지에 기대지 않는다.
        c.env("OMK_BRIDGE_BROWSER", "1")
            .env("OMK_BRIDGE_CHROME", "/bin/sh");
        let mut live = Live::spawn(c);
        live.until("연결됨");
        live
    };
    let first = start(".");
    let second = start("둘째");
    let has = |i: usize| {
        s.hellos()[i].0["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("browser"))
    };
    assert!(has(0) && !has(1));
    let lock = pc.home.join(".openmake/browser-owner.lock");
    let held = std::fs::read_to_string(&lock).unwrap();
    assert!(held.contains(&format!("\"pid\":{}", first.pid())), "{held}");
    second.signal("INT");
    let r = second.end();
    assert_eq!(
        r.err,
        format!(
            "\x1b[33m이 연결에서는 브라우저를 끕니다 — 브라우저는 다른 openmake-code(pid {})가 쓰고 있습니다 ({})\x1b[0m\n",
            first.pid(),
            lock.display()
        )
    );
    assert!(lock.exists());
    first.signal("INT");
    assert_eq!(first.end().code, Some(0));
    assert!(!lock.exists());
}

/// 사용자가 본 것과 실행되는 것이 같다 — 제어 문자는 보이는 꼴로 찍고, 실행은 원문으로 한다. Node 판은 그대로 찍어 건너뛴다.
#[cfg(target_os = "macos")]
#[test]
fn terminal_confirm_shows_what_runs() {
    if on_node() {
        return;
    }
    let (s, pc) = setup(Hello::Ready);
    let mut cli = pc.terminal(&["connect"]);
    s.wait_hello();

    // 그대로 찍으면 `echo bad` 를 지우고 `ls -la` 만 남는다.
    s.send_exec("e1", "echo bad\x1b[2K\rls -la");
    cli.until("ls -la");
    assert_eq!(
        cli.seen.last().unwrap(),
        "  echo bad\x1b[7m\\x1b\x1b[27m[2K\x1b[7m\\r\x1b[27mls -la",
        "{:?}",
        cli.seen
    );
    cli.answer("n=거부: ", "n");
    assert_eq!(s.result("e1")["ok"], false);

    s.send_exec("e2", "printf %s 'a\u{202e}b\u{202c}'");
    cli.until("printf");
    assert_eq!(
        cli.seen.last().unwrap(),
        "  printf %s 'a\x1b[7m\\u{202e}\x1b[27mb\x1b[7m\\u{202c}\x1b[27m'"
    );
    cli.answer("n=거부: ", "y");
    let r = s.result("e2");
    assert_eq!(r["stdout"], "a\u{202e}b\u{202c}", "{r}");

    s.send_exec("e3", "echo one\necho two");
    cli.until("echo two");
    let n = cli.seen.len();
    assert_eq!(
        cli.seen[n - 3..],
        ["  여러 줄 명령 (2줄):", "  1 │ echo one", "  2 │ echo two"]
    );
    cli.answer("n=거부: ", "y");
    assert_eq!(s.result("e3")["stdout"], "one\ntwo\n");
    cli.kill();
}

/// 답하기 전에 작업이 끝났으면 허용해도 실행하지 않고 한 줄로 알린다 — 열려 있던 질문이 끝난 뒤, 기다리던 다음 질문보다 먼저.
#[cfg(target_os = "macos")]
#[test]
fn an_allowed_command_that_is_abandoned_says_so_before_the_next_question() {
    const NOTICE: &str = "  \x1b[33m만료된 요청이라 실행하지 않았습니다\x1b[0m";
    const ROUNDS: usize = 5;
    if on_node() {
        return;
    }
    let (s, pc) = setup(Hello::Ready);
    let mut cli = pc.terminal(&["connect"]);
    s.wait_hello();
    for round in 0..ROUNDS {
        let (late, next) = (format!("late{round}"), format!("next{round}"));
        s.send_exec(&late, &format!("echo x> {late}.txt"));
        cli.until(&late);
        s.task_end(&format!("end{round}"));
        // 둘째 질문은 첫 질문 뒤에서 기다린다.
        s.send_exec(&next, &format!("echo {next}"));
        std::thread::sleep(std::time::Duration::from_millis(100));
        let from = cli.seen.len();
        cli.answer("n=거부: ", "y");
        cli.until(&format!("echo {next}"));
        let after = &cli.seen[from..];
        let at = |text: &str| after.iter().position(|l| l.contains(text));
        assert_eq!(
            after.iter().filter(|l| *l == NOTICE).count(),
            1,
            "{after:?}"
        );
        assert!(at(NOTICE) < at("⚠ 에이전트가"), "{after:?}");
        let r = s.result(&late);
        assert_eq!(
            (&r["ok"], &r["rejected"]),
            (&json!(false), &json!("expired"))
        );
        assert!(!pc.work.join(format!("{late}.txt")).exists());

        // 실행한 명령에는 알리지 않는다.
        cli.answer("n=거부: ", "y");
        assert_eq!(s.result(&next)["stdout"], format!("{next}\n"));
    }
    // 신호를 `script` 에 보내면 셸이 뒤에서 돌린 시험에서는 닿지 않는다(INT 무시를 물려받는다) — 사용자처럼 터미널에서 끈다.
    cli.keys("\x03");
    let out = cli.end().out;
    assert_eq!(out.matches(NOTICE).count(), ROUNDS, "{out}");
}

#[cfg(target_os = "macos")]
#[test]
fn terminal_question_is_visible_and_answered_with_the_original() {
    if on_node() {
        return;
    }
    let (s, pc) = setup(Hello::Ready);
    s.on(CREATE, 201, created("pending", false));
    s.on(GET, 200, detail(task("t1", "running", json!({}))));
    s.on(GET, 200, detail(task("t1", "completed", json!({}))));
    s.reset(PENDING);
    let option = "지우기\u{202e}\x1b[1A";
    s.on(
        PENDING,
        200,
        json!({"pending": [approval("a1", "t1", "ask_human", json!({
            "questions": [{"question": "어떻게?\x1b[8m", "options": [option, "두기"]}]
        }))]}),
    );
    s.on(PENDING, 200, json!({"pending": []}));
    s.on(
        ANSWER,
        200,
        json!({"approvalId": "a1", "answered": true, "resumed": true}),
    );
    let mut cli = pc.terminal(&["목표"]);
    cli.until("2) 두기");
    let n = cli.seen.len();
    assert_eq!(
        cli.seen[n - 3..],
        [
            "어떻게?\\x1b[8m",
            "  1) 지우기\\u{202e}\\x1b[1A",
            "  2) 두기"
        ]
    );
    cli.answer(": ", "1");
    assert_eq!(cli.end().code, Some(0));
    let sent = s.requests().into_iter().find(|r| r.line == ANSWER).unwrap();
    assert_eq!(sent.body["text"], option);
}
