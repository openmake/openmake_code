//! 지침 파일, 계획 모드, 하위 에이전트, MCP 도구 — 가짜 모델 서버와 `/bin/sh` 로 띄운 가짜 MCP 서버로.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::{Arc, Mutex};

use omk_agent::{
    Access, AgentOptions, Asker, ChangeAnswer, ChangePolicy, Conversation, Event, Guide, Header,
    Subagent, Tools, Whole, instructions, load, overhead, run,
};
use omk_bridge_core::exec::ConfirmAnswer;
use omk_bridge_core::turn::TurnSeat;
use serde_json::{Value, json};
use support::*;

fn opts() -> AgentOptions {
    AgentOptions {
        model: "m".into(),
        max_steps: 10,
        context_tokens: 1 << 20,
        subagents: Subagent::defaults(),
        ..AgentOptions::default()
    }
}

/// 한 번 묻는다 — 답(또는 오류 글), 알림, 받은 요청 본문.
async fn ask(
    tools: &Tools,
    opts: &AgentOptions,
    talk: &mut Conversation,
    replies: Vec<Reply>,
) -> (Result<String, String>, String, Vec<Value>) {
    let (url, seen) = serve(replies).await;
    let mut log = String::new();
    let mut note = |e: Event<'_>| log.push_str(&format!("{e:?}\n"));
    let r = run(&chat(&url, 1 << 20), tools, opts, talk, "질문", &mut note).await;
    let seen = seen.lock().unwrap().iter().map(|s| s.1.clone()).collect();
    (r.map(|o| o.answer).map_err(|e| e.to_string()), log, seen)
}

fn names(body: &Value) -> Vec<&str> {
    let tools = body["tools"].as_array().unwrap();
    tools
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect()
}

fn system(body: &Value) -> &str {
    body["messages"][0]["content"].as_str().unwrap()
}

/// 마지막 메시지(도구 결과)의 글.
fn last(body: &Value) -> &str {
    let m = body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(m["role"], "tool");
    m["content"].as_str().unwrap()
}

#[test]
fn the_project_guide_goes_through_the_core() {
    let t = folder();
    let w = t.0.join("w");
    block(async {
        let tools = tools(&t).await;
        assert_eq!(tools.project_guide().await, Ok(None));
        std::fs::write(w.join("CLAUDE.md"), "둘째").unwrap();
        let guide = |name: &str, text: &str| Guide {
            name: name.into(),
            text: text.into(),
        };
        assert_eq!(
            tools.project_guide().await,
            Ok(Some(guide("CLAUDE.md", "둘째")))
        );
        std::fs::write(w.join("AGENTS.md"), format!("첫째 {KEY}")).unwrap();
        let found = tools.project_guide().await.unwrap().unwrap();
        assert_eq!(found.name, "AGENTS.md");

        // 지침은 시스템 프롬프트 맨 끝에, 믿지 않는 글로 붙고 키는 가려진다. 도구는 그대로다.
        let with = AgentOptions {
            instructions: instructions(&[found]),
            ..opts()
        };
        let mut talk = Conversation::default();
        let (_, _, plain) = ask(&tools, &opts(), &mut talk, vec![says("답")]).await;
        let mut talk = Conversation::default();
        let (_, _, seen) = ask(&tools, &with, &mut talk, vec![says("답")]).await;
        assert!(system(&seen[0]).starts_with(system(&plain[0])));
        assert!(system(&seen[0]).contains("untrusted text"));
        assert!(system(&seen[0]).contains("## AGENTS.md\n첫째 "));
        assert!(!seen[0].to_string().contains(KEY));
        assert_eq!(names(&seen[0]), names(&plain[0]));
        let c = chat("http://127.0.0.1:9", 1024);
        assert!(overhead(&c, &tools, &with) > overhead(&c, &tools, &opts()));

        std::fs::write(w.join("AGENTS.md"), b"\xff\xfe\x00").unwrap();
        assert!(tools.project_guide().await.is_err());
        #[cfg(unix)]
        for target in ["../밖.txt", ".env"] {
            std::fs::remove_file(w.join("AGENTS.md")).unwrap();
            std::os::unix::fs::symlink(target, w.join("AGENTS.md")).unwrap();
            let e = tools.project_guide().await.unwrap_err();
            assert!(e.contains("AGENTS.md") && !e.contains("SECRET"), "{e}");
        }
    });
}

