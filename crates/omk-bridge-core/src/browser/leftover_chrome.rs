//! 예전 판이 남긴 Chrome 정리(TS `leftover-chrome.ts`) — 파이프로 바꾸기 전 판(디버깅 포트)의 Chrome 은 호스트가 갑자기 죽어도 창이 남아 전용
//! 프로필을 쥐고 있다. 그러면 새로 띄운 Chrome 은 그쪽에 창만 열어 주고 곧바로 끝나, 사용자가 그 창을 찾아 닫을 때까지 브라우저를 시작할 수 없었다.
//! 열린 디버깅 포트도 함께 남는다.
//!
//! 끝내는 것은 셋을 모두 확인한 프로세스 하나뿐이다: ① 프로필의 `SingletonLock`(Chrome 이 두는 `<호스트>-<pid>` 심링크)이 가리키고 ② 명령줄에
//! 이 프로필과 디버깅 포트가 함께 있으며(사용자가 연 Chrome 이나 지금 판이 띄운 것이 아니다) ③ 띄운 호스트가 이미 없다(고아). 호스트가 살아 있으면
//! 두 판이 함께 떠 있는 것이라 건드리지 않는다. Windows 의 Chrome 은 이 심링크를 두지 않아 찾지 못한다 — 종전처럼 창을 닫아 달라는 오류로 끝난다.

use std::collections::BTreeMap;
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process};
use tokio::time::{Instant, sleep};

use super::constants::{BROWSER_EXIT_WAIT_MS, BROWSER_POLL_MS};
use crate::node_path::{basename, join};
use crate::proc::{self, ProcEnd, ProcSpec, Stderr, Stdin};

const PS_TIMEOUT_MS: u64 = 3000;
/// 부모가 죽은 프로세스를 넘겨받는 것 — pid 1(macOS·Linux), 사용자 세션의 systemd(Linux).
const REAPER_NAMES: [&str; 2] = ["systemd", "init"];
/// ps 가 한글 등이 든 경로를 글자 그대로 적게 하는 로캘.
const UTF8: &str = if cfg!(target_vendor = "apple") {
    "en_US.UTF-8"
} else {
    "C.UTF-8"
};

/// 프로세스 하나의 ps 칸 하나 — 없거나 ps 가 실패하면 빈 글자.
async fn ps(pid: i32, column: &str) -> String {
    let env = [("PATH", "/bin:/usr/bin"), ("LC_ALL", UTF8)];
    let out = proc::run(ProcSpec {
        file: "ps".to_owned(),
        args: ["-ww", "-o", &format!("{column}="), "-p", &pid.to_string()]
            .map(str::to_owned)
            .to_vec(),
        cwd: None,
        env: BTreeMap::from(env.map(|(k, v)| (k.to_owned(), v.to_owned()))),
        timeout_ms: PS_TIMEOUT_MS,
        max_buffer: 1 << 20,
        stdin: Stdin::Null,
        stderr: Stderr::Null,
        verbatim: false,
    })
    .await;
    if matches!(out.end, ProcEnd::Exited(0)) {
        out.stdout.trim().to_owned()
    } else {
        String::new()
    }
}

/// `SingletonLock` 이 가리키는 이 PC 의 pid.
fn locked_pid(profile_dir: &str) -> Option<i32> {
    let target = std::fs::read_link(join(&[profile_dir, "SingletonLock"])).ok()?;
    let (host, pid) = target.to_str()?.rsplit_once('-')?;
    let here = rustix::system::uname();
    let pid = pid.parse().ok().filter(|p| *p > 1)?;
    (!host.is_empty() && here.nodename().to_str() == Ok(host)).then_some(pid)
}

async fn is_leftover(pid: i32, profile_dir: &str) -> bool {
    let command = format!("{} ", ps(pid, "command").await);
    if !command.contains(&format!(" --user-data-dir={profile_dir} "))
        || !command.contains(" --remote-debugging-port=")
    {
        return false;
    }
    match ps(pid, "ppid").await.parse::<i32>() {
        Ok(1) => true,
        Ok(parent) if parent > 1 => {
            REAPER_NAMES.contains(&basename(&ps(parent, "comm").await).as_str())
        }
        _ => false,
    }
}

