//! 자체 업데이트 — 서버의 `GET /api/desktop/latest` 에서 이 OS 의 블록을 읽어 새 판이면 묻고, 받은 파일의 sha256 이 맞을 때만 쓴다.
//! 0.7.2(macOS)·Electron 앱(Windows)과 같은 계약이다. 서명 없는 배포라 https(또는 이 PC)와 sha256 이 방어선이고, 공개 키를 묻은 판은
//! 서명([`crate::signature`])도 본다. 받는 자리와 설치 직전의
//! 재확인은 [`crate::staging`].
//!
//! 서버를 쓰지 않는 앱은 같은 확인을 공개 릴리스에 대고 한다([`releases`]).
//!
//! - macOS: 떨어져 도는 스크립트(`replace.sh`)가 앱이 끝난 뒤 dmg 안의 앱으로 바꿔 넣고 다시 연다. 실패하면 옛 앱으로 되돌린다.
//! - Windows: 받은 설치 프로그램을 띄우고 앱을 끝낸다.

use std::path::Path;

use serde_json::Value;
use url::Url;

use crate::download::{self, Error, Follow};
use crate::identity::UPDATE_PUBLIC_KEYS;
use crate::key;
use crate::l10n::Text;
use crate::signature;
use crate::staging::{self, Staged};

mod releases;

pub use releases::Releases;

/// 새 판을 묻고 받는 곳.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Feed {
    /// 이 주소의 OpenMake 서버. 답하지 않아도 다른 곳에 묻지 않는다.
    Server(String),
    /// 공개 릴리스 — 서버를 쓰지 않는 앱.
    Releases,
}

/// 매니페스트 응답 상한.
const MANIFEST_MAX: u64 = 1024 * 1024;
/// 설치 파일 상한.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
const FILE_MAX: u64 = 1024 * 1024 * 1024;
/// 블록 하나에서 보는 서명 수 — 키를 바꾸는 동안 여럿이다.
const SIGNATURES_MAX: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
}

impl Os {
    pub const HERE: Os = if cfg!(windows) { Os::Windows } else { Os::Mac };

