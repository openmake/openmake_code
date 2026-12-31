//! 모델이 쓴 글을 화면이 그릴 조각으로 나눈다. 화면은 조각마다 요소를 만들어 글자로만 넣으므로(HTML 로 넣지 않는다) 나누는 일이 여기 있다.
//!
//! 글은 믿지 않는 입력이다 — 어떤 글에도 패닉하지 않고, 걸리는 시간은 길이에 비례한다.

use serde::Serialize;

use crate::code::{self, Line, View};
use crate::dialog::Hide;

/// 코드 울타리의 언어 이름으로 받는 길이.
const LANG_MAX: usize = 32;
const DEPTH_MAX: u8 = 5;
/// 답 하나를 나누는 수(조각과 [`Run`] 을 합쳐) — 짧은 표시가 이어진 글이 화면에 요소를 수십만 개 만들게 하지 않는다.
const PIECES_MAX: usize = 10_000;
/// 답 하나의 코드를 색으로 나누는 수(줄과 토막을 합쳐). 따로 센다 — 색이 뒤에 오는 글의 꾸밈을 밀어내지 않는다.
const COLORS_MAX: usize = 10_000;
/// 표로 그리는 칸의 수. 넘으면 글로 둔다.
const COLS_MAX: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Part {
    /// 문단. 이어진 줄은 `\n` 으로 이어 둔다.
    P {
        runs: Vec<Run>,
    },
    H {
        level: u8,
        runs: Vec<Run>,
    },
    /// 목록 항목 하나. `mark` 는 불릿이면 `•`, 번호면 적힌 그대로(`3.`).
    Li {
        depth: u8,
        mark: String,
        runs: Vec<Run>,
    },
    Quote {
        runs: Vec<Run>,
    },
    /// `open` 은 닫는 울타리를 아직 보지 못했다는 뜻이다(답이 흘러오는 중).
    Code {
        lang: String,
        text: String,
        open: bool,
        /// 색을 입힌 `text` 의 줄. 모르는 언어이거나 토막이 너무 많으면 없다 — 화면은 `text` 를 그린다.
        #[serde(skip_serializing_if = "Option::is_none")]
        lines: Option<Vec<Line>>,
    },
    Rule,
    /// 줄의 칸은 언제나 `head` 만큼이다 — 모자란 칸은 비어 있다.
    Table {
        align: Vec<Align>,
        head: Vec<Vec<Run>>,
        rows: Vec<Row>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    /// 적지 않았다.
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub cells: Vec<Vec<Run>>,
    /// 칸이 머리보다 많아 나누지 않은 줄. 적힌 그대로가 `cells` 의 하나에 있고, 화면은 줄 전체에 걸쳐 그린다.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Run {
    pub s: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub code: bool,
}

fn push_run(out: &mut Vec<Run>, s: &str, bold: bool, code: bool) {
    if s.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(last) if last.bold == bold && last.code == code => last.s.push_str(s),
        _ => out.push(Run {
            s: s.to_owned(),
            bold,
            code,
        }),
    }
}

/// `at` 부터 이어진 같은 글자의 수.
fn same(bytes: &[u8], at: usize) -> usize {
    let first = bytes.get(at);
    bytes
        .iter()
        .skip(at)
        .take_while(|b| Some(*b) == first)
        .count()
}

/// 줄 안의 꾸밈을 찾는다. 찾는 글자가 모두 아스키라 바이트로 훑어도 자르는 곳은 글자의 경계다.
struct Inline<'a> {
    text: &'a str,
    /// 여기부터는 닫는 백틱이 없다 — 닫히지 않은 백틱마다 끝까지 다시 훑지 않게 기억한다.
    no_code_from: usize,
}

impl Inline<'_> {
    /// `at` 의 백틱 하나가 여는 코드의 닫는 백틱. 둘 이상 이어진 백틱은 여는 것도 닫는 것도 아니다.
    fn code_end(&mut self, at: usize) -> Option<usize> {
        if at >= self.no_code_from {
            return None;
        }
        let bytes = self.text.as_bytes();
        let mut i = at + 1;
        while let Some(b) = bytes.get(i) {
            if *b != b'`' {
                i += 1;
                continue;
            }
            match same(bytes, i) {
                1 => return Some(i),
                n => i += n,
            }
        }
        self.no_code_from = at;
        None
    }

    /// `from` 뒤에서 굵은 글을 닫는 `**` 가 있는가. 코드 안의 것은 세지 않는다.
    fn closes(&mut self, from: usize) -> bool {
        let bytes = self.text.as_bytes();
        let mut i = from;
        while let Some(b) = bytes.get(i) {
            i = match b {
                b'`' => self.after_ticks(i).1,
                b'*' if bytes.get(i + 1) == Some(&b'*') => return true,
                _ => i + 1,
            };
        }
        false
    }

    /// `at` 의 백틱을 읽는다 — 코드면 그 글의 끝, 그리고 이어서 볼 자리.
    fn after_ticks(&mut self, at: usize) -> (Option<usize>, usize) {
        match same(self.text.as_bytes(), at) {
            1 => match self.code_end(at) {
                Some(end) => (Some(end), end + 1),
                None => (None, at + 1),
            },
            n => (None, at + n),
        }
    }
}

/// `max` 개를 만들면 나머지는 꾸밈을 찾지 않고 그대로 둔다.
fn runs_of(text: &str, max: usize) -> Vec<Run> {
    let bytes = text.as_bytes();
    let part = |a: usize, b: usize| text.get(a..b).unwrap_or_default();
    let mut inline = Inline {
        text,
        no_code_from: usize::MAX,
    };
    let mut out = Vec::new();
    // `plain` 은 아직 내지 않은 글의 처음이다.
    let (mut i, mut plain) = (0, 0);
    let (mut bold, mut no_bold) = (false, false);
    while let Some(b) = bytes.get(i).filter(|_| out.len() < max) {
        match b {
            b'`' => {
                let (end, next) = inline.after_ticks(i);
                if let Some(end) = end {
                    push_run(&mut out, part(plain, i), bold, false);
                    push_run(&mut out, part(i + 1, end), bold, true);
                    plain = next;
                }
                i = next;
            }
            b'*' if bytes.get(i + 1) == Some(&b'*') => {
                let stars = same(bytes, i);
                if bold {
                    push_run(&mut out, part(plain, i), true, false);
                } else if stars > 3 {
                    // 사이에 글이 없는 `****` 는 꾸밈이 아니다.
                    i += stars;
                    continue;
                } else if !no_bold && inline.closes(i + 2) {
                    push_run(&mut out, part(plain, i), false, false);
                } else {
                    // 닫는 것이 없으면 뒤의 `**` 에도 없다.
                    no_bold = true;
                    i += stars;
                    continue;
                }
                bold = !bold;
                i += 2;
                plain = i;
            }
            _ => i += 1,
        }
    }
    push_run(&mut out, part(plain, bytes.len()), bold, false);
    out
}

