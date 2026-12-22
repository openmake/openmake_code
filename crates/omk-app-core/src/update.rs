//! 자체 업데이트 — 서버의 `GET /api/desktop/latest` 에서 이 OS 의 블록을 읽어 새 판이면 묻고, 받은 파일의 sha256 이 맞을 때만 쓴다.
//! 0.7.2(macOS)·Electron 앱(Windows)과 같은 계약이다. 서명 없는 배포라 https(또는 이 PC)와 sha256 이 방어선이다.
//!
//! - macOS: 떨어져 도는 스크립트(`replace.sh`)가 앱이 끝난 뒤 dmg 안의 앱으로 바꿔 넣고 다시 연다. 실패하면 옛 앱으로 되돌린다.
//! - Windows: 받은 설치 프로그램을 띄우고 앱을 끝낸다.

use std::path::{Path, PathBuf};

use serde_json::Value;
use url::Url;

use crate::download::{self, Error};
use crate::key;
use crate::l10n::Text;

/// 매니페스트 응답 상한.
const MANIFEST_MAX: u64 = 1024 * 1024;
/// 설치 파일 상한.
const FILE_MAX: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
}

impl Os {
    pub const HERE: Os = if cfg!(windows) { Os::Windows } else { Os::Mac };

    /// (매니페스트 블록, 파일 이름 앞, 뒤). 서버의 이름 규칙(`desktop-update.ts`)과 같다.
    fn contract(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Os::Mac => ("macos", "OpenMake-Code-", ".dmg"),
            Os::Windows => ("windows", "OpenMake-Companion-Setup-", ".exe"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateBlock {
    pub version: String,
    pub file: String,
    /// 소문자 16진 64자.
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// 읽을 수 있는 블록이 없다.
    None,
    /// 새 판이 없다.
    Latest,
    Update(UpdateBlock),
}

/// `payload` 는 응답의 `data`.
pub fn decide(payload: Option<&Value>, current: &str, os: Os) -> Choice {
    match block(payload, os) {
        None => Choice::None,
        Some(b) if is_newer(&b.version, current) => Choice::Update(b),
        Some(_) => Choice::Latest,
    }
}

fn block(payload: Option<&Value>, os: Os) -> Option<UpdateBlock> {
    let (name, prefix, suffix) = os.contract();
    let b = payload?.get(name)?;
    let text = |k: &str| b.get(k).and_then(Value::as_str);
    let (version, file, sha256) = (text("version")?, text("file")?, text("sha256")?);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let middle = file.strip_prefix(prefix)?.strip_suffix(suffix)?;
    let ok = version.split('.').all(digits)
        && !middle.is_empty()
        && middle
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-')
        && sha256.len() == 64
        && sha256.bytes().all(|c| c.is_ascii_hexdigit());
    ok.then(|| UpdateBlock {
        version: version.to_owned(),
        file: file.to_owned(),
        sha256: sha256.to_ascii_lowercase(),
    })
}

/// 숫자 판 비교 — 모자란 자리는 0.
fn is_newer(a: &str, b: &str) -> bool {
    let parts = |s: &str| {
        let mut v: Vec<u64> = s.split('.').map(|p| p.parse().unwrap_or(0)).collect();
        while v.last() == Some(&0) {
            v.pop();
        }
        v
    };
    parts(a) > parts(b)
}

/// 업데이트를 받아도 되는 주소 — https, 또는 이 PC.
pub fn is_secure_origin(server: &str) -> bool {
    Url::parse(server).is_ok_and(|u| {
        u.scheme() == "https"
            || (u.scheme() == "http" && matches!(u.host_str(), Some("localhost" | "127.0.0.1")))
    })
}

/// 새 판이 있는지 묻는다.
pub async fn check(server: &str, current: &str, os: Os) -> Result<Choice, Text> {
    if !is_secure_origin(server) {
        return Err(Text::key(key!("update.insecure")));
    }
    let url = format!("{server}/api/desktop/latest");
    let body = match download::to_memory(&url, MANIFEST_MAX).await {
        Ok(b) => b,
        // 배포가 없는 서버는 404 로 답한다.
        Err(Error::Status(404)) => return Ok(Choice::None),
        Err(e) => return Err(why(e)),
    };
    let v: Value =
        serde_json::from_slice(&body).map_err(|_| Text::key(key!("tasks.err.decode")))?;
    Ok(decide(v.get("data"), current, os))
}

/// 받아서 sha256 을 맞춰 본다. 새로 만든 폴더 안의 파일을 돌려준다. 맞지 않으면 지운다.
pub async fn fetch(server: &str, b: &UpdateBlock, temp: &Path) -> Result<PathBuf, Text> {
    let dir = fresh_dir(temp).ok_or_else(|| Text::key(key!("update.launch")))?;
    let path = dir.join(&b.file);
    let url = format!("{server}/api/desktop/download/{}", b.file);
    let got = match download::to_file(&url, &path, FILE_MAX).await {
        Ok(sha) if sha == b.sha256 => return Ok(path),
        Ok(_) => Text::key(key!("update.checksum")),
        Err(e) => why(e),
    };
    let _ = std::fs::remove_dir_all(&dir);
    Err(got)
}

/// 이 사용자의 임시 폴더 아래 새 폴더 — 남이 미리 만들어 둔 자리는 쓰지 않는다.
fn fresh_dir(temp: &Path) -> Option<PathBuf> {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let dir = temp.join(format!(
        "openmake-code-update-{}-{}",
        t.as_nanos(),
        std::process::id()
    ));
    #[cfg(unix)]
    let made =
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&dir);
    // Windows 의 임시 폴더는 사용자 것이다(권한을 물려받는다).
    #[cfg(windows)]
    let made = std::fs::create_dir(&dir);
    made.ok()?;
    Some(dir)
}

fn why(e: Error) -> Text {
    match e {
        Error::Address => Text::key(key!("update.badBackend")),
        Error::Network => Text::key(key!("update.network")),
        Error::Status(s) => Text::with(key!("tasks.err.server"), s.to_string()),
        Error::TooLarge => Text::key(key!("update.badDownload")),
        Error::File => Text::key(key!("update.launch")),
    }
}

/// 바꿔 넣기 — macOS.
#[cfg(target_os = "macos")]
pub mod mac {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use crate::identity::APP_NAME;
    use crate::key;
    use crate::keys::Secret;
    use crate::l10n::Strings;
    use crate::spawn;

    /// 앱의 폴더가 아니라 받은 폴더에 써서 돌린다. 값은 모두 환경으로 받는다 — 본문에 경로를 끼워 넣지 않는다.
    const SCRIPT: &str = include_str!("replace.sh");
    /// launchd 가 띄운 앱의 기본값과 같다.
    const PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

    /// 실행 파일 경로 → 그 `.app`(번들 밖 실행이면 `None`).
    pub fn bundle(exe: &Path) -> Option<PathBuf> {
        let app = exe.parent()?.parent()?.parent()?;
        let inside = exe.parent()?.ends_with("Contents/MacOS");
        (inside && app.extension()? == "app").then(|| app.to_owned())
    }

    /// 앱이 놓인 폴더에 쓸 수 있는가 — 디스크 이미지에서 바로 연 경우 등은 거짓. 실제로 만들어 본다(권한 비트로는 읽기 전용 볼륨을 모른다).
    pub fn can_replace(app: &Path) -> bool {
        let Some(dir) = app.parent() else {
            return false;
        };
        let probe = dir.join(format!(".openmake-code-write-{}", std::process::id()));
        let ok = std::fs::create_dir(&probe).is_ok();
        let _ = std::fs::remove_dir(&probe);
        ok
    }

    pub struct Replace<'a> {
        pub app: &'a Path,
        pub dmg: &'a Path,
        /// 새 앱이 키를 받을 파이프([`crate::handoff`]).
        pub handoff: &'a Path,
        pub key: Option<&'a Secret>,
        pub strings: &'a Strings,
        /// 끝나기를 기다릴 앱.
        pub pid: u32,
    }

    /// 스크립트를 띄운다. 키는 인자·환경이 아니라 표준 입력으로만 준다(다른 프로세스가 읽을 수 있다).
    pub fn spawn_replace(r: &Replace<'_>) -> std::io::Result<()> {
        spawn_with(r, PATH).map(drop)
    }

    fn spawn_with(r: &Replace<'_>, path: &str) -> std::io::Result<std::process::Child> {
        let dir = r.dmg.parent().ok_or(std::io::ErrorKind::NotFound)?;
        let script = dir.join("replace.sh");
        std::fs::write(&script, SCRIPT)?;
        let msg = |k: &'static str| r.strings.get(k).to_owned();
        let mut cmd = Command::new("/bin/bash");
        cmd.arg(&script)
            .current_dir("/")
            .env("PATH", path)
            .env("OMK_APP", r.app)
            .env("OMK_APP_NAME", APP_NAME)
            .env("OMK_DMG", r.dmg)
            .env("OMK_DIR", dir)
            .env("OMK_LOG", dir.with_extension("log"))
            .env("OMK_PID", r.pid.to_string())
            // 경로는 비밀이 아니다.
            .env("OMK_KH", r.handoff)
            .env("OMK_UPD_FAIL_TITLE", msg(key!("update.script.failTitle")))
            .env("OMK_UPD_LOG", msg(key!("update.script.log")))
            .env("OMK_UPD_MOUNT", msg(key!("update.script.mount")))
            .env("OMK_UPD_NO_APP", msg(key!("update.script.noApp")))
            .env("OMK_UPD_COPY", msg(key!("update.script.copy")))
            .env("OMK_UPD_REPLACE", msg(key!("update.script.replace")))
            .env("OMK_UPD_ROLLBACK", msg(key!("update.script.rollback")))
            .env("OMK_UPD_REOPEN", msg(key!("update.script.reopen")))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        spawn::prepare(&mut cmd);
        let mut child = cmd.spawn()?;
        if let Some(mut pipe) = child.stdin.take() {
            let line = format!("{}\n", r.key.map_or("", Secret::expose));
            let _ = pipe.write_all(line.as_bytes());
        }
        Ok(child)
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used)]
        use std::path::{Path, PathBuf};
        use std::process::Command;

