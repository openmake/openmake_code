//! 명령이 낸 바이트를 글로 — Windows 의 `cmd` 와 적지 않은 프로그램은 UTF-8 이 아니라 그 PC 의 코드 페이지로 쓴다.

/// 읽지 못한 바이트를 `\xNN` 으로 적는 수. 이보다 많으면 글이 아니다 — 네 배로 늘리지 않는다.
const SPELLED_MAX: usize = 4096;

/// 명령이 낸 글. Windows 가 아니면 UTF-8 로만 읽는다.
pub(crate) fn text(bytes: &[u8]) -> String {
    #[cfg(windows)]
    return read(bytes, &in_page(winsafe::co::CP::OEMCP));
    #[cfg(not(windows))]
    return String::from_utf8_lossy(bytes).into_owned();
}

/// 이 코드 페이지로 푸는 법 — 그 페이지에 없는 바이트가 있으면 `None`.
#[cfg(windows)]
fn in_page(page: winsafe::co::CP) -> impl Fn(&[u8]) -> Option<String> {
    move |bytes| {
        let strict = winsafe::co::MBC::ERR_INVALID_CHARS;
        let wide = winsafe::MultiByteToWideChar(page, strict, bytes).ok()?;
        String::from_utf16(&wide).ok()
    }
}

/// 한 출력에 두 가지가 섞일 수 있어 줄마다 본다: UTF-8 로 다 읽히는 줄은 그대로 두고, 나머지는 `paged` 로 푼다.
#[cfg_attr(not(windows), allow(dead_code))]
fn read(bytes: &[u8], paged: &dyn Fn(&[u8]) -> Option<String>) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut spelled = 0;
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        match std::str::from_utf8(line) {
            Ok(s) => out.push_str(s),
            Err(_) => spelled += push_line(&mut out, line, paged),
        }
        if spelled > SPELLED_MAX {
            return String::from_utf8_lossy(bytes).into_owned();
        }
    }
    out
}

/// UTF-8 로 다 읽히지 않는 줄 하나를 붙이고, 읽지 못한 바이트의 수를 돌려준다. 세 바이트가 넘는 UTF-8 글자는 그대로 둔다 — 두 바이트짜리는
/// 코드 페이지의 글자이기 쉽다.
fn push_line(out: &mut String, line: &[u8], paged: &dyn Fn(&[u8]) -> Option<String>) -> usize {
    let mut spelled = 0;
    let (mut from, mut at) = (0, 0);
    while at < line.len() {
        match long_char(&line[at..]) {
            Some(c) => {
                spelled += push_paged(out, &line[from..at], paged);
                out.push(c);
                at += c.len_utf8();
                from = at;
            }
            None => at += 1,
        }
    }
    spelled + push_paged(out, &line[from..], paged)
}

/// 맨 앞의 세 바이트가 넘는 UTF-8 글자.
fn long_char(bytes: &[u8]) -> Option<char> {
    let head = bytes.get(..4).unwrap_or(bytes);
    let c = head.utf8_chunks().next()?.valid().chars().next()?;
    (c.len_utf8() > 2).then_some(c)
}

