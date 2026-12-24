//! 연 폴더 — 폴더를 링크 없이 연 뒤, 그 안의 만들기·지우기를 **붙잡은 그 폴더**에서만 한다(TS `held-dir.ts`).
//!
//! 경로를 다시 확인하는 것으로는 막지 못한다: 확인과 만들기·지우기가 따로라, 그 사이 상위 폴더가 다른 폴더를 가리키는 링크로 바뀌면 다른
//! 폴더가 바뀐다.
//!  - macOS·Linux: 연 폴더의 디스크립터 기준 호출(`openat`·`mkdirat`·`unlinkat`)만 쓴다. 폴더가 옮겨지거나 그 자리가 바뀌어도 연 폴더를
//!    가리킨다. TS 는 Node 에 이 호출이 없어 커널이 주는 경로(`/.vol`·`/proc/self/fd`)를 쓴다.
//!  - Windows: 드라이브부터 그 폴더까지 연 채로 두어 바뀌지 않게 한다(남는 틈은 `windows.rs` 머리말).

use std::io::{Error, ErrorKind};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(crate) use unix::HeldDir;
#[cfg(windows)]
pub(crate) use windows::HeldDir;

pub(crate) enum HeldError {
    /// 그 자리가 링크로 바뀌었거나 없어졌다.
    Changed,
    /// 너무 깊어 지우지 않았다 — 그 폴더.
    #[cfg_attr(windows, allow(dead_code))]
    TooDeep(String),
    /// 실패한 호출과 경로.
    Io(Error, &'static str, String),
}

impl HeldError {
    #[cfg_attr(windows, allow(dead_code))]
    fn is_missing(&self) -> bool {
        matches!(self, HeldError::Io(e, _, _) if e.kind() == ErrorKind::NotFound)
    }

    /// 실패 문구 — 바뀐 자리의 글은 요청 경로를 아는 쪽이 정한다.
    pub(crate) fn text(self, changed: impl FnOnce() -> String) -> String {
        match self {
            HeldError::Changed => changed(),
            HeldError::TooDeep(p) => format!(
                "폴더가 너무 깊어 지우지 않았습니다({}단계): {p}",
                crate::constants::HELD_DEPTH_MAX
            ),
            HeldError::Io(e, syscall, p) => crate::node_error::format(&e, syscall, Some(&p)),
        }
    }
}
