//! 샌드박스 프로파일이 홈·임시 폴더에서 여는 쓰기 — TS `sandbox-home-writes.test.ts`.
//!
//! 결함: 허용한 명령이 쓰는 캐시를 사용자와 함께 썼다. 처음엔 폴더째, 다음엔 "실행되는 자리"를 골라 막는 목록으로 — 목록에 없는 도구의 자리(cargo 의
//! 풀린 소스, gradle 배포판, node 컴파일 캐시 등)에 심은 것을 사용자의 다음 빌드가 샌드박스 **밖에서** 실행했다. 이제 연결 폴더마다 전용 캐시만
//! 연다. 가짜 홈은 프로파일이 늘 여는 임시 경로 밖(`CARGO_TARGET_TMPDIR`)이어야 거부가 성립한다.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Output};

use omk_bridge_core::constants::SANDBOX_BIN;
use omk_bridge_core::exec_cache;
use omk_bridge_core::sandbox_profile::{ToolRead, build_sandbox_profile_with};

/// 사용자가 샌드박스 밖에서 쓰는 도구의 캐시 — 전에는 허용한 명령에 열려 있었다. 대부분 안에 든 코드가 그대로 실행된다.
const SHARED: [&str; 19] = [
    ".npm/_cacache/x",
    ".cache/pip/x",
    "Library/Caches/Yarn/x",
    ".cargo/registry/src/i/serde-1/build.rs",
    ".cargo/registry/cache/x",
    ".cargo/git/checkouts/x/build.rs",
    ".gradle/caches/jars-9/x.jar",
    ".gradle/wrapper/dists/gradle-9/bin/gradle",
    ".gradle/native/x.dylib",
    ".gradle/daemon/x",
    ".gradle/.tmp/x",
    ".m2/repository/org/x/plugin.jar",
    ".yarn/berry/x",
    ".pnpm-store/x",
    "go/pkg/mod/x",
    "Library/Caches/go-build/x",
    ".cache/uv/archive-v0/x/bin/x",
    "Library/Caches/ms-playwright/chromium/chrome",
    ".cache/some-new-tool/bin/run",
];
/// 셸·빌드 도구가 스스로 읽어 실행하는 자리.
const AUTORUN: [&str; 29] = [
    ".cargo/env",
    ".cargo/bin/cargo",
    ".cargo/config",
    ".cargo/config.toml",
    ".cargo/credentials.toml",
    ".gradle/init.d/x.gradle",
    ".gradle/init.gradle",
    ".gradle/gradle.properties",
    ".m2/settings.xml",
    ".m2/toolchains.xml",
    ".m2/extensions.xml",
    ".npmrc",
    ".zshrc",
    ".zshenv",
    ".bash_profile",
    ".gitconfig",
    ".config/git/config",
    "go/bin/x",
    "Library/LaunchAgents/x.plist",
    ".npm/_npx/h/node_modules/.bin/x",
    ".cache/p10k-instant-prompt-u.zsh",
    ".cache/p10k-dump-u.zsh",
    ".cache/gitstatus/gitstatusd",
    ".cache/pre-commit/repo/x",
    ".cache/node/corepack/v1/yarn/1/yarn.js",
    ".yarn/bin/yarn",
    ".yarn/releases/yarn.cjs",
    ".yarn/plugins/x.cjs",
    "Library/Caches/com.example.app.ShipIt/update/x",
];

fn profile(root: &str, home: &str, tool: bool, cache: &str) -> String {
    let read = ToolRead::default();
    build_sandbox_profile_with(root, None, &[], home, tool, &read, cache)
}

