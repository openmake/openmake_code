//! 패스키의 답을 확인한다(WebAuthn L3 의 7.1·7.2절에서 이 앱에 남는 걸음). 순수한 함수다.
//!
//! 이미 쓴 난수인지, 지금 물음의 것인지, 잠겨 있지 않은지는 여기서 보지 않는다. 부르는 쪽이 먼저 본다.

use ring::agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral};
use ring::rand::SystemRandom;
use ring::signature::{self, ECDSA_P256_SHA256_ASN1};
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer};

use crate::json::Object;
use crate::keys::{POINT, sha};
use crate::wire::{Reader, base64url, lp};
use crate::{Error, ID_MAX, Result};

const UP: u8 = 0x01;
const UV: u8 = 0x04;
const BE: u8 = 0x08;
const BS: u8 = 0x10;
const AT: u8 = 0x40;
const ED: u8 = 0x80;
/// `rpId` 의 해시, 표시, 횟수.
const AUTH: usize = 32 + 1 + 4;
const COSE: usize = 77;
pub(crate) const ID: usize = 1023;
/// 자격 ID, `authenticatorData`, `clientDataJSON`, 서명, `userHandle` 의 상한.
pub(crate) const LIMITS: [usize; 5] = [ID, AUTH, CLIENT, 72, 64];
pub(crate) const CLIENT: usize = 4096;
/// 등록의 `authData` 는 자격 ID 가 가장 길 때 이만큼이다.
pub(crate) const AUTH_DATA: usize = AUTH + 16 + 2 + ID + COSE;

/// 화면을 내주는 서버. 짝지을 때 정하고 바꾸지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    /// `https://호스트`. 기본 포트가 아니면 포트까지.
    pub origin: String,
    /// 호스트 이름 그대로.
    pub rp_id: String,
}

/// 짝지은 폰의 자격.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passkey {
    pub id: Vec<u8>,
    pub public: [u8; POINT],
    /// PC 가 준 `user.id`.
    pub user: [u8; 16],
    /// 등록 때의 `BE`.
    pub backed: bool,
}

/// 인증 답의 다섯 칸. 받은 바이트 그대로다. 길이의 상한을 본 것만 있다 — 밖에서 만드는 길은 [`crate::Session::hear`] 뿐이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub(crate) id: Vec<u8>,
    pub(crate) auth: Vec<u8>,
    pub(crate) client: Vec<u8>,
    pub(crate) signature: Vec<u8>,
    /// 오지 않았으면 비어 있다.
    pub(crate) user: Vec<u8>,
}

/// 등록 답의 두 칸. [`Answer`] 와 같이, 길이의 상한을 본 것만 있다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrollment {
    pub(crate) auth: Vec<u8>,
    pub(crate) client: Vec<u8>,
}

impl Answer {
    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Answer> {
        let [id, auth, client, signature, user] = LIMITS;
        Ok(Answer {
            id: r.long("credential", id)?.to_vec(),
            auth: r.long("auth", auth)?.to_vec(),
            client: r.long("client", client)?.to_vec(),
            signature: r.long("signature", signature)?.to_vec(),
            user: r.long("user", user)?.to_vec(),
        })
    }
}

/// `challenge` 가 되는 글.
fn said(what: &str, conn: &[u8; 32], rest: &[&[u8]]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    lp(&mut out, format!("omk-remote v1 {what}").as_bytes())?;
    out.extend(conn);
    out.extend(rest.iter().copied().flatten());
    Ok(out)
}

pub(crate) fn enroll_said(conn: &[u8; 32], n: &[u8; 32]) -> Result<Vec<u8>> {
    said("enroll", conn, &[n])
}

pub(crate) fn unlock_said(conn: &[u8; 32], n: &[u8; 32]) -> Result<Vec<u8>> {
    said("unlock", conn, &[n])
}

pub(crate) fn approve_said(
    conn: &[u8; 32],
    session: &str,
    id: u64,
    shown: &[u8; 32],
    n: &[u8; 32],
) -> Result<Vec<u8>> {
    // 세션 이름이 없는 요청은 없다.
    for (ok, name) in [(!session.is_empty(), "session"), (id <= ID_MAX, "id")] {
        ok.then_some(()).ok_or(Error::Malformed(name))?;
    }
    let mut name = Vec::new();
    lp(&mut name, session.as_bytes())?;
    // 답은 "이번 한 번 허락" 하나뿐이다.
    said("approve", conn, &[&name, &id.to_be_bytes(), shown, &[1], n])
}

pub fn enroll_challenge(conn: &[u8; 32], n: &[u8; 32]) -> Result<[u8; 32]> {
    Ok(sha(&enroll_said(conn, n)?))
}

pub fn unlock_challenge(conn: &[u8; 32], n: &[u8; 32]) -> Result<[u8; 32]> {
    Ok(sha(&unlock_said(conn, n)?))
}

/// 물음 하나를 이번 한 번 허락하는 값. `shown` 은 PC 가 **보낸 바이트**의 해시다.
pub fn approve_challenge(
    conn: &[u8; 32],
    session: &str,
    id: u64,
    shown: &[u8; 32],
    n: &[u8; 32],
) -> Result<[u8; 32]> {
    Ok(sha(&approve_said(conn, session, id, shown, n)?))
}

