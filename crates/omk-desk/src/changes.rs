//! 대화에서 바뀐 파일 — 처음 바꾸기 전 내용과 지금 디스크의 내용을 견준다. 보이는 꼴은 부르는 쪽이 정한다.
//!
//! 파일 도구로 바꾼 것만 있다. 셸 명령이 바꾼 파일은 목록에 없다.

use omk_agent::{ChangeKind, line_diff};

use crate::desk::Session;
use crate::undo_store::Entry;

/// 한 파일에 한 일을 접은 것.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Span {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
    /// 에이전트가 지웠으면 그때의 권한.
    pub mode: Option<u32>,
    /// 도중에 지운 적이 있다.
    pub deleted: bool,
    /// 앞 변경의 뒤 내용과 다음 변경의 앞 내용이 다르다 — 그 사이에 사람이나 셸이 바꿨다. 다음 변경의 앞 내용들.
    pub between: Vec<Option<String>>,
    /// 담지 못한 변경이 있다.
    pub lost: bool,
}

/// 파일별로 처음 앞 내용과 마지막 뒤 내용 — 경로의 첫 등장 차례.
pub fn span(entries: &[Entry]) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for e in entries {
        let i = match out.iter().position(|s| s.path == e.path) {
            Some(i) => {
                let s = &mut out[i];
                if !s.lost && !e.lost && s.after != e.before {
                    s.between.push(e.before.clone());
                }
                i
            }
            None => {
                out.push(Span {
                    path: e.path.clone(),
                    before: e.before.clone(),
                    ..Span::default()
                });
                out.len() - 1
            }
        };
        let s = &mut out[i];
        s.after = e.after.clone();
        s.lost |= e.lost;
        if e.after.is_none() && !e.lost {
            (s.mode, s.deleted) = (e.mode, true);
        }
    }
    out
}

/// 바뀐 파일 하나. 글은 온 그대로다 — 보일 때 [`omk_bridge_host::visible`] 을 거친다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub now: Now,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Now {
    Differs {
        /// 처음에는 없던 파일이다.
        new: bool,
        /// 지금은 없다.
        deleted: bool,
        /// 언제나 [`ChangeKind::Edit`] — 줄은 [`crate::ask::rows`] 로 읽는다.
        edit: ChangeKind,
    },
    /// 바꾸기 전 내용이 남아 있지 않다.
    NoRecord,
    /// 지금 내용을 읽지 못했다 — 글이 아니거나, 너무 크거나, 폴더 밖이 됐다.
    Unread(String),
}

/// `all` 이면 대화 전체, 아니면 마지막으로 변경이 있던 질문. 처음과 같아진 파일은 없다. 차례는 처음 바뀐 차례다.
pub async fn of(session: &Session, all: bool) -> Vec<File> {
    let entries = {
        let store = session.store();
        if all {
            store.all().to_vec()
        } else {
            store.of(store.last_question())
        }
    };
    let mut out = Vec::new();
    for s in span(&entries) {
        let old = match &s.before {
            _ if s.lost => None,
            None => Some(None),
            Some(sha) => session.store().blob(sha).ok().map(Some),
        };
        let now = match old {
            None => Some(Now::NoRecord),
            Some(old) => compare(old, session.tools.text(&s.path).await),
        };
        out.extend(now.map(|now| File { path: s.path, now }));
    }
    out
}

/// 없는 파일은 `None`. 같으면 보일 것이 없다.
fn compare(old: Option<String>, now: Result<Option<String>, String>) -> Option<Now> {
    let now = match now {
        Ok(now) => now,
        Err(why) => return Some(Now::Unread(why)),
    };
    (old != now).then(|| Now::Differs {
        new: old.is_none(),
        deleted: now.is_none(),
        edit: ChangeKind::Edit(line_diff(
            old.as_deref().unwrap_or(""),
            now.as_deref().unwrap_or(""),
        )),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{Now, compare};
    use crate::ask::{count, rows};

    fn some(s: &str) -> Option<String> {
        Some(s.to_owned())
    }

    #[test]
    fn a_file_is_compared_with_what_it_was_first() {
        let look = |old: Option<&str>, now: Option<&str>| {
            compare(old.map(str::to_owned), Ok(now.map(str::to_owned))).map(|n| match n {
                Now::Differs { new, deleted, edit } => (new, deleted, count(&rows(&edit))),
                n => panic!("{n:?}"),
            })
        };
        assert_eq!(
            look(Some("a\nb"), Some("a\nc\nd")),
            Some((false, false, (2, 1)))
        );
        assert_eq!(look(None, Some("a")), Some((true, false, (1, 1))));
        assert_eq!(look(Some("a"), None), Some((false, true, (1, 1))));
        // 비었어도 새로 생긴 것이고, 비었던 파일도 지워진 것이다.
        assert_eq!(look(None, Some("")), Some((true, false, (0, 0))));
        assert_eq!(look(Some(""), None), Some((false, true, (0, 0))));
        // 만들었다 지웠거나 되돌려 처음과 같아졌다.
        assert_eq!(look(None, None), None);
        assert_eq!(look(Some("a"), Some("a")), None);
    }

    #[test]
    fn a_file_that_cannot_be_read_says_why() {
        let why = || Err("글이 아닙니다".to_owned());
        assert_eq!(
            compare(some("a"), why()),
            Some(Now::Unread("글이 아닙니다".into()))
        );
        assert_eq!(
            compare(None, why()),
            Some(Now::Unread("글이 아닙니다".into()))
        );
    }
}
