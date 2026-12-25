//! 응답 해석 — 표준 envelope(`{success, data}` / `{success:false, error:{code,message}}`)만 받는다(D-205).
//!
//! 1. 비-2xx 는 먼저 실패로 분류하고, 정상 실패 envelope 의 문자열 code/message 와 아는 까닭만 꺼낸다(나머지는 None).
//! 2. 2xx 에서 `success:false` 는 ApiFailure, `success:true` 는 `data` 필수. success 가 없는 직접 payload 는 Decode.
//! 3. serde 오류 원문·본문은 버린다.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::error::{ApiError, ServerError};
use crate::http::RawResponse;

pub(crate) fn decode<T: DeserializeOwned>(res: &RawResponse) -> Result<T, ApiError> {
    if !(200..300).contains(&res.status) {
        return Err(ApiError::from_status(server_error(res)));
    }
    let Ok(Value::Object(mut top)) = serde_json::from_slice::<Value>(&res.body) else {
        return Err(ApiError::Decode);
    };
    match top.get("success") {
        Some(Value::Bool(true)) => {}
        Some(Value::Bool(false)) => {
            return Err(ApiError::ApiFailure(failure(res, &top)));
        }
        _ => return Err(ApiError::Decode),
    }
    let data = top.remove("data").ok_or(ApiError::Decode)?;
    serde_json::from_value(data).map_err(|_| ApiError::Decode)
}

fn server_error(res: &RawResponse) -> ServerError {
    match serde_json::from_slice::<Value>(&res.body) {
        Ok(Value::Object(top)) if top.get("success") == Some(&Value::Bool(false)) => {
            failure(res, &top)
        }
        _ => ServerError::new(res.status, None, None).because(&Value::Null, res.retry_after),
    }
}

