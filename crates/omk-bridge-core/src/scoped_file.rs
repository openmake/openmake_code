//! 파일 kind 의 읽기·쓰기·지우기 — **연 뒤에 검증한다**(TS `scoped-file.ts`).
//!
//! 스코프 검사(`scope`)와 실제 FS 호출 사이에 폴더 안의 다른 프로세스(승인된 명령이 띄워 둔 자식 등)가 경로를 심링크로 바꿔치기하면,
//! 검사한 것과 다른 파일을 읽고 덮어썼다. 읽기 내용은 서버로 가므로 샌드박스 밖 읽기가 됐다. 그래서:
//!  - 스코프 안으로 푼 **실경로**를 심링크를 따라가지 않게 연다(`open_real`).
//!  - 연 파일이 그 실경로의 파일이고, 경로를 다시 풀어 스코프 안에서 찾은 파일과 같을 때만 내용을 돌려주거나 자르고 쓴다.
//!
//! Windows 는 만들고 지우는 동안 그 자리까지의 폴더를 모두 붙잡는다(`held_dir` — 남는 틈도 거기). 지우는 폴더의 안쪽은 std 의
//! `remove_dir_all` 이 연 폴더 기준으로 지우고 링크를 따라가지 않는다.
//!
//! 남는 틈 — macOS·Linux 는 중간 폴더를 붙잡지 않는다:
//!  - 읽기: 없다(폴더 밖 파일이 열려도 검증에서 떨어지고 내용은 나가지 않는다).
//!  - 쓰기: 기존 파일은 검증 전에 건드리지 않는다. 새 파일은 여는 순간 만들어지므로 Linux 에서는 중간 폴더가 바뀌면 폴더 밖에
//!    **빈 파일**이 생길 수 있다(바로 지운다). 상위 폴더 만들기도 폴더 밖에 빈 폴더를 만들 수 있다.
//!  - 지우기: 폴더는 재확인과 지우기 사이에 상위 폴더가 바뀌면 다른 폴더가 지워질 수 있다.
//!
//! 모두 동기 함수다 — 호출부가 관문(`timed_fs`) 안에서 부른다.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};

use crate::code_nav::is_read_restricted;
use crate::constants::SECRET_READ_DENIED_PREFIX;
use crate::file_id::{FileId, Seen, fstat, lstat};
use crate::fs_kinds::{mkdir_recursive, no_nul, unlink};
use crate::git_trust::{GitGuard, assert_git_path_allowed};
use crate::node_error;
use crate::node_path::{basename, dirname, join, within};
use crate::open_real::{is_link_error, is_opened_at, options};
use crate::scope::{realpath, rel_text, safe_from};

/// 시험이 바꿔치기를 끼우는 자리 — 제품은 아무 일도 하지 않는다.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// 없는 상위 폴더를 만들기 직전(Windows 는 하나마다)
    Mkdir,
    /// 있는 파일을 열기 직전
    Open,
    /// 새 파일을 만들기 직전
    Create,
    /// 연 뒤, 경로를 다시 풀기 직전
    Opened,
    /// 경로를 다시 푼 뒤, 그 자리의 파일을 보기 직전
    Resolved,
    /// 지울 대상을 본 뒤, 다시 확인하기 직전
    Found,
    /// 확인을 모두 마치고 지우기 직전
    Checked,
}
type Hook<'a> = &'a dyn Fn(Step);

fn changed(rel: Option<&str>) -> String {
    format!(
        "확인하는 사이 경로가 바뀌어 거부했습니다: {}",
        rel_text(rel)
    )
}

/// 여는 실패의 문구 — 푼 뒤 심링크가 끼어들었으면 경로가 바뀐 것이다.
fn open_error(e: &std::io::Error, p: &str, rel: Option<&str>) -> String {
    if is_link_error(e) {
        changed(rel)
    } else {
        node_error::format(e, "open", Some(p))
    }
}

