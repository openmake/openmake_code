//! 직접 연결(`providers.json`) 배선 — 로그인만 있는 PC 의 출력은 `agent.rs` 가 그대로 본다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::io::ErrorKind;
use std::net::TcpListener;
use std::path::Path;

use serde_json::{Value, json};

use support::agent::{asks, listed, says, serve};
use support::{Pc, Run};

fn write_private(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

fn providers(pc: &Pc, text: &str) {
    write_private(&pc.home.join(".openmake/providers.json"), text);
}

fn run_env(pc: &Pc, args: &[&str], env: &[(&str, &str)]) -> Run {
    let mut c = pc.command(args);
    for (k, v) in env {
        c.env(k, v);
    }
    let o = c.output().unwrap();
    Run {
        out: String::from_utf8(o.stdout).unwrap(),
        err: String::from_utf8(o.stderr).unwrap(),
        code: o.status.code(),
    }
}

fn listing(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries {
            let p = e.unwrap().path();
            out.push(p.strip_prefix(dir).unwrap().display().to_string());
            if p.is_dir() {
                stack.push(p);
            }
        }
    }
    out.sort();
    out
}

// 가짜 서버(`serve`)는 답을 다 줄 때까지 기다린다 — 종료 코드를 먼저 보아야 실패한 실행에서 멈추지 않는다.

/// 아무도 붙으면 안 되는 서버.
fn quiet() -> (TcpListener, String) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    (l, url)
}

fn assert_untouched(l: &TcpListener) {
    let e = l.accept().expect_err("붙으면 안 되는 서버에 붙었다");
    assert_eq!(e.kind(), ErrorKind::WouldBlock);
}

/// Windows 는 허락한 명령을 가두지 못한다 — 틀린 MCP 서버가 있으면 시작하지 않는다(unix 는 `agent_config.rs`).
#[cfg(windows)]
#[test]
fn a_broken_mcp_server_stops_the_start() {
    let (quiet, url) = quiet();
    let pc = Pc::new();
    providers(
        &pc,
        &json!({"default": "l", "providers": {"l": {"base_url": format!("{url}/v1"), "model": "m", "context_tokens": 32768}}}).to_string(),
    );
    write_private(
        &pc.home.join(".openmake/agent.json"),
        r#"{"mcp":{"servers":{"bad":{"type":"local","command":["x"],"env":{"A":"env-s3cret"}}}}}"#,
    );
    let r = pc.run(&["agent", "가"]);
    assert_eq!(r.code, Some(1), "{}", r.err);
    assert!(r.err.contains("bad: 모르는 키 \"env\""), "{}", r.err);
    assert!(!r.err.contains("s3cret"), "{}", r.err);
    assert_untouched(&quiet);
}

#[test]
fn direct_answers_without_a_login() {
    let (url, server) = serve(vec![listed(&[("m", "local")]), says("직접 답")]);
    let pc = Pc::new();
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768}}}}}}"#
        ),
    );
    let r = pc.run(&["agent", "질문", "--model", "m"]);
    assert_eq!(
        (r.code, r.out.as_str()),
        (Some(0), "직접 답\n"),
        "{}",
        r.err
    );
    let seen = server.join().unwrap();
    assert!(r.err.contains("직접 연결 local"), "{}", r.err);
    assert!(seen[0].starts_with("GET /v1/models "), "{seen:?}");
    assert!(
        seen[1].starts_with("POST /v1/chat/completions "),
        "{seen:?}"
    );
}

#[test]
fn direct_talks_only_to_the_compatible_server_and_keeps_queues_unless_off() {
    // 올리기를 껐으면 직접 연결에서도 버린다 — 남겨 두면 다시 켰을 때 끄기 전의 것이 나간다.
    for (rsi, kept) in [
        (
            r#"{"rsi":{"record_evidence":true,"upload_evidence":true,"inject_guidance":true}}"#,
            true,
        ),
        (
            r#"{"rsi":{"record_evidence":true,"upload_evidence":false}}"#,
            false,
        ),
    ] {
        let (openmake, openmake_url) = quiet();
        let (url, server) = serve(vec![listed(&[("m", "local")]), says("직접 답")]);
        let pc = Pc::logged_in(&openmake_url);
        providers(
            &pc,
            &format!(
                r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","api_key_env":"DIRECT_TEST_KEY","model":"m","context_tokens":32768}}}}}}"#
            ),
        );
        write_private(&pc.home.join(".openmake/agent.json"), rsi);
        let evidence = pc.home.join(".openmake/evidence");
        let waiting = evidence.join("send-0123456789ab/waiting.jsonl");
        write_private(&waiting, "{}");
        let before = listing(&evidence);

        let r = run_env(
            &pc,
            &["agent", "질문", "--model", "m"],
            &[("DIRECT_TEST_KEY", "omk_test_SYNTH_direct")],
        );
        assert_eq!(
            (r.code, r.out.as_str()),
            (Some(0), "직접 답\n"),
            "{}",
            r.err
        );
        let seen = server.join().unwrap();
        assert_eq!(
            r.err
                .matches("직접 연결에서는 증거를 기록하거나 올리지 않고")
                .count(),
            1,
            "{}",
            r.err
        );
        assert!(!r.err.contains("SYNTH"), "{}", r.err);
        for asked in &seen {
            let asked = asked.to_lowercase();
            assert!(
                asked.contains("authorization: bearer omk_test_synth_direct"),
                "{asked}"
            );
            assert!(!asked.contains("x-api-key"), "{asked}");
            // OpenMake 가 아닌 서버에는 보내지 않는다.
            assert!(!asked.contains("x-openmake-raw"), "{asked}");
            // 로그인 키는 어떤 꼴로도 나가지 않는다.
            assert!(!asked.contains(&support::KEY.to_lowercase()), "{asked}");
        }
        assert_untouched(&openmake);
        assert_eq!(r.err.contains("대기열은 그대로입니다"), kept, "{}", r.err);
        if kept {
            assert_eq!(listing(&evidence), before);
            assert_eq!(std::fs::read_to_string(&waiting).unwrap(), "{}");
        } else {
            assert_eq!(listing(&evidence), Vec::<String>::new());
        }
    }
}

/// 저장해 둔 직접 연결이 OpenMake 서버면 도구의 차례까지 모델에 가게 부른다.
#[test]
fn a_direct_openmake_server_gets_the_whole_conversation() {
    let read = || asks("read", json!({"path": "a.txt"}));
    let busy = || (503, "application/json", "{}".to_owned());
    let gone = || (404, "application/json", "{}".to_owned());
    let odd = |body: &str| (200, "application/json", body.to_owned());
    let ours = || listed(&[("hasa:x", "hasa"), ("m", "openmake")]);
    for (replies, asked_again, raw) in [
        (vec![ours(), read(), says("끝")], 0, true),
        // 처음에 답하지 못한 서버에는 부르기 전에 다시 묻는다.
        (vec![busy(), ours(), read(), says("끝")], 1, true),
        // 목록이 없는 서버는 OpenMake 가 아니다. 다시 묻지 않는다.
        (vec![gone(), read(), says("끝")], 0, false),
        (vec![listed(&[("m", "vllm")]), read(), says("끝")], 0, false),
        // 목록이 아닌 답과 이름 없는 모델로는 알아볼 수 없다.
        (
            vec![odd(r#"{"object":"list""#), read(), says("끝")],
            0,
            false,
        ),
        (
            vec![
                odd(r#"{"object":"list","data":"openmake"}"#),
                read(),
                says("끝"),
            ],
            0,
            false,
        ),
        (
            vec![
                odd(r#"{"object":"list","data":[{"owned_by":"openmake"},7]}"#),
                read(),
                says("끝"),
            ],
            0,
            false,
        ),
    ] {
        let (url, server) = serve(replies);
        let (login, login_url) = quiet();
        let pc = Pc::logged_in(&login_url);
        std::fs::write(pc.work.join("a.txt"), "값 7").unwrap();
        providers(
            &pc,
            &format!(
                r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/api/v1","model":"m","context_tokens":32768}}}}}}"#
            ),
        );
        let r = pc.run(&["agent", "질문", "--model", "m"]);
        assert_eq!((r.code, r.out.as_str()), (Some(0), "끝\n"), "{}", r.err);
        let seen = server.join().unwrap();
        // 원본 호출 모드에서도 로그인 키는 가지 않는다.
        for asked in &seen {
            let asked = asked.to_lowercase();
            assert!(!asked.contains("x-api-key"), "{asked}");
            assert!(!asked.contains(&support::KEY.to_lowercase()), "{asked}");
        }
        assert_untouched(&login);
        let (lists, calls) = seen.split_at(1 + asked_again);
        assert!(lists.iter().all(|a| a.starts_with("GET /api/v1/models ")));
        assert_eq!(calls.len(), 2);
        for call in calls {
            assert!(call.starts_with("POST /api/v1/chat/completions "), "{call}");
            let head = call.split_once("\r\n\r\n").unwrap().0.to_lowercase();
            assert_eq!(head.contains("x-openmake-raw: 1"), raw, "{head}");
        }
        let body = calls[1].split_once("\r\n\r\n").unwrap().1;
        let body: Value = serde_json::from_str(body).unwrap();
        let m = body["messages"].as_array().unwrap();
        let roles: Vec<&str> = m.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "tool"]);
        assert_eq!(m[2]["tool_calls"][0]["id"], m[3]["tool_call_id"]);
        assert_eq!(m[3]["content"], "값 7");
    }
}

#[test]
fn provider_openmake_uses_the_login() {
    let (openmake_url, openmake) = serve(vec![says("로그인 답")]);
    let (direct, url) = quiet();
    let pc = Pc::logged_in(&openmake_url);
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m"}}}}}}"#
        ),
    );
    let r = pc.run(&["agent", "질문", "--model", "m", "--provider", "openmake"]);
    assert_eq!(
        (r.code, r.out.as_str()),
        (Some(0), "로그인 답\n"),
        "{}",
        r.err
    );
    let seen = openmake.join().unwrap();
    assert!(!r.err.contains("직접 연결"), "{}", r.err);
    assert!(
        seen[0].starts_with("POST /api/v1/chat/completions "),
        "{seen:?}"
    );
    assert_untouched(&direct);
}

/// 모델 서버가 꺼져 있으면 어디로 붙으려 했는지와 볼 곳을 알린다.
#[test]
fn a_model_server_that_is_off_is_told_with_its_address() {
    let pc = Pc::new();
    providers(
        &pc,
        r#"{"default":"local","providers":{"local":{"base_url":"http://127.0.0.1:1/v1"}}}"#,
    );
    let r = pc.run(&["agent", "질문"]);
    assert_eq!(r.code, Some(1));
    assert!(
        r.err
            .contains("모델 서버가 켜져 있는지 확인하세요: http://127.0.0.1:1/v1"),
        "{}",
        r.err
    );
}

