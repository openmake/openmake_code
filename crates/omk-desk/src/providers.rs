//! 사용자가 직접 붙이는 제공자 설정 — `~/.openmake/providers.json`.
//!
//! API 키가 들 수 있는 파일이라 나만 읽고 쓰는 권한으로만 읽고, 오류 글과 `Debug` 에는 키 값을 적지 않는다.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};

use omk_bridge_conn::endpoints::normalize_server_address;
use serde_json::{Map, Value, json};

use crate::agent_config::{CONTEXT_MIN, Fields};
use crate::front::Said;
use crate::json_help;
use crate::private_file::{self, Lock, failed, folder_ok, look, private_dir, read_text, replace};

pub const FILE: &str = "providers.json";
/// 읽고 바꿔 쓰는 동안 쥐는 파일. `providers.json` 은 바꿔 넣을 때마다 다른 파일이 되어 그것을 잠글 수 없다.
const LOCK_FILE: &str = "providers.lock";
/// 읽지 못하는 설정을 옮겨 두는 폴더. 키가 든 채 이름이 매번 달라, 이름으로 막는 비밀 목록에는 이 폴더를 넣는다.
const BROKEN: &str = "broken";
const MAX: u64 = 1 << 20;

/// API 키를 어디서 얻는가.
#[derive(Clone, PartialEq, Eq)]
pub enum KeySource {
    None,
    Env(String),
    Value(String),
}

impl fmt::Debug for KeySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeySource::None => f.write_str("None"),
            KeySource::Env(name) => write!(f, "Env({name:?})"),
            // 값은 찍지 않는다.
            KeySource::Value(_) => f.write_str("Value(…)"),
        }
    }
}

/// 제공자 하나.
#[derive(Clone, PartialEq, Eq)]
pub struct Provider {
    pub name: String,
    pub base_url: String,
    pub key: KeySource,
    pub model: Option<String>,
    pub context_tokens: Option<usize>,
    /// 모델 id → 컨텍스트 크기.
    pub models: BTreeMap<String, usize>,
    /// 기본은 켜짐 — `stream_options` 를 받지 않는 서버만 끈다.
    pub usage_in_stream: bool,
}

impl fmt::Debug for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Provider")
            .field("name", &self.name)
            .field("base_url", &self.base_url)
            .field("key", &self.key)
            .field("model", &self.model)
            .field("context_tokens", &self.context_tokens)
            .field("models", &self.models)
            .field("usage_in_stream", &self.usage_in_stream)
            .finish()
    }
}

/// 규칙에 어긋나 쓰지 않는 연결. 다른 연결은 그대로 쓰고, 저장할 때 이것도 적힌 그대로 남긴다.
#[derive(Clone, PartialEq, Eq)]
pub struct Unusable {
    pub name: String,
    /// 값은 없다.
    pub why: String,
    written: Value,
}

impl fmt::Debug for Unusable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 적힌 것에는 키가 있을 수 있다.
        write!(f, "Unusable({:?}, {:?})", self.name, self.why)
    }
}

/// 파일 전체.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Providers {
    /// `unusable` 의 이름일 수도 있다.
    pub default: Option<String>,
    pub all: Vec<Provider>,
    pub unusable: Vec<Unusable>,
}

impl Providers {
    pub fn get(&self, name: &str) -> Option<&Provider> {
        self.all.iter().find(|p| p.name == name)
    }

    /// 쓰지 않는 연결이면 그 까닭.
    pub fn why_not(&self, name: &str) -> Option<&str> {
        let mut all = self.unusable.iter();
        all.find(|u| u.name == name).map(|u| u.why.as_str())
    }

