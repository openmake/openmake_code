//! 시험의 가짜 실행 파일(`support/launcher.rs`)이 스크립트를 그대로 대신한다 — Windows 에서만 쓰지만 어느 OS 에서나 본다.
#![allow(clippy::unwrap_used)]

mod support;

use std::process::Command;

use support::{TmpDir, write_exec, write_launcher};

#[test]
fn the_launcher_stands_in_for_the_script() {
    let tmp = TmpDir::new();
    let tool = tmp.join("tool");
    write_exec(
        &tool,
        "#!/bin/sh\nprintf '%s|' \"$#\" \"$@\"\necho err >&2\nexit 7\n",
    );
    // Windows 에서는 `write_exec` 가 이미 두었다.
    if cfg!(unix) {
        write_launcher(&tool, "/bin/sh");
    }
    let args = ["a b", "", "/dev/null", "*.txt", "x=y;$z"];
    let out = Command::new(format!("{tool}.exe"))
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!("5|{}|", args.join("|"))
    );
    assert_eq!(
        (out.stderr, out.status.code()),
        (b"err\n".to_vec(), Some(7))
    );
}
