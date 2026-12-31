//! chat completions 요청·응답 — 스트리밍과 비스트리밍을 같은 [`Completion`] 으로 모은다.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use omk_api::{ApiError, OpenAiClient, OpenAiResponse};
use serde_json::{Value, json};

use crate::ending::ending;
use crate::leftover::may_answer;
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
    /// 서버가 준 `finish_reason`(`stop`·`tool_calls`·`length`). 여럿이면 마지막 것이다.
    pub finish_reason: Option<String>,
    /// 준 까닭 모두와 온 것의 꼴로 정한다.
    pub whole: Whole,
    /// 서버가 센 토큰 수(보낸 것 + 답) — 주지 않았으면 0.
    pub used_tokens: u64,
    /// 답 말고 생각 글이 왔다(`reasoning_content`·`reasoning`).
    pub thought: bool,
}

/// 한 질문에서 부른 모델이 모두 말을 끝까지 했나 — 하위 에이전트와 요약까지 한 벌을 함께 쓴다. 가장 믿지 못할 것이 남는다.
#[derive(Debug, Default)]
pub struct Tally(Mutex<Option<Whole>>);

impl Tally {
    fn add(&self, whole: Whole) {
        let mut worst = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *worst = (*worst).max(Some(whole));
    }

    /// 부른 적이 없으면 모른다.
    pub(crate) fn worst(&self) -> Whole {
        let worst = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        worst.unwrap_or_default()
    }
}

/// 모델이 말을 끝까지 했나 — 다른 화면에 답을 줄지에만 쓴다. 뒤의 것일수록 믿지 못하고, 겹치면 뒤의 것이 이긴다.
/// 온전하다는 것은 [`Building::done`] 만 정한다.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Whole {
    Yes,
    /// 온전하다고 확인하지 못했다.
    #[default]
    Unknown,
    /// 길이 상한이나 서버의 거르기에 도중에 끊겼다.
    Cut,
}

impl Completion {
    /// 답도 부르기도 없으면 그 까닭 — 모르면 `None`.
    pub fn why_empty(&self) -> Option<&'static str> {
        match self.finish_reason.as_deref() {
            Some("content_filter") => Some("서버가 답을 걸러 냈습니다(content_filter)"),
            Some("function_call") => {
                Some("서버가 옛 꼴(function_call)로 도구를 불러 쓰지 못합니다")
            }
            _ if self.thought => Some("모델이 생각만 보내고 답은 보내지 않았습니다"),
            _ => None,
        }
    }
}

/// 모으는 중인 턴. 서버마다 조각의 꼴이 다르다 — openmake_llm 은 `index` 없이 전부를 한 조각에 싣고, 여러 부르기에 같은 `index` 를 주거나
/// 조각마다 새 `id` 를 주는 서버도 있다.
#[derive(Default)]
struct Building {
    done: Completion,
    indexes: Vec<Option<u64>>,
    /// 끝난 까닭들 가운데 가장 믿지 못할 것. 아직 듣지 못했으면 없다.
    ended: Option<Whole>,
    /// 끝났다고 했다 — 어느 칸으로든.
    over: bool,
    /// 도구를 부르며 끝났다고 했다.
    to_call: bool,
    /// 답의 글을 싣는 칸이 왔다. 글이 비었어도 온 것이다.
    has_text: bool,
}

impl Building {
    /// `finish_reason` 을 더한다. 앞의 것을 덮지 않는다 — `length` 뒤에 `stop` 을 또 보내는 서버가 있다. 온전하다는 말은 이 칸의 이 둘뿐이고,
    /// 어떻게 끊겼는지는 [`Building::judge`] 가 듣는다.
    fn end(&mut self, reason: &Value) {
        match reason.as_str() {
            None if reason.is_null() => {}
            Some("") => {}
            Some("stop" | "tool_calls") => self.worsen(Whole::Yes),
            _ => self.worsen(Whole::Unknown),
        }
    }

    /// 응답 하나에서 답으로 읽지 않는 것을 본다 — 버린 것이 답일 수 있는지, 끝에 대해 무엇을 말하는지.
    fn judge(&mut self, raw: &[u8], v: &Value, said: &str) {
        if may_answer(raw, v, said) {
            self.worsen(Whole::Unknown);
        }
        let e = ending(v, said);
        // 다른 칸이 잘 끝났다고 해도 `finish_reason` 을 대신하지 않는다.
        if e.whole != Whole::Yes {
            self.worsen(e.whole);
        }
        self.over |= e.over;
        self.to_call |= e.to_call;
    }

