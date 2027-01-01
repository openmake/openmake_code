//! 되풀이 알아보기 — 나아가지 않는 호출이 이어지면 모델에게 말해 주고, 더 이어지면 멈춘다.

use std::collections::VecDeque;
use std::mem::take;

use serde_json::Value;

use crate::chat::ToolCall;
use crate::tools::{Cause, ToolResult};

/// 같은 도구를 같은 인자로 불러 잇달아 이만큼 실패하면 멈춘다.
const SAME_CALL_MAX: usize = 3;
/// 인자는 달라도 같은 도구가 같은 글로 잇달아 실패한 수 — 이만큼이면 말해 주고, 이만큼이면 멈춘다.
const SAME_REASON_HINT: usize = 3;
const SAME_REASON_MAX: usize = 5;
/// 새로 알게 된 것이 없는 응답이 이어진 수. 모델이 한 번에 부른 것을 묶어 하나로 센다. 처음의 것은 세지 않는다 — 같은 묶음이면 세 번째에 말해 주고
/// 여섯 번째에 멈춘다.
const STALE_HINT: usize = 2;
const STALE_MAX: usize = 5;
/// 결과 뒤에 붙인 말의 앞 — 결과에서 센 수에 이 말이 들지 않게 한다.
const MARK: &str = "\n\n(되풀이) ";
/// 결과를 견줄 앞의 호출 수. 오래전에 본 것을 다시 읽는 것은 되풀이가 아니다 — 압축으로 지워졌을 수 있다.
const SEEN_MAX: usize = 6;

type Call = (String, Value);

/// 이번 호출까지 보고 할 것.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Repeat {
    No,
    /// 결과 뒤에 붙일 말.
    Hint(String),
    /// 잇달아 실패한 수.
    Failed(usize),
}

#[derive(Default)]
pub(crate) struct Repeats {
    failed: Option<(Call, String)>,
    same_call: usize,
    same_reason: usize,
    seen: VecDeque<(Call, String)>,
    /// 이번 응답에서 부른 것이 있는가, 그 가운데 새로운 결과가 있는가.
    called: bool,
    fresh: bool,
    /// 이번 응답의 앞까지 이어진 수.
    stale: usize,
}

impl Repeats {
    pub(crate) fn note(&mut self, call: &ToolCall, r: &ToolResult) -> Repeat {
        // 띄어쓰기만 다른 인자는 같은 것이다.
        let args = serde_json::from_str(&call.arguments)
            .unwrap_or_else(|_| Value::String(call.arguments.clone()));
        let this = ((call.name.clone(), args), r.text.clone());
        self.count_failures(&this, r);
        self.called = true;
        if !self.seen.contains(&this) {
            self.fresh = true;
            self.seen.push_back(this);
            if self.seen.len() > SEEN_MAX {
                self.seen.pop_front();
            }
        }
        if self.same_call >= SAME_CALL_MAX || self.same_reason >= SAME_REASON_MAX {
            Repeat::Failed(self.same_call.max(self.same_reason))
        } else if self.same_reason >= SAME_REASON_HINT {
            let n = self.same_reason;
            Repeat::Hint(format!(
                "{MARK}같은 까닭으로 {n}번 잇달아 실패했습니다 — 인자만 바꿔 다시 부르지 말고 다른 길을 찾거나 지금 아는 것으로 답하세요"
            ))
        } else if !self.fresh && self.stale + 1 >= STALE_HINT {
            Repeat::Hint(format!(
                "{MARK}앞에서 본 것과 같은 결과입니다 — 다시 불러도 같습니다. 다음 일을 하거나 지금 아는 것으로 답하세요"
            ))
        } else {
            Repeat::No
        }
    }

    /// 모델의 응답 하나가 부른 것을 다 돌렸다. 멈춰야 하면 새로운 것 없이 이어진 응답의 수.
    pub(crate) fn answered(&mut self) -> Option<usize> {
        let (called, fresh) = (take(&mut self.called), take(&mut self.fresh));
        if fresh {
            self.stale = 0;
        } else if called {
            self.stale += 1;
        }
        (self.stale >= STALE_MAX).then_some(self.stale + 1)
    }

