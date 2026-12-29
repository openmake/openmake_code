//! 도구가 한 일 — 줄의 종류와, 줄을 펴면 보일 내용. 대화마다 정한 만큼만 쥐고 오래된 것부터 버린다.
//!
//! 다시 연 대화의 것은 세션 파일의 호출과 결과로 되살린다. 고친 줄은 되돌리기 저장소의 앞뒤 내용에서 읽는데, 적힌 결과와 맞지 않으면 다른 변경의 것일
//! 수 있으므로 보이지 않는다.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use omk_agent::{ChangeKind, ChangeTold, Settled, ToldChange, ToldCount, exit_code, was_rejected};
use omk_bridge_host::visible;
use omk_desk::undo_store::{Entry, UndoStore};
use serde::Serialize;

use super::changes::name;
use super::compare::{self, Compared, Line};
use super::model::ToolState;
use crate::changed;
use crate::code::{self, Lang};
use crate::key;
use crate::l10n::Strings;
use crate::look::{Look, aside};

/// 출력 하나에서 보일 만큼(bytes). 넘으면 가운데를 뺀다.
const OUTPUT: usize = 64 * 1024;
/// 대화 하나가 쥐는 내용의 상한(bytes).
const ALL: usize = 8 * 1024 * 1024;
/// 비교의 한 줄이 글 말고 쓰는 자리의 어림.
const ROW: usize = 64;

/// 줄의 종류 — 화면의 말과 그림은 이것으로 고른다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Read,
    List,
    Find,
    Edit,
    Make,
    Delete,
    Cmd,
    Server,
    Check,
    Agent,
    Todo,
    Skill,
    Mcp,
    Other,
}

impl Op {
    /// 새 파일인지는 끝나야 안다 — `write` 는 그때까지 고침이다.
    pub fn of(tool: &str) -> Op {
        match tool {
            "read" => Op::Read,
            "list" => Op::List,
            "code_nav" => Op::Find,
            "write" | "edit" => Op::Edit,
            "delete" => Op::Delete,
            "exec" => Op::Cmd,
            "server" => Op::Server,
            "diagnostics" | "test_detect" => Op::Check,
            "task" => Op::Agent,
            "todo" => Op::Todo,
            "skill" => Op::Skill,
            t if t.contains("__") => Op::Mcp,
            _ => Op::Other,
        }
    }
}

/// 부른 MCP 서버와 그 도구.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mcp {
    pub server: String,
    pub tool: String,
}

impl Mcp {
    /// 서버의 이름에는 `__` 가 없다.
    pub fn of(op: Op, name: &str) -> Option<Mcp> {
        let (server, tool) = name.split_once("__").filter(|_| op == Op::Mcp)?;
        Some(Mcp {
            server: server.to_owned(),
            tool: tool.to_owned(),
        })
    }
}

/// 이 줄이 바꾼 파일. 이름은 바뀐 파일의 목록에 있는 것과 같다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Touched {
    pub path: String,
    pub added: usize,
    pub removed: usize,
}

/// 읽거나 찾은 결과에서 센 수. 셀 수 없었으면 없다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Tally {
    pub of: Of,
    pub n: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Of {
    Lines,
    Places,
    Items,
}

impl Tally {
    /// 도는 중에도 다시 열어도 같은 글에서 센다.
    pub fn told(tool: &str, arguments: &str, text: &str) -> Option<Tally> {
        let (of, n) = match omk_agent::told_count(tool, arguments, text)? {
            ToldCount::Lines(n) => (Of::Lines, n),
            ToldCount::Places(n) => (Of::Places, n),
            ToldCount::Items(n) => (Of::Items, n),
        };
        Some(Tally { of, n })
    }
}

/// 끝난 도구가 줄에 더하는 것.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ended {
    pub state: ToolState,
    /// 종류가 달라졌으면 그것.
    pub op: Option<Op>,
    pub result: String,
    pub count: Option<Tally>,
    pub ms: Option<u64>,
    pub code: Option<i32>,
    pub change: Option<Touched>,
    pub detail: bool,
}

