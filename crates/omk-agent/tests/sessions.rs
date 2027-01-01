//! 여러 턴 대화, 압축, 기록을 다시 읽기 — 가짜 서버로.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::{Arc, Mutex};

use omk_agent::{
    AgentError, AgentOptions, Conversation, Event, ExtraTools, Header, Message, Tools, Whole,
    compact, load, run, usage,
};
use serde_json::{Value, json};
use support::*;

type Lines = Arc<Mutex<Vec<String>>>;

fn header() -> Header {
    Header {
        id: "s".into(),
        folder: "/w".into(),
        created: "2026-12-24T00:00:00Z".into(),
    }
}

/// 기록을 메모리에 모으는 대화.
fn saved() -> (Conversation, Lines) {
    let lines = Lines::new(Mutex::new(vec![header().line()]));
    let mut talk = Conversation::default();
    save_to(&mut talk, &lines);
    (talk, lines)
}

fn save_to(talk: &mut Conversation, lines: &Lines) {
    let sink = Arc::clone(lines);
    talk.save_to(
        &header().id,
        Box::new(move |l| {
            assert!(!l.contains('\n'));
            sink.lock().unwrap().push(l.to_owned());
            Ok(())
        }),
    );
}

fn file(lines: &Lines) -> String {
    lines.lock().unwrap().join("\n") + "\n"
}

fn opts(context_tokens: usize) -> AgentOptions {
    AgentOptions {
        model: "m".into(),
        max_steps: 20,
        stream: false,
        context_tokens,
        ..AgentOptions::default()
    }
}

async fn ask(
    url: &str,
    tools: &Tools,
    context: usize,
    talk: &mut Conversation,
    q: &str,
) -> (Result<String, AgentError>, String) {
    let mut log = String::new();
    let mut note = |e: Event<'_>| log.push_str(&format!("{e:?}\n"));
    let r = run(
        &chat(url, 1 << 20),
        tools,
        &opts(context),
        talk,
        q,
        &mut note,
    )
    .await;
    (r.map(|o| o.answer), log)
}

/// 서버가 받아들이는 메시지 열인가 — 호출마다 바로 뒤에 답이 하나씩 있고, 짝 없는 결과와 잇단 user 가 없다.
fn check(messages: &Value) {
    let m = messages.as_array().unwrap();
    assert_eq!(m[0]["role"], "system");
    assert_eq!(m[1]["role"], "user");
    let mut i = 1;
    while i < m.len() {
        assert_ne!(m[i]["role"], "tool", "짝 없는 결과: {messages}");
        assert_ne!(m[i]["role"], "system");
        if m[i]["role"] == "user" {
            assert_ne!(m[i - 1]["role"], "user");
        }
        for c in m[i]["tool_calls"].as_array().into_iter().flatten() {
            i += 1;
            assert_eq!(m[i]["role"], "tool");
            assert_eq!(m[i]["tool_call_id"], c["id"]);
        }
        i += 1;
    }
}

/// 화면에 보일 것 — 모델이 답할 때마다 쓴 컨텍스트를 알리고, 질문 앞에서 세도 같은 값이다. 원문은 순서대로 남는다.
#[test]
fn usage_and_history_are_told() {
    let t = folder();
    block(async {
        let (url, _) = serve(vec![asks(&[call("a", "list", json!({}))]), says("끝")]).await;
        let tools = tools(&t).await;
        let mut talk = Conversation::default();
        let empty = usage(&chat(&url, 1 << 20), &tools, &opts(32_000), &mut talk);
        let (r, log) = ask(&url, &tools, 32_000, &mut talk, "질문").await;
        assert_eq!(r.unwrap(), "끝");
        let told: Vec<usize> = log
            .lines()
            .filter_map(|l| l.strip_prefix("Used(")?.strip_suffix(')')?.parse().ok())
            .collect();
        assert_eq!(told.len(), 2, "{log}");
        // 둘째는 서버가 알린 크기로 배율을 고친 뒤라 첫째보다 작을 수 있다.
        assert!(empty > 0 && empty < told[0], "{empty} {told:?}");
        let now = usage(&chat(&url, 1 << 20), &tools, &opts(32_000), &mut talk);
        assert_eq!(now, told[1]);
        let kinds: Vec<&str> = talk
            .history()
            .map(|m| match m {
                Message::System(_) => "system",
                Message::User(_) => "user",
                Message::Assistant { .. } => "assistant",
                Message::Tool { .. } => "tool",
            })
            .collect();
        assert_eq!(kinds, ["user", "assistant", "tool", "assistant"]);
    });
}

