//! 답이 온전히 왔는지를 정하는 읽기. 책상의 읽기([`crate::chat`])는 서버마다 다른 꼴을 너그럽게 받는다. 여기서는 받은 것을 아는 꼴로만 한 번
//! 더 읽어, 모르는 칸이나 모르는 말이 하나라도 있으면 온전하다고 하지 않는다. 다른 화면에 답을 줄지에만 쓴다.
//!
//! 꼴은 OpenAI 의 chat completions 와, 거기에 OpenMake·vLLM·OpenRouter·Groq·llama.cpp 따위가 더하는 칸이다.

use std::collections::HashSet;
use std::marker::PhantomData;

use serde::Deserialize;
use serde::de::value::MapAccessDeserializer;
use serde::de::{Deserializer, Error, MapAccess, Visitor};
use serde_json::Value;

use crate::chat::{Completion, ToolCall, Whole};

/// 모으는 중인 턴 — 스트림이면 응답이 여럿이다.
#[derive(Default)]
pub(crate) struct Strict {
    /// 들은 것 가운데 가장 믿지 못할 것. 끝났다는 말을 아직 듣지 못했으면 없다.
    ended: Option<Whole>,
    /// 끝났다고 했다 — 어느 칸으로든.
    over: bool,
    /// 도구를 부르며 끝났다고 했다.
    to_call: bool,
    text: String,
    /// 답의 글을 싣는 칸이 왔다. 글이 비었어도 온 것이다.
    has_text: bool,
    /// 부르기와 그 자리(`index`).
    calls: Vec<(Option<u64>, ToolCall)>,
    /// 응답의 이름 — 스트림의 조각은 모두 한 응답의 것이어야 한다. Groq 은 요청의 이름을 따로 적는다. `created` 와 `model` 은 도중에 바꿔 적는
    /// 서버가 있어(OpenMake 도 그렇다) 보지 않는다.
    id: String,
    groq_id: String,
    /// 꼭 주어야 하는 칸이 없는 도구 — `{}` 로 부르는 것이 정상이다.
    bare: HashSet<String>,
}

impl Strict {
    /// `tools` 는 모델에 준 도구의 정의다.
    pub(crate) fn new(tools: &[Value]) -> Strict {
        let name = |t: &Value| t["function"]["name"].as_str().map(str::to_owned);
        let (bare, other): (Vec<&Value>, _) = tools.iter().partition(|t| needs_nothing(t));
        let mut bare: HashSet<String> = bare.into_iter().filter_map(name).collect();
        for name in other.into_iter().filter_map(name) {
            bare.remove(&name);
        }
        Strict {
            bare,
            ..Strict::default()
        }
    }

    pub(crate) fn worsen(&mut self, whole: Whole) {
        self.ended = Some(self.ended.map_or(whole, |e| e.max(whole)));
    }

    /// 응답 하나를 더한다. 스트림이면 글을 `delta` 에서, 아니면 `message` 에서 읽는다.
    pub(crate) fn read(&mut self, data: &[u8], stream: bool) {
        let read = serde_json::from_slice::<Object<Reply>>(data);
        if read
            .ok()
            .and_then(|Object(r)| self.add(r, stream))
            .is_none()
        {
            self.worsen(Whole::Unknown);
        }
    }

    /// 꼴은 맞아도 뜻이 맞지 않으면 `None`.
    fn add(&mut self, r: Reply, stream: bool) -> Option<()> {
        let over = self.over;
        self.hear(&r.end());
        // 다른 응답의 끝은 이 답의 끝이 아니다.
        let groq_id = r.x_groq.and_then(|Object(g)| g.id);
        if !one(&mut self.id, r.id.map(|l| l.0)) || !one(&mut self.groq_id, groq_id.map(|l| l.0)) {
            return None;
        }
        let mut choices = r.choices?;
        let Some(Object(c)) = choices.pop() else {
            // 스트림은 사용량만 실은 조각을 보낸다.
            return stream.then_some(());
        };
        self.hear(&c.end());
        // 온전하다는 말은 이 칸의 이 둘뿐이다. 다른 칸이 잘 끝났다고 해도 대신하지 않는다.
        match c.finish_reason {
            Some(Word::Said { exact: true, .. }) => self.worsen(Whole::Yes),
            Some(Word::Said { .. }) => self.worsen(Whole::Unknown),
            _ => {}
        }
        // 둘째 선택지의 글이 첫째의 것에 섞인다.
        if !choices.is_empty() || c.index.is_some_and(|i| i != 0) {
            return None;
        }
        let (said, other) = if stream {
            (c.delta, c.message)
        } else {
            (c.message, c.delta)
        };
        if other.is_some() {
            return None;
        }
        let Some(Object(said)) = said else {
            return stream.then_some(());
        };
        self.hear(&said.end());
        self.has_text |= said.content.is_some();
        let text = said.content.map_or_else(String::new, Content::text);
        let calls = said.tool_calls.unwrap_or_default();
        let thoughts = [said.reasoning, said.reasoning_content];
        let thought = thoughts.iter().flatten().any(|t| !t.is_empty())
            || said.reasoning_details.is_some_and(|d| !d.is_empty());
        // 끝났다고 한 뒤에 또 왔다 — 그 끝은 여기까지의 것이 아니다.
        if over && (thought || !text.is_empty() || !calls.is_empty()) {
            return None;
        }
        self.text.push_str(&text);
        for Object(call) in calls {
            self.add_call(call, stream)?;
        }
        Some(())
    }

    fn hear(&mut self, e: &End) {
        if e.whole != Whole::Yes {
            self.worsen(e.whole);
        }
        self.over |= e.over;
        self.to_call |= e.to_call;
    }

    /// 스트림의 조각은 같은 `index` 끼리만 잇는다. 어디에 이을지 짐작하지 않는다.
    fn add_call(&mut self, call: Call, stream: bool) -> Option<()> {
        let index = if stream { Some(call.index?) } else { None };
        let at = self.calls.iter().position(|(i, _)| stream && *i == index);
        let at = at.unwrap_or_else(|| {
            let (id, name, arguments) = Default::default();
            self.calls.push((
                index,
                ToolCall {
                    id,
                    name,
                    arguments,
                },
            ));
            self.calls.len() - 1
        });
        let (_, slot) = self.calls.get_mut(at)?;
        let Object(f) = call.function.unwrap_or_default();
        slot.arguments
            .push_str(f.arguments.as_deref().unwrap_or(""));
        (one(&mut slot.id, call.id) && one(&mut slot.name, f.name)).then_some(())
    }

    /// 다 모은 뒤의 판정. `done` 은 책상이 모은 것이다 — 빠진 것을 채우기 전에 본다. `direct` 가 거짓이면 OpenMake 서버다.
    pub(crate) fn whole(mut self, done: &Completion, direct: bool) -> Whole {
        let calls = || self.calls.iter().map(|(_, c)| c);
        let mut ids = HashSet::new();
        let sound = calls().all(|c| {
            let empty_ok = direct || self.bare.contains(&c.name);
            !c.id.is_empty() && ids.insert(&c.id) && !c.name.is_empty() && is_given(c, empty_ok)
        });
        let none = self.calls.is_empty() && (self.to_call || !self.has_text);
        // 책상이 다르게 모은 것을 온전하다고 하지 않는다.
        let same = self.text == done.text && calls().eq(&done.tool_calls);
        if !sound || none || !same {
            self.worsen(Whole::Unknown);
        }
        self.ended.unwrap_or_default()
    }
}