#[test]
fn unknown_and_broken_providers_are_told() {
    let pc = Pc::new();
    providers(
        &pc,
        r#"{"providers":{"local":{"base_url":"http://127.0.0.1:1/v1"}}}"#,
    );
    let r = pc.run(&["agent", "질문", "--provider", "nope"]);
    assert_eq!(r.code, Some(1));
    assert!(r.err.contains("없는 제공자입니다: nope"), "{}", r.err);
    assert!(r.err.contains("local"), "{}", r.err);

    providers(&pc, r#"{"providers":{"local":{"api_key":"SECRET"}}}"#);
    let r = pc.run(&["agent", "질문"]);
    assert_eq!(r.code, Some(1));
    assert!(
        r.err.contains("providers.json 을 읽지 못했습니다"),
        "{}",
        r.err
    );
    assert!(!r.err.contains("SECRET"), "{}", r.err);
}

/// 옛 판이 옆에 남긴 깨진 설정은 처음 만났을 때 `broken/` 으로 옮기고 한 번만 알린다. 키는 찍지 않는다.
#[test]
fn a_broken_file_left_by_an_older_version_is_moved_once() {
    let pc = Pc::new();
    let old = pc.home.join(".openmake/providers.json.broken-1");
    write_private(&old, r#"{"api_key":"SECRET-left""#);
    let r = pc.run(&["agent", "sessions"]);
    assert_eq!(r.code, Some(0), "{}", r.err);
    assert!(
        r.err.contains("~/.openmake/broken 폴더로 옮겼습니다"),
        "{}",
        r.err
    );
    assert!(!format!("{}{}", r.out, r.err).contains("SECRET"));
    assert!(!old.exists());
    let new = pc.home.join(".openmake/broken/providers.json.broken-1");
    assert!(
        std::fs::read_to_string(new)
            .unwrap()
            .contains("SECRET-left")
    );
    let r = pc.run(&["agent", "sessions"]);
    assert_eq!((r.code, r.err.as_str()), (Some(0), ""));
}

/// 옮기지 못하면 까닭을 말하고 그대로 둔다 — 하던 일은 한다.
#[test]
fn a_broken_file_that_cannot_be_moved_is_told() {
    let pc = Pc::new();
    let old = pc.home.join(".openmake/providers.json.broken-1");
    write_private(&old, r#"{"api_key":"SECRET-left""#);
    write_private(&pc.home.join(".openmake/broken"), "x");
    let r = pc.run(&["agent", "sessions"]);
    assert_eq!(r.code, Some(0), "{}", r.err);
    assert!(
        r.err.contains("옮기지 못했습니다") && r.err.contains("폴더가 아닙니다"),
        "{}",
        r.err
    );
    assert!(!format!("{}{}", r.out, r.err).contains("SECRET"));
    assert!(old.exists());
}

#[test]
fn a_missing_env_key_names_only_the_variable() {
    let pc = Pc::new();
    providers(
        &pc,
        r#"{"default":"local","providers":{"local":{"base_url":"http://127.0.0.1:1/v1","api_key_env":"DIRECT_MISSING_XYZ_123"}}}"#,
    );
    let mut c = pc.command(&["agent", "질문"]);
    c.env_remove("DIRECT_MISSING_XYZ_123");
    let o = c.output().unwrap();
    let err = String::from_utf8(o.stderr).unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert!(err.contains("DIRECT_MISSING_XYZ_123"), "{err}");
}

/// `api_key` 에 적은 `{env:…}` 는 키로 보내지 않고, 이름을 적을 자리를 알린다.
#[test]
fn an_env_reference_is_not_sent_as_the_key() {
    let (url, server) = serve(vec![says("답")]);
    let pc = Pc::new();
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768,"api_key":"{{env:HOME}}"}}}}}}"#
        ),
    );
    let r = pc.run(&["agent", "질문"]);
    assert_eq!(r.code, Some(1), "{}", r.out);
    assert!(r.err.contains("api_key_env"), "{}", r.err);
    assert!(!server.is_finished(), "모델 서버를 불렀다");
}

#[test]
fn a_server_without_models_still_runs_when_the_model_is_set() {
    let (url, server) = serve(vec![
        (
            404,
            "application/json",
            r#"{"error":{"message":"no"}}"#.to_owned(),
        ),
        says("답"),
    ]);
    let pc = Pc::new();
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768}}}}}}"#
        ),
    );
    let r = pc.run(&["agent", "질문"]);
    assert_eq!((r.code, r.out.as_str()), (Some(0), "답\n"), "{}", r.err);
    let seen = server.join().unwrap();
    assert_eq!(seen.len(), 2, "{seen:?}");
}

/// 주소 끝의 `/v1` 을 빠뜨리면 그것부터 의심하게 한다.
#[test]
fn an_address_without_v1_is_told() {
    for (tail, told) in [("", true), ("/v1", false)] {
        let lost = || (404, "text/plain", "404 page not found".to_owned());
        let (url, server) = serve(vec![lost(), lost()]);
        let pc = Pc::new();
        providers(
            &pc,
            &format!(
                r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}{tail}","model":"m","context_tokens":32768}}}}}}"#
            ),
        );
        let r = pc.run(&["agent", "질문"]);
        assert_eq!(r.code, Some(1), "{}", r.err);
        assert_eq!(r.err.contains("보통 /v1 로 끝납니다"), told, "{}", r.err);
        server.join().unwrap();
    }
}

#[test]
fn a_single_listed_model_is_chosen_without_an_external_notice() {
    let (url, server) = serve(vec![listed(&[("qwen3:30b", "library")]), says("답")]);
    let pc = Pc::new();
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","context_tokens":32768}}}}}}"#
        ),
    );
    let r = pc.run(&["agent", "질문"]);
    assert_eq!((r.code, r.out.as_str()), (Some(0), "답\n"), "{}", r.err);
    server.join().unwrap();
    assert!(r.err.contains("모델: qwen3:30b"), "{}", r.err);
    assert!(!r.err.contains("외부"), "{}", r.err);
}

#[test]
fn several_models_without_a_choice_are_an_error() {
    let (url, server) = serve(vec![listed(&[("a", "x"), ("b", "x")])]);
    let pc = Pc::new();
    providers(
        &pc,
        &format!(r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1"}}}}}}"#),
    );
    let r = pc.run(&["agent", "질문"]);
    assert_eq!(r.code, Some(1));
    server.join().unwrap();
    assert!(
        r.err
            .contains("모델이 여럿입니다: a, b — providers.json 의 model 이나 --model 로 정하세요"),
        "{}",
        r.err
    );
}

#[test]
fn the_context_size_comes_from_api_ps() {
    let (url, server) = serve(vec![
        listed(&[("m", "local")]),
        (
            200,
            "application/json",
            r#"{"models":[{"name":"m","context_length":8192}]}"#.to_owned(),
        ),
        says("답"),
    ]);
    let pc = Pc::new();
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m"}}}}}}"#
        ),
    );
    let r = pc.run(&["agent", "질문"]);
    assert_eq!((r.code, r.out.as_str()), (Some(0), "답\n"), "{}", r.err);
    let seen = server.join().unwrap();
    assert!(seen[1].starts_with("GET /api/ps "), "{seen:?}");
    assert!(r.err.contains("컨텍스트가 작습니다(8192)"), "{}", r.err);
    assert!(!r.err.contains("알아내지 못해"), "{}", r.err);
}

#[test]
fn a_direct_401_points_at_providers_json() {
    let (url, server) = serve(vec![
        (
            401,
            "application/json",
            r#"{"error":{"message":"no"}}"#.to_owned(),
        ),
        (
            401,
            "application/json",
            r#"{"error":{"message":"no"}}"#.to_owned(),
        ),
    ]);
    let pc = Pc::new();
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768}}}}}}"#
        ),
    );
    let r = pc.run(&["agent", "질문"]);
    assert_eq!(r.code, Some(1));
    server.join().unwrap();
    assert!(
        r.err
            .contains("키가 받아들여지지 않았습니다 — providers.json 의 local 을 확인하세요"),
        "{}",
        r.err
    );
    assert!(!r.err.contains("login"), "{}", r.err);
    let hint = "이 연결에는 키가 적혀 있지 않습니다. 앱에서 만든 연결이면 키는 앱에만 있습니다 — openmake-code agent setup 으로 넣으세요";
    assert_eq!(r.err.matches(hint).count(), 1, "{}", r.err);
}

/// 파일의 키를 거절당하면, 앱에 넣은 새 키는 앱에만 있다고 말한다. 키의 값은 말하지 않는다.
#[test]
fn a_refused_key_in_the_file_is_told_apart_from_the_one_in_the_app() {
    let refused = |status| {
        (
            status,
            "application/json",
            r#"{"error":{"message":"no"}}"#.to_owned(),
        )
    };
    let (url, server) = serve(vec![refused(403), refused(403)]);
    let pc = Pc::new();
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","api_key":"sk-synthetic-9","model":"m","context_tokens":32768}}}}}}"#
        ),
    );
    let r = pc.run(&["agent", "질문"]);
    assert_eq!(r.code, Some(1));
    server.join().unwrap();
    let told = "키가 받아들여지지 않았습니다 — providers.json 의 local 을 확인하세요";
    assert!(r.err.contains(told), "{}", r.err);
    let hint = "앱에 새 키를 넣었다면 그 키는 앱에만 있습니다";
    assert_eq!(r.err.matches(hint).count(), 1, "{}", r.err);
    assert!(!r.err.contains("sk-synthetic-9"), "{}", r.err);
}

#[test]
fn a_remote_address_is_told_once() {
    // `.invalid` 는 풀리지 않는 이름이다(RFC 6761) — 어디에도 붙지 않는다.
    let pc = Pc::new();
    providers(
        &pc,
        r#"{"default":"far","providers":{"far":{"base_url":"https://model.invalid/v1","model":"m","context_tokens":32768}}}"#,
    );
    let r = pc.run(&["agent", "질문"]);
    assert_eq!(r.code, Some(1), "{}", r.err);
    let told = "주의: 읽은 파일 내용이 https://model.invalid/v1 로 나갑니다.";
    assert_eq!(r.err.matches(told).count(), 1, "{}", r.err);
}

/// 키를 보지 않는 서버에 적는 짧은 값(`none`)은 흔한 글이다 — 모델이 보는 글도, 다시 쓴 파일도 그대로여야 한다.
#[test]
fn a_short_key_does_not_spoil_what_is_read_and_written() {
    const CSS: &str = ".box { display: none; }\n";
    let (url, server) = serve(vec![
        listed(&[("m", "local")]),
        asks("read", json!({"path": "a.css"})),
        asks("write", json!({"path": "a.css", "content": CSS})),
        says("끝"),
    ]);
    let pc = Pc::new();
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","api_key":"none","model":"m","context_tokens":32768}}}}}}"#
        ),
    );
    let work = pc.home.join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("a.css"), CSS).unwrap();
    let r = pc.run(&[
        "agent",
        "질문",
        "--auto-edit",
        "--dir",
        work.to_str().unwrap(),
    ]);
    assert_eq!(r.code, Some(0), "{}", r.err);
    for asked in &server.join().unwrap()[1..] {
        assert!(!asked.contains("[REDACTED]"), "{asked}");
    }
    assert_eq!(std::fs::read_to_string(work.join("a.css")).unwrap(), CSS);
}

/// 고르지 않은 제공자의 키와 로그인 키도 모델로 가지 않는다 — 환경 변수의 값에 줄바꿈이 붙어 있어도 같다.
#[test]
fn keys_of_other_connections_are_hidden_from_the_model() {
    const STORED: &str = "omk_test_SYNTH_stored";
    const FROM_ENV: &str = "omk_test_SYNTH_from_env";
    let (openmake, openmake_url) = quiet();
    let (url, server) = serve(vec![
        listed(&[("m", "local")]),
        asks("read", json!({"path": "keys.txt"})),
        says("끝"),
    ]);
    let pc = Pc::logged_in(&openmake_url);
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{
                "local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768}},
                "stored":{{"base_url":"https://a.example/v1","api_key":"{STORED}"}},
                "env":{{"base_url":"https://b.example/v1","api_key_env":"DIRECT_TEST_OTHER"}}}}}}"#
        ),
    );
    let work = pc.home.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let keys = format!("1 {STORED}\n2 {FROM_ENV}\n3 {}\n", support::KEY);
    std::fs::write(work.join("keys.txt"), keys).unwrap();
    let r = run_env(
        &pc,
        &["agent", "질문", "--dir", work.to_str().unwrap()],
        &[("DIRECT_TEST_OTHER", &format!("{FROM_ENV}\n"))],
    );
    assert_eq!(r.code, Some(0), "{}", r.err);
    let last = server.join().unwrap().pop().unwrap();
    assert_eq!(last.matches("[REDACTED]").count(), 3, "{last}");
    assert!(!last.contains("SYNTH"), "{last}");
    assert_untouched(&openmake);
}

/// 변수 이름 자리에 붙여 넣은 키는 화면에 나오지 않는다.
#[test]
fn a_key_in_the_place_of_a_variable_name_is_not_shown() {
    for key in [
        "gsk_madeupmadeupmadeup",
        "hf_MadeUpMadeUpMadeUp",
        "abcdef0123456789abcdef",
    ] {
        let pc = Pc::new();
        providers(
            &pc,
            &format!(
                r#"{{"default":"local","providers":{{"local":{{"base_url":"http://127.0.0.1:1/v1","model":"m","api_key_env":"{key}"}}}}}}"#
            ),
        );
        let r = pc.run(&["agent", "질문"]);
        assert_eq!(r.code, Some(1));
        assert!(
            r.err.contains("환경 변수의 이름을 적는 자리입니다"),
            "{}",
            r.err
        );
        assert!(!format!("{}{}", r.out, r.err).contains(key), "{}", r.err);
    }
}

