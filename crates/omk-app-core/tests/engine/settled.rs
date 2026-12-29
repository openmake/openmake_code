//! 도구와 질문이 어떻게 끝났는지를 도는 중에도, 다시 연 뒤에도 같게 말한다.

use super::*;

/// 도는 중에 들은 도구의 끝.
fn heard(all: &[Msg]) -> Vec<ToolState> {
    let end = |m: &Msg| match m {
        Msg::Update(Update::ToolEnd { end, .. }) => Some(end.state),
        _ => None,
    };
    all.iter().filter_map(end).collect()
}

/// 그 대화를 다시 열어 읽은 줄의 끝과 마지막 질문의 끝.
fn again(
    bed: &Bed,
    (engine, rx): (&Engine, &Receiver<Msg>),
    url: &str,
    id: &str,
) -> (Vec<Result<Ended, ToolState>>, Option<Finished>) {
    engine.open(bed.open(url, Start::Id(id.to_owned())));
    let Msg::Past(said, _, ended) = next(rx) else {
        panic!("앞의 글이 먼저 오지 않았다");
    };
    assert!(matches!(next(rx), Msg::Opened(_)));
    let end = |s: Said| match s {
        Said::Tool { end, .. } => Some(end),
        _ => None,
    };
    (said.into_iter().filter_map(end).collect(), ended)
}

fn states(ends: &[Result<Ended, ToolState>]) -> Vec<ToolState> {
    let state = |e: &Result<Ended, ToolState>| e.as_ref().map_or_else(|s| *s, |e| e.state);
    ends.iter().map(state).collect()
}

fn talk(bed: &Bed, url: &str) -> (Engine, Receiver<Msg>, String) {
    let (engine, rx) = bed.start(Arc::new(|_| Ok(None)));
    engine.open(bed.open(url, Start::New));
    let Msg::Opened(head) = next(&rx) else {
        panic!("열리지 않았다");
    };
    (engine, rx, head.id.unwrap())
}

/// 실패한 도구는 다시 열어도 실패다.
#[test]
fn a_failure_is_still_a_failure_when_opened_again() {
    let bed = Bed::new("settled-fail");
    std::fs::write(bed.work("a.txt"), "1\n").unwrap();
    let (url, _) = bed.model(vec![
        use_tool("read", json!({"path": "none.txt"})),
        use_tool("list", json!({"path": "none"})),
        use_tool("notes__find", json!({})),
        use_tool("task", json!({"agent": "none", "prompt": "x"})),
        use_tool("server", json!({"action": "stop", "name": "none"})),
        use_tool("read", json!({"path": "a.txt"})),
        says("끝"),
    ]);
    let (engine, rx, id) = talk(&bed, &url);
    engine.send("해 봐".into());
    let was = heard(&done(&rx));
    let mut want = vec![ToolState::Failed; 5];
    want.push(ToolState::Done);
    assert_eq!(was, want);
    let (ends, ended) = again(&bed, (&engine, &rx), &url, &id);
    assert_eq!((states(&ends), ended), (was, Some(Finished::Done)));
    assert!(ends.iter().all(|e| e.as_ref().unwrap().ms.is_some()));
}

/// 사람이 거부한 것만 거부다. 확인 창의 답을 기다린 때는 걸린 시간에 넣지 않는다.
#[test]
fn only_what_the_user_refused_is_denied() {
    let bed = Bed::new("settled-denied");
    let write = |path: &str| use_tool("write", json!({"path": path, "content": "1\n"}));
    let (url, _) = bed.model(vec![
        write("a.txt"),
        use_tool("exec", json!({"command": "echo hi"})),
        write("../out.txt"),
        says("끝"),
    ]);
    let (engine, rx, id) = talk(&bed, &url);
    engine.send("해 봐".into());
    let mut all = Vec::new();
    for _ in 0..2 {
        all.extend(until_msg(&rx, |m| matches!(m, Msg::Ask { .. })));
        let Some(Msg::Ask { id, .. }) = all.last() else {
            unreachable!()
        };
        std::thread::sleep(Duration::from_millis(1200));
        engine.answer(*id, Answer::No);
    }
    all.extend(done(&rx));
    let want = [ToolState::Denied, ToolState::Denied, ToolState::Failed];
    assert_eq!(heard(&all), want);
    let (ends, _) = again(&bed, (&engine, &rx), &url, &id);
    assert_eq!(states(&ends), want);
    let ms: Vec<_> = ends
        .iter()
        .map(|e| e.as_ref().unwrap().ms.unwrap())
        .collect();
    assert!(ms.iter().all(|ms| *ms < 1200), "{ms:?}");
}

/// 멈춘 질문과 그때 돌던 도구는 다시 열어도 멈춘 것이고, 실패한 질문은 실패한 것이다.
#[test]
fn a_stopped_question_is_still_stopped_when_opened_again() {
    let bed = Bed::new("settled-stop");
    let (url, _) = bed.model(vec![
        use_tool("write", json!({"path": "a.txt", "content": "1\n"})),
        plain("400 Bad Request", &json!({"error": {"message": "no"}})),
    ]);
    let (engine, rx, id) = talk(&bed, &url);
    engine.send("해 봐".into());
    asked(&rx);
    engine.stop();
    assert_eq!(done(&rx).last(), Some(&stopped(false)));
    let (ends, ended) = again(&bed, (&engine, &rx), &url, &id);
    assert_eq!(states(&ends), [ToolState::Stopped]);
    assert_eq!(ended, Some(Finished::Stopped));

    engine.send("다시".into());
    let all = done(&rx);
    assert!(
        matches!(
            all.last(),
            Some(Msg::Done {
                end: End::Failed,
                ..
            })
        ),
        "{all:?}"
    );
    let (ends, ended) = again(&bed, (&engine, &rx), &url, &id);
    // 앞 질문의 도구는 그 질문의 끝을 따른다.
    assert_eq!(states(&ends), [ToolState::Stopped]);
    assert_eq!(ended, Some(Finished::Failed));
}

