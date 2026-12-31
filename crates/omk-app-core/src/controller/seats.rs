//! 다른 화면의 자리 — 번호를 내주고, 자리마다 대화의 신호를 보낸다.

use std::collections::BTreeMap;

use tokio::sync::watch;

use super::Part;
use crate::dialog::Seat;

/// 갈래. 새 갈래는 여기에도 더한다 — 빠지면 그 신호가 다른 화면에 가지 않는다.
const PARTS: [Part; 4] = [Part::Sessions, Part::Work, Part::Files, Part::Asks];

/// 갈래마다 몇 번 바뀌었나.
type Counts = [u64; PARTS.len()];

/// 한 자리가 받을 신호. 밀린 것은 갈래마다 하나로 합쳐진다 — 받는 이가 멈춰 있어도 쌓이지 않고, 보내는 조율 스레드는 기다리지 않는다.
#[derive(Debug)]
pub struct Signals {
    now: watch::Receiver<Counts>,
    seen: Counts,
}

impl Signals {
    /// 앞서 받은 뒤로 바뀐 갈래들. 없으면 바뀔 때까지 기다린다. 자리가 떠났으면 `None`.
    pub async fn next(&mut self) -> Option<Vec<Part>> {
        self.now.changed().await.ok()?;
        let now = *self.now.borrow_and_update();
        let parts = PARTS
            .into_iter()
            .zip(now.iter().zip(&self.seen))
            .filter(|(_, (now, seen))| now != seen)
            .map(|(part, _)| part)
            .collect();
        self.seen = now;
        Some(parts)
    }
}

/// 지금 있는 자리들.
#[derive(Default)]
pub(super) struct Seats {
    /// 마지막으로 내준 번호 — 앱이 켜져 있는 동안 되쓰지 않는다.
    last: u64,
    now: BTreeMap<u64, watch::Sender<Counts>>,
}

impl Seats {
    pub(super) fn add(&mut self) -> Seat {
        self.last += 1;
        self.now.insert(self.last, watch::Sender::default());
        Seat::Away(self.last)
    }

    pub(super) fn leave(&mut self, seat: Seat) {
        if let Seat::Away(n) = seat {
            self.now.remove(&n);
        }
    }

    /// 내준 적이 있고 아직 떠나지 않았다. 책상은 여기에 없다.
    pub(super) fn has(&self, seat: Seat) -> bool {
        matches!(seat, Seat::Away(n) if self.now.contains_key(&n))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.now.is_empty()
    }

    pub(super) fn watch(&self, seat: Seat) -> Option<Signals> {
        let Seat::Away(n) = seat else {
            return None;
        };
        let now = self.now.get(&n)?.subscribe();
        let seen = *now.borrow();
        Some(Signals { now, seen })
    }

    pub(super) fn signal(&self, parts: &[Part]) {
        for seat in self.now.values() {
            seat.send_modify(|counts| {
                for (part, count) in PARTS.iter().zip(counts) {
                    if parts.contains(part) {
                        *count = count.wrapping_add(1);
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{PARTS, Part, Seats};
    use crate::dialog::Seat;

    fn now<T>(f: impl Future<Output = T>) -> Option<T> {
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match std::pin::pin!(f).poll(&mut cx) {
            std::task::Poll::Ready(v) => Some(v),
            std::task::Poll::Pending => None,
        }
    }

    /// 읽지 않는 자리가 있어도 보내는 쪽은 기다리지 않고, 밀린 것은 갈래마다 한 번으로 온다.
    #[test]
    fn a_stuck_seat_holds_one_signal_for_each_part() {
        let mut seats = Seats::default();
        let seat = seats.add();
        let mut signals = seats.watch(seat).unwrap();
        assert_eq!(now(signals.next()), None);
        for _ in 0..100_000 {
            seats.signal(&[Part::Work]);
            seats.signal(&[Part::Asks, Part::Work]);
        }
        assert_eq!(
            now(signals.next()),
            Some(Some(vec![Part::Work, Part::Asks]))
        );
        assert_eq!(now(signals.next()), None);
        for part in PARTS {
            seats.signal(&[part]);
            assert_eq!(now(signals.next()), Some(Some(vec![part])));
        }
    }

    #[test]
    fn a_number_is_never_given_twice() {
        let mut seats = Seats::default();
        let first = seats.add();
        let mut signals = seats.watch(first).unwrap();
        seats.leave(first);
        assert_eq!(now(signals.next()), Some(None), "떠나면 끝난다");
        assert!(!seats.has(first) && seats.watch(first).is_none());
        let second = seats.add();
        assert_ne!(first, second);
        // 책상은 떠날 수도, 신호를 받을 수도 없다.
        seats.leave(Seat::Desk);
        assert!(!seats.has(Seat::Desk) && seats.watch(Seat::Desk).is_none());
        assert!(seats.has(second));
    }
}