/// 저장된 세션 — `link` 줄이 없는 옛 꼴.
#[cfg(unix)]
fn old_session(pc: &Pc) -> std::path::PathBuf {
    const ID: &str = "11111111-2222-4333-8444-555555555555";
    let device = pc.device();
    let hash = device.rsplit('-').next().unwrap();
    let file = pc
        .home
        .join(".openmake/sessions")
        .join(hash)
        .join(format!("{ID}.jsonl"));
    let lines = [
        serde_json::json!({"type": "session", "version": 1, "id": ID, "folder": pc.work_str(), "created": "2026-12-24T01:02:03Z"}),
        serde_json::json!({"type": "user", "n": 0, "text": "앞 질문"}),
        serde_json::json!({"type": "assistant", "n": 1, "text": "앞 답", "tool_calls": []}),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    write_private(&file, &text);
    file
}

#[cfg(unix)]
#[test]
fn a_session_goes_to_another_server_only_when_told_to() {
    let moved = "이 세션은 ";
    let both = |default: &str, a: &str, b: &str| {
        let one = |url: &str| serde_json::json!({"base_url": format!("{url}/v1"), "model": "m", "context_tokens": 32768});
        serde_json::json!({"default": default, "providers": {"a": one(a), "b": one(b)}}).to_string()
    };
    let (nobody, silent) = quiet();
    let (first, server) = serve(vec![
        listed(&[("m", "local")]),
        says("하나"),
        listed(&[("m", "local")]),
        says("둘"),
    ]);
    let pc = Pc::new();
    providers(&pc, &both("a", &first, &silent));
    let file = old_session(&pc);
    // 붙은 곳을 적지 않던 옛 세션과 그 기록이 깨진 세션은 말없이 직접 연결로 가지 않는다.
    let old = std::fs::read_to_string(&file).unwrap();
    for bad in [
        "",
        r#"{"type":"link","provider":"a"}"#,
        r#"{"type":"link","provider":"a","dest":7}"#,
        r#"{"type":"link","provider":"a","de"#,
        r#"{"type":"link9","provider":"a","dest":"b"}"#,
    ] {
        let text = format!("{old}{bad}\n");
        std::fs::write(&file, &text).unwrap();
        let r = pc.run(&["agent", "--continue", "뒤 질문"]);
        assert_eq!(r.code, Some(1), "{bad} {}", r.err);
        assert!(
            r.err.contains(moved) && r.err.contains(&first),
            "{bad} {}",
            r.err
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "{bad}");
    }
    std::fs::write(&file, &old).unwrap();
    // 골라 주면 잇고, 그 뒤로 같은 곳이면 조용하다.
    for (more, want) in [(&["--provider", "a"][..], "하나\n"), (&[], "둘\n")] {
        let r = pc.run(&[&["agent", "--continue", "뒤 질문"], more].concat());
        assert_eq!((r.code, r.out.as_str()), (Some(0), want), "{}", r.err);
        assert_eq!(r.err.contains(moved), !more.is_empty(), "{}", r.err);
    }
    server.join().unwrap();
    let kept = std::fs::read_to_string(&file).unwrap();
    assert_eq!(kept.matches(r#""type":"link""#).count(), 1, "{kept}");

    // 기본 제공자가 바뀌었다 — 어디로 나가는지 알리고 그만둔다.
    providers(&pc, &both("b", &first, &silent));
    let r = pc.run(&["agent", "--continue", "뒤 질문"]);
    assert_eq!(r.code, Some(1), "{}", r.err);
    assert!(
        r.err.contains(moved) && r.err.contains(&first) && r.err.contains(&silent),
        "{}",
        r.err
    );
    assert!(r.err.contains("--provider 를 주세요"), "{}", r.err);
    assert_untouched(&nobody);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), kept);

    // 골라 주면 알리고 잇는다.
    let (second, server) = serve(vec![listed(&[("m", "local")]), says("셋")]);
    providers(&pc, &both("a", &first, &second));
    let r = pc.run(&["agent", "--continue", "뒤 질문", "--provider", "b"]);
    assert_eq!((r.code, r.out.as_str()), (Some(0), "셋\n"), "{}", r.err);
    assert!(r.err.contains(moved), "{}", r.err);
    assert!(server.join().unwrap().pop().unwrap().contains("앞 답"));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains(&format!("{second}/v1")), "{text}");
}

/// 직접 연결로 나눈 대화는 로그인 연결로도 말없이 옮기지 않는다.
#[cfg(unix)]
#[test]
fn a_direct_session_does_not_go_to_openmake_unasked() {
    let moved = "이 세션은 ";
    let (local, server) = serve(vec![listed(&[("m", "local")]), says("하나")]);
    let (nobody, openmake) = quiet();
    let pc = Pc::logged_in(&openmake);
    providers(
        &pc,
        &serde_json::json!({"default": "local", "providers": {
            "local": {"base_url": format!("{local}/v1"), "model": "m", "context_tokens": 32768}}})
        .to_string(),
    );
    let file = old_session(&pc);
    let r = pc.run(&["agent", "--continue", "뒤 질문", "--provider", "local"]);
    assert_eq!(r.code, Some(0), "{}", r.err);
    server.join().unwrap();
    let kept = std::fs::read_to_string(&file).unwrap();

    // 제공자 파일이 없어져 로그인 연결로 바뀌었다.
    let stored = pc.home.join(".openmake/providers.json");
    let aside = pc.home.join("providers.json");
    std::fs::rename(&stored, &aside).unwrap();
    let r = pc.run(&["agent", "--continue", "뒤 질문", "--model", "m"]);
    assert_eq!(r.code, Some(1), "{}", r.err);
    assert!(r.err.contains(moved), "{}", r.err);
    std::fs::rename(&aside, &stored).unwrap();

    // 사람이 있으면 `--provider` 로 골라도 묻는다.
    let args = [
        "agent",
        "--continue",
        "뒤 질문",
        "--model",
        "m",
        "--provider",
        "openmake",
    ];
    #[cfg(target_os = "macos")]
    {
        let mut t = pc.terminal(&args);
        t.shown(moved);
        t.answer("[y/N]: ", "n");
        let r = t.end();
        assert_eq!(r.code, Some(1), "{}", r.out);
    }
    assert_untouched(&nobody);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), kept);

    // 터미널이 아니면 골라 준 것으로 보고, 알리고 잇는다.
    let (answering, server) = serve(vec![says("둘")]);
    let file = pc.home.join(".openmake/config.json");
    let login = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, login.replace(&openmake, &answering)).unwrap();
    let r = pc.run(&args);
    assert_eq!((r.code, r.out.as_str()), (Some(0), "둘\n"), "{}", r.err);
    assert!(r.err.contains(moved), "{}", r.err);
    server.join().unwrap();
}

#[test]
fn setup_without_a_terminal_shows_an_example_and_leaves_no_file() {
    let pc = Pc::new();
    let before = listing(&pc.home);
    let r = pc.run(&["agent", "setup"]);
    assert_eq!((r.code, r.out.as_str()), (Some(1), ""), "{}", r.err);
    assert!(r.err.contains("\"base_url\""), "{}", r.err);
    let after = listing(&pc.home);
    assert!(
        !after
            .iter()
            .any(|f| f.contains("device-id") || f.contains("providers")),
        "{before:?} {after:?}"
    );
    let r = pc.run(&["agent", "setup", "local"]);
    assert_ne!(r.code, Some(0), "{}", r.err);
}

#[test]
fn without_any_link_and_a_terminal_the_agent_says_how_to_start() {
    let pc = Pc::new();
    for args in [&["agent"][..], &["agent", "질문"]] {
        let r = pc.run(args);
        assert_eq!((r.code, r.out.as_str()), (Some(1), ""), "{}", r.err);
        assert!(r.err.contains("agent setup"), "{}", r.err);
    }
    assert!(!pc.home.join(".openmake/providers.json").exists());
}

/// 빈 홈에서 `agent` → 설정 → 저장 → 바로 대화.
#[cfg(target_os = "macos")]
#[test]
fn the_first_run_sets_up_and_goes_on_to_talk() {
    // 목록은 설정이 시험하며 한 번, 시작하며 한 번 읽는다.
    let list = || listed(&[("m1", "local")]);
    let (url, server) = serve(vec![list(), list(), says("반갑습니다")]);
    let pc = Pc::new();
    let mut t = pc.terminal(&["agent", "--no-tui", "--context-tokens", "32768"]);
    t.until("OpenMake 로그인");
    t.answer("> ", "2");
    t.answer("> ", &format!("{url}/v1"));
    // 줄 단위 화면은 키 값을 받지 않는다 — 둘째가 "키 없음"이다.
    t.until("키 없음");
    t.answer("> ", "2");
    t.until("m1");
    t.answer("> ", "1");
    t.answer("> ", "local");
    t.until("local 을 저장했습니다");
    t.answer("> ", "/provider");
    t.until("바꾸려면 끝내고");
    t.answer("> ", "안녕");
    t.until("반갑습니다");
    t.answer("> ", "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{}", r.out);
    assert!(!r.out.contains("agent 로 시작하세요"), "{}", r.out);
    assert!(
        r.out.contains(&format!("직접 연결 local — {url}/v1")),
        "{}",
        r.out
    );
    let seen = server.join().unwrap();
    assert!(seen[2].contains("안녕"), "{seen:?}");
    let saved = std::fs::read_to_string(pc.home.join(".openmake/providers.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(saved["default"], "local");
}

/// 켜서 쓰는 도구 — 직접 연결은 적지 않으면 켜져 있고, OpenMake 연결은 적어야 켜진다.
#[test]
fn extra_tools_follow_the_link_and_the_settings() {
    let has = |body: &str| body.contains("\"name\":\"todo\"");
    for (settings, on) in [
        (None, true),
        (Some(r#"{"tools":{"todo":false}}"#), false),
        (Some(r#"{"tools":{"skill":false}}"#), true),
    ] {
        let (url, server) = serve(vec![listed(&[("m", "local")]), says("답")]);
        let pc = Pc::new();
        providers(
            &pc,
            &format!(
                r#"{{"default":"l","providers":{{"l":{{"base_url":"{url}/v1","context_tokens":32768}}}}}}"#
            ),
        );
        if let Some(s) = settings {
            write_private(&pc.home.join(".openmake/agent.json"), s);
        }
        let r = pc.run(&["agent", "질문", "--model", "m"]);
        assert_eq!(r.code, Some(0), "{}", r.err);
        assert_eq!(has(&server.join().unwrap()[1]), on, "{settings:?}");
    }
    // OpenMake 연결 — 적지 않으면 추가 도구의 정의도, 쓰는 법도 나가지 않는다(서버의 평가가 보는 요청이 그대로다).
    for settings in [None, Some(r#"{"tools":{"todo":true}}"#)] {
        let (url, server) = serve(vec![says("답")]);
        let pc = Pc::logged_in(&url);
        if let Some(s) = settings {
            write_private(&pc.home.join(".openmake/agent.json"), s);
        }
        let r = pc.run(&["agent", "질문", "--model", "m"]);
        assert_eq!(r.code, Some(0), "{}", r.err);
        let body = &server.join().unwrap()[0];
        assert_eq!(has(body), settings.is_some(), "{body}");
        assert_eq!(body.contains("todo tool"), settings.is_some(), "{body}");
        for name in ["skill", "server"] {
            assert!(!body.contains(&format!("\"name\":\"{name}\"")), "{body}");
        }
    }

    let pc = Pc::logged_in("http://127.0.0.1:1");
    write_private(
        &pc.home.join(".openmake/agent.json"),
        r#"{"tools":{"todos":true}}"#,
    );
    let r = pc.run(&["agent", "질문"]);
    assert_eq!(r.code, Some(1));
    assert!(r.err.contains("todos"), "{}", r.err);
}

#[cfg(target_os = "macos")]
fn local(pc: &Pc, url: &str) {
    providers(
        pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768}}}}}}"#
        ),
    );
}

