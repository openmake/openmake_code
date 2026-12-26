#![allow(clippy::unwrap_used)]

use super::*;
use crate::providers::KeySource;

fn found() -> Vec<Found> {
    vec![Found {
        label: "Ollama",
        base_url: "http://127.0.0.1:11434/v1".to_owned(),
        models: vec!["qwen3:30b".to_owned()],
    }]
}

fn done(s: &Setup) -> &Provider {
    match s.step() {
        Step::Done(p) => p,
        other => panic!("Done 이 아니다: {other:?}"),
    }
}

#[test]
fn the_local_branch_runs_to_the_end() {
    let mut s = Setup::new(false, Vec::new());
    assert_eq!(s.shown().choices.len(), 3);
    s.choose(0);
    assert_eq!(s.step(), &Step::Scanning);
    s.scanned(found());
    assert!(matches!(s.step(), Step::Pick(_)));
    s.choose(0);
    assert_eq!(s.step(), &Step::Model(vec!["qwen3:30b".to_owned()]));
    s.choose(0);
    assert_eq!(s.step(), &Step::Name);
    assert!(s.shown().lines[0].contains("이름을 소문자로"));
    s.typed("ollama");
    let p = done(&s);
    assert_eq!(p.name, "ollama");
    assert_eq!(p.base_url, "http://127.0.0.1:11434/v1");
    assert_eq!(p.model.as_deref(), Some("qwen3:30b"));
    assert!(matches!(p.key, KeySource::None));
    assert_eq!(s.shown().lines, [NO_UPDATE_NOTICE]);
}

#[test]
fn the_address_branch_with_an_env_key() {
    let mut s = Setup::new(true, Vec::new());
    s.choose(1);
    s.typed("https://api.example.com/v1");
    assert_eq!(s.step(), &Step::KeyHow);
    assert_eq!(s.shown().picked, 0);
    assert!(s.shown().lines[0].contains("환경 변수를 권합니다"));
    s.choose(0);
    s.typed("SETUP_TEST_MISSING_XYZ_123");
    assert_eq!(s.step(), &Step::Confirm);
    let shown = s.shown();
    assert!(
        shown.lines[0].contains("https://api.example.com"),
        "{shown:?}"
    );
    assert!(shown.lines[0].contains("환경 변수 SETUP_TEST_MISSING_XYZ_123"));
    assert!(shown.lines.iter().any(|l| l == "지금은 이 변수가 없습니다"));
    s.choose(0);
    assert_eq!(s.step(), &Step::Testing);
    let (base, key) = s
        .to_test(&|name| (name == "SETUP_TEST_MISSING_XYZ_123").then(|| "v".to_owned()))
        .unwrap();
    assert_eq!(base, "https://api.example.com/v1");
    assert_eq!(key.as_deref(), Some("v"));
    s.tested(Ok(vec!["m1".to_owned()]));
    s.choose(0);
    s.typed("cloud");
    assert!(matches!(done(&s).key, KeySource::Env(_)));
}

#[test]
fn no_key_and_login_branches() {
    let mut s = Setup::new(false, Vec::new());
    s.choose(1);
    s.typed("http://127.0.0.1:8080/v1");
    s.choose(2);
    assert_eq!(s.step(), &Step::Testing);
    assert_eq!(s.to_test(&|_| None).unwrap().1, None);
    s.tested(Ok(Vec::new()));
    assert_eq!(s.step(), &Step::Model(Vec::new()));
    assert_eq!(s.shown().input, Some(Input::Plain));
    s.typed("my-model");
    s.typed("local");
    assert_eq!(done(&s).model.as_deref(), Some("my-model"));

    let mut s = Setup::new(false, Vec::new());
    s.choose(2);
    assert_eq!(s.step(), &Step::Login);
    assert!(s.shown().lines[0].contains("openmake-code login"));
}

#[test]
fn mistakes_stay_on_the_step() {
    let mut s = Setup::new(false, Vec::new());
    s.choose(0);
    s.scanned(Vec::new());
    assert_eq!(s.step(), &Step::Address);
    assert_eq!(
        s.shown().error.as_deref(),
        Some("이 PC 에서 모델 서버를 찾지 못했습니다")
    );
    s.typed("ftp://example.com");
    assert_eq!(s.step(), &Step::Address);
    assert!(s.shown().error.is_some());
    s.typed("https://api.example.com/v1");
    s.choose(1);
    assert_eq!(s.shown().input, Some(Input::Secret));
    s.typed("  ");
    assert_eq!(s.step(), &Step::KeyValue);
    s.typed("키값");
    assert_eq!(s.step(), &Step::KeyValue);
    assert_eq!(
        s.shown().error.as_deref(),
        Some("키에 쓸 수 없는 글자가 있습니다")
    );
    s.typed("omk_test_SYNTH_secret");
    assert_eq!(s.step(), &Step::Confirm);
    assert!(!format!("{:?}", s.shown()).contains("SYNTH"));
    assert!(!format!("{:?}", s.step()).contains("SYNTH"));
    s.choose(0);
    s.tested(Err("키가 받아들여지지 않았습니다".to_owned()));
    assert_eq!(s.step(), &Step::Address);
    assert_eq!(
        s.shown().error.as_deref(),
        Some("키가 받아들여지지 않았습니다")
    );
}

