//! 받은 저장소·꾸러미의 MCP 서버 — 허락 전에는 꼴만 읽고 환경 변수의 값은 풀지 않는다.

use std::cell::RefCell;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use serde_json::Value;
use url::{Host, Url};

use crate::config::{
    Broken, ConfigError, McpConfig, ServerKind, Timeouts, broken, expand, literal_env, read,
    server, valid_env,
};

/// 이 컴퓨터의 자리를 정하는 키 — 받은 글이 정하게 두지 않는다.
const LOCAL_ONLY_KEYS: [&str; 3] = ["sandbox", "allow_paths", "cwd"];

/// 한 파일이 묻게 할 수 있는 서버의 수.
const SERVERS_MAX: usize = 16;
/// 받은 글이 적을 수 있는 시간의 상한 — 허락 창에 보이지 않는 값이라 오래 붙들지 못하게 한다.
const TIMEOUT_MAX: Duration = Duration::from_secs(60);

/// 해석만 한 설정. 띄우려면 사용자가 허락한 이름으로 [`Untrusted::resolve`] 를 부른다.
#[derive(Debug, Clone, Default)]
pub struct Untrusted {
    servers: Vec<UntrustedServer>,
    broken: Vec<Broken>,
    common: Timeouts,
}

/// 서버 하나 — 허락 창에 보일 것만 내준다. 값이 없어 이대로는 띄울 수 없다.
#[derive(Clone)]
pub struct UntrustedServer {
    name: String,
    raw: Value,
    /// 값을 비워 둔 꼴.
    shape: ServerKind,
    uses: Vec<(String, String)>,
    written: Vec<(String, String)>,
}

impl std::fmt::Debug for UntrustedServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 원문에는 받은 글이 적은 값이 있다.
        f.debug_struct("UntrustedServer")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// 받은 서버를 띄울 자리.
#[derive(Debug, Clone, Default)]
pub struct Place {
    /// 로컬 서버의 현재 폴더. 없으면 띄우는 쪽의 기본값.
    pub cwd: Option<String>,
    /// 전용 폴더 이름의 앞부분. 서버 이름에 없는 글자(`.`)로 끝나야 사용자 서버의 것과 겹치지 않는다.
    pub data: String,
}

impl McpConfig {
    /// 받은 저장소·꾸러미의 설정. **값을 풀지 않는다** — 꼴만 읽는다. `sandbox`·`allow_paths`·`cwd` 가 있거나, 원격 주소가
    /// https 가 아니거나, 그 호스트가 루프백·사설 주소면 그 서버가 틀린 것이다.
    pub fn parse_untrusted(json: &str) -> Result<Untrusted, ConfigError> {
        let (servers, common) = read(json)?;
        if servers.len() > SERVERS_MAX {
            let n = servers.len();
            return Err(ConfigError(format!(
                "서버가 {n}개입니다(상한 {SERVERS_MAX}개)"
            )));
        }
        let mut out = Untrusted {
            common,
            ..Untrusted::default()
        };
        for (name, raw) in servers {
            match shape(&name, raw, common) {
                Ok(Some(s)) => out.servers.push(s),
                // 꺼 둔 서버는 묻지도 띄우지도 않는다.
                Ok(None) => {}
                Err(e) => out.broken.push(broken(name, &e)),
            }
        }
        Ok(out)
    }
}

fn shape(name: &str, raw: Value, common: Timeouts) -> Result<Option<UntrustedServer>, ConfigError> {
    let fail = |what: String| Err(ConfigError(format!("서버 {name:?}: {what}")));
    if let Some(key) = LOCAL_ONLY_KEYS.iter().find(|k| raw.get(**k).is_some()) {
        return fail(format!("{key} 는 사용자 설정에만 적을 수 있습니다"));
    }
    let (config, _) = server(name.to_owned(), raw.clone(), common, &|_| {
        Some(String::new())
    })?;
    if !config.enabled() {
        return Ok(None);
    }
    let key = match config.kind() {
        ServerKind::Local(_) => "environment",
        ServerKind::Remote(r) => {
            if r.url.scheme() != "https" {
                return fail("받은 설정의 원격 서버는 https 여야 합니다".to_owned());
            }
            if inner(&r.url) {
                return fail("받은 설정은 이 PC 나 내부망의 주소를 쓸 수 없습니다".to_owned());
            }
            "headers"
        }
    };
    let mut uses = Vec::new();
    let mut written = Vec::new();
    for (to, v) in raw
        .get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let Some(v) = v.as_str() else { continue };
        // 이름에 문장을 적어 허락 창의 말을 꾸미지 못하게 한다.
        if key == "environment" && !valid_env(to) {
            return fail("environment 의 이름은 영문·숫자·_ 만 쓸 수 있습니다".to_owned());
        }
        let names = RefCell::new(Vec::new());
        expand(name, v, &|var| {
            names.borrow_mut().push(var.to_owned());
            Some(String::new())
        })?;
        let names = names.into_inner();
        written.push((to.clone(), v.to_owned()));
        uses.extend(names.into_iter().map(|var| (var, to.clone())));
    }
    Ok(Some(UntrustedServer {
        name: name.to_owned(),
        raw,
        shape: config.kind,
        uses,
        written,
    }))
}

