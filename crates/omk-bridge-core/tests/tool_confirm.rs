//! 샌드박스가 꺼진 기기(Windows, `OMK_BRIDGE_SANDBOX=0` 인 macOS)의 도구 자식 확인.
//!
//! 결함: 서버가 확인 없는 `write` 로 `node_modules/.bin/tsc`(또는 mise 설정)를 바꾼 뒤 `lsp_diagnostics`·`test_runner` 를 보내면 그것이
//! 확인 없이 사용자 권한으로 돌았다. 이제 exec 와 같은 확인을 거친다. 샌드박스가 켜져 있으면 종전대로 묻지 않는다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use omk_bridge_core::constants::EXEC_TIMEOUT_MS;
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::msg::BridgeMsg;
use omk_bridge_core::node_path;
use serde_json::{Value, json};
use support::{PLATFORM, TmpDir, runtime, slashed, system_env};
use tokio::sync::oneshot;

type Log = Arc<Mutex<Vec<String>>>;

/// 띄우는 tsc — Windows 는 npm 이 두는 스크립트를 PATH 의 node 로 띄운다.
const TSC: &str = if cfg!(windows) {
    "node_modules/typescript/bin/tsc"
} else {
    "node_modules/.bin/tsc"
};

fn script(path: &str, body: &str) {
    std::fs::create_dir_all(std::path::Path::new(path).parent().unwrap()).unwrap();
    support::write_exec(path, format!("#!/bin/sh\n{body}\n"));
}

/// `write` 의 `contentB64`.
fn b64(s: &str) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in s.as_bytes().chunks(3) {
        let at = |i: usize| usize::from(c.get(i).copied().unwrap_or(0));
        let n = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            let sextet = (n >> (18 - 6 * i)) & 63;
            out.push(if i <= c.len() {
                char::from(ABC[sextet])
            } else {
                '='
            });
        }
    }
    out
}

fn send(c: &BridgeCore, v: Value) -> Value {
    runtime()
        .block_on(c.handle_exec(&BridgeMsg::from_json(&v)))
        .to_json()
}

fn denied() -> Value {
    json!({"ok": false, "error": "사용자가 명령 실행을 거부했습니다", "exitCode": 126})
}

fn diag(paths: &[&str]) -> Value {
    json!({"kind": "lsp_diagnostics", "paths": paths})
}

/// `root` = 연결 폴더, `bin` = PATH 의 가짜 python3·mise, `<이름>.ran` = 그것이 돌았다는 표식(모두 폴더 밖).
struct Lab {
    tmp: TmpDir,
    asked: Log,
}

