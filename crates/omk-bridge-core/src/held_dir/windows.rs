//! 연 폴더(Windows) — 드라이브부터 그 폴더까지 모두 연 채로 둔다. 쥔 동안에는 그 위의 어느 폴더도 이름을 바꾸거나 지우거나 링크로
//! 바꿔 놓을 수 없어, 그 아래를 경로로 만들고 지워도 확인한 그 자리다.
//!
//! 지우기 권한을 나누지 않고(`FILE_SHARE_DELETE` 없이) 연 폴더는 이름을 바꾸거나 지우지 못하고, 안의 것이 열려 있는 폴더는 NTFS 가 이름을
//! 바꿔 주지 않는다. 링크 자체를 여는 방식(`FILE_FLAG_OPEN_REPARSE_POINT`)이라 이미 링크로 바뀐 자리는 여기서 드러난다.
//!
//! 남는 틈 — **빈** 폴더는 붙잡고 있어도 그 자리에서 junction 으로 바꿀 수 있다(속성 쓰기는 공유 방식이 막지 않는다). 확인과 만들기 사이의 한
//! 호출 안에 그렇게 하면 폴더 밖에 빈 폴더·빈 파일이 생길 수 있다. 내용은 확인한 뒤에만 쓰고, 지우기는 지울 것이 든 폴더(비어 있지 않다)를
//! 붙잡으므로 해당하지 않는다.

use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use super::HeldError;
use crate::file_id::{fstat, lstat};
use crate::node_path::{dirname, join};
use crate::open_real::options;

const FILE_LIST_DIRECTORY: u32 = 0x1;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_WRITE: u32 = 0x2;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const ERROR_SHARING_VIOLATION: i32 = 32;
/// 남이 그 폴더를 지우거나 옮기는 중이면 잠깐 기다려 다시 연다.
const RETRIES: u32 = 20;
const RETRY_WAIT: Duration = Duration::from_millis(5);

/// 폴더 자체를(링크면 링크를) 이름 바꾸기·지우기를 막은 채 연다.
fn open_dir(p: &str) -> Result<File, Error> {
    let open = |access| {
        OpenOptions::new()
            .access_mode(access)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(p)
    };
    match open(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES) {
        // 지나갈 수만 있는 폴더 — 공유 방식은 듣지 않지만 안의 것을 쥐므로 이름은 바뀌지 않는다.
        Err(e) if e.kind() == ErrorKind::PermissionDenied => open(FILE_READ_ATTRIBUTES),
        r => r,
    }
}

/// 없는 것은 이미 지워진 것이다.
fn gone(r: Result<(), Error>, syscall: &'static str, p: String) -> Result<(), HeldError> {
    match r {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(HeldError::Io(e, syscall, p)),
        _ => Ok(()),
    }
}

/// 링크가 아닌 폴더인가 — 물을 때마다 다시 읽는다.
fn is_plain(f: &File) -> bool {
    f.metadata().is_ok_and(|m| m.is_dir())
}

pub(crate) struct HeldDir {
    path: String,
    /// 위에서 아래로.
    dirs: Vec<(String, File)>,
}

impl HeldDir {
    /// `real`(realpath 로 푼 폴더)을 붙잡는다.
    pub(crate) fn open(real: &str) -> Result<HeldDir, HeldError> {
        let mut held = HeldDir {
            path: real.to_owned(),
            dirs: Vec::new(),
        };
        // 드라이브(`C:\`)·공유(`\\서버\공유\`)의 뿌리는 바뀌지 않는다.
        let mut chain: Vec<&str> = Path::new(real)
            .ancestors()
            .filter(|p| p.parent().is_some())
            .filter_map(Path::to_str)
            .collect();
        chain.reverse();
        for p in chain {
            held.push(p, p == real)?;
        }
        // 여는 동안 위가 바뀌었다가 돌아왔으면 연 것이 그 자리의 것이 아니다. 이제는 모두 쥐고 있어 바뀌지 않는다.
        for (p, f) in &held.dirs {
            match (lstat(p), fstat(f)) {
                (Ok(now), Ok(opened)) if now.id == opened.id && opened.meta.is_dir() => {}
                _ => return Err(HeldError::Changed),
            }
        }
        Ok(held)
    }

    /// `must` 가 아니면(위쪽 폴더) 열지 못해도 넘어간다 — 권한이 없는 상위 폴더 때문에 되던 일이 안 되면 안 된다. 아래를 쥐므로 이름은
    /// 바뀌지 않는다.
    fn push(&mut self, p: &str, must: bool) -> Result<(), HeldError> {
        let mut left = if must { RETRIES } else { 0 };
        let f = loop {
            match open_dir(p) {
                Ok(f) => break f,
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                    return Err(HeldError::Changed);
                }
                Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) && left > 0 => {
                    left -= 1;
                    std::thread::sleep(RETRY_WAIT);
                }
                Err(e) if must => return Err(HeldError::Io(e, "open", p.to_owned())),
                Err(_) => return Ok(()),
            }
        };
        if !is_plain(&f) {
            return Err(HeldError::Changed);
        }
        self.dirs.push((p.to_owned(), f));
        Ok(())
    }

    /// 붙잡은 폴더 안에 (없으면) 폴더를 만들고 그것까지 붙잡는다.
    pub(crate) fn make_child(&mut self, name: &str) -> Result<(), HeldError> {
        let p = join(&[&self.path, name]);
        if let Err(e) = std::fs::create_dir(&p) {
            // 이미 있는 폴더는 그대로 쓴다. 파일이 있으면 만들 수 없는 자리다(링크는 아래에서 바뀐 자리로 본다).
            let file = || std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file());
            if e.kind() != ErrorKind::AlreadyExists || file() {
                return Err(HeldError::Io(e, "mkdir", p));
            }
        }
        self.push(&p, true)?;
        // 방금까지 빈 폴더였다 — 그 사이 링크로 바뀌었으면 만든 것은 다른 곳에 있다.
        if self
            .dirs
            .iter()
            .rev()
            .nth(1)
            .is_some_and(|(_, f)| !is_plain(f))
        {
            return Err(HeldError::Changed);
        }
        self.path = p;
        Ok(())
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// 새 파일을 배타적으로 만들어 쓰기로 연다.
    pub(crate) fn create_file(&self, name: &str) -> Result<File, HeldError> {
        let p = join(&[&self.path, name]);
        options()
            .write(true)
            .create_new(true)
            .open(&p)
            .map_err(|e| HeldError::Io(e, "open", p))
    }

    /// 파일·링크 하나를 지운다(없으면 그만).
    pub(crate) fn unlink(&self, name: &str) -> Result<(), HeldError> {
        let p = join(&[&self.path, name]);
        gone(crate::fs_kinds::unlink(&p), "unlink", p)
    }

    /// 통째로 지운다 — 링크는 링크만, 없으면 그만. 폴더의 안쪽은 std 의 `remove_dir_all` 이 연 폴더 기준으로 지우고 링크를 따라가지 않는다.
    pub(crate) fn remove(&self, name: &str, _unlock: bool) -> Result<(), HeldError> {
        let p = join(&[&self.path, name]);
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.is_dir() => {
                let real = crate::realpath::native(&p);
                if real.is_ok_and(|real| dirname(&real) == self.path) {
                    gone(std::fs::remove_dir_all(&p), "rmdir", p)
                } else {
                    Err(HeldError::Changed)
                }
            }
            Ok(_) => self.unlink(name),
            Err(e) => gone(Err(e), "lstat", p),
        }
    }
}
