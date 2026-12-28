//! 열린 대화를 읽는 손잡이 — 조율 스레드가 엔진에서 받아 화면의 읽기에 쓴다. 엔진의 줄([`crate::agent::Engine`] 의 명령)을 거치지 않으므로 질문이
//! 도는 동안에도 답한다. 바꾸는 일은 여기에 두지 않는다.

use std::future::Future;
use std::sync::Arc;

use omk_desk::desk;
use tokio::runtime::Handle;

use crate::chat::work::Works;
use crate::l10n::Strings;

#[derive(Clone)]
pub struct Look {
    pub desk: desk::Look,
    pub strings: Strings,
    /// 도구가 남긴 내용.
    pub works: Arc<Works>,
    /// 읽는 일이 도는 곳 — 엔진의 런타임이다. 엔진이 끝나면 읽기도 끝난다.
    on: Handle,
}

/// 읽다가 그만둔 까닭.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// 엔진이 끝났다.
    Closed,
    /// 읽다가 패닉했다. 자리는 훅이 찍었다.
    Panicked,
}

impl Look {
    pub fn new(desk: desk::Look, strings: Strings, on: Handle) -> Look {
        Look {
            desk,
            strings,
            works: Arc::default(),
            on,
        }
    }

    /// 읽기 하나를 돌린다. 패닉해도 대화에는 닿지 않는다.
    pub async fn run<T, F>(self, read: impl FnOnce(Look) -> F) -> Result<T, Lost>
    where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
    {
        let on = self.on.clone();
        on.spawn(read(self)).await.map_err(|e| match e.is_panic() {
            true => Lost::Panicked,
            false => Lost::Closed,
        })
    }
}