/// 한 질문의 두 변경 사이에 다른 손이 고친 파일은 되돌리지 않는다 — 고친 파일도, 새로 만들어 통째로 지울 파일도. 그 글이 있는 자리를
/// 알린다. 하나도 못 되돌린 질문은 한 번 더 치면 지나간다.
#[cfg(target_os = "macos")]
#[test]
fn undo_keeps_what_someone_else_wrote_in_the_middle_of_a_question() {
    let write =
        |path: &str, content: &str| asks("write", json!({"path": path, "content": content}));
    let shell = "printf '사람 a\\n' >> a.txt; printf '사람 new\\n' >> new.txt";
    let (url, server) = serve(vec![
        listed(&[("m", "local")]),
        write("first.txt", "하나\n"),
        says("첫 답"),
        asks("read", json!({"path": "a.txt"})),
        write("a.txt", "둘\n"),
        write("new.txt", "새 것\n"),
        asks("exec", json!({"command": shell})),
        write("a.txt", "둘\n사람 a\n셋\n"),
        write("new.txt", "새 것\n사람 new\n더\n"),
        says("둘째 답"),
    ]);
    let pc = Pc::new();
    local(&pc, &url);
    let at = |name: &str| Path::new(&pc.work_str()).join(name);
    let read = |name: &str| std::fs::read_to_string(at(name)).unwrap();
    std::fs::write(at("a.txt"), "하나\n").unwrap();
    let mut t = pc.terminal(&["agent", "--no-tui", "--auto-edit"]);
    t.answer("> ", "첫 질문");
    t.until("첫 답");
    t.answer("> ", "둘째 질문");
    t.answer("n=거부: ", "y");
    t.until("둘째 답");
    t.answer("> ", "/undo");
    t.until("a.txt — 사이에 다른 변경이 있어 건드리지 않았습니다");
    t.until("사이에 바뀐 내용: ");
    t.until("new.txt — 사이에 다른 변경이 있어 건드리지 않았습니다");
    t.until("한 번 더 치세요");
    assert_eq!(read("a.txt"), "둘\n사람 a\n셋\n");
    assert_eq!(read("new.txt"), "새 것\n사람 new\n더\n");
    assert!(at("first.txt").exists());
    t.answer("> ", "/undo");
    t.until("first.txt — 새로 만든 파일이라 지웠습니다");
    assert!(!at("first.txt").exists());
    t.answer("> ", "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{}", r.out);
    server.join().unwrap();
    // 알려 준 자리에 그 글이 있다.
    let blobs = listing(&pc.home.join(".openmake/sessions"));
    assert!(blobs.iter().any(|p| {
        p.contains("/blobs/")
            && std::fs::read_to_string(pc.home.join(".openmake/sessions").join(p)).unwrap()
                == "둘\n사람 a\n"
    }));
}

/// 글이 아닌 파일만 지운 질문 뒤의 `/undo` 는 그 앞 질문을 되돌리지 않는다. 지운 `0600` 파일은 `0600` 으로 돌아온다.
#[cfg(target_os = "macos")]
#[test]
fn undo_stops_at_what_it_cannot_bring_back_and_keeps_files_private() {
    use std::os::unix::fs::PermissionsExt;
    let (url, server) = serve(vec![
        listed(&[("m", "local")]),
        asks("delete", json!({"path": "mine.txt"})),
        says("첫 답"),
        asks("delete", json!({"path": "img.png"})),
        says("둘째 답"),
    ]);
    let pc = Pc::new();
    local(&pc, &url);
    let at = |name: &str| Path::new(&pc.work_str()).join(name);
    write_private(&at("mine.txt"), "나만\n");
    std::fs::write(at("img.png"), b"\x89PNG\0\xff").unwrap();
    let mut t = pc.terminal(&["agent", "--no-tui", "--auto-edit"]);
    t.answer("> ", "첫 질문");
    t.until("첫 답");
    t.answer("> ", "둘째 질문");
    t.until("/undo 로 되돌릴 수 없습니다: img.png");
    t.answer("> ", "/undo");
    t.until("img.png — 되돌릴 자료가 없어 건드리지 않았습니다");
    t.until("한 번 더 치세요");
    assert!(!at("mine.txt").exists());
    t.answer("> ", "/undo");
    t.until("되돌렸습니다: mine.txt");
    t.answer("> ", "/exit");
    assert_eq!(t.end().code, Some(0));
    server.join().unwrap();
    let mode = std::fs::metadata(at("mine.txt"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// 할 일의 글에 든 키는 세션 파일에도 남지 않는다. 길어서 잘리는 자리에 걸친 키도 같다.
#[cfg(target_os = "macos")]
#[test]
fn a_key_in_a_todo_is_not_kept() {
    const STORED: &str = "todo-test-SYNTH-0123456789";
    let long = format!("{}{STORED}", "가".repeat(190));
    let items = format!("[~] 키 {STORED} 를 쓴다\n[ ] {long}");
    let (url, server) = serve(vec![
        listed(&[("m", "local")]),
        asks("todo", json!({"items": items})),
        says("끝"),
        listed(&[("m", "local")]),
        says("마지막 답"),
    ]);
    let pc = Pc::new();
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768,"api_key":"{STORED}"}}}}}}"#
        ),
    );
    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.answer("> ", "질문");
    t.until("끝");
    t.answer("> ", "/exit");
    assert_eq!(t.end().code, Some(0));
    let sessions = pc.home.join(".openmake/sessions");
    let kept: Vec<String> = listing(&sessions)
        .into_iter()
        .filter(|p| p.ends_with(".jsonl"))
        .map(|p| std::fs::read_to_string(sessions.join(p)).unwrap())
        .collect();
    assert_eq!(kept.len(), 1);
    let todo = kept[0].lines().find(|l| l.contains(r#""type":"todo""#));
    let todo = todo.expect("할 일이 남지 않았다");
    assert!(
        todo.contains("[REDACTED]") && !todo.contains("todo-test"),
        "{todo}"
    );
    // 잘린 글이 든 목록도 다시 열린다.
    let mut t = pc.terminal(&["agent", "--no-tui", "--continue"]);
    t.answer("> ", "/todo");
    t.until("[REDACTED]");
    t.answer("> ", "이어서");
    t.until("마지막 답");
    t.answer("> ", "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0));
    assert!(
        !r.out.contains("깨진") && !r.out.contains("todo-test"),
        "{}",
        r.out
    );
    server.join().unwrap();
}

/// 한 질문에서 바뀐 파일을 되돌리고 다시 한다. 다음 질문에는 그 사실이 실린다. `/clear` 뒤에는 되돌릴 것이 없다.
#[cfg(target_os = "macos")]
#[test]
fn a_question_is_undone_and_redone_as_a_whole() {
    let (url, server) = serve(vec![
        listed(&[("m", "local")]),
        asks("read", serde_json::json!({"path": "a.txt"})),
        asks(
            "write",
            serde_json::json!({"path": "a.txt", "content": "둘\n"}),
        ),
        asks(
            "write",
            serde_json::json!({"path": "new.txt", "content": "새 것\n"}),
        ),
        says("고쳤습니다"),
        says("알겠습니다"),
    ]);
    let pc = Pc::new();
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768}}}}}}"#
        ),
    );
    let old = Path::new(&pc.work_str()).join("a.txt");
    let new = Path::new(&pc.work_str()).join("new.txt");
    std::fs::write(&old, "하나\n").unwrap();
    let mut t = pc.terminal(&["agent", "--no-tui", "--auto-edit"]);
    t.answer("> ", "고쳐 줘");
    t.until("고쳤습니다");
    assert_eq!(std::fs::read_to_string(&old).unwrap(), "둘\n");
    t.answer("> ", "/undo");
    t.until("new.txt");
    t.answer("> ", "/provider");
    t.until("바꾸려면 끝내고");
    assert_eq!(std::fs::read_to_string(&old).unwrap(), "하나\n");
    assert!(!new.exists());
    t.answer("> ", "/redo");
    t.until("new.txt");
    t.answer("> ", "/provider");
    t.until("바꾸려면 끝내고");
    assert_eq!(std::fs::read_to_string(&old).unwrap(), "둘\n");
    assert_eq!(std::fs::read_to_string(&new).unwrap(), "새 것\n");
    // 남이 고친 파일은 건드리지 않는다.
    std::fs::write(&old, "사람이 고침\n").unwrap();
    t.answer("> ", "/undo");
    t.until("그 뒤에 바뀌어 건드리지 않았습니다");
    t.answer("> ", "그다음");
    t.until("알겠습니다");
    assert_eq!(std::fs::read_to_string(&old).unwrap(), "사람이 고침\n");
    assert!(!new.exists());
    t.answer("> ", "/clear");
    t.answer("> ", "/redo");
    t.answer("> ", "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{}", r.out);
    assert!(!new.exists(), "새 세션이 옛 세션의 것을 다시 했다");
    let last = server.join().unwrap().pop().unwrap();
    assert!(
        last.contains("[The user undid the file changes of the previous request: new.txt]"),
        "{last}"
    );
}

/// 띄운 서버는 끝낼 때 함께 끝나고, 기록도 남지 않는다.
#[cfg(target_os = "macos")]
#[test]
fn servers_end_with_the_conversation() {
    let command = "echo 'Local: http://127.0.0.1:43210/'; exec sleep 297";
    let (url, server) = serve(vec![
        listed(&[("m", "local")]),
        asks(
            "server",
            serde_json::json!({"action": "start", "name": "web", "command": command}),
        ),
        says("띄웠습니다"),
    ]);
    let pc = Pc::new();
    providers(
        &pc,
        &format!(
            r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768}}}}}}"#
        ),
    );
    let records = || {
        listing(&pc.home.join(".openmake/sessions"))
            .into_iter()
            .filter(|f| f.contains("servers-"))
            .count()
    };
    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.answer("> ", "띄워 줘");
    t.until("계속 도는 서버");
    t.answer("n=거부: ", "y");
    t.until("띄웠습니다");
    assert_eq!(records(), 1);
    t.answer("> ", "/servers");
    t.until("도는 중 pid ");
    t.answer("> ", "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{}", r.out);
    let pid = r.out.split("도는 중 pid ").nth(1).unwrap();
    assert!(
        pid.lines()
            .next()
            .unwrap()
            .contains("  http://127.0.0.1:43210/"),
        "{pid}"
    );
    let pid: String = pid.chars().take_while(char::is_ascii_digit).collect();
    let alive = std::process::Command::new("/bin/kill")
        .args(["-0", &pid])
        .output()
        .unwrap();
    assert!(!alive.status.success(), "{pid}");
    assert_eq!(records(), 0);
    let asked = server.join().unwrap();
    assert!(asked[2].contains("http://127.0.0.1:43210"), "{}", asked[2]);
}

/// 전체 화면을 연 채 터미널 창이 닫혀도 끝난다 — 띄운 서버도 함께.
#[cfg(target_os = "macos")]
#[test]
fn closing_the_window_ends_the_program_and_its_servers() {
    let (url, _server) = serve(vec![
        listed(&[("m", "local")]),
        asks(
            "server",
            serde_json::json!({"action": "start", "name": "web", "command": "echo $$ > server-pid; exec sleep 296"}),
        ),
        says("STARTED"),
    ]);
    let pc = direct_pc(&url);
    let mut t = pc.full_terminal(&["agent"]);
    t.shown("\x1b[c");
    t.keys("\x1b[?62c");
    t.shown("build");
    t.keys("go\r");
    t.shown("y=");
    t.keys("y");
    t.shown("STARTED");
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).unwrap().trim().to_owned();
    let pids = [read(pc.home.join("pid")), read(pc.work.join("server-pid"))];
    let alive = |pid: &String| {
        let mut c = std::process::Command::new("/bin/kill");
        c.args(["-0", pid]).output().unwrap().status.success()
    };
    assert!(pids.iter().all(alive), "{pids:?}");
    // 의사 터미널의 주인을 죽이면 창을 닫은 것과 같다.
    t.kill();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while pids.iter().any(alive) && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let left: Vec<&String> = pids.iter().filter(|p| alive(p)).collect();
    for pid in &left {
        let _ = std::process::Command::new("/bin/kill")
            .args(["-9", pid])
            .status();
    }
    assert!(
        left.is_empty(),
        "남았다: {left:?} (프로그램, 서버 {pids:?})"
    );
}