/// 쥔 동안 그 폴더와 그 위가 바뀌지 않는다. Windows 밖은 붙잡지 않는다(머리말).
struct Hold {
    #[cfg(windows)]
    _held: Option<crate::held_dir::Held>,
}

#[cfg(not(windows))]
fn hold(_dir: &str, _rel: Option<&str>) -> Result<Hold, String> {
    Ok(Hold {})
}

#[cfg(windows)]
fn hold(dir: &str, rel: Option<&str>) -> Result<Hold, String> {
    // 없거나 폴더가 아니면 붙잡을 것이 없다 — 여는 쪽이 그 까닭을 말한다.
    let held = if std::fs::metadata(dir).is_ok_and(|m| m.is_dir()) {
        Some(crate::held_dir::Held::open(dir).map_err(|e| held_error(e, rel))?)
    } else {
        None
    };
    Ok(Hold { _held: held })
}

#[cfg(windows)]
fn held_error(e: crate::held_dir::HeldError, rel: Option<&str>) -> String {
    use crate::held_dir::HeldError;
    match e {
        HeldError::Changed => changed(rel),
        HeldError::Io(e, syscall, p) => node_error::format(&e, syscall, Some(&p)),
    }
}

/// 폴더 `dir` 를 (없는 상위까지) 만든다.
#[cfg(not(windows))]
fn make_dirs(_: &str, dir: &str, _: Option<&str>, hook: Hook<'_>) -> Result<Hold, String> {
    hook(Step::Mkdir);
    mkdir_recursive(dir)?;
    Ok(Hold {})
}

/// 폴더 `dir` 를 (없는 상위까지) 만든다 — 있는 폴더를 붙잡고 하나씩 만들며 내려간다. 만든 것은 돌려준 값을 쥔 동안 바뀌지 않는다.
#[cfg(windows)]
fn make_dirs(base: &str, dir: &str, rel: Option<&str>, hook: Hook<'_>) -> Result<Hold, String> {
    let (mut have, mut missing) = (dir.to_owned(), Vec::new());
    while std::fs::symlink_metadata(&have).is_err() && dirname(&have) != have {
        missing.push(basename(&have));
        have = dirname(&have);
    }
    if missing.is_empty() || !std::fs::metadata(&have).is_ok_and(|m| m.is_dir()) {
        // 이미 있거나, 만들 수 없다(그 자리가 파일) — 종전 문구를 낸다.
        mkdir_recursive(dir)?;
        return Ok(Hold { _held: None });
    }
    let have = real_in_scope(base, &have, rel)?;
    let mut held = crate::held_dir::Held::open(&have).map_err(|e| held_error(e, rel))?;
    for name in missing.iter().rev() {
        hook(Step::Mkdir);
        held.make_child(name).map_err(|e| held_error(e, rel))?;
    }
    Ok(Hold { _held: Some(held) })
}

/// 스코프 안으로 푼 실경로 — 있는 것은 realpath, 없는 것은 부모의 realpath + 이름(부모도 없으면 `abs` 그대로 — 여는 쪽이 `ENOENT` 를 낸다).
fn real_in_scope(base: &str, abs: &str, rel: Option<&str>) -> Result<String, String> {
    let real = if std::fs::symlink_metadata(abs).is_ok() {
        realpath(abs)?
    } else {
        realpath(&dirname(abs)).map_or_else(|_| abs.to_owned(), |d| join(&[&d, &basename(abs)]))
    };
    if !within(&real, &realpath(base)?) {
        return Err(format!("심링크 스코프 탈출 거부: {}", rel_text(rel)));
    }
    Ok(real)
}

