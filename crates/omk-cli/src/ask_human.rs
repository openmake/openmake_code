//! ask_human 구조화 질문 — 터미널 표시·입력 해석(입출력 없음). 서버는 질문 여러 개·선택지·권장안을 승인 인자의 `questions` 에 싣고 같은
//! 내용을 줄글(`question`)로도 넣는다. 답변 글의 모양은 웹 `hitl-question.ts` 와 같아야 모델이 같은 결과를 받는다.

use omk_bridge_conn::js_string::trim;
use serde_json::{Map, Value};

pub(crate) type Args = Map<String, Value>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Question {
    pub(crate) question: String,
    pub(crate) options: Vec<String>,
    /// options 중 하나.
    pub(crate) recommended: Option<String>,
}

/// 터미널 제어 문자(ESC·BEL 등)를 지운다 — 질문·선택지는 모델이 쓴 글이다. 줄바꿈·탭은 둔다.
pub(crate) fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\0'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'))
        .collect()
}

/// 비어 있지 않은 글만.
pub(crate) fn texts(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// 인자의 `questions` 를 읽는다. 없거나 모양이 다르면 `None`.
pub(crate) fn structured(args: &Args) -> Option<(String, Vec<Question>)> {
    let mut questions = Vec::new();
    for raw in args.get("questions")?.as_array()? {
        let question = raw.get("question")?.as_str()?;
        if question.is_empty() {
            return None;
        }
        let options = texts(raw.get("options"));
        let recommended = raw
            .get("recommended")
            .and_then(Value::as_str)
            .filter(|r| options.iter().any(|o| o == r))
            .map(str::to_owned);
        questions.push(Question {
            question: question.to_owned(),
            options,
            recommended,
        });
    }
    if questions.is_empty() {
        return None;
    }
    let intro = args.get("intro").and_then(Value::as_str).unwrap_or("");
    Some((intro.to_owned(), questions))
}

/// 줄글 질문(`question`) — 구조가 없을 때 보여 준다.
pub(crate) fn question_text(args: &Args) -> String {
    let q = args.get("question").and_then(Value::as_str).unwrap_or("");
    trim(&clean(q)).to_owned()
}

/// 질문 하나의 표시 글 — 선택지는 번호 목록, 권장안에는 표시. 질문이 여럿이면 순번을 앞에 붙인다.
pub(crate) fn render(q: &Question, index: usize, total: usize) -> String {
    let mut out = if total > 1 {
        format!("[{}/{total}] ", index + 1)
    } else {
        String::new()
    };
    out.push_str(&clean(&q.question));
    for (i, o) in q.options.iter().enumerate() {
        let mark = if q.recommended.as_ref() == Some(o) {
            " (권장)"
        } else {
            ""
        };
        out.push_str(&format!("\n  {}) {}{mark}", i + 1, clean(o)));
    }
    out
}

/// 입력 줄 앞의 안내.
pub(crate) fn input_hint(q: &Question) -> String {
    match q.options.len() {
        0 => "답변 입력: ".to_owned(),
        n => format!(
            "번호(1-{n}) 또는 직접 입력{}: ",
            if q.recommended.is_some() {
                ", Enter=권장안"
            } else {
                ""
            }
        ),
    }
}

/// 입력 한 줄 → 답. 번호는 그 선택지, 빈 입력은 권장안, 그 밖의 글은 직접 입력. 답이 안 되면 다시 물을 안내(`Err`).
pub(crate) fn interpret(q: &Question, input: &str) -> Result<String, String> {
    let text = trim(input);
    if text.is_empty() {
        return q
            .recommended
            .clone()
            .ok_or_else(|| "답을 입력하세요.".to_owned());
    }
    if !q.options.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        return pick(&q.options, text).cloned().ok_or_else(|| {
            format!(
                "1-{} 사이의 번호를 고르거나 답을 직접 입력하세요.",
                q.options.len()
            )
        });
    }
    Ok(text.to_owned())
}

/// 1부터 세는 번호로 고른다.
pub(crate) fn pick<'a, T>(items: &'a [T], number: &str) -> Option<&'a T> {
    items.get(number.parse::<usize>().ok()?.checked_sub(1)?)
}

/// 질문별 답을 답변 글 하나로 엮는다 — 답변 채널은 글 하나다. 질문이 하나면 답 그대로.
pub(crate) fn compose(picks: &[String]) -> String {
    if let [one] = picks {
        return one.clone();
    }
    picks
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.is_empty())
        .map(|(i, p)| format!("{}) {p}", i + 1))
        .collect::<Vec<_>>()
        .join("; ")
}
