//! 가둔 명령과 도구가 키체인의 항목을 읽지 못하는가. 임시 홈에 만든 키체인과, 아무 프로그램이나 묻지 않고 읽게 둔 가짜 항목으로 본다 —
//! 창이 뜨지 않는다. 사용자의 키체인 폴더에 닿으면 OS 가 그 자리에서 프로세스를 죽인다.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::{Command, Output};

use omk_bridge_core::constants::SANDBOX_BIN;
use omk_bridge_core::sandbox::{ReadInputs, sandbox_profiles};

const NAME: &str = "omk-test-fake-item";
const VALUE: &str = "omk-test-fake-value";

struct Home(String);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Home {
    fn security(&self, profile: &str, args: &[&str]) -> Output {
        let real = std::env::home_dir().unwrap().canonicalize().unwrap();
        let real = real.join("Library/Keychains");
        let trap = format!("(deny file* (subpath {real:?}) (with send-signal SIGKILL))");
        Command::new(SANDBOX_BIN)
            .args(["-p", &format!("{profile}\n{trap}"), "/usr/bin/security"])
            .args(args)
            .env("HOME", &self.0)
            .output()
            .unwrap()
    }
    fn finds(&self, profile: &str) -> bool {
        let out = self.security(profile, &["find-generic-password", "-s", NAME, "-w"]);
        String::from_utf8_lossy(&out.stdout).trim() == VALUE
    }
}

#[test]
fn confined_children_do_not_read_keychain_items() {
    let raw = std::env::temp_dir().join(format!("omk-kc-{}", std::process::id()));
    for d in ["Library/Keychains", "Library/Preferences", "repo"] {
        std::fs::create_dir_all(raw.join(d)).unwrap();
    }
    let home = Home(raw.canonicalize().unwrap().to_str().unwrap().to_owned());
    let file = format!("{}/Library/Keychains/login.keychain-db", home.0);
    let open = "(version 1)(allow default)";
    let add = ["add-generic-password", "-a", "me", "-s", NAME, "-w", VALUE];
    for args in [
        &["create-keychain", "-p", "test", &file][..],
        &["default-keychain", "-d", "user", "-s", &file],
        &["set-keychain-settings", &file],
        &[&add[..], &["-A", &file]].concat(),
    ] {
        let out = home.security(open, args);
        assert!(out.status.success(), "{args:?}: {out:?}");
    }
    // 가두지 않으면 읽힌다 — 이것이 서야 아래에 뜻이 있다.
    assert!(home.finds(open));
    let root = format!("{}/repo", home.0);
    let cache = format!("{}/cache", home.0);
    for root in [&root, &home.0] {
        let made = sandbox_profiles(root, None, &[], &home.0, &ReadInputs::default(), &cache);
        let made = made.unwrap();
        assert!(!home.finds(&made.exec), "exec {root}");
        assert!(!home.finds(&made.tool), "tool {root}");
    }
}
