//! Windows 전용 — 경로 스코프의 탈출 사례와 자식 종료(지시서 4-A). TS 코어의 Windows 동작이 기준이다.
//!
//! - 스코프(TS `scope.ts`): 어휘 검사는 `path.win32` 글자 비교, 그다음 존재하는 최근접 조상을 커널 realpath(`\\?\` 를 뗀 글자)로
//!   풀어 폴더 안인지 본다. junction·디렉터리 심링크·8.3 짧은 이름은 realpath 가 디스크의 긴 이름으로 풀고, 대소문자만 다른
//!   경로는 글자로 견준다(대소문자를 가리지 않는 파일 시스템이어도 어휘 검사는 TS 처럼 글자 그대로다).
//! - 자식 종료: 시간 초과로 끊은 명령은 자손까지 끝난다(`taskkill /T /F`).
//! - 삭제: 폴더 링크(junction·디렉터리 심링크)는 링크만 지운다(TS `fsp.rm` — libuv 의 lstat 은 둘 다 링크로 본다).
//! - exec 셸: `cmd.exe /d /s /c <명령>` 에 명령 글자를 따옴표·이스케이프 없이 넘긴다(Node `windowsVerbatimArguments`).
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::os::windows::fs::{symlink_dir, symlink_file};
use std::os::windows::process::CommandExt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use omk_bridge_core::closed::Closed;
use omk_bridge_core::fs_kinds;
use omk_bridge_core::git_trust::GitGuard;
use omk_bridge_core::proc::{ProcEnd, ProcSpec, Stderr, Stdin, run};
use omk_bridge_core::realpath;
use omk_bridge_core::scope::safe_from;

static SEQ: AtomicU32 = AtomicU32::new(0);

/// 임시 폴더 — realpath(긴 이름·디스크 대소문자, `\\?\` 없음)로 잡는다. 러너의 `%TEMP%` 는 `RUNNER~1` 같은 짧은 이름이다.
struct Tmp(String);

