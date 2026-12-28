#![allow(clippy::unwrap_used)]
use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::{Query, SHOWN, pick, search};
use crate::sessions::Store;
use crate::tty::Terminal;

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tmp(tag: &str) -> (Tmp, Store) {
    let d = std::env::temp_dir().join(format!("omk-cli-find-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    for n in [".openmake", "w"] {
        fs::create_dir_all(d.join(n)).unwrap();
    }
    let store = Store::new(&d.join(".openmake"), d.join("w").to_str().unwrap()).unwrap();
    (Tmp(d), store)
}

fn user(n: usize, text: &str) -> Value {
    json!({"type": "user", "n": n, "text": text})
}

fn answer(n: usize, text: &str) -> Value {
    json!({"type": "assistant", "n": n, "text": text, "tool_calls": []})
}

/// 저장하고 닫은 세션.
fn saved(s: &Store, lines: &[Value]) -> String {
    let (id, mut journal) = s.start().unwrap();
    for l in lines {
        journal(&l.to_string()).unwrap();
    }
    id
}

fn found(s: &Store, words: &str) -> Vec<String> {
    let hide = |t: &str| t.replace("sk-test-SYNTH", "[REDACTED]");
    let q = Query::parse(words).unwrap();
    search(s, Some(q), &hide).unwrap().lines(false, None)
}

fn hit(words: &str, text: &str) -> Option<String> {
    let said = [(omk_agent::Speaker::User, text)];
    let q = Query::parse(words)?;
    q.find(said.into_iter(), &str::to_owned)
        .map(|(_, t)| omk_bridge_host::visible::drawn(&t.whole()))
}

#[test]
fn words_that_match_and_words_that_do_not() {
    for (words, text, want) in [
        ("로그인", "로그인을 고쳐줘", true),
        ("로그인을", "로그인", false),
        ("parse_args", "parse_args 함수", true),
        ("Parse_Args", "parse_args", true),
        ("src/main.rs", "src/main.rs 봐줘", true),
        ("main", "src/main.rs", true),
        ("\"로그인 오류\"", "로그인 오류", true),
        ("로그인 오류", "오류 로그인", true),
        ("a", "a", true),
        ("한", "한글", true),
        ("C++", "C++ 코드", true),
        ("node.js", "Node.js", true),
        // 빈칸은 달라도 된다.
        ("띄어 쓰기", "띄어쓰기", true),
        ("띄어쓰기", "띄어 쓰기", true),
        ("띄어쓰기", "띄어\n쓰기", true),
        ("--find", "--find 옵션", true),
        ("(괄호)", "(괄호)", true),
        ("이메일", "e-mail", false),
        ("TODO", "todo", true),
        ("x", "xyz", true),
        ("없는말", "있는 글", false),
        // 하나라도 없으면 맞지 않는다.
        ("로그인 오류", "로그인 성공", false),
        // 따옴표로 감싸면 차례와 빈칸까지 맞아야 한다.
        ("\"로그인 오류\"", "오류 로그인", false),
        ("\"로그인 오류\"", "로그인오류", false),
        ("\"로그인 오류\"", "로그인\n  오류", true),
        ("\"로그인 오류\" 화면", "화면에 로그인 오류", true),
        ("\"12\"", "포트 12", true),
        // 짝이 없거나 글 가운데에 있는 따옴표는 글자다.
        ("\"로그인", "로그인", false),
        ("println!(\"x\")", "println!(\"x\")", true),
        // 정규식이 아니다.
        ("로.인", "로그인", false),
        // 풀어 쓴 한글.
        (
            "한글",
            "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}",
            true,
        ),
        (
            "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}",
            "한글",
            true,
        ),
        // 소문자로 바꾸면 길이가 달라지는 글자.
        ("끝", "İİİİ 끝", true),
    ] {
        assert_eq!(hit(words, text).is_some(), want, "{words} | {text}");
    }
    for words in ["", "  ", "\"\"", "\" \" \"\""] {
        assert!(Query::parse(words).is_none(), "{words:?}");
    }
}

/// 도드라지게 보일 말은 띄어쓰기와 대소문자가 다르게 적힌 그대로다.
#[test]
fn the_word_that_matched_is_told_apart() {
    for (words, text, want) in [
        (
            "찾을것",
            "여기 찾 을것이 있다",
            ["여기 ", "찾 을것", "이 있다"],
        ),
        ("ERROR", "an Error here", ["an ", "Error", " here"]),
        ("끝", "İİ 끝", ["İİ ", "끝", ""]),
        ("처음", "처음과", ["", "처음", "과"]),
        ("\"b c\"", "a b c d", ["a ", "b c", " d"]),
    ] {
        let said = [(omk_agent::Speaker::User, text)];
        let q = Query::parse(words).unwrap();
        let (_, n) = q.find(said.into_iter(), &str::to_owned).unwrap();
        assert_eq!([&*n.before, &*n.word, &*n.after], want, "{words} | {text}");
    }
}

#[test]
fn only_the_text_around_the_match_is_shown() {
    let text = format!("{}İ 여기\n찾 을것{}", "가".repeat(100), "나".repeat(100));
    let shown = hit("찾을것", &text).unwrap();
    let want = format!("…{}İ 여기 찾 을것{}…", "가".repeat(15), "나".repeat(56));
    assert_eq!(shown, want);
    assert_eq!(hit("b", "a\u{1b}[2Kb").unwrap(), "a\\x1b[2Kb");
    // 이어 그리는 그림은 그대로 보이고, 숨은 글자는 드러난다.
    let family = "👨\u{200d}👩";
    assert_eq!(
        hit("b", &format!("{family}b\u{202e}")).unwrap(),
        format!("{family}b\\u{{202e}}")
    );
    // 말이 흩어져 있으면 가장 많이 든 기록을 보인다.
    let said = [
        (omk_agent::Speaker::User, "하나"),
        (omk_agent::Speaker::Model, "둘 셋"),
    ];
    let q = Query::parse("하나 둘 셋").unwrap();
    let (who, text) = q.find(said.into_iter(), &str::to_owned).unwrap();
    let want = (omk_agent::Speaker::Model, "둘 셋".to_owned());
    assert_eq!((who, text.whole()), want);
}

#[test]
fn tool_results_received_text_summaries_and_secrets_are_not_found_or_shown() {
    let (_t, s) = tmp("hidden");
    let call = json!([{"id": "a", "name": "read", "arguments": "{\"path\":\"호출인자\"}"}]);
    let folder = json!({"kind": "folder", "path": "/w"});
    let mut command = folder.clone();
    command["typed"] = json!("/look 친말");
    let lines = [
        json!({"type": "user", "n": 0, "text": "명령본문", "origin": command}),
        json!({"type": "assistant", "n": 1, "text": "살펴봅니다", "tool_calls": call}),
        json!({"type": "tool", "n": 2, "call_id": "a", "content": "도구결과"}),
        // 친 줄을 모르는 받은 글.
        json!({"type": "user", "n": 3, "text": "모르는글", "origin": {"kind": "?"}}),
        json!({"type": "task", "turn": 1, "call_id": "a", "agent": "x", "entry": {"text": "하위글"}}),
        json!({"type": "summary", "before": 2, "text": "요약글"}),
        json!({"type": "todo", "items": [{"state": "doing", "text": "할일글"}]}),
        json!({"type": "link", "provider": "연결이름", "dest": "http://localhost:1"}),
        answer(4, "열쇠는 sk-test-SYNTH 입니다"),
    ];
    let id = saved(&s, &lines);
    let hidden = [
        "명령본문",
        "호출인자",
        "도구결과",
        "모르는글",
        "하위글",
        "요약글",
        "할일글",
        "연결이름",
        "sk-test-SYNTH",
        "SYNTH",
    ];
    for words in hidden {
        let got = found(&s, words).join("\n");
        assert!(got.starts_with("찾은 대화가 없습니다"), "{words}: {got}");
        assert!(got.contains("질문과 답에서만"), "{got}");
    }
    for (words, want) in [
        ("친말", "질문: /look 친말"),
        ("열쇠", "답: 열쇠는 [REDACTED] 입니다"),
        ("살펴", "답: 살펴봅니다"),
    ] {
        let got = found(&s, words);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].starts_with(&id) && got[0].ends_with("턴  /look 친말"));
        assert_eq!(got[1].trim_start(), want);
        assert!(!hidden.iter().any(|h| got.concat().contains(h)), "{got:?}");
    }
    // 첫 질문도 가린다.
    saved(&s, &[user(0, "sk-test-SYNTH 를 넣어줘")]);
    let got = found(&s, "넣어줘").concat();
    assert!(got.contains("턴  [REDACTED] 를") && !got.contains("SYNTH"));
}