/// 쥐고 있는 내용 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detail {
    Output {
        text: String,
        cut: bool,
    },
    /// 고친 줄. 색은 펼 때 저장소의 앞뒤 내용에서 읽는다 — 저장소에 없으면 색이 없다.
    Rows(Compared, Option<Blobs>),
    /// 되돌리기 저장소에서 읽을 것과, 결과에 적힌 변경.
    Record {
        of: Blobs,
        told: ChangeTold,
    },
    /// 있었으나 되살릴 수 없다.
    Gone,
}

/// 되돌리기 저장소에 있는 파일 하나의 앞뒤 — 조각의 이름과, 색을 고를 언어.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blobs {
    pub before: Option<String>,
    pub after: Option<String>,
    pub lang: Option<Lang>,
}

impl Blobs {
    /// 내용을 담지 못한 것이면 `None`.
    pub fn of(e: Entry) -> Option<Blobs> {
        (!e.lost).then(|| Blobs {
            lang: code::of_path(&e.path),
            before: e.before,
            after: e.after,
        })
    }

    /// 앞뒤의 내용. 없던 파일이면 그쪽이 `None` 이고, 읽지 못하면 통째로 `None` 이다.
    fn read(self, store: &UndoStore) -> Option<(Option<String>, Option<String>)> {
        let blob = |sha: Option<String>| match sha {
            Some(sha) => store.blob(&sha).ok().map(Some),
            None => Some(None),
        };
        Some((blob(self.before)?, blob(self.after)?))
    }
}

impl Detail {
    /// `clean` 은 아는 비밀을 가린다. 보일 것이 없으면 `None`.
    pub fn output(text: &str, clean: &dyn Fn(&str) -> String) -> Option<Detail> {
        let text = clean(text);
        if text.trim().is_empty() {
            return None;
        }
        let line = |l: &str| visible::code(l.strip_suffix('\r').unwrap_or(l));
        let text = text.split('\n').map(line).collect::<Vec<_>>().join("\n");
        if text.len() <= OUTPUT {
            return Some(Detail::Output { text, cut: false });
        }
        let head = text.floor_char_boundary(OUTPUT / 2);
        let tail = text.ceil_char_boundary(text.len() - OUTPUT / 2);
        let text = format!("{}\n⋯\n{}", &text[..head], &text[tail..]);
        Some(Detail::Output { text, cut: true })
    }

    fn size(&self) -> usize {
        match self {
            Detail::Output { text, .. } => text.len(),
            Detail::Rows(c, _) => c.rows.iter().map(|r| ROW + r.text().len()).sum(),
            Detail::Record { .. } | Detail::Gone => ROW,
        }
    }
}

/// 이 대화의 도구가 남긴 내용 — 번호는 엔진이 센 호출의 번호다.
#[derive(Default)]
pub struct Works(Mutex<Held>);

#[derive(Default)]
struct Held {
    by: BTreeMap<u64, Detail>,
    bytes: usize,
}

impl Works {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn add(&self, call: u64, detail: Detail) {
        let mut h = self.held();
        h.bytes += detail.size();
        if let Some(old) = h.by.insert(call, detail) {
            h.bytes -= old.size();
        }
        while h.bytes > ALL
            && let Some((_, old)) = h.by.pop_first()
        {
            h.bytes -= old.size();
        }
    }

    fn get(&self, call: u64) -> Option<Detail> {
        self.held().by.get(&call).cloned()
    }
}

/// 줄을 편 내용.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Work {
    pub accepted: bool,
    /// 줄 수 없는 까닭. 화면의 언어로 되어 있다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<Line>>,
    /// 길어서 일부만 있다.
    pub cut: bool,
    /// [`Compared::rough`].
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub rough: bool,
}

impl Work {
    pub fn refused(id: u64, text: String) -> Work {
        Work {
            id,
            text: Some(text),
            ..Work::default()
        }
    }

