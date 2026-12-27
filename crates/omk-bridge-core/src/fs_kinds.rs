//! 파일 kind 처리 — TS `core.ts` 의 resolveBase·read·write·list·walk(listAll)·delete·folders.
//!
//! 모두 동기 함수다. 시간 제한과 동시 작업 상한은 `timed_fs` 가 바깥에서 건다.
//! 경로는 `scope::safe_from` 으로 확정한 어휘적 경로를 쓰고(읽기·쓰기·지우기는 `scoped_file` 이 연 파일을 다시 대조한다), OS 오류는 Node 형식 문구로 낸다(`node_error`).
//! 폴더 항목은 이름(바이트)순이다 — Node 의 `readdir` 는 libuv `scandir` 가 strcmp 로 정렬해 돌려준다.

use std::fs;

use crate::closed::Closed;
use crate::code_nav::is_read_restricted;
use crate::constants::{FOLDERS_MAX_ENTRIES, LIST_ALL_MAX};
use crate::git_trust::GitGuard;
use crate::scope::safe_from;
use crate::scoped_file::{self, FileScope};
use crate::{base64_lenient, node_error, node_path};

/// Node 는 NUL 이 든 경로를 시스템 호출 전에 거절한다 — 호출 자리마다 같은 순서로 본다.
pub(crate) fn no_nul(p: &str) -> Result<(), String> {
    if p.contains('\0') {
        return Err(node_error::null_bytes(p));
    }
    Ok(())
}

pub(crate) struct Entry {
    /// UTF-8 이 아닌 이름은 APFS 에서 생기지 않는다.
    pub(crate) name: String,
    pub(crate) is_dir: bool,
    pub(crate) is_symlink: bool,
    /// 일반 파일(심링크를 따라가지 않는다) — code_nav 훑기가 쓴다.
    pub(crate) is_file: bool,
}

/// `fs.promises.readdir(dir, { withFileTypes: true })` — 심링크는 따라가지 않는다.
pub(crate) fn read_dir_sorted(dir: &str) -> Result<Vec<Entry>, String> {
    let scandir = |e: std::io::Error| node_error::format(&e, "scandir", Some(dir));
    let mut out = Vec::new();
    for e in fs::read_dir(dir).map_err(scandir)? {
        let e = e.map_err(scandir)?;
        let name = e.file_name().to_string_lossy().into_owned();
        let ft = e.file_type().map_err(|err| {
            let p = node_path::join(&[dir, &name]);
            node_error::format(&err, "lstat", Some(&p))
        })?;
        out.push(Entry {
            name,
            is_dir: ft.is_dir(),
            is_symlink: ft.is_symlink(),
            is_file: ft.is_file(),
        });
    }
    out.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    Ok(out)
}

/// 폴더 선택(`folder` 필드) — 루트 기준 상대경로를 스코프 재검증 후 실행 base 로 쓴다.
/// 서버는 기기가 `folders` 로 알린 값만 돌려보내지만 여기서 다시 스코프를 강제한다(2중 방어).
pub fn resolve_base(root: &str, folder: Option<&str>) -> Result<String, String> {
    let Some(folder) = folder else {
        return Ok(root.to_owned());
    };
    let base = safe_from(root, Some(folder))?;
    match fs::metadata(&base) {
        Ok(m) if m.is_dir() => Ok(base),
        _ => Err(format!("실행 폴더가 존재하지 않습니다: {folder}")),
    }
}

/// 파일 내용 — [`crate::scoped_file::read_scoped`]. `root` 는 연결할 때 푼 폴더, `base` 는 그 안의 실행 폴더다.
pub fn read(root: &str, base: &str, path: Option<&str>, closed: &Closed) -> Result<String, String> {
    scoped_file::read_scoped(FileScope { root, base, closed }, path)
}

/// 중간 폴더를 만들고 덮어쓴다([`crate::scoped_file::write_scoped`]). `content_b64` 가 없으면 빈 파일이다.
/// `git`: 파일 kind 가드 — exec 프로파일과 같은 git 금지 경로 + 연결 폴더 루트 `.git` 의 이름 가드(설계 D-4, 리뷰 N1).
pub fn write(
    root: &str,
    base: &str,
    path: Option<&str>,
    content_b64: Option<&str>,
    git: &GitGuard,
    closed: &Closed,
) -> Result<(), String> {
    let bytes = base64_lenient::decode(content_b64.unwrap_or(""));
    scoped_file::write_scoped(FileScope { root, base, closed }, path, &bytes, git, true)
}

/// 푼 경로 — 닫힌 자리면 거절한다. 풀지 못하면 받은 경로 그대로다(읽을 때의 오류로 드러난다).
fn open_dir(abs: &str, rel: Option<&str>, closed: &Closed) -> Result<String, String> {
    let real = crate::realpath::native(abs).unwrap_or_else(|_| abs.to_owned());
    closed.check(&real, rel)?;
    Ok(real)
}