/// 하나뿐인 것. 조각마다 다시 보내도 되지만, 다른 것이 오면 거짓이다.
fn one(slot: &mut String, more: Option<String>) -> bool {
    let more = more.unwrap_or_default();
    if slot.is_empty() {
        *slot = more;
        return true;
    }
    more.is_empty() || *slot == more
}

/// 온전한 인자가 왔나. OpenMake 서버의 1.205.0 앞 판은 길이 상한에 잘린 인자를 `{}` 로 바꾸고 `tool_calls` 로 끝났다고 하므로, 빈 인자는
/// 잘린 것일 수 있다(`empty_ok` 가 거짓).
fn is_given(call: &ToolCall, empty_ok: bool) -> bool {
    let read = serde_json::from_str::<Value>(&call.arguments).ok();
    read.is_some_and(|v| v.as_object().is_some_and(|o| empty_ok || !o.is_empty()))
}

/// 꼭 주어야 하는 칸이 없는 도구인가 — `{}` 로 부르는 것이 정상이다. 다른 데서 칸을 요구할 수 있는 정의(`anyOf` 따위)는 아니라고 한다.
fn needs_nothing(tool: &Value) -> bool {
    const KNOWN: &[&str] = &[
        "type",
        "properties",
        "required",
        "additionalProperties",
        "$schema",
        "title",
        "description",
    ];
    let given = &tool["function"]["parameters"];
    let required = &given["required"];
    let known = |m: &serde_json::Map<String, Value>| m.keys().all(|k| KNOWN.contains(&k.as_str()));
    given.as_object().is_some_and(known)
        && given["type"] == "object"
        && required
            .as_array()
            .map_or(required.is_null(), Vec::is_empty)
}

/// JSON 객체로 온 것만. derive 한 형은 칸의 차례가 맞는 배열도 받는다.
#[derive(Default)]
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Read<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Read<T> {
            type Value = T;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("객체")
            }

            fn visit_map<M: MapAccess<'de>>(self, m: M) -> Result<T, M::Error> {
                T::deserialize(MapAccessDeserializer::new(m))
            }
        }
        d.deserialize_map(Read(PhantomData)).map(Object)
    }
}

/// 아는 칸이지만 비어 있어야 하는 것 — 부르지 않은 기능의 칸을 빈 채로 보내는 서버가 있다. `T` 는 그 칸의 자료형이다. 비었어도 형이 다르면
/// 읽히지 않는다.
struct Nothing<T>(PhantomData<T>);

/// JSON 의 배열과 객체.
type List = Vec<Value>;
type Fields = serde_json::Map<String, Value>;

trait Hollow {
    fn is_hollow(&self) -> bool;
}

impl Hollow for String {
    fn is_hollow(&self) -> bool {
        self.is_empty()
    }
}

impl Hollow for List {
    fn is_hollow(&self) -> bool {
        self.is_empty()
    }
}

impl Hollow for Fields {
    fn is_hollow(&self) -> bool {
        self.is_empty()
    }
}

impl<'de, T: Deserialize<'de> + Hollow> Deserialize<'de> for Nothing<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        T::deserialize(d)?
            .is_hollow()
            .then_some(Nothing(PhantomData))
            .ok_or_else(|| Error::custom("비어 있지 않다"))
    }
}

/// 이름표 하나의 상한(바이트). 이보다 길면 이름이 아니라 글이다 — 모델의 이름이 파일의 경로인 서버가 있다.
const LABEL_MAX: usize = 512;

struct Label(String);

impl<'de> Deserialize<'de> for Label {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        (s.len() <= LABEL_MAX)
            .then_some(Label(s))
            .ok_or_else(|| Error::custom("이름표가 길다"))
    }
}

/// 도구를 부르며 끝났다는 말.
const CALLED: &[&str] = &["tool_calls", "tool_use", "TOOL_CALL"];
/// 말을 다 하고 끝났다는 말 — OpenAI 의 `stop`, Gemini 의 `STOP`, OpenAI 새 API 의 `completed`, Anthropic 의 `end_turn`, Cohere 의
/// `COMPLETE`, 끝을 뜻하는 토큰을 만난 `eos`·`eos_token`. 정지 글에 걸린 `stop_sequence` 는 글이 잘렸을 수 있어 넣지 않는다.
const ENDED: &[&str] = &[
    "stop",
    "STOP",
    "completed",
    "end_turn",
    "COMPLETE",
    "eos",
    "eos_token",
];
/// 길이 상한에 닿았거나 서버가 걸러 냈다는 말. 어차피 온전하지 않으므로 대소문자와 띄우는 글자는 가리지 않는다.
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

/// 끝난 까닭 한 마디. 아는 말만 읽힌다. 다 말했다는 말은 적힌 글자 그대로여야 한다.
#[derive(Clone, Copy)]
enum Word {
    /// 빈 글 — 아직 끝나지 않았다.
    None,
    /// 다 말했다. `exact` 는 OpenAI 의 `stop`·`tool_calls` 그대로인지다.
    Said {
        exact: bool,
        to_call: bool,
    },
    Cut,
}

impl<'de> Deserialize<'de> for Word {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let said = String::deserialize(d)?;
        let mut plain = said.to_ascii_lowercase();
        plain.retain(|c| !matches!(c, '_' | '-' | ' '));
        let to_call = CALLED.contains(&&*said);
        if said.is_empty() {
            Ok(Word::None)
        } else if CUT.contains(&&*plain) {
            Ok(Word::Cut)
        } else if to_call || ENDED.contains(&&*said) {
            let exact = said == "stop" || said == "tool_calls";
            Ok(Word::Said { exact, to_call })
        } else {
            Err(Error::custom("모르는 말"))
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code, reason = "꼴만 본다")]
struct Details {
    r#type: Word,
    // 멈추게 한 글이나 토큰. 있으면 글이 거기서 잘렸을 수 있다.
    stop: Option<Nothing<String>>,
    stop_tokens: Option<Nothing<List>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Incomplete {
    reason: Word,
}

/// 걸러내기의 결과 — 판정 하나이거나 갈래마다의 판정이다.
#[derive(Deserialize)]
#[serde(untagged)]
enum Filter {
    One(Object<Verdict>),
    Each(Object<Kinds>),
}

impl Filter {
    fn whole(&self) -> Whole {
        match self {
            Filter::One(Object(v)) => v.0,
            Filter::Each(Object(k)) => k.whole(),
        }
    }
}

/// 갈래 하나의 판정. 판정하는 칸이 하나는 있어야 읽힌다.
#[derive(Deserialize)]
#[serde(try_from = "Judged")]
struct Verdict(Whole);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code, reason = "꼴만 본다")]
struct Judged {
    filtered: Option<bool>,
    detected: Option<bool>,
    severity: Option<Severity>,
    truncated: Option<bool>,
    blocked: Option<bool>,
    /// 금지어 목록마다의 결과.
    details: Option<Nothing<List>>,
}

