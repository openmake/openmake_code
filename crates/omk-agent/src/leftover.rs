//! 답을 읽으며 버린 것 — 답일 수 없다는 까닭을 대지 못하면 그 답이 온전하다고 하지 않는다. 읽는 법은 바꾸지 않는다.

use std::collections::HashSet;

use serde_json::Value;

/// 맨 바깥에서 답이 아닌 칸 — 응답의 이름표와 셈, 길이를 숨기는 채움(`obfuscation`). `choices` 와 `error` 는 따로 읽는다.
const TOP: &[&str] = &[
    "choices",
    "error",
    "id",
    "object",
    "created",
    "model",
    "provider",
    "system_fingerprint",
    "service_tier",
    "usage",
    "x_groq",
    "obfuscation",
    "prompt_filter_results",
];
/// 선택지에서 답이 아닌 칸 — 끝난 까닭과 걸러내기의 등급.
const CHOICE: &[&str] = &[
    "index",
    "finish_reason",
    "native_finish_reason",
    "stop_reason",
    "content_filter_results",
];
/// 글을 싣는 자리의 아는 칸 — 앞의 셋은 읽고, 나머지는 말한 이와 생각이다.
const SAID: &[&str] = &[
    "content",
    "refusal",
    "tool_calls",
    "role",
    "reasoning_content",
    "reasoning",
    "reasoning_details",
];
const CALL: &[&str] = &["id", "index", "type", "function"];
const FUNCTION: &[&str] = &["name", "arguments"];
const TEXT: &[&str] = &["type", "text"];

/// 응답 하나(`raw` 를 읽은 것이 `v`)에서 읽지 않은 것이 답일 수 있나. `said` 는 글을 읽은 칸이다(스트림이면 `delta`, 아니면 `message`).
pub(crate) fn may_answer(raw: &[u8], v: &Value, said: &str) -> bool {
    let choices = &v["choices"];
    let choice = &choices[0];
    let part = &choice[said];
    let calls = &part["tool_calls"];
    let odd_call = |c: &Value| {
        let f = &c["function"];
        odd(c, CALL) || odd(f, FUNCTION) || !is_said(&f["name"])
    };
    named_twice(raw)
        || odd(v, TOP)
        || !is_list(choices)
        || items(choices).len() > 1
        || odd(choice, &[CHOICE, &[said]].concat())
        // 둘째 선택지의 글이 첫째의 것에 섞인다.
        || !(choice["index"].is_null() || choice["index"] == 0)
        || odd(part, SAID)
        || !is_said(&part["refusal"])
        || items(&part["content"]).iter().any(|p| odd(p, TEXT))
        || !is_list(calls)
        || items(calls).iter().any(odd_call)
}

/// 객체가 아니거나, 모르는 칸에 글이 있다. 수와 참·거짓은 답의 글이 아니다.
fn odd(v: &Value, known: &[&str]) -> bool {
    match v {
        Value::Null => false,
        Value::Object(m) => m
            .iter()
            .any(|(k, v)| !known.contains(&k.as_str()) && has_text(v)),
        _ => true,
    }
}

fn has_text(v: &Value) -> bool {
    match v {
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => a.iter().any(has_text),
        Value::Object(m) => m.values().any(has_text),
        _ => false,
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
                json!({"id": "x", "object": "o", "created": 1, "model": "m", "provider": "p", "system_fingerprint": "f",
                    "service_tier": "default", "x_groq": {"id": "r"}, "obfuscation": "a1b2", "error": null,
                    "prompt_filter_results": [{"severity": "safe"}],
                    "timings": {"predicted_ms": 1.5}, "stats": {}, "new": [null, "", true, {"a": 0}],
                    "choices": [{"index": 0, "finish_reason": "stop", "native_finish_reason": "STOP", "stop_reason": "</s>",
                        "content_filter_results": {"hate": {"severity": "safe"}}, "logprobs": null, "token_ids": [1],
                        said: {"role": "assistant", "content": [{"type": "text", "text": "답", "annotations": []}], "refusal": null,
                            "reasoning_content": "생각", "reasoning": "생각", "reasoning_details": [{"text": "생각"}],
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
            json!({"response": "답"}),
            json!({"message": {"content": "답"}}),
            json!({"choices": {"delta": {"content": "답"}}}),
            json!({"choices": ["답"]}),
            json!({"choices": [{"delta": {"content": "답"}}, {"delta": {"content": "또"}}]}),
            json!({"choices": [{"index": 1, "delta": {"content": "답"}}]}),
            json!({"choices": [{"text": "답"}]}),
            json!({"choices": [{"message": {"content": "답"}}]}),
            json!({"choices": [{"delta": "답"}]}),
            said(json!({"artifacts": [{"content": "답"}]})),
            said(json!({"function_call": {"name": "f", "arguments": "{}"}})),
            said(json!({"refusal": ["답"]})),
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