fn big_folder() -> Tmp {
    let t = folder();
    std::fs::write(t.0.join("w/big.txt"), "abcdefg\n".repeat(1000)).unwrap();
    t
}

#[test]
fn turns_continue_and_a_resumed_session_sends_the_same_messages() {
    let t = folder();
    block(async {
        let tools = tools(&t).await;
        let (mut talk, lines) = saved();
        std::fs::write(t.0.join("w/k.txt"), format!("키 {KEY}")).unwrap();
        let (url, seen) = serve(vec![
            asks(&[call("c", "read", json!({"path": "k.txt"}))]),
            says("첫 답"),
            asks(&[call("c", "read", json!({"path": KEY}))]),
            says(&format!("둘째 답 {KEY}")),
        ])
        .await;
        ask(&url, &tools, 1 << 20, &mut talk, "하나")
            .await
            .0
            .unwrap();
        ask(&url, &tools, 1 << 20, &mut talk, &format!("둘 {KEY}"))
            .await
            .0
            .unwrap();
        let sent = seen.lock().unwrap()[2].1["messages"].clone();
        check(&sent);
        let roles: Vec<_> = sent
            .as_array()
            .unwrap()
            .iter()
            .map(|m| &m["role"])
            .collect();
        assert_eq!(
            roles,
            ["system", "user", "assistant", "tool", "assistant", "user"]
        );

        let text = file(&lines);
        assert!(!text.contains(KEY), "{text}");
        assert!(text.contains("[REDACTED]"));
        let back = load(text.as_bytes()).unwrap();
        assert_eq!(back.header, header());
        assert_eq!(back.notices, [""; 0]);
        assert_eq!(back.conversation.messages(), talk.messages());
        assert_eq!(back.conversation.questions(), 2);
        assert_eq!(back.conversation.first_question(), Some("하나"));
    });
}

/// 1차: 오래된 결과만 줄인다. 요약은 부르지 않는다.
#[test]
fn old_results_are_dropped_first() {
    let t = big_folder();
    block(async {
        let tools = tools(&t).await;
        let (mut talk, lines) = saved();
        let mut replies: Vec<Reply> = (0..7)
            .map(|i| {
                // 같은 호출의 되풀이로 멈추지 않게 인자를 달리한다.
                let args = json!({"path": "big.txt", "limit": 90_000 + i});
                asks(&[call(&format!("c{i}"), "read", args)])
            })
            .collect();
        replies.push(says("끝"));
        let (url, seen) = serve(replies).await;
        // 결과 하나가 2000 토큰쯤이다.
        let (r, log) = ask(&url, &tools, 20_000, &mut talk, "읽어").await;
        r.unwrap();
        assert!(
            log.contains("Compacted") && log.contains("summarized: false"),
            "{log}"
        );
        assert!(!log.contains("Summarizing"));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 8);
        for (_, b) in seen.iter() {
            check(&b["messages"]);
        }
        let last = seen[7].1["messages"].as_array().unwrap();
        assert!(last[3]["content"].as_str().unwrap().contains("결과 생략"));
        assert!(
            last[last.len() - 1]["content"]
                .as_str()
                .unwrap()
                .contains("abcdefg")
        );
        let back = load(file(&lines).as_bytes()).unwrap().conversation;
        assert_eq!(back.messages(), talk.messages());
        // 원문은 파일에 남는다.
        assert_eq!(
            file(&lines)
                .matches("abcdefg\\nabcdefg\\nabcdefg\\n")
                .count()
                / 333,
            7
        );
    });
}

