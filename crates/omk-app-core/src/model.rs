//! 앱의 상태기계 — 호스트 세대, 폴더, 확인 대기, 종료 순서. 입출력이 없다: 메서드가 상태를 바꾸고 할 일([`Effect`])을 쌓으면
//! [`crate::controller`] 가 꺼내 실행한다. 시각은 인자로 받는다. 규칙은 0.7.2 `HelperManager` 와 같다.
//!
//! - 호스트는 시작마다 새 세대다. 지금 세대의 이벤트만 상태를 바꾸고, 옛 세대는 끝났다는 것만 센다.
//! - 다시 띄우기는 끄는 호스트(와 그가 띄운 Chrome)가 끝난 뒤에 한다. [`STOP_LIMIT`] 을 넘기면 그냥 띄운다 — 옛 호스트가 잠금을 쥐었으면 새
//!   호스트가 잠금을 기다린다.
//! - 앱 종료·업데이트는 모든 호스트의 끝을 기다린다(같은 상한). 그동안 새 호스트를 띄우지 않는다.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use omk_bridge_conn::endpoints::{is_plain_remote_http, normalize_server_address};
use omk_bridge_host::command::Command;
use omk_bridge_host::event::Event;

use crate::dialog::{
    Answer, Ask, Asker, Button, Confirm, Dialogs, Exec, Hide, Kind, Message, Outcome, Seat, Then,
};
use crate::identity::DEFAULT_SERVER;
use crate::key;
use crate::l10n::{Strings, Text};
use crate::notice::{self, Notice};
use crate::settings::Settings;
use crate::{menu, status};

/// 끄는 호스트를 기다리는 상한 — 호스트 종료의 최악(Chrome 정리 포함 약 9초)에 여유를 더한 값.
pub const STOP_LIMIT: Duration = Duration::from_secs(12);

/// 모든 호스트가 끝난 뒤 할 일.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    Quit,
    Update,
}

#[derive(Debug, PartialEq)]
pub enum Effect {
    /// 호스트를 띄운다. 키는 부르는 쪽이 붙인다.
    StartHost {
        generation: u64,
        server: String,
        browser_enabled: bool,
        allow_insecure_http: bool,
    },
    Send(u64, Command),
    /// 대화가 물은 것의 답 — 물은 번호와 함께.
    ChatAnswer(u64, Answer),
    /// 대화의 엔진을 끝낸다. 끝나면 [`Model::chat_ended`].
    StopChat,
    SaveFolders(Vec<String>),
    /// 메뉴를 다시 그린다.
    Menu,
    /// 보일 창이 바뀌었다(없어진 것 포함).
    Dialog,
    Notify(Notice),
    RemoveNotice(String),
    /// 작업 끝·승인 대기 — 작업 창이 보이면 다시 읽는다.
    TasksSignal,
    /// 안내 창에서 첫 단추를 눌렀다.
    Accepted(Then),
    /// 거절을 적어 두는 물음에서 거절했다.
    Declined(Then),
    /// 기다리던 호스트들과 대화의 엔진이 끝났다(또는 상한을 넘겼다).
    Stopped(After),
}

/// 지금 서버로 가는 길의 암호화.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    /// 암호화됐거나 이 PC 안이다.
    Safe,
    /// 암호화 없이 이 PC 밖으로 간다 — 키를 보내지 않는다.
    Refused,
    /// 위와 같지만 사용자가 이 서버를 허용했다.
    Allowed,
}

struct Restart {
    retiring: BTreeSet<u64>,
    deadline: Instant,
}

pub struct Model {
    server: String,
    insecure_server: String,
    folders: Vec<String>,
    pub browser_enabled: bool,
    pub has_key: bool,
    status: Text,
    connected: Vec<String>,
    root_status: BTreeMap<String, Text>,
    auth_closed: BTreeSet<String>,
    auto_approve: usize,
    blocked: bool,
    user_control: bool,
    web_url: Option<String>,
    host: Option<u64>,
    generation: u64,
    /// 끝났다고 알리지 않은 호스트들(지금 것과 끄는 중인 것).
    live: BTreeSet<u64>,
    restart: Option<Restart>,
    stopping: Option<(After, Instant)>,
    /// 새 호스트를 띄우지 않는다 — 종료·업데이트 정리 중이거나 첫 실행 이전이 막혔다.
    closed: bool,
    /// 종료가 시작됐다 — 되돌리지 않는다.
    quit: bool,
    dialogs: Dialogs,
    /// 대화의 엔진이 떠 있다.
    chat_live: bool,
    chatting: bool,
    update: menu::Update,
    notices: u64,
    effects: Vec<Effect>,
}

impl Model {
    pub fn new(s: Settings, has_key: bool) -> Model {
        Model {
            server: s.server,
            insecure_server: s.insecure_server,
            folders: s.folders,
            browser_enabled: s.browser_enabled,
            has_key,
            status: Text::key(key!("status.idle")),
            connected: Vec::new(),
            root_status: BTreeMap::new(),
            auth_closed: BTreeSet::new(),
            auto_approve: 0,
            blocked: false,
            user_control: false,
            web_url: None,
            host: None,
            generation: 0,
            live: BTreeSet::new(),
            restart: None,
            stopping: None,
            closed: false,
            quit: false,
            dialogs: Dialogs::default(),
            chat_live: false,
            chatting: false,
            update: menu::Update::default(),
            notices: 0,
            effects: Vec::new(),
        }
    }

