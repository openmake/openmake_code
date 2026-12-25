//! 증거 올리기 — 설정(`rsi.upload_evidence`)이 켰을 때만. 보낼 것을 따로 모아 두고 질문을 시작할 때 뒤에서 올린다. 본작업은 기다리지 않고,
//! 실패는 알리지 않는다 — 서버에 이 기능이 없는 것(404·501)도 흔한 일이라, 간격을 늘려 가며 물러난다.
//!
//! 자리는 서버마다 `~/.openmake/evidence/upload-<서버의 해시>/` 다 — 다른 서버로 다시 로그인해도 앞 서버로 갈 것이 섞이지 않는다. 켜기 전에
//! 쌓은 기록은 여기 없으므로 올라가지 않는다. 보내고 지우기 전에 끝나면 같은 줄을 다시 보낸다 — 서버가 이벤트의 `id` 로 거른다.
//!
//! 서버는 이벤트를 시작한 때가 사용자가 고지를 본 때보다 앞이면 버린다. 그때를 이 PC 의 시계로 적었으므로, 보내기 전에 서버의 시각을 묻고
//! 이 PC 의 시계가 앞선 만큼 당겨 보낸다. 묻지 못하면 보내지 않는다.
//!
//! 서버가 신호를 모으지 않으면(기능이 꺼졌거나, 사용자가 수집을 껐거나 고지를 확인하지 않았다) 모아 둔 것을 버리고 하루 쉰다([`Rest`]). 받지
//! 않을 것을 계속 내보내지 않는다. 지금 모으는지 모르면 — 처음이거나 쉰 뒤면 — 하나만 보내 답을 보고 나머지를 보낸다.

use std::collections::HashSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use omk_api::rsi::{BATCH_MAX, EvidenceEvent, EvidenceReceipt, SECONDS_MAX};
use omk_api::{ApiClient, ApiError, RequestLimits};
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::{Rfc2822, Rfc3339};

use crate::backoff::{Backoff, DAY};
use crate::private_file::{PAUSE, again, append_to, failed, look, private_dir, read_text, replace};
use crate::sessions::{stamp, unix_now};

const QUEUE: &str = "queue.jsonl";
const QUEUE_LOCK: &str = "queue.lock";
const SEND_LOCK: &str = "send.lock";
const STATE: &str = "state.json";
/// 대기열의 상한(bytes) — 넘으면 오래된 것부터 버린다.
const QUEUE_MAX: u64 = 512 * 1024;
/// 이보다 오래된 것은 올리지 않고 버린다(초).
const KEEP: i64 = 7 * DAY;
/// 서버가 하나도 받지 않은 뒤로 쉬는 시간(초).
const REST: i64 = DAY;
/// 한 번에 이어서 보내는 묶음의 수.
const BATCHES_MAX: usize = 10;
/// 파일에 적지 못해 들고 있는 것의 상한(bytes).
const LATE_MAX: usize = 64 * 1024;
const BUSY: &str = "다른 창이 쓰고 있습니다";

pub(crate) const LIMITS: RequestLimits = RequestLimits {
    timeout: Duration::from_secs(10),
    body_max_bytes: 64 * 1024,
};

