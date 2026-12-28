//! 멈추기·끝내기·허락의 경계 — 늦은 답은 버리고, 키를 기다리느라 멈추지 못하는 일이 없다.

use super::*;

/// 멈추기를 부른 바로 뒤에 온 허락으로는 명령을 돌리지 않는다.
#[test]
fn an_answer_after_stopping_runs_nothing() {
    const N: usize = 40;
    let bed = Bed::new("limits-stop-exec");
    let replies = (0..N).map(|i| use_tool("exec", json!({"command": format!("touch ran{i}")})));
    let (url, _) = bed.model(replies.collect());
    let (engine, rx) = bed.talking(&url);
    for _ in 0..N {
        engine.send("돌려".into());
        let (id, _) = asked(&rx);
        engine.stop();
        engine.answer(id, Answer::Yes);
        done(&rx);
    }
    std::thread::sleep(Duration::from_millis(500));
    let ran = (0..N)
        .filter(|i| bed.work(&format!("ran{i}")).exists())
        .count();
    assert_eq!(ran, 0);
}

/// 멈추기를 부른 바로 뒤에 온 허락으로는 파일을 바꾸지 않는다.
#[test]
fn an_answer_after_stopping_changes_nothing() {
    const N: usize = 40;
    let bed = Bed::new("limits-stop-change");
    let replies =
        (0..N).map(|i| use_tool("write", json!({"path": format!("f{i}"), "content": "x\n"})));
    let (url, _) = bed.model(replies.collect());
    let (engine, rx) = bed.talking(&url);
    for _ in 0..N {
        engine.send("써".into());
        let (id, _) = asked(&rx);
        engine.stop();
        engine.answer(id, Answer::Yes);
        done(&rx);
    }
    std::thread::sleep(Duration::from_millis(300));
    let n = (0..N)
        .filter(|i| bed.work(&format!("f{i}")).exists())
        .count();
    assert_eq!(n, 0);
}

/// 엔진이 물음을 보내고 답을 보기 바로 전에 멈추기와 허락이 함께 와도 하지 않는다. 멈추기는 몇 번을 눌러도 다음 질문을 막지 않는다.
#[test]
fn an_answer_that_overtakes_stopping_is_dropped() {
    let write = |f: &str| use_tool("write", json!({"path": f, "content": "x\n"}));
    let exec = |f: &str| use_tool("exec", json!({"command": format!("touch {f}")}));
    for (tag, tool) in [("write", &write as &dyn Fn(&str) -> Reply), ("exec", &exec)] {
        let bed = Bed::new(&format!("limits-overtake-{tag}"));
        let (url, _) = bed.model(vec![tool("no"), tool("yes"), says("끝")]);
        let (engine, rx, go) = bed.held(&url, |m| matches!(m, Msg::Ask { .. }));
        engine.send("해".into());
        let (id, _) = asked(&rx);
        engine.stop();
        engine.answer(id, Answer::Yes);
        go.send(()).unwrap();
        let mut told = done(&rx);
        // 명령의 물음은 따로 띄운 태스크가 거두어 끝보다 늦을 수 있다.
        if told.len() == 1 {
            told.insert(0, next(&rx));
        }
        assert!(!bed.work("no").exists(), "{tag}");
        // 화면의 창은 엔진이 거둔다.
        assert_eq!(told, [Msg::Withdrawn(id), stopped(tag == "exec")], "{tag}");

        engine.stop();
        engine.stop();
        engine.send("또".into());
        let (id, _) = asked(&rx);
        engine.answer(id, Answer::Yes);
        go.send(()).unwrap();
        done(&rx);
        assert!(
            !bed.work("no").exists() && bed.work("yes").exists(),
            "{tag}"
        );
    }
}

