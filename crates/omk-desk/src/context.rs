//! 붙이는 코드가 함께 쓰는 값 — 홈·설정 폴더(`~/.openmake`)·PC id, 그리고 끝내는 까닭.

use std::path::PathBuf;

use omk_api::ApiError;
use omk_bridge_conn::device_id::{DeviceIdentity, node_realpath_sync};

use crate::front::Said;
use crate::{api, config};

/// 명령을 끝내는 까닭.
pub enum Stop {
    /// 이미 알렸다 — 종료 코드만.
    Exit(u8),
    /// `오류: …` 로 알리고 1(Node 판의 `main().catch`).
    Error(String),
    /// [`Stop::Error`] 와 같다. 글에 터미널에서만 맞는 말이 들어, 다른 화면은 이름을 보고 제 문구를 쓴다.
    Named(Said),
}

impl From<String> for Stop {
    fn from(m: String) -> Stop {
        Stop::Error(m)
    }
}

impl From<Said> for Stop {
    fn from(said: Said) -> Stop {
        Stop::Named(said)
    }
}

impl From<ApiError> for Stop {
    fn from(e: ApiError) -> Stop {
        Stop::Error(api::reason(&e))
    }
}

pub struct Context {
    pub home: String,
    /// `~/.openmake` — Windows 도 `%USERPROFILE%\.openmake`(Node `os.homedir()`).
    pub dir: PathBuf,
    /// 이 PC 밖의 `http://` 서버를 사용자가 이번 실행에 허용했는가.
    pub insecure_http: bool,
}

impl Context {
    /// 보일 경로 — 홈은 `~` 로 줄인다.
    pub fn short(&self, path: &str) -> String {
        match path.strip_prefix(&self.home) {
            Some("") => "~".to_owned(),
            Some(rest) if rest.starts_with(std::path::is_separator) => format!("~{rest}"),
            _ => path.to_owned(),
        }
    }

    pub fn new(insecure_http: bool) -> Result<Context, Stop> {
        let home = std::env::home_dir()
            .and_then(|h| h.to_str().map(str::to_owned))
            .ok_or_else(|| "홈 폴더를 찾지 못했습니다".to_owned())?;
        let dir = PathBuf::from(&home).join(config::DIR_NAME);
        Ok(Context {
            home,
            dir,
            insecure_http,
        })
    }

    /// PC 고정 id — 없으면 만든다. 서버에 hostId 로 보내고 폴더별 deviceId 의 앞부분이 된다.
    pub fn identity(&self) -> Result<DeviceIdentity, String> {
        config::ensure_host_id(&self.dir, || {})?;
        DeviceIdentity::load_or_create(&self.dir)
    }

    /// 폴더별 deviceId — `<hostId>-r-<sha256(폴더 realpath) 앞 12자>`. 같은 폴더는 심링크로 와도 같은 id.
    pub fn device_id_for(&self, folder: &str) -> Result<String, String> {
        let real = realpath(folder)?;
        Ok(self.identity()?.root_device_id(&real))
    }
}

pub fn realpath(folder: &str) -> Result<String, String> {
    node_realpath_sync(folder).map_err(|_| format!("폴더가 존재하지 않습니다: {folder}"))
}
