//! `serve` 를 같은 프로세스 안에서 — 이벤트 순서(T-H2), 잠금(T-H3), 확인 왕복(T-H4), 패닉 알림(T-H5), 신호 처리기 없음(T-H7).
//! PR-3.2 §4. 상주 앱(`omk-app-core`)이 이 경로를 그대로 탄다 — 하네스는 헬퍼(stdio)로 같은 actor 를 본다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use omk_bridge_core::exec::ConfirmAnswer;
use omk_bridge_host::command::Command;
use omk_bridge_host::event::{Event, IDLE_TEXT, INSTANCE_CONFLICT_TEXT};
use omk_bridge_host::serve::Input;
use serde_json::json;
use support::server::Server;
use support::{KEY, Running, TmpDir};

/// 닿지 않는 주소 — 주소 찾기는 넣은 값 그대로(`discovered:false`).
const UNREACHABLE: &str = "http://127.0.0.1:9";

fn is_global_idle(e: &Event) -> bool {
    matches!(e, Event::Status { folder: None, code, .. } if code == "idle")
}

/// 루트 연결 상태(폴더 있음)는 연결 태스크가 내 순서가 정해지지 않는다(D-93) — 나머지만 본다.
fn ordered(evs: &[Event]) -> Vec<Event> {
    evs.iter()
        .filter(|e| {
            !matches!(
                e,
                Event::Status {
                    folder: Some(_),
                    ..
                }
            )
        })
        .cloned()
        .collect()
}

/// T-H2 — 시작 → `idle` → `endpoints{discovered:false}` → connect → `connected(realpath)` → 입력 끝 → `disconnected`·
/// `autoApprove{0}`·`idle` → 0.
#[test]
fn serve_event_order() {
    let home = TmpDir::new();
    let root = home.dir("flow-root");
    let h = Running::start(UNREACHABLE, &home.home());
    h.send(Command::Auth(KEY.into()));
    h.send(Command::Connect(root.clone()));
    h.wait("connected", |e| matches!(e, Event::Connected { .. }));
    assert!(h.tx.send(Input::End));
    let code = h.join_keep();
    assert_eq!(code.0, 0);
    let evs = ordered(&code.1);
    let idle = evs[0].clone();
    assert!(is_global_idle(&idle), "{evs:?}");
    assert_eq!(
        evs[1..],
        [
            Event::Endpoints(omk_bridge_conn::endpoints::ServerEndpoints {
                bridge_url: UNREACHABLE.into(),
                web_url: UNREACHABLE.into(),
                discovered: false,
            }),
            Event::Connected {
                folder: root.clone()
            },
            Event::Disconnected { folder: root },
            Event::AutoApprove { count: 0 },
            idle,
        ]
    );
}

/// T-H5 — 패닉 알림(`Abort`)은 입력 끝과 같은 종료 순서.
#[test]
fn abort_takes_the_shutdown_path() {
    let home = TmpDir::new();
    let root = home.dir("abort-root");
    let h = Running::start(UNREACHABLE, &home.home());
    h.send(Command::Auth(KEY.into()));
    h.send(Command::Connect(root.clone()));
    h.wait("connected", |e| matches!(e, Event::Connected { .. }));
    assert!(h.tx.send(Input::Abort));
    let (code, evs) = h.join_keep();
    assert_eq!(code, 0);
    let evs = ordered(&evs);
    assert_eq!(
        evs[evs.len() - 3..],
        [
            Event::Disconnected { folder: root },
            Event::AutoApprove { count: 0 },
            Event::status_global(IDLE_TEXT, "idle"),
        ]
    );
}

const LOCK_CHILD: &str = "OMK_HOST_LOCK_CHILD";

