//! 샌드박스 안의 자식이 브리지 자신의 자격을 읽지 못한다 — TS `sandbox-own-secrets.test.ts`.
//!
//! 결함: `~/.openmake/config.json`(API 키)·`browser-profile`(로그인 쿠키)이 읽기 차단 목록에 없어, 승인된 명령 하나가 서버 API 키를 읽을
//! 수 있었다. 로컬 에이전트의 `agent.json`(MCP 토큰)·`sessions`(대화 기록)도 같았다(보안 점검 H-8). 홈을 연결하면 작업이 `~/.openmake/worktrees/<taskId>` 에서 도므로 폴더째 막지는 않는다.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;

use omk_bridge_core::constants::{SANDBOX_BIN, SECRET_SUBPATHS};
use omk_bridge_core::sandbox_profile::build_sandbox_profile;

const OWN: [&str; 6] = [
    ".openmake/config.json",
    ".openmake/browser-profile/Default/Cookies",
    ".openmake/browser-profile-downloads/guid",
    ".openmake/browser-profile-uploads/u-1/0/a.txt",
    ".openmake/agent.json",
    ".openmake/sessions/0a1b2c/s-1.jsonl",
];
/// 막지 않는 자리 — 홈 연결의 작업 폴더와 설치본·도구.
const OPEN: [&str; 3] = [
    ".openmake/worktrees/task-1/a.txt",
    ".openmake/online/llm/package.json",
    ".openmake/node/bin/node",
];

#[test]
fn list_holds_own_secrets_but_not_open_places() {
    let hit = |p: &str| SECRET_SUBPATHS.iter().any(|s| Path::new(p).starts_with(s));
    assert_eq!((OWN.map(hit), OPEN.map(hit)), ([true; 6], [false; 3]));
}

/// 홈을 연결해도, 다른 폴더를 연결해도 자격은 못 읽는다. worktree·설치본 파일은 읽는다.
#[test]
fn kernel_denies_own_secrets() {
    let raw = format!(
        "{}/omk-own-secrets-{}",
        env!("CARGO_TARGET_TMPDIR"),
        std::process::id()
    );
    let _ = std::fs::remove_dir_all(&raw);
    for p in OWN.iter().chain(&OPEN).chain(&["project/x"]) {
        let p = format!("{raw}/{p}");
        std::fs::create_dir_all(Path::new(&p).parent().unwrap()).unwrap();
        std::fs::write(p, "body").unwrap();
    }
    let home = omk_bridge_core::realpath::native(&raw).unwrap();
    let readable = |root: &str, tool: bool, p: &str| {
        let profile = build_sandbox_profile(root, None, &[], &home, tool);
        let out = Command::new(SANDBOX_BIN)
            .args(["-p", &profile, "/bin/cat", &format!("{home}/{p}")])
            .output()
            .unwrap();
        out.stdout == b"body"
    };
    for tool in [false, true] {
        let got = OWN.map(|p| readable(&home, tool, p));
        assert_eq!(got, [false; 6], "tool={tool}");
        let open = OPEN.map(|p| readable(&home, tool, p));
        assert_eq!(open, [true; 3], "tool={tool}");
    }
    let project = format!("{home}/project");
    assert_eq!(OWN.map(|p| readable(&project, false, p)), [false; 6]);
    std::fs::remove_dir_all(&raw).unwrap();
}
