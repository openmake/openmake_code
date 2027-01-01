//! 허락의 상태(규격 3.6·5.1·5.4~5.6절) — 연결 하나가 낸 물음, 온 답, 잠금.
//!
//! 순수한 상태다. 메시지와 때를 넣으면 보낼 것을 차례대로 돌려준다. **상태를 쥔 한 스레드에서만 부른다** — 물음이 바뀌거나 사라진 것도 같은
//! 스레드가 알려야, 돌리기 바로 앞의 확인과 돌리기 사이에 아무것도 끼지 못한다. 서명의 확인([`Check`])만 밖에서 해도 된다.
//!
//! 표에 없는 일은 아무것도 돌리지 않는다. 명령이 도는 길은 [`Line::allow`] 하나이고, [`Check::run`] 이 맞다고 한 뒤에만 부른다.

mod check;

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant, SystemTime};

use check::What;
pub use check::{Check, Checked};

use crate::Result;
use crate::keys::{random, sha};
use crate::message::{Ask, ToDesk, ToPhone};
use crate::passkey::{Answer, Passkey, Site, approve_challenge, unlock_challenge};
use crate::wire::{Kind, TAG, head};

/// 연결 하나가 기억하는, 끝난 `n` 의 수. 넘으면 끊는다.
pub const ENDED_MAX: usize = 1024;
/// 연결마다 — 서명이 틀린 허락, 그리고 따로, 어긋난 잠금 풀기. 이 번째에 끊는다.
const WRONG_MAX: u32 = 5;
/// 마지막으로 쓴 때부터 이만큼 지나면 잠긴다.
const IDLE_MAX: Duration = Duration::from_secs(12 * 60 * 60);
/// 시계가 이만큼까지 뒤로 간 것은 맞춘 것으로 본다.
const BACK_MAX: Duration = Duration::from_secs(5 * 60);
/// 다시 시키지 않으려고 기억하는 질문의 수.
const QUESTIONS_KEPT: usize = 64;

/// 답을 기다리는 물음의 줄 — 엔진의 것이다. 여기서는 베껴 두지 않고 그때그때 묻는다.
pub trait Line {
    /// 보인 값. 바이트로 옮기기 전의 것이고, 허락을 돌리기 바로 앞에 칸마다 견준다. 부를 때마다 달라지는 것(남은 시간 따위)은 넣지 않는다.
    type Seen: PartialEq;

    /// 줄에 있는 물음의 번호, 온 차례대로.
    fn waiting(&self) -> Vec<u64>;

    /// 지금 보일 것. 줄에 없거나 책상에서만 답하는 물음이면 `None`.
    fn show(&self, id: u64) -> Option<Shown<Self::Seen>>;

    /// 폰이 허락했다. 엔진의 규칙대로 받으면 이번 한 번 돌리고 참. `waited` 는 폰이 그렸다고 알린 때부터 답을 받은 때까지다 — 0.5초의 규칙은
    /// 엔진이 본다.
    fn allow(&mut self, id: u64, waited: Duration) -> bool;

    /// 폰이 거절했다. 받으면 거절하고 참.
    fn deny(&mut self, id: u64, waited: Duration) -> bool;
}

/// 폰에 보일 물음 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown<S> {
    pub session: String,
    pub seen: S,
    /// 규격 5.1절의 틀. 이 바이트 그대로 보내고, 이 바이트의 해시가 허락에 들어간다.
    pub bytes: Vec<u8>,
}

/// 지금. 둘을 나누는 까닭: 답까지 걸린 시간은 시계를 맞춰도 변하지 않아야 하고, 잠글 때는 앱을 껐다 켜도 이어져야 한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    pub steady: Instant,
    pub wall: SystemTime,
}

