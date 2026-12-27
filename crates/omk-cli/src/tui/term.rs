//! 터미널 모드 — 켠 것(raw 모드·대체 화면·붙여넣기 구분·키 구분)을 어떻게 끝나든 되돌린다: 정상 끝, 오류, 신호(`tui` 의 고리가 받아
//! 끝낸다), 패닉. 되돌릴 수 없는 것은 SIGKILL 과 abort 뿐이다.

use std::io::{ErrorKind, Stdout, Write, stdout};
use std::panic::{PanicHookInfo, set_hook, take_hook};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossterm::cursor::Show;
use crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, Event, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags, poll, read,
};
use crossterm::style::Colored;
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode, supports_keyboard_enhancement,
};
use crossterm::{execute, queue};
use omk_bridge_host::visible;
use ratatui_core::style::Color;
use ratatui_core::terminal::{Frame, Terminal};
use ratatui_crossterm::CrosstermBackend;
use tokio::sync::mpsc;

use crate::out;

/// 읽는 스레드가 끝내라는 말을 확인하는 간격.
const POLL: Duration = Duration::from_millis(100);
/// 끝낼 때 읽는 스레드를 기다리는 시간. 터미널이 사라지면 crossterm 은 읽기 오류를 넘기고 되풀이해 돌아오지 않는다.
const READER_GRACE: Duration = Duration::from_secs(1);
/// 켤 때 터미널의 답을 기다리는 시간. crossterm 은 2초만 묻지만 그 사이 터미널이 사라지면 역시 돌아오지 않는다.
const ANSWER_GRACE: Duration = Duration::from_secs(4);

/// 터미널 모드를 바꿔 두었다.
static CHANGED: AtomicBool = AtomicBool::new(false);
static KEYS_CHANGED: AtomicBool = AtomicBool::new(false);

