//! `server` 도구 — 실제 자식을 띄운다. 포트는 열지 않고 주소만 찍는 셸이다(unix 만).
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::{Duration, Instant};

use omk_agent::{
    AgentOptions, ChangePolicy, Conversation, ExtraTools, Origin, Tools, compact, run, scan_skills,
};
use omk_bridge_core::exec::ConfirmAnswer;
use serde_json::{Value, json};
use support::{Asked, Tmp, asks, block, call, chat, exec_core, folder, says, serve};

const UP: &str = "echo http://localhost:5173/; exec sleep 60";
const UNTIL_TOLD: &str = "echo http://localhost:5174/; while [ ! -e told ]; do sleep 0.05; done";

async fn with_server(t: &Tmp, a: &Asked<ConfirmAnswer>) -> Tools {
    Tools::new(exec_core(t, a), 5000, ChangePolicy::Allow)
        .await
        .unwrap()
        .with_extras(ExtraTools {
            server: true,
            ..ExtraTools::default()
        })
}

/// 모델이 `calls` 를 차례로 부르게 하고 도구 결과들을 돌려준다.
async fn drive(tools: &Tools, calls: &[Value], access: omk_agent::Access) -> (Vec<String>, Value) {
    let mut replies: Vec<_> = calls
        .iter()
        .enumerate()
        .map(|(i, a)| asks(&[call(&format!("c{i}"), "server", a.clone())]))
        .collect();
    replies.push(says("끝"));
    let (url, seen) = serve(replies).await;
    let o = AgentOptions {
        model: "m".into(),
        max_steps: 20,
        stream: false,
        context_tokens: 1 << 20,
        access,
        ..AgentOptions::default()
    };
    let mut talk = Conversation::default();
    run(
        &chat(&url, 1 << 20),
        tools,
        &o,
        &mut talk,
        "띄워",
        &mut |_| {},
    )
    .await
    .unwrap();
    let seen = seen.lock().unwrap();
    let last = &seen.last().unwrap().1;
    let results = last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap().to_owned())
        .collect();
    (results, seen[0].1.clone())
}

fn start(name: &str, command: &str) -> Value {
    json!({"action": "start", "name": name, "command": command})
}

fn alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn gone(pid: u32) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn a_server_starts_logs_and_stops() {
    let t = folder();
    let a = Asked::new([ConfirmAnswer::Yes]);
    block(async {
        let tools = with_server(&t, &a).await;
        let (r, first) = drive(
            &tools,
            &[
                start("web", UP),
                start("web", UP),
                json!({"action": "logs", "name": "web"}),
                json!({"action": "logs", "name": "api"}),
                json!({"action": "list"}),
            ],
            omk_agent::Access::Full,
        )
        .await;
        assert!(first["tools"].to_string().contains("\"server\""));
        assert!(r[0].contains("http://localhost:5173/"), "{}", r[0]);
        assert!(r[1].contains("already running"), "{}", r[1]);
        assert_eq!(a.count(), 1, "이미 도는 이름은 묻기 전에 거절한다");
        assert!(r[2].contains("http://localhost:5173/"), "{}", r[2]);
        assert!(r[3].contains("servers: web"), "{}", r[3]);
        assert!(r[4].contains("web"), "{}", r[4]);
        let pid = tools.servers().await[0].pid.unwrap();
        assert!(alive(pid));
        tools.stop_server("web").await.unwrap();
        assert!(gone(pid));
        assert!(tools.servers().await.is_empty());
    });
}

#[test]
fn early_exit_refusal_and_the_limit() {
    let t = folder();
    let a = Asked::new([
        ConfirmAnswer::Yes,
        ConfirmAnswer::No,
        ConfirmAnswer::All,
        ConfirmAnswer::Yes,
        ConfirmAnswer::Yes,
        ConfirmAnswer::Yes,
    ]);
    block(async {
        let tools = with_server(&t, &a).await;
        let (r, _) = drive(
            &tools,
            &[
                start("bad", "echo 망가짐; exit 3"),
                start("no", UP),
                start("a", UP),
                start("b", UP),
                start("c", UP),
                start("d", UP),
                start("e", UP),
            ],
            omk_agent::Access::Full,
        )
        .await;
        assert!(
            r[0].contains("code 3") && r[0].contains("망가짐"),
            "{}",
            r[0]
        );
        assert!(r[1].contains("거부"), "{}", r[1]);
        assert!(r[6].contains("at most 4 servers"), "{}", r[6]);
        assert_eq!(a.count(), 6, "'모두'로 답해도 다음 것을 다시 묻는다");
        let up = tools.servers().await;
        assert_eq!(up.len(), 4);
        let started = Instant::now();
        tools.close_servers().await;
        assert!(started.elapsed() < Duration::from_secs(5));
        for s in up {
            assert!(gone(s.pid.unwrap()), "{}", s.name);
        }
    });
}