/// 할 일. 돌려준 차례대로 한다.
#[derive(Debug)]
pub enum Out {
    Ready,
    Locked([u8; 32]),
    Ask {
        id: u64,
        n: [u8; 32],
        session: String,
        shown: Vec<u8>,
    },
    Result {
        id: u64,
        n: [u8; 32],
        taken: bool,
    },
    /// 확인하고, 결과를 [`Approvals::checked`] 에 돌려준다.
    Check(Box<Check>),
    /// 폰이 보낸 JSON. 잠긴 동안의 것은 여기까지 오지 않는다.
    Json(String),
    /// 틀에 맞지 않거나 묶음 하나에 담기지 않아 폰에 내지 않았다. 책상에서만 답하는 물음과 같게 다룬다.
    Unasked(u64),
    /// 끊는다. 이 뒤로는 무엇을 넣어도 아무것도 나오지 않는다.
    Close,
}

impl Out {
    /// 폰에 보낼 것이면 그 메시지.
    pub fn message(&self) -> Option<ToPhone<'_>> {
        match self {
            Out::Ready => Some(ToPhone::Ready),
            Out::Locked(n) => Some(ToPhone::Locked(n)),
            Out::Ask {
                id,
                n,
                session,
                shown,
            } => Ask::new(*id, n, session, shown).ok().map(ToPhone::Ask),
            Out::Result { id, n, taken } => Some(ToPhone::Result {
                id: *id,
                n,
                taken: *taken,
            }),
            Out::Check(_) | Out::Json(_) | Out::Unasked(_) | Out::Close => None,
        }
    }
}

/// 살아 있는 `n` 의 상태. 끝난 것은 [`Approvals::ended`] 에 번호만 남고, 지운 것은 없다.
#[derive(Clone, Copy)]
enum At {
    /// 폰이 그렸으면 그때.
    Open(Option<Instant>),
    /// 서명을 확인하는 중. 그린 때부터 답까지 걸린 시간을 쥔다.
    Checking(Duration),
    /// 확인하는 사이에 없던 일이 되었다. 서명이 맞아도 돌리지 않는다.
    Cancelled,
}

struct Row<S> {
    id: u64,
    session: String,
    seen: S,
    /// 보낸 바이트의 해시.
    shown: [u8; 32],
    at: At,
}

struct Lock {
    /// 기다리는 `n`. 답이 오면 지운다.
    n: Option<[u8; 32]>,
    /// 잠긴 동안 나갔어야 할 `RESULT` — 가장 최근 것 하나.
    held: Option<Out>,
}

enum Link {
    Open,
    Locked(Lock),
    Closed,
}

type Fresh = Box<dyn FnMut() -> Result<[u8; 32]> + Send>;

/// 연결 하나의 허락.
pub struct Approvals<S> {
    conn: [u8; 32],
    passkey: Passkey,
    site: Site,
    rows: HashMap<[u8; 32], Row<S>>,
    ended: HashSet<[u8; 32]>,
    link: Link,
    wrong: u32,
    /// 풀기를 확인하는 중인 것과, 맞으면 풀 수 있는지. 이번에 잠긴 동안의 것만 푼다. 풀 수 없게 된 것도 틀리면 센다.
    unlocking: HashMap<[u8; 32], bool>,
    wrong_unlocks: u32,
    used: SystemTime,
    fresh: Fresh,
}

impl<S> std::fmt::Debug for Approvals<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Approvals(..)")
    }
}

impl<S: PartialEq> Approvals<S> {
    /// 다시 이은 연결을 시작한다. `READY` 와 줄에 있는 물음을, 잠길 때면 `LOCKED` 만 낸다.
    ///
    /// `passkey` 와 `site` 는 짝지을 때 저장한 것이다. `used` 는 저장해 둔 마지막으로 쓴 때이고, 처음 값은 짝짓기가 끝난 때다.
    pub fn start(
        conn: [u8; 32],
        passkey: Passkey,
        site: Site,
        used: SystemTime,
        now: Now,
        line: &impl Line<Seen = S>,
    ) -> (Approvals<S>, Vec<Out>) {
        Approvals::start_with(conn, passkey, site, used, now, line, Box::new(random))
    }