    /// 쓰지 않는 것까지, 있는 이름들.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        let all = self.all.iter().map(|p| p.name.as_str());
        all.chain(self.unusable.iter().map(|u| u.name.as_str()))
    }

    pub fn has(&self, name: &str) -> bool {
        self.names().any(|n| n == name)
    }

    /// 같은 이름이면 바꾼다.
    pub fn put(&mut self, p: Provider) {
        self.unusable.retain(|u| u.name != p.name);
        match self.all.iter_mut().find(|old| old.name == p.name) {
            Some(old) => *old = p,
            None => self.all.push(p),
        }
    }

    /// 가릴 값 — 파일의 값과 환경 변수에서 읽은 값 모두(길이는 거르지 않는다 — Redactor 가 한다).
    /// 환경 변수가 없으면 건너뛴다. 쓰지 않는 연결에 적힌 키도 든다.
    pub fn secrets(&self, env: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
        let mut out = Vec::new();
        for p in &self.all {
            match &p.key {
                KeySource::None => {}
                KeySource::Value(v) => out.push(v.clone()),
                KeySource::Env(name) => {
                    if let Some(v) = env(name) {
                        out.push(v);
                    }
                }
            }
        }
        for u in &self.unusable {
            out.extend(keys_in(&u.written.to_string()));
            let named = u.written.get("api_key_env").and_then(Value::as_str);
            out.extend(named.filter(|n| valid_env_name(n)).and_then(env));
        }
        out
    }
}

impl Provider {
    /// `Env` 인데 변수가 없거나 비었으면 오류 — 글에는 변수 이름만 적는다.
    pub fn key(&self, env: &dyn Fn(&str) -> Option<String>) -> Result<Option<String>, String> {
        match &self.key {
            KeySource::None => Ok(None),
            KeySource::Value(v) => Ok(Some(v.clone())),
            KeySource::Env(name) => env(name)
                .filter(|v| !v.is_empty())
                .map(Some)
                .ok_or_else(|| format!("환경 변수 {name} — 없거나 비었습니다")),
        }
    }

    pub fn context_of(&self, model: &str) -> Option<usize> {
        self.models.get(model).copied().or(self.context_tokens)
    }

    /// 알림에 쓸 글.
    pub fn key_shown(&self) -> String {
        match &self.key {
            KeySource::None => "키 없음".to_owned(),
            KeySource::Env(name) => format!("키: 환경 변수 {name}"),
            KeySource::Value(_) => "키: 저장됨".to_owned(),
        }
    }
}

pub fn valid_name(n: &str) -> bool {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_';
    !n.is_empty() && n.len() <= 32 && n.bytes().all(ok)
}

/// 이름 자리에 키가 왔을 때의 글 — 온 값은 보이지 않는다.
pub const ENV_NAME_HERE: &str =
    "환경 변수의 이름을 적는 자리입니다 — 키는 환경 변수에 두고 그 이름을 적으세요";

/// 오류 글에 적을 이름 — 이름의 자리에 키를 적었으면 가린다.
pub fn shown_name(n: &str) -> String {
    match looks_like_key(n) {
        true => "[REDACTED]".to_owned(),
        false => omk_agent::model_name(n),
    }
}

/// 변수 이름의 글자만으로 된 키인가 — 알려진 머리말이 붙었거나, `_` 로 나눈 한 토막이 길고 숫자가 섞였다.
pub fn looks_like_key(n: &str) -> bool {
    const HEADS: [&str; 10] = [
        "sk_",
        "gsk_",
        "hf_",
        "ghp_",
        "gho_",
        "github_pat_",
        "glpat_",
        "xai_",
        "nvapi_",
        "r8_",
    ];
    let long_mixed = |part: &str| part.len() >= 16 && part.bytes().any(|b| b.is_ascii_digit());
    (n.len() >= 20 && HEADS.iter().any(|h| n.starts_with(h))) || n.split('_').any(long_mixed)
}

pub fn valid_env_name(n: &str) -> bool {
    let mut bytes = n.bytes();
    let first = bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_');
    // Windows 의 환경 변수는 대소문자를 가리지 않는다 — `omk_api_key` 도 우리 로그인 키다.
    let upper = n.to_ascii_uppercase();
    first
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !upper.starts_with("OMK_")
        && !upper.starts_with("OPENMAKE_")
}

/// MCP 설정에서 환경 변수를 부르는 꼴. 이 파일에서는 풀지 않는다.
const ENV_REF: &str = "{env:";

