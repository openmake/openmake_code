//! 프로토콜 판. 근거는 README "프로토콜 판".
//!
//! `2026-07-28` 부터는 핸드셰이크·세션·`ping` 이 없고 요청마다 `_meta` 에 판을 싣는다("현재 판"). 그 전은 `initialize` 로 판을 맞춘다("옛 판").

use serde_json::{Map, Value, json};

use crate::error::McpError;
use crate::limits::short;

pub(crate) const MODERN: &str = "2026-07-28";
/// 아는 옛 판 — 새 것부터. 이 밖의 판을 답하는 서버에는 붙지 않는다.
pub(crate) const LEGACY: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// 이 판부터 `MCP-Protocol-Version` 헤더를 싣는다(판 글자는 날짜라 글자 순서가 곧 시간 순서다).
const VERSION_HEADER_SINCE: &str = "2025-06-18";

pub(crate) const UNSUPPORTED_VERSION: i64 = -32022;
/// 현재 판만 쓰는 오류 — 이것을 답하면 옛 서버가 아니다(HeaderMismatch·MissingRequiredClientCapability).
pub(crate) const MODERN_ONLY_ERRORS: &[i64] = &[-32020, -32021];

/// 정해진 판과 서버가 도구를 내는지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Session {
    pub(crate) version: &'static str,
    pub(crate) has_tools: bool,
}

impl Session {
    pub(crate) fn modern(&self) -> bool {
        is_modern(self.version)
    }
}

pub(crate) fn is_modern(version: &str) -> bool {
    version == MODERN
}

pub(crate) fn sends_version_header(version: &str) -> bool {
    version >= VERSION_HEADER_SINCE
}

fn client_info() -> Value {
    json!({"name": "openmake-code", "version": env!("CARGO_PKG_VERSION")})
}

/// 현재 판의 요청마다 싣는 `_meta`. 능력은 비워 둔다 — 서버가 사용자 입력이나 모델 호출을 되묻지 않게 한다.
pub(crate) fn add_meta(params: &mut Map<String, Value>) {
    params.insert(
        "_meta".to_owned(),
        json!({
            "io.modelcontextprotocol/protocolVersion": MODERN,
            "io.modelcontextprotocol/clientInfo": client_info(),
            "io.modelcontextprotocol/clientCapabilities": {},
        }),
    );
}

pub(crate) fn initialize_params(version: &str) -> Map<String, Value> {
    let mut p = Map::new();
    p.insert("protocolVersion".to_owned(), version.into());
    p.insert("capabilities".to_owned(), json!({}));
    p.insert("clientInfo".to_owned(), client_info());
    p
}

fn strings(list: &Value) -> Option<Vec<&str>> {
    Some(list.as_array()?.iter().filter_map(Value::as_str).collect())
}

fn mismatch(offered: &[&str]) -> McpError {
    McpError::VersionMismatch(offered.iter().take(8).map(|v| short(v)).collect())
}

pub(crate) enum Era {
    Modern(Session),
    /// `initialize` 에 댈 판.
    Legacy(&'static str),
}

fn newest_legacy(offered: &[&str]) -> Result<Era, McpError> {
    LEGACY
        .iter()
        .find(|v| offered.contains(*v))
        .map(|v| Era::Legacy(v))
        .ok_or_else(|| mismatch(offered))
}

/// `server/discover` 결과. `supportedVersions` 가 없으면 이 메서드를 모르는 서버로 본다.
pub(crate) fn from_discover(result: &Value) -> Result<Era, McpError> {
    let Some(offered) = strings(&result["supportedVersions"]) else {
        return Ok(Era::Legacy(LEGACY[0]));
    };
    if offered.contains(&MODERN) {
        return Ok(Era::Modern(Session {
            version: MODERN,
            has_tools: result["capabilities"]["tools"].is_object(),
        }));
    }
    newest_legacy(&offered)
}

/// `UnsupportedProtocolVersion` 의 `data.supported` — 거절된 현재 판은 다시 고르지 않는다.
pub(crate) fn from_unsupported(data: &Value) -> Result<Era, McpError> {
    newest_legacy(&strings(&data["supported"]).unwrap_or_default())
}

pub(crate) fn from_initialize(result: &Value) -> Result<Session, McpError> {
    let Some(answered) = result["protocolVersion"].as_str() else {
        return Err(McpError::Protocol("initialize 결과에 판이 없습니다"));
    };
    let version = LEGACY
        .iter()
        .find(|v| **v == answered)
        .ok_or_else(|| mismatch(&[answered]))?;
    Ok(Session {
        version,
        has_tools: result["capabilities"]["tools"].is_object(),
    })
}

/// 결과의 `resultType` — 없으면(옛 판) 끝난 결과다. 모르는 값은 규격대로 틀린 응답으로 본다.
pub(crate) fn completed(result: Value) -> Result<Value, McpError> {
    if !result.is_object() {
        return Err(McpError::Protocol("결과가 객체가 아닙니다"));
    }
    match result.get("resultType") {
        None => Ok(result),
        Some(t) if t == "complete" => Ok(result),
        Some(t) if t == "input_required" => Err(McpError::InputRequired),
        Some(_) => Err(McpError::Protocol("모르는 결과 종류입니다")),
    }
}