/// 브라우저가 만든 글. 모르는 칸은 두고 본다(WebAuthn 이 더할 수 있다고 한다). 아는 칸이 두 번 나오면 읽지 않는다.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Client {
    r#type: String,
    challenge: String,
    origin: String,
    #[serde(default)]
    cross_origin: bool,
    #[serde(default, deserialize_with = "present")]
    top_origin: bool,
}

/// 값이 무엇이든 칸이 있으면 참이다.
fn present<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
    IgnoredAny::deserialize(d).map(|_| true)
}

fn need(ok: bool, name: &'static str) -> Result<()> {
    ok.then_some(()).ok_or(Error::Passkey(name))
}

fn check_client(json: &[u8], what: &str, challenge: &[u8; 32], site: &Site) -> Result<()> {
    let text = std::str::from_utf8(json).map_err(|_| Error::Passkey("client"))?;
    let c = serde_json::from_str::<Object<Client>>(text);
    let Object(c) = c.map_err(|_| Error::Passkey("client"))?;
    need(c.r#type == what, "type")?;
    // 읽지 않고 글자로 견준다. 너그럽게 읽으면 같은 값인 다른 글도 거절된다.
    need(c.challenge == base64url(challenge), "challenge")?;
    need(c.origin == site.origin, "origin")?;
    need(!c.cross_origin && !c.top_origin, "cross")
}

/// `rpId` 와 표시. 돌려주는 것은 `BE` 다.
fn check_auth(rp: &[u8; 32], flags: u8, site: &Site, on: u8, off: u8) -> Result<bool> {
    need(*rp == sha(site.rp_id.as_bytes()), "rp")?;
    need(flags & on == on && flags & off == 0, "flags")?;
    let backed = flags & BE != 0;
    need(backed || flags & BS == 0, "backup")?;
    Ok(backed)
}

/// 곡선 위의 점인가. `ring` 은 합의할 때 본다.
fn on_curve(point: &[u8; POINT]) -> Result<bool> {
    let key = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new());
    let key = key.map_err(|_| Error::Crypto)?;
    Ok(agree_ephemeral(key, &UnparsedPublicKey::new(&ECDH_P256, point), |_| ()).is_ok())
}

impl Passkey {
    /// 등록의 답을 확인하고 자격을 읽는다. 이 답에는 서명이 없다 — 화면을 내준 서버를 믿는다는 전제 위에 있다.
    pub fn enroll(
        site: &Site,
        challenge: &[u8; 32],
        user: [u8; 16],
        made: &Enrollment,
    ) -> Result<Passkey> {
        check_client(&made.client, "webauthn.create", challenge, site)?;
        let bad = |_| Error::Passkey("credential");
        let mut r = Reader(&made.auth);
        let rp = r.array("rp").map_err(|_| Error::Passkey("rp"))?;
        let [flags] = r.array("flags").map_err(|_| Error::Passkey("flags"))?;
        let backed = check_auth(&rp, flags, site, UP | UV | AT, ED)?;
        // 횟수와 만든 이.
        r.array::<{ 4 + 16 }>("aaguid").map_err(bad)?;
        let len = usize::from(u16::from_be_bytes(r.array("length").map_err(bad)?));
        need((1..=ID).contains(&len), "credential")?;
        let (id, rest) =
            r.0.split_at_checked(len)
                .ok_or(Error::Passkey("credential"))?;
        let cose: &[u8; COSE] = rest.try_into().map_err(|_| Error::Passkey("key"))?;
        // CTAP2 가 정한 꼴은 하나다 — EC2, ES256, P-256, X, Y.
        let public = cose
            .strip_prefix(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20])
            .and_then(|b| b.split_first_chunk::<32>())
            .and_then(|(x, b)| Some((x, b.strip_prefix(&[0x22, 0x58, 0x20])?)))
            .and_then(|(x, y)| [&[4][..], x, y].concat().try_into().ok());
        let public = public.ok_or(Error::Passkey("key"))?;
        need(on_curve(&public)?, "key")?;
        Ok(Passkey {
            id: id.to_vec(),
            public,
            user,
            backed,
        })
    }

    /// 인증의 답을 확인한다. `challenge` 는 PC 가 스스로 만든 것이다. 알고리즘은 등록 때 못박은 ES256 하나다.
    /// 서명 횟수는 보지 않는다 — 동기화되는 패스키는 언제나 0 을 준다. 되풀이는 `challenge` 의 난수가 막는다.
    pub fn verify(&self, site: &Site, challenge: &[u8; 32], answer: &Answer) -> Result<()> {
        need(answer.id == self.id, "credential")?;
        let user = answer.user.is_empty() || answer.user == self.user;
        need(user, "user")?;
        check_client(&answer.client, "webauthn.get", challenge, site)?;
        let auth: &[u8; AUTH] = answer
            .auth
            .as_slice()
            .try_into()
            .map_err(|_| Error::Passkey("auth"))?;
        let mut r = Reader(auth);
        let rp = r.array("rp")?;
        let [flags] = r.array("flags")?;
        let backed = check_auth(&rp, flags, site, UP | UV, AT | ED)?;
        need(backed == self.backed, "backup")?;
        let signed = [&auth[..], &sha(&answer.client)].concat();
        signature::UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &self.public)
            .verify(&signed, &answer.signature)
            .map_err(|_| Error::Passkey("signature"))
    }
}
