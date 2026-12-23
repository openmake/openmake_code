//! 실경로(realpath 로 푼 경로)로 파일 열기 — 푼 뒤 여는 사이에 경로 중간이 심링크로 바뀌면 열지 않거나, 연 뒤 알아낸다
//! (TS `open-real.ts`).
//!
//! 경로로 다시 확인하는 것만으로는 모자란다: "다시 풀기"와 "stat" 이 따로라, 폴더와 심링크를 쉬지 않고 번갈아 놓는 프로세스가 있으면
//! 둘 다 지나간다(2026-12-24 실측 — 300만 번에 66번 폴더 밖 내용이 나왔다). 그래서 한 번의 커널 호출로 정해지는 것을 쓴다:
//!  - macOS: `O_NOFOLLOW_ANY` — 경로 어디에든 심링크가 있으면 커널이 열지 않는다.
//!  - Linux: `/proc/self/fd/<n>` — 연 파일이 실제로 있는 자리. 연 뒤 `is_opened_at` 으로 견준다.
//!  - Windows: 둘 다 없어 경로로 다시 확인한다 — 위의 틈이 남는다.

use std::fs::{File, OpenOptions};
use std::io::Error;

/// 심링크를 따라가지 않는 열기 값 — OS 의 `fcntl.h`(std 는 상수를 내지 않는다). macOS 의 `O_NOFOLLOW_ANY` 는 `O_NOFOLLOW` 와 함께
/// 주면 `EINVAL` 이다. 모르는 OS 는 0(TS 의 `O_NOFOLLOW ?? 0` 과 같다 — 연 뒤의 비교만 남는다).
#[cfg(unix)]
const NO_LINKS: i32 = if cfg!(target_vendor = "apple") {
    0x2000_0000
} else if cfg!(all(
    target_os = "linux",
    any(target_arch = "aarch64", target_arch = "arm")
)) {
    0x8000
} else if cfg!(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "x86")
)) {
    0x2_0000
} else {
    0
};

/// `O_NONBLOCK` — OS 의 `fcntl.h`. 모르는 OS 는 0.
#[cfg(unix)]
const NONBLOCK: i32 = if cfg!(target_vendor = "apple") {
    0x4
} else if cfg!(target_os = "linux") {
    0x800
} else {
    0
};

/// 심링크를 따라가지 않고 여는 옵션(걸리면 `ELOOP` — `is_link_error`). 여는 경로는 realpath 로 푼 것이어야 하고, 연 뒤 반드시
/// `is_opened_at` 을 본다.
pub(crate) fn options() -> OpenOptions {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut o = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, NO_LINKS);
    o
}

/// [`options`] 와 같되, 여는 사이 FIFO 로 바뀌어도 멈추지 않는다.
pub(crate) fn options_nonblock() -> OpenOptions {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut o = options();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, NO_LINKS | NONBLOCK);
    o
}

/// 여는 경로에 심링크가 있었다는 실패인가.
pub(crate) fn is_link_error(e: &Error) -> bool {
    crate::node_error::code(e) == Some("ELOOP")
}

/// 연 파일이 `real` 자리의 파일인가.
#[cfg(target_vendor = "apple")]
pub(crate) fn is_opened_at(_file: &File, _real: &str) -> bool {
    true // 심링크가 있었으면 열리지 않았다
}
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn is_opened_at(file: &File, real: &str) -> bool {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
        .is_ok_and(|p| p.as_os_str() == real)
}
#[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
pub(crate) fn is_opened_at(file: &File, real: &str) -> bool {
    use crate::file_id::{fstat, lstat};
    crate::scope::realpath(real).is_ok_and(|again| again == real)
        && matches!((lstat(real), fstat(file)), (Ok(now), Ok(opened)) if now.id == opened.id)
}
