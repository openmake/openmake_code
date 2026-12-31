//! 맺기. TLS 1.3 에서 협상과 인증서를 뺀 것이다 — 폰이 클라이언트, PC 가 서버의 자리다.
//!
//! 차례는 타입이 막는다. 상태마다 할 수 있는 것이 하나이고, 하면 그 상태는 없어진다. 어긋나면 돌려받는 것이 없어 다시 해 볼 수 없다.

use std::fmt;

use ring::agreement::{self, ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey};
use ring::hkdf::Prk;
use ring::hmac;
use ring::rand::SystemRandom;
use ring::signature::{self, ECDSA_P256_SHA256_FIXED};

use crate::keys::{
    Identity, POINT, Secret, derive, extract, finish_key, label, mac, prk, random, sha,
};
use crate::qr::{self, PairingQr};
use crate::session::{Lane, Lanes, PhoneSession, Session};
use crate::wire::{HEAD, Kind, Reader, frame, parts};
use crate::{Error, Result};

const ZERO: [u8; 32] = [0; 32];
const BINDER: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Mode {
    Pair = 1,
    Resume = 2,
}

/// 한 번 쓰는 열쇠와 난수. 맺기마다 새로 만든다. 제품에서 만드는 길은 [`Own::new`] 하나다.
pub(crate) struct Own {
    key: EphemeralPrivateKey,
    public: [u8; POINT],
    random: [u8; 32],
}

impl Own {
    pub(crate) fn new() -> Result<Own> {
        let key = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new());
        let key = key.map_err(|_| Error::Crypto)?;
        Ok(Own {
            public: once_public(&key)?,
            key,
            random: random()?,
        })
    }

    /// 벡터의 열쇠와 난수.
    #[cfg(test)]
    pub(crate) fn fixed(key: EphemeralPrivateKey, random: [u8; 32]) -> Result<Own> {
        Ok(Own {
            public: once_public(&key)?,
            key,
            random,
        })
    }
}

fn once_public(key: &EphemeralPrivateKey) -> Result<[u8; POINT]> {
    let public = key.compute_public_key().map_err(|_| Error::Crypto)?;
    public.as_ref().try_into().map_err(|_| Error::Crypto)
}

/// 합의한다. 상대의 점이 곡선 위에 있는지는 `ring` 이 본다.
pub(crate) fn agree(key: EphemeralPrivateKey, peer: &[u8; POINT]) -> Result<Secret<32>> {
    let peer = UnparsedPublicKey::new(&ECDH_P256, peer);
    agreement::agree_ephemeral(key, &peer, |b| b.try_into().map(Secret))
        .map_err(|_| Error::Malformed("point"))?
        .map_err(|_| Error::Crypto)
}

/// 짝짓기면 QR 의 비밀, 잇기면 0.
pub(crate) fn early(secret: Option<&Secret<32>>) -> Prk {
    extract(&ZERO, secret.map_or(&ZERO, |s| &s.0))
}

/// 폰의 첫 묶음을 읽은 것.
pub(crate) struct Hello<'a> {
    peer: [u8; POINT],
    /// 잇기면 비어 있다.
    pub(crate) binder: &'a [u8],
}

impl<'a> Hello<'a> {
    pub(crate) fn read(hello: &'a [u8], mode: Mode, room: &[u8; 16]) -> Result<Hello<'a>> {
        let (_, body) = parts(hello, Kind::PhoneHello)?;
        let binder = match mode {
            Mode::Pair => BINDER,
            Mode::Resume => 0,
        };
        if body.len() != 1 + 16 + 32 + POINT + binder {
            return Err(Error::Malformed("length"));
        }
        let mut r = Reader(body);
        if r.array("mode")? != [mode as u8] {
            return Err(Error::Malformed("mode"));
        }
        if r.array::<16>("room")? != *room {
            return Err(Error::Malformed("room"));
        }
        // 난수는 해시에 들어갈 뿐이다.
        r.array::<32>("random")?;
        Ok(Hello {
            peer: r.array("point")?,
            binder: r.0,
        })
    }
}

/// 맺는 동안의 열쇠와 주고받은 글. 마침을 주고받으면 [`Keys::done`] 으로 끝낸다.
pub(crate) struct Keys {
    pub(crate) phone: Secret<32>,
    pub(crate) desk: Secret<32>,
    pub(crate) master: Prk,
    pub(crate) said: Vec<u8>,
}

impl Keys {
    /// 앞의 두 비밀은 여기서 마지막으로 쓴다. 넘겨받아 `hs` 를 만들고 바로 버린다.
    pub(crate) fn new(
        early: Prk,
        agreed: Secret<32>,
        hello: &[u8],
        desk_hello: &[u8],
    ) -> Result<Keys> {
        let said = [hello, desk_hello].concat();
        let (t2, none) = (sha(&said), sha(&[]));
        let hs = extract(&derive(&early, "derived", &none)?.0, &agreed.0);
        drop((early, agreed));
        Ok(Keys {
            phone: derive(&hs, "p hs traffic", &t2)?,
            desk: derive(&hs, "d hs traffic", &t2)?,
            master: extract(&derive(&hs, "derived", &none)?.0, &ZERO),
            said,
        })
    }

