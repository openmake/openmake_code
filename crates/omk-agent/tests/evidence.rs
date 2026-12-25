//! 증거 이벤트 — 무엇이 남고, 무엇이 절대 남지 않는가.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use omk_agent::{
    AgentOptions, Began, ChangeAnswer, ChangePolicy, Clock, Conversation, Event, Evidence, Mask,
    Subagent, Tools, run,
};
use omk_api::rsi::{DETAIL_MAX_BYTES, EvidenceEvent, SECONDS_MAX, SignalOutcome, SignalType};
use serde_json::{Value, json};
use support::*;

type Kept = Arc<Mutex<Vec<EvidenceEvent>>>;

fn evidence(t: &Tmp) -> (Evidence, Kept) {
    evidence_at(t, || (0, "2026-01-01T00:00:00Z".to_owned()))
}

fn evidence_at(t: &Tmp, clock: Clock) -> (Evidence, Kept) {
    let kept = Kept::default();
    let sink = Arc::clone(&kept);
    let e = Evidence::new(
        Mask::new("SYNTH-MASK-KEY".into()),
        t.0.join("w").to_str().unwrap(),
        true,
        clock,
        Box::new(move |e| sink.lock().unwrap().push(e.clone())),
    );
    (e, kept)
}

fn options(model: &str) -> AgentOptions {
    AgentOptions {
        model: model.into(),
        max_steps: 9,
        context_tokens: 1 << 20,
        subagents: Subagent::defaults(),
        ..AgentOptions::default()
    }
}

/// 질문 하나를 돌리고 남은 이벤트를 준다.
fn events(t: &Tmp, tools: Tools, opts: &AgentOptions, replies: Vec<Reply>) -> Vec<EvidenceEvent> {
    let (evidence, kept) = evidence(t);
    block(async {
        let (url, _) = serve(replies).await;
        let mut talk = Conversation::default();
        let mut asked = evidence.asked(opts, "SESSION-ID", 1, Began::at(0));
        let client = chat(&url, 1 << 20);
        let q = "SECRET-QUESTION";
        let done = run(&client, &tools, opts, &mut talk, q, &mut |e| asked.see(&e)).await;
        asked.end(&done);
    });
    kept.lock().unwrap().clone()
}

fn short(e: &EvidenceEvent) -> (SignalType, SignalOutcome, &Value) {
    let what = e.detail.get("reason").or(e.detail.get("tool")).unwrap();
    (e.signal_type, e.outcome, what)
}

/// 원문·경로·이름이 하나도 없다. 정해진 필드뿐이고, id 는 저마다 다르다.
fn nothing_leaks(t: &Tmp, all: &[EvidenceEvent]) {
    keeps_the_contract(all);
    let ids: std::collections::HashSet<_> = all.iter().map(|e| e.id.as_ref().unwrap()).collect();
    assert_eq!(ids.len(), all.len());
    assert!(ids.iter().all(|id| id.len() == 36));
    let text = serde_json::to_string(all).unwrap();
    let root = t.0.to_str().unwrap();
    for never in [
        "SECRET",
        "SESSION-ID",
        "비밀",
        "someone",
        "SYNTH",
        KEY,
        root,
    ] {
        assert!(!text.contains(never), "{never}: {text}");
    }
}

#[test]
fn failures_and_refusals_are_told_without_any_text() {
    let t = folder();
    std::fs::write(t.0.join("w/비밀 계획.txt"), "SECRET-CODE SECRET-CODE").unwrap();
    let deny = Asked::new([ChangeAnswer::No]);
    let tools = block(Tools::new(core(&t), 5000, asking(&deny))).unwrap();
    let edit = |old: &str| json!({"path": "비밀 계획.txt", "old": old, "new": "SECRET-NEW"});
    let all = events(
        &t,
        tools,
        &options("/home/someone/models/m"),
        vec![
            asks(&[
                call("1", "read", json!({"path": "없는 SECRET-FILE.rs"})),
                call("2", "edit", edit("SECRET-NONE")),
                call("3", "edit", edit("SECRET-CODE")),
                call(
                    "4",
                    "write",
                    json!({"path": "SECRET-FILE.rs", "content": "SECRET-CODE"}),
                ),
                call("5", "SECRET-TOOL", json!({})),
                call("6", "read", json!({"path": 1})),
            ]),
            says("SECRET-ANSWER"),
        ],
    );
    use SignalOutcome::{Denied, Failure, Success};
    use SignalType::{ApprovalDenied, TaskOutcome, ToolError};
    let got: Vec<_> = all.iter().map(short).collect();
    assert_eq!(
        got,
        [
            (ToolError, Failure, &json!("no_file")),
            (ToolError, Failure, &json!("edit_no_match")),
            (ToolError, Failure, &json!("edit_ambiguous")),
            (ApprovalDenied, Denied, &json!("write")),
            (ToolError, Failure, &json!("bad_call")),
            (ToolError, Failure, &json!("bad_call")),
            (TaskOutcome, Success, &json!("answered")),
        ]
    );
    assert_eq!(all[3].detail["interactive"], true);
    assert_eq!(all[4].detail["tool"], "unknown");
    // 같은 파일은 같은 해시다.
    assert_eq!(all[1].detail["target"], all[2].detail["target"]);
    assert_ne!(all[0].detail["target"], all[1].detail["target"]);
    let last = &all[6];
    for (k, want) in [
        ("turns", 2),
        ("tool_calls", 6),
        ("tool_errors", 5),
        ("denied", 1),
    ] {
        assert_eq!(last.detail[k], want, "{k}");
    }
    let nth: Vec<_> = all.iter().map(|e| e.detail["n"].as_u64()).collect();
    assert_eq!(nth, (1..=7).map(Some).collect::<Vec<_>>());
    assert!(all.iter().all(|e| e.model_id == "local"));
    nothing_leaks(&t, &all);
}

