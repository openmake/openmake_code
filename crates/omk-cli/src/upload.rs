//! 증거 올리기 — 설정(`rsi.upload_evidence`)이 켰을 때만. 보낼 것을 따로 모아 두고 질문을 시작할 때 뒤에서 올린다. 본작업은 기다리지 않고,
//! 실패는 알리지 않는다 — 서버에 이 기능이 없는 것(404·501)도 흔한 일이라, 간격을 늘려 가며 물러난다.
//!
//! 자리는 서버마다 `~/.openmake/evidence/upload-<서버의 해시>/` 다 — 다른 서버로 다시 로그인해도 앞 서버로 갈 것이 섞이지 않는다. 켜기 전에
//! 쌓은 기록은 여기 없으므로 올라가지 않는다. 보내고 지우기 전에 끝나면 같은 줄을 다시 보낸다(글자까지 같다).

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use omk_api::rsi::{BATCH_MAX, EvidenceEvent};
use omk_api::{ApiClient, ApiError, RequestLimits};
use serde_json::{Value, json};
use time::OffsetDateTime;

use crate::backoff::{Backoff, DAY};
use crate::private_file::{append_to, failed, look, private_dir, read_text, replace};
use crate::sessions::stamp;

const QUEUE: &str = "queue.jsonl";
const QUEUE_LOCK: &str = "queue.lock";
const SEND_LOCK: &str = "send.lock";
const STATE: &str = "state.json";
/// 대기열의 상한(bytes) — 넘으면 오래된 것부터 버린다.
const QUEUE_MAX: u64 = 512 * 1024;
/// 이보다 오래된 것은 올리지 않고 버린다(초).
const KEEP: i64 = 7 * DAY;
/// 한 번에 이어서 보내는 묶음의 수.
const BATCHES_MAX: usize = 10;
/// 잠금을 기다리는 횟수와 간격. 다른 창이 대기열을 만지는 것은 몇 ms 면 끝난다. 쥔 창이 없어도 잠깐 안 잡힐 수 있다 — 이 프로그램이 명령이나 MCP
/// 서버를 띄우는 사이(fork 와 exec 사이)에는 자식도 잠금 파일을 쥐고 있다.
const LOCK_TRIES: u32 = 20;
const LOCK_WAIT: Duration = Duration::from_millis(10);

pub(crate) const LIMITS: RequestLimits = RequestLimits {
    timeout: Duration::from_secs(10),
    body_max_bytes: 64 * 1024,
};

fn lock_file(p: &Path) -> Result<File, String> {
    look(p)?;
    let mut o = OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(p).map_err(|e| failed("잠그지 못했습니다", p, &e))
}

/// 보낼 것들. 여러 창이 함께 쓴다.
#[derive(Clone)]
pub(crate) struct Queue {
    dir: PathBuf,
}

impl Queue {
    pub(crate) fn new(dir: PathBuf) -> Queue {
        Queue { dir }
    }

    fn locked<T>(&self, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        private_dir(&self.dir)?;
        let lock = lock_file(&self.dir.join(QUEUE_LOCK))?;
        for _ in 0..LOCK_TRIES {
            if lock.try_lock().is_ok() {
                return f();
            }
            std::thread::sleep(LOCK_WAIT);
        }
        Err("다른 창이 대기열을 쥐고 있습니다".to_owned())
    }

    fn text(&self) -> Result<String, String> {
        Ok(read_text(&self.dir, QUEUE, QUEUE_MAX, false)?.unwrap_or_default())
    }

    pub(crate) fn push(&self, e: &EvidenceEvent) -> Result<(), String> {
        let line = serde_json::to_string(e).map_err(|e| e.to_string())? + "\n";
        self.locked(|| {
            let p = self.dir.join(QUEUE);
            let len = look(&p)?.map_or(0, |m| m.len());
            if len + line.len() as u64 > QUEUE_MAX {
                // 넘을 때마다 통째로 다시 쓰지 않게 조금 넉넉히 비운다.
                let text = self.text()?;
                let over = text.len().saturating_sub(QUEUE_MAX as usize / 4 * 3);
                let from = text.as_bytes()[over..].iter().position(|b| *b == b'\n');
                let from = from.map_or(text.len(), |i| over + i + 1);
                replace(&self.dir, QUEUE, &text[from..])?;
            }
            append_to(&p, &line, QUEUE_MAX)
        })
    }

    /// 기다리는 수와 올리기의 상태 — 보기만 한다.
    pub(crate) fn peek(&self) -> (usize, State) {
        let waiting = self.text().map_or(0, |t| t.lines().count());
        (waiting, State::load(&self.dir))
    }

