//! 연 폴더(macOS·Linux) — 모든 호출이 연 폴더의 디스크립터 기준이고, 이름 자리의 심링크는 따라가지 않는다.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::ErrorKind;

use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;

use super::HeldError;
use crate::constants::HELD_DEPTH_MAX;
use crate::open_real::{is_link_error, is_opened_at, options_dir};

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
/// 새 파일의 권한(umask 가 깎는다) — `fs.writeFile` 과 같다.
const NEW_FILE: Mode = Mode::from_raw_mode(0o666);
const NEW_DIR: Mode = Mode::from_raw_mode(0o777);

pub(crate) struct HeldDir {
    dir: File,
    /// 오류 문구에 쓰는 실제 경로.
    path: String,
}

fn name_of(name: &str) -> Result<CString, HeldError> {
    CString::new(name).map_err(|e| HeldError::Io(e.into(), "open", name.to_owned()))
}

/// 없는 것은 이미 지워진 것이다.
fn ignore_missing(r: Result<(), HeldError>) -> Result<(), HeldError> {
    match r {
        Err(e) if e.is_missing() => Ok(()),
        r => r,
    }
}

impl HeldDir {
    /// `real`(realpath 로 푼 폴더)을 연다.
    pub(crate) fn open(real: &str) -> Result<HeldDir, HeldError> {
        // 심링크가 끼어들면 macOS 는 ELOOP, Linux 는 ENOTDIR(O_DIRECTORY 와 함께일 때)
        let dir = options_dir().read(true).open(real).map_err(|e| {
            if is_link_error(&e) || e.kind() == ErrorKind::NotADirectory {
                HeldError::Changed
            } else {
                HeldError::Io(e, "open", real.to_owned())
            }
        })?;
        if !is_opened_at(&dir, real) {
            return Err(HeldError::Changed);
        }
        Ok(HeldDir {
            dir,
            path: real.to_owned(),
        })
    }

    fn at(&self, name: &CStr) -> String {
        format!("{}/{}", self.path, name.to_string_lossy())
    }

    /// 마지막 이름의 심링크는 따라가지 않으므로 `ELOOP` 는 그 자리가 바뀐 것이다.
    fn failed(&self, e: Errno, syscall: &'static str, name: &CStr) -> HeldError {
        if e == Errno::LOOP {
            HeldError::Changed
        } else {
            HeldError::Io(e.into(), syscall, self.at(name))
        }
    }

    /// 하위 폴더를 연다 — 그 자리가 심링크면 열리지 않는다.
    fn child(&self, name: &CStr) -> Result<HeldDir, HeldError> {
        let fd = rustix::fs::openat(&self.dir, name, DIR, Mode::empty()).map_err(|e| match e {
            Errno::NOTDIR => HeldError::Changed, // 심링크도 O_DIRECTORY 와 함께면 이것이다
            e => self.failed(e, "open", name),
        })?;
        Ok(HeldDir {
            dir: File::from(fd),
            path: self.at(name),
        })
    }

    /// 하위 폴더를 (없으면 만들어) 열고 그리로 내려간다.
    pub(crate) fn make_child(&mut self, name: &str) -> Result<(), HeldError> {
        *self = self.sub(name)?;
        Ok(())
    }

    /// 하위 폴더를 (없으면 만들어) 연다.
    pub(crate) fn sub(&self, name: &str) -> Result<HeldDir, HeldError> {
        let name = name_of(name)?;
        match rustix::fs::mkdirat(&self.dir, &name, NEW_DIR) {
            Err(e) if e != Errno::EXIST => return Err(self.failed(e, "mkdir", &name)),
            _ => {}
        }
        self.child(&name)
    }

    /// 새 파일을 배타적으로 만들어 쓰기로 연다.
    pub(crate) fn create_file(&self, name: &str) -> Result<File, HeldError> {
        let name = name_of(name)?;
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        rustix::fs::openat(&self.dir, &name, flags, NEW_FILE)
            .map(File::from)
            .map_err(|e| self.failed(e, "open", &name))
    }

    /// 이름 하나를 심링크로 둔다 — 그 이름이 이미 있으면 그대로 둔다.
    pub(crate) fn symlink(&self, target: &str, name: &str) -> Result<(), HeldError> {
        let name = name_of(name)?;
        match rustix::fs::symlinkat(target, &self.dir, &name) {
            Err(e) if e != Errno::EXIST => Err(self.failed(e, "symlink", &name)),
            _ => Ok(()),
        }
    }

