//! 표준 출력·오류 — Node `console.log`·`console.error` 처럼 한 줄씩 내고 바로 비운다. 받는 쪽이 닫혔으면(파이프 끝) 조용히 버린다
//! (`println!` 은 그때 패닉한다). ANSI 색은 Node 판처럼 언제나 낸다.

use std::io::Write;
use std::sync::{Mutex, PoisonError};

/// 한 줄(또는 여러 줄)을 받는 곳 — 이 모듈의 함수를 다시 부르면 안 된다.
pub(crate) type Sink = Box<dyn Fn(&str) + Send>;

/// 글이 가는 곳. 전체 화면이 떠 있는 동안 표준 출력에 바로 쓰면 화면이 깨진다 — 누가 찍든 화면으로 보낸다.
enum Route {
    Direct,
    /// 그대로 찍으면서 모아 둔다 — 전체 화면이 뜨면 거기에도 보인다.
    Kept(Vec<String>),
    Away(Sink),
}

static ROUTE: Mutex<Route> = Mutex::new(Route::Direct);

fn set(to: Route) -> Route {
    let mut now = ROUTE.lock().unwrap_or_else(PoisonError::into_inner);
    std::mem::replace(&mut *now, to)
}

/// 이제부터 찍는 줄을 모은다.
pub(crate) fn keep() {
    set(Route::Kept(Vec::new()));
}

/// 이제부터 찍지 않고 `sink` 로 보낸다. 그때까지 모은 줄을 돌려준다.
pub(crate) fn divert(sink: Sink) -> Vec<String> {
    match set(Route::Away(sink)) {
        Route::Kept(lines) => lines,
        Route::Direct | Route::Away(_) => Vec::new(),
    }
}

/// 다시 바로 찍는다.
pub(crate) fn direct() {
    set(Route::Direct);
}

/// 보냈으면 `true` — 찍지 않는다.
fn routed(text: &str) -> bool {
    match &mut *ROUTE.lock().unwrap_or_else(PoisonError::into_inner) {
        Route::Direct => false,
        Route::Kept(lines) => {
            lines.push(text.to_owned());
            false
        }
        Route::Away(sink) => {
            sink(text);
            true
        }
    }
}

/// Windows 콘솔이 ANSI 색을 해석하게 한다. 콘솔이 아니거나 실패하면 그대로 둔다.
pub(crate) fn enable_ansi() {
    #[cfg(windows)]
    let _ = anstyle_query::windows::enable_ansi_colors();
}

fn write(mut w: impl Write, text: &str, newline: bool) {
    let _ = w.write_all(text.as_bytes());
    if newline {
        let _ = w.write_all(b"\n");
    }
    let _ = w.flush();
}

/// 표준 출력 한 줄.
pub(crate) fn say(line: &str) {
    if !routed(line) {
        write(std::io::stdout().lock(), line, true);
    }
}

/// 표준 출력에 그대로(줄바꿈 없이) — 입력 줄 앞의 글.
pub(crate) fn raw(text: &str) {
    if !routed(text) {
        write(std::io::stdout().lock(), text, false);
    }
}

/// 표준 오류 한 줄.
pub(crate) fn err(line: &str) {
    if !routed(line) {
        write(std::io::stderr().lock(), line, true);
    }
}
