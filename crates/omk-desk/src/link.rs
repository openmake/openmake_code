//! 무엇으로 붙을지 정하기 — `--provider`, `providers.json`의 `default`, 로그인 차례다.
//! 깨진 설정 파일이 있으면 말없이 다른 곳으로 붙지 않는다.

use omk_bridge_host::visible;

use crate::config::Config;
use crate::providers::{Provider, Providers};

pub const OPENMAKE: &str = "openmake";

/// 붙을 곳 — `Config`에 `Debug`가 없어 derive 하지 않는다.
pub enum Link {
    OpenMake(Config),
    Direct(Provider),
}

#[derive(Debug, PartialEq, Eq)]
pub enum NoLink {
    /// 로그인도 제공자도 없다 — 터미널이면 설정 화면으로(P11c).
    Nothing,
    /// `--provider`·`default`가 가리키는 이름이 없다 — (이름, 있는 이름들).
    UnknownProvider(String, Vec<String>),
    /// 제공자는 있는데 `default`도 `--provider`도 로그인도 없다 — 있는 이름들.
    NoDefault(Vec<String>),
    /// `--provider openmake`인데 로그인이 없다.
    NoLogin,
    /// providers.json을 읽지 못했다 — 까닭(값은 없다).
    Broken(String),
}

fn names(providers: &Providers) -> Vec<String> {
    providers.all.iter().map(|p| p.name.clone()).collect()
}

/// 그 이름의 연결. 쓰지 않는 것이면 그 까닭을 말한다.
fn named(providers: &Providers, name: &str) -> Result<Link, NoLink> {
    if let Some(p) = providers.get(name) {
        return Ok(Link::Direct(p.clone()));
    }
    Err(match providers.why_not(name) {
        Some(why) => NoLink::Broken(why.to_owned()),
        None => NoLink::UnknownProvider(name.to_owned(), names(providers)),
    })
}

pub fn choose(
    flag: Option<&str>,
    providers: Result<Option<Providers>, String>,
    login: Option<Config>,
) -> Result<Link, NoLink> {
    if flag == Some(OPENMAKE) {
        return match login {
            Some(config) => Ok(Link::OpenMake(config)),
            None => Err(NoLink::NoLogin),
        };
    }
    let providers = match providers {
        Ok(p) => p.unwrap_or_default(),
        Err(why) => return Err(NoLink::Broken(why)),
    };
    if let Some(name) = flag {
        return named(&providers, name);
    }
    if let Some(d) = &providers.default {
        // 없는 이름을 가리키는 파일은 `parse`가 이미 거절한다 — 그래도 추측하지 않는다.
        return named(&providers, d);
    }
    match login {
        Some(config) => Ok(Link::OpenMake(config)),
        None if providers.all.is_empty() => Err(match providers.unusable.first() {
            Some(u) => NoLink::Broken(u.why.clone()),
            None => NoLink::Nothing,
        }),
        None => Err(NoLink::NoDefault(names(&providers))),
    }
}

impl Link {
    pub fn is_direct(&self) -> bool {
        matches!(self, Link::Direct(_))
    }

    /// 세션에 적을 것 — (제공자 이름, 주소). OpenMake는 ("openmake", 서버 주소).
    pub fn dest(&self) -> (String, String) {
        match self {
            Link::OpenMake(config) => (OPENMAKE.to_owned(), config.server_url.clone()),
            Link::Direct(p) => (p.name.clone(), p.base_url.clone()),
        }
    }

    /// 시작할 때 알릴 줄. OpenMake 연결은 None(지금의 출력을 바꾸지 않는다).
    pub fn told(&self) -> Option<String> {
        match self {
            Link::OpenMake(_) => None,
            Link::Direct(p) => Some(format!(
                "직접 연결 {} — {} ({})",
                visible::line(&p.name),
                visible::line(&p.base_url),
                visible::line(&p.key_shown())
            )),
        }
    }
}

