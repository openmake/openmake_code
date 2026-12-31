//! 답이 어떻게 끝났는지를 말하는 칸. `finish_reason` 과 어긋나는 말을 곁에 싣는 서버가 있어 버리지 않고 듣는다.
//! 다른 화면에 답을 줄지에만 쓴다.

use serde_json::Value;

use crate::chat::Whole;
use crate::leftover::is_empty;

/// 맨 바깥, 선택지, 글 자리 어디에 있든 듣는 칸. 답의 글이 아니다.
pub(crate) const NAMES: &[&str] = &[
    "finish_reason",
    "native_finish_reason",
    "stop_reason",
    "finish_details",
    "incomplete_details",
    "content_filter_results",
    "prompt_filter_results",
    "refusal",
    "truncated",
];

/// 도구를 부르며 끝났다는 말.
const CALLED: &[&str] = &["toolcalls", "toolcall", "tooluse"];
/// 말을 다 하고 끝났다는 말 — OpenAI·Gemini 의 `stop`, OpenAI 새 API 의 `completed`, Anthropic 의 `end_turn`·`stop_sequence`,
/// Cohere 의 `COMPLETE`, 끝을 뜻하는 토큰을 만난 `eos`·`eos_token`.
const ENDED: &[&str] = &[
    "stop",
    "completed",
    "endturn",
    "stopsequence",
    "complete",
    "eos",
    "eostoken",
];
/// 길이 상한에 닿았거나 서버가 걸러 냈다는 말.
const CUT: &[&str] = &[
    "length",
    "maxtokens",
    "maxoutputtokens",
    "maxlength",
    "modellength",
    "modelcontextwindowexceeded",
    "incomplete",
    "truncated",
    "contentfilter",
    "contentfiltered",
    "guardrailintervened",
    "refusal",
    "safety",
    "recitation",
    "blocklist",
    "prohibitedcontent",
    "spii",
];

/// 응답 하나가 끝에 대해 한 말.
pub(crate) struct Ending {
    /// 들은 것 가운데 가장 믿지 못할 것. 말이 없으면 `Yes` 지만, 그것만으로 답이 온전한 것은 아니다.
    pub(crate) whole: Whole,
    /// 끝났다고 했다.
    pub(crate) over: bool,
    /// 도구를 부르며 끝났다고 했다.
    pub(crate) to_call: bool,
}

/// `said` 는 글을 읽는 칸이다(스트림이면 `delta`, 아니면 `message`).
pub(crate) fn ending(v: &Value, said: &str) -> Ending {
    let choice = &v["choices"][0];
    let mut e = Ending {
        whole: Whole::Yes,
        over: false,
        to_call: false,
    };
    for place in [v, choice, &choice[said]] {
        for name in NAMES {
            let v = &place[*name];
            if !is_empty(v) {
                e.whole = e.whole.max(e.hear(name, v));
            }
        }
    }
    e
}

impl Ending {
    fn hear(&mut self, name: &str, v: &Value) -> Whole {
        match name {
            "content_filter_results" | "prompt_filter_results" => filtered(v),
            // 거절하는 글은 답에 이어 붙는다. 앞의 답이 어디서 멎었는지 모른다.
            "refusal" => Whole::Unknown,
            "truncated" => cut_if(v),
            // vLLM 은 멈추게 한 토큰의 번호를 적는다.
            "stop_reason" if v.is_u64() => {
                self.over = true;
                Whole::Yes
            }
            "finish_details" if v.is_object() => {
                let known = ["type", "stop", "stop_tokens"];
                let more = |(k, v): (&String, &Value)| !known.contains(&k.as_str()) && !is_empty(v);
                let more = v.as_object().is_some_and(|m| m.iter().any(more));
                let whole = self.word(&v["type"]);
                if more {
                    whole.max(Whole::Unknown)
                } else {
                    whole
                }
            }
            // 이것이 있다는 것부터가 다 하지 못했다는 말이다.
            "incomplete_details" => self.word(&v["reason"]).max(Whole::Unknown),
            _ => self.word(v),
        }
    }

