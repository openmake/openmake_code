//! 설정 마법사의 전체 화면 — 단계와 규칙은 `crate::setup` 의 것이고, 여기서는 그리고 키를 옮기기만 한다.
//!
//! 키 칸의 글자는 `•` 로만 그린다. 넣은 값은 입력 기록에도 `out` 에도 가지 않는다.

use std::future::Future;
use std::pin::Pin;
use std::time::Instant;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui_core::style::{Color, Modifier, Style};
use ratatui_core::terminal::Frame;
use unicode_segmentation::UnicodeSegmentation;

use super::app::QUIET;
use super::draw::Page;
use super::input::{Cut, Input, Move};
use super::term::Full;
use super::text::{Spans, color, dim, fit, styled, width, wrap};
use crate::context::{Context, Stop};
use crate::out;
use crate::probe::{self, Found};
use crate::providers::{Provider, looks_like_key};
use crate::run::{SIGINT_EXIT, Signals};
use crate::setup::{self, Saved, Setup, Step};

const MARK: &str = "> ";

struct Form {
    setup: Setup,
    input: Input,
    picked: usize,
    /// 화면이 낮아 설명이 다 보이지 않는다 — 그릴 때마다 정한다.
    hidden: bool,
    /// 돌이키기 어려운 물음(`Setup::asking`)이 보인 때 — 이 뒤로 [`QUIET`] 만큼 조용해야 Enter 를 답으로 받는다. 키를 붙여 넣을 때 딸려
    /// 온 줄바꿈이나 두 번 누른 Enter 가 답이 되지 않게.
    asked: Option<Instant>,
}

/// 화면 뒤에서 도는 일의 끝.
enum Got {
    Found(Vec<Found>),
    Tested(Result<Vec<String>, String>),
}

type Job = Pin<Box<dyn Future<Output = Got>>>;

impl Form {
    fn new(setup: Setup) -> Form {
        let mut f = Form {
            setup,
            input: Input::default(),
            picked: 0,
            hidden: false,
            asked: None,
        };
        f.entered();
        f
    }

    /// 새 단계에 들어왔다.
    fn entered(&mut self) {
        self.input = Input::default();
        self.picked = self.setup.shown().picked;
    }

    fn change(&mut self, by: impl FnOnce(&mut Setup)) {
        let before = self.setup.step().clone();
        let asking = self.setup.asking().map(str::to_owned);
        by(&mut self.setup);
        if *self.setup.step() != before {
            self.entered();
        }
        if self.setup.asking() != asking.as_deref() || *self.setup.step() != before {
            self.asked = None;
        }
    }

    /// 물음이 보이기 전이나 보이자마자 온 Enter 인가. 버릴 때마다 다시 기다린다.
    fn hasty(&mut self, at: Instant) -> bool {
        if self.setup.asking().is_none() {
            return false;
        }
        let hasty = self.asked.is_none_or(|q| at < q + QUIET);
        if hasty {
            self.asked = self.asked.map(|q| q.max(at));
        }
        hasty
    }

    fn got(&mut self, got: Got) {
        self.change(|s| match got {
            Got::Found(f) => s.scanned(f),
            Got::Tested(r) => s.tested(r),
        });
    }

    /// 그만두면 `false`.
    fn event(&mut self, e: Event, at: Instant) -> bool {
        match e {
            Event::Key(k) if k.kind != KeyEventKind::Release => return self.key(k, at),
            Event::Paste(s) if self.setup.shown().input.is_some() => {
                // 한 줄짜리 칸이다 — 복사할 때 딸려 온 줄바꿈은 뗀다.
                self.input.insert(&s.replace(['\r', '\n'], ""));
            }
            _ => {}
        }
        true
    }

