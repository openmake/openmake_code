//! 업데이트 때 API key 넘겨받기 — 읽는 쪽. ad-hoc 서명은 빌드마다 신원이 달라 새 판이 옛 키체인 항목을 창 없이 읽지 못한다. 옛 판의 교체
//! 스크립트가 키를 이름 있는 파이프로 내주면 새 판이 첫 기동에 받아 자기 신원으로 다시 저장한다. 0.7.2 의 스크립트도 같은 자리에 쓴다.
//! 키는 디스크·인자·환경·로그 어디에도 남지 않는다.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::keys::Secret;

/// 읽기 대기 합계 — 쓰는 쪽은 이미 기다리고 있어 보통 바로 끝난다. 파이프가 없으면 0.
const WAIT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(20);
/// 키 상한 — 넘으면 버린다.
const MAX_KEY: usize = 512;

pub fn path(support: &Path) -> PathBuf {
    support.join("key-handoff")
}

/// 받은 키. 파이프가 없거나, 내 것이 아니거나, 권한이 0600 이 아니면 읽지 않는다. 어느 쪽이든 그 자리는 지운다.
pub fn consume(path: &Path) -> Option<Secret> {
    let seen = std::fs::symlink_metadata(path).ok()?;
    let got = read(path, &seen);
    let _ = std::fs::remove_file(path);
    got
}

fn read(path: &Path, seen: &std::fs::Metadata) -> Option<Secret> {
    let mine = seen.uid() == rustix::process::getuid().as_raw();
    if !(seen.file_type().is_fifo() && mine && seen.mode() & 0o777 == 0o600) {
        return None;
    }
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    // 보는 것과 여는 것 사이에 바뀌었으면 읽지 않는다.
    let now = f.metadata().ok()?;
    if (now.dev(), now.ino()) != (seen.dev(), seen.ino()) {
        return None;
    }
    let deadline = Instant::now() + WAIT;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        match f.read(&mut buf) {
            // 받은 것이 있으면 쓰는 쪽이 닫은 것이고, 없으면 아직 열지 않은 것이다.
            Ok(0) if !bytes.is_empty() => break,
            Ok(0) => {}
            Ok(n) => {
                bytes.extend_from_slice(&buf[..n]);
                if bytes.len() > MAX_KEY {
                    return None;
                }
                continue;
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
            Err(_) => return None,
        }
        // 시간 안에 다 받지 못했으면 받은 것도 쓰지 않는다.
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(POLL);
    }
    let key = String::from_utf8(bytes).ok()?;
    let clean = !key.chars().any(|c| c.is_whitespace() || c.is_control());
    clean.then(|| Secret::new(&key)).flatten()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::path::PathBuf;
    use std::process::Command;

    use super::{consume, path};

    fn fifo(tag: &str, mode: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("omk-app-fifo-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = path(&d);
        let _ = std::fs::remove_file(&p);
        let made = Command::new("/usr/bin/mkfifo")
            .args(["-m", mode])
            .arg(&p)
            .status();
        assert!(made.unwrap().success());
        p
    }

    /// 교체 스크립트처럼 셸이 쓴다.
    fn send(p: &std::path::Path, text: &str) -> std::process::Child {
        Command::new("/bin/sh")
            .args(["-c", "sleep 0.1; printf '%s' \"$1\" > \"$0\""])
            .arg(p)
            .arg(text)
            .spawn()
            .unwrap()
    }

    #[test]
    fn the_key_is_taken_once_and_the_pipe_removed() {
        let p = fifo("ok", "600");
        let mut w = send(&p, "omk_live_abc");
        assert_eq!(consume(&p).unwrap().expose(), "omk_live_abc");
        assert!(w.wait().unwrap().success());
        assert!(!p.exists());
        assert_eq!(consume(&p), None);
    }

    #[test]
    fn anything_else_is_refused_and_removed() {
        for (tag, mode, text) in [
            ("mode", "644", "omk_live_abc"),
            ("space", "600", "omk live"),
            ("line", "600", "omk\nlive"),
            ("long", "600", &"a".repeat(513)),
        ] {
            let p = fifo(tag, mode);
            let mut w = send(&p, text);
            assert_eq!(consume(&p), None, "{tag}");
            assert!(!p.exists(), "{tag}");
            let _ = w.kill();
            let _ = w.wait();
            // 권한이 다른 자리에 뒤늦게 쓴 글은 보통 파일이 된다 — 그것도 읽지 않는다.
            if p.exists() {
                assert_eq!(consume(&p), None);
            }
        }
        let p = fifo("file", "600");
        std::fs::remove_file(&p).unwrap();
        std::fs::write(&p, "omk_live_abc").unwrap();
        assert_eq!(consume(&p), None);
        assert!(!p.exists());
    }

    #[test]
    fn a_silent_writer_does_not_hold_the_start() {
        let p = fifo("silent", "600");
        let t = std::time::Instant::now();
        assert_eq!(consume(&p), None);
        assert!(t.elapsed() < std::time::Duration::from_secs(6));
    }
}