/// 아는 등급만 읽힌다.
struct Severity {
    is_safe: bool,
}

impl<'de> Deserialize<'de> for Severity {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match String::deserialize(d)?.to_ascii_lowercase().as_str() {
            "safe" => Ok(Severity { is_safe: true }),
            "low" | "medium" | "high" => Ok(Severity { is_safe: false }),
            _ => Err(Error::custom("모르는 등급")),
        }
    }
}

impl TryFrom<Judged> for Verdict {
    type Error = &'static str;

    fn try_from(j: Judged) -> Result<Self, Self::Error> {
        let took = [j.filtered, j.detected, j.truncated, j.blocked];
        if took.contains(&Some(true)) {
            return Ok(Verdict(Whole::Cut));
        }
        // 이 둘은 걸러냈을 때만 아는 말이다.
        if j.truncated.is_some() || j.blocked.is_some() {
            return Err("모르는 판정");
        }
        match j.severity {
            // 등급이 무엇이든 걸러내지 않았다고 했으면 그것이 판정이다.
            Some(s) if s.is_safe || j.filtered.is_some() => Ok(Verdict(Whole::Yes)),
            Some(_) => Ok(Verdict(Whole::Unknown)),
            None if j.filtered.or(j.detected).is_some() => Ok(Verdict(Whole::Yes)),
            None => Err("판정이 없다"),
        }
    }
}

macro_rules! kinds {
    ($($kind:ident)*) => {
        /// Azure 가 거르는 갈래. 없거나 `null` 이면 재지 않은 것이다.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Kinds {
            $($kind: Option<Object<Verdict>>,)*
        }

        impl Kinds {
            fn whole(&self) -> Whole {
                let all = [$(&self.$kind),*];
                let all = all.into_iter().flatten().map(|Object(v)| v.0);
                all.max().unwrap_or(Whole::Yes)
            }
        }
    };
}
kinds! {
    hate self_harm sexual violence profanity jailbreak indirect_attack
    protected_material_text protected_material_code custom_blocklists ungrounded_material
}

/// 물은 글마다의 걸러내기.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code, reason = "꼴만 본다")]
struct Asked {
    prompt_index: Option<u64>,
    content_filter_results: Filter,
}

/// 응답의 한 자리가 끝에 대해 한 말.
struct End {
    /// 들은 것 가운데 가장 믿지 못할 것. 말이 없으면 `Yes` 지만, 그것만으로 답이 온전한 것은 아니다.
    whole: Whole,
    over: bool,
    to_call: bool,
}

impl End {
    fn hear(&mut self, word: Word) {
        self.over |= !matches!(word, Word::None);
        match word {
            Word::None => {}
            Word::Said { to_call, .. } => self.to_call |= to_call,
            Word::Cut => self.whole = Whole::Cut,
        }
    }
}

