//! 중계에 붙은 소켓 하나.
//!
//! 보내기는 기다리지 않는다. 넣은 차례대로 쌓고, 실제로 쓰는 것은 [`Relay::next`] 가 읽기와 함께 한다.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::pin::{Pin, pin};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use omk_bridge_conn::endpoints::is_plain_remote_bridge;
use omk_bridge_conn::transport::{BoxStream, ws_target, ws_url};
use omk_remote::{FRAME_MAX, relay_drop, relay_join, relay_peer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::{
    Instant, Interval, MissedTickBehavior, Sleep, interval, sleep_until, timeout_at,
};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{WebSocketStream, client_async_with_config};

use crate::net::{Ended, Net, RELAY_PATH, Times};

/// 중계는 방향마다 10초에 100개, 8MB 를 넘으면 끊는다. 길에서 밀렸다가 한꺼번에 닿아도 넘지 않게 절반만 쓴다.
const WINDOW_FRAMES: usize = 50;
const WINDOW_BYTES: usize = 4 * 1024 * 1024;
/// 아직 보내지 못한 것의 상한.
const WAITING_MAX: usize = 4 * 1024 * 1024;
/// 소켓이 받지 않는 동안 그 앞에 쌓이는 것의 상한. 중계의 Ping 에 하는 답도 여기 든다. 가장 큰 묶음 하나는 들어간다.
const WRITE_MAX: usize = FRAME_MAX + 256 * 1024;
/// 묶음의 둘째 바이트 — 상대가 붙거나 떠났다.
const PEER: u8 = 0x81;

/// 소켓의 의존성은 TRACE 로 머리말(키)과 보낸 묶음(방의 값)을, DEBUG 로 중계가 닫으며 준 글을 적는다. 두 단계는 빌드에서 빠져 있어야
/// 한다 — 실행할 때의 설정으로는 켤 수 없다. `Cargo.toml` 의 `log` 기능이 그렇게 한다.
const _: () = assert!((log::STATIC_MAX_LEVEL as usize) < (log::LevelFilter::Debug as usize));

/// 닫는 번호 가운데 다시 붙지 않는 것.
const REVOKED: u16 = 1008;
const ROOM_TAKEN: u16 = 4403;
const SEAT_LOST: u16 = 4409;

/// 붙지 못했거나 끊겼다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fall {
    /// 쉬었다가 다시 붙는다.
    Again,
    Stop(Ended),
}

impl Fall {
    fn of(code: u16) -> Fall {
        match code {
            SEAT_LOST => Fall::Stop(Ended::Replaced),
            REVOKED | ROOM_TAKEN => Fall::Stop(Ended::Refused),
            _ => Fall::Again,
        }
    }
}

pub(crate) enum Heard {
    /// 폰이 자리에 앉았거나(참) 떠났다.
    Peer(bool),
    /// 폰이 보낸 묶음. 무엇인지는 보지 않았다.
    Frame(Vec<u8>),
    /// [`Relay::hold`] 뒤의 첫 묶음이 나가기 전에 폰이 보냈다.
    Early,
    /// 밀린 것이 있는데 더 보내면 안 되는 때가 되었다([`Relay::guard`]).
    Due,
    Lost(Fall),
}

/// 더 보내면 안 되는 때가 되었으면 참.
pub(crate) type Guard = Box<dyn Fn() -> bool + Send + Sync>;

pub(crate) struct Relay {
    ws: WebSocketStream<BoxStream>,
    waiting: VecDeque<Message>,
    waiting_bytes: usize,
    /// 폰이 기다려야 하는 묶음까지 줄에 남은 수. 0 은 썼지만 소켓이 아직 다 내보내지 않은 것이다. 나갔으면 없다.
    first: Option<usize>,
    /// 소켓에 넣었지만 아직 다 내보내지 못한 묶음이 있다. 이것은 버릴 수 없다.
    stuck: bool,
    guard: Option<Guard>,
    /// 지난 `window` 동안 보낸 것.
    sent: VecDeque<(Instant, usize)>,
    window: Duration,
    /// 다음 것을 보내도 되는 때.
    pause: Pin<Box<Sleep>>,
    flush: bool,
    ping: Interval,
    pings: bool,
    silence: Duration,
    heard: Instant,
}

fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(FRAME_MAX))
        .max_frame_size(Some(FRAME_MAX))
        .max_write_buffer_size(WRITE_MAX)
}

