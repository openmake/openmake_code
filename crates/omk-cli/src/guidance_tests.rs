#![allow(clippy::unwrap_used)]
use std::path::PathBuf;

use omk_api::rsi::{Guidance, GuidanceItem};
use omk_api::{ApiClient, ApiError, ApiKey};
use serde_json::{Value, json};

use super::{Advisor, Cache, FRESH, LIMITS, STALE};
use crate::backoff::{DAY, HOUR, MINUTE};

/// 2026-01-01T00:00:00Z.
const NOW: i64 = 1_767_225_600;

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tmp(tag: &str) -> Tmp {
    let d = std::env::temp_dir().join(format!("omk-cli-guidance-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Tmp(d)
}

fn item(id: &str, scope: (&str, &str), until: &str) -> GuidanceItem {
    let v: Value = json!({
        "id": id, "kind": "prompt", "scope": {"type": scope.0, "id": scope.1},
        "text": format!("note {id}"), "expires_at": until, "stage": "active"
    });
    serde_json::from_value(v).unwrap()
}

const LATER: &str = "2026-06-01T00:00:00.000Z";
const BUILD: (&str, &str) = ("agent", "build");

fn answer(revision: &str, items: Vec<GuidanceItem>) -> Guidance {
    Guidance {
        revision: revision.into(),
        kill_switch: false,
        items,
    }
}

fn cache(items: Vec<GuidanceItem>) -> Cache {
    let mut c = Cache {
        agent: "build".into(),
        model: "m".into(),
        ..Cache::empty("an-account")
    };
    c.learn(Ok(Some(answer("r1", items))), NOW);
    c
}

fn ids(c: &Cache, now: i64) -> Vec<String> {
    let g = c.chosen(now);
    g.iter()
        .flat_map(|g| g.notes().map(|(id, _)| id.to_owned()))
        .collect()
}

/// 서버가 이 상태로 답했을 때의 오류.
fn refusal(status: u16) -> ApiError {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let _ = s.read(&mut [0; 4096]).unwrap();
        write!(s, "HTTP/1.1 {status} X\r\ncontent-length: 0\r\n\r\n").unwrap();
    });
    let c = ApiClient::new(&url, ApiKey::new("omk_test_SYNTHKEY").unwrap(), LIMITS).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(c.guidance("build", "m", None)).unwrap_err()
}

#[test]
fn only_live_items_for_this_agent_and_model_are_used() {
    let c = cache(vec![
        item("agent", BUILD, LATER),
        item("other-agent", ("agent", "plan"), LATER),
        item("model", ("model", "m"), LATER),
        item("other-model", ("model", "n"), LATER),
        item("repo", ("repo", "hash"), LATER),
        item("task", ("task_type", "code_agent"), LATER),
        item("other-task", ("task_type", "research"), LATER),
        item("past", BUILD, "2025-12-31T23:59:59Z"),
        item("now", BUILD, "2026-01-01T09:00:00+09:00"),
        item("undated", BUILD, "soon"),
    ]);
    // 폴더는 대상으로 쓰지 않는다.
    assert_eq!(ids(&c, NOW), ["agent", "model", "task"]);
}

/// 서버는 제공자를 뺀 이름이나 모델군으로 정한 것도 내려 준다 — 버리면 승인한 지침이 아무에게도 실리지 않는다.
#[test]
fn a_model_scope_may_leave_out_the_provider_or_name_a_family() {
    let fits = |scope, model: &str| {
        let mut c = cache(vec![item("a", ("model", scope), LATER)]);
        c.model = model.into();
        !ids(&c, NOW).is_empty()
    };
    for (scope, model) in [
        ("local-llm:qwen3-35b", "local-llm:qwen3-35b"),
        ("qwen3-35b", "local-llm:qwen3-35b"),
        ("qwen3", "local-llm:qwen3-35b"),
        ("Qwen3", "qwen/QWEN3.6-35b"),
        ("local-llm", "local-llm:qwen3-35b"),
        ("en3", "qwen3/en3"),
    ] {
        assert!(fits(scope, model), "{scope} {model}");
    }
    for (scope, model) in [
        ("qwen3", "local-llm:qwen35"),
        ("qwen3-35b", "local-llm:qwen3-35b2"),
        ("wen3", "qwen3"),
        ("35b", "local-llm:qwen3-35b"),
        ("local-llm:qwen3-35b", "qwen3-35b"),
        ("", "m"),
        ("m", ""),
    ] {
        assert!(!fits(scope, model), "{scope} {model}");
    }
}

#[test]
fn items_end_at_their_time_and_an_hour_after_the_server_was_heard() {
    assert_eq!(STALE, HOUR);
    let c = cache(vec![
        item("short", BUILD, "2026-01-01T00:10:00Z"),
        item("long", BUILD, LATER),
    ]);
    assert_eq!(ids(&c, NOW + 599), ["short", "long"]);
    assert_eq!(ids(&c, NOW + 600), ["long"]);
    assert_eq!(ids(&c, NOW + STALE), ["long"]);
    assert!(ids(&c, NOW + STALE + 1).is_empty());
    // 시계가 뒤로 갔으면 언제 확인했는지 모른다.
    assert!(ids(&c, NOW - 1).is_empty());
}

