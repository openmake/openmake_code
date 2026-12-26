//! 대화 창 — 줄을 쌓고, 접힌 줄 수를 세어 두고, 보이는 만큼만 접어 준다.

use std::collections::VecDeque;

use ratatui_core::style::Style;

use super::text::{Span, Spans, plain, styled, wrap};

/// 들고 있는 줄 수 — 넘으면 오래된 것부터 버린다(원문은 세션 파일에 있다).
const LINES_MAX: usize = 20_000;

struct Line {
    spans: Spans,
    indent: usize,
    /// 지금 폭에서 접힌 줄 수 — 가려 둔 비교는 0 이다.
    rows: usize,
    /// Ctrl+O 로 보이고 감추는 줄.
    fold: bool,
}

pub(crate) struct Talk {
    lines: VecDeque<Line>,
    /// 버린 줄 수 — 줄 번호가 밀리지 않게.
    gone: usize,
    width: usize,
    /// 접힌 줄 수의 합.
    total: usize,
    /// 맨 아래에서 올라간 줄 수. 0 이면 새 글을 따라간다.
    up: usize,
    /// 마지막 줄이 아직 받는 중인 답이다.
    writing: bool,
    /// 시작했지만 끝나지 않은 도구 호출의 줄 — 하위 에이전트의 것은 부모의 것 뒤에 온다.
    running: Vec<usize>,
    /// 다음 도구 줄이 끝나면 그 아래에 둘 비교 — 요약과 줄들.
    waiting: Option<(String, Vec<String>)>,
    /// 비교를 펼쳐 두었다.
    open: bool,
}

impl Talk {
    pub(crate) fn new() -> Talk {
        Talk {
            lines: VecDeque::new(),
            gone: 0,
            width: 80,
            total: 0,
            up: 0,
            writing: false,
            running: Vec::new(),
            waiting: None,
            open: false,
        }
    }

    fn rows_of(&self, spans: &[Span], indent: usize) -> usize {
        wrap(spans, self.width.saturating_sub(indent), false).len()
    }

    /// 줄 수가 달라졌다 — 올려 보는 중이면 보던 자리를 지킨다.
    fn resized(&mut self, from: usize, to: usize) {
        self.total = self.total + to - from;
        if self.up > 0 {
            self.up = (self.up + to).saturating_sub(from);
        }
    }

    fn add(&mut self, spans: Spans, indent: usize) -> usize {
        self.put(spans, indent, false)
    }

    fn put(&mut self, spans: Spans, indent: usize, fold: bool) -> usize {
        let rows = match fold && !self.open {
            true => 0,
            false => self.rows_of(&spans, indent),
        };
        self.lines.push_back(Line {
            spans,
            indent,
            rows,
            fold,
        });
        self.resized(0, rows);
        while self.lines.len() > LINES_MAX {
            if let Some(l) = self.lines.pop_front() {
                self.total -= l.rows;
                self.gone += 1;
            }
        }
        self.gone + self.lines.len() - 1
    }

    fn replace(&mut self, id: usize, spans: Spans) {
        let Some(i) = id.checked_sub(self.gone).filter(|i| *i < self.lines.len()) else {
            return;
        };
        let rows = self.rows_of(&spans, self.lines[i].indent);
        let old = std::mem::replace(&mut self.lines[i].rows, rows);
        self.lines[i].spans = spans;
        self.resized(old, rows);
    }

    /// CLI 의 문구(색 표시가 들 수 있다).
    pub(crate) fn say(&mut self, s: &str, indent: usize) {
        self.end_answer();
        for spans in styled(s) {
            self.add(spans, indent);
        }
    }

    /// 사용자가 보낸 글 — 앞에 빈 줄과 `>` 를 둔다.
    pub(crate) fn asked(&mut self, s: &str, style: Style) {
        self.end_answer();
        self.add(Spans::new(), 0);
        for (i, l) in s.split('\n').enumerate() {
            let mark = if i == 0 { "> " } else { "  " };
            let text = format!("{mark}{}", plain(l));
            self.add(vec![Span { style, text }], 0);
        }
    }