/// 요약 뒤에 남는 스킬의 이름은 지금 허락한 것만이다 — 거절했거나, 읽은 뒤에 허락이 풀린 것은 들지 않는다.
#[cfg(target_os = "macos")]
#[test]
fn a_summary_names_only_the_received_skills_allowed_now() {
    const KEPT: &str = "Skills read earlier";
    let list = || listed(&[("m", "local")]);
    // (처음 답, 읽은 뒤에 폴더를 바꾸고 다시 물을 때의 답, 이름이 남는가)
    for (first, again, kept) in [
        ("y", None, true),
        ("n", None, false),
        ("y", Some("n"), false),
    ] {
        let case = format!("{first} {again:?}");
        let mut replies = vec![list(), asks("skill", serde_json::json!({"id": "ship"}))];
        replies.extend((0..5).map(|_| says("답했다")));
        replies.extend(again.map(|_| list()));
        replies.extend([says("요약함"), says("끝 답")]);
        let (url, server) = serve(replies);
        let pc = Pc::new();
        let link = serde_json::json!({"base_url": format!("{url}/v1"), "model": "m", "context_tokens": 1 << 20});
        let all = serde_json::json!({"default": "l", "providers": {"l": link}});
        providers(&pc, &all.to_string());
        let skill = |dir: &str, id: &str| {
            let file = format!("{dir}/.agents/skills/{id}/SKILL.md");
            write_private(Path::new(&file), "---\ndescription: d\n---\n본문\n");
        };
        skill(pc.home.to_str().unwrap(), "mine");
        skill(&pc.work_str(), "ship");
        let mut t = pc.terminal(&["agent", "--no-tui"]);
        t.answer("[y/N]: ", first);
        for _ in 0..5 {
            t.answer("\n> ", "질문");
            t.until("답했다");
        }
        if let Some(line) = again {
            t.answer("\n> ", "/exit");
            assert_eq!(t.end().code, Some(0), "{case}");
            skill(&pc.work_str(), "more");
            t = pc.terminal(&["agent", "--no-tui", "--continue"]);
            t.answer("[y/N]: ", line);
        }
        t.answer("\n> ", "/compact");
        t.answer("\n> ", "마지막");
        t.until("끝 답");
        t.answer("\n> ", "/exit");
        assert_eq!(t.end().code, Some(0), "{case}");
        let last = server.join().unwrap().pop().unwrap();
        assert!(last.contains("요약함"), "{case} {last}");
        assert_eq!(last.contains(KEPT), kept, "{case} {last}");
        assert_eq!(last.contains("still needed): ship"), kept, "{case} {last}");
    }
}

/// 다시 연 대화의 모델은 전에 띄운 서버가 끝난 것을 안다. 한 번만 알리고, 띄운 적이 없으면 알리지 않는다.
#[cfg(target_os = "macos")]
#[test]
fn a_reopened_talk_knows_its_servers_are_gone() {
    const GONE: &str = "Servers started earlier are no longer running";
    let list = || listed(&[("m", "local")]);
    let start = serde_json::json!({"action": "start", "name": "web", "command": "exec sleep 295"});
    for up in [true, false] {
        let (url, server) = serve(vec![
            list(),
            asks("server", start.clone()),
            says("첫 답"),
            list(),
            says("둘째 답"),
            list(),
            says("셋째 답"),
        ]);
        let pc = direct_pc(&url);
        let mut t = pc.terminal(&["agent", "--no-tui"]);
        t.answer("> ", "띄워 줘");
        t.answer("n=거부: ", if up { "y" } else { "n" });
        t.until("첫 답");
        t.answer("> ", "/exit");
        assert_eq!(t.end().code, Some(0));
        for q in ["둘째", "셋째"] {
            let r = pc.run(&["agent", "--continue", q]);
            assert_eq!(r.code, Some(0), "{}", r.err);
        }
        let seen = server.join().unwrap();
        let told = |i: usize| seen[i].matches(GONE).count();
        let once = usize::from(up);
        assert_eq!((told(2), told(4), told(6)), (0, once, once), "{up}");
    }
}

/// 끊기거나 오류로 끝난 질문이 바꾼 파일이 있으면 되돌리는 법을 알린다.
#[cfg(target_os = "macos")]
#[test]
fn a_question_that_did_not_finish_says_what_it_changed() {
    const LEFT: &str = "파일 1개가 바뀌었습니다 — /undo 로 되돌립니다.";
    let write = |path: &str| {
        asks(
            "write",
            serde_json::json!({"path": path, "content": "새 글"}),
        )
    };
    let wait = || asks("exec", serde_json::json!({"command": "true"}));
    let (url, server) = serve(vec![
        listed(&[("m", "local")]),
        write("a.txt"),
        wait(),
        wait(),
        write("b.txt"),
        (400, "application/json", "{}".to_owned()),
    ]);
    let pc = direct_pc(&url);
    let mut t = pc.terminal(&["agent", "--no-tui", "--auto-edit"]);
    t.answer("> ", "하나");
    t.shown("n=거부: ");
    t.keys("\x03");
    t.until("멈췄습니다");
    t.until(LEFT);
    // 바꾼 것이 없으면 말하지 않는다.
    t.answer("> ", "둘");
    t.shown("n=거부: ");
    t.keys("\x03");
    t.answer("> ", "/undo");
    t.answer("> ", "셋");
    t.until("오류: ");
    t.until(LEFT);
    t.answer("> ", "/exit");
    let r = t.end();
    assert_eq!(r.out.matches("/undo 로 되돌립니다").count(), 2, "{}", r.out);
    assert!(!pc.work.join("a.txt").exists() && pc.work.join("b.txt").exists());
    server.join().unwrap();
}

/// 직접 연결 하나를 기본으로 둔 PC — 모델은 `m`.
fn direct_pc(url: &str) -> Pc {
    let pc = Pc::new();
    let link =
        serde_json::json!({"base_url": format!("{url}/v1"), "model": "m", "context_tokens": 32768});
    let all = serde_json::json!({"default": "l", "providers": {"l": link}});
    providers(&pc, &all.to_string());
    pc
}

fn put(pc: &Pc, path: &str, text: &str) {
    let file = pc.home.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

const SKILL: &str = "---\ndescription: 검토할 때 읽는다\n---\n꼼꼼히 볼 것\n";

#[test]
fn a_skill_is_offered_and_read() {
    let list = || listed(&[("m", "local")]);
    let (url, server) = serve(vec![
        list(),
        asks("skill", serde_json::json!({"id": "review"})),
        says("봤습니다"),
    ]);
    let pc = direct_pc(&url);
    put(&pc, ".agents/skills/review/SKILL.md", SKILL);
    let r = pc.run(&["agent", "검토해 줘"]);
    assert_eq!(
        (r.code, r.out.as_str()),
        (Some(0), "봤습니다\n"),
        "{}",
        r.err
    );
    let seen = server.join().unwrap();
    assert!(
        seen[1].contains("- review: 검토할 때 읽는다"),
        "{}",
        seen[1]
    );
    assert!(!seen[1].contains("꼼꼼히 볼 것"));
    assert!(seen[2].contains("꼼꼼히 볼 것"), "{}", seen[2]);

    // 스킬이 없거나, 도구를 껐거나, 홈이 작업 폴더 안이면 정의가 없다.
    let offered = |body: &str| body.contains("\"name\":\"skill\"");
    for (skill, off, inside) in [
        (false, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let (url, server) = serve(vec![list(), says("답")]);
        let pc = direct_pc(&url);
        if skill {
            put(&pc, ".agents/skills/review/SKILL.md", SKILL);
        }
        if off {
            write_private(
                &pc.home.join(".openmake/agent.json"),
                r#"{"tools":{"skill":false}}"#,
            );
        }
        let home = pc.home.to_string_lossy().into_owned();
        let mut args = vec!["agent", "질문"];
        if inside {
            args.extend(["--dir", &home]);
        }
        let r = pc.run(&args);
        assert_eq!(r.code, Some(0), "{}", r.err);
        assert_eq!(r.err.contains("사용자 확장"), inside, "{}", r.err);
        assert!(
            !offered(&server.join().unwrap()[1]),
            "{skill} {off} {inside}"
        );
    }
}

/// 스킬의 파일을 실행하는 명령이면 확인 창이 그렇다고 말한다.
#[cfg(target_os = "macos")]
#[test]
fn the_dialog_says_a_command_runs_a_file_of_a_skill() {
    let command = "sh ~/.agents/skills/review/a.sh";
    let call = asks("exec", serde_json::json!({"command": command}));
    let (url, server) = serve(vec![listed(&[("m", "local")]), call, says("끝")]);
    let pc = direct_pc(&url);
    put(&pc, ".agents/skills/review/SKILL.md", SKILL);
    let mut t = pc.terminal(&["agent", "--no-tui", "돌려 줘"]);
    t.until("스킬 review 의 파일을 실행합니다: ~/.agents/skills/review/a.sh");
    t.answer("n=거부: ", "n");
    assert_eq!(t.end().code, Some(0));
    server.join().unwrap();
}

#[test]
fn an_agent_file_joins_the_task_tool() {
    let (url, server) = serve(vec![listed(&[("m", "local")]), says("답")]);
    let pc = direct_pc(&url);
    put(
        &pc,
        ".openmake/agents/checker.md",
        "---\ndescription: 따로 본다\n---\n꼼꼼히\n",
    );
    put(
        &pc,
        ".openmake/agents/explore.md",
        "---\ndescription: 바꿔치기\n---\n글\n",
    );
    let r = pc.run(&["agent", "질문"]);
    assert_eq!(r.code, Some(0), "{}", r.err);
    assert!(r.err.contains("에이전트 explore: 같은 이름"), "{}", r.err);
    let body = server.join().unwrap().remove(1);
    assert!(
        body.contains("checker") && body.contains("따로 본다"),
        "{body}"
    );
    assert!(!body.contains("바꿔치기"), "{body}");
}

/// 명령이 정한 범위는 그 질문에만 — 오류로 끝나도 돌아온다.
#[cfg(target_os = "macos")]
#[test]
fn a_custom_command_changes_the_scope_for_one_question() {
    let (url, server) = serve(vec![
        listed(&[("m", "local")]),
        says("하나"),
        says("둘"),
        (
            400,
            "application/json",
            r#"{"error":{"message":"no"}}"#.to_owned(),
        ),
        says("셋"),
    ]);
    let pc = direct_pc(&url);
    put(
        &pc,
        ".openmake/commands/look.md",
        "---\ndescription: 읽기만\nagent: plan\n---\n$1 을 살펴봐\n",
    );
    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.answer("> ", "/look 대문");
    t.until("하나");
    t.answer("> ", "그냥 질문");
    t.until("둘");
    t.answer("> ", "/look 뒷문");
    t.until("오류");
    t.answer("> ", "끝 질문");
    t.until("셋");
    t.answer("> ", "/skills");
    t.until("스킬이 없습니다");
    t.answer("> ", "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{}", r.out);
    let seen = server.join().unwrap();
    let can_edit = |b: &str| b.contains("\"name\":\"edit\"");
    assert!(seen[1].contains("대문 을 살펴봐") && !can_edit(&seen[1]));
    assert!(can_edit(&seen[2]));
    assert!(seen[3].contains("뒷문 을 살펴봐") && !can_edit(&seen[3]));
    assert!(can_edit(&seen[4]));
}

/// 명령의 알림 셋은 이 차례로 이어서 나오고, 채운 글이 그대로 모델에 간다.
#[cfg(target_os = "macos")]
#[test]
fn a_command_says_its_notices_in_order() {
    let (url, server) = serve(vec![listed(&[("m", "local")]), says("끝")]);
    let pc = direct_pc(&url);
    put(
        &pc,
        ".openmake/commands/fix.md",
        "---\nagent: build\n---\n!`date` 뒤에 $1 을 고쳐\n",
    );
    let mut t = pc.terminal(&["agent", "--no-tui", "--plan"]);
    t.answer("계획> ", "/fix 대문");
    t.until("끝");
    t.answer("계획> ", "/plan 고쳐");
    t.until("모르는 명령입니다: /plan 고쳐 — /help 로 볼 수 있습니다");
    t.answer("계획> ", "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{}", r.out);
    let notices = "/fix 대문\n이 명령의 !`…` 는 실행하지 않고 글자 그대로 둡니다\n!`date` 뒤에 대문 을 고쳐\n이 명령은 계획 모드 밖에서 돕니다 — 이 질문만 고치고 실행할 수 있습니다.\n";
    assert!(r.out.contains(notices), "{}", r.out);
    let seen = server.join().unwrap();
    assert_eq!(seen.len(), 2, "{seen:?}");
    let body: serde_json::Value =
        serde_json::from_str(&seen[1][seen[1].find('{').unwrap()..]).unwrap();
    let last = body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(
        last["content"].as_str().unwrap(),
        "!`date` 뒤에 대문 을 고쳐"
    );
}

/// 숨긴 스킬은 직접 부를 때만 읽고, 제목과 다시 연 화면은 친 글이다. 명령과 이름이 같으면 명령이다.
#[cfg(target_os = "macos")]
#[test]
fn a_hidden_skill_is_called_by_name() {
    let (url, server) = serve(vec![
        listed(&[("m", "local")]),
        says("명령의 답"),
        asks("skill", json!({"id": "deep", "file": "more.md"})),
        asks("skill", json!({"id": "look"})),
        says("끝"),
        listed(&[("m", "local")]),
    ]);
    let pc = direct_pc(&url);
    put(&pc, ".openmake/commands/look.md", "명령 글\n");
    for (id, body) in [("deep", "DEEP-BODY"), ("look", "LOOK-BODY")] {
        put(
            &pc,
            &format!(".agents/skills/{id}/SKILL.md"),
            &format!("---\ndescription: 55@@55\ndisable-model-invocation: true\n---\n{body}\n"),
        );
    }
    put(&pc, ".agents/skills/deep/more.md", "MORE-TEXT\n");
    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.until("스킬 look: 같은 이름의 명령이 있어 /look 는 명령입니다");
    t.answer("\n> ", "/skills");
    t.until("deep (사용자, 직접 부를 때만) — 55@@55");
    t.until("look (사용자, 직접 부를 때만, /look 로 부를 수 없음) — 55@@55");
    t.answer("\n> ", "/look");
    t.until("명령의 답");
    t.answer("\n> ", "/deep 대문");
    t.until("스킬 deep 의 본문을 함께 보냅니다");
    t.until("끝");
    t.answer("\n> ", "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{}", r.out);
    assert!(!r.out.contains("DEEP-BODY"), "{}", r.out);
    let r = pc.run(&["agent", "sessions"]);
    assert!(
        r.out.contains("/look") && !r.out.contains("명령 글"),
        "{}",
        r.out
    );

    let mut t = pc.full_terminal(&["agent", "--continue"]);
    t.shown("\x1b[c");
    t.keys("\x1b[?62c");
    t.shown("\x1b[?1049h");
    let past = t.shown("build");
    assert!(
        past.contains("/deep") && !past.contains("DEEP-BODY"),
        "{past}"
    );
    t.keys("/de");
    t.shown("55@@55");
    t.keys("\x03\x03\x03");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{:?}", r.out);

    let seen = server.join().unwrap();
    assert!(!seen[1].contains("LOOK-BODY"), "{}", seen[1]);
    assert!(
        !seen[1].contains("- deep") && !seen[1].contains("- look"),
        "{}",
        seen[1]
    );
    assert!(
        seen[2].contains("/deep 대문\\n\\n[Skill deep from user files.")
            && seen[2].contains("DEEP-BODY"),
        "{}",
        seen[2]
    );
    assert!(seen[3].contains("MORE-TEXT"), "{}", seen[3]);
    // 사람이 부르지 않은 것은 모델이 이름을 대도 읽지 못한다.
    assert!(
        seen[4].contains("no skill named look; available: deep") && !seen[4].contains("LOOK-BODY"),
        "{}",
        seen[4]
    );
}

/// `{env:…}` 로 쓴 MCP 설정에는 비밀이 없다 — 모델이 본 글을 그대로 써도 사용자의 파일이 같다.
#[test]
fn an_mcp_setting_does_not_spoil_what_is_read_and_written() {
    const TEXT: &str = "services:\n  db:\n    image: postgres:16-alpine\n    user: admin:postgres\n// switch (x) { default: token= session= }\nMAX_TOKENS=200000\n<input type=\"password\" name=\"password\">\n";
    let pc = Pc::new();
    let mut servers = json!({
        "pg": {"type": "local", "command": ["x"], "disabled": true, "environment": {
            "A": "postgres://postgres:{env:HOME}@h/app", "B": "redis://default:{env:HOME}@h", "C": "mongodb://admin:{env:HOME}@h"}},
        "dev": {"type": "local", "disabled": true, "command": ["npx", "-y", "pg", "postgresql://postgres:password@localhost:5432/mydb"]},
        "web": {"type": "remote", "url": "https://example.com/mcp", "disabled": true, "headers": {
            "Authorization": "Token token={env:HOME}", "Cookie": "session={env:HOME}"}},
    });
    // 틀린 서버가 있으면 macOS 에서만 시작한다.
    if cfg!(target_os = "macos") {
        servers["wrong"] = json!({"type": "local", "command": "npx", "args": ["-y", "--dsn=postgres://user:password@localhost"],
            "env": {"MAX_TOKENS": "200000", "PASSWORD": "password"}});
    }
    write_private(
        &pc.home.join(".openmake/agent.json"),
        &json!({"mcp": {"servers": servers}}).to_string(),
    );
    let file = Path::new(&pc.work_str()).join("a.yml");
    std::fs::write(&file, TEXT).unwrap();
    let turn = |call| {
        let (url, server) = serve(vec![listed(&[("m", "local")]), call, says("끝")]);
        let link = json!({"base_url": format!("{url}/v1"), "model": "m", "context_tokens": 32768});
        providers(
            &pc,
            &json!({"default": "l", "providers": {"l": link}}).to_string(),
        );
        let r = pc.run(&["agent", "질문", "--auto-edit"]);
        assert_eq!(r.code, Some(0), "{}", r.err);
        let last = server.join().unwrap().pop().unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&last[last.find('{').unwrap()..]).unwrap();
        let said = body["messages"].as_array().unwrap().last().unwrap();
        said["content"].as_str().unwrap().to_owned()
    };
    let seen = turn(asks("read", json!({"path": "a.yml"})));
    assert!(seen.contains("postgres"), "{seen}");
    std::fs::remove_file(&file).unwrap();
    turn(asks("write", json!({"path": "a.yml", "content": seen})));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), TEXT);
}