    /// `id` 는 조각의 번호, `call` 은 그 줄의 호출이다. 버렸거나 남지 않은 것은 그렇다고 말한다.
    pub async fn read(look: Look, id: u64, call: Option<u64>) -> Work {
        // 큰 파일은 견주고 칠하는 데 오래 걸린다.
        let made = move || {
            let got = call.and_then(|c| look.works.get(c));
            let clean = |t: &str| look.desk.tools.clean(t);
            Work::of(got, id, &look.desk.store(), &clean, &look.strings)
        };
        aside(made).await
    }

    /// 열지 않은 대화의 것 — `works` 와 `store` 는 그 세션의 것이다.
    pub fn stored(
        works: &Works,
        id: u64,
        call: Option<u64>,
        store: &UndoStore,
        clean: &dyn Fn(&str) -> String,
        s: &Strings,
    ) -> Work {
        Work::of(call.and_then(|c| works.get(c)), id, store, clean, s)
    }

    fn of(
        got: Option<Detail>,
        id: u64,
        store: &UndoStore,
        clean: &dyn Fn(&str) -> String,
        s: &Strings,
    ) -> Work {
        let shown = |c: Compared| Work {
            accepted: true,
            id,
            rows: Some(c.rows),
            cut: c.cut,
            rough: c.rough,
            ..Work::default()
        };
        let got = match got {
            Some(Detail::Output { text, cut }) => Some(Work {
                accepted: true,
                id,
                output: Some(text),
                cut,
                ..Work::default()
            }),
            Some(Detail::Rows(mut c, of)) => {
                let lang = of.as_ref().and_then(|o| o.lang);
                if let Some((old, new)) = of.filter(|_| lang.is_some()).and_then(|o| o.read(store))
                {
                    let (old, new) = (old.unwrap_or_default(), new.unwrap_or_default());
                    compare::painted(&mut c, &old, &new, lang, clean);
                }
                Some(shown(c))
            }
            Some(Detail::Record { of, told }) => recorded(store, of, &told, clean, s).map(shown),
            Some(Detail::Gone) | None => None,
        };
        got.unwrap_or_else(|| Work::refused(id, s.get(key!("chat.tool.gone")).to_owned()))
    }
}

/// 저장소의 앞뒤 내용을 견준다. 조각이 없거나 결과에 적힌 수와 다르면 `None`.
fn recorded(
    store: &UndoStore,
    of: Blobs,
    told: &ChangeTold,
    clean: &dyn Fn(&str) -> String,
    s: &Strings,
) -> Option<Compared> {
    let lang = of.lang;
    let (old, new) = of.read(store)?;
    let fits = match told {
        ChangeTold::Made { bytes } => {
            old.is_none() && new.as_ref().is_some_and(|n| n.len() == *bytes)
        }
        ChangeTold::Edited { .. } => old.is_some() && new.is_some(),
        ChangeTold::Deleted | ChangeTold::Same => false,
    };
    if !fits {
        return None;
    }
    let (old, new) = (old.unwrap_or_default(), new.unwrap_or_default());
    if let ChangeTold::Edited { added, removed } = told {
        let raw = ChangeKind::Edit(omk_agent::line_diff(&old, &new));
        if omk_desk::ask::count(&omk_desk::ask::rows(&raw)) != (*added, *removed) {
            return None;
        }
    }
    Some(compare::compare(&old, &new, lang, clean, s))
}

/// 세션 파일에 남은 호출 하나를 끝난 줄로 되살린다. `entries` 는 그 질문에서 바뀐 파일의 기록 가운데 아직 짝을 찾지 못한 것이다.
///
/// 어떻게 끝났는지는 `settled` 를 따른다. 옛 파일에는 없다 — 명령은 종료 코드로, 파일 변경은 결과의 글로 가르고, 나머지는 모른다고 한다.
pub fn revived(
    tool: &str,
    arguments: &str,
    text: &str,
    settled: Option<Settled>,
    entries: &mut Vec<Entry>,
    clean: &dyn Fn(&str) -> String,
) -> (Ended, Option<Detail>) {
    let real = settled.as_ref().and_then(|s| s.path.as_deref());
    let (mut end, detail) = guessed(tool, arguments, text, real, entries, clean);
    match settled {
        Some(Settled { how, ms, .. }) => {
            end.state = how.into();
            end.ms = ms;
        }
        None if was_rejected(text) => end.state = ToolState::Denied,
        None => {}
    }
    // 어떻게 끝났는지 모르는 것의 글은 결과가 아니라 까닭일 수 있다.
    if end.state == ToolState::Done {
        end.count = Tally::told(tool, arguments, text);
    }
    (end, detail)
}

