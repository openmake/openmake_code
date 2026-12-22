#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use super::{Hooks, LOCK, acquire, acquire_with, is_alive, reclaim_name};

const OLD: &str = "11111111-1111-4111-8111-111111111111";
const NEW: &str = "22222222-2222-4222-8222-222222222222";

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Tmp {
    fn new(tag: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("omk-cli-owner-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }
    fn lock(&self) -> PathBuf {
        self.0.join(LOCK)
    }
    fn put(&self, pid: u32, token: &str) {
        fs::write(
            self.lock(),
            format!("{{\"pid\":{pid},\"token\":\"{token}\"}}"),
        )
        .unwrap();
    }
    fn text(&self) -> String {
        fs::read_to_string(self.lock()).unwrap()
    }
    fn files(&self) -> usize {
        fs::read_dir(&self.0).unwrap().count()
    }
}

/// 이미 끝난 프로세스의 pid.
fn dead_pid() -> u32 {
    let mut c = Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = c.id();
    c.wait().unwrap();
    pid
}

#[test]
fn liveness_of_self_and_a_finished_process() {
    assert!(is_alive(std::process::id()));
    assert!(!is_alive(dead_pid()));
}

#[test]
fn free_lock_is_taken_and_released_once() {
    let t = Tmp::new("free");
    let o = acquire(&t.0).unwrap();
    assert_eq!(
        t.text(),
        format!(
            "{{\"pid\":{},\"token\":\"{}\"}}",
            std::process::id(),
            o.token
        )
    );
    assert_eq!(t.files(), 1);
    drop(o);
    assert_eq!(t.files(), 0);
    // 남의 token 이면 지우지 않는다.
    let o = acquire(&t.0).unwrap();
    t.put(1, OLD);
    drop(o);
    assert!(t.text().contains(OLD));
}

#[test]
fn live_owner_keeps_it() {
    let t = Tmp::new("live");
    // 시험이 도는 동안 살아 있는 다른 프로세스 — 표준 입력을 기다린다.
    let mut c = Command::new(if cfg!(windows) { "findstr" } else { "cat" })
        .args(if cfg!(windows) { &["x"][..] } else { &[] })
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    t.put(c.id(), OLD);
    let e = acquire(&t.0).unwrap_err();
    let want = format!(
        "이 연결에서는 브라우저를 끕니다 — 브라우저는 다른 openmake-code(pid {})가 쓰고 있습니다 ({})",
        c.id(),
        t.lock().display()
    );
    c.kill().unwrap();
    c.wait().unwrap();
    assert_eq!(e, want);
    assert_eq!(t.files(), 1);
}

#[test]
fn dead_owner_and_own_reused_pid_are_reclaimed() {
    let t = Tmp::new("dead");
    for pid in [dead_pid(), std::process::id()] {
        t.put(pid, OLD);
        let o = acquire(&t.0).unwrap();
        assert_ne!(o.token, OLD);
        assert!(t.text().contains(&o.token));
        assert_eq!(t.files(), 1, "임시·권리 파일이 남지 않는다");
    }
}

#[test]
fn broken_lock_counts_as_taken() {
    let t = Tmp::new("broken");
    for bad in [
        "",
        "{",
        "{\"pid\":1}",
        "{\"pid\":0,\"token\":\"11111111-1111-4111-8111-111111111111\"}",
        "{\"pid\":1,\"token\":\"../../x\"}",
    ] {
        fs::write(t.lock(), bad).unwrap();
        let e = acquire(&t.0).unwrap_err();
        assert!(e.contains("잠금 파일을 읽지 못했습니다"), "{bad}: {e}");
        assert_eq!(t.text(), bad);
    }
}

/// 죽은 잠금을 읽은 뒤 다른 프로세스가 먼저 회수했다 — 물러난다.
#[test]
fn late_reclaimer_backs_off() {
    let t = Tmp::new("late");
    let pid = dead_pid();
    t.put(pid, OLD);
    let other = || t.put(pid, NEW);
    let hooks = Hooks {
        after_reclaim: Some(&other),
        ..Hooks::default()
    };
    let e = acquire_with(&t.0, &hooks).unwrap_err();
    assert!(e.contains("먼저 브라우저를 맡았습니다"), "{e}");
    assert!(t.text().contains(NEW));
    assert_eq!(t.files(), 1);
}

/// 권리 파일이 남아 있으면(회수하던 프로세스가 죽었다) 두 경로를 보이고 물러난다.
#[test]
fn stale_reclaim_file_blocks_and_is_shown() {
    let t = Tmp::new("stale");
    t.put(dead_pid(), OLD);
    let right = t.0.join(reclaim_name(OLD));
    let other = || fs::write(&right, "").unwrap();
    let hooks = Hooks {
        after_read: Some(&other),
        ..Hooks::default()
    };
    let e = acquire_with(&t.0, &hooks).unwrap_err();
    let files = format!("({}, {})", t.lock().display(), right.display());
    assert!(e.ends_with(&files), "{e}");
    assert!(right.exists() && t.text().contains(OLD));
}

/// 올리기에 진 직후 주인이 놓았으면 한 번 더 올려 잡고, 되풀이되면 물러난다.
#[test]
fn released_between_link_and_read() {
    let t = Tmp::new("gone");
    t.put(1, OLD);
    let gone = || {
        let _ = fs::remove_file(t.lock());
    };
    let hooks = Hooks {
        before_read: Some(&gone),
        ..Hooks::default()
    };
    let o = acquire_with(&t.0, &hooks).unwrap();
    assert!(t.text().contains(&o.token));
}

const RACE_DIR: &str = "OMK_CLI_TEST_OWNER_DIR";

/// 경쟁 시험의 자식 — 잠금을 한 번 잡아 보고 결과를 찍은 뒤 표준 입력이 닫힐 때까지 살아 있는다. 혼자 돌면 아무것도 하지 않는다.
#[test]
fn race_child() {
    let Ok(dir) = std::env::var(RACE_DIR) else {
        return;
    };
    let got = acquire(dir.as_ref());
    println!("\nrace:{}", if got.is_ok() { "own" } else { "off" });
    let _ = std::io::stdin().read_line(&mut String::new());
}

#[test]
fn many_processes_at_once_give_one_owner() {
    for dead in [false, true] {
        let t = Tmp::new(if dead { "race-dead" } else { "race-free" });
        if dead {
            t.put(dead_pid(), OLD);
        }
        let mut kids: Vec<_> = (0..6)
            .map(|_| {
                Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "browser_owner::tests::race_child", "--nocapture"])
                    .env(RACE_DIR, &t.0)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        // 모두 답할 때까지 아무도 끝나지 않는다 — 주인이 살아 있는 동안의 경쟁이다.
        let said: Vec<String> = kids
            .iter_mut()
            .map(|k| {
                BufReader::new(k.stdout.take().unwrap())
                    .lines()
                    .map_while(Result::ok)
                    .find(|l| l.starts_with("race:"))
                    .unwrap_or_default()
            })
            .collect();
        for mut k in kids {
            drop(k.stdin.take());
            k.wait().unwrap();
        }
        assert_eq!(
            said.iter().filter(|s| *s == "race:own").count(),
            1,
            "{said:?}"
        );
        assert_eq!(
            said.iter().filter(|s| *s == "race:off").count(),
            5,
            "{said:?}"
        );
        assert_eq!(t.files(), 0, "주인이 끝나면 아무것도 남지 않는다");
    }
}
