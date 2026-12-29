//! 터미널 없이 상태와 그리기를 함께 본다 — 온 것과 키를 넣고 화면의 칸을 읽는다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use omk_agent::{Change, ChangeKind, DiffLine, TodoItem, TodoState};
use ratatui_core::backend::TestBackend;
use ratatui_core::buffer::CellWidth;
use ratatui_core::style::Color;
use ratatui_core::terminal::Terminal;
use tokio::sync::oneshot;

use super::app::{Act, App, QUIET};
use super::text::width;
use super::{Answer, Ask, Msg, draw, drawable};
use crate::change_confirm;
use crate::screen::todo_line;

struct Fake {
    app: App,
    term: Terminal<TestBackend>,
    now: Instant,
}

impl Fake {
    fn new(width: u16, height: u16) -> Fake {
        let mut app = App::new();
        app.status.model = "m".into();
        app.status.folder = "~/일".into();
        app.status.limit = 32_000;
        Fake {
            app,
            term: Terminal::new(TestBackend::new(width, height)).unwrap(),
            now: Instant::now(),
        }
    }

    fn wait(&mut self, ms: u64) {
        self.now += Duration::from_millis(ms);
    }

    /// 그린 뒤의 줄들 — 넓은 글자가 차지한 뒤 칸은 뺀다.
    fn screen(&mut self) -> Vec<String> {
        let (app, now) = (&mut self.app, self.now);
        self.term.draw(|f| draw::draw(app, f, now)).unwrap();
        self.app.drawn(now);
        let b = self.term.backend().buffer();
        let width = usize::from(b.area.width);
        b.content()
            .chunks(width.max(1))
            .map(|row| {
                let (mut out, mut x) = (String::new(), 0);
                while x < width {
                    out.push_str(row[x].symbol());
                    x += usize::from(row[x].symbol().cell_width()).max(1);
                }
                out.trim_end().to_owned()
            })
            .collect()
    }

    fn all(&mut self) -> String {
        self.screen().join("\n")
    }

    fn send(&mut self, e: Event) -> Act {
        self.app.event(e, self.now)
    }

    fn press(&mut self, code: KeyCode, m: KeyModifiers) -> Act {
        self.send(Event::Key(KeyEvent::new(code, m)))
    }

    fn key(&mut self, code: KeyCode) -> Act {
        self.press(code, KeyModifiers::NONE)
    }