impl Relay {
    /// 붙고 방에 앉는다. 방의 값은 주소가 아니라 첫 묶음에만 싣는다.
    pub(crate) async fn attach(net: &Net, room: &[u8; 16]) -> Result<Relay, Fall> {
        let stop = |e| Fall::Stop(e);
        // 헤더를 만들기 전에 본다 — 키가 실린다.
        if !net.allow_insecure && is_plain_remote_bridge(&net.server) {
            return Err(stop(Ended::Address));
        }
        let base = ws_url(net.server.trim_end_matches('/'));
        let target = ws_target(&format!("{base}{RELAY_PATH}")).ok_or(stop(Ended::Address))?;
        let mut req =
            (target.url.as_str().into_client_request()).map_err(|_| stop(Ended::Address))?;
        for (name, value) in (net.headers)().map_err(|_| stop(Ended::Refused))? {
            let name = HeaderName::from_bytes(name.as_bytes());
            let value = HeaderValue::from_str(&value);
            let (Ok(name), Ok(value)) = (name, value) else {
                return Err(stop(Ended::Refused));
            };
            req.headers_mut().append(name, value);
        }
        let open = async {
            let stream = net.connector.connect(&target).await;
            let stream = stream.map_err(|_| Fall::Again)?;
            let made = client_async_with_config(req, stream, Some(config())).await;
            let (ws, _) = made.map_err(|e| match e {
                Error::Http(r) if matches!(r.status().as_u16(), 401 | 403) => stop(Ended::Refused),
                _ => Fall::Again,
            })?;
            join(ws, room, net.times.join).await
        };
        let until = Instant::now() + net.times.connect;
        let ws = within(until, open).await.ok_or(Fall::Again)??;
        Ok(Relay::new(ws, &net.times))
    }

    fn new(ws: WebSocketStream<BoxStream>, times: &Times) -> Relay {
        let mut ping = interval(times.ping);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // 첫 것은 바로 온다.
        ping.reset();
        Relay {
            ws,
            waiting: VecDeque::new(),
            waiting_bytes: 0,
            first: None,
            stuck: false,
            guard: None,
            sent: VecDeque::new(),
            window: times.window,
            pause: Box::pin(sleep_until(Instant::now())),
            flush: false,
            ping,
            pings: false,
            silence: times.silence,
            heard: Instant::now(),
        }
    }

    fn push(&mut self, frame: Vec<u8>) {
        self.waiting_bytes += frame.len();
        self.waiting.push_back(Message::binary(frame));
    }

    /// 폰에 보낼 묶음을 쌓는다. 너무 밀렸으면 거짓이고, 그 연결은 끝내야 한다.
    #[must_use]
    pub(crate) fn send(&mut self, frame: Vec<u8>) -> bool {
        if self.waiting_bytes.saturating_add(frame.len()) > WAITING_MAX {
            self.forget();
            return false;
        }
        self.push(frame);
        true
    }

    /// 다음에 쌓는 묶음이 나가기 전에는 폰이 말하지 않아야 한다(규격 3.6절). 그 전에 온 것은 [`Heard::Early`] 다.
    pub(crate) fn hold(&mut self) {
        self.first = Some(self.waiting.len() + 1);
    }

    /// 떠난 폰에 보낼 것을 버린다. 남겨 두면 다음에 앉은 폰에 간다.
    pub(crate) fn forget(&mut self) {
        self.waiting.clear();
        self.waiting_bytes = 0;
        self.first = None;
        self.guard = None;
    }

    /// 밀린 것을 내보내기 바로 앞에서마다 묻는다. 쌓은 뒤에 때가 되었으면 내보내지 않고 [`Heard::Due`] 다.
    pub(crate) fn guard(&mut self, guard: Option<Guard>) {
        self.guard = guard;
    }

    /// 쌓은 것 가운데 아직 나가지 않은 것이 있다.
    pub(crate) fn is_behind(&self) -> bool {
        self.stuck || !self.waiting.is_empty()
    }

    /// 나가다 만 것이 있다. 그것까지 나가지 않게 하려면 소켓을 끊어야 한다.
    pub(crate) fn is_stuck(&self) -> bool {
        self.stuck
    }

    /// 폰의 자리를 비운다. 앞서 쌓은 것은 버린다 — 쓰지 못하는 동안 거듭 비워도 쌓이지 않는다.
    pub(crate) fn drop_phone(&mut self) {
        self.forget();
        if let Ok(frame) = relay_drop() {
            self.push(frame);
        }
    }

