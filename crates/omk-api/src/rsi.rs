//! RSI(재귀적 자기개선) 계약의 형식 — 초안 v0(2026-12-25). 증거 원장·평가·승격은 서버가 하고, 이 저장소는 신호를 내고 승격된 지침을 받는다.
//!
//! 서버의 OpenAPI 에 아직 없어 손으로 옮긴 것이다. `contracts/openapi.v1.json` 에 들어오면 거기에 맞추고 [`crate::Operation`] 으로 옮긴다.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

use crate::client::ApiClient;
use crate::decode::decode;
use crate::error::ApiError;
use crate::http::RawResponse;

/// 계약의 경로는 여기에만 적는다.
const EVIDENCE_PATH: &str = "/api/rsi/evidence";
/// 이 저장소를 가리키는 이름.
const CLIENT: &str = "omk-code";

/// 한 번에 올리는 이벤트의 상한.
pub const BATCH_MAX: usize = 100;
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

/// 서버가 받은 수. 서버가 RSI 를 껐으면 `accepted` 가 0 이다(오류가 아니다).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct EvidenceReceipt {
    pub accepted: u64,
    #[serde(default)]
    pub dropped: u64,
}

fn address(base: &Url, path: &str) -> Url {
    let mut u = base.clone();
    let path = format!("{}{path}", u.path().trim_end_matches('/'));
    u.set_path(&path);
    u
}

/// 계약이 응답의 겉을 정하지 않았다 — 다른 경로처럼 `{success, data}` 로 싸 와도, 그대로 와도 읽는다.
fn read<T: DeserializeOwned>(res: &RawResponse) -> Result<T, ApiError> {
    match decode(res) {
        Err(ApiError::Decode) => serde_json::from_slice(&res.body).map_err(|_| ApiError::Decode),
        r => r,
    }
}

impl ApiClient {
    /// 증거를 올린다 — [`BATCH_MAX`] 개까지. 다시 보내지 않는다. 404·501 은 서버에 이 기능이 없다는 뜻이다.
    pub async fn send_evidence(
        &self,
        client_version: &str,
        events: &[EvidenceEvent],
    ) -> Result<EvidenceReceipt, ApiError> {
        #[derive(Serialize)]
        struct Batch<'a> {
            client: &'static str,
            client_version: &'a str,
            events: &'a [EvidenceEvent],
        }
        if events.is_empty() || events.len() > BATCH_MAX {
            return Err(ApiError::InvalidInput("증거의 수가 올바르지 않습니다"));
        }
        let body = serde_json::to_vec(&Batch {
            client: CLIENT,
            client_version,
            events,
        })
        .map_err(|_| ApiError::InvalidInput("요청 본문을 만들지 못했습니다"))?;
        let url = address(self.base(), EVIDENCE_PATH);
        read(&self.send("POST", &url, Vec::new(), Some(body)).await?)
    }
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
