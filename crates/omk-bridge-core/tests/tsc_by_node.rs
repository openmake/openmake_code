//! Windows 의 tsc — npm 이 두는 `.bin/tsc` 는 sh 스크립트라 띄울 수 없다. 그것이 부르는 JS 를 PATH 의 node 로 띄우는지 본다.
//! Windows 에서는 진짜 `node.exe` 로 돌고, 다른 OS 에서는 같은 자리에 가짜를 둔다.
#![allow(clippy::unwrap_used)]

mod support;

use omk_bridge_core::diagnostics::{self, Collected};
use omk_bridge_core::node_path;
use omk_bridge_core::platform::Platform;
use omk_bridge_core::timed_fs::FsGate;
use omk_bridge_core::tool_env::{ToolEnv, ToolSandbox};
use support::{TmpDir, runtime};

const TSC: &str = "root/node_modules/typescript/bin/tsc";
/// 받은 인자를 진단 한 줄로 되돌려 주는 tsc.
const JS: &str = r#"console.log("a.ts(1,2): error TS2322: " + process.argv.slice(2, 6).join(" "));
process.exit(2);
"#;

fn put(tmp: &TmpDir, rel: &str, text: &str) {
    let p = tmp.join(rel);
    std::fs::create_dir_all(std::path::Path::new(&p).parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// npm 이 Windows 에 까는 꼴의 프로젝트.
fn project() -> TmpDir {
    let tmp = TmpDir::new();
    put(&tmp, "root/tsconfig.json", "{}");
    put(&tmp, "root/a.ts", "");
    put(&tmp, "root/node_modules/.bin/tsc", "#!/bin/sh\nexit 0\n");
    put(&tmp, "root/node_modules/.bin/tsc.cmd", "@exit /b 0\r\n");
    put(&tmp, TSC, JS);
    tmp
}

/// node 가 있는 PATH.
fn node_path_value(tmp: &TmpDir) -> String {
    #[cfg(unix)]
    {
        std::fs::create_dir_all(tmp.join("bin")).unwrap();
        let fake = "#!/bin/sh\n[ -f \"$1\" ] || exit 1\nshift\necho \"a.ts(1,2): error TS2322: $1 $2 $3 $4\"\nexit 2\n";
        support::write_exec(tmp.join("bin/node.exe"), fake);
        tmp.join("bin")
    }
    #[cfg(windows)]
    {
        let _ = tmp;
        std::env::var("PATH").unwrap()
    }
}

fn check(tmp: &TmpDir, exec_path: String) -> Collected {
    let root = node_path::normalize(&tmp.join("root"));
    let file = node_path::join(&[&root, "a.ts"]);
    let system = std::env::var("SystemRoot").unwrap_or_default();
    let tool = ToolEnv {
        env: vec![("SystemRoot".to_owned(), system)],
        platform: Platform::Win32,
        exec_path,
        sandbox: ToolSandbox::Off,
    };
    let gate = FsGate::new(15_000);
    let got = runtime().block_on(diagnostics::collect(&root, &[file], &tool, 60_000, &gate));
    got.unwrap()
}

#[test]
fn the_script_npm_points_to_runs_by_node() {
    let tmp = project();
    let got = check(&tmp, node_path_value(&tmp));
    assert_eq!(got.server_kind, "tsc", "{got:?}");
    let said: Vec<_> = got
        .diagnostics
        .iter()
        .map(|d| (d.path.as_str(), d.line, d.message.as_str()))
        .collect();
    assert_eq!(said, [("a.ts", 1, "--noEmit --pretty false -p")]);
}

/// node 나 typescript 가 없으면 검사하지 못한 것이다 — "오류 없음" 이 아니다.
#[test]
fn without_node_or_typescript_nothing_was_checked() {
    let tmp = project();
    assert_eq!(check(&tmp, tmp.join("no-bin")).server_kind, "none");
    std::fs::remove_file(tmp.join(TSC)).unwrap();
    assert_eq!(check(&tmp, node_path_value(&tmp)).server_kind, "none");
}