    fn of(&self, side: Side) -> &Secret<32> {
        match side {
            Side::Desk => &self.desk,
            Side::Phone => &self.phone,
        }
    }

    /// 신원을 밝힌다 — 공개 키, 서명, 마침 확인.
    fn prove(&mut self, side: Side, who: &Identity) -> Result<Vec<u8>> {
        let from = self.said.len();
        self.said.extend(who.public());
        let sig = who.sign(&covered(side, &self.said))?;
        self.said.extend(sig);
        let finished = mac(&finish_key(self.of(side))?, &sha(&self.said));
        self.said.extend(finished);
        let plain = self.said.get(from..).ok_or(Error::Crypto)?;
        Lane::new(self.of(side))?.seal(side.kind(), plain)
    }

    /// 상대의 신원을 확인한다. 차례는 풀기, 공개 키, 서명, 마침 확인이다.
    pub(crate) fn check(
        &mut self,
        side: Side,
        auth: &[u8],
        trusted: Trusted<'_>,
    ) -> Result<[u8; POINT]> {
        let plain = Lane::new(self.of(side))?.open(side.kind(), auth)?;
        let mut r = Reader(&plain);
        let public: [u8; POINT] = r.array("identity")?;
        let sig: [u8; 64] = r.array("signature")?;
        let finished: [u8; 32] = r.array("finished")?;
        r.end()?;
        let known = match trusted {
            Trusted::Hash(want) => sha(&public) == *want,
            Trusted::Public(want) => public == *want,
            Trusted::New => true,
        };
        if !known {
            return Err(Error::Key);
        }
        self.said.extend(public);
        signature::UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &public)
            .verify(&covered(side, &self.said), &sig)
            .map_err(|_| Error::Signature)?;
        self.said.extend(sig);
        hmac::verify(&finish_key(self.of(side))?, &sha(&self.said), &finished)
            .map_err(|_| Error::Finished)?;
        self.said.extend(finished);
        Ok(public)
    }

    /// 폰의 마침을 보내거나 확인한 뒤에 부른다. 맺는 동안의 두 열쇠를 여기서 버린다.
    fn done(self) -> Done {
        Done {
            master: self.master,
            said: self.said,
        }
    }
}

/// 두 쪽을 모두 확인한 뒤에 남는 것.
struct Done {
    master: Prk,
    said: Vec<u8>,
}

impl Done {
    /// `t5` 는 PC 의 마침까지의 해시다. 돌려주는 것은 두 방향, `conn`, 여섯 자리다.
    fn finish(
        self,
        t5: &[u8; 32],
        own: Side,
        mode: Mode,
    ) -> Result<(Lanes, [u8; 32], Option<String>)> {
        let Done { master, said } = self;
        let conn = sha(&said);
        let (phone, desk, full) = last(master, t5, &conn, mode)?;
        let digits = full.map(six).transpose()?;
        let (sends, opens) = match own {
            Side::Desk => (desk, phone),
            Side::Phone => (phone, desk),
        };
        Ok((Lanes::new(sends, opens)?, conn, digits))
    }
}

