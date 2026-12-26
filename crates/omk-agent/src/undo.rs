//! 변경 기록 — 파일을 바꾼 뒤 되돌릴 자료를 받는 쪽에 넘긴다.

/// 파일 하나의 변경. 경로는 폴더 기준이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRecord {
    pub path: String,
    /// 없던 파일이면 `None`.
    pub before: Option<String>,
    /// 지웠으면 `None`.
    pub after: Option<String>,
    /// 바꾸기 전 파일의 권한(유닉스의 아홉 비트). 없던 파일이거나 모르면 `None`.
    pub mode: Option<u32>,
    /// 앞 내용을 담지 못했다(글이 아닌 파일이나 링크를 지웠다) — 되돌릴 수 없지만 바뀐 것은 남긴다.
    pub lost: bool,
}

/// 되돌릴 모양.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restored<'a> {
    /// `None` 이면 지운다.
    pub content: Option<&'a str>,
    /// 파일을 새로 만들 때의 권한 — 모르면 나만 읽게 한다.
    pub mode: Option<u32>,
    /// 지웠다 다시 만든 파일이라, 있어도 권한을 `mode` 로 한다.
    pub remade: bool,
}

/// 받는 쪽은 닫힘 하나 — 기록을 어디에 둘지는 부르는 쪽이 정한다. 남기지 못한 것도 부르는 쪽이 사용자에게 알린다: 도구 결과에 적으면
/// 되돌리기를 모르는 서버로 가는 본문이 달라진다.
pub type ChangeLog = Box<dyn FnMut(&ChangeRecord) + Send>;