/// 코드 울타리로 읽은 줄.
struct Fence<'a> {
    indent: &'a str,
    mark: char,
    count: usize,
    lang: &'a str,
    /// 언어의 이름이 아닌 뒷글.
    note: &'a str,
}

impl Fence<'_> {
    /// `self` 가 `opening` 을 닫는 줄인가 — 뒤에 글이 없어야 한다.
    fn closes(&self, opening: &Fence<'_>) -> bool {
        self.mark == opening.mark
            && self.count >= opening.count
            && self.lang.is_empty()
            && self.note.is_empty()
    }
}

/// 앞 공백은 몇 칸이든 받는다 — 모델은 목록 아래의 코드를 깊게 들여 쓴다.
fn fence(line: &str) -> Option<Fence<'_>> {
    let rest = line.trim_start_matches([' ', '\t']);
    let mark = rest.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let after = rest.trim_start_matches(mark);
    let count = rest.len() - after.len();
    let after = after.trim();
    let mut words = after.split_whitespace();
    let word = words.next().unwrap_or_default();
    // 백틱 울타리의 뒤에 백틱이 있으면 한 줄에 적은 코드이고, 물결표 뒤에 말이 이어지면 말투다(`~~~ 네 알겠습니다`). 울타리로 보면 그 아래
    // 글을 모두 삼킨다.
    let prose = match mark {
        '`' => after.contains('`'),
        _ => words.next().is_some(),
    };
    if count < 3 || prose {
        return None;
    }
    let named = word.chars().count() <= LANG_MAX
        && word
            .chars()
            .all(|c| c.is_alphanumeric() || "+-_#.".contains(c));
    let lang = if named { word } else { "" };
    Some(Fence {
        indent: line.strip_suffix(rest).unwrap_or_default(),
        mark,
        count,
        lang,
        note: after.strip_prefix(lang).unwrap_or(after).trim(),
    })
}

/// 줄의 앞에서 `indent` 와 같은 부분을 뗀다.
fn dedent<'a>(line: &'a str, indent: &str) -> &'a str {
    let same = line.bytes().zip(indent.bytes());
    let same = same.take_while(|(a, b)| a == b).count();
    line.get(same..).unwrap_or(line)
}

fn is_rule(line: &str) -> bool {
    let mut marks = line.chars().filter(|c| !c.is_whitespace());
    let Some(first) = marks.next().filter(|c| matches!(c, '-' | '*' | '_')) else {
        return false;
    };
    let mut count = 1;
    marks.all(|c| {
        count += 1;
        c == first
    }) && count >= 3
}

/// 목록 항목의 깊이와 표시와 글.
fn list_item(line: &str) -> Option<(u8, String, &str)> {
    let rest = line.trim_start_matches([' ', '\t']);
    // 탭 하나는 한 단이다.
    let indent = line.bytes().take(line.len() - rest.len());
    let indent: usize = indent.map(|b| if b == b'\t' { 2 } else { 1 }).sum();
    let depth = u8::try_from(indent / 2).unwrap_or(DEPTH_MAX).min(DEPTH_MAX);
    if let Some(body) = rest.strip_prefix(['-', '*', '+']) {
        return body
            .starts_with(' ')
            .then(|| (depth, "•".to_owned(), body.trim()));
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let body = rest.get(digits..)?.strip_prefix(['.', ')'])?;
    if !(1..=9).contains(&digits) || !body.starts_with(' ') {
        return None;
    }
    Some((depth, rest.get(..=digits)?.to_owned(), body.trim()))
}

/// 체크 목록(`- [x] 글`)의 칸을 표시로 옮긴다. 번호는 남긴다.
fn checked(mark: String, body: &str) -> (String, &str) {
    let found = [("[ ] ", "☐"), ("[x] ", "☑"), ("[X] ", "☑")];
    let found = found
        .iter()
        .find_map(|(p, m)| Some((m, body.strip_prefix(p)?.trim_start())));
    match found {
        Some((m, body)) if mark == "•" => ((*m).to_owned(), body),
        Some((m, body)) => (format!("{mark} {m}"), body),
        None => (mark, body),
    }
}

fn heading(line: &str) -> Option<(u8, &str)> {
    let rest = line.trim_start_matches('#');
    let level = u8::try_from(line.len() - rest.len()).ok()?;
    let body = rest.trim();
    ((1..=6).contains(&level) && rest.starts_with(' ') && !body.is_empty()).then_some((level, body))
}

/// 문단이 아닌 것으로 시작하는 줄 — 문단은 여기서 끊긴다.
fn starts_block(line: &str) -> bool {
    line.trim().is_empty()
        || fence(line).is_some()
        || line.starts_with('>')
        || heading(line).is_some()
        || is_rule(line)
        || list_item(line).is_some()
}

/// 표의 한 줄을 칸으로 나눈다. 양 끝의 `|` 는 칸을 만들지 않고, `\|` 는 나누지 않는다(코드 안이어도 같다 — GFM 의 규칙).
fn cells(line: &str) -> Vec<&str> {
    let blank = [' ', '\t'];
    let line = line.trim_matches(blank);
    let line = line.strip_prefix('|').unwrap_or(line);
    let mut out = Vec::new();
    let mut from = 0;
    for (at, _) in line.match_indices('|') {
        if !line.get(..at).is_some_and(|s| s.ends_with('\\')) {
            out.push(line.get(from..at).unwrap_or_default().trim_matches(blank));
            from = at + 1;
        }
    }
    let last = line.get(from..).unwrap_or_default();
    if out.is_empty() || !last.is_empty() {
        out.push(last.trim_matches(blank));
    }
    out
}

fn has_bar(line: &str) -> bool {
    line.trim_start_matches([' ', '\t']).starts_with('|')
}

/// 표의 가름줄(`| :--- | ---: |`)이면 칸마다의 정렬.
fn aligns(line: &str) -> Option<Vec<Align>> {
    // 여느 글은 첫 글자들에서 끝난다.
    if !line.contains('|') || !line.chars().all(|c| "|-: \t".contains(c)) {
        return None;
    }
    let one = |cell: &str| {
        let (left, rest) = cell.strip_prefix(':').map_or((false, cell), |r| (true, r));
        let (right, dashes) = rest.strip_suffix(':').map_or((false, rest), |r| (true, r));
        let ok = !dashes.is_empty() && dashes.bytes().all(|b| b == b'-');
        ok.then_some(match (left, right) {
            (false, false) => Align::None,
            (true, false) => Align::Left,
            (true, true) => Align::Center,
            (false, true) => Align::Right,
        })
    };
    cells(line).into_iter().map(one).collect()
}

/// 아직 읽지 않은 글을 줄로 읽는다. 상한을 넘으면 나머지를 그대로 내야 해서 [`str::lines`] 를 쓰지 않는다.
struct Lines<'a> {
    rest: &'a str,
}

