//! 표([`Rules`])로 글을 한 번 훑어 색을 입힐 자리만 차례로 알린다. 알리지 않은 자리는 색이 없다.
//!
//! 바이트로 훑는다. 찾는 글자가 모두 아스키이고 그 밖의 글자는 이름의 일부로 이어 읽으므로 자르는 곳은 늘 글자의 경계다. 앞으로 내다본 것이
//! 헛일이 되는 자리(닫히지 않은 정규식·백틱)는 어디까지 보았는지 기억해 다시 훑지 않는다.

use super::Kind;
use super::langs::{Quote, Rules, Style};

/// `emit(처음, 끝, 종류)` 가 거짓을 돌려주면 멈춘다.
pub(super) fn scan(rules: &Rules, text: &str, mut emit: impl FnMut(usize, usize, Kind) -> bool) {
    let mut lexer = Lexer {
        rules,
        bytes: text.as_bytes(),
        at: 0,
        line_start: true,
        after_value: false,
        after_dot: false,
        dead_to: 0,
        until: Vec::new(),
        fence: None,
    };
    while lexer.at < lexer.bytes.len() {
        let start = lexer.at;
        let kind = lexer.step();
        lexer.at = lexer.at.max(start + 1).min(lexer.bytes.len());
        if kind != Kind::Plain && !emit(start, lexer.at, kind) {
            return;
        }
    }
}

struct Lexer<'a> {
    rules: &'a Rules,
    bytes: &'a [u8],
    at: usize,
    /// 이 줄에서 아직 빈칸만 보았다.
    line_start: bool,
    /// 앞의 것이 값이다 — 뒤의 `/` 는 나누기다.
    after_value: bool,
    /// 앞의 것이 `.` 이다 — 뒤의 이름은 예약어가 아니다.
    after_dot: bool,
    /// 이 앞에는 닫는 표시가 없다는 것을 안다(정규식, Markdown 의 백틱).
    dead_to: usize,
    /// 다음 줄부터 시작하는 여기 문서의 끝 표시.
    until: Vec<u8>,
    /// 열린 코드 울타리의 글자와 길이(Markdown).
    fence: Option<(u8, usize)>,
}

const fn is_blank(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r')
}

impl<'a> Lexer<'a> {
    fn get(&self, at: usize) -> u8 {
        self.bytes.get(at).copied().unwrap_or(0)
    }