/// 진단·시험 찾기가 볼 경로 — 폴더 안이고 닫힌 자리가 아니어야 한다. 심링크는 풀지 않은 채 돌려준다.
pub(crate) fn open_from(base: &str, rel: Option<&str>, closed: &Closed) -> Result<String, String> {
    let abs = safe_from(base, rel)?;
    open_dir(&abs, rel, closed)?;
    Ok(abs)
}

/// 나열 결과 — 자격증명 이름과 닫힌 자리는 code_nav 처럼 `entries` 에서 빼고 `skipped` 에 센다.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<String>,
    pub skipped: usize,
}

/// 폴더 항목 — 폴더는 `/` 접미사(모델이 폴더를 파일로 알고 read 하다 실패하지 않게). 폴더 심링크는 접미사가 없다.
pub fn list(base: &str, path: Option<&str>, closed: &Closed) -> Result<Listing, String> {
    let abs = safe_from(base, path)?;
    no_nul(&abs)?;
    let real = open_dir(&abs, path, closed)?;
    let mut out = Listing::default();
    for e in read_dir_sorted(&real)? {
        if is_read_restricted(&e.name) || closed.has(&node_path::join(&[&real, &e.name])) {
            out.skipped += 1;
        } else if e.is_dir {
            out.entries.push(format!("{}/", e.name));
        } else {
            out.entries.push(e.name);
        }
    }
    Ok(out)
}

/// base 아래 파일 전부(base 기준 상대경로), 깊이 우선. 심링크는 나열하지 않는다.
/// `LIST_ALL_MAX` 에서 조용히 끊긴다(잘렸다는 표시가 없다 — TS 그대로). 재귀 대신 명시적 스택을 쓴다.
pub fn list_all(base: &str, closed: &Closed) -> Result<Listing, String> {
    let real = open_dir(base, None, closed)?;
    let mut out = Listing::default();
    let base = real.as_str();
    let mut stack = vec![(real.clone(), read_dir_sorted(base)?.into_iter())];
    while let Some((dir, entries)) = stack.last_mut() {
        let Some(e) = entries.next() else {
            stack.pop();
            continue;
        };
        if e.is_symlink {
            continue;
        }
        let p = node_path::join(&[dir.as_str(), &e.name]);
        if is_read_restricted(&e.name) || closed.has(&p) {
            out.skipped += 1;
            continue;
        }
        if e.is_dir {
            let children = read_dir_sorted(&p)?.into_iter();
            stack.push((p, children));
        } else {
            out.entries.push(node_path::relative(base, &p));
        }
        if out.entries.len() >= LIST_ALL_MAX {
            break;
        }
    }
    Ok(out)
}

/// 파일이나 링크 하나를 지운다(TS 의 `unlink`) — 링크는 가리키는 것을 두고 링크만 지우고, 폴더는 지우지 않는다. Windows 의
/// `remove_file` 은 폴더 링크(junction·디렉터리 심링크)를 거절하므로(libuv 의 `unlink` 는 지운다) 그때만 `remove_dir` 로 링크를 지운다.
pub(crate) fn unlink(path: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink_dir()) {
            return fs::remove_dir(path);
        }
    }
    fs::remove_file(path)
}

/// 파일·폴더(재귀) 삭제 — [`crate::scoped_file::delete_scoped`]. 없는 경로는 성공이다. 심링크는 링크만 지운다 — 밖을 가리키는 링크는
/// 스코프 검사가 대상을 보므로 지울 수 없다(TS 그대로).
pub fn delete(
    root: &str,
    base: &str,
    path: Option<&str>,
    git: &GitGuard,
    closed: &Closed,
) -> Result<(), String> {
    scoped_file::delete_scoped(FileScope { root, base, closed }, path, Some(git))
}

