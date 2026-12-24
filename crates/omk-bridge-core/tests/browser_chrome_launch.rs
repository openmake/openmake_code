//! Chrome 탐지·기동 절차(TS `chrome.ts`, PR-1.6 D-74)와 디버깅 파이프(보안 점검 F-1) — 실제 Chrome 없이. 기동은 받은 인자를 기록하고
//! fd 3·4 로 답하는 가짜 실행 파일(셸 스크립트, TS `browser-chrome-launch.test.ts` 와 같은 방식)로 본다.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::os::unix::fs::PermissionsExt;

use omk_bridge_core::browser::cdp::CDP_DISCONNECTED_ERROR;
use omk_bridge_core::browser::chrome::{
    self, CHROME_EXITED_ERROR, CHROME_NO_ANSWER_ERROR, CHROME_NOT_FOUND_ERROR,
};
use omk_bridge_core::browser::host::{BrowserEnv, Launched};
use serde_json::json;
use support::TmpDir;

fn env_with(chrome_override: Option<&str>) -> BrowserEnv {
    let mut e = BrowserEnv::from_env(&|_| None, "darwin", "/work/home");
    e.chrome_override = chrome_override.map(str::to_owned);
    e
}

/// 실행 파일 — 본문 줄들을 `#!/bin/sh` 뒤에 둔다.
fn fake_bin(tmp: &TmpDir, body: &[&str]) -> String {
    let bin = tmp.join("fake-chrome");
    std::fs::write(&bin, format!("#!/bin/sh\n{}\n", body.join("\n"))).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

const READY: &str = r#"printf '{"id":1,"result":{}}\000' >&4"#;

/// 인자를 `<프로필>/args.txt` 에, 받은 첫 명령을 `first.txt` 에 적고 답한 뒤 남아 있는 가짜 Chrome. 표준 출력은 파이프가 아니다 —
/// 거기 쓴 글이 답에 섞이면 준비되지 못한다.
const ANSWERS: [&str; 6] = [
    r#"for a in "$@"; do case "$a" in --user-data-dir=*) d="${a#--user-data-dir=}";; esac; done"#,
    r#"printf '%s\n' "$@" > "$d/args.txt""#,
    "echo noise",
    r#"dd bs=1 count=49 <&3 2>/dev/null > "$d/first.txt""#,
    READY,
    "exec sleep 30",
];

/// 실패해야 하는 기동의 문구.
async fn launch_error(profile: &str, e: &BrowserEnv) -> String {
    match chrome::launch_chrome(profile, e).await {
        Ok(_) => panic!("띄워졌다"),
        Err(e) => e,
    }
}

#[test]
fn override_only_that_file() {
    let tmp = TmpDir::new();
    let bin = fake_bin(&tmp, &["exit 0"]);
    assert_eq!(chrome::find_chrome(&env_with(Some(&bin))), Some(bin));
    // 있는 후보(이 맥북의 /Applications)로 넘어가지 않는다
    assert_eq!(
        chrome::find_chrome(&env_with(Some(&tmp.join("none")))),
        None
    );
}

#[test]
fn win32_candidates_root_major_first_existing() {
    let tmp = TmpDir::new();
    let mut e = BrowserEnv::from_env(&|_| None, "win32", "/work/home");
    e.program_dirs = vec![tmp.join("r1"), tmp.join("r2")];
    let all = chrome::candidates(&e);
    assert_eq!(all.len(), 4);
    // 첫 뿌리의 Edge 와 둘째 뿌리의 Chrome 이 있으면 뿌리가 먼저다(r1 Edge)
    std::fs::write(&all[1], "").unwrap();
    std::fs::write(&all[2], "").unwrap();
    assert_eq!(chrome::find_chrome(&e).as_deref(), Some(all[1].as_str()));
}

#[test]
fn launch_uses_exact_args_and_answers_on_the_pipe() {
    support::runtime().block_on(async {
        let tmp = TmpDir::new();
        let bin = fake_bin(&tmp, &ANSWERS);
        // 빈칸·따옴표가 든 경로도 셸이 풀지 않는다
        let profile = tmp.join(r#"a "b" $(c) d/profile"#);
        let mut e = env_with(Some(&bin));
        e.headless = true;
        let Launched { cdp, child, .. } = chrome::launch_chrome(&profile, &e).await.unwrap();
        assert!(cdp.is_open());
        let args = std::fs::read_to_string(format!("{profile}/args.txt")).unwrap();
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            [
                "--remote-debugging-pipe",
                &format!("--user-data-dir={profile}"),
                "--profile-directory=Default",
                "--no-first-run",
                "--no-default-browser-check",
                "--headless=new",
                "about:blank",
            ]
        );
        assert_eq!(
            std::fs::read(format!("{profile}/first.txt")).unwrap(),
            b"{\"id\":1,\"method\":\"Browser.getVersion\",\"params\":{}}\0"[..49]
        );
        // 띄운 자식의 pid 가 곧 Chrome 이다 — 끄면 그것이 꺼진다
        let mut child = child.unwrap();
        let ps = std::process::Command::new("ps")
            .args(["-o", "command=", "-p", &child.id().unwrap().to_string()])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&ps.stdout).trim(), "sleep 30");
        child.kill().await.unwrap();
    });
}

