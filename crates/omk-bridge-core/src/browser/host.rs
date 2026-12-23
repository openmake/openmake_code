//! 브라우저가 기대는 바깥 — 환경 값(`BrowserEnv`)과 Chrome 기동(`BrowserHost`).
//!
//! 코어는 환경 변수를 읽지 않는다(PR-1.2 D-18·1.3 D-33 과 같은 규칙) — 호스트(PR-1.7 헬퍼)가 `BrowserEnv::from_env` 로 채워 준다.
//! 디버깅 연결은 띄운 프로세스와 잇는 파이프뿐이다 — 주소로 붙는 길이 타입에 없다(보안 점검 F-1). 테스트는 `BrowserHost` 를
//! 가짜(메모리 duplex)로 바꿔 끼운다.

use std::future::Future;
use std::pin::Pin;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::Child;

use super::cdp::{CdpClient, Events};
use super::chrome;
use super::constants::{
    BROWSER_ACTION_TIMEOUT_MS, BROWSER_DOWNLOAD_WAIT_MS, BROWSER_UPLOAD_MAX_FILE_BYTES,
};
use crate::timed_fs::ms_from_env;

/// CDP 연결 — 읽고 쓰는 바이트 스트림이면 된다(실제는 Chrome 과 잇는 파이프 둘, 테스트는 duplex).
pub trait CdpIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> CdpIo for T {}
pub type BoxIo = Box<dyn CdpIo>;
pub type HostFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 브라우저 실행 환경 — TS 가 `process.env`·`process.platform` 에서 읽던 값.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserEnv {
    /// `process.platform` 글자(`darwin`·`win32`·그 밖)
    pub platform: String,
    /// `HOME || USERPROFILE || ''`
    pub home: String,
    /// `OMK_BRIDGE_CHROME` — 비어 있지 않으면 그 파일만 본다
    pub chrome_override: Option<String>,
    /// win32 후보의 뿌리 — `PROGRAMFILES`·`PROGRAMFILES(X86)`·`LOCALAPPDATA` 중 비어 있지 않은 것(이 순서)
    pub program_dirs: Vec<String>,
    /// `OMK_BRIDGE_BROWSER_HEADLESS === '1'`
    pub headless: bool,
    pub action_timeout_ms: u64,
    pub extract_ready_ms: u64,
    pub download_wait_ms: u64,
    pub upload_max_file_bytes: u64,
}

/// win32 후보의 뿌리 환경 이름(TS `chrome.ts` 순서).
const PROGRAM_DIR_VARS: [&str; 3] = ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"];

impl BrowserEnv {
    /// 환경 값으로 채운다 — 이름·기본값은 TS `constants.ts`·`chrome.ts` 와 같다(fixture `browser-constants/env`).
    /// 수가 아닌 시간·크기 값은 기본값(D-81-6 — TS 는 NaN). `extract_ready_ms` 의 기본값은 `action_timeout_ms` 다.
    pub fn from_env(
        lookup: &dyn Fn(&str) -> Option<String>,
        platform: &str,
        home: &str,
    ) -> BrowserEnv {
        let non_empty = |k: &str| lookup(k).filter(|v| !v.is_empty());
        let action_timeout_ms = ms_from_env(
            lookup("OMK_BRIDGE_BROWSER_TIMEOUT_MS").as_deref(),
            BROWSER_ACTION_TIMEOUT_MS,
        );
        BrowserEnv {
            platform: platform.to_owned(),
            home: home.to_owned(),
            chrome_override: non_empty("OMK_BRIDGE_CHROME"),
            program_dirs: PROGRAM_DIR_VARS
                .iter()
                .filter_map(|k| non_empty(k))
                .collect(),
            headless: lookup("OMK_BRIDGE_BROWSER_HEADLESS").as_deref() == Some("1"),
            action_timeout_ms,
            extract_ready_ms: ms_from_env(
                lookup("OMK_BRIDGE_BROWSER_EXTRACT_READY_MS").as_deref(),
                action_timeout_ms,
            ),
            download_wait_ms: ms_from_env(
                lookup("OMK_BRIDGE_BROWSER_DOWNLOAD_WAIT_MS").as_deref(),
                BROWSER_DOWNLOAD_WAIT_MS,
            ),
            upload_max_file_bytes: ms_from_env(
                lookup("OMK_BRIDGE_UPLOAD_MAX_FILE_BYTES").as_deref(),
                BROWSER_UPLOAD_MAX_FILE_BYTES,
            ),
        }
    }
}

/// 띄운 Chrome — `child` 는 이 호출이 띄운 프로세스(정리할 때 끈다). 가짜 호스트는 없을 수 있다.
pub struct Launched {
    /// 준비를 확인한 연결과 그 이벤트
    pub cdp: CdpClient,
    pub events: Events,
    pub child: Option<Child>,
}

/// 기동 — 실제는 [`ChromeHost`], 테스트는 가짜.
pub trait BrowserHost: Send + Sync {
    /// 전용 프로필로 Chrome 을 띄우고 파이프로 첫 답이 올 때까지 기다린다. 이 future 를 버리면 띄우던 것도 꺼진다.
    fn launch<'a>(
        &'a self,
        profile_dir: &'a str,
        env: &'a BrowserEnv,
    ) -> HostFut<'a, Result<Launched, String>>;
}

/// 실제 호스트 — 설치된 Chrome.
pub struct ChromeHost;

impl BrowserHost for ChromeHost {
    fn launch<'a>(
        &'a self,
        profile_dir: &'a str,
        env: &'a BrowserEnv,
    ) -> HostFut<'a, Result<Launched, String>> {
        Box::pin(chrome::launch_chrome(profile_dir, env))
    }
}