impl Tmp {
    fn new() -> Tmp {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let raw = std::env::temp_dir().join(format!("omk-win-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&raw).unwrap();
        Tmp(realpath::native(&raw).unwrap())
    }

    fn join(&self, rel: &str) -> String {
        format!("{}\\{rel}", self.0)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        // junction 은 remove_dir_all 이 링크만 지운다(대상은 남는다).
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn system_root() -> String {
    std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_owned())
}

fn cmd_exe() -> String {
    format!("{}\\System32\\cmd.exe", system_root())
}

/// `cmd /d /c <line>` 을 글자 그대로 넘겨 돌리고 stdout 을 돌려준다(시험 준비용).
fn cmd(line: &str) -> String {
    let out = std::process::Command::new(cmd_exe())
        .raw_arg("/d")
        .raw_arg("/c")
        .raw_arg(line)
        .output()
        .unwrap();
    assert!(out.status.success(), "cmd 실패: {line}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn junction(link: &str, target: &str) {
    cmd(&format!("mklink /J \"{link}\" \"{target}\""));
}

/// 8.3 짧은 이름(`%~sI`). 볼륨에서 짧은 이름 만들기가 꺼져 있으면 긴 이름 그대로 나온다.
fn short_name(path: &str) -> String {
    cmd(&format!("for %I in (\"{path}\") do @echo %~sI"))
}

/// 폴더 밖(형제 폴더)에 비밀 파일을 두고, 폴더 안에 그쪽을 가리키는 junction 을 만든다.
fn setup_out_junction(t: &Tmp, link_name: &str) -> String {
    std::fs::create_dir_all(t.join("root")).unwrap();
    std::fs::create_dir_all(t.join("out")).unwrap();
    std::fs::write(t.join("out\\secret.txt"), "s").unwrap();
    junction(&t.join(&format!("root\\{link_name}")), &t.join("out"));
    t.join("root")
}

const ESCAPE: &str = "심링크 스코프 탈출 거부";
const OUTSIDE: &str = "폴더 스코프 밖 경로 거부";

fn refused(r: Result<String, String>, why: &str) {
    match r {
        Err(e) => assert!(e.starts_with(why), "다른 거부: {e}"),
        Ok(p) => panic!("통과하면 안 된다: {p}"),
    }
}

#[test]
fn realpath_has_no_verbatim_prefix_and_follows_junction() {
    let t = Tmp::new();
    assert!(!t.0.starts_with("\\\\?\\"), "{}", t.0);
    let root = setup_out_junction(&t, "j");
    assert_eq!(
        realpath::native(format!("{root}\\j")).unwrap(),
        t.join("out")
    );
    assert_eq!(
        realpath::native(format!("{root}\\j\\secret.txt")).unwrap(),
        t.join("out\\secret.txt")
    );
}

#[test]
fn junction_out_of_folder_is_refused() {
    let t = Tmp::new();
    let root = setup_out_junction(&t, "j");
    // 있는 파일, 없는 파일(최근접 조상 = junction), junction 자체
    refused(safe_from(&root, Some("j\\secret.txt")), ESCAPE);
    refused(safe_from(&root, Some("j\\new.txt")), ESCAPE);
    refused(safe_from(&root, Some("j\\a\\b\\new.txt")), ESCAPE);
    refused(safe_from(&root, Some("j")), ESCAPE);
    // `/` 구분자도 같다(path.win32 는 둘 다 구분자)
    refused(safe_from(&root, Some("j/secret.txt")), ESCAPE);
    // 대소문자만 다른 링크 이름 — 파일 시스템은 같은 junction 을 찾는다
    refused(safe_from(&root, Some("J\\secret.txt")), ESCAPE);
}

#[test]
fn directory_symlink_out_of_folder_is_refused() {
    let t = Tmp::new();
    std::fs::create_dir_all(t.join("root")).unwrap();
    std::fs::create_dir_all(t.join("out")).unwrap();
    std::fs::write(t.join("out\\secret.txt"), "s").unwrap();
    // 심링크는 관리자·개발자 모드가 있어야 만든다(GitHub 러너는 관리자). 못 만들면 이 시험은 볼 것이 없다.
    if std::os::windows::fs::symlink_dir(t.join("out"), t.join("root\\s")).is_err() {
        eprintln!("SKIP: 심링크를 만들 권한이 없다");
        return;
    }
    refused(safe_from(&t.join("root"), Some("s\\secret.txt")), ESCAPE);
    refused(safe_from(&t.join("root"), Some("s\\new.txt")), ESCAPE);
}

#[test]
fn inside_paths_pass_and_keep_lexical_form() {
    let t = Tmp::new();
    std::fs::create_dir_all(t.join("root\\sub")).unwrap();
    std::fs::write(t.join("root\\sub\\f.txt"), "x").unwrap();
    // 폴더 안 junction 은 안이다
    junction(&t.join("root\\inner"), &t.join("root\\sub"));
    let root = t.join("root");
    assert_eq!(
        safe_from(&root, Some("sub\\f.txt")).unwrap(),
        format!("{root}\\sub\\f.txt")
    );
    assert_eq!(
        safe_from(&root, Some("sub/f.txt")).unwrap(),
        format!("{root}\\sub\\f.txt")
    );
    assert_eq!(
        safe_from(&root, Some("inner\\f.txt")).unwrap(),
        format!("{root}\\inner\\f.txt")
    );
    assert_eq!(
        safe_from(&root, Some("sub\\new\\deep.txt")).unwrap(),
        format!("{root}\\sub\\new\\deep.txt")
    );
    // 안쪽 이름의 대소문자만 다르면 — realpath 가 디스크 글자로 풀어 안이다. 돌려주는 값은 어휘 글자 그대로.
    assert_eq!(
        safe_from(&root, Some("SUB\\F.TXT")).unwrap(),
        format!("{root}\\SUB\\F.TXT")
    );
    assert_eq!(safe_from(&root, None).unwrap(), root);
}

#[test]
fn case_only_difference_in_folder_name_is_lexically_outside() {
    let t = Tmp::new();
    std::fs::create_dir_all(t.join("Proj\\sub")).unwrap();
    std::fs::create_dir_all(t.join("Proj-other")).unwrap();
    let root = t.join("Proj");
    // `..\PROJ\…` 는 디스크에서는 같은 폴더지만 글자로는 밖이다 — TS 와 같이 거부(fail-closed).
    refused(safe_from(&root, Some("..\\PROJ\\sub")), OUTSIDE);
    refused(safe_from(&root, Some("..\\proj")), OUTSIDE);
    // 접두어만 같은 형제 폴더
    refused(safe_from(&root, Some("..\\Proj-other")), OUTSIDE);
    // 다른 드라이브·UNC·드라이브 상대 경로
    refused(safe_from(&root, Some("D:\\x")), OUTSIDE);
    refused(safe_from(&root, Some("\\\\server\\share\\x")), OUTSIDE);
    refused(safe_from(&root, Some("\\x")), OUTSIDE);
    // 같은 글자로 돌아오면 안이다
    assert!(safe_from(&root, Some("..\\Proj\\sub")).is_ok());
}

#[test]
fn short_names_resolve_to_long_names() {
    let t = Tmp::new();
    std::fs::create_dir_all(t.join("root\\long-directory-name")).unwrap();
    std::fs::write(t.join("root\\long-directory-name\\f.txt"), "x").unwrap();
    let root = setup_out_junction(&t, "junction-to-outside");
    let long_dir = t.join("root\\long-directory-name");
    let short_dir = short_name(&long_dir);
    let short_link = short_name(&t.join("root\\junction-to-outside"));
    let dir_leaf = short_dir.rsplit('\\').next().unwrap().to_owned();
    let link_leaf = short_link.rsplit('\\').next().unwrap().to_owned();
    if dir_leaf == "long-directory-name" || link_leaf == "junction-to-outside" {
        eprintln!("SKIP: 이 볼륨은 8.3 짧은 이름을 만들지 않는다 ({short_dir})");
        return;
    }
    // 안쪽 폴더의 짧은 이름 — realpath 가 긴 이름으로 풀어 안이다
    assert_eq!(
        realpath::native(&short_dir).unwrap(),
        realpath::native(&long_dir).unwrap()
    );
    assert!(safe_from(&root, Some(&format!("{dir_leaf}\\f.txt"))).is_ok());
    // 밖을 가리키는 junction 의 짧은 이름 — 여전히 밖이다
    refused(
        safe_from(&root, Some(&format!("{link_leaf}\\secret.txt"))),
        ESCAPE,
    );
    refused(
        safe_from(&root, Some(&format!("{link_leaf}\\new.txt"))),
        ESCAPE,
    );
}

/// `delete` — 연결 폴더는 `t` 의 `root`.
fn delete(t: &Tmp, rel: &str) -> Result<(), String> {
    let root = t.join("root");
    let git = GitGuard {
        root: root.clone(),
        dirs: vec![],
    };
    fs_kinds::delete(&root, &root, Some(rel), &git, &Closed::default())
}

fn is_gone(p: &str) -> bool {
    std::fs::symlink_metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// 연결 폴더 안에 링크가 가리킬 폴더(`real`)와 링크를 품을 폴더(`box`)를 만든다. 돌려주는 값은 남아 있어야 하는 파일이다.
fn setup_kept(t: &Tmp) -> String {
    std::fs::create_dir_all(t.join("root\\real")).unwrap();
    std::fs::create_dir_all(t.join("root\\box")).unwrap();
    let kept = t.join("root\\real\\keep.txt");
    std::fs::write(&kept, "keep").unwrap();
    kept
}

#[test]
fn deleting_a_junction_removes_only_the_link() {
    let t = Tmp::new();
    let kept = setup_kept(&t);
    junction(&t.join("root\\link"), &t.join("root\\real"));
    assert_eq!(delete(&t, "link"), Ok(()));
    assert!(is_gone(&t.join("root\\link")));
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "keep");
}

#[test]
fn deleting_a_directory_symlink_removes_only_the_link() {
    let t = Tmp::new();
    let kept = setup_kept(&t);
    symlink_dir(t.join("root\\real"), t.join("root\\link")).unwrap();
    assert_eq!(delete(&t, "link"), Ok(()));
    assert!(is_gone(&t.join("root\\link")));
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "keep");
}

/// 링크를 품은 폴더를 지워도 링크가 가리키는 폴더의 내용은 남는다. 파일 링크도 링크만 지운다.
#[test]
fn deleting_does_not_follow_links() {
    let t = Tmp::new();
    let kept = setup_kept(&t);
    junction(&t.join("root\\box\\junction"), &t.join("root\\real"));
    symlink_dir(t.join("root\\real"), t.join("root\\box\\dir")).unwrap();
    symlink_file(&kept, t.join("root\\box\\file")).unwrap();
    symlink_file(&kept, t.join("root\\file")).unwrap();
    assert_eq!(delete(&t, "file"), Ok(()));
    assert_eq!(delete(&t, "box"), Ok(()));
    assert!(is_gone(&t.join("root\\file")) && is_gone(&t.join("root\\box")));
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "keep");
}

fn shell_spec(command: &str, timeout_ms: u64) -> ProcSpec {
    let env: BTreeMap<String, String> = std::env::vars().collect();
    ProcSpec {
        file: cmd_exe(),
        args: ["/d", "/s", "/c", command].map(str::to_owned).to_vec(),
        cwd: None,
        env,
        timeout_ms,
        max_buffer: 1024 * 1024,
        stdin: Stdin::HeldOpen,
        stderr: Stderr::Capture,
        verbatim: true,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// `windowsVerbatimArguments` — 따옴표가 든 명령이 이스케이프되지 않고 cmd 에 그대로 간다.
#[test]
fn shell_gets_command_verbatim() {
    let out = runtime().block_on(run(shell_spec("echo \"a  b\"", 10_000)));
    assert!(matches!(out.end, ProcEnd::Exited(0)), "{:?}", out.end);
    assert_eq!(out.stdout.trim_end(), "\"a  b\"", "{:?}", out.stdout);
}

fn lines_in(p: &str) -> usize {
    std::fs::read_to_string(p).map_or(0, |s| s.lines().count())
}

/// 시간 초과로 끊으면 자손 트리째 끝난다 — 손자(`start /b` 로 띄운 cmd)가 표식 파일에 더 쓰지 않는다.
#[test]
fn cut_short_kills_the_whole_tree() {
    let t = Tmp::new();
    let mark = t.join("mark.txt");
    let command = format!(
        "start \"\" /b cmd /d /c \"for /l %i in (1,1,300) do @(echo x%i>>\"{mark}\" & ping -n 2 127.0.0.1 >nul)\" & ping -n 120 127.0.0.1 >nul"
    );
    let out = runtime().block_on(run(shell_spec(&command, 2_500)));
    assert!(matches!(out.end, ProcEnd::TimedOut { .. }), "{:?}", out.end);
    std::thread::sleep(Duration::from_millis(1_500));
    let first = lines_in(&mark);
    assert!(first >= 1, "손자가 돌지 않았다");
    std::thread::sleep(Duration::from_millis(3_500));
    let later = lines_in(&mark);
    assert_eq!(first, later, "끊은 뒤에도 손자가 남아 썼다");
}
