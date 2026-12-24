//! 명령이 함께 쓰는 값 — 홈·설정 폴더(`~/.openmake`)·PC id, 그리고 끝내는 방법.

use std::path::PathBuf;

use omk_api::ApiError;
use omk_bridge_conn::device_id::{DeviceIdentity, node_realpath_sync};
use omk_bridge_core::{node_error, node_path};

use crate::config::{self, Config};
use crate::{api, insecure_http, out};

/// 명령을 끝내는 까닭.
pub(crate) enum Stop {
    /// 이미 알렸다 — 종료 코드만.
    Exit(u8),
    /// `오류: …` 로 알리고 1(Node 판의 `main().catch`).
    Error(String),
}

impl From<String> for Stop {
    fn from(m: String) -> Stop {
        Stop::Error(m)
    }
}

impl From<ApiError> for Stop {
    fn from(e: ApiError) -> Stop {
        Stop::Error(api::reason(&e))
    }
}

/// 문구를 stderr 로 내고 1 로 끝낸다.
pub(crate) fn fail(line: &str) -> Stop {
    out::err(line);
    Stop::Exit(1)
}

pub(crate) struct Context {
    pub(crate) home: String,
    /// `~/.openmake` — Windows 도 `%USERPROFILE%\.openmake`(Node `os.homedir()`).
    pub(crate) dir: PathBuf,
    /// 이 PC 밖의 `http://` 서버를 사용자가 이번 실행에 허용했는가.
    pub(crate) insecure_http: bool,
}

impl Context {
    pub(crate) fn new(insecure_http: bool) -> Result<Context, Stop> {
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

    pub(crate) fn require_config(&self) -> Result<Config, Stop> {
        let cfg = config::load(&self.dir)
            .ok_or_else(|| fail("먼저 `openmake-code login` 을 실행하세요."))?;
        self.refuse_insecure_http(&cfg.server_url)?;
        Ok(cfg)
    }

    /// 암호화 없는 원격 주소면 이유를 알리고 끝낸다.
    pub(crate) fn refuse_insecure_http(&self, server_url: &str) -> Result<(), Stop> {
        match insecure_http::refusal(server_url, self.insecure_http) {
            Some(why) => Err(fail(&format!("\x1b[31m{why}\x1b[0m"))),
            None => Ok(()),
        }
    }

    /// PC 고정 id — 없으면 만든다. 서버에 hostId 로 보내고 폴더별 deviceId 의 앞부분이 된다.
    pub(crate) fn identity(&self) -> Result<DeviceIdentity, String> {
        config::ensure_host_id(&self.dir, || {})?;
        DeviceIdentity::load_or_create(&self.dir)
    }

    /// 폴더별 deviceId — `<hostId>-r-<sha256(폴더 realpath) 앞 12자>`. 같은 폴더는 심링크로 와도 같은 id.
    pub(crate) fn device_id_for(&self, folder: &str) -> Result<String, String> {
        let real = realpath(folder)?;
        Ok(self.identity()?.root_device_id(&real))
    }
}

pub(crate) fn realpath(folder: &str) -> Result<String, String> {
    node_realpath_sync(folder).map_err(|_| format!("폴더가 존재하지 않습니다: {folder}"))
}

/// `process.cwd()`.
pub(crate) fn cwd() -> Result<String, String> {
    std::env::current_dir()
        .map(|d| d.to_string_lossy().into_owned())
        .map_err(|e| node_error::format(&e, "uv_cwd", None))
}

/// `path.resolve(dir)`.
pub(crate) fn resolve(dir: &str) -> Result<String, String> {
    Ok(node_path::resolve(&cwd()?, dir))
}
