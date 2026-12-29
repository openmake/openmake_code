//! 모델 연결 창의 판정 — 이 PC 의 모델 서버 찾기, 적은 주소에 붙어 보기, 저장, 고르기, 지우기.
//!
//! 연결의 목록은 CLI 와 함께 쓰는 `~/.openmake/providers.json` 이고, 이 창에서 받은 키는 OS 보관함에만 둔다. 화면에는 키를 돌려주지 않는다 —
//! 있는지만 알린다. 상태([`Connect`])는 입출력을 하지 않고 할 일([`Step`])을 돌려준다. 망·파일·보관함은 [`Models`] 가 만지며, 키체인 창이나 파일의
//! 잠금에서 오래 멈출 수 있어 일꾼 스레드에서만 부른다.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError, TryLockError};

use omk_api::ApiError;
use omk_bridge_conn::endpoints::is_plain_remote_http;
use omk_bridge_host::visible;
use omk_desk::agent_config::CONTEXT_MIN;
use omk_desk::desk::CONTEXT_DEFAULT;
use omk_desk::front::Said;
use omk_desk::probe::{self, Found, Look, TestError};
use omk_desk::providers::{self, KeySource, Provider};
use serde::{Deserialize, Serialize};

use crate::dialog::{Message, Then};
use crate::key;
use crate::keys::{Kept, ModelKey, NotSaved, ProviderKey, ReadResult, Secret};
use crate::l10n::{Given, Line, Strings, Text, Told};
use crate::said;

/// `설명서 열기` 가 여는 곳. 화면이 주소를 정하지 않는다.
pub const GUIDE: &str = "https://github.com/openmake/openmake_code/blob/main/crates/omk-cli/README.md#서버-없이-쓰기직접-연결";
/// 터미널용 실행 파일을 받는 법.
pub const CLI_GUIDE: &str =
    "https://github.com/openmake/openmake_code/blob/main/README.md#터미널-cli";

/// 실제로 붙여 확인한 서버 — `omk-cli/README.md` 의 표와 같다. 나머지는 찾아 주되 확인하지 않았다고 알린다.
const CHECKED: [&str; 2] = ["Ollama", "llama.cpp"];
const NAME_MAX: usize = 32;
/// 화면에 줄 모델의 수.
const MODELS_MAX: usize = 1_000;

// ── 일꾼 스레드의 일 ──

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    List,
    Find,
    Test {
        base_url: String,
        key: Option<Secret>,
    },
    Save(New),
    Use(String),
    Forget(String),
}

/// 저장할 연결.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct New {
    name: String,
    base_url: String,
    key: Option<Secret>,
    model: String,
    context_tokens: Option<usize>,
    /// 같은 이름의 연결을 바꿔도 된다고 답했다.
    agreed: bool,
    /// 저장된 연결에 키를 넣는 것이다 — 파일의 키 칸과 주소는 건드리지 않는다.
    known: bool,
}

/// 까닭과 그것을 보일 칸.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    at: At,
    said: Told,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum At {
    Address,
    Key,
    Name,
    Context,
    /// 어느 칸의 것도 아니다.
    Form,
}

impl At {
    fn text(self, text: Text) -> Fault {
        Fault {
            at: self,
            said: text.into(),
        }
    }

    fn key(self, key: &'static str) -> Fault {
        self.text(Text::key(key))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    Listed(Listing),
    Found(Vec<Found>),
    Tested(Result<Look, Fault>),
    /// 파일이나 보관함을 고친 결과와, 그 뒤의 목록.
    Changed(Result<Change, Fault>, Listing),
    /// 일꾼이 답하지 못했다.
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// 읽지 못하는 파일이 있어 옮겼으면 옮긴 이름.
    Saved(Option<String>),
    /// 그 사이 같은 이름의 연결이 생겼다 — 아무것도 바꾸지 않았다.
    Taken,
    Made,
}

/// 파일에 있는 연결들.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    rows: Vec<Row>,
    /// 파일을 읽지 못한 까닭.
    error: Option<Told>,
}

/// 저장된 연결 하나. 키는 있는지만 있다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    name: String,
    base_url: String,
    model: Option<String>,
    context_tokens: Option<usize>,
    key: KeyState,
    /// 보관함까지 보고 안 것이다. 아니면 앱에 넣은 키가 따로 있을 수 있다.
    looked: bool,
    /// 지금 쓰는 연결.
    chosen: bool,
    /// 파일에 잘못 적혀 쓰지 못한다 — 이름과 이것만 안다.
    fault: Option<Told>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyState {
    None,
    /// 이 PC 의 보관함에 있다.
    Stored,
    /// `providers.json` 에 적혀 있다(CLI 가 만든 연결).
    File,
    Env {
        name: String,
    },
    /// 파일에 적힌 환경 변수가 이 앱에는 보이지 않는다 — 앱에 키를 넣어야 한다.
    EnvMissing {
        name: String,
    },
    /// 다른 주소로 보내려고 넣은 키다 — 다시 넣어야 한다.
    Elsewhere,
    /// 보관함이 열리지 않았다.
    Failed,
    /// 아직 보지 않았다. 보관함을 보면 키체인 창이 뜰 수 있어, 쓰는 연결만 본다.
    Unseen,
}

