//! 자격증명 자리가 링크이고 그것이 가리키는 폴더 쪽을 연결했을 때 — 파일 도구도 샌드박스와 같은 자리를 닫는다. 홈은 임시 폴더다.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::os::unix::fs::symlink;

use omk_agent::{Access, ChangePolicy, Tools, Unread};
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::ConfirmAnswer;
use omk_bridge_core::msg::{BridgeMsg, BridgeResult};
use serde_json::{Value, json};
use support::{Asked, Tmp, block, exec_core, exec_host, folder};

const BODY: &str = "marked body";
/// 연결한 폴더(`w`) 안의 닫힌 파일.
const CLOSED: [&str; 5] = [
    "ssh/plain",
    "config/gcloud/plain",
    "one.txt",
    "own/new.json",
    "own/sessions/a.json",
];
const OPEN: [&str; 3] = ["open.txt", "config/other", "own/bin/tool"];

fn put(t: &Tmp, p: &str) {
    let p = t.0.join("w").join(p);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, format!("{BODY}\n")).unwrap();
}

fn same(t: &Tmp, p: &str) -> bool {
    std::fs::read_to_string(t.0.join("w").join(p)).is_ok_and(|s| s == format!("{BODY}\n"))
}

/// 홈의 `.ssh`·`.config`·`.openmake` 와 `.aws` 안의 파일 하나가 연결한 폴더 안을 가리킨다.
fn home() -> Tmp {
    let t = folder();
    for p in CLOSED.into_iter().chain(OPEN) {
        put(&t, p);
    }
    std::fs::create_dir_all(t.0.join(".aws")).unwrap();
    for (to, from) in [
        ("w/ssh", ".ssh"),
        ("w/config", ".config"),
        ("w/own", ".openmake"),
        ("w/one.txt", ".aws/one"),
    ] {
        symlink(t.0.join(to), t.0.join(from)).unwrap();
    }
    // 연결한 폴더 안의 링크로 돌아가도 같다.
    symlink("ssh", t.0.join("w/around")).unwrap();
    t
}

async fn tools(t: &Tmp) -> Tools {
    let core = exec_core(t, &Asked::new([]));
    Tools::new(core, 5000, ChangePolicy::Allow).await.unwrap()
}

#[test]
fn agent_tools_refuse_closed_places_by_where_they_lead() {
    let t = home();
    block(async {
        let tools = tools(&t).await;
        let call =
            async |name: &str, a: Value| tools.call(Access::Full, name, &a.to_string()).await;
        for p in CLOSED.into_iter().chain(["around/plain"]) {
            for (name, args) in [
                ("read", json!({"path": p})),
                (
                    "code_nav",
                    json!({"op": "grep", "pattern": "marked", "path": p}),
                ),
                ("code_nav", json!({"op": "files", "path": p})),
                ("diagnostics", json!({"path": p})),
                (
                    "edit",
                    json!({"path": p, "old": "marked", "new": "changed"}),
                ),
                ("write", json!({"path": p, "content": "changed"})),
                ("delete", json!({"path": p})),
            ] {
                let r = call(name, args).await;
                assert!(!r.ok && !r.text.contains(BODY), "{p} {name}: {r:?}");
                assert!(same(&t, p), "{p} {name}");
            }
            assert!(tools.real_file(p).await.is_err(), "{p}");
            assert!(tools.text(p).await.is_err(), "{p}");
            assert_eq!(tools.body(p).await, Err(Unread::Private), "{p}");
        }
        for d in ["ssh", "around", "own", "config/gcloud"] {
            assert!(!call("list", json!({"path": d})).await.ok, "{d}");
            assert!(!call("test_detect", json!({"path": d})).await.ok, "{d}");
            assert!(tools.entries(d).await.is_err(), "{d}");
            assert_eq!(tools.listed(d, 9).await, Err(Unread::Private), "{d}");
        }
        let r = call("write", json!({"path": "ssh/new", "content": "x"})).await;
        assert!(!r.ok && !t.0.join("w/ssh/new").exists(), "{r:?}");

        for a in [
            json!({"op": "grep", "pattern": "marked"}),
            json!({"op": "files"}),
        ] {
            let r = call("code_nav", a).await;
            for p in CLOSED {
                assert!(!r.text.contains(p), "{p}: {}", r.text);
            }
            assert!(
                r.text.contains("open.txt") && r.text.contains("config/other"),
                "{}",
                r.text
            );
        }
        assert_eq!(
            tools.entries("").await.unwrap(),
            ["a.txt", "config/", "open.txt", "src/"]
        );
        let got = tools.listed("", 9).await.unwrap();
        let names: Vec<_> = got.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["config", "src", "a.txt", "open.txt"]);
        let found = tools.found().await.unwrap().files;
        assert!(
            !found.iter().any(|f| CLOSED.contains(&f.as_str())),
            "{found:?}"
        );
        assert!(found.contains(&"config/other".into()), "{found:?}");
        for p in OPEN {
            assert!(call("read", json!({"path": p})).await.ok, "{p}");
        }
        let r = call(
            "edit",
            json!({"path": "open.txt", "old": "marked", "new": "x"}),
        )
        .await;
        assert!(r.ok, "{r:?}");
    });
}

