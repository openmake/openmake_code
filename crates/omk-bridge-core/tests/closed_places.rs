//! 파일 kind 의 닫힌 자리를 실제 디스크의 링크로 본다 — macOS·Linux·Windows 에서 같은 시험이 돈다(순수 계산은 conformance 의 `home-read`).
//! Windows 의 폴더 링크는 junction 과 심링크 둘 다다. 홈은 임시 폴더다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;

#[cfg(unix)]
use omk_bridge_core::constants::SECRET_LINK_LOOK_MAX;
use omk_bridge_core::constants::{
    APP_SUBPATHS, CLOSED_PLACE_ERROR, HOLDS_CLOSED_ERROR, SECRET_LINK_SCAN_MAX,
};
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::msg::{BridgeMsg, BridgeResult};
use omk_bridge_core::platform::Platform;
use serde_json::{Value, json};
use support::{TmpDir, runtime};

const BODY: &str = "marked body";
/// 연결 폴더 `w` 안의 닫힌 파일과 열린 파일.
const CLOSED: [&str; 6] = [
    "ssh/plain",
    "kube/plain",
    "one.txt",
    "hosts.yml",
    "own/new.json",
    "own/sessions/a.json",
];
const OPEN: [&str; 3] = ["open.txt", "in/x", "own/bin/tool"];

#[cfg(unix)]
fn link(to: &Path, from: &Path, _junction: bool) {
    std::os::unix::fs::symlink(to, from).unwrap();
}

#[cfg(windows)]
fn link(to: &Path, from: &Path, junction: bool) {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    use std::os::windows::process::CommandExt;
    if !junction {
        let made = if to.is_dir() {
            symlink_dir(to, from)
        } else {
            symlink_file(to, from)
        };
        return made.unwrap();
    }
    let line = format!("mklink /J \"{}\" \"{}\"", from.display(), to.display());
    let mut cmd = std::process::Command::new("cmd.exe");
    let out = cmd.raw_arg("/d").raw_arg("/c").raw_arg(line).output();
    assert!(out.unwrap().status.success());
}

fn put(p: &Path) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, BODY).unwrap();
}

/// 홈의 자격증명 자리들이 연결 폴더 안을 가리킨다.
fn home() -> TmpDir {
    let t = TmpDir::new();
    let at = |p: &str| Path::new(&t.path).join(p);
    for p in CLOSED.iter().chain(&OPEN) {
        put(&at("w").join(p));
    }
    for d in ["h/.aws", "h/.config/gh"] {
        std::fs::create_dir_all(at(d)).unwrap();
    }
    link(&at("w/ssh"), &at("h/.ssh"), false);
    // 가운데 링크를 거친다.
    link(&at("w/kube"), &at("w/in/way"), true);
    link(&at("w/in/way"), &at("h/.kube"), true);
    link(&at("w/own"), &at("h/.openmake"), true);
    link(&at("w/one.txt"), &at("h/.aws/one"), false);
    link(&at("w/hosts.yml"), &at("h/.config/gh/hosts.yml"), false);
    t
}

fn core(t: &TmpDir) -> BridgeCore {
    core_at(t, "w")
}

fn core_at(t: &TmpDir, folder: &str) -> BridgeCore {
    let home = t.join("h");
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let host = ExecHost {
        confirm: Box::new(|_| Box::pin(async { ConfirmAnswer::Yes })),
        env: vec![(key.to_owned(), home.clone())],
        home,
        platform: if cfg!(windows) {
            Platform::Win32
        } else {
            Platform::Darwin
        },
        sandbox_enabled: false,
        sandbox_profile_dir: t.join("prof"),
        auto_approve_all: false,
        on_auto_approve_change: None,
        exec_timeout_ms: 15_000,
    };
    let options = BridgeCoreOptions {
        folder: t.join(folder),
        fs_timeout_ms: 15_000,
        on_task_end: None,
    };
    BridgeCore::new(options).unwrap().with_exec_host(host)
}