/// 앱이 그 연결에 쓸 키.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub state: KeyState,
    /// `state` 가 보관함·파일·환경 변수일 때만 있다.
    pub value: Option<Secret>,
}

type OpenKey = Box<dyn Fn(&str) -> Option<ProviderKey> + Send>;

/// 연결마다 [`ProviderKey`] 하나를 쥔다 — 볼 때마다 새로 만들면 그때마다 키체인 창이 뜰 수 있다.
struct Vault {
    open: OpenKey,
    held: BTreeMap<String, ProviderKey>,
}

impl Vault {
    fn of(&mut self, name: &str) -> Option<&mut ProviderKey> {
        if !self.held.contains_key(name) {
            self.held.insert(name.to_owned(), (self.open)(name)?);
        }
        self.held.get_mut(name)
    }
}

type Env = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// 파일·보관함·망. 앱에 하나만 둔다.
pub struct Models {
    /// `~/.openmake`.
    base: PathBuf,
    vault: Mutex<Vault>,
    env: Env,
    ports: Vec<(u16, &'static str)>,
}

impl Models {
    pub fn new(
        base: PathBuf,
        open: impl Fn(&str) -> Option<ProviderKey> + Send + 'static,
        env: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Models {
        Models {
            base,
            vault: Mutex::new(Vault {
                open: Box::new(open),
                held: BTreeMap::new(),
            }),
            env: Box::new(env),
            ports: probe::LOCAL_PORTS.to_vec(),
        }
    }

    /// 찾을 때 볼 포트를 바꾼다(시험용).
    #[must_use]
    pub fn looking_at(mut self, ports: Vec<(u16, &'static str)>) -> Models {
        self.ports = ports;
        self
    }

    fn vault<T>(&self, f: impl FnOnce(&mut Vault) -> T) -> T {
        f(&mut self.vault.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// 업데이트 때 새 판에 넘길 키 — 이미 읽었거나 넣은 것만. 넘기려고 보관함을 열면 창이 뜬다. 일꾼이 보관함을 쥐고 있으면(키체인 창에서
    /// 멈췄을 수 있다) 기다리지 않고 넘기지 않는다.
    pub fn held(&self) -> Vec<ModelKey> {
        let vault = match self.vault.try_lock() {
            Ok(v) => v,
            Err(TryLockError::Poisoned(v)) => v.into_inner(),
            Err(TryLockError::WouldBlock) => return Vec::new(),
        };
        let all = vault.held.iter();
        all.filter_map(|(name, k)| k.held(name)).collect()
    }

    /// 옛 판이 넘긴 키를 기억한다. 지금 `providers.json` 에 있고 보낼 곳이 같은 연결의 것만 — 그 사이 파일이 바뀌었으면 버린다. 보관함은
    /// 건드리지 않는다([`Models::renew`]).
    pub fn receive(&self, handed: Vec<ModelKey>) {
        if handed.is_empty() {
            return;
        }
        let all = providers::load(&self.base)
            .ok()
            .flatten()
            .unwrap_or_default();
        for h in handed {
            let same = |p: &Provider| probe::origin_of(&p.base_url) == h.origin;
            if all.get(&h.name).is_some_and(same) {
                self.vault(|v| {
                    if let Some(k) = v.of(&h.name) {
                        k.receive(&h);
                    }
                });
            }
        }
    }

    /// 넘겨받은 키를 이 판의 신원으로 다시 저장한다 — 저장한 수와 못 한 수. 일꾼 스레드에서 부른다.
    pub fn renew(&self) -> (usize, usize) {
        let names: Vec<String> = self.vault(|v| v.held.keys().cloned().collect());
        let mut n = (0, 0);
        for name in names {
            // 하나씩 쥔다 — 그 사이에 다른 일이 끼어들 수 있다.
            match self.vault(|v| v.held.get_mut(&name).and_then(ProviderKey::renew)) {
                Some(true) => n.0 += 1,
                Some(false) => n.1 += 1,
                None => {}
            }
        }
        n
    }

    /// 찾는 차례: 보관함 → 파일의 값 → 파일의 환경 변수. 보관함의 키가 다른 주소의 것이거나, 넣은 뒤에 사용자가 파일의 키를 바꿨으면 쓰지
    /// 않는다.
    pub fn key(&self, p: &Provider) -> Key {
        let origin = probe::origin_of(&p.base_url);
        let beside = beside(&p.key);
        let kept = self.vault(|v| {
            v.of(&p.name)
                .map_or(Kept::NotFound, |k| k.read(&origin, &beside))
        });
        if let Kept::Value(k) = kept {
            return Key {
                state: KeyState::Stored,
                value: Some(k),
            };
        }
        let written = self.written(p);
        match (&written.state, kept) {
            (KeyState::None, Kept::Elsewhere) => KeyState::Elsewhere.into(),
            (KeyState::None, Kept::Failed) => KeyState::Failed.into(),
            _ => written,
        }
    }

    /// 파일에 적힌 대로의 키.
    fn written(&self, p: &Provider) -> Key {
        match &p.key {
            KeySource::None => KeyState::None.into(),
            KeySource::Value(v) => Key {
                state: KeyState::File,
                value: Secret::new(v),
            },
            KeySource::Env(name) => match (self.env)(name).as_deref().and_then(Secret::new) {
                Some(k) => Key {
                    state: KeyState::Env { name: name.clone() },
                    value: Some(k),
                },
                None => KeyState::EnvMissing { name: name.clone() }.into(),
            },
        }
    }

    /// 보관함에 새로 묻지 않고 아는 만큼. 둘째는 보관함까지 보았는가다.
    fn known(&self, p: &Provider) -> (KeyState, bool) {
        if self.vault(|v| v.held.contains_key(&p.name)) {
            return (self.key(p).state, true);
        }
        let state = match self.written(p).state {
            KeyState::None | KeyState::EnvMissing { .. } => KeyState::Unseen,
            s => s,
        };
        (state, false)
    }

    fn list(&self) -> Listing {
        let all = match providers::load(&self.base) {
            Ok(all) => all.unwrap_or_default(),
            Err(why) => {
                return Listing {
                    rows: Vec::new(),
                    // 권한만 문제인 파일은 저장할 때도 옮기지 않는다 — 고칠 방법을 그대로 보인다.
                    error: Some(match providers::only_permissions(&self.base) {
                        Some(how) => file(&how),
                        None => Told {
                            text: Text::key(key!("connect.warning.file")),
                            given: vec![Given::Got(Some(key!("said.from.why")), why)],
                        },
                    }),
                };
            }
        };
        let row = |p: &Provider| {
            let chosen = all.default.as_deref() == Some(p.name.as_str());
            let (key, looked) = match chosen {
                true => (self.key(p).state, true),
                false => self.known(p),
            };
            Row {
                name: p.name.clone(),
                base_url: visible::line(&p.base_url),
                model: p.model.as_deref().map(visible::line),
                context_tokens: p.context_tokens,
                key,
                looked,
                chosen,
                fault: None,
            }
        };
        let unusable = |u: &providers::Unusable| Row {
            name: u.name.clone(),
            base_url: String::new(),
            model: None,
            context_tokens: None,
            key: KeyState::Unseen,
            looked: false,
            chosen: false,
            fault: Some(Told {
                text: Text::key(key!("connect.unusable")),
                given: vec![Given::Got(Some(key!("said.from.why")), u.why.clone())],
            }),
        };
        Listing {
            rows: (all.all.iter().map(row))
                .chain(all.unusable.iter().map(unusable))
                .collect(),
            error: None,
        }
    }

    /// 일 하나를 한다. 부른 스레드를 막는다.
    pub fn run(&self, job: Job) -> Done {
        let r = match job {
            Job::List => return Done::Listed(self.list()),
            Job::Find => {
                let Some(found) = wait(probe::scan_at(&self.ports)) else {
                    return Done::Lost;
                };
                return Done::Found(found);
            }
            Job::Test { base_url, key } => {
                let key = key.as_ref().map(Secret::expose);
                // 암호화 없는 원격 주소는 여기 오기 전에 거절했다. 왔더라도 보내지 않는다.
                return match wait(probe::look(&base_url, key, false)) {
                    Some(r) => Done::Tested(r.map_err(|e| failure(&e, key.is_some()))),
                    None => Done::Lost,
                };
            }
            Job::Save(new) if new.known => self.update(&new),
            Job::Save(new) => self.save(new),
            Job::Use(name) => providers::choose(&self.base, &name)
                .map(|()| Change::Made)
                .map_err(unsaved),
            Job::Forget(name) => self.forget(&name),
        };
        Done::Changed(r, self.list())
    }

    /// 키를 먼저 둔다 — 보관함이 받지 않으면 키 없는 연결을 남기지 않는다. 파일에서 실패하면 보관함을 앞의 것으로 되돌린다.
    fn save(&self, new: New) -> Result<Change, Fault> {
        let (all, broken) = match providers::load(&self.base) {
            Ok(all) => (all.unwrap_or_default(), false),
            // 읽지 못해 있던 연결인지 모른다. 파일도 쓰지 못하니 보관함에 손대기 전에 끝낸다.
            Err(_) => match providers::only_permissions(&self.base) {
                Some(how) => return Err(unsaved(how)),
                None => (providers::Providers::default(), true),
            },
        };
        if !new.agreed && all.has(&new.name) {
            return Ok(Change::Taken);
        }
        let was = self.stored(&new.name);
        // 깨진 파일에 있던 이름인지는 키가 남아 있는지로 안다.
        if !new.agreed && broken && was != ReadResult::NotFound {
            return Ok(Change::Taken);
        }
        let name = new.name.clone();
        match &new.key {
            Some(k) => self.keep_key(&name, &new.base_url, k, &KeySource::None, &was)?,
            // 지운 연결이 남긴 키가 새 연결에 쓰이지 않게 한다.
            None => self.drop_key(&name)?,
        }
        let p = Provider {
            name: new.name,
            base_url: new.base_url,
            key: KeySource::None,
            model: Some(new.model),
            context_tokens: new.context_tokens,
            models: BTreeMap::new(),
            usage_in_stream: true,
        };
        match providers::keep(&self.base, p, new.agreed, omk_desk::sessions::unix_now()) {
            Ok(providers::Kept::Saved(moved)) => Ok(Change::Saved(moved)),
            Ok(providers::Kept::Taken) => match self.put_back(&name, &was) {
                true => Ok(Change::Taken),
                false => Err(not_back(
                    Text::key(key!("connect.err.madeMeanwhile")).into(),
                )),
            },
            Err(why) => Err(self.undone(&name, &was, why)),
        }
    }

    fn stored(&self, name: &str) -> ReadResult {
        self.vault(|v| {
            v.of(name)
                .map_or(ReadResult::NotFound, |k| k.current().clone())
        })
    }

    fn put_back(&self, name: &str, was: &ReadResult) -> bool {
        self.vault(|v| v.of(name).is_none_or(|k| k.restore(was)))
    }

    /// 파일에 쓰지 못했다 — 키를 되돌리고 알릴 글을 만든다.
    fn undone(&self, name: &str, was: &ReadResult, why: Said) -> Fault {
        match self.put_back(name, was) {
            true => unsaved(why),
            false => not_back(file(&why)),
        }
    }

    /// `file` 은 저장이 끝났을 때 파일에 있을 키, `was` 는 보관함에 있던 것이다.
    fn keep_key(
        &self,
        name: &str,
        base_url: &str,
        key: &Secret,
        file: &KeySource,
        was: &ReadResult,
    ) -> Result<(), Fault> {
        let origin = probe::origin_of(base_url);
        let done = self.vault(|v| {
            let k = v.of(name).ok_or(NotSaved::Refused)?;
            match k.save(&origin, key, &beside(file)) {
                Err(NotSaved::Lost) if k.restore(was) => Err(NotSaved::Refused),
                r => r,
            }
        });
        done.map_err(|e| match e {
            NotSaved::TooLong { max } => {
                At::Key.text(Text::with(key!("connect.err.keyLong"), max.to_string()))
            }
            NotSaved::Refused => At::Form.key(key!("connect.err.keyStore")),
            NotSaved::Lost => At::Form.key(key!("connect.err.keyLost")),
        })
    }

    fn drop_key(&self, name: &str) -> Result<(), Fault> {
        match self.vault(|v| v.of(name).is_none_or(ProviderKey::delete)) {
            true => Ok(()),
            false => Err(At::Form.key(key!("connect.err.keyStays"))),
        }
    }

    /// 저장된 연결에 받은 키를 넣고 그 연결을 쓴다. CLI 가 읽는 파일의 키 칸은 그대로 둔다.
    fn update(&self, new: &New) -> Result<Change, Fault> {
        let all = providers::load(&self.base).map_err(|why| {
            unsaved(providers::only_permissions(&self.base).unwrap_or_else(|| why.into()))
        })?;
        let p = all
            .as_ref()
            .and_then(|all| all.get(&new.name))
            .filter(|p| p.base_url == new.base_url)
            .ok_or_else(|| At::Form.key(key!("connect.err.gone")))?;
        // 키를 바꾸지 않으면 보관함을 볼 일도 없다.
        let was = new.key.as_ref().map(|k| (k, self.stored(&new.name)));
        if let Some((k, was)) = &was {
            self.keep_key(&new.name, &new.base_url, k, &p.key, was)?;
        }
        providers::set_model(&self.base, &new.name, &new.model, new.context_tokens).map_err(
            |why| match &was {
                Some((_, was)) => self.undone(&new.name, was, why),
                None => unsaved(why),
            },
        )?;
        Ok(Change::Saved(None))
    }

    /// 연결을 먼저 지운다 — 키만 지워지고 연결이 남으면 까닭 모를 거절이 된다.
    fn forget(&self, name: &str) -> Result<Change, Fault> {
        providers::forget(&self.base, name).map_err(unsaved)?;
        self.drop_key(name)?;
        Ok(Change::Made)
    }
}

impl From<KeyState> for Key {
    fn from(state: KeyState) -> Key {
        Key { state, value: None }
    }
}

/// 파일에 적힌 키를 가리키는 글 — 보관함의 키를 넣은 뒤에 바뀌었는지 볼 때만 쓴다. 환경 변수는 이름만 본다: 값은 앱에 보이지 않을 때가 많다.
fn beside(k: &KeySource) -> String {
    match k {
        KeySource::None => String::new(),
        KeySource::Value(v) => format!("value:{v}"),
        KeySource::Env(name) => format!("env:{name}"),
    }
}

/// 저장하지 못했고 보관함의 키도 앞의 것이 아니다. 까닭은 곁에 둔다.
fn not_back(why: Told) -> Fault {
    let mut given = vec![Given::Word(why.text)];
    given.extend(why.given);
    Fault {
        at: At::Form,
        said: Told {
            text: Text::key(key!("connect.err.keyNotBack")),
            given,
        },
    }
}

/// `providers.json` 을 읽고 쓰는 쪽의 말. 이름이 없는 까닭은 엔진의 글이라 곁에 둔다.
fn file(why: &Said) -> Told {
    said::told(why).unwrap_or_else(|| Told {
        text: Text::key(key!("connect.err.file")),
        given: vec![Given::Got(None, why.text.clone())],
    })
}

fn unsaved(why: Said) -> Fault {
    Fault {
        at: At::Form,
        said: file(&why),
    }
}

/// 이 스레드에서 끝까지 돌린다. 런타임을 만들지 못하면 `None`.
fn wait<T>(f: impl Future<Output = T>) -> Option<T> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .thread_name(crate::host::WORKER_THREAD)
        .build()
        .ok()?;
    let r = rt.block_on(f);
    // 이름 찾기에 매달린 스레드를 기다리지 않는다.
    rt.shutdown_background();
    Some(r)
}

/// 서버가 보낸 글은 담지 않는다 — 보낸 키가 되돌아올 수 있다. `keyed` 는 키를 실었는가다.
fn failure(e: &TestError, keyed: bool) -> Fault {
    let TestError::Api(api) = e else {
        return At::Key.key(key!("connect.err.keyChars"));
    };
    match api {
        _ if e.key_refused() && keyed => At::Key.key(key!("connect.err.keyRefused")),
        _ if e.key_refused() => At::Key.key(key!("connect.err.keyNeeded")),
        ApiError::Network | ApiError::Cut | ApiError::Timeout | ApiError::ConnectTimeout => {
            At::Form.key(key!("connect.err.offline"))
        }
        ApiError::InvalidInput(_) => At::Address.key(key!("connect.err.address")),
        _ => match api.status() {
            Some(s) => At::Form.text(Text::with(key!("connect.err.status"), s.to_string())),
            None => At::Address.key(key!("connect.err.notModels")),
        },
    }
}

/// 연결에 붙일 이름. 이미 있는 이름이면 숫자를 붙인다.
fn name_for(base_url: &str, found: Option<&Found>, taken: &[Row]) -> String {
    let host = || {
        let url = url::Url::parse(base_url).ok()?;
        match url.host()? {
            url::Host::Domain(d) if d != "localhost" => d.split('.').next().map(str::to_owned),
            _ => Some("local".to_owned()),
        }
    };
    let label = found
        .map(|f| f.label.to_owned())
        .or_else(host)
        .unwrap_or_default();
    let slug: String = label
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(NAME_MAX)
        .collect();
    let slug = match slug.trim_matches('-') {
        // `openmake` 는 서버 연결의 이름이라 쓸 수 없다.
        "" | "openmake" => "model",
        s => s,
    };
    let free = |n: &String| !taken.iter().any(|r| r.name == *n);
    let numbered = (2..).map(|i: usize| {
        let tail = format!("-{i}");
        let head: String = slug.chars().take(NAME_MAX - tail.len()).collect();
        head + &tail
    });
    std::iter::once(slug.to_owned())
        .chain(numbered)
        .find(free)
        .unwrap_or_default()
}

// ── 상태 ──

/// 화면이 저장하려고 보낸 것.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveForm {
    pub model: String,
    /// 고쳤을 때만 온다.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub context_tokens: Option<usize>,
}

/// 붙어 볼 곳.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    base_url: String,
    key: Option<Secret>,
    /// 저장된 연결에 키를 넣는 것이면 그 이름.
    known: Option<String>,
}

/// 붙어 본 연결 — 아직 저장하지 않았다.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Draft {
    to: Target,
    models: Vec<String>,
    name: String,
    context_tokens: Option<usize>,
}

/// 확인 창에 물은 것.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    Send(Target),
    Replace(New),
    Forget(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Idle,
    Asking(Asked),
    Finding,
    Testing(Target),
    Saving(New),
    Choosing,
    Forgetting,
}

/// 부르는 쪽이 할 일.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub enum Step {
    None,
    /// 일꾼에게 맡기고 결과를 같은 번호로 [`Connect::done`] 에 준다.
    Work(u64, Job),
    /// 확인 창에 묻는다 — 답은 [`Connect::agreed`] 나 [`Connect::refused`].
    Ask(Message),
    /// 저장했다 — 창을 닫는다. 읽지 못하는 파일을 옮겼으면 옮긴 이름.
    Saved(Option<String>),
    /// 쓸 연결을 바꿨다. 창은 그대로 둔다.
    Chosen,
}

