//! 답을 읽으며 버린 것 — 답일 수 없다는 까닭을 대지 못하면 그 답이 온전하다고 하지 않는다. 읽는 법은 바꾸지 않는다.

use std::collections::HashSet;

use serde_json::Value;

use crate::ending::NAMES;

/// 이름표 — 응답을 가리키는 글이나 수 하나, 길이를 숨기는 채움(`obfuscation`).
const LABELS: &[&str] = &[
    "id",
    "object",
    "created",
    "model",
    "provider",
    "system_fingerprint",
    "service_tier",
    "obfuscation",
];
/// 셈 — 수만 든다. 토큰의 수와 번호, 걸린 시간, 난수의 씨.
const COUNTS: &[&str] = &[
    "usage",
    "usage_breakdown",
    "timings",
    "time_info",
    "stats",
    "seed",
    "token_id",
    "token_ids",
    "prompt_token_ids",
];
/// 글을 싣는 자리의 아는 칸 — 앞의 둘은 읽고, 나머지는 말한 이와 생각이다.
const SAID: &[&str] = &[
    "content",
    "tool_calls",
    "role",
    "reasoning_content",
    "reasoning",
    "reasoning_details",
];
/// 생각의 조각 하나의 칸.
const THOUGHT: &[&str] = &[
    "type",
    "text",
    "summary",
    "data",
    "signature",
    "id",
    "format",
    "index",
];
/// 이름표 하나의 상한(바이트). 이보다 길면 이름이 아니라 글이다 — 모델의 이름이 파일의 경로인 서버가 있다.
const LABEL_MAX: usize = 512;
const CALL: &[&str] = &["id", "index", "type", "function"];
const FUNCTION: &[&str] = &["name", "arguments"];
const TEXT: &[&str] = &["type", "text"];

/// 응답 하나(`raw` 를 읽은 것이 `v`)에서 읽지 않은 것이 답이거나, 답이 덜 왔다는 말일 수 있나. `said` 는 글을 읽은 칸이다(스트림이면
/// `delta`, 아니면 `message`). 끝을 말하는 칸([`NAMES`])은 [`crate::ending`] 이 듣는다.
pub(crate) fn may_answer(raw: &[u8], v: &Value, said: &str) -> bool {
    let choices = &v["choices"];
    let choice = &choices[0];
    let part = &choice[said];
    let calls = &part["tool_calls"];
    let odd_call = |c: &Value| {
        let f = &c["function"];
        // `null` 은 부르기가 아니다.
        !c.is_object()
            || odd(c, CALL)
            || ["id", "index", "type"].iter().any(|k| !is_label(&c[*k]))
            || !(c["type"].is_null() || c["type"] == "" || c["type"] == "function")
            || odd(f, FUNCTION)
            || !is_said(&f["name"])
    };
    let odd_text = |p: &Value| odd(p, TEXT) || !(p["type"].is_null() || p["type"] == "text");
    let details = &part["reasoning_details"];
    let odd_thought = |t: &Value| {
        !t.is_object()
            || odd(t, THOUGHT)
            || THOUGHT.iter().any(|k| !is_said(&t[*k]) && !t[*k].is_u64())
    };

    let odd_place = |v: &Value, known: &[&[&str]]| {
        odd(v, &[&known.concat(), COUNTS].concat()) || COUNTS.iter().any(|k| !is_count(&v[*k]))
    };
    named_twice(raw)
        || !v.is_object()
        || odd_place(v, &[LABELS, NAMES, &["choices", "error", "x_groq"]])
        || LABELS.iter().any(|k| !is_label(&v[*k]))
        // Groq 은 답을 그친 까닭을 여기의 `error` 에 적는다.
        || odd_place(&v["x_groq"], &[&["id"]])
        || !is_label(&v["x_groq"]["id"])
        || !is_list(choices)
        || items(choices).len() > 1
        || items(choices).iter().any(|c| !c.is_object())
        || odd_place(choice, &[NAMES, &["index", said]])
        // 둘째 선택지의 글이 첫째의 것에 섞인다.
        || !(choice["index"].is_null() || choice["index"] == 0)
        || odd_place(part, &[NAMES, SAID])
        || !is_label(&part["role"])
        || !is_said(&part["reasoning_content"])
        || !is_said(&part["reasoning"])
        || !is_list(details)
        || items(details).iter().any(odd_thought)
        || items(&part["content"]).iter().any(odd_text)
        || !is_list(calls)
        || items(calls).iter().any(odd_call)
}

