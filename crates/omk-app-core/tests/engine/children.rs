//! 명령과 도구 서버를 실제로 띄워 본다(macOS) — 허락한 것만 돌고, 끝나면 남지 않는다.

use std::path::Path;

use super::*;

fn alive(pid: &str) -> bool {
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

fn pid(p: &Path) -> String {
    let from = Instant::now();
    loop {
        let text = std::fs::read_to_string(p).unwrap_or_default();
        if text.ends_with('\n') {
            return text.trim().to_owned();
        }
        assert!(from.elapsed() < WAIT, "명령이 돌지 않았다");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// "모두"는 이 대화의 가둔 명령까지다. 계속 도는 명령·파일 변경·다른 대화는 다시 묻는다.
#[test]
fn all_stays_in_the_conversation() {
    let bed = Bed::new("limits-all");
    let ex = |c: &str| use_tool("exec", json!({"command": c}));
    let (url, _) = bed.model(vec![
        ex("touch a"),
        ex("touch b"),
        use_tool(
            "server",
            json!({"action": "start", "name": "s", "command": "sleep 60"}),
        ),
        use_tool("write", json!({"path": "c", "content": "1"})),
        says("끝"),
        plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]})),
        ex("touch d"),
        says("끝"),
    ]);
    let (engine, rx) = bed.talking(&url);
    engine.send("돌려".into());
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::All);
    let (id, ask) = asked(&rx);
    assert!(bed.work("a").exists() && bed.work("b").exists());
    assert!(
        matches!(&ask, Ask::Exec(e) if e.long && !ask.offers_all()),
        "{ask:?}"
    );
    engine.answer(id, Answer::No);
    let (id, ask) = asked(&rx);
    assert!(matches!(ask, Ask::Change(_)), "{ask:?}");
    engine.answer(id, Answer::No);
    done(&rx);
    engine.open(bed.open(&url, Start::New));
    until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    engine.send("돌려".into());
    let (id, ask) = asked(&rx);
    assert!(
        matches!(&ask, Ask::Exec(e) if e.command == "touch d"),
        "{ask:?}"
    );
    engine.answer(id, Answer::No);
    done(&rx);
    assert!(!bed.work("d").exists());
}

/// 명령이 도는 동안에도 파일을 읽는다.
#[test]
fn a_running_command_does_not_hold_the_reading() {
    let bed = Bed::new("look-exec");
    let ex = json!({"command": "echo $$ > pid; sleep 60"});
    let (url, _) = bed.model(vec![
        use_tool("write", json!({"path": "a", "content": "1\n"})),
        use_tool("exec", ex),
    ]);
    let (engine, rx) = bed.talking(&url);
    engine.send("돌려".into());
    for _ in 0..2 {
        let (id, _) = asked(&rx);
        engine.answer(id, Answer::Yes);
    }
    let running = pid(&bed.work("pid"));
    // 끝나지 않은 명령에는 아직 내용이 없다.
    assert!(!work(&bed, &engine, 2).accepted);
    let files = bed.changes(&engine, true).files;
    assert!(files.len() == 1 && files[0].path == "a", "{files:?}");
    assert!(alive(&running));
    engine.stop();
    done(&rx);
}

/// 명령의 출력과 종료 코드는 다시 열어도 그대로다.
#[test]
fn the_output_of_a_command_comes_back() {
    let bed = Bed::new("output");
    let ex = |c: &str| use_tool("exec", json!({"command": c}));
    let (url, _) = bed.model(vec![
        ex("echo out; echo err >&2; exit 3"),
        ex("printf '\\033[2Jend'"),
        says("끝"),
    ]);
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(bed.open(&url, Start::New));
    let Msg::Opened(head) = next(&rx) else {
        panic!("열리지 않았다");
    };
    engine.send("돌려".into());
    let mut all = Vec::new();
    for _ in 0..2 {
        let (id, _) = asked(&rx);
        engine.answer(id, Answer::Yes);
    }
    all.extend(done(&rx));
    let was = [work(&bed, &engine, 1), work(&bed, &engine, 2)];
    let output = was[0].output.as_deref().unwrap();
    assert!(output.contains("out") && output.contains("err"), "{output}");
    let output = was[1].output.as_deref().unwrap();
    assert!(
        output.contains("end") && !output.contains('\u{1b}'),
        "{output}"
    );

    engine.open(bed.open(&url, Start::Id(head.id.unwrap())));
    let Msg::Past(said, ..) = next(&rx) else {
        panic!("앞의 글이 먼저 오지 않았다");
    };
    assert!(matches!(next(&rx), Msg::Opened(_)));
    let ends: Vec<_> = said
        .iter()
        .filter_map(|s| match s {
            Said::Tool { op, end: Ok(e), .. } => Some((*op, e.state, e.code)),
            _ => None,
        })
        .collect();
    assert_eq!(
        ends,
        [
            (Op::Cmd, ToolState::Failed, Some(3)),
            (Op::Cmd, ToolState::Done, Some(0))
        ]
    );
    assert_eq!([work(&bed, &engine, 1), work(&bed, &engine, 2)], was);
}

