//! 명령이 함께 쓰는 값과 끝내는 방법 — [`Context`] 는 `omk-desk` 의 것이고, 여기에는 터미널에 알리는 것과 현재 폴더가 있다.

use omk_bridge_core::{node_error, node_path};
pub(crate) use omk_desk::context::{Context, Stop, realpath};

use crate::config::{self, Config};
use crate::{insecure_http, out};

/// 문구를 stderr 로 내고 1 로 끝낸다.
pub(crate) fn fail(line: &str) -> Stop {
    out::err(line);
    Stop::Exit(1)
}

/// 로그인한 서버를 쓰는 명령이 먼저 부른다.
pub(crate) trait Login {
    fn require_config(&self) -> Result<Config, Stop>;
    /// 암호화 없는 원격 주소면 이유를 알리고 끝낸다.
    fn refuse_insecure_http(&self, server_url: &str) -> Result<(), Stop>;
}

impl Login for Context {
    fn require_config(&self) -> Result<Config, Stop> {
        let cfg = config::load(&self.dir)
            .ok_or_else(|| fail("먼저 `openmake-code login` 을 실행하세요."))?;
        self.refuse_insecure_http(&cfg.server_url)?;
        Ok(cfg)
    }

    fn refuse_insecure_http(&self, server_url: &str) -> Result<(), Stop> {
        match insecure_http::refusal(server_url, self.insecure_http) {
            Some(why) => Err(fail(&format!("\x1b[31m{why}\x1b[0m"))),
            None => Ok(()),
        }
    }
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