/// 하위 폴더 열거(폴더 선택). `path` 는 **연결 루트 기준**이고 결과도 루트 기준 상대경로다.
/// 숨김·심링크·파일·닫힌 자리는 빼고, `FOLDERS_MAX_ENTRIES` 를 넘는 폴더가 있으면 `truncated`.
pub fn folders(
    root: &str,
    path: Option<&str>,
    closed: &Closed,
) -> Result<(Vec<String>, bool), String> {
    let dir_abs = safe_from(root, path)?;
    no_nul(&dir_abs)?;
    let real = open_dir(&dir_abs, path, closed)?;
    let mut entries = Vec::new();
    let mut truncated = false;
    for e in read_dir_sorted(&real)? {
        let shut = || closed.has(&node_path::join(&[&real, &e.name]));
        if !e.is_dir || e.name.starts_with('.') || shut() {
            continue;
        }
        if entries.len() >= FOLDERS_MAX_ENTRIES {
            truncated = true;
            break;
        }
        entries.push(node_path::relative_slash(
            root,
            &node_path::join(&[&dir_abs, &e.name]),
        ));
    }
    Ok((entries, truncated))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    #[cfg(unix)]
    use super::write;
    use super::{folders, list, list_all};
    use crate::closed::NONE;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    struct Tmp(String);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn tmp(tag: &str) -> Tmp {
        let raw = std::env::temp_dir().join(format!("omk-fs-kinds-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&raw).unwrap();
        Tmp(crate::realpath::native(raw).unwrap())
    }

    /// Node readdir 와 같이 이름 바이트순 — 만든 순서와 무관하다.
    #[test]
    fn entries_are_name_sorted_and_list_all_is_depth_first() {
        let t = tmp("order");
        for d in ["b", "a/z", "a/c"] {
            std::fs::create_dir_all(format!("{}/{d}", t.0)).unwrap();
        }
        for f in ["c.txt", "B.txt", "a/z/2", "a/c/1", "a/0", "b/9"] {
            std::fs::write(format!("{}/{f}", t.0), b"").unwrap();
        }
        assert_eq!(
            list(&t.0, None, &NONE).unwrap().entries,
            ["B.txt", "a/", "b/", "c.txt"]
        );
        // listAll 은 OS 구분자다 — TS `core.ts` 의 walk 가 `path.relative` 를 그대로 낸다(Windows 는 `a\0`). `/` 로 바꾸는 것은
        // folders·code_nav 뿐이다.
        let sep = |p: &str| p.replace('/', std::path::MAIN_SEPARATOR_STR);
        assert_eq!(
            list_all(&t.0, &NONE).unwrap().entries,
            ["B.txt", "a/0", "a/c/1", "a/z/2", "b/9", "c.txt"].map(sep)
        );
    }

    /// 판정한 실제 경로를 읽는다 — 읽지 못한 오류에 적히는 경로로 본다.
    #[cfg(unix)]
    #[test]
    fn lists_read_the_judged_path() {
        let t = tmp("judged");
        std::fs::write(format!("{}/f", t.0), b"").unwrap();
        std::os::unix::fs::symlink("f", format!("{}/l", t.0)).unwrap();
        let real = format!("'{}/f'", t.0);
        for e in [
            list(&t.0, Some("l"), &NONE).unwrap_err(),
            folders(&t.0, Some("l"), &NONE).unwrap_err(),
        ] {
            assert!(e.contains(&real), "{e}");
        }
    }

    /// 상한을 넘으면 이름순으로 앞의 것만 남는다(TS 와 같은 항목).
    #[test]
    fn caps_keep_the_first_entries_by_name() {
        let t = tmp("cap");
        for i in 0..201 {
            std::fs::create_dir(format!("{}/d{i:03}", t.0)).unwrap();
        }
        let (entries, truncated) = folders(&t.0, None, &NONE).unwrap();
        assert!(truncated);
        assert_eq!(entries.first().map(String::as_str), Some("d000"));
        assert_eq!(entries.last().map(String::as_str), Some("d199"));
        let t2 = tmp("cap-all");
        for i in 0..1001 {
            std::fs::write(format!("{}/f{i:04}", t2.0), b"").unwrap();
        }
        let all = list_all(&t2.0, &NONE).unwrap().entries;
        assert_eq!(
            (all.len(), all.last().map(String::as_str)),
            (1000, Some("f0999"))
        );
    }

    /// 상위 폴더를 만들지 못한 문구는 실패한 **구간**의 경로를 적는다 — Node 24.22.2 `fsp.mkdir(…, { recursive: true })` 실측과 같다.
    #[cfg(unix)]
    #[test]
    fn write_reports_the_failed_segment_like_node() {
        let t = tmp("mkdirp");
        let ro = format!("{}/ro", t.0);
        std::fs::create_dir(&ro).unwrap();
        std::fs::write(format!("{}/f", t.0), b"").unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
        let long = "y".repeat(300);
        let guard = crate::git_trust::GitGuard {
            root: t.0.clone(),
            dirs: Vec::new(),
        };
        let try_write = |rel: &str| {
            write(&t.0, &t.0, Some(rel), None, &guard, &NONE).map_err(|e| e.replace(&t.0, "<T>"))
        };
        let got = [
            "ro/a/b/x.txt",
            "f/x.txt",
            "f/x/y/z.txt",
            &format!("x/{long}/z.txt"),
        ]
        .map(|rel| try_write(rel).unwrap_err());
        let made = try_write("d/x/y.txt");
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            got,
            [
                "EACCES: permission denied, mkdir '<T>/ro/a'".to_owned(),
                "EEXIST: file already exists, mkdir '<T>/f'".to_owned(),
                "ENOTDIR: not a directory, mkdir '<T>/f/x/y'".to_owned(),
                format!("ENAMETOOLONG: name too long, mkdir '<T>/x/{long}'"),
            ]
        );
        assert_eq!(made, Ok(()));
    }
}