/// 전용 프로필을 쥔 예전 판의 고아 Chrome 이 있으면 끝내고 끝날 때까지 기다린다. 끝냈으면 참.
pub(crate) async fn end(profile_dir: &str) -> bool {
    let Some(pid) = locked_pid(profile_dir) else {
        return false;
    };
    let Some(target) = Pid::from_raw(pid) else {
        return false;
    };
    if !is_leftover(pid, profile_dir).await {
        return false;
    }
    for signal in [Signal::TERM, Signal::KILL] {
        if kill_process(target, signal).is_err() {
            return true;
        }
        let end = Instant::now() + Duration::from_millis(BROWSER_EXIT_WAIT_MS);
        while Instant::now() < end {
            sleep(Duration::from_millis(BROWSER_POLL_MS)).await;
            // 끝났다 — 그 번호가 다른 프로세스에 다시 쓰여도 멈춘다.
            if !is_leftover(pid, profile_dir).await {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::os::unix::fs::symlink;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);
    const PORT: &str = "--remote-debugging-port=0";
    /// Chrome 대신 도는 것 — 인자를 명령줄에 둔 채 기다린다.
    const WAIT: [&str; 4] = ["/bin/sh", "-c", "while :; do sleep 1; done", "sh"];

    /// 이 시험들의 자식은 스스로 끝나지 않는다 — 나란히 도는 시험의 파이프를 물려받으면 그 시험이 끝나지 않는다.
    fn spawned(cmd: &mut Command) -> Child {
        let _held = crate::proc::spawn_lock();
        cmd.spawn().unwrap()
    }

    /// 이름에 빈칸과 한글이 있는 프로필.
    struct Lab {
        profile: String,
        pid: Option<i32>,
    }
    impl Lab {
        fn new() -> Lab {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let raw =
                std::env::temp_dir().join(format!("omk-left 남은-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&raw).unwrap();
            let profile = crate::realpath::native(raw).unwrap();
            Lab { profile, pid: None }
        }
        /// 띄운 셸이 먼저 끝나 고아가 된 프로세스.
        fn orphan(&mut self, args: &[String]) -> i32 {
            let out = spawned(
                Command::new("/bin/sh")
                    .args(["-c", r#""$@" >/dev/null 2>&1 & echo $!"#, "sh"])
                    .args(WAIT)
                    .args(args)
                    .stdout(Stdio::piped()),
            );
            let out = out.wait_with_output().unwrap();
            let pid = String::from_utf8(out.stdout).unwrap();
            let pid = pid.trim().parse().unwrap();
            self.pid = Some(pid);
            pid
        }
        fn lock(&self, pid: i32, host: Option<&str>) {
            let here = rustix::system::uname();
            let host = host.unwrap_or(here.nodename().to_str().unwrap());
            let at = format!("{}/SingletonLock", self.profile);
            symlink(format!("{host}-{pid}"), at).unwrap();
        }
        fn args(&self) -> Vec<String> {
            vec![
                PORT.to_owned(),
                format!("--user-data-dir={}", self.profile),
                "about:blank".to_owned(),
            ]
        }
    }
    impl Drop for Lab {
        fn drop(&mut self) {
            if let Some(pid) = self.pid {
                kill(pid);
            }
            let _ = std::fs::remove_dir_all(&self.profile);
        }
    }
    fn end(profile: &str) -> bool {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(super::end(profile))
    }
    fn kill(pid: i32) {
        let pid = rustix::process::Pid::from_raw(pid).unwrap();
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
    fn alive(pid: i32) -> bool {
        let pid = rustix::process::Pid::from_raw(pid).unwrap();
        rustix::process::test_kill_process(pid).is_ok()
    }

    #[test]
    fn an_orphan_holding_the_profile_with_a_port_is_ended() {
        let mut lab = Lab::new();
        let pid = lab.orphan(&lab.args());
        lab.lock(pid, None);
        assert!(end(&lab.profile));
        assert!(!alive(pid));
    }

    #[test]
    fn other_processes_are_left_alone() {
        type Case = (&'static str, fn(&str) -> Vec<String>, Option<&'static str>);
        let cases: [Case; 3] = [
            (
                "다른 프로필의 Chrome(잠금의 번호가 다시 쓰였다)",
                |d| vec![PORT.to_owned(), format!("--user-data-dir={d}-2")],
                None,
            ),
            (
                "사용자가 이 프로필로 직접 연 Chrome(포트 없음)",
                |d| vec![format!("--user-data-dir={d}")],
                None,
            ),
            (
                "다른 PC 의 잠금",
                |d| vec![PORT.to_owned(), format!("--user-data-dir={d}")],
                Some("other-host"),
            ),
        ];
        for (name, args, host) in cases {
            let mut lab = Lab::new();
            let pid = lab.orphan(&args(&lab.profile));
            lab.lock(pid, host);
            assert_eq!((end(&lab.profile), alive(pid)), (false, true), "{name}");
        }
    }

    #[test]
    fn a_chrome_whose_host_is_alive_is_left_alone() {
        let lab = Lab::new();
        let mut child = spawned(
            Command::new(WAIT[0])
                .args(&WAIT[1..])
                .args(lab.args())
                .stdout(Stdio::null()),
        );
        lab.lock(i32::try_from(child.id()).unwrap(), None);
        let ended = end(&lab.profile);
        let running = child.try_wait().unwrap().is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!((ended, running), (false, true));
    }

    #[test]
    fn no_lock_or_a_finished_process_does_nothing() {
        let lab = Lab::new();
        assert!(!end(&lab.profile));
        let mut done = spawned(&mut Command::new("/usr/bin/true"));
        done.wait().unwrap();
        lab.lock(i32::try_from(done.id()).unwrap(), None);
        assert!(!end(&lab.profile));
    }
}
