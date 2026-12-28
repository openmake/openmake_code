//! 브리지 호스트를 같은 프로세스의 스레드 하나에서 돌린다 — 앱과는 채널 하나로 잇는다.
//!
//! - 이벤트는 호스트가 낸 차례로 받는 쪽에 간다. 끝은 언제나 [`HostMsg::Exited`] 하나이고 그 뒤로는 아무것도 가지 않는다.
//! - 패닉은 앱을 끝내지 않는다. 위치만 찍고 도는 호스트를 모두 종료 순서로 내려 `Exited(101)` 을 낸다 — tokio 가 삼키는 태스크 패닉도
//!   이 길로 드러난다. 이름이 [`WORKER_THREAD`] 로 시작하는 스레드(작업 창·업데이트의 요청)는 호스트와 나누는 상태가 없어 뺀다.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};
use std::time::Duration;

use omk_bridge_conn::runtime::host_runtime;
use omk_bridge_host::command::Command;
use omk_bridge_host::event::{Emit, Event};
use omk_bridge_host::host::env_snapshot;
use omk_bridge_host::serve::{self, Input, Rx, ServeArgs, Tx};

use crate::keys::Secret;
use crate::spawn;

/// 호스트와 상태를 나누지 않는 일꾼 스레드의 이름 앞부분.
pub const WORKER_THREAD: &str = "omk-app-work";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostMsg {
    Event(Event),
    /// 사용자가 허용한 명령이 만료·취소로 실행되지 않았다.
    ExecAbandoned,
    /// 묻던 요청이 사라졌다(작업이 끝났거나 연결이 끊겼다) — 이 번호의 확인을 거둔다.
    ConfirmWithdrawn(u64),
    /// 정리·잠금 해제까지 끝났다. 언제나 마지막이다.
    Exited(i32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartArgs {
    pub server: String,
    pub home: String,
    pub browser_enabled: bool,
    pub allow_insecure_http: bool,
}

/// 받는 쪽 — 막지 않아야 한다(호스트의 스레드에서 불린다).
pub type Sink = Box<dyn Fn(HostMsg) + Send + Sync>;

/// 호스트에 명령을 보내는 끈. 놓으면 입력 끝(정상 종료)이다.
#[derive(Debug)]
pub struct Host(Tx);

impl Host {
    pub fn send(&self, c: Command) {
        self.0.send(Input::Command(c));
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.0.send(Input::End);
    }
}

struct Entry {
    id: u64,
    tx: Tx,
    panicked: Arc<AtomicBool>,
}

static LIVE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

fn live<T>(f: impl FnOnce(&mut Vec<Entry>) -> T) -> T {
    f(&mut LIVE.lock().unwrap_or_else(PoisonError::into_inner))
}

/// 패닉 훅 — 한 번. 글(값이 섞일 수 있다)은 찍지 않고 위치만 찍는다.
pub fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let at = info
                .location()
                .map_or_else(String::new, |l| format!("{}:{}", l.file(), l.line()));
            eprintln!("panic at {at}");
            if std::thread::current()
                .name()
                .is_some_and(|n| n.starts_with(WORKER_THREAD))
            {
                return;
            }
            live(|v| {
                for e in v {
                    e.panicked.store(true, Ordering::SeqCst);
                    e.tx.send(Input::Abort);
                }
            });
        }));
    });
}

/// 호스트를 띄운다. 키는 첫 입력으로 넣는다 — 인자·환경·설정 어디에도 실리지 않는다.
pub fn start(args: StartArgs, key: &Secret, sink: Sink) -> std::io::Result<Host> {
    start_with(args, key, sink, |a, e, t, r| {
        serve::serve(a, e, t, r, |_| {})
    })
}

