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

/// 걸러내기의 결과.
const RESULTS: &[&str] = &["content_filter_results", "prompt_filter_results"];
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
            // 속이 `null` 뿐인 객체는 말이 없는 것이 아니다 — 있어야 할 말이 빠졌다.
            if !is_blank(v) {
                e.whole = e.whole.max(e.hear(name, v));
            }
        }
    }
    e
}

impl Ending {
    fn hear(&mut self, name: &str, v: &Value) -> Whole {
        match name {
            _ if RESULTS.contains(&name) => filtered(name, v),
            // 거절하는 글은 답에 이어 붙는다. 앞의 답이 어디서 멎었는지 모른다.
            "refusal" => Whole::Unknown,
            "truncated" => cut_if(v),
            // vLLM 은 멈추게 한 토큰의 번호를 적는다.
            "stop_reason" if v.is_u64() => {
                self.over = true;
                Whole::Yes
            }
            "finish_details" if v.is_object() => {
                let known = |(k, v): (&String, &Value)| match k.as_str() {
                    "type" => true,
                    // 멈추게 한 글이나 토큰.
                    "stop" => v.is_string(),
                    "stop_tokens" => v.as_array().is_some_and(|a| a.iter().all(Value::is_u64)),
                    _ => false,
                };
                let more = |(k, v)| !is_empty(v) && !known((k, v));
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

/// 말이 없다. 속은 보지 않는다.
fn is_blank(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.is_empty(),
        _ => false,
    }
}

/// 걸러내기의 결과를 칸마다 본다. 걸러내지 않았다고 아는 칸만 지나가고, 하나가 괜찮다고 해서 곁의 것을 믿지 않는다. 갈래에
/// 판정이 하나도 없으면 모르는 것이다.
fn filtered(name: &str, v: &Value) -> Whole {
    let worst = |all: &mut dyn Iterator<Item = Whole>| all.max().unwrap_or(Whole::Yes);
    match (name, v) {
        (_, Value::Null) => Whole::Yes,
        ("filtered" | "detected" | "truncated" | "blocked", Value::Bool(true)) => Whole::Cut,
        ("filtered" | "detected", Value::Bool(false)) => Whole::Yes,
        ("severity", Value::String(s)) if s.eq_ignore_ascii_case("safe") => Whole::Yes,
        // 몇째 글의 것인지.
        ("prompt_index", v) if v.is_u64() => Whole::Yes,
        ("filtered" | "detected" | "truncated" | "blocked" | "severity" | "prompt_index", _) => {
            Whole::Unknown
        }
        _ if !RESULTS.contains(&name) && is_empty(v) && v.is_object() => Whole::Unknown,
        _ if is_blank(v) => Whole::Yes,
        // 갈래 하나, 또는 갈래들.
        (_, Value::Object(m)) => worst(&mut m.iter().map(|(k, v)| filtered(k, v))),
        (_, Value::Array(a)) => {
            let all = worst(&mut a.iter().map(|v| filtered(name, v)));
            // 목록인 것은 `prompt_filter_results` 뿐이다.
            if name == "prompt_filter_results" {
                all
            } else {
                all.max(Whole::Unknown)
            }
        }
        _ => Whole::Unknown,
    }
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
                "finish_details",
                json!({"type": "stop", "stop": {"truncated": true}}),
                Unknown,
                true,
            ),
            (
                "finish_details",
                json!({"type": "stop", "stop_tokens": [7, "x"]}),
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
            // 칸은 왔는데 있어야 할 말이 없다.
            ("native_finish_reason", json!({"a": null}), Unknown, true),
            ("finish_details", json!({"type": null}), Unknown, true),
            ("incomplete_details", json!({"reason": null}), Unknown, true),
            ("refusal", json!([null]), Unknown, false),
            ("truncated", json!({"a": null}), Unknown, false),
        ] {
            assert_eq!(heard(name, &v), [(want, over, false); 3], "{name} {v}");
        }
        for name in super::NAMES {
            for v in [json!(null), json!(""), json!([]), json!({})] {
                assert_eq!(heard(name, &v), [(Yes, false, false); 3], "{name} {v}");
            }
        }
    }

    #[test]
    fn a_filter_is_let_go_only_when_it_took_nothing() {
        for (v, want) in [
            (
                json!({"hate": {"filtered": false, "severity": "safe"}}),
                Yes,
            ),
            (json!({"hate": {"severity": "Safe"}}), Yes),
            (
                json!({"jailbreak": {"filtered": false, "detected": false}}),
                Yes,
            ),
            (json!({"filtered": false, "hate": null, "lists": []}), Yes),
            (json!({"hate": {"filtered": null, "severity": "safe"}}), Yes),
            (json!({"hate": {}}), Unknown),
            (json!({"hate": {"filtered": null}}), Unknown),
            (
                json!({"hate": {"filtered": false}, "violence": {"severity": null}}),
                Unknown,
            ),
            (json!({"hate": {"filtered": ""}}), Unknown),
            (
                json!({"a": {"filtered": false}, "b": {"filtered": true}}),
                Cut,
            ),
            (json!({"filtered": true}), Cut),
            // 하나가 괜찮다고 해서 곁의 것을 믿지 않는다.
            (json!({"filtered": false, "truncated": true}), Cut),
            (json!({"filtered": false, "blocked": true}), Cut),
            (json!({"hate": {"filtered": false, "truncated": true}}), Cut),
            (json!({"hate": {"filtered": false, "detected": true}}), Cut),
            (
                json!({"hate": {"filtered": false, "severity": "low"}}),
                Unknown,
            ),
            (json!({"hate": {"filtered": false, "error": "x"}}), Unknown),
            (
                json!({"hate": {"filtered": false, "partial": true}}),
                Unknown,
            ),
            (json!({"hate": {"filtered": false, "left": 3}}), Unknown),
            (json!({"filtered": false, "truncated": false}), Unknown),
            (json!({"filtered": false, "blocked": false}), Unknown),
            (json!({"filtered": false, "note": "x"}), Unknown),
            (json!({"hate": {"filtered": "no"}}), Unknown),
            (json!({"hate": {"filtered": {"filtered": false}}}), Unknown),
            (json!({"hate": {"severity": {"filtered": false}}}), Unknown),
            (json!({"hate": {"severity": "high"}}), Unknown),
            (json!({"hate": {"prompt_index": "x"}}), Unknown),
            (json!({"hate": false}), Unknown),
            (json!({"error": {"code": "x"}}), Unknown),
            (
                json!({"lists": {"details": [{"filtered": false}]}}),
                Unknown,
            ),
            (json!({"lists": {"details": [{"filtered": true}]}}), Cut),
            (json!("safe"), Unknown),
        ] {
            for name in ["content_filter_results", "prompt_filter_results"] {
                assert_eq!(heard(name, &v), [(want, false, false); 3], "{name} {v}");
            }
        }
        // 물은 글마다의 결과는 목록으로 온다.
        let hate = |on: bool| json!({"hate": {"filtered": on, "severity": "safe"}});
        for (on, want) in [(false, Yes), (true, Cut)] {
            let each = json!([{"prompt_index": 0, "content_filter_results": hate(on)}]);
            let name = "prompt_filter_results";
            assert_eq!(heard(name, &each), [(want, false, false); 3], "{each}");
            let name = "content_filter_results";
            let want = want.max(Unknown);
            assert_eq!(heard(name, &each), [(want, false, false); 3], "{each}");
        }
        let none = json!([{"prompt_index": 0, "content_filter_results": {}}]);
        let name = "prompt_filter_results";
        assert_eq!(heard(name, &none), [(Yes, false, false); 3]);
    }
}