type Hook = Arc<dyn Fn(&PanicHookInfo<'_>) + Send + Sync>;

/// `t` 가 `wait` 안에 끝나면 그 값. 끝나지 않으면 두고 간다 — 프로세스가 끝날 때 함께 끝난다.
fn join_within<T>(t: JoinHandle<T>, wait: Duration) -> Option<T> {
    let end = Instant::now() + wait;
    while !t.is_finished() {
        if Instant::now() >= end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    t.join().ok()
}

/// 터미널을 처음대로 — 여러 번 불러도 한 번만 한다. 하나가 실패해도 나머지를 한다.
fn restore() {
    if !CHANGED.swap(false, Ordering::SeqCst) {
        return;
    }
    let mut o = stdout();
    if KEYS_CHANGED.swap(false, Ordering::SeqCst) {
        let _ = queue!(o, PopKeyboardEnhancementFlags);
    }
    let _ = queue!(o, DisableBracketedPaste);
    let _ = queue!(o, LeaveAlternateScreen, Show);
    let _ = o.flush();
    let _ = disable_raw_mode();
}

/// 전체 화면 — 버리면 터미널이 돌아온다.
pub(crate) struct Full {
    screen: Terminal<CrosstermBackend<Stdout>>,
    before: Hook,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

/// 한 번 그린다. 색을 끄면(`NO_COLOR`) 여기서 뺀다 — crossterm 은 색이 바뀔 자리에 `ESC[;m` 을 보내, 같은 칸에 막 켠 반전까지 끈다. 확인 창에서
/// 진짜 탭과 글자 `\t` 를 가르는 것이 반전이다.
fn paint<W: Write>(
    screen: &mut Terminal<CrosstermBackend<W>>,
    colors: bool,
    view: impl FnOnce(&mut Frame<'_>),
) -> std::io::Result<()> {
    screen.draw(|f| {
        view(f);
        if !colors {
            for cell in &mut f.buffer_mut().content {
                (cell.fg, cell.bg) = (Color::Reset, Color::Reset);
            }
        }
    })?;
    Ok(())
}

pub(crate) type Keys = mpsc::UnboundedReceiver<(Event, Instant)>;

impl Full {
    pub(crate) fn draw(&mut self, view: impl FnOnce(&mut Frame<'_>)) -> std::io::Result<()> {
        paint(&mut self.screen, !Colored::ansi_color_disabled(), view)
    }

    pub(crate) fn open() -> std::io::Result<(Full, Keys)> {
        let screen = Terminal::new(CrosstermBackend::new(stdout()))?;
        let before: Hook = take_hook().into();
        let ui = std::thread::current().id();
        let old = Arc::clone(&before);
        set_hook(Box::new(move |p| {
            if std::thread::current().id() == ui {
                restore();
                out::direct();
                old(p);
            } else {
                // 다른 스레드의 패닉은 화면을 끝내지 않는다 — 표준 오류에 바로 찍으면 화면이 깨진다.
                out::err(&format!(
                    "\x1b[31m내부 오류: {}\x1b[0m",
                    visible::line(&p.to_string())
                ));
            }
        }));
        let stop = Arc::new(AtomicBool::new(false));
        // 여기부터는 실패해도 버려지며 되돌린다.
        let mut full = Full {
            screen,
            before,
            stop: Arc::clone(&stop),
            reader: None,
        };
        CHANGED.store(true, Ordering::SeqCst);
        enable_raw_mode()?;
        // 읽는 스레드를 띄우기 전에 묻는다 — 답을 그 스레드가 가져가면 안 된다.
        let asked = std::thread::spawn(|| supports_keyboard_enhancement().unwrap_or(false));
        let keys = join_within(asked, ANSWER_GRACE)
            .ok_or_else(|| std::io::Error::other("터미널이 답하지 않습니다"))?;
        // `Terminal::clear` 는 커서 자리를 터미널에 묻는다 — 답하지 않는 터미널에서는 2초를 기다리고 실패한다.
        let clear = Clear(ClearType::All);
        execute!(stdout(), EnterAlternateScreen, clear, EnableBracketedPaste)?;
        if keys {
            KEYS_CHANGED.store(true, Ordering::SeqCst);
            let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
            execute!(stdout(), PushKeyboardEnhancementFlags(flags))?;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        full.reader = Some(std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let e = match poll(POLL) {
                    Ok(false) => continue,
                    Ok(true) => read(),
                    Err(e) => Err(e),
                };
                let going = match e {
                    // 읽은 때를 적는다 — 화면이 늦게 처리해도 확인 창보다 먼저 친 키를 안다.
                    Ok(e) => tx.send((e, Instant::now())).is_ok(),
                    Err(e) => e.kind() == ErrorKind::Interrupted,
                };
                // 받는 쪽이 끝났거나 터미널이 사라졌다 — 통로가 닫히면 화면도 끝난다.
                if !going {
                    return;
                }
            }
        }));
        Ok((full, rx))
    }
}

impl Drop for Full {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(r) = self.reader.take() {
            join_within(r, READER_GRACE);
        }
        restore();
        // 패닉하는 중에는 훅을 바꿀 수 없다.
        if !std::thread::panicking() {
            let before = Arc::clone(&self.before);
            set_hook(Box::new(move |p| before(p)));
        }
    }
}

/// 의사 터미널 안에서 이 시험 파일을 다시 띄워 본다 — 패닉은 실행 파일 밖에서 일으킬 수 없다.
#[cfg(all(test, target_os = "macos"))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    use ratatui_core::layout::Rect;
    use ratatui_core::style::Style;
    use ratatui_core::terminal::{Terminal, TerminalOptions, Viewport};
    use ratatui_crossterm::CrosstermBackend;

    use super::{CHANGED, Full, paint};
    use crate::out;

    /// 색을 끄면 색에 관한 것은 하나도 보내지 않고 반전은 보낸다.
    #[test]
    fn without_colors_only_the_marks_are_sent() {
        for colors in [true, false] {
            let viewport = Viewport::Fixed(Rect::new(0, 0, 4, 2));
            let mut sent = Vec::new();
            let mut screen = Terminal::with_options(
                CrosstermBackend::new(&mut sent),
                TerminalOptions { viewport },
            )
            .unwrap();
            paint(&mut screen, colors, |f| {
                f.buffer_mut().set_string(0, 0, "가", Style::new().green());
                f.buffer_mut()
                    .set_string(0, 1, "\\t", Style::new().reversed());
            })
            .unwrap();
            drop(screen);
            let sent = String::from_utf8(sent).unwrap();
            let (drawn, _) = sent.rsplit_once("\\t").unwrap();
            assert!(drawn.contains("\x1b[7m"), "{sent:?}");
            let painted =
                drawn.contains("38;5") || drawn.contains("39;49") || drawn.contains("\x1b[;m");
            assert_eq!(painted, colors, "{sent:?}");
        }
    }

    /// 아래 시험이 의사 터미널 안에서 부른다.
    #[test]
    #[ignore = "터미널 안에서만 돈다"]
    fn inside_a_terminal() {
        let seen = Arc::new(Mutex::new(String::new()));
        let s = Arc::clone(&seen);
        out::divert(Box::new(move |l| s.lock().unwrap().push_str(l)));
        let _full = Full::open().unwrap();
        // 다른 스레드의 패닉은 화면을 끝내지 않고 화면에 실린다.
        assert!(std::thread::spawn(|| panic!("딴\x1b[2J")).join().is_err());
        assert!(CHANGED.load(Ordering::SeqCst));
        let told = seen.lock().unwrap().clone();
        assert!(
            told.contains("내부 오류") && told.contains("딴\\x1b[2J"),
            "{told}"
        );
        panic!("PANIC-HERE");
    }

    #[test]
    fn a_panic_gives_the_terminal_back() {
        let run = "stty rows 24 cols 80; b=$(stty -g); \"$0\" --ignored --exact --nocapture tui::term::tests::inside_a_terminal; [ \"$b\" = \"$(stty -g)\" ] && echo TTY-SAME";
        let mut c = Command::new("/usr/bin/script")
            .args(["-q", "/dev/null", "/bin/sh", "-c", run])
            .arg(std::env::current_exe().unwrap())
            .env("TERM", "xterm-256color")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // 터미널의 종류를 묻는 물음에 미리 답해 둔다.
        c.stdin.as_mut().unwrap().write_all(b"\x1b[?62c").unwrap();
        let mut out = String::new();
        c.stdout.take().unwrap().read_to_string(&mut out).unwrap();
        c.wait().unwrap();
        let (_, after) = out.split_once("\x1b[?1049h").expect(&out);
        // 패닉 글은 대체 화면을 나온 뒤에 찍힌다 — 그래야 남는다.
        let (_, after) = after.split_once("\x1b[?1049l").expect(&out);
        assert!(
            after.contains("PANIC-HERE") && after.contains("TTY-SAME"),
            "{out:?}"
        );
        assert!(out.contains("\x1b[?2004l") && out.contains("\x1b[?25h"));
    }
}
