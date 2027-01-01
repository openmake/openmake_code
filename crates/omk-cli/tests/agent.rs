//! 실험 명령 `agent` — Node 판에 없으므로 대조 시험(`commands`·`bridge`)과 따로 둔다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

#[cfg(unix)]
use std::io::Read;
#[cfg(unix)]
use std::net::TcpListener;
#[cfg(unix)]
use std::time::{Duration, Instant};

use omk_bridge_conn::sha256_hex;
use serde_json::json;
#[cfg(unix)]
use support::Live;
use support::agent::{asks, listed, models, says, serve, sse};
use support::{KEY, Pc, Run, failed};

#[test]
fn answers_a_question_about_the_folder() {
    let call = json!({"tool_calls": [{"id": "c", "type": "function",
        "function": {"name": "read", "arguments": "{\"path\":\"a.txt\"}"}}]});
    let exec = json!({"tool_calls": [{"id": "d", "type": "function",
        "function": {"name": "exec", "arguments": "{\"command\":\"touch made\"}"}}]});
    let (url, server) = serve(vec![
        models(),
        sse(&[(call, None), (exec, None), (json!({}), Some("tool_calls"))]),
        // 모델이 준 제어 문자는 보이는 꼴로 찍힌다.
        sse(&[
            (json!({"content": "답은 7\u{1b}[2K\n"}), None),
            (json!({"content": "끝"}), None),
            (json!({}), Some("stop")),
        ]),
    ]);
    let pc = Pc::logged_in(&url);
    std::fs::write(pc.work.join("a.txt"), "값 7").unwrap();
    assert_eq!(
        pc.run(&["agent", "값이 뭐야"]),
        Run {
            out: "답은 7\\x1b[2K\n끝\n".into(),
            err: "모델: first\n· read {\"path\":\"a.txt\"}\n· exec {\"command\":\"touch made\"}\n  표준 입력이 터미널이 아니라 물을 수 없어 명령을 거절합니다.\n  실패: 사용자가 명령 실행을 거부했습니다\n".into(),
            code: Some(0),
        }
    );
    assert!(!pc.work.join("made").exists());
    let seen = server.join().unwrap();
    assert!(seen[1].contains("값이 뭐야") && seen[2].contains("값 7"));
}

#[test]
fn an_external_model_is_used_only_when_named() {
    let external = [("hasa:x", "hasa")];
    let (url, server) = serve(vec![listed(&external)]);
    assert_eq!(
        Pc::logged_in(&url).run(&["agent", "가"]),
        failed(
            "",
            "\u{1b}[31m오류: 서버에 자체 운영 모델이 없습니다 — 외부 모델을 쓰려면 --model 로 지정하세요\u{1b}[0m\n"
        )
    );
    server.join().unwrap();

    let answer = || sse(&[(json!({"content": "답"}), None), (json!({}), Some("stop"))]);
    for (model, replies, notice) in [
        (
            "hasa:x",
            vec![listed(&external), answer()],
            "주의: 외부 모델입니다 — 읽은 파일 내용이 hasa 로 나갑니다.\n",
        ),
        ("first", vec![answer()], ""),
    ] {
        let (url, server) = serve(replies);
        assert_eq!(
            Pc::logged_in(&url).run(&["agent", "가", "--model", model]),
            Run {
                out: "답\n".into(),
                err: format!("{notice}모델: {model}\n"),
                code: Some(0),
            }
        );
        let seen = server.join().unwrap();
        assert!(
            seen.last()
                .unwrap()
                .contains(&format!("\"model\":\"{model}\""))
        );
    }
}

#[test]
fn a_key_without_the_chat_scope_is_explained() {
    let said = format!("이 API key 는 'chat' 스코프가 없습니다. {KEY}");
    let scope = json!({"success": false, "error": {"code": "FORBIDDEN", "message": said}});
    let provider =
        json!({"error": {"message": "needs a provider key", "type": "invalid_request_error"}});
    for (body, scoped) in [(scope, true), (provider, false)] {
        let (url, server) = serve(vec![(403, "application/json", body.to_string())]);
        let r = Pc::logged_in(&url).run(&["agent", "가", "--model", "m"]);
        server.join().unwrap();
        assert_eq!((r.code, r.out.as_str()), (Some(1), ""));
        assert_eq!(
            r.err.contains("`chat` 스코프가 있는 키로"),
            scoped,
            "{}",
            r.err
        );
        assert!(
            r.err.contains("HTTP 403") && !r.err.contains(KEY),
            "{}",
            r.err
        );
    }
}