    /// 첫 실행 이전 뒤 다시 읽은 설정.
    pub fn load(&mut self, s: Settings, has_key: bool) {
        self.server = s.server;
        self.insecure_server = s.insecure_server;
        self.folders = s.folders;
        self.browser_enabled = s.browser_enabled;
        self.has_key = has_key;
        self.redraw();
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    fn push(&mut self, e: Effect) {
        self.effects.push(e);
    }

    fn redraw(&mut self) {
        if !self.effects.contains(&Effect::Menu) {
            self.push(Effect::Menu);
        }
    }

    // ── 읽기 ──

    /// 쓰는 서버 주소(비워 두면 기본 주소).
    pub fn server(&self) -> &str {
        if self.server.is_empty() {
            DEFAULT_SERVER
        } else {
            &self.server
        }
    }

    pub fn wire(&self) -> Wire {
        let server = self.server();
        if !is_plain_remote_http(server) {
            Wire::Safe
        } else if normalize_server_address(server)
            == normalize_server_address(&self.insecure_server)
        {
            Wire::Allowed
        } else {
            Wire::Refused
        }
    }

    /// 브라우저로 여는 주소 — 호스트가 알려 주기 전에는 `None`.
    pub fn known_web_url(&self) -> Option<&str> {
        self.web_url.as_deref()
    }

    pub fn dialogs(&mut self) -> &mut Dialogs {
        &mut self.dialogs
    }

    pub fn menu_state(&self) -> menu::State<'_> {
        menu::State {
            status: &self.status,
            folders: self
                .connected
                .iter()
                .map(|f| (f.as_str(), self.root_status.get(f)))
                .collect(),
            blocked: self.blocked,
            auto_approve: self.auto_approve,
            browser_enabled: self.browser_enabled,
            user_control: self.user_control,
            insecure: self.wire() == Wire::Allowed,
            chatting: self.chatting,
            update: &self.update,
        }
    }

    /// 대화가 여는 중이거나 도는 중인가 — 메뉴에 드러낸다.
    pub fn set_chatting(&mut self, on: bool) {
        if self.chatting != on {
            self.chatting = on;
            self.redraw();
        }
    }

    /// 바뀌었으면 참.
    pub fn set_update(&mut self, u: menu::Update) -> bool {
        let changed = self.update != u;
        if changed {
            self.update = u;
            self.redraw();
        }
        changed
    }

    pub fn update(&self) -> &menu::Update {
        &self.update
    }

    pub fn saved_folders(&self) -> &[String] {
        &self.folders
    }