    pub(crate) fn start_with(
        conn: [u8; 32],
        passkey: Passkey,
        site: Site,
        used: SystemTime,
        now: Now,
        line: &impl Line<Seen = S>,
        fresh: Fresh,
    ) -> (Approvals<S>, Vec<Out>) {
        let mut a = Approvals {
            conn,
            passkey,
            site,
            rows: HashMap::new(),
            ended: HashSet::new(),
            link: Link::Open,
            wrong: 0,
            unlocking: HashMap::new(),
            wrong_unlocks: 0,
            used,
            fresh,
        };
        let out = a.step(now, |a, out| {
            if matches!(a.link, Link::Open) {
                out.push(Out::Ready);
                a.issue_all(out, line);
            }
        });
        (a, out)
    }

    /// 폰이 보낸 것. `now` 는 받은 때다 — 다른 일을 하기 전에 적어 둔다.
    pub fn hear(&mut self, message: ToDesk, now: Now, line: &mut impl Line<Seen = S>) -> Vec<Out> {
        self.step(now, |a, out| match message {
            ToDesk::Unlock { n, answer } => a.unlock(out, n, answer),
            // 잠긴 동안에는 풀기 말고는 끊지 않고 버린다. 폰이 `LOCKED` 를 받기 전에 보낸 것이 길 위에 있을 수 있다.
            _ if matches!(a.link, Link::Locked(_)) => {}
            ToDesk::Json(text) => out.push(Out::Json(text)),
            ToDesk::Drawn { id, n, shown } => a.drawn(id, &n, &shown, now),
            ToDesk::Approve { id, n, answer } => a.approve(out, (id, n), answer, now, line),
            ToDesk::Deny { id, n } => a.deny(out, (id, n), now, line),
            // 짝지을 때만 오는 것이다.
            ToDesk::Enrolled { .. } | ToDesk::PairedOk => a.end_link(out),
        })
    }

    /// 확인의 결과. 다른 연결의 것이거나 늦게 온 것이면 버린다.
    pub fn checked(
        &mut self,
        checked: Checked,
        now: Now,
        line: &mut impl Line<Seen = S>,
    ) -> Vec<Out> {
        self.step(now, |a, out| match checked.what {
            // 다른 연결에서 맡긴 확인이다.
            _ if checked.conn != a.conn => {}
            What::Approve => a.approve_checked(out, checked, now, line),
            What::Unlock => a.unlock_checked(out, checked, now, line),
        })
    }

    /// 물음이 줄에 섰거나 내용이 달라졌다. 앞서 낸 것은 없던 일이 된다.
    pub fn asked(&mut self, id: u64, now: Now, line: &impl Line<Seen = S>) -> Vec<Out> {
        self.step(now, |a, out| {
            if matches!(a.link, Link::Open) {
                a.issue(out, id, line);
            }
        })
    }

    /// 물음이 줄에서 사라졌다 — 책상에서 답했거나, 멈췄거나, 열린 세션이 바뀌었다.
    pub fn gone(&mut self, id: u64, now: Now) -> Vec<Out> {
        self.step(now, |a, _| a.revoke(|r| r.id == id))
    }

    /// 폰에서 사람이 누른 질문이나 멈춤을 받아들였다. 화면이 저절로 묻는 것에는 부르지 않는다. 허락, 거절, 풀기는 스스로 적는다.
    pub fn used(&mut self, now: Now) -> Vec<Out> {
        self.step(now, |a, _| {
            if matches!(a.link, Link::Open) {
                a.used = now.wall;
            }
        })
    }

    /// 때가 흘렀다. 붙은 채로 잠길 때가 되었는지 본다. 다른 것을 넣을 때도 언제나 먼저 본다.
    pub fn tick(&mut self, now: Now) -> Vec<Out> {
        self.step(now, |_, _| {})
    }

    /// 연결이 끝났다. 낸 것을 모두 지운다. 늦게 끝난 확인은 버려진다.
    pub fn close(&mut self) {
        self.link = Link::Closed;
        self.rows.clear();
        self.ended.clear();
        self.unlocking.clear();
    }

