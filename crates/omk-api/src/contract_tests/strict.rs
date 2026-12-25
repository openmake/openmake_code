//! 보내는 값을 OpenAPI schema 로 끝까지 검사한다 — 글자 모양과 상한까지 보고, 문서에 없는 필드도 틀린 것으로 본다.
//!
//! 다른 크레이트의 시험도 `#[path]` 로 함께 쓴다(실제로 만든 증거를 계약에 대 본다). 그래서 `serde_json` 말고는 기대지 않고, 정규식은 쓰는 쪽이 준다.

use serde_json::{Value, json};

pub(crate) struct Strict<'a> {
    pub(crate) api: &'a Value,
    /// (pattern, 글) — 맞는가.
    pub(crate) matches: fn(&str, &str) -> bool,
    /// 문서에 없어도 되는 필드(`a.b[].c`).
    pub(crate) except: &'a [String],
}

const KNOWN: [&str; 17] = [
    "type",
    "enum",
    "nullable",
    "description",
    "example",
    "default",
    "pattern",
    "format",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "minItems",
    "maxItems",
    "items",
    "required",
    "properties",
];
const UUID: &str = "^[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}$";
const DATE_TIME: &str = r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?(Z|[+-]\d\d:\d\d)$";

impl Strict<'_> {
    pub(crate) fn check(&self, schema: &Value, v: &Value, path: &str) -> Result<(), String> {
        let mut schema = schema;
        while let Some(r) = schema.get("$ref").and_then(Value::as_str) {
            let to = r.strip_prefix('#').and_then(|p| self.api.pointer(p));
            schema = to.ok_or(format!("{path}: $ref 대상 없음 {r}"))?;
        }
        let bad = |why: &str| Err(format!("{path}: {why} — 값 {v}, schema {schema}"));
        // 모르는 규칙을 조용히 지나치지 않는다.
        let rules = schema.as_object().into_iter().flatten();
        if let Some((k, _)) = rules.clone().find(|(k, _)| !KNOWN.contains(&k.as_str())) {
            return bad(&format!("지원하지 않는 규칙 {k}"));
        }
        if v.is_null() && schema["nullable"] == json!(true) {
            return Ok(());
        }
        if schema["enum"].as_array().is_some_and(|e| !e.contains(v)) {
            return bad("enum 밖의 값");
        }
        let [min, max] = match v {
            Value::String(_) => ["minLength", "maxLength"],
            Value::Array(_) => ["minItems", "maxItems"],
            _ => ["minimum", "maximum"],
        };
        let within = |n: f64| {
            schema[min].as_f64().is_none_or(|m| n >= m)
                && schema[max].as_f64().is_none_or(|m| n <= m)
        };
        match (schema["type"].as_str(), v) {
            (Some("string"), Value::String(s)) => {
                let format = match schema["format"].as_str() {
                    None => None,
                    Some("uuid") => Some(UUID),
                    Some("date-time") => Some(DATE_TIME),
                    Some(f) => return bad(&format!("지원하지 않는 format {f}")),
                };
                let mut shapes = schema["pattern"].as_str().into_iter().chain(format);
                if !shapes.all(|p| (self.matches)(p, s)) || !within(s.chars().count() as f64) {
                    return bad("글의 모양이나 길이가 다르다");
                }
            }
            (Some("integer"), Value::Number(n)) if n.is_f64() => return bad("정수가 아니다"),
            (Some("integer" | "number"), Value::Number(n)) => {
                if !n.as_f64().is_some_and(within) {
                    return bad("범위 밖의 수");
                }
            }
            (Some("boolean"), Value::Bool(_)) => {}
            (Some("array"), Value::Array(a)) => {
                if !within(a.len() as f64) {
                    return bad("배열의 길이가 다르다");
                }
                for x in a {
                    self.check(&schema["items"], x, &format!("{path}[]"))?;
                }
            }
            (Some("object"), Value::Object(o)) => {
                let required = schema["required"].as_array().into_iter().flatten();
                for k in required.filter_map(Value::as_str) {
                    if !o.contains_key(k) {
                        return bad(&format!("필수 {k} 가 없다"));
                    }
                }
                for (k, x) in o {
                    let dot = if path.is_empty() { "" } else { "." };
                    let at = format!("{path}{dot}{k}");
                    match schema["properties"].get(k) {
                        Some(s) => self.check(s, x, &at)?,
                        None if self.except.contains(&at) => {}
                        None => return Err(format!("{at}: 문서에 없는 필드")),
                    }
                }
            }
            _ => return bad("type 불일치"),
        }
        Ok(())
    }
}
