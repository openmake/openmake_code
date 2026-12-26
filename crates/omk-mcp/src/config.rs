//! 설정 해석 — `{"mcp":{"servers":{"<이름>":{"type":"local"|"remote", …}}}}`. 파일 위치와 병합은 부르는 쪽 몫이다.
//!
//! 오류에는 자리(서버 이름·키 이름)만 적고 값은 적지 않는다 — 값에 토큰이 있을 수 있다. 모르는 키는 거절한다: 조용히 무시하면
//! 사용자가 건 제한이 걸리지 않은 것을 모른다.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::time::Duration;

use hyper::header::{HeaderName, HeaderValue};
use serde_json::{Map, Value};
use url::{Host, Url};

use crate::limits::SERVER_NAME_MAX;

const CONFIG_MAX_BYTES: usize = 1 << 20;
/// 전송이 정하는 헤더 — 설정이 덮지 못한다. `mcp-` 로 시작하는 것도 같다.
const RESERVED_HEADERS: &[&str] = &[
    "accept",
    "connection",
    "content-length",
    "content-type",
    "expect",
    "host",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];
/// OpenMake 가 자기 것으로 쓰는 환경 변수(API 키 포함) — 자식에 넘기지 않는다.
const RESERVED_ENV_PREFIXES: &[&str] = &["OMK_", "OPENMAKE_"];

const REDACTED: &str = "[REDACTED]";
/// 가리는 값의 최소 길이(bytes).
const SECRET_MIN: usize = 6;
/// 알려진 키의 머리말.
const KEY_HEADS: [&str; 10] = [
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

/// 설정이 틀린 자리와 까닭. 값은 담지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MCP 설정 오류 — {}", self.0)
    }
}

impl std::error::Error for ConfigError {}

fn err<T>(at: &str, what: &str) -> Result<T, ConfigError> {
    Err(ConfigError(format!("{at}: {what}")))
}

/// 해석이 끝난 설정. **사용자의 설정 파일 내용만** 넘긴다 — 모델이나 도구 결과가 준 글을 넘기면 그 글이 명령을 정하게 된다.
#[derive(Debug, Clone, Default)]
pub struct McpConfig {
    servers: Vec<ServerConfig>,
    broken: Vec<Broken>,
    notes: Vec<String>,
    spilled: Spilled,
}

/// 설정 파일에 적힌 그대로의 비밀 — 틀린 서버의 것(띄우지 않아도 파일에는 있다)과 `{env:…}` 를 풀기 전의 것. 찍지 않는다.
#[derive(Clone, Default)]
struct Spilled(Vec<String>);

impl fmt::Debug for Spilled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}개", self.0.len())
    }
}

/// 서버의 시간 상한 — 서버의 것이 `mcp.timeout` 공통값을 덮는다.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Timeouts {
    pub startup: Option<Duration>,
    pub catalog: Option<Duration>,
    pub execution: Option<Duration>,
}

/// 설정이 틀려 쓰지 못하는 서버 — 이름과 까닭(값은 없다).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Broken {
    pub name: String,
    pub why: String,
}

/// 서버 하나 — [`McpConfig::parse`] 만 만든다.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    name: String,
    enabled: bool,
    kind: ServerKind,
    timeouts: Timeouts,
}

#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum ServerKind {
    Local(LocalServer),
    Remote(RemoteServer),
}

/// 띄울 명령. 필드는 비공개이고 읽기만 된다.
#[derive(Clone)]
pub struct LocalServer {
    pub(crate) command: Vec<String>,
    pub(crate) environment: BTreeMap<String, String>,
    /// 가둘 수 있으면 가둔다 — 설정이 `"sandbox": false` 로 푼다.
    pub(crate) sandbox: bool,
    /// 가둔 채로 더 여는 자리(읽기·쓰기). 절대 경로다.
    pub(crate) allow_paths: Vec<String>,
    pub(crate) cwd: Option<String>,
}

/// 붙을 주소와 헤더. 헤더 값은 다시 꺼낼 수 없다.
#[derive(Clone)]
pub struct RemoteServer {
    pub(crate) url: Url,
    pub(crate) headers: Vec<(HeaderName, HeaderValue)>,
}

impl McpConfig {
    /// `mcp` 가 없으면 빈 설정이다. 서버 하나가 틀리면 그 서버만 [`McpConfig::broken`] 에 든다.
    pub fn parse(json: &str) -> Result<McpConfig, ConfigError> {
        McpConfig::parse_with(json, &|name| std::env::var(name).ok())
    }

    /// [`McpConfig::parse`] 와 같다 — `{env:이름}` 을 `env` 로 푼다.
    pub fn parse_with(
        json: &str,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<McpConfig, ConfigError> {
        if json.len() > CONFIG_MAX_BYTES {
            return err("설정", "너무 큽니다");
        }
        // serde_json 의 구문 오류에는 값이 없지만, 자리만 옮긴다.
        let root: Value = serde_json::from_str(json).map_err(|e| {
            ConfigError(format!("JSON 이 아닙니다({}행 {}열)", e.line(), e.column()))
        })?;
        let Value::Object(mut root) = root else {
            return err("설정", "객체가 아닙니다");
        };
        let mut mcp = match root.remove("mcp") {
            None => return Ok(McpConfig::default()),
            Some(Value::Object(m)) => m,
            Some(_) => return err("mcp", "객체가 아닙니다"),
        };
        let servers = match mcp.remove("servers") {
            None => Map::new(),
            Some(Value::Object(m)) => m,
            Some(_) => return err("mcp.servers", "객체가 아닙니다"),
        };
        let common = match mcp.remove("timeout") {
            None => Timeouts::default(),
            Some(v) => timeouts("mcp.timeout", v)?,
        };
        no_more_keys("mcp", &mcp)?;
        let mut config = McpConfig::default();
        for (name, v) in servers {
            if !valid_server_name(&name) {
                // 이름은 비밀이 아니지만 보이지 않는 글자가 있을 수 있어 이스케이프해 적는다.
                return err(
                    &format!("서버 {name:?}"),
                    "이름은 영문·숫자로 시작하는 영문·숫자·-·_ 32자 이하여야 합니다(__ 와 끝의 _ 는 안 됩니다)",
                );
            }
            let literal = literal_env(&v);
            match server(name.clone(), v, common, env) {
                Ok((s, notes)) => {
                    config.servers.push(s);
                    config.notes.extend(notes);
                    config
                        .notes
                        .extend(literal.map(|told| format!("{name}: {told}")));
                }
                Err(e) => {
                    let prefix = format!("서버 {name:?}: ");
                    let mut why = e.0.strip_prefix(&prefix).unwrap_or(&e.0).to_owned();
                    if let Some(told) = literal {
                        why = format!("{why} ({told})");
                    }
                    config.broken.push(Broken { name, why });
                }
            }
        }
        config.spilled.0 = as_written(json, &config.broken);
        Ok(config)
    }

    pub fn servers(&self) -> &[ServerConfig] {
        &self.servers
    }

    /// 틀린 서버들 — `servers()`에는 들지 않는다.
    pub fn broken(&self) -> &[Broken] {
        &self.broken
    }

    /// 알릴 것(읽고 쓰지 않는 키 등) — "<서버>: <글>".
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// 모든 서버의 비밀을 가린다([`ServerConfig::redact`]) — 틀린 서버의 것과 `{env:…}` 를 풀기 전의 글도.
    pub fn redact(&self, text: &str) -> String {
        let good = self.servers.iter().flat_map(ServerConfig::secrets);
        hide(
            text,
            good.chain(self.spilled.0.iter().map(String::as_str))
                .collect(),
        )
    }
}

impl ServerConfig {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn kind(&self) -> &ServerKind {
        &self.kind
    }