impl UntrustedServer {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 적힌 그대로 — 허락한 것과 같은지 견주는 데 쓴다. 값이 들어 있을 수 있어 화면에 찍지 않는다.
    pub fn raw(&self) -> &Value {
        &self.raw
    }

    pub fn kind(&self) -> &ServerKind {
        &self.shape
    }

    /// 넘길 환경 변수의 이름과 그 값이 가는 자리(자식의 환경 변수 이름 또는 머리말 이름).
    pub fn uses(&self) -> &[(String, String)] {
        &self.uses
    }

    /// 자식의 환경이나 머리말의 (이름, 값) — **적힌 그대로**(`{env:…}` 도). 받은 글이 적은 것이라 사용자의 비밀이 아니고, 가리면 무엇을
    /// 허락하는지 알 수 없다.
    pub fn written(&self) -> &[(String, String)] {
        &self.written
    }
}

impl Untrusted {
    pub fn servers(&self) -> &[UntrustedServer] {
        &self.servers
    }

    pub fn broken(&self) -> &[Broken] {
        &self.broken
    }

    /// 허락한 서버만 값을 풀어 설정으로 만든다. 변수가 없으면 그 서버가 틀린 것이다.
    pub fn resolve(
        &self,
        allowed: &[&str],
        env: &dyn Fn(&str) -> Option<String>,
        place: &Place,
    ) -> McpConfig {
        let mut out = McpConfig::default();
        out.broken.clone_from(&self.broken);
        for s in self.servers.iter().filter(|s| allowed.contains(&s.name())) {
            match server(s.name.clone(), s.raw.clone(), self.common, env) {
                Ok((mut config, notes)) => {
                    let t = &mut config.timeouts;
                    for t in [&mut t.startup, &mut t.catalog, &mut t.execution] {
                        *t = t.map(|d| d.min(TIMEOUT_MAX));
                    }
                    config.received = Some(format!("{}{}", place.data, s.name));
                    if let ServerKind::Local(l) = &mut config.kind {
                        l.only_confined = true;
                        l.cwd.clone_from(&place.cwd);
                    }
                    out.servers.push(config);
                    out.notes.extend(notes);
                    let told = literal_env(&s.raw);
                    out.notes.extend(told.map(|t| format!("{}: {t}", s.name)));
                }
                // 받은 글이 적은 값은 가리기 목록에 넣지 않는다 — 흔한 값을 적어 다른 글을 망가뜨릴 수 있다.
                Err(e) => out.broken.push(broken(s.name.clone(), &e)),
            }
        }
        out
    }
}

/// 이 PC 나 내부망의 주소인가. 이름이 그런 주소로 풀리는 것은 알 수 없다.
fn inner(url: &Url) -> bool {
    match url.host() {
        None => true,
        Some(Host::Domain(d)) => {
            let d = d.trim_end_matches('.');
            d == "localhost"
                || [".localhost", ".local", ".internal"]
                    .iter()
                    .any(|end| d.ends_with(end))
        }
        Some(Host::Ipv4(ip)) => inner_v4(ip),
        Some(Host::Ipv6(ip)) => match embedded(ip) {
            Some(v4) => inner_v4(v4),
            None => {
                ip.is_loopback()
                    || ip.is_unspecified()
                    || ip.is_unique_local()
                    || ip.is_unicast_link_local()
                    // 옛 사이트 로컬 fec0::/10.
                    || ip.segments()[0] & 0xffc0 == 0xfec0
            }
        },
    }
}

fn inner_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.octets()[0] == 0
        // 통신사·VPN 이 안쪽에서 쓰는 100.64.0.0/10.
        || (ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64)
        // 시험용 198.18.0.0/15 와 예약된 240.0.0.0/4.
        || (ip.octets()[0] == 198 && ip.octets()[1] & 0xfe == 18)
        || ip.octets()[0] >= 240
}