/// 떠 있는 것이 달라지면 알려 준다 — 띄운 것, 끝낸 것, 스스로 끝난 것. 그대로면 깨지 않는다.
#[test]
fn a_change_in_what_runs_is_told() {
    let t = folder();
    let a = Asked::new([ConfirmAnswer::Yes, ConfirmAnswer::Yes]);
    block(async {
        let tools = with_server(&t, &a).await;
        let wait = |seen: Vec<String>| {
            let tools = &tools;
            async move {
                tokio::time::timeout(Duration::from_secs(5), tools.servers_changed(&seen)).await
            }
        };
        let short = |seen: Vec<String>| {
            let tools = &tools;
            async move {
                tokio::time::timeout(Duration::from_millis(1500), tools.servers_changed(&seen))
                    .await
            }
        };
        let calls = [
            start("web", UP),
            start("job", "echo http://localhost:5173/; sleep 1"),
        ];
        let (began, _) = tokio::join!(wait(vec![]), drive(&tools, &calls, omk_agent::Access::Full));
        assert_eq!(began.unwrap(), ["web"]);
        // `job` 은 곧 스스로 끝난다.
        let both = vec!["web".to_owned(), "job".to_owned()];
        assert_eq!(wait(both).await.unwrap(), ["web"]);
        assert!(short(vec!["web".into()]).await.is_err());
        tools.stop_server("web").await.unwrap();
        assert!(wait(vec!["web".into()]).await.unwrap().is_empty());
        assert!(short(vec![]).await.is_err());
    });
}

#[test]
fn plan_mode_has_no_server() {
    let t = folder();
    let a = Asked::new([ConfirmAnswer::Yes]);
    block(async {
        let tools = with_server(&t, &a).await;
        let (r, first) = drive(&tools, &[start("web", UP)], omk_agent::Access::ReadOnly).await;
        assert!(!first["tools"].to_string().contains("\"server\""));
        assert!(!r[0].contains("localhost"), "{}", r[0]);
        assert_eq!(a.count(), 0);
        assert!(tools.servers().await.is_empty());
    });
}

const SECRET: &str = "omk_test_SYNTH_A1";

/// 설치 기록이 바깥 주소를 많이 찍어도 이 PC 의 주소를 찾고, 문서의 주소를 같은 망의 주소라고 하지 않는다.
#[test]
fn addresses_of_others_do_not_hide_ours() {
    let t = folder();
    let a = Asked::new([ConfirmAnswer::Yes]);
    block(async {
        let tools = with_server(&t, &a).await;
        let noisy = format!(
            "i=0; while [ $i -lt 40 ]; do echo https://docs.example/$i; i=$((i+1)); done; {UP}"
        );
        let started = Instant::now();
        let (r, _) = drive(&tools, &[start("web", &noisy)], omk_agent::Access::Full).await;
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "주소를 찾지 못하고 끝까지 기다렸다"
        );
        assert!(r[0].contains("http://localhost:5173/"), "{}", r[0]);
        assert!(!r[0].contains("other devices"), "{}", r[0]);
        let s = tools.servers().await.remove(0);
        assert!(!s.exposed);
        let ours: Vec<_> = s.urls.iter().filter(|u| u.loopback).collect();
        assert_eq!((ours.len(), s.urls.len()), (1, 9));
        tools.close_servers().await;
    });
}

/// 스스로 끝난 서버는 그것을 안 때 끝났다고 알린다 — 목록에는 남는다. 알리는 명령에 든 키는 가린다.
#[test]
fn a_server_that_ended_by_itself_is_told_at_once() {
    use omk_agent::{Redactor, ServerEvent};
    use std::sync::{Arc, Mutex};

    let t = folder();
    let a = Asked::new([ConfirmAnswer::Yes]);
    block(async {
        let seen: Arc<Mutex<Vec<ServerEvent>>> = Arc::default();
        let log = Arc::clone(&seen);
        let tools = with_server(&t, &a)
            .await
            .on_server(Arc::new(move |e| log.lock().unwrap().push(e)))
            .hiding(Redactor::new([SECRET.to_owned()]));
        let short = format!(": {SECRET}; echo http://localhost:5173/; sleep 0.5");
        drive(&tools, &[start("web", &short)], omk_agent::Access::Full).await;
        let pid = match &seen.lock().unwrap()[..] {
            [ServerEvent::Up { pid, command }] => {
                assert!(command.starts_with(": [REDACTED]; echo"), "{command}");
                *pid
            }
            other => panic!("{other:?}"),
        };
        let until = Instant::now() + Duration::from_secs(5);
        while tools.servers().await[0].exited.is_none() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(seen.lock().unwrap()[1..], [ServerEvent::Down { pid }]);
        assert_eq!(tools.servers().await.len(), 1);
    });
}

