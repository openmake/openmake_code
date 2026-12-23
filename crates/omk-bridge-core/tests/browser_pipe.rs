//! 전용 Chrome 의 디버깅 연결을 다른 프로세스가 쓸 수 없다 — 2026-12-24 보안 점검 F-1(TS `browser-chrome-launch.test.ts`).
//!
//! 결함: `--remote-debugging-port=0` 은 인증 없는 루프백 포트다. exec 프로파일은 네트워크를 열어 두므로, 허용한 명령이 포트를 찾아
//! 붙으면 프로필 파일을 막아 둔 것과 무관하게 로그인 쿠키를 읽었다. 지금은 상속된 파이프(fd 3·4)로만 말한다.
//! Chrome 대신 받은 인자를 적고 fd 3·4 로 답하는 셸 스크립트로 본다(실제 Chrome 없음).
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::os::unix::fs::PermissionsExt;

use omk_bridge_core::browser::host::BrowserEnv;
use omk_bridge_core::browser::local_browser::LocalBrowser;
use support::TmpDir;
use support::browser_lab::{opts, wait_spec};

/// 브라우저 요청 하나가 띄운 Chrome 은 포트를 열라는 인자를 받지 않는다.
#[test]
fn a_browser_request_never_opens_a_debugging_port() {
    support::runtime().block_on(async {
        let tmp = TmpDir::new();
        let (bin, profile) = (tmp.join("fake-chrome"), tmp.join("profile"));
        // 준비됐다고 답하고 곧 끝난다 — 요청은 실패하지만 받은 인자는 남는다
        let script = r#"#!/bin/sh
for a in "$@"; do case "$a" in --user-data-dir=*) d="${a#--user-data-dir=}";; esac; done
printf '%s\n' "$@" > "$d/args.txt"
printf '{"id":1,"result":{}}\000' >&4
"#;
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut env = BrowserEnv::from_env(&|_| None, "darwin", "/work/home");
        env.chrome_override = Some(bin);
        let browser = LocalBrowser::for_profile(&profile, env);
        let r = browser.run(&wait_spec(), &opts("A", None)).await;
        browser.dispose().await;
        assert!(!r.truthy("ok"));
        let args = std::fs::read_to_string(format!("{profile}/args.txt")).unwrap();
        let debugging: Vec<&str> = args
            .lines()
            .filter(|a| a.starts_with("--remote-debugging"))
            .collect();
        assert_eq!(debugging, ["--remote-debugging-pipe"]);
    });
}
