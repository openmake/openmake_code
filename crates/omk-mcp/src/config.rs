//! 설정 해석 — `{"mcp":{"servers":{"<이름>":{"type":"local"|"remote", …}}}}`. 파일 위치와 병합은 부르는 쪽 몫이다.
//!
//! 오류에는 자리(서버 이름·키 이름)만 적고 값은 적지 않는다 — 값에 토큰이 있을 수 있다. 모르는 키는 거절한다: 조용히 무시하면
//! 사용자가 건 제한이 걸리지 않은 것을 모른다.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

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
}

/// 서버 하나 — [`McpConfig::parse`] 만 만든다.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    name: String,
    enabled: bool,
    kind: ServerKind,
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
}

/// 붙을 주소와 헤더. 헤더 값은 다시 꺼낼 수 없다.
#[derive(Clone)]
pub struct RemoteServer {
    pub(crate) url: Url,
    pub(crate) headers: Vec<(HeaderName, HeaderValue)>,
}

impl McpConfig {
    /// `mcp` 가 없으면 빈 설정이다. 하나라도 틀리면 전체를 거절한다.
    pub fn parse(json: &str) -> Result<McpConfig, ConfigError> {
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
        no_more_keys("mcp", &mcp)?;
        let servers = servers
            .into_iter()
            .map(|(name, v)| server(name, v))
            .collect::<Result<_, _>>()?;
        Ok(McpConfig { servers })
    }

    pub fn servers(&self) -> &[ServerConfig] {
        &self.servers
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

    /// 이 서버의 설정에 적힌 비밀(환경 값·헤더 값·주소의 쿼리 값·비밀 이름의 명령 인자)을 글에서 가린다. 비밀이 아니면서 흔한 것은 가리지
    /// 않는다 — 짧은 값([`SECRET_MIN`] 미만)과, 이름이 비밀 같지 않은 경로·낱말([`plain`]). 글자 그대로만 찾는다 — 인코딩해 찍은 값은 가리지 못한다.
    pub fn redact(&self, text: &str) -> String {
        let mut values = self.secrets();
        // 긴 것부터 — 짧은 값이 긴 값의 일부면 나머지가 남는다.
        values.sort_by_key(|v| std::cmp::Reverse(v.len()));
        values
            .iter()
            .fold(text.to_owned(), |t, v| t.replace(v, REDACTED))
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
                    named = a.starts_with('-') && !a.contains('=') && secret_name(a);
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

fn server(name: String, v: Value) -> Result<ServerConfig, ConfigError> {
    if !valid_server_name(&name) {
        // 이름은 비밀이 아니지만 보이지 않는 글자가 있을 수 있어 이스케이프해 적는다.
        return err(
            &format!("서버 {name:?}"),
            "이름은 영문·숫자로 시작하는 영문·숫자·-·_ 32자 이하여야 합니다(__ 와 끝의 _ 는 안 됩니다)",
        );
    }
    let at = format!("서버 {name:?}");
    let Value::Object(mut m) = v else {
        return err(&at, "객체가 아닙니다");
    };
    let enabled = match m.remove("enabled") {
        None => true,
        Some(Value::Bool(b)) => b,
        Some(_) => return err(&at, "enabled 는 true·false 여야 합니다"),
    };
    let kind = match m.remove("type").as_ref().and_then(Value::as_str) {
        Some("local") => ServerKind::Local(local(&at, &mut m)?),
        Some("remote") => ServerKind::Remote(remote(&at, &mut m)?),
        _ => return err(&at, "type 은 \"local\" 또는 \"remote\" 여야 합니다"),
    };
    no_more_keys(&at, &m)?;
    Ok(ServerConfig {
        name,
        enabled,
        kind,
    })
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
) -> Result<Vec<(String, String)>, ConfigError> {
    let entries = match m.remove(key) {
        None => return Ok(Vec::new()),
        Some(Value::Object(e)) => e,
        Some(_) => return err(at, &format!("{key} 는 객체여야 합니다")),
    };
    entries
        .into_iter()
        .map(|(k, v)| match v {
            Value::String(s) => Ok((k, s)),
            _ => err(at, &format!("{key} 의 {k:?} 는 문자열이어야 합니다")),
        })
        .collect()
}

fn local(at: &str, m: &mut Map<String, Value>) -> Result<LocalServer, ConfigError> {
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
    for (k, v) in string_map(at, "environment", m)? {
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
    Ok(LocalServer {
        command,
        environment,
        sandbox,
        allow_paths: allow_paths(at, m)?,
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

fn remote(at: &str, m: &mut Map<String, Value>) -> Result<RemoteServer, ConfigError> {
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
    for (k, v) in string_map(at, "headers", m)? {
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
        assert!(one(remote).is_err());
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
            assert!(one(bad).is_err(), "{bad}");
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
            assert!(
                one(&format!(r#"{{"type":"remote","url":"{ok}"}}"#)).is_ok(),
                "{ok}"
            );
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
            assert!(
                one(&format!(r#"{{"type":"remote","url":"{bad}"}}"#)).is_err(),
                "{bad}"
            );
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
            let e = one(&format!(
                r#"{{"type":"remote","url":"https://example.com","headers":{h}}}"#
            ))
            .unwrap_err();
            assert!(!format!("{e} {e:?}").contains("SECRET"), "{e}");
        }
    }
}
