//! 파일 kind 의 읽기·쓰기·지우기 — **연 뒤에 검증한다**(TS `scoped-file.ts`).
//!
//! 스코프 검사(`scope`)와 실제 FS 호출 사이에 폴더 안의 다른 프로세스(승인된 명령이 띄워 둔 자식 등)가 경로를 심링크로 바꿔치기하면,
//! 검사한 것과 다른 파일을 읽고 덮어썼다. 읽기 내용은 서버로 가므로 샌드박스 밖 읽기가 됐다. 그래서:
//!  - 스코프 안으로 푼 **실경로**를 심링크를 따라가지 않게 연다(`open_real`).
//!  - 연 파일이 그 실경로의 파일이고, 경로를 다시 풀어 스코프 안에서 찾은 파일과 같을 때만 내용을 돌려주거나 자르고 쓴다.
//!
//! 만들기·지우기는 **연 폴더 기준**으로만 한다(`held_dir`) — 확인과 만들기·지우기 사이에 상위 폴더가 바뀌어도 폴더 밖에 닿지 않는다.
//! Windows 에 남는 틈은 `held_dir/windows.rs` 머리말.
//!
//! 모두 동기 함수다 — 호출부가 관문(`timed_fs`) 안에서 부른다.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};

use crate::closed::Closed;
use crate::code_nav::is_read_restricted;
use crate::constants::{FOLDER_MOVED_ERROR, SECRET_READ_DENIED_PREFIX};
use crate::file_id::{Seen, fstat, lstat};
use crate::fs_kinds::no_nul;
use crate::git_trust::{GitGuard, assert_git_path_allowed};
use crate::held_dir::{HeldDir, HeldError};
use crate::node_error;
use crate::node_path::{basename, dirname, join, within};
use crate::open_real::{is_link_error, is_opened_at, options};
use crate::scope::{realpath, rel_text, safe_from};

/// 시험이 바꿔치기를 끼우는 자리 — 제품은 아무 일도 하지 않는다.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// 상위 폴더를 붙잡은 뒤, 없는 폴더 하나를 만들기 직전(하나마다)
    Mkdir,
    /// 있는 파일을 열기 직전, 또는 없는 것을 만들 폴더를 붙잡기 직전
    Open,
    /// 폴더를 붙잡은 뒤, 새 파일을 만들기 직전
    Create,
    /// 연 뒤, 경로를 다시 풀기 직전
    Opened,
    /// 경로를 다시 푼 뒤, 그 자리의 파일을 보기 직전
    Resolved,
    /// 지울 대상을 본 뒤, 상위 폴더를 붙잡기 직전
    Found,
    /// 상위 폴더를 붙잡은 뒤, 지우기 직전
    Held,
}
type Hook<'a> = &'a dyn Fn(Step);

/// 연결 폴더(`root`, 연결할 때 푼 실경로)와 그 안의 실행 폴더(`base`), 그 안에서도 다루지 않는 자리.
#[derive(Clone, Copy)]
pub(crate) struct FileScope<'a> {
    pub(crate) root: &'a str,
    pub(crate) base: &'a str,
    pub(crate) closed: &'a Closed,
}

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

/// 연결 폴더 자신이 다른 곳을 가리키게 됐는가 — 그러면 폴더 밖이 통째로 스코프가 된다. 없어졌거나 읽지 못하면 그 요청의 오류로 드러난다.
pub(crate) fn assert_not_moved(root: &str) -> Result<(), String> {
    match crate::realpath::native(root) {
        Ok(now) if now != root => Err(FOLDER_MOVED_ERROR.to_owned()),
        _ => Ok(()),
    }
}

/// 스코프 안으로 푼 실경로 — 있는 것은 realpath, 없는 것은 부모의 realpath + 이름(부모도 없으면 `abs` 그대로 — 여는 쪽이 `ENOENT` 를 낸다).
/// 실행 폴더를 푼 값이 연결할 때의 폴더 안이어야 하고, 푼 자리가 닫힌 곳이면 거절한다.
fn real_in_scope(scope: FileScope<'_>, abs: &str, rel: Option<&str>) -> Result<String, String> {
    let real = if std::fs::symlink_metadata(abs).is_ok() {
        realpath(abs)?
    } else {
        realpath(&dirname(abs)).map_or_else(|_| abs.to_owned(), |d| join(&[&d, &basename(abs)]))
    };
    let base = realpath(scope.base)?;
    if !within(&base, scope.root) {
        return Err(FOLDER_MOVED_ERROR.to_owned());
    }
    if !within(&real, &base) {
        return Err(format!("심링크 스코프 탈출 거부: {}", rel_text(rel)));
    }
    scope.closed.check(&real, rel)?;
    Ok(real)
}