/// 키 값이 아닌 것을 적었으면 그 까닭 — 키는 적지 않는다.
fn bad_key(key: &str) -> Option<&'static str> {
    let env = |n: &str| {
        n.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    };
    if key
        .split_once('=')
        .is_some_and(|(n, v)| valid_env_name(n) && env(n) && !v.trim_matches('=').is_empty())
    {
        return Some("`이름=` 을 빼고 키 값만 적으세요");
    }
    if key.contains(ENV_REF) {
        return Some(
            "이 자리는 환경 변수를 풀지 않습니다 — api_key 를 지우고 api_key_env 에 그 이름을 적으세요",
        );
    }
    (!key.bytes().all(|b| b.is_ascii_graphic()))
        .then_some("키에 빈칸이나 영문이 아닌 글자가 있습니다 — 키 값만 적으세요")
}

/// 쓸 수 없는 주소면 그 까닭. 주소는 적지 않는다.
pub fn bad_base_url(url: &str) -> Option<&'static str> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Some("http:// 나 https:// 로 시작해야 합니다");
    }
    if url.trim_end_matches('/').ends_with("/chat/completions") {
        return Some("끝의 /chat/completions 를 빼세요 — 알아서 붙입니다");
    }
    (!valid_base_url(url)).then_some("쓸 수 없는 주소입니다 — 빈칸·?·#·@ 없이 적으세요")
}

/// https, 또는 루프백 http. 그 밖의 http 는 받아 두고 붙을 때 `--insecure-http` 규칙이 가른다.
fn valid_base_url(url: &str) -> bool {
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
        || url.contains('?')
        || url.contains('#')
    {
        return false;
    }
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    !authority.is_empty() && !authority.contains('@') && normalize_server_address(url).is_some()
}

fn provider(name: String, v: Value) -> Result<Provider, String> {
    let at = format!("{FILE}.providers.{}", shown_name(&name));
    let mut f = Fields::new(&at, v)?;
    let base_url = f
        .text("base_url")?
        .ok_or_else(|| format!("{at}.base_url: 있어야 합니다"))?;
    if let Some(why) = bad_base_url(&base_url) {
        // 주소는 적지 않는다 — 잘못 붙여 넣은 키나 비밀번호가 있을 수 있다.
        return Err(format!("{at}.base_url: {why}"));
    }
    let api_key = f.text("api_key")?;
    if let Some(why) = api_key.as_deref().and_then(bad_key) {
        return Err(format!("{at}.api_key: {why}"));
    }
    let api_key_env = f.text("api_key_env")?;
    let key = match (api_key, api_key_env) {
        (Some(_), Some(_)) => {
            return Err(format!(
                "{at}: api_key 와 api_key_env 를 함께 쓸 수 없습니다"
            ));
        }
        (Some(v), None) => KeySource::Value(v),
        (None, Some(name)) => {
            // 값은 적지 않는다 — 여기에 키를 붙여 넣는 일이 있다.
            if looks_like_key(&name) {
                return Err(format!("{at}.api_key_env: {ENV_NAME_HERE}"));
            }
            if !valid_env_name(&name) {
                let why = if valid_env_name(name.trim()) {
                    "이름 앞뒤의 빈칸을 지우세요"
                } else {
                    "쓸 수 없는 환경 변수 이름입니다 — 영문·숫자·_ 로 적고, OMK_ 나 OPENMAKE_ 로 시작할 수 없습니다"
                };
                return Err(format!("{at}.api_key_env: {why}"));
            }
            KeySource::Env(name)
        }
        (None, None) => KeySource::None,
    };
    let model = f.text("model")?;
    let context_tokens = f.number("context_tokens", CONTEXT_MIN)?;
    let mut models = BTreeMap::new();
    for (id, v) in f.inner("models")?.left {
        if id.trim().is_empty() {
            return Err(format!("{at}.models: 모델 id 가 비었습니다"));
        }
        // 모델 id 는 오류 글에 적지 않는다.
        let mut m = Fields::new(&format!("{at}.models"), v)?;
        let size = m
            .number("context_tokens", CONTEXT_MIN)?
            .ok_or_else(|| format!("{at}.models.context_tokens: 있어야 합니다"))?;
        m.done()?;
        models.insert(id, size);
    }
    let usage_in_stream = match f.take("usage_in_stream") {
        None => true,
        Some(Value::Bool(b)) => b,
        Some(_) => {
            return Err(format!("{at}.usage_in_stream: true 또는 false 여야 합니다"));
        }
    };
    f.done()?;
    Ok(Provider {
        name,
        base_url,
        key,
        model,
        context_tokens,
        models,
        usage_in_stream,
    })
}