#[test]
fn file_kinds_refuse_places_that_links_lead_to() {
    let t = home();
    let same = |p: &str| std::fs::read_to_string(t.join(&format!("w/{p}"))).unwrap() == BODY;
    runtime().block_on(async {
        let core = core(&t);
        core.prepare().await;
        let send =
            async |m: Value| -> BridgeResult { core.handle_exec(&BridgeMsg::from_json(&m)).await };
        let refused = async |m: Value, why: &str| {
            let r = send(m.clone()).await;
            assert!(!r.ok, "{m}: {r:?}");
            assert!(format!("{r:?}").contains(why), "{m}: {r:?}");
        };
        for p in CLOSED.into_iter().chain(["in/way/plain"]) {
            for m in [
                json!({"kind": "read", "path": p}),
                json!({"kind": "write", "path": p, "contentB64": "eA=="}),
                json!({"kind": "delete", "path": p}),
            ] {
                refused(m, CLOSED_PLACE_ERROR).await;
            }
        }
        for p in ["ssh/new", "kube/new"] {
            let m = json!({"kind": "write", "path": p, "contentB64": "eA=="});
            refused(m, CLOSED_PLACE_ERROR).await;
        }
        refused(json!({"kind": "list", "path": "ssh"}), CLOSED_PLACE_ERROR).await;
        // 가운데 링크와 그것이 든 폴더는 지우지 못한다.
        for p in ["in/way", "in"] {
            refused(json!({"kind": "delete", "path": p}), HOLDS_CLOSED_ERROR).await;
        }
        assert!(CLOSED.into_iter().chain(["in/way/plain"]).all(same));
        let all = send(json!({"kind": "listAll"})).await.entries.unwrap();
        let shown = |p: &str| all.iter().any(|e| e.replace('\\', "/") == p);
        assert!(!CLOSED.into_iter().any(shown), "{all:?}");
        for p in OPEN {
            let r = send(json!({"kind": "read", "path": p})).await;
            assert!(r.ok, "{p}: {r:?}");
        }
        assert!(send(json!({"kind": "delete", "path": "in/x"})).await.ok);
    });
}

/// 다 지키지 못하면 알린다 — 너무 깊거나 많은 링크가 실제로 있을 때만이다. 파일이 많기만 하면 알리지 않는다.
#[test]
fn links_beyond_the_limits_are_told() {
    let told = |set: &dyn Fn(&Path)| {
        let t = home();
        let h = Path::new(&t.path).join("h");
        std::fs::create_dir_all(h.join(".aws/a/b/c")).unwrap();
        set(&h);
        runtime().block_on(async {
            let core = core(&t);
            core.prepare().await;
            core.notice()
        })
    };
    let open = |h: &Path| h.parent().unwrap().join("w/open.txt");
    let many = |h: &Path| {
        for i in 0..SECRET_LINK_SCAN_MAX {
            put(&h.join(format!(".aws/y{i:03}"))); // 있던 링크(`one`)보다 뒤다.
        }
    };
    assert_eq!(told(&|_| ()), None);
    assert_eq!(told(&many), None);
    let deep = told(&|h| link(&open(h), &h.join(".aws/a/b/c/key"), false)).unwrap();
    assert!(deep.contains("key") && deep.contains("링크"), "{deep}");
    let late = told(&|h| {
        many(h);
        link(&open(h), &h.join(".aws/zz"), false);
    });
    assert!(late.unwrap().contains("zz"));
    let tool = told(&|h| {
        std::fs::create_dir_all(h.join(".config/gh/a/b")).unwrap();
        link(&open(h), &h.join(".config/gh/a/b/token"), false);
    });
    assert!(tool.unwrap().contains("token"));
    // 여럿이면 몇 개인지 말한다.
    let some = told(&|h| {
        for n in ["k1", "k2", "k3"] {
            link(&open(h), &h.join(".aws/a/b/c").join(n), false);
        }
    });
    let some = some.unwrap();
    assert!(some.contains("k1 등 3개"), "{some}");
    // 이미 닫힌 곳이나 홈을 가리키면 새는 것이 없다.
    let shut = told(&|h| {
        let w = h.parent().unwrap().join("w");
        link(&w.join("ssh"), &h.join(".aws/a/b/c/s"), false);
        link(h, &h.join(".aws/a/b/c/h"), false);
    });
    assert_eq!(shut, None);
}

