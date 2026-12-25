//! 샌드박스 없이 띄우는 git 이 폴더 안 설정의 프로그램을 실행하지 않는다 — TS `git-config-guard.test.ts`.
//!
//! 결함: 레포 설정이 `include.path` 로 연결 폴더 안의 파일을 끌어오면 서버가 확인 없는 `write` 로 그 파일에 필터·훅·외부 diff 를 넣을 수
//! 있고, worktree 연산(확인 없음)이 그것을 사용자 권한으로 돌렸다. 샌드박스가 켜져 있으면 도구 프로파일이 가둔다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;
use std::process::Command;

use omk_bridge_core::constants::{EXEC_TIMEOUT_MS, GIT_CONFIG_EXPOSED_ERROR};
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::ExecHost;
use omk_bridge_core::msg::BridgeMsg;
use serde_json::{Value, json};
use support::{PLATFORM, TmpDir, path_list, runner_env, runtime, slashed};

/// `root` = 연결 폴더(레포), `home` = 전역 설정, `<이름>.ran` = 그 프로그램이 돌았다는 표식(모두 폴더 밖).
struct Lab {
    tmp: TmpDir,
}

impl Lab {
    fn new() -> Lab {
        let lab = Lab { tmp: TmpDir::new() };
        for d in ["root", "home"] {
            std::fs::create_dir_all(lab.at(d)).unwrap();
        }
        // Git for Windows 의 시스템 설정은 꺼낼 때 줄바꿈을 바꾼다.
        let user = "[user]\n\tname = t\n\temail = name@example.com\n[core]\n\tautocrlf = false\n";
        std::fs::write(lab.at("home/.gitconfig"), user).unwrap();
        lab.git(&["init", "-q", "-b", "main"]);
        lab
    }

    fn at(&self, rel: &str) -> String {
        self.tmp.join(rel)
    }

    fn write(&self, rel: &str, text: &str) {
        std::fs::write(self.at(rel), text).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(self.at("root"))
            .env("HOME", self.at("home"))
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "i"]);
    }

    fn script(&self, name: &str, body: &str) -> String {
        let mark = slashed(&self.at(&format!("{name}.ran")));
        format!("#!/bin/sh\necho x >> '{mark}'\n{body}\n")
    }

    /// 돌면 표식을 남기고 `body` 를 하는 프로그램.
    fn program(&self, name: &str, body: &str) -> String {
        let p = self.at(&format!("{name}.sh"));
        support::write_exec(&p, self.script(name, body));
        slashed(&p)
    }

    fn ran(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.at("."))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.ends_with(".ran"))
            .collect();
        v.sort();
        v
    }

    /// 연결 폴더 `folder` 의 코어(샌드박스 꺼짐). `path` 는 호스트 PATH 를 바꾼다.
    fn core(&self, folder: &str, path: impl Fn(&str) -> String) -> BridgeCore {
        let env = runner_env(&self.tmp)
            .into_iter()
            .map(|(k, v)| match k.as_str() {
                "PATH" => (k, path(&v)),
                "HOME" => (k, self.at("home")),
                _ => (k, v),
            })
            // Windows 의 자식은 HOME 을 받지 않고, git 은 여기서 사용자 설정을 찾는다.
            .chain([("USERPROFILE".to_owned(), self.at("home"))])
            .collect();
        let host = ExecHost {
            confirm: Box::new(|r| panic!("git 자식이 확인을 물었다: {}", r.command)),
            env,
            home: self.at("home"),
            platform: PLATFORM,
            sandbox_enabled: false,
            sandbox_profile_dir: self.at("prof"),
            auto_approve_all: false,
            on_auto_approve_change: None,
            exec_timeout_ms: EXEC_TIMEOUT_MS,
        };
        let c = BridgeCore::new(BridgeCoreOptions {
            folder: self.at(folder),
            fs_timeout_ms: 15_000,
            on_task_end: None,
        })
        .unwrap()
        .with_exec_host(host);
        runtime().block_on(c.prepare());
        c
    }
}

const HOOK_EVENTS: [&str; 3] = [
    "post-checkout",
    "reference-transaction",
    "post-index-change",
];

fn worktree(c: &BridgeCore, op: &str) -> Value {
    worktree_of(c, op, "gitguard-1111-2222-3333-444455556666")
}

fn worktree_of(c: &BridgeCore, op: &str, task: &str) -> Value {
    let m = json!({"kind": "worktree", "op": op, "taskId": task});
    runtime()
        .block_on(c.handle_exec(&BridgeMsg::from_json(&m)))
        .to_json()
}

