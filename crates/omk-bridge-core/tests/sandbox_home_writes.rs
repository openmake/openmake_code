//! 샌드박스 프로파일이 홈에서 여는 쓰기 — TS `sandbox-home-writes.test.ts`.
//!
//! 결함: 두 프로파일이 `.cargo`·`.gradle`·`.m2` 를 폴더째 열어, 샌드박스 안의 자식이 사용자가 다음에 셸·cargo·gradle 을 켤 때 샌드박스
//! 밖에서 도는 파일(`.cargo/env`·`.gradle/init.d` 등)을 심을 수 있었다. 가짜 홈은 프로파일이 늘 여는 임시 경로 밖
//! (`CARGO_TARGET_TMPDIR`)이어야 거부가 성립한다.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Stdio};

use omk_bridge_core::constants::SANDBOX_BIN;
use omk_bridge_core::sandbox_profile::build_sandbox_profile;

/// exec 프로파일이 여는 자리(그 아래 파일 하나씩) — 목록을 넓히면 여기서 드러난다.
const OPEN: [&str; 14] = [
    ".npm/_cacache/x",
    ".cache/pip/x",
    "Library/Caches/Yarn/x",
    ".cargo/registry/cache/x",
    ".cargo/git/db/x",
    ".gradle/caches/x",
    ".gradle/wrapper/dists/x",
    ".gradle/native/x",
    ".gradle/daemon/x",
    ".gradle/.tmp/x",
    ".m2/repository/x",
    ".yarn/berry/x",
    ".pnpm-store/x",
    "go/pkg/mod/x",
];
/// 셸·빌드 도구가 스스로 읽어 실행하는 자리 — 어느 프로파일에서도 닫힌다.
const AUTORUN: [&str; 19] = [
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
];

/// 프로파일의 쓰기 허용 subpath 중 홈(`/H`) 아래 것(홈 기준 상대경로).
fn opened(tool: bool) -> Vec<String> {
    build_sandbox_profile("/work/repo", None, &[], "/H", tool)
        .lines()
        .filter(|l| l.starts_with("(allow file-write*"))
        .flat_map(|l| l.split("(subpath \"/H/").skip(1))
        .map(|p| p.split('"').next().unwrap().to_owned())
        .collect()
}

#[test]
fn exec_opens_only_cache_data() {
    let open = opened(false);
    assert_eq!(
        open,
        [
            ".npm",
            ".cache",
            "Library/Caches",
            ".cargo/registry",
            ".cargo/git",
            ".gradle/caches",
            ".gradle/wrapper",
            ".gradle/native",
            ".gradle/daemon",
            ".gradle/.tmp",
            ".m2/repository",
            ".yarn",
            ".pnpm-store",
            "go/pkg",
        ]
    );
    let hit = |p: &str| open.iter().any(|d| Path::new(p).starts_with(d));
    assert!(OPEN.iter().all(|p| hit(p)) && !AUTORUN.iter().any(|p| hit(p)));
}

#[test]
fn tool_opens_nothing_in_home() {
    assert_eq!(opened(true), Vec::<String>::new());
}

struct Lab {
    dir: String,
}

impl Lab {
    fn new(tag: &str) -> Lab {
        let raw = format!(
            "{}/omk-home-writes-{}-{tag}",
            env!("CARGO_TARGET_TMPDIR"),
            std::process::id()
        );
        let _ = std::fs::remove_dir_all(&raw);
        std::fs::create_dir_all(format!("{raw}/root")).unwrap();
        for p in OPEN.iter().chain(&AUTORUN) {
            let p = format!("{raw}/home/{p}");
            std::fs::create_dir_all(Path::new(&p).parent().unwrap()).unwrap();
        }
        let dir = omk_bridge_core::realpath::native(&raw).unwrap();
        assert!(!dir.starts_with("/private/tmp") && !dir.starts_with("/private/var/folders"));
        Lab { dir }
    }

    fn at(&self, rel: &str) -> String {
        format!("{}/{rel}", self.dir)
    }

    fn sh(&self, tool: bool, script: &str, args: &[String]) -> bool {
        let profile = build_sandbox_profile(&self.at("root"), None, &[], &self.at("home"), tool);
        Command::new(SANDBOX_BIN)
            .args(["-p", &profile, "/bin/sh", "-c", script, "sh"])
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    /// 모든 자리에 써 본다 — 실제로 써진 것(열린 자리, 자동 실행 자리). 연결 폴더 쓰기는 언제나 된다.
    fn write_all(&self, tool: bool) -> (Vec<&'static str>, Vec<&'static str>) {
        let mut args = vec![self.at("root/inside")];
        let home = |p: &&str| self.at(&format!("home/{p}"));
        args.extend(OPEN.iter().chain(&AUTORUN).map(home));
        assert!(self.sh(tool, "for p; do echo x > \"$p\"; done; exit 0", &args));
        assert!(Path::new(&args[0]).exists(), "연결 폴더에 못 썼다");
        let written = |list: &[&'static str]| -> Vec<&'static str> {
            let there = |p: &&&str| Path::new(&home(p)).exists();
            list.iter().filter(there).copied().collect()
        };
        (written(&OPEN), written(&AUTORUN))
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn kernel_exec_writes_cache_data_only() {
    let lab = Lab::new("exec");
    assert_eq!(lab.write_all(false), (OPEN.to_vec(), vec![]));
}

#[test]
fn kernel_tool_writes_nothing_in_home() {
    let lab = Lab::new("tool");
    assert_eq!(lab.write_all(true), (vec![], vec![]));
}

/// 폴더째 바꿔치기(이름 바꾸기)로도 자동 실행 자리를 만들지 못한다.
#[test]
fn kernel_renames_do_not_reach_autorun() {
    let lab = Lab::new("rename");
    let home = [lab.at("home")];
    std::fs::remove_dir_all(lab.at("home/.cargo")).unwrap();
    let plant = "mkdir -p \"$1/.npm/evil\" && echo x > \"$1/.npm/evil/config.toml\" && mv \"$1/.npm/evil\" \"$1/.cargo\"";
    assert!(!lab.sh(false, plant, &home));
    assert!(!lab.sh(false, "mv \"$1/.gradle\" \"$1/.npm/old\"", &home));
    assert!(!Path::new(&lab.at("home/.cargo")).exists());
    assert!(Path::new(&lab.at("home/.gradle/init.d")).exists());
}
