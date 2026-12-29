//! 사용자가 작업 폴더를 보는 길 — 도구가 거절할 자리는 나무·글·찾기의 어느 길로도 나오지 않는다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use omk_agent::{Body, ChangePolicy, Listed, Tools, Unread};
use support::*;

const MAX: usize = 2_000;

async fn tools(t: &Tmp) -> Tools {
    Tools::new(core(t), 5000, ChangePolicy::Allow)
        .await
        .unwrap()
}

fn put(t: &Tmp, path: &str, text: impl AsRef<[u8]>) {
    let p = t.0.join("w").join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

#[cfg(unix)]
fn link(t: &Tmp, to: impl AsRef<std::path::Path>, name: &str) {
    std::os::unix::fs::symlink(to, t.0.join("w").join(name)).unwrap();
}

/// `이름` 이나 `이름/`.
fn names(l: &Listed) -> Vec<String> {
    let name = |e: &omk_agent::Entry| format!("{}{}", e.name, if e.dir { "/" } else { "" });
    l.entries.iter().map(name).collect()
}

#[test]
fn a_folder_is_listed_with_folders_first() {
    let t = folder();
    for p in ["B.txt", "zoo/a", "가.txt", ".aws/credentials", ".ssh/id"] {
        put(&t, p, "x");
    }
    block(async {
        let tools = tools(&t).await;
        let got = tools.listed("", MAX).await.unwrap();
        assert_eq!(names(&got), ["src/", "zoo/", "B.txt", "a.txt", "가.txt"]);
        // .env .git .openmake .aws .ssh
        assert_eq!((got.hidden, got.more), (5, false));
        assert_eq!(names(&tools.listed("src", MAX).await.unwrap()), ["b.rs"]);
        let got = tools.listed("", 3).await.unwrap();
        assert_eq!(
            (names(&got), got.more),
            (vec!["src/".into(), "zoo/".into(), "B.txt".into()], true)
        );
        assert!(!tools.listed("", 5).await.unwrap().more);
    });
}

#[test]
fn what_the_tools_refuse_is_not_seen() {
    let t = folder();
    std::fs::create_dir_all(t.0.join("w-other")).unwrap();
    std::fs::write(t.0.join("w-other/x"), "OUTSIDE").unwrap();
    put(&t, ".aws/credentials", "SECRETVALUE");
    let outside = t.0.join("밖.txt");
    block(async {
        let tools = tools(&t).await;
        for p in ["../밖.txt", "src/../../밖.txt", outside.to_str().unwrap()] {
            assert_eq!(tools.body(p).await, Err(Unread::Outside), "{p}");
        }
        for p in ["..", "/", "../w-other", "src/../.."] {
            assert_eq!(tools.listed(p, MAX).await, Err(Unread::Outside), "{p}");
        }
        for p in [
            ".env",
            ".ENV",
            "src/../.env",
            ".git/config",
            ".openmake/config.json",
            ".aws/credentials",
        ] {
            assert_eq!(tools.body(p).await, Err(Unread::Private), "{p}");
        }
        for p in [".git", ".openmake", ".aws"] {
            assert_eq!(tools.listed(p, MAX).await, Err(Unread::Private), "{p}");
        }
        assert_eq!(tools.listed("없음", MAX).await, Err(Unread::Gone));
        assert_eq!(tools.listed("a.txt", MAX).await, Err(Unread::NotFolder));
        assert_eq!(tools.body("src").await, Err(Unread::NotFile));
        assert_eq!(tools.body("").await, Err(Unread::NotFile));
        assert_eq!(tools.body("없음.txt").await, Ok(Body::None));
    });
}

/// 링크는 가리키는 자리로 판정한다.
#[cfg(unix)]
#[test]
fn links_are_judged_by_where_they_lead() {
    let t = folder();
    put(&t, ".aws/credentials", "SECRETVALUE");
    for (to, name) in [
        ("밖.txt", "out.txt"),
        ("", "up"),
        ("w/.env", "notes.txt"),
        ("w/.aws", "cloud"),
        ("w/src", "source"),
        ("w/a.txt", "same.txt"),
        ("w/없음", "broken"),
    ] {
        link(&t, t.0.join(to), name);
    }
    link(&t, ".", "loop");
    block(async {
        let tools = tools(&t).await;
        let got = tools.listed("", MAX).await.unwrap();
        assert_eq!(
            names(&got),
            ["src/", "loop/", "source/", "a.txt", "same.txt"]
        );
        // .env .git .openmake .aws 와 링크 다섯.
        assert_eq!(got.hidden, 9);
        for p in ["out.txt", "up/밖.txt", "broken"] {
            assert_eq!(tools.body(p).await, Err(Unread::Outside), "{p}");
        }
        for p in ["notes.txt", "cloud/credentials", "loop/.env"] {
            assert_eq!(tools.body(p).await, Err(Unread::Private), "{p}");
        }
        assert_eq!(tools.listed("up", MAX).await, Err(Unread::Outside));
        assert_eq!(tools.listed("cloud", MAX).await, Err(Unread::Private));
        // 안을 가리키는 것은 그대로 본다.
        assert_eq!(names(&tools.listed("source", MAX).await.unwrap()), ["b.rs"]);
        assert_eq!(
            names(&tools.listed("loop", MAX).await.unwrap()),
            names(&got)
        );
        assert_eq!(
            tools.body("same.txt").await,
            Ok(Body::Text("판 1.2.3\n".into()))
        );
        // 찾기는 링크를 따라가지 않는다.
        assert_eq!(tools.found().await.unwrap().files, ["a.txt", "src/b.rs"]);
    });
}

/// 파이프를 열면 쓰는 쪽을 기다리며 멈춘다.
#[cfg(unix)]
#[test]
fn a_pipe_is_not_opened() {
    let t = folder();
    let made = std::process::Command::new("mkfifo")
        .arg(t.0.join("w/pipe"))
        .status();
    assert!(made.unwrap().success());
    block(async {
        let tools = tools(&t).await;
        assert_eq!(tools.body("pipe").await, Err(Unread::NotFile));
        assert_eq!(tools.found().await.unwrap().files, ["a.txt", "src/b.rs"]);
    });
}

#[test]
fn only_text_of_a_bearable_size_is_read() {
    const BIG: usize = 8 * 1024 * 1024;
    let t = folder();
    put(&t, "full.txt", vec![b'a'; BIG]);
    put(&t, "over.txt", vec![b'a'; BIG + 1]);
    put(&t, "bin", b"ab\0cd");
    put(&t, "late", [vec![b'a'; 9000], vec![0]].concat());
    put(&t, "euc.txt", [0xb0, 0xa1, b'\n']);
    put(&t, "empty", "");
    block(async {
        let tools = tools(&t).await;
        assert!(matches!(tools.body("full.txt").await, Ok(Body::Text(s)) if s.len() == BIG));
        assert_eq!(tools.body("over.txt").await, Ok(Body::Big));
        assert_eq!(tools.body("bin").await, Ok(Body::Binary));
        assert!(matches!(tools.body("late").await, Ok(Body::Text(_))));
        assert!(matches!(tools.body("euc.txt").await, Ok(Body::Text(s)) if s.ends_with('\n')));
        assert_eq!(tools.body("empty").await, Ok(Body::Text(String::new())));
    });
}

#[test]
fn every_file_is_found_but_the_private_ones() {
    let t = folder();
    for p in [
        "zoo/deep/c.txt",
        "가.txt",
        ".aws/credentials",
        ".config/gcloud/key",
        ".config/other",
        "node_modules/m/index.js",
        "src/.env.local",
    ] {
        put(&t, p, "x");
    }
    block(async {
        let got = tools(&t).await.found().await.unwrap();
        let want = [
            ".config/other",
            "a.txt",
            "src/b.rs",
            "zoo/deep/c.txt",
            "가.txt",
        ];
        assert_eq!(
            (got.files, got.more, got.hidden),
            // .env .aws .config/gcloud src/.env.local
            (want.map(String::from).to_vec(), false, 4)
        );
    });
}

/// 이름 찾기도 나무와 같은 길로 폴더를 본다.
#[cfg(unix)]
#[test]
fn finding_sees_the_folder_the_way_the_tree_does() {
    let t = folder();
    std::fs::create_dir(t.0.join("other")).unwrap();
    std::fs::write(t.0.join("other/b.txt"), "x").unwrap();
    block(async {
        let tools = tools(&t).await;
        assert!(tools.found().await.is_ok());
        std::fs::rename(t.0.join("w"), t.0.join("moved")).unwrap();
        std::os::unix::fs::symlink(t.0.join("other"), t.0.join("w")).unwrap();
        let tree = tools.listed("", MAX).await.map(|_| ());
        assert!(tree.is_err());
        assert_eq!(tools.found().await.map(|_| ()), tree);
    });
}

/// 만든 파일이 많은 폴더가 있어도 소스가 빠지지 않는다.
#[test]
fn a_big_folder_does_not_hide_the_rest() {
    let t = folder();
    put(&t, "src/deep/er/main.rs", "x");
    let many = |dir: &str, n: usize| {
        let dir = t.0.join("w").join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..n {
            std::fs::write(dir.join(i.to_string()), "").unwrap();
        }
    };
    many("target/debug", 4_100);
    block(async {
        let tools = tools(&t).await;
        let src = "src/deep/er/main.rs".to_owned();
        // cargo 의 것이 아니면 여느 폴더다.
        let got = tools.found().await.unwrap();
        assert_eq!((got.files.len(), got.more), (4_103, false));
        assert!(got.files.contains(&src));
        put(&t, "Cargo.toml", "");
        put(&t, "src/target/a", "");
        let got = tools.found().await.unwrap();
        let want = ["Cargo.toml", "a.txt", "src/b.rs", &src, "src/target/a"];
        assert_eq!(got.files, want);
    });
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_read_is_told() {
    use std::os::unix::fs::PermissionsExt;
    let t = folder();
    put(&t, "shut/x", "x");
    let mode = |m| {
        let m = std::fs::Permissions::from_mode(m);
        std::fs::set_permissions(t.0.join("w/shut"), m).unwrap();
    };
    mode(0);
    // 관리자는 모두 읽는다.
    if std::fs::read_dir(t.0.join("w/shut")).is_err() {
        block(async {
            let got = tools(&t).await.found().await.unwrap();
            assert_eq!((got.files.len(), got.more), (2, true));
        });
    }
    mode(0o755);
}
