//! 사용자가 보고 허용·거절을 정하는 글의 표시. 서버·에이전트가 준 글을 그대로 찍으면 제어 문자로 앞 글자를 지우거나 순서를 뒤집어, 본 것과
//! 실행되는 것이 달라질 수 있다. 보이지 않는 글자를 보이는 꼴(`\x1b`·`\u{202e}`)로 바꾼다. **표시에만** 쓴다 — 실행하거나 서버에 보내는
//! 값은 원문이다. 터미널(`omk-cli`)과 상주 앱(`omk-app-core`)이 같은 규칙을 쓴다 — 규칙은 이 파일 한 벌뿐이다(가릴 글자는 코어의 `shown`).

use omk_bridge_core::shown::hidden;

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
pub fn line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    s.chars().for_each(|c| push(&mut out, c));
    out
}

/// 이미 보이는 꼴로 바꾼 우리 문구를 그리기 앞서 한 번 더 거른다 — [`line`] 과 같되 두 그림을 잇는 U+200D 는 둔다.
pub fn drawn(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut emoji = Emoji::default();
    while let Some(c) = chars.next() {
        if emoji.part(c, chars.peek().copied()) {
            out.push(c);
        } else {
            push(&mut out, c);
        }
    }
    out
}

/// 보이지 않는 글자를 뺀다 — 알아보기만 하면 되는 글(대화의 제목)에 쓴다. 허용을 묻는 글에는 쓰지 않는다: 뺀 것을 사용자가 알 수 없다.
pub fn stripped(s: &str) -> String {
    let mut chars = s.chars().peekable();
    let mut emoji = Emoji::default();
    let mut out = String::with_capacity(s.len());
    while let Some(c) = chars.next() {
        if emoji.part(c, chars.peek().copied()) || !hidden(c) {
            out.push(c);
        }
    }
    out
}

/// 받은 저장소·꾸러미가 적은 글 한 줄 — [`line`] 에 더해 이어진 빈칸(`␣`)과 빈칸처럼 보이는 글자도 보인다. 빈칸을 채워 다음 줄을 우리가 한
/// 말처럼 시작하거나, 뒤의 글을 멀리 밀지 못한다.
pub fn received(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut spaced = false;
    while let Some(c) = chars.next() {
        let space = c == ' ';
        if space && (spaced || chars.peek() == Some(&' ')) {
            out.push('␣');
        } else if !hidden(c) && (c == '␣' || blank(c)) {
            out.extend(c.escape_unicode());
        } else {
            push(&mut out, c);
        }
        spaced = space;
    }
    out
}

/// 보통 빈칸(U+0020) 말고 빈칸처럼 보이거나 폭이 없는 글자.
fn blank(c: char) -> bool {
    (c != ' ' && c.is_whitespace())
        || matches!(c,
            '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}'
            | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffc}'
            | '\u{1d159}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0080}'..='\u{e0fff}'
        )
}

/// 바꿔 적은 것을 원문과 가르는 꼴.
struct Marks {
    on: &'static str,
    off: &'static str,
    /// 앞 글자와 합쳐 그려지는 글자의 수를 줄 끝에 적는 꼴.
    joined: fn(usize) -> String,
    /// 줄 가운데의 이어진 빈칸도 보이나.
    gaps: bool,
    /// `gaps` 일 때 들여쓰기로 보고 그대로 두는 앞 빈칸의 수.
    indent: usize,
}

/// 터미널 — 반전으로 칠한다. 결과에 색 표시가 든다.
const INVERSE: Marks = Marks {
    on: "\x1b[7m",
    off: "\x1b[27m",
    joined: |n| format!("‹풀어 쓴 글자 {n}개›"),
    gaps: false,
    indent: INDENT_MAX,
};

/// 색을 쓸 수 없는 창(상주 앱) — 괄호로 묶는다. 원문의 같은 괄호는 풀어 적는다.
const BRACKETS: Marks = Marks {
    on: "⟦",
    off: "⟧",
    joined: |n| format!("◌×{n}"),
    gaps: true,
    indent: INDENT_MAX,
};

/// 들여쓰기로 보는 앞 빈칸의 수 — 넘으면 글을 다음 줄로 밀어 새 줄처럼 보이게 할 수 있다.
const INDENT_MAX: usize = 24;

