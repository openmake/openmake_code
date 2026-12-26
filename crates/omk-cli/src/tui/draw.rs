//! 그리기 — 위에서부터 대화, 자동완성, 입력(또는 확인 창), 상태 줄. 창은 겹치지 않고 자리를 나눠 갖는다: 넓은 글자의 반쪽을 덮으면 화면에
//! 찌꺼기가 남는다.

use std::time::Instant;

use ratatui_core::buffer::Buffer;
use ratatui_core::style::{Color, Modifier, Style};
use ratatui_core::terminal::Frame;

use super::app::{App, Status};
use super::text::{Span, Spans, color, dim, fit, fit_end, plain, styled, width, wrap};

/// 입력 창과 자동완성이 한 번에 보이는 줄 수.
const INPUT_ROWS: usize = 8;
const POPUP_ROWS: usize = 8;
/// 입력 창에 밀리지 않는 대화 창의 높이.
const TALK_MIN: usize = 3;

/// 칸 단위로 쓴다 — 화면 밖은 버린다.
pub(super) struct Page<'a> {
    buf: &'a mut Buffer,
    width: usize,
    height: usize,
}

impl<'a> Page<'a> {
    pub(super) fn new(frame: &'a mut Frame<'_>) -> Page<'a> {
        let area = frame.area();
        Page {
            width: area.width.into(),
            height: area.height.into(),
            buf: frame.buffer_mut(),
        }
    }

    /// (칸, 줄)
    pub(super) fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// 쓴 뒤의 칸을 돌려준다.
    pub(super) fn put(&mut self, x: usize, y: usize, text: &str, style: Style) -> usize {
        if x >= self.width || y >= self.height {
            return x;
        }
        let area = self.buf.area;
        #[allow(clippy::cast_possible_truncation)]
        let (col, row) = (area.x + x as u16, area.y + y as u16);
        let (end, _) = self.buf.set_stringn(col, row, text, self.width - x, style);
        usize::from(end - area.x)
    }

    pub(super) fn line(&mut self, x: usize, y: usize, line: &[Span]) {
        let mut x = x;
        for s in line {
            x = self.put(x, y, &s.text, s.style);
        }
    }

    /// 가로줄 — `label` 을 왼쪽에 싣는다.
    fn rule(&mut self, y: usize, label: &str, style: Style) {
        let label = if label.is_empty() {
            String::new()
        } else {
            format!("─ {} ", fit(label, self.width.saturating_sub(4)))
        };
        let rest = "─".repeat(self.width.saturating_sub(width(&label)));
        self.put(0, y, &format!("{label}{rest}"), style);
    }
}

pub(crate) fn draw(app: &mut App, frame: &mut Frame<'_>, now: Instant) {
    let area = frame.area();
    let mut page = Page::new(frame);
    if page.width == 0 || page.height == 0 {
        return;
    }
    let bottom = page.height - 1;
    status(&app.status, &mut page, bottom);
    // 화면이 낮으면 물음과 입력이 먼저다.
    let bottom = if app.status.servers.is_empty() || bottom < 8 {
        bottom
    } else {
        let line = fit(&app.status.servers, page.width);
        page.put(0, bottom - 1, &line, dim());
        bottom - 1
    };
    if app.asking().is_some() {
        let top = ask(app, &mut page, bottom, now);
        talk(app, &mut page, top);
        return;
    }
    let (top, cursor) = input(app, &mut page, bottom, now);
    let top = match top
        .checked_sub(1)
        .filter(|t| !app.todo.is_empty() && *t > TALK_MIN)
    {
        Some(y) => {
            page.put(0, y, &fit(&app.todo, page.width), color(Color::Cyan));
            y
        }
        None => top,
    };
    let top = popup(app, &mut page, top);
    talk(app, &mut page, top);
    let (x, y) = cursor;
    if x < page.width && y < page.height {
        #[allow(clippy::cast_possible_truncation)]
        frame.set_cursor_position((area.x + x as u16, area.y + y as u16));
    }
}

fn talk(app: &mut App, page: &mut Page<'_>, height: usize) {
    app.talk.set_width(page.width);
    app.talk_height = height;
    for (y, (indent, line)) in app.talk.view(height).iter().enumerate() {
        page.line(*indent, y, line);
    }
}

fn thousands(n: usize) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        format!("{}k", n / 1000)
    }
}

/// 모델 · 폴더 · 모드 · 컨텍스트 · 세션. 좁으면 폴더부터 줄인다.
fn status(s: &Status, page: &mut Page<'_>, y: usize) {
    let used = format!(
        "컨텍스트 {}% ({}/{})",
        // 서버가 준 수다 — 얼마든지 클 수 있다.
        s.used.saturating_mul(100).checked_div(s.limit).unwrap_or(0),
        thousands(s.used),
        thousands(s.limit)
    );
    let session = s.session.as_deref().map_or_else(
        || "저장 안 함".to_owned(),
        |id| format!("세션 {}", id.chars().take(8).collect::<String>()),
    );
    let model = plain(&s.model);
    let mode = if s.plan { "plan" } else { "build" };
    let others = [&model, mode, &used, &session]
        .map(width)
        .iter()
        .sum::<usize>()
        + 4 * 3;
    let folder = fit_end(&plain(&s.folder), page.width.saturating_sub(others).max(8));
    let mut x = page.put(0, y, &format!("{model} · {folder} · "), dim());
    let tone = if s.plan { Color::Yellow } else { Color::Green };
    x = page.put(x, y, mode, color(tone));
    page.put(x, y, &format!(" · {used} · {session}"), dim());
}