/// 이 이름의 기록. 보이는 이름으로도 찾는데, 그렇게 보이는 파일이 여럿이면 짐작하지 않는다.
fn recorded_as(entries: &[Entry], path: &str, clean: &dyn Fn(&str) -> String) -> Option<usize> {
    if let Some(at) = entries.iter().position(|e| e.path == path) {
        return Some(at);
    }
    let shown = name(path, clean);
    let at = entries.iter().position(|e| name(&e.path, clean) == shown)?;
    let same = |e: &Entry| e.path == entries[at].path || name(&e.path, clean) != shown;
    entries.iter().all(same).then_some(at)
}

/// 결과의 글만 보고 되살린다. `real` 은 적어 둔 실제 파일 이름이다.
fn guessed(
    tool: &str,
    arguments: &str,
    text: &str,
    real: Option<&str>,
    entries: &mut Vec<Entry>,
    clean: &dyn Fn(&str) -> String,
) -> (Ended, Option<Detail>) {
    let output = || Detail::output(text, clean);
    let first = visible::name_plain(&omk_desk::shown::first_line(&clean(text)));
    match Op::of(tool) {
        Op::Cmd => {
            let code = exit_code(text);
            let detail = output();
            let e = Ended {
                state: match code {
                    Some(0) => ToolState::Done,
                    _ => ToolState::Failed,
                },
                result: first,
                code,
                detail: detail.is_some(),
                ..Ended::default()
            };
            (e, detail)
        }
        Op::Edit | Op::Delete => {
            let Some(ToldChange { path, what }) = omk_agent::told_change(text) else {
                let detail = output();
                let e = Ended {
                    result: first,
                    detail: detail.is_some(),
                    ..Ended::default()
                };
                return (e, detail);
            };
            let path = real.map_or(path, str::to_owned);
            // 아무것도 바꾸지 않은 것은 기록에도 없다.
            let entry = match what {
                ChangeTold::Same => None,
                _ => recorded_as(entries, &path, clean),
            };
            let entry = entry.map(|at| entries.remove(at));
            let (op, lines) = match &what {
                ChangeTold::Made { .. } => (Some(Op::Make), Some((made(arguments), 0))),
                ChangeTold::Edited { added, removed } => (None, Some((*added, *removed))),
                ChangeTold::Deleted => (None, Some((0, 0))),
                ChangeTold::Same => (None, None),
            };
            let detail = match (what, entry) {
                (ChangeTold::Deleted | ChangeTold::Same, _) => output(),
                (told, Some(e)) => Some(match Blobs::of(e) {
                    Some(of) => Detail::Record { of, told },
                    None => Detail::Gone,
                }),
                _ => Some(Detail::Gone),
            };
            let e = Ended {
                state: ToolState::Done,
                op,
                result: first,
                change: lines.map(|(added, removed)| Touched {
                    path: name(&path, clean),
                    added,
                    removed,
                }),
                detail: detail.is_some(),
                ..Ended::default()
            };
            (e, detail)
        }
        op => {
            let detail = output();
            let e = Ended {
                state: ToolState::Unknown,
                // 살아 있는 줄과 같다 — 읽은 내용은 줄에 적지 않는다.
                result: if op == Op::Server {
                    first
                } else {
                    String::new()
                },
                detail: detail.is_some(),
                ..Ended::default()
            };
            (e, detail)
        }
    }
}

