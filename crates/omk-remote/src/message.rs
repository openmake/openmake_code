//! 묶음의 속글. 첫 바이트가 갈래다. 길이가 정해진 것은 딱 맞아야 하고, 남는 바이트가 있으면 거절한다.
//!
//! 언제 무엇을 받을 수 있는지(차례)는 부르는 쪽이 본다.

use crate::passkey::{AUTH_DATA, Answer, CLIENT};
use crate::wire::{Reader, lp};
use crate::{Error, Result};

/// 물음 번호의 상한. 넘으면 JavaScript 의 수가 말없이 다른 값이 된다.
pub const ID_MAX: u64 = (1 << 53) - 1;

/// 폰이 보내는 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToDesk {
    /// UTF-8 JSON 하나. 속은 읽지 않았다.
    Json(String),
    Approve {
        id: u64,
        n: [u8; 32],
        answer: Answer,
    },
    Deny {
        id: u64,
        n: [u8; 32],
    },
    /// 그렸다. `shown` 은 폰이 받은 바이트의 해시다.
    Drawn {
        id: u64,
        n: [u8; 32],
        shown: [u8; 32],
    },
    Enrolled {
        n: [u8; 32],
        auth: Vec<u8>,
        client: Vec<u8>,
    },
    Unlock {
        n: [u8; 32],
        answer: Answer,
    },
    PairedOk,
}

fn ask_id(r: &mut Reader<'_>) -> Result<u64> {
    let id = u64::from_be_bytes(r.array("id")?);
    (id <= ID_MAX).then_some(id).ok_or(Error::Malformed("id"))
}

impl ToDesk {
    pub fn read(plain: &[u8]) -> Result<ToDesk> {
        let (kind, rest) = plain.split_first().ok_or(Error::Malformed("kind"))?;
        let mut r = Reader(rest);
        let got = match kind {
            0x01 => {
                let text = std::str::from_utf8(std::mem::take(&mut r.0));
                ToDesk::Json(text.map_err(|_| Error::Malformed("text"))?.to_owned())
            }
            0x03 => ToDesk::Approve {
                id: ask_id(&mut r)?,
                n: r.array("n")?,
                answer: Answer::read(&mut r)?,
            },
            0x04 => ToDesk::Deny {
                id: ask_id(&mut r)?,
                n: r.array("n")?,
            },
            0x05 => ToDesk::Drawn {
                id: ask_id(&mut r)?,
                n: r.array("n")?,
                shown: r.array("shown")?,
            },
            0x30 => ToDesk::Enrolled {
                n: r.array("n")?,
                auth: r.long("auth", AUTH_DATA)?.to_vec(),
                client: r.long("client", CLIENT)?.to_vec(),
            },
            0x31 => ToDesk::Unlock {
                n: r.array("n")?,
                answer: Answer::read(&mut r)?,
            },
            0x32 => ToDesk::PairedOk,
            _ => return Err(Error::Malformed("kind")),
        };
        r.end()?;
        Ok(got)
    }
}

/// PC 가 보내는 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToPhone<'a> {
    Json(&'a str),
    /// `shown` 은 보일 것의 바이트 그대로다. 이 바이트의 해시가 허락에 들어간다.
    Ask {
        id: u64,
        n: &'a [u8; 32],
        session: &'a str,
        shown: &'a [u8],
    },
    Ready,
    Locked(&'a [u8; 32]),
    Enroll {
        n: &'a [u8; 32],
        user: &'a [u8; 16],
    },
    /// 이어 쓸 방.
    Paired(&'a [u8; 16]),
    Result {
        id: u64,
        n: &'a [u8; 32],
        taken: bool,
    },
}

impl ToPhone<'_> {
    pub fn write(&self) -> Result<Vec<u8>> {
        let id_of = |id: u64| match id <= ID_MAX {
            true => Ok(id.to_be_bytes()),
            false => Err(Error::Malformed("id")),
        };
        Ok(match self {
            ToPhone::Json(text) => [&[0x01], text.as_bytes()].concat(),
            ToPhone::Ask {
                id,
                n,
                session,
                shown,
            } => {
                let mut out = vec![0x02];
                out.extend(id_of(*id)?);
                out.extend(*n);
                lp(&mut out, session.as_bytes())?;
                out.extend(*shown);
                out
            }
            ToPhone::Ready => vec![0x20],
            ToPhone::Locked(n) => [&[0x21], &n[..]].concat(),
            ToPhone::Enroll { n, user } => [&[0x22], &n[..], &user[..]].concat(),
            ToPhone::Paired(room) => [&[0x23], &room[..]].concat(),
            ToPhone::Result { id, n, taken } => {
                [&[0x24], &id_of(*id)?[..], &n[..], &[u8::from(*taken)]].concat()
            }
        })
    }
}