        use super::{Replace, bundle, can_replace, spawn_with};
        use crate::keys::Secret;
        use crate::l10n::{Lang, Strings};

        #[test]
        fn the_bundle_is_found_from_the_executable() {
            let app = "/Applications/OpenMake Code.app";
            assert_eq!(
                bundle(Path::new(&format!("{app}/Contents/MacOS/omk-app"))),
                Some(PathBuf::from(app))
            );
            assert_eq!(bundle(Path::new("/r/target/debug/omk-app")), None);
        }

        fn write(p: &Path, s: &str) {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, s).unwrap();
        }

        fn stub(dir: &Path, name: &str, body: &str) {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.join(name);
            write(&p, &format!("#!/bin/bash\n{body}\n"));
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        /// 실제 dmg 를 만들어 스크립트를 끝까지 돌린다. 창을 띄우거나 앱을 여는 `open`·`osascript` 만 가짜다.
        fn run(tag: &str, inside: &str) -> (PathBuf, bool) {
            // 경로에 따옴표·달러·빈칸이 있어도 그대로 다뤄야 한다.
            let root = std::env::temp_dir()
                .join(format!("omk-app-upd-{tag}-{}", std::process::id()))
                .join("a \"b\" $HOME");
            let _ = std::fs::remove_dir_all(root.parent().unwrap());
            let app = root.join("Apps/OpenMake Code.app");
            write(&app.join("Contents/v"), "old");
            write(&root.join("img").join(inside).join("Contents/v"), "new");
            let dl = root.join("dl");
            std::fs::create_dir_all(&dl).unwrap();
            let dmg = dl.join("OpenMake-Code-9.dmg");
            let made = Command::new("/usr/bin/hdiutil")
                .args(["create", "-quiet", "-fs", "HFS+", "-volname"])
                .arg(format!("omk-upd-{tag}-{}", std::process::id()))
                .arg("-srcfolder")
                .arg(root.join("img"))
                .arg(&dmg)
                .status()
                .unwrap();
            assert!(made.success());
            let bin = root.join("bin");
            // 가짜 `open` 은 새 앱처럼 파이프에서 키를 받는다.
            stub(
                &bin,
                "open",
                "T=\"$(dirname \"$0\")/..\"; echo \"$2\" > \"$T/opened\"\n[ -p \"$OMK_KH\" ] && cat \"$OMK_KH\" > \"$T/key\"; true",
            );
            stub(
                &bin,
                "osascript",
                "printf '%s\\n' \"$@\" > \"$(dirname \"$0\")/../alert\"",
            );
            let handoff = root.join("support/key-handoff");
            let key = Secret::new("omk_live_x").unwrap();
            let strings = Strings::new(Lang::Ko);
            let r = Replace {
                app: &app,
                dmg: &dmg,
                handoff: &handoff,
                key: Some(&key),
                strings: &strings,
                pid: 999_999,
            };
            let path = format!("{}:{}", bin.to_str().unwrap(), super::PATH);
            let mut child = spawn_with(&r, &path).unwrap();
            let ok = child.wait().unwrap().success();
            (root, ok)
        }

        #[test]
        fn the_app_is_replaced_and_gets_the_key() {
            let (root, ok) = run("ok", "OpenMake Code.app");
            let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap_or_default();
            assert!(ok);
            assert_eq!(read("Apps/OpenMake Code.app/Contents/v"), "new");
            assert!(!root.join("Apps/OpenMake Code.app.old").exists());
            assert!(!root.join("dl").exists());
            assert_eq!(
                read("opened").trim_end(),
                root.join("Apps/OpenMake Code.app").to_str().unwrap()
            );
            assert_eq!(read("key"), "omk_live_x");
            assert!(!read("dl.log").contains("omk_live_x"));
            assert!(can_replace(&root.join("Apps/OpenMake Code.app")));
            assert!(!can_replace(Path::new("/System/x.app")));
            let _ = std::fs::remove_dir_all(root.parent().unwrap());
        }

        #[test]
        fn an_image_without_the_app_changes_nothing() {
            let (root, ok) = run("none", "Other.app");
            let v = std::fs::read_to_string(root.join("Apps/OpenMake Code.app/Contents/v"));
            assert!(!ok);
            assert_eq!(v.unwrap(), "old");
            assert!(!root.join("Apps/OpenMake Code.app.new").exists());
            let alert = std::fs::read_to_string(root.join("alert")).unwrap();
            assert!(
                alert.contains("이미지 안에서 앱을 찾지 못했습니다."),
                "{alert}"
            );
            let _ = std::fs::remove_dir_all(root.parent().unwrap());
        }
    }
}

