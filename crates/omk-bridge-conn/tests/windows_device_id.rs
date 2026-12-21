//! Windows 전용 — deviceId 의 루트는 Electron 앱과 같은 글자여야 한다(지시서 4-A). 앱은 Node 26.15 `fs.realpathSync`(JS 판)를
//! 쓴다: 링크(junction 포함)만 풀고, 링크가 아닌 구간은 받은 글자 그대로 둔다 — 8.3 짧은 이름·대소문자를 긴 이름·디스크 글자로
//! 바꾸지 않는다(커널 realpath 와 다르다).
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::windows::process::CommandExt;

use omk_bridge_conn::device_id::node_realpath_sync;
use omk_bridge_core::realpath;

struct Tmp(String);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        let raw = std::env::temp_dir().join(format!("omk-win-dev-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&raw).unwrap();
        Tmp(realpath::native(&raw).unwrap())
    }

    fn join(&self, rel: &str) -> String {
        format!("{}\\{rel}", self.0)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn cmd(line: &str) -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_owned());
    let out = std::process::Command::new(format!("{root}\\System32\\cmd.exe"))
        .raw_arg("/d")
        .raw_arg("/c")
        .raw_arg(line)
        .output()
        .unwrap();
    assert!(out.status.success(), "cmd 실패: {line}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn junction_is_resolved_like_node() {
    let t = Tmp::new("j");
    std::fs::create_dir_all(t.join("target\\sub")).unwrap();
    cmd(&format!(
        "mklink /J \"{}\" \"{}\"",
        t.join("link"),
        t.join("target")
    ));
    assert_eq!(
        node_realpath_sync(&t.join("link")).unwrap(),
        t.join("target")
    );
    assert_eq!(
        node_realpath_sync(&t.join("link\\sub")).unwrap(),
        t.join("target\\sub")
    );
    // `/` 구분자·끝 구분자·`.`·`..` 는 path.win32.resolve 로 정리된다
    assert_eq!(
        node_realpath_sync(&format!("{}/link/sub/", t.0)).unwrap(),
        t.join("target\\sub")
    );
    assert_eq!(
        node_realpath_sync(&t.join("link\\sub\\..\\.")).unwrap(),
        t.join("target")
    );
}

#[test]
fn plain_components_keep_their_letters() {
    let t = Tmp::new("c");
    std::fs::create_dir_all(t.join("Proj")).unwrap();
    // 대소문자는 받은 그대로(Node JS realpath 는 디스크 글자로 바꾸지 않는다)
    assert_eq!(node_realpath_sync(&t.join("PROJ")).unwrap(), t.join("PROJ"));
    assert_eq!(node_realpath_sync(&t.join("Proj")).unwrap(), t.join("Proj"));
    // 8.3 짧은 이름도 그대로 — 볼륨이 짧은 이름을 만들지 않으면 볼 것이 없다
    std::fs::create_dir_all(t.join("long-directory-name")).unwrap();
    let short = cmd(&format!(
        "for %I in (\"{}\") do @echo %~sI",
        t.join("long-directory-name")
    ));
    if short.ends_with("long-directory-name") {
        eprintln!("SKIP: 이 볼륨은 8.3 짧은 이름을 만들지 않는다 ({short})");
        return;
    }
    assert_eq!(node_realpath_sync(&short).unwrap(), short);
}

#[test]
fn missing_path_reports_enoent() {
    let t = Tmp::new("m");
    let e = node_realpath_sync(&t.join("nope\\x")).unwrap_err();
    assert!(
        e.starts_with("ENOENT: no such file or directory, lstat "),
        "{e}"
    );
}
