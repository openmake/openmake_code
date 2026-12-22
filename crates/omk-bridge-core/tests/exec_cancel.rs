//! 확인 창이 떠 있는 동안 취소된 exec — 그 작업이 끝났거나(`task_end`) 연결이 끊겼다. 늦게 허용해도 실행하지 않고 일괄 승인도 남기지 않는다.
//! 응답은 만료와 같은 값이다(TS `core.test.ts` 와 같은 규칙). 명령은 bash 와 cmd.exe 가 똑같이 읽는 것만 쓴다(두 OS 에서 돈다).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::join;
use omk_bridge_core::constants::EXEC_TIMEOUT_MS;
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::msg::BridgeMsg;
use omk_bridge_core::platform::Platform;
use serde_json::{Value, json};
use support::{TmpDir, runtime, shell_env};
use tokio::sync::{Notify, oneshot};

const TASK: &str = "task-cancel-1";

#[derive(Default)]
struct Questions {
    open: Mutex<Vec<oneshot::Sender<ConfirmAnswer>>>,
    asked: Notify,
}

struct Fixture {
    tmp: TmpDir,
    core: BridgeCore,
    questions: Arc<Questions>,
    /// 일괄 승인 변화 알림 수.
    changes: Arc<AtomicUsize>,
}

/// 확인 창은 시험이 답할 때까지 떠 있는다. `bulk` 는 일괄 승인을 받는 호스트(exec 샌드박스가 켜진 macOS)다.
fn fixture(bulk: bool) -> Fixture {
    let tmp = TmpDir::new();
    let questions = Arc::new(Questions::default());
    let changes = Arc::new(AtomicUsize::new(0));
    let (q, c) = (Arc::clone(&questions), Arc::clone(&changes));
    let host = ExecHost {
        confirm: Box::new(move |_| {
            let (tx, rx) = oneshot::channel();
            q.open.lock().unwrap().push(tx);
            q.asked.notify_one();
            Box::pin(async move { rx.await.unwrap_or(ConfirmAnswer::No) })
        }),
        env: shell_env(&tmp),
        home: tmp.path.clone(),
        platform: if cfg!(windows) && !bulk {
            Platform::Win32
        } else {
            Platform::Darwin
        },
        sandbox_enabled: bulk,
        sandbox_profile_dir: tmp.join("prof"),
        auto_approve_all: false,
        on_auto_approve_change: Some(Box::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        })),
        exec_timeout_ms: EXEC_TIMEOUT_MS,
    };
    let opts = BridgeCoreOptions {
        folder: tmp.path.clone(),
        fs_timeout_ms: 15_000,
        on_task_end: None,
    };
    Fixture {
        core: BridgeCore::new(opts).unwrap().with_exec_host(host),
        tmp,
        questions,
        changes,
    }
}

/// 실행되면 연결 폴더에 `ran.txt` 가 생긴다.
fn exec(task: Option<&str>) -> BridgeMsg {
    BridgeMsg::from_json(
        &json!({"kind": "exec", "command": "echo x> ran.txt", "taskId": task, "reqId": "r-1"}),
    )
}

fn task_end(task: Option<&str>) -> BridgeMsg {
    BridgeMsg::from_json(&json!({"kind": "task_end", "taskId": task}))
}

impl Fixture {
    /// exec 하나를 보내고, 확인 창이 뜬 뒤 `meanwhile` 을 하고, 답한다.
    async fn ask(
        &self,
        m: &BridgeMsg,
        answer: ConfirmAnswer,
        meanwhile: impl AsyncFnOnce(&BridgeCore),
    ) -> Value {
        let user = async {
            self.questions.asked.notified().await;
            meanwhile(&self.core).await;
            let tx = self.questions.open.lock().unwrap().pop().unwrap();
            tx.send(answer).unwrap();
        };
        join(self.core.handle_exec(m), user).await.0.to_json()
    }

    fn ran(&self) -> bool {
        std::path::Path::new(&self.tmp.join("ran.txt")).exists()
    }

    fn bulk(&self) -> (usize, usize) {
        let changes = self.changes.load(Ordering::SeqCst);
        (self.core.auto_approved_count(), changes)
    }
}

fn abandoned() -> Value {
    json!({"ok": false, "error": "만료된 요청이라 실행하지 않았습니다", "rejected": "expired"})
}

async fn end(core: &BridgeCore, task: Option<&str>) {
    let got = core.handle_exec(&task_end(task)).await.to_json();
    assert_eq!(got, json!({"ok": true}));
}

