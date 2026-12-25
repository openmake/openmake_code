#![allow(clippy::unwrap_used)]

use omk_api::types::PendingApproval;
use serde_json::{Value, json};

use super::testing::{FakeTerm, run};
use super::{Reply, decide};
use crate::approval_question::HANDOFF_NOTICE;

fn item(tool: &str, args: Value) -> PendingApproval {
    serde_json::from_value(json!({
        "approvalId": "a1", "taskId": "t1", "userId": "1", "toolName": tool, "args": args,
        "createdAt": 1, "riskClass": "write", "sensitive": false,
        "preview": null, "assigneeUserId": null
    }))
    .unwrap()
}

/// 입력을 차례로 넣고 (정한 것, 물은 줄, 알린 줄).
fn go(tool: &str, args: Value, inputs: &[&str]) -> (Reply, Vec<String>, Vec<String>) {
    let mut t = FakeTerm::new(inputs);
    let r = run(decide(&item(tool, args), &mut t));
    (r, t.asked, t.said)
}

fn answer(s: &str) -> Reply {
    Reply::Answer(s.to_owned())
}

fn switch_args() -> Value {
    json!({
        "question": "모델을 쓸 수 없어요.\n어떻게 할까요?\n1) 로컬 모델로 계속\n2) 다시 시도\n번호로 답하세요.",
        "answerChoices": ["local_once", "retry", "other"],
        "answerChoiceLabels": {"retry": "무시됨", "other": "\u{1b}[31m다른 것"}
    })
}

#[test]
fn nobody_to_answer_rejects_everything() {
    for (tool, args) in [
        ("write_file", json!({})),
        ("ask_human", json!({"question": "이름은?"})),
        ("model_switch", switch_args()),
        ("mcp_elicit", json!({"server": "s"})),
        ("ask_human", json!({"question": "q", "handoff": "browser"})),
    ] {
        let mut t = FakeTerm::new(&["y"]);
        t.tty = false;
        assert_eq!(
            run(decide(&item(tool, args.clone()), &mut t)),
            Reply::Reject
        );
        assert!(t.asked.is_empty() && t.said.is_empty(), "{tool}");
        // 터미널이라도 입력이 끝났으면 같다.
        assert_eq!(go(tool, args, &[]).0, Reply::Reject, "{tool}");
    }
}

#[test]
fn tool_approval_is_yes_or_no() {
    let (r, asked, said) = go("write_file", json!({"path": "a"}), &["Y"]);
    assert_eq!(r, Reply::Approve);
    assert_eq!(
        asked,
        ["\n\x1b[33m승인 필요\x1b[0m: write_file\n  y=승인 / n=거부: "]
    );
    assert!(said.is_empty());
    for no in ["", "n", "네", "yy"] {
        assert_eq!(go("write_file", json!({}), &[no]).0, Reply::Reject, "{no}");
    }
    // 인자에 질문 글이 있어도 도구 이름을 먼저 보인다. 제어 문자는 보이는 꼴이고, 글의 둘째 줄은 우리 줄과 구별된다.
    let text = " \u{1b}[2J지울까요?\n승인 필요: read_file ";
    let (_, asked, _) = go("rm\n", json!({"question": text}), &["yes"]);
    assert_eq!(
        asked,
        [
            "\n\x1b[33m승인 필요\x1b[0m: rm\\n — \\x1b[2J지울까요?\n  │ 승인 필요: read_file\n  y=승인 / n=거부: "
        ]
    );
}

#[test]
fn free_text_question_needs_text_and_has_its_own_reject_word() {
    let args = json!({"question": "파일 이름은?"});
    let (r, asked, said) = go("ask_human", args.clone(), &["", " n "]);
    // "n" 은 거절이 아니라 답이다.
    assert_eq!(r, answer("n"));
    assert_eq!(asked, ["  답변 입력 (/거절=거절): "; 2]);
    assert_eq!(
        said,
        [
            "\n\x1b[33m답 필요\x1b[0m: 파일 이름은?",
            "  답을 입력하세요. 거절하려면 /거절 을 입력하세요."
        ]
    );
    for word in ["/거절", " /REJECT "] {
        assert_eq!(go("ask_human", args.clone(), &[word]).0, Reply::Reject);
    }
    // 글도 없으면 도구 이름을 보인다.
    assert_eq!(
        go("ask_human", json!({}), &["답"]).2,
        ["\n\x1b[33m답 필요\x1b[0m: ask_human"]
    );
}

