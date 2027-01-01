//! 맺은 뒤에 오가는 JSON. 폰이 이 PC 에 시킬 수 있는 것은 여기 있는 것이 전부다.
//!
//! 폰에서 질문을 보내는 것은 아직 없다. 지금의 이음매로 보내면 책상에서 켜 둔 "모두 허용"이 그 질문이 시킨 일에도 듣는다.

use std::collections::BTreeSet;

use omk_app_core::controller::{AwayView, Part};
use omk_remote::Out;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::board::Around;

/// 책상에서만 답하는 물음에 대해 폰에 알리는 말의 전부. 제목은 그 일의 종류를 드러낸다.
const AT_DESK: &str = "PC에서 답하세요";

/// 대화 조각을 나누어 보내는 크기. 묶음 하나의 상한보다 넉넉히 작다.
const CHUNK: usize = 200_000;

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub(crate) enum Said {
    /// 대화를 보인다. `since` 는 앞서 받은 `seq`, 처음이면 0.
    Chat { session: String, since: u64 },
    /// 도는 일을 멈춘다. 멈췄는지는 대화의 상태로 안다.
    Stop { session: String },
    /// 모르는 종류는 버린다.
    #[serde(other)]
    Other,
}

impl Said {
    /// 아는 종류인데 칸이 다르거나 세션의 이름이 비었으면 `None`.
    pub(crate) fn read(text: &str) -> Option<Said> {
        serde_json::from_str(text).ok().filter(|said| match said {
            Said::Chat { session, .. } | Said::Stop { session } => !session.is_empty(),
            Said::Other => true,
        })
    }
}

/// 너무 커서 폰에 내지 못한 물음. 폰에는 책상에서만 답하는 것으로 알린다.
#[derive(Debug, Default)]
pub(crate) struct Unasked(BTreeSet<u64>);

impl Unasked {
    /// 낼 것 하나를 본다. 다시 낸 물음은 더는 책상만의 것이 아니다.
    pub(crate) fn saw(&mut self, out: &Out) {
        match out {
            Out::Unasked(id) => {
                self.0.insert(*id);
            }
            Out::Ask { id, .. } => {
                self.0.remove(id);
            }
            _ => {}
        }
    }

    /// 줄에서 사라진 것은 잊는다.
    pub(crate) fn keep(&mut self, around: &Around) {
        self.0
            .retain(|id| around.asks.iter().any(|(there, _)| there == id));
    }
}

/// 열린 세션과, 책상에서만 답하는 물음.
pub(crate) fn now(around: &Around, unasked: &Unasked) -> String {
    let all = around.asks.iter();
    let (desk_only, asks): (Vec<_>, Vec<_>) =
        all.partition(|(id, desk)| *desk || unasked.0.contains(id));
    let desk_only = desk_only.iter();
    let desk_only: Vec<Value> = desk_only
        .map(|(id, _)| json!({ "id": id, "title": AT_DESK }))
        .collect();
    // 여기에 없는 물음은 끝난 것이다. 폰이 그 창을 닫는다.
    let asks: Vec<u64> = asks.iter().map(|(id, _)| *id).collect();
    json!({
        "type": "now",
        "session": around.session,
        "asks": asks,
        "deskOnly": desk_only,
        "untold": around.untold,
    })
    .to_string()
}

/// 바뀐 갈래. 폰이 필요한 것을 다시 읽는다.
pub(crate) fn changed(parts: &[Part]) -> String {
    let names = parts.iter().map(|p| match p {
        Part::Sessions => "sessions",
        Part::Work => "work",
        Part::Files => "files",
        Part::Asks => "asks",
    });
    json!({ "type": "changed", "parts": names.collect::<Vec<_>>() }).to_string()
}

/// 읽지 못한 대화의 세션 이름. 폰이 댄 것이 이 PC 에 열린 것이면 이 PC 가 아는 이름이고, 아니면 비운다 — 폰이 댄 글을 돌려주지 않는다.
pub(crate) fn unread<'a>(around: &'a Around, asked: &str) -> &'a str {
    let open = around.session.as_deref();
    open.filter(|s| *s == asked).unwrap_or_default()
}

