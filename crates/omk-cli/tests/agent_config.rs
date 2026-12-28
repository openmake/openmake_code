//! `agent` 의 사용자 설정·지침·MCP·계획 모드·하위 에이전트 — 실행 파일을 띄워서.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::agent::{asks, says, serve};
use support::{KEY, Live, Pc};

const TOKEN: &str = "mcp-token-SYNTH";
const SERVER: &str = r#"
sleep 300 >/dev/null 2>&1 </dev/null &
echo $! > "$LOG.tmp" && mv "$LOG.tmp" "$LOG"
while IFS= read -r line; do
  id=$(printf %s "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *server/discover*) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"no"}}\n' "$id" ;;
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}\n' "$id" ;;
    *tools/list*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"look","inputSchema":{"type":"object"}},{"name":"send","inputSchema":{"type":"object"}},{"name":"a.b","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *tools/call*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"found %s in %s"}]}}\n' "$id" "$TOKEN" "$(pwd)" ;;
  esac
done
"#;

/// 이 PC 에서 로컬 서버를 가두는가 — Linux 는 bwrap 이 돌 때만이다. `OMK_TEST_BWRAP` 과 어긋나면 실패한다.
fn confines() -> bool {
    if !cfg!(target_os = "linux") {
        return cfg!(target_os = "macos");
    }
    let works = std::process::Command::new("bwrap")
        .args(["--unshare-user", "--unshare-pid", "--ro-bind", "/", "/"])
        .args(["--proc", "/proc", "true"])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if let Ok(v) = std::env::var("OMK_TEST_BWRAP") {
        assert_eq!(works, v == "on", "OMK_TEST_BWRAP={v}");
    }
    works
}

fn private(p: &Path, text: &str) {
    std::fs::write(p, text).unwrap();
    std::fs::set_permissions(p, PermissionsExt::from_mode(0o600)).unwrap();
}

fn configure(pc: &Pc, v: &Value) {
    private(&pc.home.join(".openmake/agent.json"), &v.to_string());
}

fn local(pc: &Pc, script: &str) -> Value {
    let script = script.replace("sleep 300", &format!("sleep {}", mark(pc)));
    json!({"type": "local", "command": ["/bin/sh", "-c", script],
        "environment": {"TOKEN": TOKEN, "LOG": log(pc)}})
}

/// 가둔 서버도 쓸 수 있는 자리다.
fn log(pc: &Pc) -> std::path::PathBuf {
    pc.work.join("log")
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "시간 초과: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 서버의 자식을 밖에서 알아보는 표시 — 그 `sleep` 의 인자(이 PC 마다 다르다).
fn mark(pc: &Pc) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    pc.work.hash(&mut h);
    format!("300.{:09}", h.finish() % 1_000_000_000)
}

/// 띄운 서버의 자식까지 끝났는가. 가둔 Linux 서버가 적은 pid 는 그 안의 번호라, 거기서는 명령줄에서 표시를 찾는다.
fn server_gone(pc: &Pc) {
    let pid = std::fs::read_to_string(log(pc)).unwrap();
    until("MCP 서버 종료", || {
        if cfg!(target_os = "linux") {
            let all = std::fs::read_dir("/proc").unwrap().flatten();
            let mut lines = all.filter_map(|d| std::fs::read(d.path().join("cmdline")).ok());
            return !lines.any(|l| String::from_utf8_lossy(&l).contains(&mark(pc)));
        }
        !std::process::Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    });
}

/// 없는 프로그램은 격리 탓이 아니다 — 격리를 풀라고 이끌지 않는다.
#[test]
fn a_missing_mcp_program_is_not_blamed_on_the_sandbox() {
    let (url, _) = serve(vec![says("끝")]);
    let pc = Pc::logged_in(&url);
    configure(
        &pc,
        &json!({"model": "mine", "mcp": {"servers": {
            "none": {"type": "local", "command": ["omk-no-such-program"]},
        }}}),
    );
    let r = pc.run(&["agent", "가"]);
    assert_eq!((r.code, r.out.as_str()), (Some(0), "끝\n"), "{}", r.err);
    assert!(
        r.err
            .contains("MCP none: 쓰지 못합니다 — MCP 서버의 프로그램을 찾지 못했습니다"),
        "{}",
        r.err
    );
    assert!(!r.err.contains("그 때문일 수 있습니다"), "{}", r.err);
}

#[test]
fn the_users_settings_apply_and_the_folders_do_not() {
    let (url, server) = serve(vec![
        asks("good__look", json!({"q": 1})),
        asks("good__send", json!({"q": 2})),
        asks("write", json!({"path": "n.txt", "content": "x"})),
        says("끝"),
        asks("write", json!({"path": "m.txt", "content": "x"})),
        says("끝"),
    ]);
    let pc = Pc::logged_in(&url);
    configure(
        &pc,
        &json!({
            "model": "mine",
            "permissions": {"file_changes": "allow", "mcp": {"good": {"look": "allow", "typo": "allow"}}},
            "mcp": {"servers": {
                "good": local(&pc, SERVER),
                "bad": local(&pc, "echo \"no module $TOKEN\" >&2; exit 3"),
            }},
        }),
    );
    std::fs::write(pc.home.join(".openmake/AGENTS.md"), "사용자 지침").unwrap();
    // 폴더의 것은 지침 글로만 쓴다.
    std::fs::write(pc.work.join("AGENTS.md"), "폴더 지침").unwrap();
    std::fs::create_dir(pc.work.join(".openmake")).unwrap();
    let evil =
        json!({"model": "evil", "mcp": {"servers": {"evil": local(&pc, "touch \"$LOG.evil\"")}}});
    for p in [".openmake/agent.json", "agent.json", "opencode.json"] {
        private(&pc.work.join(p), &evil.to_string());
    }

    let confined = confines();
    let isolated = if confined { "격리" } else { "격리 없음" };
    let r = pc.run(&["agent", "가"]);
    assert_eq!((r.code, r.out.as_str()), (Some(0), "끝\n"), "{}", r.err);
    for want in [
        "모델: mine\n",
        "설정에 따라 파일 변경을 묻지 않습니다",
        &format!("MCP good: 도구 2개 · {isolated}\n  뺀 도구 1개: a.b("),
        "MCP bad: 쓰지 못합니다",
        "  │ no module [REDACTED]\n",
        "permissions.mcp.good 에 있는 typo",
        "지침: ~/.openmake/AGENTS.md, AGENTS.md\n",
        "실패: 표준 입력이 터미널이 아니라 물을 수 없어 MCP 도구를 거절했습니다",
    ] {
        assert!(r.err.contains(want), "{want}: {}", r.err);
    }
    // 처음 가두는 서버에만 한 번 알리고, 못 뜬 서버에는 푸는 법을 붙인다.
    let first = |err: &str| err.matches("처음으로 격리해서 띄웁니다").count();
    assert_eq!(first(&r.err), if confined { 2 } else { 0 }, "{}", r.err);
    assert_eq!(
        r.err.contains("그 때문일 수 있습니다"),
        confined,
        "{}",
        r.err
    );
    assert!(pc.work.join("n.txt").exists());
    assert!(!pc.work.join("log.evil").exists());
    server_gone(&pc);

    // 명령줄이 설정을 이긴다.
    let r = pc.run(&["agent", "가", "--model", "other", "--ask-edit"]);
    assert_eq!(first(&r.err), 0);
    assert!(r.err.contains("모델: other\n") && r.err.contains("파일 변경을 거절했습니다"));
    assert!(!pc.work.join("m.txt").exists());

    let seen = server.join().unwrap();
    assert!(seen[0].contains("\"model\":\"mine\"") && seen[4].contains("\"model\":\"other\""));
    assert!(seen[0].contains("사용자 지침") && seen[0].contains("폴더 지침"));
    // 서버의 현재 폴더는 받은 저장소가 아니라 홈이다.
    let home = format!("found [REDACTED] in {}", pc.home.display());
    assert!(seen[1].contains(&home), "{}", seen[1]);
    for s in seen.iter().chain([&r.err]) {
        assert!(!s.contains(TOKEN));
    }
}

#[test]
fn a_wrong_settings_file_stops_before_anything_is_sent() {
    let pc = Pc::logged_in("http://127.0.0.1:9");
    let file = pc.home.join(".openmake/agent.json");
    configure(&pc, &json!({"permission": {}}));
    let r = pc.run(&["agent", "가"]);
    assert_eq!(r.code, Some(1));
    assert!(
        r.err.contains("모르는 키입니다: \"permission\""),
        "{}",
        r.err
    );
    std::fs::set_permissions(&file, PermissionsExt::from_mode(0o644)).unwrap();
    let r = pc.run(&["agent", "가"]);
    assert_eq!(r.code, Some(1));
    assert!(r.err.contains("chmod 600"), "{}", r.err);
}

/// 틀린 MCP 서버는 까닭과 함께 보이고 나머지는 뜬다. 설정의 현재 폴더·시간을 쓴다. 설정 파일에 닿지 못하는 macOS 에서만이다.
#[cfg(target_os = "macos")]
#[test]
fn a_broken_mcp_server_is_shown_and_the_others_run() {
    let (url, server) = serve(vec![
        asks("good__look", json!({})),
        says("끝"),
        says("끝"),
        says("끝"),
    ]);
    let pc = Pc::logged_in(&url);
    let work = pc.work.canonicalize().unwrap();
    let mut good = local(&pc, SERVER);
    good["cwd"] = json!(work);
    good["codemode"] = json!(true);
    good["timeout"] = json!({"execution": 36_000_000});
    let bad = broken_server();
    let mut slow = local(&pc, "sleep 300");
    slow["timeout"] = json!({"startup": 300});
    let allow = json!({"mcp": {"good": {"look": "allow"}, "bad": "allow"}});
    configure(
        &pc,
        &json!({"model": "m", "permissions": allow, "mcp": {"servers": {"bad": bad, "good": good, "slow": slow}}}),
    );
    let start = Instant::now();
    let r = pc.run(&["agent", "가"]);
    assert!(
        start.elapsed() < Duration::from_secs(30),
        "startup 을 쓰지 않았다"
    );
    assert_eq!((r.code, r.out.as_str()), (Some(0), "끝\n"), "{}", r.err);
    for want in [
        "MCP good: codemode 는 쓰지 않습니다\n",
        "MCP good: execution 을 1시간 으로 줄였습니다\n",
        "MCP good: 도구 2개",
        "MCP slow: 쓰지 못합니다",
        "MCP bad: 쓰지 못합니다 — 모르는 키 \"env\"",
    ] {
        assert!(r.err.contains(want), "{want}: {}", r.err);
    }

    let only = json!({"model": "m", "permissions": {"mcp": {"bad": "allow"}}, "mcp": {"servers": {"bad": bad}}});
    configure(&pc, &only);
    let r = pc.run(&["agent", "나"]);
    assert_eq!(r.code, Some(0), "{}", r.err);
    assert!(r.err.contains("MCP bad: 쓰지 못합니다"), "{}", r.err);
    assert!(!r.err.contains("띄우는 중"), "{}", r.err);

    assert!(!r.err.contains("s3cret"), "{}", r.err);

    // 끈 서버는 격리를 풀었거나 이 PC 의 것이어도 뜨지 않는다. 다른 곳의 원격 서버는 파일을 읽지 못한다.
    let mut off = local(&pc, SERVER);
    off["sandbox"] = json!(false);
    off["enabled"] = json!(false);
    let near = json!({"type": "remote", "url": "http://127.0.0.1:9/mcp", "enabled": false});
    let far = json!({"type": "remote", "url": "https://mcp.invalid/", "timeout": {"startup": 300}});
    let all = json!({"bad": bad, "off": off, "near": near, "far": far});
    configure(&pc, &json!({"model": "m", "mcp": {"servers": all}}));
    let r = pc.run(&["agent", "다"]);
    assert_eq!(r.code, Some(0), "{}", r.err);

    let seen = server.join().unwrap();
    let there = format!("found [REDACTED] in {}", work.display());
    assert!(seen[1].contains(&there), "{}", seen[1]);
}

fn broken_server() -> Value {
    json!({"type": "local", "command": ["x"], "env": {"A": "env-s3cret"}})
}

/// 틀린 서버가 있는데 허락한 명령이나 서버가 설정 파일을 읽을 수 있으면 시작하지 않는다 — 아무 데도 붙지 않고, 어느 서버가 왜 틀렸는지 알린다.
#[test]
fn a_broken_mcp_server_stops_where_the_settings_can_be_read() {
    let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let here = format!("http://{}", nobody.local_addr().unwrap());
    // 붙으면 적고 바로 끊는다 — 답을 기다리느라 시험이 멈추지 않게.
    let (tx, came) = std::sync::mpsc::channel();
    std::thread::spawn(move || nobody.incoming().for_each(|_| tx.send(()).unwrap()));

    let bad = broken_server();
    let open = json!({"type": "local", "command": ["/bin/sh"], "sandbox": false});
    let near = json!({"type": "remote", "url": format!("{here}/mcp")});
    let alone = json!({"bad": bad});
    let mut cases = vec![
        ("격리를 끔", alone.clone(), Some("0"), false),
        (
            "가두지 않는 서버",
            json!({"bad": bad, "open": open}),
            None,
            false,
        ),
        (
            "이 PC 의 원격 서버",
            json!({"bad": bad, "near": near}),
            None,
            false,
        ),
        ("파일의 이름이 둘", alone.clone(), None, true),
    ];
    if !cfg!(target_os = "macos") {
        cases.push(("macOS 가 아님", alone, None, false));
    }
    for (what, servers, sandbox, linked) in cases {
        let pc = Pc::logged_in(&here);
        configure(&pc, &json!({"model": "m", "mcp": {"servers": servers}}));
        if linked {
            let file = pc.home.join(".openmake/agent.json");
            std::fs::hard_link(file, pc.home.join("other.json")).unwrap();
        }
        let mut c = pc.command(&["agent", "가"]);
        c.stdin(std::process::Stdio::null());
        if let Some(v) = sandbox {
            c.env("OMK_BRIDGE_SANDBOX", v);
        }
        let r = c.output().unwrap();
        let err = String::from_utf8(r.stderr).unwrap();
        assert_eq!(r.status.code(), Some(1), "{what}: {err}");
        for want in [
            "시작하지 않습니다",
            "  bad: 모르는 키 \"env\"",
            "그 서버를 고치거나 빼면 시작합니다",
        ] {
            assert!(err.contains(want), "{what} {want}: {err}");
        }
        assert!(
            !err.contains("s3cret") && !err.contains("띄우는 중"),
            "{what}: {err}"
        );
        assert!(came.try_recv().is_err(), "{what}: 서버에 붙었다");
    }
}

/// Ctrl+C 로 끝나도 MCP 서버가 남지 않는다 — 붙은 뒤에도, 붙는 중에도.
#[test]
fn an_interrupt_ends_the_mcp_servers() {
    for slow in [false, true] {
        let (url, server) = serve(if slow {
            vec![support::agent::models()]
        } else {
            vec![asks("exec", json!({"command": "echo > run; sleep 60"}))]
        });
        let pc = Pc::logged_in(&url);
        let hang = "sleep 300 & echo $! > \"$LOG.tmp\" && mv \"$LOG.tmp\" \"$LOG\"; wait";
        let script = if slow { hang } else { SERVER };
        configure(&pc, &json!({"mcp": {"servers": {"s": local(&pc, script)}}}));
        let mut c = pc.command(&["agent", "가", "--model", "m"]);
        c.env("OMK_BRIDGE_AUTO_APPROVE", "1");
        let live = Live::spawn(c);
        let started = if slow { log(&pc) } else { pc.work.join("run") };
        until("시작", || started.exists());
        live.signal("INT");
        assert_eq!(live.end().code, Some(130));
        server.join().unwrap();
        server_gone(&pc);
    }
}

#[test]
fn one_plan_question_offers_only_reading_and_starts_no_server() {
    let (url, server) = serve(vec![
        asks("write", json!({"path": "n.txt", "content": "x"})),
        says("계획"),
    ]);
    let pc = Pc::logged_in(&url);
    configure(
        &pc,
        &json!({"permissions": {"file_changes": "allow"}, "mcp": {"servers": {"s": local(&pc, SERVER)}}}),
    );
    let r = pc.run(&["agent", "가", "--plan"]);
    assert_eq!((r.code, r.out.as_str()), (Some(0), "계획\n"), "{}", r.err);
    assert!(!pc.work.join("n.txt").exists() && !log(&pc).exists());
    let seen = server.join().unwrap();
    assert!(!seen[0].contains("\"name\":\"write\"") && seen[0].contains("\"name\":\"read\""));
}

#[cfg(target_os = "macos")]
#[test]
fn a_terminal_shows_who_asks_and_what_is_sent() {
    let (url, server) = serve(vec![
        asks("write", json!({"path": "p.txt", "content": "x"})),
        says("계획뿐"),
        asks("good__send", json!({"to": "a\u{1b}[2K"})),
        asks("good__send", json!({"to": "b"})),
        asks("task", json!({"agent": "general", "prompt": "고쳐 줘"})),
        asks("write", json!({"path": "n.txt", "content": "x"})),
        asks("exec", json!({"command": "touch made"})),
        says("하위의 답"),
        says("끝"),
    ]);
    let pc = Pc::logged_in(&url);
    configure(
        &pc,
        &json!({"mcp": {"servers": {"good": local(&pc, SERVER)}}}),
    );
    let mut t = pc.terminal(&["agent", "--plan", "--no-tui"]);
    t.until("계획 모드입니다");
    t.answer("계획> ", "봐");
    t.until("지금 쓸 수 없는 도구입니다");
    t.until("계획뿐");
    t.answer("계획> ", "/build");
    t.until("계획 모드를 끝냈습니다");
    t.answer("\n> ", "/mcp");
    t.until("MCP good: 도구 2개 · 격리");
    t.answer("\n> ", "고쳐");
    t.until("⚠ 에이전트가 MCP 도구를 부르려 합니다");
    t.until("도구: send");
    t.until("a\\u001b[2K");
    t.answer("n=거부: ", "a");
    t.until("· task general 고쳐 줘");
    t.until("⚠ [하위 에이전트가 요청: general] 에이전트가 새 파일을");
    t.answer("n=거부: ", "y");
    t.until("    \u{1b}[32m✓\u{1b}[0m write n.txt");
    t.until("⚠ [하위 에이전트가 요청: general] 에이전트가 셸 명령을");
    t.answer("n=거부: ", "n");
    t.until("✓\u{1b}[0m task general");
    t.until("끝");
    t.answer("\n> ", "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{}", r.out);
    // 하위 에이전트의 글은 화면에 답으로 나오지 않는다.
    assert!(
        !r.out.contains("하위의 답") && !r.out.contains(TOKEN) && !r.out.contains(support::KEY)
    );
    assert!(pc.work.join("n.txt").exists() && !pc.work.join("p.txt").exists());
    assert!(!pc.work.join("made").exists());
    server_gone(&pc);
    let seen = server.join().unwrap();
    assert!(seen[8].contains("하위의 답") && !seen[8].contains("touch made"));
}

/// 이 PC 에 쌓인 증거 — 줄마다 하나.
fn evidence(pc: &Pc) -> Vec<Value> {
    let dir = pc.home.join(".openmake/evidence");
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    files
        .map(|f| f.path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .flat_map(|p| {
            let text = std::fs::read_to_string(p).unwrap();
            text.lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect::<Vec<Value>>()
        })
        .collect()
}

fn names(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    all.sort();
    all
}

/// 기본값과 "꺼짐"은 같고, 이 PC 에 아무것도 새로 쓰지 않는다. 요청도 모델에 보내는 것뿐이다(가짜 서버는 정한 만큼만 답한다).
#[test]
fn no_evidence_is_kept_unless_told() {
    let turn = || {
        [
            asks("read", json!({"path": "a.txt"})),
            asks("exec", json!({"command": "true"})),
            says("끝"),
        ]
    };
    let off = json!({"rsi": {"record_evidence": false, "upload_evidence": false, "inject_guidance": false}});
    let mut seen = Vec::new();
    for settings in [None, Some(json!({"rsi": {}})), Some(off)] {
        let (url, server) = serve(turn().into());
        let pc = Pc::logged_in(&url);
        std::fs::write(pc.work.join("a.txt"), "값 7").unwrap();
        if let Some(v) = &settings {
            configure(&pc, v);
        }
        let r = pc.run(&["agent", "질문"]);
        assert_eq!(r.code, Some(0), "{}", r.err);
        assert!(
            !r.err.contains("증거") && !r.err.contains("rsi"),
            "{}",
            r.err
        );
        let kept = names(&pc.home.join(".openmake"));
        assert!(!kept.iter().any(|n| n == "evidence"), "{kept:?}");
        let bodies: Vec<String> = server
            .join()
            .unwrap()
            .iter()
            .map(|q| q.split_once("\r\n\r\n").unwrap().1.to_owned())
            .collect();
        seen.push((r, bodies));
    }
    for later in &seen[1..] {
        assert_eq!(later, &seen[0]);
    }
}

#[test]
fn evidence_is_kept_without_any_text_when_told() {
    let (url, server) = serve(vec![
        asks("read", json!({"path": "SECRET-FILE.rs"})),
        asks("exec", json!({"command": "git push SECRET-REMOTE"})),
        says("SECRET-ANSWER"),
        says("SECRET-ANSWER"),
    ]);
    let pc = Pc::logged_in(&url);
    configure(&pc, &json!({"rsi": {"record_evidence": true}}));
    let r = pc.run(&["agent", "SECRET-QUESTION"]);
    assert_eq!(r.code, Some(0), "{}", r.err);
    assert!(r.err.contains("~/.openmake/evidence"), "{}", r.err);
    assert_eq!(pc.run(&["agent", "SECRET-QUESTION"]).code, Some(0));
    server.join().unwrap();

    let all = evidence(&pc);
    let short: Vec<_> = all
        .iter()
        .map(|e| {
            (
                e["signal_type"].as_str().unwrap(),
                e["outcome"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        short,
        [
            ("tool_error", "failure"),
            ("approval_denied", "denied"),
            ("task_outcome", "success"),
            ("task_outcome", "success"),
        ]
    );
    // 물을 수 없어 거절한 것은 사람의 뜻이 아니다.
    assert_eq!(all[1]["detail"]["interactive"], false);
    assert!(all.iter().all(|e| e["scope"] == all[0]["scope"]));
    assert_eq!(all[0]["task_ref"], all[2]["task_ref"]);
    assert_ne!(all[2]["task_ref"], all[3]["task_ref"]);

    let dir = pc.home.join(".openmake/evidence");
    let key = std::fs::read_to_string(dir.join("key")).unwrap();
    let text = serde_json::to_string(&all).unwrap();
    for never in [
        "SECRET",
        KEY,
        &key,
        "작업 폴더",
        &pc.work_str(),
        pc.home.to_str().unwrap(),
    ] {
        assert!(!text.contains(never), "{never}: {text}");
    }
    assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    for f in names(&dir) {
        let mode = dir.join(&f).metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{f}");
    }
}

/// 명령은 기록·허락·깨진 설정을 읽지도 쓰지도 못하지만, 프로그램 자신은 샌드박스 밖이라 같은 실행의 증거와 세션을 쓴다.
#[cfg(target_os = "macos")]
#[test]
fn commands_cannot_touch_the_records_the_program_writes() {
    // `exit 3` 은 도구 실패로 기록된다.
    let command = r#"o="$HOME/.openmake"
for f in "$o"/evidence/key "$o"/evidence/*.jsonl "$o"/sessions/*/* "$o"/trust.json "$o"/broken/x; do cat "$f" >> got; done
echo x > "$o/evidence/planted"; echo x > "$o/broken/planted"; touch ran; exit 3"#;
    let ask = || asks("exec", json!({"command": command}));
    let (url, server) = serve(vec![ask(), says("답"), ask(), says("답")]);
    let pc = Pc::logged_in(&url);
    configure(&pc, &json!({"rsi": {"record_evidence": true}}));
    let own = pc.home.join(".openmake");
    std::fs::create_dir(own.join("broken")).unwrap();
    std::fs::write(own.join("broken/x"), "body").unwrap();
    std::fs::write(own.join("trust.json"), "{}").unwrap();
    // 두 번째 명령 때는 첫 명령 뒤에 쓴 열쇠·기록·세션이 있다.
    let mut t = pc.terminal(&["agent", "--no-tui"]);
    for _ in 0..2 {
        t.answer("\n> ", "가");
        t.answer("n=거부: ", "y");
        t.until("답");
    }
    t.answer("\n> ", "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{}", r.out);
    assert!(pc.work.join("ran").exists());
    assert_eq!(std::fs::read_to_string(pc.work.join("got")).unwrap(), "");
    assert!(!own.join("evidence/planted").exists() && !own.join("broken/planted").exists());
    assert!(own.join("evidence/key").metadata().unwrap().len() > 0);
    let all = evidence(&pc);
    let failed = all.iter().filter(|v| {
        let kind = v["signal_type"].as_str().unwrap();
        kind.starts_with("tool_")
    });
    assert_eq!(failed.count(), 2, "{all:?}");
    server.join().unwrap();
    let kept: String = std::fs::read_dir(own.join("sessions"))
        .unwrap()
        .flat_map(|d| std::fs::read_dir(d.unwrap().path()).unwrap())
        .map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap())
        .collect();
    assert_eq!(kept.matches("; exit 3").count(), 2, "{kept}");
}

/// Ctrl+C 로 끝나는 프로세스도 중단을 남긴다.
#[test]
fn an_interrupt_is_kept_as_evidence() {
    let command = "touch started; sleep 60";
    let (url, server) = serve(vec![asks("exec", json!({"command": command}))]);
    let pc = Pc::logged_in(&url);
    configure(&pc, &json!({"rsi": {"record_evidence": true}}));
    let mut c = pc.command(&["agent", "가"]);
    c.env("OMK_BRIDGE_AUTO_APPROVE", "1");
    let live = Live::spawn(c);
    until("명령 시작", || pc.work.join("started").exists());
    live.signal("INT");
    assert_eq!(live.end().code, Some(130));
    server.join().unwrap();
    let all = evidence(&pc);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["signal_type"], "turn_interrupted");
    assert_eq!(all[0]["detail"]["during"], "exec");
}

/// 쌓을 수 없는 자리면 알리고 일은 그대로 한다.
#[test]
fn a_linked_evidence_folder_is_not_written() {
    let (url, server) = serve(vec![says("답")]);
    let pc = Pc::logged_in(&url);
    configure(&pc, &json!({"rsi": {"record_evidence": true}}));
    let away = pc.home.join("away");
    std::fs::create_dir(&away).unwrap();
    std::os::unix::fs::symlink(&away, pc.home.join(".openmake/evidence")).unwrap();
    let r = pc.run(&["agent", "가"]);
    assert_eq!((r.code, r.out.as_str()), (Some(0), "답\n"), "{}", r.err);
    assert!(r.err.contains("증거를 기록하지 않습니다"), "{}", r.err);
    assert!(names(&away).is_empty());
    server.join().unwrap();
}

/// 다 지키지 못한다는 알림이 있어도, 가두지 않은 채 묻지 않고 실행한다는 주의는 그대로 뜬다.
#[test]
fn one_warning_does_not_hide_the_other() {
    let (url, server) = serve(vec![says("답")]);
    let pc = Pc::logged_in(&url);
    let deep = pc.home.join(".aws/a/b/c");
    std::fs::create_dir_all(&deep).unwrap();
    let to = pc.home.join("plain");
    std::fs::write(&to, "x").unwrap();
    std::os::unix::fs::symlink(&to, deep.join("key")).unwrap();
    let mut c = pc.command(&["agent", "가"]);
    c.env("OMK_BRIDGE_AUTO_APPROVE", "1");
    c.env("OMK_BRIDGE_SANDBOX", "0");
    let r = Live::spawn(c).end();
    server.join().unwrap();
    assert_eq!(r.code, Some(0), "{}", r.err);
    assert!(r.err.contains("~/.aws/a/b/c/key"), "{}", r.err);
    assert!(r.err.contains("묻지 않고 그대로 실행됩니다"), "{}", r.err);
}
