//! 지금 차례(질문 하나에 답하는 동안)의 일을 누가 시켰는가 — 명령의 관문과 파일 변경의 관문이 같은 칸 하나를 본다.

use std::sync::{Arc, Mutex, PoisonError};

/// 차례를 시킨 쪽.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TurnSeat {
    /// 이 PC 앞의 사용자.
    #[default]
    Desk,
    /// 다른 화면. "모두 허용"은 책상에서 자기가 시킨 일에 준 것이라 여기서는 듣지 않는다.
    Away,
}

/// 차례의 칸. 복제해도 같은 칸이다.
#[derive(Debug, Clone, Default)]
pub struct Turn(Arc<Mutex<TurnSeat>>);

impl Turn {
    /// 차례를 시작한다. 돌려준 것을 버리면 책상으로 돌아온다 — 오류·멈춤·패닉으로 끝나도 같다.
    #[must_use = "버리는 순간 책상의 차례로 돌아온다"]
    pub fn begin(&self, seat: TurnSeat) -> TurnGuard {
        self.set(seat);
        TurnGuard(self.clone())
    }

    /// "모두 허용"을 듣는 차례인가.
    pub fn hears_all(&self) -> bool {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) == TurnSeat::Desk
    }

    fn set(&self, seat: TurnSeat) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = seat;
    }
}

/// 도는 차례 — 버리면 끝난다.
#[derive(Debug)]
pub struct TurnGuard(Turn);

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.0.set(TurnSeat::Desk);
    }
}

#[cfg(test)]
mod tests {
    use super::{Turn, TurnSeat};

    #[test]
    fn a_turn_ends_at_the_desk_even_after_a_panic() {
        let turn = Turn::default();
        assert!(turn.hears_all());
        let here = turn.begin(TurnSeat::Away);
        assert!(!turn.clone().hears_all(), "복제한 것도 같은 칸이다");
        drop(here);
        assert!(turn.hears_all());
        let inside = turn.clone();
        let broke = std::panic::catch_unwind(move || {
            let _here = inside.begin(TurnSeat::Away);
            assert!(inside.hears_all(), "차례 안에서 터진다");
        });
        assert!(broke.is_err());
        assert!(turn.hears_all());
    }
}
