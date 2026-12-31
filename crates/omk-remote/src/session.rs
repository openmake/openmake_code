//! 맺은 뒤의 묶음 — 방향마다 열쇠 하나, 번호 하나.

use std::fmt;

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};

use crate::keys::{POINT, Secret, label, prk};
use crate::wire::{HEAD, Kind, TAG, head, parts};
use crate::{Error, Result};

/// 연결마다, 방향마다 나르는 묶음의 수. 번호는 0 부터 이것에서 하나 뺀 것까지다.
pub const COUNT_MAX: u64 = 1 << 20;

/// 한 방향의 열쇠와 다음 번호. 번호를 잡는 길은 [`Lane::take`] 하나다.
struct Lane {
    key: LessSafeKey,
    iv: Secret<12>,
    next: u64,
}

impl Lane {
    fn new(traffic: &Secret<32>) -> Result<Lane> {
        let prk = prk(traffic);
        let key: Secret<32> = label(&prk, "key", &[])?;
        let key = UnboundKey::new(&AES_256_GCM, &key.0).map_err(|_| Error::Crypto)?;
        Ok(Lane {
            key: LessSafeKey::new(key),
            iv: label(&prk, "iv", &[])?,
            next: 0,
        })
    }

    /// 다음 번호를 잡고 하나 올린다. 잡은 것은 되돌리지 않는다.
    fn take(&mut self) -> Result<Nonce> {
        let n = self.next;
        if n >= COUNT_MAX {
            return Err(Error::Count);
        }
        self.next = n + 1;
        Ok(Nonce::assume_unique_for_key(self.nonce(n)))
    }

    fn nonce(&self, n: u64) -> [u8; 12] {
        let mut out = self.iv.0;
        for (a, b) in out.iter_mut().skip(4).zip(n.to_be_bytes()) {
            *a ^= b;
        }
        out
    }
}

/// 보내는 쪽. `&mut` 라 한 번에 한 곳에서만 잠근다 — 같은 번호가 두 번 나가지 않는다. 잠근 차례대로 소켓에 넣는 것은 부르는 쪽의 일이다.
/// 한 번이라도 어긋나면 열쇠를 버린다. 그 뒤로는 언제나 [`Error::Spent`] 다.
pub struct Sealer(Option<Lane>);

/// 받는 쪽. 받은 차례대로 푼다. 되풀이되거나 빠지거나 순서가 바뀌면 풀리지 않고, 그러면 열쇠를 버린다.
pub struct Opener(Option<Lane>);

impl fmt::Debug for Sealer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sealer(..)")
    }
}

impl fmt::Debug for Opener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Opener(..)")
    }
}

impl Sealer {
    pub(crate) fn new(traffic: &Secret<32>) -> Result<Sealer> {
        Ok(Sealer(Some(Lane::new(traffic)?)))
    }

    pub fn seal(&mut self, plain: &[u8]) -> Result<Vec<u8>> {
        self.seal_as(Kind::Sealed, plain)
    }

    pub(crate) fn seal_as(&mut self, kind: Kind, plain: &[u8]) -> Result<Vec<u8>> {
        // 끝까지 가야 되돌려 놓는다.
        let mut lane = self.0.take().ok_or(Error::Spent)?;
        let head = head(kind, plain.len().checked_add(TAG).ok_or(Error::Size)?)?;
        let nonce = lane.take()?;
        let mut out = Vec::with_capacity(HEAD + plain.len() + TAG);
        out.extend(head);
        out.extend(plain);
        let body = out.get_mut(HEAD..).ok_or(Error::Crypto)?;
        let tag = lane
            .key
            .seal_in_place_separate_tag(nonce, Aad::from(head), body);
        out.extend(tag.map_err(|_| Error::Crypto)?.as_ref());
        self.0 = Some(lane);
        Ok(out)
    }
}

impl Opener {
    pub(crate) fn new(traffic: &Secret<32>) -> Result<Opener> {
        Ok(Opener(Some(Lane::new(traffic)?)))
    }

    pub fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>> {
        self.open_as(Kind::Sealed, frame)
    }

    pub(crate) fn open_as(&mut self, kind: Kind, frame: &[u8]) -> Result<Vec<u8>> {
        let mut lane = self.0.take().ok_or(Error::Spent)?;
        let (head, body) = parts(frame, kind)?;
        // 번호가 상한에 닿았으면 풀어 보지 않는다.
        let nonce = lane.take()?;
        let mut body = body.to_vec();
        let plain = lane.key.open_in_place(nonce, Aad::from(head), &mut body);
        let len = plain.map_err(|_| Error::Open)?.len();
        body.truncate(len);
        self.0 = Some(lane);
        Ok(body)
    }
}

/// 맺은 연결. 보내는 쪽과 받는 쪽을 떼어 다른 곳에서 쓸 수 있다.
pub struct Session {
    pub sealer: Sealer,
    pub opener: Opener,
    /// 이 연결의 이름표 — 주고받은 것 전체의 해시. 비밀이 아니고, 열쇠로 쓰지 않는다.
    pub conn: [u8; 32],
    /// 상대의 신원 공개 키.
    pub peer: [u8; POINT],
    /// 짝짓기에서 폰이 보이고 PC 가 견줄 여섯 자리.
    pub(crate) digits: Option<String>,
    /// 폰의 쪽이다.
    pub(crate) shows: bool,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Session(..)")
    }
}

impl Session {
    /// 폰이 보일 여섯 자리. PC 의 쪽에서는 언제나 없다 — PC 에 보이면 폰을 보지 않고 베낄 수 있다. 다시 이은 연결에도 없다.
    pub fn digits(&self) -> Option<&str> {
        self.digits.as_deref().filter(|_| self.shows)
    }

    /// PC 에 옮겨 친 숫자가 이 연결의 것인가. 다시 이은 연결이면 거짓이다. 세 번 틀리면 버리는 것은 부르는 쪽이 한다.
    pub fn is_digits(&self, typed: &str) -> bool {
        self.digits.as_deref() == Some(typed)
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

    pub(crate) fn both(traffic: &Secret<32>, n: u64) -> (Sealer, Opener) {
        let lane = || {
            let mut lane = Lane::new(traffic).unwrap();
            lane.next = n;
            Some(lane)
        };
        (Sealer(lane()), Opener(lane()))
    }
}