/// 새 파일의 줄 수 — 호출의 인자에 적힌 내용에서 센다.
fn made(arguments: &str) -> usize {
    let v: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
    let content = v["content"].as_str().unwrap_or_default().to_owned();
    changed::lines(&ChangeKind::New(content)).0.len()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use omk_agent::How;

    use super::*;

    fn same(t: &str) -> String {
        t.to_owned()
    }

    #[test]
    fn a_long_output_loses_its_middle() {
        let Some(Detail::Output { text, cut }) = Detail::output("a\r\n\tb\u{1b}[2J", &same) else {
            panic!("출력이 없다");
        };
        assert!(
            !cut && text.starts_with("a\n\tb") && !text.contains('\u{1b}'),
            "{text}"
        );
        let long = format!("처음{}끝", "가\n".repeat(OUTPUT));
        let Some(Detail::Output { text, cut }) = Detail::output(&long, &same) else {
            panic!("출력이 없다");
        };
        assert!(cut && text.len() <= OUTPUT + 8, "{}", text.len());
        assert!(text.starts_with("처음") && text.ends_with("끝"));
        assert_eq!(Detail::output(" \n", &same), None);
        // 자르기 전에 가린다 — 잘린 자리에 걸친 값의 반쪽이 남지 않는다.
        let key = format!("{}SECRET{}", "a".repeat(OUTPUT / 2 - 3), "b".repeat(OUTPUT));
        let hide = |t: &str| t.replace("SECRET", "[REDACTED]");
        let Some(Detail::Output { text, .. }) = Detail::output(&key, &hide) else {
            panic!("출력이 없다");
        };
        assert!(!text.contains("SEC") && !text.contains("RET"));
    }

    #[test]
    fn the_oldest_is_dropped_first() {
        let works = Works::default();
        let big = || Detail::Output {
            text: "x".repeat(ALL / 4),
            cut: false,
        };
        for call in 1..=6 {
            works.add(call, big());
        }
        let kept = |w: &Works| (1..=6).filter(|c| w.get(*c).is_some()).collect::<Vec<_>>();
        assert_eq!(kept(&works), [3, 4, 5, 6]);
        // 같은 번호를 다시 넣어도 크기를 두 번 세지 않는다.
        works.add(6, big());
        assert_eq!(kept(&works), [3, 4, 5, 6]);
    }

    fn entry(path: &str, lost: bool) -> Entry {
        Entry {
            question: 1,
            path: path.into(),
            before: Some("앞".into()),
            after: Some("뒤".into()),
            mode: None,
            lost,
        }
    }

    #[test]
    fn a_past_call_is_read_from_what_it_told() {
        let mut entries = vec![entry("b", false), entry("a", false), entry("c", true)];
        let mut of = |tool: &str, text: &str| revived(tool, "{}", text, None, &mut entries, &same);
        let (e, d) = of("exec", "종료 코드: 3\n--- stdout ---\n1");
        assert!(
            e.state == ToolState::Failed
                && e.code == Some(3)
                && e.result == "종료 코드: 3"
                && d.is_some()
        );
        let (e, _) = of("exec", "사용자가 거절했습니다");
        assert_eq!((e.state, e.code), (ToolState::Failed, None));
        assert_eq!(of("exec", "종료 코드: 0").0.state, ToolState::Done);

        let (e, d) = of("edit", "고쳤습니다(+2 -1): a");
        let change = e.change.map(|c| (c.path, c.added, c.removed));
        assert_eq!(change, Some(("a".into(), 2, 1)));
        assert!(e.state == ToolState::Done && matches!(d, Some(Detail::Record { .. })));
        // 기록 하나를 두 번 쓰지 않는다. 담지 못한 것과 기록이 없는 것은 되살릴 수 없다.
        for text in [
            "고쳤습니다(+2 -1): a",
            "고쳤습니다(+1 -1): c",
            "고쳤습니다(+1 -1): z",
        ] {
            let (e, d) = of("edit", text);
            assert!(
                e.state == ToolState::Done && e.detail && d == Some(Detail::Gone),
                "{text}"
            );
        }
        let (e, d) = of("write", "이미 같은 내용입니다: b");
        assert!(e.state == ToolState::Done && e.change.is_none());
        assert!(matches!(d, Some(Detail::Output { .. })));
        let (e, _) = of("write", "파일이 없습니다: b");
        assert!(e.state == ToolState::Failed && e.change.is_none());
        let (e, d) = of("read", "내용");
        assert!(e.state == ToolState::Unknown && e.result.is_empty() && d.is_some());
        assert_eq!(e.count, None);
        // 사람이 거부한 것은 옛 파일에서도 글로 안다.
        for text in [
            "사용자가 명령 실행을 거부했습니다",
            "사용자가 파일 변경을 거절했습니다",
            "사용자가 이 MCP 도구 호출을 거절했습니다",
        ] {
            assert_eq!(of("notes__find", text).0.state, ToolState::Denied);
        }

        let args = r#"{"path":"n","content":"1\n2\n"}"#;
        let (e, _) = revived(
            "write",
            args,
            "새로 만들었습니다(4 bytes): n",
            None,
            &mut Vec::new(),
            &same,
        );
        assert_eq!((e.op, e.change.map(|c| c.added)), (Some(Op::Make), Some(2)));
    }

    /// 적어 둔 끝과 실제 파일 이름은 결과의 글보다 앞선다.
    #[test]
    fn what_was_written_down_is_believed() {
        let mut entries = vec![entry("dir/a", false)];
        let mut of = |tool: &str, text: &str, how, path: Option<&str>| {
            let settled = Settled {
                how,
                ms: Some(7),
                path: path.map(str::to_owned),
            };
            revived(tool, "{}", text, Some(settled), &mut entries, &same)
        };
        let (e, d) = of(
            "edit",
            "고쳤습니다(+2 -1): link/a",
            How::Done,
            Some("dir/a"),
        );
        assert_eq!((e.state, e.ms), (ToolState::Done, Some(7)));
        assert_eq!(e.change.unwrap().path, "dir/a");
        assert!(matches!(d, Some(Detail::Record { .. })));
        for (how, want) in [
            (How::Done, ToolState::Done),
            (How::Failed, ToolState::Failed),
            (How::Denied, ToolState::Denied),
        ] {
            let (e, _) = of("read", "내용", how, None);
            assert_eq!(e.state, want);
            // 끝난 것만 센다. 못 읽은 까닭은 읽은 줄이 아니다.
            let count = (want == ToolState::Done).then_some(Tally {
                of: Of::Lines,
                n: 1,
            });
            assert_eq!(e.count, count);
        }
    }

    /// 보이는 이름으로도 기록을 찾는다. 같게 보이는 파일이 여럿이면 찾지 않는다.
    #[test]
    fn a_record_is_found_by_the_name_that_is_shown() {
        let clean = |t: &str| t.replace("one", "*").replace("two", "*");
        let find = |paths: &[&str], path: &str| {
            let all: Vec<_> = paths.iter().map(|p| entry(p, false)).collect();
            recorded_as(&all, path, &clean)
        };
        assert_eq!(find(&["b", "k-one", "k-one"], "k-*"), Some(1));
        assert_eq!(find(&["k-one", "k-two"], "k-*"), None);
        assert_eq!(find(&["k-one", "k-two"], "k-two"), Some(1));
        assert_eq!(find(&["b"], "k-*"), None);
        // 줄의 이름도 같은 길로 보인다.
        let mut all = vec![entry("k-one", false)];
        let (e, _) = revived(
            "edit",
            "{}",
            "고쳤습니다(+2 -1): k-one",
            None,
            &mut all,
            &clean,
        );
        assert_eq!(e.change.unwrap().path, "k-*");
    }

    #[test]
    fn json_shape() {
        let no = serde_json::to_value(Work::refused(3, "x".into())).ok();
        let want = serde_json::json!({"accepted": false, "text": "x", "id": 3, "cut": false});
        assert_eq!(no, Some(want));
        assert_eq!(serde_json::to_value(Op::Cmd).ok(), Some("cmd".into()));
    }
}