/// 쥔 잠금. 놓을 때 분명히 푼다 — 닫기만 하면, 명령을 띄우는 사이(fork 와 exec 사이)에 파일을 물려받은 자식이 있는 동안 풀리지 않는다.
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// 잠근다 — 남이 쥐고 있으면 `None`. 기다리지 않는다.
fn lock(p: &Path) -> Result<Option<Lock>, String> {
    look(p)?;
    let mut o = OpenOptions::new();
    // Windows 는 덧붙이기로만 연 파일을 잠그지 못한다.
    o.create(true).write(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let broken = |e| failed("잠그지 못했습니다", p, &e);
    let f = o.open(p).map_err(broken)?;
    match f.try_lock() {
        Ok(()) => Ok(Some(Lock(f))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(broken(e)),
    }
}

/// 뒤에서부터 `max` bytes 안에 드는 온전한 줄들.
fn newest(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let over = text.len() - max;
    let end = text.as_bytes()[over..].iter().position(|b| *b == b'\n');
    end.map_or("", |i| &text[over + i + 1..])
}

/// 서버가 신호를 모으지 않는다 — [`REST`] 동안 모으지도 보내지도 않는다. 지나면 다시 모으고, 그 묶음의 답으로 다시 정한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rest {
    /// 하나도 받지 않았고 까닭을 알려 주지 않았다 — 서버가 기능을 껐거나, 까닭을 적지 않는 옛 서버다.
    Refused,
    /// 이 사용자의 신호를 모으지 않는다 — 웹에서 고지를 확인하지 않았거나 수집을 껐다. 이 PC 에도 쌓지 않는다.
    NotCollecting,
}

impl Rest {
    fn told(r: &EvidenceReceipt) -> Option<Rest> {
        match r.collecting {
            Some(false) => Some(Rest::NotCollecting),
            // 모으지만 이 묶음은 버렸다 — 고지를 보기 전에 시작한 일이면 그렇다. 다음 것은 받는다.
            Some(true) => None,
            None => (r.accepted == 0).then_some(Rest::Refused),
        }
    }
}

/// 보낼 것들. 여러 창이 함께 쓴다.
#[derive(Clone)]
pub(crate) struct Queue {
    dir: PathBuf,
    /// 아직 파일에 적지 못한 줄들 — 복사한 것끼리 나눠 갖는다.
    late: Arc<Mutex<String>>,
    /// 지금 쉬는가 — 복사한 것끼리 나눠 갖는다.
    rest: Arc<Mutex<Option<Rest>>>,
}

impl Queue {
    pub(crate) fn new(dir: PathBuf) -> Queue {
        Queue {
            rest: Arc::new(Mutex::new(State::load(&dir).rest(unix_now()))),
            dir,
            late: Arc::default(),
        }
    }

    pub(crate) fn rest(&self) -> Option<Rest> {
        *self.rest.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_rest(&self, r: Option<Rest>) {
        *self.rest.lock().unwrap_or_else(PoisonError::into_inner) = r;
    }

    fn late(&self) -> MutexGuard<'_, String> {
        self.late.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 잠금을 잡으면 하고, 남이 쥐고 있으면 `None`. 기다리지 않는다.
    fn once<T>(&self, f: impl FnOnce() -> Result<T, String>) -> Result<Option<T>, String> {
        private_dir(&self.dir)?;
        match lock(&self.dir.join(QUEUE_LOCK))? {
            Some(_held) => f().map(Some),
            None => Ok(None),
        }
    }

    async fn locked<T>(&self, mut f: impl FnMut() -> Result<T, String>) -> Result<T, String> {
        again(|| self.once(&mut f)?.ok_or_else(|| BUSY.to_owned())).await
    }

    fn text(&self) -> Result<String, String> {
        Ok(read_text(&self.dir, QUEUE, QUEUE_MAX, false)?.unwrap_or_default())
    }

    /// 하나 더한다 — 쉬는 동안에는 버린다. 본작업이 부르므로 기다리지 않는다: 지금 적지 못하면 들고 있다가 다음에 함께 적는다.
    pub(crate) fn push(&self, e: &EvidenceEvent) -> Result<(), String> {
        if self.rest().is_some() {
            return Ok(());
        }
        let line = serde_json::to_string(e).map_err(|e| e.to_string())? + "\n";
        {
            let mut late = self.late();
            late.push_str(&line);
            if late.len() > LATE_MAX {
                *late = newest(&late, LATE_MAX).to_owned();
            }
        }
        self.once(|| self.settle()).map(drop)
    }

    /// 들고 있던 것을 파일에 적는다 — 잠금을 쥐고 부른다.
    fn settle(&self) -> Result<(), String> {
        let mut late = self.late();
        if late.is_empty() {
            return Ok(());
        }
        let p = self.dir.join(QUEUE);
        let len = look(&p)?.map_or(0, |m| m.len());
        if len + late.len() as u64 > QUEUE_MAX {
            // 넘을 때마다 통째로 다시 쓰지 않게 조금 넉넉히 비운다.
            let text = self.text()?;
            replace(&self.dir, QUEUE, newest(&text, QUEUE_MAX as usize / 4 * 3))?;
        }
        append_to(&p, &late, QUEUE_MAX)?;
        late.clear();
        Ok(())
    }

    /// 기다리는 수와 올리기의 상태 — 보기만 한다.
    pub(crate) fn peek(&self) -> (usize, State) {
        let waiting = self.text().map_or(0, |t| t.lines().count());
        (waiting, State::load(&self.dir))
    }

    /// 앞의 `max` 개 — 줄과, 때를 `ahead` 초 당긴 이벤트. 오래된 것과 깨진 줄, 시작한 때를 적지 않던 판이 남긴 줄은 여기서 버린다.
    async fn first(
        &self,
        now: i64,
        ahead: i64,
        max: usize,
    ) -> Result<Vec<(String, EvidenceEvent)>, String> {
        let ready = |line: &str| {
            let mut e: EvidenceEvent = serde_json::from_str(line).ok()?;
            let at = OffsetDateTime::parse(&e.ts, &Rfc3339).ok()?;
            let took = e.detail.get("seconds").and_then(Value::as_u64)?;
            e.ts = stamp(at.checked_sub(time::Duration::seconds(ahead))?);
            (at.unix_timestamp() >= now - KEEP && took <= SECONDS_MAX).then_some(e)
        };
        self.locked(|| {
            self.settle()?;
            let text = self.text()?;
            let good: Vec<(&str, EvidenceEvent)> =
                text.lines().filter_map(|l| Some((l, ready(l)?))).collect();
            if good.len() < text.lines().count() {
                let kept: String = good.iter().flat_map(|(l, _)| [*l, "\n"]).collect();
                replace(&self.dir, QUEUE, &kept)?;
            }
            let batch = good.into_iter().take(max);
            Ok(batch.map(|(l, e)| (l.to_owned(), e)).collect())
        })
        .await
    }

    /// 모두 버린다.
    async fn clear(&self) -> Result<(), String> {
        self.locked(|| {
            self.late().clear();
            replace(&self.dir, QUEUE, "")
        })
        .await
    }

    /// 보낸 줄을 지운다 — 그 사이 앞이 잘렸을 수 있어 자리가 아니라 글자로 찾는다.
    async fn remove(&self, sent: &HashSet<String>) -> Result<(), String> {
        self.locked(|| {
            let text = self.text()?;
            let left = text.lines().filter(|l| !sent.contains(*l));
            let left: String = left.flat_map(|l| [l, "\n"]).collect();
            replace(&self.dir, QUEUE, &left)
        })
        .await
    }
}

/// 프로그램이 끝난다 — 들고 있던 것이 있을 때만 적어 보고, 막혀 있으면 조금 기다린다.
impl Drop for Queue {
    fn drop(&mut self) {
        // 복사한 것이 남았으면 그쪽이 적는다.
        if Arc::strong_count(&self.late) > 1 {
            return;
        }
        for _ in 0..20 {
            if self.late().is_empty() {
                return;
            }
            if matches!(self.once(|| self.settle()), Ok(Some(()))) {
                return;
            }
            std::thread::sleep(PAUSE);
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct State {
    pub(crate) wait: Backoff,
    /// 마지막으로 받아들여진 때(초, UNIX).
    pub(crate) sent_at: Option<i64>,
    /// 쉬는 까닭과 끝나는 때(초, UNIX).
    pub(crate) rest: Option<(Rest, i64)>,
    /// 이 PC 의 시계가 서버보다 앞선 초 — 지금 기다리는 것들이 나는 동안 잰 것 가운데 가장 큰 값이다.
    ahead: i64,
}

impl State {
    fn load(dir: &Path) -> State {
        let text = read_text(dir, STATE, 4096, false).ok().flatten();
        let v: Value = text
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        // `opted_out` 은 앞 판이 적던 이름이다.
        let why = match (v["collecting"].as_bool(), v["opted_out"].as_bool()) {
            (Some(false), _) | (_, Some(true)) => Rest::NotCollecting,
            _ => Rest::Refused,
        };
        State {
            wait: Backoff::from_json(&v["wait"]),
            sent_at: v["sent_at"].as_i64(),
            rest: v["rest_until"].as_i64().map(|until| (why, until)),
            ahead: v["ahead"].as_i64().unwrap_or(0),
        }
    }

    fn save(self, dir: &Path) -> Result<(), String> {
        let mut v = json!({
            "wait": self.wait.json(), "sent_at": self.sent_at, "ahead": self.ahead,
        });
        if let Some((why, until)) = self.rest {
            v["rest_until"] = until.into();
            if why == Rest::NotCollecting {
                v["collecting"] = false.into();
            }
        }
        replace(dir, STATE, &v.to_string())
    }

    /// 지금 쉬는가 — 시계가 뒤로 가도 [`REST`] 보다 오래 쉬지 않는다.
    pub(crate) fn rest(&self, now: i64) -> Option<Rest> {
        let (why, until) = self.rest?;
        (1..=REST).contains(&(until - now)).then_some(why)
    }

    /// 서버가 지금 이 사용자의 것을 모으는지 모른다 — 받아들인 적이 없거나, 쉰 뒤로 아직 답을 듣지 못했다.
    fn unsure(&self) -> bool {
        self.sent_at.is_none() || self.rest.is_some()
    }

    /// 보낸 답을 반영한다.
    fn after(self, sent: &Result<EvidenceReceipt, ApiError>, now: i64) -> State {
        match sent {
            Ok(r) => State {
                wait: Backoff::default(),
                sent_at: if r.accepted > 0 {
                    Some(now)
                } else {
                    self.sent_at
                },
                rest: Rest::told(r).map(|why| (why, now + REST)),
                ..self
            },
            Err(e) => State {
                wait: self.wait.after(e, now),
                ..self
            },
        }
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
        // 잃는 것은 이번 기회뿐이다 — 까닭은 알리지 않는다.
        tokio::spawn(async move { me.round(unix_now).await.ok() });
    }

    /// 이 PC 의 시계가 서버보다 앞선 초 — 늦으면 0 이다. 서버의 시각은 초까지고 답이 오는 데도 시간이 들어, 모자라지 않게 올려 잡는다. 맞는 시계도
    /// 1~2초 앞선 것으로 나온다.
    async fn ahead(&self, clock: impl Fn() -> i64) -> Result<i64, ApiError> {
        let date = self.client.server_date().await?;
        let there = OffsetDateTime::parse(&date, &Rfc2822).map_err(|_| ApiError::Decode)?;
        Ok((clock() + 1 - there.unix_timestamp()).max(0))
    }

    async fn round(&self, clock: impl Fn() -> i64) -> Result<(), String> {
        let now = clock();
        let dir = &self.queue.dir;
        // 다른 창이 들은 것도 여기서 안다.
        self.queue.set_rest(State::load(dir).rest(now));
        let kept = look(&dir.join(QUEUE))?.map_or(0, |m| m.len());
        if kept == 0 && self.queue.late().is_empty() {
            return Ok(());
        }
        private_dir(dir)?;
        // 한 창만 올린다.
        let _sole = again(|| lock(&dir.join(SEND_LOCK))?.ok_or_else(|| BUSY.to_owned())).await?;
        let mut state = State::load(dir);
        self.queue.set_rest(state.rest(now));
        if state.rest(now).is_some() {
            return self.queue.clear().await;
        }
        if !state.wait.due(now) {
            return Ok(());
        }
        let ahead = match self.ahead(clock).await {
            Ok(n) => n,
            Err(e) => {
                state.wait = state.wait.after(&e, now);
                return again(|| state.save(dir)).await;
            }
        };
        // 이벤트가 난 뒤에 시계를 고쳤을 수 있다 — 앞에서 잰 것이 크면 그것을 쓴다.
        state.ahead = state.ahead.max(ahead);
        let mut max = if state.unsure() { 1 } else { BATCH_MAX };
        for _ in 0..BATCHES_MAX {
            let batch = self.queue.first(now, state.ahead, max).await?;
            if batch.is_empty() {
                // 남은 것이 없다 — 다음 것들은 지금 잰 값에서 시작한다.
                if state.ahead != ahead {
                    state.ahead = ahead;
                    again(|| state.save(dir)).await?;
                }
                break;
            }
            max = BATCH_MAX;
            let (lines, events): (HashSet<String>, Vec<EvidenceEvent>) = batch.into_iter().unzip();
            let sent = self
                .client
                .send_evidence(env!("CARGO_PKG_VERSION"), &events)
                .await;
            state = state.after(&sent, now);
            self.queue.set_rest(state.rest(now));
            // 적지 못했어도 보낸 것은 지운다 — 안 지우면 다음에 또 보낸다.
            let kept = again(|| state.save(dir)).await;
            if state.rest(now).is_some() {
                self.queue.clear().await?;
            } else if sent.as_ref().err().is_none_or(refused) {
                self.queue.remove(&lines).await?;
            }
            kept?;
            if sent.is_err() || state.rest(now).is_some() {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "upload_tests.rs"]
mod tests;