/// 파일에 쓸 글 한 줄 — 다른 글이면 다르게 보인다. [`line`] 만으로는 진짜 탭과 글자로 적은 `\t` 가 같고, 줄 끝의 빈칸과 빈칸처럼 보이는 글자는
/// 보이지 않는다. 바꿔 적은 것은 반전으로 칠한다: 반전된 `\t` 는 탭이고, 그냥 `\t` 는 글자 둘이다. 결과에는 색 표시가 든다.
pub fn exact(s: &str) -> String {
    spelled(s, &INVERSE)
}

/// 실행할 글 한 줄 — [`exact`] 에 더해 줄 가운데의 이어진 빈칸도 보인다. 빈칸을 채워 뒤의 글을 새 줄이나 안내처럼 보이게 하지 못한다.
pub fn command(s: &str) -> String {
    let marks = Marks {
        gaps: true,
        ..INVERSE
    };
    spelled(s, &marks)
}

/// [`command`] 와 같지만 색을 쓸 수 없는 창에 — `⟦\t⟧` 는 탭이고 그냥 `\t` 는 글자 둘이다.
pub fn command_plain(s: &str) -> String {
    spelled(s, &BRACKETS)
}

/// 파일·폴더·서버의 이름(색을 쓸 수 없는 창) — 이름에는 들여쓰기가 없으니 앞의 빈칸도 보인다. 빈칸의 수만 다른 두 이름이 같아 보이지 않는다.
pub fn name_plain(s: &str) -> String {
    let marks = Marks {
        indent: 0,
        ..BRACKETS
    };
    spelled(s, &marks)
}

fn spelled(s: &str, m: &Marks) -> String {
    let body = s.trim_end_matches(' ').len();
    let lead = s.len() - s.trim_start_matches(' ').len();
    let bytes = s.as_bytes();
    let spaced = |i: usize| {
        let near = bytes.get(i + 1) == Some(&b' ') || i > 0 && bytes[i - 1] == b' ';
        i >= body || m.gaps && if i < lead { lead > m.indent } else { near }
    };
    let mut out = String::with_capacity(s.len());
    let mut marked = false;
    let mut turn = |out: &mut String, on: bool| {
        if on != marked {
            out.push_str(if on { m.on } else { m.off });
            marked = on;
        }
    };
    let mut joined = 0;
    let mut chars = s.char_indices().peekable();
    let mut emoji = Emoji::default();
    while let Some((i, c)) = chars.next() {
        if emoji.part(c, chars.peek().map(|(_, c)| *c)) {
            turn(&mut out, false);
            out.push(c);
            continue;
        }
        let space = c == ' ' && spaced(i);
        let escaped = !hidden(c) && (blank(c) || m.on.starts_with(c) || m.off.starts_with(c));
        turn(&mut out, space || escaped || hidden(c));
        if space {
            out.push('␣');
        } else if escaped {
            out.extend(c.escape_unicode());
        } else {
            push(&mut out, c);
        }
        joined += usize::from(joins(c));
    }
    if joined > 0 {
        turn(&mut out, true);
        out.push_str(&(m.joined)(joined));
    }
    turn(&mut out, false);
    out
}

/// 앞의 그림 글자를 색 있는 그림으로 그리게 하는 글자(⚠️).
const EMOJI_STYLE: char = '\u{fe0f}';
/// 두 그림 글자를 하나로 잇는 글자(👨‍👩‍👧).
const JOINER: char = '\u{200d}';

/// 글자를 차례로 받아 이모지에 딸린 보이지 않는 글자를 가린다.
#[derive(Default)]
struct Emoji {
    before: Option<char>,
    /// 바로 앞이 그림 글자다 — 그 뒤에 붙은 U+FE0F 하나까지.
    picture: bool,
}

impl Emoji {
    /// `c` 가 이모지에 딸린 글자인가. 그림 뒤에 하나만 붙은 U+FE0F 와 두 그림을 잇는 U+200D 만이다.
    fn part(&mut self, c: char, next: Option<char>) -> bool {
        let part = match c {
            EMOJI_STYLE => self.before.is_some_and(pictured) && !next.is_some_and(selector),
            JOINER => self.picture && next.is_some_and(pictured),
            _ => false,
        };
        self.picture = pictured(c) || (c == EMOJI_STYLE && part);
        self.before = Some(c);
        part
    }
}