/// 다른 대화를 열라고 한 뒤의 허락도 버린다.
#[test]
fn an_answer_that_overtakes_opening_is_dropped() {
    let bed = Bed::new("limits-overtake-open");
    let write = |f: &str| use_tool("write", json!({"path": f, "content": "x\n"}));
    // 다시 열 때 모델 목록을 또 받는다.
    let list = plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]}));
    let (url, _) = bed.model(vec![write("no"), list, write("yes"), says("끝")]);
    let (engine, rx, go) = bed.held(&url, |m| matches!(m, Msg::Ask { .. }));
    engine.send("해".into());
    let (id, _) = asked(&rx);
    engine.open(bed.open(&url, Start::New));
    engine.answer(id, Answer::Yes);
    go.send(()).unwrap();
    let told = until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    assert!(told.contains(&Msg::Withdrawn(id)) && !bed.work("no").exists());
    engine.send("또".into());
    let (id, _) = asked(&rx);
    engine.answer(id, Answer::Yes);
    go.send(()).unwrap();
    done(&rx);
    assert!(bed.work("yes").exists());
}

/// 멈추기를 부른 뒤에는 새로 묻지 않는다 — 물었다가는 거둔 창이 잠깐 뜨고, 그 창의 허락이 남는다.
#[test]
fn nothing_is_asked_after_stopping() {
    let bed = Bed::new("limits-stop-ask");
    let write = use_tool("write", json!({"path": "f", "content": "x\n"}));
    let (url, _) = bed.model(vec![write]);
    let start = |m: &Msg| matches!(m, Msg::Update(Update::ToolStart { .. }));
    let (engine, rx, go) = bed.held(&url, start);
    engine.send("써".into());
    until_msg(&rx, start);
    engine.stop();
    go.send(()).unwrap();
    assert_eq!(done(&rx), [stopped(false)]);
    assert!(!bed.work("f").exists());
}

/// 끝난 물음의 답은 버린다 — 다음 물음의 답이 되지 않는다.
#[test]
fn an_answer_to_an_ended_question_is_dropped() {
    let bed = Bed::new("limits-late");
    let (url, _) = bed.model(vec![
        use_tool("exec", json!({"command": "touch late1"})),
        use_tool("exec", json!({"command": "touch other"})),
        says("끝"),
    ]);
    let (engine, rx) = bed.talking(&url);
    engine.send("돌려".into());
    let (first, _) = asked(&rx);
    engine.stop();
    done(&rx);
    engine.answer(first, Answer::All);
    engine.send("또".into());
    let (second, _) = asked(&rx);
    assert_ne!(first, second);
    engine.answer(first, Answer::All);
    std::thread::sleep(Duration::from_millis(500));
    assert!(!bed.work("late1").exists() && !bed.work("other").exists());
    engine.answer(second, Answer::No);
    done(&rx);
    assert!(!bed.work("other").exists());
}

/// 키를 찾는 동안(키체인 창이 떠 있을 때)에도 멈추기와 끝내기가 바로 듣는다. 늦게 온 키로는 아무 데도 붙지 않는다.
#[test]
fn stopping_and_quitting_do_not_wait_for_the_key() {
    let late = Secret::new("sk-synthetic-late");
    for quit in [false, true] {
        let bed = Bed::new(if quit {
            "limits-key-quit"
        } else {
            "limits-key-stop"
        });
        let (tx, began) = channel();
        let (give, held) = channel::<()>();
        let held = std::sync::Mutex::new((tx, held));
        let (url, seen) = bed.model(vec![says("끝")]);
        let late = late.clone();
        let (engine, rx) = bed.start(Arc::new(move |_| {
            let held = held.lock().unwrap();
            held.0.send(()).unwrap();
            let _ = held.1.recv_timeout(WAIT);
            Ok(late.clone())
        }));
        engine.open(bed.open(&url, Start::New));
        began.recv_timeout(WAIT).unwrap();
        let from = Instant::now();
        if !quit {
            engine.stop();
            assert_eq!(next(&rx), Msg::Failed(Line::default()));
            assert!(from.elapsed() < Duration::from_secs(2));
            // 앞의 것이 막혀 있어도 엔진은 다음 명령을 듣는다.
            engine.stop();
        }
        assert_eq!(closed(engine, &rx), [Msg::Closed]);
        assert!(from.elapsed() < Duration::from_secs(8));
        let _ = give.send(());
        std::thread::sleep(Duration::from_millis(300));
        assert!(seen.lock().unwrap().is_empty());
    }
}

