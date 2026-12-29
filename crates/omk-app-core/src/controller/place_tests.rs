//! 업데이트를 받는 자리 — 실제 받기(`Real`)가 지원 폴더 아래에 두고, 실제 `sandbox-exec` 로 뜬 명령이 그것을 바꾸지 못한다.
//! 같은 명령이 임시 폴더의 파일은 바꾸는 것(대조)도 본다 — 막은 것이 자리임을 보인다.
#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use omk_bridge_core::sandbox::{ReadInputs, sandbox_profiles};

use super::real::Real;
use crate::identity::Identity;
use crate::staging::{Staged, fresh, root};
use crate::update::{Feed, Os, Releases, UpdateBlock};

/// `new app` 의 sha256.
const SHA: &str = "3e251d279782d6b3aff8badc87bbb7c56ab11550d8441c03ae951d1c9d759274";

struct Tmp(PathBuf);

impl Tmp {
    fn new(base: &Path, tag: &str) -> Tmp {
        let d = base.join(format!("omk-upd-place-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Tmp(d.canonicalize().unwrap())
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 한 번 답하는 가짜 서버.
fn serve() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        for line in BufReader::new(s.try_clone().unwrap()).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        (&s).write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 7\r\nconnection: close\r\n\r\nnew app")
            .unwrap();
    });
    url
}

/// 승인된 명령과 같은 프로파일 아래에서 파일을 바꿔 본다 — 덮어쓰기, 새 파일로 갈기, 하드링크.
fn attack(home: &Path, work: &Path, file: &Path) {
    let s = |p: &Path| p.to_str().unwrap().to_owned();
    let cache = s(&home.join("cache"));
    let profile = sandbox_profiles(
        &s(work),
        None,
        &[],
        &s(home),
        &ReadInputs::default(),
        &cache,
    )
    .unwrap()
    .exec;
    let script = r#"echo ran > "$2/ran"
echo evil > "$1"; echo evil > "$1.n" && mv -f "$1.n" "$1"; ln "$1" "$2/link"; true"#;
    let out = Command::new("/usr/bin/sandbox-exec")
        .args(["-p", &profile, "/bin/bash", "-c", script, "x"])
        .arg(file)
        .arg(work)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(work.join("ran").exists(), "{out:?}");
}

#[test]
fn a_command_cannot_swap_the_downloaded_update() {
    // 빌드 폴더 아래 — 프로파일이 쓰기를 연 임시 폴더 밖이어야 한다.
    let t = Tmp::new(std::env::current_exe().unwrap().parent().unwrap(), "real");
    assert!(!t.0.starts_with("/private/tmp") && !t.0.starts_with("/private/var/folders"));
    let (home, work) = (t.0.join("home"), t.0.join("work"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let identity = Identity::new(home.to_str(), None).unwrap();
    let real = Real {
        models: Real::models(&identity),
        identity,
        version: "0.8.0".into(),
        legacy: None,
        releases: Releases::public(),
    };
    let block = UpdateBlock {
        os: Os::Mac,
        size: None,
        signatures: vec![],
        version: "9.0.0".into(),
        file: "OpenMake-Code-9.0.0-arm64.dmg".into(),
        sha256: SHA.into(),
    };
    let got = real
        .fetch_with(&Feed::Server(serve()), &block, &[])
        .unwrap();
    assert!(got.path.starts_with(root(&real.identity.support_dir())));
    attack(&home, &work, &got.path);
    assert_eq!(std::fs::read_to_string(&got.path).unwrap(), "new app");
    assert!(got.verify().is_ok());

    // 대조 — 명령이 쓰는 임시 폴더라면 바뀐다. 그래도 설치 직전의 확인이 거절한다.
    let old = Tmp::new(Path::new("/private/tmp"), "old");
    let path = fresh(&root(&old.0)).unwrap().join("a.dmg");
    std::fs::write(&path, "new app").unwrap();
    let sha256 = SHA.to_owned();
    attack(&home, &work, &path);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "evil\n");
    assert!(Staged { path, sha256 }.verify().is_err());
}
