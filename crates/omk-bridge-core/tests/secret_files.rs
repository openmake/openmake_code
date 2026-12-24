//! 자격증명 파일의 내용이 서버로 가지 않는다 — TS `secret-files.test.ts`.
//! 종전에는 code_nav 만 걸러, read·list·diff 로는 `.env` 가 그대로 나갔다. 사용자가 확인한 exec(`cat .env`)는 대상이 아니다.
// 심링크와 `cat` 을 쓴다 — Unix 만.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;

use omk_bridge_core::constants::EXEC_TIMEOUT_MS;
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
use omk_bridge_core::msg::BridgeMsg;
use omk_bridge_core::platform::Platform;
use serde_json::{Value, json};
use support::{TmpDir, runner_env, runtime};

const SECRET: &str = "TOP-SECRET-VALUE";
const TASK: &str = "secretf1-1111-2222-3333-444455556666";
const DENIED: &str = "자격증명 파일로 보여 읽지 않습니다(내용이 필요하면 사용자에게 물어보세요): ";

struct Lab {
    tmp: TmpDir,
}

impl Lab {
    fn new(files: &[(&str, &str)]) -> Lab {
        let tmp = TmpDir::new();
        for d in ["home", "root"] {
            std::fs::create_dir_all(tmp.join(d)).unwrap();
        }
        let lab = Lab { tmp };
        for (rel, text) in files {
            lab.put(&format!("root/{rel}"), text);
        }
        lab
    }

    fn put(&self, rel: &str, text: &str) {
        let p = self.tmp.join(rel);
        std::fs::create_dir_all(Path::new(&p).parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.tmp.join("root"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    fn run(&self, m: Value) -> Value {
        let host = ExecHost {
            confirm: Box::new(|_| Box::pin(async { ConfirmAnswer::Yes })),
            env: runner_env(&self.tmp),
            home: self.tmp.join("home"),
            platform: Platform::Darwin,
            sandbox_enabled: false,
            sandbox_profile_dir: self.tmp.join("prof"),
            auto_approve_all: false,
            on_auto_approve_change: None,
            exec_timeout_ms: EXEC_TIMEOUT_MS,
        };
        let opts = BridgeCoreOptions {
            folder: self.tmp.join("root"),
            fs_timeout_ms: 15_000,
            on_task_end: None,
        };
        let core = BridgeCore::new(opts).unwrap().with_exec_host(host);
        let rt = runtime();
        rt.block_on(core.prepare());
        rt.block_on(core.handle_exec(&BridgeMsg::from_json(&m)))
            .to_json()
    }

    fn read(&self, path: &str) -> Value {
        self.run(json!({"kind": "read", "path": path}))
    }
}

fn denied(path: &str) -> Value {
    json!({"ok": false, "error": format!("{DENIED}{path}")})
}

#[test]
fn read_refuses_secret_names_and_passes_templates() {
    let lab = Lab::new(&[
        (".env", SECRET),
        ("sub/server.KEY", SECRET),
        (".env.example", "KEY="),
        ("dir.pem/a.txt", "in"),
    ]);
    assert_eq!(lab.read(".env"), denied(".env"));
    assert_eq!(lab.read("sub/server.KEY"), denied("sub/server.KEY"));
    assert_eq!(
        lab.read(".env.example"),
        json!({"ok": true, "content": "KEY="})
    );
    // 폴더는 자격증명 파일이 아니다 — 종전의 폴더 읽기 실패 그대로.
    let dir = lab.read("dir.pem");
    assert!(
        dir["error"].as_str().unwrap().starts_with("EISDIR: "),
        "{dir}"
    );
}

#[test]
fn read_refuses_secret_through_other_name() {
    let lab = Lab::new(&[(".env", SECRET)]);
    std::os::unix::fs::symlink(".env", lab.tmp.join("root/notes.txt")).unwrap();
    assert_eq!(lab.read("notes.txt"), denied("notes.txt"));
}

#[test]
fn confirmed_exec_is_not_filtered() {
    let lab = Lab::new(&[(".env", SECRET)]);
    let got = lab.run(json!({"kind": "exec", "command": "cat .env"}));
    assert_eq!((&got["ok"], &got["stdout"]), (&json!(true), &json!(SECRET)));
}

#[test]
fn lists_drop_secret_names_and_count_them() {
    let lab = Lab::new(&[
        (".env", SECRET),
        (".env.example", ""),
        ("a.txt", ""),
        ("sub/id_rsa", SECRET),
        ("sub/b.txt", ""),
        ("sub/c.pem", SECRET),
    ]);
    assert_eq!(
        lab.run(json!({"kind": "list", "path": "."})),
        json!({"ok": true, "entries": [".env.example", "a.txt", "sub/"], "skipped": 1})
    );
    assert_eq!(
        lab.run(json!({"kind": "listAll"})),
        json!({"ok": true, "entries": [".env.example", "a.txt", "sub/b.txt"], "skipped": 3})
    );
}

/// 뺀 것이 없으면 필드를 싣지 않는다.
#[test]
fn lists_without_secrets_have_no_field() {
    let lab = Lab::new(&[("a.txt", "")]);
    let want = json!({"ok": true, "entries": ["a.txt"]});
    assert_eq!(lab.run(json!({"kind": "list", "path": "."})), want);
    assert_eq!(lab.run(json!({"kind": "listAll"})), want);
}

/// 고치거나 새로 만들거나 이름을 바꾼 자격증명 파일은 이름과 "내용 생략"만 싣는다.
#[test]
fn diff_omits_secret_contents() {
    let key = "KEY-BODY\n".repeat(20);
    let lab = Lab::new(&[
        ("a.txt", "one\n"),
        ("config/.env", "OLD-SECRET\n"),
        ("id_rsa", &key),
    ]);
    lab.git(&["init", "-q", "-b", "main"]);
    lab.git(&["add", "-A"]);
    lab.git(&["commit", "-qm", "i"]);
    let add = lab.run(json!({"kind": "worktree", "op": "add", "taskId": TASK}));
    let wt = format!("root/{}", add["worktreeRel"].as_str().unwrap());
    lab.put(&format!("{wt}/a.txt"), "two\n");
    lab.put(&format!("{wt}/config/.env"), &format!("{SECRET}\n"));
    lab.put(&format!("{wt}/new.pem"), &format!("{SECRET}\n"));
    lab.put(&format!("{wt}/.env.example"), "KEY=\n");
    std::fs::remove_file(lab.tmp.join(&format!("{wt}/id_rsa"))).unwrap();
    lab.put(&format!("{wt}/plain.txt"), &format!("{key}more\n"));
    let r = lab.run(json!({"kind": "worktree", "op": "diff", "taskId": TASK}));
    let out = r["stdout"].as_str().unwrap();
    assert!(out.contains("+two") && out.contains("+KEY="), "{out}");
    assert!(
        !out.contains("SECRET") && !out.contains("KEY-BODY"),
        "{out}"
    );
    for p in ["config/.env", "new.pem", "id_rsa", "plain.txt"] {
        let head = format!("diff --git a/{p} b/{p}\n# 내용 생략 — 자격증명 파일\n");
        assert!(out.contains(&head), "{p}: {out}");
    }
}
