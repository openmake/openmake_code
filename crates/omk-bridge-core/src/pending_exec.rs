//! 도착해서 아직 실행하지 않은, 확인을 물을 수 있는 요청(exec, 샌드박스가 꺼졌을 때의 lsp_diagnostics·test_runner) — 확인을 기다리는 동안 그 작업이 끝나거나(`task_end`) 연결이 끊기면 취소로 표시한다(TS `core.ts` 의
//! `pendingExecs`). 표시는 요청마다 한다. 작업 번호를 기억하지 않으므로 그 뒤 같은 작업으로 온 요청은 걸리지 않는다.
//!
//! TS 는 한 스레드라 요청을 온 차례대로 처리한다. 여기서는 요청마다 태스크가 따로 돌아 차례가 섞일 수 있다. 그래서 등록도, `task_end` 가
//! 끝낼 요청을 고르는 일도 도착한 때([`PendingExecs::arrive`]) 한다.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::msg::{BridgeMsg, Kind};

/// 처리 중인 exec 가 없던 종료는 이 안에 다시 와야 되풀이로 본다 — 서버의 정리가 끝나는 데 걸리는 시간.
const REPEAT_WITHIN: Duration = Duration::from_secs(30);

#[derive(Debug)]
struct Pending {
    task_id: Option<String>,
    cancelled: watch::Sender<bool>,
}

impl Pending {
    fn cancel(&self) {
        self.cancelled.send_replace(true);
    }
}

/// 묻는 동안 그 요청을 기다리던 쪽이 사라지는지 보는 끈 — 묻는 쪽이 뜻이 없어진 물음을 거두는 데 쓴다. 쓰지 않아도 된다.
#[derive(Debug)]
pub struct Gone(watch::Receiver<bool>);

impl Gone {
    /// 취소되면 참, 취소되지 않고 처리가 끝나면 거짓.
    pub async fn cancelled(mut self) -> bool {
        self.0.wait_for(|c| *c).await.is_ok()
    }

    /// 취소될 일이 없는 요청.
    pub fn never() -> Gone {
        Gone(watch::channel(false).1)
    }
}

/// 도착한 요청 하나의 표 — 처리가 끝날 때까지 쥔다. 버리면 목록에서도 빠진다.
#[derive(Debug, Clone, Default)]
pub struct Ticket {
    /// 확인을 물을 수 있는 kind 일 때만.
    exec: Option<Arc<Pending>>,
    /// `task_end` 가 취소할 것 — 먼저 도착한 같은 작업의 exec.
    ends: Vec<Arc<Pending>>,
    /// 이 `task_end` 는 앞서 온 종료의 되풀이다.
    pub(crate) repeated: bool,
}

impl Ticket {
    /// 이 exec 를 기다리던 쪽이 사라졌는가.
    pub(crate) fn cancelled(&self) -> bool {
        self.exec.as_ref().is_some_and(|p| *p.cancelled.borrow())
    }

    pub(crate) fn gone(&self) -> Gone {
        let p = self.exec.as_ref();
        p.map_or_else(Gone::never, |p| Gone(p.cancelled.subscribe()))
    }

    /// `task_end` 를 처리했다.
    pub(crate) fn end_task(&self) {
        for p in &self.ends {
            p.cancel();
        }
    }
}

/// 끝난 작업 → 끝난 때, 그때 그 작업의 exec 를 처리하고 있었는가. 서버는 실행 중인 작업을 취소하면 `task_end` 를 바로 한 번, 기기의
/// 응답을 받아 정리한 뒤 또 한 번 보낸다. 작업 번호만으로는 가리지 못한다 — 주차·취소된 작업은 같은 번호로 다시 시작해 다시 끝난다.
#[derive(Debug, Default)]
struct Ended(HashMap<String, (Instant, bool)>);

impl Ended {
    /// 종료가 왔다 — 앞서 온 종료의 되풀이인가. 되풀이는 한 번만 친다.
    fn again(&mut self, task: &str, busy: bool, now: Instant) -> bool {
        self.0
            .retain(|_, (at, busy)| *busy || now.duration_since(*at) < REPEAT_WITHIN);
        if self.0.remove(task).is_some() {
            return true;
        }
        self.0.insert(task.to_owned(), (now, busy));
        false
    }
}

#[derive(Debug, Default)]
pub(crate) struct PendingExecs {
    execs: Mutex<Vec<Weak<Pending>>>,
    ended: Mutex<Ended>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PendingExecs {
    fn live(&self) -> Vec<Arc<Pending>> {
        lock(&self.execs).iter().filter_map(Weak::upgrade).collect()
    }

    pub(crate) fn arrive(&self, m: &BridgeMsg) -> Ticket {
        match (m.kind, &m.task_id) {
            (
                Some(Kind::Exec | Kind::LspDiagnostics | Kind::TestRunner | Kind::Browser),
                task_id,
            ) => {
                let p = Arc::new(Pending {
                    task_id: task_id.clone(),
                    cancelled: watch::Sender::new(false),
                });
                // 같은 번호로 다시 일한다 — 다음 종료는 새 종료다.
                if let Some(t) = task_id {
                    lock(&self.ended).0.remove(t);
                }
                let mut list = lock(&self.execs);
                list.retain(|p| p.strong_count() > 0);
                list.push(Arc::downgrade(&p));
                Ticket {
                    exec: Some(p),
                    ..Ticket::default()
                }
            }
            (Some(Kind::TaskEnd), Some(t)) => {
                let mut ends = self.live();
                ends.retain(|p| p.task_id.as_ref() == Some(t));
                let repeated = lock(&self.ended).again(t, !ends.is_empty(), Instant::now());
                Ticket {
                    ends,
                    repeated,
                    ..Ticket::default()
                }
            }
            _ => Ticket::default(),
        }
    }

    pub(crate) fn cancel_all(&self) {
        lock(&self.ended).0.clear();
        for p in self.live() {
            p.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::{Ended, REPEAT_WITHIN};

    #[test]
    fn a_repeat_is_near_or_follows_a_running_command() {
        let mut e = Ended::default();
        let t0 = Instant::now();
        let late = t0 + REPEAT_WITHIN;
        assert_eq!(
            (e.again("a", false, t0), e.again("a", false, t0)),
            (false, true)
        );
        // 되풀이는 한 번뿐이다.
        assert!(!e.again("a", false, t0));
        // 늦게 온 것은 다시 시작한 작업의 종료다. 명령이 돌고 있었으면 정리는 그 명령이 끝난 뒤에 온다.
        assert!(!e.again("a", false, late));
        assert!(!e.again("b", true, t0));
        assert!(e.again("b", false, late));
        assert!(!e.again("c", false, late));
    }
}
