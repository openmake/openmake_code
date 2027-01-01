//! 가짜 폰 — `omk-remote` 의 폰 쪽과, 시험이 쥔 열쇠로 서명하는 인증기.

use std::time::Duration;

use omk_remote::{
    Identity, PairingQr, Phone as Meeting, PhoneSession, Site, approve_challenge, enroll_challenge,
    unlock_challenge,
};
use ring::digest::{SHA256, digest};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};

use super::relay::{Relay, Seat};

pub const HOST: &str = "desk.example";

pub fn site() -> Site {
    Site {
        origin: format!("https://{HOST}"),
        rp_id: HOST.into(),
    }
}

fn sha(b: &[u8]) -> [u8; 32] {
    digest(&SHA256, b).as_ref().try_into().unwrap()
}

fn base64url(b: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let chars = b.chunks(3).flat_map(|c| {
        let n = c.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - c.len()));
        (0..=c.len()).map(move |i| char::from(ABC[(n >> (18 - 6 * i)) as usize & 63]))
    });
    chars.collect()
}

fn lp(b: &[u8]) -> Vec<u8> {
    [&u32::try_from(b.len()).unwrap().to_be_bytes()[..], b].concat()
}

/// 폰이 짝을 기억하는 것 — 다시 이어도 같다.
pub struct Owner {
    identity: Identity,
    key: EcdsaKeyPair,
    id: Vec<u8>,
    user: [u8; 16],
}

impl Owner {
    pub fn new() -> Owner {
        let (alg, rng) = (&ECDSA_P256_SHA256_ASN1_SIGNING, SystemRandom::new());
        let kept = EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
        Owner {
            identity: Identity::generate().unwrap().0,
            key: EcdsaKeyPair::from_pkcs8(alg, kept.as_ref(), &rng).unwrap(),
            id: vec![5; 20],
            user: [0; 16],
        }
    }

    pub fn meets(&mut self, user: [u8; 16]) {
        self.user = user;
    }

    fn auth(flags: u8) -> Vec<u8> {
        [&sha(HOST.as_bytes())[..], &[flags, 0, 0, 0, 1]].concat()
    }

    fn client(what: &str, challenge: &[u8; 32]) -> Vec<u8> {
        let site = site().origin;
        json!({ "type": what, "challenge": base64url(challenge), "origin": site, "crossOrigin": false })
            .to_string()
            .into()
    }

    /// 잠금 확인을 거친 답.
    fn answer(&self, challenge: &[u8; 32]) -> Vec<u8> {
        let (auth, client) = (Owner::auth(0x05), Owner::client("webauthn.get", challenge));
        let said = [&auth[..], &sha(&client)].concat();
        let signature = self.key.sign(&SystemRandom::new(), &said).unwrap();
        [&self.id[..], &auth, &client, signature.as_ref(), &self.user]
            .map(lp)
            .concat()
    }

    pub fn enrolled(&self, challenge: &[u8; 32]) -> Vec<u8> {
        let point = self.key.public_key().as_ref();
        let auth = [
            &Owner::auth(0x45)[..],
            &[0; 16],
            &[0, 20],
            &self.id,
            &[0xa5, 1, 2, 3, 0x26, 0x20, 1, 0x21, 0x58, 0x20],
            &point[1..33],
            &[0x22, 0x58, 0x20],
            &point[33..],
        ]
        .concat();
        [auth, Owner::client("webauthn.create", challenge)]
            .map(|p| lp(&p))
            .concat()
    }
}

