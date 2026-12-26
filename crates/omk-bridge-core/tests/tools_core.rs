//! 읽기 전용 도구 코어 보강 — fixture 로 관찰할 수 없는 것(시간 예산·호스트 없는 코어·PATH 캐시 공유·fail-closed·
//! 도구 시간 제한·출력 상한·민감 파일 표). ReDoS 가두기는 CPU 를 묶어 `tools_redos.rs` 로 따로 뺐다.
// 가짜 도구가 `/bin/sh` 스크립트라 Unix 만(Windows 판 가짜 도구는 아직 없다).
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use omk_bridge_core::code_nav;
use omk_bridge_core::constants::{BRIDGE_KINDS, CODE_NAV_EXCLUDED_FILES, EXEC_TIMEOUT_MS};
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions, ToolTimeouts};
use omk_bridge_core::diagnostics;
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::msg::{BridgeMsg, BridgeResult, CodeNavResult, ToolOutput};
use omk_bridge_core::platform::Platform;
use omk_bridge_core::timed_fs::FsGate;
use omk_bridge_core::tool_env::{ToolEnv, ToolSandbox};
use serde_json::{Value, json};
use support::{TmpDir, runtime};

const NO_HOST: &str = "exec 호스트가 설정되지 않았습니다";
const FAIL_CLOSED_HEAD: &str = "exec 샌드박스 프로파일을 준비하지 못해 실행을 거부했습니다";

fn real_path() -> String {
    std::env::var("PATH").unwrap_or_default()
}

fn host(tmp: &TmpDir, sandbox: bool, shell: Option<String>) -> ExecHost {
    std::fs::create_dir_all(tmp.join("home")).unwrap();
    ExecHost {
        confirm: Box::new(|_| Box::pin(async { ConfirmAnswer::Yes })),
        env: vec![
            ("PATH".to_owned(), real_path()),
            ("HOME".to_owned(), tmp.join("home")),
            (
                "SHELL".to_owned(),
                shell.unwrap_or_else(|| "/bin/sh".to_owned()),
            ),
        ],
        home: tmp.join("home"),
        platform: Platform::Darwin,
        sandbox_enabled: sandbox,
        sandbox_profile_dir: tmp.join("prof"),
        auto_approve_all: false,
        on_auto_approve_change: None,
        exec_timeout_ms: EXEC_TIMEOUT_MS,
    }
}

fn bare(folder: &str) -> BridgeCore {
    BridgeCore::new(BridgeCoreOptions {
        folder: folder.to_owned(),
        fs_timeout_ms: 15_000,
        on_task_end: None,
    })
    .unwrap()
}

fn send(c: &BridgeCore, v: Value) -> Value {
    runtime()
        .block_on(c.handle_exec(&BridgeMsg::from_json(&v)))
        .to_json()
}

