//! 서버의 지침 받기(RSI) — 설정(`rsi.inject_guidance`)이 켰을 때만. 받은 것은 `~/.openmake/guidance.json` 에 두고, 지금 쓸 것만 골라 시스템
//! 프롬프트의 자리([`GuidanceSlot`])에 넣는다. 받지 못해도 알리지 않고 물러난다.
//!
//! 서버가 끄면(`kill_switch`) 가진 것을 버리고, 도는 중인 질문에서도 다음 모델 호출부터 뺀다. 끄라는 말을 들을 수 없는 동안을 줄이려고 질문마다
//! 확인하고, 도는 동안에도 1분마다 확인하고, 하루 넘게 확인하지 못한 것은 쓰지 않는다.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use omk_agent::{Guidance, GuidanceSlot};
use omk_api::rsi::{self, GuidanceItem, SURFACE, ScopeType};
use omk_api::{ApiClient, ApiError, RequestLimits};
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::task::AbortHandle;

use crate::backoff::{Backoff, DAY, MINUTE};
use crate::config::Config;
use crate::out;
use crate::private_file::{read_text, replace};

const FILE: &str = "guidance.json";
const FILE_MAX: u64 = 512 * 1024;
/// 이 안에 확인했으면 다시 묻지 않는다(초).
const FRESH: i64 = MINUTE;
/// 이만큼 확인하지 못했으면 쓰지 않는다(초).
const STALE: i64 = DAY;
/// 질문이 도는 동안 다시 확인하는 간격.
const WATCH: Duration = Duration::from_secs(MINUTE as u64);
/// 질문을 시작할 때 기다리는 상한 — 넘으면 가진 것으로 시작하고, 답이 오면 그때 바꾼다.
const WAIT: Duration = Duration::from_secs(2);
const LIMITS: RequestLimits = RequestLimits {
    timeout: Duration::from_secs(10),
    body_max_bytes: 256 * 1024,
};

fn unix_now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

/// 받아 둔 것 — 한 서버의 한 에이전트·모델 것 하나만 둔다.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Cache {
    server: String,
    pub(crate) agent: String,
    pub(crate) model: String,
    pub(crate) revision: Option<String>,
    items: Vec<GuidanceItem>,
    /// 서버가 껐다.
    pub(crate) killed: bool,
    /// 마지막으로 서버가 답한 때(초, UNIX).
    pub(crate) synced_at: Option<i64>,
    pub(crate) wait: Backoff,
}

/// 서버가 이 기능이나 이 사용자를 받지 않는다 — 가진 것도 쓰지 않는다.
fn gone(e: &ApiError) -> bool {
    matches!(e.status(), Some(401 | 403 | 404 | 501))
}

impl Cache {
    fn empty(server: &str) -> Cache {
        Cache {
            server: server.to_owned(),
            ..Cache::default()
        }
    }

    /// 다른 서버의 것이거나 읽지 못하면 빈 것이다.
    pub(crate) fn load(dir: &Path, server: &str) -> Cache {
        let text = read_text(dir, FILE, FILE_MAX, true).ok().flatten();
        let v: Value = text
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        if v["server"].as_str() != Some(server) {
            return Cache::empty(server);
        }
        let word = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
        Cache {
            server: server.to_owned(),
            agent: word("agent"),
            model: word("model"),
            revision: v["revision"].as_str().map(str::to_owned),
            items: serde_json::from_value(v["items"].clone()).unwrap_or_default(),
            killed: v["killed"].as_bool().unwrap_or(true),
            synced_at: v["synced_at"].as_i64(),
            wait: Backoff::from_json(&v["wait"]),
        }
    }

    fn save(&self, dir: &Path) -> Result<(), String> {
        let v = json!({
            "server": self.server, "agent": self.agent, "model": self.model,
            "revision": self.revision, "items": self.items, "killed": self.killed,
            "synced_at": self.synced_at, "wait": self.wait.json(),
        });
        replace(dir, FILE, &v.to_string())
    }

    fn drop_items(&mut self) {
        self.items.clear();
        self.revision = None;
    }

    fn due(&self, now: i64) -> bool {
        let fresh = |t| (0..FRESH).contains(&(now - t));
        self.wait.due(now) && !self.synced_at.is_some_and(fresh)
    }

    /// 서버의 답을 반영한다.
    fn learn(&mut self, got: Result<Option<rsi::Guidance>, ApiError>, now: i64) {
        match got {
            Err(e) => {
                self.wait = self.wait.after(&e, now);
                if gone(&e) {
                    self.drop_items();
                }
                return;
            }
            Ok(None) => {}
            Ok(Some(g)) => {
                self.killed = g.kill_switch;
                self.drop_items();
                if !g.kill_switch {
                    self.revision = Some(g.revision);
                    self.items = g.items;
                }
            }
        }
        self.synced_at = Some(now);
        self.wait = Backoff::default();
    }

    /// 지금 쓸 항목 — 기한이 남았고 대상이 맞는 것. `repo` 는 증거에 적는 작업 폴더의 해시다.
    pub(crate) fn usable(&self, repo: Option<&str>, now: i64) -> Vec<&GuidanceItem> {
        let known = |t| (0..=STALE).contains(&(now - t));
        if self.killed || !self.synced_at.is_some_and(known) {
            return Vec::new();
        }
        let live = |i: &&GuidanceItem| {
            OffsetDateTime::parse(&i.expires_at, &Rfc3339).is_ok_and(|t| t.unix_timestamp() > now)
        };
        // 서버가 이미 골랐겠지만, 다른 대상의 것을 잘못 받아도 쓰지 않는다.
        let mine = |i: &&GuidanceItem| match i.scope.kind {
            ScopeType::Agent => i.scope.id == self.agent,
            ScopeType::Model => i.scope.id == self.model,
            ScopeType::Repo => repo == Some(i.scope.id.as_str()),
            ScopeType::TaskType => i.scope.id == SURFACE,
        };
        self.items.iter().filter(live).filter(mine).collect()
    }

