//! `todo` 도구의 알맹이 — 목록을 읽고 모델에 돌려줄 글을 만든다. 화면 표시는 부르는 쪽 몫이다.

use serde_json::{Value, json};

use crate::spec::not_run;

pub(crate) const TODO: &str = "todo";
pub(crate) const ITEMS_MAX: usize = 50;
/// 항목 하나의 글자 수 상한.
pub(crate) const TEXT_MAX: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TodoState {
    Pending,
    Doing,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoItem {
    pub state: TodoState,
    pub text: String,
}

/// `spec::definition`과 같은 꼴의 JSON — 인자는 글 `items` 하나.
pub(crate) fn definition() -> Value {
    json!({"type": "function", "function": {
        "name": TODO,
        "description": "Keep a short plan for multi-step work. Send the whole list every time: one item per line, starting with \"[ ]\" (to do), \"[~]\" (in progress) or \"[x]\" (done). An empty list clears it.",
        "parameters": {"type": "object",
            "properties": {"items": {"type": "string",
                "description": "The whole list, one item per line"}},
            "required": ["items"]},
    }})
}

/// `{"items": "[ ] a\n[~] b\n[x] c"}` — 표시가 없는 줄은 Pending, 빈 줄은 버린다.
/// 상한을 넘으면 거절하지 않고 자른다. 둘째는 잘랐는가다.
pub(crate) fn parse(arguments: &str) -> Result<(Vec<TodoItem>, bool), String> {
    let given: Value = serde_json::from_str(arguments)
        .map_err(|_| not_run("인자가 온전한 JSON 객체가 아닙니다"))?;
    let Some(items) = given.get("items").and_then(Value::as_str) else {
        return Err(not_run("필수 인자가 없습니다: items"));
    };
    let mut out = Vec::new();
    for line in items.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if out.len() >= ITEMS_MAX {
            return Ok((out, true));
        }
        out.push(item(line));
    }
    Ok((out, false))
}

fn item(line: &str) -> TodoItem {
    let line = strip_bullet(line);
    let (state, text) = match line.split_at_checked(3) {
        Some(("[ ]", rest)) => (TodoState::Pending, rest),
        Some(("[~]", rest)) => (TodoState::Doing, rest),
        Some(("[x]" | "[X]", rest)) => (TodoState::Done, rest),
        _ => (TodoState::Pending, line),
    };
    TodoItem {
        state,
        text: fit(text.trim()),
    }
}

/// 앞의 `- `·`* `·`3. ` 같은 목록 표시를 뗀다.
fn strip_bullet(line: &str) -> &str {
    if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        return rest.trim_start();
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && let Some(rest) = line[digits..].strip_prefix(". ")
    {
        return rest.trim_start();
    }
    line
}

/// 항목의 글은 여기까지 — 넘으면 자르고 `…` 를 붙인다.
pub(crate) fn fit(text: &str) -> String {
    if text.chars().count() <= TEXT_MAX {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(TEXT_MAX).collect();
    out.push('…');
    out
}

/// 자른 목록 뒤에 붙일 글.
pub(crate) const CUT: &str = "\n(only the first 50 items were kept)";

/// 모델에 돌려줄 글 — 받아들인 목록과 수.
pub(crate) fn shown(items: &[TodoItem]) -> String {
    if items.is_empty() {
        return "Todo list cleared (0 items).".to_owned();
    }
    let mut out = format!("Todo list ({} items):", items.len());
    for item in items {
        let mark = match item.state {
            TodoState::Pending => "[ ]",
            TodoState::Doing => "[~]",
            TodoState::Done => "[x]",
        };
        out.push_str(&format!("\n{mark} {}", item.text));
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn parsed(items: &str) -> Vec<TodoItem> {
        parse(&json!({"items": items}).to_string()).unwrap().0
    }

    #[test]
    fn marks_and_bullets_are_read() {
        let items = parsed("[ ] 뼈대\n[~] 라우팅\n[x] 시험");
        assert_eq!(
            items.iter().map(|i| i.state).collect::<Vec<_>>(),
            [TodoState::Pending, TodoState::Doing, TodoState::Done]
        );
        let items = parsed("- [x] 뼈대\n* 라우팅\n3. 폼");
        assert_eq!(
            items
                .iter()
                .map(|i| (i.state, i.text.as_str()))
                .collect::<Vec<_>>(),
            [
                (TodoState::Done, "뼈대"),
                (TodoState::Pending, "라우팅"),
                (TodoState::Pending, "폼"),
            ]
        );
        let items = parsed("[X] a\n[-] b\n\n그냥");
        assert_eq!(items[0].state, TodoState::Done);
        assert_eq!(
            (items[1].state, items[1].text.as_str()),
            (TodoState::Pending, "[-] b")
        );
        assert_eq!(items.len(), 3);
        assert!(parsed("").is_empty());
        // 하는 중이 둘 이상이어도 받는다.
        assert_eq!(parsed("[~] a\n[~] b").len(), 2);
    }

    #[test]
    fn limits_cut_instead_of_refusing() {
        let many = (0..51)
            .map(|i| format!("[ ] {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let of = |text: &str| parse(&json!({ "items": text }).to_string()).unwrap();
        let (items, cut) = of(&many);
        assert_eq!((items.len(), cut), (ITEMS_MAX, true));
        // 딱 상한이면 자른 것이 없다 — 뒤의 빈 줄도 항목이 아니다.
        let (whole, _) = many.rsplit_once('\n').unwrap();
        let (items, cut) = of(&format!("{whole}\n\n"));
        assert_eq!((items.len(), cut), (ITEMS_MAX, false));
        let long = "가".repeat(201);
        let items = parsed(&format!("[ ] {long}"));
        assert_eq!(items[0].text.chars().count(), TEXT_MAX + 1);
        assert!(items[0].text.ends_with('…'));
    }

    #[test]
    fn broken_arguments_are_errors() {
        assert!(parse("{").is_err());
        assert!(parse("{}").is_err());
        assert!(parse(r#"{"items":7}"#).is_err());
        assert_eq!(definition()["function"]["name"], TODO);
    }
}
