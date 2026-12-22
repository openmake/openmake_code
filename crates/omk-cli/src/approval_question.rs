//! 서버 승인 대기 한 건을 터미널에서 어떻게 받을지 — 판정·표시 글·입력 해석(입출력 없음).
//!
//! 승인 대기에는 도구 실행 승인과 **질문**이 섞여 온다. 질문을 y/n 으로 받으면 뜻이 바뀐다 — 서버는 글 없는 승인을 질문마다 다르게 읽는다
//! (ask_human: 답 없이 진행, model_switch: 로컬 모델로 계속, mcp_elicit: 빈 답으로 수락, 넘겨받기: 질문이 닫혀 웹에서 돌려줄 수 없다).
//! 그래서 질문은 종류마다 답을 받는 방식을 따로 둔다. 자세한 까닭은 Node 판 `approval-question.ts` 머리 주석.

use omk_bridge_conn::js_string::{is_js_whitespace, trim};
use omk_bridge_host::visible;
use serde_json::{Map, Value};

use crate::ask_human::{Args, pick, structured, texts};

const ASK_HUMAN_TOOL: &str = "ask_human";
const ELICIT_TOOL: &str = "mcp_elicit";
/// 역할 모델 전환 질문 — 서버 `MODEL_SWITCH_QUESTION_TOOL`.
const MODEL_SWITCH_TOOL: &str = "model_switch";
/// 역할 모델 전환 선택지 이름 — 웹·iOS·서버와 같은 말.
const MODEL_SWITCH_LABELS: [(&str, &str); 4] = [
    ("local_once", "로컬 모델로 계속"),
    ("local_always", "이 역할은 앞으로도 로컬로"),
    ("retry", "다시 시도"),
    ("abort", "작업 중단"),
];
/// 글 답 질문에서 거절로 읽는 입력 — 글 답("n"·"아니요")과 겹치지 않게 빗금으로 시작한다.
const REJECT_INPUTS: [&str; 2] = ["/거절", "/reject"];

pub(crate) const TOOL_CHOICES: &str = "y=승인 / n=거부";
pub(crate) const APPROVAL_CHOICES: &str = "y=승인 / n=거절";
pub(crate) const HANDOFF_CHOICES: &str = "n=거절 / Enter=웹에서 이어 하기";
pub(crate) const TEXT_HINT: &str = "답변 입력 (/거절=거절)";
pub(crate) const REJECT_HINT: &str = "거절하려면 /거절 을 입력하세요.";
pub(crate) const HANDOFF_NOTICE: &str = "이 질문은 웹에서 이어 주세요. 웹 작업 화면의 ‘브라우저 열기’로 에이전트가 쓰던 브라우저를 넘겨받아 마친 뒤 ‘완료하고 돌려주기’로 답해요. 터미널에서는 거절만 할 수 있어요.";
pub(crate) const HANDOFF_LEFT: &str = "웹에서 답하기를 기다립니다.";
const NEED_ANSWER: &str = "답을 입력하세요. 거절하려면 /거절 을 입력하세요.";

/// 답을 받는 방식.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// 도구 실행 승인(y/n)
    Tool,
    /// 정해진 선택지(번호)
    Choices,
    /// 승인·거절형 질문(y/n)
    Approval,
    /// 웹에서만 답할 수 있는 질문(안내 + 거절)
    BrowserHandoff,
    /// 질문 여러 개·선택지(번호 또는 글)
    Structured,
    /// 외부 MCP 서버 입력 요청(글)
    Elicit,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Choice {
    pub(crate) id: String,
    /// 보이는 꼴 — 화면에 찍고, 사용자가 이름으로 답하면 이것과 견준다.
    pub(crate) label: String,
}

