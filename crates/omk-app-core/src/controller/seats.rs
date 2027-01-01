//! 다른 화면의 자리 — 번호를 내주고, 자리마다 대화의 신호를 보낸다.

use std::collections::{BTreeMap, VecDeque};

use ring::rand::{SecureRandom, SystemRandom};
use tokio::sync::watch;

use super::{Handle, Part};
use crate::dialog::Seat;

/// 갈래. 새 갈래는 여기에도 더한다 — 빠지면 그 신호가 다른 화면에 가지 않는다.
const PARTS: [Part; 4] = [Part::Sessions, Part::Work, Part::Files, Part::Asks];

/// 갈래마다 몇 번 바뀌었나.
type Counts = [u64; PARTS.len()];

/// 자리마다 보내는 것.
#[derive(Debug, Default)]
struct Sent {
    counts: Counts,
    /// 떠났다 — 읽지 않은 것이 남아 있어도 끝이다. 보내는 쪽이 사라진 것만으로는 마지막 것이 한 번 더 나온다.
    left: bool,
}

/// 한 자리가 받을 신호. 밀린 것은 갈래마다 하나로 합쳐진다 — 받는 이가 멈춰 있어도 쌓이지 않고, 보내는 조율 스레드는 기다리지 않는다.
#[derive(Debug)]
pub struct Signals {
    now: watch::Receiver<Sent>,
    seen: Counts,
}