#[test]
fn the_kill_switch_empties_what_is_kept_on_disk_too() {
    let t = tmp("kill");
    let mut c = cache(vec![item("a", BUILD, LATER)]);
    c.save(&t.0).unwrap();
    assert_eq!(Cache::load(&t.0, "an-account"), c);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(t.0.join(super::FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // 다른 서버의 것은 쓰지 않는다.
    assert_eq!(Cache::load(&t.0, "another"), Cache::empty("another"));
    // 같은 계정이라도 파일마다 다른 이름표를 적는다 — 어느 PC 에서나 같은 것은 남지 않는다.
    let label = || {
        let text = std::fs::read_to_string(t.0.join(super::FILE)).unwrap();
        assert!(!text.contains("an-account"), "{text}");
        serde_json::from_str::<serde_json::Value>(&text).unwrap()["account"].clone()
    };
    let first = label();
    c.save(&t.0).unwrap();
    assert_ne!(first, label());
    // 이름표를 그대로 적던 앞 판의 것은 새로 받는다.
    let old = serde_json::json!({"account": "an-account", "revision": "r", "synced_at": NOW});
    std::fs::write(t.0.join(super::FILE), old.to_string()).unwrap();
    assert_eq!(Cache::load(&t.0, "an-account"), Cache::empty("an-account"));

    let kill = Guidance {
        kill_switch: true,
        ..answer("r2", vec![item("b", BUILD, LATER)])
    };
    c.learn(Ok(Some(kill)), NOW + 1);
    c.save(&t.0).unwrap();
    let c = Cache::load(&t.0, "an-account");
    assert!(c.killed && c.items.is_empty() && c.revision.is_none());
    assert!(c.chosen(NOW + 1).is_none());
    assert!(
        !std::fs::read_to_string(t.0.join(super::FILE))
            .unwrap()
            .contains("note a")
    );

    // 다시 켜면 온전한 답을 새로 받는다.
    let mut c = c;
    c.learn(
        Ok(Some(answer("r3", vec![item("c", BUILD, LATER)]))),
        NOW + 99,
    );
    assert_eq!(ids(&c, NOW + 99), ["c"]);
}

#[test]
fn it_asks_again_after_a_minute_and_backs_off_when_refused() {
    let mut c = cache(vec![item("a", BUILD, LATER)]);
    assert!(!c.due(NOW + FRESH - 1) && c.due(NOW + FRESH));
    // 그대로라는 답은 확인한 때만 새로 한다.
    c.learn(Ok(None), NOW + DAY);
    assert_eq!(ids(&c, NOW + DAY + 1), ["a"]);

    // 잠깐의 장애에는 가진 것을 계속 쓴다.
    let at = NOW + DAY + STALE;
    c.learn(Err(refusal(500)), at);
    assert_eq!(c.wait.next_at, at + MINUTE);
    assert!(!c.due(at + 1) && c.due(at + MINUTE));
    assert_eq!(ids(&c, at), ["a"]);
    // 서버가 받지 않으면 가진 것도 버린다.
    for status in [401, 403, 404, 501] {
        let mut c = c.clone();
        c.wait = Default::default();
        c.learn(Err(refusal(status)), at);
        assert_eq!(c.wait.next_at, at + HOUR, "{status}");
        assert!(ids(&c, at).is_empty() && c.revision.is_none());
    }
}

#[test]
fn a_broken_file_is_nothing() {
    let t = tmp("broken");
    std::fs::write(t.0.join(super::FILE), "{").unwrap();
    let c = Cache::load(&t.0, "an-account");
    assert!(c.chosen(NOW).is_none() && c.due(NOW));
}

/// 로컬 모델의 경로는 서버에도, 받아 둔 파일에도 없다.
fn advisor(t: &Tmp) -> Advisor {
    let key = ApiKey::new("omk_test_SYNTHKEY").unwrap();
    Advisor {
        dir: t.0.clone(),
        client: ApiClient::new("http://127.0.0.1:9", key, LIMITS).unwrap(),
        slot: Default::default(),
        cache: Cache::empty("an-account").into(),
        asking: Default::default(),
        told: Default::default(),
    }
}

/// 판은 남의 에이전트의 지침이 바뀌어도 바뀐다 — 그때마다 알리지 않는다.
#[test]
fn only_a_change_in_what_is_put_in_is_announced() {
    let t = tmp("told");
    let a = advisor(&t);
    let at = |revision: &str, ids: &[&str]| {
        let mut c = cache(ids.iter().map(|id| item(id, BUILD, LATER)).collect());
        c.revision = Some(revision.into());
        c.chosen(NOW).unwrap()
    };
    assert!(a.news(&at("r1", &["a"])));
    assert!(!a.news(&at("r1", &["a"])));
    let later = at("r2", &["a"]);
    assert_eq!(later.revision(), Some("r2"));
    assert!(!a.news(&later));
    assert!(a.news(&at("r2", &["a", "b"])));
}

#[test]
fn a_local_model_is_only_called_local() {
    let t = tmp("model");
    let a = advisor(&t);
    a.aim("build", "/home/someone/m.gguf");
    assert_eq!(super::held(&a.cache).model, "local");
    a.slow(NOW);
    let kept = std::fs::read_to_string(t.0.join(super::FILE)).unwrap();
    assert!(!kept.contains("someone"), "{kept}");
    // 답이 막 왔으면 물러나지 않는다.
    super::held(&a.cache).learn(Ok(None), NOW);
    a.slow(NOW);
    assert_eq!(super::held(&a.cache).wait, Default::default());
}