/// 연결 창의 상태. 번호의 0 은 "기다리는 것이 없다"다.
#[derive(Debug)]
pub struct Connect {
    visible: bool,
    listing: Listing,
    /// `None` 이면 아직 찾지 않았다.
    found: Option<Vec<Found>>,
    draft: Option<Draft>,
    error: Option<Fault>,
    /// 잘된 일 가운데 알릴 것.
    note: Option<Text>,
    phase: Phase,
    turn: u64,
    /// 기다리는 목록·찾기·일의 번호. 다른 번호로 온 결과는 버린다.
    list_turn: u64,
    find_turn: u64,
    job_turn: u64,
}

impl Default for Connect {
    fn default() -> Connect {
        Connect {
            visible: false,
            listing: Listing::default(),
            found: None,
            draft: None,
            error: None,
            note: None,
            phase: Phase::Idle,
            turn: 0,
            list_turn: 0,
            find_turn: 0,
            job_turn: 0,
        }
    }
}

impl Connect {
    /// 창이 열렸거나 다시 보인다.
    pub fn shown(&mut self) -> Step {
        self.visible = true;
        self.list()
    }

    /// 창이 닫혔다 — 받은 키를 버린다. 이미 시작한 저장은 끝까지 간다.
    pub fn hidden(&mut self) {
        *self = Connect {
            turn: self.turn,
            listing: std::mem::take(&mut self.listing),
            ..Connect::default()
        };
    }