fn start_with(
    args: StartArgs,
    key: &Secret,
    sink: Sink,
    run: impl FnOnce(ServeArgs, Emit, Tx, Rx) -> i32 + Send + 'static,
) -> std::io::Result<Host> {
    install_panic_hook();
    spawn::install();
    let (tx, rx) = serve::channel();
    tx.send(Input::Command(Command::Auth(key.expose().to_owned())));
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    let panicked = Arc::new(AtomicBool::new(false));
    // 닫힌 뒤에는 보내지 않는다 — 버려진 태스크의 늦은 이벤트가 끝 뒤에 오지 않게.
    let gate = Arc::new(Mutex::new(Some(sink)));
    let out = Arc::clone(&gate);
    let send = Arc::new(move |m| {
        if let Some(s) = out.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            s(m);
        }
    });
    let (told, withdrawn) = (Arc::clone(&send), Arc::clone(&send));
    let emit = Emit::new(move |e| send(HostMsg::Event(e)))
        .with_exec_abandoned(move || told(HostMsg::ExecAbandoned))
        .with_confirm_withdrawn(move |id| withdrawn(HostMsg::ConfirmWithdrawn(id)));
    let serve_args = ServeArgs {
        server: args.server,
        home: args.home,
        browser_enabled: args.browser_enabled,
        allow_insecure_http: args.allow_insecure_http,
        env: env_snapshot(),
    };
    live(|v| {
        v.push(Entry {
            id,
            tx: tx.clone(),
            panicked: Arc::clone(&panicked),
        });
    });
    let host = Host(tx.clone());
    let spawned = std::thread::Builder::new()
        .name("omk-app-host".to_owned())
        .spawn(move || {
            let code = catch_unwind(AssertUnwindSafe(|| run(serve_args, emit, tx, rx)))
                .unwrap_or(serve::PANIC_EXIT);
            live(|v| v.retain(|e| e.id != id));
            let code = if panicked.load(Ordering::SeqCst) {
                serve::PANIC_EXIT
            } else {
                code
            };
            let sink = gate.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(s) = sink {
                s(HostMsg::Exited(code));
            }
        });
    match spawned {
        Ok(_) => Ok(host),
        Err(e) => {
            live(|v| v.retain(|x| x.id != id));
            Err(e)
        }
    }
}

