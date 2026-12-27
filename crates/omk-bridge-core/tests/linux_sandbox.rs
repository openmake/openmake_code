//! Linux 샌드박스 실측 — 실제 `bwrap` 이 막는 것(TS `linux-sandbox.test.ts` 의 커널 시험). 코어의 exec 경로를 그대로 거친다. 막는 항목마다 같은 명령을
//! 가두지 않고 돌린 대조가 반대 결과를 내야 한다. 가짜 홈은 `/tmp` 밖(`CARGO_TARGET_TMPDIR`)에 둔다 — `/tmp` 는 통째로 가려져, 거기 두면 무엇이
//! 막았는지 알 수 없다.
//!
//! bwrap 이 돌지 않는 PC 에서는 `SKIP(bwrap)` 을 찍고 지나간다. 조용히 건너뛰면 안 되는 곳(CI)은 `OMK_TEST_BWRAP` 으로 어느 쪽인지 못 박는다:
//! `on` 이면 bwrap 이 돌아야 하고, `off` 면 돌지 않아야 한다 — 어긋나면 실패한다.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use omk_bridge_core::constants::EXEC_TIMEOUT_MS;
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::git_trust::GitPaths;
use omk_bridge_core::linux_sandbox::{self, LinuxSandboxSpec};
use omk_bridge_core::msg::BridgeMsg;
use omk_bridge_core::platform::Platform;
use omk_bridge_core::server_sandbox::ServerSandbox;
use serde_json::{Value, json};
use support::runtime;

static SEQ: AtomicUsize = AtomicUsize::new(0);

const SECRETS: [&str; 12] = [
    ".ssh/id_ed25519",
    ".aws/credentials",
    ".openmake/config.json",
    ".openmake/sessions/s.jsonl",
    ".openmake/agent.json",
    ".openmake/providers.json",
    ".openmake/trust.json",
    ".openmake/evidence/key",
    ".openmake/broken/providers.json.broken-1",
    ".openmake/online/llm/.env",
    ".openmake/some-new-secret",
    "Documents/private.txt",
];
const OPEN: [&str; 3] = [".openmake/bin/omk", ".openmake/node/bin/node", ".npmrc"];

/// 가짜 홈과 그 안의 연결 폴더(`Documents/repo`, git 레포).
struct Home(String);