impl<'a> Lines<'a> {
    fn next_if(&mut self, want: impl Fn(&str) -> bool) -> Option<&'a str> {
        if self.rest.is_empty() {
            return None;
        }
        let (line, rest) = match self.rest.split_once('\n') {
            Some((line, rest)) => (line.strip_suffix('\r').unwrap_or(line), rest),
            None => (self.rest, ""),
        };
        want(line).then(|| {
            self.rest = rest;
            line
        })
    }

    /// `head` 의 다음 줄이 그 표의 가름줄이면 읽는다. 줄이 끝나야 읽는다 — 흘러오는 중의 가름줄은 칸의 수가 아직 바뀐다.
    fn next_aligns(&mut self, head: &str) -> Option<Vec<Align>> {
        if !head.contains('|') || !self.rest.contains('\n') {
            return None;
        }
        let found = self.rest.lines().next().and_then(aligns)?;
        if found.len() > COLS_MAX || found.len() != cells(head).len() {
            return None;
        }
        self.next_if(|_| true);
        Some(found)
    }
}

/// 이어진 글이 여럿으로 끊긴 것을 가린다. 끊긴 자리에 걸친 값은 앞의 글에 가린 것을 남기고 뒤의 글에서 뺀다. 무엇을 가려야 하는지 모르면 `None`.
/// 돌려준 것을 모두 이으면 `texts` 를 이어서 가린 것과 언제나 같다 — 끊긴 자리 때문에 더 나가는 글자가 없다.
pub(crate) fn hide_across(texts: &[&str], hide: Hide<'_>) -> Option<Vec<String>> {
    let all = texts.concat();
    let mut rest = all.as_str();
    let mut hidden = hide(rest)?;
    let mut out = Vec::with_capacity(texts.len());
    let mut end = 0;
    for text in texts {
        end += text.len();
        // 앞의 글이 여기까지 가져갔으면 0 이다.
        let mut at = end.saturating_sub(all.len() - rest.len());
        // 따로 가려도 이어서 가린 것과 같은 첫 자리에서 끊는다. 글의 끝은 언제나 그렇다.
        loop {
            let (head, tail) = rest.split_at_checked(at)?;
            let (head, tail_hidden) = (hide(head)?, hide(tail)?);
            if hidden.strip_prefix(head.as_str()) == Some(tail_hidden.as_str()) {
                out.push(head);
                (rest, hidden) = (tail, tail_hidden);
                break;
            }
            at += tail.chars().next()?.len_utf8();
        }
    }
    Some(out)
}

/// 가린 글을 나눈다. 꾸밈의 표시가 빠지며 이어진 것도 한 번 더 가린다. 무엇을 가려야 하는지 모르면 `None`.
pub(crate) fn split_hidden(hidden: &str, hide: Hide<'_>) -> Option<Vec<Part>> {
    let mut parts = split(hidden);
    for part in &mut parts {
        match part {
            Part::P { runs }
            | Part::H { runs, .. }
            | Part::Li { runs, .. }
            | Part::Quote { runs } => {
                hide_runs(runs, hide)?;
            }
            Part::Code { text, lines, .. } => {
                let hidden = hide(text)?;
                if hidden != *text {
                    (*text, *lines) = (hidden, None);
                }
            }
            Part::Table { head, rows, .. } => {
                for cell in head
                    .iter_mut()
                    .chain(rows.iter_mut().flat_map(|r| &mut r.cells))
                {
                    hide_runs(cell, hide)?;
                }
            }
            Part::Rule => {}
        }
    }
    Some(parts)
}

/// 꾸밈의 표시가 빠지며 비로소 이어진 비밀을 가린다. 그런 줄은 꾸밈 없이 둔다.
fn hide_runs(runs: &mut Vec<Run>, hide: Hide<'_>) -> Option<()> {
    let text: String = runs.iter().map(|r| r.s.as_str()).collect();
    let hidden = hide(&text)?;
    if hidden != text {
        runs.clear();
        push_run(runs, &hidden, false, false);
    }
    Some(())
}

/// 나눈 조각과, 더 만들어도 되는 수.
struct Parts {
    out: Vec<Part>,
    left: usize,
    colors: usize,
}

impl Parts {
    fn add(&mut self, part: Part) {
        self.left = self.left.saturating_sub(1);
        self.out.push(part);
    }

    fn add_runs(&mut self, text: &str, make: impl FnOnce(Vec<Run>) -> Part) {
        let runs = runs_of(text, self.left);
        self.left = self.left.saturating_sub(runs.len());
        self.add(make(runs));
    }

    /// 코드. 색의 토막이 남은 수를 넘으면 색 없이 둔다.
    fn add_code(&mut self, lang: &str, text: String, open: bool) {
        let lines = code::of_name(lang)
            .map(|lang| code::paint(Some(lang), &text, View::ALL))
            .filter(|p| !p.plain)
            .map(|p| p.lines);
        let count = lines.iter().flatten().map(|l| 1 + l.len()).sum::<usize>();
        let lines = lines.filter(|_| count <= self.colors);
        if lines.is_some() {
            self.colors -= count;
        }
        self.add(Part::Code {
            lang: lang.to_owned(),
            text,
            open,
            lines,
        });
    }

    /// 표의 칸 하나.
    fn cell(&mut self, text: &str) -> Vec<Run> {
        let mut runs = runs_of(&text.replace("\\|", "|"), self.left);
        // 칸 안에서 줄을 바꾸는 길은 이것뿐이라 모델이 자주 쓴다.
        for r in runs.iter_mut().filter(|r| !r.code) {
            for br in ["<br>", "<br/>", "<br />"] {
                r.s = r.s.replace(br, "\n");
            }
        }
        self.left = self.left.saturating_sub(1 + runs.len());
        runs
    }

