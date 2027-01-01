//! 짝짓기 — QR 을 띄운 때부터 짝을 저장할 때까지(규격 2절).

use std::fmt;

use omk_remote::{
    DeskWaiting, Hidden, Identity, PairingQr, Passkey, Session, Site, ToDesk, ToPhone,
    enroll_challenge,
};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep};

use crate::net::{Ended, Net};
use crate::relay::{Fall, Heard, Relay, within};
use crate::serve::Paired;

/// 숫자를 이만큼 틀리면 버린다.
const TYPED_MAX: u32 = 3;

/// 화면이 보일 것.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// 폰이 붙었다. 폰에 뜬 숫자를 옮겨 칠 칸을 띄운다.
    Digits,
    /// 숫자가 다르다.
    Wrong,
    /// 폰이 패스키를 만든다.
    Enrolling,
}

/// 짝짓지 못했다. 아무것도 저장하지 않는다 — 앞서 짝지은 것이 있으면 그대로다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failed {
    /// QR 을 새로 띄워야 한다. 까닭은 말하지 않는다.
    Again,
    Ended(Ended),
}

/// QR 하나로 하는 짝짓기.
pub struct Pairing {
    qr: PairingQr,
    site: Site,
}

impl fmt::Debug for Pairing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pairing(..)")
    }
}

/// 방의 폰 자리.
enum At {
    Empty,
    Meeting {
        until: Instant,
        answered: Option<Box<DeskWaiting>>,
    },
}

impl Pairing {
    /// `site` 는 폰의 화면을 내주는 서버다.
    pub fn new(desk: &Identity, site: Site) -> Result<Pairing, Failed> {
        let qr = PairingQr::new(&desk.public()).map_err(|_| Failed::Again)?;
        Ok(Pairing { qr, site })
    }

    /// 주소의 `#` 뒤에 붙일 글. 비밀이 들어 있다 — 화면에만 그리고 남기지 않는다.
    pub fn fragment(&self) -> Result<Hidden<String>, Failed> {
        self.qr.fragment().map_err(|_| Failed::Again)
    }

    /// QR 을 띄웠다. 돌려주는 것을 저장하면 짝짓기가 끝난다. 그만두려면 `typed` 를 닫거나 기다리기를 그만둔다.
    /// 한 계정은 방을 하나만 쓴다 — 앞의 짝을 기다리는 일([`crate::Serve`])은 먼저 끝내고 부른다.
    pub async fn run(
        mut self,
        net: &Net,
        desk: &Identity,
        typed: &mut mpsc::Receiver<String>,
        show: impl Fn(Step),
    ) -> Result<Paired, Failed> {
        let until = Instant::now() + net.times.qr;
        let meet = self.meet(net, desk, typed);
        let (mut relay, mut session) = within(until, meet).await.ok_or(Failed::Again)??;

        let until = Instant::now() + net.times.enroll;
        let enroll = self.enroll(net, &mut relay, &mut session, typed, &show);
        let passkey = within(until, enroll).await.ok_or(Failed::Again)??;

        let room = net.random().ok_or(Failed::Again)?;
        tell(&mut relay, &mut session, &ToPhone::Paired(&room))?;
        let until = Instant::now() + net.times.paired;
        let sure = within(until, hear(&mut relay, &mut session, typed)).await;
        if sure.ok_or(Failed::Again)?? != ToDesk::PairedOk {
            return Err(Failed::Again);
        }
        let now = net.now().wall;
        Ok(Paired {
            phone: session.peer,
            passkey,
            site: self.site,
            room,
            at: now,
            used: now,
        })
    }

    /// 폰과 맺을 때까지. 그 전에 끊긴 것은 다시 붙는다 — QR 이 아직 쓰이지 않았으면.
    async fn meet(
        &mut self,
        net: &Net,
        desk: &Identity,
        typed: &mut mpsc::Receiver<String>,
    ) -> Result<(Relay, Session), Failed> {
        let mut tries = 0;
        loop {
            let fall = match Relay::attach(net, &self.qr.room()).await {
                Ok(mut relay) => match self.sit(net, desk, &mut relay, typed).await? {
                    Ok(session) => return Ok((relay, session)),
                    Err(fall) => fall,
                },
                Err(fall) => fall,
            };
            if let Fall::Stop(e) = fall {
                return Err(Failed::Ended(e));
            }
            if self.qr.is_spent() {
                return Err(Failed::Again);
            }
            sleep(net.delay(tries)).await;
            tries += 1;
        }
    }

