//! 허용한 명령의 전용 도구 캐시 — 연결 폴더마다 하나(`~/.openmake/exec-cache/<키>`, TS `exec-cache.ts`). 왜 나누는지는
//! `constants::EXEC_CACHE_SUBPATH`.
//!
//! 이 폴더 안은 샌드박스 안의 자식이 마음대로 바꾼다. 그래서 샌드박스 밖의 코어가 그 안을 만지는 일(폴더·링크 만들기, 오래된 것 지우기)은 모두
//! 연 폴더 기준으로 한다(`held_dir`) — 심링크를 심어 두어도 그 너머를 건드리지 않는다. 키가 되는 폴더 자신은 샌드박스가 옮기지 못한다.
//!
//! 샌드박스가 있는 OS(macOS·Linux)에서만 쓰므로 빌드 OS 와 상관없이 POSIX 경로다.

use crate::constants::{EXEC_CACHE_ENV, EXEC_CACHE_KEY_LENGTH, EXEC_CACHE_SUBPATH};
use crate::node_path::posix as node_path;

/// 전용 캐시들을 모아 두는 폴더 — `moved`(환경변수 `EXEC_CACHE_DIR_ENV`)로 옮길 수 있다(절대경로만).
pub fn base(home: &str, moved: Option<&str>) -> String {
    match moved.filter(|p| p.starts_with('/')) {
        Some(p) => node_path::join(&[p]),
        None => node_path::join(&[home, EXEC_CACHE_SUBPATH]),
    }
}

/// 이 연결 폴더(실경로)의 전용 캐시.
pub fn dir(base: &str, root: &str) -> String {
    let hash = ring::digest::digest(&ring::digest::SHA256, root.as_bytes());
    let mut key: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    key.truncate(EXEC_CACHE_KEY_LENGTH);
    node_path::join(&[base, &key])
}

/// 도구를 전용 캐시로 보내는 환경변수.
pub fn env(dir: &str) -> Vec<(String, String)> {
    EXEC_CACHE_ENV
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.replace("{cache}", dir)))
        .collect()
}

#[cfg(unix)]
pub(crate) use on_disk::{locate, prune, ready};

#[cfg(unix)]
mod on_disk {
    use super::{base, dir};
    use crate::constants::{
        EXEC_CACHE_KEEP_MS, EXEC_CACHE_KEY_LENGTH, EXEC_CACHE_LINKS, EXEC_CACHE_SHARED_TMP_SUFFIX,
        EXEC_CACHE_TMP, EXEC_TMP_KEEP_MS,
    };
    use crate::held_dir::{HeldDir, HeldError};
    use crate::node_path::{basename, dirname, join};
    use std::os::unix::fs::DirBuilderExt;

