//! Windows 의 가짜 실행 파일 — 옆에 있는 `/bin/sh` 스크립트를 Git for Windows 의 `sh` 로 돌린다. 시험만 쓴다.
//!
//! 코어는 Windows 에서 `<이름>.exe` 를 찾아 띄우는데 스크립트는 그렇게 띄울 수 없다. 그래서 `git` 스크립트 옆에 이것을 `git.exe` 로 복사해
//! 두고, 셸의 자리는 `git.shell` 에 적는다(`support::write_exec`).
#![allow(clippy::unwrap_used)]

use std::process::{Command, exit};

fn main() {
    let me = std::env::current_exe().unwrap();
    let shell = std::fs::read_to_string(me.with_extension("shell")).unwrap();
    let status = Command::new(shell)
        .arg(me.with_extension(""))
        .args(std::env::args_os().skip(1))
        // 인자는 받은 글자 그대로 — `/` 로 시작하는 것을 Windows 경로로 바꾸거나 `*` 를 펼치지 않는다. `ln -s` 는 복사가 아니라 링크를 만든다.
        .env("MSYS_NO_PATHCONV", "1")
        .env("MSYS2_ARG_CONV_EXCL", "*")
        .env("MSYS", "noglob winsymlinks:nativestrict")
        .status()
        .unwrap();
    exit(status.code().unwrap_or(1));
}
