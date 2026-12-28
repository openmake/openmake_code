//! 샌드박스 안의 자식이 브리지 자신의 자격을 읽지 못한다 — TS `sandbox-own-secrets.test.ts`.
//!
//! 결함: `~/.openmake/config.json`(API 키)·`browser-profile`(로그인 쿠키)이 읽기 차단 목록에 없어, 승인된 명령 하나가 서버 API 키를 읽을
//! 수 있었다. 로컬 에이전트의 `agent.json`(MCP 토큰)·`sessions`(대화 기록)도 같았다(보안 점검 H-8). 막을 이름을 적던 목록은 설치본의
//! `.env`·게이트웨이 키·백업을 빠뜨렸다(2026-12-24) — 이제 `~/.openmake` 는 닫혀 있고 도구와 worktree 만 연다. 홈을 연결하면 작업이
//! `~/.openmake/worktrees/<taskId>` 에서 돈다.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;

use omk_bridge_core::constants::{APP_SUBPATHS, SANDBOX_BIN, SECRET_SUBPATHS};
use omk_bridge_core::sandbox_profile::build_sandbox_profile;

const OWN: [&str; 13] = [
    ".openmake/config.json",
    ".openmake/browser-profile/Default/Cookies",
    ".openmake/browser-profile-downloads/guid",
    ".openmake/browser-profile-uploads/u-1/0/a.txt",
    ".openmake/agent.json",
    ".openmake/sessions/0a1b2c/s-1.jsonl",
    ".openmake/providers.json",
    ".openmake/trust.json",
    ".openmake/evidence/key",
    ".openmake/broken/providers.json.broken-1",
    "Library/Application Support/OpenMakeCompanion/a/b/x",
    "Library/Application Support/openmake-desktop/x",
    "AppData/Roaming/openmake-companion-desktop/x",
];
/// 이름을 미리 적어 둘 수 없는 자격 — 설치본의 비밀, 백업, 아직 없는 이름. 설치본 폴더를 직접 연결하면 그 안은 읽는다.
const UNLISTED: [&str; 5] = [
    ".openmake/online/llm/.env",
    ".openmake/env.bak-before-x",
    ".openmake/online/litellm/litellm.env",
    ".openmake/config-backups/x.env",
    ".openmake/some-new-secret",
];
/// 여는 자리 — 홈을 연결했을 때의 작업 폴더와 도구.
const OPEN: [&str; 3] = [
    ".openmake/worktrees/task-1/a.txt",
    ".openmake/node/bin/node",
    ".openmake/bin/omk",
];

#[test]
fn list_holds_own_secrets_but_not_open_places() {
    let hit = |p: &str| SECRET_SUBPATHS.iter().any(|s| Path::new(p).starts_with(s));
    assert_eq!((OWN.map(hit), OPEN.map(hit)), ([true; 13], [false; 3]));
}

/// 홈을 연결해도, 다른 폴더를 연결해도 자격은 못 읽고 worktree·도구는 읽는다. 설치본을 연결하면 그 안은 읽는다(realpath 도 된다).
#[test]
fn kernel_denies_own_secrets() {
    let raw = format!(
        "{}/omk-own-secrets-{}",
        env!("CARGO_TARGET_TMPDIR"),
        std::process::id()
    );
    let _ = std::fs::remove_dir_all(&raw);
    for p in OWN
        .iter()
        .chain(&UNLISTED)
        .chain(&OPEN)
        .chain(&["project/x"])
    {
        let p = format!("{raw}/{p}");
        std::fs::create_dir_all(Path::new(&p).parent().unwrap()).unwrap();
        std::fs::write(p, "body").unwrap();
    }
    let home = omk_bridge_core::realpath::native(&raw).unwrap();
    let run = |root: &str, tool: bool, bin: &str, p: &str| {
        let profile = build_sandbox_profile(root, None, &[], &home, tool);
        let out = Command::new(SANDBOX_BIN)
            .args(["-p", &profile, bin, &format!("{home}/{p}")])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let install = format!("{home}/.openmake/online/llm");
    for tool in [false, true] {
        let readable = |root: &str| -> Vec<&str> {
            OWN.into_iter()
                .chain(UNLISTED)
                .chain(OPEN)
                .filter(|p| run(root, tool, "/bin/cat", p) == "body")
                .collect()
        };
        assert_eq!(readable(&home), OPEN, "tool={tool}");
        let inside = readable(&install);
        assert!(inside.contains(&UNLISTED[0]), "tool={tool} {inside:?}");
        let secret = |p: &&str| OWN.contains(p) || UNLISTED[1..].contains(p);
        assert!(!inside.iter().any(secret), "tool={tool} {inside:?}");
        let real = run(&install, tool, "/bin/realpath", UNLISTED[0]);
        assert_eq!(real.trim_end(), format!("{install}/.env"), "tool={tool}");
        if !tool {
            assert_eq!(readable(&format!("{home}/project")), OPEN);
        }
        // `~/.openmake` 나 그 안의 비밀 폴더, 그 안쪽을 직접 연결해도 목록의 것은 닫혀 있다. 이름을 모르는 것은 연결한 폴더라 열린다.
        for (root, unlisted) in [
            ("", &UNLISTED[..]),
            ("/evidence", &[]),
            ("/broken", &[]),
            ("/sessions/0a1b2c", &[]),
        ] {
            let seen = readable(&format!("{home}/.openmake{root}"));
            let own: Vec<_> = seen.iter().filter(|p| OWN.contains(p)).collect();
            assert!(own.is_empty(), "tool={tool} {root} {own:?}");
            let others: Vec<_> = seen.into_iter().filter(|p| UNLISTED.contains(p)).collect();
            assert_eq!(others, unlisted, "tool={tool} {root}");
        }
    }
    std::fs::remove_dir_all(&raw).unwrap();
}

/// `~/.openmake` 밖의 비밀 폴더 안쪽을 연결해도 갇혀 있고, 안쪽도 옆도 못 읽는다.
#[test]
fn inside_other_secret_folders_is_closed_too() {
    let raw = format!(
        "{}/omk-inside-secrets-{}",
        env!("CARGO_TARGET_TMPDIR"),
        std::process::id()
    );
    let _ = std::fs::remove_dir_all(&raw);
    for d in [".ssh", ".aws", "code"] {
        std::fs::create_dir_all(format!("{raw}/{d}/sub")).unwrap();
        std::fs::write(format!("{raw}/{d}/sub/x"), "body").unwrap();
        std::fs::write(format!("{raw}/{d}/x"), "body").unwrap();
    }
    let home = omk_bridge_core::realpath::native(&raw).unwrap();
    for (d, want) in [
        (".ssh", "ran\n"),
        (".aws", "ran\n"),
        ("code", "bodybodyran\n"),
    ] {
        let root = format!("{home}/{d}/sub");
        let profile = build_sandbox_profile(&root, None, &[], &home, false);
        let script = format!("cat {root}/x {home}/{d}/x; echo made > {home}/{d}/new; echo ran");
        let out = Command::new(SANDBOX_BIN)
            .args(["-p", &profile, "/bin/sh", "-c", &script])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), want, "{d}");
        assert!(!Path::new(&format!("{home}/{d}/new")).exists(), "{d}");
    }
    std::fs::remove_dir_all(&raw).unwrap();
}

