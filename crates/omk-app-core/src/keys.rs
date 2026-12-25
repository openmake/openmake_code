//! API key 보관 — OS 보관함(macOS 키체인·Windows 자격 증명 관리자)에만 둔다. 파일·환경·로그에 쓰지 않는다. 격리 실행(시험)만 다르다:
//! OS 보관함을 보지 않고 격리 홈 안의 파일을 쓴다([`store`]).
//!
//! macOS 는 0.7.2 와 같은 일반 암호 항목(서비스 `cc.openmake.code`, 계정 `api-key`)이다. ad-hoc 서명은 빌드마다 신원이 달라 옛 항목을
//! 읽을 때마다 키체인 창이 뜰 수 있어, 읽은 값은 실행 동안 기억한다([`KeyCache`]).

use std::fmt;

#[cfg(any(target_os = "macos", windows))]
use crate::identity::Identity;

/// 키 값 — Debug 에 찍히지 않는다.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// 앞뒤 공백을 뺀 값. 비면 `None`.
    pub fn new(s: &str) -> Option<Secret> {
        let s = s.trim();
        (!s.is_empty()).then(|| Secret(s.to_owned()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(…)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadResult {
    Value(Secret),
    NotFound,
    /// 조회 실패·거부(키체인 창에서 거부 등).
    Failed,
}

/// 보관함 항목 하나.
pub trait KeyStore: Send {
    fn read(&self) -> ReadResult;
    /// 저장했으면 참.
    fn save(&self, key: &Secret) -> bool;
    /// 지웠거나 원래 없으면 참.
    fn delete(&self) -> bool;
}

/// 실행 동안의 기억 — 보관함은 처음 한 번만 읽는다.
pub struct KeyCache {
    store: Box<dyn KeyStore>,
    /// `None` = 아직 안 읽음, `Some(None)` = 읽었으나 없음·실패.
    cached: Option<Option<Secret>>,
}

impl KeyCache {
    pub fn new(store: Box<dyn KeyStore>) -> KeyCache {
        KeyCache {
            store,
            cached: None,
        }
    }

    pub fn load(&mut self) -> Option<Secret> {
        if self.cached.is_none() {
            self.cached = Some(match self.store.read() {
                ReadResult::Value(v) => Some(v),
                _ => None,
            });
        }
        self.cached.clone().flatten()
    }

    /// 저장 — `None` 이면 지운다. 실패해도 이번 실행은 새 값을 쓴다. 저장(삭제)했으면 참.
    pub fn save(&mut self, key: Option<&Secret>) -> bool {
        self.cached = Some(key.cloned());
        match key {
            Some(k) => self.store.save(k),
            None => self.store.delete(),
        }
    }

    /// 저장 없이 이번 실행에만 쓴다.
    pub fn remember(&mut self, key: Secret) {
        self.cached = Some(Some(key));
    }

    pub fn store(&self) -> &dyn KeyStore {
        self.store.as_ref()
    }
}

/// 이 실행의 보관함.
#[cfg(any(target_os = "macos", windows))]
pub fn store(id: &Identity) -> Box<dyn KeyStore> {
    open(id, &id.service)
}

/// 옛 앱(0.4.x)이 쓰던 항목.
#[cfg(any(target_os = "macos", windows))]
pub fn legacy_store(id: &Identity) -> Box<dyn KeyStore> {
    open(id, &id.legacy_service)
}

/// OS 보관함을 여는 곳은 여기뿐이다. 격리 실행은 이름을 바꿔도 자리가 사용자의 로그인 키체인이라, 시험이 거기에 항목을 남기고 다음 빌드(ad-hoc
/// 서명이라 신원이 다르다)가 그것을 읽을 때 허락 창이 뜬다 — 그래서 파일로 돌린다.
#[cfg(any(target_os = "macos", windows))]
fn open(id: &Identity, service: &str) -> Box<dyn KeyStore> {
    if id.isolated {
        Box::new(isolated::Store::new(&id.support_dir(), service))
    } else {
        Box::new(os::Store::new(service))
    }
}

/// 격리 실행의 보관함 — 지원 폴더 안의 파일(주인만 읽는다). 암호화하지 않는다: 시험용 키만 넣는 자리다.
#[cfg(any(target_os = "macos", windows))]
mod isolated {
    use std::fs::{self, OpenOptions};
    use std::io::{ErrorKind, Write};
    use std::path::{Path, PathBuf};

    use super::{KeyStore, ReadResult, Secret};

    pub(super) struct Store {
        file: PathBuf,
    }

    impl Store {
        pub(super) fn new(support: &Path, service: &str) -> Store {
            Store {
                file: support.join("isolated-keys").join(service),
            }
        }

        fn write(&self, key: &Secret) -> std::io::Result<()> {
            if let Some(dir) = self.file.parent() {
                fs::create_dir_all(dir)?;
            }
            let mut o = OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            o.open(&self.file)?.write_all(key.expose().as_bytes())
        }
    }

    impl KeyStore for Store {
        fn read(&self) -> ReadResult {
            match fs::read_to_string(&self.file) {
                Ok(s) => Secret::new(&s).map_or(ReadResult::NotFound, ReadResult::Value),
                Err(e) if e.kind() == ErrorKind::NotFound => ReadResult::NotFound,
                Err(_) => ReadResult::Failed,
            }
        }

        fn save(&self, key: &Secret) -> bool {
            self.delete() && self.write(key).is_ok()
        }

        fn delete(&self) -> bool {
            match fs::remove_file(&self.file) {
                Ok(()) => true,
                Err(e) => e.kind() == ErrorKind::NotFound,
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod os {
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };

    use super::{KeyStore, ReadResult, Secret};
    use crate::identity::KEY_ACCOUNT;

    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    pub(super) struct Store {
        service: String,
    }

    impl Store {
        pub(super) fn new(service: &str) -> Store {
            Store {
                service: service.to_owned(),
            }
        }
    }

    impl KeyStore for Store {
        fn read(&self) -> ReadResult {
            match get_generic_password(&self.service, KEY_ACCOUNT) {
                Ok(b) => String::from_utf8(b)
                    .ok()
                    .and_then(|s| Secret::new(&s))
                    .map_or(ReadResult::Failed, ReadResult::Value),
                Err(e) if e.code() == NOT_FOUND => ReadResult::NotFound,
                Err(_) => ReadResult::Failed,
            }
        }

        /// 지운 뒤 더한다(0.7.2 와 같다) — 있는 항목을 고치면 옛 빌드의 신원이 남아 읽을 때마다 창이 뜬다.
        fn save(&self, key: &Secret) -> bool {
            self.delete();
            set_generic_password(&self.service, KEY_ACCOUNT, key.expose().as_bytes()).is_ok()
        }

        fn delete(&self) -> bool {
            match delete_generic_password(&self.service, KEY_ACCOUNT) {
                Ok(()) => true,
                Err(e) => e.code() == NOT_FOUND,
            }
        }
    }
}

#[cfg(windows)]
mod os {
    use std::collections::HashMap;
    use std::sync::Arc;

    use keyring_core::api::CredentialStoreApi;
    use keyring_core::{Entry, Error};
    use windows_native_keyring_store::Store as Native;

    use super::{KeyStore, ReadResult, Secret};
    use crate::identity::KEY_ACCOUNT;

    /// 일반 자격 증명 하나. 이 PC 에만 둔다(`Local` — 로밍 프로필로 나가지 않는다).
    pub(super) struct Store {
        service: String,
        native: Option<Arc<Native>>,
    }

    impl Store {
        pub(super) fn new(service: &str) -> Store {
            Store {
                service: service.to_owned(),
                native: Native::new().ok(),
            }
        }

        fn entry(&self) -> Option<Entry> {
            let mods = HashMap::from([("persistence", "Local")]);
            self.native
                .as_ref()?
                .build(&self.service, KEY_ACCOUNT, Some(&mods))
                .ok()
        }
    }

    impl KeyStore for Store {
        fn read(&self) -> ReadResult {
            match self.entry().map(|e| e.get_password()) {
                Some(Ok(s)) => Secret::new(&s).map_or(ReadResult::NotFound, ReadResult::Value),
                Some(Err(Error::NoEntry)) => ReadResult::NotFound,
                _ => ReadResult::Failed,
            }
        }

        fn save(&self, key: &Secret) -> bool {
            self.entry()
                .is_some_and(|e| e.set_password(key.expose()).is_ok())
        }

        fn delete(&self) -> bool {
            let done = self.entry().map(|e| e.delete_credential());
            matches!(done, Some(Ok(()) | Err(Error::NoEntry)))
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod login_keychain_tests;

/// 시험용 보관함 — 여러 곳에서 같은 항목을 본다.
#[doc(hidden)]
pub mod testing {
    use std::sync::{Arc, Mutex, PoisonError};

    use super::{KeyStore, ReadResult, Secret};

    #[derive(Debug, Default)]
    pub struct Inner {
        pub value: Option<Secret>,
        pub reads: usize,
        pub refuse_read: bool,
        pub refuse_save: bool,
    }

    #[derive(Debug, Clone, Default)]
    pub struct MemoryStore(pub Arc<Mutex<Inner>>);

    impl MemoryStore {
        pub fn with(key: &str) -> MemoryStore {
            let s = MemoryStore::default();
            s.lock().value = Secret::new(key);
            s
        }

        pub fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }

        pub fn value(&self) -> Option<String> {
            self.lock().value.as_ref().map(|s| s.expose().to_owned())
        }
    }

    impl KeyStore for MemoryStore {
        fn read(&self) -> ReadResult {
            let mut i = self.lock();
            i.reads += 1;
            if i.refuse_read {
                return ReadResult::Failed;
            }
            i.value
                .clone()
                .map_or(ReadResult::NotFound, ReadResult::Value)
        }

        fn save(&self, key: &Secret) -> bool {
            let mut i = self.lock();
            if !i.refuse_save {
                i.value = Some(key.clone());
            }
            !i.refuse_save
        }

        fn delete(&self) -> bool {
            self.lock().value = None;
            true
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::testing::MemoryStore;
    use super::{KeyCache, Secret};

    #[test]
    fn the_store_is_read_once_and_the_value_is_not_printed() {
        let s = MemoryStore::with(" omk_live_a ");
        let mut c = KeyCache::new(Box::new(s.clone()));
        assert_eq!(c.load().unwrap().expose(), "omk_live_a");
        c.load();
        assert_eq!(s.lock().reads, 1);
        assert_eq!(format!("{:?}", c.load()), "Some(Secret(…))");
    }

    #[test]
    fn a_key_that_could_not_be_stored_is_used_for_this_run() {
        let s = MemoryStore::default();
        s.lock().refuse_save = true;
        let mut c = KeyCache::new(Box::new(s.clone()));
        assert!(!c.save(Secret::new("k").as_ref()));
        assert_eq!(c.load().unwrap().expose(), "k");
        assert_eq!(s.value(), None);
        assert!(c.save(None));
        assert_eq!(c.load(), None);
    }

    /// 실제 보관함 — 이 시험만의 항목을 만들고 지운다. macOS 는 `login_keychain_tests` 가 임시 홈의 키체인에서 한다.
    #[cfg(windows)]
    #[test]
    fn os_store_round_trip() {
        let name = format!("cc.openmake.code.test.{}", std::process::id());
        round_trip(&super::os::Store::new(&name));
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn an_isolated_run_keeps_its_keys_in_its_own_home() {
        use crate::identity::Identity;
        let home = std::env::temp_dir().join(format!("omk-app-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let id = Identity::new(home.to_str(), None).unwrap();
        let (store, legacy) = (super::store(&id), super::legacy_store(&id));
        round_trip(store.as_ref());
        // 다시 켜도 남고, 옛 앱의 항목과 섞이지 않는다.
        let k = Secret::new("omk_live_test").unwrap();
        assert!(store.save(&k));
        assert_eq!(super::store(&id).read(), super::ReadResult::Value(k));
        assert_eq!(legacy.read(), super::ReadResult::NotFound);
        let file = id.support_dir().join("isolated-keys").join(&id.service);
        assert!(file.starts_with(&home) && file.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// 없음 → 저장 → 덮어쓰기 → 지움.
    #[cfg(any(target_os = "macos", windows))]
    pub(super) fn round_trip(s: &dyn super::KeyStore) {
        use super::ReadResult;
        assert_eq!(s.read(), ReadResult::NotFound);
        assert!(s.delete());
        for v in ["omk_live_test_1", "omk_live_test_2"] {
            let k = Secret::new(v).unwrap();
            assert!(s.save(&k));
            assert_eq!(s.read(), ReadResult::Value(k));
        }
        assert!(s.delete());
        assert_eq!(s.read(), ReadResult::NotFound);
    }
}
