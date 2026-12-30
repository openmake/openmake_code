//! 대화가 쓸 수 있는 도구의 목록 — 진짜 엔진에 흉내 낸 MCP 서버를 붙여 본다.

use std::os::unix::fs::PermissionsExt;

use omk_app_core::chat::tools::{Count, ToolList};
use omk_app_core::look::Look;
use omk_desk::desk::UnusedServer;
use omk_desk::front::Said as Told;

use super::*;

const SECRET: &str = "SYNTH-0123456789";

/// 말한 만큼의 도구를 내고, 도구를 부르면 답하지 않고 끝난다. `quit` 이면 받은 인자를 표준 오류에 적고 바로 끝난다.
const STUB: &str = r#"
import sys, json
if sys.argv[1] == "quit": sys.exit(" ".join(sys.argv))
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    k = m["method"]
    if k == "initialize": r = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "s", "version": "1"}}
    elif k == "tools/list": r = {"tools": [{"name": "t%d" % i, "description": "d", "inputSchema": {"type": "object"}} for i in range(int(sys.argv[1]))]}
    elif k == "tools/call": sys.exit(0)
    else:
        print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "error": {"code": -32601, "message": "no"}}), flush=True)
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#;

fn furnished(bed: &Bed) {
    let stub = bed.root.join("home/.openmake/stub.py");
    std::fs::write(&stub, STUB).unwrap();
    let local = |mode: &str| {
        json!({
            "type": "local", "sandbox": false, "environment": {"TOKEN": SECRET},
            "command": ["/usr/bin/python3", stub.to_str().unwrap(), mode, SECRET],
        })
    };
    let mut off = local("1");
    off["enabled"] = false.into();
    let mut gone = local("1");
    gone["command"] = json!(["/nonexistent/server", "--key", SECRET]);
    let set = json!({"mcp": {"servers": {
        "many": local("201"), "one": local("1"), "off": off, "quits": local("quit"), "gone": gone,
    }}});
    let file = bed.root.join("home/.openmake/agent.json");
    std::fs::write(&file, set.to_string()).unwrap();
    std::fs::set_permissions(&file, PermissionsExt::from_mode(0o600)).unwrap();
    let theirs = json!({"mcp": {"servers": {
        "theirs": {"type": "remote", "url": format!("https://mcp.example.com/{SECRET}")},
    }}});
    std::fs::write(bed.work("opencode.json"), theirs.to_string()).unwrap();
    for (id, more) in [("deep", "disable-model-invocation: true\n"), ("look", "")] {
        let skill = bed.root.join("home/.agents/skills").join(id);
        std::fs::create_dir_all(&skill).unwrap();
        let text = format!("---\ndescription: 본다\n{more}---\n본다\n");
        std::fs::write(skill.join("SKILL.md"), text).unwrap();
    }
}

fn kit(bed: &Bed, engine: &Engine, change: impl FnOnce(&mut Look)) -> ToolList {
    let mut look = engine.look().expect("읽을 손잡이가 없다");
    change(&mut look);
    let read = async { tokio::time::timeout(WAIT, look.run(ToolList::read)).await };
    bed.rt
        .block_on(read)
        .expect("읽기가 끝나지 않는다")
        .unwrap()
}

/// 서버마다 (이름, 상태, 도구의 수, 더 있는가, 까닭).
fn rows(list: &ToolList) -> Vec<(String, String, usize, bool, String)> {
    let v = serde_json::to_value(&list.mcp).unwrap();
    let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_owned();
    (v.as_array().unwrap().iter())
        .map(|s| {
            let tools = s["tools"].as_array().unwrap().len();
            let more = s["more"].as_bool().unwrap();
            (
                text(&s["name"]),
                text(&s["state"]),
                tools,
                more,
                text(&s["why"]["text"]),
            )
        })
        .collect()
}