    /// `head` 와 가름줄 아래의 줄들을 표로 읽는다.
    fn add_table(&mut self, head: &str, align: Vec<Align>, lines: &mut Lines<'_>) {
        let bar = has_bar(head);
        let head: Vec<_> = cells(head).into_iter().map(|c| self.cell(c)).collect();
        let mut rows = Vec::new();
        // 머리가 `|` 로 시작하면 줄도 그래야 한다 — 표에 붙여 쓴 글이 칸으로 들어가지 않고, 흘러오는 줄이 첫 글자부터 표의 줄이다.
        // 상한에 닿으면 남은 줄은 글로 남는다.
        while self.left > 0
            && let Some(line) = lines.next_if(|l| !starts_block(l) && (!bar || has_bar(l)))
        {
            self.left = self.left.saturating_sub(1);
            let found = cells(line);
            let whole = found.len() > head.len();
            let cells = if whole {
                let mut runs = Vec::new();
                push_run(&mut runs, line.trim(), false, false);
                self.left = self.left.saturating_sub(2);
                vec![runs]
            } else {
                // 모자란 칸도 화면의 요소다.
                let short = head.len() - found.len();
                let mut cells: Vec<_> = found.into_iter().map(|c| self.cell(c)).collect();
                self.left = self.left.saturating_sub(short);
                cells.resize_with(head.len(), Vec::new);
                cells
            };
            rows.push(Row { cells, whole });
        }
        self.add(Part::Table { align, head, rows });
    }

    /// 꾸밈을 찾지 않는 문단.
    fn add_plain(&mut self, text: &str) {
        let mut runs = Vec::new();
        push_run(&mut runs, text, false, false);
        if !runs.is_empty() {
            self.left = self.left.saturating_sub(1);
            self.add(Part::P { runs });
        }
    }
}

/// 글 전체를 조각으로 나눈다. 흘러오는 답에서는 지금까지 온 글 전체로 다시 부른다.
///
/// 마크다운의 작은 부분만 알아보고 모르는 문법은 글자 그대로 둔다. 제어 문자를 보이는 꼴로 바꾸는 일은 부르는 쪽이 먼저 한다.
pub fn split(text: &str) -> Vec<Part> {
    let mut lines = Lines { rest: text };
    let mut parts = Parts {
        out: Vec::new(),
        left: PIECES_MAX,
        colors: COLORS_MAX,
    };
    while parts.left > 0
        && let Some(line) = lines.next_if(|_| true)
    {
        if let Some(opening) = fence(line) {
            parts.add_plain(opening.note);
            let mut body = Vec::new();
            let mut open = true;
            while let Some(line) = lines.next_if(|_| true) {
                if fence(line).is_some_and(|f| f.closes(&opening)) {
                    open = false;
                    break;
                }
                body.push(dedent(line, opening.indent));
            }
            parts.add_code(opening.lang, body.join("\n"), open);
        } else if line.trim().is_empty() {
            continue;
        } else if let Some((level, body)) = heading(line) {
            parts.add_runs(body, |runs| Part::H { level, runs });
        } else if is_rule(line) {
            parts.add(Part::Rule);
        } else if let Some((depth, mark, body)) = list_item(line) {
            let (mark, body) = checked(mark, body);
            if !body.is_empty() {
                parts.add_runs(body, |runs| Part::Li { depth, mark, runs });
            }
        } else if line.starts_with('>') {
            let mut body = vec![unquoted(line)];
            while let Some(line) = lines.next_if(|l| l.starts_with('>')) {
                body.push(unquoted(line));
            }
            let body = body.join("\n");
            if !body.trim().is_empty() {
                parts.add_runs(&body, |runs| Part::Quote { runs });
            }
        } else {
            // 표의 머리는 가름줄을 보아야 안다. 문단의 끝 줄이 머리일 수도 있다.
            let mut body = Vec::new();
            let mut next = Some(line);
            let mut table = None;
            while let Some(line) = next {
                if let Some(align) = lines.next_aligns(line) {
                    table = Some((line, align));
                    break;
                }
                body.push(line);
                next = lines.next_if(|l| !starts_block(l));
            }
            if !body.is_empty() {
                parts.add_runs(&body.join("\n"), |runs| Part::P { runs });
            }
            if let Some((head, align)) = table {
                parts.add_table(head, align, &mut lines);
            }
        }
    }
    let rest = lines.rest.replace("\r\n", "\n");
    parts.add_plain(rest.trim_start_matches('\n').trim_end());
    parts.out
}