/// T-H3 — 같은 홈으로 둘: 둘째는 `instance_conflict`(arg = 주인 실행 경로) → 3. 대기 한도는 환경으로 짧게(자식 프로세스).
#[test]
fn second_serve_on_same_home_conflicts() {
    if std::env::var_os(LOCK_CHILD).is_some() {
        let home = TmpDir::new();
        let first = Running::start(UNREACHABLE, &home.home());
        first.wait("idle", is_global_idle);
        let second = Running::start(UNREACHABLE, &home.home());
        let (code, evs) = second.join_keep();
        assert_eq!(code, 3);
        // Windows 의 잠금은 강제라 진 쪽이 주인의 내용(실행 경로)을 읽지 못해 빈 글이다(판정은 같다).
        let exe = if cfg!(windows) {
            String::new()
        } else {
            omk_bridge_core::realpath::native(std::env::current_exe().unwrap()).unwrap()
        };
        assert_eq!(
            evs.last().unwrap(),
            &Event::status_global_arg(INSTANCE_CONFLICT_TEXT, "instance_conflict", &exe)
        );
        assert!(first.tx.send(Input::End));
        assert_eq!(first.join(), 0);
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "second_serve_on_same_home_conflicts",
            "--test-threads=1",
        ])
        .env(LOCK_CHILD, "1")
        .env("OMK_HELPER_LOCK_WAIT_MS", "300")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
}

/// T-H4 — 가짜 서버의 확인 왕복: `Confirm{id:1}` → `Confirm{1,Yes}` → 실행됨. 대기 중 입력 끝 → 거부(126).
#[test]
fn confirm_round_trip_and_reject_on_end() {
    let server = Server::start();
    let home = TmpDir::new();
    let root = home.dir("confirm-root");
    let h = Running::start(&server.url(), &home.home());
    h.send(Command::Auth(KEY.into()));
    h.send(Command::Connect(root.clone()));
    server.until("hello", |s| {
        s.hellos
            .iter()
            .any(|x| x.frame["folderName"] == "confirm-root")
    });
    let dev = server.hellos()[0].frame["deviceId"]
        .as_str()
        .unwrap()
        .to_owned();
    h.wait("status connected", |e| {
        matches!(e, Event::Status { folder: Some(f), code, .. } if *f == root && code == "connected")
    });
    // Windows: 셸은 cmd.exe(echo 에 -n 이 없어 CRLF 가 붙는다), exec 샌드박스가 없다(confirm.sandbox = false). Linux 도 거짓이다 —
    // bwrap 으로 가두어도 일괄 승인은 주지 않는다(`bulk_approval_allowed`).
    let (cmd, want) = if cfg!(windows) {
        ("echo from-host", "from-host\r\n")
    } else {
        ("echo -n from-host", "from-host")
    };
    let run = server.exec_start(
        &dev,
        json!({"kind": "exec", "command": cmd, "taskId": "task-host-000001"}),
    );
    let c = h.wait("confirm 1", |e| matches!(e, Event::Confirm { .. }));
    assert_eq!(
        c,
        Event::confirm(
            1,
            cmd,
            Some("task-host-000001"),
            &root,
            &root,
            cfg!(target_os = "macos")
        )
    );
    h.send(Command::Confirm {
        id: 1,
        answer: ConfirmAnswer::Yes,
    });
    let r = server.result(&run);
    assert_eq!(
        (r["ok"].clone(), r["stdout"].clone()),
        (json!(true), json!(want))
    );
    let pending = server.exec_start(&dev, json!({"kind": "exec", "command": "echo never-runs"}));
    h.wait("confirm 2", |e| matches!(e, Event::Confirm { id: 2, .. }));
    let t = Instant::now();
    assert!(h.tx.send(Input::End));
    assert_eq!(h.join(), 0);
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    let r = server.result(&pending);
    assert_eq!(
        (r["ok"].clone(), r["exitCode"].clone()),
        (json!(false), json!(126))
    );
}