/// 서버가 부르는 kind 도 같은 자리를 닫는다 — 코어가 스스로 본다.
#[test]
fn core_kinds_refuse_closed_places() {
    let t = home();
    block(async {
        let core = exec_core(&t, &Asked::new([]));
        core.prepare().await;
        let send =
            async |m: Value| -> BridgeResult { core.handle_exec(&BridgeMsg::from_json(&m)).await };
        for p in CLOSED.into_iter().chain(["around/plain"]) {
            for m in [
                json!({"kind": "read", "path": p}),
                json!({"kind": "write", "path": p, "contentB64": "eA=="}),
                json!({"kind": "delete", "path": p}),
                json!({"kind": "code_nav", "op": "grep", "pattern": "marked", "path": p}),
                json!({"kind": "lsp_diagnostics", "paths": [p]}),
            ] {
                let r = send(m.clone()).await;
                let hidden = m["kind"] == "code_nav" && !format!("{r:?}").contains(BODY);
                assert!(!r.ok || hidden, "{m}: {r:?}");
                assert!(same(&t, p), "{m}");
            }
        }
        for m in [
            json!({"kind": "list", "path": "ssh"}),
            json!({"kind": "folders", "path": "ssh"}),
            json!({"kind": "test_runner", "path": "ssh"}),
            json!({"kind": "listAll", "folder": "ssh"}),
            // 닫힌 자리가 든 폴더째 지우기.
            json!({"kind": "delete", "path": "config"}),
        ] {
            let r = send(m.clone()).await;
            assert!(!r.ok, "{m}: {r:?}");
        }
        assert!(CLOSED.iter().all(|p| same(&t, p)));
        let r = send(json!({"kind": "listAll"})).await;
        let all = r.entries.unwrap();
        assert!(all.iter().any(|e| e == "config/other"), "{all:?}");
        assert!(!all.iter().any(|e| CLOSED.contains(&&**e)), "{all:?}");
        let r = send(json!({"kind": "folders"})).await;
        assert_eq!(r.entries.unwrap(), ["config", "src"]);
        // 링크를 지우는 것은 링크만 지운다.
        assert!(send(json!({"kind": "delete", "path": "around"})).await.ok);
        assert!(same(&t, "ssh/plain"));
    });
}

/// 링크가 없어도 홈을 연결하면 홈의 자격증명 자리는 닫힌다.
#[test]
fn connected_home_keeps_its_own_places_closed() {
    let t = folder();
    for p in [
        "../.ssh/plain",
        "../.aws/plain",
        "../.openmake/new.json",
        "../work/ok",
    ] {
        put(&t, p);
    }
    block(async {
        let core = at(&t, "");
        core.prepare().await;
        let send = async |m: Value| core.handle_exec(&BridgeMsg::from_json(&m)).await;
        for p in [".ssh/plain", ".aws/plain", ".openmake/new.json"] {
            assert!(!send(json!({"kind": "read", "path": p})).await.ok, "{p}");
        }
        assert!(send(json!({"kind": "read", "path": "work/ok"})).await.ok);
        let r = send(json!({"kind": "code_nav", "op": "grep", "pattern": "marked"})).await;
        let got = format!("{r:?}");
        assert!(
            got.contains("work/ok") && !got.contains(".ssh") && !got.contains(".aws"),
            "{got}"
        );
    });
}