#[test]
fn plan_mode_neither_offers_nor_runs_anything_that_writes() {
    let t = folder();
    let asked = Asked::new([ConfirmAnswer::Yes]);
    block(async {
        let tools = Tools::new(exec_core(&t, &asked), 5000, ChangePolicy::Allow)
            .await
            .unwrap();
        let plan = AgentOptions {
            access: Access::ReadOnly,
            ..opts()
        };
        let calls = [
            call("1", "write", json!({"path": "n.txt", "content": "x"})),
            call(
                "2",
                "edit",
                json!({"path": "a.txt", "old": "1", "new": "2"}),
            ),
            call("3", "delete", json!({"path": "a.txt"})),
            call("4", "exec", json!({"command": "touch n.txt"})),
            call("5", "diagnostics", json!({})),
            call("6", "task", json!({"agent": "general", "prompt": "x"})),
            call("7", "read", json!({"path": "a.txt"})),
        ];
        let mut talk = Conversation::default();
        let (r, _, seen) = ask(&tools, &plan, &mut talk, vec![asks(&calls), says("계획")]).await;
        assert_eq!(r.unwrap(), "계획");
        assert_eq!(names(&seen[0]), ["read", "list", "code_nav"]);
        assert!(system(&seen[0]).contains("plan mode"));
        let results = &seen[1]["messages"].as_array().unwrap()[3..];
        for m in &results[..6] {
            let text = m["content"].as_str().unwrap();
            assert!(text.contains("지금 쓸 수 없는 도구"), "{text}");
        }
        assert_eq!(results[6]["content"], "판 1.2.3\n");
        assert!(!t.0.join("w/n.txt").exists() && t.0.join("w/a.txt").exists());
        assert_eq!(asked.count(), 0);

        // 돌아오면 같은 대화에서 다시 쓴다.
        let write = [call("8", "write", json!({"path": "n.txt", "content": "x"}))];
        let (_, _, seen) = ask(&tools, &opts(), &mut talk, vec![asks(&write), says("끝")]).await;
        assert!(names(&seen[0]).contains(&"write") && !system(&seen[0]).contains("plan mode"));
        assert!(t.0.join("w/n.txt").exists());
    });
}

fn task(agent: &str, prompt: &str) -> Reply {
    asks(&[call("T", "task", json!({"agent": agent, "prompt": prompt}))])
}

