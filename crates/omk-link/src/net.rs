//! 밖에서 넣는 것 — 서버, 소켓, 시계, 난수, 때.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use omk_bridge_conn::connection::HeadersFn;
use omk_bridge_conn::constants::{
    HANDSHAKE_TIMEOUT_MS, LIVENESS_PING_MS, LIVENESS_TIMEOUT_MS, RECONNECT_MAX_MS, RECONNECT_MS,
};
use omk_bridge_conn::reconnect::reconnect_delay_ms;
use omk_bridge_conn::transport::Connector;
use omk_remote::Now;
use ring::rand::{SecureRandom, SystemRandom};

/// 중계만 쓰는 웹소켓의 경로.
pub const RELAY_PATH: &str = "/api/remote/ws";

/// 더는 스스로 붙지 않는다.
#[must_use = "까닭에 따라 짝을 지우거나 사용자에게 알려야 한다"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// 서버 주소가 올바르지 않거나, 암호화 없이 이 PC 밖으로 간다.
    Address,
    /// 서버가 이 PC 를 받지 않는다 — 키가 없거나 끝났다.
    Refused,
    /// 같은 계정의 다른 PC 가 자리를 가져갔다. 저절로 다시 붙으면 둘이 서로 밀어낸다.
    Replaced,
    /// 짝지은 지 30일이 지났다.
    Expired,
}

/// 기다리는 때. 규격이 정한 것과, 브리지와 같은 것이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    /// 서버에 붙을 때까지.
    pub connect: Duration,
    /// 붙은 뒤 방에 앉을 때까지.
    pub join: Duration,
    /// 폰이 자리에 앉은 때부터 맺기가 끝날 때까지.
    pub handshake: Duration,
    /// QR 을 띄운 때부터 폰과 맺기 시작할 때까지.
    pub qr: Duration,
    /// 맺은 때부터 패스키를 등록할 때까지.
    pub enroll: Duration,
    /// 이어 쓸 방을 준 때부터 폰의 확인까지.
    pub paired: Duration,
    /// 맺지 못한 것을 이 동안만큼 센다.
    pub wrong: Duration,
    /// 맺지 못한 것이 너무 많을 때 방에서 나와 쉬는 때.
    pub rest: Duration,
    /// 잠글 때인지 보는 간격.
    pub tick: Duration,
    /// 대화의 신호를 폰에 보내는 가장 짧은 간격.
    pub signal: Duration,
    pub ping: Duration,
    /// 서버에서 아무것도 오지 않으면 끊긴 것으로 본다.
    pub silence: Duration,
    /// 중계가 보낸 양을 세는 동안.
    pub window: Duration,
    pub retry: Duration,
    pub retry_max: Duration,
}

impl Default for Times {
    fn default() -> Times {
        let secs = Duration::from_secs;
        Times {
            connect: Duration::from_millis(HANDSHAKE_TIMEOUT_MS),
            join: secs(5),
            handshake: secs(10),
            qr: secs(120),
            enroll: secs(120),
            paired: secs(30),
            wrong: secs(60),
            rest: secs(60),
            tick: secs(30),
            signal: Duration::from_millis(500),
            ping: Duration::from_millis(LIVENESS_PING_MS),
            silence: Duration::from_millis(LIVENESS_TIMEOUT_MS),
            window: secs(10),
            retry: Duration::from_millis(RECONNECT_MS),
            retry_max: Duration::from_millis(RECONNECT_MAX_MS),
        }
    }
}

/// 조율 스레드에서도 읽는다 — 실행을 정하는 때는 그 자리에서 본다.
pub type Clock = Arc<dyn Fn() -> Now + Send + Sync>;
/// 채웠으면 참.
pub type Random = Box<dyn Fn(&mut [u8]) -> bool + Send + Sync>;

/// 서버에 붙는 길.
pub struct Net {
    /// 서버의 http(s) 주소. 브리지가 붙는 것과 같다.
    pub server: String,
    /// 붙을 때마다 부른다. 앱의 API 키가 실린다.
    pub headers: HeadersFn,
    /// 이 PC 밖의 서버에 암호화 없이 붙는 것을 사용자가 허용했다.
    pub allow_insecure: bool,
    pub connector: Arc<dyn Connector>,
    pub clock: Clock,
    pub random: Random,
    pub times: Times,
}

impl fmt::Debug for Net {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Net(..)")
    }
}

impl Net {
    /// 시계와 난수는 이 PC 의 것이다.
    pub fn new(server: String, headers: HeadersFn, connector: Arc<dyn Connector>) -> Net {
        Net {
            server,
            headers,
            allow_insecure: false,
            connector,
            clock: Arc::new(|| Now {
                steady: Instant::now(),
                wall: SystemTime::now(),
            }),
            random: Box::new(|to| SystemRandom::new().fill(to).is_ok()),
            times: Times::default(),
        }
    }

    pub(crate) fn now(&self) -> Now {
        (self.clock)()
    }

    pub(crate) fn random<const N: usize>(&self) -> Option<[u8; N]> {
        let mut out = [0; N];
        (self.random)(&mut out).then_some(out)
    }

    /// 이어서 `tries` 번 실패한 뒤에 쉴 때. 흩고 늘린다.
    pub(crate) fn delay(&self, tries: u32) -> Duration {
        let ms = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        let scatter = self
            .random()
            .map_or(1.0, |b| f64::from(u32::from_le_bytes(b)) / 4_294_967_296.0);
        let (base, max) = (ms(self.times.retry), ms(self.times.retry_max));
        Duration::from_millis(reconnect_delay_ms(tries, base, max, scatter))
    }
}