    fn list(&mut self) -> Step {
        self.turn += 1;
        self.list_turn = self.turn;
        Step::Work(self.turn, Job::List)
    }

    fn work(&mut self, phase: Phase, job: Job) -> Step {
        self.turn += 1;
        self.job_turn = self.turn;
        match phase {
            // 이 일이 새 목록을 준다. 먼저 읽던 목록이 나중에 와 덮지 않게 한다.
            Phase::Saving(_) | Phase::Choosing | Phase::Forgetting => self.list_turn = self.turn,
            Phase::Finding => self.find_turn = self.turn,
            _ => {}
        }
        self.phase = phase;
        Step::Work(self.turn, job)
    }

    fn ask(&mut self, asked: Asked, title: Text, body: Text, yes: &'static str) -> Step {
        self.phase = Phase::Asking(asked);
        Step::Ask(Message {
            title,
            body,
            buttons: vec![Text::key(yes), Text::key(key!("connect.ask.cancel"))],
            then: Then::Connect,
        })
    }

    fn fail(&mut self, why: Fault) -> Step {
        self.error = Some(why);
        Step::None
    }

    /// 새 일을 받을 수 있으면 지난 글을 지우고 참.
    fn ready(&mut self) -> bool {
        if self.phase != Phase::Idle {
            return false;
        }
        (self.error, self.note) = (None, None);
        true
    }

