//! 세션 파일의 형식(JSONL) — 첫 줄은 머리, 그다음은 기록 하나에 한 줄. 파일을 여닫는 일은 쓰는 쪽(`omk-cli`)이 한다.
//!
//! 읽을 때 모르는 것을 조용히 버리지 않는다: 깨진 줄·모르는 필드·모르는 종류는 건너뛰되 알리고, 이 판보다 새 형식이면 열지 않는다.

use std::collections::BTreeSet;

use omk_bridge_conn::sha256_hex;
use serde::de::{Deserialize, Deserializer, Error, MapAccess, Visitor};
use serde_json::{Map, Value, json};

use crate::chat::{Message, ToolCall, Whole};
use crate::conversation::{Conversation, Finish, Halt, How, Settled};
use crate::received::Received;
use crate::todo::{ITEMS_MAX, TEXT_MAX, TodoItem, TodoState};

/// 형식의 판 — 옛 판이 잘못 읽을 변경이면 올린다.
const VERSION: u64 = 1;
/// 한 번에 비울 수 있는 자리 — 깨진 번호 하나가 메모리를 다 쓰지 않게.
const GAP_MAX: usize = 10_000;
/// 알림에 적는 줄 번호의 수.
const LINES_SHOWN: usize = 10;

/// 세션 파일의 첫 줄.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub id: String,
    /// 작업 폴더(심링크를 푼 절대 경로).
    pub folder: String,
    /// 시작 시각(RFC 3339).
    pub created: String,
}

impl Header {
    pub fn line(&self) -> String {
        json!({
            "type": "session",
            "version": VERSION,
            "id": self.id,
            "folder": self.folder,
            "created": self.created,
        })
        .to_string()
    }
}

/// 읽은 세션.
pub struct Loaded {
    pub header: Header,
    pub conversation: Conversation,
    /// 사용자에게 알릴 것 — 파일에서 온 글이 섞여 있다(믿지 않는 입력).
    pub notices: Vec<String>,
}

/// 기록에 덧붙여 적는 것. 다시 연 대화를 보일 때만 쓰고 모델에는 보내지 않는다.
#[derive(Default)]
pub(crate) struct Beside<'a> {
    /// 받은 글이 온 곳.
    pub(crate) from: Option<&'a Received>,
    /// 사용자 자신의 명령이나 스킬로 부른 질문의 친 글.
    pub(crate) typed: Option<&'a str>,
    /// 이 질문에 답하는 모델.
    pub(crate) model: Option<&'a str>,
    /// 도구가 어떻게 끝났나.
    pub(crate) settled: Option<&'a Settled>,
}

/// `beside` 의 칸을 모르는 옛 판은 쓰지 않는다고 알리고 줄은 그대로 읽는다.
pub(crate) fn message(n: usize, m: &Message, beside: &Beside<'_>) -> String {
    let mut v = match m {
        // 시스템 프롬프트는 기록하지 않는다 — 언제나 이 판의 것을 쓴다.
        Message::System(t) | Message::User(t) => json!({"type": "user", "n": n, "text": t}),
        Message::Assistant { text, tool_calls } => {
            let calls: Vec<Value> = tool_calls
                .iter()
                .map(|c| json!({"id": c.id, "name": c.name, "arguments": c.arguments}))
                .collect();
            json!({"type": "assistant", "n": n, "text": text, "tool_calls": calls})
        }
        Message::Tool { call_id, content } => {
            json!({"type": "tool", "n": n, "call_id": call_id, "content": content})
        }
    };
    if let Some(from) = beside.from {
        v["origin"] = from.json();
    } else if let Some(typed) = beside.typed {
        v["typed"] = json!(typed);
    }
    if let Some(model) = beside.model {
        v["model"] = json!(model);
    }
    if let Some(Settled { how, ms, path }) = beside.settled {
        v["outcome"] = json!(match how {
            How::Done => "done",
            How::Failed => "failed",
            How::Denied => "denied",
        });
        if let Some(ms) = ms {
            v["ms"] = json!(ms);
        }
        if let Some(path) = path {
            v["path"] = json!(path);
        }
    }
    v.to_string()
}

