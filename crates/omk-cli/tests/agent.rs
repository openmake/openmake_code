//! 실험 명령 `agent` — Node 판에 없으므로 대조 시험(`commands`·`bridge`)과 따로 둔다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{KEY, Live, Pc, Run, failed};

/// 정해 둔 (상태, 종류, 본문)을 차례로 주고 받은 요청 글을 돌려준다.
fn serve(replies: Vec<(u16, &'static str, String)>) -> (String, JoinHandle<Vec<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for (status, kind, body) in replies {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = Vec::new();
            loop {
                let mut b = [0u8; 4096];
                let n = s.read(&mut b).unwrap();
                buf.extend_from_slice(&b[..n]);
                let text = String::from_utf8_lossy(&buf);
                let Some((head, _)) = text.split_once("\r\n\r\n") else {
                    assert!(n > 0, "요청이 끊겼다");
                    continue;
                };
                let len: usize = head
                    .to_lowercase()
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: ").map(str::to_owned))
                    .map_or(0, |v| v.parse().unwrap());
                if buf.len() >= head.len() + 4 + len {
                    break;
                }
                assert!(n > 0, "요청이 끊겼다");
            }
            seen.push(String::from_utf8(buf).unwrap());
            write!(
                s,
                "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        seen
    });
    (url, h)
}

fn sse(events: &[(Value, Option<&str>)]) -> (u16, &'static str, String) {
    let mut s = String::new();
    for (d, f) in events {
        let e = json!({"choices": [{"index": 0, "delta": d, "finish_reason": f}]});
        s.push_str(&format!("data: {e}\n\n"));
    }
    s.push_str("data: [DONE]\n\n");
    (200, "text/event-stream", s)
}

fn models() -> (u16, &'static str, String) {
    // 외부 모델이 앞에 와도 고르지 않는다.
    listed(&[("hasa:x", "hasa"), ("first", "openmake")])
}

fn listed(models: &[(&str, &str)]) -> (u16, &'static str, String) {
    let data: Vec<Value> = models
        .iter()
        .map(|(id, by)| json!({"id": id, "object": "model", "owned_by": by}))
        .collect();
    let v = json!({"object": "list", "data": data});
    (200, "application/json", v.to_string())
}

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

#[test]
fn refusals_before_any_request() {
    assert_eq!(
        Pc::new().run(&["agent"]),
        failed(
            "",
            "사용법: openmake-code agent \"질문\" [--dir .] [--model <id>] [--auto-edit] [--max-steps <n>]\n"
        )
    );
    assert_eq!(
        Pc::new().run(&["agent", "가"]),
        failed("", "먼저 `openmake-code login` 을 실행하세요.\n")
    );
    let r = Pc::logged_in("http://example.invalid").run(&["agent", "가"]);
    assert_eq!(r.code, Some(1));
    assert!(
        r.err.contains("평문 http") && !r.err.contains(KEY),
        "{}",
        r.err
    );
}

/// 도구 호출 하나인 턴.
fn asks(name: &str, args: Value) -> (u16, &'static str, String) {
    let call = json!({"tool_calls": [{"id": "c", "type": "function",
        "function": {"name": name, "arguments": args.to_string()}}]});
    sse(&[(call, None), (json!({}), Some("tool_calls"))])
}

fn says(text: &str) -> (u16, &'static str, String) {
    sse(&[(json!({"content": text}), None), (json!({}), Some("stop"))])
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
        r.err.contains("같은 read 호출이 잇달아 3번 실패해"),
        "{}",
        r.err
    );

    let (url, server) = serve(vec![bad(), bad()]);
    let r = Pc::logged_in(&url).run(&["agent", "가", "--model", "m", "--max-steps", "2"]);
    server.join().unwrap();
    assert_eq!(r.code, Some(1));
    assert!(r.err.contains("--max-steps"), "{}", r.err);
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
    t.until("+ 값 8\\x1b[2K");
    t.answer(files, "n");
    t.until("사용자가 파일 변경을 거절했습니다");
    t.until("+ 값 9");
    t.answer(files, "a");
    // 이 세션 동안 모두 — 새 파일은 묻지 않는다.
    t.until("새로 만들었습니다(1 bytes): b.txt");
    t.until("⚠ 에이전트가 셸 명령을 실행하려 합니다");
    t.until("touch no\\x1b[2K");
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
