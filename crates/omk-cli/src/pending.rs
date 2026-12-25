//! 서버 승인 대기 한 건을 터미널에서 받아 서버에 보낸다. 도구 승인은 y/n, 질문은 종류마다 답을 받는다(`approval_question`).

use omk_api::types::PendingApproval;
use omk_api::{ApiClient, ApiError, ApprovalDecision};
use omk_bridge_host::visible;

use crate::approval_question::{
    self as q, APPROVAL_CHOICES, HANDOFF_CHOICES, HANDOFF_LEFT, HANDOFF_NOTICE, Kind, REJECT_HINT,
    TEXT_HINT, TOOL_CHOICES, TextAnswer,
};
use crate::tty::{Terminal, Tty};
use crate::{approval_args, approval_redact, ask_human};

/// 사람이 정한 것.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    Approve,
    Reject,
    Answer(String),
    /// 보내지 않고 웹에서 답하도록 둔다.
    Left,
}

/// 묻고 보낸다. 보내지 못하면 오류를 돌려준다 — 부르는 쪽이 다음 폴링에서 다시 묻는다.
pub(crate) async fn handle(
    p: &PendingApproval,
    api: &ApiClient,
    tty: &Tty,
) -> Result<(), ApiError> {
    let reply = decide(p, &mut tty.dialog().await).await;
    let id = &p.approval_id;
    match reply {
        Reply::Approve => {
            api.answer_approval(id, ApprovalDecision::Approve).await?;
        }
        Reply::Reject => {
            api.answer_approval(id, ApprovalDecision::Reject).await?;
        }
        Reply::Answer(text) => {
            api.answer_question(id, &text).await?;
        }
        Reply::Left => {}
    }
    Ok(())
}

/// 답할 사람이 없으면(비대화형, 입력이 끝남) 모두 거절한다 — 질문을 승인으로 풀지 않는다(서버 자동 승인과 같은 원칙).
async fn decide(p: &PendingApproval, term: &mut impl Terminal) -> Reply {
    if !term.interactive() {
        return Reply::Reject;
    }
    ask(p, term).await.unwrap_or(Reply::Reject)
}

fn yes_no(input: &str) -> Reply {
    if q::is_yes(input) {
        Reply::Approve
    } else {
        Reply::Reject
    }
}

/// `text` 는 보이는 꼴이다.
fn head(term: &mut impl Terminal, text: &str) {
    let sep = if text.is_empty() { "" } else { ": " };
    term.say(&format!("\n\x1b[33m답 필요\x1b[0m{sep}{text}"));
}

/// 글 답 — 빈 입력은 다시 묻고 /거절 은 거절.
async fn ask_text(term: &mut impl Terminal) -> Option<Reply> {
    loop {
        match q::interpret_text(&term.ask(&format!("  {TEXT_HINT}: ")).await?) {
            TextAnswer::Reject => return Some(Reply::Reject),
            TextAnswer::Answer(t) => return Some(Reply::Answer(t)),
            TextAnswer::Retry(m) => term.say(&format!("  {m}")),
        }
    }
}