#[cfg(unix)]
#[test]
fn commands_are_told_by_program_and_exit_code() {
    use omk_bridge_core::exec::ConfirmAnswer;
    let t = folder();
    let some = Asked::new([ConfirmAnswer::No, ConfirmAnswer::Yes]);
    let tools = block(Tools::new(exec_core(&t, &some), 5000, ChangePolicy::Allow)).unwrap();
    let exec = |c: &str| asks(&[call("1", "exec", json!({"command": c}))]);
    let all = events(
        &t,
        tools,
        &options("m"),
        vec![
            exec("git push SECRET-REMOTE"),
            exec("cd . && echo SECRET-OUTPUT && exit 3"),
            says("SECRET-ANSWER"),
        ],
    );
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].signal_type, SignalType::ApprovalDenied);
    assert_eq!(all[0].detail["program"], "git");
    assert_eq!(all[1].signal_type, SignalType::ToolError);
    let told = ["reason", "exit_code", "program"].map(|k| all[1].detail[k].clone());
    assert_eq!(told, [json!("exit_code"), json!(3), json!("other")]);
    nothing_leaks(&t, &all);
}

#[test]
fn the_end_of_a_question_is_told() {
    let bad = || asks(&[call("1", "read", json!({"path": "없음"}))]);
    let error = json!({"error": {"message": "SECRET", "code": "SECRET"}});
    let cut = json!({"choices": [{"message": {"role": "assistant", "content": "반"}, "finish_reason": "length"}]});
    for (replies, steps, want, status) in [
        (vec![says(" ")], 9, "empty_answer", None),
        (vec![plain("200 OK", &cut)], 9, "length_limit", None),
        (vec![bad(), bad()], 2, "step_limit", None),
        (vec![bad(), bad(), bad()], 9, "same_failure", None),
        (vec![plain("500 X", &error)], 9, "api_error", Some(500)),
    ] {
        let t = folder();
        let opts = AgentOptions {
            max_steps: steps,
            ..options("m")
        };
        let all = events(&t, block(tools(&t)), &opts, replies);
        let last = all.last().unwrap();
        assert_eq!(
            short(last),
            (
                SignalType::TaskOutcome,
                SignalOutcome::Failure,
                &json!(want)
            )
        );
        let told = last.detail.get("http_status").and_then(Value::as_u64);
        assert_eq!(told, status);
        assert!(!serde_json::to_string(&all).unwrap().contains("SECRET"));
    }
}

/// 멈춘 질문은 끝을 알리지 못한다 — 무엇을 하던 중이었는지와 함께 중단으로 남는다.
#[test]
fn a_dropped_question_was_interrupted() {
    let t = folder();
    let (evidence, kept) = evidence(&t);
    let opts = options("m");
    block(async {
        let ask = ChangePolicy::Ask(Box::new(|_| Box::pin(std::future::pending())));
        let tools = Tools::new(core(&t), 5000, ask).await.unwrap();
        let write = json!({"path": "n.txt", "content": "x"});
        let (url, _) = serve(vec![asks(&[call("1", "write", write)])]).await;
        let (client, mut talk) = (chat(&url, 1 << 20), Conversation::default());
        let work = async {
            let mut asked = evidence.asked(&opts, "s", 2, Began::at(0));
            let mut see = |e: Event<'_>| asked.see(&e);
            let done = run(&client, &tools, &opts, &mut talk, "질문", &mut see).await;
            asked.end(&done);
        };
        assert!(
            tokio::time::timeout(Duration::from_millis(500), work)
                .await
                .is_err()
        );
    });
    let all = kept.lock().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(
        (all[0].signal_type, all[0].outcome),
        (SignalType::TurnInterrupted, SignalOutcome::Cancelled)
    );
    assert_eq!(all[0].detail["during"], "write");
    assert_eq!(all[0].detail["question"], 2);
}

