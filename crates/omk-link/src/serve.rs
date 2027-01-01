//! 짝지은 폰을 기다린다. 중계에 붙어 있다가 폰이 오면 맺고, 끊기면 비밀을 버리고 다시 기다린다.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use omk_app_core::controller::{Handle, Part, Signals};
use omk_app_core::dialog::Seat;
use omk_remote::{
    Approvals, DeskWaiting, Identity, Json, Now, Out, Passkey, Session, Site, ToDesk, ToPhone,
    is_due, resume,
};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, sleep_until};

use crate::board::{Around, Board, Desk, Seen, Stepped};
use crate::net::{Ended, Net};
use crate::relay::{Fall, Guard, Heard, Relay};
use crate::talk::{self, Said, Unasked};

/// 짝지은 때부터 이만큼 지나면 끊긴 것으로 본다.
const LASTS: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// [`crate::Times::wrong`] 동안 이만큼 맺지 못하면 방에서 나와 쉰다.
const WRONG_MAX: usize = 20;

/// 짝. 보관함에 둘 것에서 PC 의 신원 열쇠를 뺀 것이다.
#[derive(Clone, PartialEq, Eq)]
pub struct Paired {
    /// 폰의 신원 공개 키.
    pub phone: [u8; 65],
    pub passkey: Passkey,
    pub site: Site,
    /// 이어 쓸 방.
    pub room: [u8; 16],
    /// 짝지은 때.
    pub at: SystemTime,
    /// 마지막으로 쓴 때.
    pub used: SystemTime,
}

impl fmt::Debug for Paired {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Paired(..)")
    }
}

/// 지금 어떤가. 까닭은 싣지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 서버에 붙지 못했다. 쉬었다가 다시 붙는다.
    Offline,
    /// 폰을 기다린다.
    Waiting,
    Linked,
    /// 맺었지만 잠겼다.
    Locked,
    /// 폰이 붙지 못하고 있다. 잠시 쉰다.
    Resting,
}

/// 부르는 쪽에 알리는 것.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    State(State),
    /// 마지막으로 쓴 때. 연결이 시작하고 끝날 때 온다 — 보관함에 적는다.
    Used(SystemTime),
}

type Tell = Arc<dyn Fn(Told) + Send + Sync>;

/// 짝지은 폰을 기다리는 일. 끝내려면 [`Serve::run`] 을 기다리기를 그만둔다 — 붙어 있던 폰의 비밀과 물음도 함께 버려진다.
pub struct Serve {
    pub net: Net,
    /// 이 PC 의 신원 열쇠.
    pub desk: Identity,
    pub paired: Paired,
    pub app: Handle,
    pub tell: Tell,
}

impl fmt::Debug for Serve {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Serve(..)")
    }
}

/// 방의 폰 자리.
enum At {
    Empty,
    /// 앉았다. 아직 누구인지 모른다.
    Meeting {
        until: Instant,
        answered: Option<Box<DeskWaiting>>,
    },
    Linked(Box<Linked>),
}

enum Turn {
    Heard(Heard),
    Late,
    Signal(Option<Vec<Part>>),
    Tick,
}

/// 중계를 떠난 까닭.
enum Left {
    Fall(Fall),
    Rest,
}

/// 이 연결은 끝이다.
#[derive(Debug)]
struct Over;

async fn seat_turn(at: &mut At) -> Turn {
    match at {
        At::Empty => std::future::pending().await,
        At::Meeting { until, .. } => {
            sleep_until(*until).await;
            Turn::Late
        }
        At::Linked(l) => {
            sleep_until(l.quiet).await;
            Turn::Signal(l.signals.next().await)
        }
    }
}

fn is_over(paired: SystemTime, now: Now) -> bool {
    let since = now.wall.duration_since(paired);
    since.is_ok_and(|d| d >= LASTS)
}

