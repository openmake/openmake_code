//! 통합 테스트 공용 — 임시 폴더, fixture `setup`, 런타임.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use omk_bridge_core::platform::{Platform, path_list_separator};
use serde_json::Value;

pub mod browser;
pub mod browser_fs;
pub mod browser_lab;
pub mod flow_hooks;
pub mod real_chrome;

/// 이 기기에서 코어에 알리는 플랫폼 — Linux 도 macOS 로 본다(샌드박스를 끈 시험의 판정은 같다).
pub const PLATFORM: Platform = if cfg!(windows) {
    Platform::Win32
} else {
    Platform::Darwin
};

static SEQ: AtomicUsize = AtomicUsize::new(0);

/// 사례마다 새로 만드는 임시 폴더. `path` 는 realpath 다(macOS 의 임시 폴더는 `/private` 아래 심링크 경로).
/// 테스트가 실패해도 `Drop` 이 지운다.
pub struct TmpDir {
    pub path: String,
}

impl TmpDir {
    pub fn new() -> TmpDir {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        // 샌드박스 안의 자식(가짜 도구)도 쓰는 자리 — exec 프로파일은 사용자 임시 폴더(TMPDIR)를 이름 몇 개만 남기고 닫는다.
        let base = if cfg!(target_os = "macos") {
            "/private/tmp".into()
        } else {
            std::env::temp_dir()
        };
        let raw = base.join(format!("omk-conformance-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&raw).unwrap();
        let path = omk_bridge_core::realpath::native(&raw).unwrap();
        TmpDir { path }
    }

    pub fn join(&self, rel: &str) -> String {
        format!("{}/{rel}", self.path)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        // 지우다 실패해도 panic 하지 않는다 — 원래 실패를 가리지 않게.
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// 값 안의 모든 문자열에서 `{{TMP}}` 를 바꾼다.
pub fn fill_tmp(v: &Value, tmp: &str) -> Value {
    match v {
        Value::String(s) => Value::String(s.replace("{{TMP}}", tmp)),
        Value::Array(a) => Value::Array(a.iter().map(|x| fill_tmp(x, tmp)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), fill_tmp(x, tmp)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// 곧 띄울 실행 파일을 쓴다(0755). 딴 프로세스에게 쓰게 한다 — 이 프로세스가 쓰기용으로 열면, 그 순간 옆 시험이 띄운 자식이 exec 할 때까지
/// 그 fd 를 쥐고 있어 다 쓴 뒤에도 Linux 가 실행을 거절한다(ETXTBSY). 글은 인자로 넘긴다 — 파이프도 옆의 자식이 물려받을 수 있다.
#[cfg(unix)]
pub fn write_exec(path: impl AsRef<Path>, text: impl AsRef<str>) {
    let status = std::process::Command::new("/bin/sh")
        .args(["-c", r#"printf %s "$2" > "$1" && chmod 755 "$1""#, "sh"])
        .arg(path.as_ref())
        .arg(text.as_ref())
        .status()
        .unwrap();
    assert!(status.success(), "{}: {status}", path.as_ref().display());
}

/// 위와 같다. Windows 는 스크립트를 띄우지 못해 옆에 `<이름>.exe` 를 둔다. git 이 셸로 띄우는 것(필터·훅)은 스크립트를 그대로 쓴다.
#[cfg(windows)]
pub fn write_exec(path: impl AsRef<Path>, text: impl AsRef<str>) {
    let path = path.as_ref().to_str().unwrap();
    std::fs::write(path, text.as_ref()).unwrap();
    let git = real_git();
    let shell = Path::new(&git)
        .ancestors()
        .map(|d| d.join("bin/sh.exe"))
        .find(|p| p.is_file())
        .unwrap();
    write_launcher(path, shell.to_str().unwrap());
}

/// 스크립트 `path` 를 `shell` 로 돌리는 `<path>.exe`(`launcher.rs`).
pub fn write_launcher(path: &str, shell: &str) {
    std::fs::copy(env!("CARGO_BIN_EXE_omk-fake-exe"), format!("{path}.exe")).unwrap();
    std::fs::write(format!("{path}.shell"), shell).unwrap();
}

/// 스크립트와 git 설정에 적는 경로 — 둘 다 `\\` 를 이스케이프로 읽는다.
pub fn slashed(p: &str) -> String {
    if cfg!(windows) {
        p.replace('\\', "/")
    } else {
        p.to_owned()
    }
}

/// PATH 하나로 잇는다.
pub fn path_list(dirs: &[&str]) -> String {
    dirs.join(path_list_separator(PLATFORM))
}

/// 이 PC 의 git([`slashed`]).
pub fn real_git() -> String {
    let path = std::env::var_os("PATH").unwrap();
    let git = std::env::split_paths(&path)
        .map(|d| d.join(format!("git{}", std::env::consts::EXE_SUFFIX)))
        .find(|p| p.is_file())
        .unwrap();
    slashed(git.to_str().unwrap())
}

fn mkparent(p: &str) {
    if let Some(parent) = Path::new(p).parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
}

/// `{"symlink", "target"}` — target 은 `{{TMP}}` 를 채워 그대로 링크에 적는다(상대 target 가능).
fn symlink(tmp: &TmpDir, s: &Value) {
    let target = s["target"].as_str().unwrap().replace("{{TMP}}", &tmp.path);
    make_symlink(&target, &tmp.join(s["symlink"].as_str().unwrap()));
}

/// Windows 의 심링크 — 대상(링크 폴더 기준으로 푼 것)이 폴더면 폴더 링크, 아니면(없는 대상 포함) 파일 링크. 대상의 `/` 는 `\\` 로
/// 바꿔 적는다(링크 대상은 Win32 경로 변환을 거치지 않는다). 만들려면 관리자·개발자 모드가 필요하다(GitHub 러너는 관리자).
#[cfg(windows)]
pub fn make_symlink(target: &str, link: &str) {
    let target = target.replace('/', "\\");
    let t = std::path::Path::new(&target);
    let resolved = if t.is_absolute() {
        t.to_path_buf()
    } else {
        std::path::Path::new(link).parent().unwrap().join(t)
    };
    if resolved.is_dir() {
        std::os::windows::fs::symlink_dir(&target, link).unwrap();
    } else {
        std::os::windows::fs::symlink_file(&target, link).unwrap();
    }
}

#[cfg(unix)]
pub fn make_symlink(target: &str, link: &str) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// fixture `setup` 을 적힌 순서대로 만든다.
pub fn apply_setup(tmp: &TmpDir, setup: &Value) {
    for s in setup.as_array().expect("setup 배열") {
        if let Some(dir) = s["dir"].as_str() {
            std::fs::create_dir_all(tmp.join(dir)).unwrap();
        } else if s.get("file").is_some() {
            write_file(tmp, s);
        } else if let Some(args) = s.get("git") {
            git_isolated(tmp, args, s["cwd"].as_str().unwrap());
        } else if s.get("symlink").is_some() {
            symlink(tmp, s);
        } else if s.get("many").is_some() {
            let m = &s["many"];
            let dir = tmp.join(m["dir"].as_str().unwrap());
            std::fs::create_dir_all(&dir).unwrap();
            for i in 0..m["count"].as_u64().unwrap() {
                let p = format!("{dir}/{}{i}", m["prefix"].as_str().unwrap());
                match m["kind"].as_str() {
                    Some("dir") => std::fs::create_dir(&p).unwrap(),
                    Some("file") => {
                        std::fs::write(&p, m["content"].as_str().unwrap_or("")).unwrap()
                    }
                    other => panic!("many.kind 를 모름: {other:?}"),
                }
            }
        } else if s.get("fakeTool").is_some() {
            fake_tool(tmp, s);
        } else {
            panic!("모르는 setup: {s}");
        }
    }
}

/// 가짜 도구 스크립트(TS `conformance-tools-support.ts` 와 같은 글자) — 셸 내장 명령과 절대경로만 쓴다. 불릴 때마다
/// `<tmp>/calls/<n>` 에 기록 이름·인자 수·인자·cwd·환경을 남기고 정해 준 stdout·stderr 를 찍은 뒤 끝난다.
#[cfg(windows)]
fn fake_tool(_tmp: &TmpDir, s: &Value) {
    panic!("Windows 판 가짜 도구(.cmd)는 아직 없다: {s}");
}

#[cfg(unix)]
fn fake_tool(tmp: &TmpDir, s: &Value) {
    let t = &tmp.path;
    let record = s["record"].as_str().unwrap();
    std::fs::create_dir_all(tmp.join("tools")).unwrap();
    std::fs::create_dir_all(tmp.join("calls")).unwrap();
    let out = tmp.join(&format!("tools/{record}.stdout"));
    let err = tmp.join(&format!("tools/{record}.stderr"));
    std::fs::write(&out, fill(&s["stdout"], t).as_str().unwrap()).unwrap();
    std::fs::write(&err, fill(&s["stderr"], t).as_str().unwrap()).unwrap();
    let exit = s["exit"].as_i64().unwrap();
    let script = [
        "#!/bin/sh".to_owned(),
        format!("d=\"{t}/calls\""),
        "n=0".to_owned(),
        "while [ -e \"$d/$n\" ]; do n=$((n+1)); done".to_owned(),
        format!("{{ printf '%s\\n' \"{record}\" \"$#\"; for a in \"$@\"; do printf '%s\\n' \"$a\"; done; pwd -P; /usr/bin/env; }} > \"$d/$n\""),
        format!("/bin/cat \"{out}\""),
        format!("/bin/cat \"{err}\" >&2"),
        format!("exit {exit}"),
        String::new(),
    ]
    .join("\n");
    let p = tmp.join(s["fakeTool"].as_str().unwrap());
    mkparent(&p);
    write_exec(&p, script);
}

/// 가짜 도구가 남긴 기록 하나.
pub struct ToolCall {
    pub tool: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: std::collections::BTreeMap<String, String>,
}

/// 기록을 부른 순서대로 읽는다. 폴더가 없으면 빈 목록.
pub fn read_tool_calls(tmp: &TmpDir) -> Vec<ToolCall> {
    let mut out = Vec::new();
    for n in 0.. {
        let Ok(text) = std::fs::read_to_string(tmp.join(&format!("calls/{n}"))) else {
            break;
        };
        let lines: Vec<&str> = text.split('\n').collect();
        let argc: usize = lines[1].parse().unwrap();
        let env = lines[3 + argc..]
            .iter()
            .filter_map(|l| l.split_once('='))
            .filter(|(k, _)| !k.is_empty())
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        out.push(ToolCall {
            tool: lines[0].to_owned(),
            args: lines[2..2 + argc].iter().map(|a| (*a).to_owned()).collect(),
            cwd: lines[2 + argc].to_owned(),
            env,
        });
    }
    out
}

/// 기록을 기대값 모양으로 — envHas 는 있는 키만, envLacks 는 없는 키만 남긴다(맞으면 기대값과 같다).
pub fn tool_calls_view(calls: &[ToolCall], want: &Value) -> Value {
    let want = want.as_array().unwrap();
    let keys = |i: usize, k: &str| -> Vec<String> {
        want.get(i)
            .and_then(|w| w[k].as_array())
            .map(|a| a.iter().map(|x| x.as_str().unwrap().to_owned()).collect())
            .unwrap_or_default()
    };
    Value::Array(
        calls
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let has: Vec<String> = keys(i, "envHas").into_iter().filter(|k| c.env.contains_key(k)).collect();
                let lacks: Vec<String> = keys(i, "envLacks").into_iter().filter(|k| !c.env.contains_key(k)).collect();
                serde_json::json!({"tool": c.tool, "args": c.args, "cwd": c.cwd, "envHas": has, "envLacks": lacks})
            })
            .collect(),
    )
}

/// `many` 로 만든 경로들(`{{TMP}}` 기준 상대경로).
pub fn many_paths(setup: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for s in setup.as_array().unwrap() {
        if let Some(m) = s.get("many") {
            for i in 0..m["count"].as_u64().unwrap() {
                out.push(format!(
                    "{}/{}{i}",
                    m["dir"].as_str().unwrap(),
                    m["prefix"].as_str().unwrap()
                ));
            }
        }
    }
    out
}

/// 테스트 런타임 — 코어는 시간 + I/O 가 켜진 tokio 런타임 안에서 불러야 한다(자식 프로세스).
pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// exec 자식의 호스트 환경 — Windows 는 cmd.exe 를 찾을 값(ComSpec·SystemRoot)이 있어야 한다. Unix 는 사용자의 셸 설정을 읽지 않게 고정한다.
pub fn shell_env(tmp: &TmpDir) -> Vec<(String, String)> {
    if cfg!(windows) {
        return std::env::vars().collect();
    }
    [
        ("PATH", "/usr/bin:/bin"),
        ("HOME", tmp.path.as_str()),
        ("SHELL", "/bin/sh"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .to_vec()
}

/// `{"file": …, "content"|"contentB64"|"repeat": …}` — setup 과 요청이 아닌 단계가 같이 쓴다.
pub fn write_file(tmp: &TmpDir, s: &Value) {
    let p = tmp.join(s["file"].as_str().unwrap());
    mkparent(&p);
    let bytes = if let Some(r) = s.get("repeat") {
        let line = format!("{}\n", r["line"].as_str().unwrap());
        line.repeat(r["count"].as_u64().unwrap() as usize)
            .into_bytes()
    } else {
        match s["contentB64"].as_str() {
            Some(b) => omk_bridge_core::base64_lenient::decode(b),
            None => s["content"].as_str().unwrap_or("").as_bytes().to_vec(),
        }
    };
    std::fs::write(&p, bytes).unwrap();
}

/// 사용자 git 설정·시스템 설정·서명이 끼어들지 않는 git — 작성자·날짜도 고정한다(TS 러너 `gitIsolated` 와 같다).
pub fn git_isolated(tmp: &TmpDir, args: &Value, cwd: &str) -> String {
    let fixed = "2026-01-01T00:00:00+0000";
    let args: Vec<&str> = args
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(&args)
        .current_dir(tmp.join(cwd))
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", tmp.join("home"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .envs([("GIT_AUTHOR_NAME", "t"), ("GIT_COMMITTER_NAME", "t")])
        .envs([
            ("GIT_AUTHOR_EMAIL", "t@example.invalid"),
            ("GIT_COMMITTER_EMAIL", "t@example.invalid"),
        ])
        .envs([("GIT_AUTHOR_DATE", fixed), ("GIT_COMMITTER_DATE", fixed)])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// 요청이 아닌 단계 — 에이전트가 worktree 안에서 한 일을 흉내 낸다. git 의 stdout 을 적었으면 같아야 한다.
pub fn apply_op_step(tmp: &TmpDir, s: &Value, ctx: &str) {
    if let Some(args) = s.get("git") {
        let out = git_isolated(tmp, args, s["cwd"].as_str().unwrap());
        if let Some(want) = s.get("stdout") {
            assert_eq!(out, want.as_str().unwrap(), "{ctx}: git stdout");
        }
    } else if s.get("file").is_some() {
        write_file(tmp, s);
    } else if let Some(p) = s["remove"].as_str() {
        let full = tmp.join(p);
        if std::fs::metadata(&full).is_ok_and(|m| m.is_dir()) {
            std::fs::remove_dir_all(&full).unwrap();
        } else {
            let _ = std::fs::remove_file(&full);
        }
    } else if s.get("symlink").is_some() {
        symlink(tmp, s);
    } else {
        panic!("{ctx}: 모르는 단계 {s}");
    }
}

/// `{{TMP}}`·`{{HOME}}`(= `{{TMP}}/home`)·`{{BIN}}`(= `{{TMP}}/bin`) 를 채운다.
pub fn fill(v: &Value, tmp: &str) -> Value {
    match v {
        Value::String(s) => Value::String(
            s.replace("{{HOME}}", &format!("{tmp}/home"))
                .replace("{{BIN}}", &format!("{tmp}/bin"))
                .replace("{{TMP}}", tmp),
        ),
        Value::Array(a) => Value::Array(a.iter().map(|x| fill(x, tmp)).collect()),
        Value::Object(o) => {
            Value::Object(o.iter().map(|(k, x)| (k.clone(), fill(x, tmp))).collect())
        }
        other => other.clone(),
    }
}

/// 러너가 주는 환경 — 가짜 비밀은 자식에 넘어가지 않는 것만 본다. 자동 승인 훅은 0(꺼짐)으로 심는다.
pub const FAKE_SECRETS: [(&str, &str); 3] = [
    ("OMK_COMPANION_API_KEY", "omk-conformance-secret-1"),
    ("GITHUB_TOKEN", "omk-conformance-secret-2"),
    ("OMK_BRIDGE_AUTO_APPROVE", "0"),
];

pub fn runner_env(tmp: &TmpDir) -> Vec<(String, String)> {
    let mut env = vec![
        ("PATH".to_owned(), std::env::var("PATH").unwrap_or_default()),
        ("HOME".to_owned(), tmp.join("home")),
        ("SHELL".to_owned(), "/bin/sh".to_owned()),
        ("LANG".to_owned(), "C".to_owned()),
    ];
    env.extend(FAKE_SECRETS.map(|(k, v)| (k.to_owned(), v.to_owned())));
    env.extend(system_env());
    env
}

/// Windows 의 프로그램이 도는 데 필요한 값 — 다른 OS 에서는 없다.
pub fn system_env() -> Vec<(String, String)> {
    if !cfg!(windows) {
        return Vec::new();
    }
    [
        "SystemRoot",
        "SystemDrive",
        "ComSpec",
        "PATHEXT",
        "TEMP",
        "TMP",
    ]
    .into_iter()
    .filter_map(|k| Some((k.to_owned(), std::env::var(k).ok()?)))
    .collect()
}

/// 자기 환경·cwd 를 `<tmp>/<name>.env`·`.cwd` 에 남기고 `.out` 의 글자를 찍은 뒤 code 로 끝나는 가짜 실행 파일.
#[cfg(windows)]
pub fn fake_bin(_tmp: &TmpDir, dir: &str, name: &str, _stdout: &str, _code: i64) -> String {
    panic!("Windows 판 가짜 실행 파일(.cmd)은 아직 없다: {dir}/{name}");
}

#[cfg(unix)]
pub fn fake_bin(tmp: &TmpDir, dir: &str, name: &str, stdout: &str, code: i64) -> String {
    let p = tmp.join(&format!("{dir}/{name}"));
    mkparent(&p);
    std::fs::write(tmp.join(&format!("{name}.out")), stdout).unwrap();
    let t = &tmp.path;
    let script = format!(
        "#!/bin/sh\n/usr/bin/env > \"{t}/{name}.env\"\npwd -P > \"{t}/{name}.cwd\"\n/bin/cat \"{t}/{name}.out\"\nexit {code}\n"
    );
    write_exec(&p, script);
    p
}

pub fn child_env(tmp: &TmpDir, name: &str) -> std::collections::BTreeMap<String, String> {
    std::fs::read_to_string(tmp.join(&format!("{name}.env")))
        .unwrap()
        .lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}