/// 연 파일이 지금도 스코프 안의 그 파일인가 — 아니면 실패다. 돌려주는 값은 연 파일을 본 것. 다시 찾은 자리는 이미 푼 실경로라
/// `lstat` 으로 본다(그 사이 심링크가 되면 정체가 달라 거절된다).
fn verify_opened(
    f: &File,
    base: &str,
    abs: &str,
    real: &str,
    rel: Option<&str>,
    hook: Hook<'_>,
) -> Result<Seen, String> {
    let opened = fstat(f).map_err(|e| node_error::format(&e, "fstat", None))?;
    let again = real_in_scope(base, abs, rel)?;
    if again != real {
        return Err(changed(rel));
    }
    hook(Step::Resolved);
    let now = lstat(&again).map_err(|e| node_error::format(&e, "stat", Some(&again)))?;
    if now.id != opened.id || !is_opened_at(f, real) {
        return Err(changed(rel));
    }
    Ok(opened)
}

/// 파일 내용(UTF-8 — 깨진 바이트는 U+FFFD, Node `readFile(p, 'utf8')` 와 같은 개수). 크기 상한은 없다(TS 와 같다).
/// 읽기 단계의 실패 문구에는 요청 경로를 붙인다(TS `withReadPath`). 자격증명 이름이면 거절한다 — 요청한 이름과 심링크를 푼 이름 둘 다
/// 본다(폴더는 뺀다 — 종전의 폴더 읽기 실패로 끝난다).
pub(crate) fn read_scoped(base: &str, rel: Option<&str>) -> Result<String, String> {
    read_with(base, rel, &|_| {})
}

fn read_with(base: &str, rel: Option<&str>, hook: Hook<'_>) -> Result<String, String> {
    let abs = safe_from(base, rel)?;
    let real = real_in_scope(base, &abs, rel)?;
    no_nul(&real)?;
    let secret = [&abs, &real]
        .iter()
        .any(|p| is_read_restricted(&basename(p)));
    if secret && !std::fs::metadata(&real).is_ok_and(|m| m.is_dir()) {
        return Err(format!("{SECRET_READ_DENIED_PREFIX}{}", rel_text(rel)));
    }
    hook(Step::Open);
    let mut f = options()
        .read(true)
        .open(&real)
        .map_err(|e| open_error(&e, &real, rel))?;
    hook(Step::Opened);
    verify_opened(&f, base, &abs, &real, rel, hook)?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)
        .map_err(|e| node_error::format(&e, "read", Some(&abs)))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// 기존 파일은 자르지 않고 열고, 없으면 배타적으로 만든다. 둘째 값은 새로 만들었는지.
fn open_for_write(real: &str, rel: Option<&str>, hook: Hook<'_>) -> Result<(File, bool), String> {
    hook(Step::Open);
    match options().write(true).open(real) {
        Ok(f) => return Ok((f, false)),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(open_error(&e, real, rel)),
    }
    hook(Step::Create);
    let f = options()
        .write(true)
        .create_new(true)
        .open(real)
        .map_err(|e| open_error(&e, real, rel))?;
    Ok((f, true))
}

/// 내용으로 바꿔 쓴다. git 가드(exec 프로파일과 같은 git 금지 경로, 설계 D-4)는 요청 경로와 푼 실경로 둘 다 지난다. `mkdir` 이면
/// 상위 폴더를 만든다.
pub(crate) fn write_scoped(
    base: &str,
    rel: Option<&str>,
    data: &[u8],
    git: &GitGuard,
    mkdir: bool,
) -> Result<(), String> {
    write_with(base, rel, data, git, mkdir, &|_| {})
}

