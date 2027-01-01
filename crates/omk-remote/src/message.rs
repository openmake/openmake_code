//! 묶음의 속글. 첫 바이트가 갈래다. 길이가 정해진 것은 딱 맞아야 하고, 남는 바이트가 있으면 거절한다.
//!
//! 언제 무엇을 받을 수 있는지(차례)는 여기서 보지 않는다. 다시 이은 연결은 [`crate::Approvals`] 가, 짝짓는 연결은 부르는 쪽이 본다.

use crate::json::{is_one, is_shown};
use crate::passkey::{AUTH_DATA, Answer, CLIENT, Enrollment};
use crate::wire::{Reader, lp};
use crate::{Error, Result};

/// 물음 번호의 상한. 넘으면 JavaScript 의 수가 말없이 다른 값이 된다.
pub const ID_MAX: u64 = (1 << 53) - 1;

/// 폰이 보내는 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToDesk {
    /// JSON 값 하나이고 수는 모두 숫자로만 적은 0 이상 [`ID_MAX`] 이하의 정수다. 칸이 무엇인지는 보지 않았다.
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
        made: Enrollment,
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
    pub(crate) fn read(plain: &[u8]) -> Result<ToDesk> {
        let (kind, rest) = plain.split_first().ok_or(Error::Malformed("kind"))?;
        let mut r = Reader(rest);
        let got = match kind {
            0x01 => {
                let text = std::str::from_utf8(std::mem::take(&mut r.0));
                let text = text.ok().filter(|t| is_one(t));
                ToDesk::Json(text.ok_or(Error::Malformed("json"))?.to_owned())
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
                made: Enrollment {
                    auth: r.long("auth", AUTH_DATA)?.to_vec(),
                    client: r.long("client", CLIENT)?.to_vec(),
                },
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

/// 보낼 JSON. 받는 것과 같은 것만 만들 수 있다 — 값 하나이고 수는 모두 숫자로만 적은 0 이상 [`ID_MAX`] 이하의 정수다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Json<'a>(&'a str);

impl Json<'_> {
    pub fn new(text: &str) -> Result<Json<'_>> {
        is_one(text)
            .then_some(Json(text))
            .ok_or(Error::Malformed("json"))
    }
}

/// 낼 물음. 규격의 틀에 맞는 것만 만들 수 있다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask<'a> {
    id: u64,
    n: &'a [u8; 32],
    session: &'a str,
    shown: &'a [u8],
}

impl<'a> Ask<'a> {
    /// `shown` 은 보일 것의 바이트 그대로다. 이 바이트의 해시가 허락에 들어간다. 세션 이름은 비어 있을 수 없다.
    pub fn new(id: u64, n: &'a [u8; 32], session: &'a str, shown: &'a [u8]) -> Result<Ask<'a>> {
        for (ok, name) in [
            (id <= ID_MAX, "id"),
            (!session.is_empty(), "session"),
            (is_shown(shown, id), "shown"),
        ] {
            ok.then_some(()).ok_or(Error::Malformed(name))?;
        }
        Ok(Ask {
            id,
            n,
            session,
            shown,
        })
    }
}

/// PC 가 보내는 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToPhone<'a> {
    Json(Json<'a>),
    Ask(Ask<'a>),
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
    pub(crate) fn write(&self) -> Result<Vec<u8>> {
        let id_of = |id: u64| match id <= ID_MAX {
            true => Ok(id.to_be_bytes()),
            false => Err(Error::Malformed("id")),
        };
        Ok(match self {
            ToPhone::Json(Json(text)) => [&[0x01], text.as_bytes()].concat(),
            ToPhone::Ask(ask) => {
                let mut out = vec![0x02];
                out.extend(id_of(ask.id)?);
                out.extend(ask.n);
                lp(&mut out, ask.session.as_bytes())?;
                out.extend(ask.shown);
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
