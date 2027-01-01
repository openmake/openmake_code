//! 파일 변경·셸 실행 도구와 그 확인, 잘린 호출, 반복 실패.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use omk_agent::{Access, AgentError, ChangeAnswer, ChangePolicy, Tools};
#[cfg(unix)]
use omk_bridge_core::exec::ConfirmAnswer;
use serde_json::{Value, json};
use support::*;

fn text(t: &Tmp, p: &str) -> String {
    std::fs::read_to_string(t.0.join("w").join(p)).unwrap()
}

async fn asked_tools(t: &Tmp, a: &Asked<ChangeAnswer>) -> Tools {
    Tools::new(core(t), 5000, asking(a)).await.unwrap()
}

#[test]
fn edits_replace_exactly_one_place() {
    let t = folder();
    std::fs::write(t.0.join("w/e.txt"), "가 1\n나 1\n다\n").unwrap();
    std::fs::write(t.0.join("w/crlf.txt"), "a\r\nb\r\n").unwrap();
    block(async {
        let tools = tools(&t).await;
        let edit = async |args: Value| tools.call(Access::Full, "edit", &args.to_string()).await;
        let r = edit(json!({"path": "e.txt", "old": "없는 글", "new": "x"})).await;
        assert!(!r.ok && r.text.contains("찾지 못했습니다"), "{r:?}");
        let r = edit(json!({"path": "e.txt", "old": " 1", "new": " 2"})).await;
        assert!(!r.ok && r.text.contains("2곳"), "{r:?}");
        let r = edit(json!({"path": "crlf.txt", "old": "a\nb", "new": "x"})).await;
        assert!(!r.ok && r.text.contains("\\r\\n"), "{r:?}");
        let r = edit(json!({"path": "e.txt", "old": "다", "new": "다"})).await;
        assert!(!r.ok, "{r:?}");
        let r = edit(json!({"path": "없음.txt", "old": "a", "new": "b"})).await;
        assert!(!r.ok && r.text.contains("파일이 없습니다"), "{r:?}");
        assert_eq!(
            text(&t, "e.txt"),
            "가 1\n나 1\n다\n",
            "실패는 바꾸지 않는다"
        );

        let r = edit(json!({"path": "e.txt", "old": "나 1", "new": "나 $1"})).await;
        assert_eq!((r.ok, r.text.as_str()), (true, "고쳤습니다(+1 -1): e.txt"));
        assert_eq!(text(&t, "e.txt"), "가 1\n나 $1\n다\n");
        let r = edit(json!({"path": "e.txt", "old": "1", "new": "", "replace_all": true})).await;
        assert!(r.ok, "{r:?}");
        assert_eq!(text(&t, "e.txt"), "가 \n나 $\n다\n");
    });
}

#[test]
fn files_are_written_listed_and_deleted() {
    let t = folder();
    std::fs::write(t.0.join("w/bin"), [0xff, 0xfe, 0]).unwrap();
    block(async {
        let tools = tools(&t).await;
        let call =
            async |name: &str, args: Value| tools.call(Access::Full, name, &args.to_string()).await;
        let r = call("write", json!({"path": "새/것.txt", "content": "가\n"})).await;
        assert_eq!(r.text, "새로 만들었습니다(4 bytes): 새/것.txt");
        assert_eq!(text(&t, "새/것.txt"), "가\n");
        let r = call("write", json!({"path": "새/것.txt", "content": ""})).await;
        assert!(r.ok && text(&t, "새/것.txt").is_empty(), "{r:?}");
        let r = call("list", json!({"path": "새"})).await;
        assert_eq!((r.ok, r.text.as_str()), (true, "것.txt"));
        let all = call("list", json!({})).await.text;
        assert!(all.contains("src/\n새/"), "{all}");
        assert!(all.starts_with("(자격증명 항목 1개 건너뜀)\n"), "{all}");
        // 글이 아닌 파일은 깨뜨리지 않는다. 폴더는 지우지 않는다.
        for (name, args) in [
            ("write", json!({"path": "bin", "content": "x"})),
            ("edit", json!({"path": "bin", "old": "x", "new": "y"})),
            ("write", json!({"path": "src", "content": "x"})),
            ("delete", json!({"path": "src"})),
            ("delete", json!({"path": "."})),
            ("delete", json!({"path": "없음"})),
        ] {
            assert!(!call(name, args.clone()).await.ok, "{name} {args}");
        }
        assert!(call("delete", json!({"path": "새/것.txt"})).await.ok);
        assert!(!t.0.join("w/새/것.txt").exists() && t.0.join("w/src/b.rs").exists());
    });
}