/// 연결 하나가 어긋나면 그것만 [`Providers::unusable`] 에 둔다. 이름이 어긋났거나 키로 보이면 그 이름을 보일 수 없어 파일 전체를 거절한다.
pub fn parse(text: &str) -> Result<Providers, String> {
    let mut f = Fields::new(FILE, json_help::read(text)?)?;
    if let Some(version) = f.left.remove("version") {
        match version.as_u64() {
            Some(1) => {}
            Some(n) if n > 1 => return Err("더 새로운 판이 쓴 파일입니다".to_owned()),
            _ => return Err(format!("{FILE}.version: 1 이상의 정수여야 합니다")),
        }
    }
    let default = f.text("default")?;
    let (mut all, mut unusable) = (Vec::new(), Vec::new());
    for (name, v) in f.inner("providers")?.left {
        if name == "openmake" {
            return Err(format!(
                "{FILE}.providers: openmake 는 쓸 수 없는 이름입니다"
            ));
        }
        if !valid_name(&name) {
            // 이름은 적지 않는다.
            return Err(format!(
                "{FILE}.providers: 이름은 영문 소문자·숫자·-·_ 32자 이하여야 합니다"
            ));
        }
        match provider(name.clone(), v.clone()) {
            Ok(p) => all.push(p),
            Err(why) if shown_name(&name) != name => return Err(why),
            Err(why) => unusable.push(Unusable {
                name,
                why,
                written: v,
            }),
        }
    }
    f.done()?;
    let read = Providers {
        default,
        all,
        unusable,
    };
    if read.default.as_deref().is_some_and(|d| !read.has(d)) {
        return Err(format!("{FILE}.default: providers 에 없는 이름입니다"));
    }
    Ok(read)
}

/// 쓸 글. `name` 이 다시 읽어 쓸 수 있는 연결이 아니면 그 까닭.
fn written(providers: &Providers, name: &str) -> Result<String, String> {
    let text = serialize(providers);
    match parse(&text)?.why_not(name) {
        Some(why) => Err(why.to_owned()),
        None => Ok(text),
    }
}

fn serialize(providers: &Providers) -> String {
    let mut all = Map::new();
    for p in &providers.all {
        let mut o = Map::new();
        o.insert("base_url".to_owned(), json!(p.base_url));
        match &p.key {
            KeySource::None => {}
            KeySource::Env(name) => {
                o.insert("api_key_env".to_owned(), json!(name));
            }
            KeySource::Value(v) => {
                o.insert("api_key".to_owned(), json!(v));
            }
        }
        if let Some(model) = &p.model {
            o.insert("model".to_owned(), json!(model));
        }
        if let Some(n) = p.context_tokens {
            o.insert("context_tokens".to_owned(), json!(n));
        }
        if !p.models.is_empty() {
            let models: Map<String, Value> = p
                .models
                .iter()
                .map(|(id, n)| (id.clone(), json!({ "context_tokens": n })))
                .collect();
            o.insert("models".to_owned(), Value::Object(models));
        }
        if !p.usage_in_stream {
            o.insert("usage_in_stream".to_owned(), json!(false));
        }
        all.insert(p.name.clone(), Value::Object(o));
    }
    for u in &providers.unusable {
        all.insert(u.name.clone(), u.written.clone());
    }
    let mut top = Map::new();
    top.insert("version".to_owned(), json!(1));
    if let Some(d) = &providers.default {
        top.insert("default".to_owned(), json!(d));
    }
    top.insert("providers".to_owned(), Value::Object(all));
    let mut text = serde_json::to_string_pretty(&Value::Object(top)).unwrap_or_default();
    text.push('\n');
    text
}

/// 파일이 없으면 `Ok(None)`.
pub fn load(base: &Path) -> Result<Option<Providers>, String> {
    match read_text(base, FILE, MAX, true)? {
        Some(text) => parse(&text).map(Some),
        None => Ok(None),
    }
}