    /// 모델의 답 한 토막 — 앞 토막에 잇는다.
    pub(crate) fn answer(&mut self, chunk: &str) {
        for (i, part) in chunk.split('\n').enumerate() {
            let part = plain(part);
            if self.writing && i == 0 {
                let id = self.gone + self.lines.len() - 1;
                let mut spans = self
                    .lines
                    .back_mut()
                    .map(|l| std::mem::take(&mut l.spans))
                    .unwrap_or_default();
                match spans.last_mut() {
                    Some(s) => s.text.push_str(&part),
                    None => spans.push(Span {
                        style: Style::new(),
                        text: part,
                    }),
                }
                self.replace(id, spans);
            } else {
                self.add(
                    vec![Span {
                        style: Style::new(),
                        text: part,
                    }],
                    0,
                );
            }
            self.writing = true;
        }
    }

    pub(crate) fn end_answer(&mut self) {
        // 줄바꿈으로 끝난 답은 빈 줄을 남기지 않는다.
        if std::mem::take(&mut self.writing)
            && let Some(l) = self
                .lines
                .pop_back_if(|l| l.spans.iter().all(|s| s.text.is_empty()))
        {
            self.resized(l.rows, 0);
        }
    }

    /// 도구 호출이 시작됐다 — 끝나면 같은 줄이 결과로 바뀐다.
    pub(crate) fn tool_start(&mut self, line: &str, indent: usize) {
        self.end_answer();
        let id = self.add(styled(line).concat(), indent);
        self.running.push(id);
    }

    pub(crate) fn tool_end(&mut self, line: &str) {
        let Some(id) = self.running.pop() else {
            return;
        };
        self.replace(id, styled(line).concat());
        let indent = id.checked_sub(self.gone).and_then(|i| self.lines.get(i));
        let indent = indent.map_or(0, |l| l.indent);
        if let Some((summary, lines)) = self.waiting.take() {
            self.put(styled(&summary).concat(), indent, false);
            for l in lines {
                self.put(styled(&l).concat(), indent, true);
            }
        }
    }

    /// 도는 도구가 파일을 바꿨다 — 비교는 그 도구의 줄 아래에 접어 둔다.
    pub(crate) fn fold(&mut self, summary: String, lines: Vec<String>) {
        self.waiting = Some((summary, lines));
    }

    /// 접어 둔 비교를 모두 펼치거나 접는다.
    pub(crate) fn unfold(&mut self) {
        self.open = !self.open;
        self.up = 0;
        self.count();
    }

    /// 턴이 끝났다 — 도중에 멈춘 도구 호출이 도는 것처럼 남지 않게 한다.
    pub(crate) fn settle(&mut self) {
        self.end_answer();
        self.waiting = None;
        for id in std::mem::take(&mut self.running) {
            let Some(l) = id.checked_sub(self.gone).and_then(|i| self.lines.get(i)) else {
                continue;
            };
            let mut spans = l.spans.clone();
            spans.extend(styled("\x1b[33m — 멈춤\x1b[0m").concat());
            self.replace(id, spans);
        }
    }

    /// `/clear` — 지금까지의 줄을 버린다.
    pub(crate) fn clear(&mut self) {
        *self = Talk {
            width: self.width,
            ..Talk::new()
        };
    }

    pub(crate) fn set_width(&mut self, width: usize) {
        if width == self.width {
            return;
        }
        self.width = width;
        self.count();
    }

    fn count(&mut self) {
        self.total = 0;
        for l in &mut self.lines {
            l.rows = match l.fold && !self.open {
                true => 0,
                false => wrap(&l.spans, self.width.saturating_sub(l.indent), false).len(),
            };
            self.total += l.rows;
        }
    }

    /// `height` 줄 창에서 `by` 줄 올린다(음수면 내린다).
    pub(crate) fn scroll(&mut self, by: isize, height: usize) {
        let most = self.total.saturating_sub(height);
        self.up = self.up.saturating_add_signed(by).min(most);
    }

    /// 맨 아래에서 가려진 줄 수.
    pub(crate) fn below(&self) -> usize {
        self.up
    }

    pub(crate) fn follow(&mut self) {
        self.up = 0;
    }