    /// 이 PC 에서 찾는다.
    pub fn find(&mut self) -> Step {
        if !self.ready() {
            return Step::None;
        }
        self.work(Phase::Finding, Job::Find)
    }

    /// 적은 주소에 붙어 본다. 키는 보낼 곳을 보이고 허락받은 뒤에만 나간다. `name` 은 저장된 연결에 키를 넣을 때의 이름이다.
    ///
    /// 뒤에 부른 것이 이긴다 — 앞의 것은 묻던 것이든 하던 것이든 받은 키와 함께 버린다. 저장하거나 지우는 중에는 받지 않는다.
    pub fn test(&mut self, base_url: &str, key: Option<Secret>, name: Option<&str>) -> Step {
        if matches!(
            self.phase,
            Phase::Saving(_) | Phase::Choosing | Phase::Forgetting
        ) {
            return Step::None;
        }
        self.phase = Phase::Idle;
        self.job_turn = 0;
        self.draft = None;
        (self.error, self.note) = (None, None);
        let base_url = base_url.trim();
        // 주소를 고쳤으면 그 연결이 아니다.
        let known = name.filter(|n| {
            let mut rows = self.listing.rows.iter();
            rows.any(|r| r.name == *n && r.base_url == base_url)
        });
        let to = Target {
            base_url: base_url.to_owned(),
            key,
            known: known.map(str::to_owned),
        };
        let bad = if providers::bad_base_url(base_url).is_some() {
            Some(At::Address.key(key!("connect.err.address")))
        } else if is_plain_remote_http(base_url) {
            Some(At::Address.key(key!("connect.err.insecure")))
        } else if to.key.as_ref().is_some_and(|k| !sendable(k)) {
            Some(At::Key.key(key!("connect.err.keyChars")))
        } else {
            None
        };
        if let Some(why) = bad {
            return self.fail(why);
        }
        if to.key.is_none() {
            return self.send(to);
        }
        let origin = probe::origin_of(&to.base_url);
        self.ask(
            Asked::Send(to),
            Text::key(key!("connect.send.title")),
            Text::with(key!("connect.send.body"), origin),
            key!("connect.send.yes"),
        )
    }

