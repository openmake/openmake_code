//! 확인 창에 보인 것만 읽어 만든 파일이 실제로 쓰인 파일과 바이트까지 같은가. 진짜 도구로 임시 폴더에 쓴다.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use omk_agent::{
    Access, Change, ChangeAnswer, ChangeKind, ChangePolicy, ChangeRecord, Restored, Tools,
};
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use serde_json::json;

use crate::change_confirm::described;

/// 반전된 토막 하나가 뜻하는 글.
fn marked(s: &str) -> Option<String> {
    let s = s.split_once('‹').map_or(s, |(s, _)| s);
    let mut out = String::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if c == '␣' {
            out.push(' ');
            continue;
        }
        let hex = |h: &str| char::from_u32(u32::from_str_radix(h, 16).ok()?);
        let (c, len) = match (c, rest.chars().next()?) {
            ('\\', 't') => ('\t', 1),
            ('\\', 'r') => ('\r', 1),
            ('\\', 'x') => (hex(rest.get(1..3)?)?, 3),
            ('\\', 'u') => {
                let end = rest.find('}')?;
                (hex(rest.get(2..end)?)?, end + 1)
            }
            _ => return None,
        };
        out.push(c);
        rest = &rest[len..];
    }
    Some(out)
}

/// 화면의 한 줄이 뜻하는 글.
pub(crate) fn meant(row: &str) -> Option<String> {
    let mut parts = row.split("\x1b[7m");
    let mut out = parts.next()?.to_owned();
    for p in parts {
        let (inverse, plain) = p.split_once("\x1b[27m")?;
        out.push_str(&marked(inverse)?);
        out.push_str(plain);
    }
    Some(out)
}

/// 앞 내용에 창의 글을 적용한 것. 창이 앞 내용과 맞지 않으면 `None`.
fn applied(before: Option<&str>, window: &str) -> Option<String> {
    let old: Vec<&str> = before.map(|b| b.split('\n').collect()).unwrap_or_default();
    let (mut at, mut out) = (0, Vec::new());
    for row in window.split('\n').skip(1) {
        let row = row.strip_suffix("\x1b[0m").unwrap_or(row);
        let color = ["\x1b[31m", "\x1b[32m", "\x1b[2m"];
        let row = color
            .iter()
            .find_map(|c| row.strip_prefix(c))
            .unwrap_or(row);
        let row = row.strip_prefix("  ")?;
        if let Some(n) = row.strip_prefix("⋯ 같은 줄 ") {
            let n: usize = n.strip_suffix('개')?.parse().ok()?;
            out.extend(old.get(at..at + n)?.iter().map(|s| (*s).to_owned()));
            at += n;
            continue;
        }
        let text = meant(row.get(2..)?)?;
        if row.starts_with("+ ") {
            out.push(text);
            continue;
        }
        if *old.get(at)? != text {
            return None;
        }
        at += 1;
        if !row.starts_with("- ") {
            out.push(text);
        }
    }
    (at == old.len()).then(|| out.join("\n"))
}

pub(crate) struct Folder(pub(crate) PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 씨앗이 같으면 같은 수열(xorshift).
pub(crate) struct Dice(pub(crate) u64);

impl Dice {
    pub(crate) fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 >> 33).unwrap() % n
    }

    /// 눈으로 헷갈리는 토막을 이어 붙인 글.
    pub(crate) fn text(&mut self, most: usize) -> String {
        const PARTS: [&str; 34] = [
            "\n",
            "\n",
            "\n",
            "\n",
            "\r\n",
            "\r\n",
            "\r",
            " ",
            " ",
            "  ",
            "\t",
            "\\t",
            "\\r",
            "\\n",
            "\\",
            "a",
            "a",
            "aa",
            "b",
            "가",
            "\u{1100}\u{1161}",
            "e\u{301}",
            "é",
            "\u{a0}",
            "\u{3164}",
            "\u{200b}",
            "\\u{200b}",
            "\u{202e}",
            "\u{feff}",
            "👩\u{200d}👧",
            "⚠\u{fe0f}",
            "\x1b[7m",
            "␣",
            "‹",
        ];
        (0..self.below(most + 1))
            .map(|_| PARTS[self.below(PARTS.len())])
            .collect()
    }
}

type Last<T> = Arc<Mutex<Option<T>>>;

#[test]
fn what_is_shown_is_what_is_written() {
    let root = std::env::temp_dir().join(format!("omk-shown-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let folder = Folder(root);
    let file = folder.0.join("a.txt");
    let (seen, log): (Last<Change>, Last<ChangeRecord>) = Default::default();
    let (s, l) = (seen.clone(), log.clone());
    let ask = ChangePolicy::Ask(Box::new(move |c| {
        *s.lock().unwrap() = Some(c);
        Box::pin(async { ChangeAnswer::Yes })
    }));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    let (mut written, mut refused) = (0, 0);
    rt.block_on(async {
        let core = BridgeCore::new(BridgeCoreOptions {
            folder: folder.0.to_str().unwrap().to_owned(),
            fs_timeout_ms: 5000,
            on_task_end: None,
        })
        .unwrap();
        let tools = Tools::new(core, 5000, ask).await.unwrap();
        let tools = tools.log_changes(Box::new(move |r| *l.lock().unwrap() = Some(r.clone())));
        for n in 0..2000 {
            let before = (dice.below(8) > 0).then(|| dice.text(40));
            match &before {
                Some(b) => std::fs::write(&file, b).unwrap(),
                None => drop(std::fs::remove_file(&file)),
            }
            let new = dice.text(12);
            let (tool, args) = match &before {
                Some(b) if !b.is_empty() && dice.below(3) > 0 => {
                    let cuts: Vec<usize> =
                        b.char_indices().map(|(i, _)| i).chain([b.len()]).collect();
                    let from = dice.below(cuts.len() - 1);
                    let to = (from + 1 + dice.below(6)).min(cuts.len() - 1);
                    let old = &b[cuts[from]..cuts[to]];
                    let all = dice.below(2) == 0;
                    (
                        "edit",
                        json!({"path": "a.txt", "old": old, "new": new, "replace_all": all}),
                    )
                }
                _ => ("write", json!({"path": "a.txt", "content": new})),
            };
            let r = tools.call(Access::Full, tool, &args.to_string()).await;
            let now = std::fs::read(&file).ok();
            let was = before.as_ref().map(|b| b.as_bytes().to_vec());
            let what = format!("{n}: {before:?} {tool} {args} → {r:?}");
            let Some(change) = seen.lock().unwrap().take() else {
                assert_eq!(now, was, "{what}");
                refused += 1;
                continue;
            };
            assert!(r.ok, "{what}");
            let old = before
                .as_deref()
                .filter(|_| !matches!(change.what, ChangeKind::New(_)));
            let shown = applied(old, &described(&change, None));
            assert_eq!(shown.map(String::into_bytes), now, "{what}");
            written += 1;

            let log = log.lock().unwrap().take().unwrap();
            let to = Restored {
                content: log.before.as_deref(),
                mode: log.mode,
                remade: false,
            };
            let still = |now: Option<&str>| now == log.after.as_deref();
            tools.restore(&log.path, to, still).await.unwrap();
            assert_eq!(std::fs::read(&file).ok(), was, "되돌리기 {what}");
        }
    });
    assert!(written > 1000 && refused > 50, "{written} {refused}");
}
