#![allow(clippy::unwrap_used)]
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use super::{KeySource, Provider, Providers, load, looks_like_key, parse, set_aside, update};

const MARKER: &str = "omk_test_SYNTH_secret";

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tmp(tag: &str) -> Tmp {
    let d = std::env::temp_dir().join(format!("omk-cli-providers-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    Tmp(d.canonicalize().unwrap())
}

fn put(p: &std::path::Path, text: &str) {
    fs::write(p, text).unwrap();
    #[cfg(unix)]
    fs::set_permissions(p, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

fn provider(name: &str) -> Provider {
    Provider {
        name: name.to_owned(),
        base_url: "https://api.example.com/v1".to_owned(),
        key: KeySource::None,
        model: None,
        context_tokens: None,
        models: BTreeMap::new(),
        usage_in_stream: true,
    }
}

#[test]
fn the_documented_shape_is_read() {
    let p = parse(
        r#"{
          "version": 1,
          "default": "local",
          "providers": {
            "local": {
              "base_url": "http://127.0.0.1:11434/v1",
              "model": "qwen3-coder:30b",
              "context_tokens": 65536
            },
            "cloud": {
              "base_url": "https://api.example.com/v1",
              "api_key_env": "EXAMPLE_API_KEY",
              "model": "example-coder-1",
              "models": { "example-coder-1": { "context_tokens": 200000 } },
              "usage_in_stream": false
            },
            "team": {
              "base_url": "https://llm.example.com/v1",
              "api_key": "omk_test_SYNTH_secret",
              "model": "team-model"
            },
            "lan": { "base_url": "http://192.168.0.12:8080/v1" }
          }
        }"#,
    )
    .unwrap();
    assert_eq!(p.default.as_deref(), Some("local"));
    assert_eq!(p.all.len(), 4);
    let local = p.get("local").unwrap();
    assert_eq!(local.key_shown(), "키 없음");
    assert_eq!(local.context_of("qwen3-coder:30b"), Some(65536));
    let cloud = p.get("cloud").unwrap();
    assert_eq!(cloud.key_shown(), "키: 환경 변수 EXAMPLE_API_KEY");
    assert_eq!(cloud.context_of("example-coder-1"), Some(200000));
    assert_eq!(cloud.context_of("other"), None);
    assert!(!cloud.usage_in_stream);
    let env = |name: &str| (name == "EXAMPLE_API_KEY").then(|| "from-env".to_owned());
    assert_eq!(cloud.key(&env).unwrap().as_deref(), Some("from-env"));
    assert!(cloud.key(&|_| None).is_err());
    assert!(cloud.key(&|_| Some(String::new())).is_err());
    let team = p.get("team").unwrap();
    assert_eq!(team.key_shown(), "키: 저장됨");
    assert_eq!(team.key(&env).unwrap().as_deref(), Some(MARKER));
    assert_eq!(p.secrets(&env), ["from-env".to_owned(), MARKER.to_owned()]);
    assert!(p.secrets(&|_| None).contains(&MARKER.to_owned()));
    // version 이 없으면 1 로 본다.
    assert!(parse(r#"{"providers":{}}"#).unwrap().all.is_empty());
}

#[test]
fn every_rule_is_checked_without_echoing_the_key() {
    let bad: [(&str, &str); 25] = [
        ("맨 위 모르는 키", r#"{"nope":1}"#),
        ("새 판", r#"{"version":2}"#),
        ("옛 판", r#"{"version":0}"#),
        ("판이 글", r#"{"version":"1"}"#),
        (
            "이름 대문자",
            r#"{"providers":{"Cloud":{"base_url":"https://x.example/v1","api_key":"omk_test_SYNTH_secret"}}}"#,
        ),
        (
            "이름 김",
            r#"{"providers":{"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa":{"base_url":"https://x.example/v1"}}}"#,
        ),
        (
            "openmake",
            r#"{"providers":{"openmake":{"base_url":"https://x.example/v1","api_key":"omk_test_SYNTH_secret"}}}"#,
        ),
        (
            "default 없음",
            r#"{"default":"nope","providers":{"a":{"base_url":"https://x.example/v1"}}}"#,
        ),
        (
            "주소 없음",
            r#"{"providers":{"a":{"api_key":"omk_test_SYNTH_secret"}}}"#,
        ),
        (
            "ftp 주소",
            r#"{"providers":{"a":{"base_url":"ftp://x.example/v1","api_key":"omk_test_SYNTH_secret"}}}"#,
        ),
        (
            "대문자 스킴",
            r#"{"providers":{"a":{"base_url":"HTTPS://x.example/v1"}}}"#,
        ),
        (
            "사용자 정보",
            r#"{"providers":{"a":{"base_url":"https://user:omk_test_SYNTH_secret@x.example/v1"}}}"#,
        ),
        (
            "쿼리",
            r#"{"providers":{"a":{"base_url":"https://x.example/v1?k=omk_test_SYNTH_secret"}}}"#,
        ),
        (
            "조각",
            r#"{"providers":{"a":{"base_url":"https://x.example/v1#omk_test_SYNTH_secret"}}}"#,
        ),
        (
            "역슬래시",
            r#"{"providers":{"a":{"base_url":"https://x.example\\v1","api_key":"omk_test_SYNTH_secret"}}}"#,
        ),
        (
            "키 둘",
            r#"{"providers":{"a":{"base_url":"https://x.example/v1","api_key":"omk_test_SYNTH_secret","api_key_env":"EXAMPLE_API_KEY"}}}"#,
        ),
        (
            "빈 키",
            r#"{"providers":{"a":{"base_url":"https://x.example/v1","api_key":"  "}}}"#,
        ),
        (
            "환경 변수 이름",
            r#"{"providers":{"a":{"base_url":"https://x.example/v1","api_key_env":"1BAD"}}}"#,
        ),
        (
            "OMK_ 환경 변수",
            r#"{"providers":{"a":{"base_url":"https://x.example/v1","api_key_env":"OMK_KEY"}}}"#,
        ),
        (
            "소문자 omk_ 환경 변수",
            r#"{"providers":{"a":{"base_url":"https://x.example/v1","api_key_env":"omk_api_key"}}}"#,
        ),
        (
            "OPENMAKE_ 환경 변수",
            r#"{"providers":{"a":{"base_url":"https://x.example/v1","api_key_env":"OPENMAKE_KEY"}}}"#,
        ),
        (
            "컨텍스트 작음",
            r#"{"providers":{"a":{"base_url":"https://x.example/v1","api_key":"omk_test_SYNTH_secret","context_tokens":4095}}}"#,
        ),
        (
            "모델 컨텍스트 작음",
            r#"{"providers":{"a":{"base_url":"https://x.example/v1","models":{"m":{"context_tokens":4095}}}}}"#,
        ),
        (
            "usage 가 글",
            r#"{"providers":{"a":{"base_url":"https://x.example/v1","api_key":"omk_test_SYNTH_secret","usage_in_stream":"false"}}}"#,
        ),
        (
            "제공자 모르는 키",
            r#"{"providers":{"a":{"base_url":"https://x.example/v1","api_key":"omk_test_SYNTH_secret","nope":1}}}"#,
        ),
    ];
    for (what, text) in bad {
        let e = parse(text).unwrap_err();
        assert!(!e.contains(MARKER), "{what}: {e}");
    }
    assert_eq!(
        parse(r#"{"version":2}"#).unwrap_err(),
        "더 새로운 판이 쓴 파일입니다"
    );
}

#[test]
fn a_key_is_told_from_a_variable_name() {
    for name in [
        "DEEPSEEK_API_KEY",
        "openai_api_key_2",
        "hf_token",
        "MY_TEAM_2_VERY_LONG_NAME_OF_THE_KEY_V10",
        "AZUREOPENAIAPIKEY",
    ] {
        assert!(!looks_like_key(name), "{name}");
    }
    for key in ["gsk_madeupmadeupmadeup", "MADEUP1MADEUP2MADEUP"] {
        assert!(looks_like_key(key), "{key}");
    }
}

#[test]
fn debug_never_shows_the_key() {
    let mut p = Providers::default();
    let mut team = provider("team");
    team.key = KeySource::Value(MARKER.to_owned());
    p.put(team);
    let shown = format!("{p:?} {:?} {:?}", p.get("team").unwrap(), p.all[0].key);
    assert!(!shown.contains(MARKER), "{shown}");
    assert!(shown.contains("Value(…)"), "{shown}");
}

#[test]
fn update_round_trips_and_keeps_the_others() {
    let d = tmp("round");
    assert_eq!(load(&d.0).unwrap(), None);
    update(&d.0, |p| {
        p.put(provider("a"));
        let mut b = provider("b");
        b.key = KeySource::Value(MARKER.to_owned());
        b.usage_in_stream = false;
        p.put(b);
        p.default = Some("a".to_owned());
    })
    .unwrap();
    let first = load(&d.0).unwrap().unwrap();
    assert_eq!(first.all.len(), 2);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(d.0.join("providers.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    update(&d.0, |p| {
        let mut b = p.get("b").unwrap().clone();
        b.model = Some("m".to_owned());
        p.put(b);
    })
    .unwrap();
    let second = load(&d.0).unwrap().unwrap();
    assert_eq!(second.get("a"), first.get("a"));
    assert_eq!(second.get("b").unwrap().model.as_deref(), Some("m"));
    assert_eq!(
        second.get("b").unwrap().key,
        KeySource::Value(MARKER.to_owned())
    );
    // 규칙에 어긋나는 변경은 쓰지 않는다.
    let before = fs::read_to_string(d.0.join("providers.json")).unwrap();
    assert!(update(&d.0, |p| p.put(provider("openmake"))).is_err());
    assert_eq!(
        fs::read_to_string(d.0.join("providers.json")).unwrap(),
        before
    );
    // 깨진 파일은 덮어쓰지 않는다.
    put(&d.0.join("providers.json"), "{");
    assert!(update(&d.0, |p| p.put(provider("c"))).is_err());
    assert_eq!(fs::read_to_string(d.0.join("providers.json")).unwrap(), "{");
}

#[cfg(unix)]
#[test]
fn loose_permissions_and_links_are_refused() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp("loose");
    let file = d.0.join("providers.json");
    fs::write(&file, "{}").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(load(&d.0).is_err());
    fs::remove_file(&file).unwrap();
    let target = d.0.join("target.json");
    put(&target, "{}");
    std::os::unix::fs::symlink(&target, &file).unwrap();
    assert!(load(&d.0).is_err());
    assert!(set_aside(&d.0, 7).is_err());
    assert!(file.symlink_metadata().is_ok());
}

#[test]
fn set_aside_moves_the_broken_file() {
    let d = tmp("aside");
    put(&d.0.join("providers.json"), "{");
    let name = set_aside(&d.0, 123).unwrap();
    assert_eq!(name, "providers.json.broken-123");
    assert!(!d.0.join("providers.json").exists());
    assert_eq!(fs::read_to_string(d.0.join(&name)).unwrap(), "{");
    // 같은 이름이 있으면 덮어쓰지 않는다.
    put(&d.0.join("providers.json"), "{}");
    assert!(set_aside(&d.0, 123).is_err());
    assert!(d.0.join("providers.json").exists());
}
