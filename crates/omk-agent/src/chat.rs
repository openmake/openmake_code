//! chat completions 요청·응답 — 스트리밍과 비스트리밍을 같은 [`Completion`] 으로 모은다.

use std::time::Duration;

use omk_api::{ApiError, OpenAiClient, OpenAiResponse};
use serde_json::{Value, json};

use crate::probe::{
    context_from_llamacpp_props, context_from_lmstudio_models, context_from_ollama_ps,
};
use crate::redact::Redactor;
use crate::sse::Events;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// 모델이 준 JSON 글 — 해석하지 않은 원문이다.
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    System(String),
    User(String),
    Assistant {
        text: String,
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        call_id: String,
        content: String,
    },
}

impl Message {
    fn to_json(&self) -> Value {
        match self {
            Message::System(t) => json!({"role": "system", "content": t}),
            Message::User(t) => json!({"role": "user", "content": t}),
            Message::Assistant { text, tool_calls } => {
                let mut m = json!({"role": "assistant", "content": text});
                if !tool_calls.is_empty() {
                    m["tool_calls"] = tool_calls
                        .iter()
                        .map(|c| {
                            json!({
                                "id": c.id,
                                "type": "function",
                                "function": {"name": c.name, "arguments": c.arguments},
                            })
                        })
                        .collect();
                }
                m
            }
            Message::Tool { call_id, content } => {
                json!({"role": "tool", "tool_call_id": call_id, "content": content})
            }
        }
    }
}

/// 모델의 한 턴.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Completion {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    /// 서버가 준 `finish_reason`(`stop`·`tool_calls`·`length`).
    pub finish_reason: Option<String>,
    /// 서버가 센 토큰 수(보낸 것 + 답) — 주지 않았으면 0.
    pub used_tokens: u64,
}

/// 모으는 중인 턴. 서버마다 조각의 꼴이 다르다 — openmake_llm 은 `index` 없이 전부를 한 조각에 싣고, 여러 부르기에 같은 `index` 를 주거나
/// 조각마다 새 `id` 를 주는 서버도 있다.
#[derive(Default)]
struct Building {
    done: Completion,
    indexes: Vec<Option<u64>>,
}

impl Building {
    /// 스트림의 `delta` 를 더한다. 새 글을 돌려준다.
    fn add<'v>(&mut self, delta: &'v Value) -> &'v str {
        // 한 조각에 이름이 있는 것이 여럿이면 서로 다른 부르기다.
        let before = self.done.tool_calls.len();
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            if !self.sent_again(call, before) {
                let at = self.place(call, before);
                self.add_call(call, at);
            }
        }
        self.add_text(delta)
    }

    /// 스트림이 아닌 답의 `message` — 항목마다 다른 부르기다.
    fn whole<'v>(&mut self, message: &'v Value) -> &'v str {
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            self.add_call(call, None);
        }
        self.add_text(message)
    }

    fn add_text<'v>(&mut self, part: &'v Value) -> &'v str {
        let text = part["content"].as_str().unwrap_or("");
        self.done.text.push_str(text);
        text
    }

    /// 앞 조각에서 다 온 부르기를 그대로 다시 보낸 것인가 — 두 번 돌리지 않는다.
    fn sent_again(&self, call: &Value, before: usize) -> bool {
        let id = call["id"].as_str().filter(|id| !id.is_empty());
        let (name, whole) = parts(call);
        let same = |c: &ToolCall| {
            Some(c.id.as_str()) == id && c.name == name && c.arguments == whole && is_object(whole)
        };
        self.done.tool_calls[..before].iter().any(same)
    }

    /// 이 조각이 이어지는 부르기의 자리, 새 부르기면 `None`. 둘을 하나로 합치면 앞의 이름에 뒤의 인자가 붙어 틀린 도구가 돈다.
    fn place(&self, call: &Value, before: usize) -> Option<usize> {
        let calls = &self.done.tool_calls;
        let id = call["id"].as_str().unwrap_or("");
        let index = call["index"].as_u64();
        let at = if index.is_some() {
            self.indexes.iter().rposition(|i| *i == index)?
        } else {
            let same = calls.iter().rposition(|c| !id.is_empty() && c.id == id);
            same.or(calls.len().checked_sub(1))?
        };
        let (name, more) = parts(call);
        let slot = &calls[at];
        let new = !name.is_empty()
            && !slot.name.is_empty()
            && (at >= before
                || name != slot.name
                || (!id.is_empty() && !slot.id.is_empty() && id != slot.id)
                || (!more.is_empty() && is_object(&slot.arguments)));
        (!new).then_some(at)
    }

    fn add_call(&mut self, call: &Value, at: Option<usize>) {
        let calls = &mut self.done.tool_calls;
        let at = at.unwrap_or_else(|| {
            self.indexes.push(call["index"].as_u64());
            calls.push(ToolCall {
                id: String::new(),
                name: String::new(),
                arguments: String::new(),
            });
            calls.len() - 1
        });
        let slot = &mut calls[at];
        if slot.id.is_empty() {
            slot.id.push_str(call["id"].as_str().unwrap_or(""));
        }
        let (name, more) = parts(call);
        if slot.name.is_empty() {
            slot.name.push_str(name);
        }
        slot.arguments.push_str(more);
    }
}