fn unquoted(line: &str) -> &str {
    let body = line.strip_prefix('>').unwrap_or(line);
    body.strip_prefix(' ').unwrap_or(body)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn run(s: &str) -> Run {
        Run {
            s: s.into(),
            bold: false,
            code: false,
        }
    }
    fn b(s: &str) -> Run {
        Run {
            bold: true,
            ..run(s)
        }
    }
    fn c(s: &str) -> Run {
        Run {
            code: true,
            ..run(s)
        }
    }
    fn bc(s: &str) -> Run {
        Run { bold: true, ..c(s) }
    }
    fn p(runs: Vec<Run>) -> Part {
        Part::P { runs }
    }
    fn li(depth: u8, mark: &str, s: &str) -> Part {
        Part::Li {
            depth,
            mark: mark.into(),
            runs: vec![run(s)],
        }
    }
    fn code(lang: &str, text: &str, open: bool) -> Part {
        Part::Code {
            lang: lang.into(),
            text: text.into(),
            open,
            lines: code::of_name(lang).map(|l| code::paint(Some(l), text, View::ALL).lines),
        }
    }

    #[test]
    fn blocks_table() {
        let q = |s: &str| Part::Quote { runs: vec![run(s)] };
        let h = |level, s: &str| Part::H {
            level,
            runs: vec![run(s)],
        };
        for (text, want) in [
            ("", vec![]),
            (" \n\t\n", vec![]),
            ("안녕\n하세요", vec![p(vec![run("안녕\n하세요")])]),
            (
                "가\r\n나\r\n\r\n다",
                vec![p(vec![run("가\n나")]), p(vec![run("다")])],
            ),
            (
                "```tsx\nlet a = 1;\n",
                vec![code("tsx", "let a = 1;", true)],
            ),
            (
                "```\na\n```\n끝",
                vec![code("", "a", false), p(vec![run("끝")])],
            ),
            ("```\n\n- a\n\n```", vec![code("", "\n- a\n", false)]),
            ("```", vec![code("", "", true)]),
            // 닫는 줄은 같은 글자가 같은 수 이상이고 뒤에 글이 없다.
            (
                "````\n```\n~~~~\n````js\n````` \n끝",
                vec![code("", "```\n~~~~\n````js", false), p(vec![run("끝")])],
            ),
            ("~~~ c++\na\n~~~", vec![code("c++", "a", false)]),
            // 언어의 이름이 아닌 뒷글은 버리지 않는다.
            (
                "```<b>\na\n```",
                vec![p(vec![run("<b>")]), code("", "a", false)],
            ),
            (
                "```js  title=\"**a**\" \nx\n```",
                vec![p(vec![run("title=\"**a**\"")]), code("js", "x", false)],
            ),
            ("~~~ 네!\na", vec![p(vec![run("네!")]), code("", "a", true)]),
            // 물결표는 말투로도 쓴다.
            (
                "~~~ 네 알겠습니다\n가",
                vec![p(vec![run("~~~ 네 알겠습니다\n가")])],
            ),
            ("```코드```\n아래", vec![p(vec![run("```코드```\n아래")])]),
            // 목록 아래의 코드 — 연 줄의 들여쓰기만큼만 뗀다.
            (
                "1. 가\n    ```sh\n    a ** b\n      c\n  d\n\n    ---\n    ```\n끝",
                vec![
                    li(0, "1.", "가"),
                    code("sh", "a ** b\n  c\nd\n\n---", false),
                    p(vec![run("끝")]),
                ],
            ),
            (
                "\t```\n\ta\n\t\tb\n    c\n\t```",
                vec![code("", "a\n\tb\n    c", false)],
            ),
            (
                "```\na\n    ```\n끝",
                vec![code("", "a", false), p(vec![run("끝")])],
            ),
            (
                "- 하나\n  - 둘\n1. 셋",
                vec![li(0, "•", "하나"), li(1, "•", "둘"), li(0, "1.", "셋")],
            ),
            (
                "항목:\n- 하나\n- 둘\n---\n뒤",
                vec![
                    p(vec![run("항목:")]),
                    li(0, "•", "하나"),
                    li(0, "•", "둘"),
                    Part::Rule,
                    p(vec![run("뒤")]),
                ],
            ),
            ("                    * 깊다", vec![li(5, "•", "깊다")]),
            (
                "12) 가\n이어짐",
                vec![li(0, "12)", "가"), p(vec![run("이어짐")])],
            ),
            ("1234567890. x", vec![p(vec![run("1234567890. x")])]),
            ("1.x\n-x", vec![p(vec![run("1.x\n-x")])]),
            ("- ", vec![]),
            ("# 제목\n\n> 가\n> 나", vec![h(1, "제목"), q("가\n나")]),
            (">가\n>  나\n다", vec![q("가\n 나"), p(vec![run("다")])]),
            (">", vec![]),
            ("####### 일곱", vec![p(vec![run("####### 일곱")])]),
            ("#해시\n# ", vec![p(vec![run("#해시\n# ")])]),
            ("---", vec![Part::Rule]),
            ("* * *\n___", vec![Part::Rule, Part::Rule]),
            ("--\n-*-", vec![p(vec![run("--\n-*-")])]),
        ] {
            assert_eq!(split(text), want, "{text:?}");
        }
    }

    #[test]
    fn runs_table() {
        for (text, want) in [
            (
                "먼저 `App.tsx` 를 **꼭** 봅니다.",
                vec![
                    run("먼저 "),
                    c("App.tsx"),
                    run(" 를 "),
                    b("꼭"),
                    run(" 봅니다."),
                ],
            ),
            (
                "<b>x</b> [a](http://b) ![i](c) *i* _j_",
                vec![run("<b>x</b> [a](http://b) ![i](c) *i* _j_")],
            ),
            ("**닫히지 않음", vec![run("**닫히지 않음")]),
            ("`a", vec![run("`a")]),
            ("**`a`**", vec![bc("a")]),
            ("**가 `나` 다**", vec![b("가 "), bc("나"), b(" 다")]),
            ("**a `x**` b**", vec![b("a "), bc("x**"), b(" b")]),
            ("`**a**`", vec![c("**a**")]),
            ("가\n**나\n다**", vec![run("가\n"), b("나\n다")]),
            // 짝이 없는 백틱과 이어진 백틱은 글자이고, 뒤의 꾸밈을 막지 않는다.
            ("**a ` b** c", vec![b("a ` b"), run(" c")]),
            (
                "`` 와 `a` 와 ` 와 **b**",
                vec![run("`` 와 "), c("a"), run(" 와 ` 와 "), b("b")],
            ),
            // 사이에 글이 없는 별표가 사라지지 않는다.
            ("a **** b **c**", vec![run("a **** b "), b("c")]),
            ("**a** **b", vec![b("a"), run(" **b")]),
            ("**a****b**", vec![b("ab")]),
        ] {
            assert_eq!(split(text), vec![p(want)], "{text:?}");
        }
    }

    #[test]
    fn json_shape() {
        let json = |parts: Vec<Part>| serde_json::to_string(&parts).unwrap();
        assert_eq!(json(split("a")), r#"[{"t":"p","runs":[{"s":"a"}]}]"#);
        assert_eq!(
            json(split("**`a`**\n---\n```c\nx")),
            r#"[{"t":"p","runs":[{"s":"a","bold":true,"code":true}]},{"t":"rule"},{"t":"code","lang":"c","text":"x","open":true}]"#
        );
        assert_eq!(
            json(split("|a|b|\n|-|:-|\n|1|\n|1|2|3|")),
            r#"[{"t":"table","align":["none","left"],"head":[[{"s":"a"}],[{"s":"b"}]],"rows":[{"cells":[[{"s":"1"}],[]]},{"cells":[[{"s":"|1|2|3|"}]],"whole":true}]}]"#
        );
    }

    /// 요소를 끝없이 만들게 하는 글 — 넘으면 나머지는 글자 그대로 한 문단이다.
    #[test]
    fn a_long_answer_makes_only_so_many_pieces() {
        let count = |parts: &[Part]| -> usize { parts.iter().map(|p| 1 + runs(p).len()).sum() };
        for unit in [
            "`가` ",
            "**가** 나 ",
            "- 가\n",
            "가\n\n",
            "> 가\n\n",
            "```가 나\n다\n```\n",
            "---\n가\n",
        ] {
            let text = unit.repeat(20_000);
            let parts = split(&text);
            let n = count(&parts);
            assert!((PIECES_MAX..PIECES_MAX + 8).contains(&n), "{unit:?} {n}");
            let kept: usize = parts
                .iter()
                .map(|p| match p {
                    Part::Code { lang, text, .. } => letters(lang) + letters(text),
                    p => runs(p).iter().map(|r| letters(&r.s)).sum(),
                })
                .sum();
            assert_eq!(kept, letters(&text), "{unit:?}");
        }
        // 남은 글은 꾸미지 않고, 줄바꿈은 앞과 같은 꼴이다.
        let parts = split(&format!(
            "{}- **끝**\r\n\r\n# 뒤\r\n",
            "- 가\n".repeat(PIECES_MAX)
        ));
        let Some(Part::P { runs }) = parts.last() else {
            panic!("{:?}", parts.last());
        };
        assert!(runs.len() == 1 && runs[0].s.ends_with("- 가\n- **끝**\n\n# 뒤"));
        // 상한 안에서는 끝까지 나눈다.
        let parts = split(&"- 가\n".repeat(PIECES_MAX / 2));
        assert_eq!(parts.len(), PIECES_MAX / 2);
    }

    /// 색은 글에 덧붙는 것이다 — 없어도 화면은 `text` 를 그린다.
    #[test]
    fn code_comes_with_colors_when_the_language_is_known() {
        let json = |text: &str| serde_json::to_value(split(text)).unwrap();
        assert_eq!(
            json("```rust\nlet a\n\n```"),
            serde_json::json!([{
                "t": "code", "lang": "rust", "text": "let a\n", "open": false,
                "lines": [[{"s": "let", "k": "kw"}, {"s": " a", "k": ""}], []],
            }])
        );
        // 흘러오는 답도 그때까지의 글로 입힌다.
        assert_eq!(json("```py\n'''가")[0]["lines"][0][0]["k"], "str");
        for text in ["```\nlet a\n```", "```cobol\nlet a\n```"] {
            assert_eq!(json(text)[0].get("lines"), None, "{text}");
        }
    }

    /// 색의 토막도 요소가 된다. 상한을 넘을 코드는 색 없이 두고, 글은 잃지 않는다. 뒤에 오는 글의 꾸밈은 그대로다.
    #[test]
    fn colors_are_limited_on_their_own() {
        let block = |n: usize| format!("```rust\n{}\n```\n", "let a\n".repeat(n).trim_end());
        // 한 줄이 셋(줄 하나와 토막 둘)이다.
        let parts = split(&(block(3_000) + &block(3_000) + &block(100)));
        let colored: Vec<bool> = parts
            .iter()
            .map(|p| matches!(p, Part::Code { lines: Some(_), .. }))
            .collect();
        assert_eq!(colored, [true, false, true]);
        assert!(matches!(&parts[1], Part::Code { text, .. } if text.lines().count() == 3_000));

        let after = format!("# 제목\n{}{}", "- 가\n".repeat(200), block(1));
        let parts = split(&(block(3_300) + &after));
        assert_eq!(parts[1..], split(&after));
    }

    fn letters(s: &str) -> usize {
        s.chars().filter(|c| c.is_alphanumeric()).count()
    }
    fn runs(part: &Part) -> &[Run] {
        match part {
            Part::P { runs }
            | Part::H { runs, .. }
            | Part::Li { runs, .. }
            | Part::Quote { runs } => runs,
            Part::Code { .. } | Part::Rule | Part::Table { .. } => &[],
        }
    }
    /// 표의 칸을 적힌 차례로.
    fn cells_of(part: &Part) -> Vec<&Vec<Run>> {
        match part {
            Part::Table { head, rows, .. } => {
                let rows = rows.iter().flat_map(|r| &r.cells);
                head.iter().chain(rows).collect()
            }
            _ => Vec::new(),
        }
    }
    fn table(align: &[Align], head: &[&str], rows: &[&[&str]]) -> Part {
        let line = |cells: &[&str]| -> Vec<Vec<Run>> {
            let one = |s: &&str| match *s {
                "" => vec![],
                s => vec![run(s)],
            };
            cells.iter().map(one).collect()
        };
        let row = |cells: &&[&str]| Row {
            cells: line(cells),
            whole: cells.len() != head.len(),
        };
        Part::Table {
            align: align.to_vec(),
            head: line(head),
            rows: rows.iter().map(row).collect(),
        }
    }

    #[test]
    fn tables() {
        use Align::{Center, Left, None as No, Right};
        let two = [No, No];
        for (text, want) in [
            (
                "| 파일 | 줄 |\n| --- | --- |\n| a.js | 9 |\n",
                vec![table(&two, &["파일", "줄"], &[&["a.js", "9"]])],
            ),
            // 문단의 끝 줄이 머리이고, 표에 붙여 쓴 글은 칸이 아니다.
            (
                "바꾼 것:\n|가|나|\n|-|-|\n|1|2|\n끝 a | b",
                vec![
                    p(vec![run("바꾼 것:")]),
                    table(&two, &["가", "나"], &[&["1", "2"]]),
                    p(vec![run("끝 a | b")]),
                ],
            ),
            (
                "|a|b|c|d|\n|:--|:-:|--:|---|\n",
                vec![table(
                    &[Left, Center, Right, No],
                    &["a", "b", "c", "d"],
                    &[],
                )],
            ),
            // 양 끝의 막대가 없는 것. 들여 쓴 것과 `\r\n` 도 같다.
            (
                "a | b\n--- | ---\n1 | 2\n3\n\n뒤",
                vec![
                    table(&two, &["a", "b"], &[&["1", "2"], &["3", ""]]),
                    p(vec![run("뒤")]),
                ],
            ),
            (
                "  | a | b |\r\n  |---|---|\r\n  | 1 | 2 |\r\n",
                vec![table(&two, &["a", "b"], &[&["1", "2"]])],
            ),
            // 모자란 칸은 비고, 넘는 줄은 적힌 그대로다.
            (
                "|a|b|\n|-|-|\n|1|\n|1|2|3|\n||2|\n|",
                vec![table(
                    &two,
                    &["a", "b"],
                    &[&["1", ""], &["|1|2|3|"], &["", "2"], &["", ""]],
                )],
            ),
            (
                "|a|b|\n|-|-|\n|x \\| y|`2`<br>3|\n---\n",
                vec![
                    Part::Table {
                        align: two.to_vec(),
                        head: vec![vec![run("a")], vec![run("b")]],
                        rows: vec![Row {
                            cells: vec![vec![run("x | y")], vec![c("2"), run("\n3")]],
                            whole: false,
                        }],
                    },
                    Part::Rule,
                ],
            ),
            (
                "|a|\n|-|\n|**`p\\|q`** `<br>`|",
                vec![Part::Table {
                    align: vec![No],
                    head: vec![vec![run("a")]],
                    rows: vec![Row {
                        cells: vec![vec![bc("p|q"), run(" "), c("<br>")]],
                        whole: false,
                    }],
                }],
            ),
        ] {
            assert_eq!(split(text), want, "{text:?}");
        }
        // 가름줄이 없거나, 칸의 수가 다르거나, 끝나지 않았거나, 칸이 너무 많으면 글이다.
        let wide = format!("{}\n{}\n", "|a".repeat(65), "|-".repeat(65));
        for text in [
            "| a | b |\n| 1 | 2 |",
            "| a | b |\n| --- |\n",
            "| a | b |\n| --- | --- |",
            "| a | b |\n| --- | :: |\n",
            "| a | b |\n| --- |  |\n",
            "a\n---|\n",
            &wide,
        ] {
            assert_eq!(split(text), vec![p(vec![run(text.trim_end())])]);
        }
    }

    /// 흘러오는 답 — 표가 된 것은 끝까지 표이고, 보인 줄이 사라지거나 글로 돌아가지 않는다.
    #[test]
    fn a_table_does_not_change_its_shape_while_it_arrives() {
        let text = "앞\n| 파일 | 줄 | 뜻 |\n| :--- | ---: | --- |\n| `a|b` | **1** |\n| x \\| y | 2 | 셋 |\n|\n| 1 | 2 | 3 | 4 |\n\n뒤";
        let mut last = None;
        for (at, _) in text.char_indices().skip(1) {
            let parts = split(&text[..at]);
            let rows = parts.iter().find_map(|p| match p {
                Part::Table { rows, .. } => Some(rows.len()),
                _ => None,
            });
            assert!(rows >= last, "{:?}", &text[..at]);
            // 표가 선 뒤에는 앞의 문단과 표뿐이다 — 반쪽 줄이 표 밖에 섰다가 들어오지 않는다.
            if rows.is_some() && at < text.len() - "뒤".len() {
                assert_eq!(parts.len(), 2, "{:?}", &text[..at]);
            }
            last = rows;
        }
        assert_eq!(last, Some(4));
    }

    #[test]
    fn check_lists() {
        for (text, want) in [
            ("- [ ] 가", li(0, "☐", "가")),
            ("  * [X] 가", li(1, "☑", "가")),
            ("2. [x] 가", li(0, "2. ☑", "가")),
            ("\t- [ ] 가", li(1, "☐", "가")),
            ("\t\t3. 가", li(2, "3.", "가")),
            ("- [x]가", li(0, "•", "[x]가")),
            ("- [가] 나", li(0, "•", "[가] 나")),
        ] {
            assert_eq!(split(text), vec![want], "{text:?}");
        }
    }

    /// 큰 표도 상한 안에서만 요소를 만들고, 나머지 줄은 글자 그대로 남는다.
    #[test]
    fn a_long_table_makes_only_so_many_cells() {
        let began = std::time::Instant::now();
        for (cols, row) in [
            (5, "| 가 | `나` | **다** | 라 | 1 |\n"),
            (64, "|\n"),
            (2, "| 가 | 나 | 다 |\n"),
        ] {
            let text = format!(
                "{}\n{}\n{}",
                "|머리".repeat(cols),
                "|-".repeat(cols),
                row.repeat(10_000)
            );
            let parts = split(&text);
            let Part::Table { rows, .. } = &parts[0] else {
                panic!("{:?}", parts[0]);
            };
            let made = cells_of(&parts[0]);
            let made = rows.len() + made.iter().map(|c| 1 + c.len()).sum::<usize>();
            assert!(
                (PIECES_MAX - 200..PIECES_MAX + 200).contains(&made),
                "{made}"
            );
            assert_eq!(parts.len(), 2);
            let left = runs(&parts[1])[0].s.lines().count();
            assert_eq!(rows.len() + left, 10_000);
        }
        assert!(began.elapsed().as_secs() < 5, "{:?}", began.elapsed());
    }

    /// 짧은 글의 모든 조합에서 패닉이 없고, 꾸밈의 표시 밖의 글자를 잃지 않는다.
    #[test]
    fn no_short_text_panics_or_loses_letters() {
        let pieces = [
            "`", "**", "*", "```", "~~~", "\n", " ", "가", "#", ">", "-", "1.", "\u{0}", "\u{202e}",
        ];
        let kept = |s: &str| s.chars().filter(|c| "가\u{0}\u{202e}".contains(*c)).count();
        for n in 0..pieces.len().pow(4) {
            let text: String = (0..4)
                .map(|k| pieces[n / pieces.len().pow(k) % pieces.len()])
                .collect();
            let shown: usize = split(&text)
                .iter()
                .map(|part| match part {
                    Part::Code { lang, text, .. } => kept(lang) + kept(text),
                    Part::Rule => 0,
                    Part::Table { .. } => {
                        let runs = cells_of(part).into_iter().flatten();
                        runs.map(|r| kept(&r.s)).sum()
                    }
                    Part::P { runs }
                    | Part::H { runs, .. }
                    | Part::Li { runs, .. }
                    | Part::Quote { runs } => {
                        assert!(
                            runs.iter().all(|r| !r.s.is_empty()) && !runs.is_empty(),
                            "{text:?}"
                        );
                        runs.iter().map(|r| kept(&r.s)).sum()
                    }
                })
                .sum();
            assert_eq!(shown, kept(&text), "{text:?}");
        }
    }

    /// 표의 모든 짧은 조합 — 칸을 이으면 적힌 차례의 글자가 모두 있고, 줄의 칸은 머리와 같은 수다.
    #[test]
    fn a_table_keeps_every_letter_in_order() {
        let pieces = [
            "|", "\\|", "`", "**", "\n", " ", "가", "나", "\u{0}", "\u{202e}", "-", "\n|",
        ];
        let kept = |s: &str| -> String {
            let want = "가나\u{0}\u{202e}";
            s.chars().filter(|c| want.contains(*c)).collect()
        };
        for n in 0..pieces.len().pow(5) {
            let tail: String = (0..5)
                .map(|k| pieces[n / pieces.len().pow(k) % pieces.len()])
                .collect();
            let text = format!("|가|나|\n|-|-|\n|{tail}");
            let parts = split(&text);
            let Part::Table { rows, .. } = &parts[0] else {
                panic!("{text:?}");
            };
            assert!(
                rows.iter()
                    .all(|r| r.cells.len() == if r.whole { 1 } else { 2 }),
                "{text:?}"
            );
            let shown: String = parts
                .iter()
                .map(|p| match p {
                    Part::Code { lang, text, .. } => kept(lang) + &kept(text),
                    p => {
                        let runs = cells_of(p).into_iter().flatten().chain(runs(p));
                        runs.map(|r| kept(&r.s)).collect()
                    }
                })
                .collect();
            assert_eq!(shown, kept(&text), "{text:?}");
        }
    }

    /// 걸리는 시간이 길이에 비례한다 — 닫는 짝을 찾으려고 되풀이해 훑으면 여기서 몇 분이 걸린다.
    #[test]
    fn long_text_is_read_once() {
        const MIB: usize = 1 << 20;
        let began = std::time::Instant::now();
        assert_eq!(
            split(&"a".repeat(MIB)),
            vec![p(vec![run(&"a".repeat(MIB))])]
        );
        for unit in [
            "`` ",
            "` `` ",
            "**",
            "** ",
            "**a ",
            "**a`` ",
            "*",
            "`a` ",
            "**`a",
            "> ",
            "- **a\n",
            "#",
            "```\n",
            "~~~\n",
            "- - ",
            "가`",
            "|",
            "|-",
            "|-\n",
            "|a|\n|-|\n",
            "\\|",
        ] {
            split(&unit.repeat(MIB / unit.len()));
            split(&format!("** ` {}", unit.repeat(MIB / unit.len())));
        }
        assert!(began.elapsed().as_secs() < 30, "{:?}", began.elapsed());
    }

    /// 여러 토막에 걸친 비밀은 토막을 이어 붙여도 나오지 않는다.
    #[test]
    fn a_secret_across_pieces_is_hidden() {
        const KEY: &str = "ab-cd*ef|gh`ij";
        const WORD: &str = "synthetic-key-1";
        let hide = |t: &str| Some(t.replace(KEY, "[가림]").replace(WORD, "[가림]"));
        let joined = |parts: &[Part]| -> String {
            let run = |runs: &[Run]| runs.iter().map(|r| r.s.as_str()).collect::<String>();
            let cells = |c: &[Vec<Run>]| c.iter().map(|c| run(c)).collect::<String>();
            let one = |p: &Part| match p {
                Part::P { runs } | Part::Quote { runs } => run(runs),
                Part::H { runs, .. } | Part::Li { runs, .. } => run(runs),
                Part::Code { text, lines, .. } => {
                    let painted = serde_json::to_value(lines).unwrap();
                    let line = |l: &serde_json::Value| -> String {
                        let all = l.as_array().unwrap().iter();
                        all.map(|t| t["s"].as_str().unwrap()).collect()
                    };
                    let lines = painted.as_array().into_iter().flatten().map(line);
                    format!("{text}\n{}", lines.collect::<Vec<_>>().join("\n"))
                }
                Part::Table { head, rows, .. } => {
                    cells(head) + &rows.iter().map(|r| cells(&r.cells)).collect::<String>()
                }
                Part::Rule => String::new(),
            };
            parts.iter().map(one).collect::<Vec<_>>().join("\n")
        };
        for text in [
            format!("```rust\nlet k = {WORD};\n```\n"),
            format!("앞 {KEY} 뒤 `x`\n"),
            format!("# {KEY}\n"),
            format!("- {KEY}\n"),
            format!("> {KEY}\n"),
            format!("| a | b |\n|---|---|\n| {KEY} | x |\n"),
            // 표시가 빠져야 비로소 이어지는 것.
            "synth**etic-key**-1 끝\n".to_owned(),
            "> synth**etic-key**-1 끝\n".to_owned(),
            "| a | b |\n|---|---|\n| synth**etic**-key-1 | x |\n".to_owned(),
        ] {
            let parts = split_hidden(&hide(&text).unwrap(), &hide).unwrap();
            let shown = joined(&parts);
            assert!(shown.contains("[가림]"), "{text:?} {shown}");
            assert!(
                !shown.contains(WORD) && !shown.contains("cd"),
                "{text:?} {shown}"
            );
        }
        // 가릴 것이 없으면 책상과 같다 — 색도 그대로다.
        let text = "앞 **굵게** `코드`\n```rust\nlet a = 1;\n```\n끝";
        assert_eq!(split_hidden(text, &hide), Some(split(text)));
        assert_eq!(split_hidden(text, &|_| None), None);
    }

    /// 끊긴 자리에 걸친 비밀은 어느 쪽에도 남지 않는다. 걸친 것이 없으면 따로 가린 것과 같다.
    #[test]
    fn a_secret_across_broken_answers_is_hidden() {
        const KEYS: [&str; 2] = ["가짜 열쇠 값", "synthetic-key-1"];
        let hide = |t: &str| {
            Some(
                KEYS.iter()
                    .fold(t.to_owned(), |t, k| t.replace(k, "[가림]")),
            )
        };
        let whole = format!("앞 {} 가운데 {} {} 끝", KEYS[0], KEYS[1], KEYS[0]);
        let cuts: Vec<usize> = whole.char_indices().map(|(at, _)| at).collect();
        for (i, a) in cuts.iter().enumerate() {
            for b in &cuts[i..] {
                let texts = [&whole[..*a], &whole[*a..*b], &whole[*b..]];
                let got = hide_across(&texts, &hide).unwrap();
                assert_eq!(got.len(), 3);
                assert_eq!(
                    got.concat(),
                    "앞 [가림] 가운데 [가림] [가림] 끝",
                    "{texts:?}"
                );
            }
        }
        let got = hide_across(&["앞 가짜 ", "열쇠", " 값 뒤", "끝"], &hide);
        assert_eq!(got.unwrap(), ["앞 [가림]", "", " 뒤", "끝"]);
        assert_eq!(
            hide_across(&["가", "", "나"], &hide).unwrap(),
            ["가", "", "나"]
        );
        assert_eq!(hide_across(&[], &hide), Some(vec![]));
        assert_eq!(hide_across(&["가"], &|_| None), None);
    }
}
