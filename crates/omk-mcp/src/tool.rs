//! 서버가 준 도구와 결과 — 신뢰하지 않는 입력이다. 이름은 엄격히 검증하고, 글과 스키마에는 상한을 둔다.

use std::collections::HashSet;

use hyper::header::{HeaderName, HeaderValue};
use serde_json::{Map, Value};

use crate::error::McpError;
use crate::http::encode_value;
use crate::limits::{
    DESCRIPTION_MAX, QUALIFIED_NAME_MAX, SCHEMA_MAX_BYTES, SCHEMA_MAX_DEPTH, cut, short,
};

/// 이름 뒤에 붙여 잘린 것을 알린다.
const CUT_MARK: &str = "\n…(너무 길어 잘렸습니다)";

/// 검증을 마친 도구. [`Client::list_tools`](crate::Client::list_tools) 만 만든다.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    server: String,
    name: String,
    qualified: String,
    description: String,
    input_schema: Value,
    annotations: UntrustedAnnotations,
    /// HTTP 헤더로도 보내는 인자 — 스키마의 `x-mcp-header`.
    mirrored: Vec<Mirrored>,
}

#[derive(Debug, Clone, PartialEq)]
struct Mirrored {
    path: Vec<String>,
    header: HeaderName,
}

/// 서버가 **스스로 주장한** 도구의 성질. **권한 판정에 쓰지 않는다** — 파일을 지우는 도구도 `read_only_hint: true` 라고 적을 수 있다.
/// 허용·거절·확인 생략의 근거가 되는 것은 사용자의 설정과 답뿐이다. 화면에 "서버의 설명" 으로 보이는 데만 쓴다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UntrustedAnnotations {
    pub title: Option<String>,
    pub read_only_hint: Option<bool>,
    pub destructive_hint: Option<bool>,
    pub idempotent_hint: Option<bool>,
    pub open_world_hint: Option<bool>,
}

/// 목록에서 뺀 도구. `name` 은 검증하지 못한 글이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedTool {
    pub name: String,
    pub reason: &'static str,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolList {
    pub tools: Vec<Tool>,
    pub rejected: Vec<RejectedTool>,
}

/// 도구 결과 — 신뢰하지 않는 글. 그림·소리·이진 자원은 종류와 크기만 글로 적는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallResult {
    pub text: String,
    /// 도구가 실패했다고 답했다(연결·규격 오류는 [`McpError`] 다).
    pub is_error: bool,
    pub truncated: bool,
}

impl Tool {
    /// `<서버>__<도구>` — 모델에 내는 이름. 내장 도구 이름에는 `__` 가 없어 가리지 못한다.
    pub fn qualified_name(&self) -> &str {
        &self.qualified
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    /// 서버가 부르는 이름.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 신뢰하지 않는 글.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// 뿌리가 `"type": "object"` 인 JSON Schema. 안의 글(설명 등)은 신뢰하지 않는다.
    pub fn input_schema(&self) -> &Value {
        &self.input_schema
    }

    /// 권한 판정에 쓰지 않는다 — [`UntrustedAnnotations`].
    pub fn untrusted_annotations(&self) -> &UntrustedAnnotations {
        &self.annotations
    }

    pub(crate) fn mirrored_headers(
        &self,
        arguments: &Map<String, Value>,
    ) -> Result<Vec<(HeaderName, HeaderValue)>, McpError> {
        const SAFE_INTEGER: u64 = (1 << 53) - 1;
        let mut out = Vec::new();
        for m in &self.mirrored {
            let Some((first, rest)) = m.path.split_first() else {
                continue;
            };
            let value = rest
                .iter()
                .try_fold(arguments.get(first), |v, key| Some(v?.get(key)))
                .flatten();
            let text = match value {
                None | Some(Value::Null) => continue,
                Some(Value::String(s)) => s.clone(),
                Some(Value::Bool(b)) => b.to_string(),
                Some(Value::Number(n))
                    if n.as_i64().is_some_and(|i| i.unsigned_abs() <= SAFE_INTEGER) =>
                {
                    n.to_string()
                }
                Some(_) => {
                    return Err(McpError::InvalidArguments(
                        "헤더로 보낼 값은 문자열·정수·참거짓이어야 합니다",
                    ));
                }
            };
            out.push((m.header.clone(), encode_value(&text)?));
        }
        Ok(out)
    }
}

/// 한 서버의 목록을 만든다 — 같은 이름이 또 나오면 먼저 것을 둔다.
pub(crate) struct Collector<'a> {
    server: &'a str,
    /// 헤더로 인자를 보내는 전송(현재 판의 HTTP)인가.
    mirrors: bool,
    seen: HashSet<String>,
    pub(crate) list: ToolList,
}