    fn worsen(&mut self, whole: Whole) {
        self.ended = Some(self.ended.map_or(whole, |e| e.max(whole)));
    }

    /// 스트림의 `delta` 를 더한다. 새 글을 돌려준다. `over` 는 앞 조각까지에서 끝났다고 했는지다.
    fn add(&mut self, delta: &Value, over: bool) -> String {
        let more = delta["tool_calls"]
            .as_array()
            .is_some_and(|c| !c.is_empty());
        let text = self.add_parts(delta);
        // 끝났다고 한 뒤에 또 왔다 — 그 끝은 여기까지의 것이 아니다.
        if over && (more || !text.is_empty()) {
            self.worsen(Whole::Unknown);
        }
        text
    }

    fn add_parts(&mut self, delta: &Value) -> String {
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
    fn whole(&mut self, message: &Value) -> String {
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            self.add_call(call, None);
        }
        self.add_text(message)
    }

    fn add_text(&mut self, part: &Value) -> String {
        if !is_text(&part["content"]) {
            self.worsen(Whole::Unknown);
        }
        self.has_text |= !part["content"].is_null();
        let mut text = written(&part["content"]);
        // 거절하는 글을 따로 주는 서버가 있다.
        text.push_str(part["refusal"].as_str().unwrap_or(""));
        self.done.text.push_str(&text);
        let thoughts = ["reasoning_content", "reasoning"];
        let thought = |k: &&str| !part[*k].as_str().unwrap_or("").is_empty();
        self.done.thought |= thoughts.iter().any(thought);
        text
    }

    /// 다 온 것 — 인자를 비워 보내는 서버가 있다. 인자가 없는 도구를 부른 것이다(필요한 인자가 있으면 돌지 않는다).
    ///
    /// 갖출 것이 빠져 뒤에서 지어 채울 부르기(`id`, 이름, 인자)는 온전하지 않다. 글도 부르기도 오지 않은 답도 그렇다.
    fn done(mut self, direct: bool) -> Completion {
        let calls = &self.done.tool_calls;
        let mut ids = HashSet::new();
        // 겹친 `id` 는 새로 준다.
        let sound = calls.iter().all(|c| {
            !c.id.is_empty() && ids.insert(&c.id) && !c.name.is_empty() && given(c, direct)
        });
        let none = calls.is_empty() && (self.to_call || !self.has_text);
        if !sound || none {
            self.worsen(Whole::Unknown);
        }
        for c in &mut self.done.tool_calls {
            if c.arguments.trim().is_empty() {
                c.arguments = "{}".to_owned();
            }
        }
        self.done.whole = self.ended.unwrap_or_default();
        self.done
    }

    /// 앞 조각에서 다 온 부르기를 그대로 다시 보낸 것인가 — 두 번 돌리지 않는다.
    fn sent_again(&self, call: &Value, before: usize) -> bool {
        let id = call["id"].as_str().filter(|id| !id.is_empty());
        let (name, whole) = parts(call);
        let index = call["index"].as_u64();
        let whole = object(&whole);
        // 자리(`index`)가 다르면 일부러 두 번 부른 것이다. 빈칸이나 열쇠의 차례만 다른 것은 같은 것이다.
        let same = |(c, at): (&ToolCall, &Option<u64>)| {
            Some(c.id.as_str()) == id
                && c.name == name
                && (index.is_none() || at.is_none() || *at == index)
                && whole.is_some()
                && object(&c.arguments) == whole
        };
        let calls = self.done.tool_calls[..before].iter();
        calls.zip(&self.indexes).any(same)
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
        // 반만 온 인자는 이어질 것이 남았다 — 조각마다 `id` 를 새로 짓는 서버가 있다.
        let half = !slot.arguments.trim().is_empty() && !is_object(&slot.arguments);
        let new = !name.is_empty()
            && !slot.name.is_empty()
            && (at >= before
                || name != slot.name
                || (!half && !id.is_empty() && !slot.id.is_empty() && id != slot.id)
                || (!more.trim().is_empty() && is_object(&slot.arguments)));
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
        slot.arguments.push_str(&more);
    }
}

