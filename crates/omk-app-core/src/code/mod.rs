//! 코드에 색을 입힌다 — 글을 줄과 토막([`Span`])으로 나눈다. 화면은 토막마다 요소를 만들어 글자로만 넣고, 색은 토막의 종류로 고른다.
//!
//! [`langs`] 언어마다의 표, [`lex`] 그 표로 훑는 분석기. 문법을 다 알지는 못한다 — 틀리게 읽어도 글자는 하나도 잃지 않고, 걸리는 시간은 길이에
//! 비례한다. 제어 문자를 보이는 꼴로 바꾸고 비밀을 가리는 일은 부르는 쪽이 먼저 한다.

mod langs;
mod lex;

use serde::Serialize;

pub use langs::{Lang, of_name, of_path};

/// 이보다 긴 글에는 색을 입히지 않는다.
pub const COLOR_MAX: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Kind {
    #[serde(rename = "")]
    Plain,
    #[serde(rename = "com")]
    Comment,
    #[serde(rename = "str")]
    Text,
    #[serde(rename = "num")]
    Number,
    #[serde(rename = "kw")]
    Word,
    /// 부르거나 정하는 이름. 설정 파일에서는 키.
    #[serde(rename = "fn")]
    Name,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Span {
    pub s: String,
    pub k: Kind,
}

pub type Line = Vec<Span>;

/// 돌려줄 자리와 한도. 앞을 건너뛰어도 색은 처음부터 읽은 것과 같다(여러 줄의 주석·문자열).
#[derive(Debug, Clone, Copy)]
pub struct View {
    /// 0부터 센 첫 줄.
    pub from: usize,
    pub lines: usize,
    /// 모두 합친 바이트. 첫 줄은 넘어도 준다.
    pub bytes: usize,
    /// 한 줄의 글자 수. 넘는 글자는 버린다.
    pub width: usize,
}

impl View {
    pub const ALL: Self = Self {
        from: 0,
        lines: usize::MAX,
        bytes: usize::MAX,
        width: usize::MAX,
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Painted {
    pub lines: Vec<Line>,
    /// 글 전체의 줄 수.
    pub total: usize,
    /// 색 없이 주었다(모르는 언어이거나 [`COLOR_MAX`] 를 넘는다).
    pub plain: bool,
}

/// 줄은 `\n` 으로 나눈다 — 끝의 줄바꿈 뒤도 빈 줄 하나로 센다. 파일을 보일 때는 끝의 줄바꿈 하나를 떼고 부른다.
pub fn paint(lang: Option<Lang>, text: &str, view: View) -> Painted {
    let lang = lang.filter(|_| text.len() <= COLOR_MAX);
    let mut sheet = Sheet::new(view);
    let mut done = 0;
    if let Some(lang) = lang {
        lex::scan(lang.rules(), text, |start, end, kind| {
            sheet.put(text.get(done..start).unwrap_or_default(), Kind::Plain);
            sheet.put(text.get(start..end).unwrap_or_default(), kind);
            done = end;
            !sheet.full
        });
    }
    sheet.put(text.get(done..).unwrap_or_default(), Kind::Plain);
    sheet.end_line();
    Painted {
        lines: sheet.lines,
        total: text.bytes().filter(|b| *b == b'\n').count() + 1,
        plain: lang.is_none(),
    }
}

/// 토막을 받아 줄로 쌓는다.
struct Sheet {
    view: View,
    lines: Vec<Line>,
    /// 지금 줄의 번호(0부터)와 토막, 그 글자 수와 바이트.
    at: usize,
    line: Line,
    chars: usize,
    line_bytes: usize,
    bytes: usize,
    full: bool,
}

impl Sheet {
    fn new(view: View) -> Self {
        Self {
            view,
            lines: Vec::new(),
            at: 0,
            line: Vec::new(),
            chars: 0,
            line_bytes: 0,
            bytes: 0,
            full: view.lines == 0,
        }
    }

    fn put(&mut self, text: &str, kind: Kind) {
        for (i, piece) in text.split('\n').enumerate() {
            if i > 0 {
                self.end_line();
            }
            if self.full {
                return;
            }
            if self.at >= self.view.from {
                self.add(piece, kind);
            }
        }
    }

    fn add(&mut self, piece: &str, kind: Kind) {
        let left = self.view.width.saturating_sub(self.chars);
        let piece = match piece.char_indices().nth(left) {
            Some((cut, _)) => piece.get(..cut).unwrap_or_default(),
            None => piece,
        };
        if piece.is_empty() {
            return;
        }
        self.chars += piece.chars().count();
        self.line_bytes += piece.len();
        match self.line.last_mut() {
            Some(last) if last.k == kind => last.s.push_str(piece),
            _ => self.line.push(Span {
                s: piece.to_owned(),
                k: kind,
            }),
        }
    }

    fn end_line(&mut self) {
        if self.full {
            return;
        }
        if self.at >= self.view.from {
            if !self.lines.is_empty() && self.bytes + self.line_bytes > self.view.bytes {
                self.full = true;
                return;
            }
            self.bytes += self.line_bytes;
            self.lines.push(std::mem::take(&mut self.line));
            (self.chars, self.line_bytes) = (0, 0);
            self.full = self.lines.len() >= self.view.lines;
        }
        self.at += 1;
    }
}

#[cfg(test)]
mod tests;