/// 앱의 지원 폴더 — 파일 kind 도 다루지 않고, 그 폴더가 든 폴더를 통째로 지우지 않는다. 안에 파일이 많거나 깊은 링크가 있어도 알리지 않는다.
#[test]
fn app_folders_are_not_handled() {
    for app in APP_SUBPATHS {
        let t = home();
        let at = |p: &str| Path::new(&t.path).join("h").join(p);
        let up = app.rsplit_once('/').unwrap().0;
        put(&at(app).join("x"));
        put(&at(app).join("a/b/c/x"));
        put(&at(up).join("Other/x"));
        let open = Path::new(&t.path).join("w/open.txt");
        link(&open, &at(app).join("a/b/c/key"), false);
        runtime().block_on(async {
            // 홈을 연결하면 그 안의 것을, 그 폴더를 연결하면 모두 거절한다.
            for (root, inside) in [
                ("h", format!("{app}/")),
                (&*format!("h/{app}"), String::new()),
            ] {
                let core = core_at(&t, root);
                core.prepare().await;
                assert_eq!(core.notice(), None, "{root}");
                let send = async |m: Value| core.handle_exec(&BridgeMsg::from_json(&m)).await;
                for m in [
                    json!({"kind": "read", "path": format!("{inside}x")}),
                    json!({"kind": "write", "path": format!("{inside}new"), "contentB64": "eA=="}),
                    json!({"kind": "delete", "path": format!("{inside}x")}),
                    json!({"kind": "list", "path": format!("{inside}a")}),
                ] {
                    let r = send(m.clone()).await;
                    assert!(!r.ok, "{root} {m}: {r:?}");
                    assert!(format!("{r:?}").contains(CLOSED_PLACE_ERROR), "{m}: {r:?}");
                }
                if root == "h" {
                    let r = send(json!({"kind": "delete", "path": up})).await;
                    assert!(format!("{r:?}").contains(HOLDS_CLOSED_ERROR), "{r:?}");
                    let r = send(json!({"kind": "read", "path": format!("{up}/Other/x")})).await;
                    assert!(r.ok, "{r:?}");
                }
            }
        });
        assert_eq!(std::fs::read_to_string(at(app).join("x")).unwrap(), BODY);
        assert!(!at(app).join("new").exists());
    }
}

/// 도구 자격 폴더 안의 링크가 연결한 폴더를 가리키면 거절하지 않고 알린다. 비밀 폴더 안의 링크면 전처럼 거절한다.
#[test]
fn a_project_that_a_tool_folder_links_to_is_not_refused() {
    for (from, refused) in [(".terraform.d/plugins", false), (".aws/plugins", true)] {
        let t = home();
        let w = Path::new(&t.path).join("w");
        let from = Path::new(&t.path).join("h").join(from);
        std::fs::create_dir_all(&from).unwrap();
        link(&w, &from.join("mine"), true);
        let (closed, notice) = runtime().block_on(async {
            let core = core(&t);
            core.prepare().await;
            (core.closed().await.unwrap(), core.notice())
        });
        let root = omk_bridge_core::realpath::native(w.to_str().unwrap()).unwrap();
        assert_eq!(closed.covers_root(&root), refused);
        assert_eq!(notice.is_some_and(|n| n.contains("mine")), !refused);
    }
}

