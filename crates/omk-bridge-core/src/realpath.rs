//! Node 의 커널 realpath — `fs.realpathSync.native`·`fs.promises.realpath`(libuv `uv_fs_realpath`)가 돌려주는 글자.
//! macOS·Linux 는 `realpath(3)` 결과 그대로(= `std::fs::canonicalize`). Windows 는 libuv 가 `GetFinalPathNameByHandleW` 결과의
//! `\\?\` 접두를 떼므로(`\\?\UNC\` 는 `\\`) 같은 글자로 맞춘다 — 심링크·junction 은 이미 풀린 뒤다.

use std::io;
use std::path::Path;

/// 커널 realpath 의 글자(UTF-8 이 아닌 이름은 대체 문자로 — APFS·NTFS 의 UTF-16 이름은 대개 UTF-8 로 옮겨진다).
pub fn native(p: impl AsRef<Path>) -> io::Result<String> {
    let real = std::fs::canonicalize(p)?;
    let s = real.to_string_lossy();
    #[cfg(windows)]
    {
        Ok(crate::node_path::win32::strip_verbatim(&s))
    }
    #[cfg(not(windows))]
    {
        Ok(s.into_owned())
    }
}
