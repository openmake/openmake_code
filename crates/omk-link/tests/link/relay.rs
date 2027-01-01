//! 프로세스 안의 가짜 중계 — 규격 6.1·6.2절의 규칙만. PC 는 진짜 웹소켓으로 붙는다.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use omk_bridge_conn::transport::{BoxStream, ConnectFuture, Connector, WsTarget};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

/// 어느 쪽으로 가는 묶음인가.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum To {
    Desk,
    Phone,
}

enum Say {
    Frame(Vec<u8>),
    Close(u16, &'static str),
    /// 닫는 글 없이 끊는다.
    Cut,
}

#[derive(Default)]
struct Inner {
    serial: u64,
    desk: Option<(u64, [u8; 16], UnboundedSender<Say>)>,
    phone: Option<(u64, UnboundedSender<Vec<u8>>)>,
    /// 있으면 넘기지 않고 쥔다.
    held: BTreeMap<To, Vec<Vec<u8>>>,
    /// PC 가 보낸 묶음의 종류, 온 차례대로.
    kinds: Vec<u8>,
    /// PC 가 붙을 때의 주소와 키.
    asked: Vec<(String, String)>,
    refuse: Option<u16>,
    /// PC 가 보낸 것을 읽지 않는다.
    stalled: bool,
    /// 소켓에 머물 수 있는 바이트.
    narrow: Option<usize>,
    /// 있으면 PC 는 아직 듣지 못했다 — 누가 앉고 떠난 것까지.
    late: Option<Vec<Say>>,
}

#[derive(Clone, Default)]
pub struct Relay(Arc<Mutex<Inner>>);

/// 폰 자리에 앉은 소켓.
pub struct Seat {
    relay: Relay,
    me: u64,
    from: UnboundedReceiver<Vec<u8>>,
}

fn framed(kind: u8, body: &[u8]) -> Vec<u8> {
    let len = u32::try_from(body.len()).unwrap().to_be_bytes();
    [&[1, kind][..], &len, body].concat()
}

impl Inner {
    fn deliver(&mut self, to: To, frame: Vec<u8>) {
        if let Some(held) = self.held.get_mut(&to) {
            held.push(frame);
            return;
        }
        match to {
            To::Desk => self.tell_desk(Say::Frame(frame)),
            // 상대가 없으면 버리고 알린다.
            To::Phone => match &self.phone {
                Some((_, tx)) => drop(tx.send(frame)),
                None => self.tell_desk(Say::Frame(framed(0x81, &[0]))),
            },
        }
    }

    fn tell_desk(&mut self, say: Say) {
        if let Some(late) = &mut self.late {
            late.push(say);
        } else if let Some((_, _, tx)) = &self.desk {
            let _ = tx.send(say);
        }
    }

    fn phone_leaves(&mut self) {
        if self.phone.take().is_some() {
            self.tell_desk(Say::Frame(framed(0x81, &[0])));
        }
    }

    fn desk_leaves(&mut self, me: u64) {
        if self.desk.as_ref().is_some_and(|(n, ..)| *n == me) {
            self.desk = None;
            self.phone = None;
            self.held.clear();
        }
    }

