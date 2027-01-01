//! 실제 셸로 돌린 `exec` 의 답 — macOS·Linux 는 bash, Windows 는 cmd.exe. 같은 일을 하는 명령을 두 셸의 글로 적고 같은 답을 기대한다.
//! bash 에만 있는 경계(신호·샌드박스·PATH 탐지)는 `exec_core.rs` 가 본다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::{Duration, Instant};

use omk_bridge_core::constants::{EXEC_TIMEOUT_MS, ExecStop, exec_stop_notice};
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::msg::BridgeMsg;
use omk_bridge_core::platform::Platform;
use serde_json::{Value, json};
use support::{TmpDir, runtime};

const NL: &str = if cfg!(windows) { "\r\n" } else { "\n" };
const HOME: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
/// 셸이 느리게 뜨는 러너에서도 첫 출력은 이 안에 나온다.
const SHORT_MS: u64 = if cfg!(windows) { 3_000 } else { 500 };
const SECRETS: [&str; 3] = ["OMK_API_KEY", "GITHUB_TOKEN", "AWS_SECRET_ACCESS_KEY"];

fn sh<'a>(bash: &'a str, cmd: &'a str) -> &'a str {
    if cfg!(windows) { cmd } else { bash }
}

/// 확인에 늘 허용하는 기기. 환경은 사용자의 것에 비밀을 더한 것이다.
fn core(tmp: &TmpDir, exec_timeout_ms: u64) -> BridgeCore {
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut env: Vec<(String, String)> = if cfg!(windows) {
        let own = |(k, _): &(String, String)| !k.eq_ignore_ascii_case(HOME);
        std::env::vars().filter(own).collect()
    } else {
        [("PATH", "/usr/bin:/bin"), ("SHELL", "/bin/sh")]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .to_vec()
    };
    env.push((HOME.to_owned(), home.clone()));
    env.extend(SECRETS.map(|k| (k.to_owned(), "x-secret".to_owned())));
    let host = ExecHost {
        confirm: Box::new(|_| Box::pin(async { ConfirmAnswer::Yes })),
        env,
        home,
        platform: if cfg!(windows) {
            Platform::Win32
        } else {
            Platform::Darwin
        },
        sandbox_enabled: false,
        sandbox_profile_dir: tmp.join("prof"),
        auto_approve_all: false,
        on_auto_approve_change: None,
        exec_timeout_ms,
    };
    let options = BridgeCoreOptions {
        folder: tmp.path.clone(),
        fs_timeout_ms: 15_000,
        on_task_end: None,
    };
    BridgeCore::new(options).unwrap().with_exec_host(host)
}

/// 런타임을 그냥 버리지 않는다 — Windows 의 tokio 는 자식의 출력을 블로킹 스레드로 읽어, 버리면 뒤에 띄운 것이 출력을 놓을 때까지 기다린다.
fn exec(c: &BridgeCore, command: &str) -> Value {
    let m = json!({"kind": "exec", "command": command});
    let rt = runtime();
    let r = rt.block_on(c.handle_exec(&BridgeMsg::from_json(&m)));
    rt.shutdown_background();
    r.to_json()
}

fn done(stdout: &str, stderr: &str, code: i32) -> Value {
    json!({"ok": true, "stdout": stdout, "stderr": stderr, "exitCode": code})
}

#[test]
fn output_errors_and_exit_codes() {
    let tmp = TmpDir::new();
    let c = core(&tmp, EXEC_TIMEOUT_MS);
    assert_eq!(exec(&c, "echo ok"), done(&format!("ok{NL}"), "", 0));
    let fails = sh("echo e >&2; exit 2", "echo e>&2& exit 2");
    assert_eq!(exec(&c, fails), done("", &format!("e{NL}"), 2));
    let r = exec(&c, "no-such-program-here");
    assert_eq!((&r["ok"], &r["stdout"]), (&json!(true), &json!("")), "{r}");
    assert_ne!(r["exitCode"], 0, "{r}");
    let why = r["stderr"].as_str().unwrap();
    assert!(why.contains("no-such-program-here"), "{r}");
}

/// 따옴표로 시작하는 명령 — 빈칸이 든 경로의 프로그램을 따옴표 든 인자로 부른다.
#[test]
fn a_command_that_starts_with_a_quote() {
    let tmp = TmpDir::new();
    let c = core(&tmp, EXEC_TIMEOUT_MS);
    std::fs::create_dir_all(tmp.join("my tools")).unwrap();
    #[cfg(windows)]
    std::fs::write(tmp.join("my tools/say.cmd"), "@echo [%~1] [%~2]\r\n").unwrap();
    #[cfg(unix)]
    support::write_exec(tmp.join("my tools/say"), "#!/bin/sh\necho \"[$1] [$2]\"\n");
    let bash = r#""./my tools/say" "a  b" "c""#;
    let cmd = r#""my tools\say.cmd" "a  b" "c""#;
    let want = done(&format!("[a  b] [c]{NL}"), "", 0);
    assert_eq!(exec(&c, sh(bash, cmd)), want);
    let two = format!("{0} && {0}", sh(bash, cmd));
    let twice = format!("[a  b] [c]{NL}").repeat(2);
    assert_eq!(exec(&c, &two), done(&twice, "", 0));
}

/// 명령은 연결 폴더에서 돌고, 허용한 환경만 받는다.
#[test]
fn commands_get_the_folder_and_no_secrets() {
    let tmp = TmpDir::new();
    let c = core(&tmp, EXEC_TIMEOUT_MS);
    std::fs::write(tmp.join("here.txt"), "in the folder").unwrap();
    let r = exec(&c, sh("cat here.txt", "type here.txt"));
    assert_eq!(r, done("in the folder", "", 0));
    let r = exec(&c, sh("env", "set"));
    let env = r["stdout"].as_str().unwrap();
    let home = format!("{HOME}={}", tmp.join("home"));
    assert!(env.lines().any(|l| l == home), "{env}");
    for k in SECRETS {
        assert!(!env.contains(k), "{k}: {env}");
    }
    assert!(!env.contains("x-secret"), "{env}");
}

