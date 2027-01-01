//! 파일 kind 시간 제한 — fixture 로 나타낼 수 없는 것(실제로 블록되는 FS 호출).
//!
//! 아무것도 쓰지 않는 FIFO 를 `read` 하면 영영 블록된다(외장 볼륨 권한 미결과 같은 꼴). 시계는 멈춰 있고 시험이
//! 넘긴다 — 기계가 느려도 시간 초과가 먼저 오지 않는다.
// Unix 전용 — 막히는 읽기를 FIFO 로 만든다.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::fs::{File, OpenOptions};
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::Duration;

use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::msg::{BridgeMsg, BridgeResult};
use serde_json::{Value, json};
use support::TmpDir;
use tokio::task::JoinHandle;

const TIMEOUT_MS: u64 = 300;
const TIMEOUT_TEXT: &str =
    "시간 초과 (0s) — 폴더 접근이 차단됐을 수 있습니다(디스크 접근 권한 확인)";

/// 시계가 멈춘 런타임. 블록된 읽기가 있는 동안에는 저절로 넘어가지도 않는다.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap()
}

fn core_at(dir: &str) -> Arc<BridgeCore> {
    let opts = BridgeCoreOptions {
        folder: dir.to_owned(),
        fs_timeout_ms: TIMEOUT_MS,
        on_task_end: None,
    };
    Arc::new(BridgeCore::new(opts).unwrap())
}

fn msg(v: Value) -> BridgeMsg {
    BridgeMsg::from_json(&v)
}

fn timed_out(label: &str) -> Value {
    json!({"ok": false, "error": format!("{label} {TIMEOUT_TEXT}")})
}

/// `dir` 에 FIFO `name` 을 만들고 읽는다. 그 읽기가 자리를 쥔 채 멈춘 뒤에 돌아온다 — 쓰는 쪽 열기는 읽는 쪽이 열 때
/// 끝난다. 돌려준 `File` 을 버리면 읽기가 풀린다. 런타임은 버려질 때 블록된 스레드를 기다리므로 `File` 을 런타임보다
/// 뒤에 선언해 먼저 버려지게 한다.
async fn stuck_read(
    core: &Arc<BridgeCore>,
    dir: &str,
    name: &str,
) -> (JoinHandle<BridgeResult>, File) {
    let path = format!("{dir}/{name}");
    let made = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success(), "mkfifo {path}");
    let (tx, rx) = channel();
    std::thread::spawn(move || tx.send(OpenOptions::new().write(true).open(path)));

    let core = Arc::clone(core);
    let m = msg(json!({"kind": "read", "path": name}));
    let read = tokio::spawn(async move { core.handle_exec(&m).await });
    loop {
        if let Ok(held) = rx.try_recv() {
            return (read, held.unwrap());
        }
        assert!(!read.is_finished(), "읽기가 멈추지 않고 끝났다");
        std::thread::sleep(Duration::from_millis(1));
        tokio::task::yield_now().await;
    }
}

/// 시간 제한을 넘겨 가며 답을 받는다.
async fn answer_after_timeout(asked: JoinHandle<BridgeResult>) -> Value {
    while !asked.is_finished() {
        tokio::time::advance(Duration::from_millis(TIMEOUT_MS)).await;
    }
    asked.await.unwrap().to_json()
}

/// ① 블록된 read 는 시간 초과로 끝나고 ② 그동안 다른 read 는 정상 처리된다.
#[test]
fn blocked_read_times_out_while_other_requests_proceed() {
    let tmp = TmpDir::new();
    std::fs::write(tmp.join("hello.txt"), "world").unwrap();
    let core = core_at(&tmp.path);
    let rt = runtime();

    let (blocked, _held) = rt.block_on(stuck_read(&core, &tmp.path, "pipe"));
    let normal = rt.block_on(core.handle_exec(&msg(json!({"kind": "read", "path": "hello.txt"}))));
    assert_eq!(normal.to_json(), json!({"ok": true, "content": "world"}));
    assert!(!blocked.is_finished());

    assert_eq!(
        rt.block_on(answer_after_timeout(blocked)),
        timed_out("read")
    );
}

/// ③ 블록 4개(동시 작업 상한)를 넘는 요청은 시작하지 않고 시간 초과로 끝나며, 블록이 풀린 뒤에도
/// 그 요청의 부작용(write)이 일어나지 않는다. ④ 다른 코어(연결 폴더)는 영향이 없다.
#[test]
fn requests_beyond_the_concurrency_cap_never_start_and_other_cores_are_unaffected() {
    let tmp = TmpDir::new();
    let dir_a = tmp.join("a");
    std::fs::create_dir(&dir_a).unwrap();
    std::fs::create_dir(tmp.join("b")).unwrap();
    std::fs::write(tmp.join("b/hello.txt"), "world").unwrap();
    let core_a = core_at(&dir_a);
    let core_b = core_at(&tmp.join("b"));
    let rt = runtime();

    let (blocked, held): (Vec<_>, Vec<_>) = (0..4)
        .map(|i| rt.block_on(stuck_read(&core_a, &dir_a, &format!("pipe{i}"))))
        .unzip();
    let fifth = {
        let core = Arc::clone(&core_a);
        let m = msg(json!({"kind": "write", "path": "late.txt", "contentB64": "bGF0ZQ=="}));
        rt.spawn(async move { core.handle_exec(&m).await })
    };

    let other = rt.block_on(core_b.handle_exec(&msg(json!({"kind": "read", "path": "hello.txt"}))));
    assert_eq!(other.to_json(), json!({"ok": true, "content": "world"}));
    assert!(!fifth.is_finished(), "자리가 없는데 끝났다");

    // 첫 관문에서 자리를 얻지 못했다.
    assert_eq!(
        rt.block_on(answer_after_timeout(fifth)),
        timed_out("실행 폴더 확인")
    );
    for read in blocked {
        assert_eq!(rt.block_on(answer_after_timeout(read)), timed_out("read"));
    }

    // 블록이 풀리면 자리가 돌아온다. 런타임이 닫힐 때까지도 다섯째 write 는 일어나지 않는다.
    drop(held);
    let probe = rt.block_on(core_a.handle_exec(&msg(json!({"kind": "list"}))));
    assert!(probe.ok, "{probe:?}");
    drop(rt);
    assert!(
        std::fs::metadata(tmp.join("a/late.txt")).is_err(),
        "시간 초과로 답한 write 가 나중에 실행됐다"
    );
}