    fn key(&mut self, k: KeyEvent, at: Instant) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if ctrl && matches!(k.code, KeyCode::Char('c' | 'C')) {
            return false;
        }
        if k.code == KeyCode::Esc {
            self.change(Setup::back);
            return *self.setup.step() != Step::Quit;
        }
        if k.code == KeyCode::Enter && self.hasty(at) {
            return true;
        }
        let shown = self.setup.shown();
        if shown.input.is_none() {
            self.key_to_choices(k, shown.choices.len());
            return true;
        }
        match k.code {
            KeyCode::Enter if k.kind == KeyEventKind::Press => {
                let text = self.input.text().to_owned();
                self.change(|s| s.typed(&text));
                // 이름 자리에 붙여 넣은 키를 화면에 남기지 않는다.
                if *self.setup.step() == Step::KeyEnv && looks_like_key(&text) {
                    self.input = Input::default();
                }
            }
            KeyCode::Char('a') if ctrl => self.input.go(Move::LineStart),
            KeyCode::Char('e') if ctrl => self.input.go(Move::LineEnd),
            KeyCode::Char('u') if ctrl => self.input.cut(Cut::ToLineStart),
            KeyCode::Char('k') if ctrl => self.input.cut(Cut::ToLineEnd),
            KeyCode::Char('w') if ctrl => self.input.cut(Cut::WordBack),
            // Windows 의 AltGr 은 Ctrl+Alt 로 온다 — 글자다.
            KeyCode::Char(c) if ctrl == alt => {
                self.input.insert(c.encode_utf8(&mut [0; 4]));
            }
            KeyCode::Backspace => self.input.cut(Cut::Back),
            KeyCode::Delete => self.input.cut(Cut::Forward),
            KeyCode::Left => self.input.go(Move::Left),
            KeyCode::Right => self.input.go(Move::Right),
            KeyCode::Home => self.input.go(Move::LineStart),
            KeyCode::End => self.input.go(Move::LineEnd),
            _ => {}
        }
        true
    }

    fn key_to_choices(&mut self, k: KeyEvent, count: usize) {
        let Some(last) = count.checked_sub(1) else {
            return;
        };
        match k.code {
            KeyCode::Up => self.picked = self.picked.checked_sub(1).unwrap_or(last),
            KeyCode::Down => {
                self.picked = if self.picked >= last {
                    0
                } else {
                    self.picked + 1
                }
            }
            KeyCode::Home => self.picked = 0,
            KeyCode::End => self.picked = last,
            // 키가 어디로 가는지 보이지 않으면 보내지 않는다. 누르고 있던 Enter 의 되풀이도 답이 아니다.
            KeyCode::Enter
                if k.kind == KeyEventKind::Press
                    && !(self.hidden && *self.setup.step() == Step::Confirm) =>
            {
                let picked = self.picked;
                self.change(|s| s.choose(picked));
            }
            _ => {}
        }
    }
}

fn draw(form: &mut Form, frame: &mut Frame<'_>, now: Instant) {
    let area = frame.area();
    let mut page = Page::new(frame);
    let (wide, high) = page.size();
    if wide == 0 || high == 0 {
        return;
    }
    let shown = form.setup.shown();
    let folded =
        |s: &str| -> Vec<Spans> { styled(s).iter().flat_map(|l| wrap(l, wide, true)).collect() };
    let mut head: Vec<Spans> = shown.lines.iter().flat_map(|l| folded(l)).collect();
    if let Some(e) = &shown.error {
        head.extend(folded(&format!("\x1b[33m{e}\x1b[0m")));
    }
    // 맨 아래는 키 안내, 그 위에 고를 것이나 입력 칸이 적어도 한 줄.
    let rows = high - 1;
    let room = rows.saturating_sub(1);
    let titled = usize::from(room > head.len());
    form.hidden = head.len() > room;
    if form.hidden || form.setup.asking().is_none() {
        form.asked = None;
    } else {
        form.asked.get_or_insert(now);
    }
    if titled == 1 {
        let bold = Style::new().add_modifier(Modifier::BOLD);
        page.put(0, 0, &fit(&shown.title, wide), bold);
    }
    let kept = head.len().min(room);
    for (y, l) in head[head.len() - kept..].iter().enumerate() {
        page.line(0, titled + y, l);
    }
    // 자리가 남으면 한 줄 띄운다.
    let gap = usize::from(titled + kept + 2 <= rows);
    let top = titled + kept + gap;
    let space = rows.saturating_sub(top);
    let mut cursor = None;
    if let Some(kind) = shown.input {
        let left = width(MARK);
        let (lines, (row, col)) = match kind {
            setup::Input::Plain => form.input.rows(wide.saturating_sub(left)),
            setup::Input::Secret => masked(&form.input, wide.saturating_sub(left)),
        };
        let from = (row + 1).saturating_sub(space);
        page.put(0, top, MARK, color(Color::Cyan));
        for (y, l) in lines.iter().skip(from).take(space).enumerate() {
            page.put(left, top + y, l, Style::new());
        }
        // 입력 칸이 놓일 줄이 없으면 커서도 없다.
        cursor = (space > 0).then(|| (left + col, top + row - from));
    } else {
        let from = (form.picked + 1).saturating_sub(space);
        for (i, c) in shown.choices.iter().enumerate().skip(from).take(space) {
            let (mark, style) = if i == form.picked {
                ("› ", Style::new().add_modifier(Modifier::BOLD))
            } else {
                ("  ", Style::new())
            };
            page.put(0, top + i - from, &fit(&format!("{mark}{c}"), wide), style);
        }
    }
    let help = if form.hidden && *form.setup.step() == Step::Confirm {
        "창을 키워야 어디로 보내는지 보이고 고를 수 있습니다 · Esc 뒤로"
    } else if shown.input.is_some() {
        "Enter 다음 · Esc 뒤로 · Ctrl+C 그만"
    } else if shown.choices.is_empty() {
        "Esc 뒤로 · Ctrl+C 그만"
    } else {
        "↑↓ 고르기 · Enter 다음 · Esc 뒤로 · Ctrl+C 그만"
    };
    page.put(0, high - 1, &fit(help, wide), dim());
    if let Some((x, y)) = cursor
        && x < wide
        && y < high
    {
        #[allow(clippy::cast_possible_truncation)]
        frame.set_cursor_position((area.x + x as u16, area.y + y as u16));
    }
}

