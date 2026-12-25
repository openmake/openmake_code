//! 막 쓴 가짜 도구를 바로 띄울 수 있다 — 그 사이 다른 스레드가 자식을 띄우고 있어도.
// Linux 에서만 본다 — macOS 는 거절하지 않아 볼 것이 없고, 새 실행 파일 수백 개와 자식 수천 개가 기계만 붙든다.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

mod support;

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;
use support::{TmpDir, apply_setup};

/// 자식은 exec 할 때까지 부모의 fd 를 모두 쥐고 있다. 이 프로세스가 도구를 쓰려고 연 fd 도 그렇다 — 그러면 다 쓰고 닫은 뒤에도 Linux 가
/// 그 도구를 띄워 주지 않는다(ETXTBSY). 옆의 자식들이 `PATH` 의 없는 폴더를 한참 뒤지게 해 그 사이를 늘린다.
#[test]
fn a_fresh_tool_runs_while_other_threads_launch_children() {
    let path = format!("{}/usr/bin:/bin", "/x:".repeat(300));
    let done = AtomicBool::new(false);
    // 아래가 panic 하면 `done` 이 서지 않는다 — 그래도 끝없이 띄우지 않게 한다.
    let until = Instant::now() + Duration::from_secs(20);
    let refused: Vec<String> = std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while !done.load(Ordering::Relaxed) && Instant::now() < until {
                    let mut c = Command::new("true");
                    let _ = c.env("PATH", &path).stdin(Stdio::null()).status();
                }
            });
        }
        let tmp = TmpDir::new();
        let refused = (0..400)
            .filter_map(|i| {
                let tool = format!("bin/t{i}");
                let setup = json!([{ "fakeTool": tool, "stdout": "", "stderr": "", "exit": 0, "record": "t" }]);
                apply_setup(&tmp, &setup);
                let run = Command::new(tmp.join(&tool)).status();
                run.err().map(|e| format!("{tool}: {e}"))
            })
            .collect();
        done.store(true, Ordering::Relaxed);
        refused
    });
    assert_eq!(refused, Vec::<String>::new());
}
