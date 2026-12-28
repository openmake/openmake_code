//! 알림 글 — 작업 종료, 승인 대기, 질문(0.7.2 와 같은 뜻과 문구). 누르면 웹의 작업 상세가 열린다.

use omk_bridge_host::visible;
use url::form_urlencoded;

use crate::key;
use crate::l10n::Text;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// 같은 식별자의 알림은 새 것이 옛 것을 대신한다.
    pub id: String,
    pub title: Text,
    pub body: Text,
    pub sound: bool,
    pub click: Click,
}

/// 알림을 눌렀을 때 여는 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Click {
    /// 웹의 작업(없으면 웹 첫 화면).
    Web(Option<String>),
    /// 이 PC 의 대화 창. 묻는 것이 있으면 확인 창도 앞으로 온다.
    Chat,
}

/// 이 PC 의 대화가 허락을 기다린다는 알림. 물음이 여럿이어도 하나다.
pub const CHAT_ASKS: &str = "chat-asks";
/// 이 PC 의 대화가 끝났다는 알림.
pub const CHAT_END: &str = "chat-end";

pub fn chat_asks() -> Notice {
    Notice {
        id: CHAT_ASKS.to_owned(),
        title: Text::key(key!("notify.chatAsks.title")),
        body: Text::key(key!("notify.chatAsks.body")),
        sound: true,
        click: Click::Chat,
    }
}

pub fn chat_end(ok: bool) -> Notice {
    let title = if ok {
        key!("notify.chatEnd.title")
    } else {
        key!("notify.chatFailed.title")
    };
    Notice {
        id: CHAT_END.to_owned(),
        title: Text::key(title),
        body: Text::key(key!("notify.chatEnd.body")),
        sound: false,
        click: Click::Chat,
    }
}

/// 승인 대기 알림의 식별자 — 작업마다 하나.
pub fn approval_id(task_id: &str) -> String {
    format!("approval-{task_id}")
}

pub fn task_end(task_id: Option<&str>, seq: u64) -> Notice {
    Notice {
        id: task_id.map_or_else(|| format!("task-end-{seq}"), str::to_owned),
        title: Text::key(key!("notify.taskEnd.title")),
        body: Text::key(key!("notify.taskEnd.body")),
        sound: false,
        click: Click::Web(task_id.map(str::to_owned)),
    }
}

/// 허용한 명령이 만료·취소로 실행되지 않았다 — 확인 창은 이미 닫혔으므로 알림으로 말한다. CLI 가 찍는 줄과 같은 글이다.
pub fn exec_abandoned() -> Notice {
    Notice {
        id: "exec-abandoned".to_owned(),
        title: Text::key(key!("confirm.window")),
        body: Text::key(key!("notify.execAbandoned.body")),
        sound: false,
        click: Click::Web(None),
    }
}

/// 사용자가 허용한 서버에 암호화 없이 붙었다 — 붙을 때마다 다시 말한다.
pub fn insecure(server: &str) -> Notice {
    Notice {
        id: "insecure-http".to_owned(),
        title: Text::key(key!("notify.insecure.title")),
        body: Text::with(key!("notify.insecure.body"), visible::line(server)),
        sound: false,
        click: Click::Web(None),
    }
}

/// `question` 은 서버가 실은 질문 종류, `excerpt` 는 질문의 앞부분. 질문 정보를 싣지 않는 옛 서버의 `ask_human` 도 질문으로 본다.
pub fn approval(
    task_id: &str,
    tool_name: &str,
    question: Option<&str>,
    excerpt: Option<&str>,
) -> Notice {
    let kind = question.or((tool_name == "ask_human").then_some("ask"));
    let about = |t: Text| Text::Key(key!("notify.question.bodyAbout"), vec![t]);
    let (title, body) = match (kind, excerpt) {
        (None, _) => (
            key!("notify.approval.title"),
            Text::with(key!("notify.approval.body"), visible::line(tool_name)),
        ),
        (Some("model_switch"), _) => (
            key!("notify.question.title"),
            about(Text::key(key!("notify.question.modelSwitch"))),
        ),
        (Some(_), Some(e)) if !e.is_empty() => (
            key!("notify.question.title"),
            about(Text::Raw(visible::line(e))),
        ),
        (Some(_), _) => (
            key!("notify.question.title"),
            Text::key(key!("notify.question.body")),
        ),
    };
    Notice {
        id: approval_id(task_id),
        title: Text::key(title),
        body,
        sound: true,
        click: Click::Web(Some(task_id.to_owned())),
    }
}

/// 웹 작업 상세 — `/agent-tasks?task=<id>`. 식별자는 서버가 준 글이라 URL 로 감싼다.
pub fn task_url(web_url: &str, task_id: Option<&str>) -> String {
    match task_id {
        Some(id) => {
            let q: String = form_urlencoded::byte_serialize(id.as_bytes()).collect();
            format!("{web_url}/agent-tasks?task={q}")
        }
        None => web_url.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{approval, task_end, task_url};
    use crate::l10n::{Lang, Strings, Text};

    fn body(question: Option<&str>, excerpt: Option<&str>, tool: &str) -> String {
        Strings::new(Lang::Ko).text(&approval("t1", tool, question, excerpt).body)
    }

    #[test]
    fn a_question_says_what_it_asks_and_a_tool_says_its_name() {
        assert_eq!(
            body(None, None, "exec"),
            "도구 실행 승인을 기다립니다: exec. 눌러서 웹에서 승인하세요."
        );
        assert_eq!(
            body(Some("ask"), Some("어느 쪽?"), "ask_human"),
            "답을 기다립니다: 어느 쪽?\n눌러서 웹에서 답하세요."
        );
        assert_eq!(
            body(Some("model_switch"), Some("x"), "model_switch"),
            "답을 기다립니다: 배정한 모델을 지금 쓸 수 없어요\n눌러서 웹에서 답하세요."
        );
        // 옛 서버(질문 정보 없음)와 앞부분이 없는 질문.
        for q in [None, Some("ask")] {
            assert_eq!(
                body(q, Some(""), "ask_human"),
                "작업이 답을 기다리며 멈췄습니다. 눌러서 웹에서 답하세요."
            );
        }
        assert!(body(Some("ask"), Some("a\u{202e}b"), "x").contains("a\\u{202e}b"));
    }

    #[test]
    fn one_notice_per_task_and_links_are_escaped() {
        assert_eq!(approval("t1", "a", None, None).id, "approval-t1");
        assert_eq!(task_end(Some("t1"), 1).id, "t1");
        assert_ne!(task_end(None, 1).id, task_end(None, 2).id);
        assert_eq!(task_end(None, 1).title, Text::key("notify.taskEnd.title"));
        assert_eq!(
            task_url("http://h:1", Some("a&b=/../c")),
            "http://h:1/agent-tasks?task=a%26b%3D%2F..%2Fc"
        );
        assert_eq!(task_url("http://h:1", None), "http://h:1");
    }
}
