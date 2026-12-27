//! 받은 글(폴더·꾸러미의 스킬과 명령)이 어디서 왔는가 — 허락을 거둔 뒤 이어 연 대화에서 뺄 때 쓴다.

use serde_json::{Value, json};

/// 받은 글이 온 곳.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    /// 허락을 적을 때의 실제 경로.
    Folder(String),
    /// 꾸러미의 이름과, 허락할 때의 해시 — 이름만 같은 다른 꾸러미와 가른다.
    Bundle { name: String, digest: String },
    /// 적혀 있으나 읽지 못한 곳 — 허락한 곳으로 보지 않는다.
    Unknown,
}

/// 대화에 들어간 받은 글 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    pub place: Place,
    /// 사용자가 친 명령 줄(앞에 붙은 알림까지). 글을 빼도 이것은 남긴다. 스킬이면 없다.
    pub typed: Option<String>,
}

impl Received {
    pub(crate) fn json(&self) -> Value {
        let mut v = match &self.place {
            Place::Folder(path) => json!({"kind": "folder", "path": path}),
            Place::Bundle { name, digest } => {
                json!({"kind": "bundle", "name": name, "digest": digest})
            }
            Place::Unknown => json!({"kind": "unknown"}),
        };
        if let Some(typed) = &self.typed {
            v["typed"] = json!(typed);
        }
        v
    }

    pub(crate) fn parse(v: &Value) -> Received {
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let place = match text("kind").as_deref() {
            Some("folder") => text("path").map(Place::Folder),
            Some("bundle") => text("name")
                .zip(text("digest"))
                .map(|(name, digest)| Place::Bundle { name, digest }),
            _ => None,
        };
        Received {
            place: place.unwrap_or(Place::Unknown),
            typed: text("typed"),
        }
    }

    /// 뺀 자리에 둘 글.
    pub(crate) fn withdrawn(&self) -> String {
        match &self.typed {
            Some(typed) => format!("{typed}\n{WITHDRAWN}"),
            None => WITHDRAWN.to_owned(),
        }
    }
}

pub(crate) const WITHDRAWN: &str = "(받은 글을 뺐음 — 사용자가 지금 쓰지 않는 폴더나 꾸러미의 것)";

/// 이어 연 대화에서 뺀 것.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Withdrawn {
    pub count: usize,
    /// 그 글이 섞였을 수 있는 요약을 버렸는가.
    pub summary: bool,
}
