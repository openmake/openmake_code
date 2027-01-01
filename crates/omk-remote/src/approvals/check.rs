//! 패스키 확인 하나. 오래 걸릴 수 있어 상태를 쥔 스레드 밖에서 할 수 있게 떼어 두었다.

use std::fmt;

use crate::passkey::{Answer, Passkey, Site};

/// 무엇에 대한 답인가.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum What {
    Approve,
    Unlock,
}

/// 할 확인 하나. 견줄 값은 이 PC 가 스스로 만든 것이고, 폰이 보낸 것은 답뿐이다.
#[must_use = "확인하지 않으면 그 물음은 답을 기다린 채로 남는다"]
pub struct Check {
    pub(super) what: What,
    /// 맡긴 연결.
    pub(super) conn: [u8; 32],
    pub(super) n: [u8; 32],
    /// 만들지 못했으면 틀린 것으로 끝난다.
    pub(super) challenge: Option<[u8; 32]>,
    pub(super) answer: Answer,
    pub(super) passkey: Passkey,
    pub(super) site: Site,
}

impl fmt::Debug for Check {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Check(..)")
    }
}

/// 확인을 마쳤다. 만드는 길은 [`Check::run`] 하나다.
#[must_use = "돌려주지 않으면 그 물음은 답을 기다린 채로 남는다"]
#[derive(Debug)]
pub struct Checked {
    pub(super) what: What,
    pub(super) conn: [u8; 32],
    pub(super) n: [u8; 32],
    pub(super) good: bool,
}

impl Check {
    /// 확인한다. 맞든 틀리든 결과를 [`super::Approvals::checked`] 에 돌려주어야 한다.
    pub fn run(self) -> Checked {
        let good = self.challenge.is_some_and(|c| {
            let got = self.passkey.verify(&self.site, &c, &self.answer);
            got.is_ok()
        });
        Checked {
            what: self.what,
            conn: self.conn,
            n: self.n,
            good,
        }
    }
}