    /// 이 폴더를 마지막으로 쓴 때를 지금으로.
    pub(crate) fn touch(&self) -> Result<(), HeldError> {
        self.dir
            .set_modified(std::time::SystemTime::now())
            .map_err(|e| HeldError::Io(e, "utime", self.path.clone()))
    }

    fn entries(&self) -> Result<Vec<(CString, FileType)>, HeldError> {
        let io = |e: Errno| HeldError::Io(e.into(), "scandir", self.path.clone());
        let mut out = Vec::new();
        for entry in Dir::read_from(&self.dir).map_err(io)? {
            let entry = entry.map_err(io)?;
            let name = entry.file_name();
            if name != c"." && name != c".." {
                out.push((name.to_owned(), entry.file_type()));
            }
        }
        Ok(out)
    }

    /// 안의 이름들(UTF-8 이 아닌 것은 뺀다).
    pub(crate) fn names(&self) -> Result<Vec<String>, HeldError> {
        let all = self.entries()?;
        Ok(all
            .into_iter()
            .filter_map(|(n, _)| n.into_string().ok())
            .collect())
    }

    /// (폴더인가, 마지막으로 바뀐 때 — 유닉스 초). 없으면 `None`.
    #[allow(clippy::unnecessary_cast)] // 칸의 크기가 OS 마다 다르다
    fn look(&self, name: &CStr) -> Result<Option<(bool, i64)>, HeldError> {
        match rustix::fs::statat(&self.dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(s) => {
                let dir = FileType::from_raw_mode(s.st_mode) == FileType::Directory;
                Ok(Some((dir, s.st_mtime as i64)))
            }
            Err(Errno::NOENT) => Ok(None),
            Err(e) => Err(self.failed(e, "lstat", name)),
        }
    }

    /// 이름 하나가 그 시각(유닉스 ms) 전에 마지막으로 바뀌었는가 — 없으면 거짓.
    pub(crate) fn older_than(&self, name: &str, before_ms: i64) -> Result<bool, HeldError> {
        let seen = self.look(&name_of(name)?)?;
        Ok(seen.is_some_and(|(_, s)| s.saturating_mul(1000) < before_ms))
    }

    /// 파일·심링크 하나를 지운다(없으면 그만).
    pub(crate) fn unlink(&self, name: &str) -> Result<(), HeldError> {
        self.unlink_at(&name_of(name)?)
    }

    fn unlink_at(&self, name: &CStr) -> Result<(), HeldError> {
        let r = rustix::fs::unlinkat(&self.dir, name, AtFlags::empty());
        ignore_missing(r.map_err(|e| self.failed(e, "unlink", name)))
    }

    /// 통째로 지운다 — 심링크는 링크만, 없으면 그만. 내려가는 폴더마다 연 채로 지우므로, 도중에 어느 자리가 심링크로 바뀌어도 그 너머는
    /// 건드리지 않는다. `unlock` 이면 쓰기를 막아 둔 폴더(Go 모듈 캐시)도 풀고 지운다 — 코어가 만든 캐시를 치울 때만 쓴다.
    pub(crate) fn remove(&self, name: &str, unlock: bool) -> Result<(), HeldError> {
        let name = name_of(name)?;
        match self.look(&name)? {
            None => Ok(()),
            Some((true, _)) => self.remove_dir(&name, 0, unlock),
            Some((false, _)) => self.unlink_at(&name),
        }
    }

