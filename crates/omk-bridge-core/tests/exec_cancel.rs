//! 확인 창이 떠 있는 동안 취소된 exec — 그 작업이 끝났거나(`task_end`) 연결이 끊겼다. 늦게 허용해도 실행하지 않고 일괄 승인도 남기지 않는다.
//! 응답은 만료와 같은 값이고, 물어서 허용받은 것이면 호스트에 알린다(TS `core.test.ts` 와 같은 규칙). 명령은 bash 와 cmd.exe 가 똑같이 읽는 것만 쓴다(두 OS 에서 돈다).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::join;
use omk_bridge_core::constants::{EXEC_TIMEOUT_MS, EXPIRY_SKEW_TOLERANCE_MS};
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::msg::BridgeMsg;
use omk_bridge_core::platform::Platform;
use omk_bridge_core::request_guard::wall_clock_ms;
use serde_json::{Value, json};
use support::{TmpDir, runtime, shell_env};
use tokio::sync::oneshot::error::TryRecvError;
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
    /// `on_exec_abandoned` 가 받은 글과, 그때 코어가 아직 정하지 않았는가(`ConfirmRequest::settled` 가 열려 있는가).
    told: Arc<Mutex<Vec<(String, bool)>>>,
    /// 마지막 확인 창의 `settled`.
    settled: Settled,
}

type Settled = Arc<Mutex<Option<oneshot::Receiver<()>>>>;

/// 코어가 아직 정하지 않았다.
fn deciding(s: &Settled) -> bool {
    let mut s = s.lock().unwrap();
    matches!(s.as_mut().unwrap().try_recv(), Err(TryRecvError::Empty))
}

/// 확인 창은 시험이 답할 때까지 떠 있는다. `bulk` 는 일괄 승인을 받는 호스트(exec 샌드박스가 켜진 macOS)다.
fn fixture(bulk: bool) -> Fixture {
    fixture_with(bulk, |_| {})
}