/// 글자 대신 `•` — 글자 수만 보인다.
fn masked(input: &Input, wide: usize) -> (Vec<String>, (usize, usize)) {
    let mut dots = Input::default();
    dots.insert(&"•".repeat(input.text().graphemes(true).count()));
    let after = input.text().graphemes(true).count() - input.before().graphemes(true).count();
    for _ in 0..after {
        dots.go(Move::Left);
    }
    dots.rows(wide)
}

/// 이 단계가 시키는 일 — 없으면 `None`.
fn job(setup: &Setup, plain_remote: bool) -> Option<Job> {
    match setup.step() {
        Step::Scanning => Some(Box::pin(async { Got::Found(probe::scan().await) })),
        Step::Testing => {
            let to = setup.to_test(&|name| std::env::var(name).ok());
            Some(Box::pin(async move {
                Got::Tested(match to {
                    Ok((url, key)) => probe::test(&url, key.as_deref(), plain_remote).await,
                    Err(why) => Err(why),
                })
            }))
        }
        _ => None,
    }
}

async fn finished(job: &mut Option<Job>) -> Got {
    match job {
        Some(j) => j.as_mut().await,
        None => std::future::pending().await,
    }
}

/// 끝까지 — 저장한 것, 또는 저장하지 않았으면 `None` 과 알릴 글. 터미널은 어떻게 나가든 돌아온다.
async fn fill(setup: Setup, ctx: &Context) -> Result<(Option<Saved>, Vec<String>), Stop> {
    let mut form = Form::new(setup);
    let (mut full, mut keys) = Full::open()
        .map_err(|e| format!("전체 화면을 열지 못했습니다(NO_TUI=1 로 줄 단위): {e}"))?;
    let mut signals = Signals::new();
    let mut doing: Option<Job> = None;
    loop {
        full.draw(|f| draw(&mut form, f, Instant::now()))
            .map_err(|e| format!("화면을 그리지 못했습니다: {e}"))?;
        let before = form.setup.step().clone();
        tokio::select! {
            got = finished(&mut doing) => {
                doing = None;
                form.got(got);
            }
            e = keys.recv() => match e {
                Some((e, at)) => if !form.event(e, at) {
                    return Ok((None, Vec::new()));
                },
                None => return Err(Stop::Error("터미널 입력이 끊겼습니다".to_owned())),
            },
            code = signals.next() => {
                if code != SIGINT_EXIT {
                    return Err(Stop::Exit(code));
                }
                return Ok((None, Vec::new()));
            }
        }
        // 단계가 바뀌면 하던 일은 버린다 — 뒤로 간 뒤에 온 답이 새 단계에 들어가지 않는다.
        if *form.setup.step() != before {
            doing = job(&form.setup, ctx.insecure_http);
        }
        match form.setup.step() {
            Step::Done(_) => match setup::save(&ctx.dir, &mut form.setup)? {
                Some(saved) => return Ok((Some(saved), Vec::new())),
                None => form.entered(),
            },
            Step::Login | Step::Quit => return Ok((None, form.setup.shown().lines)),
            _ => {}
        }
    }
}