#[test]
fn broken_and_open_sessions() {
    let (_t, s) = tmp("broken");
    let id = saved(&s, &[user(0, "로그인 오류"), answer(1, "고쳤습니다")]);
    // 다른 창이 쥐고 있어도, 마지막 줄을 쓰는 중이어도 찾는다.
    let (_loaded, mut journal) = s.resume(&id).unwrap();
    journal("{\"type\":\"user\",\"n\":2,\"te").unwrap();
    fs::write(
        s.dir().join("11111111-2222-4333-8444-555555555555.jsonl"),
        "깨짐 로그인\n",
    )
    .unwrap();
    let got = found(&s, "로그인");
    assert_eq!(got.len(), 3, "{got:?}");
    assert!(got[0].starts_with(&id));
    assert!(got[2].contains("1개는 건너뛰었습니다"), "{}", got[2]);
    let hits = search(&s, None, &str::to_owned).unwrap();
    assert_eq!(
        (hits.other(None), hits.other(Some(&id))),
        (Some(id.as_str()), None)
    );
    assert!(hits.lines(false, Some(&id))[0].ends_with(" (지금)"));
}

/// 정해 둔 답을 하는 터미널.
struct Answers(Vec<String>, Vec<String>);

impl Terminal for Answers {
    fn interactive(&self) -> bool {
        true
    }
    async fn ask(&mut self, _: &str) -> Option<String> {
        (!self.0.is_empty()).then(|| self.0.remove(0))
    }
    fn say(&mut self, line: &str) {
        self.1.push(line.to_owned());
    }
}

