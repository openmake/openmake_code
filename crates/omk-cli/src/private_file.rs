//! `~/.openmake` 아래의 내 파일 — 심볼릭 링크와 남의 것은 읽지도 쓰지도 않는다. Windows 에서는 소유자와 권한을 보지 않는다(사용자 폴더의
//! ACL 을 물려받는다).

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::Read;
use std::path::Path;

pub(crate) fn failed(what: &str, p: &Path, e: &std::io::Error) -> String {
    format!("{what} ({}): {e}", p.display())
}

#[cfg(unix)]
fn mine(m: &Metadata) -> bool {
    std::os::unix::fs::MetadataExt::uid(m) == rustix::process::getuid().as_raw()
}

#[cfg(not(unix))]
fn mine(_: &Metadata) -> bool {
    true
}

#[cfg(unix)]
fn same(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

#[cfg(not(unix))]
fn same(_: &Metadata, _: &Metadata) -> bool {
    true
}

/// 내 것이고 링크가 아닌가 — 없으면 `None`.
pub(crate) fn look(p: &Path) -> Result<Option<Metadata>, String> {
    let m = match fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(failed("확인하지 못했습니다", p, &e)),
    };
    if m.file_type().is_symlink() {
        return Err(format!("심볼릭 링크라 쓰지 않습니다: {}", p.display()));
    }
    if !mine(&m) {
        return Err(format!(
            "다른 사용자의 것이라 쓰지 않습니다: {}",
            p.display()
        ));
    }
    Ok(Some(m))
}

/// 폴더가 쓸 만한가 — 없으면 `false`.
pub(crate) fn folder_ok(p: &Path) -> Result<bool, String> {
    match look(p)? {
        None => Ok(false),
        Some(m) if m.is_dir() => Ok(true),
        Some(_) => Err(format!("폴더가 아닙니다: {}", p.display())),
    }
}

/// 있는 파일을 연다 — 없으면 `None`.
pub(crate) fn open(p: &Path, append: bool, max: u64) -> Result<Option<File>, String> {
    let Some(seen) = look(p)? else {
        return Ok(None);
    };
    if !seen.is_file() {
        return Err(format!("파일이 아닙니다: {}", p.display()));
    }
    if seen.len() > max {
        return Err(format!(
            "파일이 너무 큽니다({} bytes): {}",
            seen.len(),
            p.display()
        ));
    }
    let f = OpenOptions::new()
        .read(true)
        .append(append)
        .open(p)
        .map_err(|e| failed("파일을 열지 못했습니다", p, &e))?;
    // 보는 것과 여는 것 사이에 바뀌었으면 쓰지 않는다.
    match f.metadata() {
        Ok(now) if same(&now, &seen) => Ok(Some(f)),
        _ => Err(format!("여는 동안 파일이 바뀌었습니다: {}", p.display())),
    }
}

/// 나만 읽고 쓰는 파일인가.
#[cfg(unix)]
fn only_mine(f: &File) -> bool {
    use std::os::unix::fs::PermissionsExt;
    f.metadata()
        .is_ok_and(|m| m.permissions().mode() & 0o077 == 0)
}

#[cfg(not(unix))]
fn only_mine(_: &File) -> bool {
    true
}

/// 폴더 `dir` 의 글 파일 하나 — 없으면 `None`. `secret` 이면 0600 이어야 한다.
pub(crate) fn read_text(
    dir: &Path,
    name: &str,
    max: u64,
    secret: bool,
) -> Result<Option<String>, String> {
    if !folder_ok(dir)? {
        return Ok(None);
    }
    let path = dir.join(name);
    let Some(mut f) = open(&path, false, max)? else {
        return Ok(None);
    };
    if secret && !only_mine(&f) {
        return Err(format!(
            "다른 사용자가 읽거나 고칠 수 있는 권한입니다 — `chmod 600 {}` 로 좁히세요",
            path.display()
        ));
    }
    let mut text = String::new();
    f.read_to_string(&mut text)
        .map_err(|e| failed("파일을 읽지 못했습니다", &path, &e))?;
    Ok(Some(text))
}