/// 전체 화면 마법사 — 저장까지 한다. 그만두면 `Ok(None)`.
pub(crate) async fn run(ctx: &Context, continuing: bool) -> Result<Option<Provider>, Stop> {
    let setup = setup::begin(ctx).await?;
    let (saved, lines) = fill(setup, ctx).await?;
    for l in lines {
        out::err(&l);
    }
    Ok(saved.map(|s| {
        setup::finish(&s, continuing);
        s.provider
    }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use ratatui_core::backend::TestBackend;
    use ratatui_core::terminal::Terminal;

    use super::*;

    struct Fake {
        form: Form,
        term: Terminal<TestBackend>,
        now: Instant,
    }

    impl Fake {
        fn new(width: u16, height: u16) -> Fake {
            Fake {
                form: Form::new(Setup::new(true, vec!["old".to_owned()])),
                term: Terminal::new(TestBackend::new(width, height)).unwrap(),
                now: Instant::now(),
            }
        }

        fn screen(&mut self) -> String {
            // 시험용 화면은 넓은 글자가 덮은 칸의 옛 글자를 지우지 않는다 — 지우고 그린다.
            self.term.clear().unwrap();
            let (form, now) = (&mut self.form, self.now);
            self.term.draw(|f| draw(form, f, now)).unwrap();
            let b = self.term.backend().buffer();
            b.content()
                .chunks(usize::from(b.area.width).max(1))
                .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
                // 넓은 글자의 뒤 칸은 빈칸이다 — 견줄 때는 빈칸을 뺀다.
                .map(|l| l.replace(' ', "") + "\n")
                .collect()
        }

        /// 그리고 읽을 만큼 지난 뒤에 누른다 — 그만두면 `false`.
        fn press(&mut self, code: KeyCode) -> bool {
            self.screen();
            self.now += QUIET;
            self.at_once(code)
        }

        /// 기다리지 않고 누른다.
        fn at_once(&mut self, code: KeyCode) -> bool {
            let k = KeyEvent::new(code, KeyModifiers::NONE);
            self.form.event(Event::Key(k), self.now)
        }

        fn write(&mut self, text: &str) {
            for c in text.chars() {
                assert!(self.press(KeyCode::Char(c)));
            }
            assert!(self.press(KeyCode::Enter));
        }

        fn step(&self) -> &Step {
            self.form.setup.step()
        }

        /// 주소를 넣고 키 고르기까지.
        fn addressed(width: u16, height: u16) -> Fake {
            let mut f = Fake::new(width, height);
            f.press(KeyCode::Down);
            f.press(KeyCode::Enter);
            assert_eq!(*f.step(), Step::Address);
            f.write("https://api.example.com/v1");
            assert_eq!(*f.step(), Step::KeyHow);
            f
        }
    }

    #[test]
    fn keys_walk_the_steps_to_the_end() {
        let mut f = Fake::addressed(80, 20);
        assert!(f.screen().contains("환경변수를권합니다"));
        f.press(KeyCode::End);
        f.press(KeyCode::Enter);
        assert_eq!(*f.step(), Step::Testing);
        f.form
            .got(Got::Tested(Ok(vec!["m1".to_owned(), "m2".to_owned()])));
        f.press(KeyCode::Down);
        assert!(f.screen().contains("›m2"));
        f.press(KeyCode::Enter);
        // 있는 이름은 한 번 더 물어야 바꾼다.
        f.write("old");
        assert_eq!(*f.step(), Step::Name);
        assert!(f.screen().contains("old을바꿉니다"), "{}", f.screen());
        f.press(KeyCode::Enter);
        let Step::Done(p) = f.step() else {
            panic!("{:?}", f.step());
        };
        assert_eq!((p.name.as_str(), p.model.as_deref()), ("old", Some("m2")));
    }

    #[test]
    fn escape_goes_back_and_then_quits() {
        let mut f = Fake::addressed(80, 20);
        assert!(f.press(KeyCode::Esc));
        assert_eq!(*f.step(), Step::Address);
        assert!(f.press(KeyCode::Esc));
        assert_eq!(*f.step(), Step::Kind);
        assert!(!f.press(KeyCode::Esc));
        let mut f = Fake::new(80, 20);
        let c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let now = f.now;
        assert!(!f.form.event(Event::Key(c), now));
    }

    #[test]
    fn the_key_value_is_never_drawn() {
        let secret = "sk-made-up-0123456789";
        let mut f = Fake::addressed(40, 12);
        f.press(KeyCode::Down);
        f.press(KeyCode::Enter);
        assert_eq!(*f.step(), Step::KeyValue);
        let now = f.now;
        f.form.event(Event::Paste(format!("{secret}\r\n")), now);
        let shown = f.screen();
        assert!(shown.contains(&"•".repeat(secret.len())), "{shown}");
        assert!(!shown.contains("sk-") && !shown.contains("0123"), "{shown}");
        f.press(KeyCode::Enter);
        assert_eq!(*f.step(), Step::Confirm);
        let shown = f.screen();
        assert!(shown.contains("https://api.example.com"), "{shown}");
        assert!(!shown.contains("sk-") && !shown.contains("0123"), "{shown}");
        // 되돌아가도 칸은 비어 있다.
        f.press(KeyCode::Esc);
        assert_eq!(*f.step(), Step::KeyValue);
        assert!(!f.screen().contains('•'));
    }

    #[test]
    fn a_key_is_not_sent_while_its_destination_is_hidden() {
        let mut f = Fake::addressed(80, 20);
        f.press(KeyCode::Enter);
        f.write("MADE_UP_NO_SUCH_KEY");
        assert_eq!(*f.step(), Step::Confirm);
        assert!(f.screen().contains("지금은이변수가없습니다"));
        f.term = Terminal::new(TestBackend::new(20, 3)).unwrap();
        f.press(KeyCode::Enter);
        assert_eq!(*f.step(), Step::Confirm);
        // 누르고 있던 Enter 의 되풀이는 답이 아니다.
        f.term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        f.screen();
        let mut held = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        held.kind = KeyEventKind::Repeat;
        f.now += QUIET;
        let now = f.now;
        f.form.event(Event::Key(held), now);
        assert_eq!(*f.step(), Step::Confirm);
        f.press(KeyCode::Enter);
        assert_eq!(*f.step(), Step::Testing);
    }

    /// 붙여 넣은 키에 딸려 온 줄바꿈과 두 번 누른 Enter 는 답이 아니다.
    #[test]
    fn an_enter_that_came_before_the_question_was_read_is_not_an_answer() {
        let mut f = Fake::addressed(80, 20);
        f.press(KeyCode::Down);
        f.press(KeyCode::Enter);
        for c in "sk-made-up-0123456789".chars() {
            f.press(KeyCode::Char(c));
        }
        // 한꺼번에 온 Enter 둘 — 둘째는 확인이 그려지기 전의 것이다.
        f.at_once(KeyCode::Enter);
        assert_eq!(*f.step(), Step::Confirm);
        f.at_once(KeyCode::Enter);
        assert_eq!(*f.step(), Step::Confirm);
        // 그려진 바로 뒤에 온 것도 버리고, 버릴 때마다 다시 기다린다.
        f.screen();
        for _ in 0..3 {
            f.now += QUIET / 2;
            f.at_once(KeyCode::Enter);
            f.screen();
            assert_eq!(*f.step(), Step::Confirm);
        }
        // 물음이 가려졌다가 다시 보이면 처음부터 기다린다.
        f.now += QUIET;
        f.term = Terminal::new(TestBackend::new(20, 3)).unwrap();
        f.screen();
        f.term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        f.screen();
        f.at_once(KeyCode::Enter);
        assert_eq!(*f.step(), Step::Confirm);
        f.press(KeyCode::Enter);
        assert_eq!(*f.step(), Step::Testing);

        // 있는 제공자를 바꾸는 물음도 같다.
        f.form.got(Got::Tested(Ok(vec!["m1".to_owned()])));
        f.press(KeyCode::Enter);
        f.write("old");
        for _ in 0..2 {
            f.at_once(KeyCode::Enter);
            assert_eq!(*f.step(), Step::Name);
            f.screen();
        }
        assert!(f.screen().contains("사라집니다"), "{}", f.screen());
        f.press(KeyCode::Enter);
        assert!(matches!(f.step(), Step::Done(_)), "{:?}", f.step());
    }

    #[test]
    fn a_tiny_screen_does_not_panic() {
        for (w, h) in [(1, 1), (2, 2), (5, 3), (40, 2)] {
            let mut f = Fake::new(w, h);
            f.screen();
            f.press(KeyCode::Down);
            f.press(KeyCode::Enter);
            f.write("https://api.example.com/v1");
            f.screen();
        }
    }
}
