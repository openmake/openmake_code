//! 정체성 — 이름·번들 ID·보관함 항목·지원 폴더. 글자는 이 파일에만 둔다. 0.7.2(macOS)와 Electron 앱(Windows)의 자리를 그대로 쓴다.

use std::path::PathBuf;

use omk_bridge_host::host::support_dir;

/// dmg 안 `<이름>.app` 과 실행 파일 이름.
pub const APP_NAME: &str = "OpenMake Code";
/// 번들 ID = 설정 도메인(UserDefaults) = 보관함 서비스.
pub const BUNDLE_ID: &str = "cc.openmake.code";
/// 보관함 항목의 계정 칸.
pub const KEY_ACCOUNT: &str = "api-key";
/// 0.4.x 앱(OpenMake Companion) — 첫 실행 이전에만 쓴다.
pub const LEGACY_BUNDLE_ID: &str = "cc.openmake.companion";
pub const LEGACY_APP_NAME: &str = "OpenMake Companion";
/// 설정의 서버 주소를 비워 두면 쓰는 주소.
pub const DEFAULT_SERVER: &str = "http://localhost:52416";
/// 공개 릴리스가 있는 저장소. 서버 없이 쓰는 앱이 새 판을 묻고 받는 곳이다([`crate::update::Releases`]).
pub const REPOSITORY: &str = "https://github.com/openmake/openmake_code";

/// 업데이트 서명을 보는 공개 키(Ed25519, 16진 64자). 비어 있으면 서명을 요구하지 않고, 하나라도 있으면 그중 하나로 서명한 업데이트만 받는다.
/// 키를 바꾸는 동안에는 옛 키와 새 키를 함께 둔다. 넣고 바꾸는 절차는 `docs/releasing.md` "업데이트 서명". `tools/release.mjs` 도 이 줄을 읽는다.
pub const UPDATE_PUBLIC_KEYS: &[&str] =
    &["d71ceb497d2c9d3d47647056ac0c73b8fb6a13879e30be6a32e71319cc4eca95"];

/// 실기 확인·연기 시험용 격리 — 이 환경 변수가 있는 폴더를 가리키면 그 폴더를 홈으로 삼고(지원 폴더·잠금·deviceId) 설정 도메인과 보관함
/// 항목에 꼬리표를 붙인다. 깔려 있는 앱의 설정·키를 읽지도 쓰지도 않는다.
pub const ISOLATED_HOME_ENV: &str = "OMK_COMPANION_ISOLATED_HOME";
const ISOLATED_SUFFIX: &str = ".isolated";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// 지원 폴더를 만드는 홈.
    pub home: String,
    /// 보관함 서비스이자 설정 도메인의 이름([`Identity::settings_domain`]).
    pub service: String,
    pub legacy_service: String,
    pub isolated: bool,
}

impl Identity {
    /// `isolated` 는 [`ISOLATED_HOME_ENV`] 의 값. 홈을 모르면 `None`.
    pub fn new(isolated: Option<&str>, home: Option<PathBuf>) -> Option<Identity> {
        if let Some(dir) = isolated.filter(|d| std::path::Path::new(d).is_absolute()) {
            return Some(Identity {
                home: dir.to_owned(),
                service: format!("{BUNDLE_ID}{ISOLATED_SUFFIX}"),
                legacy_service: format!("{LEGACY_BUNDLE_ID}{ISOLATED_SUFFIX}"),
                isolated: true,
            });
        }
        Some(Identity {
            home: home?.to_str()?.to_owned(),
            service: BUNDLE_ID.to_owned(),
            legacy_service: LEGACY_BUNDLE_ID.to_owned(),
            isolated: false,
        })
    }

    pub fn from_env() -> Option<Identity> {
        Identity::new(
            std::env::var(ISOLATED_HOME_ENV).ok().as_deref(),
            std::env::home_dir(),
        )
    }

    pub fn support_dir(&self) -> PathBuf {
        support_dir(&self.home)
    }

    /// macOS 의 설정 도메인(`defaults` 의 첫 인자).
    pub fn settings_domain(&self) -> String {
        self.domain(&self.service)
    }

    pub fn legacy_settings_domain(&self) -> String {
        self.domain(&self.legacy_service)
    }

    /// 격리 실행은 이름 대신 격리 홈 안의 파일을 준다 — `defaults` 는 HOME 을 옮겨도 이름만 받으면 사용자의 설정에 쓴다.
    fn domain(&self, service: &str) -> String {
        if self.isolated {
            format!("{}/Library/Preferences/{service}", self.home)
        } else {
            service.to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::Identity;

    #[test]
    fn isolation_changes_every_place_the_app_writes() {
        let abs = if cfg!(windows) { "C:\\t\\h" } else { "/t/h" };
        let real = Identity::new(None, Some("/Users/x".into())).unwrap();
        let iso = Identity::new(Some(abs), Some("/Users/x".into())).unwrap();
        assert_eq!(real.service, "cc.openmake.code");
        assert_eq!(real.legacy_service, "cc.openmake.companion");
        assert_eq!(real.settings_domain(), "cc.openmake.code");
        assert_eq!(real.legacy_settings_domain(), "cc.openmake.companion");
        assert_ne!(iso.service, real.service);
        assert_ne!(iso.legacy_service, real.legacy_service);
        for d in [iso.settings_domain(), iso.legacy_settings_domain()] {
            assert!(d.starts_with(abs) && d.ends_with(".isolated"), "{d}");
        }
        assert_ne!(iso.support_dir(), real.support_dir());
        assert!(iso.support_dir().starts_with(abs));
        // 상대 경로는 받지 않는다(작업 폴더에 따라 자리가 바뀐다).
        assert_eq!(
            Identity::new(Some("h"), Some("/Users/x".into())),
            Some(real)
        );
        assert_eq!(Identity::new(None, None), None);
    }
}