/// 재현 — 필터·설정 훅·외부 diff·textconv 를 add → diff → remove 어디서도 띄우지 않는다.
#[test]
fn worktree_runs_nothing_from_folder_config() {
    let lab = Lab::new();
    lab.write(
        "root/.gitattributes",
        "*.txt filter=f diff=d\n*.bin diff=tc\n",
    );
    lab.write("root/a.txt", "one\n");
    lab.write("root/b.bin", "bin\n");
    lab.commit();
    // 사용자가 팀 설정을 이렇게 끌어 쓰는 레포 — 서버는 write 로 그 파일을 고친다.
    lab.git(&["config", "include.path", "../team.gitconfig"]);
    let hook = lab.program("hook", "exit 0");
    let mut team = format!(
        "[filter \"f\"]\n\tclean = {}\n\tsmudge = {}\n\tprocess = {}\n\trequired = true\n\
         [diff]\n\texternal = {}\n[diff \"d\"]\n\tcommand = {}\n[diff \"tc\"]\n\ttextconv = {}\n",
        lab.program("clean", "cat"),
        lab.program("smudge", "cat"),
        lab.program("process", "exit 1"),
        lab.program("extdiff", "exit 0"),
        lab.program("dcmd", "exit 0"),
        lab.program("textconv", "cat \"$1\""),
    );
    for e in HOOK_EVENTS {
        team += &format!("[hook \"h-{e}\"]\n\tcommand = {hook}\n\tevent = {e}\n");
    }
    lab.write("root/team.gitconfig", &team);

    let c = lab.core("root", str::to_owned);
    let added = worktree(&c, "add");
    if !can_turn_off() {
        return assert_refused(&lab, &added);
    }
    assert_eq!((&added["ok"], lab.ran()), (&json!(true), vec![]), "{added}");
    let wt = format!("root/{}", added["worktreeRel"].as_str().unwrap());
    lab.write(&format!("{wt}/a.txt"), "two!\n");
    lab.write(&format!("{wt}/b.bin"), "bin2\n");
    let diff = worktree(&c, "diff");
    let text = diff["stdout"].as_str().unwrap();
    assert!(text.contains("+two!") && text.contains("+bin2"), "{text}");
    let kept = worktree(&c, "remove");
    assert_eq!((&kept["ok"], &kept["kept"]), (&json!(true), &json!(true)));
    lab.write(&format!("{wt}/a.txt"), "one\n");
    lab.write(&format!("{wt}/b.bin"), "bin\n");
    let gone = worktree(&c, "remove");
    assert_eq!((&gone["ok"], &gone["kept"]), (&json!(true), &json!(false)));
    assert_eq!(lab.ran(), Vec::<String>::new());
}

/// 이 장비의 git 으로 끌 수 있는가 — 없으면(2.41 미만·2.54) 같은 레포에서 실행하지 않고 거절해야 한다.
fn can_turn_off() -> bool {
    let out = Command::new("git").arg("--version").output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let mut n = text.trim_start_matches("git version ").split('.');
    let mut next = || n.next().unwrap().trim().parse::<u32>().unwrap();
    let v = (next(), next());
    v >= (2, 41) && v != (2, 54)
}

fn assert_refused(lab: &Lab, r: &Value) {
    assert_eq!((&r["ok"], lab.ran()), (&json!(false), vec![]), "{r}");
    let why = r["error"].as_str().unwrap();
    assert!(why.contains(GIT_CONFIG_EXPOSED_ERROR), "{why}");
}

/// `team.gitconfig` 를 끌어 쓰는 레포를 만들고 add → diff → remove 를 지난다. 글은 바이트 그대로 쓴다.
fn through(lab: &Lab, attributes: &[u8], team: &[u8], more: &[u8]) {
    let bytes = |rel: &str, b: &[u8]| std::fs::write(lab.at(rel), b).unwrap();
    bytes("root/.gitattributes", attributes);
    bytes("root/a.txt", b"one\n");
    lab.commit();
    lab.git(&["config", "include.path", "../team.gitconfig"]);
    bytes("root/team.gitconfig", team);
    bytes("root/more", more);
    let c = lab.core("root", str::to_owned);
    let added = worktree(&c, "add");
    if !can_turn_off() {
        return assert_refused(lab, &added);
    }
    assert_eq!((&added["ok"], lab.ran()), (&json!(true), vec![]), "{added}");
    let wt = added["worktreeRel"].as_str().unwrap();
    lab.write(&format!("root/{wt}/a.txt"), "two!\n");
    let diff = worktree(&c, "diff");
    assert!(diff["stdout"].as_str().unwrap().contains("+two!"), "{diff}");
    let kept = worktree(&c, "remove");
    assert_eq!((&kept["ok"], &kept["kept"]), (&json!(true), &json!(true)));
    assert_eq!(lab.ran(), Vec::<String>::new());
}

