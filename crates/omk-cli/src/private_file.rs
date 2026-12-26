//! `~/.openmake` 아래의 내 파일 — 심볼릭 링크와 남의 것은 읽지도 쓰지도 않는다. Windows 에서는 소유자와 권한을 보지 않는다(사용자 폴더의
//! ACL 을 물려받는다).

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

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

/// 나만 들어가는 폴더로 만든다. 이미 있으면 권한을 좁힌다.
pub(crate) fn private_dir(p: &Path) -> Result<(), String> {
    if !folder_ok(p)? {
        let mut b = fs::DirBuilder::new();
        b.recursive(false);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        match b.create(p) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(failed("폴더를 만들지 못했습니다", p, &e));
            }
            _ => {}
        }
        folder_ok(p)?;
    }
    #[cfg(unix)]
    fs::set_permissions(p, std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .map_err(|e| failed("권한을 바꾸지 못했습니다", p, &e))?;
    Ok(())
}

pub(crate) const IN_USE: &str = "다른 창에서 쓰는 중인 세션입니다";

/// 덧붙이려고 여는 방식.
///
/// Windows 는 쥔 동안 남이 읽기만 하게 연다 — 거기서 파일 잠금(`File::lock`)은 강제라 남의 읽기까지 막고, 그러면 쓰는 중인 세션이
/// 목록에서 "읽지 못함"이 된다. 둘째로 쓰려는 쪽은 여는 데서 막힌다([`busy`]).
pub(crate) fn writer() -> OpenOptions {
    let mut o = OpenOptions::new();
    // 읽기도 연다 — 이어 할 때 같은 핸들로 읽는다.
    o.read(true).append(true);
    #[cfg(windows)]
    {
        const FILE_SHARE_READ: u32 = 1;
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, FILE_SHARE_READ);
    }
    o
}

/// 다른 창이 쥐고 있어 난 오류인가. 잠금 위반(33)은 파일을 잠그는 v0.9.0 이 쥔 것이다.
#[cfg(windows)]
pub(crate) fn busy(e: &std::io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    matches!(
        e.raw_os_error(),
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
    )
}

#[cfg(not(windows))]
pub(crate) fn busy(_: &std::io::Error) -> bool {
    false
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
    let opened = if append {
        writer().open(p)
    } else {
        File::open(p)
    };
    let f = opened.map_err(|e| {
        if append && busy(&e) {
            IN_USE.to_owned()
        } else {
            failed("파일을 열지 못했습니다", p, &e)
        }
    })?;
    // 보는 것과 여는 것 사이에 바뀌었으면 쓰지 않는다.
    match f.metadata() {
        Ok(now) if same(&now, &seen) => Ok(Some(f)),
        _ => Err(format!("여는 동안 파일이 바뀌었습니다: {}", p.display())),
    }
}

/// 여러 창이 함께 덧붙이는 파일에 글을 한 번에 쓴다 — 없으면 나만 읽게 만들고, `max` 를 넘을 것이면 쓰지 않는다.
pub(crate) fn append_to(p: &Path, text: &str, max: u64) -> Result<(), String> {
    let mut o = OpenOptions::new();
    o.append(true);
    let len = match look(p)? {
        Some(m) if !m.is_file() => return Err(format!("파일이 아닙니다: {}", p.display())),
        Some(m) => m.len(),
        None => {
            // 그 사이 다른 창이 만들었으면 그것에 쓴다.
            o.create(true);
            0
        }
    };
    if len + text.len() as u64 > max {
        return Ok(());
    }
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(p)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| failed("파일에 쓰지 못했습니다", p, &e))
}

/// 새 파일을 만들어 쓴다. `private` 이면 나만 읽는다.
pub(crate) fn write_new(p: &Path, text: &str, private: bool) -> std::io::Result<()> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    o.open(p)?.write_all(text.as_bytes())
}

/// 임시 파일이 이보다 오래 남아 있으면 쓰다 끝난 실행의 것이다.
const TMP_KEEP: Duration = Duration::from_secs(60 * 60);

