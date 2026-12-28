//! 업데이트 때 API key 넘겨받기 — 읽는 쪽. ad-hoc 서명은 빌드마다 신원이 달라 새 판이 옛 키체인 항목을 창 없이 읽지 못한다. 옛 판의 교체
//! 스크립트가 키를 이름 있는 파이프로 내주면 새 판이 첫 기동에 받아 자기 신원으로 다시 저장한다. 0.7.2 의 스크립트도 같은 자리에 쓴다.
//! 키는 디스크·인자·환경·로그 어디에도 남지 않는다.
//!
//! 모델 연결의 키도 같은 파이프로 온다. 넘길 연결이 없으면 글은 서버 키 하나뿐이다(0.7.2 부터의 꼴). 있으면 빈 줄로 시작하고 한 줄에 하나씩
//! `server <키>`, `model <이름> <보낼 곳> <지문이나 -> <키>` 다.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::keys::{ModelKey, Secret};

/// 읽기 대기 합계 — 쓰는 쪽은 이미 기다리고 있어 보통 바로 끝난다. 파이프가 없으면 0.
const WAIT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(20);
/// 서버 키의 상한 — 넘으면 버린다.
const MAX_KEY: usize = 512;
/// 넘기는 글 모두의 상한. 스크립트가 받기 전에도 앱이 쓰다 멈추지 않는 크기다.
const MAX: usize = 8 * 1024;

/// 넘길 글 — 찍을 수 없게 `Debug` 를 두지 않는다.
pub struct Parcel(String);

impl Parcel {
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

/// 넘겨받은 것.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Handed {
    pub server: Option<Secret>,
    pub models: Vec<ModelKey>,
}

/// 넘길 글을 만든다. 다 들어가지 않으면 뒤의 연결을 뺀다 — 새 판이 그 키를 한 번 묻는다.
pub fn pack(server: Option<&Secret>, models: &[ModelKey]) -> Parcel {
    let mut all = String::from("\n");
    if let Some(k) = server {
        all.push_str(&format!("server {}\n", k.expose()));
    }
    let mut any = false;
    for m in models {
        let mark = m.mark.as_deref().unwrap_or("-");
        let line = format!("model {} {} {mark} {}\n", m.name, m.origin, m.key.expose());
        if clean(m.key.expose()) && all.len() + line.len() <= MAX {
            all.push_str(&line);
            any = true;
        }
    }
    match any {
        true => Parcel(all),
        false => Parcel(server.map_or_else(String::new, |k| k.expose().to_owned())),
    }
}