/// 상주 앱의 경로에서도 확인을 기다리는 동안 작업이 끝나거나 연결이 끊긴 명령은 허용해도 실행하지 않고, 그때마다 한 번 알린다.
#[test]
fn a_command_allowed_too_late_does_not_run_and_is_told() {
    let server = Server::start();
    let home = TmpDir::new();
    let root = home.dir("late-root");
    let h = Running::start(&server.url(), &home.home());
    h.send(Command::Auth(KEY.into()));
    h.send(Command::Connect(root.clone()));
    let on_root = |e: &Event, want: &str| matches!(e, Event::Status { folder: Some(f), code, .. } if *f == root && code == want);
    h.wait("connected", |e| on_root(e, "connected"));
    let dev = server.hellos()[0].frame["deviceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let ask = |id: u64| {
        let run = server.exec_start(
            &dev,
            json!({"kind": "exec", "command": format!("echo x> late{id}.txt"), "taskId": "task-late"}),
        );
        h.wait(
            "confirm",
            |e| matches!(e, Event::Confirm { id: i, .. } if *i == id),
        );
        run
    };
    let allow = |id: u64| {
        h.send(Command::Confirm {
            id,
            answer: ConfirmAnswer::Yes,
        });
    };
    let told = |n: usize| {
        let end = Instant::now() + Duration::from_secs(10);
        while h.abandoned.load(Ordering::SeqCst) < n {
            assert!(Instant::now() < end, "{n}번째 알림이 없다");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(h.abandoned.load(Ordering::SeqCst), n);
    };
    let ran = |id: u64| {
        std::path::Path::new(&root)
            .join(format!("late{id}.txt"))
            .exists()
    };

    let run = ask(1);
    let ended = server.exec(&dev, json!({"kind": "task_end", "taskId": "task-late"}));
    assert_eq!(ended["ok"], true);
    allow(1);
    let r = server.result(&run);
    assert_eq!(
        (&r["ok"], &r["rejected"]),
        (&json!(false), &json!("expired"))
    );
    told(1);

    ask(2);
    server.close(&dev, 1001, "restart");
    h.wait("reconnecting", |e| on_root(e, "reconnecting"));
    allow(2);
    told(2);
    assert_eq!((ran(1), ran(2)), (false, false));
    assert!(h.tx.send(Input::End));
    assert_eq!(h.join(), 0);
}

/// 앱은 기다리는 쪽이 사라진 물음을 거둔다 — 끝난 작업의 것만, 연결이 끊기면 남은 것 모두. 서버는 사람의 답을 기다리지 않고 바로 응답을 받는다.
#[test]
fn a_question_nobody_waits_for_is_withdrawn() {
    let server = Server::start();
    let home = TmpDir::new();
    let root = home.dir("gone-root");
    let h = Running::start_withdrawing(&server.url(), &home.home());
    h.send(Command::Auth(KEY.into()));
    h.send(Command::Connect(root.clone()));
    let on_root = |e: &Event, want: &str| matches!(e, Event::Status { folder: Some(f), code, .. } if *f == root && code == want);
    h.wait("connected", |e| on_root(e, "connected"));
    let dev = server.hellos()[0].frame["deviceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let ask = |id: u64, task: &str| {
        let run = server.exec_start(
            &dev,
            json!({"kind": "exec", "command": format!("echo x> gone{id}.txt"), "taskId": task}),
        );
        h.wait(
            "confirm",
            |e| matches!(e, Event::Confirm { id: i, .. } if *i == id),
        );
        run
    };
    let allow = |id: u64| {
        h.send(Command::Confirm {
            id,
            answer: ConfirmAnswer::Yes,
        });
    };
    let withdrawn = |want: &[u64]| {
        let end = Instant::now() + Duration::from_secs(10);
        while h.withdrawn.lock().unwrap().len() < want.len() {
            assert!(Instant::now() < end, "{want:?} 을 거두지 않았다");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*h.withdrawn.lock().unwrap(), want);
    };
    let ran = |id: u64| {
        std::path::Path::new(&root)
            .join(format!("gone{id}.txt"))
            .exists()
    };

    let (ended, other) = (ask(1, "task-gone"), ask(2, "task-stays"));
    server.exec(&dev, json!({"kind": "task_end", "taskId": "task-gone"}));
    withdrawn(&[1]);
    let r = server.result(&ended);
    assert_eq!(
        (&r["ok"], &r["rejected"]),
        (&json!(false), &json!("expired"))
    );
    // 거둔 뒤에 온 답은 쓰이지 않고, 허용한 것이 아니라서 알리지도 않는다. 다른 작업의 물음은 그대로다.
    allow(1);
    allow(2);
    assert_eq!(server.result(&other)["ok"], true);
    // 같은 번호로 다시 시작한 작업은 새로 묻는다.
    ask(3, "task-gone");
    withdrawn(&[1]);
    server.close(&dev, 1001, "restart");
    withdrawn(&[1, 3]);
    assert_eq!((ran(1), ran(2), ran(3)), (false, true, false));
    assert_eq!(h.abandoned.load(Ordering::SeqCst), 0);
    assert!(h.tx.send(Input::End));
    assert_eq!(h.join(), 0);
}

/// 서버는 실행 중인 작업을 취소하면 `task_end` 를 바로 한 번, 정리가 끝난 뒤 또 한 번 보낸다. 확인 창이 떠 있어도 둘 다 바로 처리하고,
/// 둘째는 되풀이로 표시한다. 같은 작업을 다시 시작해 끝내면 새 종료다.
#[test]
fn a_task_that_ends_twice_is_ended_once() {
    let server = Server::start();
    let home = TmpDir::new();
    let root = home.dir("twice-root");
    let h = Running::start(&server.url(), &home.home());
    h.send(Command::Auth(KEY.into()));
    h.send(Command::Connect(root.clone()));
    h.wait("connected", |e| {
        matches!(e, Event::Status { folder: Some(f), code, .. } if *f == root && code == "connected")
    });
    let dev = server.hellos()[0].frame["deviceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let ask = |id: u64| {
        let m = json!({"kind": "exec", "command": "echo x> twice.txt", "taskId": "task-twice"});
        let run = server.exec_start(&dev, m);
        h.wait(
            "confirm",
            |e| matches!(e, Event::Confirm { id: i, .. } if *i == id),
        );
        run
    };
    let answer = |id: u64, answer: ConfirmAnswer| h.send(Command::Confirm { id, answer });
    let end = || {
        let got = server.exec(&dev, json!({"kind": "task_end", "taskId": "task-twice"}));
        assert_eq!((&got["ok"], &got["error"]), (&json!(true), &json!(null)));
    };
    let ends = || -> Vec<bool> {
        let of = |e: &Event| match e {
            Event::TaskEnd { repeated, .. } => Some(*repeated),
            _ => None,
        };
        h.events().iter().filter_map(of).collect()
    };

    // 정리는 기다리던 명령의 응답을 받은 뒤에 온다.
    let run = ask(1);
    end();
    answer(1, ConfirmAnswer::Yes);
    assert_eq!(server.result(&run)["rejected"], "expired");
    end();
    assert_eq!(ends(), [false, true]);

    // 바로 다시 시작해 끝내기를 두 번 — 새 명령이 왔으므로 매번 새 종료다.
    for id in [2, 3] {
        let run = ask(id);
        answer(id, ConfirmAnswer::No);
        assert_eq!(server.result(&run)["exitCode"], 126);
        end();
    }
    assert_eq!(ends(), [false, true, false, false]);
    assert!(h.tx.send(Input::End));
    assert_eq!(h.join(), 0);
}

#[cfg(unix)]
const SIG_CHILD: &str = "OMK_HOST_SIG_CHILD";

#[cfg(unix)]
/// T-H7 — `serve` 는 SIGTERM·SIGINT 처리기를 달지 않는다(PR-3.2 D-228): 호스트가 도는 자식 프로세스에 신호를 보내면 기본
/// 동작대로 그 신호로 죽는다. 처리기가 있으면 살아서 정상 종료한다.
#[test]
fn serve_installs_no_term_int_handlers() {
    if let Some(sig) = std::env::var_os(SIG_CHILD) {
        let home = TmpDir::new();
        let h = Running::start(UNREACHABLE, &home.home());
        h.wait("endpoints", |e| matches!(e, Event::Endpoints(_)));
        let pid = std::process::id().to_string();
        std::process::Command::new("/bin/kill")
            .args([&format!("-{}", sig.to_string_lossy()), &pid])
            .status()
            .unwrap();
        std::thread::sleep(Duration::from_secs(3));
        // 여기 닿으면 처리기가 신호를 삼켰다.
        std::process::exit(0);
    }
    for (name, num) in [("TERM", 15), ("INT", 2)] {
        let st = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "serve_installs_no_term_int_handlers",
                "--test-threads=1",
            ])
            .env(SIG_CHILD, name)
            .output()
            .unwrap()
            .status;
        assert_eq!(st.signal(), Some(num), "{name}: {st:?}");
    }
}