#[test]
fn private_and_outside_paths_are_never_changed() {
    let t = folder();
    let outside = t.0.join("밖.txt").to_str().unwrap().to_owned();
    #[cfg_attr(windows, allow(unused_mut))]
    let mut paths = vec![
        "../밖.txt",
        "../새.txt",
        outside.as_str(),
        ".env",
        ".ENV",
        ".env.local",
        "src/.env",
        "id_rsa",
        ".openmake/config.json",
        ".openmake/새.txt",
        ".git/config",
        ".git/hooks/pre-commit",
        "src/.git/config",
        ".aws/credentials",
    ];
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&outside, t.0.join("w/link")).unwrap();
        symlink(t.0.join("w/.env"), t.0.join("w/notes.txt")).unwrap();
        // 폴더 링크를 지나 새 파일을 만드는 길.
        symlink(t.0.join("w/.openmake"), t.0.join("w/dir")).unwrap();
        paths.extend(["link", "notes.txt", "dir/새.txt"]);
    }
    block(async {
        let tools = tools(&t).await;
        for p in &paths {
            for (name, args) in [
                ("write", json!({"path": p, "content": "BAD"})),
                ("edit", json!({"path": p, "old": "SECRET", "new": "BAD"})),
                ("delete", json!({"path": p})),
            ] {
                let r = tools.call(Access::Full, name, &args.to_string()).await;
                assert!(
                    !r.ok && (r.text.contains("자격증명") || r.text.contains("거부")),
                    "{name} {p}: {r:?}"
                );
                assert!(!r.text.contains("SECRETVALUE") && !r.text.contains("OUTSIDE"));
            }
        }
    });
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "OUTSIDE");
    for p in [".env", ".openmake/config.json", ".git/config"] {
        assert_eq!(text(&t, p), "SECRETVALUE", "{p}");
    }
    assert!(!t.0.join("w/.openmake/새.txt").exists() && !t.0.join("새.txt").exists());
}