/// 온전한 인자가 왔나. `direct` 가 거짓이면 OpenMake 서버다 — 길이 상한에 잘린 인자를 `{}` 로 바꾸고 `tool_calls` 로 끝났다고 하므로, 빈
/// 인자는 잘린 것일 수 있다.
fn given(call: &ToolCall, direct: bool) -> bool {
    object(&call.arguments).is_some_and(|v| direct || v.as_object().is_some_and(|o| !o.is_empty()))
}

/// 조각의 이름과 인자. 인자를 글이 아니라 JSON 그대로 주는 서버가 있다.
fn parts(call: &Value) -> (&str, String) {
    let f = &call["function"];
    let arguments = match &f["arguments"] {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    };
    (f["name"].as_str().unwrap_or("").trim(), arguments)
}

/// `content` 의 글 — 조각의 목록(`[{"type":"text","text":…}]`)이면 글만 잇는다.
fn written(content: &Value) -> String {
    let parts = content.as_array().into_iter().flatten();
    let texts = parts.filter_map(|p| p["text"].as_str());
    content
        .as_str()
        .map_or_else(|| texts.collect(), str::to_owned)
}

/// 글로 다 옮길 수 있는 `content` 인가 — 모르는 것이 섞였으면 [`written`] 이 빠뜨린다.
fn is_text(content: &Value) -> bool {
    match content {
        Value::Null | Value::String(_) => true,
        Value::Array(parts) => parts.iter().all(|p| p["text"].is_string()),
        _ => false,
    }
}

/// 온전한 JSON 객체인가.
pub(crate) fn is_object(text: &str) -> bool {
    object(text).is_some()
}

/// 온전한 JSON 객체면 그 값.
fn object(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok().filter(Value::is_object)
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

/// 모델 서버에 닿는가 — 이미 한 요청의 결과로만 안다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// 아직 묻지 않았다.
    Unknown,
    /// 마지막 요청에 답이 왔다.
    Ok,
    /// 서버가 키를 받지 않았다(401·403).
    Refused,
    /// 붙지 못했거나, 답이 없거나, 도중에 끊겼거나, 서버가 고장을 알렸다(5xx).
    Down,
}

/// 지금의 [`Reach`] 를 읽는 손잡이.
#[derive(Debug, Clone, Default)]
pub struct Reached(Arc<AtomicU8>);

impl Reached {
    pub fn now(&self) -> Reach {
        match self.0.load(Ordering::Relaxed) {
            0 => Reach::Unknown,
            1 => Reach::Ok,
            2 => Reach::Refused,
            _ => Reach::Down,
        }
    }

    /// 요청 하나의 결과를 적는다. 보내기 전에 그만둔 것은 적지 않는다.
    fn after<T>(&self, r: Result<T, ApiError>) -> Result<T, ApiError> {
        let now = match &r {
            Err(ApiError::InvalidInput(_)) => return r,
            Err(ApiError::Authentication(_) | ApiError::Forbidden(_)) => 2,
            Err(
                ApiError::Server(_)
                | ApiError::Network
                | ApiError::Cut
                | ApiError::Timeout
                | ApiError::ConnectTimeout,
            ) => 3,
            _ => 1,
        };
        self.0.store(now, Ordering::Relaxed);
        r
    }
}

pub struct ChatClient {
    http: OpenAiClient,
    reached: Reached,
    usage_in_stream: bool,
    more: Redactor,
}

