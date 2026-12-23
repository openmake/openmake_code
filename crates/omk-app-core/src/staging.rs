//! 업데이트 파일을 두는 자리 — 지원 폴더 아래 `updates`. 임시 폴더에 두지 않는다: exec 샌드박스가 임시 폴더 쓰기를 열어 두어, 명령의 자식이
//! sha256 을 맞춘 뒤 설치하기 전에 파일을 바꿔 놓을 수 있다. 지원 폴더는 그 쓰기 허용에 들지 않는다(샌드박스 프로파일도 거기 산다).
//!
//! 자리가 뚫려도 바뀐 파일을 쓰지 않게, 설치 직전에 폴더·파일의 꼴과 sha256 을 다시 본다([`Staged::verify`]).

use std::fs::{File, Metadata, OpenOptions};
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::download;

/// 남은 폴더를 이만큼 지난 뒤에 치운다 — 교체 스크립트가 아직 쓰는 중에 앱을 다시 켜도 지우지 않는다.
const KEEP_DIR: Duration = Duration::from_secs(60 * 60);
/// 실패 창이 가리키는 기록은 사용자가 볼 때까지 둔다.
const KEEP_LOG: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// 받아서 한 번 맞춰 본 파일. 맞아야 하는 sha256 을 함께 들고 다닌다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    /// `<지원 폴더>/updates/<새 폴더>/<파일>`.
    pub path: PathBuf,
    /// 소문자 16진 64자.
    pub sha256: String,
}

impl Staged {
    /// 설치 직전의 확인. 꼴이 다르면 `PermissionDenied`, 내용이 다르면 `InvalidData`.
    /// 돌려주는 파일을 쥐고 있는 동안 Windows 에서는 다른 프로세스가 이 파일을 고치거나 지우거나 옮기지 못한다.
    pub fn verify(&self) -> Result<File> {
        let dir = self.path.parent().ok_or(ErrorKind::NotFound)?;
        check_dir(dir.parent().ok_or(ErrorKind::NotFound)?)?;
        check_dir(dir)?;
        let seen = std::fs::symlink_metadata(&self.path)?;
        let mut file = open(&self.path)?;
        check_file(&seen, &file.metadata()?)?;
        if download::sha256(&mut file)? != self.sha256 {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(file)
    }

    /// 받은 폴더째 지운다.
    pub fn discard(&self) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

pub fn root(support: &Path) -> PathBuf {
    support.join("updates")
}

/// 받을 새 폴더(0700). 이미 있는 자리는 쓰지 않는다. `root` 가 링크이거나 남의 것이면 실패한다.
pub fn fresh(root: &Path) -> Result<PathBuf> {
    if let Some(support) = root.parent() {
        std::fs::create_dir_all(support)?;
    }
    match make_dir(root) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    check_dir(root)?;
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(Error::other)?;
    let dir = root.join(format!("{}-{}", t.as_nanos(), std::process::id()));
    make_dir(&dir)?;
    check_dir(&dir)?;
    Ok(dir)
}

/// 지난 업데이트가 남긴 것을 치운다. 링크는 따라가지 않고 링크만 지운다.
pub fn sweep(root: &Path) {
    sweep_at(root, SystemTime::now());
}

fn sweep_at(root: &Path, now: SystemTime) {
    if check_dir(root).is_err() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        let Ok(m) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let keep = if m.is_dir() { KEEP_DIR } else { KEEP_LOG };
        let old = m
            .modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > keep);
        if old {
            let _ = if m.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
        }
    }
}

#[cfg(unix)]
fn make_dir(p: &Path) -> Result<()> {
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(p)
}

/// Windows 의 지원 폴더는 사용자 것이다(권한을 물려받는다).
#[cfg(windows)]
fn make_dir(p: &Path) -> Result<()> {
    std::fs::create_dir(p)
}

fn ensure(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(ErrorKind::PermissionDenied.into())
    }
}

/// 링크가 아닌 폴더이고, 이 사용자의 것이고, 남에게 열려 있지 않다.
fn check_dir(p: &Path) -> Result<()> {
    let m = std::fs::symlink_metadata(p)?;
    ensure(m.is_dir() && private(&m))
}

#[cfg(unix)]
fn private(m: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    m.uid() == rustix::process::getuid().as_raw() && m.mode() & 0o077 == 0
}

#[cfg(windows)]
fn private(_: &Metadata) -> bool {
    true
}

/// 보통 파일이고, 본 것과 연 것이 같고, 다른 이름(하드링크)으로 고칠 길이 없다.
#[cfg(unix)]
fn check_file(seen: &Metadata, opened: &Metadata) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    ensure(
        seen.is_file()
            && private(opened)
            && opened.nlink() == 1
            && (seen.dev(), seen.ino()) == (opened.dev(), opened.ino()),
    )
}

#[cfg(windows)]
fn check_file(seen: &Metadata, opened: &Metadata) -> Result<()> {
    ensure(seen.is_file() && opened.is_file())
}