fn clean(key: &str) -> bool {
    !key.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// 쓰는 쪽이 도중에 죽으면 끝이 잘린다 — 줄바꿈으로 끝난 줄만 쓴다.
fn unpack(all: &str) -> Handed {
    let mut got = Handed::default();
    let Some(lines) = all.strip_prefix('\n') else {
        got.server = server_key(all);
        return got;
    };
    for line in lines
        .split_inclusive('\n')
        .filter_map(|l| l.strip_suffix('\n'))
    {
        match line.split(' ').collect::<Vec<_>>().as_slice() {
            ["server", key] => got.server = server_key(key),
            ["model", name, origin, mark, key] if clean(key) => {
                got.models.extend(Secret::new(key).map(|key| ModelKey {
                    name: (*name).to_owned(),
                    origin: (*origin).to_owned(),
                    key,
                    mark: (*mark != "-").then(|| (*mark).to_owned()),
                }));
            }
            _ => {}
        }
    }
    got
}

fn server_key(s: &str) -> Option<Secret> {
    let fits = s.len() <= MAX_KEY && clean(s);
    fits.then(|| Secret::new(s)).flatten()
}

pub fn path(support: &Path) -> PathBuf {
    support.join("key-handoff")
}

/// 받은 키. 파이프가 없거나, 내 것이 아니거나, 권한이 0600 이 아니면 읽지 않는다. 어느 쪽이든 그 자리는 지운다.
pub fn consume(path: &Path) -> Option<Handed> {
    let seen = std::fs::symlink_metadata(path).ok()?;
    let got = read(path, &seen);
    let _ = std::fs::remove_file(path);
    got
}

fn read(path: &Path, seen: &std::fs::Metadata) -> Option<Handed> {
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
                if bytes.len() > MAX {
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
    Some(unpack(&String::from_utf8(bytes).ok()?))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::path::PathBuf;
    use std::process::Command;

    use super::{Handed, MAX, Parcel, consume, pack, path, unpack};
    use crate::keys::{ModelKey, Secret};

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

    fn server_only(key: &str) -> Handed {
        Handed {
            server: Secret::new(key),
            models: Vec::new(),
        }
    }

    fn model(name: &str, key: &str) -> ModelKey {
        ModelKey {
            name: name.to_owned(),
            origin: "https://api.example.com".to_owned(),
            key: Secret::new(key).unwrap(),
            mark: (name == "b").then(|| "0f".repeat(48)),
        }
    }

    #[test]
    fn the_key_is_taken_once_and_the_pipe_removed() {
        let p = fifo("ok", "600");
        let mut w = send(&p, "omk_live_abc");
        assert_eq!(consume(&p), Some(server_only("omk_live_abc")));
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
            assert!(
                consume(&p).unwrap_or_default() == Handed::default(),
                "{tag}"
            );
            assert!(!p.exists(), "{tag}");
            let _ = w.kill();
            let _ = w.wait();
            // 권한이 다른 자리에 뒤늦게 쓴 글은 보통 파일이 된다 — 그것도 읽지 않는다.
            if p.exists() {
                assert_eq!(consume(&p), None);
            }
        }
        // 모두 합친 상한을 넘으면 앞의 것도 쓰지 않는다.
        let p = fifo("all", "600");
        let mut w = send(&p, &format!("\nserver a\nmodel a b {}\n", "k".repeat(MAX)));
        assert_eq!(consume(&p), None);
        let _ = w.kill();
        let _ = w.wait();
        let p = fifo("file", "600");
        std::fs::remove_file(&p).unwrap();
        std::fs::write(&p, "omk_live_abc").unwrap();
        assert_eq!(consume(&p), None);
        assert!(!p.exists());
    }

    /// 연결의 키도 보낼 곳과 함께 온다. 넘길 연결이 없으면 전의 꼴 그대로다.
    #[test]
    fn model_keys_come_with_where_they_go() {
        let server = Secret::new("omk_live_abc");
        let models = vec![model("a", "sk-1"), model("b", "sk-2")];
        let p = fifo("models", "600");
        let mut w = send(&p, pack(server.as_ref(), &models).expose());
        let all = Handed {
            server: server.clone(),
            models: models.clone(),
        };
        assert_eq!(consume(&p), Some(all));
        assert!(w.wait().unwrap().success());

        assert_eq!(pack(server.as_ref(), &[]).expose(), "omk_live_abc");
        assert_eq!(pack(None, &[]).expose(), "");
        let got = unpack(pack(None, &models).expose());
        assert_eq!((got.server, got.models), (None, models));
        // 한 줄에 넣을 수 없는 키와 다 들어가지 않는 것은 뺀다.
        let odd = [
            model("a", "x y"),
            model("b", "x\nserver z"),
            model("c", "ok"),
        ];
        assert_eq!(unpack(pack(None, &odd).expose()).models, [odd[2].clone()]);
        let big = [model("a", &"k".repeat(MAX)), model("c", "ok")];
        let Parcel(all) = pack(server.as_ref(), &big);
        assert!(all.len() <= MAX);
        assert_eq!(unpack(&all).models, [big[1].clone()]);
    }

    /// 어디서 잘려도 반쪽 키를 쓰지 않는다.
    #[test]
    fn a_cut_parcel_never_gives_half_a_key() {
        let server = Secret::new("omk_live_abc");
        let models = [model("a", "sk-1234"), model("b", "sk-5678")];
        let Parcel(all) = pack(server.as_ref(), &models);
        for n in 0..all.len() {
            let got = unpack(&all[..n]);
            assert!(got.server.is_none() || got.server == server, "{n}");
            assert!(models.starts_with(&got.models), "{n}");
        }
    }

    #[test]
    fn a_silent_writer_does_not_hold_the_start() {
        let p = fifo("silent", "600");
        let t = std::time::Instant::now();
        assert_eq!(consume(&p), None);
        assert!(t.elapsed() < std::time::Duration::from_secs(6));
    }
}
