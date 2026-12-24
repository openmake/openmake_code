//! 확인 창이 떠 있는 동안 연결이 끊기거나 작업이 끝난 exec — 서버는 그 요청을 이미 포기했다. 늦게 허용해도 실행하지 않고 일괄 승인도 남기지
//! 않는다(TS `connection.test.ts` 와 같은 규칙). 명령은 bash 와 cmd.exe 가 똑같이 읽는 것만 쓴다(두 OS 에서 돈다). 시계는 실제
//! 시간이다 — 자식 프로세스를 띄우는 시험이 있다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use omk_bridge_conn::connection::BridgeConnection;
use omk_bridge_core::constants::EXEC_TIMEOUT_MS;
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::platform::Platform;
use serde_json::{Value, json};
use support::fake::{Record, ServerOpts, Watched, pair, record_into};
use support::scenario::{Env, options, settle};
use support::tmp::TmpDir;
use tokio::sync::oneshot;

const LIMIT: Duration = Duration::from_secs(30);
const TASK: &str = "task-cancel-1";

type Asked = Arc<Watched<Vec<Option<oneshot::Sender<ConfirmAnswer>>>>>;

/// 연결된 기기 하나 — 확인 창은 시험이 답할 때까지 떠 있는다.
struct Device {
    env: Env,
    asked: Asked,
    rec: Arc<Watched<Record>>,
    conn: BridgeConnection,
}