/// 변이 선택자.
fn selector(c: char) -> bool {
    matches!(c, '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
}

/// 그림 글자인가. 유니코드의 `Extended_Pictographic` 을 덩어리로 어림한다 — 글자·숫자·빈칸은 들지 않는다.
fn pictured(c: char) -> bool {
    matches!(c,
        '\u{a9}' | '\u{ae}' | '\u{203c}' | '\u{2049}' | '\u{2122}' | '\u{2139}' | '\u{2194}'..='\u{2199}'
        | '\u{21a9}' | '\u{21aa}' | '\u{231a}' | '\u{231b}' | '\u{2328}' | '\u{23cf}' | '\u{23e9}'..='\u{23fa}'
        | '\u{24c2}' | '\u{25aa}' | '\u{25ab}' | '\u{25b6}' | '\u{25c0}' | '\u{25fb}'..='\u{25fe}'
        | '\u{2600}'..='\u{2767}' | '\u{2794}'..='\u{27bf}' | '\u{2934}' | '\u{2935}' | '\u{2b05}'..='\u{2b07}'
        | '\u{2b1b}' | '\u{2b1c}' | '\u{2b50}' | '\u{2b55}' | '\u{3030}' | '\u{303d}' | '\u{3297}' | '\u{3299}'
        | '\u{1f000}'..='\u{1faff}'
    )
}

/// 앞 글자와 합쳐 그려져, 한 글자로 적은 것과 같아 보이는 글자 — 결합 부호, 한글의 가운뎃소리·끝소리, 가나의 탁점.
fn joins(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{1161}'..='\u{11ff}' | '\u{3099}' | '\u{309a}')
        && !blank(c)
}

/// 줄바꿈이 뜻을 갖는 긴 글(게시 미리보기) — 줄바꿈만 그대로 둔다.
pub fn text(s: &str) -> String {
    s.split('\n').map(line).collect::<Vec<_>>().join("\n")
}

/// 사용자가 읽는 파일의 글 한 줄(앱의 코드 보기와 비교) — [`line`] 과 같되 탭과 이모지에 딸린 글자는 두고, 자리를 차지하지 않는
/// 글자는 보인다. 들여쓰기와 맞춘 자리가 읽히게 한다. 허용을 묻는 글에는 쓰지 않는다: 이어진 빈칸과 빈칸처럼 보이는 글자가 드러나지 않는다.
pub fn code(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut emoji = Emoji::default();
    while let Some(c) = chars.next() {
        if emoji.part(c, chars.peek().copied()) || c == '\t' {
            out.push(c);
        } else if !hidden(c) && blank(c) && !c.is_whitespace() {
            out.extend(c.escape_unicode());
        } else {
            push(&mut out, c);
        }
    }
    out
}

/// 사용자가 읽는 여러 줄의 글(앱의 답) — 줄마다 [`code`] 다. 코드의 탭과 이모지가 깨지지 않는다.
pub fn page(s: &str) -> String {
    let s = s.replace("\r\n", "\n");
    s.split('\n').map(code).collect::<Vec<_>>().join("\n")
}

/// 두 줄의 이 값이 같으면 [`code`] 로 보인 것이 눈으로 같다 — 줄 끝의 빈칸과, 빈칸처럼 보이는 글자의 종류를 가르지 않는다.
pub fn look(s: &str) -> String {
    let one = |c: char| {
        if c.is_whitespace() && c != '\t' {
            ' '
        } else {
            c
        }
    };
    let shown: String = code(s).chars().map(one).collect();
    shown.trim_end().to_owned()
}

/// 질문 글 — 둘째 줄부터 앞에 `│` 를 붙인다. 글 안에 CLI 의 안내 줄을 흉내 내도 구별되고, 빈 줄로 앞을 밀어내도 보인다.
pub fn question(s: &str) -> String {
    s.split('\n').map(line).collect::<Vec<_>>().join("\n  │ ")
}

/// 여러 줄 명령의 줄마다 번호를 붙인 글(줄 앞 두 칸). 번호의 폭은 명령 전체의 줄 수 `lines` 에 맞춘다 — `shown` 은 앞부분만일 수 있다.
/// `show` 는 한 줄을 보이는 꼴([`command`]·[`command_plain`])이다.
pub fn numbered(shown: &str, lines: usize, show: fn(&str) -> String) -> String {
    let width = lines.to_string().len();
    shown
        .split('\n')
        .enumerate()
        .map(|(i, l)| format!("  {:>width$} │ {}", i + 1, show(l)))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::{
        code, command, command_plain, drawn, exact, hidden, line, look, name_plain, numbered, page,
        question, received, text,
    };

    #[test]
    fn blanks_of_received_text_are_shown() {
        assert_eq!(received("a b  c   \u{1b}\n"), "a b␣␣c␣␣␣\\x1b\\n");
        assert_eq!(received(" a "), " a ");
        for c in "\u{3164}\u{2800}\u{115f}\u{1160}\u{ffa0}\u{a0}\u{3000}\u{2003}\u{fe0f}␣".chars()
        {
            assert_eq!(received(&c.to_string()), c.escape_unicode().to_string());
        }
        assert_eq!(received("한글 — é ✓"), "한글 — é ✓");
    }

    /// 눈으로 같아 보이던 것들이 서로 다르게 보인다.
    #[test]
    fn exact_text_tells_look_alikes_apart() {
        for (raw, shown) in [
            ("a\tb", "a\x1b[7m\\t\x1b[27mb"),
            ("a\\tb", "a\\tb"),
            ("a b  ", "a b\x1b[7m␣␣\x1b[27m"),
            ("  a␣", "  a␣"),
            ("\t ", "\x1b[7m\\t␣\x1b[27m"),
            ("a\u{a0}b", "a\x1b[7m\\u{a0}\x1b[27mb"),
            ("\x1b[27m", "\x1b[7m\\x1b\x1b[27m[27m"),
            ("각", "각"),
            (
                "\u{1100}\u{1161}\u{11a8}",
                "\u{1100}\u{1161}\u{11a8}\x1b[7m‹풀어 쓴 글자 2개›\x1b[27m",
            ),
            ("e\u{301} ", "e\u{301}\x1b[7m␣‹풀어 쓴 글자 1개›\x1b[27m"),
            // 그림 글자에 딸린 것은 그대로다.
            ("⚠\u{fe0f} 주의", "⚠\u{fe0f} 주의"),
            ("❤\u{fe0f}\u{200d}🔥", "❤\u{fe0f}\u{200d}🔥"),
            ("👨🏽\u{200d}👩\u{200d}👧", "👨🏽\u{200d}👩\u{200d}👧"),
            // 다른 데 붙었거나 더 붙은 것은 보인다.
            ("a\u{fe0f}", "a\x1b[7m\\u{fe0f}\x1b[27m"),
            ("1\u{fe0f}", "1\x1b[7m\\u{fe0f}\x1b[27m"),
            ("가\u{fe0f}", "가\x1b[7m\\u{fe0f}\x1b[27m"),
            ("⚠ \u{fe0f}", "⚠ \x1b[7m\\u{fe0f}\x1b[27m"),
            ("\u{fe0f}⚠", "\x1b[7m\\u{fe0f}\x1b[27m⚠"),
            ("⚠\u{fe0f}\u{fe0f}", "⚠\x1b[7m\\u{fe0f}\\u{fe0f}\x1b[27m"),
            ("⚠\u{fe0e}", "⚠\x1b[7m\\u{fe0e}\x1b[27m"),
            ("👨\u{200d}a", "👨\x1b[7m\\u{200d}\x1b[27ma"),
            ("👨\u{200d}", "👨\x1b[7m\\u{200d}\x1b[27m"),
            ("a\u{200d}👨", "a\x1b[7m\\u{200d}\x1b[27m👨"),
            (
                "👨\u{200d}\u{200d}👩",
                "👨\x1b[7m\\u{200d}\\u{200d}\x1b[27m👩",
            ),
        ] {
            assert_eq!(exact(raw), shown, "{raw:?}");
        }
    }

    /// 빈칸을 채워 뒤의 글을 새 줄처럼 밀지 못한다. 들여쓰기는 그대로다.
    #[test]
    fn a_command_shows_its_gaps() {
        let far = " ".repeat(25);
        for (raw, shown, plain) in [
            ("a b", "a b", "a b"),
            ("a  b", "a\x1b[7m␣␣\x1b[27mb", "a⟦␣␣⟧b"),
            ("    a\t", "    a\x1b[7m\\t\x1b[27m", "    a⟦\\t⟧"),
            ("a\\t ", "a\\t\x1b[7m␣\x1b[27m", "a\\t⟦␣⟧"),
            (
                "e\u{301}",
                "e\u{301}\x1b[7m‹풀어 쓴 글자 1개›\x1b[27m",
                "e\u{301}⟦◌×1⟧",
            ),
            ("⟦␣⟧", "⟦␣⟧", "⟦\\u{27e6}⟧␣⟦\\u{27e7}⟧"),
            ("", "", ""),
        ] {
            assert_eq!(command(raw), shown, "{raw:?}");
            assert_eq!(command_plain(raw), plain, "{raw:?}");
        }
        assert_eq!(
            command_plain(&format!("{far}a")),
            format!("⟦{}⟧a", "␣".repeat(25))
        );
        assert_eq!(
            command(&far[1..]),
            format!("\x1b[7m{}\x1b[27m", "␣".repeat(24))
        );
        assert_eq!(exact("a  b"), "a  b");
    }

    #[test]
    fn a_page_keeps_its_lines() {
        assert_eq!(
            page("\ta\r\n👩\u{200d}💻 ⚠\u{fe0f}\n\u{202e}b\rc\x1b\n"),
            "\ta\n👩\u{200d}💻 ⚠\u{fe0f}\n\\u{202e}b\\rc\\x1b\n"
        );
    }

    #[test]
    fn code_keeps_tabs_and_shows_what_is_hidden() {
        assert_eq!(code("\tif a  {\t// 가"), "\tif a  {\t// 가");
        assert_eq!(code("a\u{202e}b\r"), "a\\u{202e}b\\r");
        assert!(!code("\u{1b}[2J").contains('\u{1b}'));
        // 자리를 차지하지 않는 글자는 보이고, 이모지에 딸린 것과 빈칸은 그대로다.
        for c in ['\u{3164}', '\u{ffa0}', '\u{fe01}', '\u{e0101}', '\u{115f}'] {
            assert_eq!(code(&format!("a{c}")), format!("a{}", c.escape_unicode()));
        }
        for s in ["⚠\u{fe0f}", "👨\u{200d}👩", "a\u{a0}b", "\u{3000}가"] {
            assert_eq!(code(s), s);
        }
    }

    #[test]
    fn lines_that_look_alike_have_one_look() {
        for (a, b) in [
            ("f(a)", "f(a)  "),
            ("a b", "a\u{a0}b"),
            ("a\u{200b}", "a\\u{200b}"),
        ] {
            assert_eq!(look(a), look(b), "{a:?}");
        }
        for (a, b) in [
            ("a b", "a  b"),
            ("  a", "    a"),
            ("\ta", " a"),
            ("a", "a\u{3164}"),
        ] {
            assert_ne!(look(a), look(b), "{a:?}");
        }
    }

    #[test]
    fn names_that_differ_only_in_blanks_look_different() {
        for (raw, shown) in [
            ("a b.txt", "a b.txt"),
            ("a  b.txt", "a⟦␣␣⟧b.txt"),
            (" a", "⟦␣⟧a"),
            ("a ", "a⟦␣⟧"),
            ("a\u{3164}b", "a⟦\\u{3164}⟧b"),
            ("a\u{a0}b", "a⟦\\u{a0}⟧b"),
            ("a\nb", "a⟦\\n⟧b"),
        ] {
            assert_eq!(name_plain(raw), shown, "{raw:?}");
        }
    }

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
        }
        assert_eq!(text("가\n\n나\r\n"), "가\n\n나\\r\n");
    }

    #[test]
    fn drawing_keeps_joined_pictures_and_nothing_else_hidden() {
        for (s, want) in [
            (
                "👨\u{200d}👩\u{200d}👧 ⚠\u{fe0f}",
                "👨\u{200d}👩\u{200d}👧 ⚠\u{fe0f}",
            ),
            ("❤\u{fe0f}\u{200d}🔥", "❤\u{fe0f}\u{200d}🔥"),
            ("a\u{200d}b", "a\\u{200d}b"),
            ("👨\u{200d}", "👨\\u{200d}"),
            ("👨\u{200d}\u{200d}👩", "👨\\u{200d}\\u{200d}👩"),
            ("a\u{202e}\x1b[1m\t\n", "a\\u{202e}\\x1b[1m\\t\\n"),
        ] {
            assert_eq!(drawn(s), want, "{s:?}");
        }
        // 이름과 주소에 쓰는 것은 앞처럼 모두 보인다.
        assert_eq!(line("👨\u{200d}👩"), "👨\\u{200d}👩");
    }

    #[test]
    fn lines_of_a_command_are_numbered_and_of_a_question_marked() {
        assert_eq!(
            numbered("rm a\n\nls", 3, line),
            "  1 │ rm a\n  2 │ \n  3 │ ls"
        );
        // 앞부분만 보일 때도 번호는 전체 줄 수에 폭을 맞춘다. 줄 안의 숨은 글자도 보인다.
        assert_eq!(numbered("a\r", 12, line), "   1 │ a\\r");
        // 안내 줄을 흉내 내도 앞에 표가 붙는다.
        assert_eq!(
            question("지울까요?\n  y=승인 / n=거부: "),
            "지울까요?\n  │   y=승인 / n=거부: "
        );
    }
}