/// 대화. 길면 나눈다 — 화면은 번호가 `from` 이상인 조각을 버리고 `blocks` 를 이으므로, 나눈 것을 차례로 받으면 같은 대화가 된다.
/// 조각 하나가 묶음보다 크면 번호만 준다. 그것은 PC 에서 본다.
/// `view` 가 없으면 `session` 은 [`unread`] 의 것이다.
pub(crate) fn chat(session: &str, view: Option<AwayView>) -> Option<Vec<String>> {
    let text =
        |view: &Value| json!({ "type": "chat", "session": session, "chat": view }).to_string();
    let Some(view) = view else {
        return Some(vec![text(&Value::Null)]);
    };
    let mut view = serde_json::to_value(view).ok()?;
    let Value::Array(blocks) = view.get_mut("blocks")?.take() else {
        return None;
    };
    let mut out = vec![];
    let mut chunk: Vec<Value> = vec![];
    let mut size = 0;
    for block in blocks {
        let mut len = block.to_string().len();
        let id = block.get("id")?.as_u64()?;
        let block = if len > CHUNK {
            let short = json!({ "kind": "long", "id": id });
            len = short.to_string().len();
            short
        } else {
            block
        };
        if size + len > CHUNK {
            *view.get_mut("blocks")? = std::mem::take(&mut chunk).into();
            out.push(text(&view));
            *view.get_mut("from")? = id.into();
            size = 0;
        }
        size += len;
        chunk.push(block);
    }
    *view.get_mut("blocks")? = chunk.into();
    out.push(text(&view));
    Some(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use omk_app_core::chat::model::State;

    use super::*;

    /// 단추가 있는 물음은 "책상에서만" 에 없다.
    #[test]
    fn a_question_is_asked_or_for_the_desk_only_never_both() {
        let ask = |id| Out::Ask {
            id,
            n: [0; 32],
            session: "s".into(),
            shown: vec![],
        };
        let lists = |around: &Around, unasked: &Unasked| {
            let now: Value = serde_json::from_str(&now(around, unasked)).unwrap();
            let desk_only = now["deskOnly"].as_array().unwrap().iter();
            let desk_only: Vec<_> = desk_only.map(|a| a["id"].clone()).collect();
            (now["asks"].clone(), Value::from(desk_only))
        };
        let mut around = Around {
            asks: vec![(7, false), (8, false)],
            ..Around::default()
        };
        let mut unasked = Unasked::default();
        for out in [Out::Unasked(7), ask(8)] {
            unasked.saw(&out);
        }
        unasked.keep(&around);
        assert_eq!(lists(&around, &unasked), (json!([8]), json!([7])));
        unasked.saw(&ask(7));
        assert_eq!(lists(&around, &unasked), (json!([7, 8]), json!([])));
        // 사라진 것은 남지 않는다.
        unasked.saw(&Out::Unasked(8));
        around.asks.pop();
        unasked.keep(&around);
        assert!(unasked.0.is_empty());
    }

    #[test]
    fn only_known_orders_with_every_field_are_read() {
        let chat = r#"{"type":"chat","session":"s","since":3}"#;
        let stop = r#"{"type":"stop","session":"s"}"#;
        let session = || "s".to_owned();
        let read = |t: &str| Said::read(t);
        assert_eq!(
            read(chat),
            Some(Said::Chat {
                session: session(),
                since: 3
            })
        );
        assert_eq!(read(stop), Some(Said::Stop { session: session() }));
        for other in [r#"{"type":"send","text":"x"}"#, r#"{"type":"later"}"#] {
            assert_eq!(read(other), Some(Said::Other), "{other}");
        }
        for bad in [
            "[]",
            "3",
            "{}",
            r#"{"type":"chat","session":"s"}"#,
            r#"{"type":"chat","session":"s","since":-1}"#,
            r#"{"type":"chat","session":"","since":0}"#,
            r#"{"type":"stop","session":""}"#,
            r#"{"type":"stop","session":"s","session":"t"}"#,
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    /// 나눈 것을 화면의 규칙대로 이으면 처음 것이 된다.
    #[test]
    fn a_long_talk_is_split_and_joins_back() {
        let block =
            |id: u64, n: usize| json!({ "kind": "question", "id": id, "text": "가".repeat(n) });
        let all = vec![
            block(4, 10),
            block(5, 40_000),
            block(6, 40_000),
            block(7, 90_000),
            block(8, 1),
        ];
        let view = AwayView {
            seq: 9,
            from: 4,
            state: State::Idle,
            title: None,
            blocks: all.clone().into(),
            changed_files: 0,
            can_stop: false,
        };
        let parts = chat("s", Some(view)).unwrap();
        assert_eq!(parts.len(), 2);
        let mut got: Vec<Value> = vec![];
        for p in &parts {
            assert!(p.len() < omk_remote::FRAME_MAX - 1000);
            let p: Value = serde_json::from_str(p).unwrap();
            let from = p["chat"]["from"].as_u64().unwrap();
            got.retain(|b| b["id"].as_u64().unwrap() < from);
            got.extend(p["chat"]["blocks"].as_array().unwrap().clone());
        }
        let mut want = all;
        want[3] = json!({ "kind": "long", "id": 7 });
        assert_eq!(got, want);
    }
}
