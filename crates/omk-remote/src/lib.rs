//! 폰 화면과 PC 사이의 암호와 전송 — 짝짓기, 맺기, 묶음 잠그기, 패스키 확인, 허락의 상태.
//!
//! 순수한 라이브러리다. 소켓도 시계도 보관함도 쓰지 않는다. 언제까지 기다릴지(QR 2분, 맺기 10초), 누구의 물음인지, 무엇을 돌릴지는 부르는 쪽의 일이다.
//! 상대의 바이트는 믿지 않는다 — 크기를 먼저 보고, 받은 수로 메모리를 잡지 않는다. 하나라도 어긋나면 [`Error`] 이고, 그 연결은 끝이다.

mod approvals;
mod handshake;
mod json;
mod keys;
mod message;
mod passkey;
mod qr;
mod session;
mod wire;

use std::fmt;

pub use approvals::{
    Approvals, Check, Checked, ENDED_MAX, Line, Now, Out, Questions, Shown, is_due,
};
pub use handshake::{DeskWaiting, Phone, resume};
pub use keys::{Hidden, Identity};
pub use message::{Ask, ID_MAX, Json, ToDesk, ToPhone};
pub use passkey::{
    Answer, Enrollment, Passkey, Site, approve_challenge, enroll_challenge, unlock_challenge,
};
pub use qr::PairingQr;
pub use session::{COUNT_MAX, PhoneSession, Session};
pub use wire::{FRAME_MAX, relay_drop, relay_join, relay_peer};

/// 어디서 어긋났나. 상대에게도, 화면과 로그에도 까닭을 말하지 않는다 — [`fmt::Display`] 는 언제나 같은 글이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// 꼴이나 범위가 다르다. 처음 어긋난 칸의 이름.
    Malformed(&'static str),
    /// 묶음 하나의 상한을 넘었다.
    Size,
    /// 번호가 상한에 닿았다.
    Count,
    Binder,
    /// 상대의 공개 키가 믿는 것이 아니다.
    Key,
    Signature,
    Finished,
    /// 풀리지 않는다.
    Open,
    /// 패스키의 답이 어긋났다. 처음 어긋난 확인의 이름.
    Passkey(&'static str),
    /// 이미 쓴 QR 이거나 버린 연결이다.
    Spent,
    /// 난수나 열쇠를 만들지 못했다.
    Crypto,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("맺지 못함")
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests;
