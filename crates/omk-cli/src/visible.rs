//! 사용자가 보고 허용·거절을 정하는 글의 표시. 서버·에이전트가 준 글을 그대로 찍으면 제어 문자로 앞 글자를 지우거나 순서를 뒤집어, 본 것과
//! 실행되는 것이 달라질 수 있다. 보이지 않는 글자를 보이는 꼴(`\x1b`·`\u{202e}`)로 바꾼다. **표시에만** 쓴다 — 실행하거나 서버에 보내는
//! 값은 원문이다. Node 판은 명령을 그대로 찍는다.

use crate::text::pad_start;

/// 화면을 고치거나 보이지 않는 글자. 탭도 넣는다 — 줄 끝의 탭은 커서를 마지막 칸에 묶어 다음 글자가 앞 글자를 덮는다.
fn hidden(c: char) -> bool {
    // C0·DEL·C1
    c.is_control()
        || matches!(c,
            '\u{ad}' // 보이지 않는 붙임표
            | '\u{61c}' | '\u{200b}'..='\u{200f}' // 폭 없는 글자·방향 표시
            | '\u{2028}'..='\u{202e}' // 줄·문단 나눔, 방향 바꿈
            | '\u{2060}'..='\u{206f}' // 폭 없는 이음, 방향 격리, 폐기된 서식 문자
            | '\u{feff}'
            | '\u{e0000}'..='\u{e007f}' // 보이지 않는 꼬리표 글자
        )
}

fn push(out: &mut String, c: char) {
    match c {
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c if c.is_ascii() && hidden(c) => out.push_str(&format!("\\x{:02x}", u32::from(c))),
        c if hidden(c) => out.extend(c.escape_unicode()),
        c => out.push(c),
    }
}

/// 한 줄이어야 하는 글(폴더·도구 이름·선택지) — 줄바꿈도 `\n` 으로 보인다. 선택지 하나가 둘로 보이지 않는다.
pub(crate) fn line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    s.chars().for_each(|c| push(&mut out, c));
    out
}

/// 줄바꿈이 뜻을 갖는 긴 글(게시 미리보기) — 줄바꿈만 그대로 둔다.
pub(crate) fn text(s: &str) -> String {
    s.split('\n').map(line).collect::<Vec<_>>().join("\n")
}

/// 질문 글 — 둘째 줄부터 앞에 `│` 를 붙인다. 글 안에 CLI 의 안내 줄을 흉내 내도 구별되고, 빈 줄로 앞을 밀어내도 보인다.
pub(crate) fn question(s: &str) -> String {
    s.split('\n').map(line).collect::<Vec<_>>().join("\n  │ ")
}

/// 셸 명령. 한 줄이면 그대로, 여러 줄이면 줄 수를 알리고 줄마다 번호를 붙인다 — 앞줄이 화면 밖으로 밀려도 마지막 줄의 번호로 안다.
/// `lines` 는 명령 전체의 줄 수다(`shown` 은 앞부분만일 수 있다).
pub(crate) fn command(shown: &str, lines: usize) -> String {
    if lines <= 1 {
        return line(shown);
    }
    let width = lines.to_string().len();
    let mut out = format!("여러 줄 명령 ({lines}줄):");
    for (i, l) in shown.split('\n').enumerate() {
        let n = pad_start(&(i + 1).to_string(), width);
        out.push_str(&format!("\n  {n} │ {}", line(l)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{command, hidden, line, question, text};

    #[test]
    fn every_hidden_character_becomes_visible() {
        assert_eq!(
            line("a\u{1b}[2K\rb\u{8}\u{7f}\t\n\0\u{9b}\u{85}"),
            "a\\x1b[2K\\rb\\x08\\x7f\\t\\n\\x00\\u{9b}\\u{85}"
        );
        assert_eq!(
            line("x\u{202e}y\u{2066}\u{200b}\u{feff}"),
            "x\\u{202e}y\\u{2066}\\u{200b}\\u{feff}"
        );
        // 지시한 범위 전부 — 남는 글자가 없다.
        for (from, to) in [
            (0u32, 0x1f),
            (0x7f, 0x9f),
            (0x200b, 0x200f),
            (0x202a, 0x202e),
            (0x2066, 0x2069),
            (0xfeff, 0xfeff),
        ] {
            for c in (from..=to).filter_map(char::from_u32) {
                let shown = line(&c.to_string());
                assert!(shown.starts_with('\\'), "{:x}", u32::from(c));
                assert!(!shown.chars().any(hidden), "{:x}", u32::from(c));
            }
        }
    }

    #[test]
    fn ordinary_text_is_unchanged() {
        for s in ["", "ls -la | grep 'x\\n'", "가나다 é 日本 🙂 “따옴표”"] {
            assert_eq!(line(s), s);
            assert_eq!(text(s), s);
            assert_eq!(question(s), s);
            assert_eq!(command(s, 1), s);
        }
        assert_eq!(text("가\n\n나\r\n"), "가\n\n나\\r\n");
    }

    #[test]
    fn lines_of_a_command_are_numbered_and_of_a_question_marked() {
        assert_eq!(
            command("rm a\n\nls", 3),
            "여러 줄 명령 (3줄):\n  1 │ rm a\n  2 │ \n  3 │ ls"
        );
        // 앞부분만 보일 때도 줄 수는 전체다. 번호는 폭을 맞춘다.
        assert_eq!(command("a", 12), "여러 줄 명령 (12줄):\n   1 │ a");
        // CLI 의 줄을 흉내 내도 앞에 표가 붙는다.
        assert_eq!(
            question("지울까요?\n  y=승인 / n=거부: "),
            "지울까요?\n  │   y=승인 / n=거부: "
        );
    }
}
