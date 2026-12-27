//! code_nav 의 훑기–읽기 사이 틈 — 보안 점검 F-3(TS `code-nav-swap.test.ts`).
//!
//! 훑기는 심링크를 건너뛰지만, 훑은 뒤 경로로 다시 열었다. 그 사이 폴더 안의 다른 프로세스가 폴더나 파일을 밖을 가리키는 심링크로 바꾸면
//! grep 이 폴더 밖 내용을 돌려줬다(승인 창이 없는 도구다). "지났나" 함수가 폴더를 읽기 직전과 파일을 읽기 직전에 불리는 것으로 바꿔치기를
//! 끼운다.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::cell::Cell;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::sync::atomic::{AtomicBool, Ordering};

use omk_bridge_core::closed::Closed;
use omk_bridge_core::code_nav::run;
use omk_bridge_core::msg::{BridgeMsg, CodeNavResult};
use serde_json::json;
use support::TmpDir;

struct Lab {
    tmp: TmpDir,
}

impl Lab {
    fn new() -> Lab {
        let tmp = TmpDir::new();
        for (p, text) in [
            ("root/top.txt", "needle top\n"),
            ("root/sub/a.txt", "needle inside\n"),
            ("out/sub/a.txt", "needle OUTSIDE\n\n\n"),
            ("out/sub/only-outside.txt", "needle OUTSIDE\n"),
        ] {
            let p = tmp.join(p);
            std::fs::create_dir_all(std::path::Path::new(&p).parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        Lab { tmp }
    }
    fn at(&self, rel: &str) -> String {
        self.tmp.join(rel)
    }
    fn swap_dir(&self) {
        std::fs::rename(self.at("root/sub"), self.at("root/old")).unwrap();
        symlink(self.at("out/sub"), self.at("root/sub")).unwrap();
    }
    fn restore_dir(&self) {
        std::fs::remove_file(self.at("root/sub")).unwrap();
        std::fs::rename(self.at("root/old"), self.at("root/sub")).unwrap();
    }
    fn swap_file(&self) {
        std::fs::remove_file(self.at("root/sub/a.txt")).unwrap();
        symlink(self.at("out/sub/a.txt"), self.at("root/sub/a.txt")).unwrap();
    }
    fn grep(&self, base: &str, start: &str) -> Result<Vec<String>, String> {
        matches(&self.at(base), &self.at(start), &|| false)
    }
    fn files(&self, start: &str) -> Vec<(String, usize)> {
        files(&self.at("root"), &self.at(start), &|| false)
    }
}

fn matches(base: &str, start: &str, expired: &dyn Fn() -> bool) -> Result<Vec<String>, String> {
    let m = BridgeMsg::from_json(&json!({"kind": "code_nav", "op": "grep", "pattern": "needle"}));
    match run(base, start, &m, &Closed::default(), expired)? {
        CodeNavResult::Grep { matches, .. } => Ok(matches),
        CodeNavResult::Files { .. } => panic!("grep 이 아니다"),
    }
}

fn files(base: &str, start: &str, expired: &dyn Fn() -> bool) -> Vec<(String, usize)> {
    let m = BridgeMsg::from_json(&json!({"kind": "code_nav", "op": "files"}));
    match run(base, start, &m, &Closed::default(), expired).unwrap() {
        CodeNavResult::Files { files, .. } => files,
        CodeNavResult::Grep { .. } => panic!("files 가 아니다"),
    }
}

/// 폴더 n 개를 읽은 직후 바꿔치기한다 — 1 은 `sub` 를 읽기 전, 2 는 다 훑은 뒤.
fn after_dirs<'a>(n: usize, swap: &'a dyn Fn()) -> impl Fn() -> bool + 'a {
    let calls = Cell::new(0);
    move || {
        calls.set(calls.get() + 1);
        if calls.get() == n + 1 {
            swap();
        }
        false
    }
}