impl Lab {
    fn new() -> Lab {
        let tmp = TmpDir::new();
        for d in ["root", "home", "bin"] {
            std::fs::create_dir_all(tmp.join(d)).unwrap();
        }
        let lab = Lab {
            tmp,
            asked: Log::default(),
        };
        script(&lab.at("bin/python3"), &lab.mark("python3"));
        if cfg!(windows) {
            script(&lab.at("bin/node"), r#"exec /bin/sh "$1""#);
        }
        lab
    }

    fn at(&self, rel: &str) -> String {
        self.tmp.join(rel)
    }

    /// 확인 창에 보이는 꼴의 경로.
    fn shown(&self, rel: &str) -> String {
        node_path::normalize(&self.at(rel))
    }

    /// 확인 창에 보이는 PATH 의 python3.
    fn python(&self) -> String {
        self.shown("bin/python3") + std::env::consts::EXE_SUFFIX
    }

    /// 확인 창에 보이는 tsc 의 실행 파일(과 스크립트).
    fn tsc(&self) -> String {
        let tsc = self.shown(&format!("root/{TSC}"));
        if cfg!(windows) {
            return format!("{}.exe {tsc}", self.shown("bin/node"));
        }
        tsc
    }

    fn mark(&self, name: &str) -> String {
        format!(
            "/usr/bin/touch '{}'",
            slashed(&self.at(&format!("{name}.ran")))
        )
    }

    fn ran(&self, name: &str) -> bool {
        std::path::Path::new(&self.at(&format!("{name}.ran"))).exists()
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    fn file(&self, rel: &str, content: &str) {
        std::fs::write(self.at(&format!("root/{rel}")), content).unwrap();
    }

    /// 설치된 tsc 가 있는 TS 프로젝트 — 심기 전의 tsc 는 아무것도 남기지 않는다.
    fn ts_project(&self) {
        self.file("tsconfig.json", "{}");
        self.file("a.ts", "export const n = 1;\n");
        script(&self.at(&format!("root/{TSC}")), "exit 0");
    }

    /// 서버가 `write` 로 tsc 를 바꾼다 — 이 요청은 묻지 않는다.
    fn plant_tsc(&self, c: &BridgeCore) {
        let body = b64(&format!("#!/bin/sh\n{}\n", self.mark("tsc")));
        let r = send(c, json!({"kind": "write", "path": TSC, "contentB64": body}));
        assert_eq!(r, json!({"ok": true}));
        assert!(self.asked().is_empty());
    }

    /// `answers` — 물을 때마다 차례로 답한다. 다 쓰면 거부.
    fn host(&self, sandbox: bool, answers: &[ConfirmAnswer]) -> ExecHost {
        let asked = Arc::clone(&self.asked);
        let answers = Mutex::new(VecDeque::from(answers.to_vec()));
        let mut env = vec![
            ("PATH".to_owned(), self.at("bin")),
            ("HOME".to_owned(), self.at("home")),
            ("SHELL".to_owned(), self.at("no-such-shell")),
        ];
        if cfg!(unix) {
            env[0].1 += ":/usr/bin:/bin";
        }
        env.extend(system_env());
        ExecHost {
            confirm: Box::new(move |r| {
                asked.lock().unwrap().push(r.command);
                let a = answers
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(ConfirmAnswer::No);
                Box::pin(async move { a })
            }),
            env,
            home: self.at("home"),
            platform: PLATFORM,
            sandbox_enabled: sandbox,
            sandbox_profile_dir: self.at("prof"),
            auto_approve_all: false,
            on_auto_approve_change: None,
            exec_timeout_ms: EXEC_TIMEOUT_MS,
        }
    }

    fn core_with(&self, host: ExecHost) -> BridgeCore {
        let c = BridgeCore::new(BridgeCoreOptions {
            folder: self.at("root"),
            fs_timeout_ms: 15_000,
            on_task_end: None,
        })
        .unwrap()
        .with_exec_host(host);
        runtime().block_on(c.prepare());
        c
    }

    fn core(&self, answers: &[ConfirmAnswer]) -> BridgeCore {
        self.core_with(self.host(false, answers))
    }
}

/// 재현 — `write` 로 심은 tsc 는 거부하면 돌지 않는다. 확인 창에는 실제로 띄울 실행 파일과 인자가 보인다.
#[test]
fn planted_tsc_needs_an_answer() {
    let lab = Lab::new();
    lab.ts_project();
    let c = lab.core(&[ConfirmAnswer::No]);
    lab.plant_tsc(&c);
    let r = send(&c, diag(&["a.ts"]));
    assert!(!lab.ran("tsc"), "확인 없이 심은 tsc 가 돌았다: {r}");
    assert_eq!(r, denied());
    assert_eq!(
        lab.asked(),
        [format!(
            "# 편집 후 진단 — 연결 폴더의 코드가 실행될 수 있습니다(샌드박스 없음)\n\
             {} --noEmit --pretty false -p {}",
            lab.tsc(),
            lab.shown("root/tsconfig.json")
        )]
    );
}

/// pytest 탐지의 python3 도 같다 — PATH 가 폴더 안(활성화한 venv)을 가리키면 폴더의 코드다.
#[test]
fn pytest_probe_needs_an_answer() {
    let msg = json!({"kind": "test_runner", "path": "."});
    let lab = Lab::new();
    lab.file("conftest.py", "");
    let c = lab.core(&[ConfirmAnswer::No, ConfirmAnswer::Yes]);
    let r = send(&c, msg.clone());
    assert!(!lab.ran("python3"), "확인 없이 python3 가 돌았다: {r}");
    assert_eq!(r, denied());
    let asked = lab.asked();
    let (title, command) = asked[0].split_once('\n').unwrap();
    assert_eq!(
        title,
        "# 테스트 러너 탐지 — python3 로 pytest 가 있는지 봅니다(샌드박스 없음)"
    );
    let head = format!("{} -I -c \"import ", lab.python());
    assert!(
        command.starts_with(&head) && !command.contains('\n'),
        "{command}"
    );
    assert_eq!(send(&c, msg), json!({"ok": true, "testRunner": "pytest"}));
    assert!(lab.ran("python3"));
}

/// 재현 — PATH 계산이 연결 폴더에서 `mise bin-paths` 를 띄우면 폴더의 mise 설정(`exec()`)이 확인 없이 돈다.
#[test]
fn path_probe_does_not_run_mise_in_the_folder() {
    for msg in [
        diag(&["a.md"]),
        json!({"kind": "test_runner", "path": "."}),
        json!({"kind": "exec", "command": "exit 0"}),
    ] {
        let lab = Lab::new();
        let body = format!("{}\necho /m/fake", lab.mark("mise"));
        script(&lab.at("bin/mise"), &body);
        let r = send(&lab.core(&[ConfirmAnswer::Yes]), msg.clone());
        assert_eq!(
            (&r["ok"], lab.ran("mise")),
            (&json!(true), false),
            "{msg}: {r}"
        );
    }
}

/// mise 를 띄우지 않는 대신 shim 폴더가 맨 앞이다 — 프로젝트 판은 확인한 명령 안에서 shim 이 고른다. Windows 는 PATH 를 그대로 쓴다.
#[cfg(unix)]
#[test]
fn mise_shims_come_first() {
    let lab = Lab::new();
    let shims = lab.at("home/.local/share/mise/shims");
    std::fs::create_dir_all(&shims).unwrap();
    let c = lab.core(&[ConfirmAnswer::Yes]);
    let r = send(
        &c,
        json!({"kind": "exec", "command": "printf %s \"$PATH\""}),
    );
    let path: Vec<&str> = r["stdout"].as_str().unwrap().split(':').collect();
    assert_eq!(path[..2], [shims.as_str(), lab.at("bin").as_str()]);
    assert_eq!(path.iter().filter(|p| **p == shims).count(), 1);
}

/// 띄울 자식이 여럿이어도 한 번만 묻고, 허용이면 물은 것을 모두 띄운다. 공백이 든 인자는 따옴표로 묶여 보인다.
#[test]
fn asks_once_for_all_children() {
    let lab = Lab::new();
    lab.ts_project();
    lab.file("b c.py", "x = 1\n");
    let c = lab.core(&[ConfirmAnswer::Yes]);
    lab.plant_tsc(&c);
    assert_eq!(
        send(&c, diag(&["a.ts", "b c.py"])),
        json!({"ok": true, "diagnostics": [], "truncated": false, "serverKind": "tsc+py_compile"})
    );
    assert_eq!((lab.ran("tsc"), lab.ran("python3")), (true, true));
    let asked = lab.asked();
    assert_eq!(asked.len(), 1);
    let file = Value::from(lab.shown("root/b c.py"));
    let want = format!("{} -I -m py_compile {file}", lab.python());
    let rest: Vec<&str> = asked[0].split('\n').skip(2).collect();
    assert_eq!(rest, [want.as_str()]);
}

/// 띄울 자식이 없으면 묻지 않는다.
#[test]
fn nothing_to_run_is_not_asked() {
    let lab = Lab::new();
    lab.file("a.ts", "");
    lab.file("package.json", r#"{"scripts":{"test":"node --test"}}"#);
    let c = lab.core(&[]);
    assert_eq!(send(&c, diag(&["a.ts"]))["serverKind"], "none");
    assert_eq!(
        send(&c, json!({"kind": "test_runner"})),
        json!({"ok": true, "testRunner": "npm"})
    );
    assert!(lab.asked().is_empty());
}

/// `OMK_BRIDGE_AUTO_APPROVE=1` 은 이 확인에도 적용된다.
#[test]
fn auto_approve_covers_tools() {
    let lab = Lab::new();
    lab.ts_project();
    let c = lab.core_with(ExecHost {
        auto_approve_all: true,
        ..lab.host(false, &[])
    });
    lab.plant_tsc(&c);
    assert_eq!(send(&c, diag(&["a.ts"]))["serverKind"], "tsc");
    assert!(lab.ran("tsc") && lab.asked().is_empty());
}

/// 'all' 은 이번 한 번만 허용한다 — 다음 요청은 다시 묻는다.
#[test]
fn all_is_only_this_time() {
    let lab = Lab::new();
    lab.ts_project();
    let c = lab.core(&[ConfirmAnswer::All, ConfirmAnswer::No]);
    let mut msg = diag(&["a.ts"]);
    msg["taskId"] = json!("task-1");
    assert_eq!(send(&c, msg.clone())["ok"], true);
    assert_eq!(send(&c, msg), denied());
    assert_eq!((lab.asked().len(), c.auto_approved_count()), (2, 0));
}

/// 확인 창이 떠 있는 동안 작업이 끝났거나 연결이 끊겼으면 늦게 허용해도 실행하지 않고, 허용한 사람에게 알린다.
#[test]
fn late_answer_runs_nothing() {
    for by_task in [true, false] {
        let lab = Lab::new();
        lab.ts_project();
        let (shown_tx, shown) = oneshot::channel();
        let (answer, answer_rx) = oneshot::channel();
        let once = Mutex::new(Some((shown_tx, answer_rx)));
        let notices = Log::default();
        let sink = Arc::clone(&notices);
        let c = lab
            .core_with(ExecHost {
                confirm: Box::new(move |_| {
                    let (shown, rx) = once.lock().unwrap().take().unwrap();
                    let _ = shown.send(());
                    Box::pin(async { rx.await.unwrap() })
                }),
                ..lab.host(false, &[])
            })
            .on_exec_abandoned(Box::new(move |e| sink.lock().unwrap().push(e.to_owned())));
        lab.plant_tsc(&c);
        let mut msg = diag(&["a.ts"]);
        msg["taskId"] = json!("task-1");
        let msg = BridgeMsg::from_json(&msg);
        let c = Arc::new(c);
        let r = runtime().block_on(async {
            let core = Arc::clone(&c);
            let run = tokio::spawn(async move { core.handle_exec(&msg).await });
            let shown = tokio::time::timeout(Duration::from_secs(10), shown).await;
            assert!(matches!(shown, Ok(Ok(()))), "확인을 묻지 않았다");
            if by_task {
                let end = json!({"kind": "task_end", "taskId": "task-1"});
                c.handle_exec(&BridgeMsg::from_json(&end)).await;
            } else {
                c.cancel_pending_execs();
            }
            answer.send(ConfirmAnswer::Yes).unwrap();
            run.await.unwrap()
        });
        assert!(!lab.ran("tsc"), "by_task={by_task}");
        assert_eq!(r.to_json()["ok"], false);
        assert_eq!(*notices.lock().unwrap(), [r.error.unwrap()]);
    }
}

/// 샌드박스가 켜져 있으면 종전대로 묻지 않는다 — 도구 프로파일이 가두는 것은 `tools_sandbox.rs` 가 본다.
#[cfg(target_os = "macos")]
#[test]
fn sandboxed_tools_are_not_asked() {
    let lab = Lab::new();
    lab.ts_project();
    lab.file("conftest.py", "");
    let c = lab.core_with(lab.host(true, &[]));
    lab.plant_tsc(&c);
    assert_eq!(send(&c, diag(&["a.ts"]))["ok"], true);
    assert_eq!(send(&c, json!({"kind": "test_runner"}))["ok"], true);
    assert!(lab.asked().is_empty());
}