fn write_with(
    base: &str,
    rel: Option<&str>,
    data: &[u8],
    git: &GitGuard,
    mkdir: bool,
    hook: Hook<'_>,
) -> Result<(), String> {
    let abs = safe_from(base, rel)?;
    assert_git_path_allowed(git, &abs, rel, false)?;
    let _made = if mkdir {
        let dir = dirname(&abs);
        no_nul(&dir)?;
        Some(make_dirs(base, &dir, rel, hook)?)
    } else {
        None
    };
    let real = real_in_scope(base, &abs, rel)?;
    if real != abs {
        assert_git_path_allowed(git, &real, rel, false)?;
    }
    no_nul(&real)?;
    let _dir = hold(&dirname(&real), rel)?;
    let (mut f, created) = open_for_write(&real, rel, hook)?;
    hook(Step::Opened);
    let opened = match verify_opened(&f, base, &abs, &real, rel, hook) {
        Ok(s) => s,
        Err(e) => {
            if let (true, Ok(made)) = (created, fstat(&f)) {
                drop(f);
                remove_if_same(&real, made.id);
            }
            return Err(e);
        }
    };
    if opened.meta.is_file() {
        f.set_len(0)
            .map_err(|e| node_error::format(&e, "ftruncate", None))?;
    }
    f.write_all(data)
        .map_err(|e| node_error::format(&e, "write", None))
}

/// 방금 만든 빈 파일을 치운다 — 그 자리에 있는 것이 그 파일일 때만.
fn remove_if_same(p: &str, id: FileId) {
    if lstat(p).is_ok_and(|now| now.id == id) {
        let _ = std::fs::remove_file(p);
    }
}

/// 지운다 — 심링크면 링크만, 폴더면(재귀) 실경로가 스코프 안의 그 자리인지 다시 본 뒤. 없으면 성공이다. 연결 폴더 루트(= base)는
/// 지우지 않는다. git 가드는 `write_scoped` 와 같은 금지 경로 + git 디렉터리를 품은 상위 폴더.
pub(crate) fn delete_scoped(base: &str, rel: Option<&str>, git: &GitGuard) -> Result<(), String> {
    delete_with(base, rel, git, &|_| {})
}