/// 맨 바깥, 선택지, 글 자리의 형. 끝을 말하는 칸은 셋 가운데 어디에 있든 듣는다.
macro_rules! place {
    ($(#[$doc:meta])* $name:ident { $($(#[$about:meta])* $field:ident: $is:ty,)* }) => {
        $(#[$doc])*
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        #[allow(dead_code, reason = "꼴만 본다")]
        struct $name {
            $($(#[$about])* $field: Option<$is>,)*
            finish_reason: Option<Word>,
            native_finish_reason: Option<Word>,
            // vLLM 은 멈추게 한 정지 글이나 토큰의 번호를 적고, 모델이 스스로 끝냈으면 비운다. 번호만으로는 끝의 토큰인지 정해 준 정지
            // 토큰인지 모르므로 읽지 않는다. 다른 서버는 끝난 까닭을 적는데 정지 글과 가를 수 없어, 잘렸다는 말로만 읽는다.
            stop_reason: Option<Word>,
            finish_details: Option<Object<Details>>,
            incomplete_details: Option<Object<Incomplete>>,
            content_filter_results: Option<Filter>,
            prompt_filter_results: Option<Vec<Object<Asked>>>,
            // 거절하는 글은 답에 이어 붙는다. 앞의 답이 어디서 멎었는지 모른다.
            refusal: Option<Nothing<String>>,
            truncated: Option<bool>,
        }

        impl $name {
            fn end(&self) -> End {
                let mut e = End { whole: Whole::Yes, over: false, to_call: false };
                let words = [self.finish_reason, self.native_finish_reason];
                words.into_iter().flatten().for_each(|w| e.hear(w));
                if let Some(w) = self.stop_reason {
                    e.hear(w);
                    if matches!(w, Word::Said { .. }) {
                        e.whole = e.whole.max(Whole::Unknown);
                    }
                }
                if let Some(Object(d)) = &self.finish_details {
                    e.hear(d.r#type);
                    if matches!(d.r#type, Word::None) {
                        e.whole = e.whole.max(Whole::Unknown);
                    }
                }
                // 이것이 있다는 것부터가 다 하지 못했다는 말이다.
                if let Some(Object(i)) = &self.incomplete_details {
                    e.hear(i.reason);
                    e.whole = e.whole.max(Whole::Unknown);
                }
                let asked = self.prompt_filter_results.iter().flatten();
                let asked = asked.map(|Object(a)| &a.content_filter_results);
                for f in asked.chain(&self.content_filter_results) {
                    e.whole = e.whole.max(f.whole());
                }
                if self.truncated == Some(true) {
                    e.whole = Whole::Cut;
                }
                e
            }
        }
    };
}

place! {
    /// 응답 하나 — 스트림의 `data` 하나이거나 본문 전체.
    Reply {
        id: Label,
        object: Label,
        created: f64,
        model: Label,
        choices: Vec<Object<Choice>>,
        usage: Object<Usage>,
        system_fingerprint: Label,
        service_tier: Label,
        /// 길이를 숨기는 채움.
        obfuscation: Label,
        /// `null` 이 아니면 책상이 실패로 읽는다.
        error: (),
        moderation: Nothing<Fields>,
        // OpenRouter
        provider: Label,
        // vLLM
        prompt_logprobs: Nothing<List>,
        prompt_token_ids: Vec<u64>,
        prompt_text: Nothing<String>,
        kv_transfer_params: Nothing<Fields>,
        ec_transfer_params: Nothing<Fields>,
        metrics: Nothing<Fields>,
        // Groq
        x_groq: Object<Groq>,
        usage_breakdown: Nothing<Fields>,
        // llama.cpp, LM Studio, Cerebras
        timings: Object<Timings>,
        stats: Nothing<Fields>,
        time_info: Object<Times>,
    }
}

place! {
    Choice {
        index: u64,
        delta: Object<Said>,
        message: Object<Said>,
        logprobs: Nothing<Fields>,
        // OpenRouter
        error: (),
        // vLLM
        token_ids: Vec<u64>,
        routed_experts: Nothing<String>,
        weight_versions: Nothing<List>,
        // Moonshot, Together
        usage: Object<Usage>,
        seed: f64,
    }
}

place! {
    /// 글을 싣는 자리.
    Said {
        role: Role,
        content: Content,
        tool_calls: Vec<Object<Call>>,
        reasoning: String,
        reasoning_content: String,
        // OpenRouter
        reasoning_details: Vec<Object<Thought>>,
        annotations: Nothing<List>,
        audio: Nothing<Fields>,
        function_call: Nothing<Fields>,
        // OpenMake — 답의 글이 아닌 산출물이다.
        artifacts: Nothing<List>,
        // Groq
        executed_tools: Nothing<List>,
        // Together
        token_id: u64,
    }
}

#[derive(Deserialize)]
enum Role {
    #[serde(rename = "assistant", alias = "")]
    Assistant,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Pieces(Vec<Object<Piece>>),
}

impl Content {
    fn text(self) -> String {
        match self {
            Content::Text(t) => t,
            Content::Pieces(p) => p.into_iter().map(|Object(p)| p.text).collect(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code, reason = "꼴만 본다")]
struct Piece {
    r#type: Option<PieceKind>,
    text: String,
    annotations: Option<Nothing<List>>,
}

#[derive(Deserialize)]
enum PieceKind {
    #[serde(rename = "text")]
    Text,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code, reason = "꼴만 본다")]
struct Call {
    index: Option<u64>,
    id: Option<String>,
    r#type: Option<CallKind>,
    function: Option<Object<Function>>,
}

#[derive(Deserialize)]
enum CallKind {
    #[serde(rename = "function")]
    Function,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Function {
    name: Option<String>,
    arguments: Option<String>,
}

/// 생각의 조각.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code, reason = "꼴만 본다")]
struct Thought {
    r#type: Option<Label>,
    text: Option<String>,
    summary: Option<String>,
    data: Option<String>,
    signature: Option<String>,
    id: Option<String>,
    format: Option<Label>,
    index: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code, reason = "꼴만 본다")]
struct Groq {
    id: Option<Label>,
    seed: Option<f64>,
    usage: Option<Object<Usage>>,
    usage_breakdown: Option<Nothing<Fields>>,
    debug: Option<Nothing<Fields>>,
    /// 답을 그친 까닭.
    error: Option<()>,
}

/// 셈만 드는 형 — 칸마다 수 하나다.
macro_rules! counts {
    ($(#[$doc:meta])* $name:ident { $($count:ident)* $(; $($field:ident: $is:ty)*)? }) => {
        $(#[$doc])*
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        #[allow(dead_code, reason = "꼴만 본다")]
        struct $name {
            $($count: Option<f64>,)*
            $($($field: Option<$is>,)*)?
        }
    };
}

counts! {
    /// 뒤의 두 줄은 Groq 의 걸린 시간과, DeepSeek·Moonshot·xAI 가 더하는 셈이다.
    Usage {
        prompt_tokens completion_tokens total_tokens cost
        queue_time prompt_time completion_time total_time
        prompt_cache_hit_tokens prompt_cache_miss_tokens cached_tokens num_sources_used cost_in_usd_ticks;
        is_byok: bool
        prompt_tokens_details: Object<PromptTokens>
        completion_tokens_details: Object<CompletionTokens>
        cost_details: Object<Cost>
        server_tool_use: Object<ToolUse>
        server_tool_use_details: Object<ToolUse>
        deferred_tools_details: Object<Deferred>
    }
}
counts! {
    PromptTokens {
        cached_tokens cache_write_tokens created_cache_tokens audio_tokens video_tokens image_tokens text_tokens;
        multimodal_tokens: Nothing<Fields>
    }
}
counts! {
    CompletionTokens {
        reasoning_tokens audio_tokens image_tokens text_tokens
        accepted_prediction_tokens rejected_prediction_tokens
    }
}
counts! {
    Cost {
        upstream_inference_cost upstream_inference_prompt_cost
        upstream_inference_completions_cost server_tool_cost
    }
}
counts! { ToolUse { tool_calls_requested tool_calls_executed web_search_requests } }
counts! { Deferred { turns prompt_tokens completion_tokens total_tokens } }
counts! {
    Timings {
        cache_n prompt_n prompt_ms prompt_per_token_ms prompt_per_second
        predicted_n predicted_ms predicted_per_token_ms predicted_per_second draft_n draft_n_accepted
    }
}
counts! { Times { queue_time prompt_time completion_time total_time created } }

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use serde_json::{Value, json};

    use super::Strict;
    use crate::chat::Whole::{self, Cut, Unknown, Yes};
    use crate::chat::{Completion, ToolCall};

    /// 응답 하나를 읽고 들은 것. 끝났다는 말이 없으면 `Yes` 로 친다.
    fn told(raw: &str, stream: bool) -> Whole {
        let mut s = Strict::default();
        s.read(raw.as_bytes(), stream);
        s.ended.unwrap_or(Yes)
    }

    fn said(v: &Value) -> Value {
        json!({"choices": [{"index": 0, "delta": v}]})
    }

    /// 맨 바깥, 선택지, 글 자리에서 들은 것.
    fn heard(name: &str, v: &Value) -> [Whole; 3] {
        let one = json!({name: v});
        let mut top = one.clone();
        top["choices"] = json!([]);
        [top, json!({"choices": [one]}), said(&one)].map(|v| told(&v.to_string(), true))
    }

    /// 책상이 모은 것과 글자 하나라도 다르면 온전하지 않다.
    #[test]
    fn what_the_desk_gathered_otherwise_is_not_whole() {
        let one = |id: &str, name: &str, arguments: &str| ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
        };
        let raw = json!({"choices": [{"finish_reason": "tool_calls", "delta": {"content": "답", "tool_calls": [
            {"index": 0, "id": "a", "function": {"name": "f", "arguments": "{\"x\":1}"}},
            {"index": 1, "id": "b", "function": {"name": "g", "arguments": "{\"x\":1}"}}]}}]});
        let (a, b) = (one("a", "f", "{\"x\":1}"), one("b", "g", "{\"x\":1}"));
        for (text, calls, want) in [
            ("답", vec![a.clone(), b.clone()], Yes),
            ("답 ", vec![a.clone(), b.clone()], Unknown),
            ("답", vec![b.clone(), a.clone()], Unknown),
            ("답", vec![a.clone()], Unknown),
            ("답", vec![a.clone(), one("c", "g", "{\"x\":1}")], Unknown),
            ("답", vec![a.clone(), one("b", "f", "{\"x\":1}")], Unknown),
            ("답", vec![a.clone(), one("b", "g", "{\"x\": 1}")], Unknown),
        ] {
            let mut s = Strict::default();
            s.read(raw.to_string().as_bytes(), true);
            let done = Completion {
                text: text.into(),
                tool_calls: calls,
                ..Completion::default()
            };
            assert_eq!(s.whole(&done, true), want, "{done:?}");
        }
    }

    /// 아는 칸을 모두 채운 응답. 안에 든 어느 객체에든 모르는 칸을 하나 더하면, 값이 비었어도 읽히지 않는다.
    #[test]
    fn a_field_not_known_is_told_wherever_it_is() {
        fn objects(v: &Value, at: &str, out: &mut Vec<String>) {
            match v {
                Value::Object(m) => {
                    out.push(at.to_owned());
                    m.iter()
                        .for_each(|(k, v)| objects(v, &format!("{at}/{k}"), out));
                }
                Value::Array(a) => {
                    let each = a.iter().enumerate();
                    each.for_each(|(i, v)| objects(v, &format!("{at}/{i}"), out));
                }
                _ => {}
            }
        }
        let safe = json!({"hate": {"filtered": false, "severity": "safe"}, "jailbreak": {"filtered": false, "detected": false},
            "custom_blocklists": {"filtered": false, "details": []}, "sexual": null});
        let usage = json!({"prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3, "cost": 0.5, "is_byok": false,
            "prompt_tokens_details": {"cached_tokens": 0, "multimodal_tokens": null}, "completion_tokens_details": {"reasoning_tokens": 0},
            "cost_details": {"upstream_inference_cost": null, "upstream_inference_prompt_cost": 0.1}, "server_tool_use": {"web_search_requests": 0},
            "server_tool_use_details": {"tool_calls_executed": 0}, "deferred_tools_details": {"turns": 1}});
        for (stream, place) in [(true, "delta"), (false, "message")] {
            let thought = json!({"type": "reasoning.text", "text": "생각", "signature": null, "format": "x", "index": 0});
            let call = json!({"id": "c", "index": 0, "type": "function", "function": {"name": "f", "arguments": "{}"}});
            let part = json!({"role": "assistant", "content": [{"type": "text", "text": "답", "annotations": []}], "refusal": null,
                "reasoning": "생각", "reasoning_content": "생각", "reasoning_details": [thought], "tool_calls": [call],
                "function_call": null, "annotations": [], "audio": null, "artifacts": []});
            let details = json!({"type": "stop", "stop_tokens": [], "stop": null});
            let choice = json!({"index": 0, "finish_reason": "stop", "native_finish_reason": "STOP", "stop_reason": null, "logprobs": null,
                "token_ids": [1], "finish_details": details, "content_filter_results": safe, "usage": {"total_tokens": 1}, place: part});
            let groq = json!({"id": "r", "seed": 1, "usage": {"total_tokens": 1}, "error": null});
            let asked = json!({"prompt_index": 0, "content_filter_results": safe});
            let v = json!({"id": "x", "object": "o", "created": 1, "model": "m", "provider": "p", "system_fingerprint": "f".repeat(512),
                "service_tier": "default", "obfuscation": "a1", "error": null, "prompt_logprobs": null, "stats": {}, "truncated": false,
                "prompt_filter_results": [asked], "prompt_token_ids": [1], "usage": usage, "x_groq": groq,
                "timings": {"predicted_ms": 1.5}, "time_info": {"created": 1}, "choices": [choice]});
            assert_eq!(told(&v.to_string(), stream), Yes);
            // 글을 읽는 칸이 바뀌면 글을 버린 것이다.
            assert_eq!(told(&v.to_string(), !stream), Unknown);
            let mut all = Vec::new();
            objects(&v, "", &mut all);
            assert!(all.len() > 25, "{all:?}");
            // `stats` 는 비었을 때만 아는 칸이다.
            for at in all {
                for more in [json!(1), json!(true), json!("답")] {
                    let mut v = v.clone();
                    v.pointer_mut(&at).unwrap()["more"] = more;
                    assert_eq!(told(&v.to_string(), stream), Unknown, "{at}");
                }
            }
            let mut v = v;
            v["more"] = json!(null);
            assert_eq!(told(&v.to_string(), stream), Unknown);
        }
    }

    /// 비어 있어야 하는 칸은 제 형으로 비었을 때만 아는 것이다.
    #[test]
    fn an_empty_field_still_has_its_own_shape() {
        let (text, list, fields) = (json!(""), json!([]), json!({}));
        let top = |k: &str, v: &Value| json!({"choices": [], k: v});
        let choice = |k: &str, v: &Value| json!({"choices": [{k: v}]});
        let part = |k: &str, v: &Value| said(&json!({k: v}));
        let piece = |k: &str, v: &Value| said(&json!({"content": [{"text": "답", k: v}]}));
        let groq = |k: &str, v: &Value| json!({"choices": [], "x_groq": {k: v}});
        let tokens =
            |k: &str, v: &Value| json!({"choices": [], "usage": {"prompt_tokens_details": {k: v}}});
        let filter = |k: &str, v: &Value| json!({"choices": [], "content_filter_results": {"custom_blocklists": {"filtered": false, k: v}}});
        let end =
            |k: &str, v: &Value| json!({"choices": [], "finish_details": {"type": "stop", k: v}});
        type Make<'a> = &'a dyn Fn(&str, &Value) -> Value;
        let all: [(Make, &[&str], Option<&Value>); 20] = [
            (&end, &["stop"], Some(&text)),
            (&end, &["stop_tokens"], Some(&list)),
            (&filter, &["details"], Some(&list)),
            (&top, &["refusal", "prompt_text"], Some(&text)),
            (&top, &["prompt_logprobs"], Some(&list)),
            (&top, &["moderation", "metrics", "stats"], Some(&fields)),
            (
                &top,
                &["kv_transfer_params", "ec_transfer_params"],
                Some(&fields),
            ),
            (&top, &["usage_breakdown"], Some(&fields)),
            (&top, &["error"], None),
            (&choice, &["refusal", "routed_experts"], Some(&text)),
            (&choice, &["weight_versions"], Some(&list)),
            (&choice, &["logprobs"], Some(&fields)),
            (&choice, &["error"], None),
            (&part, &["refusal"], Some(&text)),
            (
                &part,
                &["annotations", "artifacts", "executed_tools"],
                Some(&list),
            ),
            (&part, &["audio", "function_call"], Some(&fields)),
            (&piece, &["annotations"], Some(&list)),
            (&groq, &["usage_breakdown", "debug"], Some(&fields)),
            (&groq, &["error"], None),
            (&tokens, &["multimodal_tokens"], Some(&fields)),
        ];
        for (make, names, own) in all {
            for name in names {
                let hear = |v: &Value| told(&make(name, v).to_string(), true);
                assert_eq!(hear(&json!(null)), Yes, "{name}");
                for v in [&text, &list, &fields] {
                    let want = if own == Some(v) { Yes } else { Unknown };
                    assert_eq!(hear(v), want, "{name} {v}");
                }
                for v in [json!(0), json!(false)] {
                    assert_eq!(hear(&v), Unknown, "{name} {v}");
                }
            }
        }
    }

    /// 아는 칸이라도 형이 다르거나, 있어야 하는 것이 없으면 읽히지 않는다.
    #[test]
    fn a_shape_not_known_is_told() {
        let call = |c: Value| said(&json!({"tool_calls": [c]}));
        for v in [
            json!("답"),
            json!(["답"]),
            json!(null),
            json!({}),
            json!({"usage": {"total_tokens": 1}}),
            json!({"choices": null}),
            json!({"choices": [null]}),
            json!({"choices": ["답"]}),
            json!({"choices": {"delta": {"content": "답"}}}),
            // 칸의 차례가 맞는 배열은 객체가 아니다.
            call(json!({"index": 0, "function": ["f", "{}"]})),
            json!({"choices": [], "incomplete_details": ["max_tokens"]}),
            json!({"choices": [], "incomplete_details": {"reason": "max_tokens", "more": null}}),
            json!({"response": "답", "choices": []}),
            json!({"model": {"a": 1}, "choices": []}),
            json!({"id": "답".repeat(171), "choices": []}),
            json!({"usage": "답", "choices": []}),
            json!({"usage": {"is_byok": "답"}, "choices": []}),
            json!({"usage": {"total_tokens": true}, "choices": []}),
            json!({"error": "그쳤다", "choices": []}),
            json!({"stats": {"stop_reason": "x"}, "choices": []}),
            json!({"x_groq": {"id": "r", "error": "그쳤다"}, "choices": []}),
            json!({"x_groq": "답", "choices": []}),
            json!({"choices": [{"delta": {"content": "답"}}, {"delta": {"content": "또"}}]}),
            json!({"choices": [{"index": 1, "delta": {"content": "답"}}]}),
            json!({"choices": [{"text": "답"}]}),
            json!({"choices": [{"message": {"content": "답"}}]}),
            json!({"choices": [{"delta": "답"}]}),
            json!({"choices": [{"error": {"code": 502}}]}),
            json!({"choices": [{"logprobs": {"content": [{"token": "답"}]}}]}),
            json!({"choices": [{"token_ids": ["답"]}]}),
            said(&json!({"role": "tool", "content": "답"})),
            said(&json!({"role": {"truncated": true}})),
            said(&json!({"reasoning": {"truncated": true}})),
            said(&json!({"reasoning_content": ["생각"]})),
            said(&json!({"reasoning_details": "생각"})),
            said(&json!({"reasoning_details": [null]})),
            said(&json!({"reasoning_details": [{"text": {"truncated": true}}]})),
            said(&json!({"content": {"text": "답"}})),
            said(&json!({"content": [null]})),
            said(&json!({"content": [{"type": "text"}]})),
            said(&json!({"content": [{"type": "새 것", "text": "답"}]})),
            said(&json!({"artifacts": [{"content": "답"}]})),
            said(&json!({"executed_tools": [{"output": "답"}]})),
            said(&json!({"annotations": [{"type": "url_citation"}]})),
            said(&json!({"function_call": {"name": "f", "arguments": "{}"}})),
            said(&json!({"tool_calls": {"function": {"name": "f"}}})),
            said(&json!({"tool_calls": [null]})),
            said(&json!({"tool_calls": ["답"]})),
            call(json!({"function": {"name": "f"}})),
            call(json!({"index": -1, "function": {"name": "f"}})),
            call(json!({"index": 0, "id": 1})),
            call(json!({"index": 0, "type": ""})),
            call(json!({"index": 0, "type": "새 것"})),
            call(json!({"index": 0, "function": "답"})),
            call(json!({"index": 0, "function": {"name": ["f"]}})),
            call(json!({"index": 0, "function": {"arguments": {"x": 1}}})),
        ] {
            assert_eq!(told(&v.to_string(), true), Unknown, "{v}");
        }
        for raw in [
            r#"{"choices": [], "choices": []}"#,
            r#"{"choices": [{"delta": {"content": "답", "content": ""}}]}"#,
            r#"{"choices": [{"delta": {"content": "답", "\u0063ontent": ""}}]}"#,
            r#"{"usage": {"total_tokens": 1, "total_tokens": 1}, "choices": []}"#,
            r#"{"choices": []} {}"#,
            r#"{"choices": ["#,
        ] {
            assert_eq!(told(raw, true), Unknown, "{raw}");
        }
        // 스트림이 아닌 답에는 선택지와 글을 싣는 자리가 있어야 한다.
        for v in [json!({"choices": []}), json!({"choices": [{"index": 0}]})] {
            assert_eq!(told(&v.to_string(), true), Yes, "{v}");
            assert_eq!(told(&v.to_string(), false), Unknown, "{v}");
        }
    }

    /// 조각 둘이 서로 어긋난다 — 한 부르기에 이름이나 `id` 가 둘이거나, 끝났다고 한 뒤에 또 왔다.
    #[test]
    fn pieces_that_disagree_are_told() {
        let call = |v: Value| json!({"delta": {"tool_calls": [v]}});
        let first = call(json!({"index": 0, "id": "a", "function": {"name": "f"}}));
        let text = json!({"delta": {"content": "답"}});
        let end = json!({"finish_reason": "stop"});
        for (one, two, want) in [
            (
                &first,
                call(json!({"index": 0, "function": {"arguments": "{}"}})),
                Yes,
            ),
            (
                &first,
                call(json!({"index": 0, "id": "a", "function": {"name": "f"}})),
                Yes,
            ),
            (
                &first,
                call(json!({"index": 1, "id": "b", "function": {"name": "g"}})),
                Yes,
            ),
            (&first, call(json!({"index": 0, "id": "b"})), Unknown),
            (
                &first,
                call(json!({"index": 0, "function": {"name": "g"}})),
                Unknown,
            ),
            (
                &json!({"finish_reason": "stop"}),
                json!({"delta": {"content": ""}}),
                Yes,
            ),
            (&json!({"finish_reason": "stop"}), text.clone(), Unknown),
            (&json!({"finish_reason": "stop"}), first.clone(), Unknown),
            (&json!({"stop_reason": 7}), text.clone(), Unknown),
            // 생각도 답과 같다.
            (&end, json!({"delta": {"reasoning": "생각"}}), Unknown),
            (
                &end,
                json!({"delta": {"reasoning_content": "생각"}}),
                Unknown,
            ),
            (
                &end,
                json!({"delta": {"reasoning_details": [{"text": "생각"}]}}),
                Unknown,
            ),
            (
                &end,
                json!({"delta": {"reasoning": "", "reasoning_content": null, "reasoning_details": []}}),
                Yes,
            ),
            (&json!({"stop_reason": "stop"}), text.clone(), Unknown),
            (&json!({"stop_reason": ""}), text.clone(), Yes),
        ] {
            let mut s = Strict::default();
            for c in [one, &two] {
                s.read(json!({"choices": [c]}).to_string().as_bytes(), true);
            }
            assert_eq!(s.ended.unwrap_or(Yes), want, "{one} {two}");
        }
    }

    /// 스트림 하나는 응답 하나다. 이름이 바뀌면 뒤의 끝이 앞의 답의 것이 아니다.
    #[test]
    fn a_stream_is_one_answer() {
        let groq = |id: Value| json!({"x_groq": {"id": id}});
        for (one, two, want) in [
            (json!({"id": "a"}), json!({"id": "a"}), Yes),
            (json!({"id": "a"}), json!({"id": "b"}), Unknown),
            (json!({"id": "a"}), json!({}), Yes),
            (json!({}), json!({"id": "a"}), Yes),
            // Azure 의 첫 조각은 이름이 빈 글이다.
            (json!({"id": ""}), json!({"id": "a"}), Yes),
            (groq(json!("r")), groq(json!("r")), Yes),
            (groq(json!("r")), groq(json!("s")), Unknown),
            // 도중에 바꿔 적는 서버가 있다.
            (
                json!({"model": "m", "created": 1}),
                json!({"model": "n", "created": 2}),
                Yes,
            ),
        ] {
            let mut s = Strict::default();
            for (v, c) in [
                (&one, json!({"delta": {"content": "답"}})),
                (&two, json!({"finish_reason": "stop"})),
            ] {
                let mut v = v.clone();
                v["choices"] = json!([c]);
                s.read(v.to_string().as_bytes(), true);
            }
            assert_eq!(s.ended, Some(want), "{one} {two}");
        }
        // 사이에 이름 없는 조각이 끼어도 앞의 이름을 잊지 않는다.
        let mut s = Strict::default();
        for v in [
            json!({"id": "a", "choices": []}),
            json!({"choices": []}),
            json!({"id": "b", "choices": []}),
        ] {
            s.read(v.to_string().as_bytes(), true);
        }
        assert_eq!(s.ended, Some(Unknown));
    }

    /// `{}` 로 불러도 되는 도구.
    #[test]
    fn a_tool_that_needs_nothing_is_known_by_its_definition() {
        let bare = json!({"type": "object", "properties": {}});
        let with = |k: &str, v: Value| {
            let mut p = bare.clone();
            p[k] = v;
            p
        };
        for (p, want) in [
            (bare.clone(), true),
            (json!({"type": "object"}), true),
            (with("required", json!([])), true),
            (with("properties", json!({"a": {"type": "string"}})), true),
            (with("additionalProperties", json!(false)), true),
            (with("required", json!(["a"])), false),
            (with("required", json!("a")), false),
            // 다른 데서 칸을 요구할 수 있다.
            (with("anyOf", json!([{"required": ["a"]}])), false),
            (with("minProperties", json!(1)), false),
            (with("type", json!("string")), false),
            (json!({}), false),
            (json!(null), false),
        ] {
            let tool =
                |p: &Value| json!({"type": "function", "function": {"name": "f", "parameters": p}});
            assert_eq!(Strict::new(&[tool(&p)]).bare.contains("f"), want, "{p}");
            // 같은 이름이 둘이면 둘 다 그래야 한다.
            let two = [tool(&with("required", json!(["a"]))), tool(&p)];
            assert!(Strict::new(&two).bare.is_empty(), "{p}");
        }
    }

    #[test]
    fn the_end_is_told_in_words_that_are_known() {
        for (words, want) in [
            (
                "stop STOP tool_calls TOOL_CALL tool_use completed end_turn COMPLETE eos eos_token",
                Yes,
            ),
            (
                "length max_tokens MAX_TOKENS max_output_tokens max_length model_length model_context_window_exceeded incomplete \
                 truncated content_filter content-filter content_filtered guardrail_intervened refusal SAFETY RECITATION BLOCKLIST \
                 PROHIBITED_CONTENT SPII",
                Cut,
            ),
            (
                "function_call error stopped 모르는-말 </s> stop_sequence tool-calls Stop s-t-o-p stop! stop: END_TURN end-turn \
                 complete COMPLETED EOS eos-token",
                Unknown,
            ),
        ] {
            for word in words.split_whitespace() {
                let name = "native_finish_reason";
                assert_eq!(heard(name, &json!(word)), [want; 3], "{name} {word}");
                let stop = want.max(Unknown);
                assert_eq!(heard("stop_reason", &json!(word)), [stop; 3], "{word}");
                assert_eq!(
                    heard("finish_details", &json!({"type": word})),
                    [want; 3],
                    "{word}"
                );
                let why = json!({"reason": word});
                let want = want.max(Unknown);
                assert_eq!(heard("incomplete_details", &why), [want; 3], "{word}");
                // 선택지의 `finish_reason` 은 두 말만 온전하다고 한다.
                let exact = ["stop", "tool_calls"].contains(&word);
                let want = if exact { Yes } else { want };
                assert_eq!(heard("finish_reason", &json!(word))[1], want, "{word}");
            }
        }
    }

    /// 정지 글에 걸린 답은 글이 거기서 잘렸을 수 있다. 무엇에 멎었다고 적었든 온전하다고 하지 않는다.
    #[test]
    fn an_answer_stopped_by_a_text_is_not_vouched_for() {
        let at = |reason: Value, stop: &str| {
            let end = json!({"index": 0, "finish_reason": reason, "stop_reason": stop,
                "delta": {"content": "답"}});
            told(&json!({"choices": [end]}).to_string(), true)
        };
        let long = "<".repeat(513);
        for text in [
            "</s>",
            "<|im_end|>",
            "\n\n",
            "질문:",
            "###",
            "stop",
            "eos",
            "end_turn",
            "tool_calls",
            "pause_turn",
            "OTHER",
            "timed out",
            "max_tokens: 4096",
            "max_tokens!",
            " ",
            &long,
        ] {
            for reason in ["stop", "tool_calls", "STOP", "end_turn", ""] {
                assert_eq!(at(json!(reason), text), Unknown, "{reason} {text}");
            }
            // 다른 데서 잘렸다고 했는데 칸을 읽지 못하면 모르는 것이고, 읽으면 잘린 것이다. 어느 쪽도 온전하지 않다.
            assert_ne!(at(json!("length"), text), Yes, "{text}");
        }
        // 잘렸다는 말은 `stop` 이 함께 있어도 잘린 것이다.
        for text in ["length", "max_tokens", "MAX_TOKENS"] {
            assert_eq!(at(json!("stop"), text), Cut, "{text}");
        }
        // 어느 자리의 어느 칸에 적혀 있든 같다. 비어 있으면 멈추게 한 것이 없다는 말이다.
        for (name, v, want) in [
            ("stop_reason", json!("</s>"), Unknown),
            ("stop_reason", json!(7), Unknown),
            ("stop_reason", json!(""), Yes),
            ("stop_reason", json!(null), Yes),
            (
                "finish_details",
                json!({"type": "stop", "stop": "x"}),
                Unknown,
            ),
            ("finish_details", json!({"type": "stop", "stop": null}), Yes),
            ("matched_stop", json!("x"), Unknown),
        ] {
            for at in ["", "/choices/0", "/choices/0/delta"] {
                let mut r = json!({"choices": [
                    {"index": 0, "finish_reason": "stop", "delta": {"content": "답"}}]});
                r.pointer_mut(at).unwrap()[name] = v.clone();
                assert_eq!(told(&r.to_string(), true), want, "{at} {name} {v}");
            }
        }
    }

    #[test]
    fn what_tells_of_the_end_is_heard_wherever_it_is() {
        for (name, v, want) in [
            // 번호만으로는 끝의 토큰인지 정해 준 정지 토큰인지 모른다.
            ("stop_reason", json!(128_009), Unknown),
            ("stop_reason", json!(0), Unknown),
            ("stop_reason", json!(-1), Unknown),
            ("finish_reason", json!(1), Unknown),
            ("native_finish_reason", json!(["stop"]), Unknown),
            ("native_finish_reason", json!({}), Unknown),
            // 글 하나로 온 것은 아는 꼴이 아니다.
            ("finish_details", json!("stop"), Unknown),
            ("finish_details", json!({}), Unknown),
            ("finish_details", json!({"type": null}), Unknown),
            ("finish_details", json!({"type": ""}), Unknown),
            ("finish_details", json!({"stop": "x"}), Unknown),
            (
                "finish_details",
                json!({"type": "stop", "stop": {"truncated": true}}),
                Unknown,
            ),
            ("finish_details", json!({"type": "stop"}), Yes),
            (
                "finish_details",
                json!({"type": "stop", "stop": "", "stop_tokens": []}),
                Yes,
            ),
            (
                "finish_details",
                json!({"type": "stop", "stop": "x"}),
                Unknown,
            ),
            (
                "finish_details",
                json!({"type": "stop", "stop_tokens": [7]}),
                Unknown,
            ),
            // 비었어도 그 칸의 형이 아니면 아는 꼴이 아니다.
            (
                "finish_details",
                json!({"type": "stop", "stop": {}}),
                Unknown,
            ),
            (
                "finish_details",
                json!({"type": "stop", "stop": []}),
                Unknown,
            ),
            (
                "finish_details",
                json!({"type": "stop", "stop_tokens": {}}),
                Unknown,
            ),
            (
                "finish_details",
                json!({"type": "stop", "stop_tokens": ""}),
                Unknown,
            ),
            ("refusal", json!([]), Unknown),
            ("refusal", json!({}), Unknown),
            ("stop_reason", json!([]), Unknown),
            ("stop_reason", json!({}), Unknown),
            // SGLang 이 멈추게 한 것을 적는 칸. 아는 칸이 아니다.
            ("matched_stop", json!(7), Unknown),
            ("matched_stop", json!("x"), Unknown),
            (
                "finish_details",
                json!({"type": "stop", "stop_tokens": [7, "x"]}),
                Unknown,
            ),
            ("incomplete_details", json!({}), Unknown),
            ("incomplete_details", json!({"reason": null}), Unknown),
            ("incomplete_details", json!("x"), Unknown),
            ("refusal", json!("싫다"), Unknown),
            ("refusal", json!(""), Yes),
            ("truncated", json!(true), Cut),
            ("truncated", json!(false), Yes),
            ("truncated", json!(1), Unknown),
        ] {
            assert_eq!(heard(name, &v), [want; 3], "{name} {v}");
        }
        for name in [
            "finish_reason",
            "native_finish_reason",
            "stop_reason",
            "finish_details",
            "incomplete_details",
            "content_filter_results",
            "prompt_filter_results",
            "refusal",
            "truncated",
        ] {
            assert_eq!(heard(name, &json!(null)), [Yes; 3], "{name}");
        }
        for name in ["finish_reason", "native_finish_reason", "stop_reason"] {
            assert_eq!(heard(name, &json!("")), [Yes; 3], "{name}");
        }
    }

    #[test]
    fn a_filter_is_let_go_only_when_it_took_nothing() {
        for (v, want) in [
            (json!({}), Yes),
            (json!({"hate": null}), Yes),
            (json!({"filtered": false}), Yes),
            (json!({"hate": {"severity": "Safe"}}), Yes),
            (json!({"hate": {"filtered": null, "severity": "safe"}}), Yes),
            (
                json!({"jailbreak": {"filtered": false, "detected": false}}),
                Yes,
            ),
            (json!({"filtered": true}), Cut),
            (
                json!({"hate": {"filtered": false}, "sexual": {"filtered": true, "severity": "high"}}),
                Cut,
            ),
            (json!({"hate": {"filtered": false, "truncated": true}}), Cut),
            (json!({"hate": {"filtered": false, "blocked": true}}), Cut),
            (json!({"hate": {"filtered": false, "detected": true}}), Cut),
            // 걸러내지 않았다고 했으면 아는 등급은 무엇이든 된다.
            (json!({"hate": {"filtered": false, "severity": "low"}}), Yes),
            (
                json!({"hate": {"filtered": false, "severity": "MEDIUM"}}),
                Yes,
            ),
            (
                json!({"hate": {"filtered": false, "severity": "High"}}),
                Yes,
            ),
            (json!({"hate": {"filtered": true, "severity": "low"}}), Cut),
            (
                json!({"hate": {"filtered": false, "severity": "모름"}}),
                Unknown,
            ),
            (
                json!({"hate": {"detected": false, "severity": "low"}}),
                Unknown,
            ),
            (json!({"hate": {"severity": "medium"}}), Unknown),
            (json!({"hate": {"severity": "high"}}), Unknown),
            (json!({"hate": {"severity": "모름"}}), Unknown),
            // 판정이 없다.
            (json!({"hate": {}}), Unknown),
            (json!({"hate": {"filtered": null}}), Unknown),
            (
                json!({"hate": {"filtered": null, "prompt_index": 0}}),
                Unknown,
            ),
            (json!({"hate": {"details": []}}), Unknown),
            (
                json!({"hate": {"filtered": false}, "violence": {"severity": null}}),
                Unknown,
            ),
            // 형이 다르거나 모르는 말이다.
            (json!({"hate": false}), Unknown),
            (json!({"hate": {"filtered": "no"}}), Unknown),
            (json!({"hate": {"filtered": {"filtered": false}}}), Unknown),
            (json!({"hate": {"filtered": false, "error": "x"}}), Unknown),
            (
                json!({"hate": {"filtered": false, "truncated": false}}),
                Unknown,
            ),
            (
                json!({"hate": {"filtered": false, "blocked": false}}),
                Unknown,
            ),
            (
                json!({"custom_blocklists": {"filtered": false, "details": [{"id": "x"}]}}),
                Unknown,
            ),
            (json!({"새 갈래": {"filtered": false}}), Unknown),
            (json!({"error": {"code": "x"}}), Unknown),
            (json!({"filtered": false, "hate": null}), Unknown),
            (json!("safe"), Unknown),
            (json!([]), Unknown),
        ] {
            assert_eq!(heard("content_filter_results", &v), [want; 3], "{v}");
            let each = json!([{"prompt_index": 0, "content_filter_results": v}]);
            assert_eq!(heard("prompt_filter_results", &each), [want; 3], "{v}");
        }
        for v in [
            json!([{"prompt_index": 0}]),
            json!([null]),
            json!({"hate": {"filtered": false}}),
        ] {
            assert_eq!(heard("prompt_filter_results", &v), [Unknown; 3], "{v}");
        }
        assert_eq!(heard("prompt_filter_results", &json!([])), [Yes; 3]);
    }
}
