//! RSI 경로(증거 올리기·지침 받기)에서 물러나는 간격 — 서버에 이 기능이 없는 것(404·501)도 흔한 일이라, 알리지 않고 간격만 늘린다.

use omk_api::{ApiError, ServerError};
use serde_json::{Value, json};

pub(crate) const MINUTE: i64 = 60;
pub(crate) const HOUR: i64 = 60 * MINUTE;
pub(crate) const DAY: i64 = 24 * HOUR;

/// 잇달아 실패한 수와 다음에 해 볼 때(초, UNIX).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Backoff {
    pub(crate) fails: u32,
    pub(crate) next_at: i64,
}

impl Backoff {
    /// 읽지 못하면 처음부터다.
    pub(crate) fn from_json(v: &Value) -> Backoff {
        Backoff {
            fails: v["fails"].as_u64().map_or(0, |n| n.min(99) as u32),
            next_at: v["next_at"].as_i64().unwrap_or(0),
        }
    }

    pub(crate) fn json(self) -> Value {
        json!({"fails": self.fails, "next_at": self.next_at})
    }

    /// 시계가 뒤로 갔으면(하루 넘게 남았으면) 기다리지 않는다.
    pub(crate) fn due(self, now: i64) -> bool {
        now >= self.next_at || self.next_at.saturating_sub(now) > DAY
    }

    /// 물러난다 — 잠깐의 장애는 1분, 기능이 없거나 거절당한 것은 1시간부터 두 배씩. 서버가 기다릴 시간을 말했으면 그보다 일찍 하지 않는다.
    /// 어느 쪽이든 하루까지다.
    pub(crate) fn after(self, e: &ApiError, now: i64) -> Backoff {
        let first = match e {
            ApiError::Server(s) if s.status() == 501 => HOUR,
            ApiError::RateLimited(s) if s.is_spent() => HOUR,
            ApiError::Network
            | ApiError::Timeout
            | ApiError::ConnectTimeout
            | ApiError::Server(_)
            | ApiError::RateLimited(_) => MINUTE,
            _ => HOUR,
        };
        let told = e.server().and_then(ServerError::retry_after);
        let told = told.map_or(0, |s| i64::try_from(s).unwrap_or(DAY));
        Backoff {
            fails: self.fails.saturating_add(1),
            next_at: now + (first << self.fails.min(11)).max(told).min(DAY),
        }
    }
}