/// 저장한 결과.
#[derive(Debug, PartialEq, Eq)]
pub enum Kept {
    /// 읽지 못하는 파일이 있어 옮겼으면 옮긴 이름.
    Saved(Option<String>),
    /// 같은 이름이 이미 있고, 바꿔도 된다는 답(`agreed`)이 없었다 — 아무것도 쓰지 않았다.
    Taken,
}

/// 제공자를 저장하고 기본으로 삼는다. 파일을 **다시 읽어** 그 위에 더하고, 읽어서 바꿔 넣을 때까지 다른 창을 기다리게 한다. 읽지 못하는
/// 파일은 `broken/` 으로 옮기고 새로 만들지만, 권한만 문제면 그대로 두고 까닭을 돌려준다.
pub fn keep(base: &Path, p: Provider, agreed: bool, now: i64) -> Result<Kept, Said> {
    private_dir(base)?;
    let _one = lock(base)?;
    let mut broken = false;
    let mut all = match load(base) {
        Ok(all) => all.unwrap_or_default(),
        Err(_) => {
            if let Some(why) = only_permissions(base) {
                return Err(why);
            }
            broken = true;
            Providers::default()
        }
    };
    if !agreed && all.has(&p.name) {
        return Ok(Kept::Taken);
    }
    let name = p.name.clone();
    all.default = Some(name.clone());
    all.put(p);
    let text = written(&all, &name)?;
    let write = || replace(base, FILE, &text);
    if broken {
        return Ok(Kept::Saved(Some(aside_then(base, now, write)?)));
    }
    write()?;
    Ok(Kept::Saved(None))
}

/// 있는 파일의 한 곳만 바꾼다. [`keep`] 과 달리 읽지 못하는 파일은 옮기지 않는다 — 새로 넣을 것이 없어, 옮기면 연결만 사라진다.
fn change(
    base: &Path,
    name: &str,
    edit: impl FnOnce(&mut Providers) -> Option<()>,
) -> Result<(), Said> {
    let missing = || {
        Said::new(
            "file_gone",
            &[name],
            format!("{FILE}: 없는 연결입니다 — {name}"),
        )
    };
    // 권한 탓에 읽지 못한 것이면 그 이름을 붙인다.
    let read = || {
        load(base).map_err(|why| match only_permissions(base) {
            Some(said) => said.told(|_| why),
            None => Said::from(why),
        })
    };
    if !valid_name(name) {
        // 이름은 적지 않는다.
        return Err(format!("{FILE}: 없는 연결입니다").into());
    }
    if read()?.is_none() {
        return Err(missing());
    }
    let _one = lock(base)?;
    let mut all = read()?.unwrap_or_default();
    edit(&mut all).ok_or_else(missing)?;
    let text = written(&all, name)?;
    Ok(replace(base, FILE, &text)?)
}

/// 기본으로 고르기만 한다.
pub fn choose(base: &Path, name: &str) -> Result<(), Said> {
    change(base, name, |all| {
        let name = all.get(name)?.name.clone();
        all.default = Some(name);
        Some(())
    })
}

/// 연결을 지운다. 고른 것이었으면 고른 것이 없게 된다 — 다른 연결을 대신 고르면 읽은 파일이 뜻하지 않은 곳으로 나간다.
pub fn forget(base: &Path, name: &str) -> Result<(), Said> {
    change(base, name, |all| {
        all.has(name).then_some(())?;
        all.all.retain(|p| p.name != name);
        all.unusable.retain(|u| u.name != name);
        if all.default.as_deref() == Some(name) {
            all.default = None;
        }
        Some(())
    })
}

/// 모델을 바꾸고 그 연결을 기본으로 고른다 — 한 번에 쓰므로 하나만 바뀌는 일이 없다. `context` 를 주면 그 모델에 쓰일 컨텍스트 크기도 바꾼다.
pub fn set_model(base: &Path, name: &str, model: &str, context: Option<usize>) -> Result<(), Said> {
    change(base, name, |all| {
        let p = all.all.iter_mut().find(|p| p.name == name)?;
        p.model = Some(model.to_owned());
        if let Some(n) = context {
            // 모델마다 적힌 값이 먼저 쓰인다([`Provider::context_of`]).
            match p.models.get_mut(model) {
                Some(own) => *own = n,
                None => p.context_tokens = Some(n),
            }
        }
        all.default = Some(name.to_owned());
        Some(())
    })
}