#[test]
fn the_tools_are_listed_without_what_the_settings_hold() {
    let bed = Bed::new("kit");
    furnished(&bed);
    let (url, _) = bed.model(vec![use_tool("one__t0", json!({})), says("끝")]);
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(bed.open(&url, Start::New));
    let Msg::Opened(head) = next(&rx) else {
        panic!("열리지 않았다")
    };
    assert_eq!(head.tools, Count { on: 2, bad: 2 });

    let list = kit(&bed, &engine, |_| {});
    let row = |name: &str| rows(&list).into_iter().find(|r| r.0 == name).unwrap();
    assert_eq!(
        row("many"),
        ("many".into(), "on".into(), 200, true, String::new())
    );
    assert_eq!(
        row("one"),
        ("one".into(), "on".into(), 1, false, String::new())
    );
    assert_eq!(
        row("off"),
        ("off".into(), "off".into(), 0, false, String::new())
    );
    let why = |s: &str| Strings::new(Lang::Ko).get(s).to_owned();
    assert_eq!(row("quits").4, why("said.mcpEnded"));
    assert_eq!(row("gone").4, why("said.mcpNoProgram"));
    assert_eq!(
        (row("theirs").1, row("theirs").4),
        ("denied".into(), why("said.mcpUnasked"))
    );
    assert_eq!(rows(&list).len(), 6);
    assert!(list.accepted && !list.more);
    assert!(
        list.builtin.contains(&"chat.tools.files") && list.builtin.contains(&"chat.tools.skills")
    );
    assert_eq!(
        list.skills
            .iter()
            .map(|s| (s.name.as_str(), s.direct))
            .collect::<Vec<_>>(),
        [("deep", true), ("look", false)]
    );

    // 명령줄·주소·환경 변수와 서버가 적은 글은 어디에도 없다.
    let all = serde_json::to_string(&list).unwrap();
    for hidden in [
        SECRET,
        "python3",
        "stub.py",
        "nonexistent",
        "example.com",
        "TOKEN",
    ] {
        assert!(!all.contains(hidden), "{hidden} {all}");
    }

    // 부르다 서버가 끝나면 머리의 수와 목록이 바뀐다. 다시 띄우지는 않는다.
    engine.send("불러".into());
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    let told = done(&rx);
    let now = Count { on: 1, bad: 3 };
    let counts: Vec<_> = told
        .iter()
        .filter(|m| matches!(m, Msg::Update(Update::Tools(_))))
        .collect();
    assert_eq!(counts, [&Msg::Update(Update::Tools(now))]);
    let list = kit(&bed, &engine, |_| {});
    let one = rows(&list).into_iter().find(|r| r.0 == "one").unwrap();
    assert_eq!(
        one,
        ("one".into(), "failed".into(), 0, false, why("said.mcpLost"))
    );
    closed(engine, &rx);
}

/// 이름은 받은 글이다.
#[test]
fn a_strange_server_name_is_shown_and_cut() {
    let bed = Bed::new("kit-name");
    let (url, _) = bed.model(vec![]);
    let (engine, rx) = bed.talking(&url);
    let named = |name: &str| UnusedServer {
        name: name.to_owned(),
        refused: false,
        why: Told::new("mcp_unconfined", &["a", "b"], ""),
    };
    let names = ["a\u{202e}b\u{1b}[2K\nc", &"가".repeat(5_000)];
    let list = kit(&bed, &engine, |l| l.desk.unused = names.map(named).into());
    assert!(
        list.mcp
            .iter()
            .all(|s| !s.name.chars().any(|c| c.is_control() || c == '\u{202e}'))
    );
    assert!(list.mcp[0].name.contains("202e"), "{}", list.mcp[0].name);
    assert_eq!(list.mcp[1].name, format!("{}…", "가".repeat(80)));
    // 많으면 자르고 더 있다고 한다.
    let many = |l: &mut Look| l.desk.unused = (0..201).map(|n| named(&n.to_string())).collect();
    let list = kit(&bed, &engine, many);
    assert_eq!((list.mcp.len(), list.more), (200, true));
    closed(engine, &rx);
}