/// 코드와 상태가 어긋나면 코드를 믿는다 — 한도이거나 모르는 까닭인데 키를 바꾸거나 다시 로그인하라고 하지 않는다.
#[test]
fn a_reason_is_believed_over_the_status() {
    for (status, reason, want) in [
        (
            401,
            "TOO_MANY_REQUESTS",
            "요청이 너무 잦습니다 — 약 2분 뒤에 다시 하세요",
        ),
        (
            401,
            "QUOTA_EXCEEDED",
            "사용 한도를 다 썼습니다 — 약 2분 뒤에 풀립니다: 서버의 글",
        ),
        (
            403,
            "QUOTA_EXCEEDED",
            "사용 한도를 다 썼습니다 — 약 2분 뒤에 풀립니다: 서버의 글",
        ),
        (403, "AUTH_REQUIRED", "로그인이 필요합니다"),
        (403, "BRAND_NEW", "권한이 없습니다 (HTTP 403): 서버의 글"),
    ] {
        let body = json!({"success": false, "error": {"code": "FORBIDDEN", "message": "서버의 글",
            "details": {"reason": reason, "retryAfter": 120}}});
        let (url, server) = serve(vec![(status, "application/json", body.to_string())]);
        let r = Pc::logged_in(&url).run(&["agent", "가", "--model", "m"]);
        server.join().unwrap();
        assert_eq!(r.code, Some(1));
        assert!(r.err.contains(want), "{want}\n{}", r.err);
        for wrong in ["스코프", "폐기"] {
            assert!(!r.err.contains(wrong), "{}", r.err);
        }
    }
}

#[test]
fn refusals_before_any_request() {
    assert_eq!(
        Pc::new().run(&["agent", "가"]),
        failed(
            "",
            "연결이 없습니다. openmake-code agent setup 으로 모델 서버를 정하거나 openmake-code login 으로 로그인하세요.\n"
        )
    );
    // 터미널이 아니면 대화형으로 들어가지 않는다.
    for args in [&["agent"][..], &["agent", "--continue"]] {
        let r = Pc::logged_in("http://127.0.0.1:1").run(args);
        assert_eq!((r.code, r.out.as_str()), (Some(1), ""));
        assert!(
            r.err.starts_with("사용법: openmake-code agent"),
            "{}",
            r.err
        );
    }
    let r = Pc::logged_in("http://example.invalid").run(&["agent", "가"]);
    assert_eq!(r.code, Some(1));
    assert!(
        r.err.contains("--insecure-http") && !r.err.contains(KEY),
        "{}",
        r.err
    );
}

#[test]
fn without_a_terminal_nothing_is_changed_unless_told() {
    for (flags, written) in [(&[][..], false), (&["--auto-edit"][..], true)] {
        let (url, server) = serve(vec![
            asks("write", json!({"path": "새.txt", "content": "비밀내용"})),
            asks("edit", json!({"path": "a.txt", "old": "7", "new": "8"})),
            // `--auto-edit` 는 셸 실행을 허용하지 않는다.
            asks("exec", json!({"command": "touch made"})),
            says("끝"),
        ]);
        let pc = Pc::logged_in(&url);
        std::fs::write(pc.work.join("a.txt"), "값 7").unwrap();
        let r = pc.run(&[&["agent", "가", "--model", "m"][..], flags].concat());
        let seen = server.join().unwrap();
        assert_eq!((r.code, r.out.as_str()), (Some(0), "끝\n"), "{}", r.err);
        assert_eq!(pc.work.join("새.txt").exists(), written);
        let a = std::fs::read_to_string(pc.work.join("a.txt")).unwrap();
        assert_eq!(a, if written { "값 8" } else { "값 7" });
        assert!(!pc.work.join("made").exists());
        assert!(!r.err.contains("비밀내용") && !r.err.contains(KEY));
        let told = if written {
            "  고쳤습니다(+1 -1): a.txt\n"
        } else {
            "  실패: 표준 입력이 터미널이 아니라"
        };
        assert!(r.err.contains(told), "{}", r.err);
        assert_eq!(seen[2].contains("--auto-edit"), !written);
        assert!(seen[3].contains("거부했습니다"));
    }
}

#[test]
fn steps_and_repeated_failures_are_limited() {
    let bad = || asks("read", json!({"path": "없음\u{1b}[2K"}));
    let (url, server) = serve(vec![bad(), bad(), bad()]);
    let r = Pc::logged_in(&url).run(&["agent", "가", "--model", "m"]);
    server.join().unwrap();
    assert_eq!(r.code, Some(1));
    assert!(
        r.err
            .contains("같은 호출이 잇달아 3번 실패해 멈췄습니다: read {"),
        "{}",
        r.err
    );

    let (url, server) = serve(vec![bad(), bad()]);
    let r = Pc::logged_in(&url).run(&["agent", "가", "--model", "m", "--max-steps", "2"]);
    server.join().unwrap();
    assert_eq!(r.code, Some(1));
    assert!(r.err.contains("--max-steps"), "{}", r.err);
}

