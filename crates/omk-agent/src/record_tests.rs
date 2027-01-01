//! 망가진 세션 파일을 읽어도 지켜야 하는 것 — 씨앗을 정한 임의의 대화와 임의의 망가뜨림으로.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use serde_json::json;

use crate::chat::{Message, ToolCall, Whole};
use crate::conversation::Conversation;
use crate::received::{Place, Received, Withdrawn};
use crate::record::{Chain, Header, Loaded, end, load};

const HEAD: &str = r#"{"type":"session","version":1,"id":"i","folder":"/w","created":"t"}"#;
/// 받은 글에만 있는 말.
const MARK: &str = "받은표식";

struct Pick(u64);

impl Pick {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n.max(1) as u64).unwrap()
    }
}

fn received(typed: bool) -> Option<Received> {
    Some(Received {
        place: Place::Folder("/gone".into()),
        typed: typed.then(|| "/x".into()),
    })
}

/// 지금 코드가 쓰는 그대로의 세션 파일(머리 다음 줄부터).
fn written(p: &mut Pick) -> Vec<Vec<u8>> {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let to = Arc::clone(&lines);
    let mut c = Conversation::default();
    c.save_to(
        "i",
        Box::new(move |l| {
            to.lock().unwrap().push(l.as_bytes().to_vec());
            Ok(())
        }),
    );
    c.set_link("l", "http://127.0.0.1/v1");
    let mut mixed = false;
    for q in 0..1 + p.below(4) {
        let command = p.below(3) == 0;
        mixed |= command;
        c.set_received(if command { received(true) } else { None });
        let text = if command {
            MARK
        } else {
            "질문 \",\\\"origin\\\":"
        };
        c.push_question(&format!("{text} {q}"), "m", str::to_owned);
        for turn in 0..p.below(3) {
            // 같은 id 를 다시 쓰는 서버도 있다.
            let ids: Vec<String> = (0..1 + p.below(3)).map(|i| format!("c{i}")).collect();
            c.push(Message::Assistant {
                text: String::new(),
                tool_calls: ids
                    .iter()
                    .map(|id| ToolCall {
                        id: id.clone(),
                        name: "read".into(),
                        arguments: "{}".into(),
                    })
                    .collect(),
            });
            for id in ids {
                let skill = p.below(4) == 0;
                mixed |= skill;
                let content = format!("{} {turn}", if skill { MARK } else { "결과" }.repeat(40));
                let from = if skill { received(false) } else { None };
                c.push_from(
                    Message::Tool {
                        call_id: id,
                        content,
                    },
                    from,
                );
            }
        }
        c.push(Message::Assistant {
            text: format!("답 {q}"),
            tool_calls: Vec::new(),
        });
        match p.below(4) {
            0 => drop(c.trim(c.len())),
            // 앞의 받은 글을 모두 본 요약.
            1 => c.summarize(c.len(), format!("요약 {}", if mixed { MARK } else { "" })),
            _ => {}
        }
    }
    drop(c);
    Arc::into_inner(lines).unwrap().into_inner().unwrap()
}

/// 줄 하나를 망가뜨린다.
fn damage(p: &mut Pick, lines: &mut Vec<Vec<u8>>) {
    let at = p.below(lines.len());
    match p.below(6) {
        0 => {
            let mid = p.below(lines[at].len());
            lines[at].insert(mid, 0xff);
        }
        1 => {
            let last = lines.last_mut().unwrap();
            let cut = p.below(last.len());
            last.truncate(cut);
        }
        2 if lines.len() > 1 => drop(lines.remove(at)),
        3 => {
            let twice = lines[at].clone();
            lines.insert(at, twice);
        }
        4 if at + 1 < lines.len() => {
            let next = lines.remove(at + 1);
            lines[at].extend(next);
        }
        _ => lines.insert(at, vec![0; 64]),
    }
}

fn file(lines: &[Vec<u8>]) -> Vec<u8> {
    let mut all = HEAD.as_bytes().to_vec();
    for l in lines {
        all.push(b'\n');
        all.extend(l);
    }
    all.push(b'\n');
    all
}