/// 연결한 폴더의 위를 가리켜도 같다. 홈이나 그 위를 가리키는 링크는 어느 폴더의 것이든 버린다 — 알리지 않고, 다른 자리는 그대로 닫는다.
#[test]
fn a_link_to_a_folder_above_the_project_does_not_refuse_it() {
    for (from, to, refused, told) in [
        (".terraform.d/plugins", "w", false, true),
        (".aws/plugins", "w", true, false),
        (".terraform.d/plugins", ".", false, false),
        (".aws/plugins", ".", false, false),
        (".aws/plugins", "h", false, false),
    ] {
        let t = home();
        let at = |p: &str| Path::new(&t.path).join(p);
        std::fs::create_dir_all(at("w/app")).unwrap();
        std::fs::create_dir_all(at("h").join(from)).unwrap();
        link(&at(to), &at("h").join(from).join("up"), true);
        let (closed, notice) = runtime().block_on(async {
            let core = core_at(&t, "w/app");
            core.prepare().await;
            (core.closed().await.unwrap(), core.notice())
        });
        let real = |p: &str| omk_bridge_core::realpath::native(at(p)).unwrap();
        assert_eq!(closed.covers_root(&real("w/app")), refused, "{from} {to}");
        assert_eq!(
            notice.is_some_and(|n| n.contains("up")),
            told,
            "{from} {to}"
        );
        for p in ["w/ssh", "w/one.txt", "w/hosts.yml"] {
            assert!(closed.has(&real(p)), "{from} {to} {p}");
        }
    }
}

/// 열어 보지 못한 폴더는 그렇다고 알린다. 나머지는 그대로 닫는다. 알리는 글의 경로에는 화면을 바꾸는 글자가 없다.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_read_is_told() {
    use std::os::unix::fs::PermissionsExt;
    let t = home();
    let at = |p: &str| Path::new(&t.path).join(p);
    let locked = at("h/.aws/a\u{202e}\u{1b}b");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    link(&at("w/open.txt"), &at("h/.aws/z"), false);
    // 관리자는 권한과 상관없이 연다.
    let opens = std::fs::read_dir(&locked).is_ok();
    let (closed, why) = runtime().block_on(async {
        let core = core(&t);
        core.prepare().await;
        (core.closed().await.unwrap(), core.notice())
    });
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    let open = omk_bridge_core::realpath::native(t.join("w/open.txt")).unwrap();
    assert!(closed.has(&open));
    assert_eq!(why.is_some(), !opens);
    assert!(why.is_none_or(|w| w.contains("~/.aws/a??b")));
}

/// 다 보지 못하고 멈춰도 알린다. 파일 3만 개를 만들므로 빠른 디스크에서만 돌린다.
#[cfg(unix)]
#[test]
fn a_scan_that_stops_is_told() {
    let t = home();
    let big = Path::new(&t.path).join("h/.aws/big");
    std::fs::create_dir_all(&big).unwrap();
    for i in 0..SECRET_LINK_LOOK_MAX + 10_000 {
        std::fs::File::create(big.join(i.to_string())).unwrap();
    }
    // 이름순으로 앞의 것은 디스크가 준 차례와 상관없이 닫힌다.
    let keys: Vec<String> = (0..50).map(|i| t.join(&format!("w/many/{i}"))).collect();
    for (i, key) in keys.iter().enumerate() {
        put(Path::new(key));
        link(Path::new(key), &big.join(format!("!{i}")), false);
    }
    let (closed, why) = runtime().block_on(async {
        let core = core(&t);
        core.prepare().await;
        (core.closed().await.unwrap(), core.notice().unwrap())
    });
    let real = |p: &String| omk_bridge_core::realpath::native(p).unwrap();
    assert_eq!(keys.iter().filter(|k| closed.has(&real(k))).count(), 50);
    assert!(why.contains("~/.aws/big"), "{why}");
}
