//! 증거 올리기 — 설정(`rsi.upload_evidence`)이 켰을 때만. 보낼 것을 따로 모아 두고 질문을 시작할 때 뒤에서 올린다. 본작업은 기다리지 않고,
//! 실패는 알리지 않는다 — 서버에 이 기능이 없는 것(404·501)도 흔한 일이라, 간격을 늘려 가며 물러난다.
//!
//! 자리는 계정마다 `~/.openmake/evidence/send-<서버와 API 키의 해시>/` 다 — 다른 서버나 다른 계정으로 다시 로그인해도 앞 계정의 것이 섞이지 않는다.
//! 켜기 전에 쌓은 기록은 여기 없으므로 올라가지 않는다. 보내고 지우기 전에 끝나면 같은 줄을 다시 보낸다 — 서버가 이벤트의 `id` 로 거른다.
//!
//! 서버는 이벤트를 시작한 때가 사용자가 고지를 본 때보다 앞이면 버린다. 그때를 이 PC 의 시계로 적으므로, 질문을 시작할 때마다 서버의 시각을 묻고 이
//! PC 의 시계가 앞선 만큼 당겨서 모은다([`Ahead`]). 재지 못한 질문의 것은 모으지 않는다.
//!
//! 질문마다 지금 모으는지부터 묻고, 모은다고 답한 질문의 것만 파일에 적는다 — 답을 듣기 전에는 메모리에만 둔다. 그래야 수집을 꺼 둔 동안의 것이 다시
//! 켠 뒤에 나가지 않는다. 서버가 모으지 않으면(기능이 꺼졌거나, 사용자가 수집을 껐거나 고지를 확인하지 않았다) 모아 둔 것을 버리고 하루 쉰다([`Rest`]).

