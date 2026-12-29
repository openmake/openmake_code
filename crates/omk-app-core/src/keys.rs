//! API key 보관 — OS 보관함(macOS 키체인·Windows 자격 증명 관리자)에만 둔다. 파일·환경·로그에 쓰지 않는다. 격리 실행(시험)만 다르다:
//! OS 보관함을 보지 않고 격리 홈 안의 파일을 쓴다([`store`]).
//!
//! macOS 는 0.7.2 와 같은 일반 암호 항목(서비스 `cc.openmake.code`, 계정 `api-key`)이다. ad-hoc 서명은 빌드마다 신원이 달라 옛 항목을
//! 읽을 때마다 키체인 창이 뜰 수 있어, 읽은 값은 실행 동안 기억한다([`KeyCache`]).

use std::fmt;

#[cfg(any(target_os = "macos", windows))]
use crate::identity::Identity;

/// 키 값 — Debug 에 찍히지 않고, 다 쓰면 메모리에서 지운다.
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

impl Drop for Secret {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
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
    fn save(&self, key: &Secret) -> Result<(), NotSaved>;
    /// 옛 판이 넘긴 것을 이 판의 신원으로 다시 넣는다. 넣을 수 없으면 있던 항목을 지우지 않는다.
    fn renew(&self, key: &Secret) -> Result<(), NotSaved> {
        self.save(key)
    }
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
    /// 읽지 못했다 — 키가 없는 것과 다르다.
    failed: bool,
}

impl KeyCache {
    pub fn new(store: Box<dyn KeyStore>) -> KeyCache {
        KeyCache {
            store,
            cached: None,
            failed: false,
        }
    }

    pub fn load(&mut self) -> Option<Secret> {
        if self.cached.is_none() {
            let read = self.store.read();
            self.failed = read == ReadResult::Failed;
            self.cached = Some(match read {
                ReadResult::Value(v) => Some(v),
                _ => None,
            });
        }
        self.cached.clone().flatten()
    }

    /// 보관함에 키가 없는 것을 확인했는가 — 아직 읽지 않았거나 읽지 못했으면 거짓이다.
    pub fn is_none(&self) -> bool {
        self.cached == Some(None) && !self.failed
    }

    /// 저장 — `None` 이면 지운다. 실패해도 이번 실행은 새 값을 쓴다. 저장(삭제)했으면 참.
    pub fn save(&mut self, key: Option<&Secret>) -> bool {
        self.cached = Some(key.cloned());
        self.failed = false;
        match key {
            Some(k) => self.store.save(k).is_ok(),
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
///
/// 읽은 것은 실행 동안 기억한다([`KeyCache`] 와 같은 까닭) — 연결마다 하나를 만들어 쥐고 쓴다. 키가 있는지 볼 때마다 새로 만들면 그때마다
/// 키체인 창이 뜰 수 있다.
pub struct ProviderKey {
    store: Box<dyn KeyStore>,
    /// 보관함에서 읽었거나 거기 넣은 것 — `None` 이면 아직 모른다.
    seen: Option<ReadResult>,
    /// `seen` 은 옛 판이 넘긴 것이다 — 이 판의 신원으로 아직 다시 넣지 않았다.
    handed: bool,
}

/// 업데이트 때 새 판에 넘기는 연결의 키 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelKey {
    pub name: String,
    /// 키를 보낼 곳.
    pub origin: String,
    pub key: Secret,
    /// 넣을 때 파일에 있던 키의 지문([`mark`]).
    pub mark: Option<String>,
}

/// 지문의 길이 — 소금 16바이트와 SHA-256 을 16진수로.
const MARK_LEN: usize = 96;

/// `beside` 의 지문. 나중에 같은 글인지만 가린다 — 파일의 키를 보관함에 한 벌 더 두지 않는다.
fn mark(beside: &str, salt: &[u8]) -> String {
    let mut all = salt.to_vec();
    all.extend(beside.as_bytes());
    let hash = ring::digest::digest(&ring::digest::SHA256, &all);
    let bytes = salt.iter().chain(hash.as_ref());
    bytes.map(|b| format!("{b:02x}")).collect()
}

fn new_mark(beside: &str) -> Option<String> {
    use ring::rand::SecureRandom;
    let mut salt = [0; 16];
    ring::rand::SystemRandom::new().fill(&mut salt).ok()?;
    Some(mark(beside, &salt))
}

/// 소금을 꺼낸다. 지문의 꼴이 아니면 `None`.
fn salt(mark: &str) -> Option<Vec<u8>> {
    let ok = mark.len() == MARK_LEN && mark.bytes().all(|b| b.is_ascii_hexdigit());
    let pairs = mark.as_bytes().chunks(2).take(16);
    let byte = |p: &[u8]| u8::from_str_radix(std::str::from_utf8(p).ok()?, 16).ok();
    ok.then(|| pairs.map(byte).collect()).flatten()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    Value(Secret),
    NotFound,
    /// 다른 곳에 보내려고 넣은 키다 — 다시 넣어야 한다.
    Elsewhere,
    /// 넣은 뒤에 `providers.json` 의 키가 바뀌었다 — 사용자가 나중에 적은 것은 파일의 것이다.
    Outdated,
    /// 조회 실패·거부.
    Failed,
}

/// 저장하지 못한 까닭. [`NotSaved::Lost`] 가 아니면 있던 키는 그대로다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotSaved {
    /// 이 PC 의 보관함에는 키가 이 길이까지 들어간다.
    TooLong { max: usize },
    /// 보관함이 받지 않았거나, 보낼 곳이 출처가 아니다.
    Refused,
    /// 있던 키를 지운 뒤 새 키를 넣지 못했다 — 둘 다 없으니 다시 넣어야 한다.
    Lost,
}

/// 요청을 만드는 쪽이 내는 꼴 그대로의 출처인가. 다른 꼴로 넣으면 읽을 때 어긋난다.
fn is_origin(s: &str) -> bool {
    url::Url::parse(s).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https") && u.origin().ascii_serialization() == s
    })
}

