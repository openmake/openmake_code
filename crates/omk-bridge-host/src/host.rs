//! 호스트 값(D-99) — 코어는 환경을 읽지 않는다. 호스트가 기동 때 한 번 읽어 코어에 넘긴다. 이름·기본값은 TS 와 같은 표.

use std::path::PathBuf;
use std::time::Duration;

use omk_bridge_conn::device_id::DeviceIdentity;
use omk_bridge_core::browser::host::BrowserEnv;
use omk_bridge_core::constants::EXEC_TIMEOUT_MS;
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions, TaskEndHook, ToolTimeouts};
use omk_bridge_core::exec::{ConfirmFn, ExecHost, auto_approve_from_env};
use omk_bridge_core::platform::Platform;
use omk_bridge_core::sandbox::sandbox_enabled;
use omk_bridge_core::server_sandbox::ServerSandbox;
use omk_bridge_core::timed_fs::{fs_timeout_from_env, ms_from_env};

/// 키를 환경으로 받던 개발용 폴백의 이름 — 옮기지 않는다. 있으면 기동하지 않는다(D-95).
pub const API_KEY_ENV: &str = "OMK_COMPANION_API_KEY";
/// 앱 설정 "브라우저 사용 허용".
pub const BROWSER_ENV: &str = "OMK_COMPANION_BROWSER";
/// 호스트 이름 조회 한도 — 넘으면 `localhost`.
pub const HOSTNAME_TIMEOUT_MS: u64 = 2000;
const SANDBOX_ENV: &str = "OMK_BRIDGE_SANDBOX";
#[cfg(not(windows))]
const HOSTNAME_BIN: &str = "/bin/hostname";
const HOSTNAME_FALLBACK: &str = "localhost";
/// Windows 지원 폴더 이름 — Electron 앱의 `app.getPath('userData')` 의 마지막 구간. 포장된 `package.json` 에 `productName` 이 없어
/// `name` 이 쓰인다(설치 파일의 `productName` "OpenMake Companion" 이 아니다 — 0.1.11 을 깔아 확인했다).
#[cfg(windows)]
pub const WINDOWS_APP_DIR: &str = "openmake-companion-desktop";

#[cfg(target_os = "macos")]
const PLATFORM: (Platform, &str) = (Platform::Darwin, "darwin");
#[cfg(windows)]
const PLATFORM: (Platform, &str) = (Platform::Win32, "win32");
#[cfg(not(any(target_os = "macos", windows)))]
const PLATFORM: (Platform, &str) = (Platform::Linux, "linux");

/// 이 호스트가 도는 OS.
pub fn platform() -> Platform {
    PLATFORM.0
}

fn var(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

/// `<홈>/Library/Application Support/OpenMakeCompanion` — Node 헬퍼와 같은 자리(같은 device-id·브라우저 프로필).
#[cfg(not(windows))]
pub fn support_dir(home: &str) -> PathBuf {
    PathBuf::from(home)
        .join("Library")
        .join("Application Support")
        .join("OpenMakeCompanion")
}

/// `<홈>\AppData\Roaming\openmake-companion-desktop` — Windows Electron 앱의 `app.getPath('userData')`(`%APPDATA%` + `name`)와
/// 같은 자리(같은 device-id·브라우저 프로필). `%APPDATA%` 의 기본값(홈 아래 `AppData\Roaming`)으로 만든다 — 시험이 넘기는
/// 임시 홈 밖으로 나가지 않게 환경은 읽지 않는다(폴더 리디렉션으로 `%APPDATA%` 를 옮긴 PC 는 자리가 달라진다).
#[cfg(windows)]
pub fn support_dir(home: &str) -> PathBuf {
    PathBuf::from(home)
        .join("AppData")
        .join("Roaming")
        .join(WINDOWS_APP_DIR)
}

/// 호스트 이름을 내는 실행 파일 — Windows 는 `%SystemRoot%\System32\hostname.exe`(Node `os.hostname()` 과 같은 `gethostname`).
#[cfg(not(windows))]
fn hostname_command() -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(HOSTNAME_BIN);
    cmd.env_clear();
    cmd
}

/// 호스트 이름을 내는 실행 파일 — Windows 는 `%SystemRoot%\System32\hostname.exe`(Node `os.hostname()` 과 같은 `gethostname`).
/// Winsock 이 `SystemRoot` 를 읽으므로 환경은 그것 하나만 남긴다.
#[cfg(windows)]
fn hostname_command() -> tokio::process::Command {
    let root = var("SystemRoot")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "C:\\Windows".to_owned());
    let mut cmd =
        tokio::process::Command::new(PathBuf::from(&root).join("System32").join("hostname.exe"));
    cmd.env_clear().env("SystemRoot", root);
    cmd
}

/// 홈을 찾고 지원 폴더를 만든다. 실패는 기동 실패(`None` — 호출부가 고정 문구로 끝낸다).
pub fn prepare_support_dir() -> Option<(String, PathBuf)> {
    let home = std::env::home_dir()?.to_str()?.to_owned();
    let dir = support_dir(&home);
    std::fs::create_dir_all(&dir).ok()?;
    Some((home, dir))
}