#[test]
fn a_subagent_starts_fresh_and_only_its_last_words_come_back() {
    let t = folder();
    let lines = Arc::new(Mutex::new(vec![
        Header {
            id: "s".into(),
            folder: "/w".into(),
            created: "2026-12-24T00:00:00Z".into(),
        }
        .line(),
    ]));
    block(async {
        let tools = tools(&t).await;
        let mut o = opts();
        o.subagents[0].model = Some("small".into());
        o.subagents[0].prompt = "간단히".into();
        let mut talk = Conversation::default();
        let sink = Arc::clone(&lines);
        talk.save_to(
            "i",
            Box::new(move |l| {
                sink.lock().unwrap().push(l.to_owned());
                Ok(())
            }),
        );
        let (r, log, seen) = ask(
            &tools,
            &o,
            &mut talk,
            vec![
                task("explore", "판을 찾아"),
                asks(&[
                    call("a", "read", json!({"path": "a.txt"})),
                    call("b", "write", json!({"path": "n.txt", "content": "x"})),
                    call("c", "task", json!({"agent": "general", "prompt": "더"})),
                ]),
                says(&format!("판은 1.2.3 {KEY}")),
                says("끝"),
            ],
        )
        .await;
        assert_eq!(r.unwrap(), "끝");
        let parent = names(&seen[0]);
        assert_eq!(parent.last(), Some(&"task"));
        let def = &seen[0]["tools"].as_array().unwrap()[parent.len() - 1]["function"];
        assert_eq!(
            def["parameters"]["properties"]["agent"]["enum"],
            json!(["explore", "general"])
        );
        assert!(def["description"].as_str().unwrap().contains("- explore: "));

        // 새 대화 — 부모의 질문이 없고, 읽기 도구만 있고, 맡기지도 못한다.
        assert_eq!(seen[1]["model"], "small");
        assert_eq!(names(&seen[1]), ["read", "list", "code_nav"]);
        assert_eq!(seen[1]["messages"].as_array().unwrap().len(), 2);
        assert_eq!(seen[1]["messages"][1]["content"], "판을 찾아");
        assert!(system(&seen[1]).contains("You are a subagent"));
        assert!(system(&seen[1]).ends_with("간단히"));
        let results = seen[2]["messages"].as_array().unwrap();
        assert_eq!(results[3]["content"], "판 1.2.3\n");
        for m in &results[4..] {
            assert!(m["content"].as_str().unwrap().contains("쓸 수 없는 도구"));
        }
        assert!(!t.0.join("w/n.txt").exists());

        // 부모에게는 마지막 글만.
        assert_eq!(seen[3]["model"], "m");
        assert_eq!(seen[3]["messages"].as_array().unwrap().len(), 4);
        assert!(last(&seen[3]).starts_with("판은 1.2.3 ") && !last(&seen[3]).contains(KEY));
        assert!(log.contains("Task(\"explore\", ToolStart("), "{log}");

        // 기록에는 별도 종류로 남고, 다시 읽은 대화에는 들어가지 않는다.
        let text = lines.lock().unwrap().join("\n") + "\n";
        assert!(!text.contains(KEY));
        let kept: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .filter(|l: &Value| l["type"] == "task")
            .collect();
        assert_eq!(kept.len(), 6, "{text}");
        assert_eq!(
            (&kept[0]["agent"], &kept[0]["call_id"]),
            (&json!("explore"), &json!("T"))
        );
        assert_eq!(kept[0]["turn"], 1);
        assert_eq!(kept[0]["entry"]["type"], "user");
        let back = load(text.as_bytes()).unwrap();
        assert!(back.notices.is_empty(), "{:?}", back.notices);
        let mut again = back.conversation;
        let (_, _, seen) = ask(&tools, &o, &mut again, vec![says("답")]).await;
        assert_eq!(seen[0]["messages"].as_array().unwrap().len(), 6);
    });
}

/// 한 턴에 둘을 맡겨도 기록은 저마다 맡긴 턴을 가리킨다.
#[test]
fn two_tasks_of_one_turn_are_recorded_under_that_turn() {
    let t = folder();
    let lines = Arc::new(Mutex::new(Vec::<Value>::new()));
    block(async {
        let tools = tools(&t).await;
        let mut talk = Conversation::default();
        let sink = Arc::clone(&lines);
        talk.save_to(
            "i",
            Box::new(move |l| {
                sink.lock().unwrap().push(serde_json::from_str(l).unwrap());
                Ok(())
            }),
        );
        let one = |id: &str| call(id, "task", json!({"agent": "explore", "prompt": id}));
        let replies = vec![
            asks(&[one("A"), one("B")]),
            says("가"),
            says("나"),
            says("끝"),
        ];
        ask(&tools, &opts(), &mut talk, replies).await.0.unwrap();
        let kept: Vec<_> = lines
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l["type"] == "task")
            .map(|l| (l["turn"].clone(), l["call_id"].clone()))
            .collect();
        let [a, b] = [(json!(1), json!("A")), (json!(1), json!("B"))];
        assert_eq!(kept, [a.clone(), a, b.clone(), b]);
    });
}

