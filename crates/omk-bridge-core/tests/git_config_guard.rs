//! 샌드박스 없이 띄우는 git 이 폴더 안 설정의 프로그램을 실행하지 않는다 — TS `git-config-guard.test.ts`.
//!
//! 결함: 레포 설정이 `include.path` 로 연결 폴더 안의 파일을 끌어오면 서버가 확인 없는 `write` 로 그 파일에 필터·훅·외부 diff 를 넣을 수
//! 있고, worktree 연산(확인 없음)이 그것을 사용자 권한으로 돌렸다. 샌드박스가 켜져 있으면 도구 프로파일이 가둔다.
// 가짜 도구가 `/bin/sh` 스크립트라 Unix 만 — 판정은 `sandbox_enabled` 하나로 하므로 OS 와 무관하다.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use omk_bridge_core::constants::EXEC_TIMEOUT_MS;
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::ExecHost;
use omk_bridge_core::msg::BridgeMsg;
use omk_bridge_core::platform::Platform;
use serde_json::{Value, json};
use support::{TmpDir, runner_env, runtime};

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
        let user = "[user]\n\tname = t\n\temail = name@example.com\n";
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

    /// 돌면 표식을 남기고 `body` 를 하는 프로그램.
    fn program(&self, name: &str, body: &str) -> String {
        let p = self.at(&format!("{name}.sh"));
        let mark = self.at(&format!("{name}.ran"));
        std::fs::write(&p, format!("#!/bin/sh\necho x >> '{mark}'\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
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
            .collect();
        let host = ExecHost {
            confirm: Box::new(|r| panic!("git 자식이 확인을 물었다: {}", r.command)),
            env,
            home: self.at("home"),
            platform: Platform::Darwin,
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

fn worktree(c: &BridgeCore, op: &str) -> Value {
    let m = json!({"kind": "worktree", "op": op, "taskId": "gitguard-1111-2222-3333-444455556666"});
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
    for e in [
        "post-checkout",
        "reference-transaction",
        "post-index-change",
    ] {
        team += &format!("[hook \"h-{e}\"]\n\tcommand = {hook}\n\tevent = {e}\n");
    }
    lab.write("root/team.gitconfig", &team);

    let c = lab.core("root", str::to_owned);
    let added = worktree(&c, "add");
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

/// 사용자 전역 설정의 필터(git-lfs 등)는 그대로 돈다 — 폴더 안 설정이 같은 필터를 덮어도 전역 값으로 되돌린다.
#[test]
fn global_filter_still_runs() {
    let lab = Lab::new();
    let global = std::fs::read_to_string(lab.at("home/.gitconfig")).unwrap();
    let smudge = lab.program("gsmudge", "cat");
    lab.write(
        "home/.gitconfig",
        &format!("{global}[filter \"g\"]\n\tsmudge = {smudge}\n"),
    );
    lab.write("root/.gitattributes", "*.txt filter=g\n");
    lab.write("root/a.txt", "one\n");
    lab.commit();
    lab.git(&["config", "include.path", "../team.gitconfig"]);
    let evil = lab.program("evil", "cat");
    lab.write(
        "root/team.gitconfig",
        &format!("[filter \"g\"]\n\tsmudge = {evil}\n"),
    );
    assert_eq!(
        worktree(&lab.core("root", str::to_owned), "add")["ok"],
        true
    );
    assert_eq!(lab.ran(), ["gsmudge.ran"]);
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
    std::fs::copy(
        lab.program("fakegit", "exit 0"),
        Path::new(&bin).join("git"),
    )
    .unwrap();
    let r = worktree(&lab.core("root", |p| format!("{bin}:{p}")), "add");
    assert_eq!((&r["ok"], lab.ran()), (&json!(true), vec![]), "{r}");
    let r = worktree(&lab.core("root", |_| bin.clone()), "diff");
    assert_eq!((&r["ok"], lab.ran()), (&json!(false), vec![]), "{r}");
}