fn delete_with(
    base: &str,
    rel: Option<&str>,
    git: &GitGuard,
    hook: Hook<'_>,
) -> Result<(), String> {
    let abs = safe_from(base, rel)?;
    if abs == base {
        return Err("연결 폴더 루트는 삭제할 수 없습니다".to_owned());
    }
    assert_git_path_allowed(git, &abs, rel, true)?;
    let parent = dirname(&abs);
    if std::fs::symlink_metadata(&parent).is_err() {
        return Ok(());
    }
    let target = join(&[&real_in_scope(base, &parent, rel)?, &basename(&abs)]);
    no_nul(&target)?;
    let meta = match std::fs::symlink_metadata(&target) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(node_error::format(&e, "lstat", Some(&target))),
    };
    hook(Step::Found);
    if target != abs {
        assert_git_path_allowed(git, &target, rel, true)?;
    }
    let _dir = hold(&dirname(&target), rel)?;
    if meta.is_dir() && real_in_scope(base, &target, rel)? != target {
        return Err(changed(rel));
    }
    hook(Step::Checked);
    let (removed, syscall) = if meta.is_dir() {
        (std::fs::remove_dir_all(&target), "rmdir")
    } else {
        (unlink(&target), "unlink")
    };
    match removed {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(node_error::format(&e, syscall, Some(&target)))
        }
        _ => Ok(()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{Step, delete_with, read_with, write_with};
    use crate::git_trust::GitGuard;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);
    const ESCAPED: &str = "심링크 스코프 탈출 거부: ";
    const CHANGED: &str = "확인하는 사이 경로가 바뀌어 거부했습니다: ";

    /// `root`(연결 폴더)와 `out`(폴더 밖) — 둘 다 `sub/a.txt` 가 있다.
    struct Lab {
        dir: String,
        root: String,
        git: GitGuard,
    }
    impl Drop for Lab {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
    impl Lab {
        fn new() -> Lab {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let raw =
                std::env::temp_dir().join(format!("omk-scoped-file-{}-{n}", std::process::id()));
            for (d, text) in [("root", "inside"), ("out", "OUTSIDE")] {
                fs::create_dir_all(raw.join(d).join("sub")).unwrap();
                fs::write(raw.join(d).join("sub/a.txt"), text).unwrap();
            }
            let dir = crate::realpath::native(raw).unwrap();
            let root = format!("{dir}/root");
            let git = GitGuard {
                root: root.clone(),
                dirs: Vec::new(),
            };
            Lab { dir, root, git }
        }
        fn at(&self, rel: &str) -> String {
            format!("{}/{rel}", self.dir)
        }
        fn text(&self, rel: &str) -> String {
            fs::read_to_string(self.at(rel)).unwrap()
        }
        /// 중간 폴더를 폴더 밖 심링크로.
        fn swap_dir(&self) {
            fs::rename(self.at("root/sub"), self.at("root/old")).unwrap();
            symlink(self.at("out/sub"), self.at("root/sub")).unwrap();
        }
        fn restore_dir(&self) {
            fs::remove_file(self.at("root/sub")).unwrap();
            fs::rename(self.at("root/old"), self.at("root/sub")).unwrap();
        }
        /// 파일을 폴더 밖 심링크로.
        fn swap_file(&self) {
            fs::remove_file(self.at("root/sub/a.txt")).unwrap();
            symlink(self.at("out/sub/a.txt"), self.at("root/sub/a.txt")).unwrap();
        }
        fn read(&self, rel: &str, hook: &dyn Fn(Step)) -> Result<String, String> {
            read_with(&self.root, Some(rel), hook)
        }
        fn write(&self, rel: &str, text: &str, hook: &dyn Fn(Step)) -> Result<(), String> {
            write_with(
                &self.root,
                Some(rel),
                text.as_bytes(),
                &self.git,
                true,
                hook,
            )
        }
        fn delete(&self, rel: &str, hook: &dyn Fn(Step)) -> Result<(), String> {
            delete_with(&self.root, Some(rel), &self.git, hook)
        }
    }

    fn at(step: Step, f: impl Fn()) -> impl Fn(Step) {
        move |s| {
            if s == step {
                f();
            }
        }
    }
    /// macOS 는 커널이 열지 않고(경로가 바뀜), 그 밖은 연 뒤 다시 풀어 알아낸다(스코프 탈출).
    const SWAPPED: &str = if cfg!(target_vendor = "apple") {
        CHANGED
    } else {
        ESCAPED
    };
    const NONE: &dyn Fn(Step) = &|_| {};

    #[test]
    fn read_refuses_swapped_path() {
        let l = Lab::new();
        let got = l.read("sub/a.txt", &at(Step::Open, || l.swap_dir()));
        assert_eq!(got, Err(format!("{SWAPPED}sub/a.txt")));
        let l = Lab::new();
        let got = l.read("sub/a.txt", &at(Step::Open, || l.swap_file()));
        assert_eq!(got, Err(format!("{CHANGED}sub/a.txt")));
    }

    #[test]
    fn read_refuses_other_file_even_if_path_is_restored() {
        let l = Lab::new();
        let got = l.read("sub/a.txt", &|s| match s {
            Step::Open => l.swap_dir(),
            Step::Opened => l.restore_dir(),
            _ => {}
        });
        assert_eq!(got, Err(format!("{CHANGED}sub/a.txt")));
    }

    /// 2026-12-24 — 확인이 "다시 풀기"와 "stat" 두 번이라, 그 사이에 폴더와 심링크를 번갈아 놓으면 둘 다 지났다.
    #[test]
    fn read_refuses_folder_flipped_between_checks() {
        let l = Lab::new();
        let got = l.read("sub/a.txt", &|s| match s {
            Step::Open | Step::Resolved => l.swap_dir(),
            Step::Opened => l.restore_dir(),
            _ => {}
        });
        assert_eq!(got, Err(format!("{CHANGED}sub/a.txt")));
    }

    /// 위의 실제 경합 — 폴더와 심링크를 쉬지 않고 번갈아 놓는 스레드 옆에서 되풀이해 읽는다. 오래 걸려 손으로만 돌린다
    /// (`OMK_RACE_READS` 횟수, `OMK_RACE_DWELL_US` 한 상태에 머무는 최대 시간).
    #[test]
    #[ignore = "경합 실측 — 손으로만"]
    fn race_read_never_leaves_the_folder() {
        let l = Lab::new();
        let env = |k: &str, d: u64| {
            let v = std::env::var(k).ok();
            v.and_then(|v| v.parse().ok()).unwrap_or(d)
        };
        let reads = env("OMK_RACE_READS", 100_000);
        let dwell = env("OMK_RACE_DWELL_US", 60) + 1;
        let stop = std::sync::atomic::AtomicBool::new(false);
        let (inside, outside) = std::thread::scope(|t| {
            t.spawn(|| {
                // 머무는 시간을 바꿔 가며 — 쉬지 않으면 거의 모든 읽기가 "없음"으로 끝나 틈을 재지 못한다
                let rest = |n: u64| {
                    let t = std::time::Instant::now();
                    while t.elapsed() < std::time::Duration::from_micros(n) {}
                };
                for n in 0.. {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    l.swap_dir();
                    rest(n * 7 % dwell);
                    l.restore_dir();
                    rest(n * 13 % dwell);
                }
            });
            let mut seen = (0, 0);
            for _ in 0..reads {
                match l.read("sub/a.txt", NONE).as_deref() {
                    Ok("inside") => seen.0 += 1,
                    Ok(_) => seen.1 += 1,
                    Err(_) => {}
                }
            }
            stop.store(true, Ordering::Relaxed);
            seen
        });
        println!("dwell<{dwell}us reads={reads} inside={inside} outside={outside}");
        assert!(inside > 0);
        assert_eq!(outside, 0);
    }

    #[test]
    fn write_leaves_outside_file_untouched() {
        let l = Lab::new();
        let got = l.write("sub/a.txt", "x", &at(Step::Open, || l.swap_dir()));
        assert_eq!(got, Err(format!("{SWAPPED}sub/a.txt")));
        assert_eq!(l.text("out/sub/a.txt"), "OUTSIDE");
        let l = Lab::new();
        let got = l.write("sub/a.txt", "x", &at(Step::Open, || l.swap_file()));
        assert_eq!(got, Err(format!("{CHANGED}sub/a.txt")));
        assert_eq!(l.text("out/sub/a.txt"), "OUTSIDE");
    }

    #[test]
    fn new_file_made_outside_is_removed() {
        let l = Lab::new();
        let got = l.write("sub/new.txt", "x", &at(Step::Create, || l.swap_dir()));
        assert_eq!(got, Err(format!("{SWAPPED}sub/new.txt")));
        assert_eq!(fs::read_dir(l.at("out/sub")).unwrap().count(), 1);
    }

    #[test]
    fn write_refuses_git_config_through_swapped_folder() {
        let l = Lab::new();
        fs::create_dir(l.at("root/.git")).unwrap();
        fs::write(l.at("root/.git/config"), "keep").unwrap();
        let got = l.write(
            "sub/config",
            "x",
            &at(Step::Open, || {
                fs::remove_dir_all(l.at("root/sub")).unwrap();
                symlink(l.at("root/.git"), l.at("root/sub")).unwrap();
            }),
        );
        assert_eq!(got, Err(format!("{CHANGED}sub/config")));
        assert_eq!(l.text("root/.git/config"), "keep");
    }

    #[test]
    fn delete_rechecks_folder() {
        let l = Lab::new();
        for d in ["root", "out"] {
            fs::create_dir(l.at(&format!("{d}/sub/d"))).unwrap();
        }
        fs::write(l.at("out/sub/d/keep"), "k").unwrap();
        let got = l.delete("sub/d", &at(Step::Found, || l.swap_dir()));
        assert_eq!(got, Err(format!("{ESCAPED}sub/d")));
        assert_eq!(l.text("out/sub/d/keep"), "k");
    }

    #[test]
    fn unswapped_paths_work_as_before() {
        let l = Lab::new();
        symlink(l.at("root/sub/a.txt"), l.at("root/link")).unwrap();
        assert_eq!(l.read("link", NONE).unwrap(), "inside");
        l.write("link", "via link", NONE).unwrap();
        assert_eq!(l.text("root/sub/a.txt"), "via link");
        l.delete("link", NONE).unwrap();
        assert!(fs::symlink_metadata(l.at("root/link")).is_err());
        l.write("sub/a.txt", "x", NONE).unwrap(); // 짧은 내용으로 덮어써도 뒤가 남지 않는다
        l.write("n/e/w.txt", "new", NONE).unwrap();
        assert_eq!(
            [l.text("root/sub/a.txt"), l.text("root/n/e/w.txt")],
            ["x", "new"]
        );
        l.delete("none/x", NONE).unwrap();
        l.delete("sub", NONE).unwrap();
        assert!(fs::symlink_metadata(l.at("root/sub")).is_err());
    }
}