    pub fn timeouts(&self) -> Timeouts {
        self.timeouts
    }

    /// 이 서버의 설정에 적힌 비밀(환경 값·헤더 값·주소의 쿼리 값·비밀 이름의 명령 인자)을 글에서 가린다. 비밀이 아니면서 흔한 것은 가리지
    /// 않는다 — 짧은 값([`SECRET_MIN`] 미만)과, 이름이 비밀 같지 않은 경로·낱말([`plain`]). 글자 그대로만 찾는다 — 인코딩해 찍은 값은 가리지 못한다.
    pub fn redact(&self, text: &str) -> String {
        hide(text, self.secrets())
    }

    fn secrets(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        match &self.kind {
            ServerKind::Local(l) => {
                let env = l.environment.iter();
                out.extend(
                    env.filter(|(k, v)| secret_name(k) || !plain(v))
                        .map(|(_, v)| v.as_str()),
                );
                let mut named = false;
                for a in &l.command {
                    match a.split_once('=') {
                        Some((k, v)) if secret_name(k) => out.push(v),
                        _ if named => out.push(a),
                        _ => {}
                    }
                    named = names_a_secret(a);
                }
            }
            ServerKind::Remote(r) => {
                let query = r.url.query().unwrap_or("").split('&');
                let query = query.filter_map(|p| p.split_once('='));
                out.extend(
                    query
                        .filter(|(k, v)| secret_name(k) || !plain(v))
                        .map(|(_, v)| v),
                );
                for (k, v) in &r.headers {
                    let Ok(v) = v.to_str() else { continue };
                    if !secret_name(k.as_str()) && plain(v) {
                        continue;
                    }
                    out.push(v);
                    // `Bearer <토큰>` 은 토큰만 찍히기도 한다.
                    out.extend(v.split_once(' ').map(|(_, token)| token));
                }
            }
        }
        out.retain(|v| v.len() >= SECRET_MIN);
        out
    }
}

/// `values` 를 `text` 에서 가린다.
fn hide(text: &str, mut values: Vec<&str>) -> String {
    // 긴 것부터 — 짧은 값이 긴 값의 일부면 나머지가 남는다.
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    values
        .iter()
        .fold(text.to_owned(), |t, v| t.replace(v, REDACTED))
}

/// 설정 파일의 값 하나 — 적힌 글 조각을 그대로 쥔다.
struct Leaf<'a> {
    /// 바깥 객체부터의 이름들.
    path: Vec<String>,
    /// 배열의 것인가.
    listed: bool,
    /// `"이름": 값`. 배열의 것이면 값만.
    whole: &'a str,
    raw: &'a str,
    /// 원문에서 `raw` 의 자리와, 열린 묶음의 수.
    at: usize,
    depth: usize,
}

/// 원문의 값들. `json` 은 이미 읽힌 JSON 이다.
fn leaves(json: &str) -> Vec<Leaf<'_>> {
    let bytes = json.as_bytes();
    // 열린 묶음들 — 객체인가와, 지금 이름·그 자리.
    let mut open: Vec<(bool, Option<(String, usize)>)> = Vec::new();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        let start = i;
        i += 1;
        match bytes[start] {
            b @ (b'{' | b'[') => open.push((b == b'{', None)),
            b'}' | b']' => drop(open.pop()),
            b',' => open.iter_mut().last().into_iter().for_each(|f| f.1 = None),
            b':' | b' ' | b'\t' | b'\n' | b'\r' => {}
            b => {
                if b == b'"' {
                    while bytes.get(i).is_some_and(|b| *b != b'"') {
                        i += 1 + usize::from(bytes[i] == b'\\');
                    }
                    i += 1;
                } else {
                    while bytes.get(i).is_some_and(|b| !b",]} \t\n\r".contains(b)) {
                        i += 1;
                    }
                }
                let raw = json.get(start..i).unwrap_or_default();
                let named = match open.last_mut() {
                    Some((true, name @ None)) => {
                        *name = Some((value_of(raw), start));
                        continue;
                    }
                    Some((_, name)) => name.as_ref().map(|n| n.1),
                    None => None,
                };
                out.push(Leaf {
                    path: open
                        .iter()
                        .filter_map(|f| Some(f.1.as_ref()?.0.clone()))
                        .collect(),
                    listed: named.is_none(),
                    whole: json.get(named.unwrap_or(start)..i).unwrap_or_default(),
                    raw,
                    at: start,
                    depth: open.len(),
                });
            }
        }
    }
    out
}

/// 글이면 푼 글, 아니면(수) 적힌 그대로.
fn value_of(raw: &str) -> String {
    serde_json::from_str(raw).unwrap_or_else(|_| raw.to_owned())
}

/// 설정 파일을 그대로(또는 `jq` 로) 찍은 글에서 가릴 것 — 셸 명령이 파일을 읽으면 푼 값이 아니라 이 글이 나온다. 값만 떼어 어디서나 가리면 흔한
/// 낱말이 모든 글에서 사라져 사용자의 파일이 망가지므로, **적힌 자리째** 넣는다. 값만 넣는 것은 키의 꼴뿐이다.
fn as_written(json: &str, broken: &[Broken]) -> Vec<String> {
    let mut out = Vec::new();
    // 비밀의 이름인 인자(`--api-key`)의 자리와 글.
    let mut name_of_next: Option<(usize, &str)> = None;
    for leaf in leaves(json) {
        let path: Vec<&str> = leaf.path.iter().map(String::as_str).collect();
        let ["mcp", "servers", server, field, inner @ ..] = path.as_slice() else {
            continue;
        };
        // 서버의 자리(`type` 은 환경 변수의 이름일 수도 있다)와, 비밀일 수 없는 값.
        let fixed = matches!(*field, "type" | "cwd" | "disabled" | "enabled") && inner.is_empty();
        if fixed || *field == "timeout" || matches!(leaf.raw, "true" | "false" | "null") {
            continue;
        }
        let value = value_of(leaf.raw);
        let wrong = broken.iter().any(|b| b.name == *server);
        let argument = leaf.listed || matches!(*field, "command" | "args");
        let next = (argument && names_a_secret(&value)).then_some((leaf.at, leaf.raw));
        let named = std::mem::replace(&mut name_of_next, next).filter(|_| argument);
        // 낱말·수·패키지 이름·호스트·경로는 홀로 가리지 않는다.
        let alone = wrong
            && !value.contains('/')
            && (named.is_some() || !matches!(*field, "command" | "args"));
        if let Some((at, name)) = named
            && !only_variables(&value)
        {
            // 값이 낱말 하나일 수 있어 이름과 함께 — 적힌 대로와 다시 찍힌 꼴(`jq`, `python -m json.tool`).
            let line = |n: usize| format!("\n{:1$}", "", n * leaf.depth);
            let between = [String::new(), " ".to_owned(), line(2), line(4)];
            out.extend(json.get(at..leaf.at + leaf.raw.len()).map(str::to_owned));
            out.extend(between.map(|b| format!("{name},{b}{}", leaf.raw)));
        }
        let password = password(&value);
        let keys: Vec<&str> = value
            .split(|c: char| c.is_whitespace() || "=,;&?#:/@{}\"'".contains(c))
            .filter(|v| key_shaped(v) || alone && mixed(v))
            .collect();
        // 멀쩡한 서버의 푼 값은 [`ServerConfig::secrets`] 가 안다 — 파일의 글이 그것과 다를 때와, 그것이 보지 않는 인자만 여기서 본다.
        let secret = if argument && wrong {
            !plain(&value) && !common_argument(&value)
        } else if argument {
            told(&value) || password.is_some() || !keys.is_empty()
        } else {
            let name = path.last().copied().unwrap_or_default();
            let differs = value.contains("{env:") || leaf.raw != format!("\"{value}\"");
            wrong || differs && (secret_name(name) || !plain(&value))
        };
        if !secret || only_variables(&value) {
            continue;
        }
        out.push(leaf.whole.to_owned());
        let again = Value::from(value.as_str()).to_string();
        let shown = [
            leaf.raw,
            if leaf.raw.starts_with('"') {
                &again
            } else {
                leaf.raw
            },
        ];
        match leaf.path.last().filter(|_| !leaf.listed) {
            Some(name) => {
                let name = Value::from(name.as_str());
                out.extend(
                    shown
                        .iter()
                        .flat_map(|v| [format!("{name}: {v}"), format!("{name}:{v}")]),
                );
            }
            None => out.push(again.clone()),
        }
        out.extend(password.map(|p| format!(":{p}@")));
        out.extend(keys.into_iter().map(str::to_owned));
    }
    out
}

