//! 띄우는 자식(셸 명령·git·Chrome)에 앱의 것을 넘기지 않는다 — 코어 `proc` 의 훅 하나로 모든 자식에 건다.
//!
//! - fd(macOS): AppKit·WebKit 은 `FD_CLOEXEC` 없는 fd 를 연다. 자식을 띄우기 직전 이 프로세스의 fd 3 이상에 그 표시를 건다. `omk-ffi` 는
//!   fork 뒤의 자식에서 걸지만(`pre_exec`, unsafe) 여기서는 부모에서 건다 — 표시를 건 뒤 자식이 뜨기까지의 짧은 틈에 다른 스레드가 연 fd 는
//!   막지 못한다. fd 를 닫지는 않으므로 앱의 동작은 바뀌지 않는다.
//! - 핸들(Windows): 핸들은 상속을 켜서 만든 것만 넘어간다. Rust 표준 라이브러리와 WebView2 는 그렇게 만들지 않는다.
//! - 개발용 키(환경 변수)는 자식의 환경에서 뺀다 — 프로세스의 환경을 지우는 함수는 스레드가 있는 프로세스에서 안전하지 않다.

use std::process::Command;
use std::sync::{Arc, Once};

use omk_bridge_host::host::API_KEY_ENV;

/// 한 번 — 첫 호스트를 띄우기 전.
pub fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = omk_bridge_core::proc::set_spawn_hook(Arc::new(prepare));
    });
}

/// 앱이 직접 띄우는 자식(업데이트 교체 등)도 이것을 거친다.
pub fn prepare(cmd: &mut Command) {
    cmd.env_remove(API_KEY_ENV);
    #[cfg(unix)]
    close_fds::set_fds_cloexec_threadsafe(3, &[]);
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::collections::BTreeMap;

    use omk_bridge_core::proc::{ProcEnd, ProcSpec, Stderr, Stdin, run};
    use omk_bridge_host::host::API_KEY_ENV;

    const CHILD: &str = "OMK_APP_SPAWN_CHILD";

    fn spec(file: &str, args: &[&str]) -> ProcSpec {
        ProcSpec {
            file: file.to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: None,
            env: BTreeMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
            timeout_ms: 10_000,
            max_buffer: 1 << 20,
            stdin: Stdin::Null,
            stderr: Stderr::Capture,
            verbatim: false,
        }
    }

    /// `FD_CLOEXEC` 없는 fd 9 와 개발용 키를 물려받은 프로세스(이 시험을 `/bin/sh` 로 다시 띄움)에서: 훅이 없으면 자식에 9 가 보이고,
    /// 단 뒤에는 보이지 않는다. 없는 실행 파일은 여전히 실패로 알린다(std 의 오류 파이프가 산다).
    #[test]
    fn children_get_neither_descriptors_nor_the_key() {
        if std::env::var_os(CHILD).is_none() {
            let exe = std::env::current_exe().unwrap();
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", "exec 9</dev/null; exec \"$0\" \"$@\""])
                .arg(&exe)
                .args([
                    "--exact",
                    "spawn::tests::children_get_neither_descriptors_nor_the_key",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .env(API_KEY_ENV, "omk_live_test")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout).into_owned()
                + &String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success() && text.contains("1 passed"), "{text}");
            return;
        }
        let fds = |s: &str| s.lines().map(|l| l.trim().to_owned()).collect::<Vec<_>>();
        let nine = "9".to_owned();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let before = run(spec("/bin/ls", &["/dev/fd"])).await;
            assert!(fds(&before.stdout).contains(&nine), "{}", before.stdout);
            super::install();
            let after = run(spec("/bin/ls", &["/dev/fd"])).await;
            assert!(matches!(after.end, ProcEnd::Exited(0)), "{:?}", after.end);
            assert!(!fds(&after.stdout).contains(&nine), "{}", after.stdout);
            let missing = run(spec("/nonexistent/omk-x", &[])).await;
            assert!(matches!(missing.end, ProcEnd::SpawnFailed(_)));
        });
        // 환경을 물려받는 자식(Chrome)에도 키가 없다.
        let mut c = std::process::Command::new("/usr/bin/env");
        super::prepare(&mut c);
        let env = String::from_utf8_lossy(&c.output().unwrap().stdout).into_owned();
        assert!(env.contains(CHILD) && !env.contains(API_KEY_ENV));
    }
}