/// 입력이 끝나면 `None`.
async fn ask(p: &PendingApproval, term: &mut impl Terminal) -> Option<Reply> {
    let (tool, args) = (p.tool_name.as_str(), &p.args);
    let text = ask_human::question_text(args);
    let body = &if text.is_empty() {
        visible::line(tool)
    } else {
        visible::question(&text)
    };
    match q::kind(tool, args) {
        Kind::Tool => {
            // 글은 도구에 준 인자다 — 무엇을 승인하는지는 늘 도구 이름이 먼저 말한다.
            let mut head = format!(
                "\n\x1b[33m승인 필요\x1b[0m: {}{}",
                visible::line(tool),
                approval_args::risk(p)
            );
            if !text.is_empty() {
                let text = approval_redact::text(&text, &mut 0);
                head.push_str(&format!(" — {}", visible::question(&text)));
            }
            let d = approval_args::details(p, (!text.is_empty()).then_some("question"));
            for line in &d.brief {
                head.push('\n');
                head.push_str(line);
            }
            term.say(&head);
            let more = if d.full.is_some() {
                " / v=전체 보기"
            } else {
                ""
            };
            loop {
                let input = term.ask(&format!("  {TOOL_CHOICES}{more}: ")).await?;
                match &d.full {
                    Some(full) if input.trim().eq_ignore_ascii_case("v") => {
                        term.say(&format!("\n{full}\n"));
                    }
                    _ => return Some(yes_no(&input)),
                }
            }
        }
        // 선택지가 곧 답이다 — 웹 카드처럼 거절은 없다(중단도 선택지 하나다).
        Kind::Choices => {
            let choices = q::choices(tool, args);
            head(term, &visible::question(&q::choice_intro(&text)));
            term.say(&q::render_choices(&choices));
            let hint = format!("  {}: ", q::choice_hint(choices.len()));
            loop {
                match q::interpret_choice(&choices, &term.ask(&hint).await?) {
                    Ok(id) => return Some(Reply::Answer(id)),
                    Err(m) => term.say(&format!("  {m}")),
                }
            }
        }
        Kind::Approval => {
            head(term, body);
            Some(yes_no(&term.ask(&format!("  {APPROVAL_CHOICES}: ")).await?))
        }
        Kind::BrowserHandoff => {
            head(term, body);
            term.say(&format!("  {HANDOFF_NOTICE}"));
            if q::rejects_handoff(&term.ask(&format!("  {HANDOFF_CHOICES}: ")).await?) {
                return Some(Reply::Reject);
            }
            term.say(&format!("  \x1b[2m{HANDOFF_LEFT}\x1b[0m"));
            Some(Reply::Left)
        }
        Kind::Structured => {
            let Some((intro, questions)) = ask_human::structured(args) else {
                return ask_text(term).await;
            };
            head(term, &visible::question(&intro));
            term.say(&format!("  \x1b[2m{REJECT_HINT}\x1b[0m"));
            let mut picks = Vec::with_capacity(questions.len());
            for (i, one) in questions.iter().enumerate() {
                term.say(&ask_human::render(one, i, questions.len()));
                let hint = format!("  {}", ask_human::input_hint(one));
                loop {
                    let input = term.ask(&hint).await?;
                    if q::is_reject(&input) {
                        return Some(Reply::Reject);
                    }
                    match ask_human::interpret(one, &input) {
                        Ok(a) => {
                            picks.push(a);
                            break;
                        }
                        Err(m) => term.say(&format!("  {m}")),
                    }
                }
            }
            Some(Reply::Answer(ask_human::compose(&picks)))
        }
        Kind::Elicit => {
            head(term, body);
            term.say(&format!("  {}", q::elicit_hint(args)));
            ask_text(term).await
        }
        Kind::Text => {
            head(term, body);
            ask_text(term).await
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    #![allow(clippy::unwrap_used)]

    use std::collections::VecDeque;

    use crate::tty::Terminal;

    /// 정해 둔 입력을 차례로 준다 — 다 쓰면 입력 끝(EOF).
    pub(crate) struct FakeTerm {
        pub(crate) tty: bool,
        inputs: VecDeque<String>,
        pub(crate) asked: Vec<String>,
        pub(crate) said: Vec<String>,
    }

    impl FakeTerm {
        pub(crate) fn new(inputs: &[&str]) -> FakeTerm {
            FakeTerm {
                tty: true,
                inputs: inputs.iter().map(|s| (*s).to_owned()).collect(),
                asked: Vec::new(),
                said: Vec::new(),
            }
        }
    }

    impl Terminal for FakeTerm {
        fn interactive(&self) -> bool {
            self.tty
        }
        async fn ask(&mut self, question: &str) -> Option<String> {
            self.asked.push(question.to_owned());
            self.inputs.pop_front()
        }
        fn say(&mut self, line: &str) {
            self.said.push(line.to_owned());
        }
    }

    pub(crate) fn run<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(f)
    }
}

#[cfg(test)]
#[path = "pending_tests.rs"]
mod tests;