/// Tauri 설치 프로그램의 인자 — 묻지 않고 진행 막대만 보이고(`/P`), 끝나면 앱을 다시 켜고(`/R`), 전 판을 제거하지 않고 덮는다(`/UPDATE`).
/// `/UPDATE` 없이 `/P` 만 주면 전 판의 제거 프로그램이 언어 창을 띄우고 기다릴 수 있다.
#[cfg(any(windows, test))]
const INSTALLER_ARGS: [&str; 3] = ["/P", "/R", "/UPDATE"];

#[cfg(any(windows, test))]
fn installer(path: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(path);
    cmd.args(INSTALLER_ARGS);
    crate::spawn::prepare(&mut cmd);
    cmd
}

/// 설치 프로그램 띄우기 — Windows. 앱이 끝나도 계속 돈다.
#[cfg(windows)]
pub fn launch_installer(path: &Path) -> std::io::Result<()> {
    installer(path).spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Choice, Os, UpdateBlock, decide, installer, is_newer, is_secure_origin};

    fn sha() -> String {
        "aB".repeat(32)
    }

    #[test]
    fn the_installer_updates_in_place_and_starts_the_app_again() {
        let cmd = installer(std::path::Path::new("OpenMake-Companion-Setup-0.8.1.exe"));
        assert_eq!(cmd.get_program(), "OpenMake-Companion-Setup-0.8.1.exe");
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["/P", "/R", "/UPDATE"]);
    }

    #[test]
    fn only_the_block_of_this_system_counts() {
        let data = json!({
            "version": "9.9.9", "file": "x.dmg", "sha256": sha(),
            "native": {"version": "9.9.9", "file": "OpenMake-Companion-9.9.9.dmg", "sha256": sha()},
            "macos": {"version": "0.9.0", "file": "OpenMake-Code-0.9.0-arm64.dmg", "sha256": sha()},
            "windows": {"version": "0.8.0", "file": "OpenMake-Companion-Setup-0.8.0.exe", "sha256": sha()},
        });
        assert_eq!(
            decide(Some(&data), "0.8.0", Os::Mac),
            Choice::Update(UpdateBlock {
                version: "0.9.0".into(),
                file: "OpenMake-Code-0.9.0-arm64.dmg".into(),
                sha256: "ab".repeat(32),
            })
        );
        assert_eq!(decide(Some(&data), "0.8.0", Os::Windows), Choice::Latest);
        assert_eq!(
            decide(Some(&json!({"native": 1})), "0.8.0", Os::Mac),
            Choice::None
        );
        assert_eq!(decide(None, "0.8.0", Os::Mac), Choice::None);
    }

    #[test]
    fn a_block_that_breaks_the_contract_is_no_update() {
        for (version, file, sha256) in [
            ("1.0.0", "OpenMake-Code-1.dmg", "ab".repeat(31)),
            (
                "1.0.0",
                "OpenMake-Code-1.dmg",
                format!("{}zz", "ab".repeat(31)),
            ),
            ("1.0.0", "OpenMake-Code-../../x.dmg", sha()),
            ("1.0.0", "OpenMake-Code-$(x).dmg", sha()),
            ("1.0.0", "OpenMake-Code-.dmg", sha()),
            ("1.0.0", "OpenMake-Companion-1.0.0.dmg", sha()),
            ("1.0.0", "OpenMake-Code-1.0.0.exe", sha()),
            ("1.0.0-beta", "OpenMake-Code-1.dmg", sha()),
            ("1..0", "OpenMake-Code-1.dmg", sha()),
            ("", "OpenMake-Code-1.dmg", sha()),
        ] {
            let d = json!({"macos": {"version": version, "file": file, "sha256": sha256}});
            assert_eq!(
                decide(Some(&d), "0.1", Os::Mac),
                Choice::None,
                "{version} {file}"
            );
        }
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(is_newer("0.10.0", "0.9.9") && is_newer("1", "0.9") && is_newer("1.0.1", "1"));
        assert!(!is_newer("1.0", "1") && !is_newer("0.7.2", "0.8.0") && !is_newer("1", "1.0.0"));
    }

    #[test]
    fn plain_http_is_only_for_this_machine() {
        for ok in [
            "https://a.example",
            "http://localhost:1",
            "http://127.0.0.1",
        ] {
            assert!(is_secure_origin(ok), "{ok}");
        }
        for no in [
            "http://a.example",
            "http://localhost.a.example",
            "ftp://localhost",
            "x",
        ] {
            assert!(!is_secure_origin(no), "{no}");
        }
    }
}