/// 끝내라는 신호를 무시하는 명령과 서버도 끝낸다.
#[test]
fn quitting_leaves_no_command_behind() {
    let bed = Bed::new("limits-quit");
    let stubborn = "trap '' TERM HUP INT; (trap '' TERM HUP INT; echo $BASHPID$PPID >/dev/null; exec sleep 300) & echo $! > p1; wait";
    let (url, _) = bed.model(vec![
        use_tool(
            "server",
            json!({"action": "start", "name": "s", "command": "trap '' TERM; sleep 300 & echo $! > p2; wait"}),
        ),
        use_tool("exec", json!({"command": stubborn})),
    ]);
    let (engine, rx) = bed.talking(&url);
    engine.send("돌려".into());
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    let (id, ask) = asked(&rx);
    assert!(matches!(&ask, Ask::Exec(e) if !e.long), "{ask:?}");
    engine.answer(id, Answer::Yes);
    let (p1, p2) = (pid(&bed.work("p1")), pid(&bed.work("p2")));
    assert!(alive(&p1) && alive(&p2));
    let from = Instant::now();
    drop(engine);
    until_msg(&rx, |m| *m == Msg::Closed);
    let took = from.elapsed();
    std::thread::sleep(Duration::from_millis(300));
    assert!(!alive(&p1) && !alive(&p2));
    assert!(took < Duration::from_secs(10), "{took:?}");
}

/// 다른 세션을 열면 앞 세션이 띄워 둔 서버도 끝난다 — 새 세션이 열렸다고 말할 때에는 이미 없다.
#[test]
fn opening_another_session_ends_the_servers_of_the_last_one() {
    let bed = Bed::new("switch-server");
    let (url, _) = bed.model(vec![
        use_tool(
            "server",
            json!({"action": "start", "name": "s", "command": "sleep 300 & echo $! > p; wait"}),
        ),
        says("끝"),
        plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]})),
    ]);
    let (engine, rx) = bed.talking(&url);
    engine.send("띄워".into());
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    done(&rx);
    let server = pid(&bed.work("p"));
    assert!(alive(&server));
    engine.open(bed.open(&url, Start::New));
    until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    assert!(!alive(&server));
}

/// MCP 서버 흉내 — TERM 을 무시하고, `mute` 면 첫 인사에도 답하지 않는다.
const STUB: &str = r#"
import sys, json, signal, time
for s in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT): signal.signal(s, signal.SIG_IGN)
if "mute" in sys.argv: time.sleep(300)
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    k = m["method"]
    if k == "initialize": r = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "s", "version": "1"}}
    elif k == "tools/list": r = {"tools": [{"name": n, "description": n, "inputSchema": {"type": "object"}} for n in ("one", "two")]}
    elif k != "tools/call":
        print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "error": {"code": -32601, "message": "no"}}), flush=True); continue
    else:
        open(__file__ + "." + m["params"]["name"], "w").close()
        r = {"content": [{"type": "text", "text": "called " + m["params"]["name"]}]}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
time.sleep(300)
"#;

fn with_mcp(bed: &Bed, mode: &str) -> PathBuf {
    let stub = bed.root.join("home/.openmake/stub.py");
    std::fs::write(&stub, STUB).unwrap();
    let set = json!({"mcp": {"servers": {"s": {
        "type": "local", "command": ["/usr/bin/python3", stub.to_str().unwrap(), mode], "sandbox": false
    }}}});
    let file = bed.root.join("home/.openmake/agent.json");
    std::fs::write(&file, set.to_string()).unwrap();
    std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    stub
}