    /// 끝난 까닭 한 마디. 서버마다 대소문자와 띄우는 글자가 다르다.
    fn word(&mut self, v: &Value) -> Whole {
        self.over = true;
        let mut word = v.as_str().unwrap_or("").to_ascii_lowercase();
        word.retain(|c| !matches!(c, '_' | '-' | ' '));
        let word = word.as_str();
        self.to_call |= CALLED.contains(&word);
        if CUT.contains(&word) {
            Whole::Cut
        } else if ENDED.contains(&word) || CALLED.contains(&word) {
            Whole::Yes
        } else {
            Whole::Unknown
        }
    }
}

fn cut_if(v: &Value) -> Whole {
    match v.as_bool() {
        Some(true) => Whole::Cut,
        Some(false) => Whole::Yes,
        None => Whole::Unknown,
    }
}

/// 걸러내기의 결과. 등급이 어떻든 `filtered` 가 거짓이면 걸러내지 않은 것이다. 그 말이 없으면 `safe` 만 믿는다.
fn filtered(v: &Value) -> Whole {
    let Value::Object(m) = v else {
        return match v {
            _ if is_empty(v) => Whole::Yes,
            Value::Array(a) => a.iter().map(filtered).max().unwrap_or(Whole::Yes),
            _ => Whole::Unknown,
        };
    };
    let told = m.get("filtered").filter(|f| !f.is_null());
    let each = m.iter().map(|(k, v)| match k.as_str() {
        "filtered" if !v.is_null() => cut_if(v),
        "error" if !is_empty(v) => Whole::Unknown,
        "prompt_index" => Whole::Yes,
        "severity" if v == "safe" => Whole::Yes,
        "detected" if v == false => Whole::Yes,
        _ if told.is_some() && !v.is_object() && !v.is_array() => Whole::Yes,
        _ => filtered(v),
    });
    each.max().unwrap_or(Whole::Yes)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::ending;
    use crate::chat::Whole::{self, Cut, Unknown, Yes};

    fn heard(name: &str, v: &Value) -> [(Whole, bool, bool); 3] {
        let one = json!({name: v});
        [
            one.clone(),
            json!({"choices": [one]}),
            json!({"choices": [{"delta": one}]}),
        ]
        .map(|v| {
            let e = ending(&v, "delta");
            (e.whole, e.over, e.to_call)
        })
    }

    #[test]
    fn a_reason_is_known_or_not() {
        for (word, want, to_call) in [
            ("stop", Yes, false),
            ("STOP", Yes, false),
            ("completed", Yes, false),
            ("COMPLETE", Yes, false),
            ("end_turn", Yes, false),
            ("stop_sequence", Yes, false),
            ("eos", Yes, false),
            ("eos_token", Yes, false),
            ("tool_calls", Yes, true),
            ("TOOL_CALL", Yes, true),
            ("tool_use", Yes, true),
            ("length", Cut, false),
            ("max_tokens", Cut, false),
            ("MAX_TOKENS", Cut, false),
            ("maxTokens", Cut, false),
            ("max_output_tokens", Cut, false),
            ("max-length", Cut, false),
            ("model_length", Cut, false),
            ("model_context_window_exceeded", Cut, false),
            ("incomplete", Cut, false),
            ("truncated", Cut, false),
            ("content_filter", Cut, false),
            ("content_filtered", Cut, false),
            ("guardrail_intervened", Cut, false),
            ("refusal", Cut, false),
            ("SAFETY", Cut, false),
            ("RECITATION", Cut, false),
            ("BLOCKLIST", Cut, false),
            ("PROHIBITED_CONTENT", Cut, false),
            ("SPII", Cut, false),
            ("function_call", Unknown, false),
            ("error", Unknown, false),
            ("stopped", Unknown, false),
            ("모르는 말", Unknown, false),
        ] {
            for name in ["finish_reason", "native_finish_reason", "stop_reason"] {
                let want = [(want, true, to_call); 3];
                assert_eq!(heard(name, &json!(word)), want, "{name} {word}");
            }
            let details = json!({"type": word, "stop_tokens": [7], "stop": "x"});
            let want = [(want, true, to_call); 3];
            assert_eq!(heard("finish_details", &details), want, "{word}");
        }
    }

    #[test]
    fn what_tells_of_the_end_is_heard_wherever_it_is() {
        for (name, v, want, over) in [
            ("native_finish_reason", json!(1), Unknown, true),
            ("native_finish_reason", json!(["stop"]), Unknown, true),
            ("stop_reason", json!(128_009), Yes, true),
            ("stop_reason", json!(-1), Unknown, true),
            ("stop_reason", json!("</s>"), Unknown, true),
            ("finish_details", json!("max_tokens"), Cut, true),
            ("finish_details", json!({"stop": "x"}), Unknown, true),
            (
                "finish_details",
                json!({"type": "stop", "more": true}),
                Unknown,
                true,
            ),
            (
                "incomplete_details",
                json!({"reason": "max_output_tokens"}),
                Cut,
                true,
            ),
            (
                "incomplete_details",
                json!({"reason": "stop"}),
                Unknown,
                true,
            ),
            ("incomplete_details", json!({"more": 1}), Unknown, true),
            ("incomplete_details", json!("x"), Unknown, true),
            ("refusal", json!("싫다"), Unknown, false),
            ("truncated", json!(true), Cut, false),
            ("truncated", json!(false), Yes, false),
            ("truncated", json!(1), Unknown, false),
        ] {
            assert_eq!(heard(name, &v), [(want, over, false); 3], "{name} {v}");
        }
        for name in super::NAMES {
            for v in [json!(null), json!(""), json!([]), json!({"a": null})] {
                assert_eq!(heard(name, &v), [(Yes, false, false); 3], "{name} {v}");
            }
        }
    }

    #[test]
    fn a_filter_is_let_go_only_when_it_took_nothing() {
        for (v, want) in [
            (json!({"hate": {"filtered": false, "severity": "low"}}), Yes),
            (json!({"hate": {"severity": "safe"}}), Yes),
            (
                json!({"jailbreak": {"filtered": false, "detected": true}}),
                Yes,
            ),
            (json!({"jailbreak": {"detected": false}}), Yes),
            (
                json!([{"prompt_index": 0, "content_filter_results": {"hate": {"filtered": false}}}]),
                Yes,
            ),
            (
                json!({"lists": {"filtered": false, "details": [{"filtered": false, "id": "a"}]}}),
                Yes,
            ),
            (
                json!({"a": {"filtered": false}, "b": {"filtered": true}}),
                Cut,
            ),
            (
                json!([{"content_filter_results": {"a": {"filtered": true}}}]),
                Cut,
            ),
            (
                json!({"lists": {"filtered": false, "details": [{"filtered": true}]}}),
                Cut,
            ),
            (json!({"filtered": true}), Cut),
            (json!({"hate": {"filtered": "yes"}}), Unknown),
            (json!({"hate": {"severity": "high"}}), Unknown),
            (
                json!({"hate": {"filtered": null, "severity": "low"}}),
                Unknown,
            ),
            (json!({"jailbreak": {"detected": true}}), Unknown),
            (json!({"hate": true}), Unknown),
            (json!({"error": {"code": "x"}}), Unknown),
            (json!({"hate": {"filtered": false, "error": "x"}}), Unknown),
            (json!("safe"), Unknown),
        ] {
            for name in ["content_filter_results", "prompt_filter_results"] {
                assert_eq!(heard(name, &v), [(want, false, false); 3], "{name} {v}");
            }
        }
    }
}