/// PC 가 보낸 것.
#[derive(Debug, Clone, PartialEq)]
pub enum Got {
    Json(Value),
    Ask(Ask),
    Ready,
    Locked([u8; 32]),
    Enroll([u8; 32], [u8; 16]),
    Paired([u8; 16]),
    Result { id: u64, n: [u8; 32], taken: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub id: u64,
    pub n: [u8; 32],
    pub session: String,
    pub bytes: Vec<u8>,
}

impl Ask {
    pub fn shown(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap()
    }
}

fn read(plain: &[u8]) -> Got {
    let (kind, b) = plain.split_first().unwrap();
    let id = || u64::from_be_bytes(b[..8].try_into().unwrap());
    let n = |at: usize| b[at..at + 32].try_into().unwrap();
    match kind {
        0x01 => Got::Json(serde_json::from_slice(b).unwrap()),
        0x02 => {
            let len = u32::from_be_bytes(b[40..44].try_into().unwrap()) as usize;
            Got::Ask(Ask {
                id: id(),
                n: n(8),
                session: String::from_utf8(b[44..44 + len].to_vec()).unwrap(),
                bytes: b[44 + len..].to_vec(),
            })
        }
        0x20 => Got::Ready,
        0x21 => Got::Locked(n(0)),
        0x22 => Got::Enroll(n(0), b[32..].try_into().unwrap()),
        0x23 => Got::Paired(b.try_into().unwrap()),
        0x24 => Got::Result {
            id: id(),
            n: n(8),
            taken: b[40] == 1,
        },
        k => panic!("모르는 갈래 {k}"),
    }
}

/// 맺은 폰.
pub struct Phone {
    pub seat: Seat,
    pub session: PhoneSession,
}

const LONG: Duration = Duration::from_secs(10);

/// 다음 묶음. 중계의 것은 건너뛴다. 자리를 잃었으면 `None`.
pub async fn frame(seat: &mut Seat) -> Option<Vec<u8>> {
    loop {
        let got = tokio::time::timeout(LONG, seat.recv()).await;
        let f = got.expect("폰에 아무것도 오지 않는다")?;
        if f[1] != 0x81 {
            return Some(f);
        }
    }
}

/// PC 가 방에 앉을 때까지 기다렸다가 앉는다.
pub async fn sit(relay: &Relay, room: [u8; 16]) -> Seat {
    let wait = async {
        loop {
            if let Some(seat) = relay.sit(room) {
                return seat;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(LONG, wait).await.expect("방이 없다")
}

impl Phone {
    async fn meet(mut seat: Seat, owner: &Owner, hello: Vec<u8>, m: Meeting) -> Option<Phone> {
        seat.send(hello);
        let (a, b) = (frame(&mut seat).await?, frame(&mut seat).await?);
        let (auth, session) = m.finish(&owner.identity, [&a, &b]).ok()?;
        seat.send(auth);
        Some(Phone { seat, session })
    }

    /// QR 을 찍고 맺는다. 맺지 못하면 `None`.
    pub async fn scan(relay: &Relay, owner: &Owner, fragment: &str) -> Option<Phone> {
        let qr = PairingQr::parse(fragment).unwrap();
        let room = qr.room();
        let (hello, m) = Meeting::pair(qr).unwrap();
        Phone::meet(sit(relay, room).await, owner, hello, m).await
    }

    pub async fn resume(
        relay: &Relay,
        owner: &Owner,
        room: [u8; 16],
        desk: &[u8; 65],
    ) -> Option<Phone> {
        let (hello, m) = Meeting::resume(&room, desk).unwrap();
        Phone::meet(sit(relay, room).await, owner, hello, m).await
    }

    /// 다음 메시지. 끊겼으면 `None`.
    pub async fn hear(&mut self) -> Option<Got> {
        let f = frame(&mut self.seat).await?;
        Some(read(&self.session.open(&f).unwrap()))
    }

    /// JSON 을 건너뛴 다음 것.
    pub async fn next(&mut self) -> Option<Got> {
        loop {
            match self.hear().await? {
                Got::Json(_) => {}
                got => return Some(got),
            }
        }
    }

    pub async fn ask(&mut self) -> Ask {
        match self.next().await {
            Some(Got::Ask(a)) => a,
            got => panic!("물음이 아니다: {got:?}"),
        }
    }

    /// 이 종류의 JSON 이 올 때까지.
    pub async fn json(&mut self, kind: &str) -> Value {
        loop {
            match self.hear().await.expect("끊겼다") {
                Got::Json(v) if v["type"] == kind => return v,
                Got::Json(_) => {}
                got => panic!("JSON 이 아니다: {got:?}"),
            }
        }
    }

    /// 끊길 때까지 온 것.
    pub async fn rest(mut self) -> Vec<Got> {
        let mut all = vec![];
        while let Some(got) = self.hear().await {
            all.push(got);
        }
        all
    }

    pub fn say(&mut self, kind: u8, parts: &[&[u8]]) {
        let f = self.sealed(kind, parts);
        self.seat.send(f);
    }

    /// 잠그기만 한다.
    pub fn sealed(&mut self, kind: u8, parts: &[&[u8]]) -> Vec<u8> {
        let plain = [&[kind][..], &parts.concat()].concat();
        self.session.seal(&plain).unwrap()
    }

    pub fn say_json(&mut self, v: &Value) {
        self.say(0x01, &[v.to_string().as_bytes()]);
    }

    pub fn drawn(&mut self, a: &Ask) {
        self.say(0x05, &[&a.id.to_be_bytes(), &a.n, &sha(&a.bytes)]);
    }

    /// 허락의 속글. 본 그대로에 서명한다.
    pub fn approval(&self, owner: &Owner, a: &Ask) -> Vec<u8> {
        let shown = sha(&a.bytes);
        let c = approve_challenge(&self.session.conn, &a.session, a.id, &shown, &a.n).unwrap();
        [&a.id.to_be_bytes()[..], &a.n, &owner.answer(&c)].concat()
    }

    pub fn approve(&mut self, owner: &Owner, a: &Ask) {
        let plain = self.approval(owner, a);
        self.say(0x03, &[&plain]);
    }

    pub fn deny(&mut self, a: &Ask) {
        self.say(0x04, &[&a.id.to_be_bytes(), &a.n]);
    }

    pub fn unlock(&mut self, owner: &Owner, n: &[u8; 32]) {
        let c = unlock_challenge(&self.session.conn, n).unwrap();
        self.say(0x31, &[n, &owner.answer(&c)]);
    }

    /// 패스키를 만들어 답한다. 돌려주는 것은 이어 쓸 방이다.
    pub async fn enroll(&mut self, owner: &mut Owner) -> Option<[u8; 16]> {
        let Got::Enroll(n, user) = self.hear().await? else {
            panic!("등록이 아니다");
        };
        owner.meets(user);
        let c = enroll_challenge(&self.session.conn, &n).unwrap();
        self.say(0x30, &[&n, &owner.enrolled(&c)]);
        match self.hear().await? {
            Got::Paired(room) => Some(room),
            got => panic!("방이 아니다: {got:?}"),
        }
    }
}
