//! 계속 도는 명령(`BridgeCore::start_long`) — `exec` 와 같은 문을 지나고, 멈추거나 버리면 손자까지 끝난다. 세 OS 의 실제 셸로 돌린다.
//! 샌드박스 안의 것은 `exec_sandbox.rs`(macOS)·`linux_sandbox.rs` 가 본다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost, REJECTED};
use omk_bridge_core::msg::BridgeMsg;
use omk_bridge_core::platform::Platform;
use omk_bridge_core::proc::LongChild;
use serde_json::json;
use support::{TmpDir, runtime};

const HOME: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
const GRACE: Duration = Duration::from_secs(2);
/// 느린 러너에서도 이 안에는 된다.
const SOON: Duration = Duration::from_secs(20);

fn sh<'a>(bash: &'a str, cmd: &'a str) -> &'a str {
    if cfg!(windows) { cmd } else { bash }
}

/// 물음마다 (`long`, 작업).
type Asked = Arc<Mutex<Vec<(bool, Option<String>)>>>;

fn host(tmp: &TmpDir, answer: ConfirmAnswer) -> (ExecHost, Asked) {
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut env: Vec<(String, String)> = if cfg!(windows) {
        let own = |(k, _): &(String, String)| !k.eq_ignore_ascii_case(HOME);
        std::env::vars().filter(own).collect()
    } else {
        [("PATH", "/usr/bin:/bin"), ("SHELL", "/bin/sh")]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .to_vec()
    };
    env.push((HOME.to_owned(), home.clone()));
    let asked = Asked::default();
    let seen = Arc::clone(&asked);
    let host = ExecHost {
        confirm: Box::new(move |r| {
            seen.lock().unwrap().push((r.long, r.task_id));
            Box::pin(async move { answer })
        }),
        env,
        home,
        platform: if cfg!(windows) {
            Platform::Win32
        } else {
            Platform::Darwin
        },
        sandbox_enabled: false,
        sandbox_profile_dir: tmp.join("prof"),
        auto_approve_all: false,
        on_auto_approve_change: None,
        exec_timeout_ms: 60_000,
    };
    (host, asked)
}

fn bare(tmp: &TmpDir) -> BridgeCore {
    let options = BridgeCoreOptions {
        folder: tmp.path.clone(),
        fs_timeout_ms: 15_000,
        on_task_end: None,
    };
    BridgeCore::new(options).unwrap()
}

fn yes(tmp: &TmpDir) -> BridgeCore {
    bare(tmp).with_exec_host(host(tmp, ConfirmAnswer::Yes).0)
}

fn exec_msg(command: &str) -> BridgeMsg {
    BridgeMsg::from_json(&json!({"kind": "exec", "command": command, "taskId": "t"}))
}