/// 쓰다 끝난 실행이 남긴 `name` 의 임시 파일을 지운다.
fn sweep_tmp(dir: &Path, name: &str) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let file = e.file_name().to_string_lossy().into_owned();
        let tmp = file.strip_prefix(name).is_some_and(|r| r.ends_with(".tmp"));
        let age = e.metadata().and_then(|m| m.modified()).ok();
        let age = age.and_then(|t| t.elapsed().ok());
        if tmp && age.is_some_and(|a| a > TMP_KEEP) {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// 폴더 `dir` 의 파일을 통째로 바꾼다(나만 읽는다) — 반쯤 쓴 것이 보이지 않는다. 여러 창이 함께 바꾸면 하나가 남는다.
pub(crate) fn replace(dir: &Path, name: &str, text: &str) -> Result<(), String> {
    static MADE: AtomicU32 = AtomicU32::new(0);
    let nth = MADE.fetch_add(1, Ordering::Relaxed);
    let to = dir.join(name);
    let tmp = dir.join(format!("{name}.{}-{nth}.tmp", std::process::id()));
    look(&to)?;
    sweep_tmp(dir, name);
    let done = write_new(&tmp, text, true).and_then(|()| fs::rename(&tmp, &to));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done.map_err(|e| failed("파일에 쓰지 못했습니다", &to, &e))
}

/// [`again`] 이 해 보는 횟수와 간격.
const TRIES: u32 = 20;
pub(crate) const PAUSE: Duration = Duration::from_millis(10);

/// 잠깐 막힐 수 있는 파일 일을 될 때까지 조금 다시 해 본다 — 스레드를 붙들지 않는다. 다른 창이 만지는 중이거나 Windows 에서 읽는 쪽이 공유하지
/// 않고 연 것은 대개 금방 풀린다.
pub(crate) async fn again<T>(mut f: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    for _ in 1..TRIES {
        if let Ok(v) = f() {
            return Ok(v);
        }
        tokio::time::sleep(PAUSE).await;
    }
    f()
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

/// 이 파일을 가리키는 이름이 하나뿐인가. 심볼릭 링크는 [`read_text`] 가 거절한다.
#[cfg(unix)]
pub(crate) fn one_name(dir: &Path, name: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    dir.join(name)
        .symlink_metadata()
        .is_ok_and(|m| m.nlink() == 1)
}

#[cfg(not(unix))]
pub(crate) fn one_name(_: &Path, _: &str) -> bool {
    false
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::fs;
    use std::time::SystemTime;

    use super::{TMP_KEEP, replace};

    /// 여러 창이 잠금 없이 함께 바꿔도 하나의 온전한 글이 남는다. 쓰다 끝난 실행의 임시 파일은 치우고, 지금 쓰는 것은 두며, 이름이 다른 것은 보지
    /// 않는다.
    #[test]
    fn writers_at_once_leave_one_whole_text() {
        let dir = std::env::temp_dir().join(format!("omk-cli-replace-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for (name, old) in [
            ("a.json.1-0.tmp", true),
            ("a.json.2-0.tmp", false),
            ("b.json.1-0.tmp", true),
        ] {
            let f = fs::File::create(dir.join(name)).unwrap();
            if old {
                f.set_modified(SystemTime::now() - TMP_KEEP * 2).unwrap();
            }
        }
        let texts: Vec<String> = (0..8).map(|n| n.to_string().repeat(100_000)).collect();
        let done: usize = std::thread::scope(|s| {
            let write = |t: &String| replace(&dir, "a.json", t).is_ok();
            let all: Vec<_> = texts.iter().map(|t| s.spawn(move || write(t))).collect();
            all.into_iter()
                .map(|h| usize::from(h.join().unwrap()))
                .sum()
        });
        // Windows 는 함께 바꾸는 순간 막히기도 한다.
        assert!(if cfg!(windows) { done > 0 } else { done == 8 });
        assert!(texts.contains(&fs::read_to_string(dir.join("a.json")).unwrap()));
        let mut left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["a.json", "a.json.2-0.tmp", "b.json.1-0.tmp"]);
        fs::remove_dir_all(&dir).unwrap();
    }
}