/// 2차: 서버가 준 사용량이 임계를 넘으면 앞부분을 요약으로 바꾼다. 재개해도 같다.
#[test]
fn the_front_becomes_a_summary_and_survives_a_resume() {
    let t = folder();
    block(async {
        let tools = tools(&t).await;
        let (mut talk, lines) = saved();
        let long = "설명 ".repeat(1500);
        let mut replies: Vec<Reply> = (0..5).map(|_| says(&long)).collect();
        replies.push(says(&format!("요약함 {KEY}")));
        replies.push(says("마지막"));
        let (url, seen) = serve(replies).await;
        for i in 0..5 {
            let (r, log) = ask(&url, &tools, 24_000, &mut talk, &format!("질문{i}")).await;
            r.unwrap();
            assert!(!log.contains("Compacted"), "{i}: {log}");
        }
        let (r, log) = ask(&url, &tools, 12_000, &mut talk, "질문5").await;
        assert_eq!(r.unwrap(), "마지막");
        assert!(
            log.contains("Summarizing") && log.contains("summarized: true"),
            "{log}"
        );
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 7);
            // 요약을 시키는 호출에는 도구가 없다.
            assert!(seen[5].1.get("tools").is_none());
            assert!(
                seen[5].1["messages"][1]["content"]
                    .as_str()
                    .unwrap()
                    .contains("질문0")
            );
            let m = &seen[6].1["messages"];
            check(m);
            let first = m[1]["content"].as_str().unwrap();
            assert!(
                first.contains("요약함 [REDACTED]") && first.contains("질문1"),
                "{first}"
            );
            assert!(!m.to_string().contains("질문0"));
            // 최근 네 턴은 그대로다.
            assert_eq!(m.to_string().matches(long.as_str()).count(), 4);
        }
        let text = file(&lines);
        assert!(text.contains("질문0") && !text.contains(KEY));
        let mut back = load(text.as_bytes()).unwrap().conversation;
        assert_eq!(back.messages(), talk.messages());

        // 이어서 묻고 다시 읽어도 같다.
        save_to(&mut back, &lines);
        let (url, _) = serve(vec![says("더")]).await;
        ask(&url, &tools, 1 << 20, &mut back, "이어서")
            .await
            .0
            .unwrap();
        let again = load(file(&lines).as_bytes()).unwrap();
        assert_eq!(again.notices, [""; 0]);
        assert_eq!(again.conversation.messages(), back.messages());
    });
}

#[test]
fn usage_from_the_server_decides() {
    let t = big_folder();
    block(async {
        let tools = tools(&t).await;
        for (used, dropped) in [(100, false), (90_000, true)] {
            let mut talk = Conversation::default();
            let mut replies = Vec::new();
            for i in 0..6 {
                let m = json!({"role": "assistant", "content": "", "tool_calls": [call(&format!("c{i}"), "read", json!({"path": "big.txt", "limit": 90_000 + i}))]});
                replies.push(plain(
                    "200 OK",
                    &json!({"choices": [{"message": m, "finish_reason": "tool_calls"}], "usage": {"prompt_tokens": used - 1, "completion_tokens": 1}}),
                ));
            }
            replies.extend([says("요약"), says("끝"), says("끝")]);
            let (url, _) = serve(replies).await;
            let (r, log) = ask(&url, &tools, 100_000, &mut talk, "읽어").await;
            r.unwrap();
            assert_eq!(log.contains("Compacted"), dropped, "{log}");
        }
    });
}

