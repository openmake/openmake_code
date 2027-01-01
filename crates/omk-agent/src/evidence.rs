//! 실행의 신호를 증거 이벤트로 — 끝난 상태, 도구 실패, 허용 거절, 사용자의 중단. 서버의 자기개선(RSI)이 읽을 재료다.
//!
//! **글은 싣지 않는다.** 질문·답·명령·출력·오류 글에는 코드와 경로가 섞이고, 가려도 빈칸이 든 파일 이름 같은 것이 샌다. 그래서 정해진 낱말과 수,
//! 식별자의 해시([`Mask`])만 싣는다. 어디에 쌓을지는 쓰는 쪽(`omk-cli`)이 정한다.

use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use omk_api::ApiError;
use omk_api::rsi::{
    DETAIL_MAX_BYTES, EvidenceEvent, SECONDS_MAX, Scope, ScopeType, SignalOutcome, SignalType,
    Surface,
};
use omk_bridge_conn::device_id::uuid_v4;
use serde_json::{Map, Value, json};

use crate::chat::ToolCall;
use crate::mask::{Mask, model_name};
use crate::run::{AgentError, AgentOptions, Event, Outcome};
use crate::spec::{self, EXEC};
use crate::tools::{Cause, ToolResult};

/// 이벤트 하나를 받는 곳. 실패는 받는 쪽이 처리한다 — 본작업은 증거 때문에 멈추지 않는다.
pub type EvidenceSink = Box<dyn FnMut(&EvidenceEvent) + Send>;

/// 지금 — 초(UNIX)와 그것을 적은 글(ISO-8601, UTC).
pub type Clock = fn() -> (i64, String);

/// 질문을 시작한 때 — 시각과 흐르는 시계를 함께 잡는다. 시각은 도는 사이에 바뀔 수 있고, 흐르는 시계는 PC 가 잠들면 멈출 수 있다.
#[derive(Debug, Clone, Copy)]
pub struct Began {
    at: i64,
    since: Instant,
}

impl Began {
    /// 지금 시작한다 — `at` 은 지금의 시각(초, UNIX).
    pub fn at(at: i64) -> Began {
        Began {
            at,
            since: Instant::now(),
        }
    }

    /// 시작한 뒤로 시계를 고치지 않았다면 지금일 시각(초, UNIX).
    pub fn now(self) -> i64 {
        let ran = i64::try_from(self.since.elapsed().as_secs()).unwrap_or(i64::MAX);
        self.at.saturating_add(ran)
    }

    /// `now` 까지의 초. 서버는 사용자가 고지를 보기 전에 시작한 일을 버리려고 이것을 읽는다. 그래서 시작이 실제보다 늦어 보이게 적지 않는다: 두
    /// 시계 중 긴 쪽을 쓰고, 상한을 넘으면 줄이지 않고 `None` 이다.
    fn seconds(self, now: i64) -> Option<u64> {
        longer(now - self.at, self.since.elapsed().as_secs())
    }
}

/// 시각끼리 뺀 것과 흐른 시간 중 긴 쪽(초). 시각끼리 빼면 시작한 초의 처음이 나온다. 흐른 시간은 내림이라 1초까지 모자란다.
fn longer(clock: i64, ran: u64) -> Option<u64> {
    let clock = u64::try_from(clock).unwrap_or(0);
    let s = if ran > clock { ran + 1 } else { clock };
    (s <= SECONDS_MAX).then_some(s)
}

/// 질문 하나가 남기는 도구 실패의 수 — 넘는 것은 끝 이벤트의 합계에만 들어간다.
const TOOL_EVENTS_MAX: usize = 32;
/// 이벤트에 적는 지침 id 의 수 — 도는 동안 지침이 바뀌면 한 벌보다 많을 수 있다.
const GUIDED_MAX: usize = 16;
/// 이벤트에 적는, 싣지 못한 지침 id 의 수.
const DROPPED_MAX: usize = 8;
/// 이름을 그대로 싣는 명령 — 나머지는 `other` 다.
const PROGRAMS: [&str; 32] = [
    "bun", "bundle", "cargo", "cat", "cmake", "deno", "docker", "dotnet", "find", "git", "go",
    "gradle", "grep", "java", "ls", "make", "mvn", "node", "npm", "npx", "pip", "pnpm", "pytest",
    "python", "python3", "rg", "ruby", "sed", "swift", "tsc", "uv", "yarn",
];

