//! 브라우저 다운로드 저장(TS `download-place.ts`, 설계 B-2) — Chrome 이 대기 폴더(연결 폴더 밖)에 `<guid>` 이름으로 받은 파일을,
//! 완료 뒤 저장 이름을 `write` 와 **같은 가드**(`scope::safe_from` + `git_trust::assert_git_path_allowed`)로 판정해 연결 폴더로
//! 옮긴다. 제안 이름은 믿지 않는다. 덮어쓰지 않는다 — 대상이 있으면 `이름 (n).확장자` 로 다음 후보, 가드가 거절하면 다른 이름을
//! 찾지 않고 버린다. 옮기기는 `hard_link`(배타적 — 대상 자리의 심링크를 따라가지 않는다), 하드링크가 안 되는 자리
//! (`EXDEV`·`EPERM`·`ENOTSUP`)면 연 대기 파일에서 `create_new` 로 연 대상에 복사. rename 은 대상을 덮어쓰므로 쓰지 않는다. FS 를
//! 보므로 호출부가 관문 안에서 부른다(D-81-4).
//!
//! 대기 자리는 옮기기 전에 `symlink_metadata`(lstat) 한다 — 보통 파일이고 링크 수가 1 일 때만 옮긴다(심링크·폴더·하드링크면 폴더 밖
//! 파일이 같은 inode 로 들어올 수 있다). 옮긴 뒤 대상(link)·연 핸들(복사)이 그때 본 파일(`dev`·`ino`)인지 다시 확인해 검사와 사용
//! 사이 틈을 닫는다 — 검사한 파일이 살아 있는 동안의 바꿔 치기는 거절로 끝난다. inode 번호를 다시 쓰는 파일시스템(Linux ext4
//! 등)에서 지우고 다시 만드는 경우는 남는 한계다. Windows 의 `dev`·`ino` 는 볼륨 일련번호·파일 인덱스다(libuv 와 같다).

use std::io;

use super::constants::{BROWSER_DOWNLOAD_FALLBACK_NAME, BROWSER_DOWNLOAD_NAME_TRIES};
use crate::git_trust::{GitGuard, assert_git_path_allowed};
use crate::node_error;
use crate::node_path;
use crate::scope;

/// link 가 이 코드로 실패하면 복사로 옮긴다 — 다른 볼륨·하드링크 없는 파일시스템
const COPY_FALLBACK_CODES: [&str; 3] = ["EXDEV", "EPERM", "ENOTSUP"];
const NOT_PLAIN: &str =
    "다운로드 대기 파일이 보통 파일이 아니거나 다른 곳에 연결돼 있어 저장하지 않았습니다";
/// 복사 갈래에서 한 번에 읽는 크기(TS 와 같다)
const COPY_CHUNK: usize = 1 << 20;

/// 저장 실패 — `Rejected` 는 가드 거절(문구는 가드 문구 그대로, 결과의 `rejected`), `Failed` 는 그 밖(Node 문구, `failed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceError {
    Rejected(String),
    Failed(String),
}

/// 제안 이름 — 경로 글자(`/ \ NUL`)가 있거나 빈·점 이름이면 대체 이름. 그 밖의 글자는 그대로 둔다(가드가 판정).
fn download_name(suggested: &str) -> &str {
    if suggested.contains(['/', '\\', '\0']) || matches!(suggested, "" | "." | "..") {
        BROWSER_DOWNLOAD_FALLBACK_NAME
    } else {
        suggested
    }
}

/// n 번째 후보 — 0 이면 이름 그대로, 아니면 확장자(`path.extname`) 앞에 ` (n)`.
fn candidate(name: &str, n: usize) -> String {
    if n == 0 {
        return name.to_owned();
    }
    let ext = node_path::extname(name);
    format!("{} ({n}){ext}", &name[..name.len() - ext.len()])
}

/// Node 의 두 경로 문구 — `CODE: 설명, link 'a' -> 'b'`.
fn two_path_error(e: &io::Error, syscall: &str, from: &str, to: &str) -> String {
    format!("{} -> '{to}'", node_error::format(e, syscall, Some(from)))
}

/// 대기 자리를 lstat 에서 본 파일 — `(dev, ino)`. 옮긴 뒤 같은 파일인지 이것으로 확인한다.
#[derive(Clone, Copy, PartialEq, Eq)]
struct StagedId(u64, u64);

/// 파일 하나를 한 번 본 것 — 종류·권한(`meta`), 정체, 링크 수.
struct Seen {
    meta: std::fs::Metadata,
    id: StagedId,
    links: u64,
}

