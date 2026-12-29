//! 새 판을 어디에, 언제 묻나.
//!
//! OpenMake 서버를 쓰면 그 서버에만 묻는다 — 답하지 않아도 공개 릴리스로 넘어가지 않는다. 서버를 쓰지 않으면 공개 릴리스에 묻는데, 메뉴에서
//! 고를 때와, 날마다의 확인을 사용자가 허락한 뒤에만 요청이 나간다.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::{Controller, Shell, UPDATE_LOOK, due};
use crate::chat::model::NewVersion;
use crate::dialog::{Message, Then};
use crate::identity::DEFAULT_SERVER;
use crate::key;
use crate::l10n::Text;
use crate::menu::Update;
use crate::settings::Settings;
use crate::update::Feed;

/// 공개 릴리스를 날마다 확인하는 일.
#[derive(Debug, Default)]
pub(super) struct Daily {
    /// `None` 이면 아직 답하지 않았다.
    allowed: Option<bool>,
    /// 마지막으로 물은 때 — 앱을 다시 켜도 이어진다. 닿지 못했으면 [`UPDATE_LOOK`] 뒤에 다시 물을 만큼 당겨 적는다.
    asked_at: Option<SystemTime>,
    /// 이번 실행에서 허락을 물었다 — 답 없이 창이 사라져도 되풀이해 묻지 않는다.
    offered: bool,
    /// 이전이 끝나기 전에 메뉴에서 물었다.
    early: bool,
}

impl Daily {
    pub(super) fn new(s: &Settings) -> Daily {
        Daily {
            allowed: s.update_check,
            asked_at: s
                .update_asked_at
                .and_then(|n| UNIX_EPOCH.checked_add(Duration::from_secs(n))),
            ..Daily::default()
        }
    }

    /// 이전이 끝나야 서버를 쓰는지 안다 — 그 전에 메뉴에서 물은 것은 미룬다. 자동 확인은 이전이 끝난 뒤에만 온다.
    pub(super) fn waits(&mut self, migrating: bool) -> bool {
        self.early = migrating;
        migrating
    }

    pub(super) fn waited(&mut self) -> bool {
        std::mem::take(&mut self.early)
    }

    pub(super) fn is_allowed(&self) -> bool {
        self.allowed == Some(true)
    }
}

impl<S: Shell> Controller<S> {
    /// 새 판을 물을 곳. 서버를 쓰는지 아직 모르면(이전이 끝나지 않았거나 보관함을 읽지 못했으면) 서버로 본다.
    ///
    /// 기본 주소는 넣은 것으로 치지 않는다 — 설정 창이 빈 칸을 그 주소로 채워 보이고 저장하므로, 서버를 넣은 적이 없어도 적혀 있다.
    pub(super) fn feed(&self) -> Feed {
        let server = self.model.server();
        if server == DEFAULT_SERVER && !self.model.has_key && self.keys.is_none() {
            Feed::Releases
        } else {
            Feed::Server(server.to_owned())
        }
    }

    /// 대화 창이 말할 새 판. 서명을 확인하지 못한 것은 설치할 수 없어 메뉴에서만 말한다.
    pub(super) fn new_version(&self) -> Option<NewVersion> {
        let (version, fetching) = match self.model.update() {
            Update::Available(v) => (v, false),
            Update::Fetching(v) => (v, true),
            Update::Check | Update::Refused(_) => return None,
        };
        Some(NewVersion {
            version: version.clone(),
            fetching,
        })
    }

    /// 자동 확인을 할 때인가.
    pub(super) fn update_due(&self, now: SystemTime) -> bool {
        match self.feed() {
            Feed::Server(_) => due(self.checked_at, now, self.update_every),
            Feed::Releases => {
                self.daily.is_allowed() && due(self.daily.asked_at, now, self.update_every)
            }
        }
    }

    /// 공개 릴리스에 묻기 바로 앞 — 답이 무엇이든 하루를 기다리므로 먼저 적는다.
    pub(super) fn asks_releases(&mut self) {
        self.asked_releases(SystemTime::now());
    }

    /// 공개 릴리스에 닿지 못했다. 하루를 기다리면 늘 인터넷 없이 켜는 사람은 새 판을 끝내 모른다.
    pub(super) fn missed_releases(&mut self) {
        let now = SystemTime::now();
        let early = self.update_every.saturating_sub(UPDATE_LOOK);
        self.asked_releases(now.checked_sub(early).unwrap_or(now));
        // 물을 때를 보는 것이 조금 일러 한 번을 거르지 않게 함께 센다.
        self.update_at = Some(Instant::now() + self.update_every.min(UPDATE_LOOK));
    }

    fn asked_releases(&mut self, at: SystemTime) {
        self.daily.asked_at = Some(at);
        if let Ok(t) = at.duration_since(UNIX_EPOCH) {
            self.settings.save_update_asked_at(t.as_secs());
        }
    }

    /// 답을 하나 마쳤다. 서버 없이 쓰는 사람이 창을 보고 있으면 날마다 확인해도 되는지 한 번 묻는다. 다른 일을 하는 중이면 다음 답까지 미룬다.
    pub(super) fn offer_daily(&mut self, away: bool) {
        if away
            || self.daily.offered
            || self.daily.allowed.is_some()
            || self.model.is_stopping()
            || self.feed() != Feed::Releases
        {
            return;
        }
        self.daily.offered = true;
        self.model.show(Message {
            title: Text::key(key!("update.daily.title")),
            body: Text::key(key!("update.daily.body")),
            buttons: vec![
                Text::key(key!("update.daily.yes")),
                Text::key(key!("update.daily.no")),
            ],
            then: Then::Daily,
        });
    }

    pub(super) fn daily_answered(&mut self, yes: bool) {
        self.allow_daily(yes, Instant::now());
        self.shell.settings_changed();
    }

    /// 설정 창에서 저장했다. 사용자가 고르지 않았거나 지금과 같으면 그대로 둔다 — 답하지 않은 것은 답하지 않은 채로 남는다.
    pub(super) fn save_daily(&mut self, picked: Option<bool>, now: Instant) {
        if let Some(on) = picked
            && on != self.daily.is_allowed()
        {
            self.model.drop_messages(|t| *t == Then::Daily);
            self.allow_daily(on, now + self.update_delay);
        }
    }

    fn allow_daily(&mut self, on: bool, at: Instant) {
        self.daily.allowed = Some(on);
        self.settings.save_update_check(on);
        if on && self.update_at.is_some() {
            self.update_at = Some(at);
        }
    }
}