/// 한 작업 폴더의 증거를 만든다.
pub struct Evidence {
    mask: Mask,
    /// 작업 폴더의 해시.
    repo: String,
    /// 허용을 물을 수 있었는가 — 거절이 사람의 뜻인지 가린다.
    interactive: bool,
    now: Clock,
    sink: Mutex<EvidenceSink>,
}

/// 질문 하나의 증거 — [`Asked::end`] 없이 버리면 사용자가 멈춘 것이다.
pub struct Asked<'a> {
    to: &'a Evidence,
    opts: &'a AgentOptions,
    task_ref: String,
    question: usize,
    began: Began,
    /// 이 질문에서 만든 이벤트의 수.
    made: usize,
    turns: usize,
    calls: usize,
    failed: usize,
    denied: usize,
    /// 도는 중인 도구.
    running: Option<String>,
    /// 이 질문에서 넣은 서버 지침의 id.
    guided: Vec<String>,
    /// 받았지만 상한을 넘어 넣지 못한 지침의 id.
    dropped: Vec<String>,
    /// 마지막으로 넣은 지침이 온 목록의 판.
    revision: Option<String>,
    ended: bool,
}

/// 처음 보는 id 를 더한다 — `max` 개까지.
fn note(ids: &mut Vec<String>, id: &str, max: usize) {
    if ids.len() < max && !ids.iter().any(|i| i == id) {
        ids.push(id.to_owned());
    }
}

/// 명령이 부르는 프로그램 — `cd` 와 앞에 붙은 환경 변수는 건너뛴다.
fn program(command: &str) -> &'static str {
    let word = |part: &str| {
        let mut words = part.split_whitespace();
        words.find(|w| !w.contains('=')).map(str::to_owned)
    };
    let first = command
        .split("&&")
        .filter_map(word)
        .find(|w| w != "cd")
        .unwrap_or_default();
    PROGRAMS.iter().find(|p| **p == first).unwrap_or(&"other")
}

/// 갈래의 낱말 — 거절은 이벤트의 종류로 나타나므로 여기 오지 않는다.
fn reason(cause: Cause) -> &'static str {
    match cause {
        Cause::Denied | Cause::Rejected => "denied",
        Cause::TimedOut => "timeout",
        Cause::BadCall => "bad_call",
        Cause::Exit(_) => "exit_code",
        Cause::NoFile => "no_file",
        Cause::EditNoMatch => "edit_no_match",
        Cause::EditAmbiguous => "edit_ambiguous",
        Cause::Other => "other",
    }
}

impl Evidence {
    /// `folder` 는 심링크를 푼 작업 폴더다.
    pub fn new(
        mask: Mask,
        folder: &str,
        interactive: bool,
        now: Clock,
        sink: EvidenceSink,
    ) -> Evidence {
        Evidence {
            repo: mask.id("repo", folder),
            mask,
            interactive,
            now,
            sink: Mutex::new(sink),
        }
    }

    /// 질문 하나를 시작한다 — `session` 은 이 PC 의 세션 id, `question` 은 그 안의 몇째 질문인가(1부터).
    pub fn asked<'a>(
        &'a self,
        opts: &'a AgentOptions,
        session: &str,
        question: usize,
        began: Began,
    ) -> Asked<'a> {
        Asked {
            to: self,
            opts,
            task_ref: self.mask.id("session", session),
            question,
            began,
            made: 0,
            turns: 0,
            calls: 0,
            failed: 0,
            denied: 0,
            running: None,
            guided: Vec::new(),
            dropped: Vec::new(),
            revision: None,
            ended: false,
        }
    }

    /// MCP 서버와 도구의 이름은 사용자의 설정에서 온다. 없는 도구의 이름은 모델이 지은 글이다.
    fn tool(&self, name: &str) -> String {
        if spec::is_builtin(name) {
            name.to_owned()
        } else if name.contains("__") {
            format!("mcp:{}", self.mask.id("tool", name))
        } else {
            "unknown".to_owned()
        }
    }
}

