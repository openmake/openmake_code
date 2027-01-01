//! 되풀이 알아보기 — 나아가지 않는 호출이 이어지면 모델에게 말해 주고, 더 이어지면 멈춘다.

use std::mem::take;

use serde_json::Value;

use crate::chat::ToolCall;
use crate::tools::{Cause, ToolResult, stderr_of};

/// 같은 도구를 같은 인자로 불러 같은 글로 잇달아 이만큼 실패하면 멈춘다.
const SAME_CALL_MAX: usize = 3;
/// 인자는 달라도 같은 도구가 같은 글로 잇달아 실패한 수.
const SAME_REASON_MAX: usize = 5;
/// 비슷한 실패가 이어진 수 — 같은 도구의 글이나 오류 글(stderr)이 같다. 이만큼이면 말해 주고, 이만큼이면 멈춘다. 글이 바뀌면 새로 알게 되는 것이 있을
/// 수 있어 더 기다린다. 같은 호출이라도 오류가 그때마다 다르면 지켜보는 것일 수 있어 말해 주기만 한다.
const ALIKE_HINT: usize = 3;
const ALIKE_MAX: usize = 8;
/// 새로 알게 된 것이 없는 응답이 이어진 수. 모델이 한 번에 부른 것을 묶어 하나로 센다. 처음의 것은 세지 않는다 — 같은 묶음이면 세 번째에 말해 주고
/// 여섯 번째에 멈춘다.
const STALE_HINT: usize = 2;
const STALE_MAX: usize = 5;
/// 결과 뒤에 붙인 말의 앞 — 결과에서 센 수에 이 말이 들지 않게 한다.
const MARK: &str = "\n\n(되풀이) ";
/// 앞의 결과를 몇 응답 동안 기억하는가. 오래전에 본 것을 다시 읽는 것은 되풀이가 아니다 — 압축으로 지워졌을 수 있다.
const KEPT_ANSWERS: usize = 6;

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
    alike: usize,
    /// 같은 호출이 글이 어떻든 잇달아 실패한 수.
    again: usize,
    /// 호출마다 마지막 결과와 그것을 본 응답. 결과가 앞의 것과 다르면 그 사이에 무엇이 바뀐 것이다 — 전에 본 꼴로 돌아왔어도 그렇다.
    seen: Vec<(Call, String, usize)>,
    /// 지금이 몇 번째 응답인가.
    now: usize,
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
        let this = (call.name.clone(), args);
        let known = self.seen.iter().position(|(call, ..)| *call == this);
        let new = match known.and_then(|i| self.seen.get(i)) {
            Some((_, text, _)) => *text != r.text,
            // 인자만 바꿔 같은 까닭으로 실패한 것은 새로운 것이 아니다.
            None => {
                r.ok || !tells_why(r)
                    || !self
                        .seen
                        .iter()
                        .any(|(c, text, _)| c.0 == this.0 && *text == r.text)
            }
        };
        let limit = self.count_failures(&this, r, new);
        self.called = true;
        self.fresh |= new;
        let last = (this, r.text.clone(), self.now);
        match known.and_then(|i| self.seen.get_mut(i)) {
            Some(kept) => *kept = last,
            None => self.seen.push(last),
        }
        let n = self.alike.max(self.again);
        if let Some(times) = limit {
            Repeat::Failed(times)
        } else if !r.ok && n >= ALIKE_HINT {
            Repeat::Hint(format!(
                "{MARK}비슷한 실패가 {n}번 이어졌습니다 — 그대로나 인자만 바꿔 다시 부르지 말고 다른 길을 찾거나 지금 아는 것으로 답하세요"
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
        self.now += 1;
        let now = self.now;
        self.seen.retain(|(.., at)| now - at <= KEPT_ANSWERS);
        if fresh {
            self.stale = 0;
        } else if called {
            self.stale += 1;
        }
        (self.stale >= STALE_MAX).then_some(self.stale + 1)
    }

    /// 멈춰야 하면 잇달아 실패한 수.
    fn count_failures(&mut self, call: &Call, r: &ToolResult, new: bool) -> Option<usize> {
        if r.ok {
            (self.same_call, self.same_reason, self.again) = (0, 0, 0);
            // 이미 본 것을 다시 본 것은 비슷한 실패를 끊지 않는다.
            if new {
                (self.failed, self.alike) = (None, 0);
            }
            return None;
        }
        let before = self.failed.replace((call.clone(), r.text.clone()));
        let why = tells_why(r);
        let (again, text, tool, error) = before.map_or((false, false, false, false), |(c, t)| {
            let error = stderr_of(&t).is_some_and(|e| stderr_of(&r.text) == Some(e));
            (c == *call, t == r.text, c.0 == call.0 && why, error)
        });
        let next = |times: usize, same: bool| if same { times + 1 } else { 1 };
        self.same_call = next(self.same_call, again && text);
        self.same_reason = next(self.same_reason, tool && text);
        self.alike = next(self.alike, tool && (text || error));
        self.again = next(self.again, again);
        [
            (self.same_call, SAME_CALL_MAX),
            (self.same_reason, SAME_REASON_MAX),
            (self.alike, ALIKE_MAX),
        ]
        .into_iter()
        .find_map(|(times, max)| (times >= max).then_some(times))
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

    /// 상태를 지켜본다 — 전에 본 상태로 돌아와도 그 사이에 바뀐 것이다.
    #[test]
    fn a_state_that_goes_back_and_forth_is_not_a_repeat() {
        let state = |i: usize, each: usize| ["기다림", "도는 중"][i / each % 2];
        let watched = |each: usize| {
            (0..40).map(move |i| vec![(call("exec", "{}"), done(state(i, each))), empty()])
        };
        assert_eq!(told_and_stopped(watched(1)), (0, 0));
        // 바뀌지 않는 동안은 센다.
        assert_eq!(told_and_stopped(watched(5)), (3, 0));
        assert_eq!(told_and_stopped(watched(6)), (3, 6));
    }

    /// 한 응답이 부를 수 있는 만큼(8개)을 묶어 되풀이해도, 둘로 나눠 번갈아 해도 안다.
    #[test]
    fn a_big_batch_over_and_over() {
        let one = |i: usize| (call("read", &format!("[{i}]")), done(&format!("글 {i}")));
        for n in [7, 8] {
            let batch = (0..20).map(|_| (0..n).map(one).collect());
            assert_eq!(told_and_stopped(batch), (3, 6), "{n}");
            let halves = (0..20).map(|i| (0..n).map(|k| one(k + i % 2 * n)).collect());
            assert_eq!(told_and_stopped(halves), (4, 7), "{n}");
        }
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
        // 출력은 달라도 오류 글이 같으면 비슷한 실패다.
        let noisy = |i: usize, e: &str| why(&format!("종료 코드: 1\n--- stdout ---\n{i}{e}"));
        let error = "\n--- stderr ---\n없는 명령";
        let calls = (0..20).map(|i| vec![(head(i), noisy(i, error))]);
        assert_eq!(told_and_stopped(calls), (3, 8));
        // 오류 글이 없으면 출력이 까닭이다.
        let calls = (0..20).map(|i| vec![(head(i), noisy(i, ""))]);
        assert_eq!(told_and_stopped(calls), (0, 0));
        // 같은 호출이 그때마다 다르게 실패한다 — 지켜보는 것일 수 있다.
        let calls = (0..20).map(|i| vec![(head(1), noisy(i, ""))]);
        assert_eq!(told_and_stopped(calls), (3, 0));
        let calls = (0..20).map(|i| {
            let waiting = format!("종료 코드: 1\n--- stderr ---\n{i}개 남음");
            vec![(head(1), why(&waiting))]
        });
        assert_eq!(told_and_stopped(calls), (3, 0));
        // 까닭이 없는 실패와 사용자의 거절은 호출마다 다른 것이다.
        let silent = (0..9).map(|i| vec![(head(i), why("종료 코드: 1"))]);
        assert_eq!(told_and_stopped(silent), (0, 0));
        let refused = (0..9).map(|i| vec![(head(i), failed("거부했습니다", Cause::Rejected))]);
        assert_eq!(told_and_stopped(refused), (0, 0));
    }

    /// 이미 본 성공을 곁들여도 비슷한 실패는 이어진 것이다.
    #[test]
    fn an_old_result_beside_the_same_failure() {
        let head = |i: usize| call("exec", &format!("[{i}]"));
        let error = |out: &str| {
            let text = format!("종료 코드: 1{out}\n--- stderr ---\n없는 명령");
            failed(&text, Cause::Exit(1))
        };
        let same = |i: usize| vec![empty(), (head(i), error(""))];
        assert_eq!(told_and_stopped((0..20).map(same)), (3, 6));
        let noisy = |i: usize| (head(i), error(&format!("\n--- stdout ---\n{i}")));
        let calls = (0..20).map(|i| vec![empty(), noisy(i)]);
        assert_eq!(told_and_stopped(calls), (3, 8));
        // 처음 본 성공은 새로운 것이라 그 뒤부터 센다.
        let calls = (0..20).map(|i| vec![noisy(i), empty()]);
        assert_eq!(told_and_stopped(calls), (4, 9));
        // 두 가지 실패를 번갈아 해도 새로운 것은 없다.
        let other = |i: usize| {
            (
                call("read", &format!("[{i}]")),
                failed("종료 코드: 1\n없음", Cause::Exit(1)),
            )
        };
        let calls = (0..20).map(|i| vec![(head(i), error("")), other(i)]);
        assert_eq!(told_and_stopped(calls).1, 6);
        // 곁들인 것이 새로우면 나아가고 있다.
        let calls = (0..20).map(|i| {
            let new = (call("list", &format!("[{i}]")), done("파일"));
            vec![new, (head(i), error(""))]
        });
        assert_eq!(told_and_stopped(calls), (0, 0));
    }

    /// 말은 실패한 결과에만 붙는다.
    #[test]
    fn an_old_result_is_not_called_a_failure() {
        let mut repeats = Repeats::default();
        let error = failed("종료 코드: 1\n없는 명령", Cause::Exit(1));
        repeats.note(&empty().0, &empty().1);
        for i in 0..4 {
            repeats.note(&call("exec", &format!("[{i}]")), &error);
        }
        assert_eq!(repeats.note(&empty().0, &empty().1), Repeat::No);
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