/// `master` 를 마지막으로 쓴다 — `p_ap`, `d_ap`, 짝짓기면 `full`. 넘겨받아 여기서 버린다.
fn last(
    master: Prk,
    t5: &[u8; 32],
    conn: &[u8; 32],
    mode: Mode,
) -> Result<(Secret<32>, Secret<32>, Option<Secret<32>>)> {
    let full = match mode {
        Mode::Pair => Some(derive(&master, "res master", conn)?),
        Mode::Resume => None,
    };
    Ok((
        derive(&master, "p ap traffic", t5)?,
        derive(&master, "d ap traffic", t5)?,
        full,
    ))
}

/// 짝짓기에서 견줄 여섯 자리. `full` 은 여기서 버린다.
fn six(full: Secret<32>) -> Result<String> {
    let n: Secret<8> = label(&prk(&full), "pair digits", &[])?;
    Ok(format!("{:06}", u64::from_be_bytes(n.0) % 1_000_000))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Desk,
    Phone,
}

impl Side {
    fn kind(self) -> Kind {
        match self {
            Side::Desk => Kind::DeskAuth,
            Side::Phone => Kind::PhoneAuth,
        }
    }
}

/// 신원 열쇠가 서명하는 글.
pub(crate) fn covered(side: Side, said: &[u8]) -> Vec<u8> {
    let who = match side {
        Side::Desk => "desk",
        Side::Phone => "phone",
    };
    let mut out = vec![0x20; 64];
    out.extend(b"omk-remote v1, ");
    out.extend(who.as_bytes());
    out.extend(b" handshake signature\0");
    out.extend(sha(said));
    out
}

pub(crate) enum Trusted<'a> {
    /// QR 에 실린 해시.
    Hash(&'a [u8; 32]),
    /// 짝지을 때 저장한 것.
    Public(&'a [u8; POINT]),
    /// 짝짓는 폰 — 받아 둔다.
    New,
}

/// 답을 보내고 폰의 신원을 기다리는 PC. 아직 아무것도 보내거나 받을 수 없다.
pub struct DeskWaiting {
    keys: Keys,
    t5: [u8; 32],
    mode: Mode,
    phone: Option<[u8; POINT]>,
}

impl fmt::Debug for DeskWaiting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeskWaiting(..)")
    }
}

/// 짝지은 방에서 PC 가 폰의 첫 묶음을 받았다. `phone` 은 저장한 폰의 공개 키다.
/// 돌려주는 것은 보낼 묶음 둘(차례대로)과, 폰의 답을 기다리는 상태다. 짝짓기는 [`PairingQr::answer`] 다.
pub fn resume(
    room: &[u8; 16],
    desk: &Identity,
    phone: &[u8; POINT],
    hello: &[u8],
) -> Result<([Vec<u8>; 2], DeskWaiting)> {
    resume_with(room, desk, phone, hello, Own::new()?)
}

pub(crate) fn resume_with(
    room: &[u8; 16],
    desk: &Identity,
    phone: &[u8; POINT],
    hello: &[u8],
    own: Own,
) -> Result<([Vec<u8>; 2], DeskWaiting)> {
    let read = Hello::read(hello, Mode::Resume, room)?;
    answer(
        Mode::Resume,
        desk,
        Some(*phone),
        early(None),
        hello,
        &read,
        own,
    )
}

/// 바인더(짝짓기)까지 본 뒤에 부른다. `phone` 이 없으면 처음 보는 폰이다.
pub(crate) fn answer(
    mode: Mode,
    desk: &Identity,
    phone: Option<[u8; POINT]>,
    early: Prk,
    hello: &[u8],
    read: &Hello<'_>,
    own: Own,
) -> Result<([Vec<u8>; 2], DeskWaiting)> {
    let desk_hello = frame(Kind::DeskHello, &[&own.random, &own.public])?;
    let mut keys = Keys::new(early, agree(own.key, &read.peer)?, hello, &desk_hello)?;
    let auth = keys.prove(Side::Desk, desk)?;
    let t5 = sha(&keys.said);
    let waiting = DeskWaiting {
        keys,
        t5,
        mode,
        phone,
    };
    Ok(([desk_hello, auth], waiting))
}