/// 질문 인자의 선택지 — 서버가 준 순서 그대로. 이름은 표 → 서버 이름 → id.
pub(crate) fn choices(tool: &str, args: &Args) -> Vec<Choice> {
    let sent = args.get("answerChoiceLabels");
    texts(args.get("answerChoices"))
        .into_iter()
        .map(|id| {
            let known = MODEL_SWITCH_LABELS
                .iter()
                .find(|(k, _)| tool == MODEL_SWITCH_TOOL && *k == id)
                .map(|(_, l)| *l);
            let label = known
                .or_else(|| {
                    sent.and_then(|s| s.get(&id))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or(&id);
            Choice {
                label: visible::line(label),
                id,
            }
        })
        .collect()
}

/// 순서: 도구 승인 → 정해진 선택지 → (ask_human 만) 넘겨받기 → 승인·거절 → 구조화 → 글. 넘겨받기를 승인·거절보다 앞에 둔다 —
/// 넘겨받기 질문을 승인하면 질문이 닫혀 웹에서 마친 일을 돌려줄 수 없다.
pub(crate) fn kind(tool: &str, args: &Args) -> Kind {
    if ![ASK_HUMAN_TOOL, ELICIT_TOOL, MODEL_SWITCH_TOOL].contains(&tool) {
        return Kind::Tool;
    }
    if !choices(tool, args).is_empty() {
        return Kind::Choices;
    }
    if tool == ELICIT_TOOL {
        return Kind::Elicit;
    }
    if tool != ASK_HUMAN_TOOL {
        return Kind::Text;
    }
    let is = |k: &str, v: &str| args.get(k).and_then(Value::as_str) == Some(v);
    if is("handoff", "browser") {
        Kind::BrowserHandoff
    } else if is("answerMode", "approval") {
        Kind::Approval
    } else if structured(args).is_some() {
        Kind::Structured
    } else {
        Kind::Text
    }
}

/// `/^\s*1\s*[).]\s/` — 서버가 줄글에 붙인 번호 목록의 첫 줄.
fn starts_list(line: &str) -> bool {
    line.trim_start_matches(is_js_whitespace)
        .strip_prefix('1')
        .map(|r| r.trim_start_matches(is_js_whitespace))
        .and_then(|r| r.strip_prefix([')', '.']))
        .is_some_and(|r| r.starts_with(is_js_whitespace))
}

/// 선택지 질문의 줄글에서 번호 목록과 그 뒤를 떼어 낸 앞부분 — 목록은 선택지 이름으로 다시 그린다. 목록이 없으면 줄글 전체.
pub(crate) fn choice_intro(question: &str) -> String {
    let lines: Vec<&str> = question.split('\n').collect();
    let end = match lines.iter().position(|l| starts_list(l)) {
        Some(at) if at > 0 => at,
        _ => lines.len(),
    };
    trim(&lines[..end].join("\n")).to_owned()
}

pub(crate) fn render_choices(choices: &[Choice]) -> String {
    choices
        .iter()
        .enumerate()
        .map(|(i, c)| format!("  {}) {}", i + 1, c.label))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn choice_hint(n: usize) -> String {
    format!("번호(1-{n}) 또는 선택지 이름")
}

fn norm(s: &str) -> String {
    trim(s).to_lowercase()
}

/// 입력 한 줄 → 선택지 id. 번호(`2`·`2)`·`2.`·`2번`)·id·이름을 받는다. 빈 입력·모르는 답은 다시 묻는다(`Err`) — 동의 없이 고르지 않는다.
pub(crate) fn interpret_choice(choices: &[Choice], input: &str) -> Result<String, String> {
    let t = norm(input);
    let miss = || {
        format!(
            "1-{} 사이의 번호나 선택지 이름으로 고르세요.",
            choices.len()
        )
    };
    let number = t.trim_end_matches(|c: char| !c.is_ascii_digit());
    let rest = trim(&t[number.len()..]);
    let hit = if !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
        && ["", ")", ".", "번"].contains(&rest)
    {
        pick(choices, number)
    } else {
        choices
            .iter()
            .find(|c| !t.is_empty() && (norm(&c.id) == t || norm(&c.label) == t))
    };
    hit.map(|c| c.id.clone()).ok_or_else(miss)
}

pub(crate) fn is_reject(input: &str) -> bool {
    REJECT_INPUTS.contains(&norm(input).as_str())
}

/// 글 답 질문의 입력 한 줄. 빈 답은 서버가 받지 않고 승인으로 바꾸면 답 없이 진행되므로 다시 묻는다.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TextAnswer {
    Answer(String),
    Reject,
    Retry(&'static str),
}

pub(crate) fn interpret_text(input: &str) -> TextAnswer {
    if is_reject(input) {
        return TextAnswer::Reject;
    }
    match trim(input) {
        "" => TextAnswer::Retry(NEED_ANSWER),
        t => TextAnswer::Answer(t.to_owned()),
    }
}

/// y·yes 만 승인, 그 밖은 거절.
pub(crate) fn is_yes(input: &str) -> bool {
    matches!(norm(input).as_str(), "y" | "yes")
}

/// 넘겨받기 질문을 거절하는 입력인가(n·no·/거절). 그 밖은 그대로 둔다 — 실수로 친 y 가 질문을 닫지 않게 승인은 없다.
pub(crate) fn rejects_handoff(input: &str) -> bool {
    matches!(norm(input).as_str(), "n" | "no") || is_reject(input)
}

/// mcp_elicit 답변 안내 — 서버 이름·항목(필수는 *)·항목이 둘 이상이면 JSON 예시. 항목 이름은 외부 MCP 서버가 정한 글이라 한 줄로 고쳐 보인다.
/// 항목 순서는 이름순이다(`omk-api` 의 인자 표가 이름순으로 담는다 — Node 판은 서버가 준 순서).
pub(crate) fn elicit_hint(args: &Args) -> String {
    let schema = args.get("requestedSchema");
    let empty = Map::new();
    let props = schema
        .and_then(|s| s.get("properties"))
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let required = texts(schema.and_then(|s| s.get("required")));
    let fields: Vec<String> = props
        .keys()
        .map(|k| format!("{k}{}", if required.contains(k) { "*" } else { "" }))
        .collect();
    let server = args.get("server").and_then(Value::as_str).unwrap_or("");
    let mut hint = format!(
        "{server} 서버의 입력 요청 · 항목: {}",
        if fields.is_empty() {
            "-".to_owned()
        } else {
            fields.join(", ")
        }
    );
    if props.len() > 1 {
        let example: Map<String, Value> = props
            .iter()
            .map(|(k, p)| {
                let textual = match p.get("type") {
                    None | Some(Value::Null) => true,
                    Some(t) => t == "string" || t == "",
                };
                (
                    k.clone(),
                    if textual {
                        Value::from("…")
                    } else {
                        Value::from(0)
                    },
                )
            })
            .collect();
        hint.push_str(&format!(
            " · 항목이 둘 이상이면 JSON 으로 답하세요: {}",
            Value::Object(example)
        ));
    }
    visible::line(&hint)
}