    /// 기다리다 그만두어도 잃는 것이 없다.
    pub(crate) async fn next(&mut self) -> Heard {
        poll_fn(|cx| {
            loop {
                // 소켓을 만지기 전에 늘 먼저 본다 — 의존성은 읽으면서도 걸린 것을 내보낸다.
                if self.is_due() {
                    return Poll::Ready(Heard::Due);
                }
                // 이미 와 있는 것은 첫 묶음보다 먼저 온 것이다. 다 읽고 나서 써야 안다.
                if self.first.is_some()
                    && let Poll::Ready(heard) = self.poll_read(cx)
                {
                    match heard {
                        Some(heard) => return Poll::Ready(heard),
                        None => continue,
                    }
                }
                if let Poll::Ready(stop) = self.poll_write(cx) {
                    return Poll::Ready(stop);
                }
                if self.is_due() {
                    return Poll::Ready(Heard::Due);
                }
                if let Some(heard) = ready!(self.poll_read(cx)) {
                    return Poll::Ready(heard);
                }
            }
        })
        .await
    }

    /// 하나를 읽는다. 들을 것이 아니면(Ping·Pong) `None` 이고, 그 답은 다음에 쓸 때 나간다.
    fn poll_read(&mut self, cx: &mut Context<'_>) -> Poll<Option<Heard>> {
        let got = ready!(self.ws.poll_next_unpin(cx));
        // Ping 은 이 PC 의 말이 중계에 닿는다는 뜻이 아니다. 쓰기가 막힌 채로 그것만 와도 살아 있다고 보지 않는다.
        if !matches!(got, Some(Ok(Message::Ping(_)))) {
            self.heard = Instant::now();
        }
        Poll::Ready(Some(match got {
            Some(Ok(Message::Binary(b))) if b.get(1) == Some(&PEER) => match relay_peer(&b) {
                Ok(here) => Heard::Peer(here),
                Err(_) => Heard::Lost(Fall::Again),
            },
            Some(Ok(Message::Binary(_))) if self.first.is_some() => Heard::Early,
            Some(Ok(Message::Binary(b))) => Heard::Frame(b.into()),
            Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {
                self.flush = true;
                return Poll::Ready(None);
            }
            Some(Ok(Message::Close(Some(f)))) => Heard::Lost(Fall::of(f.code.into())),
            Some(Ok(Message::Close(None) | Message::Text(_)) | Err(_)) | None => {
                Heard::Lost(Fall::Again)
            }
        }))
    }

    /// 밀린 것이 있는데 더 보내면 안 되는 때가 되었다.
    fn is_due(&self) -> bool {
        self.is_behind() && self.guard.as_ref().is_some_and(|due| due())
    }

    /// 쓸 수 있는 만큼 쓴다. 끊겼거나 더 보내면 안 될 때만 `Ready` 다. 하나를 쓰는 사이에도 때가 될 수 있어 소켓을 만지기 전마다 본다.
    fn poll_write(&mut self, cx: &mut Context<'_>) -> Poll<Heard> {
        if self.is_due() {
            return Poll::Ready(Heard::Due);
        }
        while self.ping.poll_tick(cx).is_ready() {
            if self.heard.elapsed() >= self.silence {
                return Poll::Ready(Heard::Lost(Fall::Again));
            }
            self.pings = true;
        }
        if self.pings {
            if ready!(self.ws.poll_ready_unpin(cx)).is_err()
                || (self.ws.start_send_unpin(Message::Ping(Vec::new().into()))).is_err()
            {
                return Poll::Ready(Heard::Lost(Fall::Again));
            }
            (self.pings, self.flush) = (false, true);
        }
        while let Some(len) = self.waiting.front().map(Message::len) {
            // 첫 묶음은 혼자 내보낸다. 뒤의 것과 함께 막히면, 폰이 첫 묶음을 받고 한 답을 이르다고 보게 된다.
            if self.first == Some(0)
                && let Some(fall) = ready!(self.poll_out(cx))
            {
                return Poll::Ready(Heard::Lost(fall));
            }
            if self.poll_pace(len, cx).is_pending() {
                // 쉬는 동안에도 앞서 넣은 것은 나가야 한다.
                break;
            }
            if self.is_due() {
                return Poll::Ready(Heard::Due);
            }
            if ready!(self.ws.poll_ready_unpin(cx)).is_err() {
                return Poll::Ready(Heard::Lost(Fall::Again));
            }
            // 자리를 내느라 앞의 것을 내보내는 사이에 때가 되었을 수 있다.
            if self.is_due() {
                return Poll::Ready(Heard::Due);
            }
            let Some(m) = self.waiting.pop_front() else {
                break;
            };
            self.waiting_bytes = self.waiting_bytes.saturating_sub(len);
            self.first = self.first.map(|n| n.saturating_sub(1));
            if self.ws.start_send_unpin(m).is_err() {
                return Poll::Ready(Heard::Lost(Fall::Again));
            }
            self.sent.push_back((Instant::now(), len));
            (self.flush, self.stuck) = (true, true);
        }
        if self.is_due() {
            return Poll::Ready(Heard::Due);
        }
        if self.flush
            && let Some(fall) = ready!(self.poll_out(cx))
        {
            return Poll::Ready(Heard::Lost(fall));
        }
        Poll::Pending
    }