fn shown(lines: &[Vec<u8>]) -> String {
    String::from_utf8_lossy(&file(lines)).into_owned()
}

/// 역할의 차례와 부르기·결과의 짝을 엄하게 보는 서버라면 거절할 까닭.
fn refused(messages: &[Message]) -> Option<String> {
    let mut open: Vec<&str> = Vec::new();
    let mut before = "system";
    for (i, m) in messages.iter().enumerate().skip(1) {
        let role = match m {
            Message::System(_) => "system",
            Message::User(_) => "user",
            Message::Assistant { .. } => "assistant",
            Message::Tool { .. } => "tool",
        };
        if let Message::Tool { call_id, .. } = m {
            let Some(at) = open.iter().position(|id| id == call_id) else {
                return Some(format!("{i}: 짝 없는 결과"));
            };
            open.remove(at);
        } else if !open.is_empty() {
            return Some(format!("{i}: 답 없는 부르기"));
        } else if role == before || (role == "assistant" && before == "system") {
            return Some(format!("{i}: {before} 다음에 {role}"));
        }
        if let Message::Assistant { tool_calls, .. } = m {
            open = tool_calls.iter().map(|c| c.id.as_str()).collect();
        }
        before = role;
    }
    (!open.is_empty()).then(|| "끝: 답 없는 부르기".to_owned())
}

fn has_mark(c: &Conversation) -> bool {
    format!("{:?}", c.messages()).contains(MARK)
}

#[test]
fn a_damaged_file_never_breaks_the_request_or_brings_back_withdrawn_text() {
    let mut p = Pick(0x5eed_0b5e_55ed_1227);
    let (mut told, mut dropped) = (0, 0);
    for round in 0..4000 {
        let mut lines = written(&mut p);
        let whole = load(&file(&lines)).unwrap();
        assert_eq!(whole.notices, [""; 0], "{round}");
        assert_eq!(refused(&whole.conversation.messages()), None, "{round}");
        let kept = whole.conversation.history().count();

        for _ in 0..1 + p.below(2) {
            damage(&mut p, &mut lines);
        }
        let Loaded {
            conversation: mut c,
            notices,
            ..
        } = load(&file(&lines)).unwrap();
        // 말없이 사라지지 않는다.
        if c.history().count() < kept {
            // 맨 끝의 줄이 통째로 없어진 것은 알 길이 없다.
            let full = lines.last().is_some_and(|l| l.is_empty());
            let tail = c.history().count() == c.len();
            assert!(
                !notices.is_empty() || full || tail,
                "{round}\n{}",
                shown(&lines)
            );
            told += 1;
        }
        assert_eq!(refused(&c.messages()), None, "{round}\n{}", shown(&lines));
        dropped += usize::from(c.withdraw(|_| false).summary);
        assert!(!has_mark(&c), "{round}\n{}", shown(&lines));
        assert_eq!(refused(&c.messages()), None, "{round}\n{}", shown(&lines));

        // 이어 쓴 것도 다시 열면 같다.
        let more = Arc::new(Mutex::new(Vec::new()));
        let to = Arc::clone(&more);
        c.save_to(
            "i",
            Box::new(move |l| {
                to.lock().unwrap().push(l.as_bytes().to_vec());
                Ok(())
            }),
        );
        c.push_question("이어서", "m", str::to_owned);
        let summed = p.below(2) == 0;
        if summed {
            c.summarize(c.len() - 1, "새 요약".into());
        }
        lines.extend(more.lock().unwrap().iter().cloned());
        let mut again = load(&file(&lines)).unwrap().conversation;
        // 잃은 것을 모른 채 만든 새 요약은 다시 버리지 않는다.
        let gone = again.withdraw(|_| false);
        assert!(!(summed && gone.summary), "{round}\n{}", shown(&lines));
        assert_eq!(again.messages(), c.messages(), "{round}\n{}", shown(&lines));
    }
    assert!(told > 500 && dropped > 500, "{told} {dropped}");
}

fn opened(lines: &[&str]) -> Loaded {
    let lines: Vec<Vec<u8>> = lines.iter().map(|l| l.as_bytes().to_vec()).collect();
    load(&file(&lines)).unwrap()
}