/// 객체가 아니거나, 모르는 칸에 값이 있다. 참·거짓이나 수 하나로도 답이 덜 왔다고 할 수 있다.
fn odd(v: &Value, known: &[&str]) -> bool {
    match v {
        Value::Null => false,
        Value::Object(m) => m
            .iter()
            .any(|(k, v)| !known.contains(&k.as_str()) && !is_empty(v)),
        _ => true,
    }
}

/// 아무 말도 없다.
pub(crate) fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.iter().all(is_empty),
        Value::Object(m) => m.values().all(is_empty),
        _ => false,
    }
}

fn is_label(v: &Value) -> bool {
    match v {
        Value::String(s) => s.len() <= LABEL_MAX,
        _ => v.is_null() || v.is_number(),
    }
}

fn is_count(v: &Value) -> bool {
    match v {
        Value::Number(_) => true,
        Value::Array(a) => a.iter().all(is_count),
        Value::Object(m) => m.iter().all(|(k, v)| match k.as_str() {
            // OpenRouter 는 쓰는 이의 키로 불렀는지를 셈에 섞어 적는다.
            "is_byok" => v.is_null() || v.is_boolean(),
            k => is_count(v) && (is_empty(v) || !NAMES.contains(&k)),
        }),
        _ => is_empty(v),
    }
}

fn is_said(v: &Value) -> bool {
    v.is_null() || v.is_string()
}

fn is_list(v: &Value) -> bool {
    v.is_null() || v.is_array()
}