    fn rest(&self) -> &'a [u8] {
        self.bytes.get(self.at..).unwrap_or_default()
    }

    fn slice(&self, from: usize) -> &'a [u8] {
        self.bytes.get(from..self.at).unwrap_or_default()
    }

    fn has(&self, mark: &str) -> bool {
        self.rest().starts_with(mark.as_bytes())
    }

    /// 앞의 바이트. 글의 처음이면 줄바꿈.
    fn before(&self) -> u8 {
        self.at.checked_sub(1).map_or(b'\n', |i| self.get(i))
    }

    fn is_name(&self, b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80 || self.rules.name.contains(&b)
    }

    fn eat(&mut self, want: impl Fn(u8) -> bool) {
        self.at += self.rest().iter().take_while(|b| want(**b)).count();
    }

    fn skip_line(&mut self) {
        self.eat(|b| b != b'\n');
    }

    /// 닫는 표시의 뒤까지. 없으면 글의 끝까지.
    fn past(&mut self, close: &str) {
        let close = close.as_bytes();
        while self.at < self.bytes.len() && !self.rest().starts_with(close) {
            self.at += 1;
        }
        self.at += close.len();
    }

    fn step(&mut self) -> Kind {
        let b = self.get(self.at);
        if b == b'\n' {
            self.at += 1;
            self.line_start = true;
            (self.after_value, self.after_dot) = (false, false);
            return self.here_document();
        }
        if is_blank(b) {
            self.eat(is_blank);
            return Kind::Plain;
        }
        let first = std::mem::replace(&mut self.line_start, false);
        if let Some((open, close)) = self.rules.block
            && self.has(open)
        {
            self.at += open.len();
            if self.rules.style == Style::Rust {
                self.nested(open, close);
            } else {
                self.past(close);
            }
            return Kind::Comment;
        }
        if self.rules.style == Style::Markdown {
            return self.markdown(first);
        }
        if self.line_comment() {
            self.skip_line();
            return Kind::Comment;
        }
        let after_value = std::mem::replace(&mut self.after_value, false);
        let after_dot = std::mem::replace(&mut self.after_dot, false);
        if let Some(q) = self.quote() {
            self.at += q.open.len();
            self.string(q);
            self.after_value = true;
            return if self.is_key() {
                Kind::Name
            } else {
                Kind::Text
            };
        }
        match (self.rules.style, b) {
            (Style::Rust, b'\'') => return self.tick(),
            // 태그를 닫는 `</` 는 정규식이 아니다.
            (Style::Script, b'/') if !after_value && self.before() != b'<' && self.regex() => {
                self.after_value = true;
                return Kind::Text;
            }
            (Style::Script | Style::Python, b'@') if first => {
                self.at += 1;
                self.eat(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'));
                return Kind::Name;
            }
            (Style::Toml, b'[') if first && self.table() => return Kind::Name,
            (Style::Shell, b'\\') => {
                self.at += 1;
                // 뒤의 글자가 아스키가 아니면 이름으로 이어 읽는다.
                self.at +=
                    usize::from(matches!(self.get(self.at), 1..0x80) && self.get(self.at) != b'\n');
                return Kind::Plain;
            }
            (Style::Shell, b'<') if self.has("<<") => {
                self.here_mark();
                return Kind::Plain;
            }
            _ => {}
        }
        if self.is_name(b) {
            self.after_value = true;
            return self.word(after_dot);
        }
        self.at += 1;
        self.after_value = matches!(b, b')' | b']' | b'}');
        self.after_dot = b == b'.' && self.get(self.at) != b'.';
        Kind::Plain
    }

    fn line_comment(&self) -> bool {
        // 셸과 YAML 의 `#` 는 낱말의 처음에서만 주석이다.
        let starts = !matches!(self.rules.style, Style::Shell | Style::Yaml)
            || matches!(self.before(), b' ' | b'\t' | b'\r' | b'\n' | b';');
        starts && self.rules.line.iter().any(|mark| self.has(mark))
    }

    fn nested(&mut self, open: &str, close: &str) {
        let mut depth = 1_usize;
        while depth > 0 && self.at < self.bytes.len() {
            if self.has(open) {
                depth += 1;
                self.at += open.len();
            } else if self.has(close) {
                depth -= 1;
                self.at += close.len();
            } else {
                self.at += 1;
            }
        }
    }

    fn quote(&self) -> Option<&'a Quote> {
        if self.rules.style == Style::Yaml
            && !matches!(
                self.before(),
                b' ' | b'\t' | b'\r' | b'\n' | b'[' | b'{' | b',' | b'('
            )
        {
            return None;
        }
        self.rules.quotes.iter().find(|q| self.has(q.open))
    }

    /// 여는 따옴표의 뒤에서 닫는 따옴표의 뒤까지.
    fn string(&mut self, q: &Quote) {
        match (self.rules.style, q.open) {
            (Style::Shell, "\"") => return self.filled(b'"', b'(', b')'),
            (Style::Script, "`") => return self.filled(b'`', b'{', b'}'),
            _ => {}
        }
        while self.at < self.bytes.len() {
            match self.get(self.at) {
                b'\\' if q.escape => self.at += 2,
                b'\n' if !q.multi => return,
                _ if self.has(q.close) => {
                    self.at += q.close.len();
                    return;
                }
                _ => self.at += 1,
            }
        }
    }

    /// 안에 코드가 드는 문자열(셸의 `"$(…)"`, 템플릿의 `${…}`). 코드 안의 따옴표는 바깥 것을 닫지 않는다.
    fn filled(&mut self, mark: u8, open: u8, close: u8) {
        let mut inside = vec![mark];
        while let Some(top) = inside.last().copied()
            && self.at < self.bytes.len()
        {
            let b = self.get(self.at);
            self.at += 1;
            match b {
                b'\\' => self.at += 1,
                _ if b == mark && top == mark => {
                    inside.pop();
                }
                b'$' if top == mark && self.get(self.at) == open => {
                    self.at += 1;
                    inside.push(open);
                }
                _ if top == mark => {}
                _ if b == mark || b == open => inside.push(b),
                _ if b == close => {
                    inside.pop();
                }
                b'\'' | b'"' => {
                    let escape = self.rules.style != Style::Shell;
                    while self.at < self.bytes.len() && self.get(self.at) != b {
                        self.at += 1 + usize::from(escape && self.get(self.at) == b'\\');
                    }
                    self.at += 1;
                }
                _ => {}
            }
        }
    }

    /// 뒤에 키를 뜻하는 표시가 오는가.
    fn is_key(&self) -> bool {
        let rest = self.rest();
        let blanks = rest.iter().take_while(|b| is_blank(**b)).count();
        let next = |i: usize| rest.get(blanks + i).copied();
        match self.rules.style {
            Style::Json => next(0) == Some(b':'),
            Style::Toml => next(0) == Some(b'='),
            Style::Yaml => {
                next(0) == Some(b':') && next(1).is_none_or(|b| is_blank(b) || b == b'\n')
            }
            _ => false,
        }
    }

    /// 글자(`'a'`)는 문자열이고 수명(`'a`)은 색이 없다.
    fn tick(&mut self) -> Kind {
        let start = self.at;
        self.at += 1;
        if self.get(self.at) == b'\\' {
            // 가장 긴 것이 `\u{10FFFF}` 다.
            self.at += 2;
            let close = self.rest().iter().take(10).position(|b| *b == b'\'');
            if let Some(n) = close {
                self.at += n + 1;
                self.after_value = true;
                return Kind::Text;
            }
            self.at = start + 1;
            return Kind::Plain;
        }
        self.at += 1;
        self.eat(|b| (0x80..0xC0).contains(&b));
        if self.get(self.at) == b'\'' {
            self.at += 1;
            self.after_value = true;
            return Kind::Text;
        }
        self.at = start + 1;
        if self.is_name(self.get(self.at)) {
            self.eat(|b| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80);
        }
        Kind::Plain
    }

    /// 같은 줄에서 닫히는 정규식이면 읽는다.
    fn regex(&mut self) -> bool {
        if self.at < self.dead_to {
            return false;
        }
        let start = self.at;
        let mut class = false;
        self.at += 1;
        while self.at < self.bytes.len() {
            match self.get(self.at) {
                b'\n' => break,
                b'\\' => self.at += 1,
                b'[' => class = true,
                b']' => class = false,
                b'/' if !class => {
                    self.at += 1;
                    self.eat(|b| b.is_ascii_alphabetic());
                    return true;
                }
                _ => {}
            }
            self.at += 1;
        }
        self.dead_to = self.at;
        self.at = start;
        false
    }

    /// `[표]` 의 줄. 여러 줄 배열의 안쪽 줄은 쉼표로 끝나거나 값이 여럿이라 갈린다.
    fn table(&mut self) -> bool {
        let start = self.at;
        self.eat(|b| b != b'\n' && b != b'#' && b != b',' && b != b'=');
        let stopped = self.get(self.at);
        while self.at > start && is_blank(self.before()) {
            self.at -= 1;
        }
        if matches!(stopped, 0 | b'\n' | b'#') && self.before() == b']' {
            return true;
        }
        self.at = start;
        false
    }

    /// `<<EOF`·`<<-'EOF'` 를 읽어 끝 표시를 기억한다. `<<<` 는 여기 문서가 아니다.
    fn here_mark(&mut self) {
        self.at += 2;
        if self.get(self.at) == b'<' {
            self.at += 1;
            return;
        }
        self.eat(|b| b == b'-');
        self.eat(is_blank);
        let quoted = matches!(self.get(self.at), b'\'' | b'"');
        self.at += usize::from(quoted);
        let from = self.at;
        self.eat(|b| b.is_ascii_alphanumeric() || b == b'_');
        // `$((1 << 2))` 의 수는 표시가 아니다. 한 줄에 둘이면 앞의 것만 본다.
        let mark = self.slice(from);
        if mark.first().is_some_and(u8::is_ascii_digit) {
            self.at = from;
            return;
        }
        if self.until.is_empty() {
            self.until = mark.to_vec();
        }
        self.at += usize::from(quoted && matches!(self.get(self.at), b'\'' | b'"'));
    }

    /// 줄이 바뀐 자리에서, 기다리는 여기 문서가 있으면 끝 표시의 앞줄까지 읽는다.
    fn here_document(&mut self) -> Kind {
        if self.until.is_empty() {
            return Kind::Plain;
        }
        let until = std::mem::take(&mut self.until);
        while self.at < self.bytes.len() {
            let from = self.at;
            self.skip_line();
            if self.slice(from).trim_ascii() == until {
                self.at = from;
                break;
            }
            self.at += 1;
        }
        Kind::Text
    }

    /// 낱말 하나 — 수, 예약어, 부르는 이름, 키.
    fn word(&mut self, after_dot: bool) -> Kind {
        let start = self.at;
        let style = self.rules.style;
        // 이름에 `-`·`.` 가 드는 언어는 낱말 전체가 수일 때만 수로 본다.
        let whole = matches!(style, Style::Toml | Style::Yaml | Style::Shell);
        if !whole && self.get(start).is_ascii_digit() {
            loop {
                self.eat(|b| b.is_ascii_alphanumeric() || b == b'_');
                if self.get(self.at) != b'.' || !self.get(self.at + 1).is_ascii_digit() {
                    return Kind::Number;
                }
                self.at += 1;
            }
        }
        let rules = self.rules;
        self.eat(|b| {
            b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80 || rules.name.contains(&b)
        });
        let word = self.slice(start);
        if self.prefixed(word) {
            return Kind::Text;
        }
        // `r#type` 은 예약어가 아닌 이름이다.
        if style == Style::Rust && word == b"r" && self.has("#") {
            self.at += 1;
            self.eat(|b| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80);
            return Kind::Plain;
        }
        if self.is_key() {
            return Kind::Name;
        }
        if whole && is_number(word) {
            return Kind::Number;
        }
        if (!after_dot || word == b"await") && rules.words.iter().any(|w| w.as_bytes() == word) {
            self.after_value = matches!(word, b"this" | b"super" | b"null" | b"true" | b"false");
            return Kind::Word;
        }
        let starts = word
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'$') || *b >= 0x80);
        let called = match style {
            Style::Rust => {
                self.has("(")
                    || (self.has("!") && matches!(self.get(self.at + 1), b'(' | b'[' | b'{' | b' '))
            }
            Style::Script | Style::Python | Style::Go => self.has("("),
            Style::Shell => self.has("()"),
            _ => false,
        };
        if starts && called {
            Kind::Name
        } else {
            Kind::Plain
        }
    }

    /// 낱말이 문자열의 앞 글자면(`f"…"`, `r#"…"#`) 문자열까지 읽는다.
    fn prefixed(&mut self, word: &[u8]) -> bool {
        match self.rules.style {
            Style::Python
                if word.len() <= 2
                    && word.iter().all(|b| b"rbfutRBFUT".contains(b))
                    && let Some(q) = self.quote() =>
            {
                self.at += q.open.len();
                self.string(q);
                true
            }
            Style::Rust if matches!(word, b"r" | b"br" | b"cr") => {
                let hashes = self.rest().iter().take_while(|b| **b == b'#').count();
                if self.get(self.at + hashes) != b'"' {
                    return false;
                }
                self.at += hashes + 1;
                self.past(&format!("\"{}", "#".repeat(hashes)));
                true
            }
            Style::Rust if matches!(word, b"b" | b"c") && self.get(self.at) == b'"' => {
                self.at += 1;
                self.string(&self.rules.quotes[0]);
                true
            }
            _ => false,
        }
    }

    fn markdown(&mut self, first: bool) -> Kind {
        let b = self.get(self.at);
        if first && matches!(b, b'`' | b'~') {
            let n = self.rest().iter().take_while(|c| **c == b).count();
            let closes = self.fence.is_none_or(|(mark, len)| mark == b && n >= len);
            if n >= 3 && closes {
                self.fence = match self.fence {
                    None => Some((b, n)),
                    Some(_) => None,
                };
                self.skip_line();
                return Kind::Comment;
            }
        }
        if self.fence.is_some() {
            self.skip_line();
            return Kind::Plain;
        }
        if first && b == b'#' {
            let n = self.rest().iter().take_while(|c| **c == b'#').count();
            if n <= 6 && matches!(self.get(self.at + n), b' ' | b'\n' | 0) {
                self.skip_line();
                return Kind::Word;
            }
        }
        if b == b'`' && self.at >= self.dead_to {
            let start = self.at;
            self.at += 1;
            self.eat(|c| c != b'`' && c != b'\n');
            if self.get(self.at) == b'`' {
                self.at += 1;
                return Kind::Text;
            }
            self.dead_to = self.at;
            self.at = start;
        }
        self.at += 1;
        self.eat(|c| !matches!(c, b'`' | b'<' | b'\n'));
        Kind::Plain
    }
}

/// 날짜와 판 번호도 수로 본다.
fn is_number(word: &[u8]) -> bool {
    let body = match word {
        [b'-' | b'+', body @ ..] => body,
        body => body,
    };
    body.first().is_some_and(u8::is_ascii_digit)
        && body
            .iter()
            .all(|b| b.is_ascii_digit() || b"._-+:eExXTZ".contains(b))
}