    /// 나만 보는 폴더를 (상위까지) 만든다 — 있으면 그대로.
    fn make_private(p: &str) -> std::io::Result<()> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(p)
    }

    /// 연결할 때 — 모으는 폴더를 만들고 이 폴더의 캐시 자리를 실경로로 돌려준다. 만들 수 없으면 만들었을 자리(그 명령의 캐시 쓰기만
    /// 실패한다). 없는 홈은 만들지 않는다 — 홈을 풀지 못하면 프로파일을 만들지 못해 거절하는 판정(fail-closed)이 풀린다.
    pub(crate) fn locate(home: &str, moved: Option<&str>, root: &str) -> String {
        let base = base(home, moved);
        if !std::path::Path::new(home).is_dir() {
            return dir(&base, root);
        }
        let real = make_private(&base).and_then(|()| crate::realpath::native(&base));
        dir(real.as_deref().unwrap_or(&base), root)
    }

    fn text(e: HeldError) -> String {
        e.text(|| "전용 캐시 자리가 바뀌었습니다".to_owned())
    }

    /// 명령을 띄우기 직전 — 캐시·임시 폴더와 사용자 설정 링크를 갖춘다. 이미 있으면 확인만 한다.
    pub(crate) fn ready(home: &str, dir: &str) -> Result<(), String> {
        make_private(dir).map_err(|e| crate::node_error::format(&e, "mkdir", Some(dir)))?;
        let fill = || -> Result<(), HeldError> {
            let held = HeldDir::open(dir)?;
            held.touch()?; // 마지막으로 쓴 때 — `prune` 이 본다
            held.sub(EXEC_CACHE_TMP)?;
            for (sub, from, names) in EXEC_CACHE_LINKS {
                let child = held.sub(sub)?;
                for name in *names {
                    let target = join(&[home, from, name]);
                    if std::fs::metadata(&target).is_ok() {
                        child.symlink(&target, name)?;
                    }
                }
            }
            Ok(())
        };
        fill().map_err(text)
    }

    /// 임시 폴더 하나에서 오래된 것을 지운다.
    fn prune_tmp(tmp: &HeldDir, before: i64) -> Result<(), HeldError> {
        for name in tmp.names()? {
            if tmp.older_than(&name, before)? {
                tmp.remove(&name, true)?;
            }
        }
        Ok(())
    }

    fn is_key(name: &str) -> bool {
        let key = name
            .strip_suffix(EXEC_CACHE_SHARED_TMP_SUFFIX)
            .unwrap_or(name);
        key.len() == EXEC_CACHE_KEY_LENGTH
            && key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    /// 연결 뒤 첫 명령 때 뒤에서 — 오래 쓰지 않은 다른 폴더의 캐시와, 이 폴더의 오래된 임시 파일을 지운다. `now` 는 유닉스 ms.
    pub(crate) fn prune(dir: &str, now: i64) -> Result<(), String> {
        let (cache_before, tmp_before) = (
            now.saturating_sub_unsigned(EXEC_CACHE_KEEP_MS),
            now.saturating_sub_unsigned(EXEC_TMP_KEEP_MS),
        );
        let mine = basename(dir);
        let shared = format!("{mine}{EXEC_CACHE_SHARED_TMP_SUFFIX}");
        let clean = || -> Result<(), HeldError> {
            let base = HeldDir::open(&dirname(dir))?;
            let names = base.names()?;
            for name in names.iter().filter(|n| is_key(n)) {
                if *name != mine && *name != shared && base.older_than(name, cache_before)? {
                    base.remove(name, true)?;
                }
            }
            if names.contains(&shared) {
                prune_tmp(&base.sub(&shared)?, tmp_before)?;
            }
            if names.contains(&mine) {
                prune_tmp(&base.sub(&mine)?.sub(EXEC_CACHE_TMP)?, tmp_before)?;
            }
            Ok(())
        };
        clean().map_err(text)
    }
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{base, dir, env, prune, ready};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, SystemTime};

    static SEQ: AtomicUsize = AtomicUsize::new(0);
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;

    #[test]
    fn each_folder_has_its_own_cache_under_home() {
        let b = base("/H", None);
        assert_eq!(b, "/H/.openmake/exec-cache");
        assert_eq!(base("/H", Some("/d/cache")), "/d/cache");
        assert_eq!(base("/H", Some("rel")), b);
        assert_ne!(dir(&b, "/work/a"), dir(&b, "/work/b"));
        for (k, v) in env("/C/k") {
            assert!(v.contains("/C/k/") && !v.contains('{'), "{k}={v}");
        }
    }

    /// `home`(사용자 설정), `base`(전용 캐시들), `out`(심어 둔 심링크 너머).
    struct Lab(String);
    impl Lab {
        fn new() -> Lab {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let raw =
                std::env::temp_dir().join(format!("omk-exec-cache-{}-{n}", std::process::id()));
            for d in ["home/.cargo", "home/.gradle/init.d", "base", "out"] {
                fs::create_dir_all(raw.join(d)).unwrap();
            }
            fs::write(raw.join("home/.cargo/config.toml"), "[net]\n").unwrap();
            fs::write(raw.join("out/keep"), "").unwrap();
            Lab(crate::realpath::native(raw).unwrap())
        }
        fn at(&self, rel: &str) -> String {
            format!("{}/{rel}", self.0)
        }
        fn cache(&self, root: &str) -> String {
            dir(&self.at("base"), root)
        }
        fn ready(&self, dir: &str) -> Result<(), String> {
            ready(&self.at("home"), dir)
        }
    }
    impl Drop for Lab {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn names(p: &str) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }
    /// `days` 뒤의 시각으로 치운다 — 파일의 시각을 옛날로 돌리는 대신.
    fn prune_after(dir: &str, days: i64) -> Result<(), String> {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap();
        prune(dir, i64::try_from(now.as_millis()).unwrap() + days * DAY_MS)
    }
    fn fresh_in(p: &str, days: u64) {
        let at = SystemTime::now() + Duration::from_secs(days * 24 * 60 * 60);
        fs::File::open(p).unwrap().set_modified(at).unwrap();
    }

    /// 있는 설정만 잇고, 두 번 불러도 같다.
    #[test]
    fn user_settings_are_linked() {
        let lab = Lab::new();
        let c = lab.cache("/work/a");
        lab.ready(&c).unwrap();
        lab.ready(&c).unwrap();
        assert_eq!(names(&format!("{c}/cargo")), ["config.toml"]);
        let read = fs::read_to_string(format!("{c}/cargo/config.toml")).unwrap();
        assert_eq!(read, "[net]\n");
        let linked = fs::read_link(format!("{c}/gradle/init.d")).unwrap();
        assert_eq!(linked.to_str().unwrap(), lab.at("home/.gradle/init.d"));
        assert_eq!(names(&format!("{c}/tmp")), [""; 0]);
        let mode = fs::metadata(&c).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    /// 캐시 안은 샌드박스 안의 자식이 바꾼다 — 심어 둔 심링크 너머에는 만들지도 지우지도 않는다.
    #[test]
    fn planted_links_are_not_followed() {
        for planted in ["cargo", "tmp"] {
            let lab = Lab::new();
            let c = lab.cache("/work/a");
            lab.ready(&c).unwrap();
            fs::remove_dir_all(format!("{c}/{planted}")).unwrap();
            symlink(lab.at("out"), format!("{c}/{planted}")).unwrap();
            assert!(lab.ready(&c).is_err());
            let _ = prune_after(&c, 365);
            assert_eq!(names(&lab.at("out")), ["keep"], "{planted}");
        }
    }

    /// 오래 쓰지 않은 다른 폴더의 캐시와 오래된 임시 파일만 지운다 — 읽기 전용 폴더(Go 모듈)도.
    #[test]
    fn only_stale_caches_and_temp_files_are_pruned() {
        let lab = Lab::new();
        let (mine, stale, recent) = (
            lab.cache("/work/a"),
            lab.cache("/work/b"),
            lab.cache("/work/c"),
        );
        lab.ready(&mine).unwrap();
        let module = format!("{stale}/go-mod/m");
        fs::create_dir_all(&module).unwrap();
        fs::write(format!("{module}/x.go"), "").unwrap();
        fs::set_permissions(&module, fs::Permissions::from_mode(0o500)).unwrap();
        fs::create_dir(&recent).unwrap();
        fs::create_dir(lab.at("base/not-a-key")).unwrap();
        let shared = format!("{mine}-tmp");
        fs::create_dir(&shared).unwrap();
        for d in [&format!("{mine}/tmp"), &shared] {
            for n in ["old", "new"] {
                fs::write(format!("{d}/{n}"), "").unwrap();
            }
            fresh_in(&format!("{d}/new"), 31);
        }
        fresh_in(&recent, 31);
        prune_after(&mine, 31).unwrap();
        let name = |p: &str| p.rsplit('/').next().unwrap().to_owned();
        let mut want = vec![
            name(&mine),
            name(&shared),
            name(&recent),
            "not-a-key".to_owned(),
        ];
        want.sort();
        assert_eq!(names(&lab.at("base")), want);
        assert_eq!(names(&format!("{mine}/tmp")), ["new"]);
        assert_eq!(names(&shared), ["new"]);
    }
}