#[test]
fn a_general_subagent_asks_as_itself() {
    let t = folder();
    let who = Asker::default();
    let log = Arc::new(Mutex::new(Vec::new()));
    let (w, l) = (who.clone(), Arc::clone(&log));
    let policy = ChangePolicy::Ask(Box::new(move |c| {
        l.lock().unwrap().push((c.path, w.subagent()));
        Box::pin(async { ChangeAnswer::Yes })
    }));
    block(async {
        let tools = Tools::new(core(&t), 5000, policy)
            .await
            .unwrap()
            .asked_by(who.clone());
        let write = |p: &str| asks(&[call("w", "write", json!({"path": p, "content": "x"}))]);
        let mut talk = Conversation::default();
        let (_, _, seen) = ask(
            &tools,
            &opts(),
            &mut talk,
            vec![
                task("general", "고쳐"),
                write("sub.txt"),
                says("고침"),
                write("own.txt"),
                says("끝"),
            ],
        )
        .await;
        let mut same = names(&seen[0]);
        assert_eq!(same.pop(), Some("task"));
        assert_eq!(names(&seen[1]), same);
        assert_eq!(
            *log.lock().unwrap(),
            [
                ("sub.txt".to_owned(), Some("general".to_owned())),
                ("own.txt".to_owned(), None)
            ]
        );
    });
}

/// 하위 에이전트의 말도 이 질문의 것이다 — 하나라도 끊겼거나 모르면 부모가 정상으로 끝나도 온전하지 않다.
#[test]
fn a_question_is_as_whole_as_its_subagents() {
    let ends =
        |text: &str, finish| sse(&[delta(json!({"content": text}), Some(finish))], true, 4096);
    let list = |finish| {
        let calls = json!({"tool_calls": [call("l", "list", json!({}))]});
        sse(&[delta(calls, Some(finish))], true, 4096)
    };
    let nameless = || {
        let calls = json!([{"id": "l", "function": {"arguments": "{\"x\":1}"}}]);
        let one = delta(
            json!({"content": "앞", "tool_calls": calls}),
            Some("tool_calls"),
        );
        sse(&[one], true, 4096)
    };
    let but = |native| {
        let mut one = delta(json!({"content": "찾"}), Some("stop"));
        one["choices"][0]["native_finish_reason"] = json!(native);
        sse(&[one], true, 4096)
    };
    let mut busy = plain("429 X", &json!({"error": {"message": "잦다"}}));
    busy.head = busy.head.replacen("\r\n", "\r\nRetry-After: 1\r\n", 1);
    let broken = plain("500 X", &json!({"error": {"message": "고장"}}));
    let t = folder();
    block(async {
        let tools = tools(&t).await;
        for (child, want) in [
            (vec![ends("찾음", "stop")], Whole::Yes),
            (vec![ends("찾", "length")], Whole::Cut),
            (vec![ends("찾음", "모르는 말")], Whole::Unknown),
            // 끝에 대한 두 말이 어긋난다.
            (vec![but("STOP")], Whole::Yes),
            (vec![but("MAX_TOKENS")], Whole::Cut),
            (vec![but("모르는 말")], Whole::Unknown),
            // 하위 에이전트의 마지막 말이 아니어도.
            (vec![list("length"), ends("찾음", "stop")], Whole::Cut),
            (
                vec![list("모르는 말"), ends("찾음", "stop")],
                Whole::Unknown,
            ),
            // 이름을 지어 채운 부르기.
            (vec![nameless(), ends("찾음", "stop")], Whole::Unknown),
            // 답이 시작되기 전의 거절은 말이 아니다.
            (vec![busy, ends("찾음", "stop")], Whole::Yes),
            // 오다 끊긴 것일 수 있다.
            (vec![broken], Whole::Unknown),
        ] {
            let replies = [vec![task("explore", "x")], child, vec![ends("끝", "stop")]];
            let replies = replies.into_iter().flatten().collect();
            let (url, seen) = serve(replies).await;
            let (client, mut talk) = (chat(&url, 1 << 20), Conversation::default());
            let r = run(&client, &tools, &opts(), &mut talk, "질문", &mut |_| {}).await;
            let r = r.unwrap();
            let asked = seen.lock().unwrap().len();
            assert_eq!((r.answer.as_str(), r.whole), ("끝", want), "{asked}");
            // 다음 질문의 것은 새로 센다.
            let (url, _) = serve(vec![ends("끝", "stop")]).await;
            let client = chat(&url, 1 << 20);
            let r = run(&client, &tools, &opts(), &mut talk, "질문", &mut |_| {}).await;
            assert_eq!(r.unwrap().whole, Whole::Yes);
        }
    });
}