    /// 넣은 것을 다 내보냈다. 끊겼으면 그 까닭.
    fn poll_out(&mut self, cx: &mut Context<'_>) -> Poll<Option<Fall>> {
        if ready!(self.ws.poll_flush_unpin(cx)).is_err() {
            return Poll::Ready(Some(Fall::Again));
        }
        (self.flush, self.stuck) = (false, false);
        if self.first == Some(0) {
            self.first = None;
        }
        Poll::Ready(None)
    }

    /// 중계의 상한 안에서 `len` 을 더 보낼 수 있을 때까지.
    fn poll_pace(&mut self, len: usize, cx: &mut Context<'_>) -> Poll<()> {
        loop {
            while self
                .sent
                .front()
                .is_some_and(|(at, _)| at.elapsed() >= self.window)
            {
                self.sent.pop_front();
            }
            let bytes: usize = self.sent.iter().map(|(_, n)| n).sum();
            if self.sent.len() < WINDOW_FRAMES && bytes + len <= WINDOW_BYTES {
                return Poll::Ready(());
            }
            let Some((oldest, _)) = self.sent.front() else {
                return Poll::Ready(());
            };
            self.pause.as_mut().reset(*oldest + self.window);
            ready!(self.pause.as_mut().poll(cx));
        }
    }
}

/// 방에 앉는다. 중계는 붙은 뒤 `limit` 까지만 기다린다.
async fn join<S: AsyncRead + AsyncWrite + Unpin>(
    mut ws: WebSocketStream<S>,
    room: &[u8; 16],
    limit: Duration,
) -> Result<WebSocketStream<S>, Fall> {
    let frame = relay_join(room).map_err(|_| Fall::Again)?;
    let until = Instant::now() + limit;
    match within(until, ws.send(Message::binary(frame))).await {
        Some(Ok(())) => Ok(ws),
        Some(Err(_)) | None => Err(Fall::Again),
    }
}