    fn ctrl(&mut self, c: char) -> Act {
        self.press(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    /// 마지막 글자가 시킨 일을 돌려준다.
    fn typed(&mut self, s: &str) -> Act {
        s.chars()
            .map(|c| self.key(KeyCode::Char(c)))
            .last()
            .unwrap_or(Act::None)
    }

    fn asked(&mut self, what: &str) -> oneshot::Receiver<Answer> {
        let (tx, rx) = oneshot::channel();
        let ask = Ask {
            what: what.into(),
            yes: "실행",
            all: Some("모두"),
        };
        self.app.take(Msg::Ask(ask, tx));
        rx
    }

    fn cursor(&self) -> (u16, u16) {
        let p = self.term.backend().cursor_position();
        (p.x, p.y)
    }
}

#[test]
fn a_turn_is_shown_as_it_happens() {
    let mut f = Fake::new(60, 11);
    f.typed("고쳐 줘");
    assert_eq!(f.key(KeyCode::Enter), Act::Submit("고쳐 줘".into()));
    f.app.begin("고쳐 줘", f.now);
    f.app.take(Msg::Text("먼저 ".into()));
    assert_eq!(f.screen()[2], "먼저");
    f.app.take(Msg::Text("읽는다".into()));
    f.app.take(Msg::TurnEnd);
    f.app.take(Msg::ToolStart("· task explore".into(), 0));
    f.app.take(Msg::ToolStart("· read a".into(), 4));
    f.app.take(Msg::Used(8_000));
    f.wait(2_000);
    let rule = "─ 도는 중 2초 (Ctrl+C 로 멈춤) ";
    assert_eq!(
        f.screen(),
        [
            "",
            "> 고쳐 줘",
            "먼저 읽는다",
            "· task explore",
            "    · read a",
            "",
            "",
            "",
            &format!("{rule}{}", "─".repeat(60 - 31)),
            ">",
            "m · ~/일 · build · 컨텍스트 25% (8k/32k) · 저장 안 함",
        ]
    );
    f.app
        .take(Msg::ToolEnd("\x1b[31m✗\x1b[0m read a — 없음".into()));
    f.app
        .take(Msg::ToolEnd("\x1b[32m✓\x1b[0m task explore".into()));
    let now = f.screen();
    assert_eq!(now[3..5], ["✓ task explore", "    ✗ read a — 없음"]);
    let mark = |y| f.term.backend().buffer()[(if y == 3 { 0 } else { 4 }, y)].fg;
    assert_eq!((mark(3), mark(4)), (Color::Green, Color::Red));
}

/// 사용량은 서버가 준 수다 — 터무니없이 커도 화면이 죽지 않는다.
#[test]
fn an_absurd_usage_is_drawn() {
    let mut f = Fake::new(60, 8);
    f.app.take(Msg::Used(usize::MAX));
    assert!(f.screen().last().unwrap().contains("컨텍스트 "));
}

/// 도는 서버는 상태 줄 위에 한 줄로 보이고, 낮은 화면에서는 입력에 자리를 내준다.
#[test]
fn running_servers_take_a_line_above_the_status() {
    let line = "서버: web http://localhost:5173";
    let mut f = Fake::new(60, 12);
    f.app.status.servers = line.to_owned();
    assert_eq!(f.screen()[10], line);
    let mut f = Fake::new(60, 8);
    f.app.status.servers = line.to_owned();
    assert!(!f.screen().contains(&line.to_owned()));
}

/// 도는 동안 친 글은 남고, 보내지는 않는다.
#[test]
fn text_typed_during_a_turn_waits() {
    let mut f = Fake::new(60, 8);
    f.app.begin("가", f.now);
    f.typed("다음");
    assert_eq!(f.key(KeyCode::Enter), Act::None);
    let s = f.all();
    assert!(s.contains("> 다음") && s.contains("보내지 않습니다"), "{s}");
    assert_eq!(f.ctrl('c'), Act::Stop);
    f.app.finish();
    assert_eq!(f.key(KeyCode::Enter), Act::Submit("다음".into()));
}

#[test]
fn two_interrupts_in_a_row_leave() {
    let mut f = Fake::new(40, 8);
    assert_eq!(f.ctrl('c'), Act::None);
    assert!(f.all().contains("한 번 더 누르면"));
    f.typed("a");
    assert_eq!(f.ctrl('c'), Act::None, "다른 키가 끼면 처음부터다");
    assert_eq!(f.ctrl('c'), Act::Quit);
    assert_eq!(f.ctrl('d'), Act::None, "글이 있으면 끝내지 않는다");
    assert_eq!(Fake::new(40, 8).ctrl('d'), Act::Quit);
}

/// 창이 뜨기 전과 뜬 직후에 친 키는 답이 아니고, 계속 치는 동안에는 언제까지나 답이 아니다.
#[test]
fn keys_typed_ahead_do_not_answer() {
    let mut f = Fake::new(60, 10);
    f.app.begin("가", f.now);
    let mut answer = f.asked("⚠ 무엇\n  rm a");
    // 아직 그리지 않았다.
    f.wait(5_000);
    f.typed("ya");
    assert!(f.all().contains("지금 친 키는 답이 아닙니다"));
    for _ in 0..20 {
        f.wait(100);
        f.typed("y");
    }
    assert!(answer.try_recv().is_err(), "조용한 적이 없다");
    f.wait(499);
    f.typed("a");
    assert!(answer.try_recv().is_err());
    let armed = f.app.next_change(f.now + Duration::from_millis(1)).unwrap();
    assert_eq!(armed, f.now + QUIET, "다시 그릴 때를 안다");
    f.wait(500);
    assert!(f.all().contains("y=실행 / a=모두 / n=거부"));
    f.typed("y");
    assert_eq!(answer.try_recv(), Ok(Answer::Yes));
    let s = f.all();
    assert!(s.contains("⚠ 무엇 → 실행") && !s.contains("rm a"), "{s}");
    assert!(f.app.input.text().is_empty(), "답이 글로 남지 않는다");
}

/// 읽은 때가 창이 보이기 전이면 늦게 처리해도 답이 아니다.
#[test]
fn a_key_read_before_the_question_was_seen_is_not_an_answer() {
    let mut f = Fake::new(60, 10);
    let read = f.now;
    let mut answer = f.asked("⚠");
    f.wait(3_000);
    f.screen();
    f.wait(3_000);
    let y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
    f.app.event(Event::Key(y), read);
    assert!(answer.try_recv().is_err());
    f.app.event(Event::Key(y), f.now);
    assert_eq!(answer.try_recv(), Ok(Answer::Yes));
}

#[test]
fn a_paste_never_answers() {
    let mut f = Fake::new(60, 10);
    let mut answer = f.asked("⚠");
    f.screen();
    f.wait(5_000);
    for p in ["y", "y\n", "a"] {
        f.send(Event::Paste(p.into()));
    }
    assert!(answer.try_recv().is_err());
    assert!(f.app.input.text().is_empty(), "다음 질문도 아니다");
    // 붙여넣기 뒤에도 조용해야 한다.
    f.typed("y");
    assert!(answer.try_recv().is_err());
    f.wait(500);
    f.typed("n");
    assert_eq!(answer.try_recv(), Ok(Answer::No));
}

#[test]
fn only_a_plain_press_of_an_offered_key_answers() {
    let ready = || {
        let mut f = Fake::new(60, 10);
        let answer = f.asked("⚠");
        f.screen();
        f.wait(500);
        (f, answer)
    };
    let press = |c, m| KeyEvent::new(KeyCode::Char(c), m);
    let held = |kind| KeyEvent {
        kind,
        ..press('y', KeyModifiers::NONE)
    };
    for k in [
        press('y', KeyModifiers::CONTROL),
        press('y', KeyModifiers::ALT),
        press('ㅛ', KeyModifiers::NONE),
        held(KeyEventKind::Repeat),
        held(KeyEventKind::Release),
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
    ] {
        let (mut f, mut answer) = ready();
        f.send(Event::Key(k));
        assert!(answer.try_recv().is_err(), "{k:?}");
    }
    for (code, m, want) in [
        (KeyCode::Char('Y'), KeyModifiers::SHIFT, Answer::Yes),
        (KeyCode::Char('a'), KeyModifiers::NONE, Answer::All),
        (KeyCode::Char('n'), KeyModifiers::NONE, Answer::No),
        (KeyCode::Esc, KeyModifiers::NONE, Answer::No),
    ] {
        let (mut f, mut answer) = ready();
        f.press(code, m);
        assert_eq!(answer.try_recv(), Ok(want));
    }
    // 내놓지 않은 a 는 답이 아니다.
    let (mut f, mut answer) = ready();
    f.app.asking_mut().unwrap().ask.all = None;
    assert!(!f.all().contains("a="));
    f.typed("a");
    assert!(answer.try_recv().is_err());
}

/// 멈추거나 끝나면 허용이 아니다. 묻는 쪽이 사라지면 창도 닫힌다.
#[test]
fn an_unanswered_question_is_refused() {
    let mut f = Fake::new(60, 10);
    f.app.begin("가", f.now);
    let mut answer = f.asked("⚠ 무엇");
    f.screen();
    // 멈추기는 조용하기를 기다리지 않는다.
    assert_eq!(f.ctrl('c'), Act::Stop);
    f.app.finish();
    assert!(matches!(
        answer.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    drop(f.asked("⚠ 버려진"));
    f.app.drop_abandoned();
    assert!(!f.all().contains("버려진"));
}

/// 뒤에 온 질문은 앞의 것에 답한 키로 답해지지 않는다.
#[test]
fn the_next_question_starts_over() {
    let mut f = Fake::new(60, 10);
    let (mut one, mut two) = (f.asked("⚠ 하나"), f.asked("⚠ 둘"));
    f.screen();
    f.wait(500);
    f.typed("yy");
    f.screen();
    f.typed("y");
    assert_eq!(one.try_recv(), Ok(Answer::Yes));
    assert!(two.try_recv().is_err());
}

/// 할 일은 입력 위의 한 줄이고, 좁으면 `…` 로 끝난다. 없으면 자리도 없다.
#[test]
fn the_todo_line_sits_above_the_input_and_fits() {
    let items = [
        (TodoState::Done, "읽기"),
        (
            TodoState::Doing,
            "라우팅을 고치고\x1b[2J 시험을 더해 모두 돌려 보기",
        ),
        (TodoState::Pending, "정리"),
    ]
    .map(|(state, text)| TodoItem {
        state,
        text: text.to_owned(),
    });
    let mut f = Fake::new(40, 12);
    assert!(!f.all().contains("할 일"));
    f.app.take(Msg::Todo(todo_line(&items)));
    let row = f.screen()[8].clone();
    assert!(
        row.starts_with("할 일 1/3 — ▶ 라우팅을 고치고\\x1b"),
        "{row}"
    );
    assert!(row.ends_with('…') && width(&row) <= 40, "{row}");
    f.app.take(Msg::Todo(todo_line(&[])));
    assert!(!f.all().contains("할 일"));
}

/// 묻지 않고 바꾼 것만 접어 보이고, Ctrl+O 로 펼친다.
#[test]
fn an_unasked_change_is_folded_below_its_tool() {
    let change = Change {
        path: "a.txt".into(),
        real: None,
        what: ChangeKind::Edit(
            vec![
                DiffLine::Removed("옛 줄".into()),
                DiffLine::Added("새 줄".into()),
            ]
            .into(),
        ),
    };
    let send = |f: &mut Fake| {
        let (summary, lines) = change_confirm::folded(&change).unwrap();
        f.app.take(Msg::Changed(summary, lines));
        f.app.take(Msg::ToolEnd("✓ edit a.txt".into()));
    };
    let mut f = Fake::new(60, 14);
    f.app.take(Msg::ToolStart("· edit a.txt".into(), 0));
    send(&mut f);
    let s = f.all();
    assert!(s.contains("+1 -1 (Ctrl+O") && !s.contains("새 줄"), "{s}");
    f.ctrl('o');
    let s = f.all();
    assert!(s.contains("- 옛 줄") && s.contains("+ 새 줄"), "{s}");

    // 창에서 보고 허용한 것은 다시 보이지 않는다.
    let mut f = Fake::new(60, 14);
    f.app.take(Msg::ToolStart("· edit a.txt".into(), 0));
    let _answer = f.asked("⚠ 에이전트가 파일을 고치려 합니다");
    f.screen();
    f.wait(1_000);
    f.key(KeyCode::Char('y'));
    send(&mut f);
    assert!(!f.all().contains("Ctrl+O"), "{}", f.all());
}

#[test]
fn a_long_change_is_scrolled_and_says_what_is_left() {
    let lines: Vec<DiffLine> = (0..30)
        .map(|i| DiffLine::Added(format!("줄{i}\x1b[2K")))
        .chain([DiffLine::Removed("끝\u{202e}".into())])
        .collect();
    let change = Change {
        path: "a\r.txt".into(),
        real: None,
        what: ChangeKind::Edit(lines.into()),
    };
    let mut f = Fake::new(50, 12);
    let _answer = f.asked(&change_confirm::described(&change, Some("general")));
    let s = f.all();
    assert!(
        s.contains("⚠ [하위 에이전트가 요청: general] 에이전트가"),
        "{s}"
    );
    assert!(s.contains("a\\r.txt") && s.contains("+ 줄0\\x1b[2K"), "{s}");
    // 제목이 두 줄로 접혀 33줄이고, 창은 8줄이다.
    assert!(s.contains("아래에 25줄 더 있음"), "{s}");
    f.key(KeyCode::Down);
    assert!(f.all().contains("위에 1줄 더 있음"));
    f.key(KeyCode::PageDown);
    assert!(f.all().contains("위에 8줄 더 있음"));
    f.key(KeyCode::End);
    let s = f.all();
    assert!(s.contains("- 끝\\u{202e}") && !s.contains("아래에"), "{s}");
    let red = f.term.backend().buffer()[(2, 8)].fg;
    assert_eq!(red, Color::Red);
    f.key(KeyCode::Up);
    assert!(f.all().contains("아래에 1줄"));
    f.key(KeyCode::Home);
    assert!(!f.all().contains("위에"));
}

/// 무엇인지 보이지 않는 것은 허용할 수 없다.
#[test]
fn what_cannot_be_seen_cannot_be_allowed() {
    let mut f = Fake::new(60, 4);
    let mut answer = f.asked("⚠ 무엇");
    f.screen();
    f.wait(500);
    assert!(f.all().contains("창을 키워야"));
    f.typed("ya");
    assert!(answer.try_recv().is_err());
    f.typed("n");
    assert_eq!(answer.try_recv(), Ok(Answer::No));
}

/// 접힌 뒷부분이 새 줄로 보이지 않는다.
#[test]
fn a_folded_command_is_marked() {
    let mut f = Fake::new(20, 10);
    let _answer = f.asked("⚠\n  echo aaaaaaaaaaaaaaaaaaaa ls");
    let s = f.screen();
    assert_eq!(
        s[4..7],
        ["  echo ", "↳ aaaaaaaaaaaaaaaaaa", "↳ aa ls"].map(str::trim_end)
    );
}

/// 어디로 들어온 글이든 화면의 칸에 제어 문자가 없다.
#[test]
fn no_control_character_reaches_the_screen() {
    let bad = "\x1b]0;t\x07\x1b[2J\r\u{8}\u{9b}31m\u{202e}\u{200b}\t끝";
    let mut f = Fake::new(200, 40);
    f.app.status.model = bad.into();
    f.app.status.folder = bad.into();
    f.app.begin(bad, f.now);
    f.app.past_question(bad);
    for m in [
        Msg::Said(bad.into()),
        Msg::Note(bad.into(), 4),
        Msg::Text(bad.into()),
        Msg::ToolStart(bad.into(), 0),
        Msg::ToolStart(bad.into(), 4),
        Msg::ToolEnd(bad.into()),
    ] {
        f.app.take(m);
    }
    f.app.finish();
    f.send(Event::Paste(bad.into()));
    let clean = |f: &mut Fake| {
        let s = f.screen();
        let hidden = |c: char| {
            c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}')
        };
        assert!(!s.iter().any(|l| l.chars().any(hidden)), "{s:?}");
        s.join("\n").matches("\\x1b]0;t\\x07\\x1b[2J").count()
    };
    // 보낸 글, 지난 글, 알림 둘, 답, 도구 둘, 입력, 상태 줄 둘.
    assert_eq!(clean(&mut f), 10);
    let _answer = f.asked(bad);
    assert!(clean(&mut f) >= 9);
}

#[test]
fn wide_letters_keep_the_cursor_and_the_border_straight() {
    let mut f = Fake::new(12, 10);
    f.typed("가나다라마");
    f.screen();
    assert_eq!(f.cursor(), (2, 8), "열 칸이 꽉 차 다음 줄이다");
    f.key(KeyCode::Backspace);
    let s = f.screen();
    assert_eq!((s[8].as_str(), f.cursor()), ("> 가나다라", (10, 8)));
    f.key(KeyCode::Left);
    f.typed("a");
    let s = f.screen();
    assert_eq!((s[8].as_str(), f.cursor()), ("> 가나다a라", (9, 8)));
    f.app.status.plan = true;
    f.screen();
    assert_eq!(f.cursor().0, 1 + 6, "접힌 둘째 줄");
    // 풀어 쓴 한글.
    let mut f = Fake::new(20, 8);
    f.send(Event::Paste("\u{1112}\u{1161}\u{11ab}b".into()));
    f.screen();
    assert_eq!(f.cursor(), (5, 6));
}

#[test]
fn several_lines_are_typed_and_pasted() {
    let mut f = Fake::new(30, 20);
    f.typed("가");
    f.press(KeyCode::Enter, KeyModifiers::SHIFT);
    f.press(KeyCode::Enter, KeyModifiers::ALT);
    f.ctrl('j');
    assert_eq!(f.send(Event::Paste("나\r\n다\r라".into())), Act::None);
    let s = f.screen();
    assert_eq!(s[13..19], ["> 가", "", "", "  나", "  다", "  라"]);
    assert_eq!(
        f.key(KeyCode::Enter),
        Act::Submit("가\n\n\n나\n다\n라".into())
    );
    // 긴 글은 커서가 있는 쪽을 보인다.
    f.send(Event::Paste((0..30).map(|i| format!("{i}\n")).collect()));
    let s = f.screen();
    assert_eq!(s[17], "  29");
    assert_eq!(f.cursor(), (2, 18));
}

#[test]
fn sent_text_comes_back_from_the_history() {
    let mut f = Fake::new(30, 10);
    for q in ["하나", "둘"] {
        f.typed(q);
        f.key(KeyCode::Enter);
        f.app.begin(q, f.now);
        f.app.finish();
    }
    f.typed("셋");
    f.key(KeyCode::Up);
    f.key(KeyCode::Up);
    assert_eq!(f.app.input.text(), "하나");
    (0..2).for_each(|_| drop(f.key(KeyCode::Down)));
    assert_eq!(f.app.input.text(), "셋");
}

#[test]
fn commands_are_completed() {
    let mut f = Fake::new(60, 14);
    f.typed("/");
    assert!(f.all().contains("› /help"));
    f.typed("c");
    let s = f.all();
    assert!(s.contains("› /clear") && s.contains("/compact") && !s.contains("/help"));
    f.key(KeyCode::Down);
    assert_eq!(f.key(KeyCode::Enter), Act::None, "고르기만 한다");
    assert_eq!(f.app.input.text(), "/compact");
    assert_eq!(f.key(KeyCode::Enter), Act::Submit("/compact".into()));
    // Esc 로 닫으면 글을 고칠 때까지 닫혀 있다.
    f.typed("/m");
    f.key(KeyCode::Esc);
    assert!(f.app.popup.is_none());
    f.typed("o");
    f.key(KeyCode::Tab);
    assert_eq!(f.app.input.text(), "/model");
}

#[test]
fn file_names_are_completed_folder_by_folder() {
    let mut f = Fake::new(60, 14);
    f.typed("봐 ");
    assert_eq!(f.typed("@"), Act::List(String::new()));
    // 다른 폴더의 늦은 답은 버린다.
    f.app.listed("src", vec!["x".into()]);
    assert!(f.app.popup.is_none());
    f.app.listed("", vec!["src/".into(), "a.txt".into()]);
    assert!(f.all().contains("› src/"));
    assert_eq!(f.typed("s"), Act::None, "같은 폴더는 다시 읽지 않는다");
    assert_eq!(f.key(KeyCode::Tab), Act::List("src".into()));
    f.app.listed("src", vec!["main.rs".into()]);
    f.key(KeyCode::Enter);
    assert_eq!(f.app.input.text(), "봐 src/main.rs ");
    assert_eq!(f.typed("@"), Act::List(String::new()), "새로 읽는다");
}

#[test]
fn the_conversation_scrolls() {
    let mut f = Fake::new(40, 9);
    (0..20).for_each(|i| f.app.take(Msg::Said(format!("줄{i}"))));
    assert_eq!(
        f.screen()[..6],
        ["줄14", "줄15", "줄16", "줄17", "줄18", "줄19"]
    );
    f.key(KeyCode::PageUp);
    let s = f.screen();
    assert_eq!(s[0], "줄9");
    assert!(s[6].contains("아래에 5줄 더 있음"), "{s:?}");
    f.app.take(Msg::Text("새 답".into()));
    assert_eq!(f.screen()[0], "줄9");
    f.key(KeyCode::PageDown);
    f.key(KeyCode::PageDown);
    assert_eq!(f.screen()[5], "새 답");
}

/// 창 크기가 어떻게 바뀌어도 그린다.
#[test]
fn any_size_can_be_drawn() {
    let mut f = Fake::new(80, 24);
    f.app.begin("질문이 꽤 길어서 접힌다 abc", f.now);
    f.app
        .take(Msg::Text("답 가나다라마바사 🙂 abcdefghijk\n".repeat(20)));
    f.typed("입력도 길게 쓴다\n");
    f.typed("@");
    f.app.listed("", vec!["가.txt".into(), "나.txt".into()]);
    for asking in [false, true] {
        let answer = asking.then(|| f.asked(&format!("⚠ 긴 확인\n{}", "가나다 abc\n".repeat(30))));
        for (w, h) in [
            (80, 24),
            (1, 1),
            (2, 3),
            (0, 0),
            (200, 2),
            (3, 60),
            (5, 5),
            (40, 4),
        ] {
            f.term.backend_mut().resize(w, h);
            f.screen();
            f.key(KeyCode::PageUp);
            f.key(KeyCode::Down);
            f.screen();
        }
        f.term.backend_mut().resize(60, 5);
        if asking {
            f.wait(500);
            assert!(f.all().contains("n=거부"), "낮은 화면에도 선택지는 남는다");
        }
        drop(answer);
    }
}

#[test]
fn the_line_mode_is_kept_for_plain_terminals() {
    for (term, off, want) in [
        (Some("xterm-256color"), None, true),
        (Some("xterm"), Some("0"), true),
        (Some("xterm"), Some("1"), false),
        (Some("dumb"), None, false),
        (None, None, cfg!(windows)),
        (Some(""), None, cfg!(windows)),
    ] {
        assert_eq!(drawable(term, off), want, "{term:?} {off:?}");
    }
}