/// 세션의 이름과, 첫 줄 뒤에 적힌 줄 모두를 차례대로 이은 해시. 끝의 줄이 이 세션의 그 앞의 기록에 대한 것인지 알아본다.
///
/// 우연히 어긋난 것을 찾는 것이지, 파일을 고칠 수 있는 사람을 막는 것이 아니다 — 열쇠가 없어 누구나 다시 셀 수 있다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Chain {
    session: String,
    lines: String,
}

impl Chain {
    pub(crate) fn name(&mut self, session: &str) {
        session.clone_into(&mut self.session);
    }

    pub(crate) fn add(&mut self, line: &[u8]) {
        let mut all = std::mem::take(&mut self.lines).into_bytes();
        all.push(b'\n');
        all.extend_from_slice(line);
        self.lines = sha256_hex(&all);
    }

    /// 답이 있는 끝(`done`)의 봉인 — 판정과 기록의 수까지 묶는다. 한 칸만 바뀌어도 달라진다.
    fn seal(&self, answer: &str, n: usize) -> String {
        let all = json!([self.session, self.lines, "done", answer, n]);
        sha256_hex(all.to_string().as_bytes())
    }
}

/// 질문 하나의 끝. 옛 판은 모르는 종류라고 알리고 건너뛴다.
///
/// 답이 있으면 온전한지(`answer`), 그때까지의 기록의 수(`n`), 그것들과 세션과 앞에 적힌 줄의 해시(`of`)를 함께 적는다. 0.16.6 까지의 판은 세 칸을 쓰지 않는다고 알리고 끝은 그대로 읽는다.
pub(crate) fn end(how: Finish, n: usize, before: &Chain) -> String {
    let answer = match how {
        Finish::Done(Whole::Yes) => "whole",
        Finish::Done(Whole::Cut) => "cut",
        Finish::Done(Whole::Unknown) => "unknown",
        Finish::Stopped => return json!({"type": "end", "how": "stopped"}).to_string(),
        Finish::Failed => return json!({"type": "end", "how": "failed"}).to_string(),
        // 모르는 `how` 는 끝을 모르는 것으로 읽힌다. 칸을 더하면 그 줄을 읽지 못하는 판이 있다.
        Finish::Halted(why) => return json!({"type": "end", "how": why.name()}).to_string(),
    };
    json!({"type": "end", "how": "done", "answer": answer, "n": n, "of": before.seal(answer, n)})
        .to_string()
}

/// 답이 온전했나. `len` 과 `before` 는 지금까지 읽은 기록의 수와 줄의 해시 — 이것으로 다시 센 것이 적힌 것과 다르면 그 답의 판정인지 모른다.
fn whole(f: &mut Fields, len: usize, before: &Chain) -> Whole {
    let (answer, n, of) = (f.text("answer"), f.number("n"), f.text("of"));
    let Some(answer) = answer.filter(|a| n == Some(len) && of == Some(before.seal(a, len))) else {
        return Whole::Unknown;
    };
    match answer.as_str() {
        "whole" => Whole::Yes,
        "cut" => Whole::Cut,
        _ => Whole::Unknown,
    }
}

/// 도구의 끝. 적혀 있지 않거나 모르는 말이면 `None` — 짐작하지 않는다.
fn settled(f: &mut Fields) -> Option<Settled> {
    let ms = f.0.remove("ms").as_ref().and_then(Value::as_u64);
    let path = f.text("path");
    let how = match f.text("outcome")?.as_str() {
        "done" => How::Done,
        "failed" => How::Failed,
        "denied" => How::Denied,
        _ => return None,
    };
    Some(Settled { how, ms, path })
}