/// 결과를 자르는 자리에 걸친 키도 남지 않는다 — 서버의 출력과 셸 명령의 결과가 같다.
#[test]
fn a_key_at_the_cut_is_hidden() {
    use omk_agent::Redactor;

    // 앞에 남는 것이 키의 여덟 글자를 지나 끝나게 한다.
    let print = |head: usize| {
        format!(
            "head -c {} /dev/zero | tr '\\0' a; printf {SECRET}; head -c 200000 /dev/zero | tr '\\0' b",
            head - 8
        )
    };
    let t = folder();
    let a = Asked::new([ConfirmAnswer::Yes, ConfirmAnswer::Yes]);
    block(async {
        let tools = with_server(&t, &a)
            .await
            .hiding(Redactor::new([SECRET.to_owned()]));
        for (name, head, args) in [
            ("exec", 16 * 1024, json!({"command": print(16 * 1024)})),
            (
                "server",
                32 * 1024,
                start("web", &format!("{}; echo; {UP}", print(32 * 1024))),
            ),
        ] {
            let r = tools
                .call(omk_agent::Access::Full, name, &args.to_string())
                .await;
            assert!(r.ok && r.text.len() > head, "{name}: {}", r.text.len());
            // 서버의 첫 줄에는 명령이 그대로 있다 — 그것은 대화가 가린다.
            let out = r.text.split_once("aaaa").unwrap().1;
            assert!(!out.contains("omk_"), "{name}");
        }
        tools.close_servers().await;
    });
}

/// 앞이 요약되어도 읽은 스킬과 떠 있는 서버의 이름은 남는다 — 스킬의 글은 붙이지 않는다.
#[test]
fn a_summary_keeps_the_names_of_skills_and_servers() {
    let t = folder();
    let home = folder();
    for id in ["tidy", "other"] {
        let dir = home.0.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let text = format!("---\nname: {id}\ndescription: d\n---\nRULE-OF-{id}\n");
        std::fs::write(dir.join("SKILL.md"), text).unwrap();
    }
    let a = Asked::new([ConfirmAnswer::Yes, ConfirmAnswer::Yes]);
    block(async {
        let (skills, _) = scan_skills(&[(home.0.clone(), Origin::User)]);
        let tools = Tools::new(exec_core(&t, &a), 5000, ChangePolicy::Allow)
            .await
            .unwrap()
            .with_extras(ExtraTools {
                server: true,
                skill: true,
                ..ExtraTools::default()
            })
            .with_skills(skills);
        let long = "설명 ".repeat(1500);
        let mut replies = vec![
            asks(&[call("s", "skill", json!({"id": "tidy"}))]),
            asks(&[call("w", "server", start("web", UP))]),
            asks(&[call("e", "server", start("ended", UNTIL_TOLD))]),
        ];
        replies.extend((0..5).map(|_| says(&long)));
        replies.extend([says("요약함"), says("요약함"), says("요약함")]);
        let (url, _) = serve(replies).await;
        let c = chat(&url, 1 << 20);
        let o = AgentOptions {
            model: "m".into(),
            max_steps: 20,
            stream: false,
            context_tokens: 1 << 20,
            ..AgentOptions::default()
        };
        let mut talk = Conversation::default();
        for q in ["하나", "둘", "셋", "넷", "다섯"] {
            run(&c, &tools, &o, &mut talk, q, &mut |_| {})
                .await
                .unwrap();
        }
        // 스스로 끝난 서버는 목록에 남지만 떠 있지 않다.
        std::fs::write(t.0.join("w/told"), "").unwrap();
        let ended = async {
            while tools.servers().await.iter().all(|s| s.exited.is_none()) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), ended)
            .await
            .unwrap();
        let mut quiet = |_: omk_agent::Event<'_>| {};
        let done = compact(&c, &tools, &o, &mut talk, &mut quiet).await;
        assert!(done.unwrap().unwrap().summarized);
        let all = format!("{:?}", talk.messages());
        assert!(all.contains("still needed): tidy"), "{all}");
        assert!(all.contains("(server tool): web"), "{all}");
        assert!(!all.contains("web, ended"), "{all}");
        assert!(!all.contains("RULE-OF-"), "{all}");

        // 멈춘 서버도 적지 않는다.
        tools.stop_server("web").await.unwrap();
        run(&c, &tools, &o, &mut talk, "여섯", &mut |_| {})
            .await
            .unwrap();
        compact(&c, &tools, &o, &mut talk, &mut quiet)
            .await
            .unwrap();
        let all = format!("{:?}", talk.messages());
        assert!(all.contains("still needed): tidy"), "{all}");
        assert!(!all.contains("Servers running now"), "{all}");
    });
}