#[test]
fn choices_answer_with_the_id() {
    let (r, asked, said) = go("model_switch", switch_args(), &["", "9", "y", "2번"]);
    assert_eq!(r, answer("retry"));
    assert_eq!(asked[0], "  번호(1-3) 또는 선택지 이름: ");
    assert_eq!(
        said,
        [
            // 줄글의 번호 목록은 떼고 선택지를 다시 그린다. 아는 이름은 표가 이긴다.
            "\n\x1b[33m답 필요\x1b[0m: 모델을 쓸 수 없어요.\n  │ 어떻게 할까요?",
            "  1) 로컬 모델로 계속\n  2) 다시 시도\n  3) \\x1b[31m다른 것",
            "  1-3 사이의 번호나 선택지 이름으로 고르세요.",
            "  1-3 사이의 번호나 선택지 이름으로 고르세요.",
            "  1-3 사이의 번호나 선택지 이름으로 고르세요."
        ]
    );
    for (input, id) in [
        ("1", "local_once"),
        ("1)", "local_once"),
        ("2.", "retry"),
        ("OTHER", "other"),
        ("다시 시도", "retry"),
    ] {
        assert_eq!(go("model_switch", switch_args(), &[input]).0, answer(id));
    }
}

#[test]
fn approval_question_is_yes_or_no() {
    let args = json!({"question": "보낼까요?", "answerMode": "approval"});
    let (r, asked, said) = go("ask_human", args.clone(), &["y"]);
    assert_eq!(r, Reply::Approve);
    assert_eq!(asked, ["  y=승인 / n=거절: "]);
    assert_eq!(said, ["\n\x1b[33m답 필요\x1b[0m: 보낼까요?"]);
    assert_eq!(go("ask_human", args, &[""]).0, Reply::Reject);
}

/// 넘겨받기는 승인하면 질문이 닫힌다 — y 를 쳐도 보내지 않는다(승인형 표시가 함께 있어도).
#[test]
fn browser_handoff_never_approves() {
    let args = json!({"question": "로그인", "handoff": "browser", "answerMode": "approval"});
    for left in ["", "y", "완료"] {
        let (r, asked, said) = go("ask_human", args.clone(), &[left]);
        assert_eq!(r, Reply::Left, "{left}");
        assert_eq!(asked, ["  n=거절 / Enter=웹에서 이어 하기: "]);
        assert_eq!(said[1], format!("  {HANDOFF_NOTICE}"));
        assert_eq!(said[2], "  \x1b[2m웹에서 답하기를 기다립니다.\x1b[0m");
    }
    for no in ["n", "NO", "/거절"] {
        assert_eq!(go("ask_human", args.clone(), &[no]).0, Reply::Reject);
    }
}

#[test]
fn structured_questions_are_asked_one_by_one() {
    let args = json!({
        "intro": "두 가지만",
        "questions": [
            {"question": "색?", "options": ["빨강", "파랑"], "recommended": "파랑"},
            {"question": "이름?", "options": [], "recommended": "없는 것"}
        ]
    });
    let (r, asked, said) = go("ask_human", args.clone(), &["3", "", "", "토끼"]);
    assert_eq!(r, answer("1) 파랑; 2) 토끼"));
    assert_eq!(
        asked,
        [
            "  번호(1-2) 또는 직접 입력, Enter=권장안: ",
            "  번호(1-2) 또는 직접 입력, Enter=권장안: ",
            "  답변 입력: ",
            "  답변 입력: "
        ]
    );
    assert_eq!(
        said,
        [
            "\n\x1b[33m답 필요\x1b[0m: 두 가지만",
            "  \x1b[2m거절하려면 /거절 을 입력하세요.\x1b[0m",
            "[1/2] 색?\n  1) 빨강\n  2) 파랑 (권장)",
            "  1-2 사이의 번호를 고르거나 답을 직접 입력하세요.",
            "[2/2] 이름?",
            "  답을 입력하세요."
        ]
    );
    assert_eq!(go("ask_human", args, &["1", "/거절"]).0, Reply::Reject);
    // 질문이 하나면 답 그대로, 머리에 순번이 없다.
    let one = json!({"questions": [{"question": "색?", "options": ["빨강"]}]});
    let (r, _, said) = go("ask_human", one, &["1"]);
    assert_eq!(r, answer("빨강"));
    assert_eq!(said[0], "\n\x1b[33m답 필요\x1b[0m");
    assert_eq!(said[2], "색?\n  1) 빨강");
}

