//! 열린 대화를 읽는 손잡이 — 조율 스레드가 엔진에서 받아 화면의 읽기에 쓴다. 엔진의 줄([`crate::agent::Engine`] 의 명령)을 거치지 않으므로 질문이
//! 도는 동안에도 답한다. 바꾸는 일은 여기에 두지 않는다.

use std::future::{Future, pending};
use std::panic::resume_unwind;
use std::sync::{Arc, Mutex};

use omk_desk::desk;
use tokio::runtime::Handle;
use tokio::task::{JoinError, JoinHandle, spawn_blocking};

use crate::chat::work::Works;
use crate::l10n::Strings;

#[derive(Clone)]
pub struct Look {
    pub desk: desk::Look,
    pub strings: Strings,
    /// 도구가 남긴 내용.
    pub works: Arc<Works>,
    /// 화면에 알린 가지. 대화마다 하나다.
    pub(crate) branch: Arc<Mutex<Option<String>>>,
    /// 읽는 일이 도는 곳 — 엔진의 런타임이다. 엔진이 끝나면 읽기도 끝난다.
    on: Handle,
}

/// 오래 걸릴 수 있는 셈을 엔진의 일꾼 밖에서 한다 — 그동안에도 답이 흘러온다. 패닉은 부른 쪽의 것이 된다.
pub(crate) async fn aside<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    match spawn_blocking(f).await.map_err(JoinError::try_into_panic) {
        Ok(v) => v,
        Err(Ok(panic)) => resume_unwind(panic),
        // 엔진이 끝나고 있다. 부른 일도 함께 버려진다.
        Err(Err(_)) => pending().await,
    }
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
            branch: Arc::default(),
            on,
        }
    }

    /// 읽기 하나를 돌린다. 패닉해도 대화에는 닿지 않는다.
    pub async fn run<T, F>(self, read: impl FnOnce(Look) -> F) -> Result<T, Lost>
    where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
    {
        self.start(read).await.map_err(|e| match e.is_panic() {
            true => Lost::Panicked,
            false => Lost::Closed,
        })
    }

    /// 기다리지 않고 돌린다.
    pub(crate) fn start<T, F>(self, read: impl FnOnce(Look) -> F) -> JoinHandle<T>
    where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
    {
        let on = self.on.clone();
        on.spawn(read(self))
    }
}