/// 조각의 이름과 인자.
fn parts(call: &Value) -> (&str, &str) {
    let f = &call["function"];
    let text = |k: &str| f[k].as_str().unwrap_or("");
    (text("name"), text("arguments"))
}

/// 온전한 JSON 객체인가.
pub(crate) fn is_object(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok_and(|v| v.is_object())
}

/// 서버가 자체 운영 모델에 적는 `owned_by`. 외부 provider 의 모델에는 provider id(`openrouter` 등)가 온다.
const OWN: &str = "openmake";
/// 자체 운영 모델을 가리키는 fullId 접두어 — 서버 `openai-compat.routes.ts` 의 해석과 같다.
const OWN_PREFIX: &str = "local-llm";

/// 컨텍스트 크기를 묻는 요청 하나의 상한 — 이 PC 의 서버라 곧 답한다.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// 모델 목록의 항목 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub owned_by: Option<String>,
    /// 컨텍스트 크기(토큰) — openmake_llm 은 아는 모델에만 준다(`context_length`). 다른 호환 서버의 이름까지 셋을 읽는다.
    pub context_tokens: Option<usize>,
}

impl Model {
    /// 자체 운영 모델인가 — 값이 없거나 모르는 값이면 아니다.
    pub fn is_own(&self) -> bool {
        self.owned_by.as_deref() == Some(OWN)
    }
}

const CONTEXT_FIELDS: [&str; 3] = ["context_length", "context_window", "max_model_len"];

/// 목록에서 이 id 의 모델 — 자체 운영 모델은 fullId(`local-llm:<id>`)로도 찾는다.
pub fn find_model<'m>(models: &'m [Model], id: &str) -> Option<&'m Model> {
    let own = id
        .strip_prefix(OWN_PREFIX)
        .and_then(|r| r.strip_prefix(':'));
    models
        .iter()
        .find(|m| m.id == id || (m.is_own() && Some(m.id.as_str()) == own))
}

/// 이 모델로 보낸 글이 나가는 외부 provider — 자체 운영 모델이면 `None`. 접두어(`provider:`)가 없으면 서버가 외부로 보내지 않는다.
/// 있으면 목록으로 확인하고(자체 모델의 이름에도 콜론이 있을 수 있다), 목록에 없으면 외부로 본다.
pub fn external_provider(models: &[Model], id: &str) -> Option<String> {
    let (provider, _) = id.split_once(':')?;
    let own = provider == OWN_PREFIX || find_model(models, id).is_some_and(Model::is_own);
    (!own).then(|| provider.to_owned())
}

pub struct ChatClient {
    http: OpenAiClient,
    usage_in_stream: bool,
    more: Redactor,
}

impl ChatClient {
    pub fn new(http: OpenAiClient) -> ChatClient {
        ChatClient {
            http,
            usage_in_stream: true,
            more: Redactor::default(),
        }
    }

