//! 바이트의 꼴 — 묶음의 앞머리, 칸 읽기, base64url, 중계의 묶음.

use zeroize::Zeroizing;

use crate::{Error, Result};

/// 묶음 하나의 상한. 앞머리까지 센다.
pub const FRAME_MAX: usize = 262_144;
pub(crate) const HEAD: usize = 6;
/// 잠그면 늘어나는 바이트.
pub(crate) const TAG: usize = 16;

const VERSION: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    PhoneHello = 0x01,
    DeskHello = 0x02,
    DeskAuth = 0x03,
    PhoneAuth = 0x04,
    Sealed = 0x10,
    Join = 0x80,
    Peer = 0x81,
    Drop = 0x82,
}

/// 뒤에 `len` 바이트가 오는 묶음의 앞머리.
pub(crate) fn head(kind: Kind, len: usize) -> Result<[u8; HEAD]> {
    let whole = len.checked_add(HEAD).filter(|n| *n <= FRAME_MAX);
    let len = whole
        .and_then(|_| u32::try_from(len).ok())
        .ok_or(Error::Size)?;
    let [a, b, c, d] = len.to_be_bytes();
    Ok([VERSION, kind as u8, a, b, c, d])
}

pub(crate) fn frame(kind: Kind, body: &[&[u8]]) -> Result<Vec<u8>> {
    let mut out = head(kind, body.iter().map(|b| b.len()).sum())?.to_vec();
    out.extend(body.iter().copied().flatten());
    Ok(out)
}

/// 앞머리가 말하는 몸통의 길이. 몸통이 다 오기 전에 볼 수 있다.
pub(crate) fn body_len(head: &[u8; HEAD], kind: Kind) -> Result<usize> {
    let [version, of, len @ ..] = head;
    if *version != VERSION {
        return Err(Error::Malformed("version"));
    }
    if *of != kind as u8 {
        return Err(Error::Malformed("kind"));
    }
    let len = usize::try_from(u32::from_be_bytes(*len)).map_err(|_| Error::Size)?;
    match len.checked_add(HEAD) {
        Some(whole) if whole <= FRAME_MAX => Ok(len),
        _ => Err(Error::Size),
    }
}

/// 묶음을 앞머리와 몸통으로 나눈다.
pub(crate) fn parts(frame: &[u8], kind: Kind) -> Result<(&[u8; HEAD], &[u8])> {
    if frame.len() > FRAME_MAX {
        return Err(Error::Size);
    }
    let (head, body) = frame.split_first_chunk().ok_or(Error::Malformed("head"))?;
    if body_len(head, kind)? != body.len() {
        return Err(Error::Malformed("length"));
    }
    Ok((head, body))
}

/// 남은 바이트를 앞에서부터 칸으로 읽는다. 이름은 어긋났을 때 알릴 것이다.
pub(crate) struct Reader<'a>(pub(crate) &'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn array<const N: usize>(&mut self, name: &'static str) -> Result<[u8; N]> {
        let (found, rest) = self.0.split_first_chunk().ok_or(Error::Malformed(name))?;
        self.0 = rest;
        Ok(*found)
    }

    /// `lp` 칸. 상한을 먼저 보고, 베끼지 않는다.
    pub(crate) fn long(&mut self, name: &'static str, most: usize) -> Result<&'a [u8]> {
        let len = u32::from_be_bytes(self.array(name)?);
        let len = usize::try_from(len).ok().filter(|n| *n <= most);
        let found = len.and_then(|n| self.0.split_at_checked(n));
        let (found, rest) = found.ok_or(Error::Malformed(name))?;
        self.0 = rest;
        Ok(found)
    }

    pub(crate) fn end(self) -> Result<()> {
        match self.0 {
            [] => Ok(()),
            _ => Err(Error::Malformed("rest")),
        }
    }
}

/// 길이를 앞에 붙인다.
pub(crate) fn lp(out: &mut Vec<u8>, b: &[u8]) -> Result<()> {
    out.extend(
        u32::try_from(b.len())
            .map_err(|_| Error::Size)?
            .to_be_bytes(),
    );
    out.extend(b);
    Ok(())
}

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub(crate) fn base64url(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for chunk in b.chunks(3) {
        let bits = chunk.iter().fold(0, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            out.push(char::from(LETTERS[(bits >> (18 - 6 * i) & 63) as usize]));
        }
    }
    out
}

/// 딱 `N` 바이트가 되는 글만 읽는다. `=` 를 붙인 것, 남는 비트가 0 이 아닌 것은 거절한다 — 한 값을 적는 꼴은 하나뿐이다.
/// 비밀을 읽는 데 쓴다. 도중에 그만두어도 읽던 것을 지운다.
pub(crate) fn from_base64url<const N: usize>(text: &str) -> Option<Zeroizing<[u8; N]>> {
    if text.len() != (N * 8).div_ceil(6) {
        return None;
    }
    let mut out = Zeroizing::new([0; N]);
    let mut at = out.iter_mut();
    let (mut bits, mut have) = (0u32, 0);
    for c in text.bytes() {
        let n = LETTERS.iter().position(|l| *l == c)?;
        bits = bits << 6 | u32::try_from(n).ok()?;
        have += 6;
        if have >= 8 {
            have -= 8;
            *at.next()? = (bits >> have) as u8;
            bits &= (1 << have) - 1;
        }
    }
    (bits == 0).then_some(out)
}

/// 방에 붙는다.
pub fn relay_join(room: &[u8; 16]) -> Result<Vec<u8>> {
    frame(Kind::Join, &[room])
}

/// 폰 자리를 비운다.
pub fn relay_drop() -> Result<Vec<u8>> {
    frame(Kind::Drop, &[])
}

/// 상대가 붙었는가를 알리는 묶음을 읽는다.
pub fn relay_peer(frame: &[u8]) -> Result<bool> {
    match parts(frame, Kind::Peer)?.1 {
        [0] => Ok(false),
        [1] => Ok(true),
        _ => Err(Error::Malformed("peer")),
    }
}