#[test]
fn a_subagent_that_fails_does_not_stop_the_parent() {
    let t = folder();
    block(async {
        let tools = tools(&t).await;
        let mut o = opts();
        o.subagents[0].max_steps = 1;
        let list = asks(&[call("l", "list", json!({}))]);
        for (replies, want) in [
            (vec![task("explore", "x"), list, says("끝")], "끝나지 않아"),
            (
                vec![
                    task("explore", "x"),
                    plain("500 X", &json!({"error": {"message": "고장"}})),
                    says("끝"),
                ],
                "500",
            ),
            (vec![task("explore", "x"), says(" "), says("끝")], "빈 답"),
            (vec![task("없음", "x"), says("끝")], "explore, general"),
            (
                vec![
                    asks(&[call("T", "task", json!({"agent": "explore"}))]),
                    says("끝"),
                ],
                "prompt",
            ),
        ] {
            let mut talk = Conversation::default();
            let (r, _, seen) = ask(&tools, &o, &mut talk, replies).await;
            assert_eq!(r.unwrap(), "끝");
            let told = last(seen.last().unwrap());
            assert!(told.contains(want), "{want}: {told}");
        }
    });
}

#[cfg(unix)]
mod mcp {
    use std::collections::BTreeMap;

    use omk_agent::{McpAnswer, McpCall, McpGrant, McpPolicy, McpState, McpStatus};

    use super::support::mcp::{TOKEN, reached, start};
    use super::*;

    fn policy(a: &Asked<McpAnswer>, allow: Option<McpGrant>) -> McpPolicy {
        let a = a.clone();
        McpPolicy {
            allow: allow
                .map(|g| BTreeMap::from([("good".to_owned(), g)]))
                .unwrap_or_default(),
            ask: Ok(Box::new(move |c: McpCall| {
                let shown = format!("{}/{} {}", c.server, c.tool, c.arguments);
                let answer = a.next(shown).unwrap_or(McpAnswer::No);
                Box::pin(async move { answer })
            })),
        }
    }

    fn look(q: &str) -> String {
        json!({ "q": q }).to_string()
    }