    /// 직접 연결의 스트림에서 사용량을 달라고 할지 — 부르지 않으면 켜진 것이다.
    /// OpenMake 방언에서는 켜도 본문에 아무것도 더하지 않는다.
    pub fn usage_in_stream(mut self, on: bool) -> ChatClient {
        self.usage_in_stream = on;
        self
    }

    /// API 키 말고도 가릴 값을 더한다.
    pub fn redacting(mut self, more: Redactor) -> ChatClient {
        self.more = more;
        self
    }

    pub fn is_direct(&self) -> bool {
        self.http.is_direct()
    }

    /// 직접 연결한 서버가 이 PC 에 있는가(루프백).
    pub fn is_local(&self) -> bool {
        self.http.is_direct() && self.http.is_loopback()
    }

    /// 이 PC 의 서버에 지금의 컨텍스트 크기를 묻는다. 서버 종류마다 자리가 달라 차례로 묻고 먼저 답한 것을 쓴다 — 실패한 것은 넘어간다.
    /// 이 PC 의 서버가 아니면 아무것도 보내지 않는다.
    pub async fn local_context(&self, model: &str) -> Option<usize> {
        type Read = fn(&Value, &str) -> Option<usize>;
        const ASKED: [(&[&str], Read); 3] = [
            (&["api", "ps"], context_from_ollama_ps),
            (&["props"], |body, _| context_from_llamacpp_props(body)),
            (&["api", "v0", "models"], context_from_lmstudio_models),
        ];
        if !self.is_local() {
            return None;
        }
        for (path, read) in ASKED {
            let asked = async { self.http.probe(path).await?.json().await };
            if let Ok(Ok(body)) = tokio::time::timeout(PROBE_TIMEOUT, asked).await
                && let Some(n) = read(&body, model)
            {
                return Some(n);
            }
        }
        None
    }

    /// 글에 든 API 키를 가린다. 목록(긴 것부터)이 먼저다 — 이 연결의 키가 다른 키의 앞부분이면, 먼저 지울 때 긴 키의 뒤가 남는다.
    pub(crate) fn redact(&self, text: &str) -> String {
        self.http.redact(&self.more.hide(text))
    }

    /// 쓸 수 있는 모델 — 서버가 준 순서.
    pub async fn models(&self) -> Result<Vec<Model>, ApiError> {
        let v = self.http.models().await?.json().await?;
        let list = v["data"].as_array().ok_or(ApiError::Decode)?;
        Ok(list
            .iter()
            .filter_map(|m| {
                Some(Model {
                    id: m["id"].as_str()?.to_owned(),
                    owned_by: m["owned_by"].as_str().map(str::to_owned),
                    context_tokens: CONTEXT_FIELDS
                        .iter()
                        .find_map(|k| m[*k].as_u64().filter(|n| *n > 0))
                        .and_then(|n| n.try_into().ok()),
                })
            })
            .collect())
    }

    /// 한 턴. `on_text` 는 글이 오는 대로 받는다(비스트리밍이면 한 번). `tools` 가 비면 도구 없이 부른다.
    pub async fn complete(
        &self,
        model: &str,
        messages: &[Message],
        tools: &[Value],
        stream: bool,
        on_text: &mut (dyn FnMut(&str) + Send),
    ) -> Result<Completion, ApiError> {
        let messages: Vec<Value> = messages.iter().map(Message::to_json).collect();
        let mut body = json!({"model": model, "messages": messages, "stream": stream});
        if stream && self.usage_in_stream && self.http.is_direct() {
            body["stream_options"] = json!({"include_usage": true});
        }
        if !tools.is_empty() {
            body["tools"] = tools.into();
            body["tool_choice"] = "auto".into();
        }
        let res = self.http.chat_completions(&body).await?;
        if res.is_event_stream() {
            self.read_stream(res, on_text).await
        } else {
            let v = res.json().await?;
            let mut b = Building::default();
            let choice = self.choice(&v)?.ok_or(ApiError::Decode)?;
            if !choice["message"].is_object() {
                return Err(ApiError::Decode);
            }
            let text = b.whole(&choice["message"]);
            if !text.is_empty() {
                on_text(text);
            }
            b.done.finish_reason = choice["finish_reason"].as_str().map(str::to_owned);
            b.done.used_tokens = used(&v).unwrap_or(0);
            Ok(b.done)
        }
    }