/// 작업이 끝난 뒤의 허용 — 'all' 이면 일괄 승인도 등록하지 않고 변화를 알리지 않는다(만료만 된 경우와 다르다).
#[test]
fn an_ended_task_cancels_its_question() {
    for (answer, bulk) in [
        (ConfirmAnswer::Yes, false),
        (ConfirmAnswer::All, false),
        (ConfirmAnswer::All, true),
    ] {
        let f = fixture(bulk);
        let got = runtime().block_on(f.ask(&exec(Some(TASK)), answer, async |c| {
            end(c, Some(TASK)).await;
        }));
        assert_eq!(
            (got, f.ran(), f.bulk()),
            (abandoned(), false, (0, 0)),
            "{answer:?} {bulk}"
        );
    }
}

/// 연결이 끊기면 작업이 없는 요청까지 모두 취소한다.
#[test]
fn a_lost_connection_cancels_every_question() {
    for (task, answer, bulk) in [
        (None, ConfirmAnswer::Yes, false),
        (Some(TASK), ConfirmAnswer::Yes, false),
        (Some(TASK), ConfirmAnswer::All, true),
    ] {
        let f = fixture(bulk);
        let got = runtime().block_on(f.ask(&exec(task), answer, async |c| {
            c.cancel_pending_execs();
        }));
        assert_eq!(
            (got, f.ran(), f.bulk()),
            (abandoned(), false, (0, 0)),
            "{task:?} {answer:?}"
        );
    }
}

/// 거부는 취소됐어도 거부다 — 종전 응답 그대로.
#[test]
fn a_refusal_stays_a_refusal() {
    let f = fixture(false);
    let got = runtime().block_on(f.ask(&exec(Some(TASK)), ConfirmAnswer::No, async |c| {
        end(c, Some(TASK)).await;
        c.cancel_pending_execs();
    }));
    let want = json!({"ok": false, "error": "사용자가 명령 실행을 거부했습니다", "exitCode": 126});
    assert_eq!((got, f.ran()), (want, false));
}

/// 다른 작업의 끝, 작업 번호가 없는 `task_end`, 작업 번호가 없는 exec 는 서로 상관없다.
#[test]
fn only_the_same_task_is_cancelled() {
    for (asked, ended) in [
        (Some(TASK), Some("task-other")),
        (Some(TASK), None),
        (None, Some(TASK)),
        (None, None),
    ] {
        let f = fixture(false);
        let got = runtime().block_on(f.ask(&exec(asked), ConfirmAnswer::Yes, async |c| {
            end(c, ended).await;
        }));
        assert_eq!(
            (&got["ok"], &got["exitCode"], f.ran()),
            (&json!(true), &json!(0), true),
            "{asked:?} {ended:?}: {got}"
        );
    }
}

/// 취소는 요청마다다 — 뒤에 온 요청은 같은 작업이어도 그대로 묻고 실행하고, 'all' 도 받는다.
#[test]
fn later_requests_of_the_same_task_are_untouched() {
    let rt = runtime();
    let f = fixture(false);
    rt.block_on(async {
        let m = exec(Some(TASK));
        end(&f.core, Some(TASK)).await;
        f.core.cancel_pending_execs();
        let got = f.ask(&m, ConfirmAnswer::Yes, async |_| {}).await;
        assert_eq!((&got["exitCode"], f.ran()), (&json!(0), true), "{got}");
    });
    let f = fixture(true);
    rt.block_on(async {
        end(&f.core, Some(TASK)).await;
        f.ask(&exec(Some(TASK)), ConfirmAnswer::All, async |_| {})
            .await;
        assert_eq!(f.bulk(), (1, 1));
    });
}

/// 도착만 하고 아직 묻지 않은 요청도 취소된다. 먼저 도착한 `task_end` 는 늦게 처리돼도 뒤에 온 요청을 건드리지 않는다.
#[test]
fn order_of_arrival_decides() {
    let rt = runtime();
    for (exec_first, want_ran) in [(true, false), (false, true)] {
        let f = fixture(false);
        let (m, e) = (exec(Some(TASK)), task_end(Some(TASK)));
        let got = rt.block_on(async {
            let (first, second) = if exec_first {
                (f.core.arrive(&m), f.core.arrive(&e))
            } else {
                (f.core.arrive(&e), f.core.arrive(&m))
            };
            let (exec_ticket, end_ticket) = if exec_first {
                (first, second)
            } else {
                (second, first)
            };
            f.core.handle_arrived(&e, &end_ticket).await;
            let user = async {
                f.questions.asked.notified().await;
                let tx = f.questions.open.lock().unwrap().pop().unwrap();
                tx.send(ConfirmAnswer::Yes).unwrap();
            };
            join(f.core.handle_arrived(&m, &exec_ticket), user).await.0
        });
        assert_eq!(f.ran(), want_ran, "{exec_first}: {:?}", got.to_json());
    }
}
