//! 다른 화면의 연결이 물음의 줄을 한 걸음 안에서 보고 답하는 길.
//!
//! 보기와 답하기를 따로 부르면 그사이에 책상이 답하거나 물음이 바뀔 수 있다. 여기서는 조율 스레드가 넘겨받은 일을 통째로 한 번에 한다.

use std::time::Duration;

use tokio::sync::oneshot;

use super::{Handle, Msg};
use crate::dialog::{Asks, Seat};

/// 한 걸음 동안의 줄. 보이는 것과 가리는 것은 [`Handle::asks`] 와 같다.
pub struct AwayLine<'a> {
    /// 열린 세션의 이름.
    pub(super) session: Option<String>,
    pub(super) asks: Asks,
    pub(super) answer: &'a mut dyn FnMut(u64, bool, Duration) -> bool,
}

impl AwayLine<'_> {
    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    pub fn asks(&self) -> &Asks {
        &self.asks
    }

    /// 답한다. 받았으면 참이고, 그 물음은 줄에서 빠진다. `waited` 는 그 화면이 지금 보이는 것을 그린 때부터 답을 받은 때까지다.
    /// 규칙은 [`Handle::ask_answer`] 와 같다 — 명령은 네트워크 없이 이번 한 번이고, 책상에서만 답하는 것은 받지 않는다.
    pub fn answer(&mut self, id: u64, yes: bool, waited: Duration) -> bool {
        let taken = (self.answer)(id, yes, waited);
        if taken {
            self.asks.pieces.retain(|p| p.id != id);
        }
        taken
    }
}

/// 조율 스레드가 할 일.
pub(super) type Step = Box<dyn FnOnce(&mut AwayLine<'_>) + Send>;

impl Handle {
    /// 조율 스레드에서 `f` 를 한 걸음으로 한다. 준 적 없거나 떠난 자리거나, 차례가 오기 전에 기다리기를 그만두면 하지 않는다. 오래 걸리는
    /// 일은 넣지 않는다 — 그동안 앱이 멈춘다.
    /// 자리 값은 연결 계층이 쥔다 — 상대가 보낸 값으로 받지 않는다.
    pub async fn on_line<T: Send + 'static>(
        &self,
        seat: Seat,
        f: impl FnOnce(&mut AwayLine<'_>) -> T + Send + 'static,
    ) -> Option<T> {
        self.ask(|tx: oneshot::Sender<T>| {
            Msg::Line(
                seat,
                Box::new(move |line| {
                    if !tx.is_closed() {
                        let _ = tx.send(f(line));
                    }
                }),
            )
        })
        .await
    }
}