/// 연 파일이 지금도 스코프 안의 그 파일인가 — 아니면 실패다. 돌려주는 값은 연 파일을 본 것. 다시 찾은 자리는 이미 푼 실경로라
/// `lstat` 으로 본다(그 사이 심링크가 되면 정체가 달라 거절된다).
fn verify_opened(
    f: &File,
    scope: FileScope<'_>,
    abs: &str,
    real: &str,
    rel: Option<&str>,
    hook: Hook<'_>,
) -> Result<Seen, String> {
    let opened = fstat(f).map_err(|e| node_error::format(&e, "fstat", None))?;
    let again = real_in_scope(scope, abs, rel)?;
    if again != real {
        return Err(changed(rel));
    }
    hook(Step::Resolved);
    let same = lstat(&again).is_ok_and(|now| now.id == opened.id);
    if !same || !is_opened_at(f, real) {
        return Err(changed(rel));
    }
    Ok(opened)
}

/// 파일 내용(UTF-8 — 깨진 바이트는 U+FFFD, Node `readFile(p, 'utf8')` 와 같은 개수). 크기 상한은 없다(TS 와 같다).
/// 읽기 단계의 실패 문구에는 요청 경로를 붙인다(TS `withReadPath`). 자격증명 이름이면 거절한다 — 요청한 이름과 심링크를 푼 이름 둘 다
/// 본다(폴더는 뺀다 — 종전의 폴더 읽기 실패로 끝난다).
pub(crate) fn read_scoped(scope: FileScope<'_>, rel: Option<&str>) -> Result<String, String> {
    read_with(scope, rel, &|_| {})
}

fn read_with(scope: FileScope<'_>, rel: Option<&str>, hook: Hook<'_>) -> Result<String, String> {
    let abs = safe_from(scope.base, rel)?;
    let real = real_in_scope(scope, &abs, rel)?;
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
    verify_opened(&f, scope, &abs, &real, rel, hook)?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)
        .map_err(|e| node_error::format(&e, "read", Some(&abs)))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// `abs` 를 있는 부분의 실경로와 아직 없는 이름들(위에서 아래로)로 나눈다.
fn split_missing(
    scope: FileScope<'_>,
    abs: &str,
    rel: Option<&str>,
) -> Result<(String, Vec<String>), String> {
    let (mut have, mut missing) = (abs.to_owned(), Vec::new());
    while std::fs::symlink_metadata(&have).is_err() && dirname(&have) != have {
        missing.push(basename(&have));
        have = dirname(&have);
    }
    missing.reverse();
    Ok((real_in_scope(scope, &have, rel)?, missing))
}

/// 폴더 `have` 를 붙잡고 이름들을 차례로 (없으면 만들며) 내려간다.
fn descend(have: &str, names: &[String], hook: Hook<'_>) -> Result<HeldDir, HeldError> {
    let mut dir = HeldDir::open(have)?;
    for name in names {
        hook(Step::Mkdir);
        dir.make_child(name)?;
    }
    Ok(dir)
}

/// 상위 폴더 자리에 파일이 있다 — `mkdir -p` 가 내던 문구 그대로(파일 kind 실패 문구는 모델이 읽고 fixture 가 고정한다).
fn parent_is_file(abs: &str, direct: bool) -> String {
    let what = if direct {
        "EEXIST: file already exists"
    } else {
        "ENOTDIR: not a directory"
    };
    format!("{what}, mkdir '{}'", dirname(abs))
}

/// 폴더를 (상위까지) 만든다 — 붙잡은 폴더 기준으로만. 이미 있으면 그만.
pub(crate) fn mkdir_scoped(scope: FileScope<'_>, rel: &str) -> Result<(), String> {
    mkdir_with(scope, rel, &|_| {})
}

