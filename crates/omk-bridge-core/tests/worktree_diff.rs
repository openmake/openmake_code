//! worktree diff 가 자격증명 파일의 내용을 싣지 않는다 — 이름을 풀 수 없거나 git 두 번 사이에 바뀌어도(보안 점검 F-4, TS
//! `worktree-diff.test.ts`).
//!
//! 종전에는 이름 목록을 UTF-8 글로 읽어, 깨진 바이트가 든 이름의 제외 pathspec 이 맞지 않았다(Linux). 또 이름 조회와 본문 diff 가 git
//! 두 번이라 그 사이 고친 `.env` 가 본문에 실렸다. 깨진 바이트 이름은 macOS 파일시스템에 만들 수 없어, 그런 이름이 든 커밋을 기준점으로 둬
//! "지워짐"으로 본다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use omk_bridge_core::constants::EXEC_TIMEOUT_MS;
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::msg::BridgeMsg;
use serde_json::{Value, json};
use support::{PLATFORM, TmpDir, make_symlink, path_list, real_git, runner_env, runtime, slashed};

const SECRET: &str = "TOP-SECRET-VALUE";
const OMITTED: &str = "# 내용 생략 — 자격증명 파일";
const TASK: &str = "diffcase-1111-2222-3333-444455556666";

struct Lab {
    tmp: TmpDir,
    wt: String,
    /// git 자식의 PATH 맨 앞에 둘 폴더(가짜 git).
    bin: Option<String>,
}

impl Lab {
    /// 커밋 하나로 시작하는 레포와 worktree.
    fn new(files: &[(&str, &str)]) -> Lab {
        let tmp = TmpDir::new();
        std::fs::create_dir_all(tmp.join("home")).unwrap();
        std::fs::create_dir_all(tmp.join("root")).unwrap();
        let mut lab = Lab {
            wt: tmp.join("root"),
            tmp,
            bin: None,
        };
        for (rel, text) in files {
            lab.put(rel, text);
        }
        let root = lab.wt.clone();
        lab.git(&root, &["init", "-q", "-b", "main"], b"");
        // Git for Windows 의 시스템 설정은 줄바꿈을 바꾸고 심링크를 글 파일로 꺼낸다.
        lab.git(&root, &["config", "core.autocrlf", "false"], b"");
        lab.git(&root, &["config", "core.symlinks", "true"], b"");
        lab.git(&root, &["add", "-A"], b"");
        lab.git(&root, &["commit", "-qm", "i"], b"");
        let added = lab.run(json!({"kind": "worktree", "op": "add", "taskId": TASK}));
        lab.wt = format!("{root}/{}", added["worktreeRel"].as_str().unwrap());
        lab
    }

    fn root(&self) -> String {
        self.tmp.join("root")
    }