#[test]
fn asked_compaction_needs_something_old() {
    let t = folder();
    block(async {
        let tools = tools(&t).await;
        let mut talk = Conversation::default();
        let long = "설명 ".repeat(200);
        let mut replies: Vec<Reply> = (0..6).map(|_| says(&long)).collect();
        // 빈 요약은 쓰지 않는다.
        replies.extend([says(" "), says("요약")]);
        let (url, _) = serve(replies).await;
        let c = chat(&url, 1 << 20);
        let o = opts(1 << 20);
        let mut quiet = |_: Event<'_>| {};
        for i in 0..6 {
            if i == 4 {
                assert!(
                    compact(&c, &tools, &o, &mut talk, &mut quiet)
                        .await
                        .unwrap()
                        .is_none()
                );
            }
            ask(&url, &tools, 1 << 20, &mut talk, &format!("질문{i}"))
                .await
                .0
                .unwrap();
        }
        let before = talk.messages();
        assert!(
            compact(&c, &tools, &o, &mut talk, &mut quiet)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(talk.messages(), before);
        let done = compact(&c, &tools, &o, &mut talk, &mut quiet)
            .await
            .unwrap()
            .unwrap();
        assert!(done.summarized && done.after < done.before);
    });
}

/// 저절로 한 요약도 그 질문에서 모델이 한 말이다 — 끊겼거나 모르면 뒤의 답이 정상이어도 온전하지 않다. 요약은 앞처럼 쓴다.
#[test]
fn a_question_is_as_whole_as_its_summary() {
    let t = folder();
    block(async {
        let tools = tools(&t).await;
        for (finish, want) in [
            ("stop", Whole::Yes),
            ("length", Whole::Cut),
            ("모르는 말", Whole::Unknown),
        ] {
            let ends = |text: &str, finish| {
                sse(&[delta(json!({"content": text}), Some(finish))], true, 4096)
            };
            let long = "설명 ".repeat(1500);
            let mut replies: Vec<Reply> = (0..5).map(|_| says(&long)).collect();
            replies.extend([
                ends("요약함", finish),
                ends("마지막", "stop"),
                ends("다음", "stop"),
            ]);
            let (url, _) = serve(replies).await;
            let mut talk = Conversation::default();
            for i in 0..5 {
                let (r, _) = ask(&url, &tools, 24_000, &mut talk, &format!("질문{i}")).await;
                r.unwrap();
            }
            let client = chat(&url, 1 << 20);
            let mut summarized = false;
            let mut note = |e: Event<'_>| {
                if let Event::Compacted(c) = e {
                    summarized |= c.summarized;
                }
            };
            let r = run(
                &client,
                &tools,
                &opts(12_000),
                &mut talk,
                "질문5",
                &mut note,
            )
            .await;
            let r = r.unwrap();
            assert_eq!((r.answer.as_str(), r.whole), ("마지막", want), "{finish}");
            assert!(summarized, "{finish}");
            // 다음 질문의 것은 새로 센다.
            let r = run(
                &client,
                &tools,
                &opts(1 << 20),
                &mut talk,
                "질문6",
                &mut |_| {},
            )
            .await;
            let r = r.unwrap();
            assert_eq!((r.answer.as_str(), r.whole), ("다음", Whole::Yes));
        }
    });
}

/// 도구가 도는 중에 버려도 기록이 남고, 다음 질문이 유효한 꼴로 이어진다.
#[cfg(unix)]
#[test]
fn an_abandoned_turn_can_be_continued() {
    use omk_agent::ChangePolicy;
    use omk_bridge_core::exec::ConfirmAnswer;
    let t = folder();
    block(async {
        let a = Asked::new([ConfirmAnswer::Yes]);
        let tools = Tools::new(exec_core(&t, &a), 5000, ChangePolicy::Allow)
            .await
            .unwrap();
        let (mut talk, lines) = saved();
        let (url, seen) = serve(vec![
            asks(&[call(
                "c",
                "exec",
                json!({"command": "touch begun; sleep 30"}),
            )]),
            says("이어서 답"),
        ])
        .await;
        let begun = async {
            while !t.0.join("w/begun").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            _ = ask(&url, &tools, 1 << 20, &mut talk, "돌려") => panic!("끝나면 안 된다"),
            () = begun => {}
        }
        let back = load(file(&lines).as_bytes()).unwrap().conversation;
        assert_eq!(back.messages(), talk.messages());
        ask(&url, &tools, 1 << 20, &mut talk, "계속")
            .await
            .0
            .unwrap();
        let m = seen.lock().unwrap()[1].1["messages"].clone();
        check(&m);
        assert!(m[3]["content"].as_str().unwrap().contains("중단"));
    });
}