/// 읽지 못하는 파일을 옮기고 `write` 로 새로 쓴다 — 옮긴 이름. 쓰지 못하면(디스크가 찼을 때 등) 제자리에 돌려놓는다. 잠금을 쥐고 부른다.
fn aside_then(
    base: &Path,
    now: i64,
    write: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    let moved = set_aside(base, now)?;
    let Err(why) = write() else {
        return Ok(moved);
    };
    let at = base.join(FILE);
    if free(&at) && fs::rename(base.join(&moved), &at).is_ok() {
        return Err(why);
    }
    Err(format!(
        "{why} — 앞의 파일은 ~/.openmake/{moved} 에 있습니다"
    ))
}

/// 그 이름이 비어 있나 — 링크여도 있는 것이다.
fn free(p: &Path) -> bool {
    fs::symlink_metadata(p).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

/// 저장하는 동안 쥔다. 다른 창이 쥐고 있으면 잠깐 기다린다.
fn lock(base: &Path) -> Result<Lock, Said> {
    private_file::wait_lock(&base.join(LOCK_FILE))?.ok_or_else(|| {
        Said::new(
            "file_busy",
            &[],
            "다른 창이 providers.json 을 저장하고 있습니다. 잠시 뒤에 다시 하세요",
        )
    })
}

/// 내용이 아니라 권한 때문에 읽지 않는 파일이면 고칠 방법. 멀쩡할 수 있으니 옮기지 않는다.
#[cfg(unix)]
pub fn only_permissions(base: &Path) -> Option<Said> {
    let path = base.join(FILE);
    let m = look(&path).ok()??;
    let mode = std::os::unix::fs::PermissionsExt::mode(&m.permissions());
    (m.is_file() && (mode & 0o077 != 0 || mode & 0o400 == 0)).then(|| {
        let how = format!("chmod 600 {}", path.display());
        let text =
            format!("providers.json 의 권한이 맞지 않아 읽지 않았습니다. `{how}` 뒤에 다시 하세요");
        Said::new("file_private", &[&how], text)
    })
}

/// Windows 는 파일의 권한을 보지 않는다.
#[cfg(not(unix))]
pub fn only_permissions(_: &Path) -> Option<Said> {
    None
}

/// 옛 판(0.14.0 까지)이 옆에 둔 `providers.json.broken-*`.
fn left_beside(base: &Path) -> Vec<PathBuf> {
    let mut all = files_in(base);
    let old = format!("{FILE}.broken-");
    all.retain(|p| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with(&old))
    });
    all
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let found = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut all: Vec<_> = found.map(|e| e.path()).collect();
    all.sort();
    all
}

/// 옛 판이 옆에 둔 것을 `broken/` 으로 옮긴다 — 옮긴 수와, 옮기지 못한 것이 있으면 까닭. 다른 창이 저장하는 중이면 다음에 한다.
pub fn gather(base: &Path) -> (usize, Option<String>) {
    if left_beside(base).is_empty() {
        return (0, None);
    }
    let _one = match private_file::lock(&base.join(LOCK_FILE)) {
        Ok(Some(l)) => l,
        Ok(None) => return (0, None),
        Err(e) => return (0, Some(e)),
    };
    let (mut moved, mut why) = (0, None);
    // 잠그기 전에 다른 창이 옮겼을 수 있어 다시 본다.
    for p in left_beside(base) {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        match move_to_broken(base, &p, &name) {
            Ok(_) => moved += 1,
            Err(e) => why = Some(e),
        }
    }
    (moved, why)
}

