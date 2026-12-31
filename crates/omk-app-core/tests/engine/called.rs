//! `/이름` 으로 부르기 — 진짜 엔진이 가르고, 모르는 이름은 모델에 가지 않는다.

use omk_agent::{Change, ChangeAnswer, McpAnswer, McpCall};
use omk_app_core::chat::called::CalledNames;
use omk_bridge_core::exec::{ConfirmAnswer, ConfirmRequest};
use omk_desk::context::realpath;
use omk_desk::front::{Asked, ExecMore, Front};
use omk_desk::received::allowed_project;

use super::*;

const SECRET: &str = "sk-test-CALLED";

fn put(bed: &Bed, path: &str, text: &str) {
    let file = bed.root.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

/// 내 명령 둘(하나는 읽기만), 직접 부를 때만 되는 스킬 하나.
fn furnished(bed: &Bed) {
    put(
        bed,
        "home/.openmake/commands/look.md",
        &format!(
            "---\ndescription: 본다 {SECRET}\nagent: plan\n---\n<b>$1</b> 을 살펴봐 {SECRET}\n"
        ),
    );
    put(bed, "home/.openmake/commands/run.md", "!`date` 를 적어\n");
    put(
        bed,
        "home/.agents/skills/deep/SKILL.md",
        "---\ndescription: 깊이\ndisable-model-invocation: true\n---\n깊은 본문\n",
    );
}

/// 열린 대화와 그 이름들.
fn opened(bed: &Bed, url: &str) -> (Engine, Receiver<Msg>, CalledNames) {
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    let mut open = bed.open(url, Start::New);
    open.hide = vec![Secret::new(SECRET).unwrap()];
    engine.open(open);
    match next(&rx) {
        Msg::Opened(head) => (engine, rx, head.called),
        other => panic!("열리지 않았다: {other:?}"),
    }
}

fn error(all: &[Msg]) -> Option<&Line> {
    all.iter().find_map(|m| match m {
        Msg::Update(Update::Error(line, _)) => Some(line),
        _ => None,
    })
}

fn note(all: &[Msg]) -> Option<&Line> {
    all.iter().find_map(|m| match m {
        Msg::Update(Update::Note(line)) => Some(line),
        _ => None,
    })
}

fn filled(all: &[Msg]) -> Option<(Option<&str>, Option<&str>)> {
    all.iter().find_map(|m| match m {
        Msg::Update(Update::Filled { filled, skill }) => {
            Some((filled.as_deref(), skill.as_deref()))
        }
        _ => None,
    })
}

/// 묻지 않고 끝난 턴.
fn unasked(end: End) -> Msg {
    Msg::Done {
        end,
        ran_command: false,
        whole: Whole::Unknown,
        said: 0,
    }
}

/// 모델이 받은 질문들의 글.
fn sent(seen: &Seen) -> Vec<Value> {
    let seen = seen.lock().unwrap();
    seen.iter()
        .filter(|(_, v)| v["messages"].is_array())
        .map(|(_, v)| v.clone())
        .collect()
}

fn last_user(v: &Value) -> &str {
    let all = v["messages"].as_array().unwrap();
    let last = all.iter().rev().find(|m| m["role"] == "user").unwrap();
    last["content"].as_str().unwrap()
}

#[test]
fn a_called_name_is_filled_and_an_unknown_one_never_reaches_the_model() {
    let bed = Bed::new("called");
    furnished(&bed);
    let (url, seen) = bed.model(vec![says("하나"), says("둘"), says("셋"), says("넷")]);
    let (engine, rx, names) = opened(&bed, &url);
    let rows: Vec<_> = (names.list.iter())
        .map(|n| (&*n.name, n.from, n.kind, n.read_only, n.direct))
        .collect();
    assert_eq!(
        rows,
        [
            ("look", "mine", "command", true, false),
            ("run", "mine", "command", false, false),
            ("deep", "mine", "skill", false, true),
        ]
    );
    assert!(!format!("{names:?}").contains(SECRET), "{names:?}");

    // 첫 질문이어도 엔진이 가른다. 내장 이름도 묻지 않는다.
    for (text, says) in [("/없음 지금", "/tmp/"), ("/undo", "단추")] {
        engine.send(text.into());
        let all = done(&rx);
        let why = &note(&all).unwrap().text;
        assert!(why.contains(says), "{why}");
        assert_eq!(error(&all), None);
        assert_eq!(all.last(), Some(&unasked(End::Refused)));
    }
    assert!(sent(&seen).is_empty());

    engine.send("/look 대문".into());
    let all = done(&rx);
    let (text, skill) = filled(&all).unwrap();
    let text = text.unwrap();
    assert!(
        text.starts_with("<b>대문</b> 을 살펴봐") && !text.contains(SECRET),
        "{text}"
    );
    assert_eq!((skill, error(&all)), (None, None));
    // 셸 자리는 실행하지 않고, 그렇다고 말한다.
    engine.send("/run".into());
    let all = done(&rx);
    let told = note(&all).unwrap();
    assert!(told.text.contains("실행하지 않고"), "{all:?}");
    engine.send(" /deep 대문 ".into());
    let (text, skill) = filled(&done(&rx))
        .map(|(t, s)| (t.unwrap().to_owned(), s.map(str::to_owned)))
        .unwrap();
    assert!(
        text.starts_with("/deep 대문\n\n[Skill deep from ") && text.contains("깊은 본문"),
        "{text}"
    );
    assert_eq!(skill.as_deref(), Some("deep"));
    // 경로로 시작하는 보통 질문에는 붙이지 않는다.
    engine.send("/etc/hosts 를 설명해 줘".into());
    assert_eq!(filled(&done(&rx)), None);

    let asked = sent(&seen);
    assert_eq!(asked.len(), 4);
    assert!(last_user(&asked[0]).contains("<b>대문</b> 을 살펴봐"));
    assert!(last_user(&asked[1]).contains("!`date` 를 적어"));
    // 읽기만 하는 명령이 도는 동안에만 고치는 도구가 없다.
    let edits = |v: &Value| v["tools"].to_string().contains(r#""name":"edit""#);
    assert_eq!(
        asked.iter().map(edits).collect::<Vec<_>>(),
        [false, true, true, true]
    );
    closed(engine, &rx);

    // 다시 연 대화에도 친 글, 채운 글, 스킬이 있다.
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    let mut open = bed.open(&url, Start::Last);
    open.hide = vec![Secret::new(SECRET).unwrap()];
    engine.open(open);
    let Msg::Past(said, ..) = next(&rx) else {
        panic!("앞의 글이 먼저 오지 않았다");
    };
    let questions: Vec<_> = (said.iter())
        .filter_map(|s| match s {
            Said::Question {
                text,
                filled,
                skill,
            } => Some((&**text, filled.as_deref(), skill.as_deref())),
            _ => None,
        })
        .collect();
    assert_eq!(questions.len(), 4, "{questions:?}");
    assert_eq!((questions[0].0, questions[0].2), ("/look 대문", None));
    assert!(questions[0].1.unwrap().starts_with("<b>대문</b> 을 살펴봐"));
    assert_eq!(questions[2], ("/deep 대문", Some(&*text), Some("deep")));
    assert_eq!(questions[3], ("/etc/hosts 를 설명해 줘", None, None));
    assert!(!format!("{questions:?}").contains(SECRET));
    closed(engine, &rx);
}

/// 폴더의 확장을 쓰겠다고 답하는 터미널. 앱에는 아직 그것을 묻는 창이 없어, 터미널에서 한 답을 읽는다.
struct Terminal(bool);

impl Front for Terminal {
    fn can_ask(&self) -> bool {
        true
    }
    fn can_grant(&self) -> bool {
        true
    }
    fn exec(&self, _: ConfirmRequest, _: ExecMore) -> Asked<ConfirmAnswer> {
        Box::pin(async { ConfirmAnswer::No })
    }
    fn change(&self, _: Change, _: Option<String>) -> Asked<ChangeAnswer> {
        Box::pin(async { ChangeAnswer::No })
    }
    fn mcp(&self, _: McpCall, _: Option<String>) -> Asked<McpAnswer> {
        Box::pin(async { McpAnswer::No })
    }
    fn early(&self, _: Early) -> Asked<Option<bool>> {
        let yes = self.0;
        Box::pin(async move { Some(yes) })
    }
    fn abandoned(&self, _: &str) {}
}

/// 폴더의 명령은 허락한 뒤에만 이름이다. 거부했거나 묻지 않았으면 모르는 이름이고 모델에 가지 않는다.
#[test]
fn a_command_of_the_folder_is_a_name_only_after_it_is_allowed() {
    for (tag, answer) in [("yes", Some(true)), ("no", Some(false)), ("unasked", None)] {
        let bed = Bed::new(&format!("called-{tag}"));
        let known = answer == Some(true);
        put(
            &bed,
            "work/.opencode/commands/theirs.md",
            "---\nagent: build\n---\n$1 을 고쳐\n",
        );
        if let Some(yes) = answer {
            let home = realpath(bed.root.join("home").to_str().unwrap()).unwrap();
            let work = realpath(bed.root.join("work").to_str().unwrap()).unwrap();
            let base = bed.root.join("home/.openmake");
            let (front, home) = (Terminal(yes), &*home);
            let asked = allowed_project(&base, home, &work, true, (false, false), &front);
            assert_eq!(bed.rt.block_on(asked).0.is_some(), known);
        }
        let (url, seen) = bed.model(vec![says("네")]);
        let (engine, rx, names) = opened(&bed, &url);
        let from: Vec<_> = names.list.iter().map(|n| (&*n.name, n.from)).collect();
        assert_eq!(from, [("theirs", "folder")][..usize::from(known)], "{tag}");
        engine.send("/theirs 대문".into());
        let all = done(&rx);
        assert_eq!(filled(&all).is_some(), known, "{all:?}");
        assert_eq!(note(&all).is_some(), !known, "{all:?}");
        assert_eq!(error(&all), None);
        assert_eq!(sent(&seen).len(), usize::from(known));
        closed(engine, &rx);
    }
}

/// 읽지 못한 스킬은 까닭을 말하고 묻지 않는다.
#[test]
fn a_skill_that_cannot_be_read_is_told() {
    let bed = Bed::new("called-gone");
    furnished(&bed);
    let (url, seen) = bed.model(vec![]);
    let (engine, rx, _) = opened(&bed, &url);
    std::fs::remove_file(bed.root.join("home/.agents/skills/deep/SKILL.md")).unwrap();
    engine.send("/deep".into());
    let all = done(&rx);
    let line = error(&all).unwrap();
    assert!(
        line.text.contains("스킬을 읽지 못했습니다") && line.text.contains("SKILL.md 가 없습니다"),
        "{line:?}"
    );
    let given: Vec<&str> = line.given.iter().map(|g| &*g.text).collect();
    assert_eq!(given, ["deep"]);
    assert_eq!(all.last(), Some(&unasked(End::Failed)));
    assert!(sent(&seen).is_empty());
    closed(engine, &rx);
}

/// 첫 질문은 받기만 하고 답하지 않으며, 그 뒤로는 답하는 서버. 받은 질문을 모은다.
fn stalls_once(bed: &Bed) -> (String, Arc<std::sync::Mutex<Vec<Value>>>) {
    use tokio::io::AsyncReadExt;
    let l = bed.rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    bed.rt.spawn(async move {
        let mut held = Vec::new();
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let (mut all, mut some) = (Vec::new(), [0; 4096]);
            let body = loop {
                match s.read(&mut some).await {
                    Ok(n) if n > 0 => all.extend_from_slice(&some[..n]),
                    _ => break None,
                }
                let text = String::from_utf8_lossy(&all);
                if text.starts_with("GET ") && text.contains("\r\n\r\n") {
                    break Some(Value::Null);
                }
                let body = text
                    .split_once("\r\n\r\n")
                    .map(|(_, b)| serde_json::from_str(b));
                if let Some(Ok(body)) = body {
                    break Some(body);
                }
            };
            let answer = match body {
                None => continue,
                Some(Value::Null) => {
                    plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]}))
                }
                Some(asked) => {
                    let first = {
                        let mut seen = sink.lock().unwrap();
                        seen.push(asked);
                        seen.len() == 1
                    };
                    if first {
                        held.push(s);
                        continue;
                    }
                    says("네")
                }
            };
            let _ = s.write_all(answer.head.as_bytes()).await;
            let _ = s.write_all(&answer.parts.concat()).await;
        }
    });
    (url, seen)
}

/// 읽기만 하는 명령을 도중에 멈춰도 다음 질문은 고칠 수 있다.
#[test]
fn stopping_a_read_only_command_gives_the_tools_back() {
    let bed = Bed::new("called-stop");
    furnished(&bed);
    let (url, seen) = stalls_once(&bed);
    let (engine, rx, _) = opened(&bed, &url);
    engine.send("/look 대문".into());
    let from = Instant::now();
    while seen.lock().unwrap().is_empty() {
        assert!(from.elapsed() < WAIT, "모델에 묻지 않았다");
        std::thread::sleep(Duration::from_millis(10));
    }
    engine.stop();
    assert_eq!(done(&rx).last(), Some(&stopped(false)));
    engine.send("고쳐 줘".into());
    done(&rx);
    let seen = seen.lock().unwrap();
    let edits = |v: &Value| v["tools"].to_string().contains(r#""name":"edit""#);
    assert_eq!(seen.iter().map(edits).collect::<Vec<_>>(), [false, true]);
    closed(engine, &rx);
}