#[test]
fn launch_makes_profile_dir() {
    support::runtime().block_on(async {
        let tmp = TmpDir::new();
        let bin = fake_bin(&tmp, &ANSWERS);
        let profile = tmp.join("a/b/profile");
        chrome::launch_chrome(&profile, &env_with(Some(&bin)))
            .await
            .unwrap();
        let args = std::fs::read_to_string(format!("{profile}/args.txt")).unwrap();
        assert!(!args.contains("--headless"), "화면 있음이 기본");
    });
}

/// 띄운 뒤 끝나면 기다리던 명령이 곧바로 실패하고 연결이 닫힌다.
#[test]
fn exit_after_ready_fails_the_waiting_command() {
    support::runtime().block_on(async {
        let tmp = TmpDir::new();
        let bin = fake_bin(&tmp, &[READY, "sleep 0.3"]);
        let l = chrome::launch_chrome(&tmp.join("profile"), &env_with(Some(&bin)))
            .await
            .unwrap();
        let r = l.cdp.send("Target.getTargets", json!({}), None).await;
        assert_eq!(r.unwrap_err(), CDP_DISCONNECTED_ERROR);
        assert!(!l.cdp.is_open());
    });
}

/// 호스트가 연결을 놓으면(갑자기 죽었을 때와 같다) Chrome 의 fd 3 이 끝난다 — 그 신호로 스스로 끝난다.
#[test]
fn dropped_connection_ends_the_command_pipe() {
    support::runtime().block_on(async {
        let tmp = TmpDir::new();
        let bin = fake_bin(&tmp, &[READY, "cat <&3 >/dev/null", "exit 7"]);
        let l = chrome::launch_chrome(&tmp.join("profile"), &env_with(Some(&bin)))
            .await
            .unwrap();
        drop(l.cdp);
        let wait = std::time::Duration::from_secs(10);
        let mut child = l.child.unwrap();
        let st = tokio::time::timeout(wait, child.wait()).await;
        assert_eq!(st.expect("끝나지 않았다").unwrap().code(), Some(7));
    });
}

#[test]
fn launch_not_found() {
    support::runtime().block_on(async {
        let tmp = TmpDir::new();
        let e = env_with(Some(&tmp.join("none")));
        let err = launch_error(&tmp.join("profile"), &e).await;
        assert_eq!(err, CHROME_NOT_FOUND_ERROR);
    });
}

#[test]
fn launch_exits_early() {
    support::runtime().block_on(async {
        let tmp = TmpDir::new();
        let bin = fake_bin(&tmp, &["exit 3"]);
        let err = launch_error(&tmp.join("profile"), &env_with(Some(&bin))).await;
        assert_eq!(err, CHROME_EXITED_ERROR);
    });
}

/// 끝내 답하지 않으면 20초(멈춘 시계) 뒤 시간 초과 문구 — 띄운 프로세스는 끈다.
#[test]
fn launch_times_out() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    rt.block_on(async {
        let tmp = TmpDir::new();
        let bin = fake_bin(&tmp, &["exec sleep 30"]);
        let t0 = tokio::time::Instant::now();
        let err = launch_error(&tmp.join("profile"), &env_with(Some(&bin))).await;
        assert_eq!(err, CHROME_NO_ANSWER_ERROR);
        assert!(t0.elapsed() >= std::time::Duration::from_millis(20_000));
    });
}
