#![allow(clippy::unwrap_used)]
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use super::{
    Kept, KeySource, Provider, Providers, keep, load, looks_like_key, parse, set_aside, spilled,
};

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
fn keep_round_trips_and_keeps_the_others() {
    let d = tmp("round");
    let file = d.0.join("providers.json");
    assert_eq!(load(&d.0).unwrap(), None);
    let saved = Ok(Kept::Saved(None));
    assert_eq!(keep(&d.0, provider("a"), false, 1), saved);
    let mut b = provider("b");
    b.key = KeySource::Value(MARKER.to_owned());
    b.usage_in_stream = false;
    assert_eq!(keep(&d.0, b.clone(), false, 1), saved);
    let first = load(&d.0).unwrap().unwrap();
    assert_eq!((first.all.len(), first.default.as_deref()), (2, Some("b")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // 있는 이름은 바꿔도 된다고 한 때만 바꾼다. 규칙에 어긋나는 것은 쓰지 않는다.
    let before = fs::read_to_string(&file).unwrap();
    b.model = Some("m".to_owned());
    assert_eq!(keep(&d.0, b.clone(), false, 1), Ok(Kept::Taken));
    assert!(keep(&d.0, provider("openmake"), false, 1).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
    assert_eq!(keep(&d.0, b.clone(), true, 1), saved);
    let second = load(&d.0).unwrap().unwrap();
    assert_eq!(second.get("a"), first.get("a"));
    assert_eq!(second.get("b"), Some(&b));
    // 깨진 파일은 덮어쓰지 않고 옆에 둔다.
    put(&file, "{");
    let moved = "providers.json.broken-9".to_owned();
    assert_eq!(
        keep(&d.0, provider("c"), false, 9),
        Ok(Kept::Saved(Some(moved.clone())))
    );
    assert_eq!(fs::read_to_string(d.0.join(moved)).unwrap(), "{");
    assert_eq!(load(&d.0).unwrap().unwrap().all.len(), 1);
}

/// 한꺼번에 저장해도 하나도 잃지 않는다.
#[test]
fn saving_at_once_loses_nothing() {
    let d = tmp("at-once");
    let start = std::sync::Barrier::new(8);
    std::thread::scope(|s| {
        for i in 0..8 {
            let (d, start) = (&d, &start);
            s.spawn(move || {
                start.wait();
                keep(&d.0, provider(&format!("p{i}")), false, 1).unwrap();
            });
        }
    });
    assert_eq!(load(&d.0).unwrap().unwrap().all.len(), 8);
}

/// 권한만 넓은 파일은 멀쩡할 수 있다 — 옮기지 않고 고칠 방법을 말한다.
#[cfg(unix)]
#[test]
fn a_file_with_only_wrong_permissions_stays() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp("mode");
    let file = d.0.join("providers.json");
    keep(&d.0, provider("a"), false, 1).unwrap();
    assert_eq!(super::only_permissions(&d.0), None);
    for mode in [0o644, 0o000] {
        fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
        let why = keep(&d.0, provider("b"), false, 1).unwrap_err();
        assert!(why.contains("chmod 600"), "{why}");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(load(&d.0).unwrap().unwrap().all.len(), 1);
    }
}

/// 꼴이 깨진 파일에 적힌 키도 가릴 것에 든다.
#[test]
fn keys_in_broken_files_are_found() {
    let d = tmp("spilled");
    let names = ["one", "two", "three", "four"].map(|n| format!("{MARKER}_{n}"));
    put(
        &d.0.join("providers.json.broken-1"),
        &format!(
            r#"{{"providers":{{"a":{{"api_key": "{}","model":"m"}},"b":{{"api_key_env":"MY_KEY"}},"c":{{"api_key_env":"sk-{}"}}"#,
            names[0], names[1]
        ),
    );
    put(
        &d.0.join("providers.json"),
        &format!(
            "{{\"api_key\":\"{}\n, api_key: {}, \"api_key\":\"\"",
            names[2], names[3]
        ),
    );
    let mut want = vec![names[0].clone(), format!("sk-{}", names[1])];
    want.sort();
    assert_eq!(spilled(&d.0, false), want);
    want.extend([names[2].clone(), names[3].clone()]);
    want.sort();
    assert_eq!(spilled(&d.0, true), want);
    assert!(spilled(&d.0.join("nowhere"), true).is_empty());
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

/// 틀린 까닭과 고치는 법이 나온다. 적은 값은 나오지 않는다.
#[test]
fn a_mistake_says_how_to_fix_it() {
    let at = |fields: &str| {
        let text = format!(r#"{{"providers":{{"x":{{{fields}}}}}}}"#);
        parse(&text).unwrap_err()
    };
    for (fields, told) in [
        (r#""base_url":"SECRET.example""#, "http:// 나 https:// 로"),
        (
            r#""base_url":"http://localhost:1/v1/chat/completions/""#,
            "/chat/completions 를 빼세요",
        ),
        (r#""base_url":"http://a b/SECRET""#, "빈칸"),
        (
            r#""base_url":"http://localhost:1/v1","api_key":"API_KEY=SECRET""#,
            "`이름=` 을 빼고",
        ),
        (
            r#""base_url":"http://localhost:1/v1","api_key":"SECRET 값""#,
            "키 값만",
        ),
        (
            r#""base_url":"http://localhost:1/v1","api_key_env":"API_KEY ""#,
            "빈칸을 지우세요",
        ),
        (
            r#""base_url":"http://localhost:1/v1","api_key_env":"API-KEY""#,
            "영문·숫자·_",
        ),
    ] {
        let e = at(fields);
        assert!(e.contains(told), "{fields}: {e}");
        assert!(!e.contains("SECRET"), "{e}");
    }
    // `=` 로 끝나거나 가운데에 있는 키는 키다.
    for key in ["ABCDEF==", "abc=def", "sk-A=1"] {
        let text = format!(
            r#"{{"providers":{{"x":{{"base_url":"http://localhost:1/v1","api_key":"{key}"}}}}}}"#
        );
        assert!(parse(&text).is_ok(), "{key}");
    }
}