/// 다음 인자가 비밀이라고 말하는 인자(`--api-key`).
fn names_a_secret(argument: &str) -> bool {
    argument.starts_with('-') && !argument.contains('=') && secret_name(argument)
}

/// `Authorization: …`·`--token=…` 처럼 비밀의 이름과 값이 함께 든 인자.
fn told(argument: &str) -> bool {
    let given = argument.strip_prefix("--header=").unwrap_or(argument);
    let named = given.split_once([':', '=']);
    named.is_some_and(|(k, v)| secret_name(k) && !v.starts_with("//") && !only_variables(v.trim()))
}

/// 선택지·`@묶음/꾸러미`·포트 — 따옴표까지 같은 글이 다른 파일에도 흔하다.
fn common_argument(v: &str) -> bool {
    let word = |b: u8| b.is_ascii_alphabetic() || b == b'-';
    v.starts_with('-') && v.bytes().all(word)
        || v.starts_with('@') && v.contains('/')
        || v.len() <= 5 && v.bytes().all(|b| b.is_ascii_digit())
}

/// 주소에 적힌 비밀번호.
fn password(s: &str) -> Option<&str> {
    let (_, rest) = s.split_once("://")?;
    let (account, _) = rest.split(['/', '?', '#']).next()?.rsplit_once('@')?;
    let (_, password) = account.split_once(':')?;
    (!only_variables(password)).then_some(password)
}

/// `{env:이름}`·`${이름}` 뿐인 글(앞에 `Bearer ` 가 있어도) — 적힌 비밀이 없다. `$이름` 은 `$` 로 시작하는 비밀번호와 가를 수 없어 아니다.
fn only_variables(v: &str) -> bool {
    let v = v.split_once(' ').map_or(v, |(_, token)| token).trim();
    let shell = v.strip_prefix("${").and_then(|n| n.strip_suffix('}'));
    let shell = shell.is_some_and(valid_env);
    let (literals, names) = split_env(v);
    let named = |n: &&str| valid_env(n) && !looks_like_key(n);
    shell || !names.is_empty() && literals.concat().is_empty() && names.iter().all(named)
}

/// `{env:…}` 를 뺀 글 조각들과, 그 안의 이름들.
fn split_env(s: &str) -> (Vec<&str>, Vec<&str>) {
    let (mut literals, mut names, mut rest) = (Vec::new(), Vec::new(), s);
    while let Some((before, name, after)) = rest.split_once("{env:").and_then(|(before, inner)| {
        let (name, after) = inner.split_once('}')?;
        Some((before, name, after))
    }) {
        literals.push(before);
        names.push(name);
        rest = after;
    }
    literals.push(rest);
    (literals, names)
}

fn valid_env(name: &str) -> bool {
    let first = name.bytes().next();
    first.is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// 변수 이름의 글자만으로 된 키인가 — 알려진 머리말이 붙었거나, `_` 로 나눈 한 토막이 길고 숫자가 섞였다.
pub fn looks_like_key(n: &str) -> bool {
    let long_mixed = |part: &str| part.len() >= 16 && part.bytes().any(|b| b.is_ascii_digit());
    (n.len() >= 20 && KEY_HEADS.iter().any(|h| n.starts_with(h))) || n.split('_').any(long_mixed)
}

/// 이름이 없어도 키로 볼 글 — 글자와 숫자가 섞인 긴 토막이 있다. 알려진 머리말이 붙었으면 덜 길어도 된다. 커밋 해시는 아니다.
fn key_shaped(v: &str) -> bool {
    let head = KEY_HEADS.iter().any(|h| v.replace('-', "_").starts_with(h));
    let mixed = |part: &str| {
        part.len() >= if head { 12 } else { 16 }
            && part.bytes().any(|b| b.is_ascii_digit())
            && part.bytes().any(|b| b.is_ascii_alphabetic())
    };
    let commit = v.len() == 40 && v.bytes().all(|b| b.is_ascii_hexdigit());
    !commit && v.split(['_', '-', '.']).any(mixed)
}

/// 글자와 숫자가 뒤섞인 값(`s3cret-pw`) — `python3.12`·`read_file_v2` 처럼 끝에 수가 붙은 이름은 아니다.
fn mixed(v: &str) -> bool {
    let turns = |part: &str| {
        let digits: Vec<bool> = part.bytes().map(|b| b.is_ascii_digit()).collect();
        digits.windows(2).filter(|w| w[0] != w[1]).count()
    };
    let mut parts = v.split(['_', '-', '.']);
    v.len() >= 8 && parts.any(|part| part.len() >= 6 && turns(part) >= 2)
}

/// 경로나 낱말 하나(`/Users/…`, `C:\\…`, `production`) — 가리면 결과의 멀쩡한 글까지 망가진다.
fn plain(v: &str) -> bool {
    v.starts_with(['/', '~'])
        || v.get(1..3).is_some_and(|s| s == ":\\" || s == ":/")
        || v.bytes().all(|b| b.is_ascii_alphabetic())
}

/// `--api-key` 처럼 값이 비밀인 인자의 이름.
fn secret_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["key", "token", "secret", "pass", "auth", "cred", "cookie"]
        .iter()
        .any(|w| name.contains(w))
}

impl LocalServer {
    /// 실행 파일과 인자 — 사용자에게 보여 주는 용도.
    pub fn command(&self) -> &[String] {
        &self.command
    }

    pub fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }
}

impl RemoteServer {
    /// `https://host[:port]` — 경로·쿼리에는 토큰이 있을 수 있어 내주지 않는다.
    pub fn origin(&self) -> String {
        self.url.origin().ascii_serialization()
    }
}

impl fmt::Debug for LocalServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // 인자에도 토큰을 적는 서버가 있다 — 실행 파일만 보인다.
        f.debug_struct("LocalServer")
            .field("program", &self.command.first())
            .field("args", &self.command.len().saturating_sub(1))
            .field("environment", &self.environment.keys())
            .field("sandbox", &self.sandbox)
            .field("allow_paths", &self.allow_paths)
            .field("cwd", &self.cwd)
            .finish()
    }
}

impl fmt::Debug for RemoteServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("RemoteServer")
            .field("origin", &self.origin())
            .field("headers", &names)
            .finish()
    }
}

/// 서버 이름 — 도구 이름의 접두가 된다. `__` 가 없고 `_` 로 끝나지 않아야 `<서버>__<도구>` 가 한 가지로만 나뉜다.
fn valid_server_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= SERVER_NAME_MAX
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && !name.contains("__")
        && !name.ends_with('_')
}