    /// worktree 안의 파일(만들기 전에는 레포).
    fn put(&self, rel: &str, text: &str) {
        let p = format!("{}/{rel}", self.wt);
        std::fs::create_dir_all(Path::new(&p).parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn git(&self, cwd: &str, args: &[&str], input: &[u8]) -> String {
        let mut child = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=name@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(cwd)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// 지금 커밋에 이 이름(바이트 그대로)의 파일을 더한 커밋을 기준점으로 둔다.
    fn base_with(&self, name: &[u8], text: &str) {
        let root = self.root();
        let line = |s: String| s.trim().to_owned();
        let blob = line(self.git(&root, &["hash-object", "-w", "--stdin"], text.as_bytes()));
        let entry = [format!("100644 {blob}\t").as_bytes(), name, b"\0"].concat();
        self.git(
            &root,
            &["update-index", "--add", "-z", "--index-info"],
            &entry,
        );
        let tree = line(self.git(&root, &["write-tree"], b""));
        let commit = line(self.git(&root, &["commit-tree", &tree, "-m", "b"], b""));
        let meta = line(self.git(&self.wt, &["rev-parse", "--absolute-git-dir"], b""));
        std::fs::write(format!("{meta}/omk-base"), commit).unwrap();
    }

    fn run(&self, m: Value) -> Value {
        let mut env = runner_env(&self.tmp);
        if let Some(bin) = &self.bin {
            let path = env.iter_mut().find(|(k, _)| k == "PATH").unwrap();
            path.1 = path_list(&[bin, &path.1]);
        }
        let host = ExecHost {
            confirm: Box::new(|_| Box::pin(async { ConfirmAnswer::Yes })),
            env,
            home: self.tmp.join("home"),
            platform: PLATFORM,
            sandbox_enabled: false,
            sandbox_profile_dir: self.tmp.join("prof"),
            auto_approve_all: false,
            on_auto_approve_change: None,
            exec_timeout_ms: EXEC_TIMEOUT_MS,
        };
        let opts = BridgeCoreOptions {
            folder: self.root(),
            fs_timeout_ms: 15_000,
            on_task_end: None,
        };
        let core = BridgeCore::new(opts).unwrap().with_exec_host(host);
        let rt = runtime();
        rt.block_on(core.prepare());
        rt.block_on(core.handle_exec(&BridgeMsg::from_json(&m)))
            .to_json()
    }

    fn diff(&self) -> String {
        let r = self.run(json!({"kind": "worktree", "op": "diff", "taskId": TASK}));
        assert_eq!(r["ok"], true, "{r}");
        r["stdout"].as_str().unwrap().to_owned()
    }
}

#[test]
fn env_in_folder_with_broken_bytes_is_omitted() {
    for quote in ["true", "false"] {
        let lab = Lab::new(&[("a.txt", "one\n")]);
        lab.git(&lab.root(), &["config", "core.quotePath", quote], b"");
        lab.base_with(b"\xff/.env", &format!("{SECRET}\n"));
        let out = lab.diff();
        assert!(!out.contains(SECRET), "quotePath={quote}: {out}");
        assert!(out.contains(OMITTED), "quotePath={quote}: {out}");
    }
}

#[test]
fn plain_file_with_broken_bytes_keeps_its_body() {
    let lab = Lab::new(&[("a.txt", "one\n")]);
    lab.base_with(b"\xff/plain.txt", "body\n");
    assert!(lab.diff().contains("-body"));
}

/// git 이 이름을 본 뒤 고친 `.env` 의 내용이 실리지 않는다 — 첫 `diff` 가 끝난 직후 고치는 가짜 git 으로 흉내 낸다.
#[test]
fn env_changed_after_git_listed_names_is_not_sent() {
    let mut lab = Lab::new(&[("a.txt", "one\n"), (".env", "OLD\n")]);
    lab.put("a.txt", "two\n");
    let real = real_git();
    let (bin, flag) = (lab.tmp.join("bin"), slashed(&lab.tmp.join("changed")));
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\n'{real}' \"$@\"; code=$?\nfor a; do\n  if [ \"$a\" = diff ] && [ ! -e '{flag}' ]; then : > '{flag}'; echo {SECRET} > '{}/.env'; fi\ndone\nexit $code\n",
        slashed(&lab.wt)
    );
    support::write_exec(format!("{bin}/git"), script);
    lab.bin = Some(bin);
    let out = lab.diff();
    assert!(Path::new(&flag).exists(), "가짜 git 이 고치지 않았다");
    assert!(out.contains("+two") && !out.contains(SECRET), "{out}");
}

#[test]
fn user_diff_settings_do_not_hide_secrets_from_the_filter() {
    for (key, value) in [
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
        ("color.diff", "always"),
        ("diff.srcPrefix", "x/"),
    ] {
        let lab = Lab::new(&[("a.txt", "one\n"), ("sub/.env", "OLD\n")]);
        lab.git(&lab.root(), &["config", key, value], b"");
        lab.put("a.txt", "two\n");
        lab.put("sub/.env", &format!("{SECRET}\n"));
        let out = lab.diff();
        let head = format!("diff --git a/sub/.env b/sub/.env\n{OMITTED}\n");
        assert!(out.contains("+two") && out.contains(&head), "{key}: {out}");
        assert!(
            !out.contains("SECRET") && !out.contains("OLD"),
            "{key}: {out}"
        );
    }
}

/// 자격증명 파일이 없으면 git 이 낸 글 그대로다 — 까다로운 이름·이름 바꾸기·종류 바뀜·diff 머리를 흉내 낸 내용.
#[test]
fn without_secrets_git_output_is_untouched() {
    let names = [
        "x b/x",
        "한글 이름.txt",
        "q\"uote.txt",
        "tab\there.txt",
        "line\nbreak.txt",
    ];
    // Windows 가 만들 수 없는 이름은 뺀다.
    let names = names
        .into_iter()
        .filter(|n| cfg!(unix) || !n.contains(['"', '\t', '\n']));
    let same = "same\n".repeat(20);
    let mut files: Vec<(&str, &str)> = names.clone().map(|n| (n, "one\n")).collect();
    files.extend([
        ("move.txt", same.as_str()),
        ("kind.txt", "k\n"),
        ("gone.txt", "g\n"),
        ("run.sh", "r\n"),
        ("bin", "a\0b"),
    ]);
    let lab = Lab::new(&files);
    let at = |p: &str| format!("{}/{p}", lab.wt);
    for n in names {
        lab.put(
            n,
            "two\rdiff --git a/.env b/.env\r\ndiff --git a/.env b/.env\n",
        );
    }
    std::fs::rename(at("move.txt"), at("moved to.txt")).unwrap();
    std::fs::remove_file(at("kind.txt")).unwrap();
    make_symlink("run.sh", &at("kind.txt"));
    std::fs::remove_file(at("gone.txt")).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(
        at("run.sh"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    lab.put("bin", "a\0c");
    lab.put("new file.txt", "n");
    let out = lab.diff();
    assert!(out.contains("rename to moved to.txt"), "{out}");
    let head = lab.git(&lab.root(), &["rev-parse", "HEAD"], b"");
    assert_eq!(out, lab.git(&lab.wt, &["diff", head.trim()], b""));
}