impl ProviderKey {
    pub fn new(store: Box<dyn KeyStore>) -> ProviderKey {
        ProviderKey {
            store,
            seen: None,
            handed: false,
        }
    }

    /// `beside` 는 지금 파일에 적힌 키를 가리키는 글이다 — 없으면 비어 있고, 그때는 견주지 않는다.
    pub fn read(&mut self, origin: &str, beside: &str) -> Kept {
        let kept = match self.current() {
            ReadResult::Value(kept) => kept,
            ReadResult::NotFound => return Kept::NotFound,
            ReadResult::Failed => return Kept::Failed,
        };
        let Some((of, key, was)) = parts(kept) else {
            return Kept::Elsewhere;
        };
        let changed = |was: &str| salt(was).is_none_or(|s| mark(beside, &s) != was);
        if of != origin {
            Kept::Elsewhere
        } else if !beside.is_empty() && was.is_some_and(changed) {
            Kept::Outdated
        } else {
            Kept::Value(key)
        }
    }

    /// 보관함에 있는 그대로. 바꾸기 전에 쥐었다가 [`restore`](Self::restore) 에 준다.
    pub fn current(&mut self) -> &ReadResult {
        self.seen.get_or_insert_with(|| self.store.read())
    }

    /// `was` 로 되돌린다. 읽지 못했던 것은 되돌릴 수 없다.
    pub fn restore(&mut self, was: &ReadResult) -> bool {
        if self.current() == was {
            return true;
        }
        match was {
            ReadResult::Value(kept) => {
                let done = self.store.save(kept);
                match done {
                    Ok(()) => self.seen = Some(was.clone()),
                    Err(NotSaved::Lost) => self.seen = Some(ReadResult::NotFound),
                    Err(_) => return false,
                }
                self.handed = false;
                done.is_ok()
            }
            ReadResult::NotFound => self.delete(),
            ReadResult::Failed => false,
        }
    }

    /// 이미 읽었거나 넣은 키와 그 보낼 곳. 보관함을 새로 보지 않는다.
    pub fn held(&self, name: &str) -> Option<ModelKey> {
        let Some(ReadResult::Value(kept)) = &self.seen else {
            return None;
        };
        let (origin, key, mark) = parts(kept)?;
        Some(ModelKey {
            name: name.to_owned(),
            origin: origin.to_owned(),
            key,
            mark: mark.map(str::to_owned),
        })
    }

    /// 옛 판이 넘긴 키를 기억한다. 보관함은 건드리지 않는다 — 옛 판의 항목을 읽으면 창이 뜬다.
    pub fn receive(&mut self, k: &ModelKey) {
        let marked = k.mark.as_deref().is_none_or(|m| salt(m).is_some());
        if self.seen.is_none() && is_origin(&k.origin) && marked {
            let kept = joined(&k.origin, &k.key, k.mark.as_deref());
            self.seen = Some(ReadResult::Value(kept));
            self.handed = true;
        }
    }