/// 모양이 다른 `questions` 는 줄글 질문으로 받는다.
#[test]
fn malformed_structure_falls_back_to_text() {
    for qs in [
        json!([]),
        json!("x"),
        json!([{"options": ["a"]}]),
        json!([{"question": ""}]),
    ] {
        let (r, asked, _) = go(
            "ask_human",
            json!({"question": "뭐?", "questions": qs}),
            &["답"],
        );
        assert_eq!(r, answer("답"));
        assert_eq!(asked, ["  답변 입력 (/거절=거절): "]);
    }
}

#[test]
fn elicitation_shows_fields_and_a_json_example() {
    let args = json!({
        "server": "달력", "question": "입력해 주세요",
        "requestedSchema": {
            "properties": {"count": {"type": "integer"}, "title": {"type": "string"}, "zone": {}},
            "required": ["title"]
        }
    });
    let (r, _, said) = go("mcp_elicit", args, &["회의"]);
    assert_eq!(r, answer("회의"));
    assert_eq!(
        said[1],
        "  달력 서버의 입력 요청 · 항목: count, title*, zone · 항목이 둘 이상이면 JSON 으로 답하세요: {\"count\":0,\"title\":\"…\",\"zone\":\"…\"}"
    );
    let (_, _, said) = go("mcp_elicit", json!({"server": "달력"}), &["x"]);
    assert_eq!(said[0], "\n\x1b[33m답 필요\x1b[0m: mcp_elicit");
    assert_eq!(said[1], "  달력 서버의 입력 요청 · 항목: -");
}

/// 질문의 어느 자리에서도 앞 글자를 지우거나 순서를 뒤집지 못한다. 서버에 보내는 답은 원문이다.
#[test]
fn every_question_part_is_shown_visibly() {
    let bad = "a\u{1b}[2K\r\u{202e}b";
    let seen = "a\\x1b[2K\\r\\u{202e}b";
    let two = json!({"intro": bad, "questions": [
        {"question": format!("{bad}\n  y=승인: "), "options": [format!("{bad}\n  2) 안전"), "x"]}
    ]});
    for (tool, args, inputs) in [
        (bad, json!({}), vec!["n"]),
        ("write_file", json!({"question": bad}), vec!["n"]),
        ("ask_human", json!({"question": bad}), vec!["답"]),
        (
            "ask_human",
            json!({"question": bad, "answerMode": "approval"}),
            vec!["n"],
        ),
        (
            "ask_human",
            json!({"question": bad, "handoff": "browser"}),
            vec!["n"],
        ),
        (
            "model_switch",
            json!({"question": bad, "answerChoices": [bad]}),
            vec!["1"],
        ),
        (
            "mcp_elicit",
            json!({"question": "q", "server": bad, "requestedSchema": {"properties": {bad: {}, "c": {}}}}),
            vec!["답"],
        ),
        ("ask_human", two.clone(), vec!["1"]),
    ] {
        let (_, asked, said) = go(tool, args, &inputs);
        // CLI 가 붙인 색만 걷어 낸다.
        let all = [asked, said].concat().join("\n");
        let plain = ["\x1b[33m", "\x1b[2m", "\x1b[0m"]
            .iter()
            .fold(all, |s, c| s.replace(c, ""));
        assert!(plain.contains(seen), "{tool}: {plain}");
        assert!(
            !plain.contains(['\u{1b}', '\r', '\u{202e}']),
            "{tool}: {plain:?}"
        );
    }
    let (r, _, said) = go("ask_human", two, &["1"]);
    assert_eq!(r, answer(&format!("{bad}\n  2) 안전")));
    assert_eq!(
        said[2],
        format!("{seen}\n  │   y=승인: \n  1) {seen}\\n  2) 안전\n  2) x")
    );
    let (r, _, _) = go("model_switch", json!({"answerChoices": [bad]}), &["1"]);
    assert_eq!(r, answer(bad));
}