/// `until` 전에 끝난 것만 준다. 때가 되면 일을 더 잇지도 않는다 — `timeout_at` 만으로는 막혔던 것을 마저 보낸 뒤에야 때를 본다.
pub(crate) async fn within<T>(until: Instant, what: impl Future<Output = T>) -> Option<T> {
    let mut what = pin!(what);
    let on = poll_fn(|cx| match Instant::now() < until {
        true => what.as_mut().poll(cx).map(Some),
        false => Poll::Ready(None),
    });
    let done = timeout_at(until, on).await.ok()??;
    (Instant::now() < until).then_some(done)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::io;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, DuplexStream, ReadBuf};
    use tokio::time::timeout;
    use tokio_tungstenite::tungstenite::protocol::Role;

    use super::*;

    /// 쓰지 못하는 동안 자리를 거듭 비워도 쌓이는 것은 하나다.
    #[test]
    fn emptying_the_seat_again_and_again_does_not_pile_up() {
        on(async {
            let (mut relay, _far) = ends().await;
            for _ in 0..100 {
                assert!(relay.send(frame(1)));
                relay.drop_phone();
            }
            assert_eq!(relay.waiting.len(), 1);
            assert_eq!(relay.waiting_bytes, relay.waiting[0].len());
        });
    }

    /// 쌓은 뒤에 때가 되었으면 내보내지 않는다. 소켓과 시계가 함께 되어도 같다.
    #[test]
    fn nothing_goes_out_once_it_is_due() {
        on(async {
            let (mut relay, mut far) = ends().await;
            let end = Instant::now() + relay.window;
            relay.guard(Some(Box::new(move || Instant::now() >= end)));
            for _ in 0..=WINDOW_FRAMES {
                assert!(relay.send(frame(1)));
            }
            // 마지막 하나는 상한이 풀리는 바로 그때 나갈 차례가 된다.
            assert!(matches!(relay.next().await, Heard::Due));
            drop(relay);
            let mut got = 0;
            while let Some(Ok(Message::Binary(_))) = far.next().await {
                got += 1;
            }
            assert_eq!(got, WINDOW_FRAMES);
        });
    }

    /// 시계가 멈춘 곳에서 돈다 — 기다릴 일만 남으면 때가 건너뛴다.
    fn on(f: impl Future<Output = ()>) {
        let mut rt = tokio::runtime::Builder::new_current_thread();
        rt.enable_all()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(f);
    }

    async fn ends() -> (Relay, WebSocketStream<DuplexStream>) {
        // 소켓이 막히지 않아야 속도만 잰다.
        let (near, far) = tokio::io::duplex(64 * 1024 * 1024);
        let near: BoxStream = Box::new(near);
        let far = WebSocketStream::from_raw_socket(far, Role::Server, None).await;
        (client(near).await, far)
    }

    async fn client(near: BoxStream) -> Relay {
        let ws = WebSocketStream::from_raw_socket(near, Role::Client, Some(config())).await;
        Relay::new(ws, &Times::default())
    }

    fn ping() -> Message {
        Message::Ping(vec![7; 125].into())
    }

    /// 중계가 읽지 않으면서 Ping 만 보낸다. 그 답은 상한까지만 쌓인다.
    #[test]
    fn answers_to_pings_do_not_pile_up_without_end() {
        on(async {
            let (near, far) = tokio::io::duplex(64 * 1024);
            let mut relay = client(Box::new(near)).await;
            let mut far = WebSocketStream::from_raw_socket(far, Role::Server, None).await;
            let sent = 4 * WRITE_MAX / 125;
            let flood = async {
                for _ in 0..sent {
                    far.send(ping()).await.unwrap();
                }
            };
            tokio::select! {
                _ = relay.next() => panic!("끊겼다"),
                () = flood => {}
            }
            let mut got = 0;
            let drain = async {
                while timeout(Duration::from_secs(1), far.next()).await.is_ok() {
                    got += 125;
                }
            };
            tokio::select! {
                _ = relay.next() => panic!("끊겼다"),
                () = drain => {}
            }
            // 길에 있던 것까지 더해도 보낸 것의 절반이 안 된다.
            assert!(got > 0 && got < 2 * WRITE_MAX, "{got}");
        });
    }

    /// Ping 이 이어져도, 이 PC 의 Ping 에 답이 없으면 끊긴 것이다. 읽는 중계는 답하므로 끊기지 않는다.
    #[test]
    fn pings_alone_do_not_keep_a_socket_alive() {
        on(async {
            for reads in [false, true] {
                let (near, far) = tokio::io::duplex(1024);
                let mut relay = client(Box::new(near)).await;
                let far = WebSocketStream::from_raw_socket(far, Role::Server, None).await;
                let (mut out, mut back) = far.split();
                let pings = async {
                    loop {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        out.send(ping()).await.unwrap();
                    }
                };
                let read = async {
                    if !reads {
                        std::future::pending::<()>().await;
                    }
                    loop {
                        back.next().await.unwrap().unwrap();
                    }
                };
                let silence = relay.silence;
                let lost = tokio::select! {
                    got = timeout(4 * silence, relay.next()) => got,
                    () = pings => unreachable!(),
                    () = read => unreachable!(),
                };
                match lost {
                    Ok(heard) => assert!(!reads && matches!(heard, Heard::Lost(Fall::Again))),
                    Err(_) => assert!(reads, "끊지 않았다"),
                }
            }
        });
    }

    /// 읽을 것을 주고, 열려 있을 때만 쓰게 한다.
    #[derive(Default)]
    struct Gate {
        coming: Vec<u8>,
        /// 읽으면 열린다.
        opens: bool,
        open: bool,
        /// 막힌 채로 쓰려 했다.
        tried: bool,
        wrote: usize,
    }

    #[derive(Clone, Default)]
    struct Gated(Arc<Mutex<Gate>>);

    impl AsyncRead for Gated {
        fn poll_read(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let mut gate = self.0.lock().unwrap();
            if gate.coming.is_empty() {
                return Poll::Pending;
            }
            buf.put_slice(&std::mem::take(&mut gate.coming));
            gate.open |= gate.opens;
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncWrite for Gated {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            let mut gate = self.0.lock().unwrap();
            if !gate.open {
                gate.tried = true;
                return Poll::Pending;
            }
            gate.wrote += buf.len();
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// 걸린 묶음이 Ping 을 다루는 사이에 풀려도, 그사이 때가 되었으면 나가지 않는다.
    #[test]
    fn a_ping_does_not_let_a_stuck_frame_out_once_it_is_due() {
        on(async {
            let gate = Gated::default();
            let mut relay = client(Box::new(gate.clone())).await;
            (gate.0.lock().unwrap().coming, gate.0.lock().unwrap().opens) = (vec![0x89, 0], true);
            // Ping 을 읽는 사이에 때가 되었다.
            let seen = gate.clone();
            relay.guard(Some(Box::new(move || {
                seen.0.lock().unwrap().coming.is_empty()
            })));
            assert!(relay.send(frame(1)));
            assert!(matches!(relay.next().await, Heard::Due));
            assert!(relay.is_stuck());
            let gate = gate.0.lock().unwrap();
            assert_eq!((gate.open, gate.wrote), (true, 0));
        });
    }

    /// 쓰기가 막힌 사이에 때가 되었으면 읽지 않는다 — 읽으면 걸린 것이 나갈 수 있다.
    #[test]
    fn a_blocked_write_is_not_followed_by_a_read_once_it_is_due() {
        on(async {
            let gate = Gated::default();
            let mut relay = client(Box::new(gate.clone())).await;
            (gate.0.lock().unwrap().coming, gate.0.lock().unwrap().opens) = (vec![0x89, 0], true);
            let seen = gate.clone();
            relay.guard(Some(Box::new(move || seen.0.lock().unwrap().tried)));
            assert!(relay.send(frame(1)));
            assert!(matches!(relay.next().await, Heard::Due));
            let gate = gate.0.lock().unwrap();
            assert_eq!((gate.coming.len(), gate.wrote), (2, 0));
        });
    }

    /// 묶음 하나를 쓰는 사이에 때가 되었으면 이어 쓰지 않는다. 바로 나갔든, 막혔다가 다음 것의 자리를 내며 나갔든 같다.
    #[test]
    fn a_frame_written_past_the_end_is_the_last() {
        on(async {
            // 의존성이 모아 두지 않고 바로 쓰는 크기.
            const LEN: usize = 200 * 1024;
            for open in [true, false] {
                let gate = Gated::default();
                gate.0.lock().unwrap().open = open;
                let mut relay = client(Box::new(gate.clone())).await;
                let seen = gate.clone();
                relay.guard(Some(Box::new(move || seen.0.lock().unwrap().wrote > 0)));
                assert!(relay.send(vec![1; LEN]));
                if !open {
                    let nap = Duration::from_millis(1);
                    assert!(timeout(nap, relay.next()).await.is_err());
                    assert!(relay.is_stuck());
                    gate.0.lock().unwrap().open = true;
                }
                assert!(relay.send(vec![2; LEN]));
                assert!(matches!(relay.next().await, Heard::Due));
                let wrote = gate.0.lock().unwrap().wrote;
                assert!((LEN..2 * LEN).contains(&wrote), "{open}: {wrote}");
            }
        });
    }

    /// 때와 일이 함께 끝났으면 늦은 것이다.
    #[test]
    fn what_ends_with_the_limit_is_late() {
        on(async {
            let until = Instant::now() + Duration::from_secs(1);
            let just = Duration::from_millis(1);
            assert!(within(until, sleep_until(until - just)).await.is_some());
            assert!(within(until, sleep_until(until)).await.is_none());

            // 방에 앉는 묶음의 끝이 그때에야 나갈 수 있게 된다. 늦었으면 그 끝은 나가지 않는다.
            for (late, seated) in [(false, true), (true, false)] {
                let limit = Duration::from_secs(5);
                let end = Instant::now() + limit;
                // 머리(6바이트)까지 쓰면 한 바이트가 남는다 — 저쪽이 한 번 읽으면 나간다.
                let whole = relay_join(&[7; 16]).unwrap().len() + 6;
                let room = whole - 1;
                let (near, mut far) = tokio::io::duplex(room);
                let ws = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
                let read = async {
                    sleep_until(if late { end } else { end - just }).await;
                    let mut all = Vec::new();
                    let _ = far.read_to_end(&mut all).await;
                    all.len()
                };
                let sit = async { join(ws, &[7; 16], limit).await.is_ok() };
                let (sent, got) = tokio::join!(biased; read, sit);
                assert_eq!((sent, got), (if late { room } else { whole }, seated));
            }
        });
    }

    /// 쉬지 않고 한 일이 도는 사이에 때를 넘겼다.
    #[test]
    fn what_runs_past_the_limit_is_late() {
        let mut rt = tokio::runtime::Builder::new_current_thread();
        rt.enable_all().build().unwrap().block_on(async {
            let until = Instant::now() + Duration::from_millis(20);
            let long = async { std::thread::sleep(Duration::from_millis(30)) };
            assert!(within(until, long).await.is_none());
        });
    }

    /// 의존성은 읽으면서 앞의 Ping 에 답하고, 걸린 것도 함께 내보낸다. 때가 되었으면 읽지도 않는다.
    #[test]
    fn reading_does_not_let_a_stuck_frame_out_once_it_is_due() {
        on(async {
            let gate = Gated::default();
            let mut relay = client(Box::new(gate.clone())).await;
            let due = Arc::new(AtomicBool::new(false));
            let seen = Arc::clone(&due);
            relay.guard(Some(Box::new(move || seen.load(Ordering::Relaxed))));
            relay.hold();
            assert!(relay.send(frame(1)));
            let nap = Duration::from_millis(1);
            assert!(timeout(nap, relay.next()).await.is_err());
            gate.0.lock().unwrap().coming = vec![0x89, 0];
            assert!(timeout(nap, relay.next()).await.is_err());
            assert!(relay.is_stuck() && relay.first.is_some());
            gate.0.lock().unwrap().open = true;
            due.store(true, Ordering::Relaxed);
            assert!(matches!(relay.next().await, Heard::Due));
            assert_eq!(gate.0.lock().unwrap().wrote, 0);
        });
    }

    /// 10초마다 온 것의 수와 바이트.
    async fn flow(frames: usize, len: usize) -> Vec<(usize, usize)> {
        let (mut relay, mut far) = ends().await;
        for _ in 0..frames {
            assert!(relay.send(vec![0; len]));
        }
        let (start, mut got, mut all) = (Instant::now(), vec![], 0);
        while all < frames {
            tokio::select! {
                _ = relay.next() => panic!("끊겼다"),
                m = far.next() => {
                    let Message::Binary(b) = m.unwrap().unwrap() else { continue };
                    let at = (start.elapsed().as_secs() / 10) as usize;
                    got.resize(got.len().max(at + 1), (0, 0));
                    got[at].0 += 1;
                    got[at].1 += b.len();
                    all += 1;
                }
            }
        }
        got
    }

    #[test]
    fn it_never_sends_faster_than_the_relay_allows() {
        on(async {
            let got = flow(120, 10).await;
            assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), [50, 50, 20]);
        });
    }

    #[test]
    fn large_frames_are_paced_by_their_size() {
        on(async {
            // 한 번에 쌓는 것은 4MB 를 넘지 못하니, 앞의 것이 나간 뒤에 더 쌓는다.
            let (mut relay, mut far) = ends().await;
            let (start, len) = (Instant::now(), 250_000);
            let mut at = vec![];
            for _ in 0..20 {
                assert!(relay.send(vec![0; len]));
                loop {
                    tokio::select! {
                        _ = relay.next() => panic!("끊겼다"),
                        m = far.next() => if m.unwrap().unwrap().is_binary() { break },
                    }
                }
                at.push(start.elapsed().as_secs() / 10);
            }
            assert_eq!(at.iter().filter(|t| **t == 0).count(), 16);
            assert_eq!(at.iter().filter(|t| **t == 1).count(), 4);
        });
    }

    #[test]
    fn a_phone_that_falls_far_behind_is_let_go() {
        on(async {
            let (mut relay, _far) = ends().await;
            let half = vec![0; WAITING_MAX / 2];
            assert!(relay.send(half.clone()) && relay.send(half));
            assert!(!relay.send(vec![0]));
            // 밀린 것은 버렸다. 자리를 비우라는 말은 간다.
            assert_eq!((relay.waiting.len(), relay.waiting_bytes), (0, 0));
            relay.drop_phone();
            assert_eq!(relay.waiting.len(), 1);
        });
    }

    fn frame(n: u8) -> Vec<u8> {
        vec![1, 0x10, 0, 0, 0, 1, n]
    }

    /// 이미 와 있던 것은 첫 묶음보다 먼저 온 것이다. 그 앞에 다른 것이 끼어 있어도 그렇다.
    #[test]
    fn what_is_there_before_the_first_frame_goes_is_early() {
        on(async {
            for ping in [false, true] {
                let (mut relay, mut far) = ends().await;
                if ping {
                    far.send(Message::Ping(vec![7].into())).await.unwrap();
                }
                far.send(Message::binary(frame(1))).await.unwrap();
                relay.hold();
                assert!(relay.send(frame(0)));
                assert!(matches!(relay.next().await, Heard::Early), "{ping}");
                assert_eq!(relay.waiting.len(), 1, "첫 묶음이 나갔다");
                relay.forget();
                assert_eq!((relay.waiting.len(), relay.first), (0, None));
            }
        });
    }

    /// 상한에 밀려 첫 묶음이 줄에 있는 동안 온 것. 나간 뒤에는 뒤의 것이 밀려 있어도 듣는다.
    #[test]
    fn only_the_first_frame_has_to_be_out() {
        on(async {
            for (before, early) in [(WINDOW_FRAMES, true), (WINDOW_FRAMES - 1, false)] {
                let (mut relay, mut far) = ends().await;
                for _ in 0..before {
                    assert!(relay.send(frame(0)));
                }
                relay.hold();
                assert!(relay.send(frame(1)) && relay.send(frame(2)));
                let phone = async {
                    for _ in 0..WINDOW_FRAMES {
                        assert!(far.next().await.unwrap().unwrap().is_binary());
                    }
                    far.send(Message::binary(frame(3))).await.unwrap();
                    std::future::pending().await
                };
                let heard = tokio::select! {
                    h = relay.next() => h,
                    () = phone => return,
                };
                assert_eq!(matches!(heard, Heard::Early), early, "{before}");
                assert_eq!(matches!(heard, Heard::Frame(_)), !early, "{before}");
                assert_eq!(relay.waiting.len(), if early { 2 } else { 1 });
            }
        });
    }

    /// 소켓에 넣었어도 다 나가지 않았으면 나간 것이 아니다.
    #[test]
    fn a_first_frame_stuck_in_the_socket_is_not_out() {
        on(async {
            let (near, far) = tokio::io::duplex(64);
            let near: BoxStream = Box::new(near);
            let ws = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
            let mut far = WebSocketStream::from_raw_socket(far, Role::Server, None).await;
            let mut relay = Relay::new(ws, &Times::default());
            relay.hold();
            assert!(relay.send(vec![0; 1000]));
            let stuck = timeout(Duration::from_millis(1), relay.next()).await;
            assert!(stuck.is_err());
            assert_eq!((relay.waiting.len(), relay.first), (0, Some(0)));
            far.send(Message::binary(frame(1))).await.unwrap();
            assert!(matches!(relay.next().await, Heard::Early));
        });
    }

    /// 첫 묶음은 나갔고 뒤의 큰 것이 소켓에 걸렸다. 그때 온 것은 첫 묶음을 받고 한 말이다.
    #[test]
    fn a_large_frame_after_the_first_does_not_make_the_answer_early() {
        on(async {
            let (near, far) = tokio::io::duplex(64);
            let near: BoxStream = Box::new(near);
            let ws = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
            let mut far = WebSocketStream::from_raw_socket(far, Role::Server, None).await;
            let mut relay = Relay::new(ws, &Times::default());
            relay.hold();
            assert!(relay.send(frame(0)) && relay.send(vec![0; 1000]));
            assert!(!relay.is_stuck() && relay.is_behind());
            let sent = timeout(Duration::from_millis(1), relay.next()).await;
            assert!(sent.is_err());
            assert!(relay.is_stuck(), "큰 것이 걸리지 않았다");
            assert_eq!(far.next().await.unwrap().unwrap().into_data(), frame(0));
            far.send(Message::binary(frame(1))).await.unwrap();
            assert!(matches!(relay.next().await, Heard::Frame(_)));
            // 저쪽이 읽으면 걸린 것도 나간다.
            let read = async { while far.next().await.unwrap().unwrap().len() != 1000 {} };
            tokio::select! {
                _ = relay.next() => panic!("끊겼다"),
                () = read => {}
            }
            let _ = timeout(Duration::from_millis(1), relay.next()).await;
            assert!(!relay.is_stuck() && !relay.is_behind());
        });
    }

    /// 붙은 뒤 앉기까지는 따로 잰다(규격 11.3절).
    #[test]
    fn a_seat_not_taken_in_time_is_given_up() {
        on(async {
            let limit = Times::default().join;
            assert_eq!(limit, Duration::from_secs(5));
            for (room_for, sat) in [(8, false), (64, true)] {
                let (near, _far) = tokio::io::duplex(room_for);
                let ws = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
                let start = Instant::now();
                let got = join(ws, &[7; 16], limit).await;
                assert_eq!(got.is_ok(), sat, "{room_for}");
                let took = if sat { Duration::ZERO } else { limit };
                assert_eq!(start.elapsed().as_secs(), took.as_secs());
            }
        });
    }

    /// 자리를 비우면 다음 폰은 처음부터다.
    #[test]
    fn an_emptied_seat_waits_for_nothing() {
        on(async {
            let (mut relay, mut far) = ends().await;
            relay.hold();
            assert!(relay.send(frame(0)));
            relay.drop_phone();
            far.send(Message::binary(frame(1))).await.unwrap();
            assert!(matches!(relay.next().await, Heard::Frame(_)));
        });
    }

    /// 서버가 말없이 사라지면 알아챈다. 답하는 서버는 끊지 않는다.
    #[test]
    fn a_silent_server_is_noticed() {
        on(async {
            let times = Times::default();
            let (mut relay, far) = ends().await;
            let start = Instant::now();
            let lost = timeout(times.silence * 9, relay.next()).await;
            assert!(matches!(lost, Ok(Heard::Lost(Fall::Again))));
            assert!(start.elapsed() >= times.silence);
            assert!(start.elapsed() <= times.silence + times.ping);
            drop(far);

            let (mut relay, mut far) = ends().await;
            let answers = async {
                // 읽으면 답이 쌓이고, 다음에 읽을 때 나간다.
                while let Some(Ok(_)) = far.next().await {}
            };
            tokio::select! {
                _ = relay.next() => panic!("끊겼다"),
                () = answers => panic!("끊겼다"),
                () = tokio::time::sleep(times.silence * 5) => {}
            }
        });
    }
}
