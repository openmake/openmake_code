//! 표준 출력·오류 — Node `console.log`·`console.error` 처럼 한 줄씩 내고 바로 비운다. 받는 쪽이 닫혔으면(파이프 끝) 조용히 버린다
//! (`println!` 은 그때 패닉한다). ANSI 색은 Node 판처럼 언제나 낸다.

use std::io::Write;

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
    write(std::io::stdout().lock(), line, true);
}

/// 표준 출력에 그대로(줄바꿈 없이) — 입력 줄 앞의 글.
pub(crate) fn raw(text: &str) {
    write(std::io::stdout().lock(), text, false);
}

/// 표준 오류 한 줄.
pub(crate) fn err(line: &str) {
    write(std::io::stderr().lock(), line, true);
}
