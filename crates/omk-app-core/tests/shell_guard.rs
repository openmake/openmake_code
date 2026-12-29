//! 껍데기(`omk-app`)의 약속을 글자로 지킨다 — 화면이 부르는 명령의 목록, 창마다의 권한, CSP, 글자로만 넣기, 고지. 껍데기 크레이트에는
//! 시험이 없어 여기서 본다. 실제로 막히는지는 연기 시험(`tools/app-smoke`)이 본다.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(p: &str) -> String {
    std::fs::read_to_string(root().join(p)).unwrap()
}

fn json(p: &str) -> Value {
    serde_json::from_str(&read(p)).unwrap()
}

/// 주석을 뺀 Rust 코드.
fn code(p: &str) -> String {
    let text = read(p);
    let lines = text.lines().filter(|l| !l.trim_start().starts_with("//"));
    lines.collect::<Vec<_>>().join("\n")
}

/// 키를 새 판에 넘기는 것은 macOS 뿐이다. Windows 의 보관함은 판이 바뀌어도 창 없이 읽히므로, 넘기면 키가 지나는 길만 늘어난다.
#[test]
fn only_macos_hands_keys_to_the_next_version() {
    let lib = code("crates/omk-app-core/src/lib.rs");
    assert!(lib.contains("#[cfg(target_os = \"macos\")]\npub mod handoff;"));
    let c = code("crates/omk-app-core/src/controller.rs");
    let c = c.split_whitespace().collect::<Vec<_>>().join(" ");
    for windows in [
        "#[cfg(windows)] fn handoff(&self) -> Option<Secret> { None }",
        "#[cfg(windows)] fn install(&self, file: &Staged, _: Option<&Secret>, _: &Strings) -> std::io::Result<()> { update::launch_installer(file) }",
    ] {
        assert!(c.contains(windows), "{windows}");
    }
    let migrate = c.split("#[cfg(windows)] fn migrate(").nth(1).unwrap();
    let migrate = migrate.split(" fn ").next().unwrap();
    assert!(!migrate.contains("self.models"), "{migrate}");
}

/// OS 보관함을 여는 코드는 `keys.rs` 에만 있다 — 거기서 격리 실행을 가른다(`keys::store`). 다른 곳에서 열면 격리 시험이 사용자의
/// 보관함을 건드린다.
#[test]
fn only_keys_rs_opens_the_os_key_store() {
    fn walk(dir: &Path, found: &mut BTreeSet<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, found);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let p = p.strip_prefix(root()).unwrap();
                let p = p.to_str().unwrap().replace('\\', "/");
                let text = code(&p);
                if ["security_framework", "keyring", "bin/security"]
                    .iter()
                    .any(|w| text.contains(w))
                {
                    found.insert(p);
                }
            }
        }
    }
    let mut found = BTreeSet::new();
    for c in std::fs::read_dir(root().join("crates")).unwrap() {
        walk(&c.unwrap().path().join("src"), &mut found);
    }
    let keys = "crates/omk-app-core/src/keys";
    assert_eq!(
        found,
        BTreeSet::from([
            format!("{keys}.rs"),
            format!("{keys}/login_keychain_tests.rs")
        ])
    );
}

/// 표가 바뀌면 PR 에서 눈에 띄게 여기 글자로 둔다.
const OPEN: [(&str, &[&str]); 5] = [
    (
        "chat",
        &[
            "allow-chat-guide",
            "allow-chat-more",
            "allow-chat-new",
            "allow-chat-open-connect",
            "allow-chat-pick-folder",
            "allow-chat-send",
            "allow-chat-sessions",
            "allow-chat-sessions-delete",
            "allow-chat-sessions-delete-all",
            "allow-chat-sessions-find",
            "allow-chat-sessions-more",
            "allow-chat-sessions-open",
            "allow-chat-session-look",
            "allow-chat-changed",
            "allow-chat-diff",
            "allow-chat-tool",
            "allow-chat-tools",
            "allow-files-find",
            "allow-chat-undo",
            "allow-chat-update",
            "allow-chat-show-dialog",
            "allow-chat-stop",
            "allow-chat-view",
            "allow-strings",
        ],
    ),
    (
        "connect",
        &[
            "allow-connect-find",
            "allow-connect-forget",
            "allow-connect-guide",
            "allow-connect-save",
            "allow-connect-test",
            "allow-connect-use",
            "allow-connect-view",
            "allow-strings",
        ],
    ),
    (
        "dialog",
        &[
            "allow-dialog-answer",
            "allow-dialog-current",
            "allow-strings",
        ],
    ),
    (
        "settings",
        &[
            "allow-settings-check-server",
            "allow-settings-get",
            "allow-settings-open-api-access",
            "allow-settings-save",
            "allow-strings",
        ],
    ),
    (
        "tasks",
        &[
            "allow-strings",
            "allow-tasks-open-settings",
            "allow-tasks-open-web",
            "allow-tasks-refresh",
            "allow-tasks-select",
            "allow-tasks-view",
        ],
    ),
];