fn items(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// 한 객체에 같은 이름이 두 번 있나 — 읽으면 앞의 것이 말없이 사라진다. `raw` 는 온전한 JSON 이다.
fn named_twice(raw: &[u8]) -> bool {
    let mut open: Vec<HashSet<String>> = Vec::new();
    let mut at = 0;
    while let Some(b) = raw.get(at) {
        let from = at;
        at += 1;
        match b {
            b'{' => open.push(HashSet::new()),
            b'}' => drop(open.pop()),
            b'"' => {
                while let Some(b) = raw.get(at).filter(|b| **b != b'"') {
                    at += if *b == b'\\' { 2 } else { 1 };
                }
                at += 1;
                let rest = raw.get(at..).unwrap_or_default().trim_ascii_start();
                if !rest.starts_with(b":") {
                    continue;
                }
                // `"\u0061"` 와 `"a"` 는 같은 이름이다.
                let name = raw.get(from..at).map(serde_json::from_slice::<String>);
                let (Some(Ok(name)), Some(names)) = (name, open.last_mut()) else {
                    return true;
                };
                if !names.insert(name) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{may_answer, named_twice};
    use serde_json::{Value, json};

    fn lost(v: &Value, said: &str) -> bool {
        may_answer(v.to_string().as_bytes(), v, said)
    }

    /// 답이 아닌 까닭을 아는 것과, 글이 없는 모르는 칸.
    #[test]
    fn what_cannot_be_an_answer_is_let_go() {
        let call = json!({"id": "c", "index": 0, "type": "function", "function": {"name": "f", "arguments": "{}"}});
        for said in ["delta", "message"] {
            for v in [
                json!({}),
                json!({"choices": [], "usage": {"total_tokens": 3}}),
                json!({"id": "x", "object": "o", "created": 1, "model": "m", "provider": "p", "system_fingerprint": "f".repeat(512),
                    "service_tier": "default", "x_groq": {"id": "r", "usage": {"total_tokens": 1}}, "obfuscation": "a1b2", "error": null,
                    "prompt_filter_results": [{"severity": "safe"}],
                    "timings": {"predicted_ms": 1.5}, "stats": {}, "new": [null, "", {"a": []}], "truncated": false,
                    "usage": {"total_tokens": 3, "is_byok": false, "cost_details": {"a": null, "b": [0.5]}},
                    "choices": [{"index": 0, "finish_reason": "stop", "native_finish_reason": "STOP", "stop_reason": 7,
                        "content_filter_results": {"hate": {"severity": "safe"}}, "logprobs": null, "token_ids": [1],
                        said: {"role": "assistant", "content": [{"type": "text", "text": "답", "annotations": []}], "refusal": null,
                            "reasoning_content": "생각", "reasoning": "생각", "reasoning_details": [{"type": "reasoning.text", "text": "생각", "signature": null, "index": 0}],
                            "function_call": null, "tool_calls": [call]}}]}),
            ] {
                assert!(!lost(&v, said), "{v}");
            }
        }
    }

    /// 까닭을 댈 수 없는 자리마다 하나.
    #[test]
    fn what_may_be_an_answer_is_told() {
        let said = |v: Value| json!({"choices": [{"index": 0, "delta": v}]});
        for v in [
            json!("답"),
            json!(["답"]),
            // 있어야 하는 것이 `null` 이다.
            json!(null),
            json!({"choices": [null]}),
            said(json!({"tool_calls": [null]})),
            said(json!({"tool_calls": [{"function": {"name": "f"}}, null]})),
            said(json!({"tool_calls": [{"type": "새 것", "function": {"name": "f"}}]})),
            said(json!({"reasoning_details": [null]})),
            json!({"response": "답"}),
            json!({"message": {"content": "답"}}),
            // 참·거짓과 수로도 덜 왔다고 할 수 있다.
            json!({"partial": true}),
            json!({"complete": false}),
            json!({"code": 2}),
            json!({"model": {"a": 1}}),
            json!({"usage": "답"}),
            json!({"usage": {"note": "답"}}),
            json!({"timings": {"over": true}}),
            json!({"x_groq": {"id": "r", "error": "그쳤다"}}),
            json!({"x_groq": {"id": "r", "finish_reason": "length"}}),
            json!({"x_groq": {"id": {"error": "그쳤다"}}}),
            json!({"x_groq": {"id": true}}),
            json!({"x_groq": "답"}),
            json!({"usage": {"is_byok": "답"}}),
            json!({"usage": {"is_byok": {"truncated": true}}}),
            json!({"usage": {"truncated": 1}}),
            json!({"id": "답".repeat(171)}),
            json!({"id": true}),
            said(json!({"role": {"truncated": true}})),
            said(json!({"reasoning": {"truncated": true}})),
            said(json!({"reasoning_content": ["생각"]})),
            said(json!({"reasoning_details": "생각"})),
            said(json!({"reasoning_details": [{"text": "생각", "truncated": true}]})),
            said(json!({"reasoning_details": [{"text": {"truncated": true}}]})),
            said(json!({"content": [{"type": "새 것", "text": "답"}]})),
            said(json!({"tool_calls": [{"id": {"a": 1}, "function": {"name": "f"}}]})),
            said(json!({"tool_calls": [{"type": true, "function": {"name": "f"}}]})),
            said(json!({"tool_calls": [{"index": [1], "function": {"name": "f"}}]})),
            json!({"choices": [{"token_ids": ["답"]}]}),
            json!({"choices": [{"error": {"code": 502}}]}),
            said(json!({"partial": true})),
            said(json!({"token_id": "답"})),
            json!({"choices": {"delta": {"content": "답"}}}),
            json!({"choices": ["답"]}),
            json!({"choices": [{"delta": {"content": "답"}}, {"delta": {"content": "또"}}]}),
            json!({"choices": [{"index": 1, "delta": {"content": "답"}}]}),
            json!({"choices": [{"text": "답"}]}),
            json!({"choices": [{"message": {"content": "답"}}]}),
            json!({"choices": [{"delta": "답"}]}),
            said(json!({"artifacts": [{"content": "답"}]})),
            said(json!({"function_call": {"name": "f", "arguments": "{}"}})),
            said(json!({"content": [{"type": "text", "text": "답", "more": "또"}]})),
            said(json!({"tool_calls": {"function": {"name": "f"}}})),
            said(json!({"tool_calls": ["답"]})),
            said(json!({"tool_calls": [{"id": "c", "text": "답"}]})),
            said(json!({"tool_calls": [{"function": "답"}]})),
            said(json!({"tool_calls": [{"function": {"name": ["f"]}}]})),
            said(json!({"tool_calls": [{"function": {"name": "f", "input": "답"}}]})),
        ] {
            assert!(lost(&v, "delta"), "{v}");
        }
        // 스트림이 아닌 답은 `message` 만 읽는다.
        assert!(lost(&said(json!({"content": "답"})), "message"));
    }

    #[test]
    fn a_name_given_twice_is_told() {
        for (raw, twice) in [
            (
                r#"{"a": 1, "b": {"a": 1}, "c": [{"a": "a"}, {"a": "a:"}]}"#,
                false,
            ),
            (r#"{"a": "\"a\": \\", "b": "a"}"#, false),
            (r#"["a", "a"]"#, false),
            (r#"{"a": 1, "a": 1}"#, true),
            (r#"{"a":1,"\u0061" :2}"#, true),
            (r#"{"x": [{"b": {}, "c": [{}], "b": "}"}]}"#, true),
        ] {
            serde_json::from_str::<Value>(raw).unwrap();
            assert_eq!(named_twice(raw.as_bytes()), twice, "{raw}");
        }
    }
}