/// exec 는 연결 폴더·임시 이름·전용 캐시만, 도구는 전용 캐시도 열지 않는다.
#[test]
fn only_the_folder_temp_names_and_the_own_cache_are_opened() {
    let writes = |tool: bool| -> Vec<String> {
        profile("/work/repo", "/H", tool, "/H/c/k")
            .lines()
            .filter(|l| l.starts_with("(allow file-write*"))
            .map(str::to_owned)
            .collect()
    };
    let exec = writes(false);
    assert_eq!(exec.len(), 3, "{exec:?}");
    assert_eq!(exec[0], r#"(allow file-write* (subpath "/work/repo"))"#);
    let tmp = r#"(allow file-write* (subpath "/private/tmp") (subpath "/dev") (regex "^/private/var/folders/"#;
    assert!(exec[1].starts_with(tmp), "{}", exec[1]);
    assert_eq!(exec[2], r#"(allow file-write* (subpath "/H/c/k"))"#);
    assert_eq!(writes(true), exec[..2]);
}

struct Lab {
    home: String,
    root: String,
    cache: String,
}

impl Lab {
    fn new(tag: &str) -> Lab {
        let raw = format!(
            "{}/omk-home-writes-{}-{tag}",
            env!("CARGO_TARGET_TMPDIR"),
            std::process::id()
        );
        let _ = std::fs::remove_dir_all(&raw);
        std::fs::create_dir_all(format!("{raw}/work/repo")).unwrap();
        for p in SHARED.iter().chain(&AUTORUN) {
            let p = format!("{raw}/{p}");
            std::fs::create_dir_all(Path::new(&p).parent().unwrap()).unwrap();
        }
        let home = omk_bridge_core::realpath::native(&raw).unwrap();
        assert!(!home.starts_with("/private/tmp") && !home.starts_with("/private/var/folders"));
        let root = format!("{home}/work/repo");
        let cache = exec_cache::dir(&exec_cache::base(&home, None), &root);
        std::fs::create_dir_all(format!("{cache}/tmp")).unwrap();
        Lab { home, root, cache }
    }

    fn at(&self, rel: &str) -> String {
        format!("{}/{rel}", self.home)
    }

    fn sh(&self, tool: bool, script: &str, args: &[String]) -> Output {
        let profile = profile(&self.root, &self.home, tool, &self.cache);
        Command::new(SANDBOX_BIN)
            .args(["-p", &profile, "/bin/sh", "-c", script, "sh"])
            .args(args)
            .current_dir(&self.root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.home)
            .envs(exec_cache::env(&self.cache))
            .output()
            .unwrap()
    }

    /// 하나씩 써 본다.
    fn write_all(&self, tool: bool, paths: &[String]) {
        let script = r#"for p; do echo x > "$p"; done 2>/dev/null; exit 0"#;
        assert!(self.sh(tool, script, paths).status.success());
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn exists(p: &str) -> bool {
    Path::new(p).exists()
}

/// 사용자와 함께 쓰는 캐시에도, 자동 실행 자리에도 쓰지 못한다. 연결 폴더 쓰기는 된다.
#[test]
fn kernel_shared_caches_and_autorun_places_are_closed() {
    for tool in [false, true] {
        let lab = Lab::new(&format!("shared-{tool}"));
        let inside = format!("{}/inside", lab.root);
        let mut paths = vec![inside.clone()];
        paths.extend(SHARED.iter().chain(&AUTORUN).map(|p| lab.at(p)));
        lab.write_all(tool, &paths);
        let written: Vec<&String> = paths.iter().filter(|p| exists(p)).collect();
        assert_eq!(written, [&inside], "tool={tool}");
    }
}

/// 자기 전용 캐시에는 쓰고, 다른 연결 폴더의 캐시에는 못 쓴다. 도구는 전용 캐시에도 못 쓴다.
#[test]
fn kernel_only_the_own_cache_is_writable() {
    let lab = Lab::new("own");
    let base = exec_cache::base(&lab.home, None);
    let other = exec_cache::dir(&base, "/other");
    std::fs::create_dir(&other).unwrap();
    let mine = format!("{}/mine", lab.cache);
    let closed = [format!("{other}/x"), format!("{base}/x")];
    lab.write_all(false, &[std::slice::from_ref(&mine), &closed[..]].concat());
    let tool = format!("{}/tool", lab.cache);
    lab.write_all(true, std::slice::from_ref(&tool));
    assert!(exists(&mine));
    assert!(!exists(&closed[0]) && !exists(&closed[1]) && !exists(&tool));
}

/// 연결 폴더·전용 캐시 자신은 옮기거나 지우지 못한다 — 비켜 놓고 심링크를 두면 샌드박스 밖의 코어가 그 너머를 폴더로 알았다.
/// 안에서 만들고 옮기고 지우는 것은 된다.
#[test]
fn kernel_the_folder_and_the_cache_stay_in_place() {
    for tool in [false, true] {
        let lab = Lab::new(&format!("pin-{tool}"));
        let away = r#"mv "$1" "$1.moved" || mv "$1" /private/tmp/ || rmdir "$1""#;
        for d in [&lab.root, &lab.cache] {
            let r = lab.sh(tool, away, std::slice::from_ref(d));
            assert!(!r.status.success(), "tool={tool} {d}");
            assert!(std::fs::symlink_metadata(d).unwrap().is_dir());
        }
        let inside = "mkdir -p a/b && echo x > a/b/f && mv a c && rm -r c && touch .";
        let r = lab.sh(tool, inside, &[]);
        assert!(r.status.success(), "tool={tool} {r:?}");
    }
}

/// `mktemp`·TMPDIR 은 되고, 사용자의 도구가 읽어 실행하는 임시 폴더의 자리는 못 쓴다.
#[test]
fn kernel_temp_names_are_open_but_not_the_users_tool_caches() {
    let lab = Lab::new("tmp");
    let script = r#"f=$(mktemp) && d=$(mktemp -d -t tmp.XXXXXX) && echo x > "$f" && echo x > "$d/x" && rm -r "$f" "$d" && echo x > "${TMPDIR}y" && echo ok"#;
    let r = lab.sh(false, script, &[]);
    assert_eq!(String::from_utf8_lossy(&r.stdout), "ok\n", "{r:?}");
    let t = omk_bridge_core::realpath::native(std::env::temp_dir()).unwrap();
    if !t.starts_with("/private/var/folders/") {
        return; // TMPDIR 을 옮긴 기기 — 볼 자리가 없다
    }
    let pid = std::process::id();
    let spots = [
        format!("{t}/node-compile-cache/omk-{pid}"),
        format!("{t}/omk-xcrun_db-{pid}"),
        format!("{t}/../C/omk-{pid}"),
    ];
    for tool in [false, true] {
        lab.write_all(tool, &spots);
    }
    let made: Vec<&String> = spots.iter().filter(|p| exists(p)).collect();
    for p in &made {
        let _ = std::fs::remove_file(p);
    }
    assert_eq!(made, [""; 0]);
}