fn running(p: &Path) -> usize {
    let out = std::process::Command::new("/usr/bin/pgrep")
        .args(["-f", p.to_str().unwrap()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).lines().count()
}

/// 도구 호출의 허락 — 거부하면 부르지 않고, "모두"는 그 도구만이고, 멈춘 뒤의 허락은 버린다. 신호를 무시하는 서버도 끝낸다.
#[test]
fn a_tool_call_waits_for_its_own_answer() {
    let bed = Bed::new("limits-mcp");
    let stub = with_mcp(&bed, "talk");
    let use_it = |n: &str| use_tool(n, json!({"k": "v"}));
    let (url, seen) = bed.model(vec![
        use_it("s__one"),
        use_it("s__one"),
        use_it("s__two"),
        use_it("s__two"),
        says("끝"),
    ]);
    let (engine, rx) = bed.talking(&url);
    engine.send("불러".into());
    let (id, ask) = asked(&rx);
    assert!(
        matches!(&ask, Ask::Mcp(c) if c.tool.contains("one")),
        "{ask:?}"
    );
    engine.answer(id, Answer::All);
    let (id, ask) = asked(&rx);
    assert!(
        matches!(&ask, Ask::Mcp(c) if c.tool.contains("two")),
        "{ask:?}"
    );
    engine.answer(id, Answer::No);
    let (id, _) = asked(&rx);
    engine.stop();
    engine.answer(id, Answer::Yes);
    done(&rx);
    let sent = format!("{:?}", seen.lock().unwrap());
    assert!(sent.contains("called one") && !sent.contains("called two"));
    let called = |n: &str| stub.with_extension(format!("py.{n}")).exists();
    assert!(called("one") && !called("two"));
    assert!(running(&stub) > 0);
    let from = Instant::now();
    drop(engine);
    until_msg(&rx, |m| *m == Msg::Closed);
    assert_eq!(running(&stub), 0);
    assert!(from.elapsed() < Duration::from_secs(10));
}

/// 묻고 답을 보기 바로 전에 멈추기와 허락이 함께 와도 도구를 부르지 않는다.
#[test]
fn a_tool_is_not_called_when_the_answer_overtakes_stopping() {
    let bed = Bed::new("limits-mcp-overtake");
    let stub = with_mcp(&bed, "talk");
    let (url, _) = bed.model(vec![use_tool("s__one", json!({"k": "v"})), says("끝")]);
    let (engine, rx, go) = bed.held(&url, |m| matches!(m, Msg::Ask { .. }));
    engine.send("불러".into());
    let (id, _) = asked(&rx);
    engine.stop();
    engine.answer(id, Answer::Yes);
    go.send(()).unwrap();
    assert_eq!(done(&rx), [Msg::Withdrawn(id), stopped(false)]);
    engine.send("또".into());
    done(&rx);
    assert!(!stub.with_extension("py.one").exists());
}

/// 인사하지 않는 서버를 여는 동안에도 끝난다. 그 서버도 남기지 않는다.
#[test]
fn quitting_does_not_wait_for_a_silent_server() {
    let bed = Bed::new("limits-mute");
    let stub = with_mcp(&bed, "mute");
    let (url, _) = bed.model(vec![says("끝")]);
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(bed.open(&url, Start::New));
    let from = Instant::now();
    while running(&stub) == 0 && from.elapsed() < WAIT {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(running(&stub) > 0);
    let from = Instant::now();
    drop(engine);
    until_msg(&rx, |m| *m == Msg::Closed);
    assert_eq!(running(&stub), 0);
    assert!(from.elapsed() < Duration::from_secs(10));
}

/// 자동 승인과 샌드박스 끄기의 환경 변수는 앱의 대화에 듣지 않는다. 환경 변수를 준 채로 이 시험을 다시 띄워 본다.
#[test]
fn the_environment_does_not_answer() {
    if std::env::var_os("OMK_BRIDGE_AUTO_APPROVE").is_none() {
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "children::the_environment_does_not_answer"])
            .env("OMK_BRIDGE_AUTO_APPROVE", "1")
            .env("OMK_BRIDGE_SANDBOX", "0")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&run.stdout);
        assert!(run.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    let bed = Bed::new("limits-env");
    let (url, _) = bed.model(vec![
        use_tool("exec", json!({"command": "touch e"})),
        says("끝"),
    ]);
    let (engine, rx) = bed.talking(&url);
    engine.send("돌려".into());
    let (id, ask) = asked(&rx);
    assert!(matches!(&ask, Ask::Exec(e) if e.sandbox), "{ask:?}");
    engine.answer(id, Answer::No);
    done(&rx);
    assert!(!bed.work("e").exists());
}

/// 떠 있는 서버를 지금 그대로 말한다. 스스로 끝나면 아무 일을 시키지 않아도 빠지고, 다른 세션을 열며 끈 것은 한 번만 말한다.
#[test]
fn servers_are_told_as_they_come_and_go() {
    let bed = Bed::new("servers-now");
    let list = || plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]}));
    let start = |name: &str| {
        let command =
            format!("echo http://localhost:5173/; until [ -e {name}.end ]; do sleep 0.1; done");
        use_tool(
            "server",
            json!({"action": "start", "name": name, "command": command}),
        )
    };
    let (url, _) = bed.model(vec![
        start("one"),
        says("끝"),
        start("two"),
        says("끝"),
        list(),
        list(),
        start("three"),
        says("끝"),
        list(),
        list(),
    ]);
    let (engine, rx) = bed.talking(&url);
    let up = |names: &[&str]| {
        let names = names.iter().map(|n| (*n).to_owned()).collect();
        Msg::Update(Update::Servers(names))
    };
    let run = |name: &str| {
        engine.send("띄워".into());
        let (id, _) = asked(&rx);
        engine.answer(id, Answer::Yes);
        assert!(done(&rx).contains(&up(&[name])), "{name}");
    };
    let gone = |m: &Msg| matches!(m, Msg::Update(Update::ServersGone(_)));
    let told = |all: &[Msg], name: &str| {
        let Some(Msg::Update(Update::ServersGone(line))) = all.last() else {
            panic!("{all:?}");
        };
        assert_eq!(line.text, format!("앞 세션이 띄운 서버를 껐습니다: {name}"));
    };

    run("one");
    std::fs::write(bed.work("one.end"), "").unwrap();
    until_msg(&rx, |m| *m == up(&[]));

    // 열지 못해도 앞 세션의 것은 꺼졌다.
    run("two");
    let mut nowhere = bed.open(&url, Start::New);
    nowhere.folder = bed.root.join("nowhere").to_str().unwrap().into();
    engine.open(nowhere);
    let all = until_msg(&rx, gone);
    assert!(all.iter().any(|m| matches!(m, Msg::Failed(_))), "{all:?}");
    told(&all, "two");

    engine.open(bed.open(&url, Start::New));
    until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    engine.open(bed.open(&url, Start::New));
    let all = until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    assert!(!all.iter().any(gone), "{all:?}");
    run("three");
    engine.open(bed.open(&url, Start::New));
    let all = until_msg(&rx, gone);
    assert!(all.iter().any(|m| matches!(m, Msg::Opened(_))), "{all:?}");
    told(&all, "three");
    // 띄운 것이 없는 세션을 닫을 때는 말하지 않는다.
    engine.open(bed.open(&url, Start::New));
    until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    assert!(!closed(engine, &rx).iter().any(gone));
}