    fn count_failures(&mut self, this: &(Call, String), r: &ToolResult) {
        if r.ok {
            (self.failed, self.same_call, self.same_reason) = (None, 0, 0);
            return;
        }
        let (call, text) = this;
        let before = self.failed.replace(this.clone());
        let (same_call, same_reason) = before.map_or((false, false), |(c, t)| {
            (c == *call, c.0 == call.0 && t == *text)
        });
        let next = |times: usize, same: bool| if same { times + 1 } else { 1 };
        self.same_call = next(self.same_call, same_call);
        self.same_reason = match tells_why(r) {
            true => next(self.same_reason, same_reason),
            false => 0,
        };
    }
}

/// 실패한 까닭이 글에 있는가 — 찾는 것이 없다는 `grep` 은 종료 코드만 남기고, 사용자의 거절은 명령마다 다른 답이다.
fn tells_why(r: &ToolResult) -> bool {
    match r.cause {
        Some(Cause::Rejected | Cause::Denied) => false,
        Some(Cause::Exit(_)) => r.text.lines().nth(1).is_some(),
        _ => true,
    }
}

/// 모델이 받은 글에서 여기서 붙인 말을 뺀 것.
pub(crate) fn without_hint(told: &str) -> &str {
    match told.rsplit_once(MARK) {
        Some((result, hint)) if !hint.contains('\n') => result,
        _ => told,
    }
}