/// 입력 창. (창의 맨 윗줄, 커서의 (칸, 줄))을 돌려준다.
fn input(app: &App, page: &mut Page<'_>, bottom: usize, now: Instant) -> (usize, (usize, usize)) {
    let mark = if app.status.plan { "계획> " } else { "> " };
    let left = width(mark);
    let (rows, (row, col)) = app.input.rows(page.width.saturating_sub(left));
    let most = bottom.saturating_sub(1 + TALK_MIN).clamp(1, INPUT_ROWS);
    let shown = rows.len().min(most).min(bottom);
    let from = (row + 1).saturating_sub(shown);
    let first = bottom - shown;
    for (i, r) in rows.iter().skip(from).take(shown).enumerate() {
        if from + i == 0 {
            page.put(0, first + i, mark, color(Color::Cyan));
        }
        page.put(left, first + i, r, Style::new());
    }
    // 입력에 줄 자리가 없는 높이에서는 `from` 이 `row` 를 넘는다.
    let cursor = (left + col, (first + row).saturating_sub(from));
    let Some(rule) = first.checked_sub(1) else {
        return (0, cursor);
    };
    let below = app.talk.below();
    let label = match (app.hint, app.running) {
        (Some(h), _) => h.to_owned(),
        (None, _) if below > 0 => format!("아래에 {below}줄 더 있음 (PageDown)"),
        (None, Some(since)) => format!(
            "도는 중 {}초 (Ctrl+C 로 멈춤)",
            now.saturating_duration_since(since).as_secs()
        ),
        (None, None) => String::new(),
    };
    let style = if app.hint.is_some() {
        color(Color::Yellow)
    } else {
        dim()
    };
    page.rule(rule, &label, style);
    (rule, cursor)
}

fn popup(app: &App, page: &mut Page<'_>, bottom: usize) -> usize {
    let Some(p) = &app.popup else {
        return bottom;
    };
    let shown = p.items.len().min(POPUP_ROWS).min(bottom);
    let from = (p.picked + 1).saturating_sub(shown);
    let names = p.items.iter().map(|i| width(&i.show)).max().unwrap_or(0);
    let top = bottom - shown;
    for (i, item) in p.items.iter().enumerate().skip(from).take(shown) {
        let (mark, style) = if i == p.picked {
            ("› ", Style::new().add_modifier(Modifier::BOLD))
        } else {
            ("  ", Style::new())
        };
        let y = top + i - from;
        page.put(0, y, &format!("{mark}{}", plain(&item.show)), style);
        page.put(names + 4, y, &item.help, dim());
    }
    top
}

/// 확인 창 — 내용은 자르지 않고 넘겨 보게 하며, 덜 보였으면 몇 줄이 남았는지 알린다. 창의 맨 윗줄을 돌려준다.
fn ask(app: &mut App, page: &mut Page<'_>, bottom: usize, now: Instant) -> usize {
    let mut height = 0;
    let mut top = bottom;
    if let Some(a) = app.asking_mut() {
        let rows: Vec<Spans> = styled(&a.ask.what)
            .iter()
            .flat_map(|l| wrap(l, page.width, true))
            .collect();
        // 위아래 가로줄과 선택지 한 줄. 화면이 아주 낮아도 선택지는 남긴다.
        height = rows.len().min(bottom.saturating_sub(3));
        a.down = a.down.min(rows.len() - height);
        top = bottom.saturating_sub(height + 3);
        let warn = color(Color::Yellow);
        let above = match a.down {
            0 => "확인".to_owned(),
            n => format!("확인 — 위에 {n}줄 더 있음"),
        };
        if bottom >= 3 {
            page.rule(top, &above, warn);
        }
        for (i, r) in rows.iter().skip(a.down).take(height).enumerate() {
            page.line(0, top + 1 + i, r);
        }
        let below = match rows.len() - height - a.down {
            0 => String::new(),
            n => format!("아래에 {n}줄 더 있음 (PageDown)"),
        };
        if bottom >= 2 {
            page.rule(bottom - 2, &below, warn);
        }
        let choices = if height == 0 {
            "n=거부 — 창을 키워야 내용이 보이고 허용할 수 있습니다".to_owned()
        } else if a.listens(now) {
            let all = a.ask.all.map_or(String::new(), |l| format!(" / a={l}"));
            format!("y={}{all} / n=거부", a.ask.yes)
        } else {
            "키를 놓고 잠시 기다리세요 — 지금 친 키는 답이 아닙니다".to_owned()
        };
        if bottom >= 1 {
            let bold = Style::new().add_modifier(Modifier::BOLD);
            page.put(0, bottom - 1, &choices, bold);
        }
    }
    app.ask_height = height;
    top
}