    fn remove_dir(&self, name: &CStr, depth: usize, unlock: bool) -> Result<(), HeldError> {
        if depth >= HELD_DEPTH_MAX {
            return Err(HeldError::TooDeep(self.at(name)));
        }
        let dir = match self.child(name) {
            Err(e) if e.is_missing() => return Ok(()),
            r => r?,
        };
        if unlock {
            let r = rustix::fs::fchmod(&dir.dir, Mode::RWXU);
            r.map_err(|e| self.failed(e, "chmod", name))?;
        }
        let mut dirs = Vec::new();
        for (entry, kind) in dir.entries()? {
            let is_dir = match kind {
                FileType::Unknown => dir.look(&entry)?.is_some_and(|(d, _)| d),
                k => k == FileType::Directory,
            };
            if is_dir {
                dirs.push(entry);
            } else {
                dir.unlink_at(&entry)?;
            }
        }
        for d in dirs {
            dir.remove_dir(&d, depth + 1, unlock)?;
        }
        drop(dir);
        let r = rustix::fs::unlinkat(&self.dir, name, AtFlags::REMOVEDIR);
        ignore_missing(r.map_err(|e| self.failed(e, "rmdir", name)))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{HELD_DEPTH_MAX, HeldDir, HeldError};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// `in`(붙잡는 폴더)와 `out`(심링크 너머, 안에 `keep`).
    struct Lab(String);
    impl Lab {
        fn new(tag: &str) -> Lab {
            let raw = std::env::temp_dir().join(format!("omk-held-{tag}-{}", std::process::id()));
            for d in ["in", "out"] {
                fs::create_dir_all(raw.join(d)).unwrap();
            }
            fs::write(raw.join("out/keep"), "").unwrap();
            Lab(crate::realpath::native(raw).unwrap())
        }
        fn at(&self, rel: &str) -> String {
            format!("{}/{rel}", self.0)
        }
        fn hold(&self) -> HeldDir {
            HeldDir::open(&self.at("in")).ok().unwrap()
        }
    }
    impl Drop for Lab {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn said<T>(r: Result<T, HeldError>) -> String {
        r.err()
            .map_or("ok".to_owned(), |e| e.text(|| "바뀜".to_owned()))
    }

    #[test]
    fn a_link_is_neither_held_nor_entered() {
        let l = Lab::new("link");
        symlink(l.at("out"), l.at("in/d")).unwrap();
        assert_eq!(said(HeldDir::open(&l.at("in/d"))), "바뀜");
        assert_eq!(said(l.hold().sub("d")), "바뀜");
        // 링크만 지운다.
        assert_eq!(said(l.hold().remove("d", true)), "ok");
        assert!(fs::symlink_metadata(l.at("in/d")).is_err());
        assert!(fs::exists(l.at("out/keep")).unwrap());
    }

    /// 붙잡은 뒤 그 자리가 바뀌어도 붙잡은 폴더에서만 만들고 지운다.
    #[test]
    fn work_stays_in_the_held_folder_after_it_is_moved() {
        let l = Lab::new("moved");
        fs::create_dir_all(l.at("in/d/e")).unwrap();
        let held = l.hold();
        fs::rename(l.at("in"), l.at("old")).unwrap();
        symlink(l.at("out"), l.at("in")).unwrap();
        fs::create_dir_all(l.at("out/d/e")).unwrap();
        held.create_file("new").ok().unwrap();
        held.sub("sub").ok().unwrap();
        held.remove("d", false).ok().unwrap();
        assert!(fs::exists(l.at("old/new")).unwrap() && fs::exists(l.at("old/sub")).unwrap());
        assert!(!fs::exists(l.at("old/d")).unwrap());
        assert!(fs::exists(l.at("out/d/e")).unwrap());
        assert!(!fs::exists(l.at("out/new")).unwrap() && !fs::exists(l.at("out/sub")).unwrap());
    }

    #[test]
    fn a_locked_folder_is_opened_only_when_asked() {
        let l = Lab::new("locked");
        fs::create_dir_all(l.at("in/d/m")).unwrap();
        fs::write(l.at("in/d/m/x"), "").unwrap();
        fs::set_permissions(l.at("in/d/m"), fs::Permissions::from_mode(0o500)).unwrap();
        let refused = said(l.hold().remove("d", false));
        assert_eq!(
            refused,
            format!("EACCES: permission denied, unlink '{}'", l.at("in/d/m/x"))
        );
        assert_eq!(said(l.hold().remove("d", true)), "ok");
        assert!(!fs::exists(l.at("in/d")).unwrap());
    }

    /// 단계마다 디스크립터 하나를 쥐므로 깊이에 끝이 있다.
    #[test]
    fn a_folder_too_deep_is_refused() {
        let l = Lab::new("deep");
        let mut dir = l.hold().sub("d").ok().unwrap();
        for _ in 0..HELD_DEPTH_MAX {
            dir = dir.sub("d").ok().unwrap();
        }
        let refused = said(l.hold().remove("d", false));
        assert!(refused.starts_with("폴더가 너무 깊어 지우지 않았습니다(256단계): "));
        // 절반으로 나누면 지울 수 있다.
        let mut half = l.hold();
        for _ in 0..HELD_DEPTH_MAX / 2 {
            half = half.sub("d").ok().unwrap();
        }
        half.remove("d", false).ok().unwrap();
        assert_eq!(said(l.hold().remove("d", false)), "ok");
    }
}