/// 이름, 바꿔치기, 폴더를 몇 개 읽은 뒤인가.
type Swap = (&'static str, fn(&Lab), usize);
const SWAPS: [Swap; 3] = [
    ("훑은 뒤 폴더", Lab::swap_dir, 2),
    ("훑은 뒤 파일", Lab::swap_file, 2),
    ("훑는 도중 폴더", Lab::swap_dir, 1),
];

#[test]
fn grep_does_not_follow_swapped_links() {
    for (name, swap, n) in SWAPS {
        let l = Lab::new();
        let root = l.at("root");
        let got = matches(&root, &root, &after_dirs(n, &|| swap(&l)));
        assert_eq!(got.unwrap(), ["top.txt:1:needle top"], "{name}");
    }
}

#[test]
fn files_leaves_out_swapped_names() {
    for (name, swap, n) in SWAPS {
        let l = Lab::new();
        let root = l.at("root");
        let got = files(&root, &root, &after_dirs(n, &|| swap(&l)));
        assert_eq!(got, [("top.txt".to_owned(), 1)], "{name}");
    }
}

/// 시작 경로 자체가 확인 뒤 폴더 밖 심링크로 바뀌었으면 거절한다.
#[test]
fn start_swapped_after_the_scope_check_is_refused() {
    let l = Lab::new();
    l.swap_dir();
    let want = "심링크 스코프 탈출 거부: sub";
    assert_eq!(l.grep("root", "root/sub").unwrap_err(), want);
}

/// 연결 폴더 안을 가리키는 시작 심링크는 종전처럼 따라가고 요청한 이름으로 싣는다.
#[test]
fn start_link_inside_the_folder_keeps_the_asked_name() {
    let l = Lab::new();
    symlink("sub", l.at("root/alias")).unwrap();
    symlink("sub/a.txt", l.at("root/one")).unwrap();
    let got = l.grep("root", "root/alias").unwrap();
    assert_eq!(got, ["alias/a.txt:1:needle inside"]);
    assert_eq!(l.files("root/one"), [("one".to_owned(), 1)]);
}

#[test]
fn folder_opened_through_a_link_works() {
    let l = Lab::new();
    symlink(l.at("root"), l.at("link")).unwrap();
    let got = l.grep("link", "link/sub").unwrap();
    assert_eq!(got, ["sub/a.txt:1:needle inside"]);
}

/// 읽을 권한이 없는 파일은 종전처럼 줄 수 0 으로 싣는다.
#[test]
fn unreadable_file_is_listed_with_zero_lines() {
    let l = Lab::new();
    let p = l.at("root/sub/a.txt");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&p).is_ok() {
        return; // root 로 돈다
    }
    let want = [("sub/a.txt".to_owned(), 0), ("top.txt".to_owned(), 1)];
    assert_eq!(l.files("root"), want);
}

/// 위의 실제 경합 — 폴더와 심링크를 쉬지 않고 번갈아 놓는 스레드 옆에서 되풀이해 훑는다. 오래 걸려 손으로만 돌린다
/// (`OMK_RACE_READS` 횟수, `OMK_RACE_DWELL_US` 한 상태에 머무는 최대 시간).
#[test]
#[ignore = "경합 실측 — 손으로만"]
fn race_grep_never_leaves_the_folder() {
    let l = Lab::new();
    let env = |k: &str, d: u64| {
        let v = std::env::var(k).ok();
        v.and_then(|v| v.parse().ok()).unwrap_or(d)
    };
    let reads = env("OMK_RACE_READS", 50_000);
    let dwell = env("OMK_RACE_DWELL_US", 60) + 1;
    let stop = AtomicBool::new(false);
    let root = l.at("root");
    let (inside, outside) = std::thread::scope(|t| {
        t.spawn(|| {
            let rest = |n: u64| {
                let t = std::time::Instant::now();
                while t.elapsed() < std::time::Duration::from_micros(n) {}
            };
            for n in 0.. {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                l.swap_dir();
                rest(n * 7 % dwell);
                l.restore_dir();
                rest(n * 13 % dwell);
            }
        });
        let mut seen = (0, 0);
        for _ in 0..reads {
            let got = matches(&root, &root, &|| false).unwrap_or_default();
            seen.0 += usize::from(got.iter().any(|m| m.contains("inside")));
            seen.1 += usize::from(got.iter().any(|m| m.contains("OUTSIDE")));
        }
        stop.store(true, Ordering::Relaxed);
        seen
    });
    println!("dwell<{dwell}us reads={reads} inside={inside} outside={outside}");
    assert!(inside > 0);
    assert_eq!(outside, 0);
}