/// 바꿔치기는 junction 으로 한다 — 권한이 필요 없다. 붙잡은 뒤의 바꿔치기는 실패하므로 결과(폴더 밖이 그대로인가)로 본다.
#[cfg(all(test, windows))]
pub(crate) mod windows_tests {
    #![allow(clippy::unwrap_used)]
    use super::{Step, delete_with, read_with, write_with};
    use crate::git_trust::GitGuard;
    use std::cell::Cell;
    use std::fs;
    use std::os::windows::process::CommandExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    /// `root`(연결 폴더)와 `out`(폴더 밖) — 둘 다 `sub\a.txt` 가 있다.
    pub(crate) struct Lab {
        dir: String,
        pub(crate) root: String,
        git: GitGuard,
        /// 바꿔치기가 된 적이 있다.
        swapped: Cell<bool>,
    }
    impl Drop for Lab {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
    impl Lab {
        pub(crate) fn new() -> Lab {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let raw = std::env::temp_dir().join(format!("omk-held-{}-{n}", std::process::id()));
            for (d, text) in [("root", "inside"), ("out", "OUTSIDE")] {
                fs::create_dir_all(raw.join(d).join("sub")).unwrap();
                fs::write(raw.join(d).join("sub\\a.txt"), text).unwrap();
            }
            let dir = crate::realpath::native(raw).unwrap();
            let root = format!("{dir}\\root");
            let git = GitGuard {
                root: root.clone(),
                dirs: Vec::new(),
            };
            Lab {
                dir,
                root,
                git,
                swapped: Cell::new(false),
            }
        }
        pub(crate) fn at(&self, rel: &str) -> String {
            format!("{}\\{rel}", self.dir)
        }
        fn text(&self, rel: &str) -> String {
            fs::read_to_string(self.at(rel)).unwrap()
        }
        fn count(&self, rel: &str) -> usize {
            fs::read_dir(self.at(rel)).unwrap().count()
        }
        /// 중간 폴더를 폴더 밖을 가리키는 junction 으로. 폴더가 붙잡혀 있으면 아무 일도 없다.
        pub(crate) fn swap_dir(&self) {
            if fs::rename(self.at("root\\sub"), self.at("root\\old")).is_err() {
                return;
            }
            let made = std::process::Command::new("cmd.exe")
                .raw_arg(format!(
                    "/d /c mklink /J \"{}\" \"{}\"",
                    self.at("root\\sub"),
                    self.at("out\\sub")
                ))
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
            self.swapped.set(true);
        }
        pub(crate) fn restore_dir(&self) {
            fs::remove_dir(self.at("root\\sub")).unwrap();
            fs::rename(self.at("root\\old"), self.at("root\\sub")).unwrap();
        }
        fn write(&self, rel: &str, hook: &dyn Fn(Step)) -> Result<(), String> {
            write_with(&self.root, Some(rel), b"new", &self.git, true, hook)
        }
        fn delete(&self, rel: &str, hook: &dyn Fn(Step)) -> Result<(), String> {
            delete_with(&self.root, Some(rel), &self.git, hook)
        }
    }

