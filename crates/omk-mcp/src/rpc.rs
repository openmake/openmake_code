//! JSON-RPC 2.0 메시지. 받은 것은 신뢰하지 않는다 — 모르는 꼴은 오류로 낸다.

use serde_json::{Map, Value, json};

use crate::error::McpError;
use crate::limits::short;

pub(crate) const METHOD_NOT_FOUND: i64 = -32601;

/// 요청 하나에 대한 실패 — 판을 정할 때는 서버의 오류 코드와 HTTP 세션 끝을 따로 보아야 한다.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Failure {
    Rpc {
        code: i64,
        message: String,
        data: Value,
    },
    /// 서버가 `Mcp-Session-Id` 를 더는 모른다(HTTP 404).
    SessionGone,
    Other(McpError),
}

impl From<McpError> for Failure {
    fn from(e: McpError) -> Failure {
        Failure::Other(e)
    }
}

impl From<Failure> for McpError {
    fn from(f: Failure) -> McpError {
        match f {
            Failure::Rpc { code, message, .. } => McpError::Rpc { code, message },
            Failure::SessionGone => McpError::Closed,
            Failure::Other(e) => e,
        }
    }
}

pub(crate) type Outcome = Result<Value, Failure>;

#[derive(Debug)]
pub(crate) enum Incoming {
    /// `id` 가 없으면 서버가 요청의 id 를 읽지 못한 오류 응답이다.
    Response {
        id: Option<u64>,
        outcome: Outcome,
    },
    Request {
        id: Value,
        method: String,
    },
    Notification,
}

/// 메시지 하나, 또는 묶음(2025-03-26 판의 batch).
pub(crate) fn parse(bytes: &[u8]) -> Result<Vec<Incoming>, McpError> {
    const BAD: McpError = McpError::Protocol("JSON-RPC 메시지가 아닙니다");
    match serde_json::from_slice(bytes) {
        Ok(Value::Array(items)) if !items.is_empty() => {
            items.into_iter().map(|v| one(v).ok_or(BAD)).collect()
        }
        Ok(v) => Ok(vec![one(v).ok_or(BAD)?]),
        Err(_) => Err(BAD),
    }
}

fn one(v: Value) -> Option<Incoming> {
    let Value::Object(mut m) = v else { return None };
    if m.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return None;
    }
    let id = m.remove("id");
    if let Some(method) = m.get("method") {
        let method = method.as_str()?.to_owned();
        return match id {
            None => Some(Incoming::Notification),
            Some(id @ (Value::String(_) | Value::Number(_))) => {
                Some(Incoming::Request { id, method })
            }
            Some(_) => None,
        };
    }
    match (m.remove("result"), m.remove("error")) {
        (Some(result), None) => Some(Incoming::Response {
            id: Some(id?.as_u64()?),
            outcome: Ok(result),
        }),
        (None, Some(Value::Object(mut e))) => {
            let id = match id {
                None | Some(Value::Null) => None,
                Some(id) => Some(id.as_u64()?),
            };
            Some(Incoming::Response {
                id,
                outcome: Err(Failure::Rpc {
                    code: e.get("code")?.as_i64()?,
                    message: short(e.get("message")?.as_str()?),
                    data: e.remove("data").unwrap_or(Value::Null),
                }),
            })
        }
        _ => None,
    }
}

pub(crate) fn request(id: u64, method: &str, params: Map<String, Value>) -> Vec<u8> {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
        .to_string()
        .into_bytes()
}

pub(crate) fn notification(method: &str, params: Map<String, Value>) -> Vec<u8> {
    let mut m = Map::new();
    m.insert("jsonrpc".to_owned(), "2.0".into());
    m.insert("method".to_owned(), method.into());
    if !params.is_empty() {
        m.insert("params".to_owned(), params.into());
    }
    Value::Object(m).to_string().into_bytes()
}

pub(crate) fn cancelled(id: u64) -> Vec<u8> {
    let mut p = Map::new();
    p.insert("requestId".to_owned(), id.into());
    notification("notifications/cancelled", p)
}

/// 서버가 보낸 요청의 답(옛 판에만 있다) — `ping` 에는 빈 결과, 나머지는 모르는 메서드 오류. 서버의 글을 되돌려 보내지 않는다.
pub(crate) fn reply(id: &Value, method: &str) -> Vec<u8> {
    let v = if method == "ping" {
        json!({"jsonrpc": "2.0", "id": id, "result": {}})
    } else {
        json!({"jsonrpc": "2.0", "id": id,
               "error": {"code": METHOD_NOT_FOUND, "message": "Method not found"}})
    };
    v.to_string().into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_shapes_outside_json_rpc() {
        for bad in [
            "",
            "hello",
            "1",
            "[]",
            "[1]",
            "{}",
            r#"{"id":1,"result":{}}"#,
            r#"{"jsonrpc":"1.0","id":1,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":1}"#,
            r#"{"jsonrpc":"2.0","result":{}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":1,"message":"x"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":"1","message":"x"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"error":"x"}"#,
            r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","method":7}"#,
        ] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn long_error_text_is_cut() {
        let long = "가".repeat(5000);
        let m = format!(r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":-1,"message":"{long}"}}}}"#);
        let got = parse(m.as_bytes()).map(|mut v| v.remove(0));
        let Ok(Incoming::Response {
            outcome: Err(Failure::Rpc { message, .. }),
            ..
        }) = got
        else {
            panic!("{got:?}")
        };
        assert!(message.len() <= 1024 && message.starts_with('가'));
    }
}