/// 되풀이한 호출들 — 사용자에게 보일 한 줄. 같은 것은 한 번만 적는다.
pub(crate) fn shown(calls: &[ToolCall]) -> String {
    const MAX: usize = 120;
    let mut each: Vec<String> = Vec::new();
    for c in calls {
        let one = format!("{} {}", c.name, c.arguments);
        if !each.contains(&one) {
            each.push(one);
        }
    }
    let line = each.join(" · ");
    let words: Vec<&str> = line.split_whitespace().collect();
    let line = words.join(" ");
    match line.char_indices().nth(MAX) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, arguments: &str) -> ToolCall {
        ToolCall {
            id: String::new(),
            name: name.to_owned(),
            arguments: arguments.to_owned(),
        }
    }

    fn done(text: &str) -> ToolResult {
        ToolResult {
            ok: true,
            text: text.to_owned(),
            cause: None,
        }
    }

    fn failed(text: &str, cause: Cause) -> ToolResult {
        ToolResult {
            ok: false,
            text: text.to_owned(),
            cause: Some(cause),
        }
    }

    /// 몇 번째 응답에 말하고 몇 번째에 멈추는가. 0 은 그런 일이 없었다는 뜻이다.
    fn told_and_stopped(
        answers: impl Iterator<Item = Vec<(ToolCall, ToolResult)>>,
    ) -> (usize, usize) {
        let mut repeats = Repeats::default();
        let (mut told, mut stopped) = (0, 0);
        for (i, calls) in answers.enumerate() {
            let mut stop = false;
            for (c, r) in calls {
                match repeats.note(&c, &r) {
                    Repeat::Hint(_) if told == 0 => told = i + 1,
                    Repeat::Failed(_) => stop = true,
                    _ => {}
                }
            }
            stop |= repeats.answered().is_some();
            if stop && stopped == 0 {
                stopped = i + 1;
            }
        }
        (told, stopped)
    }

    fn empty() -> (ToolCall, ToolResult) {
        (call("list", r#"{"path":""}"#), done("(빈 폴더)"))
    }

    fn nothing() -> (ToolCall, ToolResult) {
        (call("code_nav", r#"{"op":"files"}"#), done("(결과 없음)"))
    }

    #[test]
    fn the_same_result_over_and_over() {
        assert_eq!(told_and_stopped((0..20).map(|_| vec![empty()])), (3, 6));
        // 한 번에 둘을 불러도 응답 하나다.
        let both = (0..20).map(|_| vec![empty(), nothing()]);
        assert_eq!(told_and_stopped(both), (3, 6));
        // 둘을 번갈아 불러도 새로 알게 되는 것은 없다.
        let turns = (0..20).map(|i| vec![if i % 2 == 0 { empty() } else { nothing() }]);
        assert_eq!(told_and_stopped(turns), (4, 7));
    }

    /// 사이에 다른 것을 한 번 해도, 앞에서 본 것을 다시 보기 시작하면 다시 센다.
    #[test]
    fn looking_again_after_something_new() {
        let answers = (0..20).map(|i| match i {
            2 => vec![(call("exec", "{}"), done("종료 코드: 0"))],
            _ => vec![empty(), nothing()],
        });
        assert_eq!(told_and_stopped(answers), (5, 8));
    }

    #[test]
    fn calls_of_one_answer_are_not_repeats_of_each_other() {
        let many = |n: usize| (0..n).map(|_| vec![empty(); 8]);
        assert_eq!(told_and_stopped(many(2)), (0, 0));
        assert_eq!(told_and_stopped(many(20)), (3, 6));
    }

    #[test]
    fn a_result_that_changes_is_not_a_repeat() {
        // 같은 묶음에 새로운 것이 하나라도 있으면 나아가고 있다.
        let logs = (0..20).map(|i| {
            let new = (call("server", "{}"), done(&format!("줄 {i}")));
            vec![empty(), new]
        });
        assert_eq!(told_and_stopped(logs).1, 0);
        // 고치고 시험하기를 되풀이한다.
        let work = (0..20).map(|i| match i % 2 {
            0 => vec![(call("edit", &format!("[{i}]")), done("고쳤습니다"))],
            _ => vec![(call("exec", "{}"), done("종료 코드: 0"))],
        });
        assert_eq!(told_and_stopped(work), (0, 0));
        // 오래전에 본 것을 차례로 다시 읽는다.
        let again =
            (0..40).map(|i| vec![(call("read", &format!("[{}]", i % 10)), done("같은 글"))]);
        assert_eq!(told_and_stopped(again), (0, 0));
    }

    #[test]
    fn the_hint_can_be_taken_off_again() {
        let mut repeats = Repeats::default();
        let (c, r) = empty();
        let mut told = String::new();
        for _ in 0..3 {
            if let Repeat::Hint(hint) = repeats.note(&c, &r) {
                told = format!("{}{hint}", r.text);
            }
            repeats.answered();
        }
        assert!(told.len() > r.text.len());
        assert_eq!(without_hint(&told), r.text);
        assert_eq!(without_hint("a\n\nb"), "a\n\nb");
    }

    #[test]
    fn the_same_reason_with_other_arguments() {
        let head = |n: usize| call("exec", &format!(r#"{{"command":"a | head -c {n}"}}"#));
        let why = |text: &str| failed(text, Cause::Exit(255));
        let unknown = "종료 코드: 255\n--- stderr ---\n'head'은(는) 내부 또는 외부 명령이 아닙니다";
        let calls = (0..9).map(|i| vec![(head(6000 + i), why(unknown))]);
        assert_eq!(told_and_stopped(calls), (3, 5));
        // 인자까지 같으면 세 번이다.
        let calls = (0..9).map(|_| vec![(head(6000), why(unknown))]);
        assert_eq!(told_and_stopped(calls), (0, 3));
        // 까닭이 없는 실패와 사용자의 거절은 호출마다 다른 것이다.
        let silent = (0..9).map(|i| vec![(head(i), why("종료 코드: 1"))]);
        assert_eq!(told_and_stopped(silent), (0, 0));
        let refused = (0..9).map(|i| vec![(head(i), failed("거부했습니다", Cause::Rejected))]);
        assert_eq!(told_and_stopped(refused), (0, 0));
    }

    #[test]
    fn a_repeated_call_is_shown_in_one_line() {
        let list = call("list", "{\"path\":\n  \"\"}");
        let nav = call("code_nav", "{}");
        assert_eq!(
            shown(&[list.clone(), nav, list]),
            r#"list {"path": ""} · code_nav {}"#
        );
        let long = shown(&[call("exec", &"가".repeat(500))]);
        assert_eq!(long.chars().count(), 121);
    }
}