fn picked(s: &Store, answers: &[&str]) -> (Result<Option<String>, String>, Vec<String>) {
    let mut term = Answers(
        answers.iter().map(|a| (*a).to_owned()).collect(),
        Vec::new(),
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let got = rt.block_on(pick(&mut term, s, &str::to_owned));
    (got, term.1)
}

#[test]
fn picking_by_number_or_words() {
    let (_t, s) = tmp("pick");
    assert!(picked(&s, &["1"]).0.unwrap_err().contains("없습니다"));
    let old = std::time::SystemTime::UNIX_EPOCH;
    let ids: Vec<String> = (0..=SHOWN as u64)
        .map(|i| {
            let id = saved(&s, &[user(0, &format!("질문 {i}번째"))]);
            // 뒤의 것이 최근 것이다.
            let f = fs::File::options()
                .append(true)
                .open(s.dir().join(format!("{id}.jsonl")))
                .unwrap();
            f.set_modified(old + std::time::Duration::from_secs(i))
                .unwrap();
            id
        })
        .collect();
    let (got, said) = picked(&s, &["1"]);
    assert_eq!(got.unwrap().as_ref(), ids.last());
    assert_eq!(said.len(), SHOWN + 1);
    assert!(said[0].starts_with(" 1  ") && said[SHOWN - 1].starts_with("20  "));
    assert!(said[SHOWN].contains("최근 것 20개만"));
    for (answers, want) in [
        (&["20"][..], Some(1)),
        // 번호가 아닌 것은 찾는 말이다. 맨 처음 것은 목록에 없었다.
        (&["질문 0번", "1"], Some(20)),
        (&["\"질문 0번\"", "1"], Some(0)),
        // 목록에 있는 번호도 따옴표로 감싸면 찾는다.
        (&["\"14\"", "1"], Some(14)),
        // 좁힌 목록에 없는 번호도 찾는 말이다.
        (&["\"14\"", "13번째", "1"], Some(13)),
        // 찾은 것이 없으면 앞의 번호를 그대로 쓴다.
        (&["없는말", "\"\"", "2"], Some(19)),
        (&["", "1"], None),
        (&[], None),
    ] {
        let got = picked(&s, answers).0.unwrap();
        assert_eq!(got, want.map(|i: usize| ids[i].clone()), "{answers:?}");
    }
}