    fn at(step: Step, f: impl Fn()) -> impl Fn(Step) {
        move |s| {
            if s == step {
                f();
            }
        }
    }

    #[test]
    fn folders_are_not_made_outside() {
        let l = Lab::new();
        let got = l.write("sub\\n\\e\\w.txt", &at(Step::Mkdir, || l.swap_dir()));
        assert_eq!(l.count("out\\sub"), 1, "폴더 밖에 폴더가 생겼다: {got:?}");
        assert_eq!((got, l.swapped.get()), (Ok(()), false));
        assert_eq!(l.text("root\\sub\\n\\e\\w.txt"), "new");
    }

    #[test]
    fn a_new_file_is_not_made_outside() {
        let l = Lab::new();
        let got = l.write("sub\\w.txt", &at(Step::Create, || l.swap_dir()));
        assert_eq!((got, l.swapped.get()), (Ok(()), false));
        assert_eq!(l.text("root\\sub\\w.txt"), "new");
        assert_eq!(l.count("out\\sub"), 1);
    }

    #[test]
    fn an_outside_folder_is_not_deleted() {
        let l = Lab::new();
        for d in ["root", "out"] {
            fs::create_dir(l.at(&format!("{d}\\sub\\d"))).unwrap();
            fs::write(l.at(&format!("{d}\\sub\\d\\keep")), "k").unwrap();
        }
        let got = l.delete("sub\\d", &at(Step::Checked, || l.swap_dir()));
        assert!(
            fs::exists(l.at("out\\sub\\d\\keep")).unwrap(),
            "폴더 밖을 지웠다"
        );
        assert_eq!((got, l.swapped.get()), (Ok(()), false));
        assert!(!fs::exists(l.at("root\\sub\\d")).unwrap());
        let got = l.delete("sub\\a.txt", &at(Step::Checked, || l.swap_dir()));
        assert_eq!((got, l.count("out\\sub")), (Ok(()), 2));
    }

