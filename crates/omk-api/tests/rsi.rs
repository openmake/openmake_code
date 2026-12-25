//! RSI — 무엇을 보내고 무엇을 받아들이는가. 형식은 계약 시험(`src/contract_tests`)이 문서와 대조한다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use omk_api::ApiError;
use omk_api::rsi::{BATCH_MAX, EvidenceEvent, EvidenceReceipt};
use serde_json::{Value, json};
use support::{Behavior, Mock, SYNTH_KEY, client, json as reply, run};

fn event() -> (Value, EvidenceEvent) {
    let v = json!({
        "ts": "2026-01-01T00:00:00Z", "signal_type": "tool_error", "outcome": "failure",
        "surface": "code_agent", "scope": {"type": "repo", "id": "0123456789abcdef"},
        "agent_id": "build", "model_id": "m", "task_ref": "fedcba9876543210",
        "detail": {"tool": "read", "n": 1}
    });
    let e = serde_json::from_value(v.clone()).unwrap();
    (v, e)
}

#[test]
fn evidence_is_sent_as_the_contract_says() {
    run(async {
        let m = Mock::start(vec![
            reply(
                202,
                r#"{"success":true,"data":{"accepted":2,"dropped":0},"meta":{}}"#,
            ),
            reply(
                202,
                r#"{"success":true,"data":{"accepted":0,"dropped":1,"collecting":false,"new":{}}}"#,
            ),
        ])
        .await;
        let c = client(&format!("{}/base/", m.base));
        let (v, e) = event();
        let r = c.send_evidence("1.2.3", &[e.clone(), e.clone()]).await;
        assert_eq!(
            r.unwrap(),
            EvidenceReceipt {
                accepted: 2,
                dropped: 0,
                collecting: None
            }
        );
        let q = m.last();
        assert_eq!(
            (q.method.as_str(), q.target.as_str()),
            ("POST", "/base/api/rsi/evidence")
        );
        assert_eq!(q.header("x-api-key"), Some(SYNTH_KEY));
        assert_eq!(
            q.json(),
            json!({"client": "omk-code", "client_version": "1.2.3", "events": [v, v]})
        );
        // 모으지 않는 서버의 0 은 오류가 아니다. 새로 생긴 필드는 있으면 읽고, 모르는 것은 지나간다.
        let r = c.send_evidence("1", &[e]).await.unwrap();
        assert_eq!((r.accepted, r.collecting), (0, Some(false)));
    });
}

