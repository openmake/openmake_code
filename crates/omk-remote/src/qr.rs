//! 짝짓기의 QR — 방, PC 의 신원, 한 번 쓰는 비밀.

use std::fmt;

use ring::hkdf::Prk;
use ring::hmac;
use zeroize::Zeroizing;

use crate::handshake::{DeskWaiting, Hello, Mode, Own, answer, early};
use crate::keys::{Hidden, Identity, POINT, Secret, derive, finish_key, random, sha};
use crate::wire::{base64url, from_base64url};
use crate::{Error, Result};

const PREFIX: &str = "omk1.";
const VERSION: u8 = 1;
/// 판, 방, PC 공개 키의 해시, 비밀.
const LEN: usize = 1 + 16 + 32 + 32;
/// 바인더가 이만큼 틀리면 버린다.
const WRONG_MAX: u8 = 10;

/// QR 하나. 한 번만 쓴다. 2분이 지나거나 창을 닫으면 버린다 — 때는 부르는 쪽이 잰다.
pub struct PairingQr {
    pub(crate) room: [u8; 16],
    pub(crate) desk: [u8; 32],
    /// 다 썼거나 버렸으면 없다.
    pub(crate) secret: Option<Secret<32>>,
    wrong: u8,
}

impl fmt::Debug for PairingQr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingQr(..)")
    }
}

impl PairingQr {
    pub fn new(desk_public: &[u8; POINT]) -> Result<PairingQr> {
        Ok(PairingQr {
            room: random()?,
            desk: sha(desk_public),
            secret: Some(Secret(random()?)),
            wrong: 0,
        })
    }

    pub fn room(&self) -> [u8; 16] {
        self.room
    }

    /// 더는 받지 않는다. 새 QR 을 띄워야 한다.
    pub fn is_spent(&self) -> bool {
        self.secret.is_none()
    }

    /// 주소의 `#` 뒤에 붙일 글. 비밀이 들어 있다 — 화면에만 그리고 남기지 않는다.
    pub fn fragment(&self) -> Result<Hidden<String>> {
        let secret = self.secret.as_ref().ok_or(Error::Spent)?;
        let mut all = Zeroizing::new([0; LEN]);
        let parts = [&[VERSION][..], &self.room, &self.desk, &secret.0];
        for (to, from) in all.iter_mut().zip(parts.into_iter().flatten()) {
            *to = *from;
        }
        let text = Zeroizing::new(base64url(&*all));
        Ok(Hidden(Zeroizing::new([PREFIX, text.as_str()].concat())))
    }

    /// 폰이 읽은 QR.
    pub fn parse(fragment: &str) -> Result<PairingQr> {
        let bad = Error::Malformed("qr");
        let all = fragment
            .strip_prefix(PREFIX)
            .and_then(from_base64url::<LEN>);
        let all = all.ok_or(bad)?;
        let (version, rest) = all.split_first().ok_or(bad)?;
        let (room, rest) = rest.split_first_chunk().ok_or(bad)?;
        let (desk, rest) = rest.split_first_chunk().ok_or(bad)?;
        if *version != VERSION {
            return Err(bad);
        }
        Ok(PairingQr {
            room: *room,
            desk: *desk,
            secret: Some(Secret(rest.try_into().map_err(|_| bad)?)),
            wrong: 0,
        })
    }

    /// PC 가 폰의 첫 묶음을 받았다. 바인더부터 본다 — 맞으면 이 QR 은 그 자리에서 다 쓴 것이고, 틀리거나 꼴이 어긋난 것이 10번이면 버린다.
    /// 돌려주는 것은 보낼 묶음 둘(차례대로)과, 폰의 답을 기다리는 상태다.
    pub fn answer(&mut self, desk: &Identity, hello: &[u8]) -> Result<([Vec<u8>; 2], DeskWaiting)> {
        self.answer_with(desk, hello, Own::new)
    }

    /// `own` 은 QR 을 다 쓴 뒤에 부른다 — 임시 열쇠를 만들지 못해도 틀린 바인더는 세어지고, 맞은 QR 은 다시 쓰이지 않는다.
    pub(crate) fn answer_with(
        &mut self,
        desk: &Identity,
        hello: &[u8],
        own: impl FnOnce() -> Result<Own>,
    ) -> Result<([Vec<u8>; 2], DeskWaiting)> {
        let secret = self.secret.as_ref().ok_or(Error::Spent)?;
        let early = early(Some(secret));
        let read = Hello::read(hello, Mode::Pair, &self.room)
            .and_then(|read| check_binder(&early, hello, read.binder).map(|()| read));
        self.wrong += u8::from(read.is_err());
        if read.is_ok() || self.wrong >= WRONG_MAX {
            self.secret = None;
        }
        let read = read?;
        // 띄운 QR 의 것이 아닌 신원으로는 답하지 않는다.
        if sha(&desk.public()) != self.desk {
            return Err(Error::Key);
        }
        answer(Mode::Pair, desk, None, early, hello, &read, own()?)
    }
}

fn binder_key(early: &Prk) -> Result<hmac::Key> {
    finish_key(&derive(early, "ext binder", &sha(&[]))?)
}

/// 바인더를 뺀 묶음의 바인더.
pub(crate) fn binder(early: &Prk, hello: &[u8]) -> Result<[u8; 32]> {
    Ok(crate::keys::mac(&binder_key(early)?, &sha(hello)))
}

fn check_binder(early: &Prk, hello: &[u8], binder: &[u8]) -> Result<()> {
    let covered = hello.strip_suffix(binder).ok_or(Error::Binder)?;
    hmac::verify(&binder_key(early)?, &sha(covered), binder).map_err(|_| Error::Binder)
}
