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
    let key = folder_key("/work/app");
    update(&t.0, |trust| {
        trust.set_text(
            &key,
            "/work/app",
            Text::Allow,
            "perms1",
            "2026-12-27T00:00:00Z",
        );
        trust.allow_mcp(&key, "/work/app", "docs", "digest1");
    })
    .unwrap();
    let trust = load(&t.0).unwrap();
    assert_eq!(trust.text(&key, "perms1"), Some(Text::Allow));
    assert_eq!(trust.text(&key, "perms2"), None);
    assert!(trust.asked_before(&key));
    assert!(trust.mcp_allowed(&key, "docs", "digest1"));
    assert!(!trust.mcp_allowed(&key, "docs", "digest2"));
    assert!(!trust.mcp_allowed(&key, "docs", ""));
}

#[test]
fn digest_ignores_key_order() {
    let a = json!({"b": 1, "a": {"d": 2, "c": 3}});
    let b = json!({"a": {"c": 3, "d": 2}, "b": 1});
    assert_eq!(digest(&a), digest(&b));
    assert_ne!(digest(&a), digest(&json!({"a": 1})));
}

/// 다른 창이 적은 것을 지우지 않는다 — 항목마다 다시 읽고 바꾼다.
#[test]
fn each_update_keeps_what_others_wrote() {
    let t = tmp("two");
    let set = |key: &'static str, answer| {
        update(&t.0, move |trust| {
            trust.set_text(key, "/w", answer, "p", "now")
        })
        .unwrap();
    };
    set("a", Text::Allow);
    set("b", Text::Deny);
    update(&t.0, |trust| {
        let b = BundleTrust {
            version: "1.2.0".into(),
            digest: "d".into(),
            mcp: BTreeMap::from([("docs".to_owned(), "m".to_owned())]),
        };
        trust.set_bundle("kit", b);
    })
    .unwrap();
    let trust = load(&t.0).unwrap();
    assert_eq!(trust.text("a", "p"), Some(Text::Allow));
    assert_eq!(trust.text("b", "p"), Some(Text::Deny));
    assert_eq!(trust.bundle("kit").unwrap().mcp["docs"], "m");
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
        assert!(
            update(&t.0, |trust| trust.set_text(
                "a",
                "/w",
                Text::Allow,
                "p",
                "now"
            ))
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
    // 무엇에 답했는지 적히지 않은 허락은 허락이 아니다.
    std::fs::write(
        &path,
        r#"{"version": 1, "folders": {"a": {"text": "allow"}}}"#,
    )
    .unwrap();
    let trust = load(&t.0).unwrap();
    assert_eq!((trust.text("a", ""), trust.text("a", "p")), (None, None));
    assert!(trust.asked_before("a"));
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
        let _socket = std::os::unix::net::UnixListener::bind(t.0.join("s")).unwrap();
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