#[cfg(unix)]
fn seen(meta: std::fs::Metadata) -> Seen {
    use std::os::unix::fs::MetadataExt;
    Seen {
        id: StagedId(meta.dev(), meta.ino()),
        links: meta.nlink(),
        meta,
    }
}
#[cfg(unix)]
fn lstat(path: &str) -> io::Result<Seen> {
    std::fs::symlink_metadata(path).map(seen)
}
#[cfg(unix)]
fn fstat(file: &std::fs::File) -> io::Result<Seen> {
    file.metadata().map(seen)
}

/// Windows — 볼륨 일련번호·파일 인덱스·링크 수는 안정판 std 로 읽을 수 없어(`windows_by_handle` 불안정) `winapi-util` 로
/// 읽는다(`GetFileInformationByHandle`). 링크를 따라가지 않고 연 핸들 하나에서 종류까지 함께 읽는다 — 경로로 두 번 보면 그 사이에
/// 바뀔 수 있다. 여는 방식은 std 의 `symlink_metadata` 와 같다(접근 권한 0, 폴더도 연다).
#[cfg(windows)]
fn lstat(path: &str) -> io::Result<Seen> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    fstat(&file)
}
#[cfg(windows)]
fn fstat(file: &std::fs::File) -> io::Result<Seen> {
    let info = winapi_util::file::information(file)?;
    Ok(Seen {
        meta: file.metadata()?,
        id: StagedId(info.volume_serial_number(), info.file_index()),
        links: info.number_of_links(),
    })
}

fn same_file(s: &Seen, id: StagedId) -> bool {
    s.meta.file_type().is_file() && s.id == id
}

/// 대기 자리를 비운다(TS 의 `unlink`) — 심링크는 링크만 지우고 폴더는 남긴다. Windows 의 `remove_file` 은 폴더 링크를 지우지
/// 못하므로(libuv 의 `unlink` 는 지운다) 폴더 링크일 때만 `remove_dir` 로 링크를 지운다 — 가리키는 폴더는 그대로다.
fn remove_staged(staged: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if std::fs::symlink_metadata(staged).is_ok_and(|m| m.file_type().is_symlink_dir()) {
            let _ = std::fs::remove_dir(staged);
            return;
        }
    }
    let _ = std::fs::remove_file(staged);
}

/// 연 대기 파일이 검사한 파일이면 그 핸들에서 배타적으로 만든 대상으로 복사한다 — 대상이 이미 있으면 `Ok(false)`. 도중에
/// 실패하면 만든 대상을 지운다. 모드는 원본을 따른다. 문구는 TS(`FileHandle` 의 `open`·`read`·`write`·`fchmod`)와 같다.
fn copy_exclusive(staged: &str, dest: &str, id: StagedId) -> Result<bool, String> {
    use std::io::{Read, Write};
    let mut from =
        std::fs::File::open(staged).map_err(|e| node_error::format(&e, "open", Some(staged)))?;
    let opened = fstat(&from).map_err(|e| node_error::format(&e, "fstat", None))?;
    if !same_file(&opened, id) {
        return Err(NOT_PLAIN.to_owned());
    }
    let mut to = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
    {
        Ok(f) => f,
        Err(e) if node_error::code(&e) == Some("EEXIST") => return Ok(false),
        Err(e) => return Err(node_error::format(&e, "open", Some(dest))),
    };
    let mut buf = vec![0u8; COPY_CHUNK];
    let copied = (|| loop {
        let n = from
            .read(&mut buf)
            .map_err(|e| node_error::format(&e, "read", None))?;
        if n == 0 {
            return to
                .set_permissions(opened.meta.permissions())
                .map_err(|e| node_error::format(&e, "fchmod", None));
        }
        to.write_all(buf.get(..n).unwrap_or_default())
            .map_err(|e| node_error::format(&e, "write", None))?;
    })();
    if let Err(e) = copied {
        drop(to);
        let _ = std::fs::remove_file(dest);
        return Err(e);
    }
    Ok(true)
}