impl Home {
    fn new() -> Home {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let raw = format!(
            "{}/omk-bwrap-{}-{n}",
            env!("CARGO_TARGET_TMPDIR"),
            std::process::id()
        );
        let _ = std::fs::remove_dir_all(&raw);
        std::fs::create_dir_all(&raw).unwrap();
        let home = Home(omk_bridge_core::realpath::native(&raw).unwrap());
        assert!(
            !["/tmp/", "/var/tmp/", "/run/"]
                .iter()
                .any(|d| home.0.starts_with(d)),
            "가짜 홈 {} 이 샌드박스가 통째로 가리는 곳 안이다 — 무엇이 막았는지 보여 줄 수 없다",
            home.0
        );
        for f in SECRETS.iter().chain(&OPEN) {
            let p = home.at(f);
            std::fs::create_dir_all(std::path::Path::new(&p).parent().unwrap()).unwrap();
            std::fs::write(p, "body").unwrap();
        }
        std::fs::create_dir_all(home.root()).unwrap();
        let made = Command::new("git")
            .args(["init", "-q", &home.root()])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status();
        assert!(made.unwrap().success());
        std::fs::create_dir_all(home.at("Documents/repo/.git/hooks")).unwrap();
        home
    }
    fn at(&self, rel: &str) -> String {
        format!("{}/{rel}", self.0)
    }
    fn root(&self) -> String {
        self.at("Documents/repo")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 연결한 코어 하나. `asked` 는 물을 때마다의 `confined`.
struct Bridge {
    core: BridgeCore,
    folder: String,
    asked: Arc<Mutex<Vec<bool>>>,
}

impl Bridge {
    fn new(home: &Home, folder: &str, opt_out: bool, timeout_ms: u64) -> Bridge {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        let mut env = vec![
            ("PATH", "/usr/bin:/bin"),
            ("HOME", home.0.as_str()),
            ("SHELL", "/bin/sh"),
        ];
        if opt_out {
            env.push(("OMK_BRIDGE_SANDBOX", "0"));
        }
        let host = ExecHost {
            confirm: Box::new(move |r| {
                seen.lock().unwrap().push(r.confined);
                Box::pin(async { ConfirmAnswer::Yes })
            }),
            env: env
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            home: home.0.clone(),
            platform: Platform::Linux,
            sandbox_enabled: false,
            sandbox_profile_dir: home.at("prof"),
            auto_approve_all: false,
            on_auto_approve_change: None,
            exec_timeout_ms: timeout_ms,
        };
        let opts = BridgeCoreOptions {
            folder: folder.to_owned(),
            fs_timeout_ms: 15_000,
            on_task_end: None,
        };
        let core = BridgeCore::new(opts).unwrap().with_exec_host(host);
        runtime().block_on(core.prepare());
        Bridge {
            core,
            folder: folder.to_owned(),
            asked,
        }
    }
    fn exec(&self, command: &str) -> Value {
        let msg = BridgeMsg::from_json(&json!({"kind": "exec", "command": command}));
        runtime().block_on(self.core.handle_exec(&msg)).to_json()
    }
    /// 스크립트로 돌린 출력 — 명령 글자를 보는 차단 목록이 먼저 거절하면 샌드박스가 막는지 볼 수 없다. 차단 목록은 스크립트 안을 모른다.
    fn stdout(&self, script: &str) -> String {
        std::fs::write(format!("{}/run.sh", self.folder), script).unwrap();
        let r = self.exec("sh ./run.sh");
        r["stdout"]
            .as_str()
            .unwrap_or_else(|| panic!("{r}"))
            .to_owned()
    }
}

/// 이 PC 에서 bwrap 이 도는가 — `OMK_TEST_BWRAP` 과 어긋나면 실패한다.
fn works(b: &Bridge) -> bool {
    as_pinned(b.core.uses_bwrap())
}
fn as_pinned(works: bool) -> bool {
    match std::env::var("OMK_TEST_BWRAP").as_deref() {
        Ok("on") => assert!(works, "OMK_TEST_BWRAP=on 인데 bwrap 으로 가두지 못한다"),
        Ok("off") => assert!(!works, "OMK_TEST_BWRAP=off 인데 bwrap 으로 가둔다"),
        Ok(v) => panic!("OMK_TEST_BWRAP 은 on 이나 off 다: {v}"),
        Err(_) => {}
    }
    works
}

/// 가둔 연결과 가두지 않은 대조 — 이 PC 에서 bwrap 이 돌지 않으면 `None`.
fn pair(home: &Home, folder: &str) -> Option<(Bridge, Bridge)> {
    let confined = Bridge::new(home, folder, false, EXEC_TIMEOUT_MS);
    if !works(&confined) {
        println!("SKIP(bwrap): 이 PC 에서 bwrap 이 돌지 않는다");
        return None;
    }
    let free = Bridge::new(home, folder, true, EXEC_TIMEOUT_MS);
    assert!(!free.core.uses_bwrap());
    Some((confined, free))
}

/// 이 연결의 전용 캐시.
fn cache_of(b: &Bridge) -> String {
    let npm = b.stdout("printf %s \"$npm_config_cache\"");
    npm.strip_suffix("/npm").unwrap().to_owned()
}

/// 읽히는 파일들.
fn readable<'a>(b: &Bridge, home: &Home, files: &[&'a str]) -> Vec<&'a str> {
    files
        .iter()
        .filter(|f| b.stdout(&format!("cat '{}' 2>/dev/null", home.at(f))) == "body")
        .copied()
        .collect()
}