impl Signals {
    /// 앞서 받은 뒤로 바뀐 갈래들. 없으면 바뀔 때까지 기다린다. 자리가 떠났으면 밀린 것이 있어도 `None`.
    pub async fn next(&mut self) -> Option<Vec<Part>> {
        self.now.changed().await.ok()?;
        let now = {
            let sent = self.now.borrow_and_update();
            if sent.left {
                return None;
            }
            sent.counts
        };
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

/// 방금 만든 자리. 받는 쪽이 꺼내지 않고 버리면(기다리다 그만둠) 자리를 거둔다.
pub(super) struct Fresh {
    seat: Option<Seat>,
    to: Handle,
}

impl Fresh {
    pub(super) fn new(seat: Seat, to: Handle) -> Fresh {
        let seat = Some(seat);
        Fresh { seat, to }
    }

    pub(super) fn take(mut self) -> Option<Seat> {
        self.seat.take()
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        if let Some(seat) = self.seat {
            self.to.seat_left(seat);
        }
    }
}

/// 맞힐 수 없는 번호. 운영체제가 난수를 주지 않으면 `None`.
fn random() -> Option<u64> {
    let mut b = [0; 8];
    SystemRandom::new().fill(&mut b).ok()?;
    Some(u64::from_ne_bytes(b))
}

/// 되쓰지 않으려고 기억하는 번호의 수.
const GIVEN_MAX: usize = 1024;

/// 지금 있는 자리들.
#[derive(Default)]
pub(super) struct Seats {
    /// 가까이 내준 번호들. 떠난 자리로 늦게 온 것이 새 자리로 가지 않게 되쓰지 않는다. 더 앞의 것은 잊는다 — 64비트 난수라 다시
    /// 나올 일이 거의 없다.
    given: VecDeque<u64>,
    now: BTreeMap<u64, watch::Sender<Sent>>,
}

impl Seats {
    pub(super) fn add(&mut self) -> Option<Seat> {
        self.add_with(random)
    }

    /// 준 적 있는 번호가 나오면 다시 뽑는다.
    fn add_with(&mut self, mut draw: impl FnMut() -> Option<u64>) -> Option<Seat> {
        let n = loop {
            let n = draw()?;
            if !self.given.contains(&n) && !self.now.contains_key(&n) {
                break n;
            }
        };
        self.given.push_back(n);
        if self.given.len() > GIVEN_MAX {
            self.given.pop_front();
        }
        self.now.insert(n, watch::Sender::default());
        Some(Seat::Away(n))
    }

    pub(super) fn leave(&mut self, seat: Seat) {
        if let Seat::Away(n) = seat
            && let Some(gone) = self.now.remove(&n)
        {
            gone.send_modify(|sent| sent.left = true);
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
        let seen = now.borrow().counts;
        Some(Signals { now, seen })
    }

    pub(super) fn signal(&self, parts: &[Part]) {
        for seat in self.now.values() {
            seat.send_modify(|sent| {
                for (part, count) in PARTS.iter().zip(&mut sent.counts) {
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
    use super::{GIVEN_MAX, PARTS, Part, Seats};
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
        let seat = seats.add().unwrap();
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
        let first = seats.add().unwrap();
        let mut signals = seats.watch(first).unwrap();
        seats.leave(first);
        assert_eq!(now(signals.next()), Some(None), "떠나면 끝난다");
        assert!(!seats.has(first) && seats.watch(first).is_none());
        let second = seats.add().unwrap();
        assert_ne!(first, second);
        // 책상은 떠날 수도, 신호를 받을 수도 없다.
        seats.leave(Seat::Desk);
        assert!(!seats.has(Seat::Desk) && seats.watch(Seat::Desk).is_none());
        assert!(seats.has(second));
    }

    /// 떠난 자리는 읽지 않은 마지막 신호도 받지 못한다.
    #[test]
    fn a_left_seat_does_not_get_the_signal_it_had_not_read() {
        let mut seats = Seats::default();
        let seat = seats.add().unwrap();
        let mut signals = seats.watch(seat).unwrap();
        seats.signal(&[Part::Asks]);
        seats.leave(seat);
        assert_eq!(now(signals.next()), Some(None));
        assert_eq!(now(signals.next()), Some(None));
    }

    /// 준 적 있는 번호는 떠난 뒤에도 다시 주지 않는다. 난수가 없으면 자리도 없다.
    #[test]
    fn a_number_given_once_is_drawn_again() {
        let mut seats = Seats::default();
        let mut drawn = [7, 7, u64::MAX, 7, u64::MAX, 0].into_iter();
        let mut add = || {
            let seat = seats.add_with(|| drawn.next());
            seats.leave(seat.unwrap_or(Seat::Desk));
            seat
        };
        assert_eq!(add(), Some(Seat::Away(7)));
        assert_eq!(add(), Some(Seat::Away(u64::MAX)));
        assert_eq!(add(), Some(Seat::Away(0)));
        assert_eq!(add(), None);
    }

    /// 아무리 여러 번 붙어도 기억하는 것은 늘지 않는다. 가까운 것과 아직 앉아 있는 것은 되쓰지 않는다.
    #[test]
    fn coming_back_again_and_again_does_not_pile_up() {
        let mut seats = Seats::default();
        let first = seats.add_with(|| Some(0)).unwrap();
        for n in 1..=3 * GIVEN_MAX as u64 {
            let seat = seats.add_with(|| Some(n)).unwrap();
            seats.leave(seat);
        }
        assert_eq!((seats.given.len(), seats.now.len()), (GIVEN_MAX, 1));
        let last = 3 * GIVEN_MAX as u64;
        let mut drawn = [0, last, last - GIVEN_MAX as u64 + 1, last + 1].into_iter();
        let next = seats.add_with(|| drawn.next());
        assert_eq!(next, Some(Seat::Away(last + 1)));
        assert!(seats.has(first));
    }

    /// 번호는 차례로 오르지 않는다.
    #[test]
    fn numbers_do_not_follow_one_another() {
        let mut seats = Seats::default();
        let mut next = || match seats.add().unwrap() {
            Seat::Away(n) => n,
            Seat::Desk => unreachable!(),
        };
        let all: Vec<u64> = (0..8).map(|_| next()).collect();
        assert!(
            all.windows(2).all(|w| w[0].abs_diff(w[1]) > 1_000),
            "{all:?}"
        );
    }
}
