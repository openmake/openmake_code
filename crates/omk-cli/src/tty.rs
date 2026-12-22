//! 터미널 입력 — 한 번에 대화 하나. 셸 실행 확인(브리지)과 서버 승인 대기(폴링)는 서로 다른 태스크가 묻는다. Node 판은 둘이 함께 떠
//! 한 줄이 두 질문에 동시에 답이 됐다 — 여기서는 앞 대화가 끝난 뒤에 다음을 보인다. 질문이 뜨기 전에 친 글도 답이 아니다.

use std::io::{BufRead, IsTerminal};
use std::sync::Arc;

use omk_bridge_conn::js_string;
use tokio::sync::oneshot::error::TryRecvError;
use tokio::sync::{Mutex, OwnedMutexGuard, oneshot};

use crate::out;

/// 대화형(TTY)인가 — 아니면 답할 사람이 없다.
pub(crate) fn interactive() -> bool {
    std::io::stdin().is_terminal()
}

type Line = oneshot::Receiver<Option<String>>;

/// 읽는 중인 한 줄 — 묻던 쪽이 사라져도 남겨 두어 다음 질문이 잇는다(읽기는 취소할 수 없다).
#[derive(Default)]
pub(crate) struct Tty(Arc<Mutex<Option<Line>>>);

impl Tty {
    /// 대화를 시작한다 — 돌려준 값을 쥔 동안 다른 대화는 기다린다.
    pub(crate) async fn dialog(&self) -> Dialog {
        Dialog(Arc::clone(&self.0).lock_owned().await)
    }
}

/// 묻고 알리는 쪽 — 시험은 가짜를 넣는다.
pub(crate) trait Terminal {
    fn interactive(&self) -> bool;
    /// 한 줄을 받는다(앞뒤 공백 제거). 입력이 끝났으면(EOF) `None`.
    async fn ask(&mut self, question: &str) -> Option<String>;
    fn say(&mut self, line: &str);
}

pub(crate) struct Dialog(OwnedMutexGuard<Option<Line>>);

impl Terminal for Dialog {
    fn interactive(&self) -> bool {
        interactive()
    }

    async fn ask(&mut self, question: &str) -> Option<String> {
        drop_stale(&mut self.0);
        // Windows 에서 읽는 중이면 두 읽기가 같은 입력을 다퉈 여기서 멈출 수 있다 — 그때는 버리지 않고 그 읽기를 잇는다.
        if cfg!(unix) || self.0.is_none() {
            drop_typed_ahead();
        }
        out::raw(question);
        let line = self.0.get_or_insert_with(read_line).await;
        *self.0 = None;
        line.ok().flatten()
    }

    fn say(&mut self, line: &str) {
        out::say(line);
    }
}

/// 앞 질문이 사라진 뒤에 온 줄은 다음 질문의 답이 아니다 — 버린다. 아직 읽는 중이면 그 읽기를 잇는다.
fn drop_stale(slot: &mut Option<Line>) {
    if let Some(l) = slot
        && !matches!(l.try_recv(), Err(TryRecvError::Empty))
    {
        *slot = None;
    }
}

/// 그때까지 친 글을 버린다 — Enter 를 치지 않은 글자까지. 보지 못한 것을 허용하지 않게. 터미널 모드를 바꾸지 않으므로 되돌릴 것이 없고
/// Ctrl+C 는 그대로 신호로 간다. 터미널이 아니거나(파이프, Windows 의 mintty) 실패하면 버리지 않고 묻는다.
#[cfg(unix)]
fn drop_typed_ahead() {
    use rustix::termios::{QueueSelector, tcflush};
    let _ = rustix::io::retry_on_intr(|| tcflush(std::io::stdin(), QueueSelector::IFlush));
}

#[cfg(windows)]
fn drop_typed_ahead() {
    use crossterm_winapi::{Console, Handle};
    let _ = Handle::input_handle().and_then(|h| Console::from(h).read_console_input());
}

/// 자기 스레드에서 읽는다 — 런타임의 blocking 스레드를 쓰면 종료가 입력을 기다린다.
fn read_line() -> Line {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let line = match std::io::stdin().lock().read_until(b'\n', &mut buf) {
            Ok(n) if n > 0 => Some(js_string::trim(&String::from_utf8_lossy(&buf)).to_owned()),
            _ => None,
        };
        let _ = tx.send(line);
    });
    rx
}

#[cfg(test)]
mod tests {
    use tokio::sync::oneshot;

    use super::drop_stale;

    #[test]
    fn a_line_that_came_between_questions_is_not_an_answer() {
        let (tx, rx) = oneshot::channel();
        let mut slot = Some(rx);
        drop_stale(&mut slot);
        assert!(slot.is_some(), "읽는 중인 것은 잇는다");
        let _ = tx.send(Some("y".to_owned()));
        drop_stale(&mut slot);
        assert!(slot.is_none());
    }
}
