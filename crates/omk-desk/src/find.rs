//! 저장된 대화에서 찾기 — 사용자가 친 글과 모델의 답에서만 찾는다([`Conversation::said`](omk_agent::Conversation::said)). 도구의 결과·받은 글·
//! 요약에는 비밀이나 남의 글이 있을 수 있어 찾지도 보이지도 않는다. 비밀을 가린 글에서 찾으므로 비밀로는 찾아지지 않는다.

use omk_agent::{Loaded, Speaker};

use crate::sessions::{Everywhere, Row, Store};
use crate::text;

/// 첫 질문의 길이(UTF-16 단위).
pub const QUESTION_SHOWN: usize = 60;
/// 맞은 자리의 앞, 그리고 맞은 자리부터 보이는 글자의 수.
const BEFORE: usize = 20;
const AFTER: usize = 60;
pub const NO_WORDS: &str = "찾을 말이 없습니다";

/// 비밀을 가리는 것.
pub type Hide<'a> = &'a dyn Fn(&str) -> String;

struct Term {
    text: String,
    /// 빈칸까지 맞아야 하는가 — 따옴표로 감싼 글.
    exact: bool,
}

/// 찾는 말 — 모두 있어야 맞는다.
pub struct Query(Vec<Term>);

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
    pub fn parse(typed: &str) -> Option<Query> {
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
    pub fn find<'a>(
        &self,
        said: impl Iterator<Item = (Speaker, &'a str)>,
        hide: Hide<'_>,
    ) -> Option<(Speaker, Near)> {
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

/// 찾은 말과 그 앞뒤 — 한 줄이고, 이어 붙이면 보일 글이다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Near {
    pub before: String,
    pub word: String,
    pub after: String,
}

impl Near {
    pub fn whole(&self) -> String {
        [&*self.before, &*self.word, &*self.after].concat()
    }
}

/// `term` 이 처음 나오는 자리의 앞뒤.
fn around(text: &str, term: &Term) -> Near {
    let target = fold(text, term.exact).find(&term.text).unwrap_or(0);
    let past = target + term.text.len();
    // 견준 글의 자리를 원래 글의 자리로 — 소문자는 길이가 다를 수 있다.
    let mut folded = 0;
    let (mut at, mut end) = (None, text.len());
    for (i, c) in text.char_indices() {
        if term.exact || c != ' ' {
            folded += c.to_lowercase().map(char::len_utf8).sum::<usize>();
        }
        if folded > target && at.is_none() {
            at = Some(i);
        }
        if folded >= past {
            end = i + c.len_utf8();
            break;
        }
    }
    let at = at.unwrap_or(0);
    let from = text[..at].char_indices().rev().take(BEFORE).last();
    let from = from.map_or(at, |(i, _)| i);
    let to = text[at..].char_indices().nth(AFTER);
    let to = to.map_or(text.len(), |(i, _)| at + i);
    let end = end.min(to);
    let before = text[from..at].trim_start();
    let after = text[end..to].trim_end();
    let mut word = &text[at..end];
    if before.is_empty() {
        word = word.trim_start();
    }
    if after.is_empty() {
        word = word.trim_end();
    }
    let more = |cut: bool| if cut { "…" } else { "" };
    Near {
        before: format!("{}{before}", more(from > 0)),
        word: word.to_owned(),
        after: format!("{after}{}", more(to < text.len())),
    }
}

/// 대화 하나를 알아보게 하는 것.
pub struct About {
    /// 대화를 나눈 폴더(전체 경로).
    pub folder: String,
    /// 시작한 때([`text::when`]).
    pub when: String,
    pub turns: usize,
    /// 첫 질문 한 줄 — 비밀만 가렸다. 보이지 않는 글자가 남아 있고 길이도 그대로다.
    pub question: String,
}

pub fn about(l: &Loaded, hide: Hide<'_>) -> About {
    About {
        folder: l.header.folder.clone(),
        when: text::when(Some(&l.header.created)),
        turns: l.conversation.questions(),
        question: plain(&hide(l.conversation.first_question().unwrap_or(""))),
    }
}

/// 찾은 대화 하나.
pub struct Found {
    pub id: String,
    /// 든 곳.
    pub at: Store,
    pub about: About,
    /// 맞은 자리의 앞뒤 글 — 보이지 않는 글자가 남아 있다.
    pub hit: Option<(Speaker, Near)>,
}

pub enum Item {
    Found(Found),
    /// 읽지 못한 것(id, 든 곳, 까닭) — 찾는 말과 맞는지 모른다.
    Broken(String, Store, String),
}

/// 최근에 쓴 것부터 하나씩 읽으며 찾는다. 멈췄다 이어서 읽어도 처음 본 차례 그대로다.
pub struct Search {
    rows: Box<dyn Iterator<Item = Row> + Send>,
    query: Option<Query>,
}

impl Search {
    /// `query` 가 없으면 모두 맞는다.
    pub fn new(store: &Store, query: Option<Query>) -> Result<Search, String> {
        Ok(Search {
            rows: Box::new(store.rows()?),
            query,
        })
    }

    /// 모든 폴더의 것에서 찾는다.
    pub fn everywhere(all: &Everywhere, query: Option<Query>) -> Result<Search, String> {
        Ok(Search {
            rows: Box::new(all.rows()?),
            query,
        })
    }

    /// 찾는 말이 있는가.
    pub fn finding(&self) -> bool {
        self.query.is_some()
    }

    /// 맞는 다음 것. 끝까지 읽었으면 `None`.
    pub fn next(&mut self, hide: Hide<'_>) -> Option<Item> {
        for r in self.rows.by_ref() {
            let l = match &r.loaded {
                Ok(l) => l,
                Err(e) => return Some(Item::Broken(r.id, r.at, e.clone())),
            };
            let hit = match &self.query {
                Some(q) => match q.find(l.conversation.said(), hide) {
                    Some(hit) => Some(hit),
                    None => continue,
                },
                None => None,
            };
            return Some(Item::Found(Found {
                about: about(l, hide),
                id: r.id,
                at: r.at,
                hit,
            }));
        }
        None
    }
}