#[test]
fn damage_is_told_and_the_rest_is_kept() {
    let h = header().line();
    let user = |n: usize, t: &str| json!({"type": "user", "n": n, "text": t}).to_string();
    let lines = [
        h.clone(),
        user(0, "가"),
        r#"{"type":"assistant","n":1,"tex"#.to_owned(),
        json!({"type": "tool", "n": 2, "call_id": "c", "content": "주인 없는 결과"}).to_string(),
        json!({"type": "assistant", "n": 3, "text": "답", "tool_calls": [], "mood": 1}).to_string(),
        json!({"type": "bookmark", "x": 1}).to_string(),
        // 자리가 겹치거나 기록 밖을 가리키는 줄.
        user(1, "겹침"),
        json!({"type": "summary", "before": 99, "text": "x"}).to_string(),
        json!({"type": "user", "n": 99_999_999, "text": "x"}).to_string(),
        r#"{"type":"user","n":4,"te"#.to_owned(),
    ];
    let got = load(lines.join("\n").as_bytes()).unwrap();
    let told = got.notices.join("\n");
    assert!(
        told.contains("깨진 줄 5개") && told.contains("(줄 3, 7, 8, 9, 10)"),
        "{told}"
    );
    assert!(
        told.contains("1개가 빠져") && told.contains("bookmark") && told.contains("mood"),
        "{told}"
    );
    let m = got.conversation.messages();
    assert_eq!(m.len(), 3, "{m:?}");

    for (text, why) in [
        (String::new(), "첫 줄"),
        (user(0, "가"), "첫 줄"),
        (h.replace("\"version\":1", "\"version\":2"), "더 새로운 판"),
        (h.replace("\"version\":1", "\"version\":0"), "첫 줄"),
        (h.replace("/w\"", "/w\",\"x"), "첫 줄"),
    ] {
        let Err(e) = load(text.as_bytes()) else {
            panic!("열리면 안 된다: {text}");
        };
        assert!(e.contains(why), "{e}");
    }
}

#[test]
fn the_link_line_is_written_before_the_next_question() {
    let t = folder();
    block(async {
        let (url, _) = serve(vec![says("하나"), says("둘"), says("셋")]).await;
        let tools = tools(&t).await;
        let (mut talk, lines) = saved();
        talk.set_link("openmake", "https://example.test");
        // 질문이 없으면 파일에 적지 않는다.
        assert_eq!(lines.lock().unwrap().len(), 1);
        ask(&url, &tools, 32_000, &mut talk, "첫 질문")
            .await
            .0
            .unwrap();
        talk.set_link("openmake", "https://example.test");
        ask(&url, &tools, 32_000, &mut talk, "둘째 질문")
            .await
            .0
            .unwrap();
        talk.set_link("local", "http://127.0.0.1:11434/v1");
        ask(&url, &tools, 32_000, &mut talk, "셋째 질문")
            .await
            .0
            .unwrap();
        let text = file(&lines);
        let links: Vec<&str> = text.lines().filter(|l| l.contains("\"link\"")).collect();
        assert_eq!(links.len(), 2, "{text}");
        // link 줄은 그 질문 줄 바로 앞이다.
        let all: Vec<&str> = text.lines().collect();
        let at = all.iter().position(|l| l.contains("셋째 질문")).unwrap();
        assert!(all[at - 1].contains("\"local\""), "{text}");
        let loaded = load(text.as_bytes()).unwrap();
        assert_eq!(
            loaded.conversation.last_link(),
            Some(("local", "http://127.0.0.1:11434/v1"))
        );
        assert_eq!(loaded.conversation.questions(), 3);
    });
}

#[test]
fn an_old_session_without_a_link_line_loads_the_same() {
    let h = header().line();
    let user = json!({"type": "user", "n": 0, "text": "가"}).to_string();
    let plain = load(format!("{h}\n{user}\n").as_bytes()).unwrap();
    assert_eq!(plain.conversation.last_link(), None);
    // 모르는 종류로 건너뛰는 옛 판 흉내 — 대화는 같다.
    let with_link = load(
        format!(
            "{h}\n{}\n{user}\n",
            json!({"type": "link", "provider": "local", "dest": "http://127.0.0.1:1/v1"})
        )
        .as_bytes(),
    )
    .unwrap();
    assert_eq!(
        with_link.conversation.messages(),
        plain.conversation.messages()
    );
    // 깨진 기록이 마지막이면 어디로 붙었는지 모른다 — 그 앞의 기록을 마지막으로 보지 않는다.
    let good = json!({"type": "link", "provider": "local", "dest": "http://127.0.0.1:1/v1"});
    for bad in [
        json!({"type": "link", "provider": 7, "dest": "x"}),
        json!({"type": "link", "provider": "local"}),
        json!({"type": "link", "provider": "local", "dest": ""}),
    ] {
        for before in [String::new(), format!("{good}\n")] {
            let text = format!("{h}\n{before}{bad}\n{user}\n");
            let broken = load(text.as_bytes()).unwrap();
            assert_eq!(broken.conversation.last_link(), Some(("", "")), "{text}");
            assert!(
                broken.notices.join("\n").contains("깨진 줄"),
                "{:?}",
                broken.notices
            );
        }
    }
}

