//! 저장된 대화에서 찾은 것을 찍고 고르게 한다 — 찾는 규칙은 [`omk_desk::find`].

use omk_agent::Speaker;
use omk_bridge_host::visible;
use omk_desk::find::{self, About, Item, QUESTION_SHOWN, Search};
pub(crate) use omk_desk::find::{Hide, NO_WORDS, Query};

use crate::sessions::{Row, Store};
use crate::text;
use crate::tty::Terminal;

/// 한 번에 보이는 대화의 수.
const SHOWN: usize = 20;
const PICK: &str =
    "\n번호를 넣으면 이어 갑니다. 다른 말을 넣으면 그 말로 찾고, 빈 줄이면 그만둡니다.\n> ";

/// 보일 대화 하나.
struct Found {
    id: String,
    /// [`about`] 의 줄.
    line: String,
    hit: Option<(Speaker, String)>,
}

pub(crate) struct Hits {
    found: Vec<Found>,
    /// 읽지 못해 건너뛴 것의 수.
    broken: usize,
    /// 보인 것 말고도 있다.
    more: bool,
}

/// `시각  턴  첫 질문`.
fn about(a: &About) -> String {
    format!(
        "{}  {}턴  {}",
        a.when,
        a.turns,
        visible::drawn(&text::head16(&a.question, QUESTION_SHOWN)),
    )
}

/// 목록의 한 줄. 읽지 못했으면 까닭.
pub(crate) fn row(r: &Row, hide: Hide<'_>) -> String {
    match &r.loaded {
        Ok(l) => format!("{}  {}", r.id, about(&find::about(l, hide))),
        Err(e) => format!("{}  읽지 못함: {}", r.id, visible::line(e)),
    }
}

/// 최근에 쓴 것부터 [`SHOWN`] 개. `query` 가 없으면 모두 맞는다.
pub(crate) fn search(store: &Store, query: Option<Query>, hide: Hide<'_>) -> Result<Hits, String> {
    let mut hits = Hits {
        found: Vec::new(),
        broken: 0,
        more: false,
    };
    let mut search = Search::new(store, query)?;
    while let Some(item) = search.next(hide) {
        let f = match item {
            Item::Found(f) => f,
            Item::Broken(..) => {
                hits.broken += 1;
                continue;
            }
        };
        if hits.found.len() == SHOWN {
            hits.more = true;
            break;
        }
        hits.found.push(Found {
            line: about(&f.about),
            id: f.id,
            hit: f
                .hit
                .map(|(who, text)| (who, visible::drawn(&text.whole()))),
        });
    }
    Ok(hits)
}

impl Hits {
    /// 보일 줄 — `numbered` 면 id 대신 번호를 붙인다. `now` 는 지금 세션이다.
    pub(crate) fn lines(&self, numbered: bool, now: Option<&str>) -> Vec<String> {
        let mut out = Vec::new();
        for (i, f) in self.found.iter().enumerate() {
            let name = if numbered {
                format!("{:>2}", i + 1)
            } else {
                f.id.clone()
            };
            let mark = if now == Some(f.id.as_str()) {
                " (지금)"
            } else {
                ""
            };
            out.push(format!("{name}  {}{mark}", f.line));
            if let Some((who, text)) = &f.hit {
                let who = match who {
                    Speaker::User => "질문",
                    Speaker::Model => "답",
                };
                out.push(format!("      {who}: {text}"));
            }
        }
        if self.found.is_empty() {
            out.push("찾은 대화가 없습니다. 질문과 답에서만 찾습니다(읽은 파일과 명령의 출력은 찾지 않음).".to_owned());
        }
        if self.more {
            out.push(format!(
                "최근 것 {SHOWN}개만 보였습니다. 말을 더 넣어 좁히세요."
            ));
        }
        out.extend(self.skipped());
        out
    }

    fn skipped(&self) -> Option<String> {
        (self.broken > 0).then(|| {
            format!(
                "읽지 못한 세션 {}개는 건너뛰었습니다. 까닭은 `openmake-code agent sessions` 에 나옵니다.",
                self.broken
            )
        })
    }

    /// 지금 세션 말고 가장 최근 것.
    pub(crate) fn other(&self, now: Option<&str>) -> Option<&str> {
        let mut ids = self.found.iter().map(|f| f.id.as_str());
        ids.find(|id| now != Some(id))
    }
}

/// 이어 할 대화를 고른다. 그만두면 `None`.
pub(crate) async fn pick(
    term: &mut impl Terminal,
    store: &Store,
    hide: Hide<'_>,
) -> Result<Option<String>, String> {
    let mut shown = search(store, None, hide)?;
    if shown.found.is_empty() {
        let skipped = shown.skipped().map(|s| format!(". {s}"));
        return Err(format!(
            "이 폴더에 이어 할 세션이 없습니다{}",
            skipped.unwrap_or_default()
        ));
    }
    for line in shown.lines(true, None) {
        term.say(&line);
    }
    while let Some(typed) = term.ask(PICK).await.filter(|t| !t.is_empty()) {
        // 보인 번호가 아닌 숫자는 찾는 말이다. 보인 번호를 찾으려면 따옴표로 감싼다.
        let number = (1..=shown.found.len()).find(|n| n.to_string() == typed);
        if let Some(n) = number {
            return Ok(Some(shown.found.swap_remove(n - 1).id));
        }
        let Some(query) = Query::parse(&typed) else {
            term.say(NO_WORDS);
            continue;
        };
        let next = search(store, Some(query), hide)?;
        for line in next.lines(true, None) {
            term.say(&line);
        }
        // 찾은 것이 없으면 앞에 보인 번호를 그대로 쓴다.
        if !next.found.is_empty() {
            shown = next;
        }
    }
    Ok(None)
}

#[cfg(test)]
#[path = "find_tests.rs"]
mod tests;