    fn send(&mut self, to: Target) -> Step {
        let job = Job::Test {
            base_url: to.base_url.clone(),
            key: to.key.clone(),
        };
        self.work(Phase::Testing(to), job)
    }

    /// 붙어 본 연결을 저장하고 쓴다.
    pub fn save(&mut self, f: &SaveForm) -> Step {
        if !self.ready() {
            return Step::None;
        }
        let Some(d) = self.draft.clone() else {
            return self.fail(At::Form.key(key!("connect.err.testFirst")));
        };
        let model = f.model.trim();
        let listed = d.models.is_empty() || d.models.iter().any(|m| m == model);
        if model.is_empty() || !plain(model) || !listed {
            return self.fail(At::Form.key(key!("connect.err.model")));
        }
        let name = f.name.as_deref().map_or(d.name.as_str(), str::trim);
        if !providers::valid_name(name) || name == "openmake" {
            return self.fail(At::Name.key(key!("connect.err.name")));
        }
        if f.context_tokens.is_some_and(|n| n < CONTEXT_MIN) {
            return self.fail(At::Context.text(Text::with(
                key!("connect.err.context"),
                CONTEXT_MIN.to_string(),
            )));
        }
        let new = New {
            name: name.to_owned(),
            known: d.to.known.as_deref() == Some(name),
            base_url: d.to.base_url,
            key: d.to.key,
            model: model.to_owned(),
            context_tokens: f.context_tokens,
            agreed: false,
        };
        // 저장된 연결에 키를 넣는 것은 바꾸는 것이 아니라 묻지 않는다.
        if self.has(name) && !new.known {
            return self.replace(new);
        }
        self.work(Phase::Saving(new.clone()), Job::Save(new))
    }

    fn has(&self, name: &str) -> bool {
        self.listing.rows.iter().any(|r| r.name == name)
    }

