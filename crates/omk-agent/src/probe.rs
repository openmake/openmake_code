//! 로컬 서버가 알려 주는 컨텍스트 크기 뽑기 — 꼴이 다르거나 값이 정수·양수가 아니면 `None`이다. 추측하지 않는다.
//!
//! 필드 이름은 공개 문서에서 보았다: Ollama <https://docs.ollama.com/api/ps>,
//! llama.cpp <https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md>,
//! LM Studio <https://lmstudio.ai/docs/developer/rest/endpoints>. LM Studio 의 `loaded_context_length` 는 그 문서에
//! 없다(`max_context_length` 만 있다) — 실제 서버로 확인할 것(P38).

use serde_json::Value;

/// 양의 정수만 — `8192.0`이나 글 `"8192"`는 아니다.
fn size(v: Option<&Value>) -> Option<usize> {
    v?.as_u64()
        .filter(|n| *n > 0)
        .and_then(|n| usize::try_from(n).ok())
}

/// `:latest` 를 뗀 이름.
fn bare(name: &str) -> &str {
    name.strip_suffix(":latest").unwrap_or(name)
}

/// Ollama `GET /api/ps` — 지금 올라온 모델의 실제 크기. 이름은 `:latest` 를 뗀 것끼리 견준다.
pub(crate) fn context_from_ollama_ps(body: &Value, model: &str) -> Option<usize> {
    body.get("models")?
        .as_array()?
        .iter()
        .find(|m| {
            ["name", "model"].iter().any(|k| {
                m.get(*k)
                    .and_then(Value::as_str)
                    .is_some_and(|n| bare(n) == bare(model))
            })
        })
        .and_then(|m| size(m.get("context_length")))
}

/// llama.cpp `GET /props` — 서버가 연 크기.
pub(crate) fn context_from_llamacpp_props(body: &Value) -> Option<usize> {
    size(body.get("default_generation_settings")?.get("n_ctx"))
}

/// LM Studio `GET /api/v0/models` — 올라와 있으면 그 크기, 아니면 모델의 최대.
/// `loaded_context_length` 가 있는데 0이거나 수가 아니면 최대값으로 넘어가지 않는다.
pub(crate) fn context_from_lmstudio_models(body: &Value, model: &str) -> Option<usize> {
    let m = body
        .get("data")?
        .as_array()?
        .iter()
        .find(|m| m.get("id").and_then(Value::as_str) == Some(model))?;
    match m.get("loaded_context_length") {
        None | Some(Value::Null) => size(m.get("max_context_length")),
        loaded => size(loaded),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use serde_json::json;

    use super::*;

    type Case = (Value, Option<usize>);

    #[test]
    fn ollama_ps_gives_the_loaded_size() {
        let body = json!({"models":[{"name":"qwen3:30b","model":"qwen3:30b","size":21000000000u64,"context_length":8192}]});
        assert_eq!(context_from_ollama_ps(&body, "qwen3:30b"), Some(8192));
        assert_eq!(context_from_ollama_ps(&body, "other"), None);
        let latest = json!({"models":[{"name":"qwen3:latest","context_length":4096}]});
        assert_eq!(context_from_ollama_ps(&latest, "qwen3"), Some(4096));
        assert_eq!(context_from_ollama_ps(&latest, "qwen3:latest"), Some(4096));
        let bare_body = json!({"models":[{"model":"qwen3","context_length":4096}]});
        assert_eq!(
            context_from_ollama_ps(&bare_body, "qwen3:latest"),
            Some(4096)
        );
        let bad: [Case; 5] = [
            (json!({"models":[]}), None),
            (
                json!({"models":[{"name":"qwen3","context_length":"8192"}]}),
                None,
            ),
            (
                json!({"models":[{"name":"qwen3","context_length":8192.0}]}),
                None,
            ),
            (
                json!({"models":[{"name":"qwen3","context_length":0}]}),
                None,
            ),
            (json!({"models":{}}), None),
        ];
        for (body, want) in bad {
            assert_eq!(context_from_ollama_ps(&body, "qwen3"), want, "{body}");
        }
    }

    #[test]
    fn llamacpp_props_gives_the_open_size() {
        let body = json!({"default_generation_settings":{"n_ctx":16384},"total_slots":1});
        assert_eq!(context_from_llamacpp_props(&body), Some(16384));
        let bad: [Case; 5] = [
            (json!({}), None),
            (json!({"default_generation_settings":{}}), None),
            (
                json!({"default_generation_settings":{"n_ctx":"16384"}}),
                None,
            ),
            (
                json!({"default_generation_settings":{"n_ctx":16384.0}}),
                None,
            ),
            (json!({"default_generation_settings":{"n_ctx":0}}), None),
        ];
        for (body, want) in bad {
            assert_eq!(context_from_llamacpp_props(&body), want, "{body}");
        }
    }

    #[test]
    fn lmstudio_models_prefers_the_loaded_size() {
        let body = json!({"data":[{"id":"qwen3-30b","state":"loaded","max_context_length":32768,"loaded_context_length":8192}]});
        assert_eq!(context_from_lmstudio_models(&body, "qwen3-30b"), Some(8192));
        assert_eq!(context_from_lmstudio_models(&body, "other"), None);
        let unloaded = json!({"data":[{"id":"qwen3-30b","state":"not-loaded","max_context_length":32768,"loaded_context_length":null}]});
        assert_eq!(
            context_from_lmstudio_models(&unloaded, "qwen3-30b"),
            Some(32768)
        );
        let absent = json!({"data":[{"id":"qwen3-30b","max_context_length":32768}]});
        assert_eq!(
            context_from_lmstudio_models(&absent, "qwen3-30b"),
            Some(32768)
        );
        let bad: [Case; 6] = [
            (json!({"data":[]}), None),
            (
                json!({"data":[{"id":"qwen3-30b","max_context_length":32768,"loaded_context_length":0}]}),
                None,
            ),
            (
                json!({"data":[{"id":"qwen3-30b","max_context_length":32768,"loaded_context_length":"8192"}]}),
                None,
            ),
            (
                json!({"data":[{"id":"qwen3-30b","max_context_length":"32768"}]}),
                None,
            ),
            (
                json!({"data":[{"id":"qwen3-30b","max_context_length":0}]}),
                None,
            ),
            (json!({"data":{}}), None),
        ];
        for (body, want) in bad {
            assert_eq!(
                context_from_lmstudio_models(&body, "qwen3-30b"),
                want,
                "{body}"
            );
        }
    }
}