/// 전에 가리키던 곳으로 적힌 자리는 링크가 없어도 닫힌다.
#[test]
fn places_the_sandbox_remembers_stay_closed() {
    let t = folder();
    for p in ["ssh/plain", "own/new.json", "own/bin/tool", "open.txt"] {
        put(&t, p);
    }
    let real = |p: &str| t.0.join("w").join(p).canonicalize().unwrap();
    std::fs::create_dir_all(t.0.join(".openmake")).unwrap();
    std::fs::write(
        t.0.join(".openmake/linux-sandbox.json"),
        json!({"places": {".ssh": [real("ssh")], ".openmake": [real("own")]}}).to_string(),
    )
    .unwrap();
    block(async {
        let core = at(&t, "w");
        core.prepare().await;
        let send = async |m: Value| core.handle_exec(&BridgeMsg::from_json(&m)).await;
        for (p, open) in [
            ("ssh/plain", false),
            ("own/new.json", false),
            ("own/bin/tool", true),
            ("open.txt", true),
        ] {
            let r = send(json!({"kind": "read", "path": p})).await;
            assert_eq!(r.ok, open, "{p}: {r:?}");
        }
        for d in ["w/ssh", "w/own"] {
            let r = Tools::new(at(&t, d), 5000, ChangePolicy::Allow).await;
            assert!(r.is_err(), "{d}");
        }
        // 적어 두는 파일 자신은 그 폴더를 연결해도 닫힌다.
        let core = at(&t, ".openmake");
        core.prepare().await;
        for m in [
            json!({"kind": "read", "path": "linux-sandbox.json"}),
            json!({"kind": "write", "path": "linux-sandbox.json", "contentB64": "e30="}),
            json!({"kind": "delete", "path": "linux-sandbox.json"}),
        ] {
            let r = core.handle_exec(&BridgeMsg::from_json(&m)).await;
            let why = r.error.clone().unwrap_or_default();
            assert!(why.contains("자격증명"), "{m}: {r:?}");
        }
    });
}

/// 지우기는 디스크의 실제 표기로 판정한다 — 어떻게 적어도 같은 자리면 같은 답이다.
#[cfg(target_os = "macos")]
#[test]
fn delete_judges_the_real_name() {
    let t = folder();
    for p in [
        "../.ssh/plain",
        "../.config/gh/plain",
        "../한글/ssh/plain",
        "../work/ok",
    ] {
        put(&t, p);
    }
    symlink(t.0.join("한글/ssh"), t.0.join(".aws")).unwrap();
    let apart = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}";
    block(async {
        let core = at(&t, "");
        core.prepare().await;
        let send = async |m: Value| core.handle_exec(&BridgeMsg::from_json(&m)).await;
        for p in [
            ".SSH",
            ".\u{17f}sh",
            ".s\u{17f}h/plain",
            ".con\u{fb01}g",
            ".con\u{fb01}g/gh",
            apart,
            &format!("{apart}/ssh"),
            &format!("{apart}/s\u{17f}h/plain"),
        ] {
            let r = send(json!({"kind": "delete", "path": p})).await;
            assert!(r.error.unwrap_or_default().contains("자격증명"), "{p}");
        }
        // 아직 없는 이름도 같다.
        for p in [
            ".\u{212a}ube/config",
            ".gnupg/new",
            ".con\u{fb01}g/gcloud/x",
        ] {
            let r = send(json!({"kind": "write", "path": p, "contentB64": "eA=="})).await;
            assert!(r.error.unwrap_or_default().contains("자격증명"), "{p}");
        }
        assert!(send(json!({"kind": "delete", "path": "WORK"})).await.ok);
    });
    for p in [".ssh/plain", ".config/gh/plain", "한글/ssh/plain"] {
        assert!(t.0.join(p).exists(), "{p}");
    }
    assert!(!t.0.join("work").exists());
}