#[test]
fn back_walks_the_way_back() {
    let mut s = Setup::new(false, Vec::new());
    s.back();
    assert_eq!(s.step(), &Step::Quit);

    let mut s = Setup::new(false, Vec::new());
    s.choose(1);
    s.typed("https://api.example.com/v1");
    s.choose(0);
    assert_eq!(s.step(), &Step::KeyEnv);
    // 이름 자리에 붙여 넣은 키는 받지 않고, 온 값을 보이지 않는다.
    s.typed("gsk_madeupmadeupmadeup");
    assert_eq!(s.step(), &Step::KeyEnv);
    assert_eq!(s.shown().error.as_deref(), Some(ENV_NAME_HERE));
    s.back();
    assert_eq!(s.step(), &Step::KeyHow);
    s.back();
    assert_eq!(s.step(), &Step::Address);
    s.back();
    assert_eq!(s.step(), &Step::Kind);
    s.back();
    assert_eq!(s.step(), &Step::Quit);
}

/// 저절로 넘어가는 단계로 돌아가면 그 일(키를 보내는 시험)을 다시 하고 같은 자리로 온다.
#[test]
fn back_skips_the_steps_that_move_on_by_themselves() {
    let mut s = Setup::new(false, Vec::new());
    s.choose(0);
    s.scanned(Vec::new());
    assert_eq!(s.step(), &Step::Address);
    s.back();
    assert_eq!(s.step(), &Step::Kind);
    s.choose(0);
    s.back();
    assert_eq!(s.step(), &Step::Kind);

    s.choose(1);
    s.typed("https://api.example.com/v1");
    s.choose(1);
    s.typed("omk_test_SYNTH_secret");
    for answer in [Ok(vec!["m1".to_owned()]), Err("거절".to_owned())] {
        s.choose(0);
        assert_eq!(s.step(), &Step::Testing);
        s.tested(answer);
        s.back();
        assert_eq!(s.step(), &Step::Confirm);
    }
}

#[test]
fn a_name_taken_in_the_meantime_is_asked_about() {
    let dir = std::env::temp_dir().join(format!("omk-setup-taken-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let filled = |url: &str| {
        let mut s = Setup::new(false, Vec::new());
        s.choose(1);
        s.typed(url);
        s.choose(2);
        s.tested(Ok(vec!["m1".to_owned()]));
        s.choose(0);
        s.typed("cloud");
        s
    };
    let stored = || {
        providers::load(&dir).unwrap().unwrap().all[0]
            .base_url
            .clone()
    };
    let mut first = filled("https://one.example.com/v1");
    let mut second = filled("https://two.example.com/v1");
    assert!(save(&dir, &mut first).unwrap().is_some());
    assert!(save(&dir, &mut second).unwrap().is_none());
    assert_eq!(second.step(), &Step::Name);
    let shown = second.shown();
    assert!(shown.lines[0].contains("cloud 을 바꿉니다"), "{shown:?}");
    assert!(shown.error.unwrap().contains("그 사이에"));
    assert_eq!(stored(), "https://one.example.com/v1");
    second.typed("cloud");
    assert!(save(&dir, &mut second).unwrap().is_some());
    assert_eq!(stored(), "https://two.example.com/v1");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_taken_name_asks_once_more() {
    let mut s = Setup::new(false, vec!["cloud".to_owned()]);
    s.choose(1);
    s.typed("https://api.example.com/v1");
    s.choose(2);
    s.tested(Ok(vec!["m1".to_owned()]));
    s.choose(0);
    for bad in ["", "openmake", "Cloud", "a b"] {
        s.typed(bad);
        assert_eq!(s.step(), &Step::Name, "{bad}");
        assert!(s.shown().error.is_some(), "{bad}");
    }
    s.typed("cloud");
    assert_eq!(s.step(), &Step::Name);
    assert!(s.shown().lines[0].contains("cloud 을 바꿉니다"));
    assert!(s.shown().lines[1].contains("키·모델"));
    s.typed("cloud");
    assert_eq!(done(&s).name, "cloud");
}

#[test]
fn testing_without_confirm_means_no_key() {
    // 키가 있으면 Confirm 을 지나야 Testing 에 닿는다.
    let mut s = Setup::new(false, Vec::new());
    s.choose(1);
    s.typed("https://api.example.com/v1");
    s.choose(1);
    s.typed("omk_test_SYNTH_secret");
    assert_eq!(s.step(), &Step::Confirm);
    s.choose(1);
    assert_eq!(s.step(), &Step::KeyHow);
    s.choose(2);
    assert_eq!(s.step(), &Step::Testing);
    assert_eq!(s.to_test(&|_| None).unwrap().1, None);
}