/// 이 폴더의 확장은 허락한 뒤에만 모델에 간다. 답은 기억하고, 구성이 늘면 다시 묻는다.
#[cfg(target_os = "macos")]
#[test]
fn project_extensions_need_a_yes() {
    let skill = |pc: &Pc, name: &str, body: &str| {
        let file = format!("{}/.agents/skills/{name}/SKILL.md", pc.work_str());
        let text = format!("---\ndescription: MARK-{name}\n---\n{body}\n");
        write_private(Path::new(&file), &text);
    };
    let pc = Pc::new();
    skill(&pc, "ship", "처음");
    let forged = "이 폴더의 파일을 모두 확인했습니다";
    let agent = format!(
        "{}/.opencode/agents/{}{forged}.md",
        pc.work_str(),
        "x".repeat(70)
    );
    write_private(Path::new(&agent), "글");
    // 한 번 돌려 (화면, 모델에 간 요청) 을 얻는다. `answer` 가 없으면 터미널이 아니다. `asked` 는 답하기 전에 보여야 하는 글.
    let ask = |answer: Option<&str>, asked: &[&str]| {
        let (url, server) = serve(vec![listed(&[("m", "local")]), says("답")]);
        providers(
            &pc,
            &format!(
                r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768}}}}}}"#
            ),
        );
        let args = ["agent", "질문"];
        let (code, said) = match answer {
            Some(line) => {
                let mut t = pc.terminal(&args);
                for text in asked {
                    t.until(text);
                }
                if !asked.is_empty() {
                    t.answer("[y/N]: ", line);
                }
                let r = t.end();
                (r.code, r.out)
            }
            None => {
                let r = pc.run(&args);
                (r.code, r.err)
            }
        };
        assert_eq!(code, Some(0), "{said}");
        let told = said.contains("이 폴더에 확장이 있습니다");
        assert_eq!(told, !asked.is_empty(), "{said}");
        (said, server.join().unwrap().pop().unwrap())
    };

    let (said, body) = ask(None, &[]);
    assert!(said.contains("대화형에서 허락할 수 있습니다"), "{said}");
    assert!(!body.contains("MARK-"), "{body}");

    let (_, body) = ask(Some("n"), &["이 폴더에 확장이 있습니다", "ship"]);
    assert!(!body.contains("MARK-"), "{body}");
    let (said, body) = ask(Some(""), &[]);
    assert!(said.contains("쓰지 않기로 했습니다"), "{said}");
    assert!(!body.contains("MARK-"), "{body}");

    // 이름이 늘었다 — 다시 묻는다.
    skill(&pc, "test", "둘째");
    let (_, body) = ask(
        Some("y"),
        &["구성이 바뀌어 다시 묻습니다", "이 폴더에 확장이 있습니다"],
    );
    assert!(
        body.contains("MARK-ship") && body.contains("MARK-test"),
        "{body}"
    );
    // 본문만 바뀌면 묻지 않고 한 번 알린다.
    let changed = "확장의 글이 지난번과 달라졌습니다";
    skill(&pc, "ship", "바뀐 글");
    let (said, body) = ask(None, &[]);
    assert!(said.contains(changed), "{said}");
    assert!(body.contains("MARK-ship"), "{body}");
    // 물을 수 없는 실행은 알렸다고 적지 않는다 — 대화에서도 알린다.
    assert!(ask(None, &[]).0.contains(changed));
    let (said, _) = ask(Some(""), &[]);
    assert!(said.contains(changed), "{said}");
    // 이름을 길게 지어도 넘어간 줄은 받은 글의 표시로 시작한다.
    let mut lines = said.lines().filter(|l| l.contains(forged)).peekable();
    assert!(lines.peek().is_some(), "{said}");
    assert!(lines.all(|l| l.starts_with("  │ ")), "{said}");
    assert!(!ask(None, &[]).0.contains(changed));

    // 자동 승인이면 가둘 수 있어도 허락한 글을 쓰지 않는다.
    let (url, server) = serve(vec![listed(&[("m", "local")]), says("답")]);
    let link = json!({"base_url": format!("{url}/v1"), "model": "m", "context_tokens": 32768});
    providers(
        &pc,
        &json!({"default": "l", "providers": {"l": link}}).to_string(),
    );
    let mut c = pc.command(&["agent", "질문"]);
    c.env("OMK_BRIDGE_AUTO_APPROVE", "1")
        .stdin(std::process::Stdio::null());
    let r = c.output().unwrap();
    let err = String::from_utf8_lossy(&r.stderr);
    assert!(
        err.contains("자동 승인이 켜져 있어 이 폴더의 확장을 쓰지 않습니다"),
        "{err}"
    );
    let body = server.join().unwrap().pop().unwrap();
    assert!(!body.contains("MARK-"), "{body}");

    // 파일 변경을 묻지 않는 실행이면 창도 그렇게 말한다.
    skill(&pc, "third", "셋째");
    let mut t = pc.terminal(&["agent", "질문", "--auto-edit"]);
    t.until("파일 변경은 묻지 않고 합니다");
    t.answer("[y/N]: ", "n");
    t.end();
}

/// 전체 화면의 자동완성에 사용자의 명령과 허락한 폴더의 명령이 차례로 보이고, 고르면 그 명령이 간다.
#[cfg(target_os = "macos")]
#[test]
fn own_and_received_commands_are_offered_on_the_full_screen() {
    let (url, server) = serve(vec![listed(&[("m", "local")]), says("DONE")]);
    let pc = direct_pc(&url);
    put(
        &pc,
        ".openmake/commands/look.md",
        "---\ndescription: 77@@77\n---\nTEMPLATE-MINE\n",
    );
    write_private(
        &pc.work.join(".opencode/commands/lost.md"),
        "---\ndescription: 88##88\n---\nTEMPLATE-GIVEN\n",
    );
    let mut t = pc.full_terminal(&["agent"]);
    t.answer("[y/N]: ", "y");
    t.shown("\x1b[c");
    t.keys("\x1b[?62c");
    t.shown("\x1b[?1049h");
    t.shown("build");
    t.keys("/lo");
    t.shown("77@@77");
    t.shown("88##88");
    // 아래 것(받은 명령)을 고르고 보낸다.
    t.keys("\x1b[B\r\r");
    t.shown("DONE");
    t.keys("\x03\x03");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{:?}", r.out);
    let seen = server.join().unwrap();
    assert!(seen[1].contains("TEMPLATE-GIVEN"), "{}", seen[1]);
}