#[test]
fn a_refusal_goes_back_to_the_model_and_the_loop_goes_on() {
    let t = folder();
    let a = Asked::new([ChangeAnswer::No]);
    let replies = vec![
        asks(&[call(
            "c",
            "write",
            json!({"path": "a.txt", "content": "새것\n"}),
        )]),
        says("알겠습니다"),
    ];
    let (r, _, seen) = block(async {
        let tools = asked_tools(&t, &a).await;
        go_with(&tools, replies, 5, false).await
    });
    assert_eq!(r.unwrap().answer, "알겠습니다");
    assert_eq!(
        seen[1].1["messages"][3]["content"],
        "사용자가 파일 변경을 거절했습니다"
    );
    assert_eq!(text(&t, "a.txt"), "판 1.2.3\n");
    // 무엇이 바뀌는지 보고 정한다.
    let shown = a.seen.lock().unwrap().join("");
    assert!(
        shown.contains(r#"Removed("판 1.2.3")"#) && shown.contains(r#"Added("새것")"#),
        "{shown}"
    );
}

#[test]
fn yes_is_for_one_change_and_all_is_for_the_session() {
    let t = folder();
    let a = Asked::new([ChangeAnswer::Yes, ChangeAnswer::All]);
    block(async {
        let tools = asked_tools(&t, &a).await;
        for (i, asked) in [1, 2, 2, 2].into_iter().enumerate() {
            let args = json!({"path": format!("{i}.txt"), "content": "x"});
            assert!(
                tools
                    .call(Access::Full, "write", &args.to_string())
                    .await
                    .ok
            );
            assert_eq!(a.count(), asked, "{i}");
        }
        assert!(
            tools
                .call(Access::Full, "delete", r#"{"path":"0.txt"}"#)
                .await
                .ok
        );
        assert_eq!(a.count(), 2);
        // 모두 허용해도 막는 자리는 그대로다.
        let args = r#"{"path":".env","content":"x"}"#;
        assert!(!tools.call(Access::Full, "write", args).await.ok);
    });
}

/// 묻는 동안 파일이 바뀌면 본 것과 다르다 — 쓰지 않는다.
#[test]
fn a_file_that_changed_while_asking_is_left_alone() {
    let t = folder();
    let file = t.0.join("w/a.txt");
    block(async {
        for (name, args) in [
            ("edit", json!({"path": "a.txt", "old": "1.2.3", "new": "2"})),
            ("write", json!({"path": "a.txt", "content": "2"})),
            ("delete", json!({"path": "a.txt"})),
            ("write", json!({"path": "없던 것.txt", "content": "2"})),
        ] {
            std::fs::write(&file, "판 1.2.3\n").unwrap();
            let (file, other) = (file.clone(), t.0.join("w/없던 것.txt"));
            let policy = ChangePolicy::Ask(Box::new(move |_| {
                std::fs::write(&file, "다른 이의 글").unwrap();
                std::fs::write(&other, "다른 이의 글").unwrap();
                Box::pin(async { ChangeAnswer::Yes })
            }));
            let tools = Tools::new(core(&t), 5000, policy).await.unwrap();
            let r = tools.call(Access::Full, name, &args.to_string()).await;
            assert!(!r.ok && r.text.contains("파일이 바뀌어"), "{name}: {r:?}");
            assert_eq!(text(&t, "a.txt"), "다른 이의 글");
            assert_eq!(text(&t, "없던 것.txt"), "다른 이의 글");
            std::fs::remove_file(t.0.join("w/없던 것.txt")).unwrap();
        }
    });
}

/// 묻는 동안 같은 내용의 다른 파일을 가리키는 링크가 되면 쓰지 않는다 — 보인 이름과 다른 파일이 바뀐다.
#[test]
#[cfg(unix)]
fn a_file_that_became_a_link_while_asking_is_left_alone() {
    let t = folder();
    let (file, other) = (t.0.join("w/a.txt"), t.0.join("w/other.txt"));
    std::fs::copy(&file, &other).unwrap();
    block(async {
        let policy = ChangePolicy::Ask(Box::new(move |_| {
            std::fs::remove_file(&file).unwrap();
            std::os::unix::fs::symlink("other.txt", &file).unwrap();
            Box::pin(async { ChangeAnswer::Yes })
        }));
        let tools = Tools::new(core(&t), 5000, policy).await.unwrap();
        let args = json!({"path": "a.txt", "content": "2"}).to_string();
        let r = tools.call(Access::Full, "write", &args).await;
        assert!(!r.ok && r.text.contains("파일이 바뀌어"), "{r:?}");
        assert_eq!(text(&t, "other.txt"), "판 1.2.3\n");
    });
}

/// 글자로 적힌 U+FFFD 는 글이고, 깨진 바이트는 아니다.
#[test]
fn a_file_that_spells_the_replacement_character_is_text() {
    let t = folder();
    let put = |name: &str, bytes: &[u8]| std::fs::write(t.0.join("w").join(name), bytes).unwrap();
    put("ok.txt", "a\u{fffd}b\n".as_bytes());
    put("broken.txt", b"a\xffb\n");
    put("both.txt", b"\xef\xbf\xbd\xff\n");
    put("nul.txt", b"a\0b\n");
    block(async {
        let tools = Tools::new(core(&t), 5000, ChangePolicy::Allow)
            .await
            .unwrap();
        assert_eq!(tools.text("ok.txt").await, Ok(Some("a\u{fffd}b\n".into())));
        assert_eq!(tools.text("없음").await, Ok(None));
        for name in ["broken.txt", "both.txt", "nul.txt"] {
            assert!(tools.text(name).await.is_err(), "{name}");
        }
    });
}

/// 쓰고 나면 다시 읽지 못할 글은 쓰지 않는다 — 다음 고침도 되돌리기도 막힌다.
#[test]
fn what_could_not_be_read_back_is_not_written() {
    let t = folder();
    let big = "a".repeat(200_000);
    std::fs::write(t.0.join("w/big.txt"), &big).unwrap();
    block(async {
        let a = Asked::new([ChangeAnswer::All]);
        let tools = asked_tools(&t, &a).await;
        for (name, args, why) in [
            ("write", json!({"path": "a.txt", "content": "a\0"}), "NUL"),
            (
                "write",
                json!({"path": "새.txt", "content": "\u{fffd}"}),
                "U+FFFD",
            ),
            (
                "edit",
                json!({"path": "a.txt", "old": "1", "new": "\0"}),
                "NUL",
            ),
            (
                "edit",
                json!({"path": "big.txt", "old": "a", "new": "b".repeat(50), "replace_all": true}),
                "10000000 bytes",
            ),
        ] {
            let r = tools.call(Access::Full, name, &args.to_string()).await;
            assert!(!r.ok && r.text.contains(why), "{r:?}");
        }
        assert_eq!(a.count(), 0, "묻기 전에 그만둔다");
        assert_eq!(text(&t, "a.txt"), "판 1.2.3\n");
        assert_eq!(text(&t, "big.txt"), big);
        assert!(!t.0.join("w/새.txt").exists());
    });
}

/// 링크를 지우면 링크만 지우고, 묻는 것도 그렇게 말한다.
#[test]
#[cfg(unix)]
fn removing_a_link_keeps_its_file_and_says_so() {
    let t = folder();
    std::os::unix::fs::symlink("a.txt", t.0.join("w/l")).unwrap();
    block(async {
        let a = Asked::new([ChangeAnswer::Yes, ChangeAnswer::Yes]);
        let tools = asked_tools(&t, &a).await;
        let del = async |p: &str| {
            let args = json!({"path": p}).to_string();
            tools.call(Access::Full, "delete", &args).await
        };
        let r = del("l").await;
        assert_eq!((r.ok, r.text.as_str()), (true, "지웠습니다: l"));
        let asked = a.seen.lock().unwrap().concat();
        assert!(
            asked.contains("Unlink") && asked.contains("a.txt"),
            "{asked}"
        );
        assert!(t.0.join("w/l").symlink_metadata().is_err());
        assert_eq!(text(&t, "a.txt"), "판 1.2.3\n");
        assert!(del("a.txt").await.ok);
        let asked = a.seen.lock().unwrap().concat();
        assert!(asked.contains("Delete(10)"), "{asked}");
    });
}

/// 서버는 길이 상한에 잘린 인자를 `{}` 로 바꿔 준다 — 빈 파일을 쓰거나 엉뚱한 것을 지우지 않는다.
#[test]
fn incomplete_calls_do_not_run() {
    let t = folder();
    let (edits, commands) = (Asked::new([]), Asked::new([]));
    block(async {
        let tools = Tools::new(exec_core(&t, &commands), 5000, asking(&edits))
            .await
            .unwrap();
        for (name, args) in [
            ("write", "{}"),
            ("write", r#"{"path":"a.txt"}"#),
            ("write", r#"{"path":"a.txt","content":null}"#),
            ("write", r#"{"path":"a.txt","content":"반쪽"#),
            ("write", r#"{"path":"","content":"x"}"#),
            ("edit", r#"{"path":"a.txt","old":"판"}"#),
            ("edit", r#"{"path":"a.txt","old":"","new":"x"}"#),
            ("delete", "{}"),
            ("exec", "{}"),
            ("exec", ""),
            ("exec", r#"{"command":""}"#),
            ("read", "{}"),
            ("diagnostics", "{}"),
            ("code_nav", "{}"),
            ("code_nav", r#"{"op":"grep"}"#),
        ] {
            let r = tools.call(Access::Full, name, args).await;
            assert!(
                !r.ok && r.text.contains("실행하지 않았습니다"),
                "{name} {args}: {r:?}"
            );
        }
        for (name, args) in [
            ("exec", r#"{"command":["rm","a.txt"]}"#),
            (
                "edit",
                r#"{"path":"a.txt","old":"판","new":"x","replace_all":"yes"}"#,
            ),
        ] {
            let r = tools.call(Access::Full, name, args).await;
            assert!(!r.ok && r.text.contains("형식"), "{name} {args}: {r:?}");
        }
    });
    assert_eq!((edits.count(), commands.count()), (0, 0), "묻지도 않는다");
    assert_eq!(text(&t, "a.txt"), "판 1.2.3\n");
}

/// `finish_reason` 이 `length` 인 턴의 도구는 인자가 온전해 보여도 돌리지 않는다. 깨진 인자는 대화에 그대로 되돌리지 않는다.
#[test]
fn calls_of_a_cut_turn_do_not_run() {
    let broken = json!({"id": "d", "type": "function",
        "function": {"name": "write", "arguments": "{\"path\":\"made\",\"cont"}});
    let cut = [
        delta(
            json!({"tool_calls": [call("c", "write", json!({"path": "made", "content": "x"})), broken]}),
            None,
        ),
        delta(json!({}), Some("length")),
    ];
    let t = folder();
    let (r, _, seen) = block(async {
        let replies = vec![sse(&cut, true, 4096), says("끝")];
        go_with(&tools(&t).await, replies, 5, true).await
    });
    r.unwrap();
    let m = &seen[1].1["messages"];
    assert!(m[3]["content"].as_str().unwrap().contains("잘렸습니다"));
    assert_eq!(m[2]["tool_calls"][1]["function"]["arguments"], "{}");
    assert!(!t.0.join("w/made").exists());
}

#[test]
fn the_same_failure_three_times_in_a_row_stops() {
    let bad = |id: &str, args: Value| call(id, "read", args);
    let miss = || bad("a", json!({"path": "없음"}));
    let other = || bad("b", json!({"path": "없음2"}));
    let good = || bad("c", json!({"path": "a.txt"}));
    let (r, _, seen) = go((0..9).map(|_| asks(&[miss()])).collect(), 9, false);
    let e = r.unwrap_err();
    assert!(matches!(&e, AgentError::SameFailure { what, times: 3 } if what.starts_with("read ")));
    assert_eq!(seen.len(), 3);
    // 사이에 다른 호출이 끼면 잇단 것이 아니다.
    for between in [other(), good()] {
        let turns = [miss(), miss(), between, miss(), miss()];
        let mut replies: Vec<_> = turns
            .iter()
            .map(|c| asks(std::slice::from_ref(c)))
            .collect();
        replies.push(says("끝"));
        assert_eq!(go(replies, 9, false).0.unwrap().turns, 6);
    }
}

/// 성공해도 같은 결과만 이어지면 말해 주고, 그래도 이어지면 멈춘다.
#[test]
fn the_same_result_over_and_over_stops() {
    let again = || asks(&[call("a", "read", json!({"path": "a.txt"}))]);
    let (r, _, seen) = go((0..20).map(|_| again()).collect(), 20, false);
    let e = r.unwrap_err();
    assert!(
        matches!(&e, AgentError::SameResult { times: 6, .. }),
        "{e:?}"
    );
    assert!(e.to_string().ends_with(r#"read {"path":"a.txt"}"#), "{e}");
    assert_eq!(seen.len(), 6);
    let m = seen[5].1["messages"].as_array().unwrap();
    let results: Vec<&str> = (m.iter().filter(|m| m["role"] == "tool"))
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(results[..2], ["판 1.2.3\n"; 2]);
    for hinted in &results[2..] {
        assert!(hinted.starts_with("판 1.2.3\n") && hinted.contains("같은 결과입니다"));
    }
}

/// 빈 폴더를 두 도구로 함께 거듭 보아도 그렇다. 답에는 다음에 할 것이 있다.
#[test]
fn looking_at_an_empty_folder_again_and_again_stops() {
    let t = folder();
    std::fs::create_dir(t.0.join("w/new")).unwrap();
    let look = || {
        asks(&[
            call("a", "list", json!({"path": "new"})),
            call("b", "code_nav", json!({"op": "files", "path": "new"})),
        ])
    };
    let (r, _, seen) = block(async {
        go_with(
            &tools(&t).await,
            (0..20).map(|_| look()).collect(),
            20,
            false,
        )
        .await
    });
    let e = r.unwrap_err();
    assert!(
        matches!(&e, AgentError::SameResult { times: 6, .. }),
        "{e:?}"
    );
    assert!(e.to_string().contains(" · code_nav "), "{e}");
    let m = &seen[1].1["messages"];
    for (i, none) in [(3, "(빈 폴더) "), (4, "(결과 없음) ")] {
        let said = m[i]["content"].as_str().unwrap();
        assert!(said.starts_with(none) && said.contains("바로"), "{said}");
    }
}

/// 명령은 물어야 돌고, 샌드박스가 없으면 '모두' 도 한 번뿐이다. 출력에 섞인 키는 모델에 가지 않는다.
#[cfg(unix)]
#[test]
fn commands_run_only_after_asking() {
    let t = folder();
    let a = Asked::new([ConfirmAnswer::No, ConfirmAnswer::All, ConfirmAnswer::Yes]);
    let run = |id: &str, c: &str| asks(&[call(id, "exec", json!({"command": c}))]);
    let print = format!("echo {KEY}; echo 오류 >&2; exit 3");
    let replies = vec![
        run("1", "touch no"),
        run("2", "touch yes"),
        run("3", &print),
        run("4", "rm -rf /"),
        says("끝"),
    ];
    let (r, log, seen) = block(async {
        // 파일 변경을 묻지 않아도 명령은 묻는다.
        let tools = Tools::new(exec_core(&t, &a), 5000, ChangePolicy::Allow)
            .await
            .unwrap();
        go_with(&tools, replies, 9, false).await
    });
    r.unwrap();
    assert_eq!(*a.seen.lock().unwrap(), ["touch no", "touch yes", &print]);
    assert!(!t.0.join("w/no").exists() && t.0.join("w/yes").exists());
    let m = &seen[4].1["messages"];
    assert_eq!(m[3]["content"], "사용자가 명령 실행을 거부했습니다");
    assert_eq!(m[5]["content"], "종료 코드: 0");
    assert_eq!(
        m[7]["content"],
        "종료 코드: 3\n--- stdout ---\n[REDACTED]\n\n--- stderr ---\n오류\n"
    );
    assert!(m[9]["content"].as_str().unwrap().contains("차단"));
    // 알림(화면에 찍는 쪽)의 결과에도 없다.
    let results = log.lines().filter(|l| l.starts_with("ToolEnd"));
    assert!(results.clone().count() == 4);
    assert!(
        !results
            .map(|l| l.split("ToolResult").nth(1).unwrap())
            .any(|l| l.contains("SYNTHKEY"))
    );
}

/// 샌드박스가 없으면 폴더의 코드가 돌 수 있는 진단도 코어가 묻는다.
#[cfg(unix)]
#[test]
fn diagnostics_follow_the_core() {
    use std::os::unix::fs::PermissionsExt;
    let t = folder();
    let bin = t.0.join("w/node_modules/.bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(t.0.join("w/tsconfig.json"), "{}").unwrap();
    std::fs::write(t.0.join("w/a.ts"), "x").unwrap();
    std::fs::write(
        bin.join("tsc"),
        "#!/bin/sh\necho 'a.ts(1,2): error TS1: 나쁨'\nexit 2\n",
    )
    .unwrap();
    std::fs::set_permissions(bin.join("tsc"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let a = Asked::new([ConfirmAnswer::No, ConfirmAnswer::Yes]);
    block(async {
        let tools = Tools::new(exec_core(&t, &a), 5000, ChangePolicy::Allow)
            .await
            .unwrap();
        let r = tools
            .call(Access::Full, "diagnostics", r#"{"path":"a.ts"}"#)
            .await;
        assert!(!r.ok && r.text.contains("거부"), "{r:?}");
        let r = tools
            .call(Access::Full, "diagnostics", r#"{"path":"a.ts"}"#)
            .await;
        assert_eq!(
            (r.ok, r.text.as_str()),
            (true, "tsc: 1건\na.ts:1:2 error TS1: 나쁨")
        );
        let r = tools
            .call(Access::Full, "diagnostics", r#"{"path":"a.txt"}"#)
            .await;
        assert!(r.ok && r.text.contains("진단하지 못했습니다"), "{r:?}");
        std::fs::write(t.0.join("w/package.json"), r#"{"scripts":{"test":"jest"}}"#).unwrap();
        let r = tools.call(Access::Full, "test_detect", "{}").await;
        assert_eq!((r.ok, r.text.as_str()), (true, "테스트 러너: npm"));
    });
    assert_eq!(a.count(), 2);
}

#[test]
fn changes_are_logged_after_they_succeed() {
    use std::sync::{Arc, Mutex};

    use omk_agent::ChangeRecord;
    let t = folder();
    std::fs::write(t.0.join("w/crlf.txt"), "a\r\nb\r\n").unwrap();
    let records: Arc<Mutex<Vec<ChangeRecord>>> = Arc::default();
    let sink = Arc::clone(&records);
    block(async {
        let tools = tools(&t).await.log_changes(Box::new(move |r| {
            sink.lock().unwrap().push(r.clone());
        }));
        let call =
            async |name: &str, args: Value| tools.call(Access::Full, name, &args.to_string()).await;
        assert!(
            call("write", json!({"path": "새.txt", "content": "가\n"}))
                .await
                .ok
        );
        assert!(
            call("edit", json!({"path": "crlf.txt", "old": "a", "new": "x"}))
                .await
                .ok
        );
        assert!(call("delete", json!({"path": "새.txt"})).await.ok);
        // 이미 같은 내용과 실패한 변경은 기록이 없다.
        assert!(
            call(
                "write",
                json!({"path": "crlf.txt", "content": "x\r\nb\r\n"})
            )
            .await
            .ok
        );
        assert!(!call("delete", json!({"path": "없음.txt"})).await.ok);
    });
    let records = records.lock().unwrap();
    assert_eq!(records.len(), 3, "{records:?}");
    assert_eq!(records[0].before, None);
    assert_eq!(records[0].after.as_deref(), Some("가\n"));
    assert_eq!(records[1].before.as_deref(), Some("a\r\nb\r\n"));
    assert_eq!(records[1].after.as_deref(), Some("x\r\nb\r\n"));
    assert_eq!(records[2].before.as_deref(), Some("가\n"));
    assert_eq!(records[2].after, None);
}

#[test]
fn a_refused_change_is_not_logged() {
    let t = folder();
    let a = Asked::new([ChangeAnswer::No]);
    block(async {
        let tools = asked_tools(&t, &a)
            .await
            .log_changes(Box::new(|_| panic!("거절된 변경은 기록하지 않는다")));
        let r = tools
            .call(
                Access::Full,
                "write",
                &json!({"path": "새.txt", "content": "가"}).to_string(),
            )
            .await;
        assert!(!r.ok, "{r:?}");
    });
}

/// 되돌릴 자료를 못 담아도 도구 결과는 그대로다 — 되돌리기가 없던 때와 모델에 가는 글이 같아야 한다.
#[test]
fn a_change_that_cannot_be_kept_is_logged_but_not_told_to_the_model() {
    use std::sync::{Arc, Mutex};

    use omk_agent::ChangeRecord;
    let t = folder();
    let make = || {
        std::fs::write(t.0.join("w/img.png"), b"\x89PNG\0\xff").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("img.png", t.0.join("w/link.png")).unwrap();
    };
    let names: &[&str] = if cfg!(unix) {
        &["link.png", "img.png"]
    } else {
        &["img.png"]
    };
    let records: Arc<Mutex<Vec<ChangeRecord>>> = Arc::default();
    let sink = Arc::clone(&records);
    block(async {
        let plain = tools(&t).await;
        let logged = tools(&t)
            .await
            .log_changes(Box::new(move |r| sink.lock().unwrap().push(r.clone())));
        for tools in [&plain, &logged] {
            make();
            for name in names {
                let r = tools
                    .call(Access::Full, "delete", &json!({"path": name}).to_string())
                    .await;
                assert!(r.ok, "{r:?}");
                assert_eq!(r.text, format!("지웠습니다: {name}"));
            }
        }
    });
    let records = records.lock().unwrap();
    assert_eq!(records.len(), names.len());
    assert!(records.iter().all(|r| r.lost), "{records:?}");
}

#[test]
fn restore_writes_and_deletes_without_asking() {
    let t = folder();
    block(async {
        // 묻는 정책이어도 사용자가 시킨 되돌리기는 묻지 않는다.
        let a = Asked::new([]);
        let tools = asked_tools(&t, &a).await;
        tools
            .restore("새.txt", to(Some("가\n")), |_| true)
            .await
            .unwrap();
        assert_eq!(text(&t, "새.txt"), "가\n");
        assert_eq!(tools.text("새.txt").await.unwrap().as_deref(), Some("가\n"));
        tools.restore("새.txt", to(None), |_| true).await.unwrap();
        assert!(!t.0.join("w/새.txt").exists());
        assert_eq!(tools.text("새.txt").await.unwrap(), None);
        // 없는 파일을 None으로 되돌리면 Ok다.
        tools.restore("새.txt", to(None), |_| true).await.unwrap();
        assert_eq!(a.count(), 0);
    });
}

#[test]
fn restore_refuses_the_same_paths_as_the_tools() {
    let t = folder();
    #[cfg(unix)]
    std::os::unix::fs::symlink(t.0.join("밖.txt"), t.0.join("w/link")).unwrap();
    block(async {
        let tools = tools(&t).await;
        for p in ["../밖.txt", ".env", ".git/config", ".openmake/config.json"] {
            assert!(
                tools.restore(p, to(Some("x")), |_| true).await.is_err(),
                "{p}"
            );
            assert!(tools.text(p).await.is_err(), "{p}");
        }
        #[cfg(unix)]
        {
            assert!(
                tools
                    .restore("link", to(Some("x")), |_| true)
                    .await
                    .is_err()
            );
            assert!(tools.text("link").await.is_err());
        }
    });
    assert_eq!(
        std::fs::read_to_string(t.0.join("밖.txt")).unwrap(),
        "OUTSIDE"
    );
}

fn to(content: Option<&str>) -> omk_agent::Restored<'_> {
    omk_agent::Restored {
        content,
        mode: None,
        remade: false,
    }
}

/// 계획을 세운 뒤 쓰기 직전까지 바뀐 파일은 덮지도 지우지도 않는다.
#[test]
fn restore_looks_again_right_before_writing() {
    let t = folder();
    std::fs::write(t.0.join("w/a.txt"), "사람이 방금 고침").unwrap();
    block(async {
        let tools = tools(&t).await;
        for content in [Some("앞"), None] {
            let r = tools
                .restore("a.txt", to(content), |now| now == Some("에이전트가 쓴 것"))
                .await;
            assert!(r.unwrap_err().contains("바뀌었습니다"));
            assert_eq!(text(&t, "a.txt"), "사람이 방금 고침");
        }
    });
}

/// 그사이 자리가 바뀌었으면 내용이 같아도 건드리지 않는다.
#[cfg(unix)]
#[test]
fn restore_stops_when_the_place_has_moved() {
    use std::os::unix::fs::symlink;
    for whole_folder in [false, true] {
        for content in [Some("앞\n"), None] {
            let t = folder();
            let w = t.0.join("w");
            for d in ["d", "e"] {
                std::fs::create_dir(w.join(d)).unwrap();
                std::fs::write(w.join(d).join("a.txt"), "뒤\n").unwrap();
            }
            block(async {
                let tools = tools(&t).await;
                assert!(!tools.relinked("d/a.txt").await);
                if whole_folder {
                    std::fs::rename(w.join("d"), w.join("old")).unwrap();
                    symlink("e", w.join("d")).unwrap();
                } else {
                    std::fs::remove_file(w.join("d/a.txt")).unwrap();
                    symlink("../e/a.txt", w.join("d/a.txt")).unwrap();
                }
                assert!(tools.relinked("d/a.txt").await);
                let r = tools
                    .restore("d/a.txt", to(content), |now| now == Some("뒤\n"))
                    .await;
                assert!(r.unwrap_err().contains("바뀌었습니다"));
            });
            assert_eq!(text(&t, "e/a.txt"), "뒤\n");
        }
    }
}

/// 다시 만든 파일을 그 뒤에 좁혔으면 되돌려도 다시 열지 않는다. 실행 권한은 되살린다.
#[cfg(unix)]
#[test]
fn restore_does_not_widen_what_was_narrowed() {
    use std::os::unix::fs::PermissionsExt;
    let t = folder();
    let p = t.0.join("w/a.txt");
    block(async {
        let tools = tools(&t).await;
        for (known, now, want) in [
            (0o644, 0o600, 0o600),
            (0o755, 0o600, 0o700),
            (0o755, 0o644, 0o755),
            (0o664, 0o640, 0o660),
            (0o664, 0o644, 0o664),
            (0o600, 0o644, 0o600),
        ] {
            let _ = std::fs::remove_file(&p);
            std::fs::write(&p, "x").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(now)).unwrap();
            let shape = omk_agent::Restored {
                mode: Some(known),
                remade: true,
                ..to(Some("y"))
            };
            tools.restore("a.txt", shape, |_| true).await.unwrap();
            let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode, text(&t, "a.txt").as_str()), (want, "y"), "{now:o}");
        }
    });
}

/// 지운 파일을 되살릴 때 권한이 넓어지지 않는다.
#[cfg(unix)]
#[test]
fn a_restored_file_is_not_opened_to_others() {
    use std::os::unix::fs::PermissionsExt;
    let t = folder();
    let p = t.0.join("w/a.txt");
    let mode = || std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
    block(async {
        let tools = tools(&t).await;
        for (known, want) in [
            (Some(0o600), 0o600),
            (Some(0o644), 0o644),
            (Some(0o755), 0o755),
            (Some(0o400), 0o400),
            (None, 0o600),
        ] {
            let _ = std::fs::remove_file(&p);
            let shape = omk_agent::Restored {
                mode: known,
                ..to(Some("비밀\n"))
            };
            tools
                .restore("a.txt", shape, |now| now.is_none())
                .await
                .unwrap();
            assert_eq!((mode(), text(&t, "a.txt").as_str()), (want, "비밀\n"));
        }
        // 있던 파일의 권한은 그대로 두고, 지웠다 다시 만든 것만 앞의 것으로 한다.
        let _ = std::fs::remove_file(&p);
        std::fs::write(&p, "x").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        for (remade, want) in [(false, 0o644), (true, 0o600)] {
            let shape = omk_agent::Restored {
                mode: Some(0o600),
                remade,
                ..to(Some("y"))
            };
            tools.restore("a.txt", shape, |_| true).await.unwrap();
            assert_eq!(mode(), want);
        }
    });
}

/// 되살리는 파일은 다 쓴 뒤에야 그 이름으로 보인다 — 도중에 끊겨도 빈 파일이 남지 않는다. 그 사이 다른 것이 생기면 덮지 않는다.
#[test]
fn a_restored_file_appears_whole() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let t = folder();
    let w = t.0.join("w");
    let p = w.join("sub/a.txt");
    let names = || -> Vec<String> {
        let all = std::fs::read_dir(w.join("sub")).unwrap();
        all.map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    };
    let big = "가나다라\n".repeat(60_000);
    block(async {
        let tools = tools(&t).await;
        let stop = Arc::new(AtomicBool::new(false));
        let (done, at) = (Arc::clone(&stop), p.clone());
        let watch = std::thread::spawn(move || {
            let mut sizes = std::collections::BTreeSet::new();
            while !done.load(Ordering::Relaxed) {
                if let Ok(m) = std::fs::metadata(&at) {
                    sizes.insert(m.len());
                }
            }
            sizes
        });
        for _ in 0..20 {
            let _ = std::fs::remove_file(&p);
            tools
                .restore("sub/a.txt", to(Some(&big)), |now| now.is_none())
                .await
                .unwrap();
            // 보는 쪽이 한 번은 보게 한다.
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        stop.store(true, Ordering::Relaxed);
        let seen = watch.join().unwrap();
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), [big.len() as u64]);
        assert_eq!(names(), ["a.txt"]);

        // 견준 바로 뒤에 다른 프로그램이 같은 이름을 만들었다.
        std::fs::remove_file(&p).unwrap();
        let r = tools
            .restore("sub/a.txt", to(Some("앞")), |now| {
                std::fs::write(&p, "남의 글").unwrap();
                now.is_none()
            })
            .await;
        assert!(r.unwrap_err().contains("바뀌었습니다"));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "남의 글");
        assert_eq!(names(), ["a.txt"], "임시 파일이 남았다");
    });
}

/// 폴더 안의 링크나 대소문자가 다른 이름으로 고쳐도 한 파일로 적힌다.
#[cfg(unix)]
#[test]
fn one_file_under_two_names_is_recorded_as_one() {
    use std::sync::{Arc, Mutex};
    let t = folder();
    let w = t.0.join("w");
    std::fs::write(w.join("one.txt"), "1").unwrap();
    std::os::unix::fs::symlink("one.txt", w.join("link.txt")).unwrap();
    let mut names = vec!["one.txt", "link.txt"];
    // 대소문자를 가리지 않는 디스크에서만.
    if w.join("ONE.TXT").exists() {
        names.push("ONE.TXT");
    }
    let seen: Arc<Mutex<Vec<(String, bool)>>> = Arc::default();
    block(async {
        let log = Arc::clone(&seen);
        let tools = tools(&t).await.log_changes(Box::new(move |r| {
            log.lock().unwrap().push((r.path.clone(), r.lost));
        }));
        for name in &names {
            let args = json!({"path": name, "content": format!("{name} 로 고침")});
            let r = tools
                .call(omk_agent::Access::Full, "write", &args.to_string())
                .await;
            assert!(r.ok, "{}", r.text);
        }
        // 링크를 지운 것은 링크의 일이다.
        let r = tools
            .call(omk_agent::Access::Full, "delete", r#"{"path":"link.txt"}"#)
            .await;
        assert!(r.ok, "{}", r.text);
    });
    let mut want = vec![("one.txt".to_owned(), false); names.len()];
    want.push(("link.txt".to_owned(), true));
    assert_eq!(*seen.lock().unwrap(), want);
}
