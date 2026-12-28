//! 로컬 에이전트의 진행 표시 — 답은 표준 출력, 나머지는 표준 오류. 모델이 준 글은 모두 보이는 꼴(`visible`)로 찍는다.

use omk_agent::{Event, TodoItem, TodoState, ToolCall, ToolResult};
use omk_bridge_host::visible;
use serde_json::Value;

use crate::{out, text};
use omk_desk::front::Progress;
use omk_desk::shown;

/// 줄 단위 화면의 진행 줄에 보일 인자 — 핵심만 고르는 `shown::args` 와 달리 원문 그대로다. 파일 내용은 싣지 않는다(확인 창이 보인다).
fn shown_args(c: &ToolCall) -> String {
    let args = match serde_json::from_str::<Value>(&c.arguments) {
        Ok(v) if v.is_object() && ["write", "edit"].contains(&c.name.as_str()) => {
            v["path"].as_str().unwrap_or("").to_owned()
        }
        Err(_) if !c.arguments.is_empty() => "(깨진 인자)".to_owned(),
        _ => c.arguments.clone(),
    };
    visible::line(&text::head16(&args, shown::SHOWN))
}

/// 할 일 한 줄 — `할 일 2/5 — ▶ 라우팅`. 목록이 없으면 비었다. 항목은 모델의 글이다.
pub(crate) fn todo_line(items: &[TodoItem]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let done = items.iter().filter(|i| i.state == TodoState::Done).count();
    let doing = items.iter().find(|i| i.state == TodoState::Doing);
    let doing = doing.map_or(String::new(), |i| {
        format!(" — ▶ {}", visible::line(&i.text))
    });
    format!("할 일 {done}/{}{doing}", items.len())
}

/// `/todo` 의 줄들.
pub(crate) fn todo_lines(items: &[TodoItem]) -> Vec<String> {
    items
        .iter()
        .map(|i| {
            let mark = match i.state {
                TodoState::Pending => "○",
                TodoState::Doing => "▶",
                TodoState::Done => "✓",
            };
            format!("{mark} {}", visible::line(&i.text))
        })
        .collect()
}

/// 도구와 답이 아닌 진행의 문구.
pub(crate) fn note(e: &Event<'_>) -> Option<String> {
    Some(match e {
        Event::Waiting(secs) => {
            format!("요청이 너무 잦아 {secs}초 기다렸다가 다시 부릅니다…")
        }
        Event::Todo(items) if !items.is_empty() => todo_line(items),
        Event::Summarizing => "대화의 앞부분을 요약하는 중…".to_owned(),
        Event::Compacted(c) => format!(
            "컨텍스트를 줄였습니다: 약 {} → {} 토큰({})",
            c.before,
            c.after,
            if c.summarized {
                "앞부분을 요약으로 바꿈"
            } else {
                "오래된 도구 결과 생략"
            }
        ),
        Event::NotSaved(e) => format!(
            "\x1b[33m주의: 이 대화는 이제 저장되지 않습니다 — {}\x1b[0m",
            visible::line(e)
        ),
        _ => return None,
    })
}

/// 진행을 찍는다 — 답은 표준 출력, 나머지는 표준 오류.
#[derive(Default)]
pub(crate) struct Screen {
    open_line: bool,
    /// 대화형 — 도구 호출마다 끝난 뒤 한 줄(성공·실패)로 보인다.
    live: bool,
}

impl Screen {
    pub(crate) fn live() -> Screen {
        Screen {
            live: true,
            ..Screen::default()
        }
    }

    /// 이 알림에 찍을 줄. 찍지 않을 것은 `None`.
    fn line(&self, e: &Event<'_>) -> Option<String> {
        Some(match e {
            Event::Text(_)
            | Event::TurnEnd
            | Event::Task(..)
            | Event::Used(_)
            // `guidance` 의 `tell` 이 알린다 — 질문마다 되풀이하지 않는다.
            | Event::Guided(_) => return None,
            // 오래 걸릴 수 있는 것만 시작을 알린다.
            Event::ToolStart(c) if self.live => {
                if !["exec", "diagnostics", "task"].contains(&c.name.as_str()) && !shown::is_mcp(c) {
                    return None;
                }
                format!("\x1b[2m· {}\x1b[0m", shown::call(c))
            }
            Event::ToolEnd(c, r) if self.live => tool_line(c, r),
            Event::ToolStart(c) => format!(
                "· {} {}",
                visible::line(&text::head16(&c.name, shown::SHOWN)),
                shown_args(c)
            ),
            Event::ToolEnd(_, r) if !r.ok => format!("  실패: {}", shown::first_line(&r.text)),
            Event::ToolEnd(c, r) if shown::is_change(c) => {
                format!("  {}", shown::first_line(&r.text))
            }
            Event::ToolEnd(..) => return None,
            e @ (Event::Waiting(_)
            | Event::Todo(_)
            | Event::Summarizing
            | Event::Compacted(_)
            | Event::NotSaved(_)) => return note(e),
            // 새 알림 — 줄 단위 화면에 보일 것은 그 알림을 더한 작업이 정한다.
            _ => return None,
        })
    }

    fn progress(&self, e: &Event<'_>, indent: &str) {
        if let Some(line) = self.line(e) {
            out::err(&format!("{indent}{line}"));
        }
    }
}

impl Progress for Screen {
    fn close_line(&mut self) {
        if std::mem::take(&mut self.open_line) {
            out::say("");
        }
    }

    fn show(&mut self, e: &Event<'_>) {
        match e {
            Event::Text(t) => {
                out::raw(&visible::text(t));
                self.open_line = true;
            }
            Event::TurnEnd => self.close_line(),
            // 하위 에이전트의 글은 부모가 받는다 — 진행만 들여 써서 보인다.
            Event::Task(_, e) => self.progress(e, "    "),
            e => self.progress(e, ""),
        }
    }
}

/// 끝난 도구 호출 한 줄.
pub(crate) fn tool_line(c: &ToolCall, r: &ToolResult) -> String {
    let mark = if r.ok {
        "\x1b[32m✓\x1b[0m"
    } else {
        "\x1b[31m✗\x1b[0m"
    };
    let more = shown::result(c, r).map_or(String::new(), |t| format!(" — {t}"));
    format!("{mark} {}{more}", shown::call(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_mode_shows_the_todo_line() {
        let item = |text: &str, state| TodoItem {
            text: text.to_owned(),
            state,
        };
        let items = [
            item("읽기", TodoState::Done),
            item("고치\u{1b}[2J기", TodoState::Doing),
        ];
        for screen in [Screen::live(), Screen::default()] {
            assert_eq!(
                screen.line(&Event::Todo(&items)).as_deref(),
                Some("할 일 1/2 — ▶ 고치\\x1b[2J기")
            );
            assert_eq!(screen.line(&Event::Todo(&[])), None);
        }
    }
}