fn mkdir_with(scope: FileScope<'_>, rel: &str, hook: Hook<'_>) -> Result<(), String> {
    let abs = safe_from(scope.base, Some(rel))?;
    no_nul(&abs)?;
    let (have, missing) = split_missing(scope, &abs, Some(rel))?;
    if missing.is_empty() {
        return Ok(());
    }
    let real = missing.iter().fold(have.clone(), |p, n| join(&[&p, n]));
    scope.closed.check(&real, Some(rel))?;
    descend(&have, &missing, hook)
        .map(drop)
        .map_err(|e| e.text(|| changed(Some(rel))))
}

/// 내용으로 바꿔 쓴다. 기존 파일은 자르지 않고 연 뒤 확인하고 쓴다. git 가드(exec 프로파일과 같은 git 금지 경로, 설계 D-4)는 요청
/// 경로와 푼 실경로 둘 다 지난다. `mkdir` 이면 상위 폴더를 만든다.
pub(crate) fn write_scoped(
    scope: FileScope<'_>,
    rel: Option<&str>,
    data: &[u8],
    git: &GitGuard,
    mkdir: bool,
) -> Result<(), String> {
    write_with(scope, rel, data, git, mkdir, &|_| {})
}

fn write_with(
    scope: FileScope<'_>,
    rel: Option<&str>,
    data: &[u8],
    git: &GitGuard,
    mkdir: bool,
    hook: Hook<'_>,
) -> Result<(), String> {
    let abs = safe_from(scope.base, rel)?;
    assert_git_path_allowed(git, &abs, rel, false)?;
    if mkdir {
        no_nul(&dirname(&abs))?;
    }
    let (have, missing) = split_missing(scope, &abs, rel)?;
    let real = missing.iter().fold(have.clone(), |p, n| join(&[&p, n]));
    scope.closed.check(&real, rel)?;
    if real != abs {
        assert_git_path_allowed(git, &real, rel, false)?;
    }
    no_nul(&real)?;
    hook(Step::Open);
    let held_error = |e: HeldError| e.text(|| changed(rel));
    // 새로 만든 파일이면 그것을 만든 폴더와 이름 — 확인에서 떨어지면 거기서 치운다.
    let (mut f, made) = match missing.split_last() {
        Some((name, dirs)) if dirs.is_empty() || mkdir => {
            let have_meta = std::fs::metadata(&have)
                .map_err(|e| node_error::format(&e, "stat", Some(&have)))?;
            if !have_meta.is_dir() {
                return Err(parent_is_file(&abs, dirs.is_empty()));
            }
            let dir = descend(&have, dirs, hook).map_err(held_error)?;
            hook(Step::Create);
            (
                dir.create_file(name).map_err(held_error)?,
                Some((dir, name)),
            )
        }
        _ => {
            let f = options()
                .write(true)
                .open(&real)
                .map_err(|e| open_error(&e, &real, rel))?;
            (f, None)
        }
    };
    hook(Step::Opened);
    let opened = match verify_opened(&f, scope, &abs, &real, rel, hook) {
        Ok(s) => s,
        Err(e) => {
            if let Some((dir, name)) = made {
                drop(f);
                let _ = dir.unlink(name);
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

/// 지운다 — 심링크면 링크만, 폴더면 통째로. 상위 폴더를 붙잡은 채 지운다. 없으면 성공이다. 실행 폴더(= base)는 지우지 않는다. git 가드는
/// `write_scoped` 와 같은 금지 경로 + git 디렉터리를 품은 상위 폴더 — `None` 은 코어가 만든 worktree 를 치울 때뿐이다.
pub(crate) fn delete_scoped(
    scope: FileScope<'_>,
    rel: Option<&str>,
    git: Option<&GitGuard>,
) -> Result<(), String> {
    delete_with(scope, rel, git, &|_| {})
}

fn delete_with(
    scope: FileScope<'_>,
    rel: Option<&str>,
    git: Option<&GitGuard>,
    hook: Hook<'_>,
) -> Result<(), String> {
    let abs = safe_from(scope.base, rel)?;
    if abs == scope.base {
        return Err("연결 폴더 루트는 삭제할 수 없습니다".to_owned());
    }
    if let Some(git) = git {
        assert_git_path_allowed(git, &abs, rel, true)?;
    }
    let parent = dirname(&abs);
    if std::fs::symlink_metadata(&parent).is_err() {
        return Ok(());
    }
    let (parent, name) = (real_in_scope(scope, &parent, rel)?, basename(&abs));
    let target = join(&[&parent, &name]);
    no_nul(&target)?;
    let link = match std::fs::symlink_metadata(&target) {
        Ok(m) => m.is_symlink(),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(node_error::format(&e, "lstat", Some(&target))),
    };
    // 링크는 링크만 지우므로 그 이름을, 그 밖의 것은 디스크의 실제 표기를 본다.
    let real = if link {
        target.clone()
    } else {
        realpath(&target)?
    };
    scope.closed.check_delete(&real, rel)?;
    for p in [&target, &real] {
        if let Some(git) = git.filter(|_| *p != abs) {
            assert_git_path_allowed(git, p, rel, true)?;
        }
    }
    hook(Step::Found);
    let remove = || {
        let dir = HeldDir::open(&parent)?;
        hook(Step::Held);
        dir.remove(&name, false)
    };
    remove().map_err(|e: HeldError| e.text(|| changed(rel)))
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{FileScope, Step, delete_with, mkdir_with, read_with, write_with};
    use crate::constants::FOLDER_MOVED_ERROR;
    use crate::git_trust::GitGuard;
    use std::cell::Cell;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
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
            read_with(self.scope(), Some(rel), hook)
        }
        fn write(&self, rel: &str, text: &str, hook: &dyn Fn(Step)) -> Result<(), String> {
            write_with(
                self.scope(),
                Some(rel),
                text.as_bytes(),
                &self.git,
                true,
                hook,
            )
        }
        fn delete(&self, rel: &str, hook: &dyn Fn(Step)) -> Result<(), String> {
            delete_with(self.scope(), Some(rel), Some(&self.git), hook)
        }
        fn scope(&self) -> FileScope<'_> {
            FileScope {
                root: &self.root,
                base: &self.root,
                closed: &crate::closed::NONE,
            }
        }
        /// `out` 아래의 모든 경로 — 폴더 밖이 그대로인지 본다.
        fn out_tree(&self) -> Vec<String> {
            let mut left = vec![self.at("out")];
            let mut all = Vec::new();
            while let Some(d) = left.pop() {
                for e in fs::read_dir(&d).unwrap() {
                    let e = e.unwrap();
                    let p = format!("{d}/{}", e.file_name().to_string_lossy());
                    all.push(p.replace(&self.dir, ""));
                    if e.file_type().unwrap().is_dir() {
                        left.push(p);
                    }
                }
            }
            all.sort();
            all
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

    /// 폴더를 붙잡은 뒤에 바뀌면 옮겨진 그 폴더에 만들고, 확인에서 떨어지면 거기서 치운다.
    #[test]
    fn new_file_is_never_made_outside() {
        let l = Lab::new();
        let before = l.out_tree();
        let made_outside = Cell::new(false);
        let got = l.write("sub/new.txt", "x", &|s| match s {
            Step::Create => l.swap_dir(),
            Step::Opened => made_outside.set(l.out_tree() != before),
            _ => {}
        });
        assert_eq!(got, Err(format!("{ESCAPED}sub/new.txt")));
        assert!(!made_outside.get());
        assert!(fs::symlink_metadata(l.at("root/old/new.txt")).is_err());
        let l = Lab::new();
        let got = l.write("sub/new.txt", "x", &at(Step::Open, || l.swap_dir()));
        assert_eq!(got, Err(format!("{CHANGED}sub/new.txt")));
        assert_eq!(l.out_tree(), before);
    }

    #[test]
    fn folders_are_never_made_outside() {
        for make in [
            |l: &Lab, hook: &dyn Fn(Step)| l.write("sub/n/e/w.txt", "x", hook),
            |l: &Lab, hook: &dyn Fn(Step)| mkdir_with(l.scope(), "sub/n/e", hook),
        ] {
            let l = Lab::new();
            let before = l.out_tree();
            let swapped = Cell::new(false);
            let _ = make(
                &l,
                &at(Step::Mkdir, || {
                    if !swapped.replace(true) {
                        l.swap_dir();
                    }
                }),
            );
            assert!(swapped.get());
            assert_eq!(l.out_tree(), before);
        }
    }

    /// 확인을 모두 지난 뒤, 지우기 직전에 상위 폴더가 바뀌어도 폴더 밖은 그대로다.
    #[test]
    fn delete_after_every_check_stays_inside() {
        for target in ["sub/d", "sub/a.txt"] {
            let l = Lab::new();
            for d in ["root", "out"] {
                fs::create_dir_all(l.at(&format!("{d}/sub/d/e"))).unwrap();
                fs::write(l.at(&format!("{d}/sub/d/e/f")), "").unwrap();
            }
            let before = l.out_tree();
            l.delete(target, &at(Step::Held, || l.swap_dir())).unwrap();
            assert_eq!(l.out_tree(), before);
            let left = target.replace("sub", "root/old");
            assert!(fs::symlink_metadata(l.at(&left)).is_err());
        }
    }

    /// 연결 폴더 자신을 옮기고 그 이름의 심링크를 두면 심링크 너머가 통째로 스코프가 됐다.
    #[test]
    fn a_replaced_root_is_refused() {
        let l = Lab::new();
        fs::rename(&l.root, l.at("gone")).unwrap();
        symlink(l.at("out"), &l.root).unwrap();
        let moved = Err(FOLDER_MOVED_ERROR.to_owned());
        assert_eq!(l.read("sub/a.txt", NONE).map(drop), moved);
        assert_eq!(l.write("sub/new.txt", "x", NONE), moved);
        assert_eq!(l.write("sub/a.txt", "x", NONE), moved);
        assert_eq!(l.delete("sub/a.txt", NONE), moved);
        assert_eq!(l.out_tree(), ["/out/sub", "/out/sub/a.txt"]);
        assert_eq!(l.text("out/sub/a.txt"), "OUTSIDE");
    }

    /// 실패 문구에는 실제 경로가 나온다. 링크가 든 폴더를 지워도 링크 너머는 그대로다.
    #[test]
    fn a_folder_that_cannot_be_emptied_names_the_file() {
        let l = Lab::new();
        fs::create_dir_all(l.at("root/n/e")).unwrap();
        symlink(l.at("out"), l.at("root/n/link")).unwrap();
        l.delete("n", NONE).unwrap();
        assert_eq!(l.out_tree(), ["/out/sub", "/out/sub/a.txt"]);
        let sub = l.at("root/sub");
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o500)).unwrap();
        let got = l.delete("sub", NONE);
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o700)).unwrap();
        let want = format!("EACCES: permission denied, unlink '{sub}/a.txt'");
        assert_eq!(got, Err(want));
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
        assert_eq!(got, Err(format!("{CHANGED}sub/d")));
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
    use super::{FileScope, Step, delete_with, read_with, write_with};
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
            write_with(self.scope(), Some(rel), b"new", &self.git, true, hook)
        }
        fn delete(&self, rel: &str, hook: &dyn Fn(Step)) -> Result<(), String> {
            delete_with(self.scope(), Some(rel), Some(&self.git), hook)
        }
        fn scope(&self) -> FileScope<'_> {
            FileScope {
                root: &self.root,
                base: &self.root,
                closed: &crate::closed::NONE,
            }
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
        let got = l.delete("sub\\d", &at(Step::Held, || l.swap_dir()));
        assert!(
            fs::exists(l.at("out\\sub\\d\\keep")).unwrap(),
            "폴더 밖을 지웠다"
        );
        assert_eq!((got, l.swapped.get()), (Ok(()), false));
        assert!(!fs::exists(l.at("root\\sub\\d")).unwrap());
        let got = l.delete("sub\\a.txt", &at(Step::Held, || l.swap_dir()));
        assert_eq!((got, l.count("out\\sub")), (Ok(()), 2));
    }

    /// 붙잡기 전에 바뀐 것은 거절한다.
    #[test]
    fn a_folder_swapped_before_it_is_held_is_refused() {
        for step in [Step::Open, Step::Found] {
            let l = Lab::new();
            let swap = at(step, || l.swap_dir());
            let got = if step == Step::Open {
                read_with(l.scope(), Some("sub\\a.txt"), &swap).map(|_| ())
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