#[cfg(unix)]
fn open(p: &Path) -> Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(p)
}

/// 읽기만 나눈다 — 이 핸들이 열려 있는 동안 쓰기·삭제·이름 바꾸기가 거절된다. 링크는 따라가지 않고 링크 자신을 연다.
#[cfg(windows)]
fn open(p: &Path) -> Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(p)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    use super::{KEEP_DIR, KEEP_LOG, Staged, fresh, root, sweep_at};

    /// `good` 의 sha256.
    const SHA: &str = "770e607624d689265ca6c44884d0807d9b054d23c473c106c72be9de08b7376c";

    struct Tmp(PathBuf);

    impl Tmp {
        fn new(tag: &str) -> Tmp {
            let d = std::env::temp_dir().join(format!("omk-app-stg-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            Tmp(d)
        }

        fn staged(&self) -> Staged {
            let path = fresh(&root(&self.0)).unwrap().join("a.dmg");
            put(&path, "good");
            Staged {
                path,
                sha256: SHA.into(),
            }
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn put(p: &Path, s: &str) {
        std::fs::write(p, s).unwrap();
        #[cfg(unix)]
        chmod(p, 0o600);
    }

    #[cfg(unix)]
    fn chmod(p: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn refused(s: &Staged) -> std::io::ErrorKind {
        s.verify().unwrap_err().kind()
    }

    #[test]
    fn a_file_changed_after_the_check_is_refused() {
        let t = Tmp::new("changed");
        let s = t.staged();
        assert!(s.verify().is_ok());
        put(&s.path, "evil");
        assert_eq!(refused(&s), std::io::ErrorKind::InvalidData);
        s.discard();
        assert!(!s.path.parent().unwrap().exists());
        assert_eq!(refused(&s), std::io::ErrorKind::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn links_are_refused_even_with_the_same_content() {
        use std::os::unix::fs::symlink;
        const DENIED: std::io::ErrorKind = std::io::ErrorKind::PermissionDenied;
        let t = Tmp::new("links");
        // 하드링크 — 다른 이름으로 고칠 수 있다.
        let s = t.staged();
        std::fs::hard_link(&s.path, t.0.join("other")).unwrap();
        assert_eq!(refused(&s), DENIED);
        // 파일 자리의 심볼릭 링크.
        let s = t.staged();
        let real = t.0.join("real.dmg");
        std::fs::rename(&s.path, &real).unwrap();
        symlink(&real, &s.path).unwrap();
        assert!(s.verify().is_err());
        // 받은 폴더 자리의 링크.
        let s = t.staged();
        let dir = s.path.parent().unwrap();
        std::fs::rename(dir, t.0.join("moved")).unwrap();
        symlink(t.0.join("moved"), dir).unwrap();
        assert_eq!(refused(&s), DENIED);
        // `updates` 자리의 링크 — 받지도 않는다.
        std::fs::rename(root(&t.0), t.0.join("u")).unwrap();
        symlink(t.0.join("u"), root(&t.0)).unwrap();
        assert_eq!(fresh(&root(&t.0)).unwrap_err().kind(), DENIED);
    }

    #[cfg(unix)]
    #[test]
    fn the_folders_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let t = Tmp::new("mode");
        let s = t.staged();
        let dir = s.path.parent().unwrap();
        for d in [root(&t.0).as_path(), dir] {
            let mode = std::fs::metadata(d).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        chmod(dir, 0o777);
        assert_eq!(refused(&s), std::io::ErrorKind::PermissionDenied);
        chmod(dir, 0o700);
        chmod(&s.path, 0o666);
        assert_eq!(refused(&s), std::io::ErrorKind::PermissionDenied);
        chmod(&root(&t.0), 0o755);
        assert!(fresh(&root(&t.0)).is_err());
    }

    /// Windows 는 확인한 파일을 띄울 때까지 쥐고 있는다 — 그동안 바꿀 수 없다.
    #[cfg(windows)]
    #[test]
    fn a_verified_file_cannot_be_changed_while_it_is_held() {
        let t = Tmp::new("held");
        let s = t.staged();
        let held = s.verify().unwrap();
        assert!(std::fs::write(&s.path, "evil").is_err());
        assert!(std::fs::rename(&s.path, t.0.join("x")).is_err());
        assert!(std::fs::remove_file(&s.path).is_err());
        drop(held);
        assert!(std::fs::write(&s.path, "evil").is_ok());
    }

    #[test]
    fn leftovers_go_after_a_while() {
        let t = Tmp::new("sweep");
        let s = t.staged();
        let (dir, log) = (s.path.parent().unwrap(), root(&t.0).join("1.log"));
        put(&log, "x");
        let now = SystemTime::now();
        sweep_at(&root(&t.0), now);
        assert!(s.path.exists() && log.exists());
        sweep_at(&root(&t.0), now + KEEP_DIR * 2);
        assert!(!dir.exists() && log.exists());
        sweep_at(&root(&t.0), now + KEEP_LOG * 2);
        assert!(!log.exists());
    }
}