impl Serve {
    /// 스스로 다시 붙지 않을 까닭이 생길 때까지.
    pub async fn run(mut self) -> Ended {
        let mut tries = 0;
        let mut wrong = VecDeque::new();
        loop {
            if self.is_over() {
                return Ended::Expired;
            }
            let left = match Relay::attach(&self.net, &self.paired.room).await {
                Ok(relay) => {
                    let (since, mut at) = (Instant::now(), At::Empty);
                    let left = self.sit(relay, &mut at, &mut wrong).await;
                    self.leave(&mut at);
                    // 오래 붙어 있었으면 처음부터 다시 센다.
                    if since.elapsed() >= self.net.times.retry_max {
                        tries = 0;
                    }
                    left
                }
                Err(fall) => Left::Fall(fall),
            };
            match left {
                Left::Fall(Fall::Stop(e)) => return e,
                Left::Fall(Fall::Again) => {
                    self.say(State::Offline);
                    sleep(self.net.delay(tries)).await;
                    tries += 1;
                }
                Left::Rest => {
                    self.say(State::Resting);
                    wrong.clear();
                    sleep(self.net.times.rest).await;
                }
            }
        }
    }

    fn say(&self, state: State) {
        (self.tell)(Told::State(state));
    }

    /// 짝지은 지 너무 오래되었다.
    fn is_over(&self) -> bool {
        is_over(self.paired.at, self.net.now())
    }

    /// 방에 앉아 있는 동안.
    async fn sit(&mut self, mut relay: Relay, at: &mut At, wrong: &mut VecDeque<Instant>) -> Left {
        let mut tick = interval(self.net.times.tick);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        self.say(State::Waiting);
        loop {
            // 소켓이 먼저다 — 떠난 폰의 물음에 답하지 않는다.
            let turn = tokio::select! {
                biased;
                h = relay.next() => Turn::Heard(h),
                t = seat_turn(at) => t,
                _ = tick.tick() => Turn::Tick,
            };
            // 온 것을 듣기 전에 본다.
            if self.is_over() {
                return Left::Fall(Fall::Stop(Ended::Expired));
            }
            // 맺을 때가 지났으면 함께 와 있던 것도 늦었다.
            let late = matches!(at, At::Meeting { until, .. } if Instant::now() >= *until);
            let went = match turn {
                Turn::Heard(Heard::Frame(_)) if late => Err(Over),
                Turn::Heard(Heard::Lost(fall)) => return Left::Fall(fall),
                Turn::Heard(Heard::Peer(here)) => {
                    // 앞의 폰에 보낼 것이 새 폰에 가지 않게 한다. 나가다 만 것은 소켓을 끊어야 멈춘다.
                    let stuck = relay.is_stuck();
                    relay.forget();
                    if self.leave(at) {
                        self.say(State::Waiting);
                    }
                    if stuck {
                        return Left::Fall(Fall::Again);
                    }
                    if here {
                        *at = At::Meeting {
                            until: Instant::now() + self.net.times.handshake,
                            answered: None,
                        };
                    }
                    Ok(())
                }
                Turn::Heard(Heard::Frame(frame)) => self.hear(at, &mut relay, &frame).await,
                // 아직 나가지 않은 것은 보내지 않는다.
                Turn::Heard(Heard::Early) | Turn::Late => Err(Over),
                Turn::Signal(parts) => match (&mut *at, parts) {
                    (At::Linked(l), Some(parts)) => l.signal(self, &mut relay, &parts).await,
                    _ => Err(Over),
                },
                // 밀린 것이 나가기 앞에서 때가 되었으면 간격을 기다리지 않는다.
                Turn::Heard(Heard::Due) | Turn::Tick => match &mut *at {
                    At::Linked(l) => l.tick(self, &mut relay).await,
                    At::Empty | At::Meeting { .. } => Ok(()),
                },
            };
            if went.is_ok() {
                continue;
            }
            // 밀린 것은 보내지 않는다 — 나갈 때에는 잠겨 있을 수 있다. 나가다 만 것은 소켓을 끊어야 멈춘다.
            let stuck = relay.is_stuck();
            relay.drop_phone();
            let linked = self.leave(at);
            if stuck {
                return Left::Fall(Fall::Again);
            }
            if linked {
                self.say(State::Waiting);
                continue;
            }
            let now = Instant::now();
            wrong.push_back(now);
            while wrong
                .front()
                .is_some_and(|t| now - *t >= self.net.times.wrong)
            {
                wrong.pop_front();
            }
            if wrong.len() >= WRONG_MAX {
                return Left::Rest;
            }
        }
    }