fn shown_names(names: &[String]) -> String {
    if names.is_empty() {
        "없음".to_owned()
    } else {
        names
            .iter()
            .map(|n| visible::line(n))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl NoLink {
    pub fn told(&self) -> String {
        match self {
            NoLink::Nothing => "연결이 없습니다. openmake-code agent setup 으로 모델 서버를 정하거나 openmake-code login 으로 로그인하세요.".to_owned(),
            NoLink::UnknownProvider(name, names) => format!(
                "없는 제공자입니다: {}(있는 제공자: {}). openmake-code agent setup 으로 만들거나 --provider 로 있는 이름을 고르세요.",
                visible::line(name),
                shown_names(names)
            ),
            NoLink::NoDefault(names) => format!(
                "기본 제공자가 정해져 있지 않습니다(있는 제공자: {}). openmake-code agent setup 으로 기본값을 정하거나 --provider 로 고르세요.",
                shown_names(names)
            ),
            NoLink::NoLogin => {
                "로그인이 없습니다. openmake-code login 으로 로그인하세요.".to_owned()
            }
            NoLink::Broken(why) => format!(
                "providers.json 을 읽지 못했습니다 — {}. openmake-code agent setup 으로 다시 만들거나 파일을 고치세요.",
                visible::line(why)
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::collections::BTreeMap;

    use super::*;
    use crate::providers::KeySource;

    fn login() -> Option<Config> {
        Some(Config {
            server_url: "https://openmake.example".to_owned(),
            api_key: "omk_test_SYNTHETIC".to_owned(),
        })
    }

    fn provider(name: &str) -> Provider {
        Provider {
            name: name.to_owned(),
            base_url: "http://127.0.0.1:11434/v1".to_owned(),
            key: KeySource::Value("omk_test_SYNTHETIC".to_owned()),
            model: None,
            context_tokens: None,
            models: BTreeMap::new(),
            usage_in_stream: true,
        }
    }

    fn file(default: Option<&str>, names: &[&str]) -> Result<Option<Providers>, String> {
        Ok(Some(Providers {
            default: default.map(str::to_owned),
            all: names.iter().map(|n| provider(n)).collect(),
            ..Providers::default()
        }))
    }

    fn broken() -> Result<Option<Providers>, String> {
        Err("모르는 키입니다".to_owned())
    }

    #[test]
    fn the_table_decides() {
        // --provider openmake — 파일이 깨져도 로그인만 본다.
        assert!(matches!(
            choose(Some(OPENMAKE), broken(), login()),
            Ok(Link::OpenMake(_))
        ));
        assert_eq!(
            choose(Some(OPENMAKE), file(None, &["x"]), None).err(),
            Some(NoLink::NoLogin)
        );
        // --provider x
        assert_eq!(
            choose(Some("x"), broken(), login()).err(),
            Some(NoLink::Broken("모르는 키입니다".to_owned()))
        );
        let direct = choose(Some("x"), file(None, &["x", "y"]), None).unwrap();
        assert!(direct.is_direct());
        assert_eq!(
            direct.dest(),
            ("x".to_owned(), "http://127.0.0.1:11434/v1".to_owned())
        );
        assert_eq!(
            choose(Some("x"), file(None, &["y"]), login()).err(),
            Some(NoLink::UnknownProvider(
                "x".to_owned(),
                vec!["y".to_owned()]
            ))
        );
        assert_eq!(
            choose(Some("x"), Ok(None), login()).err(),
            Some(NoLink::UnknownProvider("x".to_owned(), Vec::new()))
        );
        // 플래그 없음
        assert_eq!(
            choose(None, broken(), login()).err(),
            Some(NoLink::Broken("모르는 키입니다".to_owned()))
        );
        let by_default = choose(None, file(Some("d"), &["d", "y"]), login()).unwrap();
        assert_eq!(by_default.dest().0, "d");
        assert!(matches!(
            choose(None, file(None, &["x"]), login()),
            Ok(Link::OpenMake(_))
        ));
        assert_eq!(
            choose(None, file(None, &["x", "y"]), None).err(),
            Some(NoLink::NoDefault(vec!["x".to_owned(), "y".to_owned()]))
        );
        assert!(matches!(
            choose(None, Ok(None), login()),
            Ok(Link::OpenMake(_))
        ));
        assert!(matches!(
            choose(None, file(None, &[]), login()),
            Ok(Link::OpenMake(_))
        ));
        assert_eq!(choose(None, Ok(None), None).err(), Some(NoLink::Nothing));
        assert_eq!(
            choose(None, file(None, &[]), None).err(),
            Some(NoLink::Nothing)
        );
    }

    /// 고른 연결이 쓰지 못할 것이면 다른 곳으로 붙지 않고 까닭을 말한다. 고르지 않은 것이면 막지 않는다.
    #[test]
    fn an_unusable_connection_stops_only_itself() {
        let file = |default: &str| {
            crate::providers::parse(&format!(
                r#"{{{default}"providers":{{"bad":{{"base_url":"http://127.0.0.1:1/v1","api_key":"{{env:X}}"}},"good":{{"base_url":"http://127.0.0.1:2/v1"}}}}}}"#
            ))
            .map(Some)
        };
        let is_good = |r: Result<Link, NoLink>| r.is_ok_and(|l| l.dest().0 == "good");
        let why = |r: Result<Link, NoLink>| match r.err() {
            Some(NoLink::Broken(why)) => why,
            other => panic!("{other:?}"),
        };
        assert!(is_good(choose(None, file(r#""default":"good","#), None)));
        assert!(is_good(choose(Some("good"), file(""), None)));
        for r in [
            choose(None, file(r#""default":"bad","#), login()),
            choose(Some("bad"), file(""), login()),
        ] {
            let why = why(r);
            assert!(why.contains("providers.bad.api_key"), "{why}");
        }
        let only = r#"{"providers":{"bad":{}}}"#;
        why(choose(None, crate::providers::parse(only).map(Some), None));
    }

    #[test]
    fn told_lines_have_no_key() {
        let direct = choose(Some("x"), file(None, &["x"]), None).unwrap();
        assert_eq!(
            direct.told().as_deref(),
            Some("직접 연결 x — http://127.0.0.1:11434/v1 (키: 저장됨)")
        );
        let openmake = choose(Some(OPENMAKE), Ok(None), login()).unwrap();
        assert_eq!(openmake.told(), None);
        assert_eq!(
            openmake.dest(),
            ("openmake".to_owned(), "https://openmake.example".to_owned())
        );
        for no in [
            NoLink::Nothing,
            NoLink::UnknownProvider("x".to_owned(), vec!["y".to_owned()]),
            NoLink::UnknownProvider("x".to_owned(), Vec::new()),
            NoLink::NoDefault(vec!["x".to_owned()]),
            NoLink::NoLogin,
            NoLink::Broken("모르는 키입니다".to_owned()),
        ] {
            let told = no.told();
            assert!(!told.contains("SYNTHETIC"), "{told}");
            assert!(told.contains("openmake-code"), "{told}");
        }
        assert!(NoLink::Nothing.told().starts_with("연결이 없습니다."));
        assert!(
            NoLink::Broken("까닭".to_owned())
                .told()
                .starts_with("providers.json 을 읽지 못했습니다 — 까닭.")
        );
    }
}
