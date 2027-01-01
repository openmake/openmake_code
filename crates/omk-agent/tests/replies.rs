//! 모델 서버의 답을 읽기 — 서버마다 조금씩 다른 꼴과 깨진 꼴.
#![allow(clippy::unwrap_used)]
mod support;

use std::time::Duration;

use omk_agent::{AgentError, AgentOptions, ChatClient, Conversation, Outcome, Whole, run};
use omk_api::{OpenAiClient, RequestLimits};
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
    // 이름이 같고 앞의 인자가 비었다 — 앞의 것이 뒤의 인자로 돌지 않는다.
    for (n, reply) in [
        streamed(&[vec![one(zero, x, read, "")], vec![one(zero, y, read, B)]]),
        streamed(&[vec![one(None, None, read, ""), one(None, None, read, B)]]),
        whole(one(None, None, read, ""), one(None, None, read, B)),
    ]
    .into_iter()
    .enumerate()
    {
        let got = ran(reply);
        assert_eq!(got.len(), 2, "{n} {got:?}");
        assert!(got[0].2.starts_with("실행하지 않았습니다"), "{n} {got:?}");
        assert_eq!(got[1].2, "fn main() {}\n", "{n}");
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
    // 빈칸만 더 오거나, 반만 온 뒤 새 `id` 로 이어지거나, 빈칸과 열쇠의 차례만 바꿔 다시 보낸다.
    let again = r#"{ "content": "새 글", "path": "n.txt" }"#;
    let write = Some("write");
    for (n, pieces) in [
        [one(zero, x, read, A), one(zero, x, read, "\n")],
        [one(zero, x, read, head), one(zero, Some("z"), read, tail)],
        [one(zero, x, write, NEW), one(zero, x, write, again)],
    ]
    .into_iter()
    .enumerate()
    {
        let got = ran(streamed(&pieces.map(|p| vec![p])));
        assert!(
            got.len() == 1 && !got[0].2.starts_with("실행하지 않았습니다"),
            "{n} {got:?}"
        );
    }
    // 자리가 다르면 `id` 가 같아도 일부러 두 번 부른 것이다.
    let twice = [one(zero, x, read, A), one(Some(1), x, read, A)];
    assert_eq!(ran(streamed(&twice.map(|p| vec![p]))).len(), 2);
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

/// 직접 연결한 서버로 돌린다 — 결과, 서버가 받은 요청의 본문, 작업 폴더의 `n.txt`.
fn direct(replies: Vec<Reply>) -> (Result<Outcome, AgentError>, Vec<Value>, Option<String>) {
    let t = folder();
    let (r, seen) = block(async {
        let (url, seen) = serve(replies).await;
        let limits = RequestLimits {
            timeout: Duration::from_secs(5),
            body_max_bytes: 1 << 20,
        };
        let http = OpenAiClient::direct(&format!("{url}/v1"), None, limits, false).unwrap();
        let opts = AgentOptions {
            model: "m".into(),
            max_steps: 5,
            stream: true,
            context_tokens: 1 << 20,
            ..AgentOptions::default()
        };
        let (tools, mut talk) = (tools(&t).await, Conversation::default());
        let client = ChatClient::new(http);
        let r = run(&client, &tools, &opts, &mut talk, "질문", &mut |_| {}).await;
        let seen = seen.lock().unwrap().iter().map(|s| s.1.clone()).collect();
        (r, seen)
    });
    (r, seen, std::fs::read_to_string(t.0.join("w/n.txt")).ok())
}

fn stream(body: String) -> Reply {
    reply("200 OK", "text/event-stream", body.into_bytes(), 4096)
}

/// 글 하나를 실은 이벤트.
fn event(d: Value, finish: Option<&str>) -> String {
    format!("data: {}\n\n", delta(d, finish))
}

const DONE: &str = "data: [DONE]\n\n";

/// 인자를 글이 아니라 JSON 그대로 주는 서버와, 인자가 없는 도구에 빈 글을 주는 서버.
#[test]
fn arguments_that_are_not_text_are_read() {
    let new = json!({"path": "n.txt", "content": "새 글"});
    for args in [new.clone(), new.to_string().into()] {
        let call =
            json!({"index": 0, "id": "x", "function": {"name": " write ", "arguments": args}});
        let (r, seen, made) = direct(vec![streamed(&[vec![call]]), says("끝")]);
        assert_eq!(r.unwrap().answer, "끝");
        assert_eq!(made.as_deref(), Some("새 글"));
        let sent = &seen[1]["messages"][2]["tool_calls"][0]["function"];
        assert_eq!(sent["name"], "write");
        let sent: Value = serde_json::from_str(sent["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(sent, new);
    }
    for args in [json!(""), json!(null), json!({})] {
        let call = |name: &str| json!({"id": name, "function": {"name": name, "arguments": args}});
        let got = ran(streamed(&[vec![call("list"), call("read")]]));
        assert!(got[0].2.contains("a.txt"), "{got:?}");
        assert!(got[1].2.contains("필수 인자가 없습니다: path"), "{got:?}");
        assert!(got.iter().all(|g| g.1 == "{}"), "{got:?}");
    }
}

/// 다음 요청이 거절되지 않게 — 이름에 쓸 수 없는 글자와 깨진 인자는 돌려보내지 않는다.
#[test]
fn a_broken_call_is_sent_back_in_a_shape_servers_take() {
    let long = "a".repeat(90);
    for (name, args, sent) in [
        (None, A, "unknown"),
        (Some(""), A, "unknown"),
        (Some("functions.read"), A, "functions_read"),
        (Some("읽기 x"), "[1]", "___x"),
        (Some(&long), "{\"path\":\"a", &long[..64]),
    ] {
        let got = ran(streamed(&[vec![one(Some(0), Some("x"), name, args)]]));
        assert_eq!(got[0].0, sent);
        assert_eq!(got[0].1, if args == A { A } else { "{}" });
        assert!(got[0].2.contains("쓸 수 없는 도구"), "{got:?}");
    }
}

/// 글을 조각의 목록으로 주거나 거절하는 글을 따로 주는 서버. 끝의 표시가 조금 다른 서버.
#[test]
fn text_is_not_lost() {
    let parts = json!([{"type": "thinking", "thinking": [{"type": "text", "text": "속"}]}, {"type": "text", "text": "답"}, {"text": "이다"}]);
    let whole = |m: Value| {
        let choice = json!({"message": m, "finish_reason": "stop"});
        plain("200 OK", &json!({"choices": [choice]}))
    };
    let stop = event(json!({}), Some("stop"));
    let said = event(json!({"content": "답이다"}), None);
    for (n, reply) in [
        whole(json!({"content": parts})),
        stream(event(json!({"content": parts}), Some("stop"))),
        whole(json!({"content": null, "refusal": "답이다"})),
        stream(event(json!({"refusal": "답이다"}), Some("stop"))),
        // 마지막 빈 줄이 없음, BOM, `[DONE]` 이 없음.
        stream(format!("{said}{}", stop.trim_end())),
        stream(format!("\u{feff}{said}{stop}{DONE}")),
        stream(format!("{said}{stop}")),
        // `finish_reason` 을 주지 않음 — `[DONE]` 뒤의 빈 줄까지 없기도 하다.
        stream(format!("{said}{DONE}")),
        stream(format!("{said}data: [DONE]\n")),
    ]
    .into_iter()
    .enumerate()
    {
        let (r, _, _) = direct(vec![reply]);
        let r = r.unwrap_or_else(|e| panic!("{n}: {e}"));
        assert_eq!((r.answer.as_str(), r.why_empty), ("답이다", None), "{n}");
    }
}

/// 다 오지 않은 답을 온전한 것으로 넘기지 않는다.
#[test]
fn an_answer_that_did_not_end_is_an_error() {
    let said = event(json!({"content": "반"}), None);
    let half = &A[..9];
    let call = |args: &str| {
        event(
            json!({"tool_calls": [one(Some(0), None, Some("list"), args)]}),
            None,
        )
    };
    for body in [
        said.clone(),
        format!("{said}data: {{\"choices\":[{{\"del"),
        DONE.to_owned(),
        format!("data: {{\"choices\":[],\"usage\":{{\"total_tokens\":3}}}}\n\n{DONE}"),
        format!("{}{DONE}", event(json!({}), None)),
        format!("{}{DONE}", call(half)),
        // 인자가 오기 전에 끝난 것일 수 있다.
        format!("{}{DONE}", call("")),
    ] {
        let (r, seen, _) = direct(vec![stream(body.clone()), says("끝")]);
        assert_eq!(format!("{:?}", r.unwrap_err()), "Api(Cut)", "{body}");
        assert_eq!(seen.len(), 1);
    }
    // OpenMake 는 늘 까닭을 적으므로, 없으면 다 온 것이 아니다.
    let unfinished = sse(&[delta(json!({"content": "반"}), None)], true, 4096);
    let (r, _, _) = go(vec![unfinished], 5, true);
    assert_eq!(format!("{:?}", r.unwrap_err()), "Api(Cut)");
    // 온전한 부르기면 돈다.
    let (r, seen, _) = direct(vec![stream(format!("{}{DONE}", call("{}"))), says("끝")]);
    assert_eq!((r.unwrap().answer.as_str(), seen.len()), ("끝", 2));
}

/// 빈 답이면 까닭을 안다.
#[test]
fn an_empty_answer_says_why() {
    for (d, finish, why) in [
        (json!({"reasoning_content": "생각"}), "stop", Some("생각만")),
        (json!({"reasoning": "생각"}), "length", Some("생각만")),
        (json!({}), "content_filter", Some("걸러")),
        (json!({}), "function_call", Some("function_call")),
        (json!({"content": " \n"}), "stop", None),
        (json!({"content": "답", "reasoning": "생각"}), "stop", None),
    ] {
        let (r, _, _) = direct(vec![stream(event(d.clone(), Some(finish)))]);
        let r = r.unwrap();
        assert_eq!(r.why_empty.is_some(), why.is_some(), "{d}");
        assert!(r.why_empty.unwrap_or("").contains(why.unwrap_or("")), "{d}");
        assert_eq!(r.cut_off, finish == "length");
    }
}

/// 답이 온전한지는 서버가 준 까닭으로만 안다. 한 말 가운데 하나라도 끊겼으면 질문 전체가 그렇다.
#[test]
fn an_answer_is_whole_only_when_the_server_says_so() {
    let says = |text: &str, finish| stream(event(json!({"content": text}), Some(finish)));
    for (finish, want) in [
        ("stop", Whole::Yes),
        ("length", Whole::Cut),
        ("max_tokens", Whole::Cut),
        ("content_filter", Whole::Cut),
        ("tool_calls", Whole::Unknown),
        ("모르는 말", Whole::Unknown),
        // 다른 칸에서는 잘 끝났다는 말이어도 이 칸에서는 두 말뿐이다.
        ("STOP", Whole::Unknown),
        ("end_turn", Whole::Unknown),
    ] {
        let (r, _, _) = direct(vec![says("답", finish)]);
        assert_eq!(r.unwrap().whole, want, "{finish}");
    }
    let (r, _, _) = direct(vec![stream(format!(
        "{}{DONE}",
        event(json!({"content": "답"}), None)
    ))]);
    assert_eq!(r.unwrap().whole, Whole::Unknown);

    for (text, finish, want) in [
        ("먼저 봅니다", "tool_calls", Whole::Yes),
        ("먼저 봅", "length", Whole::Cut),
        ("", "tool_calls", Whole::Yes),
        ("", "length", Whole::Cut),
        ("", "모르는 말", Whole::Unknown),
    ] {
        let mut call = call("c1", "없는__도구", json!({}));
        call["index"] = 0.into();
        let calls = [call];
        let d = json!({"content": text, "tool_calls": calls});
        let (r, _, _) = direct(vec![stream(event(d, Some(finish))), says("끝", "stop")]);
        let r = r.unwrap();
        // 책상이 알리는 잘림은 마지막 말의 것이다.
        assert_eq!((r.whole, r.cut_off), (want, false), "{text} {finish}");
    }
}

/// 까닭을 여럿 주면 가장 믿지 못할 것이 남는다. 책상이 쓰는 까닭은 앞처럼 마지막 것이다.
#[test]
fn the_worst_reason_of_a_stream_wins() {
    let (none, some) = (json!({}), json!({"content": "답"}));
    let (yes, cut, unknown) = (Whole::Yes, Whole::Cut, Whole::Unknown);
    for (events, want) in [
        (vec![(&some, "length"), (&none, "stop")], cut),
        (vec![(&some, "stop"), (&none, "length")], cut),
        (vec![(&some, "length"), (&none, "모르는 말")], cut),
        (vec![(&some, "모르는 말"), (&none, "stop")], unknown),
        (vec![(&some, "stop"), (&none, "stop")], yes),
        (vec![(&some, ""), (&none, "stop")], yes),
        // 끝났다고 한 뒤에 글이 또 왔다.
        (vec![(&some, "stop"), (&some, "stop")], unknown),
    ] {
        let body: String = events
            .iter()
            .map(|(d, finish)| event((*d).clone(), Some(finish)))
            .collect();
        let (r, _, _) = direct(vec![stream(format!("{body}{DONE}"))]);
        let r = r.unwrap();
        let last = events.last().unwrap().1;
        assert_eq!((r.whole, r.cut_off), (want, last == "length"), "{events:?}");
    }
}

/// 다 읽지 못한 것이 있으면 `stop` 이어도 온전하다고 하지 않는다.
#[test]
fn what_was_not_read_is_not_whole() {
    let stop = |d| event(d, Some("stop"));
    let odd =
        json!([{"type": "text", "text": "앞"}, {"type": "새 것"}, {"type": "text", "text": "뒤"}]);
    let said = json!([{"type": "text", "text": "앞"}, {"type": "text", "text": "뒤"}]);
    for (body, want) in [
        (stop(json!({"content": said})), Whole::Yes),
        (stop(json!({"content": odd})), Whole::Unknown),
        (
            format!("{}data: {{\"choices\": [", stop(json!({"content": "답"}))),
            Whole::Unknown,
        ),
    ] {
        let (r, _, _) = direct(vec![stream(body.clone())]);
        assert_eq!(r.unwrap().whole, want, "{body}");
    }
    let number = json!({"choices": [{"message": {"content": "답"}, "finish_reason": 1}]});
    let (r, _, _) = direct(vec![plain("200 OK", &number)]);
    assert_eq!(r.unwrap().whole, Whole::Unknown);
}

/// 읽지 않고 버린 것이 답일 수 있으면 온전하다고 하지 않는다. 책상이 받는 글은 앞과 같다.
#[test]
fn what_was_dropped_unread_is_not_whole() {
    let one = |d: Value| event(d, None);
    let (said, end) = (
        one(json!({"content": "답"})),
        event(json!({}), Some("stop")),
    );
    let more = one(json!({"content": "더"}));
    let (yes, unknown) = (Whole::Yes, Whole::Unknown);
    for (body, want) in [
        (format!("{said}: ping\r\n{end}{DONE}"), yes),
        (format!("{said}{end}{DONE}").replace('\n', "\r\n"), yes),
        (
            format!("{said}event: message\nid: 1\nretry: 5\n{end}{DONE}"),
            yes,
        ),
        (format!("{said}event: x\n{end}{DONE}"), unknown),
        (format!("{said}: ping\r{more}{end}{DONE}"), unknown),
        (
            format!("{said}: ping\r{more}{end}{DONE}").replace("\n\n", "\r\n\n"),
            unknown,
        ),
        (format!("{said}{end}data: [DONE]\r"), unknown),
        (format!("{said}dat: {{}}\n{end}{DONE}"), unknown),
        (format!("{said}{end}{DONE}{more}"), unknown),
        (format!("{said}{end}{DONE}data: {{"), unknown),
        (
            format!("{said}data: {{\"response\": \"더\"}}\n\n{end}{DONE}"),
            unknown,
        ),
        (format!("{said}data: \"더\"\n\n{end}{DONE}"), unknown),
        (
            format!(
                "{said}{}{end}{DONE}",
                one(json!({"artifacts": [{"content": "더"}]}))
            ),
            unknown,
        ),
        (
            format!(
                "{said}data: {{\"choices\": [{{\"delta\": {{\"content\": \"더\", \"content\": \"\"}}}}]}}\n\n{end}{DONE}"
            ),
            unknown,
        ),
    ] {
        let r = direct(vec![stream(body.clone())]).0.unwrap();
        assert_eq!((r.answer.as_str(), r.whole), ("답", want), "{body:?}");
    }
    let choice = json!({"message": {"content": "답"}, "finish_reason": "stop"});
    for (body, want) in [
        (json!({"choices": [choice]}), yes),
        (json!({"choices": [choice, choice]}), unknown),
        (json!({"choices": [choice], "output": "더"}), unknown),
    ] {
        let r = direct(vec![plain("200 OK", &body)]).0.unwrap();
        assert_eq!((r.answer.as_str(), r.whole), ("답", want), "{body}");
    }
    // 풀리지 않는 것은 버리지 않고 실패로 끝낸다 — 깨진 글자를 바꿔 넣지도 않는다.
    for bad in [
        &b"data: {\"choices\"\n\n"[..],
        b"data: {\"choices\": [{\"delta\": {\"content\": \"\xff\"}}]}\n\n",
        b"data:\n\n",
    ] {
        let body = [said.as_bytes(), bad, end.as_bytes()].concat();
        let r = direct(vec![reply("200 OK", "text/event-stream", body, 4096)]).0;
        assert_eq!(format!("{:?}", r.unwrap_err()), "Api(Decode)");
    }
}

/// `finish_reason` 이 잘 끝났다고 해도, 끝에 대한 다른 말이 어긋나면 온전하다고 하지 않는다. 책상이 받는 것은 앞과 같다.
#[test]
fn an_end_that_contradicts_itself_is_not_whole() {
    let (yes, cut, unknown) = (Whole::Yes, Whole::Cut, Whole::Unknown);
    let filter = |on: bool| json!({"hate": {"filtered": on, "severity": "safe"}});
    let beside = |name: &str, v: Value| json!({"filtered": false, name: v});
    for (name, v, want) in [
        ("native_finish_reason", json!("STOP"), yes),
        ("native_finish_reason", json!("end_turn"), yes),
        ("native_finish_reason", json!("MAX_TOKENS"), cut),
        ("native_finish_reason", json!("모르는 말"), unknown),
        // 도구를 불렀다는데 온 것이 없다.
        ("native_finish_reason", json!("tool_use"), unknown),
        ("stop_reason", json!(128_009), unknown),
        ("stop_reason", json!("</s>"), unknown),
        ("stop_reason", json!(""), yes),
        ("stop_reason", json!(null), yes),
        ("stop_reason", json!("max_tokens"), cut),
        ("finish_details", json!({"type": "stop"}), yes),
        (
            "finish_details",
            json!({"type": "stop", "stop": "x"}),
            unknown,
        ),
        (
            "finish_details",
            json!({"type": "stop", "stop_tokens": [7]}),
            unknown,
        ),
        (
            "finish_details",
            json!({"type": "stop", "stop": "", "stop_tokens": []}),
            yes,
        ),
        (
            "finish_details",
            json!({"type": "stop", "stop": {}, "stop_tokens": ""}),
            unknown,
        ),
        (
            "finish_details",
            json!({"type": "stop", "stop": [], "stop_tokens": {}}),
            unknown,
        ),
        ("finish_details", json!({"type": "max_tokens"}), cut),
        ("incomplete_details", json!(null), yes),
        (
            "incomplete_details",
            json!({"reason": "max_output_tokens"}),
            cut,
        ),
        ("content_filter_results", filter(false), yes),
        ("content_filter_results", filter(true), cut),
        // 하나가 괜찮다고 해도 곁의 것을 본다.
        (
            "content_filter_results",
            beside("truncated", json!(true)),
            cut,
        ),
        (
            "content_filter_results",
            json!({"hate": beside("truncated", json!(true))}),
            cut,
        ),
        (
            "content_filter_results",
            beside("모르는 칸", json!(1)),
            unknown,
        ),
        (
            "prompt_filter_results",
            json!([{"content_filter_results": beside("truncated", json!(true))}]),
            cut,
        ),
        ("usage", json!({"total_tokens": 1, "is_byok": false}), yes),
        (
            "usage",
            json!({"total_tokens": 1, "is_byok": "더"}),
            unknown,
        ),
        (
            "prompt_filter_results",
            json!([{"prompt_index": 0, "content_filter_results": filter(true)}]),
            cut,
        ),
        // 판정 없이 번호만 남은 갈래.
        (
            "content_filter_results",
            json!({"hate": {"filtered": null, "prompt_index": 0}}),
            unknown,
        ),
        ("finish_details", json!("stop"), unknown),
        ("truncated", json!(false), yes),
        ("truncated", json!(true), cut),
    ] {
        let mut one = json!({"index": 0, "delta": {"content": "답"}, "finish_reason": "stop"});
        one[name] = v.clone();
        let stop = event(json!({}), Some("stop"));
        let mut bodies = vec![stream(format!(
            "data: {}\n\n{DONE}",
            json!({"choices": [one.clone()]})
        ))];
        // 글이 없는 조각과, 선택지가 없는 조각에 따로 실려도.
        one["delta"] = json!({});
        let said = event(json!({"content": "답"}), None);
        for apart in [
            json!({"choices": [one.clone()]}),
            json!({"choices": [], name: v}),
        ] {
            bodies.push(stream(format!("{said}data: {apart}\n\n{stop}{DONE}")));
        }
        one["message"] = json!({"content": "답"});
        one["delta"] = json!(null);
        bodies.push(plain("200 OK", &json!({"choices": [one]})));
        for (n, body) in bodies.into_iter().enumerate() {
            let r = direct(vec![body]).0.unwrap();
            let got = (r.answer.as_str(), r.whole, r.cut_off);
            assert_eq!(got, ("답", want, false), "{name} {v} {n}");
        }
    }
    let refused = json!({"content": "답", "refusal": "못 한다"});
    let choice = json!({"message": refused, "finish_reason": "stop"});
    for body in [
        stream(event(refused.clone(), Some("stop"))),
        plain("200 OK", &json!({"choices": [choice]})),
    ] {
        let r = direct(vec![body]).0.unwrap();
        assert_eq!((r.answer.as_str(), r.whole), ("답못 한다", unknown));
    }
}

/// 서버의 본보기 응답 하나 — `.sse` 는 스트림, `.json` 은 한 번에 온 것이다.
fn sample(kind: &str, body: String) -> Reply {
    match kind {
        "sse" => stream(body),
        _ => reply("200 OK", "application/json", body.into_bytes(), 4096),
    }
}

/// `fixtures/providers` 아래의 본보기 — 이름, 꼴, 본문.
fn samples(under: &str) -> Vec<(String, String, String)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/providers");
    let files = std::fs::read_dir(dir.join(under)).unwrap();
    let files = files.filter_map(|f| {
        let f = f.unwrap();
        let name = f.file_name().into_string().unwrap();
        let kind = name.rsplit_once('.')?.1.to_owned();
        ["sse", "json"].contains(&kind.as_str()).then(|| {
            let body = std::fs::read_to_string(f.path()).unwrap();
            (name, kind, body)
        })
    });
    files.collect()
}

/// 서버마다의 꼴(`fixtures/providers`)은 온전하다. 모르는 칸이 하나 더 오면, 비었어도 온전하다고 하지 않는다.
#[test]
fn the_shape_of_each_server_is_whole() {
    let files = samples("");
    assert_eq!(files.len(), 17);
    let mut own = 0;
    for (file, kind, body) in files {
        let more = body.replacen('{', "{\"more\": null, ", 1);
        for (body, want) in [(body.clone(), Whole::Yes), (more, Whole::Unknown)] {
            let r = direct(vec![sample(&kind, body), says("끝")]).0.unwrap();
            assert_eq!((r.answer.is_empty(), r.whole), (false, want), "{file}");
        }
        // 우리 서버의 것은 우리 서버로 붙어서도 본다.
        if file.starts_with("openmake-") {
            let r = go(vec![sample(&kind, body), says("끝")], 5, true)
                .0
                .unwrap();
            assert_eq!(
                (r.answer.is_empty(), r.whole),
                (false, Whole::Yes),
                "{file}"
            );
            own += 1;
        }
    }
    assert_eq!(own, 3);
}

/// 도중에 끊긴 본보기(`fixtures/providers/cut`)는 온전하다고 하지 않는다.
#[test]
fn the_shape_of_a_broken_end_is_not_whole() {
    let files = samples("cut");
    assert_eq!(files.len(), 4);
    for (file, kind, body) in files {
        let r = direct(vec![sample(&kind, body)]).0;
        let whole = r.ok().map(|r| r.whole);
        let want = match file.as_str() {
            f if f.contains("error") => None,
            f if f.contains("stop") => Some(Whole::Unknown),
            _ => Some(Whole::Cut),
        };
        assert_eq!(whole, want, "{file}");
    }
}

/// 책상은 `index` 없는 조각을 짐작해 잇는다. 그 짐작에 묻혀 사라진 것이 있으면 온전하지 않다.
#[test]
fn a_call_the_desk_joined_by_guess_is_not_whole() {
    let x = "{\"x\":1}";
    let f = |index, id, name, arguments| one(index, id, name, arguments);
    for (pieces, want) in [
        (vec![f(Some(0), Some("a"), Some("f"), x)], Whole::Yes),
        (
            vec![
                f(Some(0), Some("a"), Some("f"), "{\"x\""),
                f(Some(0), None, None, ":1}"),
            ],
            Whole::Yes,
        ),
        // 두 부르기가 하나로 합쳐진다.
        (
            vec![
                f(None, Some("a"), Some("f"), ""),
                f(None, Some("b"), None, x),
            ],
            Whole::Unknown,
        ),
        (
            vec![
                f(Some(0), Some("a"), Some("f"), ""),
                f(Some(0), Some("b"), None, x),
            ],
            Whole::Unknown,
        ),
        (
            vec![
                f(Some(0), Some("a"), Some("f"), ""),
                f(Some(1), Some("b"), None, x),
            ],
            Whole::Unknown,
        ),
        (
            vec![
                f(Some(0), Some("a"), Some("f"), ""),
                f(Some(0), None, Some("g"), x),
            ],
            Whole::Unknown,
        ),
        (vec![f(None, Some("a"), Some("f"), x)], Whole::Unknown),
    ] {
        // 한 조각에 함께 오든 나뉘어 오든 같다.
        let together = event(
            json!({"content": "앞", "tool_calls": pieces}),
            Some("tool_calls"),
        );
        let apart: String = pieces
            .iter()
            .map(|p| event(json!({"tool_calls": [p]}), None))
            .collect();
        let apart = format!("{apart}{}", event(json!({}), Some("tool_calls")));
        for body in [together, apart] {
            let r = direct(vec![stream(body), says("끝")]).0.unwrap();
            assert_eq!((r.answer.as_str(), r.whole), ("끝", want), "{pieces:?}");
        }
    }
}

/// 갖출 것이 빠진 부르기는 뒤에서 지어 채운다. 그 말은 온전하지 않고, 뒤의 답이 정상으로 끝나도 그렇다. 책상이 받는 것은 앞과 같다.
#[test]
fn a_call_that_was_filled_in_is_not_whole() {
    let (yes, unknown) = (Whole::Yes, Whole::Unknown);
    let good =
        json!({"id": "c", "type": "function", "function": {"name": "f", "arguments": "{\"x\":1}"}});
    let but = |at: &str, v: Value| {
        let mut c = good.clone();
        *c.pointer_mut(at).unwrap() = v;
        c
    };
    for (calls, want) in [
        (json!([good]), yes),
        (json!([good, but("/id", json!("d"))]), yes),
        (json!([but("/type", json!(null))]), yes),
        // 비었다고 분명히 적은 것.
        (json!([but("/function/arguments", json!("{}"))]), yes),
        // 인자를 글이 아니라 JSON 으로 주는 것은 책상만 읽는다.
        (
            json!([but("/function/arguments", json!({"x": 1}))]),
            unknown,
        ),
        (json!([but("/type", json!(""))]), unknown),
        // 이름
        (
            json!([{"id": "c", "function": {"arguments": "{\"x\":1}"}}]),
            unknown,
        ),
        (json!([but("/function/name", json!(null))]), unknown),
        (json!([but("/function/name", json!(" "))]), unknown),
        // 인자
        (json!([{"id": "c", "function": {"name": "f"}}]), unknown),
        (json!([but("/function/arguments", json!(null))]), unknown),
        (json!([but("/function/arguments", json!(""))]), unknown),
        (json!([but("/function/arguments", json!("[1]"))]), unknown),
        // `id`
        (json!([but("/id", json!(null))]), unknown),
        (json!([but("/id", json!(""))]), unknown),
        (json!([good, but("/function/name", json!("g"))]), unknown),
        // 부르기가 아닌 것
        (json!([null]), unknown),
        (json!([good, null]), unknown),
        (json!([{"id": "c", "function": null}]), unknown),
    ] {
        let said = json!({"content": "앞", "tool_calls": calls});
        let choice = json!({"message": said, "finish_reason": "tool_calls"});
        // 스트림의 부르기에는 자리가 있어야 한다.
        let mut said = said.clone();
        let each = said["tool_calls"].as_array_mut().unwrap().iter_mut();
        for (i, c) in each.enumerate().filter(|(_, c)| c.is_object()) {
            c["index"] = i.into();
        }
        for first in [
            stream(event(said.clone(), Some("tool_calls"))),
            plain("200 OK", &json!({"choices": [choice]})),
        ] {
            let r = direct(vec![first, says("끝")]).0.unwrap();
            assert_eq!((r.answer.as_str(), r.whole), ("끝", want), "{calls}");
        }
    }
}

/// 글을 싣는 칸도 부르기도 오지 않은 답은 온전하지 않다. 비었다고 적은 것은 온 것이다.
#[test]
fn an_answer_that_never_came_is_not_whole() {
    for (said, want) in [
        (json!({"content": ""}), Whole::Yes),
        (json!({"content": null}), Whole::Unknown),
        (json!({"role": "assistant"}), Whole::Unknown),
        (json!({"reasoning": "생각"}), Whole::Unknown),
    ] {
        let choice = json!({"message": said, "finish_reason": "stop"});
        for body in [
            stream(event(said.clone(), Some("stop"))),
            plain("200 OK", &json!({"choices": [choice]})),
        ] {
            let r = direct(vec![body]).0.unwrap();
            assert_eq!((r.answer.as_str(), r.whole), ("", want), "{said}");
        }
    }
}

/// 다른 칸은 `finish_reason` 을 대신하지 못하고, 다른 칸이 끝났다고 한 뒤에 글이 또 오면 그 끝을 믿지 않는다.
#[test]
fn another_reason_does_not_stand_in_for_the_first() {
    let native = |d: Value| {
        let one = json!({"index": 0, "delta": d, "native_finish_reason": "stop"});
        format!("data: {}\n\n", json!({"choices": [one]}))
    };
    let end = event(json!({}), Some("stop"));
    let more = event(json!({"content": "더"}), None);
    let first = native(json!({"content": "답"}));
    for (body, text, want) in [
        (format!("{first}{DONE}"), "답", Whole::Unknown),
        (format!("{first}{end}{DONE}"), "답", Whole::Yes),
        (format!("{first}{more}{end}{DONE}"), "답더", Whole::Unknown),
    ] {
        let r = direct(vec![stream(body.clone())]).0.unwrap();
        assert_eq!((r.answer.as_str(), r.whole), (text, want), "{body}");
    }
}

/// OpenMake 서버는 잘린 인자를 `{}` 로 바꿔 준다 — 빈 인자의 부르기는 온전한지 모른다. 직접 연결한 서버의 것은 온 그대로다.
#[test]
fn empty_arguments_from_openmake_are_not_known_to_be_whole() {
    for (args, own, straight) in [
        (json!({}), Whole::Unknown, Whole::Yes),
        (json!({"a": 1}), Whole::Yes, Whole::Yes),
    ] {
        let replies = || vec![asks(&[call("c1", "없는__도구", args.clone())]), says("끝")];
        assert_eq!(go(replies(), 5, false).0.unwrap().whole, own, "{args}");
        assert_eq!(direct(replies()).0.unwrap().whole, straight, "{args}");
    }
}

/// 꼭 주어야 하는 칸이 없는 도구는 `{}` 로 부르는 것이 정상이다. OpenMake 서버여도 온전하다.
#[test]
fn a_tool_that_needs_nothing_may_be_called_with_nothing() {
    let tool = |name: &str, required: Value| {
        let given = json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": required});
        json!({"type": "function", "function": {"name": name, "parameters": given}})
    };
    let tools = [tool("list", json!([])), tool("read", json!(["path"]))];
    for (name, want) in [
        ("list", Whole::Yes),
        ("read", Whole::Unknown),
        ("other", Whole::Unknown),
    ] {
        let calls = json!([{"index": 0, "id": "c", "type": "function", "function": {"name": name, "arguments": "{}"}}]);
        let streamed = event(json!({"tool_calls": calls}), Some("tool_calls"));
        let message = json!({"content": null, "tool_calls": calls});
        let whole = json!({"choices": [{"message": message, "finish_reason": "tool_calls"}]});
        for body in [stream(streamed), plain("200 OK", &whole)] {
            let got = block(async {
                let (url, _seen) = serve(vec![body]).await;
                let tally = omk_agent::Tally::default();
                let asked = [omk_agent::Message::User("질문".into())];
                chat(&url, 1 << 20)
                    .complete("m", &asked, &tools, true, &mut |_| {}, &tally)
                    .await
            });
            assert_eq!(got.unwrap().whole, want, "{name}");
        }
    }
}

/// 오류의 까닭을 어디에 적었든 사용자가 본다.
#[test]
fn the_reason_of_an_error_is_kept() {
    let why = "model is loading";
    for body in [
        json!({"error": {"message": why, "code": 503}}),
        json!({"error": why}),
        json!({"object": "error", "message": why, "code": 40303}),
        json!({"detail": why}),
    ] {
        let half = event(json!({"content": "반"}), None);
        for (status, reply) in [
            (400, plain("400 Bad Request", &body)),
            (503, plain("503 Service Unavailable", &body)),
            (200, plain("200 OK", &body)),
            (200, stream(format!("{half}event: error\ndata: {body}\n\n"))),
        ] {
            let (r, _, _) = direct(vec![reply]);
            let Err(AgentError::Api(e)) = r else {
                panic!("{body}")
            };
            let said = e.server().and_then(|s| s.server_message());
            assert_eq!((e.status(), said), (Some(status), Some(why)), "{body}");
        }
    }
}