/// 목록의 주인은 대화다 — 세션 줄로 남고, 다시 열면 살아나고, 앞이 요약되어도 모델이 본다.
#[test]
fn the_todo_list_survives_a_resume_and_a_summary() {
    let t = folder();
    block(async {
        let tools = tools(&t).await.with_extras(ExtraTools {
            todo: true,
            ..ExtraTools::default()
        });
        let (mut talk, lines) = saved();
        let items = json!({"items": "[x] 읽기\n[~] 고치기"});
        let long = "설명 ".repeat(1500);
        let mut replies = vec![asks(&[call("t", "todo", items)]), says("적었다")];
        replies.extend((0..5).map(|_| says(&long)));
        replies.extend([says("요약함"), says("마지막")]);
        let (url, seen) = serve(replies).await;
        let (r, log) = ask(&url, &tools, 1 << 20, &mut talk, "계획").await;
        r.unwrap();
        let (told, ended) = (log.find("Todo(").unwrap(), log.find("ToolEnd").unwrap());
        assert!(told < ended, "{log}");
        assert_eq!(talk.todos().len(), 2);

        let mut back = load(file(&lines).as_bytes()).unwrap();
        assert_eq!(back.notices, [""; 0]);
        assert_eq!(back.conversation.todos(), talk.todos());
        // 모르는 줄로 건너뛰는 옛 판도 메시지는 그대로 읽는다.
        let old: String = file(&lines).replace("\"type\":\"todo\"", "\"type\":\"later\"");
        let old = load(old.as_bytes()).unwrap().conversation;
        // (시스템 글은 적지 않고 실행할 때 붙인다.)
        assert_eq!(old.messages()[1..], talk.messages()[1..]);
        assert!(old.todos().is_empty());

        for i in 0..5 {
            ask(
                &url,
                &tools,
                24_000,
                &mut back.conversation,
                &format!("질문{i}"),
            )
            .await
            .0
            .unwrap();
        }
        let (r, log) = ask(&url, &tools, 12_000, &mut back.conversation, "질문5").await;
        assert_eq!(r.unwrap(), "마지막");
        assert!(log.contains("summarized: true"), "{log}");
        let seen = seen.lock().unwrap();
        let first = seen.last().unwrap().1["messages"][1]["content"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            first.contains("Current todo list:") && first.contains("고치기"),
            "{first}"
        );
    });
}

#[test]
fn a_broken_todo_line_is_skipped() {
    let line = |v: Value| json!({"type": "todo", "items": v}).to_string();
    // 200자를 넘어 잘린 글은 `…` 까지 201자다.
    let cut = format!("{}…", "가".repeat(200));
    let text = [
        header().line(),
        line(json!([{"state": "done", "text": cut}])),
    ]
    .join("\n")
        + "\n";
    let got = load(text.as_bytes()).unwrap();
    assert!(got.notices.is_empty(), "{:?}", got.notices);
    assert_eq!(got.conversation.todos()[0].text, cut);
    let good = line(json!([{"state": "pending", "text": "가"}]));
    let many: Vec<Value> = (0..51)
        .map(|_| json!({"state": "done", "text": "x"}))
        .collect();
    for bad in [
        json!([{"state": "later", "text": "나"}]),
        json!([{"state": "done", "text": "x".repeat(202)}]),
        json!(many),
        json!("글"),
    ] {
        let text = [header().line(), good.clone(), line(bad)].join("\n") + "\n";
        let got = load(text.as_bytes()).unwrap();
        assert!(
            got.notices.join("\n").contains("(줄 3)"),
            "{:?}",
            got.notices
        );
        assert_eq!(got.conversation.todos()[0].text, "가");
    }
    let text = [header().line(), good, line(json!([]))].join("\n") + "\n";
    let got = load(text.as_bytes()).unwrap();
    assert!(got.notices.is_empty() && got.conversation.todos().is_empty());
}