    async fn sit(
        &mut self,
        net: &Net,
        desk: &Identity,
        relay: &mut Relay,
        typed: &mut mpsc::Receiver<String>,
    ) -> Result<Result<Session, Fall>, Failed> {
        let mut at = At::Empty;
        loop {
            let late = async {
                match &at {
                    At::Empty => std::future::pending().await,
                    At::Meeting { until, .. } => tokio::time::sleep_until(*until).await,
                }
            };
            let heard = tokio::select! {
                biased;
                h = relay.next() => Some(h),
                // 창을 닫았다. 숫자는 아직 칠 때가 아니다.
                None = typed.recv() => return Err(Failed::Again),
                () = late => None,
            };
            // 맺을 때가 지났으면 함께 와 있던 것도 늦었다.
            let over = matches!(&at, At::Meeting { until, .. } if Instant::now() >= *until);
            let went = match heard {
                Some(Heard::Frame(_)) if over => false,
                Some(Heard::Lost(fall)) => return Ok(Err(fall)),
                Some(Heard::Peer(here)) => {
                    // 앞의 폰에 보낼 것이 새 폰에 가지 않게 한다. 나가다 만 것은 소켓을 끊어야 멈춘다.
                    if relay.is_stuck() {
                        return Ok(Err(Fall::Again));
                    }
                    relay.forget();
                    at = match here {
                        true => At::Meeting {
                            until: Instant::now() + net.times.handshake,
                            answered: None,
                        },
                        false => At::Empty,
                    };
                    !self.qr.is_spent()
                }
                Some(Heard::Frame(frame)) => match &mut at {
                    At::Empty => continue,
                    At::Meeting { answered, .. } => match answered.take() {
                        Some(waiting) => match waiting.finish(&frame) {
                            Ok(session) => return Ok(Ok(session)),
                            Err(_) => false,
                        },
                        None => match self.qr.answer(desk, &frame) {
                            Ok((frames, waiting)) => {
                                *answered = Some(Box::new(waiting));
                                frames.into_iter().all(|f| relay.send(f))
                            }
                            Err(_) => false,
                        },
                    },
                },
                Some(Heard::Early | Heard::Due) | None => false,
            };
            if went {
                continue;
            }
            // 바인더가 맞은 QR 은 다시 쓰지 않는다. 틀린 것은 자리만 비운다.
            if self.qr.is_spent() {
                return Err(Failed::Again);
            }
            relay.drop_phone();
            at = At::Empty;
        }
    }

    /// 숫자를 견주고 패스키를 등록한다. 숫자가 맞기 전에는 어느 쪽도 아무것도 보내지 않는다.
    async fn enroll(
        &self,
        net: &Net,
        relay: &mut Relay,
        session: &mut Session,
        typed: &mut mpsc::Receiver<String>,
        show: &impl Fn(Step),
    ) -> Result<Passkey, Failed> {
        show(Step::Digits);
        let mut wrong = 0;
        loop {
            let digits = tokio::select! {
                biased;
                // 떠났거나, 보낼 것이 없는데 보냈다.
                _ = relay.next() => return Err(Failed::Again),
                t = typed.recv() => t.ok_or(Failed::Again)?,
            };
            if session.is_digits(&digits) {
                break;
            }
            wrong += 1;
            if wrong >= TYPED_MAX {
                return Err(Failed::Again);
            }
            show(Step::Wrong);
        }
        show(Step::Enrolling);
        let (Some(n), Some(user)) = (net.random(), net.random()) else {
            return Err(Failed::Again);
        };
        tell(relay, session, &ToPhone::Enroll { n: &n, user: &user })?;
        let challenge = enroll_challenge(&session.conn, &n).map_err(|_| Failed::Again)?;
        match hear(relay, session, typed).await? {
            ToDesk::Enrolled { n: back, made } if back == n => {
                Passkey::enroll(&self.site, &challenge, user, &made).map_err(|_| Failed::Again)
            }
            _ => Err(Failed::Again),
        }
    }
}

fn tell(relay: &mut Relay, session: &mut Session, message: &ToPhone<'_>) -> Result<(), Failed> {
    let frame = session.tell(message).map_err(|_| Failed::Again)?;
    // 폰은 이것을 받은 뒤에만 답한다.
    relay.hold();
    relay.send(frame).then_some(()).ok_or(Failed::Again)
}

/// 폰의 다음 메시지. 떠났거나, 풀리지 않거나, 사용자가 창을 닫았으면 끝이다.
async fn hear(
    relay: &mut Relay,
    session: &mut Session,
    typed: &mut mpsc::Receiver<String>,
) -> Result<ToDesk, Failed> {
    loop {
        tokio::select! {
            biased;
            h = relay.next() => return match h {
                Heard::Frame(f) => session.hear(&f).map_err(|_| Failed::Again),
                Heard::Early | Heard::Due | Heard::Peer(_) | Heard::Lost(_) => {
                    Err(Failed::Again)
                }
            },
            // 맞은 뒤에 더 친 것은 버린다.
            t = typed.recv() => { t.ok_or(Failed::Again)?; }
        }
    }
}