    /// 시스템 프롬프트에 넣을 한 벌.
    pub(crate) fn chosen(&self, repo: Option<&str>, now: i64) -> Option<Guidance> {
        let items = self.usable(repo, now);
        let items = items.iter().map(|i| (i.id.as_str(), i.text.as_str()));
        Guidance::new(self.revision.as_deref()?, items)
    }
}

/// 질문이 도는 동안 서버를 다시 본다 — 버리면 멈춘다.
pub(crate) struct Watch(AbortHandle);

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) struct Advisor {
    dir: PathBuf,
    client: ApiClient,
    repo: Option<String>,
    slot: GuidanceSlot,
    cache: Mutex<Cache>,
    /// 한 번에 하나만 묻는다.
    asking: tokio::sync::Mutex<()>,
    /// 마지막으로 사용자에게 알린 것.
    told: Mutex<Option<Arc<Guidance>>>,
}

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Advisor {
    /// `dir` 은 `~/.openmake`, `repo` 는 증거를 쌓을 때만 있다.
    pub(crate) fn new(dir: &Path, cfg: &Config, repo: Option<String>) -> Result<Advisor, String> {
        Ok(Advisor {
            dir: dir.to_owned(),
            client: cfg.client_with(LIMITS)?,
            repo,
            slot: GuidanceSlot::default(),
            cache: Mutex::new(Cache::load(dir, &cfg.server_url)),
            asking: tokio::sync::Mutex::default(),
            told: Mutex::default(),
        })
    }

    pub(crate) fn slot(&self) -> GuidanceSlot {
        self.slot.clone()
    }

    /// 질문을 시작한다 — 확인할 때가 됐으면 묻되 [`WAIT`] 까지만 기다린다.
    pub(crate) async fn ready(self: &Arc<Advisor>, agent: &str, model: &str) -> Watch {
        self.aim(agent, model);
        let me = Arc::clone(self);
        let first = tokio::spawn(async move { me.sync(unix_now()).await });
        // 넘겨도 그 일은 뒤에서 이어지고, 답이 오면 자리를 바꾼다.
        if tokio::time::timeout(WAIT, first).await.is_err() {
            self.slow(unix_now());
        }
        self.apply(unix_now());
        self.tell();
        let me = Arc::clone(self);
        let watch = tokio::spawn(async move {
            loop {
                tokio::time::sleep(WATCH).await;
                me.sync(unix_now()).await;
                // 받지 못했어도 그 사이 기한이 지난 것은 뺀다.
                me.apply(unix_now());
            }
        });
        Watch(watch.abort_handle())
    }

    /// 에이전트나 모델이 바뀌면 앞의 것은 쓰지 않는다.
    fn aim(&self, agent: &str, model: &str) {
        let mut c = held(&self.cache);
        if c.agent != agent || c.model != model {
            *c = Cache {
                agent: agent.to_owned(),
                model: model.to_owned(),
                wait: c.wait,
                ..Cache::empty(&c.server)
            };
        }
    }

    /// 답이 늦다 — 먼저 물러난다고 적는다. 한 번 묻고 끝나는 프로그램은 답을 듣지 못하고 끝나, 적지 않으면 질문마다 기다린다.
    fn slow(&self, now: i64) {
        let mut c = held(&self.cache);
        c.wait = c.wait.after(&ApiError::Timeout, now);
        let _ = c.save(&self.dir);
    }

    async fn sync(&self, now: i64) {
        let Ok(_one) = self.asking.try_lock() else {
            return;
        };
        let (agent, model, known) = {
            let c = held(&self.cache);
            if !c.due(now) {
                return;
            }
            (c.agent.clone(), c.model.clone(), c.revision.clone())
        };
        let got = self.client.guidance(&agent, &model, known.as_deref()).await;
        {
            let mut c = held(&self.cache);
            // 묻는 동안 모델을 바꿨으면 이 답은 쓸 곳이 없다 — 끄라는 말만 듣는다.
            let killed = matches!(&got, Ok(Some(g)) if g.kill_switch);
            if !killed && (c.agent != agent || c.model != model) {
                return;
            }
            c.learn(got, now);
            // 두지 못하면 다음 실행이 다시 받을 뿐이다.
            let _ = c.save(&self.dir);
        }
        self.apply(now);
    }

    fn apply(&self, now: i64) {
        let chosen = held(&self.cache).chosen(self.repo.as_deref(), now);
        self.slot.set(chosen);
    }

    /// 넣는 지침이 바뀌었으면 한 번 알린다.
    fn tell(&self) {
        let now = self.slot.get();
        let mut told = held(&self.told);
        if let Some(g) = now.as_ref().filter(|_| *told != now) {
            out::err(&format!(
                "서버가 준 지침 {}개를 참고로 넣습니다(보기: openmake-code agent rsi).",
                g.notes().count()
            ));
        }
        *told = now;
    }
}

#[cfg(test)]
#[path = "guidance_tests.rs"]
mod tests;