/// 떠 있는 서버의 이름도 도구의 줄과 같게 보인다 — 떠 있을 때도, 꺼졌다고 말할 때도.
#[test]
fn server_names_are_shown_like_the_tool_lines() {
    const NAME: &str = "sk-test-synth";
    let bed = Bed::new("servers-shown");
    let command = "echo http://localhost:5173/; until [ -e one.end ]; do sleep 0.1; done";
    let (url, _) = bed.model(vec![
        use_tool(
            "server",
            json!({"action": "start", "name": NAME, "command": command}),
        ),
        says("끝"),
        plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]})),
    ]);
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    let mut open = bed.open(&url, Start::New);
    open.hide = vec![Secret::new(NAME).unwrap()];
    engine.open(open);
    until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    engine.send("띄워".into());
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    let up = done(&rx).into_iter().rev().find_map(|m| match m {
        Msg::Update(Update::Servers(up)) => Some(up),
        _ => None,
    });
    let up = up.unwrap();
    assert!(up.len() == 1 && !up[0].contains(NAME), "{up:?}");

    engine.open(bed.open(&url, Start::New));
    let all = until_msg(&rx, |m| matches!(m, Msg::Update(Update::ServersGone(_))));
    let Some(Msg::Update(Update::ServersGone(line))) = all.last() else {
        panic!("{all:?}");
    };
    assert!(
        line.text.ends_with(&up[0]) && !line.text.contains(NAME),
        "{line:?}"
    );
}