/// `/api/v1` 의 한도 오류는 OpenAI 꼴이고, 기다릴 시간은 머리말에만 있다.
#[test]
fn a_spent_quota_says_when_it_opens_again() {
    let said = "API quota exceeded (hourly): 1000/1000 tokens used";
    let quota =
        json!({"error": {"message": said, "type": "tokens", "code": "rate_limit_exceeded"}});
    let often = json!({"success": false, "error": {"code": "RATE_LIMITED", "message": "Rate limit exceeded.",
        "details": {"reason": "TOO_MANY_REQUESTS", "retryAfter": 60}}});
    let old = json!({"success": false, "error": {"code": "RATE_LIMITED", "message": "Rate limit exceeded."}});
    let with_wait = "application/json\r\nretry-after: 1500";
    // 답 도중에 온 것 — 상태는 이미 200 이고 머리말도 지나갔다.
    let late = format!("data: {quota}\n\n");
    for (status, body, kind, want) in [
        (
            200,
            late,
            "text/event-stream",
            format!("사용 한도를 다 썼습니다: {said}"),
        ),
        (
            429,
            quota.to_string(),
            with_wait,
            format!("사용 한도를 다 썼습니다 — 약 25분 뒤에 풀립니다: {said}"),
        ),
        (
            429,
            often.to_string(),
            "application/json",
            "요청이 너무 잦습니다 — 약 1분 뒤에 다시 하세요".to_owned(),
        ),
        (
            429,
            old.to_string(),
            with_wait,
            "요청 한도를 넘었습니다 (HTTP 429): Rate limit exceeded.".to_owned(),
        ),
    ] {
        let (url, server) = serve(vec![(status, kind, body)]);
        let r = Pc::logged_in(&url).run(&["agent", "가", "--model", "m"]);
        server.join().unwrap();
        assert_eq!(r.code, Some(1));
        assert!(r.err.contains(&want), "{want}\n{}", r.err);
        assert_eq!(r.err.contains("Rate limit"), want.contains("Rate limit"));
    }
}

#[test]
fn a_revoked_key_is_explained() {
    let body = json!({"success": false, "error": {"code": "UNAUTHORIZED", "message": "안 됨"}});
    let (url, server) = serve(vec![(401, "application/json", body.to_string())]);
    let r = Pc::logged_in(&url).run(&["agent", "가", "--model", "m"]);
    server.join().unwrap();
    assert!(
        r.err.contains("폐기됐을 수 있으니") && r.err.contains("HTTP 401"),
        "{}",
        r.err
    );
}

#[cfg(unix)]
fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "시간 초과: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Ctrl+C 는 130 으로 끝나고 실행 중인 명령을 손자까지 끝낸다.
#[cfg(unix)]
#[test]
fn an_interrupt_ends_the_running_command_and_its_children() {
    let command = "sleep 60 & echo $! > pid.tmp && mv pid.tmp pid; wait";
    let (url, server) = serve(vec![asks("exec", json!({"command": command}))]);
    let pc = Pc::logged_in(&url);
    let mut c = pc.command(&["agent", "가", "--model", "m"]);
    c.env("OMK_BRIDGE_AUTO_APPROVE", "1");
    let live = Live::spawn(c);
    until("명령 시작", || pc.work.join("pid").exists());
    let pid = std::fs::read_to_string(pc.work.join("pid")).unwrap();
    live.signal("INT");
    assert_eq!(live.end().code, Some(130));
    server.join().unwrap();
    let alive = || {
        std::process::Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    until("손자 종료", || !alive());
}

#[cfg(unix)]
#[test]
fn an_interrupt_ends_a_waiting_model_call() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let pc = Pc::logged_in(&format!("http://{}", l.local_addr().unwrap()));
    let live = Live::spawn(pc.command(&["agent", "가", "--model", "m"]));
    let (mut s, _) = l.accept().unwrap();
    assert!(s.read(&mut [0; 64]).unwrap() > 0);
    live.signal("INT");
    assert_eq!(live.end().code, Some(130));
}

/// 샌드박스가 읽기를 막는 자리를 읽는 명령.
#[cfg(target_os = "macos")]
const OUTSIDE: &str = "cat \"$HOME/.kube/id\"";

/// 실제 터미널에서 — 바뀔 것과 돌릴 것을 보고 답한다. 명령은 실제 샌드박스 안에서 돈다.
#[cfg(target_os = "macos")]
#[test]
fn a_terminal_asks_before_changes_and_commands() {
    let (url, server) = serve(vec![
        asks(
            "edit",
            json!({"path": "a.txt", "old": "7", "new": "8\u{1b}[2K"}),
        ),
        asks("edit", json!({"path": "a.txt", "old": "7", "new": "9"})),
        asks("write", json!({"path": "b.txt", "content": "b"})),
        asks("exec", json!({"command": "touch no\u{1b}[2K"})),
        asks("exec", json!({"command": "touch yes"})),
        asks("exec", json!({"command": OUTSIDE})),
        says("끝"),
    ]);
    let pc = Pc::logged_in(&url);
    std::fs::write(pc.work.join("a.txt"), "값 7\n").unwrap();
    std::fs::create_dir(pc.home.join(".kube")).unwrap();
    std::fs::write(pc.home.join(".kube/id"), "KUBESECRET").unwrap();
    let mut t = pc.terminal(&["agent", "가", "--model", "m"]);
    let files = "n=거부: ";
    t.until("- 값 7");
    t.until("+ 값 8\x1b[7m\\x1b\x1b[27m[2K");
    t.answer(files, "n");
    t.until("사용자가 파일 변경을 거절했습니다");
    t.until("+ 값 9");
    t.answer(files, "a");
    // 이 세션 동안 모두 — 새 파일은 묻지 않는다.
    t.until("새로 만들었습니다(1 bytes): b.txt");
    t.until("⚠ 에이전트가 셸 명령을 실행하려 합니다");
    t.until("touch no\x1b[7m\\x1b\x1b[27m[2K");
    t.answer(files, "n");
    t.until("touch yes");
    t.answer("a=이 세션 동안 모두 / n=거부: ", "a");
    let r = t.end();
    let seen = server.join().unwrap();
    assert_eq!(r.code, Some(0), "{}", r.out);
    assert_eq!(
        std::fs::read_to_string(pc.work.join("a.txt")).unwrap(),
        "값 9\n"
    );
    assert!(pc.work.join("yes").exists());
    // 모두 허용해도 샌드박스 안이다.
    assert!(!seen[6].contains("KUBESECRET"));
    assert!(seen[6].contains("Operation not permitted"), "{}", seen[6]);
    assert!(!r.out.contains(KEY));
}

