//! 맺은 뒤의 묶음 — 방향마다 열쇠 하나, 번호 하나.

use std::fmt;

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};

use crate::keys::{POINT, Secret, label, prk};
use crate::message::{ToDesk, ToPhone};
use crate::wire::{HEAD, Kind, TAG, head, parts};
use crate::{Error, Result};

/// 연결마다, 방향마다 나르는 묶음의 수. 번호는 0 부터 이것에서 하나 뺀 것까지다.
pub const COUNT_MAX: u64 = 1 << 20;

/// 한 방향의 열쇠와 다음 번호. 어긋난 뒤에 이어 쓰지 않게 하는 것은 쥔 쪽의 일이다.
pub(crate) struct Lane {
    key: LessSafeKey,
    iv: Secret<12>,
    next: u64,
}

impl Lane {
    pub(crate) fn new(traffic: &Secret<32>) -> Result<Lane> {
        let prk = prk(traffic);
        let key: Secret<32> = label(&prk, "key", &[])?;
        let key = UnboundKey::new(&AES_256_GCM, &key.0).map_err(|_| Error::Crypto)?;
        Ok(Lane {
            key: LessSafeKey::new(key),
            iv: label(&prk, "iv", &[])?,
            next: 0,
        })
    }

    /// 지금 번호의 nonce. 번호가 상한에 닿았으면 없다. 번호를 올리는 것은 부른 쪽이다.
    fn now(&self) -> Result<Nonce> {
        if self.next >= COUNT_MAX {
            return Err(Error::Count);
        }
        Ok(Nonce::assume_unique_for_key(self.nonce(self.next)))
    }

    fn nonce(&self, n: u64) -> [u8; 12] {
        let mut out = self.iv.0;
        for (a, b) in out.iter_mut().skip(4).zip(n.to_be_bytes()) {
            *a ^= b;
        }
        out
    }

    /// 번호를 잡고, 하나 올리고, 잡은 번호로 잠근다. 잠그지 못해도 번호를 되돌리지 않는다.
    pub(crate) fn seal(&mut self, kind: Kind, plain: &[u8]) -> Result<Vec<u8>> {
        let head = head(kind, plain.len().checked_add(TAG).ok_or(Error::Size)?)?;
        let nonce = self.now()?;
        self.next += 1;
        let mut out = Vec::with_capacity(HEAD + plain.len() + TAG);
        out.extend(head);
        out.extend(plain);
        let body = out.get_mut(HEAD..).ok_or(Error::Crypto)?;
        let tag = self
            .key
            .seal_in_place_separate_tag(nonce, Aad::from(head), body);
        out.extend(tag.map_err(|_| Error::Crypto)?.as_ref());
        Ok(out)
    }

    /// 지금 번호로 푼다. 풀린 뒤에만 번호를 하나 올린다.
    pub(crate) fn open(&mut self, kind: Kind, frame: &[u8]) -> Result<Vec<u8>> {
        let (head, body) = parts(frame, kind)?;
        // 번호가 상한에 닿았으면 풀어 보지 않는다.
        let nonce = self.now()?;
        let mut body = body.to_vec();
        let plain = self.key.open_in_place(nonce, Aad::from(head), &mut body);
        let len = plain.map_err(|_| Error::Open)?.len();
        self.next += 1;
        body.truncate(len);
        Ok(body)
    }
}

/// 두 방향. 언제나 함께 있거나 함께 없다 — 하나라도 어긋나면 둘 다 버리고, 그 뒤로는 언제나 [`Error::Spent`] 다.
pub(crate) struct Lanes(Option<Both>);

struct Both {
    sends: Lane,
    opens: Lane,
}

impl Lanes {
    /// 방향마다의 `key`·`iv` 를 만들고, 넘겨받은 둘은 버린다.
    pub(crate) fn new(sends: Secret<32>, opens: Secret<32>) -> Result<Lanes> {
        Ok(Lanes(Some(Both {
            sends: Lane::new(&sends)?,
            opens: Lane::new(&opens)?,
        })))
    }

    /// `f` 를 끝까지 마쳐야 되돌려 놓는다.
    fn with<T>(&mut self, f: impl FnOnce(&mut Both) -> Result<T>) -> Result<T> {
        let mut both = self.0.take().ok_or(Error::Spent)?;
        let got = f(&mut both)?;
        self.0 = Some(both);
        Ok(got)
    }

    fn seal(&mut self, plain: &[u8]) -> Result<Vec<u8>> {
        self.with(|b| b.sends.seal(Kind::Sealed, plain))
    }

    fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>> {
        self.with(|b| b.opens.open(Kind::Sealed, frame))
    }
}

/// PC 가 쥔, 맺은 연결. 보내기와 받기가 한 몸이고 `&mut` 라, 한 번에 한 곳에서만 잠근다. 잠근 차례대로 소켓에 넣는 것은 부르는 쪽의 일이다.
///
/// **어느 함수든 [`Error`] 를 돌려주면 이 연결은 끝이다.** 두 방향의 열쇠를 모두 버렸다. 부르는 쪽은 소켓을 닫는다.
pub struct Session {
    pub(crate) lanes: Lanes,
    /// 이 연결의 이름표 — 주고받은 것 전체의 해시. 비밀이 아니고, 열쇠로 쓰지 않는다.
    pub conn: [u8; 32],
    /// 폰의 신원 공개 키.
    pub peer: [u8; POINT],
    /// 짝짓기에서 견줄 여섯 자리.
    pub(crate) digits: Option<String>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Session(..)")
    }
}

impl Session {
    /// 폰에 보낼 묶음.
    pub fn tell(&mut self, message: &ToPhone<'_>) -> Result<Vec<u8>> {
        self.lanes
            .with(|b| b.sends.seal(Kind::Sealed, &message.write()?))
    }

    /// 폰의 묶음을 풀어 읽는다. 풀렸어도 읽을 수 없는 글이면 끝이다.
    pub fn hear(&mut self, frame: &[u8]) -> Result<ToDesk> {
        self.lanes
            .with(|b| ToDesk::read(&b.opens.open(Kind::Sealed, frame)?))
    }

    /// 부르는 쪽이 끊기로 했다 — 지금 올 것이 아닌 메시지, 틀린 답 다섯 번, 떠난 폰.
    pub fn close(&mut self) {
        self.lanes.0 = None;
    }

    pub fn is_closed(&self) -> bool {
        self.lanes.0.is_none()
    }

    /// PC 에 옮겨 친 숫자가 이 연결의 것인가. 다시 이은 연결이거나 끝난 연결이면 거짓이다. 세 번 틀리면 버리는 것은 부르는 쪽이 한다.
    /// 여섯 자리를 돌려주는 길은 없다 — PC 에 보이면 폰을 보지 않고 베낄 수 있다.
    pub fn is_digits(&self, typed: &str) -> bool {
        !self.is_closed() && self.digits.as_deref() == Some(typed)
    }
}

/// 폰이 쥔, 맺은 연결. 제품의 폰은 브라우저가 하고, 이것은 두 쪽을 맞붙여 보는 데 쓴다. 속글을 만들고 읽는 것은 부르는 쪽의 일이다.
/// 끝나는 규칙은 [`Session`] 과 같다.
pub struct PhoneSession {
    pub(crate) lanes: Lanes,
    pub conn: [u8; 32],
    /// PC 의 신원 공개 키.
    pub peer: [u8; POINT],
    pub(crate) digits: Option<String>,
}

impl fmt::Debug for PhoneSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PhoneSession(..)")
    }
}

impl PhoneSession {
    pub fn seal(&mut self, plain: &[u8]) -> Result<Vec<u8>> {
        self.lanes.seal(plain)
    }

    pub fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>> {
        self.lanes.open(frame)
    }

    /// 보일 여섯 자리. 다시 이은 연결에는 없다.
    pub fn digits(&self) -> Option<&str> {
        self.digits.as_deref()
    }
}

/// 상한의 벡터는 100만 번째 묶음이라, 번호를 거기로 옮겨 본다.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod at {
    use super::*;

    pub(crate) fn nonce(traffic: &Secret<32>, n: u64) -> [u8; 12] {
        Lane::new(traffic).unwrap().nonce(n)
    }

    /// 두 방향이 같은 열쇠와 같은 번호를 쓴다 — 스스로 잠근 것을 푼다.
    pub(crate) fn lanes(traffic: &Secret<32>, n: u64) -> Lanes {
        let mut lanes = Lanes::new(Secret(traffic.0), Secret(traffic.0)).unwrap();
        let both = lanes.0.as_mut().unwrap();
        (both.sends.next, both.opens.next) = (n, n);
        lanes
    }

    pub(crate) fn seal(lanes: &mut Lanes, plain: &[u8]) -> Result<Vec<u8>> {
        lanes.seal(plain)
    }

    pub(crate) fn open(lanes: &mut Lanes, frame: &[u8]) -> Result<Vec<u8>> {
        lanes.open(frame)
    }
}