    /// 붙잡기 전에 바뀐 것은 거절한다.
    #[test]
    fn a_folder_swapped_before_it_is_held_is_refused() {
        for step in [Step::Open, Step::Found] {
            let l = Lab::new();
            let swap = at(step, || l.swap_dir());
            let got = if step == Step::Open {
                read_with(&l.root, Some("sub\\a.txt"), &swap).map(|_| ())
            } else {
                l.delete("sub\\a.txt", &swap)
            };
            assert!(got.is_err() && l.swapped.get(), "{got:?}");
            assert_eq!(l.text("out\\sub\\a.txt"), "OUTSIDE");
        }
    }

    /// 읽기 전용 파일(git 의 객체)과 링크가 든 폴더도 지운다. 링크 너머는 그대로다.
    #[test]
    fn unswapped_paths_work_as_before() {
        let l = Lab::new();
        l.write("n\\e\\w.txt", &|_| {}).unwrap();
        let file = l.at("root\\n\\e\\w.txt");
        let mut p = fs::metadata(&file).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&file, p).unwrap();
        l.swap_dir();
        fs::rename(l.at("root\\sub"), l.at("root\\n\\link")).unwrap();
        l.delete("n", &|_| {}).unwrap();
        assert!(!fs::exists(l.at("root\\n")).unwrap());
        assert_eq!(l.text("out\\sub\\a.txt"), "OUTSIDE");
        l.delete("none\\x", &|_| {}).unwrap();
        l.write("old\\a.txt", &|_| {}).unwrap();
        assert_eq!(l.text("root\\old\\a.txt"), "new");
        let err = l.write("old\\a.txt\\x", &|_| {}).unwrap_err();
        assert!(err.starts_with("EEXIST: "), "{err}");
        let err = l.write("old\\a.txt\\x\\y", &|_| {}).unwrap_err();
        assert!(err.starts_with("ENOTDIR: "), "{err}");
    }
}
