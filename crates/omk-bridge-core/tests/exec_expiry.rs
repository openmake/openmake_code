//! 확인이 끝난 뒤의 만료 재확인 — 확인 창에는 시간 제한이 없어서, 떠 있는 동안 서버가 포기한 요청이 늦은 `y` 로 실행되면 안 된다.
//! 도착 때의 만료(`request_guard`)와 같은 조건·같은 응답이다. 명령은 bash 와 cmd.exe 가 똑같이 읽는 것만 쓴다(두 OS 에서 돈다).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use omk_bridge_core::constants::{EXEC_TIMEOUT_MS, EXPIRY_SKEW_TOLERANCE_MS};
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::msg::BridgeMsg;
use omk_bridge_core::platform::Platform;
use omk_bridge_core::request_guard::{RequestGuard, wall_clock_ms};
use serde_json::{Value, json};
use support::{TmpDir, runtime};

/// 넉넉한 여유(ms) — 느린 러너에서도 판정이 뒤집히지 않는다.
const MARGIN_MS: u64 = 60_000;

struct Fixture {
    tmp: TmpDir,
    core: BridgeCore,
    asked: Arc<AtomicUsize>,
}

/// Windows 는 cmd.exe 를 찾을 값(ComSpec·SystemRoot)이 있어야 한다. Unix 는 사용자의 셸 설정을 읽지 않게 고정한다.
fn child_env(tmp: &TmpDir) -> Vec<(String, String)> {
    if cfg!(windows) {
        return std::env::vars().collect();
    }
    [
        ("PATH", "/usr/bin:/bin"),
        ("HOME", tmp.path.as_str()),
        ("SHELL", "/bin/sh"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .to_vec()
}

/// 실행되면 연결 폴더에 `ran.txt` 가 생긴다.
fn request(expires_at: Value) -> BridgeMsg {
    BridgeMsg::from_json(
        &json!({"kind": "exec", "command": "echo x> ran.txt", "taskId": "task-late", "reqId": "r-late", "expiresAt": expires_at}),
    )
}

/// 확인 창은 `answer` 로 답한다. `until_ms` 가 있으면 벽시계가 그 시각을 지날 때까지 떠 있는다.
fn fixture(
    answer: ConfirmAnswer,
    until_ms: Option<u64>,
    tweak: impl FnOnce(&mut ExecHost),
) -> Fixture {
    let tmp = TmpDir::new();
    let asked = Arc::new(AtomicUsize::new(0));
    let n = Arc::clone(&asked);
    let mut host = ExecHost {
        confirm: Box::new(move |_| {
            n.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                while until_ms.is_some_and(|t| wall_clock_ms() <= t) {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                answer
            })
        }),
        env: child_env(&tmp),
        home: tmp.path.clone(),
        platform: if cfg!(windows) {
            Platform::Win32
        } else {
            Platform::Darwin
        },
        sandbox_enabled: false,
        sandbox_profile_dir: tmp.join("prof"),
        auto_approve_all: false,
        on_auto_approve_change: None,
        exec_timeout_ms: EXEC_TIMEOUT_MS,
    };
    tweak(&mut host);
    let opts = BridgeCoreOptions {
        folder: tmp.path.clone(),
        fs_timeout_ms: 15_000,
        on_task_end: None,
    };
    let core = BridgeCore::new(opts).unwrap().with_exec_host(host);
    Fixture { tmp, core, asked }
}

impl Fixture {
    fn send(&self, m: &BridgeMsg) -> Value {
        runtime().block_on(self.core.handle_exec(m)).to_json()
    }

    fn ran(&self) -> bool {
        std::path::Path::new(&self.tmp.join("ran.txt")).exists()
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

fn expired_result() -> Value {
    json!({"ok": false, "error": "만료된 요청이라 실행하지 않았습니다", "rejected": "expired"})
}

/// 도착했을 때는 유효했고 확인 창이 떠 있는 동안 만료됐다 — `y` 를 눌러도 실행하지 않고, 도착 때 만료와 같은 값을 돌려준다.
#[test]
fn a_request_that_expired_while_asking_does_not_run() {
    let deadline = wall_clock_ms() + 1_000;
    let m = request(json!(deadline - EXPIRY_SKEW_TOLERANCE_MS));
    let mut guard = RequestGuard::new();
    assert_eq!(guard.check(&m, deadline), None, "도착 때는 유효하다");
    let f = fixture(ConfirmAnswer::Yes, Some(deadline), |_| {});
    let got = f.send(&m);
    assert_eq!((got, f.asked(), f.ran()), (expired_result(), 1, false));
    let late = RequestGuard::new().check(&m, wall_clock_ms()).unwrap();
    assert_eq!(late.to_json(), expired_result(), "도착 때 만료와 같은 응답");
}

/// 만료 전·시계 오차 허용 폭 안·만료 시각 없음(옛 서버)·수가 아닌 값은 허용하면 그대로 실행한다.
#[test]
fn a_request_that_is_still_valid_runs() {
    let now = wall_clock_ms();
    for exp in [
        json!(now + MARGIN_MS),
        json!(now - EXPIRY_SKEW_TOLERANCE_MS + MARGIN_MS),
        Value::Null,
        json!("soon"),
    ] {
        let f = fixture(ConfirmAnswer::Yes, None, |_| {});
        let got = f.send(&request(exp.clone()));
        assert_eq!(
            (&got["ok"], &got["exitCode"]),
            (&json!(true), &json!(0)),
            "{exp}: {got}"
        );
        assert_eq!((f.asked(), f.ran()), (1, true), "{exp}");
    }
}

fn long_expired() -> BridgeMsg {
    request(json!(
        wall_clock_ms() - EXPIRY_SKEW_TOLERANCE_MS - MARGIN_MS
    ))
}

/// 거부는 만료됐어도 거부다 — 종전 응답 그대로.
#[test]
fn a_refusal_stays_a_refusal() {
    let f = fixture(ConfirmAnswer::No, None, |_| {});
    let want = json!({"ok": false, "error": "사용자가 명령 실행을 거부했습니다", "exitCode": 126});
    assert_eq!((f.send(&long_expired()), f.ran()), (want, false));
}

/// 'all' 은 이 명령만 거절하고 일괄 승인은 남긴다 — 고른 뜻(이 작업의 나머지 명령)은 그대로다. 만료는 프로파일이 없다는
/// 거절(fail-closed, 여기서는 준비를 부르지 않아 프로파일이 없다)보다 먼저다.
#[test]
fn all_keeps_the_bulk_approval() {
    let f = fixture(ConfirmAnswer::All, None, |h| {
        h.platform = Platform::Darwin;
        h.sandbox_enabled = true;
    });
    assert_eq!((f.send(&long_expired()), f.asked()), (expired_result(), 1));
    assert_eq!(f.core.auto_approved_count(), 1);
    assert_eq!(
        (f.send(&long_expired()), f.asked()),
        (expired_result(), 1),
        "일괄 승인으로 묻지 않은 요청도 같다"
    );
}

/// 묻지 않는 경로(자동 승인 옵션)도 가르지 않는다.
#[test]
fn auto_approved_requests_are_checked_too() {
    let f = fixture(ConfirmAnswer::No, None, |h| h.auto_approve_all = true);
    assert_eq!(
        (f.send(&long_expired()), f.asked(), f.ran()),
        (expired_result(), 0, false)
    );
}