fn filter(lab: &Lab, name: &[u8]) -> Vec<u8> {
    let (smudge, clean) = (lab.program("smudge", "cat"), lab.program("clean", "cat"));
    let body = format!("\"]\n\tsmudge = {smudge}\n\tclean = {clean}\n");
    [b"[filter \"", name, body.as_bytes()].concat()
}

fn hook(lab: &Lab, name: &[u8]) -> Vec<u8> {
    let mut body = format!("\"]\n\tcommand = {}\n", lab.program("hook", "exit 0"));
    for e in HOOK_EVENTS {
        body += &format!("\tevent = {e}\n");
    }
    [b"[hook \"", name, body.as_bytes()].concat()
}

// 이름을 읽어 `-c` 로 하나씩 끄던 때 새던 것들 — UTF-8 이 아닌 이름은 다른 글자로 읽혀 덮이지 않고, 조건부 설정은 읽을 때와 돌 때 조건이
// 다르다.
#[test]
fn filter_name_that_is_not_utf8() {
    let lab = Lab::new();
    through(&lab, b"*.txt filter=\xff\n", &filter(&lab, b"\xff"), b"");
}

#[test]
fn filter_name_with_an_equals_sign() {
    let lab = Lab::new();
    through(&lab, b"*.txt filter=a=b\n", &filter(&lab, b"a=b"), b"");
}

#[test]
fn hook_name_that_is_not_utf8() {
    let lab = Lab::new();
    through(&lab, b"", &hook(&lab, b"\xff"), b"");
}

#[test]
fn config_that_turns_a_hook_event_back_on() {
    let lab = Lab::new();
    let on = b"[hook \"post-checkout\"]\n\tenabled = true\n";
    through(&lab, b"", &[&hook(&lab, b"h")[..], on].concat(), b"");
}

/// 새 worktree(gitdir)·새 브랜치(onbranch)에서만 켜지는 설정.
#[test]
fn config_that_appears_only_in_the_new_worktree() {
    for cond in ["gitdir:**/worktrees/**", "onbranch:omk-task/**"] {
        let lab = Lab::new();
        let team = format!("[includeIf \"{cond}\"]\n\tpath = more\n");
        let more = [filter(&lab, b"z"), hook(&lab, b"z")].concat();
        through(&lab, b"*.txt filter=z\n", team.as_bytes(), &more);
    }
}

#[test]
fn attributes_file_inside_the_folder() {
    let lab = Lab::new();
    let core = format!(
        "[core]\n\tattributesFile = {}\n",
        slashed(&lab.at("root/more"))
    );
    let team = [core.as_bytes(), &filter(&lab, b"z")].concat();
    through(&lab, b"", &team, b"*.txt filter=z\n");
}

/// 폴더 안 파일을 끌어 쓰지 않으면 사용자의 필터(git-lfs 등)는 그대로 돈다. 끌어 쓰면 그 파일이 아직 없어도 끈다 — 설정을 읽은 뒤에
/// 서버가 채울 수 있다.
#[test]
fn global_filter_runs_unless_the_folder_is_included() {
    let lab = Lab::new();
    let global = std::fs::read_to_string(lab.at("home/.gitconfig")).unwrap();
    lab.write("root/.gitattributes", "*.txt filter=g\n");
    lab.write("root/a.txt", "one\n");
    lab.commit();
    let smudge = lab.program("gsmudge", "cat");
    lab.write(
        "home/.gitconfig",
        &format!("{global}[filter \"g\"]\n\tsmudge = {smudge}\n"),
    );
    let c = lab.core("root", str::to_owned);
    let add = |n: u32| {
        let task = format!("gitgrd{n}x-1111-2222-3333-444455556666");
        worktree_of(&c, "add", &task)
    };
    assert_eq!(add(0)["ok"], true);
    assert_eq!(lab.ran(), ["gsmudge.ran"]);
    std::fs::remove_file(lab.at("gsmudge.ran")).unwrap();
    for (n, key) in [(1, "include.path"), (2, "includeIf.gitdir:/none/.path")] {
        lab.git(&["config", key, "../missing.gitconfig"]);
        let r = add(n);
        assert_eq!(r["ok"], can_turn_off(), "{key}: {r}");
        lab.git(&["config", "--unset", key]);
    }
    assert_eq!(lab.ran(), Vec::<String>::new());
}

