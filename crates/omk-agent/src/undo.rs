//! 변경 기록 — 파일을 바꾼 뒤 되돌릴 자료를 받는 쪽에 넘긴다.

/// 파일 하나의 변경. 경로는 폴더 기준이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRecord {
    pub path: String,
    /// 없던 파일이면 `None`.
    pub before: Option<String>,
    /// 지웠으면 `None`.
    pub after: Option<String>,
}

/// 받는 쪽은 닫힘 하나 — 기록을 어디에 둘지는 부르는 쪽이 정한다.
pub type ChangeLog = Box<dyn FnMut(&ChangeRecord) -> Result<(), String> + Send>;
