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

/// 표가 바뀌면 PR 에서 눈에 띄게 여기 글자로 둔다.
const OPEN: [(&str, &[&str]); 3] = [
    (
        "dialog",
        &[
            "allow-dialog-answer",
            "allow-dialog-current",
            "allow-strings",
            "core:event:allow-listen",
            "core:event:allow-unlisten",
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
            "core:event:allow-listen",
            "core:event:allow-unlisten",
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
    let handlers: BTreeSet<String> = read("crates/omk-app/src/commands.rs")
        .split("#[tauri::command]")
        .skip(1)
        .map(|s| {
            let name = s.split("fn ").nth(1).unwrap().split('(').next().unwrap();
            name.replace('_', "-")
        })
        .collect();
    assert_eq!(made, handlers);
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
    // 팝업·바깥 이동·내려받기를 열지 않는다. WebView2 는 새 창을 거절해도 그 주소의 요청이 먼저 나갈 수 있어 화면 안에서 막는다.
    assert_eq!(
        csp["sandbox"],
        "allow-scripts allow-same-origin allow-forms"
    );
    assert_eq!(
        sec["capabilities"],
        serde_json::json!(["settings", "dialog", "tasks"])
    );
    assert_eq!(conf["app"]["windows"], serde_json::json!([]));
    assert_eq!(conf["identifier"], omk_app_core::identity::BUNDLE_ID);
    assert_eq!(conf["productName"], omk_app_core::identity::APP_NAME);
    for e in std::fs::read_dir(root().join("crates/omk-app/ui")).unwrap() {
        let p = e.unwrap().path();
        let text = std::fs::read_to_string(&p).unwrap();
        // 받은 값을 HTML 로 읽는 길과 바깥 주소.
        for bad in [
            "innerHTML =",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "eval(",
            "new Function",
            "http://",
            "https://",
            " onclick=",
            " style=\"",
        ] {
            assert!(!text.contains(bad), "{}: {bad}", p.display());
        }
    }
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
