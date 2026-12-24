//! 연결 폴더 자신이 바뀐 뒤의 요청과, 확인 창에 넘기는 "가두는가"(TS `scoped-file.test.ts`·`confirm-confined.test.ts` 의 코어 수준).
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::{Arc, Mutex};

use omk_bridge_core::constants::{EXEC_TIMEOUT_MS, FOLDER_MOVED_ERROR};
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::msg::BridgeMsg;
use omk_bridge_core::platform::Platform;
use serde_json::{Value, json};
use support::{TmpDir, runtime};

/// 연결 폴더 `root`. 돌려주는 목록은 물을 때마다의 `confined`.
fn core(tmp: &TmpDir, sandbox: bool, opt_out: bool) -> (BridgeCore, Arc<Mutex<Vec<bool>>>) {
    std::fs::create_dir_all(tmp.join("home")).unwrap();
    std::fs::create_dir_all(tmp.join("root")).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    let var = |k: &str, v: &str| (k.to_owned(), v.to_owned());
    let mut env = vec![
        var("PATH", "/usr/bin:/bin"),
        var("HOME", &tmp.join("home")),
        var("SHELL", "/bin/sh"),
    ];
    if opt_out {
        env.push(var("OMK_BRIDGE_SANDBOX", "0"));
    }
    let host = ExecHost {
        confirm: Box::new(move |r| {
            seen.lock().unwrap().push(r.confined);
            Box::pin(async { ConfirmAnswer::Yes })
        }),
        env,
        home: tmp.join("home"),
        platform: if cfg!(target_os = "macos") {
            Platform::Darwin
        } else {
            Platform::Linux
        },
        sandbox_enabled: sandbox,
        sandbox_profile_dir: tmp.join("prof"),
        auto_approve_all: false,
        on_auto_approve_change: None,
        exec_timeout_ms: EXEC_TIMEOUT_MS,
    };
    let opts = BridgeCoreOptions {
        folder: tmp.join("root"),
        fs_timeout_ms: 15_000,
        on_task_end: None,
    };
    let core = BridgeCore::new(opts).unwrap().with_exec_host(host);
    runtime().block_on(core.prepare());
    (core, asked)
}

fn send(c: &BridgeCore, msg: Value) -> Value {
    runtime()
        .block_on(c.handle_exec(&BridgeMsg::from_json(&msg)))
        .to_json()
}

/// 연결 폴더를 비켜 놓고 다른 곳을 가리키는 심링크를 두면 어느 kind 도 그 너머를 폴더로 알지 않는다. 종료 알림은 지나간다.
#[test]
fn a_folder_that_became_a_link_is_refused() {
    let tmp = TmpDir::new();
    let (c, asked) = core(&tmp, false, true);
    std::fs::create_dir(tmp.join("out")).unwrap();
    std::fs::write(tmp.join("out/s.txt"), "OUTSIDE").unwrap();
    std::fs::rename(tmp.join("root"), tmp.join("old")).unwrap();
    std::os::unix::fs::symlink(tmp.join("out"), tmp.join("root")).unwrap();
    for m in [
        json!({"kind": "list"}),
        json!({"kind": "read", "path": "s.txt"}),
        json!({"kind": "write", "path": "new", "contentB64": "eA=="}),
        json!({"kind": "delete", "path": "s.txt"}),
        json!({"kind": "exec", "command": "touch ran"}),
        json!({"kind": "worktree", "op": "status", "taskId": "t1"}),
    ] {
        let r = send(&c, m.clone());
        assert_eq!(
            (&r["ok"], &r["error"]),
            (&json!(false), &json!(FOLDER_MOVED_ERROR)),
            "{m}"
        );
    }
    assert_eq!(*asked.lock().unwrap(), [false; 0], "묻기 전에 거절한다");
    let left: Vec<_> = std::fs::read_dir(tmp.join("out")).unwrap().collect();
    assert_eq!(left.len(), 1);
    assert_eq!(
        send(&c, json!({"kind": "task_end", "taskId": "t1"}))["ok"],
        true
    );
}

/// 같은 자리에 다시 만든 폴더(레포를 새로 받은 것 등)는 종전처럼 쓴다. 없어진 동안은 그 요청의 오류다.
#[test]
fn a_folder_made_again_works_as_before() {
    let tmp = TmpDir::new();
    let (c, _) = core(&tmp, false, true);
    std::fs::remove_dir_all(tmp.join("root")).unwrap();
    let gone = send(&c, json!({"kind": "read", "path": "a.txt"}));
    assert_eq!(gone["ok"], false);
    assert_ne!(gone["error"], FOLDER_MOVED_ERROR);
    std::fs::create_dir(tmp.join("root")).unwrap();
    let w = send(
        &c,
        json!({"kind": "write", "path": "a.txt", "contentB64": "eA=="}),
    );
    assert_eq!(w["ok"], true, "{w}");
    let r = send(&c, json!({"kind": "read", "path": "a.txt"}));
    assert_eq!(r["content"], "x", "{r}");
}

/// 확인 창에 실제로 가두는지를 넘긴다 — 껐으면 거짓, macOS 는 참, Linux 는 bwrap 이 돌 때만.
#[test]
fn the_question_says_whether_the_command_is_confined() {
    let ask = |sandbox: bool, opt_out: bool| {
        let tmp = TmpDir::new();
        let (c, asked) = core(&tmp, sandbox, opt_out);
        let r = send(&c, json!({"kind": "exec", "command": "true"}));
        assert_eq!(r["exitCode"], 0, "{r}");
        let asked = asked.lock().unwrap().clone();
        (asked, c.uses_bwrap())
    };
    assert_eq!(ask(false, true), (vec![false], false));
    let mac = cfg!(target_os = "macos");
    let (asked, bwrap) = ask(mac, false);
    assert_eq!(asked, [mac || bwrap]);
}