    /// 넘겨받은 것을 이 판의 신원으로 다시 넣는다. 그럴 것이 없으면 `None`, 넣지 못했으면 거짓 — 이번 실행은 기억한 것을 쓴다.
    pub fn renew(&mut self) -> Option<bool> {
        let Some(ReadResult::Value(kept)) = self.seen.as_ref().filter(|_| self.handed) else {
            return None;
        };
        self.handed = false;
        Some(self.store.renew(kept).is_ok())
    }

    /// 들어가지 않는 키는 보관함에 닿기 전에 거른다 — 있던 키가 그대로 남는다.
    /// `beside` 는 이 저장이 끝났을 때 파일에 적혀 있을 키를 가리키는 글이다([`read`](Self::read)).
    pub fn save(&mut self, origin: &str, key: &Secret, beside: &str) -> Result<(), NotSaved> {
        let Some(mark) = new_mark(beside).filter(|_| is_origin(origin)) else {
            return Err(NotSaved::Refused);
        };
        let units = |s: &str| s.encode_utf16().count();
        if let Some(room) = self.store.room() {
            let max = room.saturating_sub(units(origin) + MARK_LEN + 2);
            if units(key.expose()) > max {
                return Err(NotSaved::TooLong { max });
            }
        }
        let kept = joined(origin, key, Some(&mark));
        let done = self.store.save(&kept);
        match done {
            Ok(()) => self.seen = Some(ReadResult::Value(kept)),
            Err(NotSaved::Lost) => self.seen = Some(ReadResult::NotFound),
            // 있던 항목이 그대로다 — 넘겨받은 것이면 아직 다시 넣어야 한다.
            Err(_) => return done,
        }
        self.handed = false;
        done
    }

    /// 지웠거나 원래 없으면 참.
    pub fn delete(&mut self) -> bool {
        let done = self.store.delete();
        if done {
            self.seen = Some(ReadResult::NotFound);
            self.handed = false;
        }
        done
    }
}

/// 보관함에 넣는 꼴 — 보낼 곳, 키, 지문이 한 줄씩. 지문이 없던 판의 항목은 두 줄이다.
fn joined(origin: &str, key: &Secret, mark: Option<&str>) -> Secret {
    let mark = mark.map_or_else(String::new, |m| format!("\n{m}"));
    Secret(format!("{origin}\n{}{mark}", key.expose()))
}

