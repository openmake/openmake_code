//! RSI(재귀적 자기개선) — 증거 원장·평가·승격은 서버가 하고, 이 저장소는 신호를 내고 승격된 지침을 받는다. 형식은 `contracts/openapi.v1.json` 의
//! `/api/rsi/*` 이고 계약 시험(`contract_tests`)이 대조한다. 서버가 응답에 더한 필드는 읽지 않고 지나간다.

use hyper::header::{HeaderValue, IF_NONE_MATCH};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::client::ApiClient;
use crate::decode::decode;
use crate::endpoints::{Operation, Prepared, build_url};
use crate::error::ApiError;
use crate::http::RawResponse;

/// 이 저장소를 가리키는 이름.
const CLIENT: &str = "omk-code";

/// 한 번에 올리는 이벤트의 상한.
pub const BATCH_MAX: usize = 100;
/// 이 저장소의 에이전트가 지침을 받는 자리의 이름.
pub const SURFACE: &str = "code_agent";
/// `detail` 하나의 상한(bytes, JSON 글). 서버는 여기에 보낸 쪽의 이름과 버전(가장 길 때 128)을 더해 2048 까지 두고, 넘으면 통째로 버린다.
pub const DETAIL_MAX_BYTES: usize = 2048 - 128;
/// `detail.seconds` 의 상한(7일). 서버는 `ts` 에서 이만큼 뺀 때를 그 일을 시작한 때로 보고, 넘으면 이벤트를 버린다.
pub const SECONDS_MAX: u64 = 7 * 24 * 60 * 60;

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
    /// 에이전트 작업과 채팅의 것은 서버가 직접 모은다.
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
    /// 만들 때 한 번 정하는 UUID — 다시 보내도 같아 서버가 겹침을 거른다. 난수를 얻지 못했으면 없다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// ISO-8601(UTC).
    pub ts: String,
    pub signal_type: SignalType,
    pub outcome: SignalOutcome,
    pub surface: Surface,
    pub scope: Scope,
    /// 주 에이전트(`build`·`plan`)일 때만 — 계약은 다른 값을 받지 않는다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub model_id: String,
    /// 이 PC 의 세션 식별자의 해시.
    pub task_ref: String,
    /// [`DETAIL_MAX_BYTES`] 이하.
    pub detail: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct EvidenceReceipt {
    /// 받아들인 수 — 이미 있던 것도 센다. 서버가 기능을 껐거나 이 사용자의 신호를 모으지 않으면 0 이다(오류가 아니다).
    pub accepted: u64,
    /// 버린 수 — 다시 보내도 받지 않는다.
    pub dropped: u64,
    /// 이 사용자의 신호를 지금 모으는가. 사용자가 수집을 껐거나 웹에서 고지를 확인하지 않았으면 false 다 — 어느 쪽인지는 알 수 없다. 서버가 기능을
    /// 껐거나 이 필드를 모르는 옛 서버면 없다.
    #[serde(default)]
    pub collecting: Option<bool>,
}

/// 이 키의 사용자에게서 신호를 모으는가.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct Collection {
    /// 지금 모으는가 — 서버가 기능을 켰고, 사용자가 고지를 확인했고, 수집을 끄지 않았다.
    pub collecting: bool,
    /// 서버가 기능을 켰는가.
    pub active: bool,
}

/// 지침의 종류 — 모르는 것은 쓰지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuidanceKind {
    Prompt,
    ToolGuide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// 일부 사용자에게만 먼저 주는 것.
    Canary,
    Active,
}

