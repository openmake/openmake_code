//! 실제 Chrome 을 띄우는 시험의 건너뛰기 판정 — `browser_chrome.rs` 와 헬퍼의 `helper_chrome.rs`(`#[path]`)가 함께 쓴다.
//!
//! 새 프로필로 뜬 Chrome 은 macOS 에서 "Chrome Safe Storage" 키체인 접근을 사용자에게 묻는다. 그래서 그냥 `cargo test` 로는
//! 띄우지 않고 `OMK_TEST_REAL_CHROME=1` 로 켰을 때만 띄운다. 실제 Chrome 을 띄우는 시험을 더하면 여기를 거친다.

/// 켜는 환경 변수 — 값이 `1` 일 때만.
pub const REAL_CHROME_ENV: &str = "OMK_TEST_REAL_CHROME";

/// 건너뛸 이유. `None` 이면 띄워도 된다. `CI=true` 는 켜 두었어도 건너뛴다.
/// Chrome 은 켜졌을 때만 찾는다.
pub fn skip_reason(
    lookup: impl Fn(&str) -> Option<String>,
    chrome_found: impl FnOnce() -> bool,
) -> Option<&'static str> {
    if lookup("CI").as_deref() == Some("true") {
        return Some("CI=true — 실제 Chrome 증거는 로컬에서만(D-80)");
    }
    if lookup(REAL_CHROME_ENV).as_deref() != Some("1") {
        return Some(
            "OMK_TEST_REAL_CHROME=1 로 켰을 때만 실제 Chrome 을 띄운다(키체인 확인 창이 뜰 수 있다)",
        );
    }
    (!chrome_found()).then_some("Chrome 을 찾지 못했다")
}