use std::collections::HashSet;
use std::fs::{self, File, Metadata, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use omk_agent::Began;
use omk_api::rsi::{BATCH_MAX, EvidenceEvent, EvidenceReceipt, SECONDS_MAX};
use omk_api::{ApiClient, ApiError, RequestLimits};
use omk_bridge_conn::device_id::uuid_v4;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::{Rfc2822, Rfc3339};

use crate::backoff::{Backoff, DAY};
use crate::config;
use crate::private_file::{
    PAUSE, again, append_to, failed, folder_ok, look, open, private_dir, read_text, replace,
};
use crate::sessions::{stamp, unix_now};

const QUEUE: &str = "queue.jsonl";
/// 읽을 수 없게 된 대기열을 옮겨 두는 이름 — 하나만, [`KEEP`] 까지 남긴다.
const QUEUE_BAD: &str = "queue.jsonl.bad";
/// 끝나는 창이 대기열에 적지 못하고 남긴 줄들 — `late.<번호>`, 첫 줄은 그때의 허락. 다음에 잠금을 쥔 창이 거둔다([`Queue::gather`]).
const LEFT: &str = "late.";
/// 그 파일의 상한 — 잠금을 쥔 창이 멈춰 있어도 끝없이 쌓이지 않는다.
const LEFT_MAX: usize = 16;
const QUEUE_LOCK: &str = "queue.lock";
const SEND_LOCK: &str = "send.lock";
const STATE: &str = "state.json";
/// 모아도 된다는 허락 — 서버가 모은다고 답했을 때 대기열을 비우고 만드는 번호다. 창은 받은 번호가 지금 것과 같을 때만 적고 보낸다. 모으지 않는다고
/// 들었거나 올리기를 껐으면 이것부터 지운다: 꽉 찬 디스크에서도 되고, 나머지를 버리지 못했거나 도중에 끝났어도 남은 것이 나가지 않는다. 다시 모으게 되면 번호가
/// 달라, 그 전부터 돌던 질문의 것은 들어오지 못한다.
const PASS: &str = "pass";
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
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// 끝날 때 서버의 답을 기다리는 횟수([`PAUSE`] 마다).
const FINISH_TRIES: u32 = 100;

pub(crate) const LIMITS: RequestLimits = RequestLimits {
    timeout: Duration::from_secs(10),
    body_max_bytes: 64 * 1024,
};

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 쥔 잠금. 놓을 때 분명히 푼다 — 닫기만 하면, 명령을 띄우는 사이(fork 와 exec 사이)에 파일을 물려받은 자식이 있는 동안 풀리지 않는다.
pub(crate) struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// 잠근다 — 남이 쥐고 있으면 `None`. 기다리지 않는다.
pub(crate) fn lock(p: &Path) -> Result<Option<Lock>, String> {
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

/// 파일을 지운다 — 지울 수 없으면 글이라도 비운다.
fn empty(p: &Path) -> Result<(), String> {
    let e = match fs::remove_file(p) {
        Err(e) if e.kind() != ErrorKind::NotFound => e,
        _ => return Ok(()),
    };
    if look(p)?.is_some_and(|m| m.is_file())
        && let Ok(f) = OpenOptions::new().write(true).open(p)
        && f.set_len(0).is_ok()
    {
        return Ok(());
    }
    Err(failed("지우지 못했습니다", p, &e))
}

/// 지우지 못한 대기열의 것을 이제 보내지 않는다 — 허락을 없앤다. 그것마저 안 되면 끝난 쉬는 날을 적어 둔다: 다시 모으기 전에 비우게 된다.
pub(crate) fn revoke(dir: &Path) {
    if folder_ok(dir).unwrap_or(false) && empty(&dir.join(PASS)).is_err() {
        let state = State {
            rest: Some((Rest::Refused, 0)),
            ..State::default()
        };
        let _ = state.save(dir);
    }
}

/// 올리기를 켜 둔 동안의 번호. `~/.openmake` 에 있어 증거 폴더를 지워도 남는다. 끄면 지우고, 다시 켜면 새 번호가 된다.
const ON: &str = "evidence-on";

/// 창이 뜰 때 본 번호([`ON`]). 그 뒤에 한 번이라도 껐으면 다시 켜도 같지 않으므로, 이 창은 새로 띄울 때까지 올리지 않는다. 번호를 읽지 못해도
/// 그렇다.
#[derive(Clone)]
pub(crate) struct Turn {
    base: PathBuf,
    mine: Arc<Mutex<Option<String>>>,
}

impl Turn {
    fn read(base: &Path) -> Option<String> {
        let text = read_text(base, ON, 64, false).ok().flatten()?;
        Some(text.trim().to_owned()).filter(|t| !t.is_empty())
    }

    /// 보기만 한다.
    pub(crate) fn look(base: &Path) -> Turn {
        Turn {
            base: base.to_owned(),
            mine: Arc::new(Mutex::new(Turn::read(base))),
        }
    }

    /// 켠 채로 창이 뜬다 — 번호가 없으면 만든다. 끌 때 지우지 못하고 비운 것도 새로 만든다.
    pub(crate) fn on(base: &Path) -> Result<Turn, String> {
        let p = base.join(ON);
        if look(&p)?.is_some_and(|m| m.len() == 0) {
            let _ = fs::remove_file(&p);
        }
        config::ensure_id(base, ON, "올리기 번호", true, || {})?;
        Ok(Turn::look(base))
    }

    /// 사용자가 껐다.
    pub(crate) fn off(base: &Path) -> Result<(), String> {
        empty(&base.join(ON))
    }

    /// 이 창의 번호 — 그 사이 껐으면 `None`.
    fn mine(&self) -> Option<String> {
        let mine = held(&self.mine).clone()?;
        (Turn::read(&self.base)? == mine).then_some(mine)
    }

    fn stop(&self) {
        *held(&self.mine) = None;
    }
}

/// 마지막으로 쓴 지 [`KEEP`] 이 지났는가.
pub(crate) fn outdated(m: &Metadata) -> bool {
    let age = m.modified().ok().and_then(|t| t.elapsed().ok());
    age.is_some_and(|a| a.as_secs() > KEEP.unsigned_abs())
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

/// 질문 하나를 시작할 때 이 PC 의 시계가 서버보다 앞섰던 초 — 그 질문의 것은 이만큼 당긴다. 나중에 잰 값은 쓸 수 없다: 그 사이 시계를 고쳤을 수
/// 있다.
enum Ahead {
    /// 재고 묻는 중 — 그동안 난 것.
    Asking(Vec<EvidenceEvent>),
    /// 쟀고, 서버가 지금 모은다고 답했다 — 그때의 허락([`PASS`]).
    Known(i64, String),
    /// 재지 못했거나 모은다는 답을 듣지 못했다 — 고지를 보기 전이나 수집을 꺼 둔 동안에 시작한 일일 수 있으므로 올리지 않는다.
    Unknown,
}

type Question = Arc<Mutex<Ahead>>;

/// 아직 파일에 적지 못한 줄들.
#[derive(Default)]
struct Late {
    lines: String,
    /// 그 줄들이 났을 때의 허락.
    pass: String,
}

/// 보낼 것들. 여러 창이 함께 쓴다.
#[derive(Clone)]
pub(crate) struct Queue {
    dir: PathBuf,
    turn: Turn,
    /// 지금 도는 질문 — 복사한 것끼리 나눠 갖는다.
    question: Arc<Mutex<Question>>,
    /// 복사한 것끼리 나눠 갖는다.
    late: Arc<Mutex<Late>>,
    /// 지금 쉬는가 — 복사한 것끼리 나눠 갖는다.
    rest: Arc<Mutex<Option<Rest>>>,
}

impl Queue {
    pub(crate) fn new(dir: PathBuf, turn: Turn) -> Queue {
        Queue {
            turn,
            rest: Arc::new(Mutex::new(State::load(&dir).rest(unix_now()))),
            dir,
            question: Arc::new(Mutex::new(Arc::new(Mutex::new(Ahead::Unknown)))),
            late: Arc::default(),
        }
    }

    pub(crate) fn rest(&self) -> Option<Rest> {
        *held(&self.rest)
    }

    fn set_rest(&self, r: Option<Rest>) {
        *held(&self.rest) = r;
    }

    fn late(&self) -> MutexGuard<'_, Late> {
        held(&self.late)
    }

    /// 이 창이 뜬 뒤에 사용자가 올리기를 껐다 — 묻지도 적지도 보내지도 않는다.
    pub(crate) fn turned_off(&self) -> bool {
        self.turn.mine().is_none()
    }

    /// 지금의 허락 — 올리기를 켠 번호로 시작한다. 끄기 전의 것은 지우지 못했어도 허락이 아니다.
    fn pass(&self) -> Option<String> {
        let text = read_text(&self.dir, PASS, 128, false).ok().flatten()?;
        let mine = self.turn.mine()?;
        text.starts_with(&mine).then_some(text)
    }

    /// 버릴 것이 남았는가 — 허락 없는 대기열이 있거나 쉬는 날이 적혀 있다. 쉬는 날은 끝난 뒤에도 다 버릴 때까지 적혀 있으므로, 둘 중 하나만
    /// 되었어도 안다.
    fn owes(&self) -> bool {
        let there = |name: &str| {
            let seen = self.dir.join(name).symlink_metadata();
            !seen.is_err_and(|e| e.kind() == ErrorKind::NotFound)
        };
        State::load(&self.dir).rest.is_some()
            || self.pass().is_none()
                && ([QUEUE, QUEUE_BAD].into_iter().any(there) || !self.left().is_empty())
    }

    /// 이 허락으로 적거나 보내면 안 되는가 — 쉬거나(다른 창이 들었으면 상태 파일에 있다) 그 허락이 없어졌다.
    fn closed(&self, pass: &str) -> bool {
        if self.rest().is_some() {
            return true;
        }
        let state = State::load(&self.dir);
        if let Some(why) = state.rest(unix_now()) {
            self.set_rest(Some(why));
        }
        state.rest.is_some() || self.pass().as_deref() != Some(pass)
    }

    /// 잠금을 잡으면 하고, 남이 쥐고 있으면 `None`. 기다리지 않는다.
    fn once<T>(&self, f: impl FnOnce() -> Result<T, String>) -> Result<Option<T>, String> {
        if self.turned_off() {
            return Err("올리기를 껐습니다".to_owned());
        }
        private_dir(&self.dir)?;
        match lock(&self.dir.join(QUEUE_LOCK))? {
            Some(_held) => f().map(Some),
            None => Ok(None),
        }
    }

    async fn locked<T>(&self, mut f: impl FnMut() -> Result<T, String>) -> Result<T, String> {
        again(|| self.once(&mut f)?.ok_or_else(|| BUSY.to_owned())).await
    }

    /// 대기열의 글 — 읽을 수 없게 망가졌으면(UTF-8 이 아니거나 너무 크다) `None`.
    fn read(&self) -> Result<Option<String>, String> {
        let p = self.dir.join(QUEUE);
        if look(&p)?.is_some_and(|m| m.len() > QUEUE_MAX) {
            return Ok(None);
        }
        let mut raw = Vec::new();
        if let Some(mut f) = open(&p, false, QUEUE_MAX)? {
            f.read_to_end(&mut raw)
                .map_err(|e| failed("파일을 읽지 못했습니다", &p, &e))?;
        }
        Ok(String::from_utf8(raw).ok())
    }

    /// 고치려고 읽는다 — 망가진 것은 옆으로 옮기고 새로 시작한다. 잠금을 쥐고 부른다.
    fn text(&self) -> Result<String, String> {
        if let Some(t) = self.read()? {
            return Ok(t);
        }
        let p = self.dir.join(QUEUE);
        fs::rename(&p, self.dir.join(QUEUE_BAD))
            .map_err(|e| failed("옮기지 못했습니다", &p, &e))?;
        Ok(String::new())
    }

    /// 옮겨 둔 것이 오래됐으면 지운다. 지우지 못한 것은 다음에 다시 본다.
    fn tidy(&self) {
        let bad = self.dir.join(QUEUE_BAD);
        if bad.symlink_metadata().is_ok_and(|m| outdated(&m)) {
            let _ = fs::remove_file(&bad);
        }
    }

    /// 새 질문을 시작한다 — 앞 질문에서 난 것은 앞 질문의 시계로 간다.
    fn begin(&self) -> Question {
        let new = Arc::new(Mutex::new(Ahead::Asking(Vec::new())));
        *held(&self.question) = Arc::clone(&new);
        new
    }

    /// 이 질문의 시계를 쟀고 서버가 지금 모은다고 답했다 — 들고 있던 것을 모은다.
    fn admit(&self, q: &Question, ahead: i64, pass: &str) {
        let mut q = held(q);
        let known = Ahead::Known(ahead, pass.to_owned());
        if let Ahead::Asking(waiting) = std::mem::replace(&mut *q, known) {
            for e in &waiting {
                // 적지 못한 것은 들고 있다가 다음에 적는다.
                let _ = self.add(e, ahead, pass);
            }
        }
    }

    /// 이 질문의 답을 더 기다리지 않는다 — 모은다는 답이 없었으면 들고 있던 것을 버린다.
    fn close(&self, q: &Question) {
        let mut q = held(q);
        if matches!(*q, Ahead::Asking(_)) {
            *q = Ahead::Unknown;
        }
    }

    /// 지금 도는 질문에서 이벤트가 났다. 본작업이 부르므로 기다리지 않는다.
    pub(crate) fn push(&self, e: &EvidenceEvent) -> Result<(), String> {
        let question = Arc::clone(&held(&self.question));
        let mut question = held(&question);
        match &mut *question {
            Ahead::Asking(waiting) => waiting.push(e.clone()),
            Ahead::Known(n, pass) => self.add(e, *n, pass)?,
            Ahead::Unknown => {}
        }
        Ok(())
    }

    /// 때를 `ahead` 초 당겨 더한다 — 쉬거나 허락이 없어졌으면 버린다. 지금 적지 못하면 들고 있다가 다음에 함께 적는다.
    fn add(&self, e: &EvidenceEvent, ahead: i64, pass: &str) -> Result<(), String> {
        if self.closed(pass) {
            return Ok(());
        }
        let at = OffsetDateTime::parse(&e.ts, &Rfc3339).ok();
        let Some(at) = at.and_then(|t| t.checked_sub(time::Duration::seconds(ahead))) else {
            return Ok(());
        };
        let e = EvidenceEvent {
            ts: stamp(at),
            ..e.clone()
        };
        let line = serde_json::to_string(&e).map_err(|e| e.to_string())? + "\n";
        {
            let late = &mut *self.late();
            if late.pass != pass {
                *late = Late {
                    pass: pass.to_owned(),
                    ..Late::default()
                };
            }
            late.lines.push_str(&line);
            if late.lines.len() > LATE_MAX {
                late.lines = newest(&late.lines, LATE_MAX).to_owned();
            }
        }
        self.once(|| self.settle()).map(drop)
    }

    /// 들고 있던 것을 파일에 적는다 — 잠금을 쥐고 부른다. 그 사이 쉬기로 했거나 허락이 없어졌으면 버린다: 비운 대기열에 뒤늦게 적으면 쉰 뒤에
    /// 올라간다.
    fn settle(&self) -> Result<(), String> {
        self.gather()?;
        let Late { lines, pass } = &mut *self.late();
        self.put_down(lines, pass)?;
        lines.clear();
        Ok(())
    }

    /// 다른 창이 남기고 간 파일([`LEFT`])의 이름들.
    fn left(&self) -> Vec<String> {
        let all = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        all.filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| name.starts_with(LEFT))
            .collect()
    }

    /// 남기고 간 것을 대기열로 옮긴다. 읽지 못하는 것은 버린다. 잠금을 쥔 채로.
    fn gather(&self) -> Result<(), String> {
        for name in self.left() {
            let text = read_text(&self.dir, &name, LATE_MAX as u64 + 256, false);
            if let Some((pass, lines)) = text
                .ok()
                .flatten()
                .as_deref()
                .and_then(|t| t.split_once('\n'))
            {
                self.put_down(lines, pass)?;
            }
            empty(&self.dir.join(&name))?;
        }
        Ok(())
    }

    /// 끝날 때까지 잠금을 못 잡았다 — 이 창만의 파일에 남긴다. 그 사이 허락이 없어졌으면 버린다.
    fn leave(&self) {
        let Late { lines, pass } = &*self.late();
        if self.turned_off() || self.closed(pass) || self.left().len() >= LEFT_MAX {
            return;
        }
        if let Ok(id) = uuid_v4() {
            let _ = replace(
                &self.dir,
                &format!("{LEFT}{id}"),
                &format!("{pass}\n{lines}"),
            );
        }
    }

    /// 줄들을 대기열 끝에 적는다 — 그것이 났을 때의 허락이 이제 없으면 적지 않는다. 잠금을 쥔 채로.
    fn put_down(&self, lines: &str, pass: &str) -> Result<(), String> {
        if lines.is_empty() || self.closed(pass) {
            return Ok(());
        }
        let p = self.dir.join(QUEUE);
        let len = look(&p)?.map_or(0, |m| m.len());
        if len + lines.len() as u64 > QUEUE_MAX {
            // 넘을 때마다 통째로 다시 쓰지 않게 조금 넉넉히 비운다.
            let text = self.text()?;
            replace(&self.dir, QUEUE, newest(&text, QUEUE_MAX as usize / 4 * 3))?;
        }
        append_to(&p, lines, QUEUE_MAX)
    }

    /// 이 PC 에 있는 것 — 보기만 한다.
    pub(crate) fn peek(&self) -> Waiting {
        let text = self.read().ok().flatten();
        Waiting {
            count: text.map_or(0, |t| t.lines().count()),
            stuck: self.owes(),
            state: State::load(&self.dir),
        }
    }

    /// 앞의 `max` 개 — 줄과 이벤트. `there` 는 서버의 지금이다. 오래된 것과 깨진 줄, 시작한 때를 알 수 없는 줄은 여기서 버린다.
    async fn first(
        &self,
        pass: &str,
        there: i64,
        max: usize,
    ) -> Result<Vec<(String, EvidenceEvent)>, String> {
        let ready = |line: &str| {
            let e: EvidenceEvent = serde_json::from_str(line).ok()?;
            let at = OffsetDateTime::parse(&e.ts, &Rfc3339).ok()?;
            let took = e.detail.get("seconds").and_then(Value::as_u64)?;
            (at.unix_timestamp() >= there - KEEP && took <= SECONDS_MAX).then_some(e)
        };
        self.locked(|| {
            self.settle()?;
            // 그 사이 다른 창이 모으지 않는다고 들었거나 사용자가 올리기를 껐다.
            if self.closed(pass) {
                return Ok(Vec::new());
            }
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

    /// 버릴 것이 남았으면 버린다. 잠금을 쥐고 다시 본다 — 그 사이 다른 창이 비우고, 모은다는 답을 듣고 새로 적었으면 그것은 버리지 않는다.
    async fn clear(&self, clock: impl Fn() -> i64) -> Result<(), String> {
        if !self.owes() {
            return Ok(());
        }
        let wipe = || {
            if self.owes() {
                self.wipe(&clock)
            } else {
                Ok(())
            }
        };
        self.locked(wipe).await
    }

    /// 읽을 수 없어 옮겨 둔 것까지 모두 버린다. 허락이 먼저고, 하나를 버리지 못해도 나머지는 버린다. 끝난 쉬는 날은 다 버린 뒤에 지운다.
    fn wipe(&self, clock: impl Fn() -> i64) -> Result<(), String> {
        self.late().lines.clear();
        let mut names = self.left();
        names.extend([PASS, QUEUE, QUEUE_BAD].map(str::to_owned));
        // 하나를 못 지워도 나머지는 지운다.
        let gone: Vec<_> = names.iter().map(|n| empty(&self.dir.join(n))).collect();
        gone.into_iter().collect::<Result<(), _>>()?;
        let state = State::load(&self.dir);
        if state.rest.is_some() && state.rest(clock()).is_none() {
            let state = State {
                rest: None,
                ..state
            };
            state.save(&self.dir)?;
        }
        Ok(())
    }

    /// 서버가 모은다고 답했다 — 지금의 허락을 얻는다. 없으면 모두 버리고 새로 만든다. 그 사이 다른 창이 모으지 않는다고 들었으면 `None` 이다: 어느
    /// 답이 나중 것인지 알 수 없다.
    async fn permit(&self, clock: impl Fn() -> i64) -> Result<Option<String>, String> {
        // 쉬는 날을 먼저 본다 — 듣는 쪽은 그것을 적고 나서 허락을 지운다.
        let now = || match State::load(&self.dir).rest {
            Some(_) => None,
            None => self.pass(),
        };
        if let Some(pass) = now() {
            return Ok(Some(pass));
        }
        self.locked(|| {
            let rest = State::load(&self.dir).rest(clock());
            if rest.is_some() {
                self.set_rest(rest);
                return Ok(None);
            }
            if let Some(pass) = now() {
                return Ok(Some(pass));
            }
            self.wipe(&clock)?;
            let Some(mine) = self.turn.mine() else {
                return Ok(None);
            };
            let pass = format!("{mine}.{}", uuid_v4()?);
            replace(&self.dir, PASS, &pass)?;
            Ok(Some(pass))
        })
        .await
        // 잠금을 못 잡았어도, 쥔 창이 그 사이 적은 허락이 있으면 그것을 쓴다.
        .or_else(|why| now().map(Some).ok_or(why))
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

/// 프로그램이 끝난다 — 들고 있던 것이 있을 때만 적어 보고, 막혀 있으면 조금 기다리다 따로 남긴다.
impl Drop for Queue {
    fn drop(&mut self) {
        // 복사한 것이 남았으면 그쪽이 적는다.
        if Arc::strong_count(&self.late) > 1 {
            return;
        }
        for _ in 0..20 {
            if self.late().lines.is_empty() {
                return;
            }
            if matches!(self.once(|| self.settle()), Ok(Some(()))) {
                return;
            }
            std::thread::sleep(PAUSE);
        }
        self.leave();
    }
}

/// 대기열을 본 것([`Queue::peek`]).
#[derive(Default)]
pub(crate) struct Waiting {
    pub(crate) count: usize,
    /// 버릴 것이 남아 있다([`Queue::owes`]).
    pub(crate) stuck: bool,
    pub(crate) state: State,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct State {
    pub(crate) wait: Backoff,
    /// 마지막으로 받아들여진 때(초, UNIX).
    pub(crate) sent_at: Option<i64>,
    /// 쉬는 까닭과 끝나는 때(초, UNIX).
    pub(crate) rest: Option<(Rest, i64)>,
}

impl State {
    fn load(dir: &Path) -> State {
        let text = read_text(dir, STATE, 4096, false).ok().flatten();
        let v: Value = text
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let why = match v["collecting"].as_bool() {
            Some(false) => Rest::NotCollecting,
            _ => Rest::Refused,
        };
        State {
            wait: Backoff::from_json(&v["wait"]),
            sent_at: v["sent_at"].as_i64(),
            rest: v["rest_until"].as_i64().map(|until| (why, until)),
        }
    }

    fn save(self, dir: &Path) -> Result<(), String> {
        let mut v = json!({
            "wait": self.wait.json(), "sent_at": self.sent_at,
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
        (1..=REST)
            .contains(&until.saturating_sub(now))
            .then_some(why)
    }

    /// 보낸 답을 반영한다. 이미 적힌 쉬는 날은 두고 — 다 버린 뒤에 지운다([`Queue::wipe`]).
    fn after(self, sent: &Result<EvidenceReceipt, ApiError>, now: i64) -> State {
        match sent {
            Ok(r) => State {
                wait: Backoff::default(),
                sent_at: (r.accepted > 0).then_some(now).or(self.sent_at),
                rest: Rest::told(r).map(|why| (why, now + REST)).or(self.rest),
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
    /// 더 올리지 않게 된 것을 알렸다.
    told: AtomicBool,
}

impl Uploader {
    pub(crate) fn new(queue: Queue, client: ApiClient) -> Uploader {
        Uploader {
            queue,
            client,
            told: AtomicBool::new(false),
        }
    }

    /// 이 창은 새로 띄울 때까지 더 올리지 않는다.
    pub(crate) fn stop(&self) {
        self.queue.turn.stop();
    }

    /// 올리지 않게 된 것을 아직 알리지 않았다 — 한 번만 참이다.
    pub(crate) fn untold(&self) -> bool {
        !self.told.swap(true, Ordering::Relaxed)
    }

    /// 질문을 시작한다 — 뒤에서 시계를 재고 모으는지 묻고, 앞에서 모은 것을 올린다. 올리는 도중에 프로그램이 끝나면 다음에 다시 보낸다.
    pub(crate) fn start(self: &Arc<Uploader>, began: Began) {
        let question = self.queue.begin();
        let me = Arc::clone(self);
        // 잃는 것은 이번 기회뿐이다 — 까닭은 알리지 않는다.
        tokio::spawn(async move { me.round(&question, began, unix_now).await.ok() });
    }

    /// 프로그램이 끝난다 — 이번 질문의 것이 서버의 답을 기다리고 있으면 조금 기다린다. 답 없이 끝나면 버려진다.
    pub(crate) async fn finish(&self) {
        for _ in 0..FINISH_TRIES {
            let question = Arc::clone(&held(&self.queue.question));
            if !matches!(&*held(&question), Ahead::Asking(waiting) if !waiting.is_empty()) {
                return;
            }
            tokio::time::sleep(PAUSE).await;
        }
    }

    /// 질문을 시작할 때 이 PC 의 시계가 서버보다 앞섰던 초(늦으면 0)와, 서버의 지금. 서버의 시각은 초까지고 답이 오는 데도 시간이 들어, 모자라지
    /// 않게 올려 잡는다 — 맞는 시계도 1~2초 앞선 것으로 나온다. 묻는 사이에 시계를 고쳤어도 시작할 때의 것을 잰다.
    async fn measure(&self, began: Began, clock: impl Fn() -> i64) -> Option<(i64, i64)> {
        let date = self.client.server_date().await.ok()?;
        let there = OffsetDateTime::parse(&date, &Rfc2822).ok()?;
        let there = there.unix_timestamp();
        Some(((clock().max(began.now()) + 1 - there).max(0), there))
    }

    /// 이 사용자의 신호를 지금 모으는지 이벤트 없이 묻는다 — 모으지 않으면 그 까닭이다.
    async fn ask(&self) -> Result<Option<Rest>, ApiError> {
        match self.client.collection().await {
            Ok(c) if c.collecting => Ok(None),
            Ok(c) if c.active => Ok(Some(Rest::NotCollecting)),
            Ok(_) => Ok(Some(Rest::Refused)),
            // 이 길로는 API 키를 받지 않는 옛 서버다.
            Err(e) if matches!(e.status(), Some(401 | 404)) => {
                let told = self.client.ask_collecting(VERSION).await?;
                Ok(Rest::told(&told))
            }
            Err(e) => Err(e),
        }
    }

    /// 서버의 답을 상태에 적고, 모으지 않는다는 것이면 모아 둔 것을 버린다. 잠금 안에서 읽고 적는다 — 그 사이 다른 창이 적은 쉬는 날을 덮어쓰지 않는다.
    async fn heard(
        &self,
        told: impl Fn(State) -> State,
        clock: impl Fn() -> i64,
    ) -> Result<(), String> {
        let q = &self.queue;
        let put = || told(State::load(&q.dir)).save(&q.dir);
        let Some((why, _)) = told(State::default()).rest else {
            return q.locked(put).await;
        };
        let stop = || {
            let kept = put();
            q.wipe(&clock).and(kept)
        };
        // 남이 잠금을 쥐고 있으면 그냥 먼저 한다 — 기다리는 사이 프로그램이 끝나도 들은 것이 남는다. 적고 보내는 쪽이 쉬는 날과 허락을 다시 보므로
        // 그래도 되고, 쥔 쪽이 되돌려 놓은 것은 잠금을 잡고 다시 지운다.
        let done = matches!(q.once(stop), Ok(Some(())));
        let at_once = if done { Ok(()) } else { stop() };
        // 이제부터는 이 PC 에도 쌓지 않는다. 적기 전에 알리면 더 기다릴 것이 없다고 보고 프로그램이 끝날 수 있다.
        q.set_rest(Some(why));
        match done {
            true => at_once,
            false => q.locked(stop).await.or(at_once),
        }
    }

    async fn round(
        &self,
        question: &Question,
        began: Began,
        clock: impl Fn() -> i64,
    ) -> Result<(), String> {
        let done = self.ask_and_send(question, began, clock).await;
        self.queue.close(question);
        done
    }

    async fn ask_and_send(
        &self,
        question: &Question,
        began: Began,
        clock: impl Fn() -> i64,
    ) -> Result<(), String> {
        let dir = &self.queue.dir;
        self.queue.tidy();
        // 다른 창이 들은 것도 여기서 안다.
        let state = State::load(dir);
        let now = clock();
        self.queue.set_rest(state.rest(now));
        // 앞에서 다 버리지 못했으면 그것부터다. 못 버리면 묻지도 보내지도 않는다.
        self.queue.clear(&clock).await?;
        // 쉬거나 물러난 동안에는 묻지 않는다.
        if state.rest(now).is_some() || !state.wait.due(now) {
            return Ok(());
        }
        // 서버에 닿지 않는다.
        let Some((ahead, there)) = self.measure(began, &clock).await else {
            return Ok(());
        };
        // 끄면서 지운 폴더를 다시 만들지 않는다.
        if self.queue.turned_off() {
            return Ok(());
        }
        private_dir(dir)?;
        // 한 창만 올린다. 남이 올리는 중이면 기다리기 전에 묻는다 — 끝날 때는 답을 조금만 기다린다.
        let sole = || lock(&dir.join(SEND_LOCK))?.ok_or_else(|| BUSY.to_owned());
        let first = sole();
        // 모아 둔 것이 없어도 묻는다 — 모으지 않으면 이 질문의 것부터 쌓지 않는다.
        match self.ask().await {
            Ok(None) => {}
            Ok(Some(why)) => {
                let rest = Some((why, clock() + REST));
                return self.heard(|s| State { rest, ..s }, &clock).await;
            }
            Err(e) => {
                let e = Err(e);
                return self.heard(|s| s.after(&e, now), &clock).await;
            }
        }
        let Some(pass) = self.queue.permit(&clock).await? else {
            return Ok(());
        };
        self.queue.admit(question, ahead, &pass);
        let _sole = match first {
            Ok(l) => l,
            Err(_) => again(sole).await?,
        };
        // 그 사이 다른 창이 물러나기로 했을 수 있다.
        if !State::load(dir).wait.due(now) {
            return Ok(());
        }
        for _ in 0..BATCHES_MAX {
            let batch = self.queue.first(&pass, there, BATCH_MAX).await?;
            if batch.is_empty() {
                break;
            }
            let (lines, events): (HashSet<String>, Vec<EvidenceEvent>) = batch.into_iter().unzip();
            let sent = self.client.send_evidence(VERSION, &events).await;
            // 받지 않을 줄은 지우므로 물러날 까닭이 없다.
            let bad = sent.as_ref().is_err_and(refused);
            let noted = match bad {
                true => Ok(()),
                false => self.heard(|s| s.after(&sent, now), &clock).await,
            };
            // 적지 못했어도 보낸 것은 지운다 — 안 지우면 다음에 또 보낸다.
            if bad || sent.is_ok() {
                self.queue.remove(&lines).await?;
            }
            noted?;
            if sent.is_err() && !bad {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "upload_tests.rs"]
mod tests;