    /// 다음에 [`Model::tick`] 을 불러야 하는 때.
    pub fn deadline(&self) -> Option<Instant> {
        [
            self.restart.as_ref().map(|r| r.deadline),
            self.stopping.map(|(_, d)| d),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    // ── 폴더 ──

    /// 폴더를 연결한다 — 사용자가 고른 폴더와 지난번 폴더만 여기로 온다.
    pub fn connect(&mut self, folder: &str) {
        let Some(g) = self.ensure_host() else { return };
        if !self.folders.iter().any(|f| f == folder) {
            self.folders.push(folder.to_owned());
            self.save_folders();
        }
        self.push(Effect::Send(g, Command::Connect(folder.to_owned())));
    }

    /// 지난번 폴더들을 다시 연결한다. 키가 없으면 하지 않는다.
    pub fn reconnect(&mut self) {
        if self.has_key {
            for f in self.folders.clone() {
                self.connect(&f);
            }
        }
    }

    /// `same` 은 두 경로가 같은 폴더인가 — 저장된 경로는 사용자가 고른 글자이고 연결된 경로는 realpath 라 글자가 다를 수 있다.
    pub fn disconnect(&mut self, folder: &str, same: impl Fn(&str, &str) -> bool) {
        if let Some(g) = self.host {
            self.push(Effect::Send(
                g,
                Command::Disconnect(Some(folder.to_owned())),
            ));
        }
        self.folders.retain(|f| f != folder && !same(f, folder));
        self.save_folders();
        self.forget(folder);
    }

    pub fn disconnect_all(&mut self) {
        if let Some(g) = self.host {
            self.push(Effect::Send(g, Command::Disconnect(None)));
        }
        self.folders.clear();
        self.save_folders();
        self.forget_all();
        self.withdraw(|a| matches!(a, Asker::Host { .. }));
    }

    fn save_folders(&mut self) {
        let f = self.folders.clone();
        self.push(Effect::SaveFolders(f));
    }

    fn forget(&mut self, folder: &str) {
        self.connected.retain(|f| f != folder);
        self.root_status.remove(folder);
        self.auth_closed.remove(folder);
        self.withdraw(|a| matches!(a, Asker::Host { folder: f, .. } if f == folder));
        self.redraw();
    }

    fn forget_all(&mut self) {
        self.connected.clear();
        self.root_status.clear();
        self.auth_closed.clear();
        self.redraw();
    }

    // ── 호스트에 보내는 일 ──

    pub fn clear_auto_approve(&mut self) {
        self.send(Command::ClearAutoApprove);
    }

    pub fn set_user_control(&mut self, user: bool) {
        self.send(Command::BrowserControl(user));
    }

    pub fn stop_browser(&mut self) {
        self.send(Command::BrowserStop);
    }

    fn send(&mut self, c: Command) {
        if let Some(g) = self.host {
            self.push(Effect::Send(g, c));
        }
    }

    // ── 호스트의 삶 ──

    fn ensure_host(&mut self) -> Option<u64> {
        if self.host.is_some() {
            return self.host;
        }
        // 막힌 동안은 상태 글(충돌·잠금 실패)을 그대로 둔다.
        if self.closed || self.blocked {
            return None;
        }
        if !self.has_key {
            self.status = Text::key(key!("status.apiKeyRequired"));
            self.redraw();
            return None;
        }
        self.generation += 1;
        let generation = self.generation;
        self.host = Some(generation);
        self.live.insert(generation);
        self.push(Effect::StartHost {
            generation,
            server: self.server().to_owned(),
            browser_enabled: self.browser_enabled,
            allow_insecure_http: self.wire() == Wire::Allowed,
        });
        Some(generation)
    }

    /// 호스트 스레드를 띄우지 못했다.
    pub fn host_failed(&mut self, generation: u64, why: &str) {
        self.live.remove(&generation);
        if self.host == Some(generation) {
            self.host = None;
            self.status = Text::with(key!("status.helperLaunchFailed"), why);
            self.redraw();
        }
    }

    /// 호스트가 끝났다. 지금 호스트가 스스로 끝났을 때만 상태를 지운다.
    pub fn host_exited(&mut self, generation: u64, now: Instant) {
        self.live.remove(&generation);
        self.withdraw(|a| of_host(a, generation));
        if self.host == Some(generation) {
            self.host = None;
            if !self.connected.is_empty() {
                self.status = Text::key(key!("status.helperExited"));
            }
            self.auto_approve = 0;
            self.user_control = false;
            self.forget_all();
        }
        self.tick(now);
    }

    fn stop_host(&mut self) {
        if let Some(g) = self.host.take() {
            self.push(Effect::Send(g, Command::Quit));
            // 호스트가 종료 때 전부 거부한다 — 창만 거둔다.
            self.withdraw(|a| of_host(a, g));
        }
        self.auto_approve = 0;
        self.user_control = false;
        self.forget_all();
    }

    /// 새 키·주소·브라우저 설정으로 다시 띄운다. 이미 예약돼 있으면 새 예약이 대신한다. 저장된 폴더를 다시 연결한다 — 연결된 폴더의
    /// realpath 를 쓰면 심볼릭 링크로 고른 폴더가 목록에 두 번 남는다.
    fn restart_host(&mut self, now: Instant) {
        self.stop_host();
        self.restart = Some(Restart {
            retiring: self.live.clone(),
            deadline: now + STOP_LIMIT,
        });
        self.tick(now);
    }

    /// 모든 호스트와 대화의 엔진을 끄고 끝나기를 기다린다. 업데이트를 기다리는 중에 종료가 오면 종료가 이긴다.
    pub fn stop_all(&mut self, after: After, now: Instant) {
        if self.quit {
            return;
        }
        self.closed = true;
        self.restart = None;
        let deadline = self.stopping.map_or(now + STOP_LIMIT, |(_, d)| d);
        self.stopping = Some((after, deadline));
        self.stop_host();
        if self.chat_live {
            self.push(Effect::StopChat);
        }
        if after == After::Quit {
            self.quit = true;
            // 호스트는 끝나며 스스로 거절한다. 대화는 답을 기다린다.
            for asker in self.dialogs.clear() {
                if matches!(asker, Asker::Chat(_)) {
                    self.reply(asker, Answer::No);
                }
            }
            self.push(Effect::Dialog);
        }
        self.tick(now);
    }

    /// 업데이트 교체를 시작하지 못했다 — 앱을 계속 쓰므로 끈 호스트를 되살린다.
    pub fn resume(&mut self, now: Instant) {
        if self.quit {
            return;
        }
        self.stopping = None;
        self.closed = false;
        self.restart_host(now);
    }

    /// 옛 앱이 끝나지 않아 첫 실행 이전이 막혔다 — 이번 실행은 연결하지 않는다.
    pub fn block_migration(&mut self) {
        self.closed = true;
        self.status = Text::key(key!("migration.quitLegacy.failed.title"));
        self.redraw();
    }

    /// 기다리던 것이 끝났거나 상한을 넘겼는지 본다.
    pub fn tick(&mut self, now: Instant) {
        if let Some((after, deadline)) = self.stopping
            && (self.live.is_empty() && !self.chat_live || now >= deadline)
        {
            self.stopping = None;
            self.push(Effect::Stopped(after));
        }
        let due = self
            .restart
            .as_ref()
            .is_some_and(|r| self.live.is_disjoint(&r.retiring) || now >= r.deadline);
        if due {
            self.restart = None;
            for f in self.folders.clone() {
                self.connect(&f);
            }
        }
    }

    /// 잠금 충돌 뒤 "다시 시도" — 폴더가 없어도 호스트를 띄워 잠금을 다시 본다.
    pub fn retry(&mut self) {
        self.blocked = false;
        self.status = Text::key(key!("status.idle"));
        self.redraw();
        if self.folders.is_empty() {
            self.ensure_host();
        } else {
            for f in self.folders.clone() {
                self.connect(&f);
            }
        }
    }

    // ── 설정 ──

    /// 설정 저장 — 주소·키·브라우저·http 허용 가운데 바뀐 것이 있으면 한 번 다시 띄운다. 인증 사유로 닫혀 긴 간격으로만 재시도 중이면 바뀐 것이
    /// 없어도 다시 띄운다(관리자가 키를 되살린 뒤 바로 붙게). 작업 창을 다시 읽어야 하면(주소·키·http 허용이 바뀜) 참.
    /// `allow_insecure` 는 이 `server` 에만 듣는다 — 주소를 바꾸면 다시 허용해야 한다.
    pub fn apply_settings(
        &mut self,
        server: &str,
        key_changed: bool,
        browser_enabled: bool,
        allow_insecure: bool,
        now: Instant,
    ) -> bool {
        let server_changed = server != self.server();
        let browser_changed = browser_enabled != self.browser_enabled;
        let wire = self.wire();
        self.server = server.to_owned();
        self.insecure_server = if allow_insecure { server } else { "" }.to_owned();
        let session = server_changed || key_changed || wire != self.wire();
        self.browser_enabled = browser_enabled;
        if server_changed {
            self.web_url = None;
        }
        if session || browser_changed || !self.auth_closed.is_empty() {
            self.restart_host(now);
        }
        self.redraw();
        session
    }

    pub fn set_web_url(&mut self, server: &str, web_url: &str) {
        if server == self.server() {
            self.web_url = Some(web_url.to_owned());
        }
    }

    // ── 창 ──

    pub fn show(&mut self, m: Message) {
        if self.quit {
            return;
        }
        let before = self.dialogs.front_id();
        self.dialogs.push(Kind::Message(m));
        if self.dialogs.front_id() != before {
            self.push(Effect::Dialog);
        }
    }

    /// 뜻이 없어진 안내·물음을 거둔다.
    pub fn drop_messages(&mut self, gone: impl Fn(&Then) -> bool) {
        let before = self.dialogs.front_id();
        self.dialogs.drop_messages(gone);
        if self.dialogs.front_id() != before {
            self.push(Effect::Dialog);
        }
    }

    /// 화면의 답. 받아들였으면 참.
    pub fn answer(&mut self, id: u64, button: Button, now: Instant) -> bool {
        let o = self.dialogs.answer(id, button, now);
        self.finish(o)
    }

    /// 다른 화면의 답. 받은 뒤는 책상의 답과 같은 길을 탄다 — 줄에서 빠지고 창이 닫히거나 다음 것을 보인다.
    pub fn answer_away(
        &mut self,
        seat: Seat,
        id: u64,
        yes: bool,
        now: Instant,
        s: &Strings,
        hide: Hide<'_>,
    ) -> bool {
        let o = self.dialogs.answer_away(seat, id, yes, now, s, hide);
        self.finish(o)
    }

    /// 낸 것과 그린 때를 스스로 쥔 화면의 답. 그 밖은 [`Model::answer_away`] 와 같다.
    pub fn answer_drawn(
        &mut self,
        id: u64,
        yes: bool,
        waited: Duration,
        s: &Strings,
        hide: Hide<'_>,
    ) -> bool {
        let o = self.dialogs.answer_drawn(id, yes, waited, s, hide);
        self.finish(o)
    }

    /// 창이 내용을 보이지 못하고 끝났다.
    pub fn close_front(&mut self) {
        let o = self.dialogs.close_front();
        self.finish(o);
    }

    fn finish(&mut self, o: Option<Outcome>) -> bool {
        let Some(o) = o else {
            return false;
        };
        match o {
            Outcome::Confirm { asker, answer } => self.reply(asker, answer),
            Outcome::Accepted(t) => self.push(Effect::Accepted(t)),
            Outcome::Declined(t) => self.push(Effect::Declined(t)),
            Outcome::Dismissed => {}
        }
        self.push(Effect::Dialog);
        true
    }

    /// 물은 쪽에만 답한다.
    fn reply(&mut self, asker: Asker, answer: Answer) {
        match asker {
            Asker::Host { generation, id, .. } if self.live.contains(&generation) => {
                let answer = answer.into();
                self.push(Effect::Send(generation, Command::Confirm { id, answer }));
            }
            Asker::Host { .. } => {}
            Asker::Chat(id) => self.push(Effect::ChatAnswer(id, answer)),
        }
    }

    /// 보일 까닭이 없어진 확인을 거두고, 아직 도는 호스트와 대화에는 거부로 답한다.
    fn withdraw(&mut self, gone: impl Fn(&Asker) -> bool) {
        let before = self.dialogs.front_id();
        for asker in self.dialogs.withdraw(gone) {
            if !matches!(&asker, Asker::Host { generation, .. } if self.host != Some(*generation)) {
                self.reply(asker, Answer::No);
            }
        }
        if self.dialogs.front_id() != before {
            self.push(Effect::Dialog);
        }
    }

    // ── 호스트 이벤트 ──

    pub fn event(&mut self, generation: u64, e: Event) {
        if self.host != Some(generation) {
            return;
        }
        match e {
            Event::Status {
                folder,
                text,
                code,
                arg,
            } => self.on_status(folder, &text, &code, arg),
            Event::Endpoints(e) => self.web_url = Some(e.web_url),
            Event::Connected { folder } => {
                if !self.connected.contains(&folder) {
                    self.connected.push(folder);
                    self.redraw();
                }
            }
            Event::Disconnected { folder } => self.forget(&folder),
            Event::Confirm {
                id,
                command,
                task_id,
                base,
                folder,
                sandbox,
                kind,
                long,
            } => {
                self.ask(Confirm {
                    asker: Asker::Host {
                        generation,
                        id,
                        folder,
                    },
                    subagent: None,
                    ask: Ask::Exec(Exec {
                        command,
                        task_id,
                        base,
                        sandbox,
                        kind,
                        long,
                        skill: None,
                    }),
                });
            }
            Event::AutoApprove { count } => {
                self.auto_approve = count;
                self.redraw();
            }
            Event::TaskEnd {
                task_id, repeated, ..
            } => {
                // 이미 끝난 작업의 승인을 누르러 가지 않게 남은 알림을 거둔다.
                if let Some(t) = &task_id {
                    self.push(Effect::RemoveNotice(notice::approval_id(t)));
                }
                if !repeated {
                    self.notices += 1;
                    let n = notice::task_end(task_id.as_deref(), self.notices);
                    self.push(Effect::Notify(n));
                }
                // 되풀이여도 다시 읽는다 — 취소한 작업의 상태는 정리가 끝나야 바뀐다.
                self.push(Effect::TasksSignal);
            }
            Event::ApprovalPending {
                task_id,
                tool_name,
                question,
                question_excerpt,
                ..
            } => {
                self.push(Effect::Notify(notice::approval(
                    &task_id,
                    &tool_name,
                    question.as_deref(),
                    question_excerpt.as_deref(),
                )));
                self.push(Effect::TasksSignal);
            }
            Event::BrowserControl { user } => {
                self.user_control = user;
                self.redraw();
            }
            Event::BrowserStopped => {}
        }
    }

    /// 묻던 명령을 기다리는 쪽이 없다 — 창을 거둔다. 호스트가 이미 답을 정했으므로 보낼 것이 없다. 작업이 끝났다는 알림은 따로 간다.
    pub fn confirm_withdrawn(&mut self, generation: u64, id: u64) {
        self.gave_up(
            |a| matches!(a, Asker::Host { generation: g, id: i, .. } if (*g, *i) == (generation, id)),
        );
    }

    /// 물은 쪽이 스스로 거뒀다 — 답할 곳이 없다.
    fn gave_up(&mut self, gone: impl Fn(&Asker) -> bool) {
        let before = self.dialogs.front_id();
        self.dialogs.withdraw(gone);
        if self.dialogs.front_id() != before {
            self.push(Effect::Dialog);
        }
    }

    fn ask(&mut self, c: Confirm) {
        let before = self.dialogs.front_id();
        self.dialogs.push(Kind::Confirm(c));
        if self.dialogs.front_id() != before {
            self.push(Effect::Dialog);
        }
    }

    /// 대화의 엔진을 띄웠다 — 종료와 업데이트가 이것이 끝나기를 기다린다.
    pub fn chat_started(&mut self) {
        self.chat_live = true;
    }

    pub fn chat_ended(&mut self, now: Instant) {
        self.chat_live = false;
        self.tick(now);
    }

    /// 종료나 업데이트의 교체를 위해 모두 끄는 중이다 — 새 대화를 열지 않는다.
    pub fn is_stopping(&self) -> bool {
        self.quit || self.stopping.is_some()
    }

    /// 이 PC 의 대화가 묻는다. 번호는 앱이 도는 동안 되풀이되지 않아야 한다. 답은 [`Effect::ChatAnswer`] 로 간다.
    pub fn chat_asks(&mut self, id: u64, subagent: Option<String>, ask: Ask) {
        let asker = Asker::Chat(id);
        if self.quit {
            return self.reply(asker, Answer::No);
        }
        self.ask(Confirm {
            asker,
            subagent,
            ask,
        });
    }

    /// 대화가 물음을 거뒀다 — 멈췄거나 기다리는 쪽이 사라졌다.
    pub fn chat_withdrew(&mut self, id: u64) {
        self.gave_up(|a| *a == Asker::Chat(id));
    }

    /// 대화를 끝낸다 — 남은 물음에 거부로 답한다.
    pub fn deny_chat(&mut self) {
        self.withdraw(|a| matches!(a, Asker::Chat(_)));
    }

    /// 새로 뜬 확인 창 앞에 안내 창을 끼우지 않는다 — 다음 명령을 보던 사람이 엉뚱한 창을 누르게 된다.
    pub fn exec_abandoned(&mut self) {
        self.push(Effect::Notify(notice::exec_abandoned()));
    }

    fn on_status(&mut self, folder: Option<String>, text: &str, code: &str, arg: Option<String>) {
        let mut arg = arg;
        if status::is_blocked(code) {
            self.blocked = true;
            arg = arg.map(|a| status::app_path(&a));
        }
        let shown = status::text(code, arg.as_deref(), text);
        match folder {
            Some(f) => {
                // 연결할 때마다 한 번 — 여러 폴더가 함께 붙으면 첫 폴더만 알린다.
                let others = self
                    .root_status
                    .iter()
                    .any(|(k, t)| *k != f && status::is_connected(t));
                if code == "connected" && self.wire() == Wire::Allowed && !others {
                    let n = notice::insecure(self.server());
                    self.push(Effect::Notify(n));
                }
                if status::is_auth_closed(code) {
                    self.auth_closed.insert(f.clone());
                } else {
                    self.auth_closed.remove(&f);
                }
                let again = matches!(code, "reconnecting" | "connecting");
                let told = self.root_status.get(&f);
                if !(again && told.is_some_and(status::outlives_reconnecting)) {
                    self.root_status.insert(f, shown);
                }
            }
            None => {
                self.status = shown;
                if code == "idle" {
                    self.forget_all();
                }
            }
        }
        self.redraw();
    }
}

fn of_host(a: &Asker, g: u64) -> bool {
    matches!(a, Asker::Host { generation, .. } if *generation == g)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::time::{Duration, Instant};

    use omk_bridge_core::exec::ConfirmAnswer;
    use omk_bridge_host::command::Command;
    use omk_bridge_host::event::Event;

    use super::{After, Effect, Model, STOP_LIMIT, Wire};
    use omk_desk::early::{Early, From, Move};

    use crate::dialog::{ARM, Answer, Ask, Button, Message};
    use crate::l10n::{Lang, Strings, Text};
    use crate::settings::Settings;

    fn moving() -> Early {
        Early::Move(Move {
            from: From::OpenMake,
            to: "m".into(),
        })
    }

    fn model(folders: &[&str]) -> Model {
        let s = Settings {
            server: "http://a:1".into(),
            folders: folders.iter().map(|f| (*f).to_owned()).collect(),
            browser_enabled: false,
            ..Settings::default()
        };
        Model::new(s, true)
    }

    /// 호스트가 떠 폴더가 연결된 상태.
    fn up(folders: &[&str]) -> Model {
        let mut m = model(folders);
        m.reconnect();
        for f in folders {
            m.event(1, Event::connected(f));
        }
        m.take_effects();
        m
    }

    fn started(e: &[Effect]) -> Vec<u64> {
        e.iter()
            .filter_map(|e| match e {
                Effect::StartHost { generation, .. } => Some(*generation),
                _ => None,
            })
            .collect()
    }

    fn sent(e: &[Effect], g: u64) -> Vec<&Command> {
        e.iter()
            .filter_map(|e| match e {
                Effect::Send(n, c) if *n == g => Some(c),
                _ => None,
            })
            .collect()
    }

    fn status(folder: &str, code: &str) -> Event {
        Event::Status {
            folder: Some(folder.into()),
            text: String::new(),
            code: code.into(),
            arg: None,
        }
    }

    fn ask(m: &mut Model, g: u64, id: u64, folder: &str) {
        m.event(g, Event::confirm(id, "ls", Some("t"), folder, folder, true));
    }

    /// 서버가 까닭을 말하고 바로 닫는다 — 다시 연결하는 동안에도 까닭을 보인다.
    #[test]
    fn the_device_limit_stays_until_something_else_happens() {
        let mut m = model(&["/a"]);
        let mut shown = |code: &str, arg: Option<&str>| {
            m.on_status(Some("/a".into()), "", code, arg.map(str::to_owned));
            m.root_status["/a"].clone()
        };
        let limit = "브리지 디바이스 상한(5대)을 초과했습니다 — …";
        let told = Text::key("status.deviceLimit");
        assert_eq!(shown("server_error", Some(limit)), told);
        assert_eq!(shown("reconnecting", None), told);
        assert_eq!(shown("connecting", None), told);
        assert_eq!(shown("server_error", Some(limit)), told);
        assert_ne!(shown("connected", None), told);
        // 다른 오류는 지금처럼 덮는다.
        shown("server_error", Some("새 오류"));
        assert_eq!(
            shown("reconnecting", None),
            Text::with("status.reconnecting", "")
        );
    }

    #[test]
    fn one_host_serves_every_folder() {
        let mut m = model(&["/a", "/b"]);
        m.reconnect();
        let e = m.take_effects();
        assert_eq!(started(&e), [1]);
        assert_eq!(
            sent(&e, 1),
            [
                &Command::Connect("/a".into()),
                &Command::Connect("/b".into())
            ]
        );
        assert!(!e.iter().any(|e| matches!(e, Effect::SaveFolders(_))));
        m.connect("/c");
        assert!(m.take_effects().contains(&Effect::SaveFolders(vec![
            "/a".into(),
            "/b".into(),
            "/c".into()
        ])));
    }

    #[test]
    fn without_a_key_nothing_starts() {
        let mut m = model(&["/a"]);
        m.has_key = false;
        m.reconnect();
        assert!(m.take_effects().is_empty());
        m.connect("/b");
        assert_eq!(m.take_effects(), [Effect::Menu]);
        assert_eq!(m.menu_state().status, &Text::key("status.apiKeyRequired"));
        assert_eq!(m.saved_folders(), ["/a"]);
    }

    #[test]
    fn a_restart_waits_for_the_old_host() {
        let mut m = up(&["/a"]);
        let t = Instant::now();
        assert!(m.apply_settings("http://b:2", false, false, false, t));
        let e = m.take_effects();
        assert_eq!(sent(&e, 1), [&Command::Quit]);
        assert!(started(&e).is_empty());
        assert!(m.menu_state().folders.is_empty());
        // 옛 세대의 늦은 이벤트는 새 상태를 바꾸지 않는다.
        m.event(1, Event::connected("/a"));
        assert!(m.menu_state().folders.is_empty());
        m.host_exited(1, t);
        let e = m.take_effects();
        assert!(e.contains(&Effect::StartHost {
            generation: 2,
            server: "http://b:2".into(),
            browser_enabled: false,
            allow_insecure_http: false,
        }));
        assert_eq!(sent(&e, 2), [&Command::Connect("/a".into())]);
    }

    /// 허용은 그 주소에만 듣고, 붙을 때마다 한 번 알린다.
    #[test]
    fn plain_http_is_allowed_for_one_server_and_said_on_every_connection() {
        let mut m = up(&["/a", "/b"]);
        let t = Instant::now();
        assert_eq!(m.wire(), Wire::Refused);
        assert!(!m.menu_state().insecure);
        assert!(m.apply_settings("http://a:1", false, false, true, t));
        assert_eq!(sent(&m.take_effects(), 1), [&Command::Quit]);
        m.host_exited(1, t);
        let allowed = |e: &[Effect]| {
            e.iter().find_map(|e| match e {
                Effect::StartHost {
                    allow_insecure_http,
                    ..
                } => Some(*allow_insecure_http),
                _ => None,
            })
        };
        assert_eq!(allowed(&m.take_effects()), Some(true));
        assert!(m.menu_state().insecure);
        let said = |m: &mut Model, f: &str, code: &str| {
            m.event(2, status(f, code));
            let e = m.take_effects();
            e.iter()
                .filter(|e| matches!(e, Effect::Notify(n) if n.id == "insecure-http"))
                .count()
        };
        assert_eq!(said(&mut m, "/a", "connecting"), 0);
        assert_eq!(said(&mut m, "/a", "connected"), 1);
        assert_eq!(said(&mut m, "/b", "connected"), 0, "함께 붙은 폴더");
        assert_eq!(said(&mut m, "/a", "reconnecting"), 0);
        assert_eq!(said(&mut m, "/b", "reconnecting"), 0);
        assert_eq!(said(&mut m, "/b", "connected"), 1, "다시 붙었다");
        // 바뀐 것이 없으면 다시 띄우지 않는다.
        assert!(!m.apply_settings("http://a:1", false, false, true, t));
        assert_eq!(sent(&m.take_effects(), 2), [] as [&Command; 0]);
        // 다른 주소의 허용은 따라오지 않는다.
        assert!(m.apply_settings("http://b:2", false, false, false, t));
        assert_eq!(m.wire(), Wire::Refused);
        m.host_exited(2, t);
        assert_eq!(allowed(&m.take_effects()), Some(false));
        m.apply_settings("https://a:1", false, false, true, t);
        assert_eq!(m.wire(), Wire::Safe);
    }

    #[test]
    fn a_restart_does_not_wait_forever() {
        let mut m = up(&["/a"]);
        let t = Instant::now();
        m.apply_settings("http://a:1", true, false, false, t);
        m.take_effects();
        assert_eq!(m.deadline(), Some(t + STOP_LIMIT));
        m.tick(t + STOP_LIMIT - Duration::from_millis(1));
        assert!(m.take_effects().is_empty());
        m.tick(t + STOP_LIMIT);
        assert_eq!(started(&m.take_effects()), [2]);
        assert_eq!(m.deadline(), None);
        // 뒤늦게 끝난 옛 호스트는 새 호스트를 건드리지 않는다.
        m.event(2, Event::connected("/a"));
        m.host_exited(1, t + STOP_LIMIT);
        assert_eq!(m.menu_state().folders.len(), 1);
    }

    #[test]
    fn settings_restart_once_and_only_when_needed() {
        let mut m = up(&["/a"]);
        let t = Instant::now();
        assert!(!m.apply_settings("http://a:1", false, false, false, t));
        assert_eq!(m.take_effects(), [Effect::Menu]);
        // 주소·키·브라우저를 한꺼번에 바꿔도 한 번만 끈다.
        assert!(m.apply_settings("http://b:2", true, true, false, t));
        assert_eq!(sent(&m.take_effects(), 1), [&Command::Quit]);
        // 인증 사유로 닫혔으면 바뀐 것이 없어도 다시 띄운다.
        let mut m = up(&["/a"]);
        m.event(
            1,
            Event::Status {
                folder: Some("/a".into()),
                text: String::new(),
                code: "api_key_expired".into(),
                arg: None,
            },
        );
        m.take_effects();
        assert!(!m.apply_settings("http://a:1", false, false, false, t));
        assert_eq!(sent(&m.take_effects(), 1), [&Command::Quit]);
    }

    #[test]
    fn quitting_waits_for_every_host_and_starts_none() {
        let mut m = up(&["/a"]);
        let t = Instant::now();
        m.apply_settings("http://b:2", false, false, false, t);
        ask(&mut m, 1, 1, "/a");
        m.stop_all(After::Quit, t);
        m.take_effects();
        m.connect("/c");
        m.show(Message::info(Text::Raw("t".into()), Text::Raw("b".into())));
        assert!(m.take_effects().is_empty() && m.dialogs().is_empty());
        m.host_exited(1, t);
        assert_eq!(m.take_effects(), [Effect::Stopped(After::Quit)]);
        // 두 번 끝내지 않고, 업데이트 실패가 되살리지도 않는다.
        m.stop_all(After::Update, t);
        m.resume(t);
        m.tick(t + STOP_LIMIT * 2);
        assert!(m.take_effects().is_empty());
    }

    #[test]
    fn quitting_gives_up_at_the_limit_and_wins_over_an_update() {
        let mut m = up(&["/a"]);
        let t = Instant::now();
        m.stop_all(After::Update, t);
        m.stop_all(After::Quit, t + Duration::from_secs(5));
        m.take_effects();
        m.tick(t + STOP_LIMIT);
        assert_eq!(m.take_effects(), [Effect::Stopped(After::Quit)]);
    }

    #[test]
    fn a_failed_update_brings_the_folders_back() {
        let mut m = up(&["/a"]);
        let t = Instant::now();
        m.stop_all(After::Update, t);
        m.host_exited(1, t);
        assert!(m.take_effects().contains(&Effect::Stopped(After::Update)));
        m.connect("/a");
        assert!(m.take_effects().is_empty(), "교체 중에는 띄우지 않는다");
        m.resume(t);
        assert_eq!(started(&m.take_effects()), [2]);
    }

    #[test]
    fn a_locked_support_folder_stops_until_retry() {
        let mut m = model(&["/a"]);
        m.reconnect();
        m.event(
            1,
            Event::status_global_arg("x", "instance_conflict", "/A/X.app/Contents/MacOS/x"),
        );
        m.host_exited(1, Instant::now());
        m.take_effects();
        assert_eq!(
            m.menu_state().status,
            &Text::with("status.instance_conflict", "/A/X.app")
        );
        assert!(m.menu_state().blocked);
        m.connect("/a");
        assert!(m.take_effects().is_empty());
        m.retry();
        assert_eq!(started(&m.take_effects()), [2]);
        assert!(!m.menu_state().blocked);
    }

    #[test]
    fn a_host_that_dies_clears_the_state() {
        let mut m = up(&["/a"]);
        m.event(1, Event::auto_approve(3));
        m.event(1, Event::browser_control(true));
        ask(&mut m, 1, 1, "/a");
        m.host_exited(1, Instant::now());
        let s = m.menu_state();
        assert_eq!(s.status, &Text::key("status.helperExited"));
        assert!(s.folders.is_empty() && s.auto_approve == 0 && !s.user_control);
        assert!(m.dialogs().is_empty());
        m.connect("/a");
        assert_eq!(started(&m.take_effects()), [2]);
    }

    #[test]
    fn an_answer_goes_to_the_host_that_asked() {
        let mut m = up(&["/a"]);
        let t = Instant::now();
        ask(&mut m, 1, 5, "/a");
        assert_eq!(m.take_effects(), [Effect::Dialog]);
        let id = m.dialogs().view(&Strings::new(Lang::Ko), t).unwrap().id;
        assert!(!m.answer(id, Button::Run, t));
        assert!(m.answer(id, Button::Run, t + ARM));
        assert_eq!(
            m.take_effects(),
            [
                Effect::Send(
                    1,
                    Command::Confirm {
                        id: 5,
                        answer: ConfirmAnswer::Yes
                    }
                ),
                Effect::Dialog
            ]
        );
        // 다시 띄운 뒤에는 옛 호스트의 창이 남지 않는다 — 새 호스트의 같은 번호를 허용하지 않는다.
        ask(&mut m, 1, 6, "/a");
        m.apply_settings("http://b:2", false, false, false, t);
        assert!(m.dialogs().is_empty());
        assert!(!m.answer(id + 1, Button::Run, t + ARM * 2));
    }

    /// 확인의 번호는 호스트마다 새로 센다 — 앞 호스트의 늦은 말이 새 호스트의 물음을 거두지 않는다.
    #[test]
    fn only_the_host_that_asked_withdraws_its_question() {
        let mut m = up(&["/a"]);
        let t = Instant::now();
        m.apply_settings("http://b:2", false, false, false, t);
        m.host_exited(1, t);
        ask(&mut m, 2, 1, "/a");
        ask(&mut m, 2, 2, "/a");
        m.take_effects();
        let front = m.dialogs.front_id();
        assert!(front.is_some());

        m.confirm_withdrawn(1, 1);
        assert_eq!(m.dialogs.front_id(), front);
        // 뒤에 선 것을 거둘 때는 화면을 건드리지 않는다.
        m.confirm_withdrawn(2, 2);
        assert_eq!(m.dialogs.front_id(), front);
        assert!(m.take_effects().is_empty());

        m.confirm_withdrawn(2, 1);
        assert_eq!(m.dialogs.front_id(), None);
        let e = m.take_effects();
        assert!(matches!(e[..], [Effect::Dialog]), "{e:?}");
    }

    /// 서버에 이은 폴더의 일은 대화의 물음에 미치지 않고, 대화의 일은 폴더의 물음에 미치지 않는다. 번호가 같아도 그렇다.
    #[test]
    fn the_chat_and_the_host_do_not_withdraw_each_other() {
        let mut m = up(&["/a"]);
        let t = Instant::now();
        let move_to = |m: &mut Model, id| m.chat_asks(id, None, Ask::Early(moving()));
        ask(&mut m, 1, 1, "/a");
        move_to(&mut m, 1);
        move_to(&mut m, 2);
        m.take_effects();

        m.disconnect("/a", |a, b| a == b);
        let e = m.take_effects();
        assert_eq!(sent(&e, 1).len(), 2, "{e:?}");
        assert!(!e.iter().any(|e| matches!(e, Effect::ChatAnswer(..))));
        m.confirm_withdrawn(1, 1);
        m.disconnect_all();
        m.host_exited(1, t);
        let id = m.dialogs().view(&Strings::new(Lang::Ko), t).unwrap().id;
        m.take_effects();
        assert!(m.answer(id, Button::Run, t + ARM));
        let e = m.take_effects();
        assert_eq!(e, [Effect::ChatAnswer(1, Answer::Yes), Effect::Dialog]);

        // 스스로 거둔 물음에는 답하지 않는다. 끝내는 대화의 것에는 거부로 답한다.
        m.chat_withdrew(2);
        assert_eq!(m.take_effects(), [Effect::Dialog]);
        let mut m = up(&["/a"]);
        ask(&mut m, 1, 3, "/a");
        move_to(&mut m, 3);
        m.take_effects();
        m.deny_chat();
        assert_eq!(m.take_effects(), [Effect::ChatAnswer(3, Answer::No)]);
        assert!(!m.dialogs().is_empty());
    }

    #[test]
    fn quitting_denies_what_the_chat_asked() {
        let mut m = up(&["/a"]);
        let asks = |m: &mut Model, id| m.chat_asks(id, None, Ask::Early(moving()));
        asks(&mut m, 1);
        ask(&mut m, 1, 7, "/a");
        asks(&mut m, 2);
        m.take_effects();
        m.stop_all(After::Quit, Instant::now());
        let e = m.take_effects();
        let denied = |id| Effect::ChatAnswer(id, Answer::No);
        assert!(e.contains(&denied(1)) && e.contains(&denied(2)), "{e:?}");
        assert!(m.dialogs().is_empty());
        // 끝나는 중에 온 물음은 창을 띄우지 않는다.
        asks(&mut m, 3);
        assert_eq!(m.take_effects(), [denied(3)]);
        assert!(m.dialogs().is_empty());
    }

    #[test]
    fn disconnecting_denies_what_that_folder_asked() {
        let mut m = up(&["/a", "/b"]);
        ask(&mut m, 1, 1, "/a");
        ask(&mut m, 1, 2, "/b");
        m.take_effects();
        m.disconnect("/a", |a, b| a == "/link" && b == "/a");
        let e = m.take_effects();
        assert_eq!(
            sent(&e, 1),
            [
                &Command::Disconnect(Some("/a".into())),
                &Command::Confirm {
                    id: 1,
                    answer: ConfirmAnswer::No
                }
            ]
        );
        assert!(e.contains(&Effect::SaveFolders(vec!["/b".into()])));
        assert!(e.contains(&Effect::Dialog));
        assert!(!m.dialogs().is_empty());
        m.disconnect_all();
        let e = m.take_effects();
        assert!(e.contains(&Effect::SaveFolders(vec![])));
        assert_eq!(sent(&e, 1).len(), 2);
        assert!(m.dialogs().is_empty());
    }

    #[test]
    fn a_linked_folder_is_forgotten_too() {
        let mut m = up(&["/link"]);
        m.disconnect("/real", |a, b| a == "/link" && b == "/real");
        assert!(m.saved_folders().is_empty());
    }

    #[test]
    fn a_finished_task_takes_its_approval_notice_away() {
        let mut m = up(&["/a"]);
        m.event(1, Event::task_end(Some("t9"), "/a", false));
        let e = m.take_effects();
        assert_eq!(e[0], Effect::RemoveNotice("approval-t9".into()));
        assert!(matches!(&e[1], Effect::Notify(n) if n.id == "t9"));
        assert_eq!(e[2], Effect::TasksSignal);
        // 되풀이된 종료는 알리지 않지만 목록은 다시 읽는다.
        m.event(1, Event::task_end(Some("t9"), "/a", true));
        let e = m.take_effects();
        assert!(!e.iter().any(|e| matches!(e, Effect::Notify(_))), "{e:?}");
        assert!(e.contains(&Effect::TasksSignal), "{e:?}");
        m.event(1, Event::approval_pending("t9", "exec", "/a"));
        assert!(matches!(&m.take_effects()[0], Effect::Notify(n) if n.id == "approval-t9"));
    }

    #[test]
    fn a_blocked_migration_connects_nothing() {
        let mut m = model(&["/a"]);
        m.block_migration();
        m.reconnect();
        assert_eq!(m.take_effects(), [Effect::Menu]);
        // 키는 멀쩡하다 — 옛 앱을 끝내라는 글이 남는다.
        assert_eq!(
            m.menu_state().status,
            &Text::key("migration.quitLegacy.failed.title")
        );
    }

    #[test]
    fn the_web_address_belongs_to_the_server() {
        let mut m = up(&["/a"]);
        m.set_web_url("http://old:1", "http://old:2");
        assert_eq!(m.known_web_url(), None);
        m.set_web_url("http://a:1", "http://a:2");
        assert_eq!(m.known_web_url(), Some("http://a:2"));
        m.apply_settings("http://b:2", false, false, false, Instant::now());
        assert_eq!(m.known_web_url(), None);
        assert_eq!(
            Model::new(Settings::default(), true).server(),
            "http://localhost:52416"
        );
    }
}