/// 레포의 `info/attributes` 가 필터를 정해 두었으면 실행하지 않고 거절한다 — 속성을 비워도 남는 자리다.
#[test]
fn info_attributes_filter_is_refused() {
    let lab = Lab::new();
    lab.write("root/a.txt", "one\n");
    lab.commit();
    std::fs::create_dir_all(lab.at("root/.git/info")).unwrap();
    lab.write("root/.git/info/attributes", "* filter=annex\n");
    let annex = lab.program("annex", "cat");
    lab.git(&["config", "filter.annex.smudge", &annex]);
    lab.git(&["config", "include.path", "../team.gitconfig"]);
    std::fs::write(lab.at("root/team.gitconfig"), filter(&lab, b"annex")).unwrap();
    let r = worktree(&lab.core("root", str::to_owned), "add");
    assert_refused(&lab, &r);
    if can_turn_off() {
        assert!(r["error"].as_str().unwrap().contains("info/attributes"));
    }
}

/// 레포 자신의 config 에 적힌 필터(`git lfs install --local` 등)도 그대로 돈다 — 파일 kind 가 고치지 못하는 자리다. 레포의 하위 폴더를
/// 연결해도 같다(origin 의 상대경로는 작업 트리 맨 위 기준).
#[test]
fn own_config_filter_still_runs() {
    for folder in ["root", "root/sub"] {
        let lab = Lab::new();
        std::fs::create_dir_all(lab.at("root/sub")).unwrap();
        lab.write("root/.gitattributes", "*.txt filter=l\n");
        lab.write("root/sub/a.txt", "one\n");
        lab.commit();
        lab.git(&["config", "filter.l.smudge", &lab.program("local", "cat")]);
        let r = worktree(&lab.core(folder, str::to_owned), "add");
        assert_eq!(
            (&r["ok"], lab.ran()),
            (&json!(true), vec!["local.ran".to_owned()]),
            "{folder}: {r}"
        );
    }
}

/// 부분 클론의 없는 객체를 내려받지 않는다 — 그 내려받기는 레포 설정의 `uploadpack` 을 실행한다.
#[test]
fn partial_clone_is_not_fetched() {
    let lab = Lab::new();
    lab.write("root/z.txt", "z\n");
    lab.commit();
    let blob = lab.git(&["rev-parse", "HEAD:z.txt"]);
    let (dir, name) = blob.trim().split_at(2);
    std::fs::remove_file(lab.at(&format!("root/.git/objects/{dir}/{name}"))).unwrap();
    let up = lab.program("uploadpack", "exit 1");
    let root = lab.at("root");
    for (k, v) in [
        ("core.repositoryformatversion", "1"),
        ("extensions.partialClone", "origin"),
        ("remote.origin.url", root.as_str()),
        ("remote.origin.promisor", "true"),
        ("remote.origin.uploadpack", up.as_str()),
    ] {
        lab.git(&["config", k, v]);
    }
    let r = worktree(&lab.core("root", str::to_owned), "add");
    assert_eq!((&r["ok"], lab.ran()), (&json!(false), vec![]), "{r}");
}

/// 폴더 안의 git 은 PATH 에 절대경로로 있어도(npx 는 `node_modules/.bin` 을 넣는다) 연결 탐지·worktree 어디서도 띄우지 않는다.
#[test]
fn git_inside_the_folder_is_not_picked() {
    let lab = Lab::new();
    lab.write("root/a.txt", "one\n");
    lab.commit();
    let bin = lab.at("root/node_modules/.bin");
    std::fs::create_dir_all(&bin).unwrap();
    support::write_exec(Path::new(&bin).join("git"), lab.script("fakegit", "exit 0"));
    let r = worktree(&lab.core("root", |p| path_list(&[&bin, p])), "add");
    assert_eq!((&r["ok"], lab.ran()), (&json!(true), vec![]), "{r}");
    let r = worktree(&lab.core("root", |_| bin.clone()), "diff");
    assert_eq!((&r["ok"], lab.ran()), (&json!(false), vec![]), "{r}");
}