impl DeskWaiting {
    /// 폰의 신원을 확인하고 맺기를 끝낸다.
    pub fn finish(mut self, phone_auth: &[u8]) -> Result<Session> {
        let trusted = match (self.mode, &self.phone) {
            (Mode::Pair, _) => Trusted::New,
            (Mode::Resume, Some(p)) => Trusted::Public(p),
            (Mode::Resume, None) => return Err(Error::Key),
        };
        let peer = self.keys.check(Side::Phone, phone_auth, trusted)?;
        let (lanes, conn, digits) = self.keys.done().finish(&self.t5, Side::Desk, self.mode)?;
        Ok(Session {
            lanes,
            conn,
            peer,
            digits,
        })
    }
}

/// 폰의 자리. 제품의 폰은 브라우저가 하고, 이것은 두 쪽을 맞붙여 보는 데 쓴다.
pub struct Phone {
    mode: Mode,
    own: EphemeralPrivateKey,
    early: Prk,
    desk: Desk,
    hello: Vec<u8>,
}

enum Desk {
    Hash([u8; 32]),
    Public([u8; POINT]),
}

impl fmt::Debug for Phone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Phone(..)")
    }
}

impl Phone {
    /// 보낼 첫 묶음과, PC 의 답을 기다리는 상태.
    pub fn pair(qr: PairingQr) -> Result<(Vec<u8>, Phone)> {
        Phone::pair_with(qr, Own::new()?)
    }

    pub fn resume(room: &[u8; 16], desk: &[u8; POINT]) -> Result<(Vec<u8>, Phone)> {
        Phone::resume_with(room, desk, Own::new()?)
    }

    pub(crate) fn pair_with(qr: PairingQr, own: Own) -> Result<(Vec<u8>, Phone)> {
        let early = early(Some(qr.secret.as_ref().ok_or(Error::Spent)?));
        Phone::start(Mode::Pair, &qr.room, early, Desk::Hash(qr.desk), own)
    }

    pub(crate) fn resume_with(
        room: &[u8; 16],
        desk: &[u8; POINT],
        own: Own,
    ) -> Result<(Vec<u8>, Phone)> {
        Phone::start(Mode::Resume, room, early(None), Desk::Public(*desk), own)
    }

    fn start(
        mode: Mode,
        room: &[u8; 16],
        early: Prk,
        desk: Desk,
        own: Own,
    ) -> Result<(Vec<u8>, Phone)> {
        let body = [&[mode as u8][..], room, &own.random, &own.public];
        let hello = match mode {
            Mode::Resume => frame(Kind::PhoneHello, &body)?,
            Mode::Pair => {
                // 앞머리의 길이에는 바인더까지 들어간다.
                let [a, b, c, d] = body;
                let mut hello = frame(Kind::PhoneHello, &[a, b, c, d, &[0; BINDER]])?;
                hello.truncate(HEAD + 1 + 16 + 32 + POINT);
                let binder = qr::binder(&early, &hello)?;
                hello.extend(binder);
                hello
            }
        };
        let phone = Phone {
            mode,
            own: own.key,
            early,
            desk,
            hello: hello.clone(),
        };
        Ok((hello, phone))
    }

    /// PC 의 답 둘을 확인한다. 진짜 PC 일 때만 제 신원을 담은 묶음이 나온다.
    pub fn finish(
        self,
        phone: &Identity,
        [desk_hello, desk_auth]: [&[u8]; 2],
    ) -> Result<(Vec<u8>, PhoneSession)> {
        let (_, body) = parts(desk_hello, Kind::DeskHello)?;
        let mut r = Reader(body);
        r.array::<32>("random")?;
        let once = r.array("point")?;
        r.end()?;
        let mut keys = Keys::new(self.early, agree(self.own, &once)?, &self.hello, desk_hello)?;
        let trusted = match &self.desk {
            Desk::Hash(h) => Trusted::Hash(h),
            Desk::Public(p) => Trusted::Public(p),
        };
        let peer = keys.check(Side::Desk, desk_auth, trusted)?;
        let t5 = sha(&keys.said);
        let auth = keys.prove(Side::Phone, phone)?;
        let (lanes, conn, digits) = keys.done().finish(&t5, Side::Phone, self.mode)?;
        let made = PhoneSession {
            lanes,
            conn,
            peer,
            digits,
        };
        Ok((auth, made))
    }
}