pub(crate) fn trim(before: usize) -> String {
    json!({"type": "trim", "before": before}).to_string()
}

pub(crate) fn link(provider: &str, dest: &str) -> String {
    json!({"type": "link", "provider": provider, "dest": dest}).to_string()
}

pub(crate) fn todo(items: &[TodoItem]) -> String {
    let items: Vec<Value> = items
        .iter()
        .map(|i| {
            json!({
                "state": match i.state {
                    TodoState::Pending => "pending",
                    TodoState::Doing => "doing",
                    TodoState::Done => "done",
                },
                "text": i.text,
            })
        })
        .collect();
    json!({"type": "todo", "items": items}).to_string()
}

/// `without` 은 이 요약을 만들 때 빼 두었거나 잃은 기록이다. 없으면 적지 않는다.
pub(crate) fn summary(before: usize, text: &str, without: &BTreeSet<usize>) -> String {
    let mut v = json!({"type": "summary", "before": before, "text": text});
    if !without.is_empty() {
        v["without"] = json!(without);
    }
    v.to_string()
}

/// 하위 에이전트의 기록 — `entry` 는 그 대화의 기록 한 줄(위의 꼴)이다. 부모의 대화에는 들어가지 않는다.
pub(crate) fn task(turn: usize, call_id: &str, agent: &str, entry: &str) -> String {
    let entry: Value = serde_json::from_str(entry).unwrap_or_default();
    json!({"type": "task", "turn": turn, "call_id": call_id, "agent": agent, "entry": entry})
        .to_string()
}

/// 꺼낸 필드는 지운다 — 남는 것이 모르는 필드다.
struct Fields(Map<String, Value>);

/// 같은 칸이 두 번 나오면 어느 것이 맞는지 모르므로 읽지 않는다.
impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Once;
        impl<'de> Visitor<'de> for Once {
            type Value = Fields;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("칸이 한 번씩만 나오는 객체")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fields, A::Error> {
                let mut fields = Map::new();
                while let Some((k, v)) = map.next_entry::<String, Value>()? {
                    if fields.insert(k, v).is_some() {
                        return Err(Error::custom("두 번 나온 칸"));
                    }
                }
                Ok(Fields(fields))
            }
        }
        d.deserialize_map(Once)
    }
}

impl Fields {
    fn parse(line: &[u8]) -> Option<Fields> {
        serde_json::from_slice(line).ok()
    }