fn fixture_with(bulk: bool, tweak: impl FnOnce(&mut ExecHost)) -> Fixture {
    let tmp = TmpDir::new();
    let questions = Arc::new(Questions::default());
    let changes = Arc::new(AtomicUsize::new(0));
    let (told, settled) = (Arc::default(), Settled::default());
    let (q, c) = (Arc::clone(&questions), Arc::clone(&changes));
    let (slot, open, sink) = (
        Arc::clone(&settled),
        Arc::clone(&settled),
        Arc::clone(&told),
    );
    let mut host = ExecHost {
        confirm: Box::new(move |req| {
            *slot.lock().unwrap() = Some(req.settled);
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
    tweak(&mut host);
    let opts = BridgeCoreOptions {
        folder: tmp.path.clone(),
        fs_timeout_ms: 15_000,
        on_task_end: None,
    };
    Fixture {
        core: BridgeCore::new(opts)
            .unwrap()
            .with_exec_host(host)
            .on_exec_abandoned(Box::new(move |e| {
                let told: &Mutex<Vec<_>> = &sink;
                told.lock().unwrap().push((e.to_owned(), deciding(&open)));
            })),
        tmp,
        questions,
        changes,
        told,
        settled,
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

const NOTICE: &str = "만료된 요청이라 실행하지 않았습니다";

/// 이미 만료된 요청 — 도착 때의 판정은 연결부 몫이라 코어는 확인 뒤에 본다.
fn expired_exec() -> BridgeMsg {
    let at = wall_clock_ms() - EXPIRY_SKEW_TOLERANCE_MS - 60_000;
    BridgeMsg::from_json(
        &json!({"kind": "exec", "command": "echo x> ran.txt", "taskId": TASK, "expiresAt": at}),
    )
}

/// 물어서 허용받았는데 실행하지 않으면 한 번 알린다 — 응답의 `error` 와 같은 글이고, 코어가 정했다고 하기 전이다.
#[test]
fn an_allowed_but_abandoned_command_is_told_once() {
    for (m, answer, bulk, cancel) in [
        (exec(Some(TASK)), ConfirmAnswer::Yes, false, true),
        (exec(Some(TASK)), ConfirmAnswer::All, false, true),
        (exec(Some(TASK)), ConfirmAnswer::All, true, true),
        (expired_exec(), ConfirmAnswer::Yes, false, false),
        (expired_exec(), ConfirmAnswer::All, true, false),
    ] {
        let f = fixture(bulk);
        let got = runtime().block_on(f.ask(&m, answer, async |c| {
            if cancel {
                end(c, Some(TASK)).await;
            }
        }));
        assert_eq!(got["error"], NOTICE);
        let told = f.told.lock().unwrap();
        assert_eq!(*told, [(NOTICE.to_owned(), true)], "{answer:?} {bulk}");
        assert!(!deciding(&f.settled));
    }
}

/// 취소한 작업은 서버가 두 번 끝낸다 — 둘째는 성공으로 답하고 아무것도 바꾸지 않는다(회수할 일괄 승인도, 변화 알림도 없다).
#[test]
fn a_second_task_end_changes_nothing() {
    let f = fixture(true);
    runtime().block_on(async {
        f.ask(&exec(Some(TASK)), ConfirmAnswer::All, async |_| {})
            .await;
        assert_eq!(f.bulk(), (1, 1));
        end(&f.core, Some(TASK)).await;
        assert_eq!(f.bulk(), (0, 2));
        end(&f.core, Some(TASK)).await;
        assert_eq!(f.bulk(), (0, 2));
    });
}

/// 묻지 않고 지나간 요청, 거부, 금지 명령, 허용한 뒤 취소되지 않은 요청은 알리지 않는다.
#[test]
fn nothing_is_told_otherwise() {
    let rt = runtime();
    let told = |f: &Fixture| !f.told.lock().unwrap().is_empty();
    // 자동 승인.
    let f = fixture_with(false, |h| h.auto_approve_all = true);
    let got = rt.block_on(f.core.handle_exec(&expired_exec())).to_json();
    assert_eq!((got, told(&f)), (abandoned(), false));
    // 일괄 승인 — 그것을 등록한 허용도 알리지 않는다.
    let f = fixture(true);
    rt.block_on(f.ask(&exec(Some(TASK)), ConfirmAnswer::All, async |_| {}));
    assert_eq!(f.bulk(), (1, 1));
    let got = rt.block_on(f.core.handle_exec(&expired_exec())).to_json();
    assert_eq!((got, told(&f)), (abandoned(), false));
    // 거부.
    let f = fixture(false);
    let got = rt.block_on(f.ask(&expired_exec(), ConfirmAnswer::No, async |_| {}));
    assert_eq!((&got["exitCode"], told(&f)), (&json!(126), false));
    // 금지 명령.
    let f = fixture(false);
    let mut m = expired_exec();
    m.command = Some("rm -rf /".to_owned());
    let got = rt.block_on(f.core.handle_exec(&m)).to_json();
    assert_eq!((&got["exitCode"], told(&f)), (&json!(126), false));
}

/// 실행하기로 했으면 그때 정한 것이다 — 명령이 끝나기를 기다리지 않는다(다음 질문이 그동안 막히지 않게).
#[test]
fn a_running_command_does_not_hold_the_next_question() {
    let f = fixture(false);
    let done = AtomicUsize::new(0);
    let (got, before_done) = runtime().block_on(async {
        let run = async {
            let mut m = exec(Some(TASK));
            // 1ms 마다 보는 아래 눈이 놓치지 않을 만큼은 돈다 — Linux 에서는 `echo` 하나가 1ms 안에 끝난다.
            if cfg!(unix) {
                m.command = Some("sleep 0.3; echo x> ran.txt".to_owned());
            }
            let got = f.ask(&m, ConfirmAnswer::Yes, async |_| {}).await;
            done.store(1, Ordering::SeqCst);
            got
        };
        let watch = async {
            while f.settled.lock().unwrap().is_none() || deciding(&f.settled) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            done.load(Ordering::SeqCst) == 0
        };
        join(run, watch).await
    });
    assert_eq!((&got["exitCode"], f.ran()), (&json!(0), true));
    assert!(before_done, "명령이 끝난 뒤에야 정했다");
}
