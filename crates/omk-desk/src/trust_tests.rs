#![allow(clippy::unwrap_used)]
use super::*;

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tmp(tag: &str) -> Tmp {
    let d = std::env::temp_dir().join(format!("omk-trust-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Tmp(d)
}

#[test]
fn saved_trust_is_read_back() {
    let t = tmp("save");
    update(&t.0, |trust| {
        trust.set_text("/work/app", Text::Allow, "perms1", "2026-12-27T00:00:00Z");
        trust.allow_mcp("/work/app", "docs", "digest1");
    })
    .unwrap();
    let trust = load(&t.0).unwrap();
    assert_eq!(trust.text("/work/app", "perms1"), Some(Text::Allow));
    assert_eq!(trust.text("/work/app", "perms2"), None);
    assert!(trust.asked_before("/work/app"));
    assert!(trust.mcp_allowed("/work/app", "docs", "digest1"));
    assert!(!trust.mcp_allowed("/work/app", "docs", "digest2"));
    assert!(!trust.mcp_allowed("/work/app", "docs", ""));
}

#[test]
fn digest_ignores_key_order() {
    let a = json!({"b": 1, "a": {"d": 2, "c": 3}});
    let b = json!({"a": {"c": 3, "d": 2}, "b": 1});
    assert_eq!(digest(&a), digest(&b));
    assert_ne!(digest(&a), digest(&json!({"a": 1})));
}

/// 앱과 터미널이 함께 적어도 어느 답도 빠지지 않는다.
#[test]
fn answers_written_at_once_are_all_kept() {
    let t = tmp("at-once");
    std::thread::scope(|s| {
        for who in ["app", "cli", "more"] {
            let base = &t.0;
            s.spawn(move || {
                for i in 0..20 {
                    let path = format!("/{who}/{i}");
                    update(base, |trust| trust.set_text(&path, Text::Allow, "p", "now")).unwrap();
                }
            });
        }
    });
    assert_eq!(load(&t.0).unwrap().folders().count(), 60);
}

/// 다른 창이 적은 것을 지우지 않는다 — 항목마다 다시 읽고 바꾼다.
#[test]
fn each_update_keeps_what_others_wrote() {
    let t = tmp("two");
    let set = |path: &'static str, answer| {
        update(&t.0, move |trust| trust.set_text(path, answer, "p", "now")).unwrap();
    };
    set("/a", Text::Allow);
    set("/b", Text::Deny);
    update(&t.0, |trust| {
        let b = BundleTrust {
            version: "1.2.0".into(),
            digest: "d".into(),
            mcp: BTreeMap::from([("docs".to_owned(), "m".to_owned())]),
            ..BundleTrust::default()
        };
        trust.set_bundle("kit", b);
    })
    .unwrap();
    let trust = load(&t.0).unwrap();
    assert_eq!(trust.text("/a", "p"), Some(Text::Allow));
    assert_eq!(trust.text("/b", "p"), Some(Text::Deny));
    assert_eq!(trust.bundle("kit").unwrap().mcp["docs"], "m");
    // "아니오" 는 그 항목 그대로인 동안만이고, 앞의 허락을 지운다.
    update(&t.0, |t| {
        t.set_body("/a", "b1");
        t.allow_mcp("/a", "s", "d1");
        t.refuse_mcp("/a", "s", "d2");
        t.refuse_bundle_mcp("kit", "docs", "m2");
    })
    .unwrap();
    let trust = load(&t.0).unwrap();
    assert_eq!(trust.body("/a"), Some("b1"));
    assert!(trust.mcp_refused("/a", "s", "d2") && !trust.mcp_refused("/a", "s", "d3"));
    assert!(!trust.mcp_allowed("/a", "s", "d1") && !trust.mcp_refused("/b", "s", "d2"));
    assert!(trust.bundle_mcp_refused("kit", "docs", "m2"));
    assert!(!trust.bundle_mcp_allowed("kit", "docs", "m"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = t.0.join(FILE);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // 남이 고칠 수 있던 파일의 허락은 믿지 않는다.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(load(&t.0).is_err());
    }
}

/// 읽지 못하는 기록은 허락이 아니다 — 고쳐 쓰지도 않는다.
#[test]
fn a_broken_record_is_an_error_and_stays() {
    let t = tmp("broken");
    assert_eq!(load(&t.0).unwrap(), Trust::default());
    update(&t.0, |_| {}).unwrap();
    let path = t.0.join(FILE);
    for (text, why) in [
        ("{", "JSON"),
        (r#"{"version": 2}"#, "더 새로운 판"),
        (r#"{"version": 0}"#, "1 이상"),
        (r#"{"version": "1"}"#, "1 이상"),
        (r#"{"version": 1, "extra": 1}"#, "모르는 키"),
        (
            r#"{"folders": {"a": {"text": "allow", "all": true}}}"#,
            "모르는 키",
        ),
        (r#"{"folders": {"a": {"text": "yes"}}}"#, "text"),
        (r#"{"folders": {"a": {"mcp": {"docs": true}}}}"#, "digest"),
        (r#"{"bundles": {"a": {"trusted": true}}}"#, "모르는 키"),
    ] {
        std::fs::write(&path, text).unwrap();
        let e = load(&t.0).unwrap_err();
        assert!(e.contains(why), "{text}: {e}");
        assert!(update(&t.0, |trust| trust.set_text("/w", Text::Allow, "p", "now")).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
    // 무엇에 답했는지 적히지 않은 허락은 허락이 아니다.
    let kept =
        json!({"version": 1, "folders": {folder_key("/w"): {"path": "/w", "text": "allow"}}});
    std::fs::write(&path, kept.to_string()).unwrap();
    let trust = load(&t.0).unwrap();
    assert_eq!((trust.text("/w", ""), trust.text("/w", "p")), (None, None));
    assert!(trust.asked_before("/w"));
}

/// 세션 폴더와 같은 셈이다.
#[test]
fn the_folder_key_is_the_session_folder() {
    let id = omk_bridge_conn::device_id::root_device_id("", "/work/app");
    assert_eq!(folder_key("/work/app"), id.trim_start_matches("-r-"));
    assert_ne!(
        perms_digest(&["a".into()]),
        perms_digest(&["a".into(), "b".into()])
    );
    assert_eq!(
        perms_digest(&["b".into(), "a".into()]),
        perms_digest(&["a".into(), "b".into()])
    );
    // 줄바꿈이나 길이처럼 보이는 글이 든 항목이 다른 목록과 섞이지 않는다.
    for one in ["a\nb", "a1:b"] {
        assert_ne!(
            perms_digest(&[one.into()]),
            perms_digest(&["a".into(), "b".into()])
        );
    }
}

/// 키가 같아도 적힌 경로가 다르면 남의 허락이다 — 쓰지 않고, 새로 적을 때 물려받지도 않는다.
#[test]
fn a_record_of_another_folder_is_not_used() {
    let t = tmp("path");
    let record =
        json!({"path": "/work/other", "text": "allow", "perms": "p", "mcp": {"docs": "d"}});
    let all = json!({"version": 1, "folders": {folder_key("/work/app"): record}});
    let path = t.0.join(FILE);
    update(&t.0, |_| {}).unwrap();
    std::fs::write(&path, all.to_string()).unwrap();
    let mut trust = load(&t.0).unwrap();
    assert_eq!(trust.text("/work/app", "p"), None);
    assert!(!trust.asked_before("/work/app"));
    assert!(!trust.mcp_allowed("/work/app", "docs", "d"));
    trust.allow_mcp("/work/app", "web", "e");
    assert!(trust.mcp_allowed("/work/app", "web", "e"));
    assert!(!trust.mcp_allowed("/work/app", "docs", "d"));
    assert_eq!(trust.text("/work/app", "p"), None);
}

#[test]
fn tree_digest_rules() {
    let t = tmp("tree");
    std::fs::write(t.0.join("a.txt"), "하나").unwrap();
    let first = tree_digest(&t.0).unwrap();
    std::fs::create_dir_all(t.0.join("empty")).unwrap();
    assert_eq!(tree_digest(&t.0).unwrap(), first, "빈 폴더는 세지 않는다");
    std::fs::write(t.0.join("a.txt"), "둘").unwrap();
    assert_ne!(tree_digest(&t.0).unwrap(), first, "내용이 바뀌면 다르다");
    std::fs::write(t.0.join("a.txt"), "하나").unwrap();
    assert_eq!(tree_digest(&t.0).unwrap(), first);
    std::fs::rename(t.0.join("a.txt"), t.0.join("b.txt")).unwrap();
    assert_ne!(tree_digest(&t.0).unwrap(), first, "이름만 바뀌어도 다르다");
    #[cfg(unix)]
    {
        // `x\\y` 라는 파일과 `x/y` 는 다르다.
        std::fs::create_dir_all(t.0.join("x")).unwrap();
        std::fs::write(t.0.join("x/y"), "z").unwrap();
        let nested = tree_digest(&t.0).unwrap();
        std::fs::rename(t.0.join("x/y"), t.0.join("x\\y")).unwrap();
        assert_ne!(tree_digest(&t.0).unwrap(), nested);
        std::os::unix::fs::symlink(t.0.join("b.txt"), t.0.join("link")).unwrap();
        assert!(tree_digest(&t.0).is_err());
        let linked = tmp("tree-root");
        std::os::unix::fs::symlink(&t.0, linked.0.join("bundle")).unwrap();
        assert!(tree_digest(&linked.0.join("bundle")).is_err());
        std::fs::remove_file(t.0.join("link")).unwrap();
        // 소켓을 여는 경로는 108자(macOS 104자)보다 짧아야 하는데 임시 폴더는 더 길 수 있다 — 짧은 링크로 연다.
        let short = Tmp(format!("/tmp/omk-trust-{}", std::process::id()).into());
        let _ = std::fs::remove_file(&short.0);
        std::os::unix::fs::symlink(&t.0, &short.0).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(short.0.join("s")).unwrap();
        assert!(tree_digest(&t.0).is_err());
    }
}

#[test]
fn tree_digest_stops_at_its_limits() {
    let t = tmp("limits");
    let big = File::create(t.0.join("big")).unwrap();
    big.set_len(TREE_BYTES_MAX).unwrap();
    assert!(tree_digest(&t.0).is_ok());
    std::fs::write(t.0.join("more"), "1").unwrap();
    assert!(tree_digest(&t.0).unwrap_err().contains("너무 큽니다"));
    // 연 채 지우면 이름이 남는 OS 가 있다.
    drop(big);
    std::fs::remove_file(t.0.join("big")).unwrap();
    for i in 0..TREE_FILES_MAX {
        File::create(t.0.join(format!("f{i}"))).unwrap();
    }
    assert!(tree_digest(&t.0).unwrap_err().contains("너무 많습니다"));
}