const Q0: &str = r#"{"type":"user","n":0,"text":"하나"}"#;
const A1: &str = r#"{"type":"assistant","n":1,"text":"답","tool_calls":[]}"#;

/// 잃은 줄이 받은 글이었는지는 알 수 없다 — 지금 모두 허락했어도 그것까지 본 요약은 쓰지 않는다.
#[test]
fn a_summary_that_saw_a_lost_line_is_dropped() {
    let last = r#"{"type":"assistant","n":2,"text":"답2","tool_calls":[]}"#;
    let gone = |broken: &str, summary: &str| {
        let mut c = opened(&[Q0, broken, last, summary]).conversation;
        c.withdraw(|_| true)
    };
    let dropped = Withdrawn {
        count: 0,
        summary: true,
    };
    let kept = Withdrawn::default();
    let half = r#"{"n":1,"origin":{"kind":"folder","path":"/w"},"te"#;
    let saw = r#"{"type":"summary","before":3,"text":"요약"}"#;
    let knew = r#"{"type":"summary","before":3,"text":"요약","without":[1]}"#;
    let front = r#"{"type":"summary","before":1,"text":"요약"}"#;
    assert_eq!(gone(half, saw), dropped);
    assert_eq!(gone(half, knew), kept);
    assert_eq!(gone(half, front), kept);
    assert_eq!(gone(A1, saw), kept);
    // 쓰다 끊긴 줄의 자리를 다음 기록이 다시 썼으면 잃은 것이 아니다.
    let mut c = opened(&[Q0, half, A1, last, saw]).conversation;
    assert_eq!(c.withdraw(|_| true), kept);
}

#[test]
fn a_result_nobody_asked_for_is_told() {
    let stray = r#"{"type":"tool","n":2,"call_id":"z","content":"결과"}"#;
    let got = opened(&[Q0, A1, stray]);
    assert_eq!(got.notices.len(), 1);
    assert!(
        got.notices[0].contains("도구 결과 1개"),
        "{:?}",
        got.notices
    );
    assert_eq!(got.conversation.messages().len(), 3);
    // 다음 질문 뒤에 온 결과도 짝이 없다.
    let asked = r#"{"type":"assistant","n":1,"text":"","tool_calls":[{"id":"z","name":"read","arguments":"{}"}]}"#;
    let next = r#"{"type":"user","n":2,"text":"둘"}"#;
    assert!(opened(&[Q0, asked, stray]).notices.is_empty());
    let late = stray.replace(":2,", ":3,");
    assert_eq!(opened(&[Q0, asked, next, &late]).notices, got.notices);
}

/// 하위 에이전트의 호출은 맡긴 호출 바로 뒤에 온다. 결과가 없는 호출은 멈춘 것이다. 모델에 보낼 것에는 더하지 않는다.
#[test]
fn what_was_done_is_told_in_order() {
    use crate::conversation::Told;
    let call = |id: &str, name: &str| json!({"id": id, "name": name, "arguments": "{}"});
    let task = |entry: serde_json::Value| json!({"type": "task", "turn": 1, "call_id": "t", "agent": "a", "entry": entry});
    let head = Header {
        id: "i".into(),
        folder: "/w".into(),
        created: "2026-12-29T00:00:00Z".into(),
    };
    let lines = [
        json!({"type": "user", "n": 0, "text": "하나"}),
        json!({"type": "assistant", "n": 1, "text": "맡긴다", "tool_calls": [call("t", "task"), call("c", "read")]}),
        task(json!({"type": "user", "n": 0, "text": "하위의 질문"})),
        task(
            json!({"type": "assistant", "n": 1, "text": "하위의 말", "tool_calls": [call("c", "list")]}),
        ),
        task(json!({"type": "tool", "n": 2, "call_id": "c", "content": "안"})),
        json!({"type": "tool", "n": 2, "call_id": "t", "content": "맡긴 결과"}),
        json!({"type": "tool", "n": 3, "call_id": "c", "content": "밖"}),
        json!({"type": "user", "n": 4, "text": "둘"}),
        json!({"type": "assistant", "n": 5, "text": "", "tool_calls": [call("c", "exec")]}),
    ];
    let mut bytes = head.line();
    for l in &lines {
        bytes.push_str(&format!("\n{l}"));
    }
    let loaded = load(bytes.as_bytes()).unwrap();
    assert!(loaded.notices.is_empty());
    let told: Vec<String> = loaded
        .conversation
        .told()
        .iter()
        .map(|t| match t {
            Told::Said(_, text) | Told::Asked { typed: text, .. } => (*text).to_owned(),
            Told::Called(c) => format!("{} {} {} {:?}", c.question, c.inner, c.call.name, c.result),
        })
        .collect();
    assert_eq!(
        told,
        [
            "하나",
            "맡긴다",
            "1 false task Some(\"맡긴 결과\")",
            "1 true list Some(\"안\")",
            "1 false read Some(\"밖\")",
            "둘",
            "2 false exec None",
        ]
    );
    // 첫 줄은 시스템 프롬프트다.
    let sent = format!("{:?}", &loaded.conversation.messages()[1..]);
    assert!(!sent.contains("list") && !sent.contains("하위의"), "{sent}");
}