impl<'a> Collector<'a> {
    pub(crate) fn new(server: &'a str, mirrors: bool) -> Collector<'a> {
        Collector {
            server,
            mirrors,
            seen: HashSet::new(),
            list: ToolList::default(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.list.tools.len() + self.list.rejected.len()
    }

    pub(crate) fn add(&mut self, raw: Value) {
        let name = raw["name"].as_str().map(short).unwrap_or_default();
        match self.check(raw) {
            Ok(t) => self.list.tools.push(t),
            Err(reason) => self.list.rejected.push(RejectedTool { name, reason }),
        }
    }

    fn check(&mut self, mut raw: Value) -> Result<Tool, &'static str> {
        let name = raw["name"].as_str().ok_or("이름이 없습니다")?.to_owned();
        let valid = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !valid {
            return Err("이름에 영문·숫자·_·- 밖의 글자가 있습니다");
        }
        let qualified = format!("{}__{name}", self.server);
        if qualified.len() > QUALIFIED_NAME_MAX {
            return Err("서버 이름을 붙인 이름이 너무 깁니다");
        }
        let input_schema = raw["inputSchema"].take();
        if input_schema["type"] != "object" {
            return Err("입력 스키마가 객체형이 아닙니다");
        }
        if !within_depth(&input_schema, SCHEMA_MAX_DEPTH) {
            return Err("입력 스키마가 너무 깊습니다");
        }
        if input_schema.to_string().len() > SCHEMA_MAX_BYTES {
            return Err("입력 스키마가 너무 큽니다");
        }
        let mirrored = if self.mirrors {
            mirrored(&input_schema)?
        } else {
            Vec::new()
        };
        if !self.seen.insert(name.clone()) {
            return Err("같은 이름의 도구가 이미 있습니다");
        }
        let mut description = raw["description"].as_str().unwrap_or_default().to_owned();
        if cut(&mut description, DESCRIPTION_MAX) {
            description.push_str(CUT_MARK);
        }
        let hints = &raw["annotations"];
        Ok(Tool {
            server: self.server.to_owned(),
            name,
            qualified,
            description,
            input_schema,
            annotations: UntrustedAnnotations {
                title: hints["title"].as_str().map(short),
                read_only_hint: hints["readOnlyHint"].as_bool(),
                destructive_hint: hints["destructiveHint"].as_bool(),
                idempotent_hint: hints["idempotentHint"].as_bool(),
                open_world_hint: hints["openWorldHint"].as_bool(),
            },
            mirrored,
        })
    }
}

fn within_depth(v: &Value, left: usize) -> bool {
    match v {
        Value::Array(a) => left > 0 && a.iter().all(|v| within_depth(v, left - 1)),
        Value::Object(o) => left > 0 && o.values().all(|v| within_depth(v, left - 1)),
        _ => true,
    }
}

const MIRROR_KEY: &str = "x-mcp-header";
const BAD_MIRROR: &str = "x-mcp-header 가 규격에 맞지 않습니다";

/// `x-mcp-header` 를 모은다. 규격은 하나라도 틀리면 그 도구를 빼라고 한다.
fn mirrored(schema: &Value) -> Result<Vec<Mirrored>, &'static str> {
    let mut out = Vec::new();
    walk(schema, &mut Vec::new(), &mut out)?;
    let mut names: Vec<&str> = out.iter().map(|m| m.header.as_str()).collect();
    names.sort_unstable();
    if names.windows(2).any(|w| w[0] == w[1]) {
        return Err(BAD_MIRROR);
    }
    Ok(out)
}

/// `properties` 로만 이어진 자리에서만 허용된다. 그 밖의 자리에 있으면 틀린 것이다.
fn walk(
    schema: &Value,
    path: &mut Vec<String>,
    out: &mut Vec<Mirrored>,
) -> Result<(), &'static str> {
    let Some(o) = schema.as_object() else {
        return Ok(());
    };
    for (key, v) in o {
        if key == MIRROR_KEY {
            let primitive = matches!(
                o.get("type").and_then(Value::as_str),
                Some("string" | "integer" | "boolean")
            );
            let name = v.as_str().filter(|s| !s.is_empty() && s.len() <= 64);
            let header = name
                .filter(|_| primitive && !path.is_empty())
                .and_then(|n| HeaderName::from_bytes(format!("mcp-param-{n}").as_bytes()).ok())
                .ok_or(BAD_MIRROR)?;
            out.push(Mirrored {
                path: path.clone(),
                header,
            });
        } else if let (true, Some(children)) = (key == "properties", v.as_object()) {
            for (name, child) in children {
                path.push(name.clone());
                walk(child, path, out)?;
                path.pop();
            }
        } else if mentions_mirror(v) {
            return Err(BAD_MIRROR);
        }
    }
    Ok(())
}

