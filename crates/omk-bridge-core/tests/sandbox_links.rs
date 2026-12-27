//! 닫는 자리가 링크일 때 — 커널은 링크를 다 푼 경로로 견주므로 프로파일이 링크 이름과 가리키는 곳을 함께 적는다. 연결할 때 만드는 실제
//! 프로파일로 `sandbox-exec` 를 띄워 본다(TS `sandbox-linked-secrets.test.ts`). 홈은 임시 폴더다. 아래쪽은 닫힌 자리의 쓰기와 이름
//! 바꾸기다(링크가 아닌 자리도 같다).
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use omk_bridge_core::constants::{SANDBOX_BIN, SECRET_LINK_SCAN_MAX};
use omk_bridge_core::git_trust::GitPaths;
use omk_bridge_core::platform::Platform;
use omk_bridge_core::sandbox::{Profiles, ReadInputs, sandbox_profiles};
use omk_bridge_core::sandbox_profile::reachable;
use omk_bridge_core::server_sandbox::ServerSandbox;
use support::runtime;

static SEQ: AtomicUsize = AtomicUsize::new(0);

const FILES: [&str; 11] = [
    "dots/ssh/id",
    "dots/ssh/sub/id",
    "dots/config/gcloud/key",
    "dots/config/other",
    "dots/npmrc",
    "dots/x",
    "own/config.json",
    "own/online/llm/.env",
    "own/new-secret",
    "own/bin/omk",
    "repo/x",
];
/// (가리키는 곳, 링크).
const LINKS: [(&str, &str); 4] = [
    ("dots/ssh", ".ssh"),
    ("dots/config", ".config"),
    ("dots/npmrc", ".npmrc"),
    ("own", ".openmake"),
];
const CLOSED: [&str; 9] = [
    ".ssh/id",
    "dots/ssh/id",
    "dots/ssh/sub/id",
    ".config/gcloud/key",
    "dots/config/gcloud/key",
    ".openmake/config.json",
    "own/config.json",
    "own/online/llm/.env",
    "own/new-secret",
];

/// `home` 과 그 밖의 폴더 `away`.
struct Lab(String);

impl Lab {
    fn new() -> Lab {
        let raw = format!(
            "{}/omk-links-{}-{}",
            env!("CARGO_TARGET_TMPDIR"),
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let _ = std::fs::remove_dir_all(&raw);
        for p in FILES {
            put(&format!("{raw}/home/{p}"));
        }
        put(&format!("{raw}/away/credentials"));
        let lab = Lab(omk_bridge_core::realpath::native(&raw).unwrap());
        for (to, from) in LINKS {
            symlink(to, lab.at(from)).unwrap();
        }
        lab
    }
    fn home(&self) -> String {
        format!("{}/home", self.0)
    }
    /// 홈 아래의 경로 — 빈 글자는 홈 자신.
    fn at(&self, p: &str) -> String {
        format!("{}/{p}", self.home())
            .trim_end_matches('/')
            .to_owned()
    }
    /// 홈 안의 링크 `from` 을 만든다 — 가리키는 곳은 절대 경로다.
    fn link(&self, to: &str, from: &str) {
        let from = self.at(from);
        std::fs::create_dir_all(Path::new(&from).parent().unwrap()).unwrap();
        symlink(self.at(to), from).unwrap();
    }
    fn profiles(&self, root: &str) -> Profiles {
        let cache = format!("{}/cache", self.0);
        let read = ReadInputs::default();
        sandbox_profiles(&self.at(root), None, &[], &self.home(), &read, &cache).unwrap()
    }
    /// `list` 가운데 그 프로파일로 읽히는 것.
    fn readable<'a>(&self, profile: &str, list: &[&'a str]) -> Vec<&'a str> {
        let args = ["-p".to_owned(), profile.to_owned()];
        let ok = |p: &&str| cat(SANDBOX_BIN, &args, &self.at(p));
        list.iter().copied().filter(ok).collect()
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn put(p: &str) {
    std::fs::create_dir_all(Path::new(p).parent().unwrap()).unwrap();
    std::fs::write(p, "body").unwrap();
}

fn run(bin: &str, args: &[String], command: &[&str]) -> std::process::Output {
    Command::new(bin).args(args).args(command).output().unwrap()
}

fn cat(bin: &str, args: &[String], p: &str) -> bool {
    run(bin, args, &["/bin/cat", p]).stdout == b"body"
}