    /// 앞의 한 묶음 — 줄과 이벤트. 오래된 것과 깨진 줄은 여기서 버린다.
    fn first(&self, now: i64) -> Result<Vec<(String, EvidenceEvent)>, String> {
        let oldest = OffsetDateTime::from_unix_timestamp(now - KEEP).map_err(|e| e.to_string())?;
        let oldest = stamp(oldest);
        self.locked(|| {
            let text = self.text()?;
            let good: Vec<(&str, EvidenceEvent)> = text
                .lines()
                .filter_map(|l| Some((l, serde_json::from_str(l).ok()?)))
                .filter(|(_, e): &(_, EvidenceEvent)| e.ts >= oldest)
                .collect();
            if good.len() < text.lines().count() {
                let kept: String = good.iter().flat_map(|(l, _)| [*l, "\n"]).collect();
                replace(&self.dir, QUEUE, &kept)?;
            }
            let batch = good.into_iter().take(BATCH_MAX);
            Ok(batch.map(|(l, e)| (l.to_owned(), e)).collect())
        })
    }

    /// 보낸 줄을 지운다 — 그 사이 앞이 잘렸을 수 있어 자리가 아니라 글자로 찾는다.
    fn remove(&self, sent: &HashSet<String>) -> Result<(), String> {
        self.locked(|| {
            let text = self.text()?;
            let left = text.lines().filter(|l| !sent.contains(*l));
            let left: String = left.flat_map(|l| [l, "\n"]).collect();
            replace(&self.dir, QUEUE, &left)
        })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct State {
    pub(crate) wait: Backoff,
    /// 마지막으로 받아들여진 때(초, UNIX).
    pub(crate) sent_at: Option<i64>,
}

impl State {
    fn load(dir: &Path) -> State {
        let text = read_text(dir, STATE, 4096, false).ok().flatten();
        let v: Value = text
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        State {
            wait: Backoff::from_json(&v["wait"]),
            sent_at: v["sent_at"].as_i64(),
        }
    }

    fn save(self, dir: &Path) -> Result<(), String> {
        let v = json!({"wait": self.wait.json(), "sent_at": self.sent_at});
        replace(dir, STATE, &v.to_string())
    }
}

/// 다시 보내도 받지 않을 것인가 — 모양이나 크기를 거절했다.
fn refused(e: &ApiError) -> bool {
    matches!(e.status(), Some(400 | 413 | 422))
}

pub(crate) struct Uploader {
    pub(crate) queue: Queue,
    client: ApiClient,
}

impl Uploader {
    pub(crate) fn new(queue: Queue, client: ApiClient) -> Uploader {
        Uploader { queue, client }
    }

    /// 뒤에서 올린다. 올리는 도중에 프로그램이 끝나면 다음에 다시 보낸다.
    pub(crate) fn start(self: &Arc<Uploader>) {
        let me = Arc::clone(self);
        let now = OffsetDateTime::now_utc().unix_timestamp();
        // 잃는 것은 이번 기회뿐이다 — 까닭은 알리지 않는다.
        tokio::spawn(async move { me.round(now).await.ok() });
    }

    async fn round(&self, now: i64) -> Result<(), String> {
        let dir = &self.queue.dir;
        if look(&dir.join(QUEUE))?.is_none_or(|m| m.len() == 0) {
            return Ok(());
        }
        // 한 창만 올린다 — 잠금은 이 함수가 끝나면 풀린다.
        let sole = lock_file(&dir.join(SEND_LOCK))?;
        let mut tries = 0;
        while sole.try_lock().is_err() {
            tries += 1;
            if tries == LOCK_TRIES {
                return Ok(());
            }
            tokio::time::sleep(LOCK_WAIT).await;
        }
        let mut state = State::load(dir);
        if !state.wait.due(now) {
            return Ok(());
        }
        for _ in 0..BATCHES_MAX {
            let batch = self.queue.first(now)?;
            if batch.is_empty() {
                break;
            }
            let (lines, events): (HashSet<String>, Vec<EvidenceEvent>) = batch.into_iter().unzip();
            let sent = self
                .client
                .send_evidence(env!("CARGO_PKG_VERSION"), &events)
                .await;
            state = match &sent {
                Ok(_) => State {
                    sent_at: Some(now),
                    ..State::default()
                },
                Err(e) => State {
                    wait: state.wait.after(e, now),
                    ..state
                },
            };
            state.save(dir)?;
            if sent.as_ref().err().is_none_or(refused) {
                self.queue.remove(&lines)?;
            }
            if sent.is_err() {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "upload_tests.rs"]
mod tests;
