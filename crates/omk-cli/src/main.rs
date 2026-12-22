//! `openmake-code` — 하는 일은 모두 라이브러리(`omk_cli::run`)에 있다.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    ExitCode::from(omk_cli::run(args))
}