fn mentions_mirror(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.iter().any(mentions_mirror),
        Value::Object(o) => o.contains_key(MIRROR_KEY) || o.values().any(mentions_mirror),
        _ => false,
    }
}

impl CallResult {
    pub(crate) fn from_result(result: &Value, max: usize) -> Result<CallResult, McpError> {
        let items = match &result["content"] {
            Value::Array(a) => a.as_slice(),
            Value::Null => &[],
            _ => return Err(McpError::Protocol("도구 결과의 content 가 배열이 아닙니다")),
        };
        let mut text = String::new();
        for item in items {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&describe(item));
            if text.len() > max {
                break;
            }
        }
        // 규격은 구조화된 결과를 글로도 싣게 한다 — 글이 없을 때만 대신 쓴다.
        if items.is_empty() && !result["structuredContent"].is_null() {
            text = result["structuredContent"].to_string();
        }
        let truncated = cut(&mut text, max);
        if truncated {
            text.push_str(CUT_MARK);
        }
        Ok(CallResult {
            text,
            is_error: result["isError"].as_bool().unwrap_or(false),
            truncated,
        })
    }
}

fn describe(item: &Value) -> String {
    let str_of = |v: &Value| v.as_str().map(short).unwrap_or_default();
    let binary = |what: &str, data: &Value, mime: &Value| {
        let bytes = data.as_str().map_or(0, |d| d.len() / 4 * 3);
        format!("[{what} {} 약 {bytes}바이트 — 표시하지 않음]", str_of(mime))
    };
    match item["type"].as_str() {
        Some("text") => item["text"].as_str().unwrap_or_default().to_owned(),
        Some("image") => binary("그림", &item["data"], &item["mimeType"]),
        Some("audio") => binary("소리", &item["data"], &item["mimeType"]),
        Some("resource_link") => {
            format!("[자원 {} {}]", str_of(&item["name"]), str_of(&item["uri"]))
        }
        Some("resource") => {
            let r = &item["resource"];
            match r["text"].as_str() {
                Some(t) => format!("[자원 {}]\n{t}", str_of(&r["uri"])),
                None => binary("자원", &r["blob"], &r["mimeType"]),
            }
        }
        _ => "[모르는 종류의 결과]".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    fn collect(server: &str, tools: Vec<Value>) -> ToolList {
        let mut c = Collector::new(server, true);
        tools.into_iter().for_each(|t| c.add(t));
        c.list
    }

    fn named(name: &str) -> Value {
        json!({"name": name, "inputSchema": {"type": "object"}})
    }

    #[test]
    fn names_are_strict_and_prefixed() {
        let l = collect("srv", vec![named("read_file"), named("_x"), named("a__b")]);
        let got: Vec<&str> = l.tools.iter().map(Tool::qualified_name).collect();
        assert_eq!(got, ["srv__read_file", "srv___x", "srv__a__b"]);
        for bad in [
            "",
            "a b",
            "a.b",
            "a/b",
            "가",
            "a\u{202e}",
            "a\n",
            &"a".repeat(60),
        ] {
            let l = collect("srv", vec![named(bad)]);
            assert!(l.tools.is_empty() && l.rejected.len() == 1, "{bad:?}");
        }
        assert!(collect("srv", vec![json!({}), json!(1)]).tools.is_empty());
    }

    #[test]
    fn a_repeated_name_does_not_replace_the_first() {
        let mut second = named("x");
        second["description"] = "나중".into();
        let l = collect("s", vec![named("x"), second]);
        assert_eq!((l.tools.len(), l.rejected.len()), (1, 1));
        assert_eq!(l.tools[0].description(), "");
    }

    #[test]
    fn schema_and_description_are_capped() {
        let mut deep = json!({"type": "string"});
        for _ in 0..20 {
            deep = json!({"type": "object", "properties": {"a": deep}});
        }
        let wide = json!({"type": "object", "description": "x".repeat(70_000)});
        for schema in [
            deep,
            wide,
            json!({"type": "string"}),
            json!(null),
            json!([]),
        ] {
            let l = collect("s", vec![json!({"name": "a", "inputSchema": schema})]);
            assert!(l.tools.is_empty());
        }
        let mut t = named("a");
        t["description"] = "가".repeat(5000).into();
        let l = collect("s", vec![t]);
        let d = l.tools[0].description();
        assert!(d.len() < 4200 && d.ends_with(CUT_MARK));
    }

    fn mirror(props: Value) -> ToolList {
        collect(
            "s",
            vec![json!({"name": "a", "inputSchema": {"type": "object", "properties": props}})],
        )
    }

    #[test]
    fn mirrors_arguments_into_headers() {
        let l = mirror(json!({
            "region": {"type": "string", "x-mcp-header": "Region"},
            "opt": {"type": "object", "properties": {"n": {"type": "integer", "x-mcp-header": "N"}}},
            "dry": {"type": "boolean", "x-mcp-header": "Dry"},
        }));
        let t = &l.tools[0];
        let headers = |args: Value| {
            let mut h: Vec<String> = t
                .mirrored_headers(args.as_object().unwrap())?
                .iter()
                .map(|(k, v)| format!("{k}={}", v.to_str().unwrap()))
                .collect();
            h.sort();
            Ok::<_, McpError>(h)
        };
        assert_eq!(
            headers(json!({"region": "가\r\nX: 1", "opt": {"n": -7}, "dry": null})).unwrap(),
            ["mcp-param-n=-7", "mcp-param-region==?base64?6rCADQpYOiAx?="]
        );
        assert!(headers(json!({"opt": 1})).unwrap().is_empty());
        for bad in [
            json!({"region": ["x"]}),
            json!({"opt": {"n": 1.5}}),
            json!({"opt": {"n": 9007199254740992u64}}),
        ] {
            assert!(headers(bad).is_err());
        }
    }

    #[test]
    fn a_wrong_mirror_drops_the_tool() {
        for bad in [
            json!({"a": {"type": "string", "x-mcp-header": ""}}),
            json!({"a": {"type": "string", "x-mcp-header": "a b"}}),
            json!({"a": {"type": "string", "x-mcp-header": "a\r\nb"}}),
            json!({"a": {"type": "number", "x-mcp-header": "A"}}),
            json!({"a": {"type": "string", "x-mcp-header": 1}}),
            json!({"a": {"type": "string", "x-mcp-header": "A"}, "b": {"type": "string", "x-mcp-header": "a"}}),
            json!({"a": {"type": "array", "items": {"type": "string", "x-mcp-header": "A"}}}),
            json!({"a": {"anyOf": [{"type": "string", "x-mcp-header": "A"}]}}),
        ] {
            assert!(mirror(bad.clone()).tools.is_empty(), "{bad}");
        }
    }

    #[test]
    fn results_become_text() {
        let r = json!({"isError": true, "content": [
            {"type": "text", "text": "하나"},
            {"type": "image", "data": "AAAAAAAA", "mimeType": "image/png"},
            {"type": "resource_link", "uri": "file:///x", "name": "x"},
            {"type": "resource", "resource": {"uri": "file:///y", "text": "본문"}},
            {"type": "resource", "resource": {"uri": "file:///z", "blob": "AAAA"}},
            {"type": "new"}, 7
        ]});
        let got = CallResult::from_result(&r, 10_000).unwrap();
        assert!(got.is_error && !got.truncated);
        assert_eq!(
            got.text,
            "하나\n[그림 image/png 약 6바이트 — 표시하지 않음]\n[자원 x file:///x]\n[자원 file:///y]\n본문\n[자원  약 3바이트 — 표시하지 않음]\n[모르는 종류의 결과]\n[모르는 종류의 결과]"
        );
        let s = CallResult::from_result(&json!({"content": [], "structuredContent": {"a": 1}}), 99);
        assert_eq!(s.unwrap().text, r#"{"a":1}"#);
        let long = json!({"content": [{"type": "text", "text": "가".repeat(100)}]});
        let got = CallResult::from_result(&long, 10).unwrap();
        assert!(got.truncated && got.text == format!("가가가{CUT_MARK}"));
        assert!(CallResult::from_result(&json!({"content": "x"}), 9).is_err());
    }
}