/// 서버는 `ts` 에서 `seconds` 를 뺀 때를 시작한 때로 보고, 고지를 보기 전에 시작한 일을 버린다 — 종류를 가리지 않고 모든 이벤트에 있어야 한다.
#[test]
fn every_event_tells_when_the_question_began() {
    static NOW: AtomicI64 = AtomicI64::new(1000);
    let t = folder();
    let (evidence, kept) = evidence_at(&t, || {
        let ts = "2026-01-01T00:00:00Z".to_owned();
        (NOW.load(Ordering::SeqCst), ts)
    });
    let began = || Began::at(NOW.load(Ordering::SeqCst));
    let opts = options("m");
    let deny = Asked::new([ChangeAnswer::No]);
    let tools = block(Tools::new(core(&t), 5000, asking(&deny))).unwrap();
    let miss = |id| call(id, "read", json!({"path": "없음"}));
    let write = json!({"path": "n.txt", "content": "x"});
    let task = json!({"agent": opts.subagents[0].name, "prompt": "가"});
    block(async {
        let (url, _) = serve(vec![
            asks(&[miss("1")]),
            asks(&[call("2", "write", write)]),
            asks(&[call("3", "task", task)]),
            asks(&[miss("4")]),
            says("끝"),
            says("끝"),
        ])
        .await;
        let (client, mut talk) = (chat(&url, 1 << 20), Conversation::default());
        let mut asked = evidence.asked(&opts, "s", 1, began());
        // 이벤트가 나는 알림마다 10초가 흐른다.
        let mut see = |e: Event<'_>| {
            if matches!(e, Event::ToolEnd(..) | Event::Task(_, Event::ToolEnd(..))) {
                NOW.fetch_add(10, Ordering::SeqCst);
            }
            asked.see(&e);
        };
        let done = run(&client, &tools, &opts, &mut talk, "질문", &mut see).await;
        asked.end(&done);
    });
    let took = |kept: &Kept| -> Vec<_> {
        let all = std::mem::take(&mut *kept.lock().unwrap());
        keeps_the_contract(&all);
        let of = |e: &EvidenceEvent| (e.signal_type, e.detail["seconds"].as_u64().unwrap());
        all.iter().map(of).collect()
    };
    use SignalType::{ApprovalDenied, TaskOutcome, ToolError, TurnInterrupted};
    assert_eq!(
        took(&kept),
        [
            (ToolError, 10),
            (ApprovalDenied, 20),
            (ToolError, 30),
            (TaskOutcome, 40)
        ]
    );

    // 중단도 같다. 상한까지는 그대로 적는다.
    let max = i64::try_from(SECONDS_MAX).unwrap();
    let asked = evidence.asked(&opts, "s", 1, began());
    NOW.fetch_add(max, Ordering::SeqCst);
    drop(asked);
    assert_eq!(took(&kept), [(TurnInterrupted, SECONDS_MAX)]);
    // 넘으면 남기지 않는다 — 줄여 적으면 시작이 실제보다 늦어 보인다.
    let asked = evidence.asked(&opts, "s", 1, began());
    NOW.fetch_add(max + 1, Ordering::SeqCst);
    drop(asked);
    assert_eq!(took(&kept), []);
    // 도는 중에 시계가 뒤로 가면 흐른 시간으로 잰다. 내림한 만큼 늦어 보이지 않게 1초를 더한다.
    let asked = evidence.asked(&opts, "s", 1, began());
    NOW.fetch_sub(3600, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(1100));
    drop(asked);
    let [(TurnInterrupted, 2..60)] = took(&kept)[..] else {
        panic!("흐른 시간이 아니다");
    };
}

#[test]
fn subagents_are_told_apart_and_events_are_limited() {
    let t = folder();
    let miss = |i: usize| call(&i.to_string(), "read", json!({"path": format!("없음{i}")}));
    let many = |from: usize| asks(&(from..from + 8).map(miss).collect::<Vec<_>>());
    let task = call("t", "task", json!({"agent": "own", "prompt": "SECRET"}));
    let mut opts = options("m");
    opts.subagents.push(Subagent {
        name: "own".into(),
        model: Some("other".into()),
        ..opts.subagents[0].clone()
    });
    let all = events(
        &t,
        block(tools(&t)),
        &opts,
        vec![
            asks(&[task]),
            many(0),
            says("끝"),
            many(8),
            many(16),
            many(24),
            many(32),
            says("끝"),
        ],
    );
    // 도구 실패 서른둘과 끝 하나 — 합계에는 모두 들어간다.
    assert_eq!(all.len(), 33);
    assert_eq!(all[32].detail["tool_errors"], 40);
    let who = |i: usize| (all[i].agent_id.as_deref(), all[i].model_id.as_str());
    assert_eq!((who(0), who(8)), ((None, "other"), (Some("build"), "m")));
    keeps_the_contract(&all);
    for e in &all {
        assert!(serde_json::to_string(&e.detail).unwrap().len() <= DETAIL_MAX_BYTES);
    }
}
