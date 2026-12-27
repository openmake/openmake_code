//! 명령이 거절되면 이 기기의 사용자에게도 까닭이 보이고, 소켓이 끊겼다 저절로 다시 붙어도 거절은 이어진다(Linux, bwrap 이 도는 PC).
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;

use omk_bridge_conn::connection::BridgeConnection;
use omk_bridge_core::constants::EXEC_TIMEOUT_MS;
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::platform::Platform;
use serde_json::{Value, json};
use support::fake::{ServerOpts, pair, record_into};
use support::scenario::{Env, options};
use support::tmp::TmpDir;

#[test]
fn the_user_is_told_and_a_dropped_socket_does_not_lift_it() {
    // `/tmp` 는 샌드박스가 통째로 가린다.
    let base = format!(
        "{}/omk-caution-{}",
        env!("CARGO_TARGET_TMPDIR"),
        std::process::id()
    );
    let (home, root) = (format!("{base}/home"), format!("{base}/root"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    let git = std::process::Command::new("git")
        .args(["init", "-q", &root])
        .status();
    assert!(git.unwrap().success());
    let host = ExecHost {
        confirm: Box::new(|_| Box::pin(async { ConfirmAnswer::Yes })),
        env: vec![
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("HOME".to_owned(), home.clone()),
            ("SHELL".to_owned(), "/bin/sh".to_owned()),
        ],
        home,
        platform: Platform::Linux,
        sandbox_enabled: false,
        sandbox_profile_dir: format!("{base}/prof"),
        auto_approve_all: false,
        on_auto_approve_change: None,
        exec_timeout_ms: EXEC_TIMEOUT_MS,
    };
    let opts = BridgeCoreOptions {
        folder: root,
        fs_timeout_ms: 15_000,
        on_task_end: None,
    };
    let core = Arc::new(BridgeCore::new(opts).unwrap().with_exec_host(host));
    // 샌드박스 준비는 실제 시간으로 돈다.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let run = async {
        let (connector, server) = pair(ServerOpts::default());
        let e = Env {
            tmp: TmpDir::new(),
            core,
            server,
            connector,
        };
        let mut o = options(&e);
        let rec = record_into(&mut o);
        let conn = BridgeConnection::new(o);
        conn.connect();
        rec.until("연결됨", |r| r.has_code("connected")).await;
        if !e.core.uses_bwrap() {
            println!("SKIP(bwrap): 이 PC 에서 bwrap 이 돌지 않는다");
            return;
        }
        let exec = |command: &str, id: &str| {
            let req = json!({"type": "bridge_exec", "kind": "exec", "command": command, "taskId": "t", "reqId": id});
            e.server.send_text(req.to_string());
        };
        let cautions = |r: &support::fake::Record| {
            let all = r.statuses.iter().filter(|s| s.code.as_str() == "caution");
            all.map(|s| s.text.clone()).collect::<Vec<_>>()
        };
        exec("echo ran", "r-0");
        e.server
            .state
            .until("첫 결과", |s| s.count("bridge_result") == 1)
            .await;
        assert_eq!(rec.read(cautions), Vec::<String>::new());
        exec("echo ../evil > .git/commondir", "r-1");
        rec.until("알림", |r| cautions(r).len() == 1).await;
        assert!(rec.read(cautions)[0].contains("commondir"));
        exec("echo ran", "r-2");
        e.server
            .state
            .until("거절", |s| s.count("bridge_result") == 3)
            .await;
        e.server.drop_all();
        // 다시 붙으면 상태 줄이 바뀌므로 한 번 더 알린다.
        rec.until("다시 붙어도", |r| cautions(r).len() == 2).await;
        exec("echo ran", "r-3");
        e.server
            .state
            .until("또 거절", |s| s.count("bridge_result") == 4)
            .await;
        let refused = e.server.state.read(|s| {
            let done = s.frames.iter().filter(|f| f["type"] == "bridge_result");
            done.filter(|f| f["result"]["ok"] == false)
                .cloned()
                .collect::<Vec<Value>>()
        });
        assert_eq!(refused.len(), 2, "{refused:?}");
        assert_eq!(rec.read(cautions).len(), 2);
        drop(conn);
    };
    // `until` 의 한도는 멈춘 시계 기준이라 실제 시간으로 도는 여기서는 한 시간이다.
    let limit = std::time::Duration::from_secs(60);
    let done = rt.block_on(async { tokio::time::timeout(limit, run).await });
    done.expect("시간 안에 끝나지 않았다");
    let _ = std::fs::remove_dir_all(&base);
}