fn write(path: &str, content: &str) {
    std::fs::create_dir_all(std::path::Path::new(path).parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn script(path: &str, body: &str) {
    std::fs::create_dir_all(std::path::Path::new(path).parent().unwrap()).unwrap();
    support::write_exec(path, format!("#!/bin/sh\n{body}\n"));
}

/// n 번째 호출부터 참인 "지났나" 함수.
fn expires_at(n: usize) -> (Arc<AtomicUsize>, impl Fn() -> bool) {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&calls);
    (calls, move || c.fetch_add(1, Ordering::SeqCst) + 1 >= n)
}

fn grep_msg(pattern: &str) -> BridgeMsg {
    BridgeMsg::from_json(&json!({"kind": "code_nav", "op": "grep", "pattern": pattern}))
}

/// 줄 단위 시간 검사(D-62) — 예산이 지나면 그 줄 앞에서 멈추고 그때까지의 매치는 남는다. 파일 사이 검사(TS 자리)도 본다.
#[test]
fn budget_is_checked_per_line_and_between_files() {
    let tmp = TmpDir::new();
    write(&tmp.join("a.txt"), &"hit\n".repeat(10));
    // 호출 순서: 훑기 1 → 파일 맨 위 2 → 줄마다 3, 4, 5 → 6 번째(4번째 줄 앞)에서 지난다.
    let (_, expired) = expires_at(6);
    let got = code_nav::run(&tmp.path, &tmp.path, &grep_msg("hit"), &expired).unwrap();
    let want = (1..=3).map(|i| format!("a.txt:{i}:hit")).collect();
    assert_eq!(
        got,
        CodeNavResult::Grep {
            matches: want,
            truncated: true,
            skipped: 0
        }
    );

    let tmp = TmpDir::new();
    write(&tmp.join("a.txt"), "hit");
    write(&tmp.join("b.txt"), "hit");
    // 훑기 1 → a 맨 위 2 → a 의 한 줄 3 → b 맨 위 4 에서 지난다(파일 사이).
    let (calls, expired) = expires_at(4);
    let got = code_nav::run(&tmp.path, &tmp.path, &grep_msg("hit"), &expired).unwrap();
    assert_eq!(
        got,
        CodeNavResult::Grep {
            matches: vec!["a.txt:1:hit".to_owned()],
            truncated: true,
            skipped: 0
        }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 4);
}

/// `code_nav_ms: 0` — 훑기 첫 검사에서 끝난다.
#[test]
fn zero_budget_truncates_at_first_check() {
    let tmp = TmpDir::new();
    write(&tmp.join("a.txt"), "hit\n");
    let c = bare(&tmp.path).with_tool_timeouts(ToolTimeouts {
        code_nav_ms: 0,
        diag_ms: 15_000,
    });
    assert_eq!(
        send(
            &c,
            json!({"kind": "code_nav", "op": "grep", "pattern": "hit"})
        ),
        json!({"ok": true, "codeNav": {"matches": [], "truncated": true}})
    );
}

/// 호스트 없는 코어 — code_nav 는 돈다. 자식을 띄우는 두 kind 는 거절(스코프 밖 folder 는 그보다 먼저 폴더 오류).
#[test]
fn core_without_host() {
    let tmp = TmpDir::new();
    write(&tmp.join("a.txt"), "hit\n");
    let c = bare(&tmp.path);
    assert_eq!(
        send(
            &c,
            json!({"kind": "code_nav", "op": "grep", "pattern": "hit"})
        )["codeNav"]["matches"],
        json!(["a.txt:1:hit"])
    );
    for kind in ["lsp_diagnostics", "test_runner"] {
        assert_eq!(
            send(&c, json!({"kind": kind, "paths": ["../x"], "path": "../x"})),
            json!({"ok": false, "error": NO_HOST})
        );
        assert_eq!(
            send(&c, json!({"kind": kind, "folder": "../x"}))["error"],
            "폴더 스코프 밖 경로 거부: ../x"
        );
    }
    let mut want = BRIDGE_KINDS.to_vec();
    want.push("worktree_keep_ignored");
    assert_eq!(c.capabilities(), want);
    assert_eq!(
        send(&c, json!({"kind": "browser"})),
        json!({
            "ok": false,
            "error": "이 디바이스는 브라우저를 쓸 수 없습니다(전용 프로필 미설정 또는 Chrome 없음)"
        })
    );
}

/// exec PATH 캐시는 exec 와 같다 — test_runner 다음 exec 에서 로그인 셸 탐지는 1번.
#[test]
fn tools_share_exec_path_cache() {
    let tmp = TmpDir::new();
    let shell = tmp.join("loginshell");
    let count = tmp.join("probes");
    script(
        &shell,
        &format!("echo x >> '{count}'\nprintf /usr/bin:/bin"),
    );
    std::fs::create_dir_all(tmp.join("root")).unwrap();
    let c = bare(&tmp.join("root")).with_exec_host(host(&tmp, false, Some(shell)));
    assert_eq!(
        send(&c, json!({"kind": "test_runner"})),
        json!({"ok": true, "testRunner": "none"})
    );
    assert_eq!(
        send(&c, json!({"kind": "exec", "command": "true"}))["exitCode"],
        0
    );
    assert_eq!(
        send(&c, json!({"kind": "lsp_diagnostics", "paths": ["a.md"]}))["serverKind"],
        "none"
    );
    let probes = std::fs::read_to_string(&count)
        .unwrap_or_default()
        .lines()
        .count();
    assert_eq!(probes, 1);
}

/// 샌드박스 켬 + 프로파일 없음(prepare 전) — 자식을 띄워야 할 때만 fail-closed(D-65).
#[test]
fn missing_profile_fails_closed_only_when_spawning() {
    let tmp = TmpDir::new();
    let root = tmp.join("root");
    write(&format!("{root}/py/conftest.py"), "");
    write(
        &format!("{root}/npm/package.json"),
        r#"{"scripts":{"test":"node t.js"}}"#,
    );
    write(&format!("{root}/b.py"), "x = 1\n");
    let c = bare(&root).with_exec_host(host(&tmp, true, None));
    // exec 와 같은 거절 모양(문구 + exitCode 126) — TS 별건 수정과 같다.
    let refused = |v: Value| {
        v["ok"] == false
            && v["exitCode"] == 126
            && v["error"]
                .as_str()
                .unwrap_or("")
                .starts_with(FAIL_CLOSED_HEAD)
    };
    assert!(refused(send(
        &c,
        json!({"kind": "test_runner", "path": "py"})
    )));
    assert!(refused(send(
        &c,
        json!({"kind": "lsp_diagnostics", "paths": ["b.py"]})
    )));
    assert_eq!(
        send(&c, json!({"kind": "test_runner", "path": "npm"})),
        json!({"ok": true, "testRunner": "npm"})
    );
    assert_eq!(
        send(&c, json!({"kind": "lsp_diagnostics", "paths": ["a.md"]})),
        json!({"ok": true, "diagnostics": [], "truncated": false, "serverKind": "none"})
    );
}

fn direct_env(tmp: &TmpDir) -> ToolEnv {
    ToolEnv {
        env: vec![("HOME".to_owned(), tmp.join("home"))],
        platform: Platform::Darwin,
        exec_path: "/usr/bin:/bin".to_owned(),
        sandbox: ToolSandbox::Off,
    }
}

/// 프로파일 없음 + python3 가 PATH 에 없음 — python3 를 찾기 전에 거절한다(TS #1745 는 감싸기가 먼저 던진다, 리뷰 M1).
/// "깨끗함/테스트 없음"으로 보이지 않게. 자식이 필요 없는 경우(npm·대상 파일 없음)는 그대로 답한다.
#[test]
fn missing_profile_is_refused_before_looking_for_python() {
    let tmp = TmpDir::new();
    write(&tmp.join("d/conftest.py"), "");
    write(&tmp.join("d/b.py"), "x = 1\n");
    write(
        &tmp.join("n/package.json"),
        r#"{"scripts":{"test":"node t.js"}}"#,
    );
    let tool = ToolEnv {
        exec_path: "/nonexistent-omk-path".to_owned(),
        sandbox: ToolSandbox::Missing,
        ..direct_env(&tmp)
    };
    let gate = FsGate::new(15_000);
    let rt = runtime();
    let refused =
        |r: Result<String, String>| r.err().is_some_and(|e| e.starts_with(FAIL_CLOSED_HEAD));
    let detect = |d: &str| {
        rt.block_on(omk_bridge_core::test_runner::detect(
            &tmp.join(d),
            &tool,
            &gate,
        ))
        .map(str::to_owned)
    };
    assert!(refused(detect("d")), "pytest 표식 + python3 없음");
    assert_eq!(detect("n"), Ok("npm".to_owned()));
    let py = vec![tmp.join("d/b.py")];
    let collect = rt.block_on(diagnostics::collect(
        &tmp.join("d"),
        &py,
        &tool,
        15_000,
        &gate,
    ));
    assert!(
        refused(collect.map(|c| c.server_kind.to_owned())),
        ".py + python3 없음"
    );
    let none = rt.block_on(diagnostics::collect(
        &tmp.join("d"),
        &[tmp.join("d/a.md")],
        &tool,
        15_000,
        &gate,
    ));
    assert_eq!(none.map(|c| c.server_kind), Ok("none"));
}

/// tsc 가 시간 제한을 넘거나 출력 상한(1MiB)을 넘으면 그때까지의 출력으로 해석하고 다음 프로젝트로 간다.
#[test]
fn slow_or_noisy_tsc_is_cut_and_parsed() {
    let tmp = TmpDir::new();
    let root = tmp.join("root");
    for p in ["p1", "p2", "p3", "p4"] {
        write(&format!("{root}/{p}/tsconfig.json"), "{}");
        write(&format!("{root}/{p}/a.ts"), "");
    }
    script(
        &format!("{root}/p1/node_modules/.bin/tsc"),
        "echo 'a.ts(1,1): error TS1: slow'\nexec /bin/sleep 30",
    );
    script(
        &format!("{root}/p2/node_modules/.bin/tsc"),
        "echo 'a.ts(2,1): error TS2: noisy'\nwhile :; do echo xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; done",
    );
    script(
        &format!("{root}/p3/node_modules/.bin/tsc"),
        "echo 'a.ts(3,1): error TS3: next'",
    );
    script(
        &format!("{root}/p4/node_modules/.bin/tsc"),
        "echo 'a.ts(4,1): error TS4: crashed'\nexit 134",
    );
    let paths: Vec<String> = ["p1", "p2", "p3", "p4"]
        .iter()
        .map(|p| format!("{root}/{p}/a.ts"))
        .collect();
    let t = Instant::now();
    let got = runtime()
        .block_on(diagnostics::collect(
            &root,
            &paths,
            &direct_env(&tmp),
            1_000,
            &FsGate::new(15_000),
        ))
        .unwrap();
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    let msgs: Vec<&str> = got.diagnostics.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(msgs, ["slow", "noisy", "next", "crashed"], "{got:?}");
    assert_eq!(got.server_kind, "tsc");
    // 끊기기 전에 나온 것은 전부가 아니다.
    assert!(got.truncated);
    let cut: Vec<(&str, &str)> = got
        .unchecked
        .iter()
        .map(|u| (u.path.as_str(), u.why.as_str()))
        .collect();
    assert_eq!(
        cut,
        [
            ("p1/tsconfig.json", "시간 안에 끝나지 않음, 나온 것은 일부"),
            ("p2/tsconfig.json", "출력이 너무 많아 끊음, 나온 것은 일부"),
            (
                "p4/tsconfig.json",
                "끝까지 돌지 못함, 종료 코드 134, 나온 것은 일부"
            ),
        ]
    );
}

/// 일부만 확인했으면 서버로 가는 목록이 비지 않는다 — 계약에서 빈 목록은 "도구가 돌았고 문제가 없었다" 이다.
#[test]
fn a_partial_check_is_not_clean() {
    const FOUND: &str = "echo 'a.ts(1,1): error TS2322: x'\nexit 2";
    const CONFIG: &str =
        "echo \"error TS18003: No inputs were found in config file '$PWD'.\"\nexit 2";
    const BAD_PY: &str = "case $4 in */b.py) exit 1;; esac";
    // (p1 의 tsc, p2 의 tsc, python3, 파일들) → (serverKind, 서버로 가는 목록, 확인하지 못한 자리)
    type Case<'a> = (
        [&'a str; 3],
        &'a [&'a str],
        &'a str,
        &'a [&'a str],
        &'a [&'a str],
    );
    let both: &[&str] = &["p1/a.ts", "p2/a.ts"];
    let cases: [Case; 9] = [
        // 모두 깨끗하다.
        (
            ["", "", ""],
            &["p1/a.ts", "p2/a.ts", "a.py"],
            "tsc+py_compile",
            &[],
            &[],
        ),
        // tsc 는 확인하지 못했는데 같은 요청의 .py 가 통과한다.
        (
            ["kill -9 $$", "", ""],
            &["p1/a.ts", "a.py"],
            "py_compile",
            &[
                "p1/tsconfig.json warning tsc 확인하지 못했다(중간에 죽음) — 오류가 없다는 뜻이 아니다",
            ],
            &["p1/tsconfig.json"],
        ),
        // 두 tsconfig 가운데 하나만 끝났다.
        (
            ["exit 1", "", ""],
            both,
            "tsc",
            &[
                "p1/tsconfig.json warning tsc 확인하지 못했다(끝까지 돌지 못함, 종료 코드 1) — 오류가 없다는 뜻이 아니다",
            ],
            &["p1/tsconfig.json"],
        ),
        // 설정 오류의 글에는 절대경로가 있다 — 번호만 보낸다.
        (
            ["", CONFIG, ""],
            both,
            "tsc",
            &[
                "p2/tsconfig.json warning tsc 확인하지 못했다(설정 오류 TS18003) — 오류가 없다는 뜻이 아니다",
            ],
            &["p2/tsconfig.json"],
        ),
        // tsconfig 가 없는 파일은 아무도 보지 않는다.
        (
            ["", "", ""],
            &["x.ts", "y.ts", "a.py"],
            "py_compile",
            &[
                "x.ts warning tsc 확인하지 못했다(가까운 tsconfig.json 이나 node_modules 의 typescript 가 없음, 외 1곳) — 오류가 없다는 뜻이 아니다",
            ],
            &["x.ts", "y.ts"],
        ),
        // .py 하나와 tsc 하나 — 도구마다 한 줄이다.
        (
            ["exit 1", "", BAD_PY],
            &["p1/a.ts", "p2/a.ts", "a.py", "b.py"],
            "tsc+py_compile",
            &[
                "p1/tsconfig.json warning tsc 확인하지 못했다(끝까지 돌지 못함, 종료 코드 1) — 오류가 없다는 뜻이 아니다",
                "b.py warning py_compile 확인하지 못했다(끝까지 돌지 못함, 종료 코드 1) — 오류가 없다는 뜻이 아니다",
            ],
            &["p1/tsconfig.json", "b.py"],
        ),
        // 진단이 하나라도 있으면 그것만 간다(계약의 `tsc-config-unreadable-one-of-two`).
        (
            ["exit 1", FOUND, ""],
            both,
            "tsc",
            &["p2/a.ts error tsc x"],
            &["p1/tsconfig.json"],
        ),
        // 종료 코드 2 인데 읽힌 줄이 없다 — 서버로는 계약의 `tsc-noise` 그대로 가고, 이 기기에서만 안다.
        (
            ["echo noise; exit 2", "", ""],
            both,
            "tsc",
            &[],
            &["p1/tsconfig.json"],
        ),
        // 아무것도 확인하지 못했다.
        (
            ["exit 1", "exit 1", ""],
            both,
            "none",
            &[],
            &["p1/tsconfig.json", "p2/tsconfig.json"],
        ),
    ];
    let tmp = TmpDir::new();
    let root = tmp.join("root");
    for p in ["p1", "p2"] {
        write(&format!("{root}/{p}/tsconfig.json"), "{}");
    }
    for ([p1, p2, py], files, kind, sent, missed) in cases {
        script(&format!("{root}/p1/node_modules/.bin/tsc"), p1);
        script(&format!("{root}/p2/node_modules/.bin/tsc"), p2);
        script(&tmp.join("bin/python3"), py);
        let paths: Vec<String> = files.iter().map(|f| format!("{root}/{f}")).collect();
        let mut env = direct_env(&tmp);
        env.exec_path = format!("{}:{}", tmp.join("bin"), env.exec_path);
        let gate = FsGate::new(15_000);
        let got = diagnostics::collect(&root, &paths, &env, 10_000, &gate);
        let got = runtime().block_on(got).unwrap();
        let at: Vec<&str> = got.unchecked.iter().map(|u| u.path.as_str()).collect();
        assert_eq!(at, missed, "{files:?}");
        let r = BridgeResult {
            tool: Some(Box::new(ToolOutput::Diagnostics {
                diagnostics: got.diagnostics,
                unchecked: got.unchecked,
                server_kind: got.server_kind,
            })),
            truncated: Some(got.truncated),
            ..BridgeResult::success()
        };
        let v = r.to_json();
        assert_eq!(v["serverKind"], kind, "{files:?}");
        assert_eq!(v["truncated"], false, "{files:?}");
        let text = |d: &serde_json::Value| {
            let of = |k: &str| d[k].as_str().unwrap_or_default().to_owned();
            [of("path"), of("severity"), of("source"), of("message")].join(" ")
        };
        let list: Vec<String> = v["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(text)
            .collect();
        assert_eq!(list, sent, "{files:?}");
        assert!(!v.to_string().contains(&root), "{v}");
    }
}