/// 서버 주소에서 웹 주소를 찾는다(막는 호출 — 일꾼 스레드에서). 못 찾으면 넣은 주소.
pub fn web_url(server: &str) -> String {
    let Ok(rt) = host_runtime() else {
        return server.to_owned();
    };
    let e = rt.block_on(omk_bridge_host::discover(server));
    rt.shutdown_timeout(Duration::from_millis(serve::RUNTIME_SHUTDOWN_MS));
    e.web_url
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::sync::mpsc;
    use std::time::Duration;

    use omk_bridge_host::event::Event;
    use omk_bridge_host::serve;

    use super::{HostMsg, StartArgs, start, start_with};
    use crate::keys::Secret;

    /// 시험 하나를 자기 프로세스에서 혼자 돌린다 — 그 프로세스 안이면 참이다. 패닉 훅은 프로세스에 하나라, 나란히 도는 다른 시험이 실패(패닉)해도
    /// 여기서 도는 호스트가 101 로 내려간다.
    fn alone(test: &str) -> bool {
        const CHILD: &str = "OMK_APP_HOST_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("host::tests::{test}")])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
        false
    }

    fn args(home: &std::path::Path) -> StartArgs {
        StartArgs {
            // 아무도 듣지 않는 자리 — 폴더를 연결하지 않으므로 붙지 않는다.
            server: "http://127.0.0.1:9".into(),
            home: home.to_str().unwrap().into(),
            browser_enabled: false,
            allow_insecure_http: false,
        }
    }

    fn home(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("omk-app-host-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn until_exit(rx: &mpsc::Receiver<HostMsg>) -> Vec<HostMsg> {
        let mut all = Vec::new();
        while let Ok(m) = rx.recv_timeout(Duration::from_secs(20)) {
            let end = matches!(m, HostMsg::Exited(_));
            all.push(m);
            if end {
                break;
            }
        }
        all
    }

    #[test]
    fn a_dropped_host_ends_with_one_exited() {
        if !alone("a_dropped_host_ends_with_one_exited") {
            return;
        }
        let h = home("drop");
        let (tx, rx) = mpsc::channel();
        let host = start(
            args(&h),
            &Secret::new("omk_live_test").unwrap(),
            Box::new(move |m| tx.send(m).unwrap_or(())),
        )
        .unwrap();
        drop(host);
        let got = until_exit(&rx);
        assert_eq!(got.last(), Some(&HostMsg::Exited(0)), "{got:?}");
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        let _ = std::fs::remove_dir_all(&h);
    }

    /// 허용한 명령을 실행하지 않았다는 알림도 같은 길로 오고, 끝난 뒤에는 오지 않는다.
    #[test]
    fn an_abandoned_command_reaches_the_app() {
        if !alone("an_abandoned_command_reaches_the_app") {
            return;
        }
        let h = home("abandoned");
        let (tx, rx) = mpsc::channel();
        let _host = start_with(
            args(&h),
            &Secret::new("k").unwrap(),
            Box::new(move |m| tx.send(m).unwrap_or(())),
            |_, e, _, _| {
                e.exec_abandoned();
                let late = e.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(100));
                    late.exec_abandoned();
                });
                0
            },
        )
        .unwrap();
        assert_eq!(
            until_exit(&rx),
            [HostMsg::ExecAbandoned, HostMsg::Exited(0)]
        );
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
        let _ = std::fs::remove_dir_all(&h);
    }

    /// 호스트 런타임의 태스크 패닉은 앱을 끝내지 않고 그 호스트를 101 로 내린다. 끝난 뒤의 이벤트는 버린다.
    #[test]
    fn a_panic_in_the_host_is_an_exit() {
        if !alone("a_panic_in_the_host_is_an_exit") {
            return;
        }
        let h = home("panic");
        let (tx, rx) = mpsc::channel();
        let _host = start_with(
            args(&h),
            &Secret::new("k").unwrap(),
            Box::new(move |m| tx.send(m).unwrap_or(())),
            |a, e, t, r| {
                let late = e.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(1500));
                    late.emit(Event::BrowserStopped);
                });
                serve::serve(a, e, t, r, |_| {
                    tokio::spawn(async { panic!("시험") });
                })
            },
        )
        .unwrap();
        let got = until_exit(&rx);
        assert_eq!(got.last(), Some(&HostMsg::Exited(101)), "{got:?}");
        assert!(rx.recv_timeout(Duration::from_secs(3)).is_err());
        let _ = std::fs::remove_dir_all(&h);
    }

    /// 대화 엔진의 스레드와 그 런타임 일꾼의 패닉은 도는 호스트를 내리지 않는다.
    #[test]
    fn a_panic_in_the_chat_engine_leaves_the_host() {
        if !alone("a_panic_in_the_chat_engine_leaves_the_host") {
            return;
        }
        let h = home("engine");
        let (tx, rx) = mpsc::channel();
        let host = start_with(
            args(&h),
            &Secret::new("k").unwrap(),
            Box::new(move |m| tx.send(m).unwrap_or(())),
            |a, e, t, r| serve::serve(a, e, t, r, |_| {}),
        )
        .unwrap();
        let (tx, engine_said) = mpsc::channel();
        let engine = crate::agent::Engine::start(
            crate::agent::Args {
                ctx: omk_desk::context::Context {
                    home: h.to_str().unwrap().into(),
                    dir: h.join(".openmake"),
                    insecure_http: false,
                },
                strings: crate::l10n::Strings::new(crate::l10n::Lang::Ko),
                key: std::sync::Arc::new(|_| {
                    // 이 태스크는 런타임의 일꾼이 돌린다.
                    drop(tokio::spawn(async { panic!("일꾼") }));
                    std::thread::sleep(Duration::from_millis(300));
                    panic!("엔진")
                }),
            },
            Box::new(move |m| tx.send(m).unwrap_or(())),
        )
        .unwrap();
        engine.open(crate::agent::Open {
            folder: h.to_str().unwrap().into(),
            provider: omk_desk::providers::Provider {
                name: "local".into(),
                base_url: "http://127.0.0.1:9/v1".into(),
                key: omk_desk::providers::KeySource::None,
                model: Some("m".into()),
                context_tokens: None,
                models: std::collections::BTreeMap::new(),
                usage_in_stream: true,
            },
            start: omk_desk::desk::Start::New,
            hide: Vec::new(),
            agreed: None,
        });
        assert_eq!(
            engine_said.recv_timeout(Duration::from_secs(20)),
            Ok(crate::agent::Msg::Closed)
        );
        // 호스트는 돌고 있다가, 끈을 놓을 때 정상으로 끝난다.
        assert!(!matches!(
            rx.recv_timeout(Duration::from_secs(1)),
            Ok(HostMsg::Exited(_))
        ));
        drop(host);
        assert_eq!(until_exit(&rx).last(), Some(&HostMsg::Exited(0)));
        let _ = std::fs::remove_dir_all(&h);
    }
}