/// 가리키는 곳이 아직 없는 링크도 그 자리를 닫는다.
#[test]
fn a_place_that_does_not_exist_yet_is_closed() {
    let t = folder();
    put(&t, "open.txt");
    for (to, from) in [("w/dots/aws", ".aws"), ("w/cfg", ".config")] {
        symlink(to, t.0.join(from)).unwrap();
    }
    std::fs::create_dir_all(t.0.join(".kube")).unwrap();
    symlink("../w/dots/kube.yml", t.0.join(".kube/config")).unwrap();
    block(async {
        let core = at(&t, "w");
        core.prepare().await;
        let write = async |p: &str| {
            let m = json!({"kind": "write", "path": p, "contentB64": "eA=="});
            core.handle_exec(&BridgeMsg::from_json(&m)).await.ok
        };
        for p in ["dots/aws/credentials", "dots/kube.yml", "cfg/gcloud/x"] {
            assert!(!write(p).await, "{p}");
        }
        for p in ["dots/other", "cfg/app/x"] {
            assert!(write(p).await, "{p}");
        }
    });
}

/// 닫힌 자리를 정하지 못하면 파일도 다루지 않는다. 준비가 되면 다시 다룬다.
#[test]
fn files_are_refused_until_the_closed_places_are_known() {
    use std::os::unix::fs::PermissionsExt;
    let t = folder();
    put(&t, "open.txt");
    let lock = t.0.join("lock");
    std::fs::create_dir_all(lock.join("home")).unwrap();
    let mode = |m| std::fs::set_permissions(&lock, PermissionsExt::from_mode(m)).unwrap();
    let mut host = exec_host(&t, &Asked::new([]));
    host.home = lock.join("home").to_str().unwrap().to_owned();
    let core = BridgeCore::new(BridgeCoreOptions {
        folder: t.0.join("w").to_str().unwrap().to_owned(),
        fs_timeout_ms: 5000,
        on_task_end: None,
    })
    .unwrap()
    .with_exec_host(host);
    block(async {
        mode(0o000);
        // root 는 권한에 막히지 않는다.
        if std::fs::metadata(lock.join("home")).is_ok() {
            mode(0o755);
            return;
        }
        core.prepare().await;
        for m in [
            json!({"kind": "read", "path": "open.txt"}),
            json!({"kind": "list"}),
            json!({"kind": "listAll"}),
            json!({"kind": "folders"}),
            json!({"kind": "code_nav", "op": "files"}),
            json!({"kind": "write", "path": "open.txt", "contentB64": "eA=="}),
            json!({"kind": "delete", "path": "open.txt"}),
        ] {
            let r = core.handle_exec(&BridgeMsg::from_json(&m)).await;
            let why = r.error.unwrap_or_default();
            assert!(why.contains("준비하지 못해"), "{m}: {why}");
        }
        let end = json!({"kind": "task_end", "taskId": "t"});
        assert!(core.handle_exec(&BridgeMsg::from_json(&end)).await.ok);
        mode(0o755);
        core.prepare().await;
        let m = json!({"kind": "read", "path": "open.txt"});
        assert!(core.handle_exec(&BridgeMsg::from_json(&m)).await.ok);
    });
    assert!(same(&t, "open.txt"));
}