/// 기동 때 한 번 — `/bin/hostname` 자식(환경 없이, 절대경로)의 출력. 실패·시간 초과는 `localhost`.
/// `libc::gethostname` 은 `unsafe`, 호스트 이름 크레이트는 새 패키지라 쓰지 않는다(D-107).
pub async fn hostname() -> String {
    let mut cmd = hostname_command();
    cmd.stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_millis(HOSTNAME_TIMEOUT_MS), cmd.output()).await;
    match out {
        Ok(Ok(o)) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_owned();
            if s.is_empty() {
                HOSTNAME_FALLBACK.to_owned()
            } else {
                s
            }
        }
        _ => HOSTNAME_FALLBACK.to_owned(),
    }
}

/// 루트마다 코어를 조립할 값.
pub struct Host {
    pub home: String,
    pub support_dir: String,
    pub identity: DeviceIdentity,
    env: Vec<(String, String)>,
    platform: Platform,
    pub sandbox_enabled: bool,
    auto_approve_all: bool,
    fs_timeout_ms: u64,
    tool_timeouts: ToolTimeouts,
    /// 사용자가 이 서버에 암호화 없이(http) 붙는 것을 허용했다 — 기본은 거절([`omk_bridge_conn::connection::ConnectionOptions`]).
    pub allow_insecure_http: bool,
    /// 켜졌을 때만 — (전용 프로필 폴더, 브라우저 환경)
    browser: Option<(String, BrowserEnv)>,
}

/// 프로세스 환경 전체(UTF-8 인 것만) — exec·도구 자식 환경의 원본(코어가 허용 목록으로 거른다).
pub fn env_snapshot() -> Vec<(String, String)> {
    std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect()
}

/// 환경 `OMK_COMPANION_BROWSER=1` — 헬퍼(사이드카)가 앱 설정 "브라우저 사용 허용" 을 받는 길.
pub fn browser_from_env() -> bool {
    var(BROWSER_ENV).as_deref() == Some("1")
}

impl Host {
    /// `OMK_BRIDGE_*` 시간 제한·샌드박스·자동 승인과 브라우저 환경은 프로세스 환경에서 읽는다(헬퍼는 앱 환경을 물려받았다 —
    /// FFI 도 같은 값). `env` 는 exec 자식 환경의 원본, `browser_enabled` 는 앱 설정.
    pub fn new(
        home: String,
        support: &std::path::Path,
        identity: DeviceIdentity,
        browser_enabled: bool,
        env: Vec<(String, String)>,
    ) -> Host {
        let support_dir = support.to_string_lossy().into_owned();
        let (platform, platform_name) = PLATFORM;
        let browser = browser_enabled.then(|| {
            let profile = support
                .join("browser-profile")
                .to_string_lossy()
                .into_owned();
            (profile, BrowserEnv::from_env(&var, platform_name, &home))
        });
        Host {
            env,
            platform,
            sandbox_enabled: sandbox_enabled(platform, var(SANDBOX_ENV).as_deref()),
            auto_approve_all: auto_approve_from_env(var("OMK_BRIDGE_AUTO_APPROVE").as_deref()),
            fs_timeout_ms: fs_timeout_from_env(var("OMK_BRIDGE_FS_TIMEOUT_MS").as_deref()),
            tool_timeouts: ToolTimeouts {
                code_nav_ms: ms_from_env(var("OMK_BRIDGE_CODE_NAV_TIMEOUT_MS").as_deref(), 15_000),
                diag_ms: ms_from_env(var("OMK_BRIDGE_DIAG_TIMEOUT_MS").as_deref(), 15_000),
            },
            allow_insecure_http: false,
            browser,
            home,
            support_dir,
            identity,
        }
    }

    /// 자동 승인을 환경이 아니라 부르는 쪽이 정한다 — 앱은 물려받은 환경 변수로 묻지 않고 실행하지 않는다.
    pub fn with_auto_approve(mut self, on: bool) -> Host {
        self.auto_approve_all = on;
        self
    }

    /// 셸 명령을 가둘지를 환경이 아니라 부르는 쪽이 정한다. macOS 와 Linux 에서만 뜻이 있다 — Windows 에는 가둘 방법이 없다.
    pub fn with_sandbox(mut self, on: bool) -> Host {
        let off = (!on).then_some("0");
        self.sandbox_enabled = sandbox_enabled(self.platform, off);
        // Linux 의 bwrap 은 코어가 이 표에서 본다.
        self.env
            .retain(|(k, v)| k != SANDBOX_ENV || (v == "0") == off.is_some());
        if off.is_some() && !self.env.iter().any(|(k, _)| k == SANDBOX_ENV) {
            self.env.push((SANDBOX_ENV.to_owned(), "0".to_owned()));
        }
        self
    }

