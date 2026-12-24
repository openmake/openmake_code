//! RSI(재귀적 자기개선) 계약의 형식 — 초안 v0(2026-12-25). 증거 원장·평가·승격은 서버가 하고, 이 저장소는 신호를 내고 승격된 지침을 받는다.
//!
//! 서버의 OpenAPI 에 아직 없어 손으로 옮긴 것이다. `contracts/openapi.v1.json` 에 들어오면 거기에 맞추고 [`crate::Operation`] 으로 옮긴다.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// `detail` 하나의 상한(bytes, JSON 글).
pub const DETAIL_MAX_BYTES: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalType {
    TaskOutcome,
    ToolError,
    ApprovalDenied,
    UserFeedback,
    TurnInterrupted,
    ReasoningOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalOutcome {
    Success,
    Failure,
    Cancelled,
    Denied,
    Timeout,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    AgentTask,
    Chat,
    CodeAgent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeType {
    Agent,
    TaskType,
    Repo,
    Model,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    #[serde(rename = "type")]
    pub kind: ScopeType,
    /// 해시 또는 열거값.
    pub id: String,
}

/// 증거 하나. 받는 쪽은 믿지 않는 입력으로 다룬다. 여기 싣기 전에 가리는 것은 만드는 쪽(`omk-agent` 의 `evidence`) 몫이다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceEvent {
    /// ISO-8601(UTC).
    pub ts: String,
    pub signal_type: SignalType,
    pub outcome: SignalOutcome,
    pub surface: Surface,
    pub scope: Scope,
    pub agent_id: String,
    pub model_id: String,
    /// 이 PC 의 세션 식별자의 해시.
    pub task_ref: String,
    /// [`DETAIL_MAX_BYTES`] 이하.
    pub detail: Map<String, Value>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use serde_json::{Value, json};

    use super::EvidenceEvent;

    #[test]
    fn an_event_has_the_shape_of_the_contract() {
        let v = json!({
            "ts": "2026-01-01T00:00:00Z", "signal_type": "approval_denied", "outcome": "denied",
            "surface": "code_agent", "scope": {"type": "task_type", "id": "x"},
            "agent_id": "build", "model_id": "m", "task_ref": "0123", "detail": {"n": 1}
        });
        let e: EvidenceEvent = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(serde_json::to_value(&e).unwrap(), v);
        // 모르는 필드·값이면 우리가 쓴 것이 아니다.
        for (k, bad) in [("extra", json!(1)), ("outcome", json!("won"))] {
            let mut v: Value = v.clone();
            v[k] = bad;
            assert!(serde_json::from_value::<EvidenceEvent>(v).is_err(), "{k}");
        }
    }
}
