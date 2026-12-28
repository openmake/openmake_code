//! 열어도 되는 것인지 — 이 PC의 주소와 보는 파일만 OS의 여는 명령에 넘긴다. 셸을 거치지 않는다.
//!
//! 작업 폴더의 파일은 띄워 둔 프로그램이 언제든 바꿀 수 있다. 검사한 뒤 스크립트를 가리키는 링크로 바뀌면 OS 는 그 스크립트를 여는 앱을 고른다
//! — 그래서 폴더 안의 이름을 넘겨 앱을 고르게 두지 않는다. 웹 페이지는 앱(브라우저)을 정해 넘기고, 나머지는 복사한 것을 연다.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use omk_bridge_core::platform::Platform;
use omk_bridge_core::proc::spawn_lock;
use serde_json::Value;

use crate::private_file;

/// 열어도 되는 것 — [`url`] 과 [`Shelf::file`] 만 만든다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target(What);

impl Target {
    /// 읽기만 되는 복사본을 여는가.
    pub fn is_copy(&self) -> bool {
        matches!(self.0, What::Copy(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum What {
    Url(String),
    /// 브라우저로만 여는 웹 페이지 — 폴더 안의 절대 경로. 곁의 파일이 있어야 해서 복사하지 않는다.
    Page(String),
    /// [`Shelf`] 에 복사한 것의 절대 경로.
    Copy(String),
}

/// 여는 것이 실행이 되지 않는 종류 — 앱이나 스크립트를 열면 실행된다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Page,
    /// 복사한 것에 붙일 확장자.
    Copy(&'static str),
}

fn kind(path: &str) -> Option<Kind> {
    let ext = path.rsplit_once('.').map_or("", |(_, k)| k);
    Some(match ext.to_ascii_lowercase().as_str() {
        "html" | "htm" | "svg" => Kind::Page,
        "png" => Kind::Copy("png"),
        "jpg" | "jpeg" => Kind::Copy("jpg"),
        "gif" => Kind::Copy("gif"),
        "webp" => Kind::Copy("webp"),
        "pdf" => Kind::Copy("pdf"),
        "txt" => Kind::Copy("txt"),
        "md" => Kind::Copy("md"),
        _ => return None,
    })
}

/// 열 수 있는 종류인가.
pub fn shows(path: &str) -> bool {
    kind(path).is_some()
}

pub const NOT_SHOWN: &str = "열 수 없는 종류입니다";

/// 복사할 파일의 상한.
const COPY_MAX: u64 = 64 * 1024 * 1024;
/// 복사한 것의 이름에 남길 글자 수.
const STEM_MAX: usize = 40;
/// 강제로 죽은 실행이 남긴 것을 지울 때까지.
const LEFT_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// 복사한 것을 두는 폴더(`open-<우리 pid>`) — 세션 파일 곁이라 나만 읽고, 가둔 명령은 닿지 못한다. 버릴 때 지운다.
pub struct Shelf {
    dir: PathBuf,
    used: AtomicU32,
}

impl Shelf {
    pub fn new(sessions: &Path) -> Shelf {
        Shelf {
            dir: sessions.join(format!("open-{}", std::process::id())),
            used: AtomicU32::new(0),
        }
    }

    /// 작업 폴더 안의 파일(실제 경로) 하나를 열 것으로 만든다.
    pub fn file(&self, real: &str, platform: Platform) -> Result<Target, String> {
        match kind(real) {
            None => Err(NOT_SHOWN.to_owned()),
            Some(Kind::Page) if platform == Platform::Darwin => {
                Ok(Target(What::Page(real.to_owned())))
            }
            // 브라우저를 정해 넘길 길이 없다 — `xdg-open` 과 Windows 의 셸은 링크를 따라가 앱을 고를 수 있다.
            Some(Kind::Page) => Err(format!(
                "이 OS 에서는 웹 페이지 파일을 대신 열지 않습니다 — 브라우저에서 직접 여세요: {real}"
            )),
            Some(Kind::Copy(ext)) => self.copy(Path::new(real), ext),
        }
    }

    fn copy(&self, real: &Path, ext: &str) -> Result<Target, String> {
        let failed = |e: std::io::Error| private_file::failed("복사하지 못했습니다", real, &e);
        let from = private_file::open(real, false, COPY_MAX)?
            .ok_or_else(|| format!("파일이 없습니다: {}", real.display()))?;
        let n = self.used.fetch_add(1, Ordering::Relaxed);
        if n == 0 {
            // 같은 pid 를 쓰던 지난 실행의 것.
            let _ = std::fs::remove_dir_all(&self.dir);
        }
        for d in self
            .dir
            .ancestors()
            .take(3)
            .collect::<Vec<_>>()
            .iter()
            .rev()
        {
            private_file::private_dir(d)?;
        }
        let stem: String = real
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .take(STEM_MAX)
            .collect();
        let to = self.dir.join(format!("{}-{stem}.{ext}", n + 1));
        let mut o = std::fs::File::options();
        o.write(true).create_new(true);
        // 복사본을 고치고 원래 파일을 고친 줄 알지 않게 읽기만 되게 한다.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o400);
        let mut f = o.open(&to).map_err(failed)?;
        // 재는 사이에 자랐을 수 있다.
        let copied = std::io::copy(&mut from.take(COPY_MAX + 1), &mut f).map_err(failed)?;
        if copied > COPY_MAX {
            let _ = std::fs::remove_file(&to);
            return Err(format!("파일이 너무 큽니다: {}", real.display()));
        }
        Ok(Target(What::Copy(to.to_string_lossy().into_owned())))
    }
}

impl Drop for Shelf {
    fn drop(&mut self) {
        if self.used.load(Ordering::Relaxed) > 0 {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// 강제로 죽은 실행이 남긴 폴더를 하루 뒤에 지운다.
pub fn sweep(sessions: &Path) {
    for e in std::fs::read_dir(sessions).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let ours = name
            .strip_prefix("open-")
            .is_some_and(|n| n.parse::<u32>().is_ok());
        let old = std::fs::symlink_metadata(e.path()).is_ok_and(|m| {
            m.is_dir()
                && m.modified()
                    .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > LEFT_FOR))
        });
        if ours && old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

const URL_MAX: usize = 2048;

/// 거절할 때 — 무엇을 열 수 있는지까지 말한다.
pub const NOT_HERE: &str = "이 PC 의 주소(http://localhost:포트)와 이 폴더의 파일만 엽니다";

/// http·https, 호스트가 localhost·127.x.x.x·[::1], 사용자 정보 없음, 제어 문자·공백 없음.
/// `localhost.`(끝의 점)와 `LOCALHOST`는 같은 호스트라 받는다.
pub fn url(text: &str) -> Result<Target, String> {
    let refuse = || NOT_HERE.to_owned();
    if text.chars().count() > URL_MAX
        || text
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        || text.to_ascii_lowercase().contains("%00")
    {
        return Err(refuse());
    }
    let lower = text.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
        .ok_or_else(refuse)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.contains('%') {
        return Err(refuse());
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err(refuse());
        };
        let port = match after {
            "" => None,
            _ => Some(after.strip_prefix(':').ok_or_else(refuse)?),
        };
        (host, port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    if let Some(port) = port
        && (port.is_empty()
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u32>().map_or(true, |p| p == 0 || p > 65535))
    {
        return Err(refuse());
    }
    let host_ok =
        host == "localhost" || host == "localhost." || host == "::1" || is_loopback_v4(host);
    if !host_ok {
        return Err(refuse());
    }
    Ok(Target(What::Url(text.to_owned())))
}

fn is_loopback_v4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts[0] == "127"
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
                && p.parse::<u32>().is_ok_and(|n| n <= 255)
        })
}

/// 설정을 읽지 못했을 때의 브라우저.
const SAFARI: &str = "com.apple.Safari";

/// 이 사용자가 `https` 를 여는 앱의 번들 id — LaunchServices 의 설정을 읽기만 한다.
fn browser() -> String {
    let read = || {
        let at = PathBuf::from(std::env::var_os("HOME")?).join(
            "Library/Preferences/com.apple.LaunchServices/com.apple.launchservices.secure.plist",
        );
        let mut asking = Command::new("/usr/bin/plutil");
        asking
            .args(["-extract", "LSHandlers", "json", "-o", "-"])
            .arg(at)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let out = start(&mut asking).ok()?.wait_with_output().ok()?;
        https_app(&serde_json::from_slice(&out.stdout).ok()?)
    };
    read().unwrap_or_else(|| SAFARI.to_owned())
}

/// `LSHandlers` 에서 `https` 의 앱을 고른다 — 번들 id 의 꼴이 아니면 없는 것으로 본다.
fn https_app(handlers: &Value) -> Option<String> {
    let https = |h: &&Value| {
        h["LSHandlerURLScheme"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("https"))
    };
    let id = handlers.as_array()?.iter().find(https)?["LSHandlerRoleAll"].as_str()?;
    let fits = id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id.contains('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    fits.then(|| id.to_owned())
}

/// OS의 여는 명령 — (실행 파일, 인자). **셸을 거치지 않는다.**
fn command(t: &Target, platform: Platform, browser: &dyn Fn() -> String) -> (String, Vec<String>) {
    let arg = match &t.0 {
        What::Url(u) => u.clone(),
        // macOS 에서만 만든다([`Shelf::file`]).
        What::Page(p) => {
            return (
                "/usr/bin/open".to_owned(),
                vec!["-b".to_owned(), browser(), p.clone()],
            );
        }
        What::Copy(p) => p.clone(),
    };
    match platform {
        Platform::Darwin => ("/usr/bin/open".to_owned(), vec![arg]),
        Platform::Linux => ("xdg-open".to_owned(), vec![arg]),
        // `cmd /c start`는 셸이 `&`를 해석하므로 쓰지 않는다.
        Platform::Win32 => (
            "rundll32.exe".to_owned(),
            vec!["url.dll,FileProtocolHandler".to_owned(), arg],
        ),
    }
}

/// 지금 도는 OS.
pub fn here() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::Darwin
    } else if cfg!(target_os = "windows") {
        Platform::Win32
    } else {
        Platform::Linux
    }
}

/// 셸 명령·서버와 같은 잠금으로 하나씩 띄운다 — 나란히 뜨면 서로의 파이프를 물려받아, 끝난 것이 끝나지 않은 것으로 보인다.
fn start(cmd: &mut Command) -> std::io::Result<Child> {
    let _held = spawn_lock();
    cmd.spawn()
}

/// 화면이 없는 서버나 WSL 에는 `xdg-open` 이 없을 수 있다.
fn not_started(e: &std::io::Error, platform: Platform) -> &'static str {
    if platform == Platform::Linux && e.kind() == std::io::ErrorKind::NotFound {
        "여는 프로그램(xdg-open)이 없습니다"
    } else {
        "여는 명령을 띄우지 못했습니다"
    }
}

/// 곧바로 실패로 끝났는가. `xdg-open` 은 열 프로그램이 없으면 바로 0 이 아닌 값으로 끝난다. 계속 돌면 연 것으로 본다.
fn failed_soon(child: &mut Child) -> bool {
    let until = Instant::now() + Duration::from_millis(700);
    loop {
        match child.try_wait() {
            Ok(Some(end)) => return !end.success(),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            _ => return false,
        }
    }
}

/// 띄우고 끝까지 기다리지 않는다. 표준 입출력은 닫는다.
/// 좀비로 남지 않게, 기다리는 일은 따로 띄운 스레드가 맡는다.
pub fn open(t: &Target) -> Result<(), String> {
    let (file, args) = command(t, here(), &browser);
    let mut opening = Command::new(&file);
    opening
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = start(&mut opening).map_err(|e| not_started(&e, here()).to_owned())?;
    if here() == Platform::Linux && failed_soon(&mut child) {
        return Err("xdg-open 이 열지 못했습니다(여는 앱이 없을 수 있습니다)".to_owned());
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn it_is_not_spawned_while_another_child_is() {
        let held = spawn_lock();
        let (tx, rx) = std::sync::mpsc::channel();
        let starting = std::thread::spawn(move || {
            let me = std::env::current_exe().unwrap();
            let mut cmd = Command::new(me);
            let mut child = start(cmd.arg("--list").stdout(Stdio::null())).unwrap();
            tx.send(()).unwrap();
            child.wait().unwrap();
        });
        let wait = std::time::Duration::from_millis(300);
        assert!(rx.recv_timeout(wait).is_err());
        drop(held);
        starting.join().unwrap();
        rx.recv().unwrap();
    }

    #[test]
    fn only_loopback_urls_are_opened() {
        for ok in [
            "http://localhost:3000/path?q=1#x",
            "https://127.0.0.1/",
            "http://127.1.2.3:8080",
            "http://[::1]:5173/",
            "http://localhost./",
            "http://LOCALHOST/",
        ] {
            assert!(url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://example.com/",
            "http://localhost.example.com/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,x",
            "http://user@localhost/",
            "http://localhost/%00",
            "http://localhost/a b",
            "http:\\\\localhost\\",
            "http:/localhost",
            "http://%6cocalhost/",
            "http://0.0.0.0/",
            "http://127.0.0.256/",
            "http://127.0.0/",
            "http://localhost:0/",
            "http://localhost:99999/",
        ] {
            assert!(url(bad).is_err(), "{bad}");
        }
        let long = format!("http://localhost/{}", "a".repeat(URL_MAX));
        assert!(url(&long).is_err());
    }

    #[test]
    fn the_command_of_each_os() {
        let safari = || SAFARI.to_owned();
        let command = |t: &Target, p| super::command(t, p, &safari);
        let page = Target(What::Page("/w/a.html".to_owned()));
        assert_eq!(
            command(&page, Platform::Darwin),
            (
                "/usr/bin/open".to_owned(),
                vec!["-b".to_owned(), SAFARI.to_owned(), "/w/a.html".to_owned()]
            )
        );
        let t = Target(What::Url("http://localhost:3000/".to_owned()));
        assert_eq!(
            command(&t, Platform::Darwin),
            (
                "/usr/bin/open".to_owned(),
                vec!["http://localhost:3000/".to_owned()]
            )
        );
        assert_eq!(command(&t, Platform::Linux).0, "xdg-open");
        assert_eq!(
            command(&t, Platform::Win32),
            (
                "rundll32.exe".to_owned(),
                vec![
                    "url.dll,FileProtocolHandler".to_owned(),
                    "http://localhost:3000/".to_owned()
                ]
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_opener_that_fails_at_once_is_noticed() {
        for (script, failed) in [("exit 3", true), ("exit 0", false), ("sleep 5", false)] {
            let mut child = start(Command::new("/bin/sh").args(["-c", script])).unwrap();
            assert_eq!(failed_soon(&mut child), failed, "{script}");
            let _ = child.kill();
            child.wait().unwrap();
        }
    }

    #[test]
    fn a_missing_opener_is_named_on_linux() {
        use std::io::{Error, ErrorKind};
        let why = |kind, platform| not_started(&Error::from(kind), platform);
        assert!(why(ErrorKind::NotFound, Platform::Linux).contains("xdg-open"));
        for (kind, platform) in [
            (ErrorKind::PermissionDenied, Platform::Linux),
            (ErrorKind::NotFound, Platform::Darwin),
            (ErrorKind::NotFound, Platform::Win32),
        ] {
            assert!(!why(kind, platform).contains("xdg-open"));
        }
    }

    #[test]
    fn the_browser_is_read_and_must_look_like_one() {
        let of = |id: &str| {
            https_app(&serde_json::json!([
                {"LSHandlerURLScheme": "mailto", "LSHandlerRoleAll": "com.example.mail"},
                {"LSHandlerContentType": "public.html"},
                {"LSHandlerURLScheme": "HTTPS", "LSHandlerRoleAll": id},
            ]))
        };
        assert_eq!(
            of("com.example.web-1").as_deref(),
            Some("com.example.web-1")
        );
        for bad in ["", "-", "-a.b", "nodots", "a.b c", "a.b/../c", "가.나"] {
            assert_eq!(of(bad), None, "{bad}");
        }
        assert_eq!(https_app(&serde_json::json!({})), None);
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(tag: &str) -> Folder {
            let at = std::env::temp_dir().join(format!("omk-open-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&at);
            std::fs::create_dir_all(at.join("work")).unwrap();
            Folder(at.canonicalize().unwrap())
        }

        fn shelf(&self) -> Shelf {
            Shelf::new(&self.0.join("sessions").join("one"))
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_file_is_copied_with_our_own_extension_and_removed_at_the_end() {
        let f = Folder::new("copy");
        let real = f.0.join("work").join("내 사진;$(x).JPEG");
        std::fs::write(&real, b"jpg").unwrap();
        let shelf = f.shelf();
        let real = real.to_str().unwrap();
        for platform in [Platform::Darwin, Platform::Linux, Platform::Win32] {
            let Target(What::Copy(to)) = shelf.file(real, platform).unwrap() else {
                panic!("복사하지 않았다");
            };
            let to = PathBuf::from(to);
            assert!(to.starts_with(f.0.join("sessions")));
            let name = to.file_name().unwrap().to_str().unwrap();
            assert!(name.ends_with("-내_사진___x_.jpg"), "{name}");
            assert_eq!(std::fs::read(&to).unwrap(), b"jpg");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&to).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o400);
            }
        }
        // 웹 페이지는 브라우저를 정할 수 있는 곳에서만 연다.
        let page = f.0.join("work").join("a.HTML");
        let page = page.to_str().unwrap();
        assert_eq!(
            shelf.file(page, Platform::Darwin),
            Ok(Target(What::Page(page.to_owned())))
        );
        for other in [Platform::Linux, Platform::Win32] {
            assert!(shelf.file(page, other).unwrap_err().ends_with(page));
        }
        assert_eq!(
            shelf.file("/w/run.command", Platform::Darwin),
            Err(NOT_SHOWN.to_owned())
        );
        let dir = shelf.dir.clone();
        assert!(dir.exists());
        drop(shelf);
        assert!(!dir.exists());
    }

    /// 검사하고 여는 사이에 스크립트를 가리키는 링크로 바뀌어도 여는 앱은 바뀌지 않는다.
    #[cfg(unix)]
    #[test]
    fn a_file_that_turns_into_a_script_never_picks_the_app() {
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};

        /// 파일이 생긴 뒤로 적어도 이만큼 해 본다.
        const TRIES: u32 = 2000;
        const LIMIT: Duration = Duration::from_secs(30);

        /// 아래의 검사가 떨어져도 바꾸는 스레드를 멈춘다. 멈추지 않으면 시험이 끝나지 않는다.
        struct Stop<'a>(&'a AtomicBool);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }

        let f = Folder::new("swap");
        let work = f.0.join("work");
        std::fs::write(work.join("x.command"), "SCRIPT").unwrap();
        let shelf = f.shelf();
        let turn = |name: &str, script: bool| {
            let new = work.join("new");
            if script {
                std::os::unix::fs::symlink("x.command", &new).unwrap();
            } else {
                std::fs::write(&new, "TEXT").unwrap();
            }
            std::fs::rename(&new, work.join(name)).unwrap();
        };

        // 확인한 뒤에 바뀌는 차례를 그대로 밟는다. 아래의 경합만으로는 이 순간이 드물게 맞아, 링크를 따라가도 대개 통과한다.
        for name in ["ok.html", "ok.txt"] {
            turn(name, false);
            let real = work.join(name).canonicalize().unwrap();
            turn(name, true);
            match shelf.file(real.to_str().unwrap(), Platform::Darwin) {
                Ok(t @ Target(What::Page(_))) => {
                    let (_, args) = command(&t, Platform::Darwin, &|| SAFARI.to_owned());
                    assert_eq!(args[..2], ["-b".to_owned(), SAFARI.to_owned()]);
                }
                got => assert!(name == "ok.txt" && got.is_err(), "{name}: {got:?}"),
            }
            std::fs::remove_file(&real).unwrap();
        }

        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            let _stop = Stop(&stop);
            s.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    for name in ["ok.html", "ok.txt"] {
                        turn(name, false);
                        turn(name, true);
                    }
                }
            });
            // 횟수만 세면 바꾸는 스레드가 늦게 뜰 때 아무것도 보지 못하고 끝난다. 둘 다 볼 때까지 한다.
            let (mut tries, mut pages, mut copies) = (0, 0, 0);
            let start = Instant::now();
            while tries < TRIES || pages == 0 || copies == 0 {
                assert!(
                    start.elapsed() < LIMIT,
                    "{LIMIT:?} 안에 보통 파일일 때를 만나지 못했다: 시도 {tries}, 웹 페이지 {pages}, 복사 {copies}"
                );
                let page = tries % 2 == 0;
                let at = work.join(if page { "ok.html" } else { "ok.txt" });
                // `Tools::real_file` 과 같은 일.
                let Ok(real) = at.canonicalize() else {
                    continue;
                };
                tries += 1;
                let Ok(t) = shelf.file(real.to_str().unwrap(), Platform::Darwin) else {
                    continue;
                };
                let (_, args) = command(&t, Platform::Darwin, &|| SAFARI.to_owned());
                if page {
                    assert_eq!(args[..2], ["-b".to_owned(), SAFARI.to_owned()]);
                    pages += 1;
                } else {
                    let to = Path::new(&args[0]);
                    assert!(to.starts_with(&shelf.dir) && args[0].ends_with(".txt"));
                    assert!(std::fs::symlink_metadata(to).unwrap().is_file());
                    assert_eq!(std::fs::read(to).unwrap(), b"TEXT");
                    copies += 1;
                }
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn only_old_folders_of_ours_are_swept() {
        let f = Folder::new("sweep");
        let old = std::time::SystemTime::now() - LEFT_FOR - Duration::from_secs(60);
        for name in ["open-1", "open-2", "open-x"] {
            let at = f.0.join(name);
            std::fs::create_dir(&at).unwrap();
            if name != "open-2" {
                std::fs::File::open(&at).unwrap().set_modified(old).unwrap();
            }
        }
        sweep(&f.0);
        let left = |n: &str| f.0.join(n).exists();
        assert!(!left("open-1"));
        assert!(left("open-2") && left("open-x"));
    }
}