/// 링크를 거쳐 고친 파일도 다시 연 줄이 실제 이름으로 기록을 찾는다.
#[cfg(unix)]
#[test]
fn a_change_through_a_link_is_found_again() {
    let bed = Bed::new("settled-link");
    std::fs::create_dir(bed.work("dir")).unwrap();
    std::fs::write(bed.work("dir/a.txt"), "1\n").unwrap();
    std::os::unix::fs::symlink("dir", bed.work("link")).unwrap();
    let (url, _) = bed.model(vec![
        use_tool("read", json!({"path": "link/a.txt"})),
        use_tool(
            "edit",
            json!({"path": "link/a.txt", "old": "1", "new": "2"}),
        ),
        says("끝"),
    ]);
    let (engine, rx, id) = talk(&bed, &url);
    engine.send("고쳐".into());
    let (ask, _) = asked(&rx);
    engine.answer(ask, Answer::Yes);
    done(&rx);
    let (ends, _) = again(&bed, (&engine, &rx), &url, &id);
    let end = ends[1].as_ref().unwrap();
    assert_eq!(end.change.as_ref().unwrap().path, "dir/a.txt");
    let work = work(&bed, &engine, 2);
    assert!(work.accepted && work.rows.is_some(), "{work:?}");
}

/// 읽고 찾은 수와 고친 줄의 색은 도는 중에도, 다시 열어도 같다. 색은 보이지 않는 줄까지 읽어서 정한다.
#[test]
fn counts_and_colours_are_the_same_when_opened_again() {
    use omk_app_core::chat::work::{Of, Tally};
    use omk_app_core::code::Kind;

    let bed = Bed::new("settled-told");
    let body = format!("/*\n{}fn a\n*/\nlet x = 1;\n", "가\n".repeat(12));
    std::fs::write(bed.work("a.rs"), body).unwrap();
    let (url, _) = bed.model(vec![
        use_tool("read", json!({"path": "a.rs"})),
        use_tool("read", json!({"path": "a.rs", "offset": 3, "limit": 4})),
        use_tool("list", json!({})),
        use_tool("code_nav", json!({"op": "grep", "pattern": "가"})),
        use_tool(
            "code_nav",
            json!({"op": "grep", "pattern": "가", "maxResults": 2}),
        ),
        use_tool(
            "edit",
            json!({"path": "a.rs", "old": "fn a", "new": "fn b"}),
        ),
        // 실패한 까닭의 줄 수는 읽은 줄이 아니다.
        use_tool("read", json!({"path": "none.rs"})),
        use_tool("code_nav", json!({"op": "files", "path": "."})),
        use_tool("code_nav", json!({"op": "grep", "pattern": "."})),
        says("끝"),
    ]);
    let (engine, rx, id) = talk(&bed, &url);
    engine.send("해 봐".into());
    let mut all = until_msg(&rx, |m| matches!(m, Msg::Ask { .. }));
    let Some(Msg::Ask { id: ask, .. }) = all.last() else {
        unreachable!()
    };
    engine.answer(*ask, Answer::Yes);
    all.extend(done(&rx));
    let shown: Vec<_> = all
        .iter()
        .filter_map(|m| match m {
            Msg::Update(Update::ToolStart { shown, .. }) => Some(shown.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(shown[2..5], ["", "가", "가"]);
    // 폴더 전체를 찾은 것과 `.` 을 찾은 것은 다르다.
    assert_eq!(shown[7..], ["", "."]);
    let live: Vec<_> = all
        .iter()
        .filter_map(|m| match m {
            Msg::Update(Update::ToolEnd { end, .. }) => Some(end.count),
            _ => None,
        })
        .collect();
    let count = |of, n| Some(Tally { of, n });
    assert_eq!(
        live,
        [
            count(Of::Lines, 16),
            count(Of::Lines, 4),
            count(Of::Items, 1),
            count(Of::Places, 12),
            // 상한에 걸려 모두 몇 곳인지 모른다.
            None,
            None,
            None,
            count(Of::Items, 1),
            count(Of::Places, 16),
        ]
    );
    let was = work(&bed, &engine, 6);
    let painted = |w: &Work, text: &str| {
        let rows = w.rows.iter().flatten();
        let code = rows.filter_map(|r| match r {
            Row::Same { s, code, .. } | Row::Add { s, code, .. } | Row::Del { s, code, .. } => {
                (s == text).then_some(code.as_ref())
            }
            _ => None,
        });
        code.flatten().flatten().map(|x| x.k).collect::<Vec<_>>()
    };
    assert_eq!(painted(&was, "fn a"), [Kind::Comment], "{was:?}");
    assert_eq!(painted(&was, "fn b"), [Kind::Comment]);
    assert_eq!(painted(&was, "let x = 1;")[0], Kind::Word);

    let (ends, _) = again(&bed, (&engine, &rx), &url, &id);
    let past: Vec<_> = ends.iter().map(|e| e.as_ref().unwrap().count).collect();
    assert_eq!(past, live);
    assert_eq!(work(&bed, &engine, 6), was);
}
