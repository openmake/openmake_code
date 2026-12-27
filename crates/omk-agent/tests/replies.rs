//! 모델 서버의 답을 읽기 — 서버마다 조금씩 다른 꼴과 깨진 꼴.
#![allow(clippy::unwrap_used)]
mod support;

use serde_json::{Value, json};
use support::*;

const A: &str = r#"{"path":"a.txt"}"#;
const B: &str = r#"{"path":"src/b.rs"}"#;
const NEW: &str = r#"{"path":"n.txt","content":"새 글"}"#;

/// 부르기 하나 — `index` 와 `id` 는 있는 것만.
fn one(index: Option<u64>, id: Option<&str>, name: Option<&str>, arguments: &str) -> Value {
    let mut c = json!({"type": "function", "function": {"arguments": arguments}});
    if let Some(i) = index {
        c["index"] = i.into();
    }
    if let Some(id) = id {
        c["id"] = id.into();
    }
    if let Some(name) = name {
        c["function"]["name"] = name.into();
    }
    c
}

/// 조각마다 부르기의 목록을 실은 스트림.
fn streamed(pieces: &[Vec<Value>]) -> Reply {
    let mut events: Vec<Value> = pieces
        .iter()
        .map(|p| delta(json!({"tool_calls": p}), None))
        .collect();
    events.push(delta(json!({}), Some("tool_calls")));
    sse(&events, true, 4096)
}

/// 답 하나로 돌린 뒤 모델에 돌려준 부르기(이름, 인자)와 결과. `id` 가 비거나 겹치지 않고 짝이 맞는지도 본다.
fn ran(first: Reply) -> Vec<(String, String, String)> {
    let (r, _, seen) = go(vec![first, says("끝")], 5, true);
    assert_eq!(r.unwrap().answer, "끝");
    let m = seen[1].1["messages"].as_array().unwrap();
    let calls = m[2]["tool_calls"].as_array().unwrap();
    let results = &m[3..];
    assert_eq!(calls.len(), results.len(), "{m:?}");
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    let mut ids: Vec<String> = calls.iter().map(|c| text(&c["id"])).collect();
    let back: Vec<String> = results.iter().map(|r| text(&r["tool_call_id"])).collect();
    assert_eq!(ids, back);
    ids.sort_unstable();
    ids.dedup();
    assert!(ids.len() == calls.len() && ids.iter().all(|i| !i.is_empty()));
    let f = |c: &Value, k: &str| text(&c["function"][k]);
    let all = calls.iter().zip(results);
    all.map(|(c, r)| (f(c, "name"), f(c, "arguments"), text(&r["content"])))
        .collect()
}

/// 두 부르기를 하나로 합치지 않는다 — 앞의 이름에 뒤의 인자가 붙으면 틀린 도구가 돈다.
#[test]
fn two_calls_are_never_joined() {
    let (x, y) = (Some("x"), Some("y"));
    let (read, write) = (Some("read"), Some("write"));
    let zero = Some(0);
    let whole = |a: Value, b: Value| {
        plain(
            "200 OK",
            &json!({"choices": [{"message": {"content": "", "tool_calls": [a, b]}, "finish_reason": "tool_calls"}]}),
        )
    };
    // 앞의 인자가 비었거나 온전하다.
    for (first, why) in [("", "실행하지 않았습니다"), (A, "판 1.2.3")] {
        let last = |i, id| one(i, id, write, NEW);
        for (n, reply) in [
            streamed(&[vec![one(zero, x, read, first)], vec![last(zero, y)]]),
            streamed(&[vec![one(zero, x, read, first), last(zero, y)]]),
            streamed(&[vec![one(zero, None, read, first)], vec![last(zero, None)]]),
            streamed(&[vec![one(None, None, read, first)], vec![last(None, None)]]),
            streamed(&[vec![one(None, None, read, first), last(None, None)]]),
            streamed(&[vec![one(None, x, read, first)], vec![last(None, x)]]),
            streamed(&[vec![one(zero, x, read, first)], vec![last(Some(1), x)]]),
            whole(one(None, None, read, first), last(None, None)),
            whole(one(None, x, read, first), last(None, x)),
            whole(one(zero, x, read, first), last(zero, x)),
        ]
        .into_iter()
        .enumerate()
        {
            let got = ran(reply);
            assert_eq!(got.len(), 2, "{n} {first:?} {got:?}");
            assert!(
                got[0].0 == "read" && got[0].2.starts_with(why),
                "{n} {got:?}"
            );
            assert_eq!(
                (got[1].0.as_str(), got[1].1.as_str()),
                ("write", NEW),
                "{n}"
            );
        }
    }
    // 이름이 같은 둘.
    for (i, a, b) in [
        (zero, x, y),
        (zero, None, None),
        (None, None, None),
        (None, x, x),
    ] {
        let got = ran(streamed(&[
            vec![one(i, a, read, A)],
            vec![one(i, b, read, B)],
        ]));
        let texts: Vec<_> = got.iter().map(|g| g.2.as_str()).collect();
        assert_eq!(texts, ["판 1.2.3\n", "fn main() {}\n"], "{i:?} {a:?} {b:?}");
    }
}

/// 한 부르기의 조각은 나누지 않는다.
#[test]
fn pieces_of_one_call_stay_together() {
    let (head, tail) = A.split_at(9);
    let (x, read, zero) = (Some("x"), Some("read"), Some(0));
    for (n, pieces) in [
        [one(zero, x, read, head), one(zero, None, None, tail)],
        [one(None, None, read, head), one(None, None, None, tail)],
        [one(None, x, read, head), one(None, x, None, tail)],
        // 조각마다 이름을 다시 적거나 새 `id` 를 준다.
        [one(zero, x, read, head), one(zero, x, read, tail)],
        [one(None, None, read, head), one(None, None, read, tail)],
        [one(zero, x, read, head), one(zero, Some("z"), None, tail)],
        [one(None, x, read, head), one(None, Some("z"), None, tail)],
        // 이름만 먼저 온다.
        [one(zero, x, read, ""), one(zero, x, read, A)],
        // 다 보낸 뒤 이름만 다시 보내거나 통째로 다시 보낸다.
        [one(zero, x, read, A), one(zero, x, read, "")],
        [one(zero, x, read, A), one(zero, x, read, A)],
        [one(None, x, read, A), one(Some(1), x, read, A)],
    ]
    .into_iter()
    .enumerate()
    {
        let got = ran(streamed(&pieces.map(|p| vec![p])));
        let want = ("read".to_owned(), A.to_owned(), "판 1.2.3\n".to_owned());
        assert_eq!(got, [want], "{n}");
    }
    // 번갈아 오는 두 부르기 — `index` 가 겹치지 않으면 섞이지 않는다.
    let (b1, b2) = B.split_at(9);
    let got = ran(streamed(&[
        vec![one(zero, x, read, head)],
        vec![one(Some(1), Some("y"), read, b1)],
        vec![one(zero, None, None, tail), one(Some(1), None, None, b2)],
    ]));
    let args: Vec<_> = got.iter().map(|g| g.1.as_str()).collect();
    assert_eq!(args, [A, B]);
}