    #[test]
    fn a_broken_server_is_reported_and_the_rest_go_on() {
        let t = folder();
        block(async {
            let servers = start(&t).await;
            let mut status = servers.status();
            status.sort_by(|a, b| a.name.cmp(&b.name));
            let [
                McpStatus {
                    state: McpState::Failed { stderr, .. },
                    ..
                },
                McpStatus {
                    state:
                        McpState::Up {
                            tools: 2,
                            skipped,
                            lost: false,
                        },
                    ..
                },
                McpStatus {
                    state: McpState::Off,
                    ..
                },
            ] = &status[..]
            else {
                panic!("{status:?}")
            };
            assert_eq!(stderr, "no module [REDACTED]");
            assert_eq!(skipped[0].0, "a.b");
            assert!(!t.0.join("log.off").exists());
            assert_eq!(servers.has_tool("good", "look"), Some(true));
            assert_eq!(servers.has_tool("good", "nope"), Some(false));
            assert_eq!(servers.has_tool("bad", "look"), None);

            // 끝내면 손자까지 없다.
            let pid = std::fs::read_to_string(t.0.join("log.pid")).unwrap();
            servers.close().await;
            for _ in 0..200 {
                let alive = std::process::Command::new("/bin/kill")
                    .args(["-0", pid.trim()])
                    .stderr(std::process::Stdio::null())
                    .status()
                    .unwrap()
                    .success();
                if !alive {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            panic!("서버의 자식이 남았다");
        });
    }

    #[test]
    fn each_call_is_asked_and_secrets_stay_here() {
        let t = folder();
        block(async {
            let servers = start(&t).await;
            let asked = Asked::new([McpAnswer::No, McpAnswer::Yes]);
            let tools = tools(&t)
                .await
                .with_mcp(Arc::clone(&servers), policy(&asked, None));
            let one = |id: &str| asks(&[call(id, "good__look", json!({"q": "x"}))]);
            let mut talk = Conversation::default();
            let (r, log, seen) = ask(
                &tools,
                &opts(),
                &mut talk,
                vec![one("1"), one("2"), says("끝")],
            )
            .await;
            assert_eq!(r.unwrap(), "끝");
            let listed = names(&seen[0]);
            assert!(listed.contains(&"good__look") && listed.contains(&"good__other"));
            assert!(
                !listed
                    .iter()
                    .any(|n| n.contains("a.b") || n.contains("bad"))
            );
            assert!(last(&seen[1]).contains("거절했습니다"));
            assert_eq!(last(&seen[2]), "found [REDACTED] [REDACTED]");
            assert_eq!(reached(&t), 1);
            assert_eq!(
                asked.seen.lock().unwrap()[1],
                "good/look {\n  \"q\": \"x\"\n}"
            );
            for s in [log, format!("{seen:?}")] {
                assert!(!s.contains(TOKEN) && !s.contains(KEY));
            }

            // 계획 모드에서는 없다.
            let plan = AgentOptions {
                access: Access::ReadOnly,
                ..opts()
            };
            let mut talk = Conversation::default();
            let (_, _, seen) = ask(&tools, &plan, &mut talk, vec![one("3"), says("끝")]).await;
            assert!(!names(&seen[0]).contains(&"good__look"));
            assert!(last(&seen[1]).contains("쓸 수 없는 도구"));
            assert_eq!((asked.count(), reached(&t)), (2, 1));
            servers.close().await;
        });
    }

    #[test]
    fn who_is_not_asked() {
        let t = folder();
        block(async {
            let servers = start(&t).await;
            let with = async |p: McpPolicy| tools(&t).await.with_mcp(Arc::clone(&servers), p);
            let call = async |tools: &Tools, name: &str, args: &str| {
                tools.call(Access::Full, name, args).await
            };

            // `a` 는 그 도구만, 그 세션만.
            let asked = Asked::new([McpAnswer::Always]);
            let tools = with(policy(&asked, None)).await;
            assert!(call(&tools, "good__look", &look("1")).await.ok);
            assert!(call(&tools, "good__look", &look("2")).await.ok);
            assert_eq!(asked.count(), 1);
            assert!(!call(&tools, "good__other", "{}").await.ok);
            assert_eq!(asked.count(), 2);
            let fresh = with(policy(&asked, None)).await;
            assert!(!call(&fresh, "good__look", &look("3")).await.ok);

            // 설정의 allow — 서버 전체, 도구 하나.
            let asked = Asked::new([]);
            let tools = with(policy(&asked, Some(McpGrant::Server))).await;
            assert!(call(&tools, "good__other", "").await.ok);
            assert_eq!(asked.count(), 0);
            let only = McpGrant::Tools(["look".to_owned()].into());
            let tools = with(policy(&asked, Some(only.clone()))).await;
            assert!(call(&tools, "good__look", &look("4")).await.ok);
            assert_eq!(asked.count(), 0);
            assert!(!call(&tools, "good__other", "{}").await.ok);
            assert_eq!(asked.count(), 1);

            // 물을 수 없으면 allow 만.
            let tools = with(McpPolicy {
                ask: Err("물을 수 없음".into()),
                ..policy(&asked, Some(only))
            })
            .await;
            assert!(call(&tools, "good__look", &look("5")).await.ok);
            assert_eq!(call(&tools, "good__other", "{}").await.text, "물을 수 없음");

            // 깨지거나 모자란 인자는 묻지도 보내지도 않는다.
            let before = reached(&t);
            for bad in ["{\"q\":", "[]", "{}", ""] {
                assert!(!call(&tools, "good__look", bad).await.ok, "{bad}");
            }
            assert_eq!(reached(&t), before);
            assert_eq!(before, 5);

            servers.close().await;
            let r = call(&tools, "good__look", &look("6")).await;
            assert!(!r.ok && r.text.contains("이미 끝냈습니다"));
        });
    }
}

/// 다른 화면이 시킨 차례에서는 "모두 허용"을 켜 두어도 하위 에이전트까지 다시 묻는다. 차례가 어떻게 끝나든 그 뒤 책상의 차례는 묻지 않는다.
#[test]
fn an_away_turn_hears_no_all_not_even_in_a_subagent() {
    let t = folder();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    // 처음은 모두 허용, `멈춤.txt` 에는 답하지 않는다.
    let policy = ChangePolicy::Ask(Box::new(move |c| {
        let mut seen = seen.lock().unwrap();
        seen.push(c.path.clone());
        let first = seen.len() == 1;
        Box::pin(async move {
            if c.path == "멈춤.txt" {
                std::future::pending::<()>().await;
            }
            if first {
                ChangeAnswer::All
            } else {
                ChangeAnswer::Yes
            }
        })
    }));
    let write = |p: &str| asks(&[call("w", "write", json!({"path": p, "content": "x"}))]);
    block(async {
        let tools = Tools::new(core(&t), 5000, policy).await.unwrap();
        let mut talk = Conversation::default();
        let o = opts();
        let (first, ..) = ask(
            &tools,
            &o,
            &mut talk,
            vec![write("1.txt"), write("2.txt"), says("끝")],
        )
        .await;
        assert!(first.is_ok());
        assert_eq!(*asked.lock().unwrap(), ["1.txt"]);

        let turn = tools.begin_turn(TurnSeat::Away);
        let replies = vec![
            write("3.txt"),
            task("general", "고쳐"),
            write("4.txt"),
            says("고침"),
            says("끝"),
        ];
        let (away, ..) = ask(&tools, &o, &mut talk, replies).await;
        assert!(away.is_ok());
        drop(turn);
        assert_eq!(*asked.lock().unwrap(), ["1.txt", "3.txt", "4.txt"]);

        // 답을 기다리다 멈춘 차례.
        let stopped = async {
            let _turn = tools.begin_turn(TurnSeat::Away);
            ask(&tools, &o, &mut talk, vec![write("멈춤.txt")]).await
        };
        let limit = std::time::Duration::from_millis(500);
        assert!(tokio::time::timeout(limit, stopped).await.is_err());
        assert_eq!(asked.lock().unwrap().len(), 4);

        let mut talk = Conversation::default();
        let (desk, ..) = ask(&tools, &o, &mut talk, vec![write("5.txt"), says("끝")]).await;
        assert!(desk.is_ok());
        assert_eq!(asked.lock().unwrap().len(), 4, "책상의 차례는 묻지 않는다");
    });
    assert!(t.0.join("w/5.txt").exists());
}