#[test]
fn linked_places_are_closed_by_both_names() {
    let lab = Lab::new();
    for root in ["repo", "dots", ""] {
        let own = if root == "dots" { "dots/x" } else { "repo/x" };
        let made = lab.profiles(root);
        for profile in [&made.exec, &made.tool] {
            assert_eq!(
                lab.readable(profile, &CLOSED),
                Vec::<&str>::new(),
                "{root:?}"
            );
            assert_eq!(lab.readable(profile, &[own]), [own], "{root:?}");
        }
    }
}

#[test]
fn places_beside_the_links_stay_open() {
    let lab = Lab::new();
    let open = ["dots/config/other", ".openmake/bin/omk", ".npmrc"];
    assert_eq!(lab.readable(&lab.profiles("repo").exec, &open), open);
    let tool = lab.profiles("dots").tool;
    let got = lab.readable(&tool, &["dots/config/other", "dots/npmrc"]);
    assert_eq!(got, ["dots/config/other"]);
}

/// 비우려고 `/dev/null` 로 이은 자리가 있어도 `/dev/null` 은 전처럼 쓰고, 진짜 비밀의 링크는 닫힌 채다.
#[test]
fn links_to_dev_null_do_not_close_it() {
    let lab = Lab::new();
    for from in ["dots/ssh/known_hosts", ".netrc", ".docker"] {
        symlink("/dev/null", lab.at(from)).unwrap();
    }
    let made = lab.profiles("repo");
    for profile in [&made.exec, &made.tool] {
        let args = ["-p".to_owned(), profile.clone()];
        let script = "echo hi >/dev/null && cat </dev/null && echo done";
        let out = run(SANDBOX_BIN, &args, &["/bin/sh", "-c", script]);
        assert_eq!(
            out.stdout,
            b"done\n",
            "{:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(lab.readable(profile, &CLOSED), Vec::<&str>::new());
    }
    assert!(lab.readable(&made.tool, &["dots/npmrc"]).is_empty());
    assert!(!made.scope.closed.iter().any(|p| p.starts_with("/dev")));
}

/// 링크인 `~/.openmake` 안의 설치본을 연결하면 그 안은 열리고 나머지는 닫힌 채다.
#[test]
fn an_install_behind_the_link_opens_only_itself() {
    let lab = Lab::new();
    let exec = lab.profiles("own/online/llm").exec;
    assert_eq!(lab.readable(&exec, &CLOSED), ["own/online/llm/.env"]);
}

#[test]
fn a_link_out_of_home_is_closed_too() {
    let lab = Lab::new();
    let away = format!("{}/away", lab.0);
    let file = format!("{away}/credentials");
    let made = |lab: &Lab| {
        let p = lab.profiles("repo");
        [p.exec, p.tool].map(|p| cat(SANDBOX_BIN, &["-p".to_owned(), p], &file))
    };
    assert_eq!(made(&lab), [true, true]);
    symlink(&away, lab.at(".aws")).unwrap();
    assert_eq!(made(&lab), [false, false]);
}

/// 홈이나 그 위를 가리키는 링크는 따라가지 않는다 — 막으면 아무 명령도 돌지 못한다. 끊긴 링크는 생길 자리를 싣는다.
#[test]
fn links_to_home_or_above_are_not_followed() {
    let lab = Lab::new();
    symlink(".", lab.at(".aws")).unwrap();
    symlink("/", lab.at(".kube")).unwrap();
    symlink("nowhere", lab.at(".docker")).unwrap();
    let exec = lab.profiles("repo").exec;
    for p in [lab.home(), "/".to_owned()] {
        assert!(!exec.contains(&format!("(subpath \"{p}\")")), "{p}");
    }
    let later = lab.at("nowhere");
    assert!(exec.contains(&format!("(subpath \"{later}\")")));
    assert_eq!(lab.readable(&exec, &["repo/x"]), ["repo/x"]);
}

#[test]
fn the_scope_does_not_reach_linked_places() {
    let lab = Lab::new();
    let scope = lab.profiles("dots").scope;
    let got: Vec<_> = [
        "dots/ssh/id",
        "dots/config/gcloud/key",
        "dots/npmrc",
        "dots/x",
        "dots/config/other",
    ]
    .into_iter()
    .filter(|p| reachable(&scope, &lab.at(p)))
    .collect();
    assert_eq!(got, ["dots/x", "dots/config/other"]);
}

/// 상주 서버도 같다 — 읽기와 쓰기를 함께 닫고, 전용 폴더는 링크인 `~/.openmake` 안에서도 쓴다. 남이 준 서버는 도구의 자격도 닫는다.
#[test]
fn servers_follow_the_same_links() {
    for received in [false, true] {
        let lab = Lab::new();
        let made = runtime()
            .block_on(ServerSandbox::detect(
                &lab.at("repo"),
                &[("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
                Platform::Darwin,
                &lab.home(),
                &lab.at(".openmake"),
                10_000,
            ))
            .unwrap()
            .unwrap();
        let c = made.confine("s", &[lab.at("dots")], "/", received).unwrap();
        let readable = |p: &&str| cat(&c.bin, &c.args, &lab.at(p));
        let shut: Vec<_> = CLOSED.into_iter().filter(readable).collect();
        assert_eq!(shut, Vec::<&str>::new(), "received={received}");
        assert_eq!(readable(&"dots/npmrc"), !received);
        assert!(readable(&"dots/x"));
        let touch = |p: &str| {
            run(&c.bin, &c.args, &["/usr/bin/touch", p])
                .status
                .success()
        };
        assert!(!touch(&lab.at("dots/ssh/new")));
        assert!(touch(&lab.at("dots/new")));
        assert!(touch(&format!("{}/new", made.data_dir("s"))));
        // 더 연 폴더 안에서도 닫힌 자리까지 가는 폴더는 그 이름 그대로다.
        let moved = |p: &str| {
            let command = [PERL, "-e", RENAME, &lab.at(p), &lab.at("dots/moved")];
            run(&c.bin, &c.args, &command).status.success()
        };
        assert!(!moved("dots/config"));
        assert_eq!(moved("dots/npmrc"), !received);
        assert!(moved("dots/x"));
    }
}

#[test]
fn links_inside_a_closed_folder_are_followed_two_levels() {
    let lab = Lab::new();
    for p in ["dots/cred", "dots/deep", "dots/deeper", "dots/plugin"] {
        put(&lab.at(p));
    }
    let mode = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(lab.at("dots/plugin"), mode).unwrap();
    lab.link("dots/cred", ".aws/credentials");
    lab.link("dots/deep", ".aws/a/k");
    lab.link("dots/deeper", ".aws/a/b/k");
    lab.link("dots/plugin", ".docker/cli-plugins/p");
    lab.link("", ".kube/home");
    lab.link("nowhere", ".kube/broken");
    lab.link("dots/ssh/id", "dots/ssh/again"); // 이미 닫힌 자리 안
    let made = lab.profiles("repo");
    let has = |p: &&str| made.scope.closed.contains(&lab.at(p));
    assert!(
        ["dots/ssh", "dots/cred", "dots/deep", "nowhere"]
            .iter()
            .all(has)
    );
    let out = ["dots/deeper", "dots/plugin", "", "dots/ssh/id"];
    assert!(!out.iter().any(has));
    let files = ["dots/cred", "dots/deep", "dots/plugin"];
    assert_eq!(lab.readable(&made.exec, &files), ["dots/plugin"]);
}

#[test]
fn the_link_scan_stops_at_its_limit() {
    let lab = Lab::new();
    for i in 0..=SECRET_LINK_SCAN_MAX {
        lab.link("repo/x", &format!(".aws/{i}"));
    }
    put(&lab.at("dots/late"));
    lab.link("dots/late", ".kube/late");
    let closed = lab.profiles("repo").scope.closed;
    assert!(closed.contains(&lab.at("repo/x")));
    assert!(!closed.contains(&lab.at("dots/late")));
}

const PERL: &str = "/usr/bin/perl";
const RENAME: &str = "exit(rename($ARGV[0], $ARGV[1]) ? 0 : 1)";
/// `renameatx_np(AT_FDCWD, a, AT_FDCWD, b, RENAME_SWAP)`.
const SWAP: &str = "exit(syscall(488, -2, $ARGV[0], -2, $ARGV[1], 2) == 0 ? 0 : 1)";

/// 이름 바꾸기에 쓰는 것을 더한 홈 — git 디렉터리는 연결 폴더 안 깊이 있다.
struct Home(Lab);

impl Home {
    fn new() -> Home {
        let lab = Lab::new();
        for p in [
            ".aws/credentials",
            ".kube/config",
            "Library/Keychains/k",
            "Library/other/x",
            "store/git/hooks/h",
            "store/x",
            "own/worktrees/a/x",
            "dots/cred",
            "free/x",
            "spare/x",
        ] {
            put(&lab.at(p));
        }
        lab.link("dots/cred", ".kube/cred");
        Home(lab)
    }
    /// `root` 를 연결한 그 프로파일로 홈에서 돌린다.
    fn run(&self, root: &str, tool: bool, command: &[&str]) -> std::process::Output {
        let lab = &self.0;
        let git = GitPaths {
            git_dir: lab.at("store/git"),
            common_dir: lab.at("store/git"),
        };
        let made = sandbox_profiles(
            &lab.at(root),
            Some(&git),
            std::slice::from_ref(&git),
            &lab.home(),
            &ReadInputs::default(),
            &format!("{}/cache", lab.0),
        )
        .unwrap();
        Command::new(SANDBOX_BIN)
            .args(["-p", if tool { &made.tool } else { &made.exec }])
            .args(command)
            .current_dir(lab.home())
            .env("HOME", lab.home())
            .output()
            .unwrap()
    }
    /// 홈을 연결하고 돌려 성공했는가.
    fn ok(&self, tool: bool, command: &[&str]) -> bool {
        self.run("", tool, command).status.success()
    }
}

#[test]
fn closed_places_and_the_way_to_them_keep_their_names() {
    let kept = [
        ".aws",
        ".aws/credentials",
        ".kube",
        ".ssh",
        ".config",
        ".openmake",
        ".openmake/online",
        ".openmake/config.json",
        "Library",
        "dots",
        "dots/ssh",
        "dots/ssh/id",
        "dots/cred",
        "dots/config",
        "own",
        "store",
        "store/git",
    ];
    for tool in [false, true] {
        let home = Home::new();
        let rename = |from: &str, to: &str| home.ok(tool, &[PERL, "-e", RENAME, from, to]);
        let swap = |a: &str, b: &str| home.ok(tool, &[PERL, "-e", SWAP, a, b]);
        for p in kept {
            assert!(!rename(p, "moved"), "tool={tool} {p}");
            assert!(!swap(p, "spare"), "tool={tool} {p}");
        }
        assert!(swap("free", "spare"));
        // 링크를 지우거나 그 이름을 덮어쓰지도 못한다.
        home.0.link("free", "n");
        for p in [".ssh", ".config", ".openmake"] {
            assert!(!rename("n", p), "tool={tool} {p}");
            assert!(!home.ok(tool, &["/bin/rm", p]), "tool={tool} {p}");
        }
        for args in [["/bin/ln", "-f"], ["/bin/cp", "-c"]] {
            let command = [args[0], args[1], ".aws/credentials", "copy"];
            assert!(!home.ok(tool, &command), "tool={tool} {args:?}");
        }
    }
}

/// 자격 파일은 도구만 못 옮긴다 — 승인된 명령은 쓴다.
#[test]
fn only_tools_keep_the_credentials_they_do_not_need() {
    let home = Home::new();
    let moved = |tool, to| home.ok(tool, &[PERL, "-e", RENAME, ".npmrc", to]);
    assert!(!moved(true, "n1"));
    assert!(moved(false, "n2"));
}

#[test]
fn a_connected_closed_folder_is_not_written() {
    let home = Home::new();
    for root in [".aws", "dots/ssh", "dots/ssh/sub"] {
        let new = home.0.at(&format!("{root}/new"));
        assert!(
            !home
                .run(root, false, &["/usr/bin/touch", &new])
                .status
                .success()
        );
        assert!(!Path::new(&new).exists(), "{root}");
    }
}

#[test]
fn work_beside_closed_places_goes_on() {
    let home = Home::new();
    let script = "set -e; mkdir .config/new; echo a > .config/new/a; mv .config/new .config/n2; \
        mv .config/other .config/o2; mv Library/other Library/o2; mv free f2; mv store/x store/y; \
        echo a > .openmake/bin/new; mv .openmake/worktrees/a .openmake/worktrees/b; \
        echo a > .npmrc; echo a > .aws2; echo done";
    let out = home.run("", false, &["/bin/sh", "-c", script]);
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    assert_eq!(
        (text(&out.stdout), text(&out.stderr)),
        ("done\n".to_owned(), String::new())
    );
    let install = home.0.at("own/online/llm");
    let script = format!("cd '{install}' && echo a > new && mv new n2 && echo done");
    let out = home.run("own/online/llm", false, &["/bin/sh", "-c", &script]);
    assert_eq!(text(&out.stdout), "done\n", "{}", text(&out.stderr));
}

/// 살펴보는 수를 넘으면 이름의 차례로 자른다 — 폴더가 내주는 차례는 파일 시스템마다 다르다.
#[test]
fn many_links_are_cut_by_name() {
    let lab = Lab::new();
    for p in ["dots/first", "dots/last"] {
        put(&lab.at(p));
    }
    lab.link("dots/last", ".aws/zz");
    for n in 0..500 {
        put(&lab.at(&format!(".aws/f{n:03}")));
    }
    lab.link("dots/first", ".aws/aa");
    let closed = lab.profiles("repo").scope.closed;
    assert!(closed.contains(&lab.at("dots/first")));
    assert!(!closed.contains(&lab.at("dots/last")));
}