#[test]
fn refusals_keep_their_status_and_nothing_is_sent_beyond_the_limit() {
    run(async {
        let m = Mock::start(vec![
            reply(404, "<html>"),
            reply(
                501,
                r#"{"success":false,"error":{"code":"X","message":"y"}}"#,
            ),
            reply(202, "<html>"),
            // 봉투 없이 온 것은 이 서버의 답이 아니다.
            reply(202, r#"{"accepted":1,"dropped":0}"#),
        ])
        .await;
        let c = client(&m.base);
        let (_, e) = event();
        for status in [404, 501] {
            let r = c.send_evidence("1", std::slice::from_ref(&e)).await;
            assert_eq!(r.unwrap_err().status(), Some(status));
        }
        for _ in 0..2 {
            let r = c.send_evidence("1", std::slice::from_ref(&e)).await;
            assert!(matches!(r, Err(ApiError::Decode)));
        }
        for n in [0, BATCH_MAX + 1] {
            let r = c.send_evidence("1", &vec![e.clone(); n]).await;
            assert!(matches!(r, Err(ApiError::InvalidInput(_))));
        }
        assert_eq!(m.requests().len(), 4);
    });
}

/// 지금 모으는지는 이벤트 없이 묻는다. 키를 받지 않는 옛 서버에는 빈 항목 하나만 보낸다.
#[test]
fn it_asks_whether_signals_are_collected_without_sending_any() {
    run(async {
        let new = r#"{"success":true,"data":{"collecting":false,"active":true,"notice_due":true}}"#;
        let old = r#"{"success":true,"data":{"accepted":0,"dropped":1,"collecting":true}}"#;
        let m = Mock::start(vec![reply(200, new), reply(401, "{}"), reply(202, old)]).await;
        let c = client(&m.base);
        let r = c.collection().await.unwrap();
        assert_eq!((r.collecting, r.active), (false, true));
        assert_eq!(c.collection().await.unwrap_err().status(), Some(401));
        let q = m.last();
        assert_eq!(
            (q.method.as_str(), q.target.as_str(), q.body.len()),
            ("GET", "/api/rsi/collection", 0)
        );
        assert_eq!(q.header("x-api-key"), Some(SYNTH_KEY));
        let r = c.ask_collecting("1.2.3").await.unwrap();
        assert_eq!((r.accepted, r.collecting), (0, Some(true)));
        let q = m.last();
        assert_eq!(
            (q.method.as_str(), q.target.as_str()),
            ("POST", "/api/rsi/evidence")
        );
        assert_eq!(
            q.json(),
            json!({"client": "omk-code", "client_version": "1.2.3", "events": [{}]})
        );
    });
}

/// 서버의 시각은 머리말에서 읽는다. 로그인할 일이 아니라 키를 보내지 않는다.
#[test]
fn the_clock_of_the_server_is_read_without_the_key() {
    run(async {
        let date = "Thu, 01 Jan 2026 00:00:00 GMT";
        let at = |status| {
            let head = vec![("Date".to_owned(), date.to_owned())];
            Behavior::Reply(status, b"x".to_vec(), head)
        };
        let m = Mock::start(vec![at(200), reply(200, "{}"), at(302), at(503)]).await;
        let c = client(&format!("{}/base/", m.base));
        assert_eq!(c.server_date().await.unwrap(), date);
        let q = m.last();
        assert_eq!(
            (q.method.as_str(), q.target.as_str()),
            ("GET", "/base/api/health")
        );
        assert_eq!((q.header("x-api-key"), q.body.len()), (None, 0));
        // 시각을 알리지 않는 답과, 서버가 아니라 그 앞의 것이 했을 수 있는 답이다.
        for _ in 0..3 {
            assert!(c.server_date().await.is_err());
        }
        assert_eq!(m.requests().len(), 4);
    });
}

/// 게시된 판도 키 없이 묻는다. 옛 앱의 블록과 판이 없는 블록은 빼고, 온 글은 그대로 준다.
#[test]
fn published_versions_are_read_without_the_key() {
    run(async {
        let data = json!({"native": {"version": "9.9.9"}, "macos": {"version": "1.2.3"}, "windows": {"version": 4}});
        let ok = json!({"success": true, "data": data}).to_string();
        let m = Mock::start(vec![
            reply(200, &ok),
            reply(404, "{}"),
            reply(200, "<html>"),
        ])
        .await;
        let c = client(&format!("{}/base/", m.base));
        assert_eq!(c.published_versions().await.unwrap(), ["1.2.3"]);
        let q = m.last();
        assert_eq!(
            (q.method.as_str(), q.target.as_str()),
            ("GET", "/base/api/desktop/latest")
        );
        assert_eq!((q.header("x-api-key"), q.body.len()), (None, 0));
        for _ in 0..2 {
            assert!(c.published_versions().await.is_err());
        }
    });
}

#[test]
fn guidance_is_asked_by_revision_and_unknown_items_are_left_out() {
    run(async {
        let item = json!({
            "id": "g1", "kind": "prompt", "scope": {"type": "agent", "id": "build"},
            "text": "Run the tests.", "expires_at": "2027-01-01T00:00:00Z", "stage": "canary"
        });
        let with = |k: &str, v: Value| {
            let mut i = item.clone();
            i[k] = v;
            i
        };
        // 모르는 종류와 단계(잠시 멈춘 것 등)는 쓰지 않는다. 필드가 늘어난 것은 읽는다.
        let odd = with("kind", json!("grant"));
        let paused = with("stage", json!("paused"));
        let mut newer = with("priority", json!(1));
        newer["scope"]["label"] = json!("x");
        let data = json!({
            "revision": "r 1", "kill_switch": false, "items": [item, odd, paused, 3, newer], "new": 1
        });
        let body = json!({"success": true, "data": data, "meta": {}});
        let killed = json!({"success": true, "data": {"revision": "r2", "kill_switch": true}});
        let m = Mock::start(vec![
            reply(200, &body.to_string()),
            reply(304, ""),
            reply(200, &killed.to_string()),
            // 묻지도 않았는데 "그대로"라고 하면 가진 것이 없다.
            reply(304, ""),
            reply(200, r#"{"success":true,"data":{"items":[]}}"#),
            reply(404, ""),
        ])
        .await;
        let c = client(&m.base);
        let g = c.guidance("build", "a/b&c", None).await.unwrap().unwrap();
        assert_eq!((g.revision.as_str(), g.kill_switch), ("r 1", false));
        assert_eq!(serde_json::to_value(&g.items).unwrap(), json!([item, item]));
        let q = m.last();
        assert_eq!(
            q.target,
            "/api/rsi/guidance?client=omk-code&surface=code_agent&agent=build&model=a%2Fb%26c"
        );
        assert_eq!(
            (q.method.as_str(), q.header("if-none-match")),
            ("GET", None)
        );
        assert_eq!(q.header("x-api-key"), Some(SYNTH_KEY));

        assert_eq!(c.guidance("build", "m", Some("r 1")).await.unwrap(), None);
        assert_eq!(m.last().header("if-none-match"), Some("\"r 1\""));
        let g = c
            .guidance("build", "m", Some("r 1"))
            .await
            .unwrap()
            .unwrap();
        assert!(g.kill_switch && g.items.is_empty());

        let r = c.guidance("build", "m", None).await;
        assert_eq!(r.unwrap_err().status(), Some(304));
        let r = c.guidance("build", "m", None).await;
        assert!(matches!(r, Err(ApiError::Decode)));
        let r = c.guidance("build", "m", None).await;
        assert_eq!(r.unwrap_err().status(), Some(404));
    });
}