/// Windows 는 cmd.exe 를 찾을 값(ComSpec·SystemRoot)이 있어야 한다. Unix 는 사용자의 셸 설정을 읽지 않게 고정한다.
fn child_env(home: &str) -> Vec<(String, String)> {
    if cfg!(windows) {
        return std::env::vars().collect();
    }
    [
        ("PATH", "/usr/bin:/bin"),
        ("HOME", home),
        ("SHELL", "/bin/sh"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .to_vec()
}

/// `bulk` 는 일괄 승인을 받는 호스트(exec 샌드박스가 켜진 macOS)다 — 명령이 실제로 도는 시험에는 쓰지 않는다.
async fn device(bulk: bool, reconnect_ms: u64) -> Device {
    device_on(ServerOpts::default(), bulk, reconnect_ms).await
}

async fn device_on(server: ServerOpts, bulk: bool, reconnect_ms: u64) -> Device {
    let tmp = TmpDir::new();
    std::fs::create_dir_all(tmp.join("root")).unwrap();
    std::fs::create_dir_all(tmp.join("home")).unwrap();
    let asked: Asked = Watched::new(Vec::new());
    let sink = Arc::clone(&asked);
    let host = ExecHost {
        confirm: Box::new(move |_| {
            let (tx, rx) = oneshot::channel();
            sink.update(|v| v.push(Some(tx)));
            Box::pin(async move { rx.await.unwrap_or(ConfirmAnswer::No) })
        }),
        env: child_env(&tmp.join("home")),
        home: tmp.join("home"),
        platform: if cfg!(windows) && !bulk {
            Platform::Win32
        } else {
            Platform::Darwin
        },
        sandbox_enabled: bulk,
        sandbox_profile_dir: tmp.join("prof"),
        auto_approve_all: false,
        on_auto_approve_change: None,
        exec_timeout_ms: EXEC_TIMEOUT_MS,
    };
    let core = BridgeCore::new(BridgeCoreOptions {
        folder: tmp.join("root"),
        fs_timeout_ms: 15_000,
        on_task_end: None,
    })
    .unwrap()
    .with_exec_host(host);
    let (connector, server) = pair(server);
    let env = Env {
        tmp,
        core: Arc::new(core),
        server,
        connector,
    };
    let mut o = options(&env);
    o.reconnect_ms = reconnect_ms;
    let rec = record_into(&mut o);
    let conn = BridgeConnection::new(o);
    conn.connect();
    rec.until("연결됨", |r| r.has_code("connected")).await;
    Device {
        env,
        asked,
        rec,
        conn,
    }
}

impl Device {
    /// 실행되면 연결 폴더에 `<id>.txt` 가 생긴다.
    fn exec(&self, id: &str, task: Option<&str>) {
        let command = format!("echo x> {id}.txt");
        let mut m = json!({"type": "bridge_exec", "kind": "exec", "command": command, "reqId": id});
        if let Some(t) = task {
            m["taskId"] = json!(t);
        }
        self.env.server.send_text(m.to_string());
    }

    fn task_end(&self, id: &str) {
        let m = json!({"type": "bridge_exec", "kind": "task_end", "taskId": TASK, "reqId": id});
        self.env.server.send_text(m.to_string());
    }

    async fn questions(&self, n: usize) {
        self.asked.until("확인 창", |v| v.len() == n).await;
    }

    fn answer(&self, i: usize, a: ConfirmAnswer) {
        let tx = self.asked.update(|v| v[i].take()).unwrap();
        tx.send(a).unwrap();
    }

    async fn connected_again(&self) {
        let s = &self.env.server.state;
        s.until("새 연결의 hello", |s| s.hellos_on(1) == 1).await;
    }

    async fn result(&self, id: &str) -> Value {
        let hit = |f: &Value| f["type"] == "bridge_result" && f["reqId"] == id;
        let s = &self.env.server.state;
        s.until("결과", |s| s.frames.iter().any(hit)).await;
        s.read(|s| s.frames.iter().find(|f| hit(f)).cloned())
            .unwrap()["result"]
            .clone()
    }

    /// 요청 처리가 모두 끝날 때까지 — 받을 소켓이 없으면 결과가 보이지 않으므로 코어를 쥔 태스크가 사라지는 것으로 본다. `held` 는
    /// 요청이 없을 때 코어를 쥔 수(시험의 것과 살아 있는 연결의 것).
    async fn handled(&self, held: usize) {
        while Arc::strong_count(&self.env.core) > held {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn ran(&self, id: &str) -> bool {
        std::path::Path::new(&self.env.tmp.join(&format!("root/{id}.txt"))).exists()
    }

    fn bulk(&self) -> usize {
        self.env.core.auto_approved_count()
    }
}

fn run(f: impl Future<Output = ()>) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async { tokio::time::timeout(LIMIT, f).await })
        .expect("시험이 끝나지 않는다");
    rt.shutdown_background();
}

fn assert_abandoned(got: &Value) {
    assert_eq!(
        (&got["ok"], &got["rejected"], &got["error"]),
        (
            &json!(false),
            &json!("expired"),
            &json!("만료된 요청이라 실행하지 않았습니다")
        ),
        "{got}"
    );
    assert!(got.get("exitCode").is_none(), "{got}");
}

fn assert_ran(got: &Value) {
    assert_eq!(
        (&got["ok"], &got["exitCode"]),
        (&json!(true), &json!(0)),
        "{got}"
    );
}

/// 소켓이 끊긴 뒤, 다시 붙기 전에 답한다.
#[test]
fn a_dropped_socket_cancels_what_was_asked() {
    run(async {
        for answer in [ConfirmAnswer::Yes, ConfirmAnswer::All] {
            let d = device(answer == ConfirmAnswer::All, 600_000).await;
            d.exec("r1", Some(TASK));
            d.questions(1).await;
            d.env.server.drop_all();
            d.rec.until("끊김", |r| r.has_code("reconnecting")).await;
            d.answer(0, answer);
            d.handled(2).await;
            assert_eq!((d.ran("r1"), d.bulk()), (false, 0), "{answer:?}");
        }
    });
}

/// 사유와 함께 닫혀도, 다시 붙은 뒤에 답해도 같다. 응답은 만료와 같은 값이다.
#[test]
fn a_reconnected_socket_does_not_bring_it_back() {
    run(async {
        for answer in [ConfirmAnswer::Yes, ConfirmAnswer::All] {
            let d = device(answer == ConfirmAnswer::All, 20).await;
            d.exec("r1", None);
            d.questions(1).await; // 폴더 확인이 먼저라, 함께 보내면 묻는 차례가 바뀔 수 있다
            d.exec("r2", Some(TASK));
            d.questions(2).await;
            d.env.server.close_all(Some(1001), "restart");
            d.connected_again().await;
            d.answer(1, answer);
            assert_abandoned(&d.result("r2").await);
            d.answer(0, ConfirmAnswer::Yes);
            assert_abandoned(&d.result("r1").await);
            assert_eq!((d.ran("r1"), d.ran("r2"), d.bulk()), (false, false, 0));
        }
    });
}

/// 사용자가 해제했다 — 회수가 이미 지나갔으므로 늦은 'all' 이 일괄 승인을 남기면 안 된다. 서버가 닫기에 답하지 않아 소켓의 닫힘이 아직 오지
/// 않은 때에 답해도 같다.
#[test]
fn a_disconnect_cancels_what_was_asked() {
    run(async {
        let silent = ServerOpts {
            auto_pong: false,
            ..ServerOpts::default()
        };
        for answer in [ConfirmAnswer::Yes, ConfirmAnswer::All] {
            let d = device_on(silent, answer == ConfirmAnswer::All, 600_000).await;
            d.exec("r1", Some(TASK));
            d.questions(1).await;
            d.conn.disconnect();
            settle().await;
            assert!(!d.rec.read(|r| r.has_code("closed")), "아직 닫히지 않았다");
            d.answer(0, answer);
            d.handled(2).await;
            assert_eq!((d.ran("r1"), d.bulk()), (false, 0), "{answer:?}");
        }
    });
}

/// 요청이 오자마자 끊겼다 — 처리할 태스크가 돌기 전에 끊겨도 취소된다.
#[test]
fn a_loss_right_after_the_request_cancels_it_too() {
    run(async {
        let d = device(false, 600_000).await;
        d.exec("r1", None);
        d.env.server.drop_all();
        d.rec.until("끊김", |r| r.has_code("reconnecting")).await;
        d.questions(1).await;
        d.answer(0, ConfirmAnswer::Yes);
        d.handled(2).await;
        assert!(!d.ran("r1"));
    });
}

/// 호스트가 연결을 새로 만들었다 — 버린 소켓의 닫힘은 알리지 않으므로 여기서 따로 취소한다.
#[test]
fn a_new_connect_cancels_what_the_old_socket_asked() {
    run(async {
        for answer in [ConfirmAnswer::Yes, ConfirmAnswer::All] {
            let d = device(answer == ConfirmAnswer::All, 600_000).await;
            d.exec("r1", Some(TASK));
            d.questions(1).await;
            d.conn.connect();
            d.connected_again().await;
            d.answer(0, answer);
            assert_abandoned(&d.result("r1").await);
            assert_eq!((d.ran("r1"), d.bulk()), (false, 0), "{answer:?}");
        }
    });
}

/// 연결 핸들을 버렸다 — 소켓이 알림 없이 끊긴다.
#[test]
fn a_dropped_handle_cancels_what_was_asked() {
    run(async {
        let mut d = device(false, 600_000).await;
        d.exec("r1", None);
        d.questions(1).await;
        let other = BridgeConnection::new(options(&d.env));
        drop(std::mem::replace(&mut d.conn, other));
        let s = &d.env.server.state;
        s.until("소켓 닫힘", |s| !s.any_open()).await;
        d.answer(0, ConfirmAnswer::Yes);
        d.handled(2).await;
        assert!(!d.ran("r1"));
    });
}

/// 끊긴 뒤 새 소켓으로 온 요청은 그대로 실행한다. 이미 등록된 일괄 승인도 재연결로는 사라지지 않는다.
#[test]
fn requests_of_the_new_socket_are_untouched() {
    run(async {
        let d = device(false, 20).await;
        d.exec("r1", Some(TASK));
        d.questions(1).await;
        d.env.server.drop_all();
        d.connected_again().await;
        d.exec("r2", Some(TASK));
        d.questions(2).await;
        d.answer(1, ConfirmAnswer::Yes);
        assert_ran(&d.result("r2").await);
        d.answer(0, ConfirmAnswer::Yes);
        assert_abandoned(&d.result("r1").await);
        assert_eq!((d.ran("r1"), d.ran("r2")), (false, true));

        let d = device(true, 20).await;
        d.exec("r1", Some(TASK));
        d.questions(1).await;
        d.answer(0, ConfirmAnswer::All);
        d.result("r1").await;
        d.env.server.drop_all();
        d.connected_again().await;
        assert_eq!(d.bulk(), 1);
    });
}

/// 주차된 작업은 `task_end` 뒤 같은 작업 번호로 재개한다 — 두 요청이 잇달아 와도 앞서 온 `task_end` 가 뒤에 온 exec 를 취소하지 않는다.
#[test]
fn a_task_end_does_not_cancel_what_comes_after_it() {
    run(async {
        let d = device(false, 600_000).await;
        d.exec("r1", Some(TASK));
        d.questions(1).await;
        d.task_end("e1");
        d.exec("r2", Some(TASK));
        d.questions(2).await;
        d.result("e1").await;
        d.answer(1, ConfirmAnswer::Yes);
        assert_ran(&d.result("r2").await);
        d.answer(0, ConfirmAnswer::Yes);
        assert_abandoned(&d.result("r1").await);
        assert_eq!((d.ran("r1"), d.ran("r2")), (false, true));
    });
}
