#![allow(clippy::unwrap_used)]
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use super::{
    Kept, KeySource, MAX, Provider, Providers, aside_then, choose, forget, gather, keep, keys_in,
    load, looks_like_key, parse, set_aside, set_model, spilled,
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

/// 읽지 않은 까닭 — 파일이든 그 안의 연결 하나든.
fn refused(text: &str) -> String {
    match parse(text) {
        Err(why) => why,
        Ok(p) => {
            assert!(!format!("{p:?}").contains(MARKER), "{p:?}");
            assert!(p.all.is_empty() && p.unusable.len() == 1, "{p:?}");
            p.unusable[0].why.clone()
        }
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
        let e = refused(text);
        assert!(!e.contains(MARKER), "{what}: {e}");
    }
    // 풀지 않는 글을 키로 보내지 않고, 적을 자리를 말한다.
    for key in ["{env:MY_KEY}", "x{env:MY_KEY}", "{env:MY_KEY"] {
        let e = refused(&format!(
            r#"{{"providers":{{"a":{{"base_url":"https://x.example/v1","api_key":"{key}"}}}}}}"#
        ));
        assert!(e.contains("api_key_env") && !e.contains("MY_KEY"), "{e}");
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
    // 깨진 파일은 덮어쓰지 않고 따로 둔다.
    put(&file, "{");
    let moved = "broken/providers.json.broken-9".to_owned();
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

/// 고르기·지우기·모델 바꾸기는 그 밖의 칸과 다른 연결을 그대로 둔다.
#[test]
fn a_change_touches_only_what_it_names() {
    let d = tmp("change");
    let mut a = provider("a");
    a.key = KeySource::Value(MARKER.to_owned());
    a.model = Some("m1".to_owned());
    a.context_tokens = Some(8192);
    a.models = BTreeMap::from([("m1".to_owned(), 16384)]);
    a.usage_in_stream = false;
    let mut b = provider("b");
    b.key = KeySource::Env("MY_KEY".to_owned());
    keep(&d.0, a.clone(), false, 1).unwrap();
    keep(&d.0, b.clone(), false, 1).unwrap();
    let now = || load(&d.0).unwrap().unwrap();
    let of = |default: Option<&str>, all: &[&Provider]| Providers {
        default: default.map(str::to_owned),
        all: all.iter().map(|p| (*p).clone()).collect(),
        unusable: Vec::new(),
    };

    assert_eq!(choose(&d.0, "a"), Ok(()));
    assert_eq!(now(), of(Some("a"), &[&a, &b]));
    // 모델을 바꾼 연결이 고른 것이 된다.
    assert_eq!(choose(&d.0, "b"), Ok(()));
    assert_eq!(set_model(&d.0, "a", "m2", None), Ok(()));
    a.model = Some("m2".to_owned());
    assert_eq!(now(), of(Some("a"), &[&a, &b]));
    // 컨텍스트 크기는 그 모델에 쓰이는 자리에 적힌다.
    for model in ["m2", "own"] {
        a.models.insert("own".to_owned(), 5000);
        assert_eq!(keep(&d.0, a.clone(), true, 0).map(drop), Ok(()));
        assert_eq!(set_model(&d.0, "a", model, Some(9000)), Ok(()));
        let all = now();
        let got = all.get("a").unwrap();
        assert_eq!(got.context_of(model), Some(9000));
        assert_eq!(got.models["own"], if model == "own" { 9000 } else { 5000 });
    }
    assert_eq!(keep(&d.0, a.clone(), true, 0).map(drop), Ok(()));
    // 빈 모델처럼 다시 읽지 못할 것은 쓰지 않는다.
    assert!(set_model(&d.0, "a", "", None).is_err());
    for name in ["c", "", "../a", "openmake"] {
        assert!(choose(&d.0, name).is_err(), "{name}");
        assert!(forget(&d.0, name).is_err(), "{name}");
        assert!(set_model(&d.0, name, "m", None).is_err(), "{name}");
    }
    assert_eq!(now(), of(Some("a"), &[&a, &b]));

    assert_eq!(forget(&d.0, "b"), Ok(()));
    assert_eq!(now(), of(Some("a"), &[&a]));
    // 고른 것을 지워도 다른 것을 대신 고르지 않는다.
    keep(&d.0, b.clone(), false, 1).unwrap();
    assert_eq!(forget(&d.0, "b"), Ok(()));
    assert_eq!(now(), of(None, &[&a]));
}

/// 연결 하나가 어긋나도 다른 연결은 쓰고, 무엇을 저장해도 그 연결의 글은 적힌 그대로 남는다.
#[test]
fn one_wrong_connection_neither_hides_nor_loses_the_others() {
    let d = tmp("one-wrong");
    let file = d.0.join("providers.json");
    let odd =
        r#"{"base_url":"http://127.0.0.1:1/v1","api_key":"{env:MY_KEY}","nope":[1,{"b":null}]}"#;
    put(
        &file,
        &format!(
            r#"{{"default":"odd","providers":{{"odd":{odd},"worse":"{MARKER}","a":{{"base_url":"http://127.0.0.1:2/v1","api_key":"{MARKER}"}}}}}}"#
        ),
    );
    let now = || load(&d.0).unwrap().unwrap();
    let written = || -> serde_json::Value {
        let all: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        all["providers"].clone()
    };
    let odd: serde_json::Value = serde_json::from_str(odd).unwrap();
    let kept = || {
        let w = written();
        assert_eq!((&w["odd"], &w["worse"]), (&odd, &MARKER.into()));
        assert!(!d.0.join("broken").exists());
    };
    let all = now();
    assert_eq!(all.all.len(), 1);
    assert!(all.get("a").is_some() && all.get("odd").is_none());
    assert!(all.why_not("odd").unwrap().contains("api_key_env"));
    assert!(all.why_not("worse").is_some() && all.why_not("a").is_none());

    // 다른 것을 더하고, 고르고, 바꾸고, 지운다.
    assert_eq!(keep(&d.0, provider("b"), false, 1), Ok(Kept::Saved(None)));
    kept();
    assert_eq!(choose(&d.0, "a"), Ok(()));
    kept();
    assert_eq!(set_model(&d.0, "a", "m", None), Ok(()));
    kept();
    assert_eq!(forget(&d.0, "b"), Ok(()));
    kept();
    assert_eq!(now().default.as_deref(), Some("a"));
    // 어긋난 것은 고르지도 바꾸지도 못한다.
    assert!(choose(&d.0, "odd").is_err() && set_model(&d.0, "odd", "m", None).is_err());
    kept();
    // 같은 이름은 물어본 뒤에만 바꾸고, 지울 수 있다.
    assert_eq!(keep(&d.0, provider("odd"), false, 1), Ok(Kept::Taken));
    kept();
    assert_eq!(keep(&d.0, provider("odd"), true, 1), Ok(Kept::Saved(None)));
    assert_eq!(now().get("odd"), Some(&provider("odd")));
    assert_eq!(forget(&d.0, "worse"), Ok(()));
    let all = now();
    assert_eq!((all.all.len(), all.unusable.len()), (2, 0));
    // 새로 적은 것이 어긋나면 전처럼 쓰지 않는다.
    let before = fs::read_to_string(&file).unwrap();
    let mut wrong = provider("c");
    wrong.base_url = "ftp://x.example/v1".to_owned();
    assert!(keep(&d.0, wrong, false, 1).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
}

/// 쓰지 않는 연결에 적힌 키도 가린다.
#[test]
fn keys_of_an_unusable_connection_are_hidden_too() {
    let p = parse(&format!(
        r#"{{"providers":{{"a":{{"api_key":"{MARKER}"}},"b":{{"api_key_env":"MY_KEY"}}}}}}"#
    ))
    .unwrap();
    assert_eq!(p.unusable.len(), 2);
    let env = |n: &str| (n == "MY_KEY").then(|| "from-env".to_owned());
    assert_eq!(p.secrets(&env), [MARKER, "from-env"]);
    // 이름의 자리에 적은 키는 이름으로 보이지 않는다.
    let e = parse(r#"{"providers":{"0f1e2d3c4b5a69788796a5b4c3d2e1f0":{"base_url":1}}}"#);
    assert!(!e.unwrap_err().contains("0f1e2d"));
}

/// 바꿀 것만 있을 때는 깨진 파일을 옮기지도, 없는 파일을 만들지도 않는다.
#[test]
fn a_change_leaves_a_broken_or_missing_file_alone() {
    let d = tmp("change-broken");
    let file = d.0.join("providers.json");
    assert!(choose(&d.0, "a").is_err());
    assert_eq!(fs::read_dir(&d.0).unwrap().count(), 0);
    put(&file, "{");
    assert!(choose(&d.0, "a").is_err());
    assert!(forget(&d.0, "a").is_err());
    assert!(set_model(&d.0, "a", "m", None).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "{");
    assert!(!d.0.join("broken").exists());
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
        assert!(why.text.contains("chmod 600"), "{why:?}");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(load(&d.0).unwrap().unwrap().all.len(), 1);
    }
}

/// `{env:이름}` 만 적은 것은 이름이라 가리지 않는다. 그 자리에 키를 넣은 것은 키다.
#[test]
fn a_name_in_an_env_reference_is_not_a_key() {
    assert_eq!(keys_in(r#"{"api_key":"{env:MY_KEY}"}"#), [""; 0]);
    let odd = format!("sk-{MARKER}");
    assert_eq!(keys_in(&format!(r#"{{"api_key":"{{env:{odd}}}"}}"#)), [odd]);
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
    assert!(keep(&d.0, provider("a"), false, 7).is_err());
    assert!(file.is_symlink());
    assert_eq!(fs::read_to_string(&target).unwrap(), "{}");
}

#[test]
fn set_aside_moves_the_broken_file() {
    let d = tmp("aside");
    let file = d.0.join("providers.json");
    put(&file, "{");
    let name = set_aside(&d.0, 123).unwrap();
    assert_eq!(name, "broken/providers.json.broken-123");
    assert!(!file.exists());
    assert_eq!(fs::read_to_string(d.0.join(&name)).unwrap(), "{");
    // 같은 이름이 있으면 덮어쓰지 않고 다른 이름으로 둔다.
    put(&file, "[");
    let next = set_aside(&d.0, 123).unwrap();
    assert_eq!(next, "broken/providers.json.broken-123-2");
    assert_eq!(fs::read_to_string(d.0.join(&name)).unwrap(), "{");
    assert_eq!(fs::read_to_string(d.0.join(&next)).unwrap(), "[");
}

/// 옮길 수 없으면 까닭을 말하고 원본을 그대로 둔다.
#[test]
fn a_broken_file_that_cannot_be_moved_stays() {
    let d = tmp("aside-stays");
    let file = d.0.join("providers.json");
    put(&file, "{");
    put(&d.0.join("broken"), "x");
    let why = keep(&d.0, provider("a"), false, 1).unwrap_err();
    assert!(why.text.contains("폴더가 아닙니다"), "{why:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "{");
    assert_eq!(fs::read_to_string(d.0.join("broken")).unwrap(), "x");
}

/// 새 것을 쓰지 못하면 앞의 것이 제자리에 남는다.
#[test]
fn a_broken_file_comes_back_when_the_new_one_is_not_written() {
    let d = tmp("aside-back");
    let file = d.0.join("providers.json");
    put(&file, "{");
    // 규칙에 어긋나 쓰지 않을 것이면 옮기지도 않는다.
    assert!(keep(&d.0, provider("openmake"), false, 1).is_err());
    assert!(!d.0.join("broken").exists());
    let full = || Err("디스크가 찼습니다".to_owned());
    assert_eq!(
        aside_then(&d.0, 1, full),
        Err("디스크가 찼습니다".to_owned())
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "{");
    assert_eq!(fs::read_dir(d.0.join("broken")).unwrap().count(), 0);
    // 그 사이 생긴 것은 덮어쓰지 않고, 앞의 것이 어디 있는지 말한다.
    let why = aside_then(&d.0, 1, || {
        put(&file, "[");
        full()
    })
    .unwrap_err();
    assert!(why.contains("broken/providers.json.broken-1"), "{why}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "[");
}

/// 여러 창이 한꺼번에 해도 깨진 것은 한 번만 옮기고, 저장한 것과 옮긴 것을 하나도 잃지 않는다.
#[test]
fn moving_at_once_loses_nothing() {
    let d = tmp("move-at-once");
    put(&d.0.join("providers.json"), "{now");
    for n in 0..20 {
        put(
            &d.0.join(format!("providers.json.broken-{n}")),
            &format!("{{{n}"),
        );
    }
    let start = std::sync::Barrier::new(8);
    let (saved, gathered) = std::thread::scope(|s| {
        let (d, start) = (&d, &start);
        let keeping: Vec<_> = (0..4)
            .map(|i| {
                s.spawn(move || {
                    start.wait();
                    // 옛 것과 이름이 겹치는 초다.
                    keep(&d.0, provider(&format!("p{i}")), false, 7).unwrap()
                })
            })
            .collect();
        let gathering: Vec<_> = (0..4)
            .map(|_| {
                s.spawn(move || {
                    start.wait();
                    gather(&d.0)
                })
            })
            .collect();
        let saved: Vec<_> = keeping.into_iter().map(|t| t.join().unwrap()).collect();
        let gathered: Vec<_> = gathering.into_iter().map(|t| t.join().unwrap()).collect();
        (saved, gathered)
    });
    let moved = saved.iter().filter(|k| **k != Kept::Saved(None)).count();
    assert_eq!(moved, 1, "{saved:?}");
    assert!(
        gathered.iter().all(|(_, why)| why.is_none()),
        "{gathered:?}"
    );
    let last = gather(&d.0);
    let all: usize = gathered.iter().map(|(n, _)| n).sum();
    assert_eq!((all + last.0, last.1), (20, None));
    assert_eq!(load(&d.0).unwrap().unwrap().all.len(), 4);
    let mut texts: Vec<_> = fs::read_dir(d.0.join("broken"))
        .unwrap()
        .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
        .collect();
    texts.sort();
    let mut want: Vec<_> = (0..20).map(|n| format!("{{{n}")).collect();
    want.push("{now".to_owned());
    want.sort();
    assert_eq!(texts, want);
}

/// UTF-8 이 아니거나 아주 크거나 빈 파일도 까닭에 내용을 싣지 않고, 옮기고 새로 만든다. 적힌 키는 가린다.
#[test]
fn unreadable_files_do_not_show_their_text() {
    let d = tmp("unreadable");
    let file = d.0.join("providers.json");
    let key = format!(r#"{{"api_key":"{MARKER}""#);
    let big = " ".repeat(usize::try_from(MAX).unwrap());
    for (n, (text, keys)) in [
        ([key.as_bytes(), b"\xff\xfe"].concat(), 1),
        ([key.as_bytes(), big.as_bytes()].concat(), 1),
        (Vec::new(), 0),
    ]
    .into_iter()
    .enumerate()
    {
        put(&file, "");
        fs::write(&file, &text).unwrap();
        let why = load(&d.0).unwrap_err();
        assert!(!why.contains(MARKER), "{why}");
        assert_eq!(spilled(&d.0, true).len(), keys);
        let now = i64::try_from(n).unwrap();
        let saved = keep(&d.0, provider("a"), false, now).unwrap();
        let Kept::Saved(Some(moved)) = saved else {
            panic!("{saved:?}")
        };
        assert_eq!(fs::read(d.0.join(&moved)).unwrap(), text);
        assert_eq!(spilled(&d.0, false).len(), keys);
        fs::remove_file(d.0.join(moved)).unwrap();
    }
}

/// 옛 판이 옆에 둔 것은 새 폴더로 옮긴다. 이름이 겹치면 덮어쓰지 않는다. 옮기기 앞뒤 모두 그 안의 키를 가린다.
#[test]
fn what_an_older_version_left_is_gathered() {
    let d = tmp("gather");
    let old = ["1", "2"].map(|n| d.0.join(format!("providers.json.broken-{n}")));
    assert_eq!(gather(&d.0), (0, None));
    assert!(!d.0.join("broken").exists() && !d.0.join("providers.lock").exists());
    let key = |n: &str| format!("{MARKER}_{n}");
    let text = |n: &str| format!(r#"{{"api_key":"{}""#, key(n));
    put(&old[0], &text("one"));
    put(&old[1], &text("two"));
    fs::create_dir(d.0.join("broken")).unwrap();
    let there = d.0.join("broken/providers.json.broken-1");
    put(&there, &text("there"));
    // 다른 창이 저장하는 중이면 다음에 옮긴다.
    let held = super::lock(&d.0).unwrap();
    assert_eq!(gather(&d.0), (0, None));
    drop(held);
    let mut want = vec![key("one"), key("two"), key("there")];
    want.sort();
    assert_eq!(spilled(&d.0, false), want);
    assert_eq!(gather(&d.0), (2, None));
    assert_eq!(spilled(&d.0, false), want);
    assert!(!old[0].exists() && !old[1].exists());
    assert_eq!(fs::read_to_string(&there).unwrap(), text("there"));
    for (name, n) in [("broken-1-2", "one"), ("broken-2", "two")] {
        let at = d.0.join(format!("broken/providers.json.{name}"));
        assert_eq!(fs::read_to_string(at).unwrap(), text(n));
    }
    assert_eq!(gather(&d.0), (0, None));
}

/// 옮긴 것은 나만 보고, 링크는 따라가지도 옮기지도 않는다.
#[cfg(unix)]
#[test]
fn what_is_moved_is_private_and_links_are_not_followed() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let d = tmp("gather-private");
    let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let old = d.0.join("providers.json.broken-1");
    put(&old, "{");
    fs::set_permissions(&old, fs::Permissions::from_mode(0o644)).unwrap();
    let broken = d.0.join("broken");
    fs::create_dir(&broken).unwrap();
    fs::set_permissions(&broken, fs::Permissions::from_mode(0o755)).unwrap();
    // 링크인 옛 파일은 그대로 두고, 가리킨 것의 권한도 바꾸지 않는다.
    let target = d.0.join("target.json");
    fs::write(&target, "{").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    let link = d.0.join("providers.json.broken-0");
    symlink(&target, &link).unwrap();
    let (moved, why) = gather(&d.0);
    assert_eq!(moved, 1);
    assert!(
        why.as_ref().is_some_and(|w| w.contains("심볼릭 링크")),
        "{why:?}"
    );
    assert!(link.is_symlink());
    assert_eq!(mode(&target), 0o644);
    assert_eq!(mode(&broken), 0o700);
    assert_eq!(mode(&broken.join("providers.json.broken-1")), 0o600);
    // 폴더가 링크면 그리로 옮기지 않는다.
    fs::remove_file(&link).unwrap();
    fs::remove_dir_all(&broken).unwrap();
    let out = d.0.join("elsewhere");
    fs::create_dir(&out).unwrap();
    symlink(&out, &broken).unwrap();
    put(&old, "{");
    let (moved, why) = gather(&d.0);
    assert_eq!(moved, 0);
    assert!(why.is_some_and(|w| w.contains("심볼릭 링크")));
    put(&d.0.join("providers.json"), "{");
    assert!(set_aside(&d.0, 7).is_err());
    assert!(old.exists() && d.0.join("providers.json").exists());
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
}

/// 틀린 까닭과 고치는 법이 나온다. 적은 값은 나오지 않는다.
#[test]
fn a_mistake_says_how_to_fix_it() {
    let at = |fields: &str| {
        let text = format!(r#"{{"providers":{{"x":{{{fields}}}}}}}"#);
        refused(&text)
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
        assert_eq!(parse(&text).unwrap().all.len(), 1, "{key}");
    }
}