    /// 보관함에 적을, 마지막으로 쓴 때.
    pub fn last_used(&self) -> SystemTime {
        self.used
    }

    /// 어느 일이든 잠글 때인지를 먼저 본다.
    fn step(&mut self, now: Now, f: impl FnOnce(&mut Self, &mut Vec<Out>)) -> Vec<Out> {
        let mut out = vec![];
        if matches!(self.link, Link::Open) && is_due(self.used, now.wall) {
            self.lock(&mut out);
        }
        if !matches!(self.link, Link::Closed) {
            f(self, &mut out);
        }
        if self.ended.len() > ENDED_MAX {
            self.end_link(&mut out);
        }
        out
    }

    fn end_link(&mut self, out: &mut Vec<Out>) {
        self.close();
        out.push(Out::Close);
    }

    /// 새 난수. 만들지 못하면 끊는다.
    fn fresh(&mut self, out: &mut Vec<Out>) -> Option<[u8; 32]> {
        let n = (self.fresh)().ok();
        if n.is_none() {
            self.end_link(out);
        }
        n
    }

    /// 열린 것은 지우고, 확인하는 중인 것은 취소로 적는다.
    fn revoke(&mut self, which: impl Fn(&Row<S>) -> bool) {
        self.rows.retain(|_, r| {
            if !which(r) {
                return true;
            }
            let open = matches!(r.at, At::Open(_));
            r.at = At::Cancelled;
            !open
        });
    }

    fn issue(&mut self, out: &mut Vec<Out>, id: u64, line: &impl Line<Seen = S>) {
        self.revoke(|r| r.id == id);
        let Some(s) = line.show(id) else { return };
        let Some(n) = self.fresh(out) else { return };
        let ask = Ask::new(id, &n, &s.session, &s.bytes).map(ToPhone::Ask);
        let plain = ask.and_then(|a| a.write()).map(|p| p.len() + TAG);
        if plain.and_then(|len| head(Kind::Sealed, len)).is_err() {
            return out.push(Out::Unasked(id));
        }
        let row = Row {
            id,
            session: s.session.clone(),
            seen: s.seen,
            shown: sha(&s.bytes),
            at: At::Open(None),
        };
        self.rows.insert(n, row);
        out.push(Out::Ask {
            id,
            n,
            session: s.session,
            shown: s.bytes,
        });
    }

    fn issue_all(&mut self, out: &mut Vec<Out>, line: &impl Line<Seen = S>) {
        for id in line.waiting() {
            if matches!(self.link, Link::Open) {
                self.issue(out, id, line);
            }
        }
    }

    /// 받지 않은 뒤 다시 낸다. 그 물음에 살아 있는 `n` 이 있으면 내지 않는다 — 내면 뒤따른 허락을 취소하게 된다. 끝난 것이 너무 많아
    /// 곧 끊을 연결에도 내지 않는다.
    fn again(&mut self, out: &mut Vec<Out>, id: u64, line: &impl Line<Seen = S>) {
        let mut rows = self.rows.values();
        let live = rows.any(|r| r.id == id && !matches!(r.at, At::Cancelled));
        if matches!(self.link, Link::Open) && !live && self.ended.len() <= ENDED_MAX {
            self.issue(out, id, line);
        }
    }

    /// `n` 을 끝낸다. 이 뒤로 이것으로 온 답에는 답하지 않는다.
    fn end(&mut self, n: [u8; 32]) -> Option<Row<S>> {
        self.ended.insert(n);
        self.rows.remove(&n)
    }

    fn result(&mut self, out: &mut Vec<Out>, id: u64, n: [u8; 32], taken: bool) {
        let result = Out::Result { id, n, taken };
        match &mut self.link {
            Link::Open => out.push(result),
            Link::Locked(lock) => lock.held = Some(result),
            Link::Closed => {}
        }
    }