    /// 자리를 비운다. 그 연결의 비밀과 낸 물음이 함께 버려진다. 맺은 폰이었으면 참.
    fn leave(&mut self, at: &mut At) -> bool {
        let At::Linked(l) = std::mem::replace(at, At::Empty) else {
            return false;
        };
        // 다음 연결이 이어서 센다.
        self.paired.used = l.seat.used;
        true
    }

    async fn hear(&mut self, at: &mut At, relay: &mut Relay, frame: &[u8]) -> Result<(), Over> {
        match at {
            // 비우라고 한 자리에서 늦게 온 것이다.
            At::Empty => Ok(()),
            At::Meeting { answered, .. } => {
                let Some(waiting) = answered.take() else {
                    let (room, phone) = (&self.paired.room, &self.paired.phone);
                    let made = resume(room, &self.desk, phone, frame).map_err(|_| Over)?;
                    let (frames, waiting) = made;
                    *answered = Some(Box::new(waiting));
                    let sent = frames.into_iter().all(|f| relay.send(f));
                    return sent.then_some(()).ok_or(Over);
                };
                let session = waiting.finish(frame).map_err(|_| Over)?;
                let (linked, out) = Linked::start(self, session).await.ok_or(Over)?;
                // 여기서부터 어긋나면 맺은 연결이 끝나는 것이다.
                *at = At::Linked(Box::new(linked));
                // 처음 나가는 것은 `READY` 나 `LOCKED` 다.
                relay.hold();
                match at {
                    At::Linked(l) => l.act(self, relay, out).await,
                    At::Empty | At::Meeting { .. } => Err(Over),
                }
            }
            At::Linked(l) => l.hear(self, relay, frame).await,
        }
    }
}

/// 이음매의 자리. 버리면 떠난다.
struct Chair {
    seat: Seat,
    app: Handle,
    tell: Tell,
    /// 마지막으로 쓴 때.
    used: SystemTime,
}

impl Drop for Chair {
    fn drop(&mut self) {
        self.app.seat_left(self.seat);
        (self.tell)(Told::Used(self.used));
    }
}

/// 맺은 폰.
struct Linked {
    session: Session,
    /// 조율 스레드에 가 있는 동안에만 없다.
    board: Option<Board>,
    seat: Chair,
    signals: Signals,
    /// 이때까지는 신호를 보내지 않는다.
    quiet: Instant,
    /// 잠기지 않았다.
    open: bool,
    around: Around,
    /// 틀에 담지 못해 폰에 내지 않은 물음.
    unasked: Unasked,
    /// 마지막으로 보낸 "지금".
    told: Option<String>,
}

impl Linked {
    async fn start(s: &Serve, session: Session) -> Option<(Linked, Vec<Out>)> {
        let seat = Chair {
            seat: s.app.seat_new().await?,
            app: s.app.clone(),
            tell: Arc::clone(&s.tell),
            used: s.paired.used,
        };
        let signals = s.app.watch(seat.seat).await?;
        let (conn, paired, clock) = (session.conn, s.paired.clone(), Arc::clone(&s.net.clock));
        let begin = move |desk: &Desk<'_, '_>| {
            Approvals::start(
                conn,
                paired.passkey,
                paired.site,
                paired.used,
                clock(),
                desk,
            )
        };
        let started = seat
            .app
            .on_line(seat.seat, |line| Board::start(line, begin));
        let Stepped { board, out, around } = started.await?;
        (seat.tell)(Told::Used(seat.used));
        let linked = Linked {
            session,
            board: Some(board),
            seat,
            signals,
            quiet: Instant::now(),
            open: false,
            around,
            unasked: Unasked::default(),
            told: None,
        };
        Some((linked, out))
    }