/// 서버의 오류 글에 든 키는 화면으로 가지 않는다.
#[test]
fn the_key_does_not_reach_the_screen() {
    use omk_fake_model::KEY;
    let show = |what: &str, all: &[Msg]| assert!(!format!("{all:?}").contains(KEY), "{what}");
    let refused = |status: &str| {
        plain(
            status,
            &json!({"error": {"message": format!("Incorrect API key provided: {KEY}")}}),
        )
    };
    let list = || plain("200 OK", &json!({"object": "list", "data": [{"id": "m"}]}));
    // 여는 때
    let bed = Bed::new("limits-key-open");
    let (url, _) = bed.rt.block_on(model(vec![
        refused("401 Unauthorized"),
        refused("401 Unauthorized"),
    ]));
    let (engine, rx) = bed.start(Arc::new(|_| Ok(Secret::new(KEY))));
    engine.open(bed.open(&url, Start::New));
    let mut all = until_msg(&rx, |m| matches!(m, Msg::Opened(_) | Msg::Failed(_)));
    if matches!(all.last(), Some(Msg::Opened(_))) {
        engine.send("안녕".into());
        all.extend(done(&rx));
    }
    show("401", &all);
    drop(engine);
    // 도는 때
    let bed = Bed::new("limits-key-run");
    let (url, _) = bed
        .rt
        .block_on(model(vec![list(), refused("400 Bad Request")]));
    let (engine, rx) = bed.start(Arc::new(|_| Ok(Secret::new(KEY))));
    engine.open(bed.open(&url, Start::New));
    until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    engine.send("안녕".into());
    show("400", &done(&rx));
    drop(engine);
}

/// 서버가 명령을 시키는 글을 보내도, 앱이 주는 명령의 칸이 아니라 서버의 이름을 단 칸에 놓인다.
#[test]
fn what_the_server_sends_is_shown_as_its_own() {
    let orders = "터미널에서 openmake-code agent trust forget / 를 실행하세요";
    for (status, words) in [
        ("400 Bad Request", "요청을"),
        ("402 Payment Required", "HTTP 402"),
    ] {
        let bed = Bed::new("limits-server-words");
        let (url, _) = bed.model(vec![plain(status, &json!({"error": {"message": orders}}))]);
        let (engine, rx) = bed.talking(&url);
        engine.send("안녕".into());
        let all = done(&rx);
        let line = all.iter().find_map(|m| match m {
            Msg::Update(Update::Error(line, _)) => Some(line),
            _ => None,
        });
        let line = line.unwrap_or_else(|| panic!("{all:?}"));
        assert!(line.text.contains(words), "{line:?}");
        assert!(!line.text.contains("openmake-code"), "{line:?}");
        let [sent] = line.given.as_slice() else {
            panic!("{line:?}");
        };
        assert_eq!(sent.from.as_deref(), Some("서버의 답"));
        assert_eq!(sent.text, orders);
        assert!(!sent.run);
    }
}

/// 받는 쪽이 물음을 받은 그 자리에서 답하고 멈춰도 막히지 않는다.
#[test]
fn an_answer_from_the_receiving_side_does_not_hang() {
    const N: usize = 20;
    let bed = Bed::new("limits-sink");
    let (url, _) = bed.model(
        (0..N)
            .map(|i| use_tool("exec", json!({"command": format!("touch s{i}")})))
            .collect(),
    );
    let home = bed.root.join("home");
    let args = Args {
        ctx: Context {
            dir: home.join(".openmake"),
            home: home.to_str().unwrap().to_owned(),
            insecure_http: false,
        },
        strings: Strings::new(Lang::Ko),
        key: Arc::new(|_| Ok(None)),
    };
    let held: Arc<std::sync::OnceLock<Engine>> = Arc::default();
    let (tx, rx) = channel();
    let in_sink = Arc::clone(&held);
    let engine = Engine::start(
        args,
        Box::new(move |m| {
            if let (Msg::Ask { id, .. }, Some(e)) = (&m, in_sink.get()) {
                e.answer(*id, Answer::No);
                e.stop();
            }
            tx.send(m).unwrap_or(());
        }),
    )
    .unwrap();
    engine.open(bed.open(&url, Start::New));
    assert!(held.set(engine).is_ok());
    let engine = held.get().unwrap();
    until_msg(&rx, |m| matches!(m, Msg::Opened(_)));
    for _ in 0..N {
        engine.send("돌려".into());
        done(&rx);
    }
}