    /// 물음의 번호와 해시가 낸 것과 같은 첫 번째만 적는다.
    fn drawn(&mut self, id: u64, n: &[u8; 32], shown: &[u8; 32], now: Now) {
        let Some(r) = self.rows.get_mut(n) else {
            return;
        };
        if let At::Open(at @ None) = &mut r.at
            && (r.id, r.shown) == (id, *shown)
        {
            *at = Some(now.steady);
        }
    }

    /// 처음 온 답이고 그린 물음의 것이면, 그린 때부터 지난 시간. 아니면 받지 않은 것으로 끝낸다.
    fn waited(
        &mut self,
        out: &mut Vec<Out>,
        (id, n): (u64, [u8; 32]),
        now: Now,
        line: &impl Line<Seen = S>,
    ) -> Option<Duration> {
        if self.ended.contains(&n) {
            return None;
        }
        match self.rows.get(&n).map(|r| (r.id == id, r.at)) {
            Some((_, At::Checking(_) | At::Cancelled)) => return None,
            Some((true, At::Open(Some(drawn)))) => {
                return Some(now.steady.saturating_duration_since(drawn));
            }
            Some((_, At::Open(_))) | None => {}
        }
        let row = self.end(n);
        self.result(out, row.as_ref().map_or(id, |r| r.id), n, false);
        if let Some(r) = row {
            self.again(out, r.id, line);
        }
        None
    }

    fn approve(
        &mut self,
        out: &mut Vec<Out>,
        (id, n): (u64, [u8; 32]),
        answer: Answer,
        now: Now,
        line: &impl Line<Seen = S>,
    ) {
        let Some(waited) = self.waited(out, (id, n), now, line) else {
            return;
        };
        let Some(r) = self.rows.get_mut(&n) else {
            return;
        };
        r.at = At::Checking(waited);
        let challenge = approve_challenge(&self.conn, &r.session, r.id, &r.shown, &n).ok();
        out.push(self.check(What::Approve, n, challenge, answer));
    }

    fn check(&self, what: What, n: [u8; 32], challenge: Option<[u8; 32]>, answer: Answer) -> Out {
        Out::Check(Box::new(Check {
            what,
            conn: self.conn,
            n,
            challenge,
            answer,
            passkey: self.passkey.clone(),
            site: self.site.clone(),
        }))
    }

    fn deny(
        &mut self,
        out: &mut Vec<Out>,
        (id, n): (u64, [u8; 32]),
        now: Now,
        line: &mut impl Line<Seen = S>,
    ) {
        let Some(waited) = self.waited(out, (id, n), now, line) else {
            return;
        };
        self.end(n);
        let taken = line.deny(id, waited);
        self.told(out, id, n, taken, now, line);
    }

    /// 엔진이 받았는지를 알리고, 받지 않았으면 다시 낸다.
    fn told(
        &mut self,
        out: &mut Vec<Out>,
        id: u64,
        n: [u8; 32],
        taken: bool,
        now: Now,
        line: &impl Line<Seen = S>,
    ) {
        self.result(out, id, n, taken);
        if taken {
            self.used = now.wall;
        } else {
            self.again(out, id, line);
        }
    }

    fn approve_checked(
        &mut self,
        out: &mut Vec<Out>,
        Checked { n, good, .. }: Checked,
        now: Now,
        line: &mut impl Line<Seen = S>,
    ) {
        let at = self.rows.get(&n).map(|r| r.at);
        if !matches!(at, Some(At::Checking(_) | At::Cancelled)) {
            return;
        }
        let Some(r) = self.end(n) else { return };
        if !good {
            self.wrong += 1;
            if self.wrong >= WRONG_MAX {
                return self.end_link(out);
            }
        }
        // 돌리기 바로 앞의 확인 — 취소되지 않았고, 줄에 있는 물음이 보인 그대로다.
        let taken = match r.at {
            At::Checking(waited) if good => {
                let same = |s: Shown<S>| s.session == r.session && s.seen == r.seen;
                line.show(r.id).is_some_and(same) && line.allow(r.id, waited)
            }
            _ => false,
        };
        self.told(out, r.id, n, taken, now, line);
    }