/// 출력이 상한을 넘으면 자르고 그렇다고 말한다.
#[test]
fn output_over_the_limit_is_cut() {
    let tmp = TmpDir::new();
    let c = core(&tmp, EXEC_TIMEOUT_MS);
    std::fs::write(tmp.join("big.txt"), "a".repeat(1_048_577)).unwrap();
    let r = exec(&c, sh("cat big.txt", "type big.txt"));
    assert_eq!(r["stdout"].as_str().map(str::len), Some(1_048_576));
    let notice = exec_stop_notice(ExecStop::Overflow, EXEC_TIMEOUT_MS);
    assert_eq!(
        (&r["stderr"], &r["exitCode"], &r["truncated"]),
        (&json!(notice), &json!(1), &json!(true))
    );
}

/// 시간이 다 되면 끊고, 그때까지의 출력을 준다.
///
/// 장비가 멈칫하면 셸이 글을 내기 전에 시간이 다 된다. 그것은 보려던 것이 아니므로 제한을 늘려 다시 돌린다. 명령은 늘 제한보다 오래
/// 살아서, 끊지 못하면 몇 번을 돌려도 걸린 시간이 그 수명을 넘는다.
#[test]
fn a_command_is_cut_at_the_time_limit() {
    let mut seen = Vec::new();
    for limit_ms in [SHORT_MS, 10_000, 30_000] {
        let tmp = TmpDir::new();
        let c = core(&tmp, limit_ms);
        let lives = Duration::from_millis(limit_ms) + Duration::from_secs(12);
        let secs = lives.as_secs();
        let command = if cfg!(windows) {
            format!("echo p& ping -n {} 127.0.0.1 >nul", secs + 1)
        } else {
            format!("echo p; sleep {secs}")
        };
        let notice = exec_stop_notice(ExecStop::TimedOut, limit_ms);
        let mut want = done(&format!("p{NL}"), &notice, 1);
        want["timedOut"] = json!(true);
        let at = Instant::now();
        let r = exec(&c, &command);
        let took = at.elapsed();
        if r == want && took < Duration::from_secs(secs) {
            return;
        }
        seen.push((limit_ms, took, r));
    }
    panic!("{seen:?}");
}

/// 셸은 끝났는데 뒤에 띄운 것이 출력을 쥐고 있으면, 시간이 다 됐을 때 셸의 종료 코드로 답한다.
///
/// 장비가 멈칫하면 셸이 끝나기 전에 시간이 다 된다. 그것은 보려던 것이 아니므로 제한을 늘려 다시 돌린다. 뒤에 남은 것은 늘 제한보다
/// 오래 살아서, 답이 그것을 기다리면 몇 번을 돌려도 걸린 시간이 그 수명을 넘는다.
#[test]
fn a_background_child_does_not_hold_the_answer() {
    let want = done(&format!("fg{NL}"), "", 3);
    let mut seen = Vec::new();
    for limit_ms in [SHORT_MS, 10_000, 30_000] {
        let tmp = TmpDir::new();
        let c = core(&tmp, limit_ms);
        let lives = Duration::from_millis(limit_ms) + Duration::from_secs(12);
        let secs = lives.as_secs();
        let command = if cfg!(windows) {
            let pings = secs + 1;
            format!("start \"\" /b ping -n {pings} 127.0.0.1 >nul & echo fg& exit 3")
        } else {
            format!("sleep {secs} & echo fg; exit 3")
        };
        let at = Instant::now();
        let r = exec(&c, &command);
        let took = at.elapsed();
        if r == want && took < Duration::from_secs(secs) {
            return;
        }
        seen.push((limit_ms, took, r));
    }
    panic!("{seen:?}");
}

/// UTF-8 이 아닌 글도 읽을 수 있는 꼴로 온다 — 어느 글자인지는 이 PC 의 코드 페이지에 달렸다.
#[cfg(windows)]
#[test]
fn text_that_is_not_utf8_is_not_lost() {
    use std::os::windows::process::CommandExt;

    let tmp = TmpDir::new();
    let c = core(&tmp, EXEC_TIMEOUT_MS);
    // 949 의 "가"와 "나". `type` 은 파일의 바이트를 그대로 낸다.
    for (name, bytes) in [("a.txt", b"ok \xB0\xA1\r\n"), ("b.txt", b"ok \xB3\xAA\r\n")] {
        std::fs::write(std::path::Path::new(c.folder_root()).join(name), bytes).unwrap();
    }
    let r = exec(&c, "type a.txt 1>&2 & type b.txt & exit /b 3");
    assert_eq!(r["exitCode"], json!(3));
    // 새 콘솔(CREATE_NO_WINDOW)의 페이지가 이 PC 의 기본값이다.
    let chcp = std::process::Command::new("chcp.com")
        .creation_flags(0x0800_0000)
        .output()
        .unwrap();
    let digits = chcp.stdout.iter().filter(|b| b.is_ascii_digit());
    let page: String = digits.map(|b| char::from(*b)).collect();
    let want = match page.as_str() {
        "949" => ["ok 가", "ok 나"],
        "437" | "850" => ["ok ░í", "ok │¬"],
        _ => return,
    };
    let said = ["stderr", "stdout"].map(|s| r[s].as_str().unwrap().trim_end());
    assert_eq!(said, want, "{page}");
}