    /// 보이는 줄들 — (들여쓰기, 줄). 위에서 아래로 `height` 줄까지.
    pub(crate) fn view(&mut self, height: usize) -> Vec<(usize, Spans)> {
        self.up = self.up.min(self.total.saturating_sub(height));
        let mut skip = self.up;
        let mut out = Vec::new();
        for l in self.lines.iter().rev() {
            if out.len() >= height {
                break;
            }
            if skip >= l.rows {
                skip -= l.rows;
                continue;
            }
            let rows = wrap(&l.spans, self.width.saturating_sub(l.indent), false);
            let rows = rows.into_iter().rev().skip(std::mem::take(&mut skip));
            out.extend(rows.map(|r| (l.indent, r)));
        }
        out.truncate(height);
        out.reverse();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{LINES_MAX, Talk};

    fn seen(t: &mut Talk, height: usize) -> Vec<String> {
        t.view(height)
            .into_iter()
            .map(|(n, l)| {
                let text: String = l.iter().map(|s| s.text.as_str()).collect();
                format!("{}{text}", " ".repeat(n))
            })
            .collect()
    }

    #[test]
    fn a_streamed_answer_grows_in_place() {
        let mut t = Talk::new();
        t.set_width(6);
        for c in ["가", "나다", "라\n", "\x1b[2", "K\n끝"] {
            t.answer(c);
        }
        assert_eq!(seen(&mut t, 9), ["가나다", "라", "\\x1b[2", "K", "끝"]);
        // 다음 답은 새 줄이다.
        t.end_answer();
        t.answer("또\n");
        t.end_answer();
        t.end_answer();
        assert_eq!(seen(&mut t, 2), ["끝", "또"]);
        assert_eq!(t.total, 6);
    }

    #[test]
    fn a_tool_line_turns_into_its_result() {
        let mut t = Talk::new();
        t.tool_start("· task", 0);
        t.tool_start("· read a", 4);
        assert_eq!(seen(&mut t, 9), ["· task", "    · read a"]);
        t.tool_end("✓ read a");
        t.tool_start("· read b", 4);
        t.settle();
        assert_eq!(
            seen(&mut t, 9),
            ["· task — 멈춤", "    ✓ read a", "    · read b — 멈춤"]
        );
        // 이미 멈춘 것의 끝은 다른 줄을 바꾸지 않는다.
        t.tool_end("✓ read b");
        assert_eq!(seen(&mut t, 1), ["    · read b — 멈춤"]);
    }

    #[test]
    fn scrolled_up_the_view_stays_while_text_arrives() {
        let mut t = Talk::new();
        t.set_width(10);
        (0..9).for_each(|i| t.say(&format!("줄{i}"), 0));
        t.scroll(3, 2);
        assert_eq!(seen(&mut t, 2), ["줄4", "줄5"]);
        t.say("새 줄", 0);
        t.answer("길게 접히는 답이 온다");
        assert_eq!(seen(&mut t, 2), ["줄4", "줄5"]);
        t.scroll(99, 2);
        assert_eq!(seen(&mut t, 2), ["줄0", "줄1"]);
        t.follow();
        assert_eq!((seen(&mut t, 1), t.below()), (vec!["답이 온다".into()], 0));
        // 폭이 바뀌어도 창 밖으로 나가지 않는다.
        t.scroll(99, 2);
        t.set_width(200);
        assert_eq!(seen(&mut t, 2), ["줄0", "줄1"]);
        assert_eq!(seen(&mut t, 0), Vec::<String>::new());
    }

    #[test]
    fn old_lines_are_dropped() {
        let mut t = Talk::new();
        t.tool_start("· 오래된 것", 0);
        (0..LINES_MAX).for_each(|i| t.say(&format!("{i}"), 0));
        t.tool_end("✓");
        assert_eq!(t.lines.len(), LINES_MAX);
        assert_eq!(t.total, LINES_MAX);
        assert_eq!(seen(&mut t, 1), [format!("{}", LINES_MAX - 1)]);
        t.clear();
        assert_eq!(seen(&mut t, 5), Vec::<String>::new());
    }
}