fn server(
    name: String,
    v: Value,
    common: Timeouts,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<(ServerConfig, Vec<String>), ConfigError> {
    let at = format!("서버 {name:?}");
    let Value::Object(mut m) = v else {
        return err(&at, "객체가 아닙니다");
    };
    let enabled = m.remove("enabled");
    let disabled = m.remove("disabled");
    if enabled.is_some() && disabled.is_some() {
        return err(&at, "enabled 와 disabled 를 함께 쓸 수 없습니다");
    }
    let enabled = match (enabled, disabled) {
        (Some(Value::Bool(b)), None) => b,
        (Some(_), _) => return err(&at, "enabled 는 true·false 여야 합니다"),
        (None, Some(Value::Bool(b))) => !b,
        (None, Some(_)) => return err(&at, "disabled 는 true·false 여야 합니다"),
        (None, None) => true,
    };
    match m.remove("oauth") {
        None | Some(Value::Bool(false)) => {}
        Some(_) => {
            return err(
                &at,
                "OAuth 는 지원하지 않습니다 — headers 에 토큰을 적으세요",
            );
        }
    }
    let mut notes = Vec::new();
    for key in ["codemode", "pool", "protocol"] {
        if m.remove(key).is_some() {
            notes.push(format!("{name}: {key} 는 쓰지 않습니다"));
        }
    }
    let own = match m.remove("timeout") {
        None => Timeouts::default(),
        Some(v) => timeouts(&at, v)?,
    };
    let timeouts = Timeouts {
        startup: own.startup.or(common.startup),
        catalog: own.catalog.or(common.catalog),
        execution: own.execution.or(common.execution),
    };
    let kind = match m.remove("type").as_ref().and_then(Value::as_str) {
        Some("local") => ServerKind::Local(local(&at, &mut m, env)?),
        Some("remote") => ServerKind::Remote(remote(&at, &mut m, env)?),
        _ => return err(&at, "type 은 \"local\" 또는 \"remote\" 여야 합니다"),
    };
    no_more_keys(&at, &m)?;
    Ok((
        ServerConfig {
            name,
            enabled,
            kind,
            timeouts,
        },
        notes,
    ))
}

/// `{env:…}` 를 풀지 않는 자리에 적었으면 알릴 글.
fn literal_env(v: &Value) -> Option<String> {
    let has = |v: &Value| match v {
        Value::String(s) => s.contains("{env:"),
        Value::Array(items) => {
            let mut texts = items.iter().filter_map(Value::as_str);
            texts.any(|s| s.contains("{env:"))
        }
        _ => false,
    };
    let keys = ["command", "url", "cwd", "allow_paths"];
    let key = keys.into_iter().find(|k| has(&v[*k]))?;
    Some(format!(
        "{key} 의 {{env:…}} 는 풀지 않습니다 — environment·headers 의 값에서만 풉니다"
    ))
}

/// `{startup, catalog, execution}` — 양의 정수(ms)만.
fn timeouts(at: &str, v: Value) -> Result<Timeouts, ConfigError> {
    let Value::Object(m) = v else {
        return err(at, "timeout 은 객체여야 합니다");
    };
    let mut out = Timeouts::default();
    for (k, v) in m {
        let slot = match k.as_str() {
            "startup" => &mut out.startup,
            "catalog" => &mut out.catalog,
            "execution" => &mut out.execution,
            _ => return err(at, &format!("timeout 의 모르는 키 {k:?}")),
        };
        match v.as_u64().filter(|n| *n > 0) {
            Some(ms) => *slot = Some(Duration::from_millis(ms)),
            None => return err(at, &format!("timeout.{k} 는 양의 정수(ms)여야 합니다")),
        }
    }
    Ok(out)
}

/// 값 안의 `{env:이름}`을 푼다 — 한 번만 훑어 푼 값 안을 다시 풀지 않는다.
/// 닫히지 않은 `{env:`는 글자 그대로 둔다.
fn expand(
    at: &str,
    value: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<String, ConfigError> {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    loop {
        let Some(at_brace) = rest.find('{') else {
            out.push_str(rest);
            return Ok(out);
        };
        let tail = &rest[at_brace..];
        if tail.starts_with("{file:") {
            return err(at, "{file:…} 은 지원하지 않습니다");
        }
        let Some(inner) = tail.strip_prefix("{env:") else {
            out.push_str(&rest[..=at_brace]);
            rest = &rest[at_brace + 1..];
            continue;
        };
        let Some(close) = inner.find('}') else {
            out.push_str(rest);
            return Ok(out);
        };
        let name = &inner[..close];
        // 이름을 적지 않는다 — 여기에 키를 붙여 넣는 일이 있다.
        if looks_like_key(name) {
            return err(
                at,
                "{env:…} 에는 환경 변수의 이름을 적습니다 — 키는 환경 변수에 두고 그 이름을 적으세요",
            );
        }
        if !valid_env(name) {
            return err(at, "환경 변수 이름이 올바르지 않습니다");
        }
        let upper = name.to_ascii_uppercase();
        if RESERVED_ENV_PREFIXES.iter().any(|p| upper.starts_with(p)) {
            return err(at, &format!("환경 변수 {name} 은 넘길 수 없습니다"));
        }
        let Some(resolved) = env(name) else {
            return err(at, &format!("환경 변수 {name} 이 없습니다"));
        };
        out.push_str(&rest[..at_brace]);
        out.push_str(&resolved);
        rest = &inner[close + 1..];
    }
}

fn no_more_keys(at: &str, m: &Map<String, Value>) -> Result<(), ConfigError> {
    match m.keys().next() {
        None => Ok(()),
        Some(k) => err(at, &format!("모르는 키 {k:?}")),
    }
}

fn string_map(
    at: &str,
    key: &str,
    m: &mut Map<String, Value>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<(String, String)>, ConfigError> {
    let entries = match m.remove(key) {
        None => return Ok(Vec::new()),
        Some(Value::Object(e)) => e,
        Some(_) => return err(at, &format!("{key} 는 객체여야 합니다")),
    };
    entries
        .into_iter()
        .map(|(k, v)| match v {
            Value::String(s) => Ok((k, expand(at, &s, env)?)),
            _ => err(at, &format!("{key} 의 {k:?} 는 문자열이어야 합니다")),
        })
        .collect()
}

fn local(
    at: &str,
    m: &mut Map<String, Value>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<LocalServer, ConfigError> {
    const SHAPE: &str = "command 는 비지 않은 문자열 배열이어야 합니다";
    let Some(Value::Array(items)) = m.remove("command") else {
        return err(at, SHAPE);
    };
    let mut command = Vec::with_capacity(items.len());
    for i in items {
        match i {
            Value::String(s) if !s.contains('\0') => command.push(s),
            _ => return err(at, SHAPE),
        }
    }
    let Some(program) = command.first().filter(|p| !p.is_empty()) else {
        return err(at, SHAPE);
    };
    // 상대 경로는 작업 폴더(신뢰하지 않는 저장소일 수 있다)의 파일을 띄우게 된다.
    if program.contains(['/', '\\']) && !Path::new(program).is_absolute() {
        return err(
            at,
            "command 의 실행 파일은 이름만 적거나 절대 경로여야 합니다",
        );
    }
    let mut environment = BTreeMap::new();
    for (k, v) in string_map(at, "environment", m, env)? {
        if k.is_empty() || k.contains(['=', '\0']) || v.contains('\0') {
            return err(at, &format!("environment 의 {k:?} 를 쓸 수 없습니다"));
        }
        let upper = k.to_ascii_uppercase();
        if RESERVED_ENV_PREFIXES.iter().any(|p| upper.starts_with(p)) {
            return err(
                at,
                &format!("environment 의 {k:?} 는 OpenMake 가 쓰는 이름입니다"),
            );
        }
        environment.insert(k, v);
    }
    let sandbox = match m.remove("sandbox") {
        None => true,
        Some(Value::Bool(b)) => b,
        Some(_) => return err(at, "sandbox 는 true·false 여야 합니다"),
    };
    let cwd = match m.remove("cwd") {
        None => None,
        Some(Value::String(s)) if Path::new(&s).is_absolute() && !s.contains('\0') => Some(s),
        Some(_) => return err(at, "cwd 는 절대 경로의 문자열이어야 합니다"),
    };
    Ok(LocalServer {
        command,
        environment,
        sandbox,
        allow_paths: allow_paths(at, m)?,
        cwd,
    })
}

fn allow_paths(at: &str, m: &mut Map<String, Value>) -> Result<Vec<String>, ConfigError> {
    const SHAPE: &str = "allow_paths 는 절대 경로의 배열이어야 합니다(~ 는 풀지 않습니다)";
    let items = match m.remove("allow_paths") {
        None => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => return err(at, SHAPE),
    };
    items
        .into_iter()
        .map(|i| match i {
            Value::String(s) if Path::new(&s).is_absolute() && !s.contains('\0') => Ok(s),
            _ => err(at, SHAPE),
        })
        .collect()
}

pub(crate) fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(d)) => d == "localhost",
        Some(Host::Ipv4(ip)) => ip == std::net::Ipv4Addr::LOCALHOST,
        Some(Host::Ipv6(ip)) => ip == std::net::Ipv6Addr::LOCALHOST,
        None => false,
    }
}

fn remote(
    at: &str,
    m: &mut Map<String, Value>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<RemoteServer, ConfigError> {
    let Some(Value::String(raw)) = m.remove("url") else {
        return err(at, "url 은 문자열이어야 합니다");
    };
    let Ok(url) = Url::parse(&raw) else {
        return err(at, "url 을 읽을 수 없습니다");
    };
    match url.scheme() {
        "https" => {}
        "http" if is_loopback(&url) => {}
        _ => {
            return err(
                at,
                "url 은 https 여야 합니다(http 는 localhost·127.0.0.1·::1 만)",
            );
        }
    }
    if !url.username().is_empty() || url.password().is_some() {
        return err(at, "url 에 계정 정보를 넣지 않습니다 — headers 를 씁니다");
    }
    if url.fragment().is_some() {
        return err(at, "url 에 # 부분을 넣지 않습니다");
    }
    let mut headers: Vec<(HeaderName, HeaderValue)> = Vec::new();
    for (k, v) in string_map(at, "headers", m, env)? {
        let Ok(name) = HeaderName::from_bytes(k.as_bytes()) else {
            return err(at, &format!("headers 의 {k:?} 는 헤더 이름이 아닙니다"));
        };
        if RESERVED_HEADERS.contains(&name.as_str()) || name.as_str().starts_with("mcp-") {
            return err(at, &format!("headers 의 {k:?} 는 바꿀 수 없습니다"));
        }
        if headers.iter().any(|(n, _)| *n == name) {
            return err(at, &format!("headers 의 {k:?} 가 겹칩니다"));
        }
        let Ok(mut value) = HeaderValue::from_str(&v) else {
            return err(
                at,
                &format!("headers 의 {k:?} 값에 쓸 수 없는 글자가 있습니다"),
            );
        };
        value.set_sensitive(true);
        headers.push((name, value));
    }
    Ok(RemoteServer { url, headers })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn one(server: &str) -> Result<McpConfig, ConfigError> {
        McpConfig::parse(&format!(r#"{{"mcp":{{"servers":{{"s":{server}}}}}}}"#))
    }

    #[test]
    fn reads_both_kinds() {
        let c = McpConfig::parse(
            r#"{"theme":"x","mcp":{"servers":{
              "files":{"type":"local","command":["npx","-y","pkg"],"environment":{"TOKEN":"SECRET1"}},
              "web":{"type":"remote","url":"https://example.com/mcp/SECRET2?k=SECRET2","headers":{"Authorization":"Bearer SECRET3"},"enabled":false}
            }}}"#,
        )
        .unwrap();
        let [files, web] = c.servers() else {
            panic!("서버 둘")
        };
        assert!(files.enabled() && !web.enabled());
        let ServerKind::Local(l) = files.kind() else {
            panic!("local")
        };
        assert_eq!(l.command(), ["npx", "-y", "pkg"]);
        let ServerKind::Remote(r) = web.kind() else {
            panic!("remote")
        };
        assert_eq!(r.origin(), "https://example.com");
        let d = format!("{c:?}");
        assert!(d.contains("authorization") && d.contains("TOKEN"), "{d}");
        assert!(!d.contains("SECRET"), "{d}");
    }

    #[test]
    fn a_local_server_is_confined_unless_it_says_otherwise() {
        let of = |more: &str| -> Result<LocalServer, ConfigError> {
            let c = one(&format!(r#"{{"type":"local","command":["x"]{more}}}"#))?;
            if let Some(b) = c.broken().first() {
                return Err(ConfigError(b.why.clone()));
            }
            let ServerKind::Local(l) = c.servers()[0].kind().clone() else {
                panic!("local")
            };
            Ok(l)
        };
        let l = of("").unwrap();
        assert!(l.sandbox && l.allow_paths.is_empty());
        assert!(!of(r#","sandbox":false"#).unwrap().sandbox);
        let abs = if cfg!(windows) { "C:/a" } else { "/a" };
        let l = of(&format!(r#","allow_paths":["{abs}"]"#)).unwrap();
        assert_eq!(l.allow_paths, [abs]);
        for bad in [
            r#","sandbox":"no""#,
            r#","allow_paths":"/a""#,
            r#","allow_paths":["a"]"#,
            r#","allow_paths":["~/a"]"#,
            r#","allow_paths":[1]"#,
        ] {
            assert!(of(bad).is_err(), "{bad}");
        }
        let remote = r#"{"type":"remote","url":"https://example.com/","sandbox":false}"#;
        assert_eq!(one(remote).unwrap().broken()[0].name, "s");
    }

    #[test]
    fn configured_secrets_are_redacted() {
        let c = one(
            r#"{"type":"local","command":["srv","--api-key","ARGKEY1","--token=ARGKEY2","--dir","plain-dir"],
                "environment":{"A_TOKEN":"envsecret","B":"envsecret-longer","DEBUG":"1","ROOT":"/home/work","MODE":"production"}}"#,
        )
        .unwrap();
        assert_eq!(
            c.servers()[0].redact(
                "ARGKEY1 ARGKEY2 plain-dir envsecret-longer envsecret 1 /home/work production"
            ),
            "[REDACTED] [REDACTED] plain-dir [REDACTED] [REDACTED] 1 /home/work production"
        );
        let c = one(
            r#"{"type":"remote","url":"https://example.com/?k=QUERY-1&mode=fast","headers":{"Authorization":"Bearer HEADKEY","X-Mode":"production"}}"#,
        )
        .unwrap();
        assert_eq!(
            c.servers()[0].redact("Bearer HEADKEY / HEADKEY / QUERY-1 production"),
            "[REDACTED] / [REDACTED] / [REDACTED] production"
        );
    }

    #[test]
    fn missing_section_is_empty() {
        for s in ["{}", r#"{"mcp":{}}"#, r#"{"mcp":{"servers":{}}}"#] {
            assert!(McpConfig::parse(s).unwrap().servers().is_empty());
        }
        for s in [
            "[]",
            "{",
            r#"{"mcp":[]}"#,
            r#"{"mcp":{"server":{}}}"#,
            r#"{"mcp":{"servers":[]}}"#,
        ] {
            assert!(McpConfig::parse(s).is_err(), "{s}");
        }
    }

    #[test]
    fn server_names_cannot_blur_the_prefix() {
        for bad in [
            "",
            "a__b",
            "a_",
            "_a",
            "-a",
            "a.b",
            "a b",
            "가",
            &"a".repeat(33),
        ] {
            assert!(!valid_server_name(bad), "{bad:?}");
        }
        for ok in ["a", "my-server_2", &"a".repeat(32)] {
            assert!(valid_server_name(ok), "{ok:?}");
        }
    }

    #[test]
    fn rejects_bad_local() {
        for bad in [
            r#"{"type":"local"}"#,
            r#"{"type":"local","command":[]}"#,
            r#"{"type":"local","command":"npx x"}"#,
            r#"{"type":"local","command":[""]}"#,
            r#"{"type":"local","command":["./run.sh"]}"#,
            r#"{"type":"local","command":["a/../b"]}"#,
            r#"{"type":"local","command":["a",1]}"#,
            r#"{"type":"local","command":["a\u0000"]}"#,
            r#"{"type":"local","command":["a"],"environment":{"A=B":"x"}}"#,
            r#"{"type":"local","command":["a"],"environment":{"OMK_COMPANION_API_KEY":"x"}}"#,
            r#"{"type":"local","command":["a"],"environment":{"openmake_api_key":"x"}}"#,
            r#"{"type":"local","command":["a"],"url":"https://example.com"}"#,
            r#"{"type":"local","command":["a"],"enabled":"no"}"#,
            r#"{"type":"stdio","command":["a"]}"#,
            r#"{"command":["a"]}"#,
        ] {
            let c = one(bad).unwrap();
            assert!(c.servers().is_empty() && c.broken()[0].name == "s", "{bad}");
        }
    }

    #[test]
    fn remote_is_https_or_loopback() {
        for ok in [
            "https://example.com/mcp",
            "http://localhost:3000/mcp",
            "http://127.0.0.1:1",
            "http://[::1]:1/",
        ] {
            let c = one(&format!(r#"{{"type":"remote","url":"{ok}"}}"#)).unwrap();
            assert_eq!(c.servers().len(), 1, "{ok}");
        }
        for bad in [
            "http://example.com/mcp",
            "http://127.0.0.1.example.com/",
            "http://localhost.example.com/",
            "http://127.0.0.2/",
            "http://0.0.0.0/",
            "ws://localhost/",
            "file:///etc/passwd",
            "https://user:pw@example.com/",
            "https://example.com/#x",
            "nonsense",
        ] {
            let c = one(&format!(r#"{{"type":"remote","url":"{bad}"}}"#)).unwrap();
            assert!(c.servers().is_empty() && c.broken().len() == 1, "{bad}");
        }
    }

    #[test]
    fn rejects_bad_headers_without_leaking_values() {
        for h in [
            r#"{"Host":"SECRET"}"#,
            r#"{"Mcp-Session-Id":"SECRET"}"#,
            r#"{"content-length":"SECRET"}"#,
            r#"{"bad name":"SECRET"}"#,
            r#"{"X-A":"SECRET\r\nX-B: 1"}"#,
            r#"{"X-A":"SECRET","x-a":"SECRET"}"#,
            r#"{"X-A":["SECRET"]}"#,
        ] {
            let c = one(&format!(
                r#"{{"type":"remote","url":"https://example.com","headers":{h}}}"#
            ))
            .unwrap();
            let why = &c.broken()[0].why;
            assert!(!why.contains("SECRET"), "{why}");
        }
    }

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        }
    }

    #[test]
    fn the_opencode_shape_is_read() {
        let c = McpConfig::parse_with(
            r#"{"mcp": {"timeout": {"startup": 30000},
           "servers": {
             "docs":  {"type": "remote", "url": "https://mcp.example.com/",
                       "headers": {"Authorization": "Bearer {env:DOCS_TOKEN}"}, "oauth": false},
             "files": {"type": "local", "command": ["my-mcp-server", "--stdio"],
                       "environment": {"MY_TOKEN": "{env:MY_TOKEN}"}, "disabled": false,
                       "timeout": {"execution": 300000}, "codemode": true},
             "old":   {"type": "local", "command": ["x"], "enabled": true, "disabled": true}}}}"#,
            &env_of(&[("DOCS_TOKEN", "docsecret"), ("MY_TOKEN", "mysecret")]),
        )
        .unwrap();
        let names: Vec<&str> = c.servers().iter().map(ServerConfig::name).collect();
        assert_eq!(names, ["docs", "files"]);
        assert_eq!(
            c.broken(),
            [Broken {
                name: "old".into(),
                why: "enabled 와 disabled 를 함께 쓸 수 없습니다".into(),
            }]
        );
        assert_eq!(c.notes(), ["files: codemode 는 쓰지 않습니다"]);
        assert_eq!(
            c.servers()[0].timeouts().startup,
            Some(Duration::from_millis(30000))
        );
        assert_eq!(
            c.servers()[1].timeouts().execution,
            Some(Duration::from_millis(300000))
        );
        assert_eq!(
            c.servers()[1].timeouts().startup,
            Some(Duration::from_millis(30000))
        );
        assert!(c.servers()[1].enabled());
        let d = format!("{c:?}");
        assert!(!d.contains("secret"), "{d}");
    }

    #[test]
    fn each_new_key_is_handled() {
        let with = |server: &str, env: &[(&str, &str)]| {
            McpConfig::parse_with(
                &format!(r#"{{"mcp":{{"servers":{{"s":{server}}}}}}}"#),
                &env_of(env),
            )
            .unwrap()
        };
        // disabled
        let c = with(r#"{"type":"local","command":["x"],"disabled":true}"#, &[]);
        assert!(!c.servers()[0].enabled());
        let c = with(r#"{"type":"local","command":["x"],"disabled":"no"}"#, &[]);
        assert_eq!(c.broken()[0].name, "s");
        // {env:} 여럿, 닫히지 않은 것, 없는 변수, 우리 이름, {file:}
        let c = with(
            r#"{"type":"local","command":["x"],"environment":{"A_TOKEN":"{env:A}-{env:B}","PLAIN":"{env:OPEN"}}"#,
            &[("A", "asecret"), ("B", "bsecret")],
        );
        assert_eq!(c.servers()[0].redact("asecret-bsecret"), "[REDACTED]");
        let c = with(
            r#"{"type":"local","command":["x"],"environment":{"A":"{env:NOPE}"}}"#,
            &[],
        );
        assert_eq!(c.broken()[0].why, "환경 변수 NOPE 이 없습니다");
        let c = with(
            r#"{"type":"local","command":["x"],"environment":{"A":"{env:omk_api_key}"}}"#,
            &[("omk_api_key", "secret")],
        );
        assert_eq!(
            c.broken()[0].why,
            "환경 변수 omk_api_key 은 넘길 수 없습니다"
        );
        assert!(!c.broken()[0].why.contains("secret"));
        let c = with(
            r#"{"type":"local","command":["x"],"environment":{"A":"{file:/tmp/x}"}}"#,
            &[],
        );
        assert_eq!(c.broken()[0].why, "{file:…} 은 지원하지 않습니다");
        // cwd
        let abs = if cfg!(windows) { "C:/work" } else { "/work" };
        let c = with(
            &format!(r#"{{"type":"local","command":["x"],"cwd":"{abs}"}}"#),
            &[],
        );
        let ServerKind::Local(l) = c.servers()[0].kind() else {
            panic!("local")
        };
        assert_eq!(l.cwd(), Some(abs));
        for bad in [
            r#"{"type":"local","command":["x"],"cwd":"work"}"#,
            r#"{"type":"local","command":["x"],"cwd":7}"#,
            r#"{"type":"remote","url":"https://example.com","cwd":"/work"}"#,
        ] {
            assert_eq!(with(bad, &[]).broken()[0].name, "s", "{bad}");
        }
        // timeout
        for bad in [
            r#"{"type":"local","command":["x"],"timeout":{"startup":0}}"#,
            r#"{"type":"local","command":["x"],"timeout":{"startup":-1}}"#,
            r#"{"type":"local","command":["x"],"timeout":{"startup":"1"}}"#,
            r#"{"type":"local","command":["x"],"timeout":{"other":1}}"#,
            r#"{"type":"local","command":["x"],"timeout":5}"#,
        ] {
            assert_eq!(with(bad, &[]).broken()[0].name, "s", "{bad}");
        }
        // oauth
        for bad in [
            r#"{"type":"remote","url":"https://example.com","oauth":true}"#,
            r#"{"type":"remote","url":"https://example.com","oauth":{}}"#,
        ] {
            assert_eq!(
                with(bad, &[]).broken()[0].why,
                "OAuth 는 지원하지 않습니다 — headers 에 토큰을 적으세요",
                "{bad}"
            );
        }
        // 쓰지 않는 키는 notes 로
        let c = with(
            r#"{"type":"local","command":["x"],"pool":{},"protocol":"x"}"#,
            &[],
        );
        assert_eq!(c.servers().len(), 1);
        assert_eq!(
            c.notes(),
            ["s: pool 는 쓰지 않습니다", "s: protocol 는 쓰지 않습니다"]
        );
    }

    #[test]
    fn resolved_values_follow_the_same_redaction_rules() {
        let c = McpConfig::parse_with(
            r#"{"mcp":{"servers":{"s":{"type":"local","command":["x"],
              "environment":{"MY_TOKEN":"{env:MY_TOKEN}","HOME_DIR":"{env:HOME}"}}}}}"#,
            &env_of(&[("MY_TOKEN", "mysecret"), ("HOME", "/home/work")]),
        )
        .unwrap();
        assert_eq!(
            c.servers()[0].redact("mysecret /home/work"),
            "[REDACTED] /home/work"
        );
    }

    #[test]
    fn one_broken_server_keeps_the_others() {
        let c = McpConfig::parse(
            r#"{"mcp":{"servers":{
              "good":{"type":"local","command":["x"]},
              "bad":{"type":"local","command":["x"],"nope":1}}}}"#,
        )
        .unwrap();
        assert_eq!(c.servers().len(), 1);
        assert_eq!(c.servers()[0].name(), "good");
        assert_eq!(c.broken()[0].name, "bad");
        assert!(c.broken()[0].why.contains("nope"), "{}", c.broken()[0].why);
        // 공통 timeout 이 틀리면 전체 오류다.
        assert!(McpConfig::parse(r#"{"mcp":{"timeout":{"startup":0},"servers":{}}}"#).is_err());
        assert!(McpConfig::parse(r#"{"mcp":{"timeout":{},"other":{}}}"#).is_err());
    }

    /// 어떤 설정이 있어도 그대로여야 하는 글 — 모델이 읽고 그대로 적으므로, 가리면 사용자의 파일이 망가진다. **가리는 규칙을 넓힐 때는 이
    /// 목록도 늘린다.**
    const COMMON: &str = r#"
switch (x) { default: return; case 1: token= session= sid_2026= }
default: postgres: admin: postgres admin app root {env:PW} {env:TOK} ${AUTH_TOKEN} $AUTH_TOKEN
image: postgres:16-alpine
postgres://localhost:5432/app redis://localhost https://example.com/mcp
Authorization: Bearer Basic Token Cookie password secret example
<input type="password" name="password"> {"password": "", "port": "8080", "name": "web"}
retries: 200000 timeout: 120000 port: 80808080 pin: 19870412
npx -y @modelcontextprotocol/server-postgres@1.0.0 mcp-server-2026-latest --verbose
{"command": "npx", "args": ["-y", "@modelcontextprotocol/server-postgres@1.0.0", "--password", "${AUTH_TOKEN}"]}
sk-learn-mcp-server-latest hf-mcp-server-production my_project_1234567890123456
9fceb02d0ae598e95dc970b74767f19372d61af8 C:\work\new "a\"b"
python3.12 node20-slim qwen2.5-coder:7b db1a.example.com es2022
streamable-http stdio src/app.config.ts read_file_v2 application/json require
MAX_TOKENS API_KEY access_token"#;

    /// 서버의 앞부분과 틀리게 만드는 글 — 같은 설정을 멀쩡한 것과 틀린 것으로 본다.
    fn written(server: &str, wrong: bool) -> String {
        let nope = if wrong { r#""nope":1,"# } else { "" };
        format!(r#"{{"mcp":{{"servers":{{"s":{{{nope}{server}}}}}}}}}"#)
    }

    /// 비밀을 적은 자리마다: 설정 파일을 그대로 찍어도, `jq` 로 찍어도 나가지 않는다. 그러면서 흔한 글은 그대로다.
    #[test]
    fn secrets_are_hidden_where_they_are_written() {
        const LOCAL: &str = r#""type":"local","command":["x"]"#;
        const REMOTE: &str = r#""type":"remote","url":"https://example.com/mcp""#;
        const UUID: &str = "550e8400-e29b-41d4-a716-446655440000";
        let env = env_of(&[("H", "db.example.com"), ("TOK", "resolved-t0ken")]);
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.c2lnbmF0dXJlMTIzNDU2";
        let args = |a: &str| format!(r#""type":"local","command":["x",{a}]"#);
        let local = |k: &str, v: &str| format!(r#"{LOCAL},"{k}":{v}"#);
        let remote = |k: &str, v: &str| format!(r#"{REMOTE},"{k}":{v}"#);
        // (서버, 나가면 안 되는 글).
        let both = [
            // 멀쩡한 설정에도 있는 꼴.
            (
                local(
                    "environment",
                    r#"{"DB":"postgres://u:pa-HIDEME@{env:H}/db"}"#,
                ),
                "HIDEME",
            ),
            (
                local(
                    "environment",
                    r#"{"A_KEY":"pa\"HIDEME\\1","B_KEY":"sl\/HIDEME"}"#,
                ),
                "HIDEME",
            ),
            (local("environment", r#"{"SIGNAL_PIN":"482913"}"#), "482913"),
            (
                local(
                    "environment",
                    r#"{"U":"jdbc:sqlserver://h:1433;password=HIDEME;user=sa"}"#,
                ),
                "HIDEME",
            ),
            (
                remote("headers", r#"{"Authorization":"Bearer HIDEME-{env:H}"}"#),
                "HIDEME",
            ),
            (
                remote("headers", r#"{"Cookie" : "session=HIDEME"}"#),
                "HIDEME",
            ),
            (
                args(r#""postgresql://app:HIDEME@host/db?sslmode=require""#),
                "HIDEME",
            ),
            (
                args(r#""postgresql://postgres:password@localhost:5432/mydb""#),
                ":password@",
            ),
            (
                args(r#""--dsn=postgres://user:password@localhost""#),
                ":password@",
            ),
            (args(r#""--pat","ghp_0123456789abcdefHIDEME""#), "HIDEME"),
            (args(r#""--api-key", "HIDEME""#), "HIDEME"),
            (args(r#""--token=HIDEME-1""#), "HIDEME"),
            (
                args(r#""--header","Authorization: Bearer HIDEME==""#),
                "HIDEME",
            ),
            (
                args(r#""--header=Authorization: Bearer HIDEME==""#),
                "HIDEME",
            ),
            (args(r#""-HAuthorization: Bearer HIDEME==""#), "HIDEME"),
        ];
        let wrong = [
            (
                args(r#""--password","password""#),
                "\"--password\",\"password\"",
            ),
            // 틀린 서버에만 있는 꼴 — 이름도 자리도 믿지 않는다.
            (
                r#""type":"remote","url":"https://user:p;a|s^HIDEME==@example.com/mcp""#.to_owned(),
                "HIDEME",
            ),
            (
                r#""type":"remote","url":"https://example.com/mcp#access_token=HIDEME""#.to_owned(),
                "HIDEME",
            ),
            (
                r#""type":"remote","url":"https://example.com/mcp#HIDEME""#.to_owned(),
                "HIDEME",
            ),
            (
                r#""serverUrl":"https://example.com/HIDEME/mcp?k=1""#.to_owned(),
                "HIDEME",
            ),
            (
                local("environment", r#"{"DB_PASSWORD":19870412,"PORT":80808080}"#),
                ": 19870412",
            ),
            (
                local("environment", r#"{"DB_PASSWORD":19870412}"#),
                ":19870412",
            ),
            (remote("headers", r#"{"X-Api-Key":73519264}"#), "73519264"),
            (
                remote("headers", &format!(r#"["Authorization: Bearer {jwt}"]"#)),
                jwt,
            ),
            (
                remote("headers", &format!(r#"["X-Api-Key: {UUID}"]"#)),
                UUID,
            ),
            (
                remote("headers", &format!(r#""Authorization: Bearer {jwt}""#)),
                jwt,
            ),
            (
                remote("auth", &format!(r#"{{"type":"bearer","bearer":"{UUID}"}}"#)),
                UUID,
            ),
            (
                local("auth", r#"{"type":"api-key","value":"HIDEME"}"#),
                "HIDEME",
            ),
            (
                local("env", r#"[{"name":"API_KEY","value":"HIDEME"}]"#),
                "HIDEME",
            ),
            (local("env", r#"["PGPW=HIDEME"]"#), "HIDEME"),
            (
                local("env", r#"{"type":"HIDEME","MY_KEY":"HIDEME"}"#),
                "HIDEME",
            ),
            (local("enviroment", r#"{"PGPW":"HIDEME"}"#), "HIDEME"),
            (
                local("environment", r#"{"A":"{env:sk_live_0123456789abcdef}"}"#),
                "sk_live",
            ),
            (
                local("args", r#"["--api-key","HIDEME","--verbose"]"#),
                "HIDEME",
            ),
            (r#""command":"npx x --pw HIDEME""#.to_owned(), "HIDEME"),
        ];
        let both = both.iter().flat_map(|c| [(c, false), (c, true)]);
        let mut failed = Vec::new();
        for ((server, secret), bad) in both.chain(wrong.iter().map(|c| (c, true))) {
            let json = written(server, bad);
            let c = McpConfig::parse_with(&json, &env).unwrap();
            assert_eq!(
                c.broken().len(),
                usize::from(bad),
                "{json} {:?}",
                c.broken()
            );
            let pretty: Value = serde_json::from_str(&json).unwrap();
            for shown in [json.clone(), format!("{pretty:#}"), pretty.to_string()] {
                let hidden = c.redact(&shown);
                if hidden.contains(secret) {
                    failed.push(hidden);
                }
            }
            if c.redact(COMMON) != COMMON {
                failed.push(format!("흔한 글: {json}"));
            }
            assert!(!format!("{c:?}").contains("HIDEME"), "{c:?}");
        }
        assert!(failed.is_empty(), "{failed:#?}");
        // 글자와 숫자가 뒤섞인 값과 키의 꼴이면 값만 떼어 찍어도 가린다.
        let c = McpConfig::parse(&written(&local("env", r#"{"A":"env-s3cret"}"#), true)).unwrap();
        assert_eq!(c.redact("env-s3cret"), REDACTED);
        for key in [
            jwt,
            "ghp_0123456789abcdefHIDEME",
            "sk-proj-Ab12Cd34Ef56Gh78",
        ] {
            let c = McpConfig::parse(&written(&args(&format!(r#""--pat={key}""#)), true)).unwrap();
            assert_eq!(c.redact(&format!("pat {key}")), format!("pat {REDACTED}"));
        }
    }

    /// 비밀이 없는 설정은 멀쩡하든 틀리든 흔한 글을 건드리지 않는다.
    #[test]
    fn common_text_stays_as_it_is() {
        let env = env_of(&[
            ("PW", "resolved-s3cret"),
            ("TOK", "resolved-t0ken"),
            ("H", "db.example.com"),
        ]);
        for (server, good) in [
            (
                r#""type":"local","command":["x"],"environment":{"U":"redis://default:{env:PW}@h/0","W":"postgres://postgres:{env:PW}@h/app"}"#,
                true,
            ),
            (
                r#""type":"local","command":["x"],"environment":{"U":"postgres://postgres@{env:H}/app","W":"mongodb://admin:{env:PW}@h"}"#,
                true,
            ),
            (
                r#""type":"local","command":["x"],"environment":{"U_TOKEN":"token={env:TOK}"}"#,
                true,
            ),
            (
                r#""type":"local","command":["npx","-y","@modelcontextprotocol/server-postgres@1.0.0","mcp-server-2026-latest","postgresql://postgres:{env:PW}@h/app","postgres://postgres:postgres@h/app","--header","Authorization: Bearer ${AUTH_TOKEN}","--port","8080"]"#,
                true,
            ),
            (
                r#""type":"local","command":["x","sk-learn-mcp-server-latest","hf-mcp-server-production","my_project_1234567890123456","9fceb02d0ae598e95dc970b74767f19372d61af8"]"#,
                true,
            ),
            (
                r#""type":"remote","url":"https://example.com/mcp","headers":{"Authorization":"Token token={env:TOK}","Cookie":"session={env:TOK}","X-Auth":"sid_2026={env:TOK}"}"#,
                true,
            ),
            // `main` 은 멀쩡한 서버의 이런 값을 어디서나 가린다. 틀린 서버에서는 자리째라 그대로다.
            (
                r#""type":"local","command":["x"],"environment":{"MAX_TOKENS":"200000","TIMEOUT":"120000","PIN":19870412,"PASSWORD":"password","PYTHON":"python3.12","IMAGE":"node20-slim","MODEL":"qwen2.5-coder:7b","HOST":"db1a.example.com"}"#,
                false,
            ),
            (
                r#""command":"npx","transport":"streamable-http","tools":["read_file_v2"],"args":["-y","@modelcontextprotocol/server-postgres@1.0.0","postgresql://postgres:{env:PW}@h/app","${AUTH_TOKEN}","password","8080"],"env":{"U":"postgres://postgres:{env:PW}@h/app","KEY":"${AUTH_TOKEN}"}"#,
                false,
            ),
        ] {
            for wrong in [false, true].into_iter().filter(|w| *w || good) {
                let json = written(server, wrong);
                let c = McpConfig::parse_with(&json, &env).unwrap();
                assert_eq!(
                    c.broken().len(),
                    usize::from(wrong),
                    "{json} {:?}",
                    c.broken()
                );
                assert_eq!(c.redact(COMMON), COMMON, "{json}");
            }
        }
    }

    #[test]
    fn a_key_in_the_place_of_a_name_and_an_env_that_is_not_read() {
        let c = one(
            r#"{"type":"local","command":["x"],"environment":{"A":"{env:sk_live_0123456789abcdef}"}}"#,
        )
        .unwrap();
        let why = &c.broken()[0].why;
        assert!(
            why.contains("이름을 적습니다") && !why.contains("sk_live"),
            "{why}"
        );

        let c = one(r#"{"type":"local","command":["x","{env:DIR}"]}"#).unwrap();
        assert_eq!(c.servers()[0].name(), "s");
        assert!(c.notes()[0].starts_with("s: command 의 {env:…} 는 풀지 않습니다"));
        let c = one(r#"{"type":"remote","url":"https://{env:HOST}/mcp"}"#).unwrap();
        let why = &c.broken()[0].why;
        assert!(why.contains("url 의 {env:…} 는 풀지 않습니다"), "{why}");
    }
}