/// 이 PC 에 저장된 세션 파일.
#[cfg(unix)]
fn session_files(pc: &Pc) -> Vec<std::path::PathBuf> {
    let dirs = std::fs::read_dir(pc.home.join(".openmake/sessions"));
    dirs.into_iter()
        .flatten()
        .flat_map(|d| std::fs::read_dir(d.unwrap().path()).unwrap())
        .map(|f| f.unwrap().path())
        .collect()
}

/// 저장된 세션 하나를 만든다 — 첫 줄과 질문·답 한 쌍.
#[cfg(unix)]
fn store_session(pc: &Pc, id: &str) -> std::path::PathBuf {
    let device = pc.device();
    let hash = device.rsplit('-').next().unwrap();
    let dir = pc.home.join(".openmake/sessions").join(hash);
    std::fs::create_dir_all(&dir).unwrap();
    let lines = [
        json!({"type": "session", "version": 1, "id": id, "folder": pc.work_str(), "created": "2026-12-24T01:02:03Z"}),
        json!({"type": "user", "n": 0, "text": "앞 질문\u{1b}[2K\n둘째 줄"}),
        json!({"type": "assistant", "n": 1, "text": "앞 답", "tool_calls": []}),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let file = dir.join(format!("{id}.jsonl"));
    std::fs::write(&file, text).unwrap();
    file
}

#[cfg(unix)]
const SESSION: &str = "11111111-2222-4333-8444-555555555555";

#[cfg(unix)]
#[test]
fn sessions_are_listed_continued_and_deleted() {
    let (url, server) = serve(vec![says("하나"), says("둘")]);
    let pc = Pc::logged_in(&url);
    // 한 번 묻는 꼴은 저장하지 않는다.
    pc.run(&["agent", "가"]);
    assert!(session_files(&pc).is_empty());
    let r = pc.run(&["agent", "가", "--continue"]);
    assert!(r.err.contains("이어 할 세션이 없습니다"), "{}", r.err);

    let file = store_session(&pc, SESSION);
    let r = pc.run(&["agent", "--continue", "뒤 질문"]);
    assert_eq!((r.code, r.out.as_str()), (Some(0), "둘\n"), "{}", r.err);
    let sent = server.join().unwrap().pop().unwrap();
    assert!(sent.contains("앞 답") && sent.contains("뒤 질문"));
    assert!(std::fs::read_to_string(&file).unwrap().contains("뒤 질문"));
    assert_eq!(
        pc.run(&["agent", "sessions"]),
        support::ok(format!(
            "{SESSION}  12/24 10:02  2턴  앞 질문\\x1b[2K 둘째 줄\n"
        ))
    );

    let other = pc.home.to_str().unwrap();
    let r = pc.run(&["agent", "sessions", "--dir", other]);
    assert_eq!(r.out, "이 폴더에 저장된 세션이 없습니다.\n");
    assert_eq!(
        pc.run(&["agent", "sessions", "--delete", "../x"]).code,
        Some(1)
    );
    assert_eq!(
        pc.run(&["agent", "sessions", "--delete", SESSION]).code,
        Some(0)
    );
    assert!(session_files(&pc).is_empty());
    store_session(&pc, SESSION);
    let r = pc.run(&["agent", "sessions", "--delete-all"]);
    assert_eq!(r.out, "이 폴더의 세션 1개를 지웠습니다.\n");
}

/// 찾기 — 로그인하지 않아도 되고 아무 데도 보내지 않는다. 나중에 안 키도 가린다.
#[cfg(unix)]
#[test]
fn sessions_are_found_by_words() {
    let pc = Pc::logged_in("http://127.0.0.1:9");
    let config = pc.home.join(".openmake/agent.json");
    std::fs::write(
        &config,
        r#"{"mcp":{"servers":{"x":{"type":"local","command":["true"],"environment":{"API_TOKEN":"mcp-secret-SYNTH"},"enabled":false}}}}"#,
    )
    .unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o600);
    std::fs::set_permissions(&config, mode).unwrap();
    let file = store_session(&pc, SESSION);
    let mut text = std::fs::read_to_string(&file).unwrap();
    let more = [
        json!({"type": "tool", "n": 2, "call_id": "a", "content": "도구결과"}),
        json!({"type": "assistant", "n": 3, "text": format!("열쇠 {KEY} mcp-secret-SYNTH"), "tool_calls": []}),
    ];
    text.extend(more.iter().map(|l| format!("{l}\n")));
    std::fs::write(&file, text).unwrap();

    let row = format!("{SESSION}  12/24 10:02  1턴  앞 질문\\x1b[2K 둘째 줄\n");
    let find = |words: &str| pc.run(&["agent", "sessions", "--find", words]);
    let want = format!("{row}      답: 열쇠 [REDACTED] [REDACTED]\n");
    assert_eq!(find("열쇠"), support::ok(want));
    let want = format!("{row}      질문: 앞 질문\\x1b[2K 둘째 줄\n");
    assert_eq!(find("둘째 앞질문"), support::ok(want));
    for words in ["도구결과", KEY, "mcp-secret-SYNTH"] {
        let r = find(words);
        assert!(r.out.starts_with("찾은 대화가 없습니다"), "{}", r.out);
        assert_eq!((r.code, r.err.as_str()), (Some(0), ""));
    }
    // 틀린 서버에 적힌 것은 가리지 못한다 — 말없이 보이지 않는다.
    let kept = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, kept.replace("false", "\"no\"")).unwrap();
    for args in [
        &["agent", "sessions"][..],
        &["agent", "sessions", "--find", "열쇠"],
    ] {
        let r = pc.run(args);
        assert_eq!(r.code, Some(0));
        assert!(
            r.err.contains("MCP 서버(x)에 적힌 비밀은 가리지 못합니다"),
            "{}",
            r.err
        );
    }
    std::fs::write(&config, kept).unwrap();
    let r = find("  ");
    assert_eq!(r.code, Some(1));
    assert!(r.err.contains("찾을 말이 없습니다"), "{}", r.err);

    // 고르는 것은 터미널에서만 — 파이프로는 지금까지처럼 사용법이다.
    for args in [
        &["agent", "--resume"][..],
        &["agent", "--resume", "--plan", "가"],
    ] {
        let r = pc.run(args);
        assert_eq!((r.code, r.out.as_str()), (Some(1), ""));
        assert!(
            r.err.starts_with("사용법: openmake-code agent"),
            "{}",
            r.err
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_session_is_picked_in_a_terminal_and_found_inside_a_talk() {
    let (url, server) = serve(vec![models(), says("뒤 답")]);
    let pc = Pc::logged_in(&url);
    let file = store_session(&pc, SESSION);
    // 빈 줄이면 서버에 붙지 않고 끝난다.
    let mut t = pc.terminal(&["agent", "--no-tui", "--resume"]);
    t.until("번호를 넣으면");
    t.answer("> ", "");
    assert_eq!(t.end().code, Some(0));

    let mut t = pc.terminal(&["agent", "--no-tui", "--resume"]);
    t.until("앞 질문");
    t.answer("> ", "앞답");
    t.until("답: 앞 답");
    t.answer("> ", "1");
    t.until("을 이어 합니다(질문 1개)");
    t.answer("> ", "뒤 질문");
    t.until("뒤 답");
    t.answer("> ", "/sessions 뒤 질문");
    t.until("(지금)");
    t.until("질문: 뒤 질문");
    t.answer("> ", "/sessions 없는말");
    t.until("찾은 대화가 없습니다");
    let other = "99999999-2222-4333-8444-555555555555";
    store_session(&pc, other);
    t.answer("> ", "/sessions 앞답");
    t.until(&format!("openmake-code agent --resume {other}"));
    t.answer("> ", "/exit");
    assert_eq!(t.end().code, Some(0));
    let sent = server.join().unwrap().pop().unwrap();
    assert!(sent.contains("앞 답") && sent.contains("뒤 질문"));
    assert!(std::fs::read_to_string(&file).unwrap().contains("뒤 질문"));
}

#[cfg(unix)]
#[test]
fn a_session_of_another_folder_or_a_newer_format_is_refused() {
    let (url, server) = serve(vec![models(), models()]);
    let pc = Pc::logged_in(&url);
    let file = store_session(&pc, SESSION);
    let other = pc.home.join("b");
    std::fs::create_dir(&other).unwrap();
    let r = pc.run(&[
        "agent",
        "가",
        "--resume",
        SESSION,
        "--dir",
        other.to_str().unwrap(),
    ]);
    assert_eq!(r.code, Some(1));
    assert!(r.err.contains("다른 폴더에서 시작한 세션"), "{}", r.err);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("\"version\":1", "\"version\":9")).unwrap();
    let r = pc.run(&["agent", "가", "--resume", SESSION]);
    assert_eq!(r.code, Some(1));
    assert!(r.err.contains("더 새로운 판"), "{}", r.err);
    server.join().unwrap();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
const PROMPT: &str = "> ";

/// 실제 터미널에서 여러 턴 — 명령, 모델 바꾸기, 새 세션, 저장, 이어 하기.
#[cfg(target_os = "macos")]
#[test]
fn a_conversation_goes_on_in_a_terminal() {
    let (url, server) = serve(vec![
        listed(&[("m", "openmake"), ("hasa:x", "hasa")]),
        asks("read", json!({"path": "a.txt"})),
        says(&format!("첫 답 {KEY}")),
        asks("exec", json!({"command": "touch made"})),
        says("둘째 답"),
        says("셋째 답"),
        models(),
        says("이은 답"),
    ]);
    let pc = Pc::logged_in(&url);
    std::fs::write(pc.work.join("a.txt"), "값 7\n").unwrap();
    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.answer(PROMPT, "/help");
    // 도움말의 `<이름> ` 도 PROMPT 와 같은 글이다. 끝까지 읽어야 그 뒤의 것이 입력 표시다.
    t.until("Ctrl+D 로 끝낸다");
    t.answer(PROMPT, "/없음");
    t.until("모르는 명령입니다: /없음");
    t.answer(PROMPT, "/model");
    t.until("* m");
    t.until("hasa:x  (외부)");
    t.answer(PROMPT, "첫 질문");
    t.until("✓\u{1b}[0m read a.txt");
    t.until("첫 답");
    t.answer(PROMPT, "/compact");
    t.until("줄일 것이 없습니다");
    t.answer(PROMPT, "/model hasa:x");
    t.until("지금까지의 대화와 읽은 파일 내용이 hasa 로 나갑니다");
    t.answer(PROMPT, "둘째 질문");
    t.until("⚠ 에이전트가 셸 명령을 실행하려 합니다");
    t.answer("n=거부: ", "n");
    t.until("✗\u{1b}[0m exec touch made — 사용자가 명령 실행을 거부했습니다");
    t.until("둘째 답");
    t.answer(PROMPT, "/clear");
    t.until("새 세션을 시작합니다");
    t.answer(PROMPT, "셋째 질문");
    t.until("셋째 답");
    t.answer(PROMPT, "/sessions");
    t.until("셋째 질문 (지금)");
    t.answer(PROMPT, "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{}", r.out);
    assert!(r.out.contains("--resume "), "{}", r.out);
    assert!(!pc.work.join("made").exists());
    let files = session_files(&pc);
    assert_eq!(files.len(), 2);
    for f in &files {
        assert!(!std::fs::read_to_string(f).unwrap().contains(KEY));
    }

    // 마지막 세션을 잇고 Ctrl+D 로 끝낸다.
    let mut t = pc.terminal(&["agent", "--continue", "--no-tui"]);
    t.until("이어 합니다(질문 1개)");
    t.answer(PROMPT, "이어서");
    t.until("이은 답");
    t.shown(PROMPT);
    t.keys("\x04");
    assert_eq!(t.end().code, Some(0));

    let seen = server.join().unwrap();
    assert!(seen[3].contains("첫 질문") && seen[3].contains("값 7"));
    assert!(seen[3].contains("\"model\":\"hasa:x\"") && seen[1].contains("\"model\":\"m\""));
    assert!(seen[5].contains("셋째 질문") && !seen[5].contains("첫 질문"));
    assert!(seen[7].contains("셋째 답") && seen[7].contains("이어서"));
}

/// `/clear` 로 새 세션을 열어도 명령을 거절하던 것은 이어진다(bwrap 이 도는 Linux 에서만 본다).
#[cfg(target_os = "linux")]
#[test]
fn a_new_session_does_not_lift_a_refusal() {
    if std::env::var("OMK_TEST_BWRAP").as_deref() != Ok("on") {
        println!("SKIP(bwrap): 이 PC 에서 bwrap 이 도는지 모른다");
        return;
    }
    let (url, server) = serve(vec![
        asks("exec", json!({"command": "echo x > .git/commondir"})),
        says("첫 답"),
    ]);
    let pc = Pc::logged_in(&url);
    std::fs::create_dir_all(pc.work.join(".git/objects")).unwrap();
    std::fs::create_dir_all(pc.work.join(".git/refs")).unwrap();
    std::fs::write(pc.work.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.answer(PROMPT, "해 줘");
    t.answer("n=거부: ", "y");
    t.until("첫 답");
    t.answer(PROMPT, "/clear");
    let said = t.shown("새 세션을 시작합니다.");
    assert!(
        said.contains(".git/commondir 가 연결한 뒤에 바뀌었습니다"),
        "{said}"
    );
    t.answer(PROMPT, "/exit");
    assert_eq!(t.end().code, Some(0));
    server.join().unwrap();
}

/// Ctrl+C 는 도는 명령만 끝내고, 대화는 이어진다. "모두 허용"은 `/clear` 뒤로 넘어가지 않는다.
#[cfg(target_os = "macos")]
#[test]
fn an_interrupt_stops_only_the_turn() {
    let (url, server) = serve(vec![
        asks("write", json!({"path": "b.txt", "content": "b"})),
        asks(
            "exec",
            json!({"command": "echo $$ > pid.tmp && mv pid.tmp pid; sleep 60; touch late"}),
        ),
        says("이어서 답"),
        asks("write", json!({"path": "c.txt", "content": "c"})),
        says("끝"),
    ]);
    let pc = Pc::logged_in(&url);
    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.answer(PROMPT, "고쳐");
    t.answer("n=거부: ", "a");
    t.answer("n=거부: ", "y");
    until("명령 시작", || pc.work.join("pid").exists());
    t.keys("\x03");
    t.until("멈췄습니다");
    t.answer(PROMPT, "계속해");
    t.until("이어서 답");
    let pid = std::fs::read_to_string(pc.work.join("pid")).unwrap();
    until("명령 종료", || {
        !std::process::Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    });
    t.answer(PROMPT, "/clear");
    t.answer(PROMPT, "또 고쳐");
    // 새 세션에서는 다시 묻는다.
    t.answer("n=거부: ", "n");
    t.until("끝");
    // 한 번은 알리기만 하고, 잇달아 두 번이면 끝난다.
    t.shown(PROMPT);
    t.keys("\x03");
    t.until("한 번 더 누르면");
    t.answer(PROMPT, "/help");
    t.until("Ctrl+D 로 끝낸다");
    t.shown(PROMPT);
    t.keys("\x03");
    t.until("한 번 더 누르면");
    t.shown(PROMPT);
    t.keys("\x03");
    assert_eq!(t.end().code, Some(0));
    assert!(pc.work.join("b.txt").exists() && !pc.work.join("c.txt").exists());
    let seen = server.join().unwrap();
    assert!(seen[2].contains("중단되어") && seen[2].contains("계속해"));
}

/// 저장할 수 없는 자리면 알리고 대화는 계속한다.
#[cfg(target_os = "macos")]
#[test]
fn a_linked_sessions_folder_is_not_written() {
    let (url, server) = serve(vec![says("답")]);
    let pc = Pc::logged_in(&url);
    let away = pc.home.join("away");
    std::fs::create_dir(&away).unwrap();
    std::os::unix::fs::symlink(&away, pc.home.join(".openmake/sessions")).unwrap();
    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.answer(PROMPT, "가");
    t.until("저장되지 않습니다 — 심볼릭 링크라");
    t.until("답");
    t.answer(PROMPT, "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0));
    assert!(!r.out.contains("--resume"));
    assert_eq!(std::fs::read_dir(&away).unwrap().count(), 0);
    server.join().unwrap();
}

/// 전체 화면을 켠다 — 터미널의 종류를 묻는 물음에 답하고 상태 줄이 보일 때까지 기다린다.
#[cfg(target_os = "macos")]
fn open_full(pc: &Pc, args: &[&str]) -> Live {
    opened(pc.full_terminal(args))
}

#[cfg(target_os = "macos")]
fn opened(mut t: Live) -> Live {
    t.shown("\x1b[c");
    t.keys("\x1b[?62c");
    t.shown("\x1b[?1049h");
    t.shown("build");
    t
}

/// 끝난 뒤의 터미널이 처음과 같다. 대체 화면을 나온 뒤에 찍힌 글을 돌려준다.
#[cfg(target_os = "macos")]
fn restored(r: &Run) -> &str {
    let (screen, after) = r.out.rsplit_once("\x1b[?1049l").expect(&r.out);
    assert!(screen.contains("\x1b[?2004l"), "{:?}", r.out);
    assert!(after.contains("\x1b[?25h"), "{after:?}");
    assert!(after.contains("TTY-SAME"), "{after:?}");
    after
}

/// 실제 터미널의 전체 화면 — 미리 친 `y` 와 붙여 넣은 `y` 는 허용이 아니고, 끝나면 터미널이 돌아온다.
#[cfg(target_os = "macos")]
#[test]
fn the_full_screen_asks_and_gives_the_terminal_back() {
    let (url, server) = serve(vec![
        asks("exec", json!({"command": "touch no"})),
        asks("exec", json!({"command": "touch yes"})),
        says("DONE"),
    ]);
    let pc = Pc::logged_in(&url);
    let mut t = open_full(&pc, &["agent"]);
    // 질문을 보내자마자 이어서 친 글.
    t.keys("go\ryyyy");
    t.shown("touch no");
    t.shown("y=");
    t.keys("\x1b[200~y\r\x1b[201~n");
    // 붙여넣기 바로 뒤의 n 도 버려졌다 — 다시 조용해진 뒤의 것만 답이다.
    t.shown("y=");
    t.keys("n");
    t.shown("touch yes");
    t.shown("y=");
    t.keys("y");
    t.shown("DONE");
    t.keys("\x03\x03");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{:?}", r.out);
    assert!(restored(&r).contains("--resume "), "{:?}", r.out);
    assert!(!pc.work.join("no").exists() && pc.work.join("yes").exists());
    server.join().unwrap();
}

/// 터미널 창이 닫히면 어느 화면에서든 끝난다 — 남아서 CPU 를 쓰지 않는다.
#[cfg(target_os = "macos")]
#[test]
fn closing_the_window_ends_the_program() {
    type Scene = (&'static str, fn(&Pc) -> Live);
    // 터미널의 물음에 답하기 전, 대화 화면, 확인 창, 설정 화면.
    let scenes: [Scene; 4] = [
        ("켜는 중", |pc| {
            let mut t = pc.full_terminal(&["agent"]);
            t.shown("\x1b[c");
            t
        }),
        ("대화 화면", |pc| open_full(pc, &["agent"])),
        ("확인 창", |pc| {
            let mut t = open_full(pc, &["agent"]);
            t.keys("go\r");
            t.shown("y=");
            t
        }),
        ("설정 화면", |pc| {
            let mut t = pc.full_terminal(&["agent", "setup"]);
            t.shown("\x1b[c");
            t.keys("\x1b[?62c");
            t.shown("\x1b[?1049h");
            t
        }),
    ];
    let left = |open: fn(&Pc) -> Live| {
        let (url, _server) = serve(vec![asks("exec", json!({"command": "touch no"}))]);
        let pc = Pc::logged_in(&url);
        let t = open(&pc);
        let pid = std::fs::read_to_string(pc.home.join("pid")).unwrap();
        let kill = |how: &str| {
            let mut c = std::process::Command::new("/bin/kill");
            c.args([how, pid.trim()]).output().unwrap().status.success()
        };
        assert!(kill("-0"));
        // 의사 터미널의 주인이 죽으면 창을 닫은 것과 같다.
        t.kill();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while kill("-0") && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        kill("-KILL")
    };
    let left: Vec<&str> = std::thread::scope(|s| {
        let runs = scenes.map(|(name, open)| (name, s.spawn(move || left(open))));
        let left = runs.map(|(name, r)| r.join().unwrap().then_some(name));
        left.into_iter().flatten().collect()
    });
    assert!(left.is_empty(), "끝나지 않았다: {left:?}");
}

/// 종료 신호로 끝나도 터미널이 돌아온다.
#[cfg(target_os = "macos")]
#[test]
fn a_signal_gives_the_terminal_back() {
    let (url, server) = serve(vec![models()]);
    let pc = Pc::logged_in(&url);
    let t = open_full(&pc, &["agent"]);
    let pid = std::fs::read_to_string(pc.home.join("pid")).unwrap();
    let ok = std::process::Command::new("/bin/kill")
        .args(["-TERM", pid.trim()])
        .status()
        .unwrap();
    assert!(ok.success());
    let r = t.end();
    assert_eq!(r.code, Some(143), "{:?}", r.out);
    restored(&r);
    server.join().unwrap();
}

/// 색을 꺼도(`NO_COLOR`) 진짜 탭의 반전은 남는다 — 색을 바꾸는 자리에서 모두 끄는 `ESC[;m` 을 보내지 않는다.
#[cfg(target_os = "macos")]
#[test]
fn marks_stay_on_the_full_screen_without_colors() {
    let (url, server) = serve(vec![
        asks("edit", json!({"path": "t.go", "old": "\tb", "new": "\\tb"})),
        says("DONE"),
    ]);
    let pc = Pc::logged_in(&url);
    std::fs::write(pc.work.join("t.go"), "a\n\tb\n\tc\n").unwrap();
    let mut t = opened(pc.full_terminal_in(&["agent"], "NO_COLOR", "1"));
    t.keys("go\r");
    t.shown("t.go");
    let window = t.shown("y=");
    assert!(window.contains("\x1b[7m\\"), "{window:?}");
    assert!(!window.contains("\x1b[;m"), "{window:?}");
    t.keys("n");
    t.shown("DONE");
    t.keys("\x03\x03");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{:?}", r.out);
    server.join().unwrap();
}

/// 끄거나 그릴 수 없는 터미널이면 줄 단위다.
#[cfg(target_os = "macos")]
#[test]
fn the_full_screen_can_be_turned_off() {
    for (key, value) in [("NO_TUI", "1"), ("TERM", "dumb")] {
        let (url, server) = serve(vec![models()]);
        let pc = Pc::logged_in(&url);
        let mut t = pc.terminal_in(&["agent"], key, value);
        t.answer(PROMPT, "/exit");
        let r = t.end();
        assert_eq!(r.code, Some(0));
        assert!(!r.out.contains("\x1b[?1049h"), "{:?}", r.out);
        server.join().unwrap();
    }
}

/// 글이 아닌 파일을 지워도 OpenMake 로 가는 도구 결과에는 되돌리기의 사정이 섞이지 않는다.
#[test]
fn a_deleted_binary_file_reads_the_same_to_openmake() {
    let (url, server) = serve(vec![
        models(),
        asks("delete", json!({"path": "img.png"})),
        says("답"),
    ]);
    let pc = Pc::logged_in(&url);
    std::fs::write(
        std::path::Path::new(&pc.work_str()).join("img.png"),
        b"\x89PNG\0\xff",
    )
    .unwrap();
    let r = pc.run(&["agent", "지워 줘", "--model", "first", "--auto-edit"]);
    assert_eq!(r.code, Some(0), "{}", r.err);
    let seen = server.join().unwrap();
    let body = seen[2].split_once("\r\n\r\n").unwrap().1;
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    let last = body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["role"], "tool");
    assert_eq!(last["content"], "지웠습니다: img.png");
    // 사용자에게는 알린다.
    assert!(
        r.err.contains("/undo 로 되돌릴 수 없습니다: img.png"),
        "{}",
        r.err
    );
}

/// OpenMake 연결에서 모델에 보내는 첫 요청의 본문 — 직접 연결에만 켜는 도구가 이쪽으로 새면 글자가 달라진다.
#[test]
fn the_openmake_request_body_stays_the_same() {
    let (url, server) = serve(vec![models(), says("답")]);
    let pc = Pc::logged_in(&url);
    let r = pc.run(&["agent", "고정한 질문", "--model", "first"]);
    assert_eq!(r.code, Some(0), "{}", r.err);
    let seen = server.join().unwrap();
    let body = seen[1].split_once("\r\n\r\n").unwrap().1;
    // OS 와 셸을 알리는 문단은 OS 마다 다르다 — 그것을 뺀 나머지가 같아야 한다.
    let (front, rest) = body.split_once("\\n\\nThis computer runs ").unwrap();
    let (_, rest) = rest.split_once("do not add `| head`.").unwrap();
    let body = format!("{front}{rest}");
    assert_eq!(
        sha256_hex(body.replace(&pc.work_str(), "<폴더>").as_bytes()),
        "699bd6585355d54737e25938ff5d2f1374467dbec4755e4cfbaae4160d58035c",
        "{body}"
    );
}