#[test]
fn every_window_opens_only_its_own_commands() {
    let mut open = BTreeSet::new();
    for (window, want) in OPEN {
        let c = json(&format!("crates/omk-app/capabilities/{window}.json"));
        assert_eq!(c["identifier"], window);
        assert_eq!(c["windows"], serde_json::json!([window]));
        assert!(c.get("remote").is_none() && c.get("webviews").is_none());
        let got: BTreeSet<&str> = c["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        assert_eq!(got, want.iter().copied().collect(), "{window}");
        open.extend(want.iter().filter_map(|p| p.strip_prefix("allow-")));
    }
    let files = std::fs::read_dir(root().join("crates/omk-app/capabilities")).unwrap();
    assert_eq!(files.count(), OPEN.len());
    // 만든 명령(`build.rs`) = 처리기(`commands.rs`) = 어느 창엔가 연 명령.
    let build = read("crates/omk-app/build.rs");
    let list = build
        .split("&[\n")
        .nth(1)
        .unwrap()
        .split("];")
        .next()
        .unwrap();
    let made: BTreeSet<String> = list
        .split('"')
        .skip(1)
        .step_by(2)
        .map(|c| c.replace('_', "-"))
        .collect();
    assert_eq!(made, open.iter().map(|c| (*c).to_owned()).collect());
    let code = code("crates/omk-app/src/commands.rs");
    let now = code.split("#[tauri::command]").skip(1).map(|s| {
        let name = s.split("fn ").nth(1).unwrap().split('(').next();
        name.unwrap()
    });
    let waiting = code.lines().filter_map(|l| {
        let (name, to) = l.trim().strip_prefix('"')?.split_once("\" => ")?;
        assert_eq!(to, format!("reply(invoke, {name}),"));
        Some(name)
    });
    let handlers = now.chain(waiting).map(|n| n.replace('_', "-")).collect();
    assert_eq!(made, handlers);
}

/// 화면에 가는 답은 모두 주 스레드에서 나간다(까닭은 `commands::handler`). Tauri 의 async 명령과 이벤트 등록(`listen`)은 작업 스레드에서 답하므로 쓰지
/// 않는다. 어긴 앱은 창이 닫히는 순간 아주 드물게 죽을 뿐이라 연기 시험으로는 잡히지 않는다.
#[test]
fn no_answer_to_a_page_leaves_from_a_worker_thread() {
    let code = code("crates/omk-app/src/commands.rs");
    for c in code.split("#[tauri::command").skip(1) {
        let head = c.split("fn ").next().unwrap();
        assert!(head.starts_with(']') && !head.contains("async"), "{head}");
    }
    assert!(code.contains("run_on_main_thread(move || resolver.respond("));
    for dir in ["src", "ui"] {
        for e in std::fs::read_dir(root().join("crates/omk-app").join(dir)).unwrap() {
            let p = e.unwrap().path();
            let text = std::fs::read_to_string(&p).unwrap();
            for bad in ["respond_async", "Emitter", "__TAURI__.event", "plugin:"] {
                assert!(!text.contains(bad), "{}: {bad}", p.display());
            }
        }
    }
}

#[test]
fn pages_load_nothing_from_outside_and_cannot_run_inline_code() {
    let conf = json("crates/omk-app/tauri.conf.json");
    let sec = &conf["app"]["security"];
    let csp: BTreeMap<&str, &str> = sec["csp"]
        .as_str()
        .unwrap()
        .split("; ")
        .map(|d| d.split_once(' ').unwrap())
        .collect();
    assert_eq!(csp["default-src"], "'none'");
    assert_eq!(csp["script-src"], "'self'");
    assert_eq!(csp["connect-src"], "ipc: http://ipc.localhost");
    // 팝업과 내려받기를 화면 안에서 막는다.
    assert_eq!(
        csp["sandbox"],
        "allow-scripts allow-same-origin allow-forms"
    );
    assert_eq!(
        sec["capabilities"],
        serde_json::json!(["settings", "dialog", "tasks", "chat", "connect"])
    );
    assert_eq!(conf["app"]["windows"], serde_json::json!([]));
    assert_eq!(conf["identifier"], omk_app_core::identity::BUNDLE_ID);
    assert_eq!(conf["productName"], omk_app_core::identity::APP_NAME);
    // 막는 것 가운데 화면이 쓰는 꼴 — 열어 둔 탭의 번호, 우리가 셈한 폭·높이·자리와 탭의 수, SVG 의 이름. 그 밖의 쓰임은 그대로 걸린다.
    let ours = [
        ("chat.js", "localStorage.getItem(\"omk.tabs\")"),
        ("chat.js", "localStorage.setItem(\"omk.tabs\", "),
        ("chat.js", ".style.setProperty(\"--right\", String(now))"),
        ("chat.js", ".style.removeProperty(\"--right\")"),
        ("tabs.js", ".style.setProperty(\"--n\", visible.length)"),
        ("tabs.js", ".style.setProperty(\"left\", list."),
        ("ask.js", ".style.setProperty(\"height\", "),
        ("card.js", ".style.setProperty(\"max-height\", "),
        // 주소처럼 생긴 이름일 뿐 아무것도 받아 오지 않는다.
        ("flow.js", "\"http://www.w3.org/2000/svg\""),
    ];
    for e in std::fs::read_dir(root().join("crates/omk-app/ui")).unwrap() {
        let p = e.unwrap().path();
        let mut text = std::fs::read_to_string(&p).unwrap();
        for (_, way) in ours.iter().filter(|(f, _)| p.ends_with(f)) {
            assert!(text.contains(way), "{}: {way}", p.display());
            text = text.replace(way, "");
        }
        // 받은 값을 HTML 로 읽는 길과 바깥 주소.
        for bad in [
            ".innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "setHTMLUnsafe",
            "createContextualFragment",
            "DOMParser",
            "srcdoc",
            "document.write",
            "eval(",
            "new Function",
            "javascript:",
            "http://",
            "https://",
            " onclick=",
            " style=\"",
            ".style.",
            "cssText",
            // 받은 것을 웹뷰에 남기거나 다른 길로 내보내지 않는다.
            "localStorage",
            "sessionStorage",
            "indexedDB",
            "XMLHttpRequest",
            "WebSocket",
            "fetch(",
        ] {
            assert!(!text.contains(bad), "{}: {bad}", p.display());
        }
    }
}

/// 한글을 조합하는 중의 Enter 는 보내기가 아니다. 두 웹뷰가 조합을 끝내는 Enter 를 다르게 알릴 수 있어 둘 다 본다. 키는 가려서 받는다.
#[test]
fn typing_is_not_sent_while_composing_and_keys_are_masked() {
    for page in ["chat", "ask"] {
        let js = read(&format!("crates/omk-app/ui/{page}.js"));
        assert!(js.contains("e.isComposing || e.keyCode === 229"), "{page}");
    }
    let connect = read("crates/omk-app/ui/connect.html");
    assert!(connect.contains("<input type=\"password\" id=\"key\""));
}

/// 확인 창은 한 덩이를 줄마다 나눠 그리고 접힌 줄을 들여 쓴다. 실제 폭에서의 꼴은 연기 시험(`tools/app-smoke/smoke.cjs`)이 잰다.
#[test]
fn a_wrapped_line_is_indented() {
    let js = read("crates/omk-app/ui/dialog.js");
    assert_eq!(js.matches("pre.append(rows(").count(), 3);
    assert_eq!(js.matches("el('pre', 'command');").count(), 3);
    let css = read("crates/omk-app/ui/windows.css");
    assert!(css.contains(
        ".dialog .row,.dialog .where{padding-left:2ch;text-indent:-2ch;direction:ltr;unicode-bidi:bidi-override}"
    ));
    assert!(css.contains("padding-left:10ch;text-indent:-10ch"));
    // 접지 않으면 긴 명령의 끝이 칸 밖에 숨는다.
    assert!(!css.contains("white-space:pre;"));
    // 받은 글·이름·명령·출력·비교는 두 화면 모두 글자를 적힌 차례대로 그린다.
    let given = "direction:ltr;unicode-bidi:bidi-override";
    let rule = |css: &str, on: &str| css.lines().any(|l| l.starts_with(on) && l.contains(given));
    assert!(rule(&css, ".given,.run{"));
    let chat = read("crates/omk-app/ui/chat.css");
    let on = ".given,.run,.path,.what,.nm,.cmd1,.out,table.code td{";
    assert!(rule(&chat, on));
}

/// 판은 루트 `Cargo.toml` 한 곳에만 있다 — 앱·CLI·설치 파일이 모두 그것을 읽는다. 릴리스 태그와는 `tools/release.mjs` 가 견준다.
#[test]
fn the_version_is_written_once() {
    let conf = json("crates/omk-app/tauri.conf.json");
    assert!(conf.get("version").is_none(), "tauri.conf.json 의 version");
    for e in std::fs::read_dir(root().join("crates")).unwrap() {
        let p = e.unwrap().path().join("Cargo.toml");
        let text = std::fs::read_to_string(&p).unwrap();
        let own: Vec<&str> = text.lines().filter(|l| l.starts_with("version")).collect();
        assert_eq!(own, ["version.workspace = true"], "{}", p.display());
    }
    // 이 크레이트가 받은 판 = 루트에 적은 판.
    let line = format!("\nversion = \"{}\"\n", env!("CARGO_PKG_VERSION"));
    assert!(read("Cargo.toml").replace("\r\n", "\n").contains(&line));
}

/// Windows 설치 프로그램은 옛 앱을 지우되 설정·기기 id 가 있는 폴더는 남기고, 새 앱은 그 폴더를 읽는다. 실제로 그런지는 설치해 봐야 안다.
#[test]
fn the_installer_keeps_the_data_of_the_old_app() {
    let conf = json("crates/omk-app/tauri.conf.json");
    assert_eq!(
        conf["bundle"]["windows"]["nsis"]["installerHooks"],
        "windows/installer.nsh"
    );
    let hook = read("crates/omk-app/windows/installer.nsh");
    let code: Vec<&str> = hook
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with(';'))
        .collect();
    let code = code.join("\n");
    // 옛 앱의 폴더를 새 앱이 이어 쓴다. 훅의 명령에는 그 폴더도, 폴더를 지우는 말도 없다.
    let dir = "openmake-companion-desktop";
    let host = read("crates/omk-bridge-host/src/host.rs");
    assert!(host.contains(&format!("WINDOWS_APP_DIR: &str = \"{dir}\";")));
    for bad in [dir, "APPDATA", "delete-app-data", "RMDir", "DeleteReg"] {
        assert!(!code.contains(bad), "{bad}");
    }
    let name = format!(
        "!define OLDAPP_NAME \"{}\"",
        omk_app_core::identity::LEGACY_APP_NAME
    );
    assert!(code.contains(&name));
}

/// 앱에 링크되는 MPL-2.0 크레이트의 고지 — 판을 올리고 고지를 안 고치면 실패한다.
#[test]
fn the_linked_mpl_crate_is_noticed() {
    let lock = read("Cargo.lock").replace("\r\n", "\n");
    let version = lock
        .split("name = \"option-ext\"\nversion = \"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .unwrap();
    let line = format!("`option-ext` {version}");
    assert!(read("THIRD_PARTY_NOTICES.md").contains(&line), "{line}");
}