fn failure(res: &RawResponse, top: &Map<String, Value>) -> ServerError {
    let error = top.get("error").unwrap_or(&Value::Null);
    let s = |k: &str| error[k].as_str().map(str::to_owned);
    ServerError::new(res.status, s("code"), s("message")).because(error, res.retry_after)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use hyper::body::Bytes;
    use serde::Deserialize;

    use super::decode;
    use crate::error::ApiError;
    use crate::http::RawResponse;

    #[derive(Debug, Deserialize, PartialEq)]
    struct D {
        n: i64,
    }

    fn run(status: u16, body: &str) -> Result<D, ApiError> {
        decode(&RawResponse {
            status,
            retry_after: None,
            body: Bytes::from(body.to_owned()),
        })
    }

    fn kind(r: Result<D, ApiError>) -> String {
        format!("{:?}", r.unwrap_err())
    }

    #[test]
    fn success_envelope_required() {
        assert_eq!(
            run(200, r#"{"success":true,"data":{"n":1},"meta":{}}"#).unwrap(),
            D { n: 1 }
        );
        assert_eq!(kind(run(200, r#"{"n":1}"#)), "Decode");
        assert_eq!(
            kind(run(200, r#"{"success":"true","data":{"n":1}}"#)),
            "Decode"
        );
        assert_eq!(kind(run(200, r#"{"success":true}"#)), "Decode");
        assert_eq!(kind(run(200, "")), "Decode");
        assert_eq!(kind(run(200, "<html>")), "Decode");
        assert_eq!(kind(run(200, "[1]")), "Decode");
        assert_eq!(
            kind(run(200, r#"{"success":true,"data":{"n":"1"}}"#)),
            "Decode"
        );
    }

    #[test]
    fn success_false_is_api_failure() {
        let e = run(
            200,
            r#"{"success":false,"error":{"code":"X","message":"m"}}"#,
        )
        .unwrap_err();
        assert_eq!(format!("{e:?}"), "ApiFailure(status=200)");
        let s = e.server().unwrap();
        assert_eq!(
            (s.server_code(), s.server_message()),
            (Some("X"), Some("m"))
        );
    }

    #[test]
    fn non_2xx_extracts_only_standard_fields() {
        let e = run(400, r#"{"success":false,"error":{"code":"BAD_REQUEST","message":"이유","details":{"k":"v"}}}"#).unwrap_err();
        let s = e.server().unwrap();
        assert_eq!(
            (s.status(), s.server_code(), s.server_message()),
            (400, Some("BAD_REQUEST"), Some("이유"))
        );
        for body in [
            "<html>oops</html>",
            r#"{"error":{"code":"X","message":"m"}}"#,
            r#"{"success":true,"error":{"code":"X","message":"m"}}"#,
            r#"{"success":false,"error":"m"}"#,
        ] {
            let e = run(500, body).unwrap_err();
            let s = e.server().unwrap();
            assert_eq!(
                (s.status(), s.server_code(), s.server_message()),
                (500, None, None),
                "{body}"
            );
        }
        let e = run(404, r#"{"success":false,"error":{"code":1,"message":"m"}}"#).unwrap_err();
        let s = e.server().unwrap();
        assert_eq!((s.server_code(), s.server_message()), (None, Some("m")));
    }

    /// 까닭과 기다릴 초 — 아는 코드만 읽고, 시간은 본문이 머리말보다 먼저다.
    #[test]
    fn a_reason_and_its_wait_are_read_from_the_details() {
        use crate::error::Reason::{AuthRequired, QuotaExceeded, TooManyRequests};
        let ask = |error: &str, header| {
            let e = decode::<D>(&RawResponse {
                status: 429,
                retry_after: header,
                body: Bytes::from(format!(r#"{{"success":false,"error":{error}}}"#)),
            })
            .unwrap_err();
            let s = e.server().unwrap();
            assert!(!format!("{e} {e:?} {s:?}").contains("SYNTH"));
            (s.reason(), s.retry_after())
        };
        for (error, header, want) in [
            (
                r#"{"details":{"reason":"TOO_MANY_REQUESTS","retryAfter":12}}"#,
                Some(60),
                (Some(TooManyRequests), Some(12)),
            ),
            (
                r#"{"details":{"reason":"QUOTA_EXCEEDED"}}"#,
                Some(60),
                (Some(QuotaExceeded), Some(60)),
            ),
            (
                r#"{"details":{"reason":"AUTH_REQUIRED"}}"#,
                None,
                (Some(AuthRequired), None),
            ),
            // 모르는 코드는 이름도 남기지 않는다. 코드가 있으면 OpenAI 꼴로 짐작하지 않는다.
            (
                r#"{"type":"tokens","code":"rate_limit_exceeded","details":{"reason":"SYNTH_NEW"}}"#,
                None,
                (None, None),
            ),
            (
                r#"{"type":"insufficient_quota","code":"insufficient_quota"}"#,
                None,
                (Some(QuotaExceeded), None),
            ),
            // 옛 서버 — 까닭이 없다.
            (
                r#"{"code":"RATE_LIMITED","message":"x"}"#,
                Some(7),
                (None, Some(7)),
            ),
            // 꼴이 다르거나 터무니없는 값은 없는 것과 같다.
            (
                r#"{"details":{"reason":7,"retryAfter":-3}}"#,
                None,
                (None, None),
            ),
            (r#"{"details":{"retryAfter":0}}"#, None, (None, None)),
            (
                r#"{"details":{"retryAfter":99999999999}}"#,
                None,
                (None, None),
            ),
            (r#""글""#, None, (None, None)),
        ] {
            assert_eq!(ask(error, header), want, "{error}");
        }
    }

    #[test]
    fn the_wait_header_is_read_only_as_seconds() {
        use hyper::header::{HeaderMap, HeaderValue, RETRY_AFTER};
        for (value, want) in [
            ("120", Some(120)),
            ("Fri, 25 Dec 2026 00:00:00 GMT", None),
            ("-1", None),
        ] {
            let mut h = HeaderMap::new();
            h.insert(RETRY_AFTER, HeaderValue::from_static(value));
            assert_eq!(crate::http::retry_after(&h), want, "{value}");
        }
        assert_eq!(crate::http::retry_after(&HeaderMap::new()), None);
    }
}