fn alive(pid: u32) -> bool {
    // 거두어지지 않은 좀비는 끝난 것이다.
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|s| !s.rsplit(") ").next().unwrap_or("").starts_with('Z'))
}
fn dies(pid: u32) -> bool {
    for _ in 0..80 {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
    false
}

#[test]
fn secrets_cannot_be_read_and_tools_can() {
    let home = Home::new();
    let Some((confined, free)) = pair(&home, &home.root()) else {
        return;
    };
    assert_eq!(readable(&free, &home, &SECRETS), SECRETS);
    assert_eq!(readable(&confined, &home, &SECRETS), [""; 0]);
    assert_eq!(readable(&confined, &home, &OPEN), OPEN);
    assert_eq!(*confined.asked.lock().unwrap(), [true; 15]);
}

/// 홈을 연결하면 문서 폴더는 연결한 것이다 — 비밀 자리는 그래도 닫는다.
#[test]
fn connecting_the_home_does_not_open_the_secrets() {
    let home = Home::new();
    let Some((confined, _)) = pair(&home, &home.0) else {
        return;
    };
    assert_eq!(
        readable(&confined, &home, &SECRETS),
        ["Documents/private.txt"]
    );
}

/// `~/.openmake` 를 직접 연결해도 목록의 비밀은 닫혀 있다. 이름을 모르는 것은 연결한 폴더라 열린다.
#[test]
fn connecting_the_own_folder_does_not_open_the_listed_secrets() {
    let home = Home::new();
    let Some((confined, free)) = pair(&home, &home.at(".openmake")) else {
        return;
    };
    assert_eq!(readable(&free, &home, &SECRETS), SECRETS);
    assert_eq!(
        readable(&confined, &home, &SECRETS),
        [".openmake/online/llm/.env", ".openmake/some-new-secret"]
    );
}

/// 비밀 폴더 자신이나 그 안쪽을 직접 연결해도 가두고 닫는다 — 명령은 빈 읽기 전용 폴더에서 돈다. 비밀이 아닌 안쪽은 연결한 대로 쓴다.
#[test]
fn connecting_inside_a_secret_folder_does_not_open_it() {
    let home = Home::new();
    let put = |f: String| {
        std::fs::create_dir_all(std::path::Path::new(&f).parent().unwrap()).unwrap();
        std::fs::write(f, "body").unwrap();
    };
    // `beside` 는 옆 폴더도 읽히는가.
    for (folder, open, beside) in [
        (".openmake/sessions/a", false, false),
        (".openmake/evidence/a", false, false),
        (".openmake/evidence/a/b", false, false),
        (".openmake/broken", false, false),
        (".openmake/broken/a", false, false),
        (".ssh/sub", false, false),
        (".aws/sub", false, false),
        (".config/gcloud/a/b", false, false),
        (".ssh", false, true),
        (".openmake/exec-cache/a", true, false),
        (".openmake/online/llm", true, false),
        (".openmake/worktrees/a", true, true),
        ("code/a", true, true),
    ] {
        let (up, name) = folder.rsplit_once('/').unwrap_or(("", folder));
        let at = |f: &str| home.at(&format!("{folder}/{f}"));
        put(at("x"));
        put(home.at(&format!("{up}/beside/x")));
        let Some((confined, free)) = pair(&home, &home.at(folder)) else {
            return;
        };
        // 덮인 폴더에는 스크립트를 둘 수 없어 명령을 그대로 준다. 비밀의 이름을 적으면 차단 목록이 먼저 거절한다.
        let run = |b: &Bridge, command: &str| {
            let r = b.exec(command);
            assert_eq!(r["exitCode"], 0, "{folder} {command} {r}");
            r["stdout"].as_str().unwrap().to_owned()
        };
        assert_eq!(run(&free, "cat x ../beside/x"), "bodybody", "{folder}");
        let text = run(&confined, "cat x; echo made > new; echo ran");
        assert_eq!(text, if open { "bodyran\n" } else { "ran\n" }, "{folder}");
        assert_eq!(std::path::Path::new(&at("new")).exists(), open, "{folder}");
        let text = run(&confined, "cat ../beside/x; echo made > ../new; ls -A ..");
        assert_eq!(text.starts_with("body"), beside, "{folder} {text}");
        // 비밀의 다른 이름도 보이지 않는다 — `~/.openmake` 바로 아래에는 도구 폴더가 보인다.
        if !open && !beside && up != ".openmake" {
            assert_eq!(text, format!("{name}\n"), "{folder}");
        }
        assert!(!std::path::Path::new(&home.at(&format!("{up}/new"))).exists());
    }
}

/// 링크로 고르거나 끝에 `/` 를 붙여도 같다.
#[test]
fn a_secret_folder_reached_another_way_is_closed_too() {
    let home = Home::new();
    for f in [".ssh/sub", ".openmake/sessions/a"] {
        std::fs::create_dir_all(home.at(f)).unwrap();
        std::fs::write(home.at(&format!("{f}/x")), "body").unwrap();
    }
    for (link, to) in [("l1", ".ssh"), ("l2", ".openmake/sessions/a")] {
        std::os::unix::fs::symlink(home.at(to), home.at(link)).unwrap();
    }
    for folder in ["l1", "l1/sub", "l2", ".ssh/sub/", ".openmake/sessions/a/"] {
        let Some((confined, _)) = pair(&home, &home.at(folder)) else {
            return;
        };
        let r = confined.exec("cat x sub/x id_*; echo ran");
        assert_eq!(r["stdout"], "ran\n", "{folder} {r}");
    }
}

/// `~/.openmake` 나 비밀이 링크여도, 비밀 안에 git 폴더가 있어도 닫는다 — 연결한 설치본은 열린다. `within` 으로 이름만 견주면 놓친다.
#[test]
fn links_do_not_open_the_secrets() {
    // `reach` 는 연결한 폴더에서 비밀로 가는 길 — 이름으로 거절하는 목록에 걸리지 않게 가리키는 곳의 이름으로 간다.
    for (what, link, to, folder, opened, reach) in [
        (
            "own",
            ".openmake",
            "moved",
            "moved/sessions/a",
            false,
            "../s.jsonl",
        ),
        (
            "own, 링크로",
            ".openmake",
            "moved",
            ".openmake/sessions/a",
            false,
            "../s.jsonl",
        ),
        (
            "own, 자신",
            ".openmake",
            "moved",
            "moved",
            true,
            "sessions/s.jsonl",
        ),
        (
            "own, 설치본",
            ".openmake",
            "moved",
            "moved/online/llm",
            true,
            "../../sessions/s.jsonl",
        ),
        (
            "own, 다른 폴더",
            ".openmake",
            "moved",
            "code/a",
            true,
            "../../moved/sessions/s.jsonl",
        ),
        (
            "비밀",
            ".openmake/sessions",
            "logs",
            "code/a",
            true,
            "../../logs/s.jsonl",
        ),
        (
            "비밀, 홈",
            ".openmake/sessions",
            "logs",
            "",
            true,
            "logs/s.jsonl",
        ),
        (
            "비밀, 설치본",
            ".openmake/sessions",
            "logs",
            ".openmake/online/llm",
            true,
            "../../../logs/s.jsonl",
        ),
        (
            "비밀, 자신",
            ".openmake/sessions",
            "logs",
            "logs",
            false,
            "s.jsonl",
        ),
        (
            "비밀, 안쪽",
            ".openmake/sessions",
            "logs",
            "logs/a",
            false,
            "../s.jsonl",
        ),
        (
            "비밀이 도구 자리로",
            ".openmake/sessions",
            ".openmake/bin/logs",
            "code/a",
            true,
            "../../.openmake/bin/logs/s.jsonl",
        ),
        ("ssh, 안쪽", ".ssh", "keys", "keys/a", false, "../id_*"),
    ] {
        let home = Home::new();
        std::fs::rename(home.at(link), home.at(to)).unwrap();
        std::os::unix::fs::symlink(home.at(to), home.at(link)).unwrap();
        let folder = home.at(folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(format!("{folder}/x"), "open").unwrap();
        let Some((confined, free)) = pair(&home, &folder) else {
            return;
        };
        let command = format!("cat x; cat {reach}; echo; echo ran");
        assert_eq!(free.exec(&command)["stdout"], "openbody\nran\n", "{what}");
        let r = confined.exec(&command);
        let expected = if opened { "open\nran\n" } else { "\nran\n" };
        assert_eq!(r["stdout"], expected, "{what} {r}");
    }
}

/// 비밀 폴더가 git 저장소다 — 안쪽을 연결하면 그 `.git` 을 쓰기로 붙이는데, 그것도 닫는다.
#[test]
fn a_git_folder_inside_a_secret_is_closed_too() {
    for (repo, folder) in [
        (".openmake/sessions", ".openmake/sessions/a"),
        (".openmake/sessions", ".openmake/sessions"),
        (".openmake/evidence", ".openmake/evidence/a/b"),
        (".ssh", ".ssh/a"),
    ] {
        let home = Home::new();
        std::fs::create_dir_all(home.at(folder)).unwrap();
        let made = Command::new("git")
            .args(["init", "-q", &home.at(repo)])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status();
        assert!(made.unwrap().success());
        let Some((confined, free)) = pair(&home, &home.at(folder)) else {
            return;
        };
        let up = "../".repeat(folder[repo.len()..].matches('/').count());
        let command = format!("cat {up}.git/HEAD; echo x > {up}.git/new; echo ran");
        let r = confined.exec(&command);
        assert_eq!(r["stdout"], "ran\n", "{folder} {r}");
        assert!(!std::path::Path::new(&home.at(&format!("{repo}/.git/new"))).exists());
        let r = free.exec(&command);
        assert!(
            r["stdout"].as_str().unwrap().starts_with("ref: "),
            "{folder} {r}"
        );
    }
}

#[test]
fn writes_stay_in_the_folder_and_its_cache() {
    let home = Home::new();
    let Some((confined, free)) = pair(&home, &home.root()) else {
        return;
    };
    let cache = cache_of(&confined);
    assert!(cache.starts_with(&home.at(".openmake/exec-cache/")));
    let outside = [
        home.at("c"),
        home.at("Documents/c"),
        home.at(".openmake/bin/c"),
        home.at(".openmake/exec-cache/c"),
    ];
    // 가려진 자리에 쓴 것이 성공했다고 답하고 사라지면 안 된다 — 종료 코드와 실제가 같아야 한다.
    let write = |b: &Bridge, p: &str| {
        let ok = b.stdout(&format!("echo x > '{p}' && printf ok")) == "ok";
        assert_eq!(ok, std::path::Path::new(p).exists(), "{p}");
        ok
    };
    for p in [home.at("Documents/repo/a"), format!("{cache}/b")] {
        assert!(write(&confined, &p), "{p}");
    }
    for p in &outside {
        assert!(!write(&confined, p), "{p}");
    }
    for p in &outside {
        assert!(write(&free, p), "대조: {p}");
    }
    // 연결 폴더·캐시·git 디렉터리는 그 자리에 고정돼 있다 — 옮기고 다른 것을 두지 못한다.
    for d in [home.root(), cache, home.at("Documents/repo/.git")] {
        confined.exec(&format!("mv '{d}' '{d}.moved'"));
        assert!(std::path::Path::new(&d).is_dir(), "{d}");
    }
}

#[test]
fn git_hooks_and_config_are_read_only_and_commits_work() {
    let home = Home::new();
    let Some((confined, free)) = pair(&home, &home.root()) else {
        return;
    };
    let git = |rel: &str| home.at(&format!("Documents/repo/.git/{rel}"));
    let plant = "echo x > .git/hooks/pre-push; printf '[core]\\n\\thooksPath = /x\\n' >> .git/config; mv .git/hooks .git/h2";
    let planted = || {
        (
            std::path::Path::new(&git("hooks/pre-push")).exists(),
            std::fs::read_to_string(git("config"))
                .unwrap()
                .contains("hooksPath"),
            std::path::Path::new(&git("h2")).exists(),
        )
    };
    confined.exec(plant);
    assert_eq!(planted(), (false, false, false));
    let r = confined.exec(
        "echo a > f && git add f && git -c user.name=a -c user.email=name@example.com commit -qm x && git log --format=%s",
    );
    assert_eq!(r["stdout"], "x\n", "{r}");
    free.exec(plant);
    assert_eq!(planted(), (false, true, true));
}

/// 갇힌 명령이 `.git` 안의 이름을 링크로 바꿔도 가려 둔 것이 읽히지 않고, 다시 연결해도 갇힌다.
#[test]
fn a_link_left_in_the_git_folder_opens_nothing() {
    let tmp = format!("/tmp/omk-git-link-{}", std::process::id());
    std::fs::write(&tmp, "body").unwrap();
    let tmp = tmp.as_str();
    for (name, to, file) in [
        ("config.worktree", "../../private.txt", ""),
        ("config.worktree", "~/Documents/private.txt", ""),
        ("config.worktree", "~/Documents/repo/.git/HEAD", ""),
        ("config.worktree", "~/.ssh/id_ed25519", ""),
        ("config.worktree", tmp, ""),
        ("commondir", "../../../.openmake/online/llm/.env", ""),
        ("hooks", "../..", "/private.txt"),
        ("hooks", "~/.openmake/online", "/llm/.env"),
        ("worktrees", "../..", "/private.txt"),
        ("worktrees", "~/.openmake/online", "/llm/.env"),
    ] {
        let home = Home::new();
        let Some((confined, _)) = pair(&home, &home.root()) else {
            return;
        };
        let what = format!("{name} -> {to}");
        let to = to.replace('~', &home.0);
        let link = home.at(&format!("Documents/repo/.git/{name}"));
        let _ = std::fs::remove_dir_all(&link);
        assert_eq!(
            confined.stdout(&format!("ln -s '{to}' .git/{name} && echo ran")),
            "ran\n"
        );
        let real = std::fs::read_to_string(format!("{link}{file}")).unwrap();
        // 대조 — 이 PC 에서는 읽힌다.
        assert!(!real.is_empty(), "{what}");
        let again = Bridge::new(&home, &home.root(), false, EXEC_TIMEOUT_MS);
        assert!(works(&again), "{what}");
        for b in [&confined, &again] {
            let text = b.stdout(&format!("cat '.git/{name}{file}'; echo; echo ran"));
            assert!(text.ends_with("\nran\n"), "{what} {text}");
            assert!(!text.contains("body"), "{what} {text}");
        }
    }
    std::fs::remove_file(tmp).unwrap();
}

/// 훅 폴더가 저장소 안의 다른 폴더로 가는 링크면 그 폴더가 읽기 전용이다.
#[test]
fn linked_hooks_inside_the_folder_are_read_only() {
    for to in ["../githooks", "~/Documents/repo/githooks"] {
        let home = Home::new();
        let hooks = home.at("Documents/repo/.git/hooks");
        std::fs::remove_dir_all(&hooks).unwrap();
        std::fs::create_dir_all(home.at("Documents/repo/githooks")).unwrap();
        std::os::unix::fs::symlink(to.replace('~', &home.0), &hooks).unwrap();
        let Some((confined, free)) = pair(&home, &home.root()) else {
            return;
        };
        let plant = "echo x > githooks/pre-push && printf ok";
        assert_eq!(confined.stdout(plant), "", "{to}");
        assert_eq!(confined.stdout("echo x > other && printf ok"), "ok", "{to}");
        assert_eq!(free.stdout(plant), "ok", "{to}");
    }
}

/// `/tmp` 는 명령 사이에 남되 이 PC 의 `/tmp` 가 아니다 — 거기 있는 소켓에 닿지 못한다.
#[test]
fn tmp_is_its_own_and_lasts() {
    let home = Home::new();
    let Some((confined, free)) = pair(&home, &home.root()) else {
        return;
    };
    let sock = format!("/tmp/omk-ls-{}.sock", std::process::id());
    let _ = std::fs::remove_file(&sock);
    let _server = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let look = format!("test -S {sock} && echo seen");
    let seen = (confined.stdout(&look), free.stdout(&look));
    std::fs::remove_file(&sock).unwrap();
    assert_eq!(seen, (String::new(), "seen\n".to_owned()));
    confined.exec("echo kept > /tmp/k");
    assert_eq!(confined.stdout("cat /tmp/k"), "kept\n");
    assert_eq!(
        confined.stdout("ls -d /run/docker.sock /run/user /run/dbus 2>/dev/null"),
        ""
    );
}

/// 캐시 안의 임시 폴더를 비밀 폴더로 가는 심링크로 바꿔 두어도 다음 명령에 드러나지 않는다.
#[test]
fn a_link_left_in_the_cache_opens_nothing() {
    let home = Home::new();
    let Some((confined, _)) = pair(&home, &home.root()) else {
        return;
    };
    // setuid 로 설치된 bwrap 은 로더가 `TMPDIR` 을 지운다 — 캐시의 자리는 다른 변수로 안다.
    let tmp = format!("{}/tmp", cache_of(&confined));
    let linked = confined.stdout(&format!(
        "rm -rf '{tmp}' && ln -s '{}' '{tmp}' && echo linked",
        home.at(".ssh")
    ));
    assert_eq!(linked, "linked\n");
    assert_eq!(
        confined.stdout(&format!(
            "cat '{tmp}/id_ed25519' /tmp/id_ed25519 2>/dev/null"
        )),
        ""
    );
}

/// 같은 사용자의 다른 프로세스를 거쳐 나가지 못한다.
#[test]
fn other_processes_are_not_a_way_out() {
    let home = Home::new();
    let Some((confined, free)) = pair(&home, &home.root()) else {
        return;
    };
    let pid = std::process::id();
    let look = format!(
        "cat '/proc/{pid}/root{}' 2>/dev/null; readlink /proc/{pid}/cwd",
        home.at(".ssh/id_ed25519")
    );
    assert_eq!(confined.stdout(&look), "");
    assert!(free.stdout(&look).starts_with("body"));
}

/// 뒤에 띄운 것은 명령이 끝나도 산다 — 개발 서버를 띄우고 다음 명령에서 쓴다.
#[test]
fn a_background_process_outlives_its_command() {
    let home = Home::new();
    let Some((confined, _)) = pair(&home, &home.root()) else {
        return;
    };
    let pid: u32 = confined
        .stdout("sleep 30 >/dev/null 2>&1 & echo $!")
        .trim()
        .parse()
        .unwrap();
    assert!(alive(pid));
    let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
}

/// 시간이 초과됐다고 답한 명령은 뒤에서 계속 돌지 않는다 — 셸도, 셸이 띄운 것도.
#[test]
fn a_command_that_timed_out_is_gone() {
    let home = Home::new();
    let confined = Bridge::new(&home, &home.root(), false, 1500);
    if !works(&confined) {
        println!("SKIP(bwrap): 이 PC 에서 bwrap 이 돌지 않는다");
        return;
    }
    let r = confined.exec("sleep 60 & echo $$ $! > pid; wait");
    assert_eq!(r["timedOut"], true, "{r}");
    let pids = std::fs::read_to_string(home.at("Documents/repo/pid")).unwrap();
    let pids: Vec<u32> = pids
        .split_whitespace()
        .map(|p| p.parse().unwrap())
        .collect();
    assert_eq!(pids.len(), 2);
    assert_eq!(pids.iter().map(|p| dies(*p)).collect::<Vec<_>>(), [true; 2]);
}

/// bwrap 만 끝나도 안의 셸이 끝난다. AppArmor 가 exec 에서 라벨을 바꾸는 PC(Ubuntu)는 bwrap 이 건 부모 종료 신호를 잃으므로, 그 프로파일이 없는
/// PC 에서도 신호를 지워 같은 상태를 만들어 본다. 신호를 다시 거는 앞말을 빼면 살아남는 것이 대조다.
#[test]
fn the_shell_ends_with_bwrap_even_when_its_death_signal_was_lost() {
    let home = Home::new();
    let Some((confined, _)) = pair(&home, &home.root()) else {
        return;
    };
    let root = home.root();
    let cache = home.at(".openmake/exec-cache/k");
    let git = format!("{root}/.git");
    let spec = LinuxSandboxSpec {
        root: root.clone(),
        protect: vec![GitPaths {
            git_dir: git.clone(),
            common_dir: git,
        }],
        home: home.0.clone(),
        cache,
    };
    drop(confined);
    let bwrap = runtime().block_on(linux_sandbox::find(spec)).unwrap();
    let args = bwrap.args(&root).unwrap();
    let end = args.iter().position(|a| a == "--").unwrap() + 1;
    let (mounts, again) = args.split_at(end);
    assert!(
        again.iter().any(|a| a == "--pdeathsig"),
        "이 PC 에 --pdeathsig 를 아는 setpriv 가 없다: {again:?}"
    );
    let lost = [&again[0], "--pdeathsig", "clear", "--"].map(str::to_owned);
    let ends = |middle: &[&[String]]| {
        let mut child = Command::new(&bwrap.bin)
            .args(mounts)
            .args(middle.concat())
            .args(["/bin/sh", "-c", "echo $$; while :; do sleep 0.05; done"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        dies(line.trim().parse().unwrap())
    };
    assert!(ends(&[again]));
    assert!(ends(&[&lost, again]));
    assert!(!ends(&[&lost]), "대조: 신호를 지우면 살아남아야 한다");
}

/// bwrap 이 없거나 배포판이 막았으면 가두지 않고 돌되, 묻는 쪽에 그렇다고 알린다(CLI·앱의 "격리 없이 실행됩니다").
#[test]
fn without_bwrap_the_command_runs_and_the_question_says_so() {
    let home = Home::new();
    let b = Bridge::new(&home, &home.root(), false, EXEC_TIMEOUT_MS);
    if works(&b) {
        println!("SKIP(no-bwrap): 이 PC 에서 bwrap 이 돈다");
        return;
    }
    let r = b.exec("echo ran; cat ../private.txt");
    assert_eq!(
        (&r["exitCode"], &r["stdout"]),
        (&json!(0), &json!("ran\nbody"))
    );
    assert_eq!(*b.asked.lock().unwrap(), [false]);
}

/// 서버들의 폴더(`~/.openmake/mcp`)는 가둘 때만 쓴다 — bwrap 이 돌지 않는 PC 에서 그것을 못 만든다고 MCP 서버를 거절하면 안 된다. bwrap 이 돌면
/// 가두지 않은 채 띄우지 않고 거절한다.
#[test]
fn without_bwrap_a_folder_that_cannot_be_made_does_not_stop_the_servers() {
    let home = Home::new();
    let detect = || {
        runtime().block_on(ServerSandbox::detect(
            &home.root(),
            &[("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
            Platform::Linux,
            &home.0,
            &home.at(".openmake"),
            15_000,
        ))
    };
    let works = as_pinned(detect().unwrap().is_some());
    let servers = home.at(".openmake/mcp");
    let _ = std::fs::remove_dir(&servers);
    std::os::unix::fs::symlink(home.root(), &servers).unwrap();
    match detect() {
        Ok(None) => assert!(!works, "bwrap 이 도는데 가두지 않고 띄운다"),
        Err(e) => assert!(works && e.contains("링크"), "{e}"),
        Ok(Some(_)) => panic!("링크를 전용 폴더로 받았다"),
    }
}

/// 받은 서버는 띄울 때 열려 있던 소켓 파일을 보지 못한다. 사용자의 서버는 전과 같다. 띄운 뒤에 생긴 것은 막지 못한다.
#[test]
fn a_received_server_does_not_see_sockets_that_were_open() {
    use std::os::unix::net::UnixListener;
    let home = Home::new();
    let sandbox = runtime().block_on(ServerSandbox::detect(
        &home.root(),
        &[("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
        Platform::Linux,
        &home.0,
        &home.at(".openmake"),
        15_000,
    ));
    let sandbox = sandbox.unwrap();
    if !as_pinned(sandbox.is_some()) {
        println!("SKIP(bwrap): 이 PC 에서 bwrap 이 돌지 않는다");
        return;
    }
    let sandbox = sandbox.unwrap();
    // 소켓을 여는 경로는 108자보다 짧아야 하는데 가짜 홈은 더 길 수 있다(CI 의 빌드 폴더) — 홈을 가리키는 짧은 링크로 연다.
    let short = Home(format!("/tmp/omk-so-{}", std::process::id()));
    let _ = std::fs::remove_file(&short.0);
    std::os::unix::fs::symlink(&home.0, &short.0).unwrap();
    let bind = |p: &str| UnixListener::bind(p.replacen(&home.0, &short.0, 1)).unwrap();
    let _open = [home.at("s"), home.at("Documents/repo/s")].map(|p| bind(&p));
    let seen = |received: bool| {
        // 전용 폴더를 만든다.
        sandbox.confine("a", &[], "/", received).unwrap();
        // 다른 창에서 도는 같은 서버가 전용 폴더에 연 것 — 다음에 띄우는 것이 지우고 다시 연다.
        let own = format!("{}/s", sandbox.data_dir("a"));
        let _ = std::fs::remove_file(&own);
        let _own = bind(&own);
        let c = sandbox.confine("a", &[], "/", received).unwrap();
        let _late = bind(&home.at("late"));
        // 작업 폴더에는 그대로 쓴다.
        let script = "for p; do [ -S \"$p\" ] && echo yes || echo no; done; : > new && echo made";
        let files = [
            home.at("s"),
            home.at("Documents/repo/s"),
            home.at("late"),
            own,
        ];
        let out = Command::new(c.bin)
            .args(c.args)
            .args([
                "/bin/sh",
                "-c",
                &format!("cd '{}'; {script}", home.root()),
                "sh",
            ])
            .args(files)
            .output()
            .unwrap();
        std::fs::remove_file(home.at("late")).unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(seen(false), "yes\nyes\nyes\nyes\nmade\n");
    assert_eq!(seen(true), "no\nno\nyes\nyes\nmade\n");
}

/// 계속 도는 명령도 `exec` 처럼 갇히고, 멈추거나 버리면 안의 셸과 손자까지 끝난다. 안쪽은 다른 세션이라 멈출 때 `grace` 를 기다리지 않는다.
#[test]
fn a_long_command_is_confined_and_ends_with_its_handle() {
    let home = Home::new();
    let Some((confined, free)) = pair(&home, &home.root()) else {
        return;
    };
    let secret = home.at(".ssh/id_ed25519");
    // 차단 목록은 스크립트 안을 모른다 — 막는 것이 샌드박스임을 본다.
    let script = format!("cat '{secret}'; echo; sleep 60 & echo $$ $!. ; wait");
    std::fs::write(home.at("Documents/repo/run.sh"), script).unwrap();
    let grace = Duration::from_secs(20);
    for (b, open, stop) in [
        (&confined, false, true),
        (&confined, false, false),
        (&free, true, true),
    ] {
        runtime().block_on(async {
            let mut child = b.core.start_long("sh ./run.sh").await.unwrap();
            for _ in 0..400 {
                if child.tail().contains(".\n") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let tail = child.tail();
            assert_eq!(tail.contains("body"), open, "{tail}");
            let last = tail.trim_end().trim_end_matches('.').lines().last();
            let pids: Vec<u32> = last
                .unwrap()
                .split_whitespace()
                .map(|p| p.parse().unwrap())
                .collect();
            assert_eq!(pids.len(), 2, "{tail}");
            if stop {
                let t = std::time::Instant::now();
                child.stop(grace).await;
                assert!(t.elapsed() < grace / 2, "{:?}", t.elapsed());
                assert!(child.exited().is_some());
            }
            drop(child);
            assert_eq!(pids.iter().map(|p| dies(*p)).collect::<Vec<_>>(), [true; 2]);
        });
    }
}