    /// `error` 가 있으면 오류, 선택지가 없으면(사용량만 실은 조각) `None`.
    fn choice<'v>(&self, v: &'v Value) -> Result<Option<&'v Value>, ApiError> {
        if v.get("error").is_some_and(|e| !e.is_null()) {
            return Err(self.http.failure(v));
        }
        Ok(v["choices"].get(0))
    }

    async fn read_stream(
        &self,
        mut res: OpenAiResponse,
        on_text: &mut (dyn FnMut(&str) + Send),
    ) -> Result<Completion, ApiError> {
        let mut events = Events::default();
        let mut b = Building::default();
        while let Some(chunk) = res.chunk().await? {
            for data in events.push(&chunk) {
                if data == b"[DONE]" {
                    return finished(b);
                }
                let v: Value = serde_json::from_slice(&data).map_err(|_| ApiError::Decode)?;
                let choice = self.choice(&v)?;
                if let Some(n) = used(&v) {
                    b.done.used_tokens = n;
                }
                let Some(choice) = choice else {
                    continue;
                };
                let text = b.add(&choice["delta"]);
                if !text.is_empty() {
                    on_text(text);
                }
                if let Some(f) = choice["finish_reason"].as_str() {
                    b.done.finish_reason = Some(f.to_owned());
                }
            }
        }
        finished(b)
    }
}

/// `usage` 의 합계 — 없으면 `None`.
fn used(v: &Value) -> Option<u64> {
    let u = &v["usage"];
    let sum = || {
        u["prompt_tokens"]
            .as_u64()?
            .checked_add(u["completion_tokens"].as_u64()?)
    };
    u["total_tokens"].as_u64().or_else(sum)
}

/// `finish_reason` 없이 끝난 스트림은 도중에 끊긴 것이다 — 반쪽 답이나 반쪽 도구 인자를 온전한 것으로 넘기지 않는다.
fn finished(b: Building) -> Result<Completion, ApiError> {
    if b.done.finish_reason.is_none() {
        return Err(ApiError::Network);
    }
    Ok(b.done)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::time::Duration;

    use omk_api::{ApiKey, OpenAiClient, RequestLimits};

    use super::ChatClient;
    use crate::redact::Redactor;

    #[test]
    fn only_a_direct_loopback_server_is_local() {
        let limits = RequestLimits {
            timeout: Duration::from_secs(1),
            body_max_bytes: 1024,
        };
        for (url, local) in [
            ("http://127.0.0.1:11434/v1", true),
            ("http://localhost:1234/v1", true),
            ("http://[::1]:8080/v1", true),
            ("https://api.example.com/v1", false),
            ("https://localhost.example.com/v1", false),
        ] {
            let http = OpenAiClient::direct(url, None, limits, false).unwrap();
            assert_eq!(ChatClient::new(http).is_local(), local, "{url}");
        }
        let key = ApiKey::new("omk_test_SYNTH").unwrap();
        let openmake = OpenAiClient::new("http://127.0.0.1:1", key, limits, false).unwrap();
        assert!(!ChatClient::new(openmake).is_local());
    }

    #[test]
    fn a_key_that_starts_another_key_leaves_no_tail() {
        let limits = RequestLimits {
            timeout: Duration::from_secs(1),
            body_max_bytes: 1024,
        };
        let key = "omk_test_SYNTH";
        let http = OpenAiClient::direct(
            "https://api.example.com/v1",
            Some(ApiKey::new(key).unwrap()),
            limits,
            false,
        )
        .unwrap();
        let longer = format!("{key}_TAIL");
        let client = ChatClient::new(http).redacting(Redactor::new([longer.clone()]));
        assert_eq!(
            client.redact(&format!("{longer} {key}")),
            "[REDACTED] [REDACTED]"
        );
    }
}
