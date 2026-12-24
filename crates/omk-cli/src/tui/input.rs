//! 여러 줄 입력 — 글자 묶음 단위로 움직이고 지운다. 보내는 값은 원문이고 화면에는 보이는 꼴로 놓는다.

use unicode_segmentation::UnicodeSegmentation;

use super::text::{plain, width};

/// 입력의 상한(bytes) — 그릴 때마다 전체를 접는다.
const MAX_BYTES: usize = 256 * 1024;

#[derive(Default)]
pub(crate) struct Input {
    text: String,
    /// 커서 자리(bytes) — 글자 묶음의 경계다.
    at: usize,
    history: Vec<String>,
    /// 보고 있는 기록의 자리와, 기록을 보기 전에 쓰던 글.
    past: Option<(usize, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Move {
    Left,
    Right,
    /// 첫 줄에서 더 올라가면 앞 기록.
    Up,
    /// 마지막 줄에서 더 내려가면 뒤 기록.
    Down,
    LineStart,
    LineEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cut {
    Back,
    Forward,
    WordBack,
    ToLineStart,
    ToLineEnd,
}

impl Input {
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn before(&self) -> &str {
        &self.text[..self.at]
    }

    pub(crate) fn at_end(&self) -> bool {
        self.at == self.text.len()
    }

    pub(crate) fn remember(&mut self, s: &str) {
        if self.history.last().is_none_or(|l| l != s) {
            self.history.push(s.to_owned());
        }
    }

    /// 보낸 뒤 비운다.
    pub(crate) fn take(&mut self) -> String {
        self.past = None;
        self.at = 0;
        std::mem::take(&mut self.text)
    }

    /// 커서 자리에 넣는다. 너무 크면 넣지 않고 `false`.
    pub(crate) fn insert(&mut self, s: &str) -> bool {
        if self.text.len() + s.len() > MAX_BYTES {
            return false;
        }
        self.text.insert_str(self.at, s);
        self.at += s.len();
        // 결합 문자를 넣으면 앞 글자와 한 묶음이 된다.
        self.at = self.boundary(self.at);
        true
    }

    /// `from` 부터 커서까지를 바꾼다(자동완성).
    pub(crate) fn complete(&mut self, from: usize, s: &str) {
        self.text.replace_range(from..self.at, s);
        self.at = self.boundary(from + s.len());
    }

    /// `at` 이거나 그 뒤의 첫 경계.
    fn boundary(&self, at: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .find(|i| *i >= at)
            .unwrap_or(self.text.len())
    }

    fn line_start(&self) -> usize {
        self.before().rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self) -> usize {
        let rest = &self.text[self.at..];
        rest.find('\n').map_or(self.text.len(), |i| self.at + i)
    }

    fn left(&self) -> usize {
        let last = self.before().graphemes(true).next_back();
        self.at - last.map_or(0, str::len)
    }

    fn right(&self) -> usize {
        let next = self.text[self.at..].graphemes(true).next();
        self.at + next.map_or(0, str::len)
    }

    fn word_left(&self) -> usize {
        let b = self.before().trim_end();
        b.char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(i, c)| i + c.len_utf8())
    }

    /// 시작이 `start` 인 줄에서 `col` 칸쯤인 자리.
    fn column(&self, start: usize, col: usize) -> usize {
        let line = self.text[start..].split('\n').next().unwrap_or("");
        let mut x = 0;
        for (i, g) in line.grapheme_indices(true) {
            x += width(&plain(g));
            if x > col {
                return start + i;
            }
        }
        start + line.len()
    }

    fn show_past(&mut self, i: usize, draft: String) {
        self.text.clone_from(&self.history[i]);
        self.at = self.text.len();
        self.past = Some((i, draft));
    }

    pub(crate) fn go(&mut self, to: Move) {
        let start = self.line_start();
        let col = width(&plain(&self.text[start..self.at]));
        self.at = match to {
            Move::Left => self.left(),
            Move::Right => self.right(),
            Move::LineStart => start,
            Move::LineEnd => self.line_end(),
            Move::Up if start > 0 => {
                let above = self.text[..start - 1].rfind('\n').map_or(0, |i| i + 1);
                self.column(above, col)
            }
            Move::Down if self.line_end() < self.text.len() => {
                self.column(self.line_end() + 1, col)
            }
            Move::Up => {
                let (i, draft) = self
                    .past
                    .take()
                    .unwrap_or_else(|| (self.history.len(), self.text.clone()));
                match i.checked_sub(1) {
                    Some(i) => self.show_past(i, draft),
                    None if self.history.is_empty() => {}
                    None => self.past = Some((i, draft)),
                }
                return;
            }
            Move::Down => {
                if let Some((i, draft)) = self.past.take() {
                    if i + 1 < self.history.len() {
                        self.show_past(i + 1, draft);
                    } else {
                        self.at = draft.len();
                        self.text = draft;
                    }
                }
                return;
            }
        };
    }

    pub(crate) fn cut(&mut self, what: Cut) {
        let (from, to) = match what {
            Cut::Back => (self.left(), self.at),
            Cut::Forward => (self.at, self.right()),
            Cut::WordBack => (self.word_left(), self.at),
            Cut::ToLineStart => (self.line_start(), self.at),
            Cut::ToLineEnd => (self.at, self.line_end()),
        };
        self.text.replace_range(from..to, "");
        self.at = self.boundary(from);
    }

    /// `width` 칸에 접은 줄들과 커서의 (줄, 칸).
    pub(crate) fn rows(&self, width_max: usize) -> (Vec<String>, (usize, usize)) {
        let width_max = width_max.max(1);
        let mut rows = vec![String::new()];
        let (mut x, mut cursor) = (0, None);
        for (i, g) in self.text.grapheme_indices(true) {
            // `\r\n` 은 한 묶음이다 — 붙여넣기에서 고치지만 기록에서 올 수도 있다.
            let newline = g.ends_with('\n');
            let shown = if newline { String::new() } else { plain(g) };
            let w = width(&shown);
            // 꽉 찬 줄 끝의 줄바꿈은 자리를 쓰지 않는다 — 커서가 거기 있을 때만 다음 줄에 보인다.
            let needs = if newline {
                usize::from(i == self.at)
            } else {
                w
            };
            if x > 0 && x + needs > width_max {
                rows.push(String::new());
                x = 0;
            }
            if i == self.at {
                cursor = Some((rows.len() - 1, x));
            }
            if newline {
                rows.push(String::new());
                x = 0;
            } else if let Some(r) = rows.last_mut() {
                r.push_str(&shown);
                x += w;
            }
        }
        if cursor.is_none() && x >= width_max {
            rows.push(String::new());
            x = 0;
        }
        let cursor = cursor.unwrap_or((rows.len() - 1, x));
        (rows, cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::{Cut, Input, MAX_BYTES, Move};

    fn typed(s: &str) -> Input {
        let mut i = Input::default();
        assert!(i.insert(s));
        i
    }

    #[test]
    fn the_cursor_counts_cells_not_letters() {
        let mut i = typed("가a🙂나");
        assert_eq!(i.rows(20), (vec!["가a🙂나".into()], (0, 7)));
        i.go(Move::Left);
        i.go(Move::Left);
        assert_eq!(i.rows(20).1, (0, 3));
        i.cut(Cut::Back);
        assert_eq!(i.text(), "가🙂나");
        // 넓은 글자는 반만 들어가지 않는다.
        assert_eq!(
            typed("가나다").rows(5),
            (vec!["가나".into(), "다".into()], (1, 2))
        );
        // 줄이 꽉 차면 커서는 다음 줄이다.
        assert_eq!(
            typed("abcd").rows(4),
            (vec!["abcd".into(), String::new()], (1, 0))
        );
        assert_eq!(typed("").rows(0), (vec![String::new()], (0, 0)));
    }

    #[test]
    fn a_letter_of_several_code_points_is_one() {
        for g in ["e\u{301}", "\u{1112}\u{1161}\u{11ab}"] {
            let mut i = typed(&format!("a{g}"));
            i.go(Move::Left);
            assert_eq!(i.before(), "a");
            i.go(Move::Right);
            i.cut(Cut::Back);
            assert_eq!(i.text(), "a");
        }
    }

    #[test]
    fn control_characters_are_shown_but_sent_as_they_are() {
        let i = typed("a\x1b[2Jb\tc");
        assert_eq!(i.rows(40).0, ["a\\x1b[2Jb    c"]);
        assert_eq!(i.text(), "a\x1b[2Jb\tc");
    }

    #[test]
    fn up_and_down_move_by_line_then_through_the_history() {
        let mut i = Input::default();
        for h in ["하나", "둘\n셋", "둘\n셋"] {
            i.remember(h);
        }
        i.insert("쓰던 글\nab");
        i.go(Move::Up);
        assert_eq!(i.before(), "쓰");
        i.go(Move::Up);
        assert_eq!(i.text(), "둘\n셋");
        i.go(Move::Up);
        i.go(Move::Up);
        assert_eq!(i.text(), "하나");
        i.go(Move::Up);
        assert_eq!(i.text(), "하나");
        i.go(Move::Down);
        assert_eq!(i.text(), "둘\n셋");
        i.go(Move::Down);
        assert_eq!(i.text(), "쓰던 글\nab");
        i.go(Move::Down);
        assert_eq!((i.take().as_str(), i.text()), ("쓰던 글\nab", ""));
    }

    #[test]
    fn words_and_lines_are_cut() {
        let mut i = typed("가 나다 \n라 마");
        i.cut(Cut::WordBack);
        assert_eq!(i.text(), "가 나다 \n라 ");
        i.cut(Cut::ToLineStart);
        i.go(Move::Left);
        i.cut(Cut::WordBack);
        assert_eq!(i.text(), "가 \n");
        i.go(Move::LineStart);
        i.cut(Cut::ToLineEnd);
        i.cut(Cut::Forward);
        i.cut(Cut::Forward);
        i.cut(Cut::Back);
        assert_eq!(i.text(), "");
    }

    #[test]
    fn too_much_is_not_taken() {
        let mut i = typed("a");
        assert!(!i.insert(&"x".repeat(MAX_BYTES)));
        assert_eq!(i.text(), "a");
    }
}