    fn replace(&mut self, new: New) -> Step {
        let title = Text::with(key!("connect.replace.title"), new.name.clone());
        self.ask(
            Asked::Replace(new),
            title,
            Text::key(key!("connect.replace.body")),
            key!("connect.replace.yes"),
        )
    }

    /// 쓸 연결을 고른다.
    pub fn choose(&mut self, name: &str) -> Step {
        if !self.ready() {
            return Step::None;
        }
        if !self.has(name) {
            return self.fail(At::Form.key(key!("connect.err.gone")));
        }
        self.work(Phase::Choosing, Job::Use(name.to_owned()))
    }

    pub fn forget(&mut self, name: &str) -> Step {
        if !self.ready() {
            return Step::None;
        }
        if !self.has(name) {
            return self.fail(At::Form.key(key!("connect.err.gone")));
        }
        self.ask(
            Asked::Forget(name.to_owned()),
            Text::with(key!("connect.forget.title"), name),
            Text::key(key!("connect.forget.body")),
            key!("connect.forget.yes"),
        )
    }

    /// 확인 창의 답을 기다리는가.
    pub fn is_asking(&self) -> bool {
        matches!(self.phase, Phase::Asking(_))
    }

    /// 확인 창에서 허락했다.
    pub fn agreed(&mut self) -> Step {
        match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Asking(Asked::Send(to)) => self.send(to),
            Phase::Asking(Asked::Replace(mut new)) => {
                new.agreed = true;
                self.work(Phase::Saving(new.clone()), Job::Save(new))
            }
            Phase::Asking(Asked::Forget(name)) => self.work(Phase::Forgetting, Job::Forget(name)),
            other => {
                self.phase = other;
                Step::None
            }
        }
    }

    /// 확인 창이 허락 없이 사라졌다.
    pub fn refused(&mut self) {
        if self.is_asking() {
            self.phase = Phase::Idle;
        }
    }

    /// 일꾼의 결과.
    pub fn done(&mut self, turn: u64, done: Done) -> Step {
        if turn != self.job_turn {
            return self.late(turn, done);
        }
        match (std::mem::replace(&mut self.phase, Phase::Idle), done) {
            (Phase::Finding, Done::Found(found)) => self.found = Some(found),
            (Phase::Testing(to), Done::Tested(Ok(look))) => self.reached(to, look),
            (Phase::Testing(to), Done::Tested(Err(mut why))) => {
                // 찾은 서버를 고른 것이면 주소와 키의 칸이 보이지 않는다.
                if to.key.is_none() && self.found_at(&to.base_url).is_some() {
                    why.at = At::Form;
                }
                self.error = Some(why);
            }
            (Phase::Saving(new), Done::Changed(r, listing)) => {
                self.listing = listing;
                match r {
                    Ok(Change::Taken) => return self.replace(new),
                    Ok(Change::Saved(moved)) => {
                        self.draft = None;
                        self.note = Some(Text::key(key!("connect.note.saved")));
                        return Step::Saved(moved);
                    }
                    Ok(Change::Made) => {}
                    Err(why) => self.error = Some(why),
                }
            }
            (Phase::Choosing, Done::Changed(r, listing)) => {
                self.listing = listing;
                match r {
                    Ok(_) => return Step::Chosen,
                    Err(why) => self.error = Some(why),
                }
            }
            (Phase::Forgetting, Done::Changed(r, listing)) => {
                self.listing = listing;
                self.error = r.err();
            }
            // 무엇까지 했는지 모른다 — 목록을 다시 읽는다.
            _ => {
                self.error = Some(At::Form.key(key!("connect.err.internal")));
                return self.list();
            }
        }
        Step::None
    }

    fn found_at(&self, base_url: &str) -> Option<&Found> {
        let mut all = self.found.iter().flatten();
        all.find(|f| f.base_url == base_url)
    }

    fn reached(&mut self, to: Target, look: Look) {
        let rows = &self.listing.rows;
        let name = match &to.known {
            Some(name) => name.clone(),
            None => name_for(&to.base_url, self.found_at(&to.base_url), rows),
        };
        // 저장된 연결이면 파일에 적힌 값이 먼저 쓰인다.
        let written = to.known.as_ref().and_then(|n| {
            let row = rows.iter().find(|r| r.name == *n)?;
            row.context_tokens
        });
        self.draft = Some(Draft {
            to,
            models: shown_models(look.models),
            name,
            context_tokens: written.or(look.context_tokens),
        });
    }

    /// 지금 기다리는 일이 아닌 것의 결과.
    fn late(&mut self, turn: u64, done: Done) -> Step {
        match done {
            Done::Listed(l) if turn == self.list_turn => self.listing = l,
            Done::Lost if turn == self.list_turn => {
                self.error = Some(At::Form.key(key!("connect.err.internal")));
            }
            // 찾는 동안 앞의 목록에서 골랐다.
            Done::Found(found) if turn == self.find_turn => self.found = Some(found),
            // 창을 닫기 전에 시작한 저장이 이제 끝났다 — 다시 연 창의 목록은 그 전의 것일 수 있다.
            Done::Changed(..) if self.visible => return self.list(),
            _ => {}
        }
        Step::None
    }

    pub fn view(&self, s: &Strings) -> View {
        View {
            busy: match self.phase {
                Phase::Idle => None,
                Phase::Asking(_) => Some("asking"),
                Phase::Finding => Some("finding"),
                Phase::Testing(_) => Some("testing"),
                Phase::Saving(_) | Phase::Choosing | Phase::Forgetting => Some("saving"),
            },
            found: self.found.as_ref().map(|all| {
                all.iter()
                    .map(|f| FoundView {
                        label: f.label,
                        base_url: f.base_url.clone(),
                        verified: CHECKED.contains(&f.label),
                    })
                    .collect()
            }),
            tested: self.draft.as_ref().map(|d| TestedView {
                base_url: d.to.base_url.clone(),
                name: d.name.clone(),
                models: d.models.clone(),
                has_key: d.to.key.is_some(),
                context: ContextView {
                    tokens: d.context_tokens.unwrap_or(CONTEXT_DEFAULT),
                    known: d.context_tokens.is_some(),
                },
            }),
            error: self.error.as_ref().map(|e| ErrorView {
                at: e.at,
                line: s.line(&e.said),
            }),
            note: self.note.as_ref().map(|t| s.text(t)),
            warning: self.listing.error.as_ref().map(|t| s.line(t)),
            saved: (self.listing.rows.iter())
                .map(|r| SavedView {
                    fault: r.fault.as_ref().map(|t| s.line(t)),
                    ..SavedView::from(r)
                })
                .collect(),
        }
    }
}