    /// 이 폴더에서 일하는 상주 서버(MCP)를 가둘 샌드박스 — 샌드박스가 없는 OS 이거나 껐거나 Linux 에서 bwrap 이 돌지 않으면 `None`.
    /// `folder` 는 realpath 여야 한다.
    pub async fn server_sandbox(&self, folder: &str) -> Result<Option<ServerSandbox>, String> {
        if !self.sandbox_enabled && self.platform != Platform::Linux {
            return Ok(None);
        }
        let (home, base) = (&self.home, &self.support_dir);
        ServerSandbox::detect(
            folder,
            &self.env,
            self.platform,
            home,
            base,
            self.fs_timeout_ms,
        )
        .await
    }

    /// 루트 하나의 코어 — exec 호스트·도구 시간 제한·(켜졌으면) 브라우저를 얹는다. 실패는 코어의 realpath 오류 문구.
    pub fn build_core(
        &self,
        folder: &str,
        confirm: ConfirmFn,
        on_auto_approve_change: Box<dyn Fn() + Send + Sync>,
        on_task_end: TaskEndHook,
    ) -> Result<BridgeCore, String> {
        let core = BridgeCore::new(BridgeCoreOptions {
            folder: folder.to_owned(),
            fs_timeout_ms: self.fs_timeout_ms,
            on_task_end: Some(on_task_end),
        })?
        .with_exec_host(ExecHost {
            confirm,
            env: self.env.clone(),
            home: self.home.clone(),
            platform: self.platform,
            sandbox_enabled: self.sandbox_enabled,
            sandbox_profile_dir: self.support_dir.clone(),
            auto_approve_all: self.auto_approve_all,
            on_auto_approve_change: Some(on_auto_approve_change),
            exec_timeout_ms: EXEC_TIMEOUT_MS,
        })
        .with_tool_timeouts(self.tool_timeouts);
        Ok(match &self.browser {
            Some((profile, env)) => core.with_browser_profile(profile.clone(), env.clone()),
            None => core,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use omk_bridge_conn::device_id::DeviceIdentity;
    use omk_bridge_core::exec_env::build_exec_env;

    use super::{API_KEY_ENV, Host, Platform, SANDBOX_ENV};

    /// PR-3.2 D-229 ① — 호스트 환경에 키 이름이 있어도 exec 자식 환경(코어 허용 목록)에는 없다.
    #[test]
    fn api_key_env_never_reaches_exec_children() {
        let tmp = std::env::temp_dir().join(format!("omk-host-env-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let identity = DeviceIdentity::load_or_create(&tmp).unwrap();
        // 허용 목록에 있는 이름 하나는 넘어간다 — macOS 는 `HOME`, Windows 는 `USERPROFILE`.
        let kept = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let env = vec![
            (API_KEY_ENV.to_owned(), "omk_live_synthetic".to_owned()),
            (kept.to_owned(), "/tmp".to_owned()),
            ("LANG".to_owned(), "ko_KR.UTF-8".to_owned()),
        ];
        let host = Host::new("/tmp".into(), &tmp, identity, false, env);
        let child = build_exec_env(host.env.clone(), "/usr/bin:/bin", host.platform, &[]);
        assert!(child.contains_key(kept), "{child:?}");
        assert!(!child.contains_key(API_KEY_ENV), "{child:?}");
        assert!(
            !child.values().any(|v| v.contains("omk_live_")),
            "{child:?}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 부르는 쪽이 정한 값이 환경에서 읽은 값을 이긴다 — 어느 쪽으로든.
    #[test]
    fn the_caller_decides_auto_approval() {
        let tmp = std::env::temp_dir().join(format!("omk-host-auto-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let identity = DeviceIdentity::load_or_create(&tmp).unwrap();
        let mut host = Host::new("/tmp".into(), &tmp, identity, false, Vec::new());
        for (from_env, asked) in [(true, false), (false, true)] {
            host.auto_approve_all = from_env;
            host = host.with_auto_approve(asked);
            assert_eq!(host.auto_approve_all, asked);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 부르는 쪽이 정한 값이 물려받은 환경을 이긴다 — macOS 는 호스트의 값으로, Linux 는 코어에 넘기는 표로 가른다.
    #[test]
    fn the_caller_decides_the_sandbox() {
        let tmp = std::env::temp_dir().join(format!("omk-host-box-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let off = (SANDBOX_ENV.to_owned(), "0".to_owned());
        for from_env in [
            vec![],
            vec![off.clone()],
            vec![(off.0.clone(), "1".to_owned())],
        ] {
            for asked in [true, false] {
                let identity = DeviceIdentity::load_or_create(&tmp).unwrap();
                let host = Host::new("/tmp".into(), &tmp, identity, false, from_env.clone());
                let host = host.with_sandbox(asked);
                assert_eq!(host.env.contains(&off), !asked, "{from_env:?}");
                assert!(host.env.len() <= 1, "{:?}", host.env);
                assert_eq!(
                    host.sandbox_enabled,
                    asked && host.platform == Platform::Darwin
                );
            }
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