/// 코드 페이지로 풀어 붙인다. 풀리지 않으면 UTF-8 이 아닌 바이트를 `\xNN` 으로 적고 그 수를 돌려준다.
fn push_paged(out: &mut String, bytes: &[u8], paged: &dyn Fn(&[u8]) -> Option<String>) -> usize {
    if bytes.is_ascii() {
        out.extend(bytes.iter().map(|b| char::from(*b)));
        return 0;
    }
    // 상한에서 잘린 출력은 글자의 반쪽으로 끝날 수 있다.
    let most = &bytes[..bytes.len() - 1];
    let (rest, mut spelled) = if let Some(s) = paged(bytes) {
        out.push_str(&s);
        return 0;
    } else if let Some(s) = paged(most).filter(|_| !most.is_empty()) {
        out.push_str(&s);
        (&bytes[most.len()..], 0)
    } else {
        (bytes, 0)
    };
    for chunk in rest.utf8_chunks() {
        out.push_str(chunk.valid());
        for b in chunk.invalid() {
            spelled += 1;
            out.push_str(&format!("\\x{b:02X}"));
        }
    }
    spelled
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// `'head'은(는) 내부 또는 외부 명령` — 코드 페이지 949.
    const SAID: &[u8] = b"'head'\xC0\xBA(\xB4\xC2) \xB3\xBB\xBA\xCE \xB6\xC7\xB4\xC2 \xBF\xDC\xBA\xCE \xB8\xED\xB7\xC9\r\n";
    const MEANT: &str = "'head'은(는) 내부 또는 외부 명령\r\n";

    /// 코드 페이지 949 의 글자 몇 — 나머지는 없는 것으로 본다.
    fn korean(bytes: &[u8]) -> Option<String> {
        let known = "은는내부또외명령가있";
        let codes =
            b"\xC0\xBA\xB4\xC2\xB3\xBB\xBA\xCE\xB6\xC7\xBF\xDC\xB8\xED\xB7\xC9\xB0\xA1\xC0\xD6";
        let mut out = String::new();
        let mut rest = bytes;
        while let [b, more @ ..] = rest {
            if b.is_ascii() {
                out.push(char::from(*b));
                rest = more;
                continue;
            }
            let at = codes.chunks(2).position(|c| rest.starts_with(c))?;
            out.push(known.chars().nth(at)?);
            rest = &rest[2..];
        }
        Some(out)
    }

    fn none(_: &[u8]) -> Option<String> {
        None
    }

    #[test]
    fn code_page_text_is_read() {
        assert_eq!(read(SAID, &korean), MEANT);
    }

    #[test]
    fn utf8_stays_as_it_is_even_beside_the_other() {
        for s in ["", "plain\n", "한글 é ✓ 🙂\n", "\u{FFFD}"] {
            assert_eq!(read(s.as_bytes(), &korean), s);
        }
        // 다른 줄에도, 같은 줄에도 섞인다.
        let mixed = ["✓ 통과 é\n".as_bytes(), "✓ 🙂 ".as_bytes(), SAID].concat();
        assert_eq!(read(&mixed, &korean), format!("✓ 통과 é\n✓ 🙂 {MEANT}"));
    }

    #[test]
    fn what_cannot_be_read_is_spelled_out() {
        assert_eq!(read(b"a\x82\xA0b\xFF", &none), "a\\x82\\xA0b\\xFF");
        assert_eq!(read(b"\xC2\xA1\xFF", &none), "¡\\xFF");
        // 잘려 반쪽만 남은 글자.
        assert_eq!(read(b"\xB0\xA1\xB0", &korean), "가\\xB0");
        // 글이 아닌 것은 늘리지 않는다.
        let binary = vec![0xFF; SPELLED_MAX + 1];
        assert_eq!(read(&binary, &none).chars().count(), binary.len());
    }

    /// 진짜 `cmd` 가 코드 페이지 949 에서 낸 바이트가 위의 것과 같다.
    #[cfg(windows)]
    #[test]
    fn korean_cmd_writes_these_bytes() {
        use std::os::windows::process::CommandExt;

        // 함께 도는 시험과 콘솔을 나누지 않는다(CREATE_NO_WINDOW). 쓰는 `cmd` 는 페이지가 바뀐 뒤에 뜬다.
        let out = std::process::Command::new("cmd.exe")
            .raw_arg(format!(
                "/d /s /c \"chcp 949 & chcp & cmd /d /c echo {}\"",
                MEANT.trim()
            ))
            .creation_flags(0x0800_0000)
            .output()
            .unwrap();
        let said = out.stdout.trim_ascii();
        assert!(said.ends_with(SAID.trim_ascii()), "{}", said.escape_ascii());
    }

    /// Windows 가 두 바이트 글자를 푼다 — 이름으로 고를 수 있는 한국어 페이지는 1361 이다.
    #[cfg(windows)]
    #[test]
    fn windows_reads_a_korean_code_page() {
        let page = in_page(winsafe::co::CP::JOHAB);
        let said = b"\x90\x81\xA6\x81 \x99\xA1\x93e \xB6A\xA6\x81 \xA1w\x9Dw";
        assert_eq!(read(said, &page), "내부 또는 외부 명령");
        assert_eq!(read("한글\n".as_bytes(), &page), "한글\n");
        // 그 페이지에 없는 바이트.
        assert_eq!(read(b"a\xFF", &page), "a\\xFF");
    }
}
