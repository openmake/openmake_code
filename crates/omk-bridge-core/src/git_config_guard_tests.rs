#![allow(clippy::unwrap_used)]

use super::exposed_git_args;

#[test]
fn args_only_for_git_that_can_turn_filters_off() {
    for v in [
        "git version 2.41.0",
        "git version 2.53.1",
        "git version 2.55.0.windows.1",
        "git version 3.0.0",
    ] {
        let args = exposed_git_args(v, "sha1\n").unwrap();
        assert_eq!(args[2], "core.attributesFile=/dev/null", "{v}");
    }
    for v in [
        "git version 2.39.5 (Apple Git-154)",
        "git version 2.54.2",
        "",
    ] {
        assert_eq!(exposed_git_args(v, "sha1"), None, "{v}");
    }
    let v = "git version 2.56.1";
    assert_ne!(exposed_git_args(v, "sha256"), exposed_git_args(v, "sha1"));
    assert_eq!(exposed_git_args(v, "later"), None);
}

#[cfg(unix)]
mod files {
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::{GitArea, GitHome, config_exposed, trusted_config_file};
    use crate::git_trust::GitPaths;

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    /// `root` = 연결 폴더, `home` = 홈.
    struct Lab(String);

    impl Drop for Lab {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Lab {
        fn new() -> Lab {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp =
                std::env::temp_dir().join(format!("omk-git-guard-{}-{n}", std::process::id()));
            for d in ["root/.git", "root/store", "home"] {
                std::fs::create_dir_all(tmp.join(d)).unwrap();
            }
            let lab = Lab(crate::realpath::native(&tmp).unwrap());
            for f in [
                "home/.gitconfig",
                "root/in",
                "root/.git/config",
                "root/store/config",
                "root/store/other",
            ] {
                std::fs::write(lab.at(f), "").unwrap();
            }
            lab
        }

        fn at(&self, rel: &str) -> String {
            format!("{}/{rel}", self.0)
        }

        fn exposed_in(&self, home: &str, xdg: Option<String>, items: &[(&[u8], &[u8])]) -> bool {
            let mut listed = Vec::new();
            for (origin, entry) in items {
                listed.extend_from_slice(&[*origin, b"\0", *entry, b"\0"].concat());
            }
            let area = GitArea {
                root: self.at("root"),
                git: None,
            };
            let at = GitHome {
                home: self.at(home),
                xdg_config: xdg,
            };
            config_exposed(&listed, &area.root, &at, &area)
        }

        fn exposed(&self, items: &[(&[u8], &[u8])]) -> bool {
            self.exposed_in("home", None, items)
        }
    }

    #[test]
    fn files_the_server_cannot_write_are_not_exposed() {
        let lab = Lab::new();
        let global = format!("file:{}", lab.at("home/.gitconfig"));
        let global = global.as_bytes();
        let work = format!("includeif.gitdir:~/w/.path\n{}", lab.at("work.gitconfig"));
        assert!(!lab.exposed(&[
            (global, b"filter.lfs.clean\ngit-lfs clean -- %f"),
            (global, b"include.path\n~/missing.local"),
            (global, work.as_bytes()),
            (b"file:.git/config", b"include.path\nextra"),
            (b"command line:", b"include.path\nteam"),
        ]));
    }

    #[test]
    fn anything_that_may_read_the_folder_is_exposed() {
        let lab = Lab::new();
        let own: &[u8] = b"file:.git/config";
        let cases: [(&str, &[u8], &[u8]); 9] = [
            ("폴더 안 파일", b"file:.git/../team", b"core.bare\nfalse"),
            ("UTF-8 이 아닌 파일", b"file:/etc/\xff", b"core.bare\nfalse"),
            ("폴더 안 include", own, b"include.path\n../team"),
            ("맞지 않은 조건", own, b"includeif.onbranch:x.path\n../team"),
            (
                "UTF-8 이 아닌 조건",
                own,
                b"includeif.gitdir:\xff.path\n../team",
            ),
            ("UTF-8 이 아닌 경로", own, b"include.path\n/etc/\xff"),
            ("~다른사용자", own, b"include.path\n~other/x"),
            (":(optional)", own, b"include.path\n:(optional)../team"),
            ("값 없는 include", own, b"include.path"),
        ];
        for (what, origin, entry) in cases {
            assert!(lab.exposed(&[(origin, entry)]), "{what}");
        }
    }

    /// 전역 설정을 서버가 쓸 수 있다.
    #[test]
    fn a_home_inside_the_folder_is_exposed() {
        let lab = Lab::new();
        assert!(!lab.exposed(&[]));
        assert!(lab.exposed_in("root/home", None, &[]));
        assert!(lab.exposed_in("home", Some(lab.at("root")), &[]));
    }

    /// 연결 폴더 밖과 `.git` 아래·믿는 git 디렉터리의 config 만 믿는다.
    #[test]
    fn trusts_only_files_the_server_cannot_write() {
        let lab = Lab::new();
        symlink(lab.at("root/in"), lab.at("root/.git/linked")).unwrap();
        // 끊긴 심링크와 폴더 안 심링크를 지나는 길은 믿지 않는다.
        symlink(lab.at("root/later"), lab.at("dangling")).unwrap();
        symlink(lab.at("home"), lab.at("root/out")).unwrap();
        let store = lab.at("root/store");
        let area = GitArea {
            root: lab.at("root"),
            git: Some(GitPaths {
                git_dir: store.clone(),
                common_dir: store,
            }),
        };
        let check = |f: &str| trusted_config_file(f, &area.root, &area);
        // 없는 파일은 있는 데까지 풀어 본다 — 폴더 밖이면 서버가 만들 수 없다.
        for f in [
            lab.at("home/.gitconfig"),
            ".git/config".into(),
            "store/config".into(),
            lab.at("none/x"),
        ] {
            assert!(check(&f), "{f}");
        }
        for f in [
            "in".into(),
            lab.at("root/in"),
            lab.at("root/.git/linked"),
            "store/other".into(),
            "none".into(),
            lab.at("dangling"),
            "out/.gitconfig".into(),
            lab.at("none/../root/in"),
        ] {
            assert!(!check(&f), "{f}");
        }
    }
}