/// 옮겨 둔 것과, `broken` 이면 지금의 `providers.json` 에도 적힌 키 — 꼴이 깨져 있어 글에서 찾는다.
pub fn spilled(base: &Path, broken: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut read = |paths: Vec<PathBuf>| {
        for p in paths {
            // 아주 큰 파일은 앞부분만 본다.
            let mut bytes = Vec::new();
            if let Ok(Some(f)) = private_file::open(&p, false, u64::MAX)
                && f.take(MAX).read_to_end(&mut bytes).is_ok()
            {
                out.extend(keys_in(&String::from_utf8_lossy(&bytes)));
            }
        }
    };
    // 폴더를 나중에 본다 — 그 사이 다른 창이 옮긴 것도 거기서 만난다.
    read(left_beside(base));
    if broken {
        read(vec![base.join(FILE)]);
    }
    let dir = base.join(BROKEN);
    if folder_ok(&dir) == Ok(true) {
        read(files_in(&dir));
    }
    out.sort();
    out.dedup();
    out
}

/// `api_key` 뒤에 적힌 값들. `api_key_env` 의 값은 이름이라, 이름일 수 없거나 키 같을 때만 넣는다. `{env:이름}` 뿐인 것도 이름이다 — 가리면
/// 같은 글이 든 다른 설정이 달리 보인다.
fn keys_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for rest in text.split("api_key").skip(1) {
        let (named, rest) = match rest.strip_prefix("_env") {
            Some(rest) => (true, rest),
            None => (false, rest),
        };
        let value = rest.trim_start_matches(|c: char| c.is_whitespace() || "\"':=".contains(c));
        let quoted = rest[..rest.len() - value.len()].ends_with(['"', '\'']);
        let end = value.find(|c: char| {
            if quoted {
                "\"'\r\n".contains(c)
            } else {
                c.is_whitespace() || "\"',}".contains(c)
            }
        });
        let value = &value[..end.unwrap_or(value.len())];
        let inner = value
            .strip_prefix(ENV_REF)
            .and_then(|v| v.strip_suffix('}'));
        let (named, value) = inner.map_or((named, value), |name| (true, name));
        if !value.is_empty() && (!named || looks_like_key(value) || !valid_env_name(value)) {
            out.push(value.to_owned());
        }
    }
    out
}

/// 읽지 못하는 파일을 `broken/providers.json.broken-<unix 초>` 로 옮긴다 — `base` 에서 본 이름. 잠금을 쥐고 부른다.
fn set_aside(base: &Path, now: i64) -> Result<String, String> {
    move_to_broken(base, &base.join(FILE), &format!("{FILE}.broken-{now}"))
}

/// 같은 이름이 있을 때 `-2` 부터 붙여 보는 끝.
const SAME_NAMES: u32 = 99;

/// `from` 을 나만 보는 `broken/` 안으로 옮긴다. 링크·남의 것은 거절하고, 같은 이름이 있으면 덮어쓰지 않고 번호를 붙인다. 잠금을 쥐고 부른다.
fn move_to_broken(base: &Path, from: &Path, name: &str) -> Result<String, String> {
    let Some(seen) = look(from)? else {
        return Err(format!("파일이 없습니다: {}", from.display()));
    };
    let dir = base.join(BROKEN);
    private_dir(&dir)?;
    let mut names = (1..=SAME_NAMES).map(|n| match n {
        1 => name.to_owned(),
        n => format!("{name}-{n}"),
    });
    let Some(name) = names.find(|n| free(&dir.join(n))) else {
        return Err(format!("이미 있습니다: {}", dir.join(name).display()));
    };
    if seen.is_file() {
        only_for_me(from)?;
    }
    fs::rename(from, dir.join(&name)).map_err(|e| failed("파일을 옮기지 못했습니다", from, &e))?;
    Ok(format!("{BROKEN}/{name}"))
}

/// 나만 읽고 쓰게 한다 — 연 파일의 권한을 바꾸므로 링크를 따라가지 않는다.
#[cfg(unix)]
fn only_for_me(p: &Path) -> Result<(), String> {
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o600);
    match private_file::open(p, false, u64::MAX)? {
        Some(f) => f
            .set_permissions(private)
            .map_err(|e| failed("권한을 바꾸지 못했습니다", p, &e)),
        None => Err(format!("파일이 없습니다: {}", p.display())),
    }
}

/// Windows 는 파일의 권한을 보지 않는다.
#[cfg(not(unix))]
fn only_for_me(_: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
#[path = "providers_tests.rs"]
mod tests;
