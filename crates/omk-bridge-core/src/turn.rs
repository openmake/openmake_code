//! 지금 도는 차례(질문 하나에 답하는 동안) 가운데 다른 화면이 시킨 것이 있는가 — 명령의 관문과 파일 변경의 관문이 같은 칸 하나를 본다.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// 차례를 시킨 쪽.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnSeat {
    /// 이 PC 앞의 사용자.
    Desk,
    /// 다른 화면. "모두 허용"은 책상에서 자기가 시킨 일에 준 것이라 여기서는 듣지 않는다.
    Away,
}

/// 도는 차례 가운데 다른 화면이 시킨 것의 수. 복제해도 같은 칸이다.
#[derive(Debug, Clone, Default)]
pub struct Turn(Arc<AtomicUsize>);

impl Turn {
    /// 차례를 시작한다. 돌려준 것을 버리면 끝난다 — 오류·멈춤·패닉으로 끝나도 같다.
    #[must_use = "버리는 순간 차례가 끝난다"]
    pub fn begin(&self, seat: TurnSeat) -> TurnGuard {
        TurnGuard(match seat {
            TurnSeat::Desk => None,
            TurnSeat::Away => {
                self.0.fetch_add(1, Ordering::SeqCst);
                Some(self.clone())
            }
        })
    }

    /// "모두 허용"을 듣는가. 다른 화면이 시킨 차례가 하나라도 돌면 듣지 않는다 — 그동안은 겹쳐 도는 책상의 차례도 다시 묻는다. 어느 차례의
    /// 물음인지 관문은 모른다.
    pub fn hears_all(&self) -> bool {
        self.0.load(Ordering::SeqCst) == 0
    }
}

/// 도는 차례 — 버리면 끝난다. 다른 화면이 시킨 것만 센다.
#[derive(Debug)]
pub struct TurnGuard(Option<Turn>);

impl Drop for TurnGuard {
    fn drop(&mut self) {
        if let Some(turn) = &self.0 {
            turn.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Turn, TurnSeat};

    /// 겹친 차례는 어느 쪽이 먼저 끝나도 다른 화면의 것이 모두 끝나야 듣는다. 책상의 차례는 시작해도 끝나도 바꾸지 않는다.
    #[test]
    fn all_is_heard_only_after_every_away_turn_ends() {
        for first_ends_first in [true, false] {
            let turn = Turn::default();
            let a = turn.begin(TurnSeat::Away);
            let desk = turn.clone().begin(TurnSeat::Desk);
            let b = turn.clone().begin(TurnSeat::Away);
            assert!(!turn.hears_all());
            let (one, other) = if first_ends_first { (a, b) } else { (b, a) };
            drop(one);
            assert!(!turn.hears_all(), "하나가 아직 돈다");
            drop(desk);
            assert!(!turn.hears_all(), "책상의 차례가 끝나도 그대로다");
            drop(other);
            assert!(turn.hears_all());
        }
    }

    #[test]
    fn a_desk_turn_alone_hears_all() {
        let turn = Turn::default();
        let desk = turn.begin(TurnSeat::Desk);
        assert!(turn.hears_all());
        drop(desk);
        assert!(turn.hears_all());
    }

    #[test]
    fn a_turn_that_panics_is_counted_out() {
        let turn = Turn::default();
        let still = turn.begin(TurnSeat::Away);
        let inside = turn.clone();
        let broke = std::panic::catch_unwind(move || {
            let _here = inside.begin(TurnSeat::Away);
            assert!(inside.hears_all(), "차례 안에서 터진다");
        });
        assert!(
            broke.is_err() && !turn.hears_all(),
            "남의 차례까지 끝내지 않는다"
        );
        drop(still);
        assert!(turn.hears_all());
    }
}