impl ChatClient {
    pub fn new(http: OpenAiClient) -> ChatClient {
        ChatClient {
            http,
            reached: Reached::default(),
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

    /// 보내는 곳의 호스트 이름.
    pub fn host(&self) -> &str {
        self.http.host()
    }

    pub fn reached(&self) -> Reached {
        self.reached.clone()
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
        let asked = async { self.http.models().await?.json().await };
        let v = self.reached.after(asked.await)?;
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
    /// 모델을 부르는 길은 이것 하나고, 답이 온전했는지를 여기서 `tally` 에 더한다.
    pub async fn complete(
        &self,
        model: &str,
        messages: &[Message],
        tools: &[Value],
        stream: bool,
        on_text: &mut (dyn FnMut(&str) + Send),
        tally: &Tally,
    ) -> Result<Completion, ApiError> {
        let asked = self.ask(model, messages, tools, stream, on_text).await;
        match &asked {
            Ok(done) => tally.add(done.whole),
            // 너무 잦다는 거절은 답이 시작되기 전에 온다. 다른 실패는 답이 오다 끊긴 것일 수 있다.
            Err(e) if e.retry_in().is_some() => {}
            Err(_) => tally.add(Whole::Unknown),
        }
        self.reached.after(asked)
    }

    async fn ask(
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
        // 답이 시작되면 바로 안다 — 끝까지 기다리지 않는다.
        let res = self
            .reached
            .after(self.http.chat_completions(&body).await)?;
        if res.is_event_stream() {
            self.read_stream(res, on_text).await
        } else {
            let raw = res.bytes().await?;
            let v: Value = serde_json::from_slice(&raw).map_err(|_| ApiError::Decode)?;
            let mut b = Building::default();
            b.judge(&raw, &v, "message");
            let choice = self.choice(&v)?.ok_or(ApiError::Decode)?;
            if !choice["message"].is_object() {
                return Err(ApiError::Decode);
            }
            let text = b.whole(&choice["message"]);
            if !text.is_empty() {
                on_text(&text);
            }
            b.done.finish_reason = choice["finish_reason"].as_str().map(str::to_owned);
            b.end(&choice["finish_reason"]);
            b.done.used_tokens = used(&v).unwrap_or(0);
            Ok(b.done(self.http.is_direct()))
        }
    }

    /// 오류를 실었으면 오류, 선택지가 없으면(사용량만 실은 조각) `None`.
    fn choice<'v>(&self, v: &'v Value) -> Result<Option<&'v Value>, ApiError> {
        let choice = v["choices"].get(0);
        // 직접 연결한 서버는 까닭을 `error` 밖에 적기도 한다.
        let said = || ["message", "detail"].iter().any(|k| v[*k].is_string());
        if v.get("error").is_some_and(|e| !e.is_null())
            || (choice.is_none() && self.http.is_direct() && said())
        {
            return Err(self.http.failure(v));
        }
        Ok(choice)
    }

    async fn read_stream(
        &self,
        mut res: OpenAiResponse,
        on_text: &mut (dyn FnMut(&str) + Send),
    ) -> Result<Completion, ApiError> {
        let mut reading = Reading::default();
        loop {
            let chunk = res.chunk().await.map_err(|e| match e {
                ApiError::Network => ApiError::Cut,
                e => e,
            })?;
            let Some(chunk) = chunk else { break };
            if self.read_chunk(&mut reading, &chunk, on_text)? {
                return self.finished(reading.b, true);
            }
        }
        self.read_end(reading, on_text)
    }

    /// 조각 하나 — `[DONE]` 까지 왔으면 참.
    fn read_chunk(
        &self,
        r: &mut Reading,
        chunk: &[u8],
        on_text: &mut (dyn FnMut(&str) + Send),
    ) -> Result<bool, ApiError> {
        let mut events = r.events.push(chunk).into_iter();
        if r.events.lost {
            r.b.worsen(Whole::Unknown);
        }
        while let Some(data) = events.next() {
            if self.read_event(&data, &mut r.b, on_text)? {
                // 끝이라고 한 뒤에 또 왔다.
                if events.next().is_some() || r.events.half() {
                    r.b.worsen(Whole::Unknown);
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn read_end(
        &self,
        mut r: Reading,
        on_text: &mut (dyn FnMut(&str) + Send),
    ) -> Result<Completion, ApiError> {
        // 끊겨서 반만 온 이벤트면 읽지 못한다 — 끝났다는 표시가 없는 것으로 본다.
        let left = r.events.rest();
        let some = left.is_some();
        let rest = left.filter(|d| d == DONE || serde_json::from_slice::<Value>(d).is_ok());
        if r.events.lost || (some && rest.is_none()) {
            r.b.worsen(Whole::Unknown);
        }
        let done = match rest {
            Some(data) => self.read_event(&data, &mut r.b, on_text)?,
            None => false,
        };
        self.finished(r.b, done)
    }

    /// 이벤트 하나를 더한다. `[DONE]` 이면 참.
    fn read_event(
        &self,
        data: &[u8],
        b: &mut Building,
        on_text: &mut (dyn FnMut(&str) + Send),
    ) -> Result<bool, ApiError> {
        if data == DONE {
            return Ok(true);
        }
        let v: Value = serde_json::from_slice(data).map_err(|_| ApiError::Decode)?;
        let over = b.over;
        b.judge(data, &v, "delta");
        let choice = self.choice(&v)?;
        if let Some(n) = used(&v) {
            b.done.used_tokens = n;
        }
        let Some(choice) = choice else {
            return Ok(false);
        };
        let text = b.add(&choice["delta"], over);
        if !text.is_empty() {
            on_text(&text);
        }
        if let Some(f) = choice["finish_reason"].as_str() {
            b.done.finish_reason = Some(f.to_owned());
        }
        b.end(&choice["finish_reason"]);
        Ok(false)
    }

    /// `finish_reason` 없이 끝난 스트림은 도중에 끊긴 것이다 — 반쪽 답이나 반쪽 도구 인자를 온전한 것으로 넘기지 않는다. 직접 연결한 서버에는
    /// 그것을 주지 않는 것이 있어, `[DONE]`(`done`)까지 왔고 온 것이 온전하면 받는다.
    fn finished(&self, b: Building, done: bool) -> Result<Completion, ApiError> {
        let calls = &b.done.tool_calls;
        let whole = (!b.done.text.is_empty() || !calls.is_empty())
            && calls.iter().all(|c| is_object(&c.arguments));
        if b.done.finish_reason.is_some() || (done && whole && self.http.is_direct()) {
            Ok(b.done(self.http.is_direct()))
        } else {
            Err(ApiError::Cut)
        }
    }
}

/// 읽는 중인 스트림.
#[derive(Default)]
struct Reading {
    events: Events,
    b: Building,
}

/// 스트림의 끝을 알리는 글.
const DONE: &[u8] = b"[DONE]";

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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::time::Duration;

    use omk_api::{ApiError, ApiKey, OpenAiClient, RequestLimits};

    use serde_json::{Value, json};

    use super::{ChatClient, Completion, Reach, Reached, Reading};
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

    /// 화면에 보일 이름이다 — 포트와 경로, 사용자 정보는 들지 않는다.
    #[test]
    fn the_host_is_only_the_name() {
        let limits = RequestLimits {
            timeout: Duration::from_secs(1),
            body_max_bytes: 1024,
        };
        let direct = |url| OpenAiClient::direct(url, None, limits, false);
        for (url, host) in [
            ("https://api.example.com/v1", "api.example.com"),
            ("https://API.example.com:8443/SYNTH/v1", "api.example.com"),
            ("https://[2001:db8::1]:8443/v1", "[2001:db8::1]"),
        ] {
            assert_eq!(ChatClient::new(direct(url).unwrap()).host(), host);
        }
        // 이런 주소로는 붙지 않는다.
        assert!(direct("https://user:SYNTH@api.example.com/v1").is_err());
    }

    #[test]
    fn what_each_result_says_about_the_link() {
        let reached = Reached::default();
        assert_eq!(reached.now(), Reach::Unknown);
        for (e, now) in [
            (ApiError::InvalidInput("x"), Reach::Unknown),
            (ApiError::Network, Reach::Down),
            (ApiError::InvalidInput("x"), Reach::Down),
            (ApiError::Decode, Reach::Ok),
            (ApiError::Cut, Reach::Down),
            (ApiError::ResponseTooLarge, Reach::Ok),
            (ApiError::Timeout, Reach::Down),
            (ApiError::ConnectTimeout, Reach::Down),
        ] {
            let _ = reached.after(Err::<(), _>(e));
            assert_eq!(reached.now(), now);
        }
        reached.after(Ok(())).unwrap();
        assert_eq!(reached.now(), Reach::Ok);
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

    /// 씨앗이 고정된 난수(xorshift).
    struct Rand(u64);
    impl Rand {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            usize::try_from(self.0 >> 33).unwrap() % n
        }
        /// 글을 글자 사이의 아무 데서나 자른다.
        fn cut<'t>(&mut self, mut text: &'t str) -> Vec<&'t str> {
            let mut out = Vec::new();
            while !text.is_empty() {
                let n = 1 + self.below(12);
                let at = text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
                let (head, tail) = text.split_at(at);
                out.push(head);
                text = tail;
            }
            out
        }
    }

    /// 바이트를 아무 데서나 잘라 넣는다. 알린 글이 답의 글과 같은지도 본다.
    fn read(client: &ChatClient, body: &[u8], rand: &mut Rand) -> Completion {
        let (mut r, mut said, mut left) = (Reading::default(), String::new(), body);
        let mut done = false;
        while !left.is_empty() && !done {
            let (chunk, rest) = left.split_at((1 + rand.below(40)).min(left.len()));
            left = rest;
            done = client
                .read_chunk(&mut r, chunk, &mut |t| said.push_str(t))
                .unwrap();
        }
        let c = if done {
            client.finished(r.b, true).unwrap()
        } else {
            client.read_end(r, &mut |t| said.push_str(t)).unwrap()
        };
        assert_eq!(c.text, said);
        c
    }

    /// 같은 답을 바이트로도, 글과 인자의 조각으로도 어떻게 잘라도 결과가 같다.
    #[test]
    fn any_split_gives_the_same_answer() {
        let limits = RequestLimits {
            timeout: Duration::from_secs(1),
            body_max_bytes: 1024,
        };
        let http = OpenAiClient::direct("http://127.0.0.1:1/v1", None, limits, false).unwrap();
        let client = ChatClient::new(http);
        let text = "봅니다 😀 — `a\\n`\r\n\n data: [DONE] \"끝\"";
        let args = [
            json!({"path": "가/나.txt", "content": "한 줄\n\"둘\" {} 😀\u{2028}"}).to_string(),
            json!({}).to_string(),
            json!({"command": "echo '}{'; ls"}).to_string(),
        ];
        let mut rand = Rand(0x1227_2026);
        let mut want: Option<Completion> = None;
        for round in 0..400 {
            let (indexed, newline) = (round % 2 == 0, ["\n", "\r\n"][round / 2 % 2]);
            let mut deltas: Vec<Value> = rand
                .cut(text)
                .into_iter()
                .map(|t| json!({"content": t}))
                .collect();
            // 부르기마다의 조각 — `index` 가 있으면 여러 부르기의 것이 섞여 온다.
            let mut calls: Vec<Vec<Value>> = Vec::new();
            for (i, a) in args.iter().enumerate() {
                let mut pieces = vec![
                    json!({"id": format!("c{i}"), "function": {"name": format!("t{i}"), "arguments": ""}}),
                ];
                for p in rand.cut(a) {
                    pieces.push(json!({"function": {"arguments": p}}));
                }
                if indexed {
                    pieces.iter_mut().for_each(|p| p["index"] = i.into());
                }
                pieces.reverse();
                calls.push(pieces);
            }
            // 부르기는 차례로 시작한다.
            let mut open = 0;
            while calls.iter().any(|c| !c.is_empty()) {
                let next = calls.iter().position(|c| !c.is_empty()).unwrap();
                let at = match rand.below(3) {
                    0 if indexed && open < calls.len() => open,
                    1 if indexed && open > 0 => rand.below(open),
                    _ => next,
                };
                open = open.max(at + 1);
                if let Some(p) = calls[at].pop() {
                    deltas.push(json!({"tool_calls": [p]}));
                }
            }
            let mut body = String::new();
            for d in &deltas {
                let v = json!({"choices": [{"index": 0, "delta": d, "finish_reason": null}]});
                body.push_str(&format!("data: {v}{newline}{newline}"));
            }
            let end = json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}], "usage": {"total_tokens": 9}});
            body.push_str(&format!("data: {end}{newline}{newline}"));
            if rand.below(2) == 0 {
                body.push_str(&format!("data: [DONE]{newline}{newline}"));
            }
            let got = read(&client, body.as_bytes(), &mut rand);
            let first = want.get_or_insert_with(|| got.clone());
            assert_eq!(&got, first, "{round}: {body}");
        }
        let c = want.unwrap();
        assert_eq!((c.text.as_str(), c.used_tokens), (text, 9));
        let got: Vec<_> = c.tool_calls.iter().map(|c| c.arguments.clone()).collect();
        assert_eq!(got, args);
    }
}