/// 서버가 승격한 지침 하나 — 글은 믿지 않는 입력이다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuidanceItem {
    pub id: String,
    pub kind: GuidanceKind,
    pub scope: Scope,
    pub text: String,
    /// ISO-8601.
    pub expires_at: String,
    pub stage: Stage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guidance {
    /// 불투명 문자열.
    pub revision: String,
    /// 켜졌으면 가지고 있던 지침도 모두 버린다.
    pub kill_switch: bool,
    /// 읽을 수 있는 것만 — 모르는 종류나 모양은 뺀다.
    pub items: Vec<GuidanceItem>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub(crate) struct RawGuidance {
    pub(crate) revision: String,
    pub(crate) kill_switch: bool,
    /// 늘 온다. 그래도 끄라는 말은 이것이 없어도 따른다.
    #[serde(default)]
    pub(crate) items: Vec<Value>,
}

pub(crate) fn read_guidance(res: &RawResponse) -> Result<Guidance, ApiError> {
    let raw: RawGuidance = decode(res)?;
    let items = raw.items.into_iter();
    Ok(Guidance {
        revision: raw.revision,
        kill_switch: raw.kill_switch,
        items: items
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect(),
    })
}

pub(crate) fn req_send_evidence(client_version: &str, events: &[EvidenceEvent]) -> Prepared {
    Prepared::new(Operation::SendEvidence).body(json!({
        "client": CLIENT, "client_version": client_version, "events": events,
    }))
}

pub(crate) fn req_get_collection() -> Prepared {
    Prepared::new(Operation::GetCollection)
}

/// 빈 항목 하나 — 서버는 항목을 하나씩 검사해 모양이 틀린 것을 버린다.
pub(crate) fn req_ask_collecting(client_version: &str) -> Prepared {
    Prepared::new(Operation::SendEvidence).body(json!({
        "client": CLIENT, "client_version": client_version, "events": [{}],
    }))
}

pub(crate) fn req_get_guidance(agent: &str, model: &str) -> Prepared {
    Prepared::new(Operation::GetGuidance)
        .query("client", Some(CLIENT))
        .query("surface", Some(SURFACE))
        .query("agent", Some(agent))
        .query("model", Some(model))
}

impl ApiClient {
    /// 증거를 올린다 — [`BATCH_MAX`] 개까지. 다시 보내지 않는다. 404·501 은 서버에 이 기능이 없다는 뜻이다.
    pub async fn send_evidence(
        &self,
        client_version: &str,
        events: &[EvidenceEvent],
    ) -> Result<EvidenceReceipt, ApiError> {
        if events.is_empty() || events.len() > BATCH_MAX {
            return Err(ApiError::InvalidInput("증거의 수가 올바르지 않습니다"));
        }
        self.call(req_send_evidence(client_version, events)).await
    }

    /// 이 사용자의 신호를 지금 모으는지 묻는다. API 키를 받지 않는 옛 서버는 401 이다 — [`ApiClient::ask_collecting`] 으로 묻는다.
    pub async fn collection(&self) -> Result<Collection, ApiError> {
        self.call(req_get_collection()).await
    }

    /// 증거를 보내는 길로, 이벤트는 싣지 않고 묻는다. 답의 `collecting` 만 본다. 빈 묶음은 400 이라, 서버가 버릴 빈 항목 하나를 보낸다.
    pub async fn ask_collecting(&self, client_version: &str) -> Result<EvidenceReceipt, ApiError> {
        self.call(req_ask_collecting(client_version)).await
    }

    /// 이 에이전트와 모델에 줄 지침을 받는다. `model` 은 증거의 `model_id` 와 같은 꼴로 가린 것, `known` 은 가지고 있는 `revision` — 그대로면 `None` 이다.
    pub async fn guidance(
        &self,
        agent: &str,
        model: &str,
        known: Option<&str>,
    ) -> Result<Option<Guidance>, ApiError> {
        let p = req_get_guidance(agent, model);
        let url = build_url(self.base(), &p)?;
        let tag = known.and_then(|r| HeaderValue::from_str(&format!("\"{r}\"")).ok());
        let headers = tag.map(|t| (IF_NONE_MATCH, t)).into_iter().collect();
        match self.send(p.op.method().as_str(), &url, headers, None).await {
            Err(e) if e.status() == Some(304) && known.is_some() => Ok(None),
            r => read_guidance(&r?).map(Some),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use serde_json::{Value, json};

    use super::{CLIENT, DETAIL_MAX_BYTES, EvidenceEvent};

    /// 서버는 `detail` 에 보낸 쪽의 이름과 버전을 더한 뒤 2048 을 넘으면 통째로 버린다.
    #[test]
    fn the_largest_detail_still_fits_after_the_server_adds_to_it() {
        let empty = json!({"x": ""}).to_string().len();
        let mut detail = json!({"x": "a".repeat(DETAIL_MAX_BYTES - empty)});
        assert_eq!(detail.to_string().len(), DETAIL_MAX_BYTES);
        detail["client"] = CLIENT.into();
        // 계약이 받는 가장 긴 버전.
        detail["client_version"] = "9".repeat(64).into();
        assert!(detail.to_string().len() <= 2048);
    }

    #[test]
    fn an_event_has_the_shape_of_the_contract() {
        let v = json!({
            "id": "00000000-0000-4000-8000-000000000000",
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
