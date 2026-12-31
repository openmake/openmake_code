//! 열쇠 갈라내기(TLS 1.3 의 꼴)와 신원 열쇠.

use std::fmt;

use ring::digest::{SHA256, digest};
use ring::hkdf::{HKDF_SHA256, KeyType, Prk, Salt};
use ring::hmac::{self, HMAC_SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use zeroize::{Zeroize, Zeroizing};

use crate::{Error, Result};

/// 누르지 않은 P-256 점.
pub(crate) const POINT: usize = 65;

/// 비밀 — 찍히지 않고, 버릴 때 지운다. 베끼는 길은 없다.
pub(crate) struct Secret<const N: usize>(pub(crate) [u8; N]);

impl<const N: usize> Drop for Secret<N> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl<const N: usize> fmt::Debug for Secret<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// 밖에 내주는 비밀 — QR 의 글과 신원 열쇠의 보관할 꼴. 찍히지 않고, 버릴 때 지운다. 베끼는 길이 없어, 꺼내 쓴 사본을 버리는 것은 부르는
/// 쪽의 일이다.
pub struct Hidden<T: Zeroize>(pub(crate) Zeroizing<T>);

impl<T: Zeroize> fmt::Debug for Hidden<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Hidden(..)")
    }
}

impl Hidden<String> {
    pub fn text(&self) -> &str {
        &self.0
    }
}

impl Hidden<Vec<u8>> {
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

struct Len(usize);

impl KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

pub(crate) fn sha(b: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(digest(&SHA256, b).as_ref());
    out
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0; N];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| Error::Crypto)?;
    Ok(b)
}

pub(crate) fn extract(salt: &[u8; 32], ikm: &[u8; 32]) -> Prk {
    Salt::new(HKDF_SHA256, salt).extract(ikm)
}

/// `Expand-Label`. 이름은 이 크레이트의 것뿐이고 `ctx` 는 비었거나 해시라, 길이 칸이 넘치지 않는다.
pub(crate) fn label<const N: usize>(prk: &Prk, name: &str, ctx: &[u8]) -> Result<Secret<N>> {
    let of = |len: usize| u8::try_from(len).map_err(|_| Error::Crypto);
    let len = u16::try_from(N).map_err(|_| Error::Crypto)?.to_be_bytes();
    let name = format!("omk-remote v1 {name}");
    let info = [
        &len[..],
        &[of(name.len())?],
        name.as_bytes(),
        &[of(ctx.len())?],
        ctx,
    ];
    let mut out = Secret([0; N]);
    prk.expand(&info, Len(N))
        .and_then(|okm| okm.fill(&mut out.0))
        .map_err(|_| Error::Crypto)?;
    Ok(out)
}

/// `Derive`. `said` 는 주고받은 글의 해시다.
pub(crate) fn derive(prk: &Prk, name: &str, said: &[u8; 32]) -> Result<Secret<32>> {
    label(prk, name, said)
}

pub(crate) fn prk(secret: &Secret<32>) -> Prk {
    Prk::new_less_safe(HKDF_SHA256, &secret.0)
}

/// 바인더와 마침 확인의 열쇠.
pub(crate) fn finish_key(secret: &Secret<32>) -> Result<hmac::Key> {
    let key: Secret<32> = label(&prk(secret), "finished", &[])?;
    Ok(hmac::Key::new(HMAC_SHA256, &key.0))
}

pub(crate) fn mac(key: &hmac::Key, said: &[u8; 32]) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(hmac::sign(key, said).as_ref());
    out
}

/// 신원 열쇠. 맺기의 서명에만 쓴다.
pub struct Identity {
    pair: EcdsaKeyPair,
    public: [u8; POINT],
    /// 벡터의 서명 — ECDSA 는 할 때마다 다른 값이 나와, 글자까지 견주려면 정해 준 것을 쓴다.
    #[cfg(test)]
    pub(crate) fixed: Option<[u8; 64]>,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Identity(..)")
    }
}

impl Identity {
    /// 새 열쇠와, 보관함에 둘 꼴(PKCS#8).
    pub fn generate() -> Result<(Identity, Hidden<Vec<u8>>)> {
        let made =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new());
        let kept = Zeroizing::new(made.map_err(|_| Error::Crypto)?.as_ref().to_vec());
        Ok((Identity::from_pkcs8(&kept)?, Hidden(kept)))
    }

    pub fn from_pkcs8(kept: &[u8]) -> Result<Identity> {
        let rng = SystemRandom::new();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, kept, &rng);
        Identity::of(pair.map_err(|_| Error::Malformed("identity"))?)
    }

    pub(crate) fn of(pair: EcdsaKeyPair) -> Result<Identity> {
        let public = pair.public_key().as_ref().try_into();
        Ok(Identity {
            public: public.map_err(|_| Error::Malformed("identity"))?,
            pair,
            #[cfg(test)]
            fixed: None,
        })
    }

    pub fn public(&self) -> [u8; POINT] {
        self.public
    }

    pub(crate) fn sign(&self, text: &[u8]) -> Result<[u8; 64]> {
        #[cfg(test)]
        if let Some(fixed) = self.fixed {
            return Ok(fixed);
        }
        let sig = self.pair.sign(&SystemRandom::new(), text);
        let sig = sig.map_err(|_| Error::Crypto)?;
        sig.as_ref().try_into().map_err(|_| Error::Crypto)
    }
}
