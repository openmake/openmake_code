//! `server` 도구 — 실제 자식을 띄운다. 포트는 열지 않고 주소만 찍는 셸이다(unix 만).
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::{Duration, Instant};

use omk_agent::{AgentOptions, ChangePolicy, Conversation, ExtraTools, Tools, run};
use omk_bridge_core::exec::ConfirmAnswer;
use serde_json::{Value, json};
use support::{Asked, Tmp, asks, block, call, chat, exec_core, folder, says, serve};

const UP: &str = "echo http://localhost:5173/; exec sleep 60";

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