    fn lock(&mut self, out: &mut Vec<Out>) {
        self.revoke(|_| true);
        self.link = Link::Locked(Lock {
            n: None,
            held: None,
        });
        self.ask_unlock(out);
    }

    /// 새 `n` 으로 풀기를 기다린다.
    fn ask_unlock(&mut self, out: &mut Vec<Out>) {
        let Some(n) = self.fresh(out) else { return };
        if let Link::Locked(lock) = &mut self.link {
            lock.n = Some(n);
            out.push(Out::Locked(n));
        }
    }

    fn unlock(&mut self, out: &mut Vec<Out>, n: [u8; 32], answer: Answer) {
        let Link::Locked(lock) = &mut self.link else {
            return self.end_link(out);
        };
        if lock.n != Some(n) {
            return self.wrong_unlock(out, true);
        }
        lock.n = None;
        self.unlocking.insert(n, true);
        let challenge = unlock_challenge(&self.conn, &n).ok();
        out.push(self.check(What::Unlock, n, challenge, answer));
    }

    /// 틀린 풀기를 센다. 이번에 잠긴 동안의 것이면 새 `n` 으로 다시 기다리고, 그사이에 풀린 것이면 세기만 한다.
    fn wrong_unlock(&mut self, out: &mut Vec<Out>, again: bool) {
        self.wrong_unlocks += 1;
        if self.wrong_unlocks >= WRONG_MAX {
            self.end_link(out);
        } else if again {
            self.ask_unlock(out);
        }
    }

    fn unlock_checked(
        &mut self,
        out: &mut Vec<Out>,
        Checked { n, good, .. }: Checked,
        now: Now,
        line: &impl Line<Seen = S>,
    ) {
        let Some(opens) = self.unlocking.remove(&n) else {
            return;
        };
        if !good {
            return self.wrong_unlock(out, opens);
        }
        let Link::Locked(lock) = &mut self.link else {
            return;
        };
        if !opens {
            return;
        }
        let held = lock.held.take();
        self.link = Link::Open;
        self.unlocking.values_mut().for_each(|opens| *opens = false);
        self.used = now.wall;
        out.push(Out::Ready);
        out.extend(held);
        self.issue_all(out, line);
    }
}

/// 잠글 때인가. 시계가 조금 뒤로 간 것은 맞춘 것으로 보고, 많이 갔으면 얼마나 지났는지 모르므로 잠근다.
pub fn is_due(used: SystemTime, wall: SystemTime) -> bool {
    match wall.duration_since(used) {
        Ok(idle) => idle >= IDLE_MAX,
        Err(back) => back.duration() > BACK_MAX,
    }
}

/// 폰이 보낸 질문의 번호 — 최근 것과 같으면 다시 시키지 않는다. 연결이 바뀌어도 이어 쓴다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Questions(VecDeque<[u8; 16]>);

impl Questions {
    /// 처음 보는 번호면 적고 참.
    pub fn is_new(&mut self, id: [u8; 16]) -> bool {
        if self.0.contains(&id) {
            return false;
        }
        if self.0.len() == QUESTIONS_KEPT {
            self.0.pop_front();
        }
        self.0.push_back(id);
        true
    }
}

#[cfg(test)]
impl<S> Approvals<S> {
    /// 답을 기다리거나 확인하는 중인 `n` 의 수.
    pub(crate) fn live(&self) -> usize {
        let rows = self.rows.values();
        rows.filter(|r| !matches!(r.at, At::Cancelled)).count()
    }
}

#[cfg(test)]
impl Check {
    pub(crate) fn n(&self) -> [u8; 32] {
        self.n
    }
}

#[cfg(test)]
impl Checked {
    /// 서명 없이 상태만 보는 시험에 쓴다.
    pub(crate) fn fixed(conn: [u8; 32], n: [u8; 32], good: bool) -> Checked {
        Checked {
            what: What::Approve,
            conn,
            n,
            good,
        }
    }
}