/// 검사를 마치지 못한 tsc 의 빈 결과는 "오류 없음"(`tsc`, 0건)이 아니라 검사하지 못한 것(`none`)이다. 글과 코드는 tsc 6.0.3 에서 쟀다.
#[test]
fn tsc_that_could_not_check_is_not_clean() {
    let types = "echo \"error TS2688: Cannot find type definition file for 'x'.\"\nexit 2";
    let unchecked = [
        "exec /bin/sleep 30",
        "kill -9 $$",
        "echo 'env: node: No such file or directory' >&2\nexit 127",
        "echo 'Error: Cannot find module' >&2\nexit 1",
        types,
    ];
    let found = "echo 'a.ts(1,1): error TS2322: x'\nexit 2";
    let done = [("exit 0", 0), (found, 1)];
    let tmp = TmpDir::new();
    let root = tmp.join("root");
    write(&format!("{root}/tsconfig.json"), "{}");
    write(&format!("{root}/a.ts"), "");
    let tsc = format!("{root}/node_modules/.bin/tsc");
    let run = || {
        let (paths, env) = ([format!("{root}/a.ts")], direct_env(&tmp));
        let gate = FsGate::new(15_000);
        let got = diagnostics::collect(&root, &paths, &env, 1_000, &gate);
        let got = runtime().block_on(got).unwrap();
        (got.server_kind, got.diagnostics.len())
    };
    for body in unchecked {
        script(&tsc, body);
        assert_eq!(run(), ("none", 0), "{body}");
    }
    for (body, n) in done {
        script(&tsc, body);
        assert_eq!(run(), ("tsc", n), "{body}");
    }
    // 띄울 수 없는 파일.
    std::fs::write(&tsc, "\0").unwrap();
    assert_eq!(run(), ("none", 0));
}

/// 민감 파일 표는 모두 ASCII 다 — ASCII 대소문자 무시가 JS `u` 없는 `i` 와 같다는 전제(D-60). 비ASCII 가 들어오면 설계로 되돌린다.
#[test]
fn secret_table_is_ascii() {
    for g in CODE_NAV_EXCLUDED_FILES {
        assert!(g.is_ascii(), "{g:?}");
    }
}
