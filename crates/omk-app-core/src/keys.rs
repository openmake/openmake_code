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
    /// 한 항목에 들어가는 길이(UTF-16 단위). 상한이 없으면 `None`.
    fn room(&self) -> Option<usize> {
        None
    }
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

/// 모델 제공자 하나의 키. 그 키를 보낼 곳(주소의 출처 — 방식·호스트·포트)과 함께 둔다 — 연결의 주소는 다른 프로그램도 고치는 파일에 있어,
/// 바뀐 주소로 키가 나가지 않게 한다.
pub struct ProviderKey {
    store: Box<dyn KeyStore>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    Value(Secret),
    NotFound,
    /// 다른 곳에 보내려고 넣은 키다 — 다시 넣어야 한다.
    Elsewhere,
    /// 조회 실패·거부.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotSaved {
    /// 이 PC 의 보관함에는 키가 이 길이까지 들어간다.
    TooLong {
        max: usize,
    },
    Refused,
}

impl ProviderKey {
    pub fn new(store: Box<dyn KeyStore>) -> ProviderKey {
        ProviderKey { store }
    }

    pub fn read(&self, origin: &str) -> Kept {
        let kept = match self.store.read() {
            ReadResult::Value(kept) => kept,
            ReadResult::NotFound => return Kept::NotFound,
            ReadResult::Failed => return Kept::Failed,
        };
        kept.expose()
            .split_once('\n')
            .filter(|(of, _)| *of == origin)
            .and_then(|(_, key)| Secret::new(key))
            .map_or(Kept::Elsewhere, Kept::Value)
    }

    /// 들어가지 않는 키는 보관함에 닿기 전에 거른다 — 있던 키가 그대로 남는다.
    pub fn save(&self, origin: &str, key: &Secret) -> Result<(), NotSaved> {
        let units = |s: &str| s.encode_utf16().count();
        if let Some(room) = self.store.room() {
            let max = room.saturating_sub(units(origin) + 1);
            if units(key.expose()) > max {
                return Err(NotSaved::TooLong { max });
            }
        }
        // 출처와 키를 가르는 줄바꿈이 출처에 있으면 읽을 때 어긋난다.
        Secret::new(&format!("{origin}\n{}", key.expose()))
            .filter(|_| !origin.is_empty() && !origin.contains('\n'))
            .is_some_and(|kept| self.store.save(&kept))
            .then_some(())
            .ok_or(NotSaved::Refused)
    }

    /// 지웠거나 원래 없으면 참.
    pub fn delete(&self) -> bool {
        self.store.delete()
    }
}

/// 연결 `name` 의 키 자리. 항목과 (격리 실행의) 파일 이름이 되므로 `providers.json` 이 받는 이름만 연다.
#[cfg(any(target_os = "macos", windows))]
pub fn provider_key(id: &Identity, name: &str) -> Option<ProviderKey> {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_';
    let named = !name.is_empty() && name.len() <= 32 && name.bytes().all(ok);
    named.then(|| ProviderKey::new(open(id, &format!("{}.provider.{name}", id.service))))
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

    /// `CRED_MAX_CREDENTIAL_BLOB_SIZE`(2,560바이트)에 UTF-16 으로 들어가는 길이.
    const ROOM: usize = 2560 / 2;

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

        fn room(&self) -> Option<usize> {
            Some(ROOM)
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
        pub room: Option<usize>,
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

        fn room(&self) -> Option<usize> {
            self.lock().room
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::testing::MemoryStore;
    use super::{Kept, KeyCache, NotSaved, ProviderKey, Secret};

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

    const HOME: &str = "https://api.example.com";

    #[test]
    fn a_provider_key_goes_only_where_it_was_meant_to() {
        let s = MemoryStore::default();
        let p = ProviderKey::new(Box::new(s.clone()));
        let key = Secret::new("sk-test").unwrap();
        assert_eq!(p.read(HOME), Kept::NotFound);
        assert_eq!(p.save(HOME, &key), Ok(()));
        assert_eq!(p.read(HOME), Kept::Value(key.clone()));
        for other in [
            "http://api.example.com",
            "https://api.example.com:8443",
            "https://api.example.co",
            "",
        ] {
            assert_eq!(p.read(other), Kept::Elsewhere, "{other}");
        }
        // 출처 없이 넣은 값은 어디로도 주지 않는다.
        s.lock().value = Some(key.clone());
        assert_eq!(p.read(HOME), Kept::Elsewhere);
        for bad in ["", "https://a\nhttps://b"] {
            assert_eq!(p.save(bad, &key), Err(NotSaved::Refused));
        }
        s.lock().refuse_read = true;
        assert_eq!(p.read(HOME), Kept::Failed);
        assert!(p.delete());
        assert_eq!(s.value(), None);
    }

    #[test]
    fn a_key_too_long_for_the_store_keeps_the_old_one() {
        let s = MemoryStore::default();
        let max = 1280 - HOME.len() - 1;
        s.lock().room = Some(1280);
        let p = ProviderKey::new(Box::new(s.clone()));
        let key = |n: usize| Secret::new(&"k".repeat(n)).unwrap();
        assert_eq!(p.save(HOME, &key(max)), Ok(()));
        assert_eq!(s.value().unwrap().len(), 1280);
        assert_eq!(p.save(HOME, &key(max + 1)), Err(NotSaved::TooLong { max }));
        assert_eq!(p.read(HOME), Kept::Value(key(max)));
        s.lock().refuse_save = true;
        assert_eq!(p.save(HOME, &key(1)), Err(NotSaved::Refused));
    }

    /// 실제 보관함 — 이 시험만의 항목을 만들고 지운다. macOS 는 `login_keychain_tests` 가 임시 홈의 키체인에서 한다.
    #[cfg(windows)]
    #[test]
    fn os_store_round_trip() {
        let name = format!("cc.openmake.code.test.{}", std::process::id());
        round_trip(&super::os::Store::new(&name));
        provider_round_trip(&|| Box::new(super::os::Store::new(&name)));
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
        // 연결마다 한 항목이고, 앱의 키와 섞이지 않는다.
        let open = |name| super::provider_key(&id, name);
        provider_round_trip(&|| open("local").unwrap().store);
        let key = Secret::new("sk-test").unwrap();
        assert_eq!(open("local").unwrap().save(HOME, &key), Ok(()));
        assert_eq!(open("local").unwrap().read(HOME), Kept::Value(key));
        assert_eq!(open("other").unwrap().read(HOME), Kept::NotFound);
        assert!(
            matches!(store.read(), super::ReadResult::Value(k) if k.expose() == "omk_live_test")
        );
        for bad in ["", "../x", "A", "a.b", "a/b", &"a".repeat(33)] {
            assert!(open(bad).is_none(), "{bad}");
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

    /// 상한까지 찬 키를 저장하고, 다시 열어 읽고, 지운다.
    #[cfg(any(target_os = "macos", windows))]
    pub(super) fn provider_round_trip(open: &dyn Fn() -> Box<dyn super::KeyStore>) {
        let p = || ProviderKey::new(open());
        let max = open().room().unwrap_or(5000) - HOME.len() - 1;
        let key = Secret::new(&"k".repeat(max)).unwrap();
        assert_eq!(p().read(HOME), Kept::NotFound);
        assert_eq!(p().save(HOME, &key), Ok(()));
        assert_eq!(p().read(HOME), Kept::Value(key));
        assert_eq!(p().read("http://127.0.0.1:1"), Kept::Elsewhere);
        assert!(p().delete());
        assert_eq!(p().read(HOME), Kept::NotFound);
    }
}
