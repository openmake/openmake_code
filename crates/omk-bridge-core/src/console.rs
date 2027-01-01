//! 명령이 낸 바이트를 글로 — Windows 의 `cmd` 와 적지 않은 프로그램은 UTF-8 이 아니라 그 PC 의 코드 페이지로 쓴다.

/// 읽지 못한 바이트를 `\xNN` 으로 적는 수. 넘으면 글이 아니다 — 그 뒤의 것은 네 배로 늘리지 않고 `\u{FFFD}` 로 둔다.
const SPELLED_MAX: usize = 4096;

/// 명령이 낸 글. Windows 가 아니면 UTF-8 로만 읽는다. 코드 페이지는 콘솔의 기본값(OEM)으로 본다 — 사용자나 명령이 `chcp` 로 바꾼 것은 UTF-8 만 알아본다.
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
    // 한 글자에 두 바이트를 쓰는 페이지면 글자의 첫 바이트만으로는 풀리지 않는다.
    let two = paged(&[0xE2]).is_none();
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        if let Ok(s) = std::str::from_utf8(line) {
            out.push_str(s);
        } else if let Some(s) = paged(line).filter(|_| two) {
            // 줄째로 먼저 본다 — 이런 페이지의 이어진 두 글자 안에는 UTF-8 한 글자와 같은 바이트가 흔하다.
            out.push_str(&s);
        } else {
            push_mixed(&mut out, line, paged, &mut spelled);
        }
    }
    out
}

/// 두 가지가 섞였거나 읽지 못하는 바이트가 든 줄 — 글자의 첫 바이트에서만 견주며 앞에서부터 읽는다. 세 바이트가 넘는 UTF-8 글자가 코드 페이지보다
/// 먼저고, 두 바이트짜리는 코드 페이지의 글자이기 쉬워 나중이다.
fn push_mixed(
    out: &mut String,
    mut line: &[u8],
    paged: &dyn Fn(&[u8]) -> Option<String>,
    spelled: &mut usize,
) {
    while let [b, ..] = *line {
        let utf8 = utf8_char(line);
        let in_page = || (1..=2).find_map(|n| Some((n, paged(line.get(..n)?)?)));
        let read = if let Some(c) = utf8.filter(|c| c.len_utf8() != 2) {
            out.push(c);
            c.len_utf8()
        } else if let Some((n, s)) = in_page() {
            out.push_str(&s);
            n
        } else if let Some(c) = utf8 {
            out.push(c);
            c.len_utf8()
        } else {
            *spelled += 1;
            match *spelled <= SPELLED_MAX {
                true => out.push_str(&format!("\\x{b:02X}")),
                false => out.push(char::REPLACEMENT_CHARACTER),
            }
            1
        };
        line = &line[read..];
    }
}

/// 맨 앞의 UTF-8 글자.
fn utf8_char(bytes: &[u8]) -> Option<char> {
    let head = bytes.get(..4).unwrap_or(bytes);
    head.utf8_chunks().next()?.valid().chars().next()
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

    /// 두 글자에 걸친 `\xEA\xB8\xA6` 은 UTF-8 한 글자와 같은 바이트다.
    #[test]
    fn two_letters_are_not_taken_for_one_of_utf8() {
        let korean = |bytes: &[u8]| match bytes {
            b"\xBA\xEA\xB8\xA6" => Some("브를".to_owned()),
            b"\xBA\xEA" => Some("브".to_owned()),
            b"\xB8\xA6" => Some("를".to_owned()),
            b"\xE9\xA9\xB0\xA1" => Some("要가".to_owned()),
            _ => None,
        };
        assert_eq!(read(b"\xBA\xEA\xB8\xA6", &korean), "브를");
        // 첫 바이트부터 UTF-8 과 같기도 하다(한자).
        assert_eq!(read(b"\xE9\xA9\xB0\xA1", &korean), "要가");
        // 읽지 못하는 바이트가 든 줄에서도 그렇다.
        assert_eq!(read(b"\xBA\xEA\xB8\xA6\xFF", &korean), "브를\\xFF");
        assert_eq!(read("✓ ".as_bytes(), &korean), "✓ ");
    }

    /// 한 바이트가 한 글자인 페이지는 무엇이든 풀린다 — 긴 UTF-8 글자를 먼저 지킨다.
    #[test]
    fn a_page_of_single_bytes_does_not_swallow_utf8() {
        let latin = |bytes: &[u8]| Some(bytes.iter().map(|b| char::from(*b)).collect::<String>());
        assert_eq!(read("✓ caf\u{e9} 🙂\n".as_bytes(), &latin), "✓ café 🙂\n");
        assert_eq!(read(b"\xE2\x9C\x93 caf\xE9\n", &latin), "✓ café\n");
        // 같은 줄의 두 바이트 글자는 어느 쪽인지 알 수 없어 페이지의 것으로 본다.
        assert_eq!(read(b"\xC3\xA9 \xE9", &latin), "Ã© é");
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
        // 글이 아닌 것은 다 늘리지 않는다. 읽은 것은 그 앞뒤의 것도 남는다.
        for (more, wide) in [(0, 0), (1, 1), (100, 100)] {
            let mut bytes = SAID.to_vec();
            bytes.extend(vec![0xFF; SPELLED_MAX + more]);
            bytes.extend(SAID);
            let spelled = "\\xFF".repeat(SPELLED_MAX) + &"\u{FFFD}".repeat(wide);
            assert_eq!(read(&bytes, &korean), format!("{MEANT}{spelled}{MEANT}"));
        }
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
        assert_eq!(
            read(&["✓ ".as_bytes(), said, b"\xFF"].concat(), &page),
            "✓ 내부 또는 외부 명령\\xFF"
        );
        // 그 페이지에 없는 바이트.
        assert_eq!(read(b"a\xFF", &page), "a\\xFF");
    }
}