    fn text(&mut self, k: &str) -> Option<String> {
        match self.0.remove(k)? {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    fn number(&mut self, k: &str) -> Option<usize> {
        self.0.remove(k)?.as_u64()?.try_into().ok()
    }
}

#[derive(Default)]
struct Notes {
    broken: Vec<usize>,
    fields: BTreeSet<String>,
    kinds: BTreeSet<String>,
    lost: usize,
    strays: usize,
}

impl Notes {
    fn leftover(&mut self, f: Fields) {
        self.fields.extend(f.0.into_iter().map(|(k, _)| k));
    }

    fn told(self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.broken.is_empty() {
            let shown: Vec<String> = self
                .broken
                .iter()
                .take(LINES_SHOWN)
                .map(usize::to_string)
                .collect();
            let more = if self.broken.len() > LINES_SHOWN {
                " …"
            } else {
                ""
            };
            out.push(format!(
                "깨진 줄 {}개를 건너뛰었습니다(줄 {}{more})",
                self.broken.len(),
                shown.join(", ")
            ));
        }
        if self.lost > 0 {
            out.push(format!("대화 기록 {}개가 빠져 있습니다", self.lost));
        }
        if self.strays > 0 {
            out.push(format!(
                "부른 기록이 없는 도구 결과 {}개는 모델에 보내지 않습니다",
                self.strays
            ));
        }
        let list = |s: BTreeSet<String>| s.into_iter().collect::<Vec<_>>().join(", ");
        if !self.kinds.is_empty() {
            out.push(format!(
                "모르는 종류의 기록을 건너뛰었습니다: {}",
                list(self.kinds)
            ));
        }
        if !self.fields.is_empty() {
            out.push(format!(
                "모르는 필드를 쓰지 않았습니다: {}",
                list(self.fields)
            ));
        }
        out
    }
}

fn calls(v: Value, notes: &mut Notes) -> Option<Vec<ToolCall>> {
    let Value::Array(list) = v else { return None };
    list.into_iter()
        .map(|c| {
            let Value::Object(c) = c else { return None };
            let mut f = Fields(c);
            let call = ToolCall {
                id: f.text("id")?,
                name: f.text("name")?,
                arguments: f.text("arguments")?,
            };
            notes.leftover(f);
            Some(call)
        })
        .collect()
}

/// 하위 에이전트의 기록에서 보일 것 — 부른 것과 그 결과. 다른 종류이거나 꼴이 다르면 보이지 않을 뿐이라 알리지 않는다.
fn inner(entry: Map<String, Value>) -> Option<(Message, Option<Settled>)> {
    let mut f = Fields(entry);
    let m = match f.text("type")?.as_str() {
        "assistant" => Some(Message::Assistant {
            text: String::new(),
            tool_calls: calls(f.0.remove("tool_calls")?, &mut Notes::default())?,
        }),
        "tool" => Some(Message::Tool {
            call_id: f.text("call_id")?,
            content: f.text("content")?,
        }),
        _ => None,
    };
    Some((m?, settled(&mut f)))
}

/// 붙은 곳을 적은 줄의 표.
const LINK: &[u8] = br#""type":"link""#;

/// 기록 한 줄. 꼴이 다르면 `None`.
fn apply(line: &[u8], before: &Chain, c: &mut Conversation, notes: &mut Notes) -> Option<()> {
    let mut f = Fields::parse(line)?;
    let kind = f.text("type")?;
    let done = match kind.as_str() {
        "trim" => c.restore_trim(f.number("before")?),
        "summary" => {
            // 읽지 못하면 빼지 않은 요약으로 본다.
            let without = f.0.remove("without").map(serde_json::from_value);
            let without = without.and_then(Result::ok).unwrap_or_default();
            c.restore_summary(f.number("before")?, f.text("text")?, without)
        }
        "todo" => {
            let Value::Array(list) = f.0.remove("items")? else {
                return None;
            };
            if list.len() > ITEMS_MAX {
                return None;
            }
            let items = list
                .into_iter()
                .map(|item| {
                    let Value::Object(item) = item else {
                        return None;
                    };
                    let mut f = Fields(item);
                    let state = match f.text("state")?.as_str() {
                        "pending" => TodoState::Pending,
                        "doing" => TodoState::Doing,
                        "done" => TodoState::Done,
                        _ => return None,
                    };
                    let text = f.text("text")?;
                    // 잘린 글은 `…` 하나만큼 더 길다.
                    if text.chars().count() > TEXT_MAX + 1 {
                        return None;
                    }
                    notes.leftover(f);
                    Some(TodoItem { state, text })
                })
                .collect::<Option<Vec<_>>>()?;
            c.restore_todos(items);
            true
        }
        "link" => {
            let provider = f.text("provider")?;
            let dest = f.text("dest")?;
            !provider.is_empty() && !dest.is_empty() && c.restore_link(provider, dest)
        }
        // 부모의 메시지 열에는 결과(`tool`)만 들어간다. 이것은 다시 연 대화를 보일 때만 쓴다.
        "task" => {
            let turn = f.number("turn")?;
            let call_id = f.text("call_id")?;
            f.text("agent")?;
            let Value::Object(entry) = f.0.remove("entry")? else {
                return None;
            };
            if let Some((m, settled)) = inner(entry) {
                c.restore_task(turn, call_id, m, settled);
            }
            true
        }
        "end" => {
            // 모르는 말이면 끝을 모르는 것으로 둔다.
            c.restore_end(match f.text("how")?.as_str() {
                "done" => Some(Finish::Done(whole(&mut f, c.len(), before))),
                "stopped" => Some(Finish::Stopped),
                "failed" => Some(Finish::Failed),
                how => Halt::named(how).map(Finish::Halted),
            });
            true
        }
        "user" | "assistant" | "tool" => {
            let n = f.number("n")?;
            let lost = n.checked_sub(c.len()).filter(|g| *g <= GAP_MAX)?;
            let m = match kind.as_str() {
                "user" => Message::User(f.text("text")?),
                "assistant" => Message::Assistant {
                    text: f.text("text")?,
                    tool_calls: calls(f.0.remove("tool_calls")?, notes)?,
                },
                _ => Message::Tool {
                    call_id: f.text("call_id")?,
                    content: f.text("content")?,
                },
            };
            notes.lost += lost;
            let is_question = matches!(m, Message::User(_));
            let is_result = matches!(m, Message::Tool { .. });
            c.restore(n, m);
            if is_question {
                c.restore_model(f.text("model"));
            }
            if is_result && let Some(settled) = settled(&mut f) {
                c.restore_settled(n, settled);
            }
            if let Some(from) = f.0.remove("origin") {
                c.restore_received(n, Received::parse(&from));
            } else if is_question && let Some(typed) = f.text("typed") {
                c.restore_typed(n, typed);
            }
            true
        }
        _ => {
            notes.kinds.insert(kind);
            return Some(());
        }
    };
    notes.leftover(f);
    done.then_some(())
}

fn header(line: &[u8], notes: &mut Notes) -> Result<Header, String> {
    const BAD: &str = "세션 파일의 첫 줄을 읽지 못했습니다";
    let mut f = Fields::parse(line).ok_or(BAD)?;
    if f.text("type").as_deref() != Some("session") {
        return Err(BAD.to_owned());
    }
    match f.0.remove("version").as_ref().and_then(Value::as_u64) {
        Some(VERSION) => {}
        Some(v) if v > VERSION => {
            return Err(format!(
                "더 새로운 판이 쓴 세션입니다(형식 {v}, 이 판은 {VERSION}) — openmake-code 를 올린 뒤 여세요"
            ));
        }
        _ => return Err(BAD.to_owned()),
    }
    let h = Header {
        id: f.text("id").ok_or(BAD)?,
        folder: f.text("folder").ok_or(BAD)?,
        created: f.text("created").ok_or(BAD)?,
    };
    notes.leftover(f);
    Ok(h)
}

/// 세션 파일 하나를 읽는다. 열 수 없는 것이면 까닭.
pub fn load(bytes: &[u8]) -> Result<Loaded, String> {
    let mut notes = Notes::default();
    let mut lines = bytes.split(|b| *b == b'\n');
    let header = header(lines.next().unwrap_or_default(), &mut notes)?;
    let mut conversation = Conversation::default();
    let mut chain = Chain::default();
    chain.name(&header.id);
    for (i, line) in lines.enumerate().filter(|(_, line)| !line.is_empty()) {
        let read = apply(line, &chain, &mut conversation, &mut notes);
        chain.add(line);
        if read.is_none() {
            notes.broken.push(i + 2);
            // 그 앞에 적힌 곳은 마지막으로 붙은 곳이 아니다.
            if line.windows(LINK.len()).any(|w| w == LINK) {
                conversation.restore_link(String::new(), String::new());
            }
        }
    }
    conversation.restore_chain(chain);
    notes.strays = conversation.strays();
    let notices = notes.told();
    if !notices.is_empty() {
        conversation.doubt_ends();
    }
    Ok(Loaded {
        header,
        conversation,
        notices,
    })
}
