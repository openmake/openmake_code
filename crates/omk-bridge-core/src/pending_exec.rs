//! 도착해서 아직 실행하지 않은 exec — 확인을 기다리는 동안 그 작업이 끝나거나(`task_end`) 연결이 끊기면 취소로 표시한다(TS `core.ts` 의
//! `pendingExecs`). 표시는 요청마다 한다. 작업 번호를 기억하지 않으므로 그 뒤 같은 작업으로 온 요청은 걸리지 않는다.
//!
//! TS 는 한 스레드라 요청을 온 차례대로 처리한다. 여기서는 요청마다 태스크가 따로 돌아 차례가 섞일 수 있다. 그래서 등록도, `task_end` 가
//! 끝낼 요청을 고르는 일도 도착한 때([`PendingExecs::arrive`]) 한다.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::msg::{BridgeMsg, Kind};

#[derive(Debug)]
struct Pending {
    task_id: Option<String>,
    cancelled: AtomicBool,
}

impl Pending {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

/// 도착한 요청 하나의 표 — 처리가 끝날 때까지 쥔다. 버리면 목록에서도 빠진다.
#[derive(Debug, Default)]
pub struct Ticket {
    /// exec 일 때만.
    exec: Option<Arc<Pending>>,
    /// `task_end` 가 취소할 것 — 먼저 도착한 같은 작업의 exec.
    ends: Vec<Arc<Pending>>,
}

impl Ticket {
    /// 이 exec 를 기다리던 쪽이 사라졌는가.
    pub(crate) fn cancelled(&self) -> bool {
        self.exec
            .as_ref()
            .is_some_and(|p| p.cancelled.load(Ordering::SeqCst))
    }

    /// `task_end` 를 처리했다.
    pub(crate) fn end_task(&self) {
        for p in &self.ends {
            p.cancel();
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct PendingExecs(Mutex<Vec<Weak<Pending>>>);

impl PendingExecs {
    fn live(&self) -> Vec<Arc<Pending>> {
        let list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        list.iter().filter_map(Weak::upgrade).collect()
    }

    pub(crate) fn arrive(&self, m: &BridgeMsg) -> Ticket {
        match (m.kind, &m.task_id) {
            (Some(Kind::Exec), task_id) => {
                let p = Arc::new(Pending {
                    task_id: task_id.clone(),
                    cancelled: AtomicBool::new(false),
                });
                let mut list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                list.retain(|p| p.strong_count() > 0);
                list.push(Arc::downgrade(&p));
                Ticket {
                    exec: Some(p),
                    ends: Vec::new(),
                }
            }
            (Some(Kind::TaskEnd), Some(t)) => {
                let mut ends = self.live();
                ends.retain(|p| p.task_id.as_ref() == Some(t));
                Ticket { exec: None, ends }
            }
            _ => Ticket::default(),
        }
    }

    pub(crate) fn cancel_all(&self) {
        for p in self.live() {
            p.cancel();
        }
    }
}