/// 배타적으로 옮긴다 — 대상이 이미 있으면 `Ok(false)`. 옮긴 대상이 검사한 파일이 아니면 지우고 실패한다. `link` 는 테스트가
/// 오류 코드·바꿔 치기를 주입하는 자리다.
fn move_exclusive(
    staged: &str,
    dest: &str,
    id: StagedId,
    link: &dyn Fn(&str, &str) -> io::Result<()>,
) -> Result<bool, String> {
    if let Err(e) = link(staged, dest) {
        let code = node_error::code(&e);
        if code == Some("EEXIST") {
            return Ok(false);
        }
        if !code.is_some_and(|c| COPY_FALLBACK_CODES.contains(&c)) {
            return Err(two_path_error(&e, "link", staged, dest));
        }
        return copy_exclusive(staged, dest, id);
    }
    let placed = lstat(dest).map_err(|e| node_error::format(&e, "lstat", Some(dest)))?;
    if !same_file(&placed, id) {
        let _ = std::fs::remove_file(dest);
        return Err(NOT_PLAIN.to_owned());
    }
    Ok(true)
}

fn place_with(
    base: &str,
    guard: &GitGuard,
    suggested: &str,
    staged: &str,
    link: &dyn Fn(&str, &str) -> io::Result<()>,
) -> Result<String, PlaceError> {
    let name = download_name(suggested);
    let st = lstat(staged)
        .map_err(|e| PlaceError::Failed(node_error::format(&e, "lstat", Some(staged))))?;
    if !st.meta.file_type().is_file() || st.links != 1 {
        return Err(PlaceError::Failed(NOT_PLAIN.to_owned()));
    }
    let id = st.id;
    for n in 0..BROWSER_DOWNLOAD_NAME_TRIES {
        let rel = candidate(name, n);
        let abs = scope::safe_from(base, Some(&rel))
            .and_then(|abs| assert_git_path_allowed(guard, &abs, Some(&rel), false).map(|()| abs))
            .map_err(PlaceError::Rejected)?;
        if move_exclusive(staged, &abs, id, link).map_err(PlaceError::Failed)? {
            return Ok(rel);
        }
    }
    Err(PlaceError::Failed(format!(
        "같은 이름의 파일이 너무 많아 저장하지 않았습니다: {name}"
    )))
}