impl Asked<'_> {
    /// `run` 의 알림을 모두 준다.
    pub fn see(&mut self, e: &Event<'_>) {
        match e {
            Event::TurnEnd => self.turns += 1,
            Event::Guided(g) => {
                for (id, _) in g.notes() {
                    note(&mut self.guided, id, GUIDED_MAX);
                }
                for id in g.dropped() {
                    note(&mut self.dropped, id, DROPPED_MAX);
                }
                self.revision = g.revision().map(str::to_owned);
            }
            Event::ToolStart(c) => self.running = Some(self.to.tool(&c.name)),
            Event::ToolEnd(c, r) => {
                self.running = None;
                let agent = self.opts.access.agent_id();
                self.tool_end(Some(agent), &self.opts.model, c, r);
            }
            Event::Task(name, Event::ToolEnd(c, r)) => {
                let kind = self.opts.subagents.iter().find(|s| s.name == *name);
                let model = kind.and_then(|s| s.model.as_ref());
                // 계약의 에이전트 id 는 주 에이전트의 것뿐이다. 하위 에이전트에는 지침도 넣지 않는다.
                self.tool_end(None, model.unwrap_or(&self.opts.model), c, r);
            }
            _ => {}
        }
    }

    /// 끝났다.
    pub fn end(mut self, done: &Result<Outcome, AgentError>) {
        self.ended = true;
        use SignalOutcome::{Failure, Success, Timeout};
        let (outcome, reason) = match done {
            Ok(o) if o.cut_off => (Failure, "length_limit"),
            Ok(o) if o.answer.trim().is_empty() => (Failure, "empty_answer"),
            // 답을 냈다는 뜻이다 — 그 답이 맞는지는 모른다.
            Ok(_) => (Success, "answered"),
            Err(AgentError::StepLimit(_)) => (Failure, "step_limit"),
            // 계약의 까닭에는 되풀이가 이것 하나다.
            Err(AgentError::SameFailure { .. } | AgentError::SameResult { .. }) => {
                (Failure, "same_failure")
            }
            Err(AgentError::Api(ApiError::Timeout)) => (Timeout, "api_error"),
            Err(AgentError::Api(_)) => (Failure, "api_error"),
        };
        let mut d = self.totals();
        d.insert("reason".to_owned(), reason.into());
        if let Err(AgentError::Api(e)) = done
            && let Some(status) = e.status()
        {
            d.insert("http_status".to_owned(), status.into());
        }
        self.emit_main(SignalType::TaskOutcome, outcome, d);
    }

    fn totals(&self) -> Map<String, Value> {
        let Value::Object(d) = json!({
            "turns": self.turns,
            "tool_calls": self.calls,
            "tool_errors": self.failed,
            "denied": self.denied,
        }) else {
            return Map::new();
        };
        d
    }

    fn tool_end(&mut self, agent: Option<&str>, model: &str, c: &ToolCall, r: &ToolResult) {
        self.calls += 1;
        let Some(cause) = r.cause else { return };
        let denied = matches!(cause, Cause::Denied | Cause::Rejected);
        if denied {
            self.denied += 1;
        } else {
            self.failed += 1;
        }
        if self.denied + self.failed > TOOL_EVENTS_MAX {
            return;
        }
        let args: Value = serde_json::from_str(&c.arguments).unwrap_or_default();
        let mut d = Map::new();
        let mut put = |k: &str, v: Value| d.insert(k.to_owned(), v);
        put("tool", self.to.tool(&c.name).into());
        if c.name == EXEC {
            let command = args["command"].as_str().unwrap_or_default();
            put("program", program(command).into());
        }
        if let Some(p) = args["path"].as_str() {
            put("target", self.to.mask.id("path", p).into());
        }
        let (signal, outcome) = if denied {
            put("interactive", self.to.interactive.into());
            (SignalType::ApprovalDenied, SignalOutcome::Denied)
        } else {
            put("reason", reason(cause).into());
            if let Cause::Exit(code) = cause {
                put("exit_code", code.into());
            }
            let outcome = match cause {
                Cause::TimedOut => SignalOutcome::Timeout,
                _ => SignalOutcome::Failure,
            };
            (SignalType::ToolError, outcome)
        };
        self.emit(signal, outcome, agent, model, d);
    }

    fn emit_main(&mut self, signal: SignalType, outcome: SignalOutcome, d: Map<String, Value>) {
        let agent = self.opts.access.agent_id();
        self.emit(signal, outcome, Some(agent), &self.opts.model, d);
    }

    fn emit(
        &mut self,
        signal_type: SignalType,
        outcome: SignalOutcome,
        agent_id: Option<&str>,
        model: &str,
        mut detail: Map<String, Value>,
    ) {
        let (now, ts) = (self.to.now)();
        let Some(seconds) = self.began.seconds(now) else {
            return;
        };
        self.made += 1;
        let mut always = Map::new();
        always.insert("question".to_owned(), self.question.into());
        // 같은 초에 같은 일이 두 번 있어도 서로 다른 이벤트다.
        always.insert("n".to_owned(), self.made.into());
        always.insert("seconds".to_owned(), seconds.into());
        for (k, ids) in [
            ("guidance_ids", &self.guided),
            ("guidance_dropped_ids", &self.dropped),
        ] {
            if !ids.is_empty() {
                always.insert(k.to_owned(), ids.clone().into());
            }
        }
        if let Some(r) = &self.revision {
            always.insert("guidance_revision".to_owned(), r.clone().into());
        }
        detail.extend(always.clone());
        if serde_json::to_string(&detail).map_or(usize::MAX, |s| s.len()) > DETAIL_MAX_BYTES {
            detail = always;
        }
        let event = EvidenceEvent {
            id: uuid_v4().ok(),
            ts,
            signal_type,
            outcome,
            surface: Surface::CodeAgent,
            scope: Scope {
                kind: ScopeType::Repo,
                id: self.to.repo.clone(),
            },
            agent_id: agent_id.map(str::to_owned),
            model_id: model_name(model),
            task_ref: self.task_ref.clone(),
            detail,
        };
        let mut sink = self.to.sink.lock().unwrap_or_else(PoisonError::into_inner);
        sink(&event);
    }
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let mut d = self.totals();
        let during = self.running.take().unwrap_or_else(|| "model".to_owned());
        d.insert("during".to_owned(), during.into());
        self.emit_main(SignalType::TurnInterrupted, SignalOutcome::Cancelled, d);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use omk_api::rsi::{DETAIL_MAX_BYTES, SECONDS_MAX, SignalOutcome, SignalType};
    use serde_json::{Map, Value};

    use super::{Began, Evidence, longer, program};
    use crate::mask::Mask;
    use crate::run::AgentOptions;

    /// 도는 중에 시계가 뒤로 가면 흐른 시간으로 잰다 — 내림한 만큼 늦어 보이지 않게 1초를 더한다. PC 가 잠들어 흐르는 시계가 멈췄으면 시각으로 잰다.
    #[test]
    fn the_longer_of_the_two_clocks_counts() {
        for (clock, ran, want) in [
            (0, 0, Some(0)),
            (5, 5, Some(5)),
            (4, 5, Some(6)),
            (-3600, 1, Some(2)),
            (3600, 1, Some(3600)),
            (0, SECONDS_MAX - 1, Some(SECONDS_MAX)),
            (0, SECONDS_MAX, None),
        ] {
            assert_eq!(longer(clock, ran), want, "{clock} {ran}");
        }
        let began = Began {
            at: 1000,
            since: Instant::now().checked_sub(Duration::from_secs(5)).unwrap(),
        };
        // 시험이 잠깐 멈췄다 이어져도 된다.
        assert!((1005..1065).contains(&began.now()));
        assert!((6..66).contains(&began.seconds(1000 - 3600).unwrap()));
        assert_eq!(began.seconds(2000), Some(1000));
    }

    /// 상세가 상한을 넘어 줄여도, 서버가 그 일을 시작한 때를 셈할 것은 남는다.
    #[test]
    fn a_shrunken_detail_still_tells_when_it_began() {
        let kept: Arc<Mutex<Vec<Map<String, Value>>>> = Arc::default();
        let sink = Arc::clone(&kept);
        let evidence = Evidence::new(
            Mask::new("k".into()),
            "/w",
            true,
            || (70, "2026-01-01T00:01:10Z".to_owned()),
            Box::new(move |e| sink.lock().unwrap().push(e.detail.clone())),
        );
        let opts = AgentOptions::default();
        let mut asked = evidence.asked(&opts, "s", 3, Began::at(0));
        for len in [10, DETAIL_MAX_BYTES] {
            let long = Map::from_iter([("tool".to_owned(), "a".repeat(len).into())]);
            asked.emit(
                SignalType::ToolError,
                SignalOutcome::Failure,
                None,
                "m",
                long,
            );
        }
        asked.ended = true;
        let kept = kept.lock().unwrap();
        let has_tool: Vec<bool> = kept.iter().map(|d| d.contains_key("tool")).collect();
        assert_eq!(has_tool, [true, false]);
        for d in kept.iter() {
            assert_eq!((&d["seconds"], &d["question"]), (&70.into(), &3.into()));
        }
    }

    #[test]
    fn only_listed_programs_are_named() {
        for (command, want) in [
            ("cargo test -p secret-crate", "cargo"),
            ("cd 비밀 && RUST_LOG=x cargo test", "cargo"),
            ("./deploy-secret.sh", "other"),
            ("/usr/bin/git status", "other"),
            ("cd x", "other"),
            ("", "other"),
        ] {
            assert_eq!(program(command), want, "{command}");
        }
    }
}