/// 어떻게 끝났는지는 적은 대로 다시 읽고, 적지 않은 옛 줄과 모르는 말은 모른다고 한다.
#[test]
fn how_things_ended_is_read_back() {
    use crate::conversation::{Finish, How, Settled, Told};
    let lines = Arc::new(Mutex::new(vec![HEAD.to_owned()]));
    let to = Arc::clone(&lines);
    let mut c = Conversation::default();
    c.save_to(
        "i",
        Box::new(move |l| {
            to.lock().unwrap().push(l.to_owned());
            Ok(())
        }),
    );
    let settled = Settled {
        how: How::Denied,
        ms: Some(12),
        path: Some("dir/a".into()),
    };
    let call = |id: &str| Message::Assistant {
        text: String::new(),
        tool_calls: vec![ToolCall {
            id: id.into(),
            name: "edit".into(),
            arguments: "{}".into(),
        }],
    };
    let result = Message::Tool {
        call_id: "a".into(),
        content: "결과".into(),
    };
    c.push_question("하나", "모델 KEY", |t| t.replace("KEY", "***"));
    let mut ending = c.ending();
    c.push(call("a"));
    c.push_result(result.clone(), None, settled.clone());
    ending.set(Finish::Done(Whole::Yes), &c);
    drop(ending);
    c.push_question("둘", "m2", str::to_owned);
    // 도는 중에 버려졌다.
    let ending = c.ending();
    c.push(call("b"));
    drop(ending);
    drop(c);

    let read = |lines: &[String]| load(lines.join("\n").as_bytes()).unwrap();
    let ends = |c: &Conversation| -> Vec<_> {
        let of = |t: Told<'_>| match t {
            Told::Called(c) => Some((c.settled, c.finish)),
            Told::Said(..) | Told::Asked { .. } => None,
        };
        c.told().into_iter().filter_map(of).collect()
    };
    let lines = lines.lock().unwrap().clone();
    let l = read(&lines);
    assert!(l.notices.is_empty(), "{:?}", l.notices);
    assert_eq!(
        ends(&l.conversation),
        [
            (Some(settled), Some(Finish::Done(Whole::Yes))),
            (None, Some(Finish::Stopped))
        ]
    );
    assert_eq!(l.conversation.last_model(), Some("m2"));
    assert_eq!(l.conversation.last_finish(), Some(Finish::Stopped));
    // 첫 질문까지만 있으면 그 모델이고, 가린 채로 적혀 있다.
    let first = read(&lines[..2]).conversation;
    assert_eq!(
        (first.last_model(), first.last_finish()),
        (Some("모델 ***"), None)
    );

    let strip = |l: &String| {
        let mut v: serde_json::Value = serde_json::from_str(l).unwrap();
        let o = v.as_object_mut().unwrap();
        for k in ["outcome", "ms", "path", "model"] {
            o.remove(k);
        }
        v.to_string()
    };
    let old: Vec<_> = lines
        .iter()
        .filter(|l| !l.contains(r#""type":"end""#))
        .map(strip)
        .collect();
    let old = read(&old).conversation;
    assert_eq!(ends(&old), [(None, None), (None, None)]);
    assert_eq!((old.last_model(), old.last_finish()), (None, None));
    let odd: Vec<_> = lines.iter().map(|l| l.replace("denied", "later")).collect();
    assert_eq!(ends(&read(&odd).conversation)[0].0, None);
}

/// 이어 쓰는 세션의 끝도 파일의 처음부터 센다.
#[test]
fn a_session_that_goes_on_counts_from_the_start_of_the_file() {
    use crate::conversation::{Finish, Speaker, Told};
    let lines = Arc::new(Mutex::new(vec![HEAD.to_owned()]));
    let ask = |c: &mut Conversation, answer: &str| {
        let to = Arc::clone(&lines);
        c.save_to(
            "i",
            Box::new(move |l| {
                to.lock().unwrap().push(l.to_owned());
                Ok(())
            }),
        );
        c.push_question("질문", "m", str::to_owned);
        let mut ending = c.ending();
        c.push(Message::Assistant {
            text: answer.into(),
            tool_calls: Vec::new(),
        });
        ending.set(Finish::Done(Whole::Yes), c);
    };
    let read = || load(lines.lock().unwrap().join("\n").as_bytes()).unwrap();
    ask(&mut Conversation::default(), "하나");
    for (n, answer) in ["둘", "셋"].into_iter().enumerate() {
        let mut back = read().conversation;
        ask(&mut back, answer);
        let back = read().conversation;
        let ends: Vec<_> = back
            .told_with_finish()
            .into_iter()
            .filter(|(t, _)| matches!(t, Told::Said(Speaker::Model, _)))
            .map(|(_, end)| end)
            .collect();
        assert_eq!(ends, vec![Some(Finish::Done(Whole::Yes)); n + 2]);
    }
}

/// 파일이 온전하지 않으면 답이 든 질문의 끝을 믿지 않는다. 적힌 끝은 그대로 읽는다.
#[test]
fn the_end_of_an_answer_is_trusted_only_in_a_whole_file() {
    use crate::conversation::{Finish, Halt, Speaker, Told};
    const Q0: &str = r#"{"type":"user","n":0,"text":"하나"}"#;
    const A0: &str = r#"{"type":"assistant","n":1,"text":"끝난 답","tool_calls":[]}"#;
    const Q1: &str = r#"{"type":"user","n":2,"text":"둘"}"#;
    const A1: &str = r#"{"type":"assistant","n":3,"text":"끊긴 답","tool_calls":[]}"#;
    const STOPPED: &str = r#"{"type":"end","how":"stopped"}"#;
    /// 앞의 줄이 `before` 일 때 앱이 적는 끝.
    fn after(before: &[&str], n: usize, whole: Whole) -> String {
        let mut chain = Chain::default();
        chain.name("i");
        before.iter().for_each(|l| chain.add(l.as_bytes()));
        end(Finish::Done(whole), n, &chain)
    }
    let sealed = after(&[Q0, A0], 2, Whole::Yes);
    let sealed = sealed.as_str();
    let ends = |lines: &[&str]| {
        let back = opened(lines);
        let told = back.conversation.told_with_finish().into_iter();
        let ends: Vec<_> = told
            .filter(|(t, _)| matches!(t, Told::Said(Speaker::Model, _)))
            .map(|(_, end)| end)
            .collect();
        (ends, back.conversation.last_finish(), back.notices.len())
    };
    let done = Some(Finish::Done(Whole::Yes));
    let stopped = Some(Finish::Stopped);
    let all = [Q0, A0, sealed, Q1, A1, STOPPED];
    assert_eq!(ends(&all), (vec![done, stopped], stopped, 0));
    assert_eq!(ends(&all[..5]), (vec![done, None], None, 0));
    // 다음 질문의 줄을 잃었다 — 앞 질문의 끝이 그 답에 붙지 않는다.
    assert_eq!(ends(&[Q0, A0, sealed, A1]), (vec![None, None], done, 1));
    for odd in [
        "{\"type\":\"us",
        r#"{"type":"새 것"}"#,
        r#"{"type":"end","how":"done","새 칸":1}"#,
        r#"{"type":"end","how":"stopped","answer":"whole","n":4}"#,
        // 같은 칸이 두 번이면 읽지 않는다.
        r#"{"type":"end","how":"later","how":"done"}"#,
        r#"{"type":"새 것","type":"end","how":"stopped"}"#,
    ] {
        let (ends, _, notices) = ends(&[&all[..], &[odd]].concat());
        assert_eq!((ends, notices), (vec![None, None], 1), "{odd}");
    }
    // 알릴 것이 없어도, 끝의 줄 뒤에 온 답이나 끝이 둘인 질문은 믿지 않는다.
    let later = r#"{"type":"assistant","n":2,"text":"뒤의 답","tool_calls":[]}"#;
    assert_eq!(ends(&[Q0, A0, sealed, later]), (vec![done, None], done, 0));
    // 스스로 멈춘 끝에는 까닭이 있다.
    for (why, name) in [
        (Halt::StepLimit, "step_limit"),
        (Halt::SameFailure, "same_failure"),
        (Halt::SameResult, "same_result"),
    ] {
        let line = end(Finish::Halted(why), 4, &Chain::default());
        assert_eq!(line, format!(r#"{{"how":"{name}","type":"end"}}"#));
        let halted = Some(Finish::Halted(why));
        let lines = [Q0, A0, sealed, Q1, A1, &line];
        assert_eq!(ends(&lines), (vec![done, halted], halted, 0));
    }
    // 모르는 말로 적힌 끝도 끝이다. 해시가 맞아도 둘이면 믿지 않는다.
    let odd = r#"{"type":"end","how":"later"}"#;
    for first in [STOPPED, odd, sealed] {
        let second = after(&[Q0, A0, first], 2, Whole::Yes);
        assert_eq!(ends(&[Q0, A0, first, &second]), (vec![None], done, 0));
    }
    let both = [Q0, A0, sealed, odd];
    assert_eq!(ends(&both), (vec![None], None, 0));
    // 판정이 없거나(0.16.6 까지의 판), 모르는 말이거나, 적을 때와 기록의 수가 다르면 온전한지 모른다. 알릴 것은 아니다.
    let cut = after(&[Q0, A0], 2, Whole::Cut);
    assert_eq!(ends(&[Q0, A0, &cut]).1, Some(Finish::Done(Whole::Cut)));
    // 판정과 수까지 봉인에 든다 — 봉인을 둔 채 한 칸만 바꾼 것은 그 봉인의 판정이 아니다.
    let with = |answer: &str, n: usize, of: Whole| {
        let line = after(&[Q0, A0], 2, of);
        let of = line.split_once(r#""of":""#).unwrap().1;
        let of = of.split('"').next().unwrap();
        format!(r#","answer":"{answer}","n":{n},"of":"{of}""#)
    };
    for (end, want) in [
        (&*with("whole", 2, Whole::Yes), Whole::Yes),
        (&*with("cut", 2, Whole::Cut), Whole::Cut),
        (&*with("unknown", 2, Whole::Unknown), Whole::Unknown),
        (&*with("whole", 2, Whole::Cut), Whole::Unknown),
        (&*with("whole", 2, Whole::Unknown), Whole::Unknown),
        (&*with("cut", 2, Whole::Yes), Whole::Unknown),
        (&*with("later", 2, Whole::Yes), Whole::Unknown),
        (&*with("whole", 1, Whole::Yes), Whole::Unknown),
        (&*with("cut", 3, Whole::Cut), Whole::Unknown),
        (
            &*with("whole", 2, Whole::Yes).replace(r#","n":2"#, ""),
            Whole::Unknown,
        ),
        // 앞의 기록의 해시가 없거나 다르다.
        (r#","answer":"whole","n":2"#, Whole::Unknown),
        (r#","answer":"cut","n":2"#, Whole::Unknown),
        (r#","answer":"whole","n":2,"of":"""#, Whole::Unknown),
        (r#","answer":"whole","n":2,"of":7"#, Whole::Unknown),
        ("", Whole::Unknown),
        (r#","answer":"whole""#, Whole::Unknown),
        (r#","answer":true,"n":2"#, Whole::Unknown),
    ] {
        let line = format!(r#"{{"type":"end","how":"done"{end}}}"#);
        let want = Some(Finish::Done(want));
        assert_eq!(ends(&[Q0, A0, &line]), (vec![want], want, 0), "{end}");
    }
    // 앞의 기록이 적을 때와 다르면 수가 같아도 그 답의 판정이 아니다 — 답이 바뀌었거나, 질문이 바뀌었거나, 다른 세션의 끝이다.
    let other = r#"{"type":"assistant","n":1,"text":"끝난 ","tool_calls":[]}"#;
    let asked = r#"{"type":"user","n":0,"text":"다른 질문"}"#;
    let strange = after(&[asked, other], 2, Whole::Yes);
    let unsure = Some(Finish::Done(Whole::Unknown));
    for lines in [[Q0, other, sealed], [asked, A0, sealed], [Q0, A0, &strange]] {
        assert_eq!(ends(&lines), (vec![unsure], unsure, 0), "{lines:?}");
    }
    // 머리만 다른 세션에 줄을 통째로 옮겨도 그 세션의 끝이 아니다.
    for (head, want) in [
        (HEAD.to_owned(), done),
        (HEAD.replace(r#""id":"i""#, r#""id":"j""#), unsure),
    ] {
        let back = load([&head, Q0, A0, sealed].join("\n").as_bytes()).unwrap();
        assert!(back.notices.is_empty());
        assert_eq!(back.conversation.last_finish(), want, "{head}");
    }
    // 앞 판이 사이에 적은 질문은 모르는 것이고, 그 뒤에 이 판이 적은 것은 안다. 한 줄이라도 빠지거나 바뀌면 그 뒤는 모두 모른다.
    let old = r#"{"type":"end","how":"done"}"#;
    let q2 = r#"{"type":"user","n":4,"text":"셋"}"#;
    let a2 = r#"{"type":"assistant","n":5,"text":"또 끝난 답","tool_calls":[]}"#;
    let before = [Q0, A0, sealed, Q1, A1, old, q2, a2];
    let last = after(&before, 6, Whole::Yes);
    let mixed = [&before[..], &[&last]].concat();
    assert_eq!(ends(&mixed), (vec![done, unsure, done], done, 0));
    let mut lost = mixed.clone();
    lost[5] = STOPPED;
    assert_eq!(ends(&lost), (vec![done, stopped, unsure], unsure, 0));
    // 책상에 보일 호출의 끝은 적힌 대로다.
    let call = r#"{"type":"assistant","n":1,"text":"","tool_calls":[{"id":"c","name":"read","arguments":"{}"}]}"#;
    let back = opened(&[Q0, call, STOPPED, "{"]);
    let told = back.conversation.told_with_finish();
    let called = told.iter().find_map(|(t, end)| match t {
        Told::Called(c) => Some((c.finish, *end)),
        _ => None,
    });
    assert_eq!(called, Some((stopped, None)));
}

#[test]
fn a_typed_field_with_an_origin_is_not_used() {
    let line = format!(
        "{HEAD}\n{{\"type\":\"user\",\"n\":0,\"text\":\"채운 글\",\"typed\":\"/mine 가\",\"origin\":{{\"kind\":\"folder\",\"path\":\"/w\",\"typed\":\"/look 가\"}}}}"
    );
    let back = load(line.as_bytes()).unwrap();
    assert_eq!(back.conversation.first_question(), Some("/look 가"));
    assert!(
        back.notices.iter().any(|n| n.contains("typed")),
        "{:?}",
        back.notices
    );
    let line = format!("{HEAD}\n{{\"type\":\"user\",\"n\":0,\"text\":\"글\",\"typed\":7}}");
    let back = load(line.as_bytes()).unwrap();
    assert_eq!(back.conversation.first_question(), Some("글"));
}