    /// 상태를 조율 스레드로 보내 한 걸음 옮기고 돌려받는다. 앱이 끝났거나 자리가 없어졌으면 이 연결도 끝이다.
    async fn on_desk(
        &mut self,
        f: impl FnOnce(Board, &mut omk_app_core::controller::AwayLine<'_>) -> Stepped + Send + 'static,
    ) -> Result<Vec<Out>, Over> {
        let board = self.board.take().ok_or(Over)?;
        let app = &self.seat.app;
        let stepped = app
            .on_line(self.seat.seat, move |line| f(board, line))
            .await;
        let Stepped { board, out, around } = stepped.ok_or(Over)?;
        self.seat.used = board.approvals.last_used();
        self.board = Some(board);
        self.around = around;
        Ok(out)
    }

    async fn step(
        &mut self,
        s: &Serve,
        f: impl FnOnce(&mut Approvals<Seen>, &mut Desk<'_, '_>, Now) -> Vec<Out> + Send + 'static,
    ) -> Result<Vec<Out>, Over> {
        // 시계는 조율 스레드에서 읽는다 — 차례를 기다리는 동안 때가 될 수 있다.
        let (paired, clock) = (s.paired.at, Arc::clone(&s.net.clock));
        let step = move |a: &mut Approvals<Seen>, desk: &mut Desk<'_, '_>| {
            let now = clock();
            if is_over(paired, now) {
                a.close();
                return vec![Out::Close];
            }
            f(a, desk, now)
        };
        self.on_desk(|board, line| board.step(line, step)).await
    }

    async fn hear(&mut self, s: &Serve, relay: &mut Relay, frame: &[u8]) -> Result<(), Over> {
        // 답을 받은 때를 먼저 적는다. 잠글 때인지는 걸음이 본다.
        let heard = s.net.now();
        let message: ToDesk = self.session.hear(frame).map_err(|_| Over)?;
        let step = self.step(s, move |a, desk, now| {
            let mut out = a.tick(now);
            out.extend(a.hear(message, heard, desk));
            out
        });
        let out = step.await?;
        self.act(s, relay, out).await
    }

    async fn signal(&mut self, s: &Serve, relay: &mut Relay, parts: &[Part]) -> Result<(), Over> {
        self.quiet = Instant::now() + s.net.times.signal;
        let clock = Arc::clone(&s.net.clock);
        let out = self
            .on_desk(move |board, line| board.look(line, clock()))
            .await?;
        self.act(s, relay, out).await?;
        if self.open && !parts.is_empty() {
            self.tell_json(relay, &talk::changed(parts))?;
        }
        Ok(())
    }

    async fn tick(&mut self, s: &Serve, relay: &mut Relay) -> Result<(), Over> {
        let out = self.due(s)?;
        self.act(s, relay, out).await
    }

    /// 잠글 때가 되었으면 할 일.
    fn due(&mut self, s: &Serve) -> Result<Vec<Out>, Over> {
        let board = self.board.as_mut().ok_or(Over)?;
        Ok(board.approvals.tick(s.net.now()))
    }

    /// 할 일을 차례대로 한다. 하다가 생긴 것은 뒤에 붙는다.
    async fn act(&mut self, s: &Serve, relay: &mut Relay, out: Vec<Out>) -> Result<(), Over> {
        let mut todo = VecDeque::from(out);
        while let Some(out) = todo.pop_front() {
            self.unasked.saw(&out);
            match &out {
                Out::Ready => {
                    self.open = true;
                    s.say(State::Linked);
                }
                Out::Locked(_) => {
                    self.open = false;
                    self.told = None;
                    s.say(State::Locked);
                    // 잠긴 뒤에는 `LOCKED` 만 나간다. 번호를 매긴 묶음은 가운데를 버릴 수 없으니 연결을 끝낸다.
                    if relay.is_behind() {
                        return Err(Over);
                    }
                }
                _ => {}
            }
            if let Some(message) = out.message() {
                self.tell(relay, &message)?;
                continue;
            }
            match out {
                // 확인은 짧다. 여기서 바로 하면 그사이에 연결의 상태가 바뀔 일이 없다. 줄이 바뀐 것은 다음 걸음이 본다.
                Out::Check(check) => {
                    let checked = check.run();
                    let more = self.step(s, move |a, desk, now| a.checked(checked, now, desk));
                    todo.extend(more.await?);
                }
                Out::Json(text) => todo.extend(self.said(s, relay, &text).await?),
                Out::Unasked(_) => {}
                // 보낼 것인데 묶음이 되지 않았다.
                Out::Close | Out::Ready | Out::Locked(_) | Out::Ask { .. } | Out::Result { .. } => {
                    return Err(Over);
                }
            }
        }
        self.unasked.keep(&self.around);
        if self.open {
            let now = talk::now(&self.around, &self.unasked);
            if self.told.as_ref() != Some(&now) {
                self.tell_json(relay, &now)?;
                self.told = Some(now);
            }
        }
        relay.guard(self.open.then(|| self.guard(s)));
        Ok(())
    }

    /// 쌓은 대화와 물음은 잠글 때나 짝이 끝날 때가 되면 더 나가지 않는다.
    fn guard(&self, s: &Serve) -> Guard {
        let (paired, used, clock) = (s.paired.at, self.seat.used, Arc::clone(&s.net.clock));
        Box::new(move || {
            let now = clock();
            is_due(used, now.wall) || is_over(paired, now)
        })
    }

    /// 폰이 시킨 것.
    async fn said(&mut self, s: &Serve, relay: &mut Relay, text: &str) -> Result<Vec<Out>, Over> {
        match Said::read(text).ok_or(Over)? {
            Said::Other => Ok(vec![]),
            Said::Stop { session } => {
                let app = self.seat.app.clone();
                self.step(s, move |a, desk, now| {
                    let out = a.tick(now);
                    // 방금 잠겼으면 멈추지 않는다.
                    if out.is_empty() && desk.session() == Some(&*session) {
                        app.chat_stop(Some(session));
                        return a.used(now);
                    }
                    out
                })
                .await
            }
            Said::Chat { session, since } => {
                let app = &self.seat.app;
                let view = app.away_chat(self.seat.seat, session.clone(), since).await;
                // 읽는 사이에 잠글 때가 되었으면 보내지 않는다.
                let out = self.due(s)?;
                if out.is_empty() && self.open {
                    let name = match &view {
                        Some(_) => &*session,
                        None => talk::unread(&self.around, &session),
                    };
                    for text in talk::chat(name, view).ok_or(Over)? {
                        self.tell_json(relay, &text)?;
                    }
                }
                Ok(out)
            }
        }
    }

    fn tell_json(&mut self, relay: &mut Relay, text: &str) -> Result<(), Over> {
        let json = Json::new(text).map_err(|_| Over)?;
        self.tell(relay, &ToPhone::Json(json))
    }

    /// 잠그자마자 쌓는다 — 잠근 차례와 나가는 차례가 같다.
    fn tell(&mut self, relay: &mut Relay, message: &ToPhone<'_>) -> Result<(), Over> {
        let frame = self.session.tell(message).map_err(|_| Over)?;
        relay.send(frame).then_some(()).ok_or(Over)
    }
}

#[cfg(test)]
#[path = "../tests/link/app.rs"]
#[allow(dead_code, clippy::unwrap_used)]
mod app;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn leaving_gives_the_seat_back() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let app = app::App::open(&rt);
        rt.block_on(async {
            let seat = app.handle.seat_new().await.unwrap();
            let chair = Chair {
                seat,
                app: app.handle.clone(),
                tell: Arc::new(|_| {}),
                used: SystemTime::now(),
            };
            assert!(app.handle.on_line(seat, |_| ()).await.is_some());
            drop(chair);
            assert!(app.handle.on_line(seat, |_| ()).await.is_none());
        });
    }
}
