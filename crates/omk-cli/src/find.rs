//! 저장된 대화에서 찾기 — 사용자가 친 글과 모델의 답에서만 찾는다([`Conversation::said`](omk_agent::Conversation::said)). 도구의 결과·받은 글·
//! 요약에는 비밀이나 남의 글이 있을 수 있어 찾지도 보이지도 않는다. 비밀을 가린 글에서 찾으므로 비밀로는 찾아지지 않는다.

use omk_agent::{Loaded, Speaker};
use omk_bridge_host::visible;

use crate::sessions::{Row, Store};
use crate::text;
use crate::tty::Terminal;

/// 한 번에 보이는 대화의 수.
const SHOWN: usize = 20;
/// 첫 질문의 길이(UTF-16 단위).
const QUESTION_SHOWN: usize = 60;
/// 맞은 자리의 앞, 그리고 맞은 자리부터 보이는 글자의 수.
const BEFORE: usize = 20;
const AFTER: usize = 60;
pub(crate) const NO_WORDS: &str = "찾을 말이 없습니다";
const PICK: &str =
    "\n번호를 넣으면 이어 갑니다. 다른 말을 넣으면 그 말로 찾고, 빈 줄이면 그만둡니다.\n> ";

/// 비밀을 가리는 것.
pub(crate) type Hide<'a> = &'a dyn Fn(&str) -> String;

struct Term {
    text: String,
    /// 빈칸까지 맞아야 하는가 — 따옴표로 감싼 글.
    exact: bool,
}

/// 찾는 말 — 모두 있어야 맞는다.
pub(crate) struct Query(Vec<Term>);

/// 견줄 글 — 대소문자를 가리지 않고, `spaces` 가 아니면 빈칸을 뺀다.
fn fold(s: &str, spaces: bool) -> String {
    s.chars()
        .filter(|c| spaces || *c != ' ')
        .flat_map(char::to_lowercase)
        .collect()
}

/// 한 줄로, 한글은 완성형으로.
fn plain(s: &str) -> String {
    text::compose(&text::one_line(s))
}

impl Query {
    /// 찾을 말이 없으면 `None`.
    pub(crate) fn parse(typed: &str) -> Option<Query> {
        let typed = plain(typed);
        let mut rest = typed.trim();
        let mut terms = Vec::new();
        while !rest.is_empty() {
            // 뒤에 빈칸이나 끝이 오는 따옴표까지다 — 글 가운데의 따옴표는 글자다.
            let quoted = rest.strip_prefix('"').and_then(|r| {
                let ends = |at: &usize| matches!(r[at + 1..].chars().next(), None | Some(' '));
                let at = r.match_indices('"').map(|(at, _)| at).find(ends)?;
                Some((&r[..at], &r[at + 1..]))
            });
            let (term, after) = quoted
                .or_else(|| rest.split_once(' '))
                .unwrap_or((rest, ""));
            if !term.trim().is_empty() {
                let exact = quoted.is_some();
                let text = fold(term, exact);
                terms.push(Term { text, exact });
            }
            rest = after.trim_start();
        }
        (!terms.is_empty()).then_some(Query(terms))
    }

    /// 대화 하나에서 찾는다 — 말이 여러 기록에 흩어져 있어도 된다. 가장 많은 말이 든 기록의 앞뒤 글을 돌려준다.
    fn find<'a>(
        &self,
        said: impl Iterator<Item = (Speaker, &'a str)>,
        hide: Hide<'_>,
    ) -> Option<(Speaker, String)> {
        let mut found = vec![false; self.0.len()];
        let mut best: Option<(usize, Speaker, String, &Term)> = None;
        for (who, text) in said {
            let text = plain(&hide(text));
            let whole = fold(&text, true);
            let packed = whole.replace(' ', "");
            let mut here = Vec::new();
            for (t, found) in self.0.iter().zip(&mut found) {
                let within = if t.exact { &whole } else { &packed };
                if within.contains(&t.text) {
                    *found = true;
                    here.push(t);
                }
            }
            if let Some(first) = here.first()
                && best.as_ref().is_none_or(|b| b.0 < here.len())
            {
                best = Some((here.len(), who, text, first));
            }
        }
        let (_, who, text, term) = best.filter(|_| found.iter().all(|f| *f))?;
        Some((who, around(&text, term)))
    }
}

/// `term` 이 처음 나오는 자리의 앞뒤.
fn around(text: &str, term: &Term) -> String {
    let target = fold(text, term.exact).find(&term.text).unwrap_or(0);
    // 견준 글의 자리를 원래 글의 자리로 — 소문자는 길이가 다를 수 있다.
    let mut folded = 0;
    let at = text.char_indices().find(|(_, c)| {
        if term.exact || *c != ' ' {
            folded += c.to_lowercase().map(char::len_utf8).sum::<usize>();
        }
        folded > target
    });
    let at = at.map_or(0, |(i, _)| i);
    let from = text[..at].char_indices().rev().take(BEFORE).last();
    let from = from.map_or(at, |(i, _)| i);
    let to = text[at..].char_indices().nth(AFTER);
    let to = to.map_or(text.len(), |(i, _)| at + i);
    let more = |cut: bool| if cut { "…" } else { "" };
    format!(
        "{}{}{}",
        more(from > 0),
        visible::drawn(text[from..to].trim()),
        more(to < text.len())
    )
}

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
fn about(l: &Loaded, hide: Hide<'_>) -> String {
    let first = hide(l.conversation.first_question().unwrap_or(""));
    format!(
        "{}  {}턴  {}",
        text::when(Some(&l.header.created)),
        l.conversation.questions(),
        visible::drawn(&text::head16(&plain(&first), QUESTION_SHOWN)),
    )
}

/// 목록의 한 줄. 읽지 못했으면 까닭.
pub(crate) fn row(r: &Row, hide: Hide<'_>) -> String {
    match &r.loaded {
        Ok(l) => format!("{}  {}", r.id, about(l, hide)),
        Err(e) => format!("{}  읽지 못함: {}", r.id, visible::line(e)),
    }
}

/// 최근에 쓴 것부터 [`SHOWN`] 개. `query` 가 없으면 모두 맞는다.
pub(crate) fn search(store: &Store, query: Option<&Query>, hide: Hide<'_>) -> Result<Hits, String> {
    let mut hits = Hits {
        found: Vec::new(),
        broken: 0,
        more: false,
    };
    for r in store.rows()? {
        let Ok(l) = &r.loaded else {
            hits.broken += 1;
            continue;
        };
        let hit = match query {
            Some(q) => match q.find(l.conversation.said(), hide) {
                Some(hit) => Some(hit),
                None => continue,
            },
            None => None,
        };
        if hits.found.len() == SHOWN {
            hits.more = true;
            break;
        }
        hits.found.push(Found {
            line: about(l, hide),
            id: r.id,
            hit,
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
        let next = search(store, Some(&query), hide)?;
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