    /// PC 가 보낸 묶음 하나. 거짓이면 끊는다.
    fn desk_says(&mut self, me: u64, tx: &UnboundedSender<Say>, frame: Vec<u8>) -> bool {
        let body = frame.get(6..).unwrap();
        assert_eq!(frame, framed(frame[1], body), "앞머리가 어긋난다");
        self.kinds.push(frame[1]);
        let seated = self.desk.as_ref().is_some_and(|(n, ..)| *n == me);
        match frame[1] {
            0x80 if !seated => {
                // 한 계정에 방 하나 — 앞의 방을 닫는다.
                self.tell_desk(Say::Close(4409, ""));
                self.phone = None;
                self.desk = Some((me, body.try_into().unwrap(), tx.clone()));
            }
            0x82 if seated => self.phone_leaves(),
            0x02 | 0x03 | 0x10 if seated => self.deliver(To::Phone, frame),
            _ => return false,
        }
        true
    }
}

impl Relay {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn serve(self, stream: tokio::io::DuplexStream) {
        let refuse = self.lock().refuse;
        let seen = self.clone();
        #[allow(clippy::result_large_err)]
        let look = move |req: &Request, res: Response| {
            let key = req.headers().get("authorization");
            let key = key.map_or("", |k| k.to_str().unwrap()).to_owned();
            seen.lock().asked.push((req.uri().to_string(), key));
            match refuse {
                None => Ok(res),
                Some(code) => {
                    let mut no = ErrorResponse::new(None);
                    *no.status_mut() = code.try_into().unwrap();
                    Err(no)
                }
            }
        };
        let Ok(mut ws) = accept_hdr_async(stream, look).await else {
            return;
        };
        let (tx, mut rx) = unbounded_channel();
        let me = {
            let mut i = self.lock();
            i.serial += 1;
            i.serial
        };
        loop {
            let stalled = self.lock().stalled;
            tokio::select! {
                said = rx.recv() => match said {
                    Some(Say::Frame(f)) => drop(ws.send(Message::binary(f)).await),
                    Some(Say::Close(code, why)) => {
                        let close = CloseFrame { code: code.into(), reason: why.into() };
                        let _ = ws.close(Some(close)).await;
                        break;
                    }
                    Some(Say::Cut) | None => break,
                },
                () = tokio::time::sleep(Duration::from_millis(2)), if stalled => {}
                got = ws.next(), if !stalled => match got {
                    Some(Ok(Message::Binary(b))) => {
                        if !self.lock().desk_says(me, &tx, b.into()) {
                            break;
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    _ => break,
                },
            }
        }
        self.lock().desk_leaves(me);
    }

    /// 폰이 붙는다. 그런 방이 없으면 `None`. 앞의 폰은 밀려난다.
    pub fn sit(&self, room: [u8; 16]) -> Option<Seat> {
        let mut i = self.lock();
        if i.desk.as_ref().is_none_or(|(_, r, _)| *r != room) {
            return None;
        }
        i.phone_leaves();
        i.serial += 1;
        let (tx, from) = unbounded_channel();
        let me = i.serial;
        i.phone = Some((me, tx));
        i.tell_desk(Say::Frame(framed(0x81, &[1])));
        Some(Seat {
            relay: self.clone(),
            me,
            from,
        })
    }

    /// 여기서부터 `to` 로 가는 것을 쥔다.
    pub fn hold(&self, to: To) {
        self.lock().held.insert(to, vec![]);
    }

    /// 쥔 것을 꺼내고 그만 쥔다.
    pub fn take(&self, to: To) -> Vec<Vec<u8>> {
        self.lock().held.remove(&to).unwrap()
    }

    pub fn held(&self, to: To) -> usize {
        self.lock().held.get(&to).map_or(0, Vec::len)
    }

    pub fn put(&self, to: To, frames: Vec<Vec<u8>>) {
        let mut i = self.lock();
        for f in frames {
            i.deliver(to, f);
        }
    }

    /// 여기서부터 PC 가 듣는 것이 늦다.
    pub fn delay_desk(&self) {
        self.lock().late = Some(vec![]);
    }

    /// 늦던 것이 온 차례대로 닿는다.
    pub fn catch_up(&self) {
        let mut i = self.lock();
        for say in i.late.take().unwrap() {
            i.tell_desk(say);
        }
    }

    pub fn close_desk(&self, code: u16) {
        self.close_desk_saying(code, "");
    }

    pub fn close_desk_saying(&self, code: u16, why: &'static str) {
        self.lock().tell_desk(Say::Close(code, why));
    }

    pub fn cut_desk(&self) {
        self.lock().tell_desk(Say::Cut);
    }

    pub fn stall(&self, on: bool) {
        self.lock().stalled = on;
    }

    /// 다음에 붙는 소켓부터.
    pub fn narrow(&self, bytes: usize) {
        self.lock().narrow = Some(bytes);
    }

    pub fn refuse(&self, status: Option<u16>) {
        self.lock().refuse = status;
    }

    pub fn room(&self) -> Option<[u8; 16]> {
        self.lock().desk.as_ref().map(|(_, room, _)| *room)
    }

    pub fn has_phone(&self) -> bool {
        self.lock().phone.is_some()
    }

    /// PC 가 폰에 보낸 묶음의 수.
    pub fn sent(&self) -> usize {
        [0x02, 0x03, 0x10].map(|k| self.count(k)).iter().sum()
    }

    /// PC 가 방에 앉은 수.
    pub fn joined(&self) -> usize {
        self.count(0x80)
    }

    pub fn asked(&self) -> Vec<(String, String)> {
        self.lock().asked.clone()
    }

    pub fn count(&self, kind: u8) -> usize {
        self.lock().kinds.iter().filter(|k| **k == kind).count()
    }
}

impl Seat {
    pub fn send(&self, frame: Vec<u8>) {
        let mut i = self.relay.lock();
        if i.phone.as_ref().is_some_and(|(n, _)| *n == self.me) {
            i.deliver(To::Desk, frame);
        }
    }

    /// 자리를 잃었으면 `None`.
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        self.from.recv().await
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut i = self.relay.lock();
        if i.phone.as_ref().is_some_and(|(n, _)| *n == self.me) {
            i.phone_leaves();
        }
    }
}

impl Connector for Relay {
    fn connect<'a>(&'a self, _: &'a WsTarget) -> ConnectFuture<'a> {
        Box::pin(async move {
            let (near, far) = tokio::io::duplex(self.lock().narrow.unwrap_or(1 << 20));
            tokio::spawn(self.clone().serve(far));
            Ok::<_, io::Error>(Box::new(near) as BoxStream)
        })
    }
}
