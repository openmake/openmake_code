//! 로그인 키체인을 건드리지 않는가. 그 폴더에 닿는 순간 OS 가 프로세스를 죽이는 샌드박스 안에서 본다 — 코드가 어긋나도 사용자의 키체인은
//! 읽히지 않고 허락 창도 뜨지 않는다.
#![allow(clippy::unwrap_used)]

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use super::tests::{provider_round_trip, round_trip};
use super::{KeyCache, KeyStore, ReadResult, Secret, legacy_store, os, store};
use crate::controller::real::Real;
use crate::controller::{Backend, Migration};
use crate::identity::Identity;
use crate::settings::{Defaults, os_settings};

/// 덫 안의 프로세스에 임시 홈을 알린다.
const TRAPPED: &str = "OMK_TEST_KEYCHAIN_TRAP";

struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("omk-app-kc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Library/Keychains")).unwrap();
        // `security default-keychain` 이 목록을 여기에 적는다.
        std::fs::create_dir_all(d.join("Library/Preferences")).unwrap();
        Tmp(d.canonicalize().unwrap())
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn trapped() -> Option<PathBuf> {
    std::env::var_os(TRAPPED).map(PathBuf::from)
}

fn real_home() -> PathBuf {
    std::env::home_dir().unwrap().canonicalize().unwrap()
}

/// 이 파일의 시험 하나를 덫 안에서 다시 돌린다. 키체인은 `home` 의 것을 본다.
fn run_trapped(test: &str, tmp: &Path, home: &Path) -> ExitStatus {
    let keychains = real_home().join("Library/Keychains");
    let profile = format!(
        "(version 1)(allow default)(deny file* (subpath {keychains:?}) (with send-signal SIGKILL))"
    );
    Command::new("/usr/bin/sandbox-exec")
        .args(["-p", &profile])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", &format!("keys::login_keychain_tests::{test}")])
        .env(TRAPPED, tmp)
        .env("HOME", home)
        .status()
        .unwrap()
}

/// 덫이 듣는가 — 보통 실행의 보관함을 읽으면 죽는다. 이것이 서야 아래 시험의 통과에 뜻이 있다.
#[test]
fn the_trap_catches_a_read_of_the_login_keychain() {
    if trapped().is_some() {
        os::Store::new(&format!("cc.openmake.code.trap.{}", std::process::id())).read();
        return;
    }
    let tmp = Tmp::new("trap");
    let s = run_trapped(
        "the_trap_catches_a_read_of_the_login_keychain",
        &tmp.0,
        &real_home(),
    );
    assert_eq!(s.signal(), Some(9), "{s}");
}

/// 격리 실행이 하는 일 — 넘겨받기·이전·읽기·저장·지우기 — 이 로그인 키체인에 한 번도 닿지 않는다.
#[test]
fn an_isolated_run_never_touches_the_login_keychain() {
    if let Some(tmp) = trapped() {
        let identity = Identity::new(tmp.to_str(), std::env::home_dir()).unwrap();
        let backend = Real {
            models: Real::models(&identity),
            identity: identity.clone(),
            version: "0.0.0".into(),
            legacy: None,
        };
        // 옛 앱의 설정과 키가 있는 자리에서 처음 켰을 때와 다시 켰을 때.
        let old = Secret::new("omk_live_old").unwrap();
        assert_eq!(legacy_store(&identity).save(&old), Ok(()));
        assert!(
            Defaults::new(&identity.legacy_settings_domain())
                .write("server", &"https://a:1".to_owned().into())
        );
        assert_eq!(backend.handoff(), None);
        for moved in [Some(&old), None] {
            let Migration::Proceed { trash: None, key } = backend.migrate() else {
                panic!("이전이 막혔다");
            };
            assert_eq!(key.as_ref(), moved);
        }
        assert_eq!(legacy_store(&identity).read(), ReadResult::NotFound);
        // 설정도 임시 홈 안에 옮겨졌다.
        let file = PathBuf::from(format!("{}.plist", identity.settings_domain()));
        assert!(file.starts_with(&tmp) && file.is_file());
        let mut settings = os_settings(&identity);
        assert_eq!(settings.load().server, "https://a:1");
        let key = Secret::new("omk_live_test").unwrap();
        let open = || KeyCache::new(store(&identity));
        assert_eq!(open().load(), Some(old));
        assert!(open().save(Some(&key)));
        assert_eq!(open().load(), Some(key));
        assert!(open().save(None));
        assert_eq!(open().load(), None);
        return;
    }
    let tmp = Tmp::new("isolated");
    let s = run_trapped(
        "an_isolated_run_never_touches_the_login_keychain",
        &tmp.0,
        &real_home(),
    );
    assert!(s.success(), "{s} — 신호 9 면 로그인 키체인에 닿았다");
}

/// 보통 실행의 보관함(`os::Store`)이 실제로 저장하고 지우는가 — 임시 홈에 만든 키체인에서 본다.
#[test]
fn os_store_round_trip() {
    if trapped().is_some() {
        let name = format!("cc.openmake.code.test.{}", std::process::id());
        round_trip(&os::Store::new(&name));
        provider_round_trip(&|| Box::new(os::Store::new(&name)));
        return;
    }
    let tmp = Tmp::new("store");
    let file = tmp.0.join("Library/Keychains/login.keychain-db");
    let file = file.to_str().unwrap();
    for args in [
        &["create-keychain", "-p", "test", file][..],
        &["default-keychain", "-d", "user", "-s", file],
    ] {
        let s = Command::new("/usr/bin/security")
            .args(args)
            .env("HOME", &tmp.0)
            .status()
            .unwrap();
        assert!(s.success(), "{args:?}: {s}");
    }
    let s = run_trapped("os_store_round_trip", &tmp.0, &tmp.0);
    assert!(s.success(), "{s}");
}
