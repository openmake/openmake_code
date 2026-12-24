//! RSI 계약 초안 v0 — 무엇을 보내고 무엇을 받아들이는가.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use omk_api::ApiError;
use omk_api::rsi::{BATCH_MAX, EvidenceEvent, EvidenceReceipt};
use serde_json::{Value, json};
use support::{Mock, SYNTH_KEY, client, json as reply, run};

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
            reply(202, r#"{"accepted":2,"dropped":0}"#),
            reply(202, r#"{"success":true,"data":{"accepted":0,"dropped":1}}"#),
        ])
        .await;
        let c = client(&format!("{}/base/", m.base));
        let (v, e) = event();
        let r = c.send_evidence("1.2.3", &[e.clone(), e.clone()]).await;
        assert_eq!(
            r.unwrap(),
            EvidenceReceipt {
                accepted: 2,
                dropped: 0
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
        // 다른 경로처럼 싸 와도 읽는다. 꺼진 서버의 0 은 오류가 아니다.
        assert_eq!(c.send_evidence("1", &[e]).await.unwrap().accepted, 0);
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
        ])
        .await;
        let c = client(&m.base);
        let (_, e) = event();
        for status in [404, 501] {
            let r = c.send_evidence("1", std::slice::from_ref(&e)).await;
            assert_eq!(r.unwrap_err().status(), Some(status));
        }
        let r = c.send_evidence("1", std::slice::from_ref(&e)).await;
        assert!(matches!(r, Err(ApiError::Decode)));
        for n in [0, BATCH_MAX + 1] {
            let r = c.send_evidence("1", &vec![e.clone(); n]).await;
            assert!(matches!(r, Err(ApiError::InvalidInput(_))));
        }
        assert_eq!(m.requests().len(), 3);
    });
}