fn parts(kept: &Secret) -> Option<(&str, Secret, Option<&str>)> {
    let (origin, rest) = kept.expose().split_once('\n')?;
    let (key, mark) = match rest.split_once('\n') {
        Some((key, mark)) => (key, Some(mark)),
        None => (rest, None),
    };
    Some((origin, Secret::new(key)?, mark))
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

    use super::{KeyStore, NotSaved, ReadResult, Secret};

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

        fn save(&self, key: &Secret) -> Result<(), NotSaved> {
            let had = self.file.exists();
            if !self.delete() {
                return Err(NotSaved::Refused);
            }
            self.write(key).map_err(|_| {
                // 쓰다 만 것을 키로 읽지 않게 한다.
                self.delete();
                if had {
                    NotSaved::Lost
                } else {
                    NotSaved::Refused
                }
            })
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

    use super::{KeyStore, NotSaved, ReadResult, Secret};
    use crate::identity::KEY_ACCOUNT;

    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    fn gone(service: &str) -> bool {
        match delete_generic_password(service, KEY_ACCOUNT) {
            Ok(()) => true,
            Err(e) => e.code() == NOT_FOUND,
        }
    }

    /// 있던 항목은 이 판의 것이 아니라 고칠 수 없고 지운 뒤 더해야 한다. 지우기 앞에 다른 이름의 빈 항목을 넣어 본다 — 키체인이 잠겼거나
    /// 받지 않으면 여기서 멈추고 있던 것이 남는다.
    pub(super) fn renew_with(
        service: &str,
        key: &str,
        add: impl Fn(&str, &str) -> bool,
        gone: impl Fn(&str) -> bool,
    ) -> Result<(), NotSaved> {
        let trial = format!("{service}.new");
        let can = gone(&trial) && add(&trial, "-");
        gone(&trial);
        if !can || !gone(service) {
            return Err(NotSaved::Refused);
        }
        match add(service, key) {
            true => Ok(()),
            false => Err(NotSaved::Lost),
        }
    }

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
        fn save(&self, key: &Secret) -> Result<(), NotSaved> {
            let gone = delete_generic_password(&self.service, KEY_ACCOUNT).is_ok();
            set_generic_password(&self.service, KEY_ACCOUNT, key.expose().as_bytes()).map_err(
                |_| {
                    if gone {
                        NotSaved::Lost
                    } else {
                        NotSaved::Refused
                    }
                },
            )
        }

        fn renew(&self, key: &Secret) -> Result<(), NotSaved> {
            let add = |s: &str, v: &str| set_generic_password(s, KEY_ACCOUNT, v.as_bytes()).is_ok();
            renew_with(&self.service, key.expose(), add, gone)
        }

        fn delete(&self) -> bool {
            gone(&self.service)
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

    use super::{KeyStore, NotSaved, ReadResult, Secret};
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

        /// 있는 항목을 덮어쓴다 — 실패하면 있던 것이 남는다.
        fn save(&self, key: &Secret) -> Result<(), NotSaved> {
            self.entry()
                .and_then(|e| e.set_password(key.expose()).ok())
                .ok_or(NotSaved::Refused)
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

    use super::{KeyStore, NotSaved, ReadResult, Secret};

    #[derive(Debug, Default)]
    pub struct Inner {
        pub value: Option<Secret>,
        pub reads: usize,
        pub refuse_read: bool,
        pub refuse_save: bool,
        /// 다음에 넣을 때 한 번만 있던 것을 잃는다.
        pub lose_once: bool,
        /// 저장이 있던 값을 지운 뒤 실패한다(macOS 는 지우고 더한다).
        pub lose_on_save: bool,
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

        fn save(&self, key: &Secret) -> Result<(), NotSaved> {
            let mut i = self.lock();
            if std::mem::take(&mut i.lose_once) {
                i.value = None;
                return Err(NotSaved::Lost);
            }
            if i.lose_on_save && i.value.take().is_some() {
                return Err(NotSaved::Lost);
            }
            if i.refuse_save || i.lose_on_save {
                return Err(NotSaved::Refused);
            }
            i.value = Some(key.clone());
            Ok(())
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
    use super::{Kept, KeyCache, ModelKey, NotSaved, ProviderKey, Secret};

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
        let open = || ProviderKey::new(Box::new(s.clone()));
        let key = Secret::new("sk-test").unwrap();
        assert_eq!(open().read(HOME, ""), Kept::NotFound);
        assert_eq!(open().save(HOME, &key, ""), Ok(()));
        assert_eq!(open().read(HOME, ""), Kept::Value(key.clone()));
        for other in [
            "http://api.example.com",
            "https://api.example.com:8443",
            "https://api.example.co",
            "",
        ] {
            assert_eq!(open().read(other, ""), Kept::Elsewhere, "{other}");
        }
        // 출처 없이 넣은 값은 어디로도 주지 않는다.
        s.lock().value = Some(key);
        assert_eq!(open().read(HOME, ""), Kept::Elsewhere);
        s.lock().refuse_read = true;
        assert_eq!(open().read(HOME, ""), Kept::Failed);
        assert!(open().delete());
        assert_eq!(s.value(), None);
    }

    /// 다른 꼴로 넣으면 저장했다고 하고 읽을 때 주지 않는다.
    #[test]
    fn a_key_is_kept_only_for_an_origin() {
        let s = MemoryStore::default();
        let mut p = ProviderKey::new(Box::new(s.clone()));
        let key = Secret::new("sk-test").unwrap();
        for bad in [
            "",
            "null",
            "api.example.com",
            " https://api.example.com",
            "https://api.example.com\r",
            "https://a\nhttps://b",
            "https://api.example.com/",
            "https://api.example.com/v1",
            "https://API.example.com",
            "https://api.example.com:443",
            "https://user:pw@api.example.com",
            "ftp://api.example.com",
            "file:///tmp",
        ] {
            assert_eq!(p.save(bad, &key, ""), Err(NotSaved::Refused), "{bad:?}");
        }
        assert_eq!(s.value(), None);
        for good in [
            HOME,
            "http://127.0.0.1:11434",
            "http://[::1]:8080",
            "https://xn--pi-6kc.example.com",
        ] {
            assert_eq!(p.save(good, &key, ""), Ok(()), "{good}");
            assert_eq!(p.read(good, ""), Kept::Value(key.clone()), "{good}");
        }
    }

    /// 있는지 볼 때마다 보관함에 가면 그때마다 키체인 창이 뜰 수 있다. 거절한 것도 다시 묻지 않는다.
    #[test]
    fn a_provider_key_is_read_from_the_store_once() {
        let s = MemoryStore::with(&format!("{HOME}\nsk-old"));
        let open = || ProviderKey::new(Box::new(s.clone()));
        let key = |k: &str| Kept::Value(Secret::new(k).unwrap());
        let mut p = open();
        assert_eq!(p.read(HOME, ""), key("sk-old"));
        assert_eq!(p.read("https://b.example.com", ""), Kept::Elsewhere);
        assert_eq!((p.read(HOME, ""), s.lock().reads), (key("sk-old"), 1));
        // 넣고 지운 것은 읽지 않고 안다.
        assert_eq!(p.save(HOME, &Secret::new("sk-new").unwrap(), ""), Ok(()));
        assert_eq!(p.read(HOME, ""), key("sk-new"));
        assert!(p.delete());
        assert_eq!((p.read(HOME, ""), s.lock().reads), (Kept::NotFound, 1));

        s.lock().refuse_read = true;
        let mut p = open();
        assert_eq!(
            (p.read(HOME, ""), p.read(HOME, "")),
            (Kept::Failed, Kept::Failed)
        );
        assert_eq!(s.lock().reads, 2);
    }

    #[test]
    fn a_save_that_failed_tells_whether_the_old_key_is_left() {
        let s = MemoryStore::default();
        let max = 1280 - HOME.len() - super::MARK_LEN - 2;
        s.lock().room = Some(1280);
        let mut p = ProviderKey::new(Box::new(s.clone()));
        let key = |n: usize| Secret::new(&"k".repeat(n)).unwrap();
        assert_eq!(p.save(HOME, &key(max), ""), Ok(()));
        assert_eq!(s.value().unwrap().len(), 1280);
        assert_eq!(
            p.save(HOME, &key(max + 1), ""),
            Err(NotSaved::TooLong { max })
        );
        assert_eq!(p.read(HOME, ""), Kept::Value(key(max)));
        s.lock().refuse_save = true;
        assert_eq!(p.save(HOME, &key(1), ""), Err(NotSaved::Refused));
        assert_eq!(p.read(HOME, ""), Kept::Value(key(max)));

        s.lock().lose_on_save = true;
        assert_eq!(p.save(HOME, &key(1), ""), Err(NotSaved::Lost));
        assert_eq!((p.read(HOME, ""), s.value()), (Kept::NotFound, None));
        // 잃을 것이 없었으면 잃었다고 하지 않는다.
        assert_eq!(p.save(HOME, &key(1), ""), Err(NotSaved::Refused));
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
        assert_eq!(store.save(&k), Ok(()));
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
        assert_eq!(open("local").unwrap().save(HOME, &key, ""), Ok(()));
        assert_eq!(open("local").unwrap().read(HOME, ""), Kept::Value(key));
        assert_eq!(open("other").unwrap().read(HOME, ""), Kept::NotFound);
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
            assert_eq!(s.save(&k), Ok(()));
            assert_eq!(s.read(), ReadResult::Value(k));
        }
        assert!(s.delete());
        assert_eq!(s.read(), ReadResult::NotFound);
    }

    /// 넘겨받은 키는 보관함을 읽지 않고 쓰이고, 한 번만 다시 넣는다. 넣지 못해도 있던 항목과 기억이 남는다.
    #[test]
    fn a_handed_key_is_used_without_a_read_and_stored_again_once() {
        let store = MemoryStore::with(&format!("{HOME}\nold"));
        let open = || ProviderKey::new(Box::new(store.clone()));
        let k = Secret::new("handed").unwrap();
        let of = |origin: &str, key: &Secret| ModelKey {
            name: "a".to_owned(),
            origin: origin.to_owned(),
            key: key.clone(),
            mark: None,
        };
        let mut p = open();
        assert_eq!(p.held("a"), None);
        assert_eq!(p.renew(), None);
        p.receive(&of("https://api.example.com/v1", &k));
        // 지문의 꼴이 아닌 것이 오면 통째로 버린다.
        p.receive(&ModelKey {
            mark: Some("0f".to_owned()),
            ..of(HOME, &k)
        });
        assert_eq!(p.held("a"), None);
        p.receive(&of(HOME, &k));
        assert_eq!(p.held("a"), Some(of(HOME, &k)));
        assert_eq!(p.read(HOME, ""), Kept::Value(k.clone()));
        store.lock().refuse_save = true;
        assert_eq!(p.renew(), Some(false));
        assert_eq!(store.value().unwrap(), format!("{HOME}\nold"));
        assert_eq!(p.read(HOME, ""), Kept::Value(k.clone()));
        store.lock().refuse_save = false;

        let mut p = open();
        p.receive(&of(HOME, &k));
        assert_eq!((p.renew(), p.renew()), (Some(true), None));
        assert_eq!(store.value().unwrap(), format!("{HOME}\nhanded"));
        assert_eq!(store.lock().reads, 0);

        // 그 사이 사용자가 넣거나 지운 것을 넘겨받은 것으로 덮지 않는다.
        let mut p = open();
        p.receive(&of(HOME, &k));
        let new = Secret::new("typed").unwrap();
        assert_eq!((p.save(HOME, &new, ""), p.renew()), (Ok(()), None));
        assert_eq!(p.held("a").unwrap().key, new);
        let mut p = open();
        p.receive(&of(HOME, &k));
        assert_eq!((p.delete(), p.renew(), p.held("a")), (true, None, None));
        // 이미 아는 것이 먼저다.
        p.receive(&of(HOME, &k));
        assert_eq!(p.held("a"), None);
    }

    /// 같은 키의 지문도 넣을 때마다 다르다 — 지문만 보고 두 연결의 키가 같은지 알 수 없다.
    #[test]
    fn a_mark_is_salted() {
        let marks = ["value:k", "value:k"].map(|k| super::new_mark(k).unwrap());
        assert_ne!(marks[0], marks[1]);
        assert!(marks.iter().all(|m| m.len() == super::MARK_LEN));
        for m in &marks {
            let salt = super::salt(m).unwrap();
            assert_eq!(&super::mark("value:k", &salt), m);
            assert_ne!(&super::mark("value:j", &salt), m);
        }
    }

    /// 넣을 수 없는 키체인이면 있던 항목을 지우지 않는다.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_old_item_goes_only_after_a_trial() {
        use std::cell::RefCell;
        use std::collections::BTreeMap;
        let run = |refuse: &str| {
            let items = RefCell::new(BTreeMap::from([("s".to_owned(), "old".to_owned())]));
            let add = |s: &str, v: &str| {
                let ok = refuse != "add" && !(refuse == "last" && s == "s");
                if ok {
                    items.borrow_mut().insert(s.to_owned(), v.to_owned());
                }
                ok
            };
            let gone = |s: &str| {
                let ok = !(refuse == "delete" && s == "s");
                if ok {
                    items.borrow_mut().remove(s);
                }
                ok
            };
            let r = super::os::renew_with("s", "new", add, gone);
            (r, items.into_inner().into_iter().collect::<Vec<_>>())
        };
        let left = |v: &str| vec![("s".to_owned(), v.to_owned())];
        assert_eq!(run(""), (Ok(()), left("new")));
        assert_eq!(run("add"), (Err(NotSaved::Refused), left("old")));
        assert_eq!(run("delete"), (Err(NotSaved::Refused), left("old")));
        assert_eq!(run("last"), (Err(NotSaved::Lost), Vec::new()));
    }

    /// 상한까지 찬 키를 저장하고, 다시 열어 읽고, 지운다.
    #[cfg(any(target_os = "macos", windows))]
    pub(super) fn provider_round_trip(open: &dyn Fn() -> Box<dyn super::KeyStore>) {
        // 기억이 아니라 보관함에서 읽게 그때마다 새로 연다.
        let p = || ProviderKey::new(open());
        let max = open().room().unwrap_or(5000) - HOME.len() - super::MARK_LEN - 2;
        let key = Secret::new(&"k".repeat(max)).unwrap();
        assert_eq!(p().read(HOME, ""), Kept::NotFound);
        assert_eq!(p().save(HOME, &key, ""), Ok(()));
        assert_eq!(p().read(HOME, ""), Kept::Value(key));
        assert_eq!(p().read("http://127.0.0.1:1", ""), Kept::Elsewhere);
        assert!(p().delete());
        assert_eq!(p().read(HOME, ""), Kept::NotFound);
    }
}
