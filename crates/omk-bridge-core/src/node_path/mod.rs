//! Node `path` 의 어휘적 경로 함수 — TS 코어는 플랫폼 기본 `path`(macOS·Linux 는 `path.posix`, Windows 는 `path.win32`)를
//! 쓰므로 여기서도 빌드 대상 OS 로 고른다. 두 판은 어느 OS 에서나 `posix::`·`win32::` 로 직접 부를 수 있다(시험·명시 호출).
//! 파일 시스템을 보지 않는다(심링크·실재 여부와 무관). 경로는 `String` 그대로 다룬다 — TS 가 문자열로 비교한다.

pub mod posix;
pub mod win32;

#[cfg(not(windows))]
pub use posix::{basename, dirname, extname, join, normalize, relative, resolve};
#[cfg(windows)]
pub use win32::{basename, dirname, extname, join, normalize, relative, resolve};

/// Node `path.sep` — 구간 구분자.
#[cfg(not(windows))]
pub const SEP: char = '/';
/// Node `path.sep` — 구간 구분자.
#[cfg(windows)]
pub const SEP: char = '\\';

/// Node `path.isAbsolute`.
pub fn is_absolute(p: &str) -> bool {
    #[cfg(not(windows))]
    {
        p.starts_with('/')
    }
    #[cfg(windows)]
    {
        win32::is_absolute(p)
    }
}

/// `path.relative(from, to).split(path.sep).join('/')` — 밖으로 내보내는 상대 경로(서버·모델은 `/` 로 읽는다).
/// macOS·Linux 는 `relative` 그대로다.
pub fn relative_slash(from: &str, to: &str) -> String {
    let r = relative(from, to);
    if SEP == '/' { r } else { r.replace(SEP, "/") }
}

/// `abs === base || abs.startsWith(base + path.sep)` — TS 의 "폴더 안" 문자열 판정(scope·worktree·git-trust 가 같은 꼴).
pub fn within(abs: &str, base: &str) -> bool {
    abs == base
        || abs
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with(SEP))
}