/// 대기 파일을 연결 폴더(`base`)로 옮기고 저장된 이름(`base` 기준)을 돌려준다. 어느 결과든 대기 파일은 지운다.
pub fn place_download(
    base: &str,
    guard: &GitGuard,
    suggested: &str,
    staged: &str,
) -> Result<String, PlaceError> {
    let out = place_with(base, guard, suggested, staged, &|a, b| {
        std::fs::hard_link(a, b)
    });
    remove_staged(staged);
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::cell::Cell;
    use std::io;

    use super::{NOT_PLAIN, PlaceError, candidate, place_download, place_with};
    use crate::git_trust::GitGuard;

    struct Tmp(String);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn tmp(tag: &str) -> Tmp {
        let raw = std::env::temp_dir().join(format!("omk-dlplace-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raw);
        std::fs::create_dir_all(raw.join("root")).unwrap();
        std::fs::create_dir_all(raw.join("staging")).unwrap();
        Tmp(crate::realpath::native(raw).unwrap())
    }
    /// 연결 폴더 `<임시>/root` 와 대기 파일 `<임시>/staging/guid-1` — OS 구분자로 잇는다. 스코프 가드는 base 를 글자로
    /// 견주므로(TS `scope.ts` 와 같다) Windows 에서 `/` 로 이은 base 는 그 아래 경로가 전부 폴더 밖으로 판정된다.
    fn root_and_staged(t: &Tmp) -> (String, String) {
        (at(&t.0, "root"), at(&t.0, "staging/guid-1"))
    }
    fn at(dir: &str, rel: &str) -> String {
        crate::node_path::join(&[dir, rel])
    }
    /// 심링크 — Windows 는 대상이 폴더면 폴더 링크로 만든다(관리자·개발자 모드가 필요하다, GitHub 러너는 관리자).
    fn symlink(target: &str, link: &str) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        if std::path::Path::new(target).is_dir() {
            std::os::windows::fs::symlink_dir(target, link).unwrap();
        } else {
            std::os::windows::fs::symlink_file(target, link).unwrap();
        }
    }
    fn errno(n: i32) -> io::Error {
        io::Error::from_raw_os_error(n)
    }
    /// 오류 코드의 이 OS 원시 번호. Unix 쪽은 macOS errno 다(ENOTSUP 45). Windows 는 Win32 번호이고 libuv 가 그 이름으로
    /// 옮긴다(`node_error` 의 `WIN32` 표) — ERROR_NOT_SAME_DEVICE·ERROR_ACCESS_DENIED·ERROR_NOT_SUPPORTED·ERROR_NOACCESS.
    #[cfg(not(windows))]
    const EXDEV: i32 = 18;
    #[cfg(not(windows))]
    const EPERM: i32 = 1;
    #[cfg(not(windows))]
    const ENOTSUP: i32 = 45;
    #[cfg(not(windows))]
    const EACCES: i32 = 13;
    #[cfg(windows)]
    const EXDEV: i32 = 17;
    #[cfg(windows)]
    const EPERM: i32 = 5;
    #[cfg(windows)]
    const ENOTSUP: i32 = 50;
    #[cfg(windows)]
    const EACCES: i32 = 998;

    /// TS `download-place.test.ts` 의 EXDEV 두 건 — link 가 EXDEV 면 복사로 옮기고, 복사도 덮어쓰지 않는다.
    #[test]
    fn copy_branch_on_exdev_and_no_overwrite() {
        let t = tmp("exdev");
        let (root, staged) = root_and_staged(&t);
        let guard = GitGuard {
            root: root.clone(),
            dirs: vec![],
        };
        let calls = Cell::new(0);
        let exdev = |_: &str, _: &str| {
            calls.set(calls.get() + 1);
            Err(errno(EXDEV))
        };
        std::fs::write(&staged, "copied").unwrap();
        assert_eq!(
            place_with(&root, &guard, "report.txt", &staged, &exdev),
            Ok("report.txt".to_owned())
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(
            std::fs::read_to_string(at(&root, "report.txt")).unwrap(),
            "copied"
        );
        std::fs::write(&staged, "second").unwrap();
        assert_eq!(
            place_with(&root, &guard, "report.txt", &staged, &exdev),
            Ok("report (1).txt".to_owned())
        );
        assert_eq!(
            std::fs::read_to_string(at(&root, "report.txt")).unwrap(),
            "copied"
        );
        assert_eq!(
            std::fs::read_to_string(at(&root, "report (1).txt")).unwrap(),
            "second"
        );
    }

    /// 세 코드(EXDEV·EPERM·ENOTSUP)만 복사로 — EACCES(같은 ErrorKind 의 다른 코드)·ENOSPC 는 link 문구로 실패.
    #[test]
    fn only_three_codes_fall_back_to_copy() {
        let t = tmp("codes");
        let (root, staged) = root_and_staged(&t);
        let guard = GitGuard {
            root: root.clone(),
            dirs: vec![],
        };
        std::fs::write(&staged, "x").unwrap();
        let mut copied = vec![];
        for (n, name) in [(EXDEV, "a"), (EPERM, "b"), (ENOTSUP, "c")] {
            let r = place_with(&root, &guard, name, &staged, &move |_: &str, _: &str| {
                Err(errno(n))
            });
            copied.push(r);
        }
        assert_eq!(
            copied,
            [Ok("a".to_owned()), Ok("b".to_owned()), Ok("c".to_owned())]
        );
        let eacces = place_with(&root, &guard, "d", &staged, &|_: &str, _: &str| {
            Err(errno(EACCES))
        });
        assert_eq!(
            eacces,
            Err(PlaceError::Failed(format!(
                "EACCES: permission denied, link '{staged}' -> '{}'",
                at(&root, "d")
            )))
        );
        assert!(std::fs::symlink_metadata(at(&root, "d")).is_err());
    }

    /// 대기 자리가 심링크면(폴더 밖 파일·상대 경로·링크의 링크) 옮기지 않는다 — 링크만 지우고 대상 파일은 그대로(D-5).
    #[test]
    fn staged_symlink_is_not_placed() {
        let t = tmp("stlink");
        let (root, staged) = root_and_staged(&t);
        let guard = GitGuard {
            root: root.clone(),
            dirs: vec![],
        };
        let secret = at(&t.0, "outside/s");
        let link = at(&t.0, "outside/l");
        std::fs::create_dir_all(at(&t.0, "outside")).unwrap();
        std::fs::write(&secret, "secret").unwrap();
        symlink(&secret, &link);
        for target in [secret.clone(), at("..", "outside/s"), link] {
            symlink(&target, &staged);
            assert_eq!(
                place_download(&root, &guard, "got.txt", &staged),
                Err(PlaceError::Failed(NOT_PLAIN.to_owned())),
                "{target}"
            );
            assert!(std::fs::symlink_metadata(&staged).is_err());
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        }
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "secret");
    }

    /// 끊긴·순환 심링크도 같은 문구로 실패하고 아무것도 만들지 않는다.
    #[test]
    fn staged_symlink_dangling_or_loop_is_not_placed() {
        let t = tmp("stbad");
        let (root, staged) = root_and_staged(&t);
        let guard = GitGuard {
            root: root.clone(),
            dirs: vec![],
        };
        for target in [at(&t.0, "outside-none"), staged.clone()] {
            symlink(&target, &staged);
            assert_eq!(
                place_download(&root, &guard, "got.txt", &staged),
                Err(PlaceError::Failed(NOT_PLAIN.to_owned()))
            );
            assert!(std::fs::symlink_metadata(&staged).is_err());
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        }
    }

    /// 대기 자리가 폴더(또는 폴더로 가는 심링크)면 같은 문구로 실패한다 — 대상이 있어도 다음 이름을 보지 않는다. 폴더는 남는다.
    #[test]
    fn staged_dir_is_not_placed() {
        let t = tmp("stdir");
        let (root, staged) = root_and_staged(&t);
        let guard = GitGuard {
            root: root.clone(),
            dirs: vec![],
        };
        let not_plain = Err(PlaceError::Failed(NOT_PLAIN.to_owned()));
        let outside = at(&t.0, "outside");
        std::fs::create_dir_all(&outside).unwrap();
        symlink(&outside, &staged);
        assert_eq!(place_download(&root, &guard, "got.txt", &staged), not_plain);
        assert!(std::fs::symlink_metadata(&staged).is_err());
        assert!(std::fs::symlink_metadata(&outside).unwrap().is_dir());
        std::fs::create_dir(&staged).unwrap();
        std::fs::write(at(&root, "got.txt"), "old").unwrap();
        assert_eq!(place_download(&root, &guard, "got.txt", &staged), not_plain);
        assert!(std::fs::symlink_metadata(&staged).unwrap().is_dir());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    }

    /// 대기 자리가 폴더 밖 파일의 하드링크면(링크 수 2) 옮기지 않는다 — 대기 자리만 지우고 원래 파일은 그대로.
    #[test]
    fn staged_hardlink_is_not_placed() {
        let t = tmp("sthard");
        let (root, staged) = root_and_staged(&t);
        let guard = GitGuard {
            root: root.clone(),
            dirs: vec![],
        };
        let victim = at(&t.0, "victim");
        std::fs::write(&victim, "keep").unwrap();
        std::fs::hard_link(&victim, &staged).unwrap();
        assert_eq!(
            place_download(&root, &guard, "got.txt", &staged),
            Err(PlaceError::Failed(NOT_PLAIN.to_owned()))
        );
        assert!(std::fs::symlink_metadata(&staged).is_err());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
    }

    /// 검사 뒤 link 가 대기 자리 대신 폴더 밖 파일을 링크하면(바꿔 치기) 만든 대상을 지우고 실패한다(D-6).
    #[test]
    fn swapped_after_check_link_is_undone() {
        let t = tmp("swaplink");
        let (root, staged) = root_and_staged(&t);
        let victim = at(&t.0, "staging/victim");
        let guard = GitGuard {
            root: root.clone(),
            dirs: vec![],
        };
        std::fs::write(&victim, "keep").unwrap();
        std::fs::write(&staged, "mine").unwrap();
        let other = |_: &str, dest: &str| std::fs::hard_link(&victim, dest);
        assert_eq!(
            place_with(&root, &guard, "report.txt", &staged, &other),
            Err(PlaceError::Failed(NOT_PLAIN.to_owned()))
        );
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
    }

    /// 복사 갈래에서 연 대기 파일이 검사한 파일과 다르면(EXDEV 직전 바꿔 치기) 대상을 만들지 않는다(D-7).
    #[test]
    fn swapped_before_copy_is_not_copied() {
        let t = tmp("swapcopy");
        let (root, staged) = root_and_staged(&t);
        let guard = GitGuard {
            root: root.clone(),
            dirs: vec![],
        };
        std::fs::write(&staged, "mine").unwrap();
        let swap = |from: &str, _: &str| {
            // 원본을 살려 둔다 — 지우면 Linux 는 같은 inode 번호를 새 파일에 다시 준다
            std::fs::rename(from, format!("{from}.orig"))?;
            std::fs::write(from, "swapped")?;
            Err(errno(EXDEV))
        };
        assert_eq!(
            place_with(&root, &guard, "report.txt", &staged, &swap),
            Err(PlaceError::Failed(NOT_PLAIN.to_owned()))
        );
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn candidate_names() {
        assert_eq!(candidate("a.tar.gz", 1), "a.tar (1).gz");
        assert_eq!(candidate(".bashrc", 2), ".bashrc (2)");
        assert_eq!(candidate("noext", 3), "noext (3)");
        assert_eq!(candidate("a.", 1), "a (1).");
    }
}