/// 런타임을 그냥 버리지 않는다 — Windows 의 tokio 는 자식의 출력을 블로킹 스레드로 읽어, 버리면 뒤에 띄운 것이 출력을 놓을 때까지 기다린다.
fn block<T>(f: impl Future<Output = T>) -> T {
    let rt = runtime();
    let r = rt.block_on(f);
    rt.shutdown_background();
    r
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + SOON;
    while !done() {
        assert!(Instant::now() < end, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn ended(c: &mut LongChild) -> i32 {
    let mut code = None;
    until("끝나지 않는다", || {
        code = c.exited();
        code.is_some()
    })
    .await;
    code.unwrap()
}

/// 시험이 아니다 — 아래 시험들이 이 실행 파일을 다시 띄워 쓰는 서버. 포트 하나를 쥐고 끝나지 않는다.
#[test]
fn a_server() {
    if std::env::var_os("OMK_LONG_SERVER").is_none() {
        return;
    }
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    println!("\nport={}.", l.local_addr().unwrap().port());
    std::thread::sleep(Duration::from_secs(120));
}

/// 셸의 자식으로 서버를 띄운다 — 우리에게는 손자다.
fn server() -> String {
    let exe = std::env::current_exe().unwrap();
    let run = format!("\"{}\" --exact a_server --nocapture", exe.display());
    if cfg!(windows) {
        format!("set \"OMK_LONG_SERVER=1\"&& {run}& echo over")
    } else {
        format!("OMK_LONG_SERVER=1 {run} & wait; echo over")
    }
}

async fn port(c: &LongChild) -> u16 {
    let mut port = None;
    until("서버가 뜨지 않는다", || {
        let tail = c.tail();
        port = tail
            .split_once("port=")
            .and_then(|(_, r)| r.split_once('.')?.0.parse().ok());
        port.is_some()
    })
    .await;
    port.unwrap()
}

fn free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// 띄우지 않는 까닭은 `exec` 가 답하는 글자와 같고, 표식 파일이 생기지 않는다.
#[test]
fn what_exec_refuses_is_not_started() {
    let mark = "echo x> mark.txt";
    for (command, answer) in [
        ("sudo echo x> mark.txt", ConfirmAnswer::Yes),
        (mark, ConfirmAnswer::No),
        (mark, ConfirmAnswer::Withdrawn),
        ("", ConfirmAnswer::Yes),
        ("echo x> mark.txt\0", ConfirmAnswer::Yes),
    ] {
        let tmp = TmpDir::new();
        let c = bare(&tmp).with_exec_host(host(&tmp, answer).0);
        let (long, exec) = block(async {
            let long = c.start_long(command).await.err();
            (long, c.handle_exec(&exec_msg(command)).await)
        });
        assert!(long.is_some(), "{command:?} {answer:?}: 떴다");
        assert_eq!(long, exec.error, "{command:?} {answer:?}");
        let blocked = long.unwrap().starts_with("위험 명령으로 차단됨: ");
        assert_eq!(blocked, command.starts_with("sudo"));
        assert!(!std::path::Path::new(&tmp.join("mark.txt")).exists());
    }
    let tmp = TmpDir::new();
    let no_host = block(bare(&tmp).start_long(mark)).err();
    assert_eq!(no_host.as_deref(), Some(REJECTED));
}

/// 켜야 할 샌드박스를 준비하지 못했으면 띄우지 않는다.
#[test]
fn without_a_profile_it_is_not_started() {
    let tmp = TmpDir::new();
    let (mut h, _) = host(&tmp, ConfirmAnswer::Yes);
    h.sandbox_enabled = true;
    let c = bare(&tmp).with_exec_host(h);
    let (long, exec) = block(async {
        let long = c.start_long("echo a").await.err();
        (long, c.handle_exec(&exec_msg("echo a")).await)
    });
    assert!(long.is_some());
    assert_eq!(long, exec.error);
}

/// 묻는 동안 연결이 끊기면 허용해도 띄우지 않는다.
#[test]
fn a_question_whose_connection_ended_starts_nothing() {
    let tmp = TmpDir::new();
    let (mut h, _) = host(&tmp, ConfirmAnswer::Yes);
    let core: Arc<std::sync::OnceLock<BridgeCore>> = Arc::default();
    let at = Arc::clone(&core);
    h.confirm = Box::new(move |_| {
        at.get().unwrap().cancel_pending_execs();
        Box::pin(async { ConfirmAnswer::Yes })
    });
    assert!(core.set(bare(&tmp).with_exec_host(h)).is_ok());
    let long = block(core.get().unwrap().start_long("echo a")).err();
    assert_eq!(
        long,
        omk_bridge_core::request_guard::abandoned().error,
        "끊긴 뒤에 떴다"
    );
}

/// "모두 허용"은 이번 것만 허용하고 등록하지 않는다 — 다음에도 묻는다. 자동 승인이면 묻지 않는다.
#[test]
fn it_asks_every_time_unless_auto_approved() {
    let tmp = TmpDir::new();
    let (h, asked) = host(&tmp, ConfirmAnswer::All);
    let c = bare(&tmp).with_exec_host(h);
    block(async {
        for _ in 0..2 {
            let mut child = c.start_long("echo a").await.unwrap();
            assert_eq!(ended(&mut child).await, 0);
        }
    });
    assert_eq!(*asked.lock().unwrap(), vec![(true, None), (true, None)]);
    assert_eq!(c.auto_approved_count(), 0);

    let (mut h, asked) = host(&tmp, ConfirmAnswer::No);
    h.auto_approve_all = true;
    let c = bare(&tmp).with_exec_host(h);
    block(async {
        let mut child = c.start_long("echo a").await.unwrap();
        assert_eq!(ended(&mut child).await, 0);
    });
    assert!(asked.lock().unwrap().is_empty());
}

/// 두 스트림을 함께 담고, 넘치면 끝부분만 남긴다. 읽는 쪽이 없어도 멈추지 않는다. 끝난 코드와 끝나기 직전의 출력이 함께 보인다.
#[test]
fn the_end_of_the_output_is_kept() {
    let tmp = TmpDir::new();
    let c = yes(&tmp);
    block(async {
        let mut child = c
            .start_long("echo out&& echo err 1>&2&& exit 3")
            .await
            .unwrap();
        assert!(child.pid().is_some());
        assert_eq!(ended(&mut child).await, 3);
        let tail = child.tail();
        assert!(tail.contains("out") && tail.contains("err"), "{tail:?}");
        assert_eq!((child.pid(), child.exited()), (None, Some(3)));

        // 아직 읽을 틈이 없었던 출력을 두고 끝났다고 하지 않는다.
        let mut child = c.start_long("echo late").await.unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(child.exited().is_none() || child.tail().contains("late"));

        let many = sh(
            "i=0; while [ $i -lt 20000 ]; do echo 가나다라-$i; i=$((i+1)); done; echo last",
            "(for /l %i in (1,1,20000) do @echo abcdefgh-%i)& echo last",
        );
        let mut child = c.start_long(many).await.unwrap();
        assert_eq!(ended(&mut child).await, 0);
        let tail = child.tail();
        assert!(tail.trim_end().ends_with("last"), "{}", tail.len());
        assert!(!tail.contains("-1\n") && !tail.contains("-1\r"));
        assert!(
            (250_000..=256 * 1024).contains(&tail.len()),
            "{}",
            tail.len()
        );
        assert!(!tail.contains('\u{fffd}'), "반쪽 글자가 남았다");
        // 앞이 잘린 줄은 통째로 뺀다 — 키의 뒷부분만 남으면 가리지 못한다.
        let first = tail.lines().next().unwrap();
        assert!(first.starts_with(sh("가나다라-", "abcdefgh-")), "{first:?}");

        // 줄이 없는 긴 글도 앞을 조금 뺄 뿐이다.
        #[cfg(unix)]
        {
            let one = "head -c 300000 /dev/zero | tr '\\0' a";
            let mut child = c.start_long(one).await.unwrap();
            assert_eq!(ended(&mut child).await, 0);
            assert_eq!(child.tail().len(), 252 * 1024);
        }
    });
}

/// 파이썬 서버가 찍은 주소가 바로 보이게 한다.
#[test]
fn python_is_told_not_to_hold_its_output() {
    let tmp = TmpDir::new();
    let c = yes(&tmp);
    let command = sh(
        "echo \"held=$PYTHONUNBUFFERED\"",
        "echo held=%PYTHONUNBUFFERED%",
    );
    let shown = block(async {
        let mut child = c.start_long(command).await.unwrap();
        ended(&mut child).await;
        child.tail()
    });
    assert!(format!("{shown:?}").contains("held=1"), "{shown:?}");
}

/// 멈추거나 버리면 손자까지 끝나 포트가 빈다.
#[test]
fn stopping_or_dropping_frees_the_port() {
    let tmp = TmpDir::new();
    let c = yes(&tmp);
    block(async {
        let mut child = c.start_long(&server()).await.unwrap();
        let at = port(&child).await;
        assert!(!free(at) && child.exited().is_none());
        child.stop(GRACE).await;
        assert!(child.exited().is_some() && child.pid().is_none());
        until("멈춘 뒤에도 포트를 쥐고 있다", || free(at)).await;

        let child = c.start_long(&server()).await.unwrap();
        let at = port(&child).await;
        drop(child);
        until("버린 뒤에도 포트를 쥐고 있다", || free(at)).await;
    });
}

#[cfg(unix)]
mod unix {
    use super::*;

    /// 프로세스가 도는가 — 좀비는 끝난 것이다.
    fn alive(pid: &str) -> bool {
        let out = std::process::Command::new("/bin/ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        !stat.is_empty() && !stat.starts_with('Z')
    }

    /// 출력에 `글자=값.` 으로 나온 값.
    async fn shown(c: &LongChild, key: &str) -> String {
        let mut v = None;
        until(key, || {
            let tail = c.tail();
            v = tail
                .split_once(&format!("{key}="))
                .and_then(|(_, r)| Some(r.split_once('.')?.0.to_owned()));
            v.is_some()
        })
        .await;
        v.unwrap()
    }

    /// 정리할 틈을 준다 — SIGTERM 을 받고 스스로 끝나면 `grace` 를 다 쓰지 않는다.
    #[test]
    fn stopping_asks_first() {
        let tmp = TmpDir::new();
        let c = yes(&tmp);
        block(async {
            let polite =
                "trap 'sleep 0.3; echo bye; exit 7' TERM; echo up=1.; while :; do sleep 0.05; done";
            let mut child = c.start_long(polite).await.unwrap();
            shown(&child, "up").await;
            let t = Instant::now();
            child.stop(SOON).await;
            assert!(t.elapsed() < SOON / 2, "{:?}", t.elapsed());
            assert!(child.tail().contains("bye"), "{:?}", child.tail());
            assert_eq!(child.exited(), Some(7));
        });
    }

    /// 셸은 SIGTERM 에 끝나고 손자는 듣지 않는 것 — `grace` 뒤에 그룹째 강제로 끝난다. 그 전에는 끝내지 않는다.
    #[test]
    fn a_stubborn_grandchild_ends_after_the_grace() {
        let tmp = TmpDir::new();
        let c = yes(&tmp);
        block(async {
            let stubborn =
                "sh -c 'trap \"\" TERM; echo pid=$$.; while :; do sleep 0.05; done' & wait";
            let mut child = c.start_long(stubborn).await.unwrap();
            let pid = shown(&child, "pid").await;
            let (t, grace) = (Instant::now(), Duration::from_millis(700));
            child.stop(grace).await;
            assert!(t.elapsed() >= grace, "{:?}", t.elapsed());
            assert_eq!(child.exited(), Some(1));
            until("손자가 남았다", || !alive(&pid)).await;
        });
    }

    /// 셸이 뒤에 남기고 먼저 끝난 서버 — 끝난 것을 알 때도, 그 전에 버릴 때도 함께 끝난다.
    #[test]
    fn what_the_shell_left_behind_ends_too() {
        let tmp = TmpDir::new();
        let c = yes(&tmp);
        let left = "sleep 60 & echo pid=$!.";
        block(async {
            let mut child = c.start_long(left).await.unwrap();
            let pid = shown(&child, "pid").await;
            assert_eq!(ended(&mut child).await, 0);
            until("끝난 셸이 남긴 것이 돈다", || !alive(&pid)).await;

            let child = c.start_long(left).await.unwrap();
            let pid = shown(&child, "pid").await;
            drop(child);
            until("버린 셸이 남긴 것이 돈다", || !alive(&pid)).await;
        });
    }

    /// 표준 입력은 닫혀 있다 — 입력을 기다리며 멈추지 않는다.
    #[test]
    fn stdin_is_closed() {
        let tmp = TmpDir::new();
        let c = yes(&tmp);
        block(async {
            let mut child = c.start_long("cat; echo eof").await.unwrap();
            assert_eq!(ended(&mut child).await, 0);
            assert_eq!(child.tail(), "eof\n");
        });
    }
}