/// 준비가 시간을 넘겨도 같다. 늦은 것이 풀리면 다시 연결하지 않아도 파일과 명령이 함께 돌아오고, 지키는 것은 그대로다.
#[test]
fn files_come_back_after_preparing_timed_out() {
    for reconnected in [false, true] {
        let t = folder();
        for p in ["open.txt", "shut/key", "store.git/config"] {
            put(&t, p);
        }
        std::fs::remove_dir_all(t.0.join("w/.git")).unwrap();
        std::fs::write(t.0.join("w/.git"), "gitdir: store.git\n").unwrap();
        symlink(t.0.join("w/shut"), t.0.join(".aws")).unwrap();
        let core = BridgeCore::new(BridgeCoreOptions {
            folder: t.0.join("w").to_str().unwrap().to_owned(),
            fs_timeout_ms: 500,
            on_task_end: None,
        })
        .unwrap()
        .with_exec_host(exec_host(&t, &Asked::new([ConfirmAnswer::Yes])));
        // 작업 스레드를 하나만 두어, 그것을 붙들면 준비가 반드시 시간을 넘긴다.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let ask = async |m: Value| core.handle_exec(&BridgeMsg::from_json(&m)).await;
        let read = |p: &str| json!({"kind": "read", "path": p});
        let (free, held) = std::sync::mpsc::channel::<()>();
        rt.block_on(async {
            if reconnected {
                core.prepare().await;
                assert!(ask(read("open.txt")).await.ok);
            }
            let busy = tokio::task::spawn_blocking(move || held.recv().is_ok());
            core.prepare().await;
            let why = core.closed().await.unwrap_err();
            assert!(why.contains("준비하지 못해"), "{why}");
            drop(free);
            busy.await.unwrap();

            let r = ask(read("open.txt")).await;
            assert!(r.ok, "{reconnected} {:?}", r.error);
            assert!(!ask(read("shut/key")).await.ok);
            let m = json!({"kind": "write", "path": "store.git/config", "contentB64": "eA=="});
            assert!(!ask(m).await.ok);
            let r = ask(json!({"kind": "exec", "command": "echo ran"})).await;
            assert_eq!(r.stdout.as_deref(), Some("ran\n"), "{:?}", r.error);
        });
    }
}

/// 샌드박스의 기록을 읽지 못하면 전에 가리키던 곳을 모르므로 파일도 다루지 않는다.
#[test]
fn files_are_refused_when_the_record_is_unreadable() {
    let t = folder();
    put(&t, "open.txt");
    let own = t.0.join(".openmake");
    std::fs::create_dir_all(&own).unwrap();
    let record = own.join("linux-sandbox.json");
    std::fs::write(&record, "{").unwrap();
    block(async {
        let core = at(&t, "w");
        let m = json!({"kind": "read", "path": "open.txt"});
        core.prepare().await;
        let r = core.handle_exec(&BridgeMsg::from_json(&m)).await;
        let why = r.error.unwrap_or_default();
        assert!(why.contains("linux-sandbox.json"), "{why}");
        std::fs::remove_file(&record).unwrap();
        core.prepare().await;
        assert!(core.handle_exec(&BridgeMsg::from_json(&m)).await.ok);
    });
}

/// 닫힌 자리의 글 — 폴더 자신은 `.` 로, 닫힌 자리가 든 폴더는 까닭을 달리 적는다.
#[test]
fn refusals_name_the_place() {
    let t = home();
    block(async {
        let say = async |dir: &str, m: Value| {
            let core = at(&t, dir);
            core.prepare().await;
            let r = core.handle_exec(&BridgeMsg::from_json(&m)).await;
            r.error.unwrap_or_default()
        };
        let own = say("w/ssh", json!({"kind": "list"})).await;
        assert_eq!(own, "자격증명이 있을 수 있는 자리라 다루지 않습니다: .");
        let holds = say("w", json!({"kind": "delete", "path": "config"})).await;
        assert_eq!(
            holds,
            "자격증명이 들어 있을 수 있어 폴더째 지우지 않습니다: config"
        );
    });
}

fn at(t: &Tmp, dir: &str) -> BridgeCore {
    BridgeCore::new(BridgeCoreOptions {
        folder: t.0.join(dir).to_str().unwrap().to_owned(),
        fs_timeout_ms: 5000,
        on_task_end: None,
    })
    .unwrap()
    .with_exec_host(exec_host(t, &Asked::new([])))
}

#[test]
fn a_folder_inside_a_closed_place_is_not_a_work_folder() {
    let t = home();
    std::fs::create_dir_all(t.0.join("w/ssh/sub")).unwrap();
    block(async {
        for d in [
            "w/ssh",
            "w/ssh/sub",
            "w/config/gcloud",
            "w/own",
            "w/own/bin",
        ] {
            let r = Tools::new(at(&t, d), 5000, ChangePolicy::Allow).await;
            assert!(r.is_err(), "{d}");
        }
        for d in ["w", "w/config"] {
            let r = Tools::new(at(&t, d), 5000, ChangePolicy::Allow).await;
            assert!(r.is_ok(), "{d}");
        }
    });
}