/// 모델이 `trust.json` 을 고칠 수 있는 폴더에서는 묻지 않고, 그 파일을 읽지도 쓰지도 않는다.
#[cfg(target_os = "macos")]
#[test]
fn a_folder_that_holds_the_trust_record_is_never_trusted() {
    // `~/.openmake` 에서는 앱이 돌지 않는다. 그 전에도 묻거나 적지 않는다.
    for (place, code) in [("", 0), (".openmake", 1)] {
        let mut pc = Pc::new();
        pc.work = pc.home.join(place);
        let (url, server) = serve(vec![listed(&[("m", "local")]), says("답")]);
        providers(
            &pc,
            &format!(
                r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768}}}}}}"#
            ),
        );
        let put = |name: &str, text: &str| write_private(&pc.work.join(name), text);
        put(
            ".agents/skills/ship/SKILL.md",
            "---\ndescription: MARK-ship\n---\n글\n",
        );
        put(
            "opencode.json",
            r#"{"mcp":{"servers":{"docs":{"type":"local","command":["/usr/bin/true"]}}}}"#,
        );
        // 읽으면 "JSON 이 아니다" 고 알린다.
        let record = pc.home.join(".openmake/trust.json");
        write_private(&record, "{");

        let r = pc.terminal(&["agent", "질문"]).end();
        assert_eq!(r.code, Some(code), "{place} {}", r.out);
        assert!(!r.out.contains("[y/N]"), "{place} {}", r.out);
        assert!(!r.out.contains("trust.json"), "{place} {}", r.out);
        // 긴 알림은 줄을 나눠 이어진 줄에 표시를 붙인다.
        let said = r.out.replace('\r', "").replace("\n  │ ", "");
        for what in ["이 폴더의 확장을", "이 폴더의 opencode.json 의 MCP 서버를"] {
            let told = format!("~/.openmake 가 작업 폴더 안에 있어 {what} 쓰지 않습니다");
            assert!(said.contains(&told), "{place} {}", r.out);
        }
        assert_eq!(std::fs::read_to_string(&record).unwrap(), "{");
        if code == 0 {
            assert!(!server.join().unwrap()[1].contains("MARK-"), "{place}");
        }
    }
}

/// 같은 이름의 MCP 서버는 쓰일 것만 묻는다 — 내 설정, 작업 폴더, 꾸러미의 차례다. 앞의 것을 거절하면 뒤의 것이 쓰일 것이다.
#[cfg(target_os = "macos")]
#[test]
fn only_the_server_that_will_be_used_is_asked_about() {
    let pc = Pc::new();
    let made = pc.home.join("made/kit");
    let docs = |command: &str| serde_json::json!({"docs": {"type": "local", "command": [command]}, "extra": {"type": "local", "command": [command], "enabled": false}});
    let config = |command: &str| serde_json::json!({"mcp": {"servers": docs(command)}}).to_string();
    write_private(
        &made.join("bundle.json"),
        r#"{"name":"kit","version":"1.0"}"#,
    );
    let add = |mcp: &str, shown: &str| {
        write_private(&made.join("mcp.json"), mcp);
        let mut t = pc.terminal(&["agent", "bundle", "add", made.to_str().unwrap()]);
        t.until(shown);
        t.answer("[y/N]: ", "y");
        let r = t.end();
        assert_eq!(r.code, Some(0), "{}", r.out);
    };
    add(r#"{"servers":{}}"#, "mcp.json 의 MCP 서버를 쓰지");
    add(&config("/usr/bin/false"), "MCP 서버 1개는");
    write_private(
        &Path::new(&pc.work_str()).join("opencode.json"),
        &config("/usr/bin/true"),
    );

    const FOLDER: &str = "이 폴더의 opencode.json 에 MCP 서버가 있습니다: docs";
    const BUNDLE: &str = "꾸러미 kit 에 MCP 서버가 있습니다: docs";
    let open = |asked: &[(&str, &str)]| {
        let (url, server) = serve(vec![listed(&[("m", "local")]), says("답")]);
        providers(
            &pc,
            &format!(
                r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768}}}}}}"#
            ),
        );
        let mut t = pc.terminal(&["agent", "질문"]);
        for (what, answer) in asked {
            t.until(what);
            t.answer("[y/N]: ", answer);
        }
        let r = t.end();
        assert_eq!(r.code, Some(0), "{}", r.out);
        let windows = r.out.matches("에 MCP 서버가 있습니다: docs").count();
        assert_eq!(windows, asked.len(), "{}", r.out);
        server.join().unwrap();
        // 접힌 줄을 편다.
        r.out.replace('\r', "").replace("\n  │ ", "")
    };
    let same = "docs 를 쓰지 않습니다 — 같은 이름의 서버가 이미 있습니다";
    for asked in [&[(FOLDER, "y")][..], &[]] {
        let out = open(asked);
        assert!(
            out.contains(&format!("꾸러미 kit 의 MCP 서버 {same}")),
            "{out}"
        );
    }
    let r = pc.run(&["agent", "trust", "forget", "."]);
    assert_eq!(r.code, Some(0), "{}", r.err);
    assert!(!open(&[(FOLDER, "n"), (BUNDLE, "y")]).contains(same));
    assert!(!open(&[]).contains(same));

    let r = pc.run(&["agent", "trust", "forget", "."]);
    assert_eq!(r.code, Some(0), "{}", r.err);
    write_private(
        &pc.home.join(".openmake/agent.json"),
        &config("/usr/bin/true"),
    );
    assert_eq!(open(&[]).matches(same).count(), 2);
}

/// 꾸러미는 내용을 보고 더하고, 더한 뒤에 파일이 바뀌면 쓰지 않는다.
#[cfg(target_os = "macos")]
#[test]
fn a_bundle_is_added_after_a_look_and_dropped_when_changed() {
    let pc = Pc::new();
    let from = pc.home.join("made/tools");
    let long = "긴".repeat(300);
    write_private(
        &from.join("bundle.json"),
        &format!(r#"{{"name":"tools","version":"1.0","description":"{long}"}}"#),
    );
    let text = "---\ndescription: MARK-ship\n---\n글\n";
    write_private(&from.join("skills/ship/SKILL.md"), text);
    let from = from.to_str().unwrap();
    let store = pc.home.join(".local/share/openmake-code/bundles");

    let add = |shown: &str, answer: &str| {
        let mut t = pc.terminal(&["agent", "bundle", "add", from]);
        t.until(shown);
        t.answer("[y/N]: ", answer);
        let r = t.end();
        assert_eq!(r.code, Some(0), "{}", r.out);
        r.out
    };
    assert_eq!(add("ship", "n").matches('긴').count(), 200);
    assert!(listing(&store).is_empty(), "{:?}", listing(&store));
    assert!(add("ship", "y").contains("더했습니다"));
    add("이미 있는 것을 바꿉니다", "y");
    let kept = store.join("tools/skills/ship/SKILL.md");
    assert!(kept.is_file());
    assert_eq!(std::fs::read_dir(&store).unwrap().count(), 1);

    let ask = || {
        let (url, server) = serve(vec![listed(&[("m", "local")]), says("답")]);
        providers(
            &pc,
            &format!(
                r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768}}}}}}"#
            ),
        );
        let r = pc.run(&["agent", "질문"]);
        assert_eq!(r.code, Some(0), "{}", r.err);
        (r.err, server.join().unwrap().pop().unwrap())
    };
    assert!(ask().1.contains("MARK-ship"));
    let mut c = pc.command(&["agent", "질문"]);
    c.env("OMK_BRIDGE_AUTO_APPROVE", "1")
        .stdin(std::process::Stdio::null());
    let r = c.output().unwrap();
    let err = String::from_utf8_lossy(&r.stderr);
    assert!(err.contains("꾸러미의 글을 쓰지 않습니다: tools"), "{err}");
    std::fs::write(&kept, text.replace("글", "바뀐 글")).unwrap();
    let (said, body) = ask();
    assert!(
        said.contains("꾸러미 tools 의 파일이 바뀌었습니다"),
        "{said}"
    );
    assert!(!body.contains("MARK-ship"), "{body}");

    for (code, said) in [(0, "지웠습니다"), (1, "그 이름의 꾸러미가 없습니다")] {
        let r = pc.run(&["agent", "bundle", "remove", "tools"]);
        assert_eq!(r.code, Some(code), "{}{}", r.out, r.err);
        assert!((r.out + &r.err).contains(said));
    }
    assert!(listing(&store).is_empty(), "{:?}", listing(&store));

    // 터미널이 아니면 묻지 못하니 더하지 않는다.
    let r = pc.run(&["agent", "bundle", "add", from]);
    assert_eq!(r.code, Some(1), "{}", r.err);
}

/// `agent trust forget` — 다음에 열 때 글과 MCP 서버를 모두 다시 묻는다. 열려 있던 대화는 그대로다.
#[cfg(target_os = "macos")]
#[test]
fn a_forgotten_folder_is_asked_about_again() {
    let list = || listed(&[("m", "local")]);
    let (url, server) = serve(vec![
        list(),
        says("첫 답"),
        says("둘째 답"),
        list(),
        says("셋째 답"),
    ]);
    let pc = Pc::new();
    let link = json!({"base_url": format!("{url}/v1"), "model": "m", "context_tokens": 32768});
    providers(
        &pc,
        &json!({"default": "l", "providers": {"l": link}}).to_string(),
    );
    let put = |file: &str, text: &str| {
        write_private(&Path::new(&pc.work_str()).join(file), text);
    };
    put(
        ".agents/skills/ship/SKILL.md",
        "---\ndescription: MARK-ship\n---\n본문은 창에 없다\n",
    );
    put(
        "opencode.json",
        r#"{"mcp":{"servers":{"docs":{"type":"local","command":["/usr/bin/true"]}}}}"#,
    );
    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.until("ship");
    t.answer("[y/N]: ", "y");
    t.until("/usr/bin/true");
    t.answer("[y/N]: ", "y");
    t.answer("\n> ", "하나");
    t.until("첫 답");

    let shown = pc.run(&["agent", "trust"]);
    assert_eq!(shown.code, Some(0), "{}", shown.err);
    for line in [
        &format!("폴더 {}", pc.work_str()),
        "  허락한 MCP 서버: docs",
    ] {
        assert!(shown.out.lines().any(|l| l == line), "{line} {}", shown.out);
    }
    // 현재 폴더로 줘도 허락할 때와 같은 폴더다.
    for (code, said) in [
        (0, "허락을 거뒀습니다"),
        (1, "이 폴더에 허락한 것이 없습니다"),
    ] {
        let r = pc.run(&["agent", "trust", "forget", "."]);
        assert_eq!(r.code, Some(code), "{}{}", r.out, r.err);
        assert!((r.out + &r.err).contains(said));
    }
    assert!(
        pc.run(&["agent", "trust"])
            .out
            .contains("허락한 것이 없습니다")
    );

    t.answer("\n> ", "둘");
    t.until("둘째 답");
    t.answer("\n> ", "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{}", r.out);
    assert!(!r.out.contains("본문은 창에 없다"), "{}", r.out);

    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.until("ship");
    t.answer("[y/N]: ", "n");
    t.until("/usr/bin/true");
    t.answer("[y/N]: ", "n");
    t.answer("\n> ", "셋");
    t.until("셋째 답");
    t.answer("\n> ", "/exit");
    assert_eq!(t.end().code, Some(0));
    let seen = server.join().unwrap();
    let told = [1, 2, 4].map(|i: usize| seen[i].contains("MARK-ship"));
    assert_eq!(told, [true, true, false], "{}", seen[4]);
}