/// 헤더에 실을 수 있는 키인가.
fn sendable(k: &Secret) -> bool {
    k.expose().bytes().all(|b| b.is_ascii_graphic())
}

/// 보이는 그대로의 글인가 — 숨은 글자가 든 이름은 고른 것과 보내는 것이 달라 보인다.
fn plain(s: &str) -> bool {
    visible::line(s) == s
}

/// 고를 수 있는 모델들.
fn shown_models(all: Vec<String>) -> Vec<String> {
    all.into_iter()
        .filter(|m| !m.trim().is_empty() && m.trim() == m && plain(m))
        .take(MODELS_MAX)
        .collect()
}

// ── 화면이 받는 값 ──

/// 연결 창에 보일 것. 키는 어디에도 없다. 이름은 화면이 쓰는 그대로다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct View {
    /// 하는 일. 있으면 새 일을 받지 않는다 — 붙어 보기만 앞의 것을 거두고 새로 시작한다.
    pub busy: Option<&'static str>,
    /// `null` 이면 아직 찾지 않았다.
    pub found: Option<Vec<FoundView>>,
    pub tested: Option<TestedView>,
    pub error: Option<ErrorView>,
    pub note: Option<String>,
    /// `providers.json` 을 읽지 못한 까닭과, 저장하면 어떻게 되는지.
    pub warning: Option<Line>,
    pub saved: Vec<SavedView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FoundView {
    pub label: &'static str,
    pub base_url: String,
    /// 거짓이면 `확인하지 않은 서버입니다` 를 붙인다.
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestedView {
    pub base_url: String,
    pub name: String,
    /// 비어 있으면 서버가 목록을 주지 않았다 — 사용자가 적는다.
    pub models: Vec<String>,
    pub has_key: bool,
    pub context: ContextView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextView {
    pub tokens: usize,
    /// 거짓이면 `tokens` 는 알아내지 못해 쓰는 값이다.
    pub known: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorView {
    pub at: At,
    #[serde(flatten)]
    pub line: Line,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SavedView {
    pub name: String,
    pub base_url: String,
    pub model: Option<String>,
    /// `none`·`stored`·`env`·`needed`, 그리고 아직 보지 않았으면 `unseen`.
    pub key: &'static str,
    /// `key` 가 `env` 일 때의 변수 이름.
    pub env: Option<String>,
    /// 지금 쓰는 키가 어느 것인가 — `app`(앱에 넣은 키)·`file`(`providers.json` 의 키). 쓰는 키가 없거나 환경 변수이거나, 보관함을 아직
    /// 보지 않아 모르면 `None`.
    pub key_from: Option<&'static str>,
    pub current: bool,
    /// 쓰지 못하는 연결이면 그 까닭. 그 밖의 것은 이름만 맞다.
    pub fault: Option<Line>,
}

impl From<&Row> for SavedView {
    fn from(r: &Row) -> SavedView {
        let (key, env) = match &r.key {
            KeyState::None => ("none", None),
            KeyState::Stored | KeyState::File => ("stored", None),
            KeyState::Env { name } => ("env", Some(name.clone())),
            // 보관함이 열리지 않은 것도 다시 넣는 것이 길이다.
            KeyState::EnvMissing { .. } | KeyState::Elsewhere | KeyState::Failed => {
                ("needed", None)
            }
            KeyState::Unseen => ("unseen", None),
        };
        SavedView {
            name: r.name.clone(),
            base_url: r.base_url.clone(),
            model: r.model.clone(),
            key,
            env,
            key_from: match r.key {
                KeyState::Stored => Some("app"),
                KeyState::File if r.looked => Some("file"),
                _ => None,
            },
            current: r.chosen,
            fault: None,
        }
    }
}

/// 설정 폴더. CLI 와 같은 곳이다.
pub fn base_in(home: &Path) -> PathBuf {
    home.join(omk_desk::config::DIR_NAME)
}

#[cfg(test)]
mod tests;