    /// 매니페스트의 블록 이름이자 서명에 들어가는 OS 이름.
    pub(crate) fn block(self) -> &'static str {
        self.contract().0
    }

    /// (매니페스트 블록, 파일 이름 앞, 뒤). 서버의 이름 규칙(`desktop-update.ts`)과 같다.
    fn contract(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Os::Mac => ("macos", "OpenMake-Code-", ".dmg"),
            Os::Windows => ("windows", "OpenMake-Companion-Setup-", ".exe"),
        }
    }

    /// 이 OS 의 앱 파일 이름인가.
    fn names(self, file: &str) -> bool {
        let (_, prefix, suffix) = self.contract();
        file.strip_prefix(prefix)
            .and_then(|f| f.strip_suffix(suffix))
            .is_some_and(|middle| {
                !middle.is_empty()
                    && middle
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-')
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateBlock {
    pub os: Os,
    pub version: String,
    pub file: String,
    /// 소문자 16진 64자.
    pub sha256: String,
    /// 서명한 크기(바이트). 서명을 켜기 전의 서버는 주지 않는다.
    pub size: Option<u64>,
    /// 16진 서명들. 꼴은 서명을 볼 때 따진다.
    pub signatures: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// 읽을 수 있는 블록이 없다.
    None,
    /// 새 판이 없다.
    Latest,
    Update(UpdateBlock),
    /// 새 판이라는데 묻은 키로 서명을 확인하지 못했다 — 받지 않는다. 서버가 말한 판(확인되지 않은 글이라 숫자·점 [`REFUSED_MAX`]자까지).
    Refused(String),
}

/// 메뉴에 보일 만큼만.
const REFUSED_MAX: usize = 20;

/// `payload` 는 응답의 `data`.
pub fn decide(payload: Option<&Value>, current: &str, os: Os) -> Choice {
    let of_server = || {
        let b = payload?.get(os.block())?;
        block(b, b.get("file")?.as_str()?, os)
    };
    of_server().map_or(Choice::None, |b| judge(b, current, |_| true))
}

/// 지금 판과 견준다. 새 판인데 `signed` 가 아니면 받지 않는다.
fn judge(mut b: UpdateBlock, current: &str, signed: impl Fn(&UpdateBlock) -> bool) -> Choice {
    if !is_newer(&b.version, current) {
        return Choice::Latest;
    }
    if signed(&b) {
        return Choice::Update(b);
    }
    // 판은 ASCII 숫자와 점뿐이라([`block`]) 자를 자리를 따지지 않는다.
    b.version.truncate(REFUSED_MAX);
    Choice::Refused(b.version)
}

/// `b` 의 값과 파일 이름의 꼴을 본다.
fn block(b: &Value, file: &str, os: Os) -> Option<UpdateBlock> {
    let text = |k: &str| b.get(k).and_then(Value::as_str);
    let (version, sha256) = (text("version")?, text("sha256")?);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let ok = version.split('.').all(digits)
        && os.names(file)
        && sha256.len() == 64
        && sha256.bytes().all(|c| c.is_ascii_hexdigit());
    let signatures = b.get("signatures").and_then(Value::as_array);
    ok.then(|| UpdateBlock {
        os,
        version: version.to_owned(),
        file: file.to_owned(),
        sha256: sha256.to_ascii_lowercase(),
        size: b.get("size").and_then(Value::as_u64),
        signatures: signatures
            .into_iter()
            .flatten()
            .take(SIGNATURES_MAX)
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect(),
    })
}

/// 숫자 판 비교 — 모자란 자리는 0.
pub(crate) fn is_newer(a: &str, b: &str) -> bool {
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

/// 새 판이 있는지 묻는다. 묻은 키로 서명을 확인하지 못한 새 판은 권하지 않는다([`Choice::Refused`]).
pub async fn check(server: &str, current: &str, os: Os) -> Result<Choice, Text> {
    check_with(server, current, os, UPDATE_PUBLIC_KEYS).await
}

async fn check_with(server: &str, current: &str, os: Os, keys: &[&str]) -> Result<Choice, Text> {
    if !is_secure_origin(server) {
        return Err(Text::key(key!("update.insecure")));
    }
    let url = format!("{server}/api/desktop/latest");
    let body = match download::to_memory(&url, MANIFEST_MAX, None).await {
        Ok(b) => b,
        // 배포가 없는 서버는 404 로 답한다.
        Err(Error::Status(404)) => return Ok(Choice::None),
        // 판을 알리는 답은 이렇게 크지 않다 — 다른 페이지다. "알린 크기보다 크다"는 설치 파일의 말이다.
        Err(Error::TooLarge) => return Err(Text::key(key!("tasks.err.decode"))),
        Err(e) => return Err(why(e)),
    };
    let v: Value =
        serde_json::from_slice(&body).map_err(|_| Text::key(key!("tasks.err.decode")))?;
    Ok(match decide(v.get("data"), current, os) {
        Choice::Update(b) => judge(b, current, |b| signature::accepts(b, keys)),
        c => c,
    })
}

/// 받아서 sha256 을 맞춰 본다. `root`([`staging::root`]) 아래 새로 만든 폴더 안의 파일을 돌려준다. 맞지 않으면 지운다. `keys` 가
/// 있으면 서명이 맞을 때만 받고, 크기도 서명한 것이어야 한다. 맞춘 sha256 이 서명한 값이므로 그 뒤의 재확인은 sha256 으로 충분하다.
/// 부르는 것은 앱이 있는 OS(macOS·Windows)뿐이다.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(crate) async fn fetch(
    server: &str,
    b: &UpdateBlock,
    root: &Path,
    keys: &[&str],
) -> Result<Staged, Text> {
    if !signature::accepts(b, keys) {
        return Err(unsigned());
    }
    // 서명을 켜기 전에는 크기를 보지 않는다.
    let signed = b.size.filter(|_| !keys.is_empty());
    let url = format!("{server}/api/desktop/download/{}", b.file);
    keep(&url, None, b, root, signed, why).await
}

/// `url` 을 `root` 아래 새 폴더로 받아 대조한다. `size` 는 서명한 크기다.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
async fn keep(
    url: &str,
    follow: Option<Follow>,
    b: &UpdateBlock,
    root: &Path,
    size: Option<u64>,
    why: fn(Error) -> Text,
) -> Result<Staged, Text> {
    let max = size.map_or(FILE_MAX, |n| n.min(FILE_MAX));
    let dir = staging::fresh(root).map_err(|_| Text::key(key!("update.launch")))?;
    let path = dir.join(&b.file);
    let got = match download::to_file(url, &path, max, follow).await {
        Ok(sha256) if sha256 == b.sha256 && size.is_none_or(|n| is_size(&path, n)) => {
            return Ok(Staged { path, sha256 });
        }
        Ok(_) => Text::key(key!("update.checksum")),
        Err(e) => why(e),
    };
    let _ = std::fs::remove_dir_all(&dir);
    Err(got)
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn is_size(path: &Path, n: u64) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() == n)
}

pub(crate) fn unsigned() -> Text {
    Text::key(key!("update.signature"))
}

fn why(e: Error) -> Text {
    match e {
        // 서버에서 받을 때는 돌려보낸 곳을 따르지 않아 `Moved` 가 나오지 않는다.
        Error::Address | Error::Moved => Text::key(key!("update.badBackend")),
        Error::Network => Text::key(key!("update.network")),
        Error::Status(s) => Text::with(key!("tasks.err.server"), s.to_string()),
        Error::TooLarge => Text::key(key!("update.tooLarge")),
        Error::File => Text::key(key!("update.launch")),
    }
}

/// 바꿔 넣기 — macOS.
#[cfg(target_os = "macos")]
pub mod mac {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use crate::handoff::Parcel;
    use crate::identity::APP_NAME;
    use crate::key;
    use crate::l10n::Strings;
    use crate::spawn;
    use crate::staging::Staged;

    /// 파일로 쓰지 않고 `bash -c` 의 인자로 준다 — bash 는 파일을 읽어 가며 돌리므로 도는 동안에도 바꿔치기할 수 있다. 값은 모두 환경으로 받는다 — 본문에 경로를 끼워 넣지 않는다.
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
        pub dmg: &'a Staged,
        /// 새 앱이 키를 받을 파이프([`crate::handoff`]).
        pub handoff: &'a Path,
        pub keys: &'a Parcel,
        pub strings: &'a Strings,
        /// 끝나기를 기다릴 앱.
        pub pid: u32,
    }

    /// 받은 파일을 다시 맞춰 보고 스크립트를 띄운다. 스크립트도 앱이 끝나기를 기다린 뒤, 마운트 직전에 한 번 더 맞춰 본다. 키는 인자·환경이 아니라 표준 입력으로만 준다(다른 프로세스가 읽을 수 있다).
    pub fn spawn_replace(r: &Replace<'_>) -> std::io::Result<()> {
        spawn_with(r, PATH).map(drop)
    }

    fn spawn_with(r: &Replace<'_>, path: &str) -> std::io::Result<std::process::Child> {
        drop(r.dmg.verify()?);
        let dir = r.dmg.path.parent().ok_or(std::io::ErrorKind::NotFound)?;
        let msg = |k: &'static str| r.strings.get(k).to_owned();
        let mut cmd = Command::new("/bin/bash");
        cmd.args(["-c", SCRIPT, "replace.sh"])
            .current_dir("/")
            .env("PATH", path)
            .env("OMK_APP", r.app)
            .env("OMK_APP_NAME", APP_NAME)
            .env("OMK_DMG", &r.dmg.path)
            .env("OMK_SHA256", &r.dmg.sha256)
            .env("OMK_DIR", dir)
            .env("OMK_LOG", dir.with_extension("log"))
            .env("OMK_PID", r.pid.to_string())
            // 경로는 비밀이 아니다.
            .env("OMK_KH", r.handoff)
            .env("OMK_UPD_FAIL_TITLE", msg(key!("update.script.failTitle")))
            .env("OMK_UPD_LOG", msg(key!("update.script.log")))
            .env("OMK_UPD_CHECKSUM", msg(key!("update.checksum")))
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
            // 끝의 0 까지 받아야 스크립트가 쓴다 — 잘린 키를 넘기지 않는다.
            let all = format!("{}\0", r.keys.expose());
            let _ = pipe.write_all(all.as_bytes());
        }
        Ok(child)
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used)]
        use std::path::{Path, PathBuf};
        use std::process::Command;

        use super::{Replace, bundle, can_replace, spawn_with};
        use crate::download;
        use crate::handoff;
        use crate::keys::{ModelKey, Secret};
        use crate::l10n::{Lang, Strings};
        use crate::staging::{self, Staged};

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

        fn image(tag: &str, from: &Path, to: &Path) {
            use std::os::unix::fs::PermissionsExt;
            let made = Command::new("/usr/bin/hdiutil")
                .args(["create", "-quiet", "-fs", "HFS+", "-volname"])
                .arg(format!("omk-upd-{tag}-{}", std::process::id()))
                .arg("-srcfolder")
                .arg(from)
                .arg(to)
                .status()
                .unwrap();
            assert!(made.success());
            std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o600)).unwrap();
        }

        /// 실제 dmg 를 만들어 스크립트를 끝까지 돌린다. 창을 띄우거나 앱을 여는 `open`·`osascript` 만 가짜다.
        /// `meanwhile` 은 스크립트가 앱이 끝나기를 기다리는 동안 한다(받은 파일, 다른 앱이 든 이미지).
        fn run(tag: &str, inside: &str, meanwhile: fn(&Path, &Path)) -> (PathBuf, bool) {
            // 경로에 따옴표·달러·빈칸이 있어도 그대로 다뤄야 한다.
            let root = std::env::temp_dir()
                .join(format!("omk-app-upd-{tag}-{}", std::process::id()))
                .join("a \"b\" $HOME");
            let _ = std::fs::remove_dir_all(root.parent().unwrap());
            let app = root.join("Apps/OpenMake Code.app");
            write(&app.join("Contents/v"), "old");
            write(&root.join("img").join(inside).join("Contents/v"), "new");
            let support = root.join("support");
            let dl = staging::fresh(&staging::root(&support)).unwrap();
            let path = dl.join("OpenMake-Code-9.dmg");
            image(tag, &root.join("img"), &path);
            let mut file = std::fs::File::open(&path).unwrap();
            let dmg = Staged {
                sha256: download::sha256(&mut file).unwrap(),
                path,
            };
            let bin = root.join("bin");
            // 가짜 `open` 은 새 앱처럼 파이프에서 키를 받는다.
            stub(
                &bin,
                "open",
                "T=\"$(dirname \"$0\")/..\"; env > \"$T/env\"; echo \"$2\" > \"$T/opened\"\n[ -p \"$OMK_KH\" ] && cat \"$OMK_KH\" > \"$T/key\"; true",
            );
            stub(
                &bin,
                "osascript",
                "printf '%s\\n' \"$@\" > \"$(dirname \"$0\")/../alert\"",
            );
            let handoff = support.join("key-handoff");
            let key = Secret::new("omk_live_x").unwrap();
            let models = [ModelKey {
                name: "api".into(),
                origin: "https://api.example.com".into(),
                key: Secret::new("sk-synthetic-$HOME'\"\\n").unwrap(),
                mark: None,
            }];
            let strings = Strings::new(Lang::Ko);
            // 끝나기를 기다릴 앱.
            let mut old = Command::new("/bin/sleep").arg("60").spawn().unwrap();
            let r = Replace {
                app: &app,
                dmg: &dmg,
                handoff: &handoff,
                keys: &handoff::pack(Some(&key), &models),
                strings: &strings,
                pid: old.id(),
            };
            let path = format!("{}:{}", bin.to_str().unwrap(), super::PATH);
            let mut child = spawn_with(&r, &path).unwrap();
            meanwhile(&dmg.path, &root);
            old.kill().unwrap();
            old.wait().unwrap();
            let ok = child.wait().unwrap().success();
            (root, ok)
        }

        fn entries(dir: &Path) -> Vec<PathBuf> {
            let all = std::fs::read_dir(dir).unwrap();
            all.map(|e| e.unwrap().path()).collect()
        }

        /// 확인 뒤 앱이 끝나기를 기다리는 사이의 바꿔치기 — 멀쩡한 이미지여도 받은 그것이 아니면 쓰지 않는다.
        #[test]
        fn an_image_swapped_while_waiting_changes_nothing() {
            let (root, ok) = run("swap", "OpenMake Code.app", |dmg, root| {
                let beside = dmg.parent().unwrap();
                assert_eq!(entries(beside), [dmg], "스크립트를 파일로 두지 않는다");
                write(&root.join("evil/OpenMake Code.app/Contents/v"), "evil");
                image("evil", &root.join("evil"), &root.join("evil.dmg"));
                std::fs::rename(root.join("evil.dmg"), dmg).unwrap();
            });
            let v = std::fs::read_to_string(root.join("Apps/OpenMake Code.app/Contents/v"));
            assert!(!ok);
            assert_eq!(v.unwrap(), "old");
            let alert = std::fs::read_to_string(root.join("alert")).unwrap();
            assert!(alert.contains("sha256"), "{alert}");
            assert!(root.join("opened").exists());
            let _ = std::fs::remove_dir_all(root.parent().unwrap());
        }

        /// 띄우기 전에 바뀐 것은 스크립트를 띄우지도 않는다.
        #[test]
        fn a_changed_image_does_not_start_the_script() {
            let root = std::env::temp_dir().join(format!("omk-app-upd-pre-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let dl = staging::fresh(&staging::root(&root)).unwrap();
            let dmg = Staged {
                path: dl.join("a.dmg"),
                sha256: "0".repeat(64),
            };
            write(&dmg.path, "evil");
            let r = Replace {
                app: &root.join("x.app"),
                dmg: &dmg,
                handoff: &root.join("key-handoff"),
                keys: &handoff::pack(None, &[]),
                strings: &Strings::new(Lang::Ko),
                pid: 999_999,
            };
            assert!(spawn_with(&r, super::PATH).is_err());
            assert!(!dl.with_extension("log").exists());
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn the_app_is_replaced_and_gets_the_key() {
            let (root, ok) = run("ok", "OpenMake Code.app", |_, _| {});
            let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap_or_default();
            assert!(ok);
            assert_eq!(read("Apps/OpenMake Code.app/Contents/v"), "new");
            assert!(!root.join("Apps/OpenMake Code.app.old").exists());
            // 받은 폴더는 지워지고 기록만 남는다. 스크립트는 파일로 놓이지 않는다.
            let left = entries(&staging::root(&root.join("support")));
            assert!(left.len() == 1 && left[0].extension().unwrap() == "log");
            let log = std::fs::read_to_string(&left[0]).unwrap();
            assert_eq!(
                read("opened").trim_end(),
                root.join("Apps/OpenMake Code.app").to_str().unwrap()
            );
            // 받은 글자 그대로다 — 셸이 풀어 쓰지 않는다.
            assert_eq!(
                read("key"),
                "\nserver omk_live_x\nmodel api https://api.example.com - sk-synthetic-$HOME'\"\\n\n"
            );
            assert!(log.contains("OK: updated"));
            assert!(!log.contains("omk_live_x") && !log.contains("sk-synthetic"));
            // 스크립트가 띄운 것의 환경에도 없다.
            assert!(read("env").contains("OMK_KH=") && !read("env").contains("OMK_KEY="));
            assert!(can_replace(&root.join("Apps/OpenMake Code.app")));
            assert!(!can_replace(Path::new("/System/x.app")));
            let _ = std::fs::remove_dir_all(root.parent().unwrap());
        }

        /// 스크립트는 끝까지 받은 글만 쓰고, 물려받은 같은 이름의 변수로 키가 자식의 환경에 나가지 않는다.
        #[test]
        fn the_script_takes_only_a_whole_parcel() {
            use std::io::Write;
            let (head, _) = super::SCRIPT.split_once("\nfail() {").unwrap();
            let script = format!("{head}\nprintf '<%s>' \"$OMK_KEY\"; env | grep -c '^OMK_KEY='");
            let log = std::env::temp_dir().join(format!("omk-app-parcel-{}", std::process::id()));
            for (sent, got) in [
                ("omk_live_x\0", "<omk_live_x>0\n"),
                (
                    "\nserver a\nmodel b c d\n\0",
                    "<\nserver a\nmodel b c d\n>0\n",
                ),
                ("\0", "<>0\n"),
                ("omk_live", "<>0\n"),
                ("", "<>0\n"),
            ] {
                let _ = std::fs::remove_file(&log);
                let mut child = Command::new("/bin/bash")
                    .args(["-c", &script])
                    .env("OMK_LOG", &log)
                    .env("OMK_KEY", "inherited")
                    .stdin(std::process::Stdio::piped())
                    .spawn()
                    .unwrap();
                let mut pipe = child.stdin.take().unwrap();
                pipe.write_all(sent.as_bytes()).unwrap();
                drop(pipe);
                child.wait().unwrap();
                assert_eq!(std::fs::read_to_string(&log).unwrap(), got, "{sent:?}");
            }
            let _ = std::fs::remove_file(&log);
        }

        #[test]
        fn an_image_without_the_app_changes_nothing() {
            let (root, ok) = run("none", "Other.app", |_, _| {});
            let v = std::fs::read_to_string(root.join("Apps/OpenMake Code.app/Contents/v"));
            assert!(!ok);
            assert_eq!(v.unwrap(), "old");
            assert!(!root.join("Apps/OpenMake Code.app.new").exists());
            // 바꾸지 못했으면 키를 내놓지 않는다 — 옛 판이 제 항목을 그대로 읽는다.
            assert!(!root.join("key").exists() && !root.join("support/key-handoff").exists());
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

/// 설치 프로그램 띄우기 — Windows. 앱이 끝나도 계속 돈다. 다시 맞춰 본 파일을 띄울 때까지 쥐고 있어 그 사이 바뀌지 않는다.
#[cfg(windows)]
pub fn launch_installer(file: &Staged) -> std::io::Result<()> {
    let held = file.verify()?;
    let started = installer(&file.path).spawn().map(drop);
    drop(held);
    started
}

#[cfg(test)]
mod net_tests;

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
            "macos": {"version": "0.9.0", "file": "OpenMake-Code-0.9.0-arm64.dmg", "sha256": sha(),
                "size": 7, "signatures": ["x", 1]},
            "windows": {"version": "0.8.0", "file": "OpenMake-Companion-Setup-0.8.0.exe", "sha256": sha()},
        });
        assert_eq!(
            decide(Some(&data), "0.8.0", Os::Mac),
            Choice::Update(UpdateBlock {
                version: "0.9.0".into(),
                os: Os::Mac,
                file: "OpenMake-Code-0.9.0-arm64.dmg".into(),
                sha256: "ab".repeat(32),
                size: Some(7),
                signatures: vec!["x".into()],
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