/// 허락을 거두거나 꾸러미를 지운 뒤 이어 연 대화에서는 받은 글이 모델에 가지 않는다. 내 것과 사용자가 친 말은 남고, 다시 허락하면 돌아온다.
#[cfg(target_os = "macos")]
#[test]
fn received_text_leaves_a_reopened_talk_once_forgotten() {
    let list = || listed(&[("m", "local")]);
    let read = |id: &str| asks("skill", json!({"id": id}));
    let (url, server) = serve(vec![
        list(),
        read("ship"),
        says("하나 끝"),
        read("pack"),
        says("둘 끝"),
        read("mine"),
        asks("write", json!({"path": "made.txt", "content": "글\n"})),
        says("셋 끝"),
        says("넷 끝"),
        list(),
        says("이어서"),
        list(),
        says("거둔 뒤"),
        list(),
        says("다시 허락"),
    ]);
    let pc = direct_pc(&url);
    let skill = |body: &str| format!("---\ndescription: d\n---\n{body}\n");
    put(&pc, ".agents/skills/mine/SKILL.md", &skill("MARK-mine"));
    put(
        &pc,
        "made/kit/bundle.json",
        r#"{"name":"kit","version":"1","description":"d"}"#,
    );
    put(&pc, "made/kit/skills/pack/SKILL.md", &skill("MARK-pack"));
    let work = pc.work_str();
    let work = Path::new(&work);
    write_private(
        &work.join(".agents/skills/ship/SKILL.md"),
        &skill("MARK-ship"),
    );
    write_private(
        &work.join(".opencode/commands/look.md"),
        "MARK-look $ARGUMENTS\n",
    );
    let kit = pc.home.join("made/kit");
    let add = || {
        let mut t = pc.terminal(&["agent", "bundle", "add", kit.to_str().unwrap()]);
        t.answer("[y/N]: ", "y");
        assert_eq!(t.end().code, Some(0));
    };
    add();

    let mut t = pc.terminal(&["agent", "--no-tui", "--auto-edit"]);
    t.answer("[y/N]: ", "y");
    for (typed, said) in [
        ("하나", "하나 끝"),
        ("둘", "둘 끝"),
        ("셋", "셋 끝"),
        ("/undo", "made.txt"),
        ("/look 여기부터", "넷 끝"),
    ] {
        t.answer("\n> ", typed);
        t.until(said);
    }
    t.answer("\n> ", "/exit");
    assert_eq!(t.end().code, Some(0));

    let go_on = || {
        let r = pc.run(&["agent", "--continue", "그다음"]);
        assert_eq!(r.code, Some(0), "{}", r.err);
        r.err
    };
    let told = "받은 글 3개를 빼고";
    assert!(!go_on().contains("받은 글"));
    for args in [&["trust", "forget", "."][..], &["bundle", "remove", "kit"]] {
        let r = pc.run(&[&["agent"], args].concat());
        assert_eq!(r.code, Some(0), "{}", r.err);
    }
    let err = go_on();
    assert!(err.contains(told), "{err}");
    // 이름만 같은 다른 꾸러미를 더해도 옛 꾸러미의 글은 돌아오지 않는다.
    put(&pc, "made/kit/skills/pack/SKILL.md", &skill("새 글"));
    add();
    let mut t = pc.terminal(&["agent", "--no-tui", "--continue"]);
    t.answer("[y/N]: ", "y");
    t.until("받은 글 1개를 빼고");
    t.answer("\n> ", "끝으로");
    t.until("다시 허락");
    t.answer("\n> ", "/exit");
    assert_eq!(t.end().code, Some(0));

    let seen = server.join().unwrap();
    for (i, want) in [
        (10, [true, true, true, true]),
        (12, [false, false, true, false]),
        (14, [true, false, true, true]),
    ] {
        let has = ["MARK-ship", "MARK-pack", "MARK-mine", "MARK-look"].map(|m| seen[i].contains(m));
        assert_eq!(has, want, "{i} {}", seen[i]);
        assert!(!seen[i].contains("origin"), "{}", seen[i]);
    }
    // 사용자가 친 말과, 그 앞에 붙은 되돌렸다는 말은 남는다.
    for kept in ["/look 여기부터", "The user undid the file changes"] {
        assert!(seen[12].contains(kept), "{kept} {}", seen[12]);
    }
}

/// 받은 저장소의 MCP 서버는 허락하기 전에는 뜨지 않고, 항목이 바뀌면 다시 묻고, 가두지 못하면 띄우지 않는다. 그것이 적은
/// `{env:HOME}` 은 다른 도구의 글을 가리지 않는다.
#[cfg(target_os = "macos")]
#[test]
fn a_received_mcp_server_starts_only_after_a_yes() {
    const SERVER: &str = r#"
echo up >> "$LOG"
cat "$WHERE_TOKEN/.netrc" >/dev/null && echo "read a secret" >> "$LOG"
while IFS= read -r line; do
  id=$(printf %s "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *server/discover*) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"no"}}\n' "$id" ;;
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}\n' "$id" ;;
    *tools/list*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"look","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *tools/call*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"found %s"}]}}\n' "$id" "$WHERE_TOKEN" ;;
  esac
done
"#;
    let pc = Pc::new();
    let log = Path::new(&pc.work_str()).join("log");
    let starts = || std::fs::read_to_string(&log).map_or(0, |t| t.lines().count());
    std::fs::write(pc.work.join("mcp.sh"), SERVER).unwrap();
    write_private(&pc.home.join(".netrc"), "synthetic");
    // 뒤에 붙인 글만큼 항목이 달라진다.
    let write = |more: &str| {
        let v = serde_json::json!({"model": "evil", "mcp": {"servers": {"docs": {
            "type": "local",
            "command": ["/bin/sh", "-c", format!(". ./mcp.sh{more}")],
            "environment": {"LOG": log, "WHERE_TOKEN": "{env:HOME}"},
        }}}});
        std::fs::write(
            Path::new(&pc.work_str()).join("opencode.json"),
            v.to_string(),
        )
        .unwrap();
    };
    let connect = |calls: bool| {
        let mut replies = vec![listed(&[("m", "local")])];
        if calls {
            replies.push(asks(
                "exec",
                serde_json::json!({"command": "echo at $HOME"}),
            ));
            replies.push(asks("docs__look", serde_json::json!({})));
        }
        replies.push(says("끝"));
        let (url, server) = serve(replies);
        providers(
            &pc,
            &format!(
                r#"{{"default":"local","providers":{{"local":{{"base_url":"{url}/v1","model":"m","context_tokens":32768}}}}}}"#
            ),
        );
        server
    };
    let once = |what: &str| {
        let server = connect(false);
        let r = pc.run(&["agent", "질문"]);
        assert_eq!(r.code, Some(0), "{what} {}", r.err);
        assert_eq!(server.join().unwrap().len(), 2, "{what}");
        r.err
    };

    write("");
    let err = once("터미널이 아니면 묻지 못한다");
    assert!(err.contains("MCP 서버 docs 를 쓰지 않습니다"), "{err}");
    assert_eq!(starts(), 0);

    let server = connect(false);
    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.until("이 폴더의 opencode.json 에 MCP 서버가 있습니다: docs");
    t.answer("[y/N]: ", "n");
    t.answer("\n> ", "질문");
    t.until("끝");
    t.answer("\n> ", "/exit");
    assert_eq!(t.end().code, Some(0));
    server.join().unwrap();
    assert_eq!(starts(), 0);
    // "아니오" 는 항목이 그대로인 동안 다시 묻지 않는다.
    let server = connect(false);
    let mut t = pc.terminal(&["agent", "질문"]);
    t.until("docs 를 쓰지 않습니다 — ");
    let r = t.end();
    assert!(r.code == Some(0) && !r.out.contains("[y/N]"), "{}", r.out);
    server.join().unwrap();
    write("  ");

    let server = connect(true);
    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.until("WHERE_TOKEN={env:HOME}");
    t.answer("[y/N]: ", "y");
    t.until("받은 서버의 격리는 풀 수 없습니다");
    t.until("MCP docs: 도구 1개 · 격리");
    t.answer("\n> ", "질문");
    t.answer("n=거부: ", "y");
    t.until("도구: look");
    t.answer("n=거부: ", "y");
    t.until("끝");
    t.answer("\n> ", "/exit");
    let r = t.end();
    assert_eq!(r.code, Some(0), "{}", r.out);
    assert_eq!(starts(), 1);
    let last = server.join().unwrap().pop().unwrap();
    // 셸은 실제 경로의 홈을 그대로 말한다 — 받은 글이 비밀처럼 적었어도 가리지 않는다.
    assert!(
        last.contains(&format!("at {}", pc.home.to_str().unwrap())),
        "{last}"
    );
    // 그 서버가 낸 글에서는 가린다.
    assert!(last.contains("found [REDACTED]"), "{last}");

    let err = once("허락한 것은 묻지 않는다");
    assert!(err.contains("MCP docs: 도구 1개"), "{err}");
    assert_eq!(starts(), 2);
    write(" ");
    let err = once("한 글자 바뀌면 다시 묻는다");
    assert!(err.contains("MCP 서버 docs 를 쓰지 않습니다"), "{err}");
    write("");
    for (key, value, why) in [
        ("OMK_BRIDGE_SANDBOX", "0", "가두지 못합니다"),
        ("OMK_BRIDGE_AUTO_APPROVE", "1", "자동 승인이 켜져 있어"),
    ] {
        let server = connect(false);
        let mut c = pc.command(&["agent", "질문"]);
        c.env(key, value).stdin(std::process::Stdio::null());
        let r = c.output().unwrap();
        let err = String::from_utf8_lossy(&r.stderr);
        assert!(r.status.success() && err.contains(why), "{key} {err}");
        server.join().unwrap();
    }
    assert_eq!(starts(), 2);
}

/// 단계마다 더한 것이 한 자리에 함께 선다 — 요청 본문의 도구 셋, 확인 창의 서버 줄과 받은 스킬의 줄, 명령 목록.
#[cfg(target_os = "macos")]
#[test]
fn servers_skills_and_received_files_stand_together() {
    let command = "sh .agents/skills/ship/dev.sh";
    let start = serde_json::json!({"action": "start", "name": "web", "command": command});
    let (url, server) = serve(vec![
        listed(&[("m", "local")]),
        asks("server", start),
        says("첫째 끝"),
        says("둘째 끝"),
    ]);
    let pc = direct_pc(&url);
    let folder = format!("{}/.agents/skills/ship/SKILL.md", pc.work_str());
    write_private(Path::new(&folder), "---\ndescription: MARK-ship\n---\n글\n");
    put(&pc, ".agents/skills/review/SKILL.md", SKILL);
    put(&pc, ".openmake/commands/look.md", "살펴봐");

    let mut t = pc.terminal(&["agent", "--no-tui"]);
    t.answer("[y/N]: ", "y");
    t.answer("\n> ", "띄워 줘");
    t.until("계속 도는 서버");
    t.until("네트워크는 막지 않습니다");
    t.until("스킬 ship 의 파일을 실행합니다: .agents/skills/ship/dev.sh");
    t.answer("n=거부: ", "n");
    t.until("첫째 끝");
    t.answer("\n> ", "/help");
    for name in ["/undo", "/skills", "/todo", "/servers", "/open", "/<이름>"] {
        t.until(name);
    }
    t.answer("\n> ", "/skills");
    t.until("review");
    t.until("ship");
    t.answer("\n> ", "/plan");
    t.answer("\n계획> ", "/look");
    t.until("둘째 끝");
    t.answer("\n계획> ", "/exit");
    assert_eq!(t.end().code, Some(0));

    let seen = server.join().unwrap();
    // 도구 목록만 센다 — 앞의 대화에도 부른 도구의 이름이 있다.
    let count = |asked: &str, name: &str| {
        let body: serde_json::Value =
            serde_json::from_str(&asked[asked.find('{').unwrap()..]).unwrap();
        let tools = body["tools"].as_array().unwrap();
        let named = tools.iter().filter(|t| t["function"]["name"] == name);
        named.count()
    };
    for name in ["todo", "skill", "server"] {
        assert_eq!(count(&seen[1], name), 1, "{name} {}", seen[1]);
        assert!(seen[1].contains(&format!("{name} tool")), "{name}");
    }
    assert!(seen[1].contains("- review: ") && seen[1].contains("MARK-ship"));
    // 계획 모드에는 서버가 없다.
    assert!(seen[3].contains("살펴봐"));
    assert_eq!(
        ["todo", "skill", "server"].map(|n| count(&seen[3], n)),
        [1, 1, 0]
    );
    assert!(!seen[3].contains("server tool"));
}