/// 앱의 지원 폴더는 폴더째 닫혀 있다 — 홈이나 그 폴더 자신, 그 안쪽을 연결해도, 폴더가 아직 없어도 읽고 쓰고 옮기지 못한다. 옆 폴더는 쓴다.
#[test]
fn app_folders_are_closed() {
    for (n, app) in APP_SUBPATHS.iter().enumerate() {
        for made in [true, false] {
            let raw = format!(
                "{}/omk-app-folder-{}-{n}-{made}",
                env!("CARGO_TARGET_TMPDIR"),
                std::process::id()
            );
            let _ = std::fs::remove_dir_all(&raw);
            let beside = Path::new(app).with_file_name("Other");
            let beside = beside.to_str().unwrap();
            for d in ["project", beside] {
                std::fs::create_dir_all(format!("{raw}/{d}")).unwrap();
            }
            if made {
                std::fs::create_dir_all(format!("{raw}/{app}/sub")).unwrap();
                std::fs::write(format!("{raw}/{app}/x"), "body").unwrap();
                std::fs::write(format!("{raw}/{app}/sub/x"), "body").unwrap();
            }
            let home = omk_bridge_core::realpath::native(&raw).unwrap();
            let up = Path::new(app).parent().unwrap().to_str().unwrap();
            let sub = format!("{app}/sub");
            for (root, tool) in [
                ("", false),
                ("", true),
                ("project", false),
                (up, false),
                (up, true),
                (app, false),
                (app, true),
                (&sub, false),
                (&sub, true),
            ] {
                let root = format!("{home}/{root}");
                let root = root.trim_end_matches('/');
                let profile = build_sandbox_profile(root, None, &[], &home, tool);
                let run = |script: &str| {
                    let out = Command::new(SANDBOX_BIN)
                        .args(["-p", &profile, "/bin/sh", "-c", script, "sh"])
                        .args([format!("{home}/{app}"), format!("{home}/{beside}")])
                        .output()
                        .unwrap();
                    String::from_utf8(out.stdout).unwrap()
                };
                let said = run(
                    r#"cat "$1/x" "$1/sub/x"; ls "$1"; mkdir -p "$1/new" && echo made; echo a > "$1/x" && echo wrote
                    mv "$1" "$1.old" && echo moved; mv "$(dirname "$1")" "$(dirname "$1").old" && echo moved up
                    rm -rf "$1"; ln -s "$2" "$1" && echo linked; echo end"#,
                );
                assert_eq!(said, "end\n", "{app} {root} tool={tool} made={made}");
                let left = std::fs::read_to_string(format!("{home}/{app}/x")).ok();
                assert_eq!(left.as_deref(), made.then_some("body"), "{app} {root}");
                if root == home || root.ends_with(up) {
                    let said = run(r#"echo a > "$2/y" && cat "$2/y""#);
                    assert_eq!(said, "a\n", "{app} {root} tool={tool}");
                }
            }
            std::fs::remove_dir_all(&raw).unwrap();
        }
    }
}