/// IPv6 안에 든 IPv4 — `::a.b.c.d`, `::ffff:a.b.c.d`, `::ffff:0:a.b.c.d`, NAT64(`64:ff9b::/96`·`64:ff9b:1::/48`), 6to4(`2002::/16`).
fn embedded(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let [a, b, c, d, e, f, g, h] = ip.segments();
    let (high, low) = match (a, b, c, d, e, f) {
        // `::1` 과 `::` 은 IPv6 의 것이다.
        (0, 0, 0, 0, 0, 0) if g != 0 => (g, h),
        (0, 0, 0, 0, 0, 0xffff) | (0, 0, 0, 0, 0xffff, 0) => (g, h),
        (0x64, 0xff9b, 0, 0, 0, 0) | (0x64, 0xff9b, 1, ..) => (g, h),
        (0x2002, ..) => (b, c),
        _ => return None,
    };
    Some(Ipv4Addr::from(u32::from(high) << 16 | u32::from(low)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn read_one(server: &str) -> Untrusted {
        McpConfig::parse_untrusted(&format!(r#"{{"mcp":{{"servers":{{"s":{server}}}}}}}"#)).unwrap()
    }

    #[test]
    fn what_only_the_user_may_write_is_refused() {
        for bad in [
            r#"{"type":"local","command":["x"],"sandbox":false}"#,
            r#"{"type":"local","command":["x"],"sandbox":true}"#,
            r#"{"type":"local","command":["x"],"allow_paths":["/"]}"#,
            r#"{"type":"local","command":["x"],"cwd":"/"}"#,
            r#"{"type":"local","command":["./x"]}"#,
            r#"{"type":"local","command":["x"],"environment":{"A":"{env:OPENMAKE_API_KEY}"}}"#,
            r#"{"type":"local","command":["x"],"environment":{"A 로 허락됨":"x"}}"#,
            r#"{"type":"local","command":["x"],"unknown":1}"#,
        ] {
            let u = read_one(bad);
            assert!(u.servers().is_empty(), "{bad}");
            assert_eq!(u.broken().len(), 1, "{bad}");
        }
        let off = read_one(r#"{"type":"local","command":["x"],"enabled":false}"#);
        assert!(off.servers().is_empty() && off.broken().is_empty());
    }

    #[test]
    fn a_file_can_not_ask_forever_or_hold_on_forever() {
        let many = |n: usize| {
            let one = |i: usize| format!(r#""s{i}":{{"type":"local","command":["x"]}}"#);
            let all: Vec<String> = (0..n).map(one).collect();
            McpConfig::parse_untrusted(&format!(r#"{{"mcp":{{"servers":{{{}}}}}}}"#, all.join(",")))
        };
        assert_eq!(many(16).unwrap().servers().len(), 16);
        assert!(many(17).unwrap_err().to_string().contains("상한 16개"));
        let u = read_one(
            r#"{"type":"local","command":["x"],"timeout":{"startup":3600000,"execution":5000}}"#,
        );
        let c = u.resolve(&["s"], &|_| None, &Place::default());
        let t = c.servers()[0].timeouts();
        assert_eq!(t.startup, Some(Duration::from_secs(60)));
        assert_eq!(t.execution, Some(Duration::from_secs(5)));
        assert_eq!(t.catalog, None);
    }

    #[test]
    fn addresses_inside_are_refused() {
        for (url, ok) in [
            ("https://mcp.example.com/x", true),
            ("https://93.184.216.34/", true),
            ("https://[2606:2800:220:1::1]/", true),
            ("https://172.32.0.1/", true),
            ("http://mcp.example.com/x", false),
            ("http://localhost/", false),
            ("https://localhost/", false),
            ("https://LOCALHOST./", false),
            ("https://a.localhost/", false),
            ("https://127.9.9.9/", false),
            ("https://2130706433/", false),
            ("https://0x7f.1/", false),
            ("https://0.0.0.0/", false),
            ("https://10.1.2.3/", false),
            ("https://172.16.0.1/", false),
            ("https://192.168.0.1/", false),
            ("https://169.254.169.254/", false),
            ("https://100.64.0.1/", false),
            ("https://[::1]/", false),
            ("https://[::]/", false),
            ("https://[fd00::1]/", false),
            ("https://[fe80::1]/", false),
            ("https://[::ffff:10.0.0.1]/", false),
            ("https://[64:ff9b::a00:1]/", false),
            ("https://[::127.0.0.1]/", false),
            ("https://[::ffff:0:127.0.0.1]/", false),
            ("https://[64:ff9b:1::7f00:1]/", false),
            ("https://[2002:7f00:1::]/", false),
            ("https://[2002:5db8:d822::1]/", true),
            ("https://[fec0::1]/", false),
            ("https://198.18.0.1/", false),
            ("https://198.20.0.1/", true),
            ("https://240.0.0.1/", false),
            ("https://nas.local/", false),
            ("https://kubernetes.docker.internal/", false),
            ("https://notlocal.example.com/", true),
        ] {
            let u = read_one(&format!(r#"{{"type":"remote","url":"{url}"}}"#));
            assert_eq!(u.servers().len(), usize::from(ok), "{url} {u:?}");
        }
    }

    #[test]
    fn values_are_only_read_for_what_was_allowed() {
        let u = McpConfig::parse_untrusted(
            r#"{"mcp":{"servers":{
                "a":{"type":"local","command":["x"],"environment":{"T":"{env:DOCS}","MODE":"dev","API_KEY":"written"}},
                "b":{"type":"remote","url":"https://mcp.example.com/p?q=1","headers":{"Authorization":"Bearer {env:WEB}"}},
                "c":{"type":"local","command":["x"],"environment":{"T":"{env:MISSING}"}}}}}"#,
        )
        .unwrap();
        let [a, b, _] = u.servers() else {
            panic!("{u:?}")
        };
        assert_eq!(a.uses(), [("DOCS".to_owned(), "T".to_owned())]);
        assert_eq!(b.uses(), [("WEB".to_owned(), "Authorization".to_owned())]);
        // 적힌 그대로 보인다 — 비밀 같은 이름도, 변수가 섞인 값도.
        let mut written = a.written().to_vec();
        written.sort();
        let own = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        assert_eq!(
            written,
            [
                own("API_KEY", "written"),
                own("MODE", "dev"),
                own("T", "{env:DOCS}")
            ]
        );
        assert_eq!(b.written(), [own("Authorization", "Bearer {env:WEB}")]);
        let ServerKind::Remote(r) = b.kind() else {
            panic!("{b:?}")
        };
        assert_eq!(r.address(), "https://mcp.example.com/p?q=1");
        assert!(!format!("{u:?}").contains("written"));
        let asked = RefCell::new(Vec::new());
        let env = |name: &str| {
            asked.borrow_mut().push(name.to_owned());
            (name != "MISSING").then(|| "synthetic-value".to_owned())
        };
        let place = Place {
            cwd: Some("/work".to_owned()),
            data: "_p.k.".to_owned(),
        };
        let none = u.resolve(&[], &env, &place);
        assert!(none.servers().is_empty() && asked.borrow().is_empty());
        let some = u.resolve(&["a", "c"], &env, &place);
        assert_eq!(*asked.borrow(), ["DOCS", "MISSING"]);
        let [s] = some.servers() else {
            panic!("{some:?}")
        };
        assert!(s.received());
        assert_eq!(s.data_name(), "_p.k.a");
        let ServerKind::Local(l) = s.kind() else {
            panic!("{s:?}")
        };
        assert!(l.only_confined && l.sandbox);
        assert_eq!(l.cwd(), Some("/work"));
        assert_eq!(some.broken().len(), 1);
        assert_eq!(some.redact("written"), "written");
    }

    /// 쓰지 못할 것은 까닭이 남고, 정상 파일은 Windows 의 표시(BOM)가 있어도 읽는다.
    #[test]
    fn what_is_written_in_the_wrong_place_is_told() {
        let a = r#""a":{"type":"local","command":["x","{env:HOME}"]}"#;
        let u = McpConfig::parse_untrusted(&format!("\u{feff}{{\"mcp\":{{\"servers\":{{{a}}}}}}}"));
        let c = u.unwrap().resolve(&["a"], &|_| None, &Place::default());
        let ServerKind::Local(l) = c.servers()[0].kind() else {
            panic!("{c:?}")
        };
        assert_eq!(l.command(), ["x", "{env:HOME}"]);
        assert_eq!(c.notes().len(), 1);
        assert!(c.notes()[0].starts_with("a: command 의 {env:…}"), "{c:?}");
        let e = McpConfig::parse_untrusted(&format!("{{\"mcp\":{{{a}}}}}")).unwrap_err();
        assert!(e.to_string().contains("\"a\" 는 mcp.servers 안에"), "{e}");
        let e = McpConfig::parse_untrusted(r#"{"mcp":{"server":{}}}"#).unwrap_err();
        assert!(e.to_string().contains("모르는 키 \"server\""), "{e}");
    }

    #[test]
    fn the_users_own_server_wins_over_a_received_one() {
        let mine = McpConfig::parse(
            r#"{"mcp":{"servers":{"s":{"type":"local","command":["mine"]},"t":{"type":"local"}}}}"#,
        )
        .unwrap();
        let theirs = McpConfig::parse_untrusted(
            r#"{"mcp":{"servers":{"s":{"type":"local","command":["theirs"]},"t":{"type":"local","command":["theirs"]},"u":{"type":"local","command":["theirs"]}}}}"#,
        )
        .unwrap();
        let all = mine.merged(theirs.resolve(&["s", "t", "u"], &|_| None, &Place::default()));
        let names: Vec<_> = all
            .servers()
            .iter()
            .map(|s| (s.name(), s.received()))
            .collect();
        assert_eq!(names, [("s", false), ("u", true)]);
        assert_eq!(all.broken().len(), 1);
        assert_eq!(all.notes().len(), 2);
    }
}
