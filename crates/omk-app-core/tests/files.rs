//! 작업 폴더를 보는 명령 셋의 값 — 화면과 정한 모양, 한도, 가리기.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use omk_agent::{ChangePolicy, Redactor, Tools};
use omk_app_core::code::{self, Line};
use omk_app_core::files::{Page, Paths, Tree};
use omk_app_core::l10n::{Lang, Strings};
use omk_app_core::look::Look;
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_desk::undo_store::UndoStore;
use serde_json::json;

const KEY: &str = "sk-test-0123456789";

struct Bed {
    dir: PathBuf,
    rt: tokio::runtime::Runtime,
}

impl Drop for Bed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Bed {
    fn new(tag: &str) -> Bed {
        let dir = std::env::temp_dir().join(format!("omk-files-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        Bed { dir, rt }
    }

    fn put(&self, name: &str, text: impl AsRef<[u8]>) {
        std::fs::write(self.dir.join(name), text).unwrap();
    }

    fn look(&self, lang: Lang) -> Look {
        let core = BridgeCore::new(BridgeCoreOptions {
            folder: self.dir.to_str().unwrap().to_owned(),
            fs_timeout_ms: 5000,
            on_task_end: None,
        });
        let tools = Tools::new(core.unwrap(), 5000, ChangePolicy::Allow);
        let tools = self.rt.block_on(tools).unwrap();
        let desk = omk_desk::desk::Look {
            tools: Arc::new(tools.hiding(Redactor::new([KEY.to_owned()]))),
            undo: Arc::new(Mutex::new(UndoStore::in_memory())),
            unused: Arc::new([]),
            subagents: false,
        };
        Look::new(desk, Strings::new(lang), self.rt.handle().clone())
    }

    fn page(&self, path: &str, from: usize) -> Page {
        let read = Page::read(self.look(Lang::Ko), path.into(), from);
        self.rt.block_on(read)
    }

    fn tree(&self, folder: &str) -> Tree {
        let read = Tree::read(self.look(Lang::Ko), folder.into());
        self.rt.block_on(read)
    }

    fn paths(&self) -> Paths {
        self.rt.block_on(Paths::read(self.look(Lang::Ko)))
    }
}

fn plain(line: &Line) -> String {
    line.iter().map(|s| s.s.as_str()).collect()
}

fn text(p: &Page) -> Vec<String> {
    p.lines.iter().map(plain).collect()
}

/// 화면이 받는 모양 그대로.
#[test]
fn the_values_have_the_agreed_shape() {
    let bed = Bed::new("shape");
    std::fs::create_dir(bed.dir.join("src")).unwrap();
    bed.put(".env", "x");
    bed.put("a.rs", "// 말\nlet n = 1;\n");
    assert_eq!(
        json!(bed.tree("")),
        json!({
            "accepted": true, "folder": "", "more": false, "hidden": 1,
            "entries": [{"name": "src", "dir": true}, {"name": "a.rs", "dir": false}],
        })
    );
    let page = json!(bed.page("a.rs", 2));
    assert_eq!(
        page["lines"][0][0],
        json!({"s": "let", "k": "kw"}),
        "{page}"
    );
    let mut rest = page;
    rest.as_object_mut().unwrap().remove("lines");
    assert_eq!(
        rest,
        json!({
            "accepted": true, "path": "a.rs", "state": "text", "total": 2, "from": 2,
            "more": false, "plain": false,
        })
    );
    assert_eq!(
        json!(bed.paths()),
        json!({"accepted": true, "files": ["a.rs"], "more": false, "hidden": 1})
    );
    for (name, body, state) in [
        ("bin", &b"\0"[..], json!("binary")),
        ("empty", b"", json!("text")),
    ] {
        bed.put(name, body);
        let p = json!(bed.page(name, 1));
        assert_eq!(
            (&p["state"], &p["total"], &p["lines"], &p["more"]),
            (&state, &json!(0), &json!([]), &json!(false))
        );
    }
    std::fs::File::create(bed.dir.join("big"))
        .unwrap()
        .set_len(8 * 1024 * 1024 + 1)
        .unwrap();
    assert_eq!(json!(bed.page("big", 1))["state"], "big");
    assert_eq!(json!(bed.page("없음", 1))["state"], "none");
}

/// 거절한 까닭은 화면의 말로, 물은 것과 함께.
#[test]
fn refusals_speak_the_language_of_the_screen() {
    let bed = Bed::new("why");
    bed.put(".env", "x");
    let mut seen = std::collections::BTreeSet::new();
    for lang in [Lang::Ko, Lang::En] {
        let page = |p: &str| bed.rt.block_on(Page::read(bed.look(lang), p.into(), 1));
        let tree = |p: &str| bed.rt.block_on(Tree::read(bed.look(lang), p.into()));
        let pages = [".env", "../x", ""].map(|p| (p.to_owned(), page(p)));
        for (p, got) in pages {
            assert!(!got.accepted && got.path == p && got.lines.is_empty());
            seen.insert(got.text.unwrap());
        }
        let trees = [".git", "..", "없음", ".env/.."].map(|p| (p.to_owned(), tree(p)));
        for (p, got) in trees {
            assert_eq!((got.folder.as_str(), got.entries.len()), (p.as_str(), 0));
            if !got.accepted {
                seen.insert(got.text.unwrap());
            }
        }
    }
    // 비밀, 밖, 파일이 아님, 없는 폴더 — 두 말로.
    assert_eq!(seen.len(), 8, "{seen:?}");
    assert!(!seen.iter().any(|t| t.starts_with("files.")), "{seen:?}");
}

/// 이어 읽은 것을 모으면 전체와 같고, 가운데부터 읽어도 색이 같다.
#[test]
fn a_long_file_comes_in_parts() {
    let bed = Bed::new("parts");
    let body: String = (1..=4_500)
        .map(|i| match i {
            1_990 => "/* 여기부터\n".to_owned(),
            2_010 => "여기까지 */\n".to_owned(),
            _ => format!("let a{i} = {i};\n"),
        })
        .collect();
    bed.put("long.rs", &body);
    let mut all = Vec::new();
    let mut parts = Vec::new();
    loop {
        let p = bed.page("long.rs", all.len() + 1);
        assert_eq!((p.total, p.from), (4_500, all.len() + 1));
        parts.push(p.lines.len());
        all.extend(p.lines);
        if !p.more {
            break;
        }
    }
    assert_eq!(parts, [2_000, 2_000, 500]);
    let whole = code::paint(code::of_path("long.rs"), body.trim_end(), code::View::ALL);
    assert_eq!(all, whole.lines);
    // 0 은 처음부터, 끝을 넘으면 빈 것.
    assert_eq!(bed.page("long.rs", 0), bed.page("long.rs", 1));
    for from in [4_501, usize::MAX] {
        let p = bed.page("long.rs", from);
        assert_eq!((p.accepted, p.more, p.lines.len()), (true, false, 0));
    }
    assert_eq!(bed.page("long.rs", 4_500).lines.len(), 1);
    // 마지막 한 줄만 남아도 더 있다고 말한다.
    let p = bed.page("long.rs", 2_500);
    assert_eq!((p.lines.len(), p.more), (2_000, true));
}

#[test]
fn wide_and_heavy_files_are_cut() {
    let bed = Bed::new("wide");
    let wide = "가".repeat(2_001);
    bed.put("wide.txt", format!("{wide}\n끝"));
    let p = bed.page("wide.txt", 1);
    assert_eq!(
        (text(&p), p.plain),
        (vec!["가".repeat(2_000), "끝".into()], true)
    );
    // 한 줄이 1KB 면 256줄에서 멈춘다.
    bed.put("heavy.txt", format!("{}\n", "a".repeat(1024)).repeat(300));
    let p = bed.page("heavy.txt", 1);
    assert_eq!((p.lines.len(), p.more, p.total), (256, true, 300));
    // 색은 512KB 까지.
    bed.put("huge.rs", "let a = 1;\n".repeat(60_000));
    let p = bed.page("huge.rs", 1);
    assert_eq!((p.plain, p.lines[0].len(), p.total), (true, 1, 60_000));
}

#[test]
fn lines_are_shown_as_they_are_but_nothing_hides() {
    let bed = Bed::new("text");
    bed.put("crlf.txt", "a\r\nb\r\n");
    bed.put("bare.txt", "a\n\n");
    bed.put("odd.txt", "\tx\u{202e}y\rz\u{1b}[31m");
    bed.put("euc.txt", [0xb0, 0xa1]);
    let p = bed.page("crlf.txt", 1);
    assert_eq!((text(&p), p.total), (vec!["a".to_owned(), "b".into()], 2));
    assert_eq!(text(&bed.page("bare.txt", 1)), ["a", ""]);
    let odd = &text(&bed.page("odd.txt", 1))[0];
    assert!(odd.starts_with("\tx") && odd.contains("[31m"), "{odd:?}");
    assert!(!odd.contains(['\u{202e}', '\r', '\u{1b}']), "{odd:?}");
    assert!(text(&bed.page("euc.txt", 1))[0].contains('\u{fffd}'));
}

/// 아는 비밀은 자르기 전에 가린다 — 줄의 한도에 걸친 것도 앞부분이 새지 않는다.
#[test]
fn known_secrets_do_not_reach_the_screen() {
    let bed = Bed::new("secret");
    let edge = "a".repeat(1_990);
    bed.put("k.toml", format!("key = \"{KEY}\"\n{edge}{KEY}\n"));
    let p = bed.page("k.toml", 1);
    let all = text(&p).join("\n");
    assert!(all.contains("[REDACTED]"), "{all}");
    assert!(!all.contains("sk-test"), "{all}");
    assert_eq!(p.total, 2);
}

/// 보이지 않는 글자가 든 이름은 내놓지 않는다. 이어 그린 그림 글자는 그대로다.
#[cfg(unix)]
#[test]
fn names_that_can_deceive_are_not_listed() {
    let bed = Bed::new("names");
    for n in [
        "a  b.txt",
        "가족👨\u{200d}👩.txt",
        "x\u{202e}txt.exe",
        "줄\n바꿈",
        "a\u{3164}.txt",
    ] {
        bed.put(n, "");
    }
    let t = bed.tree("");
    let names: Vec<_> = t.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["a  b.txt", "가족👨\u{200d}👩.txt"]);
    assert_eq!(t.hidden, 3);
    let found = bed.paths();
    assert_eq!(
        (found.hidden, found.files),
        (3, names.iter().map(|n| (*n).to_owned()).collect())
    );
}

#[test]
fn a_crowded_folder_is_cut() {
    let bed = Bed::new("many");
    for i in 0..2_000 {
        bed.put(&format!("{i}"), "");
    }
    let t = bed.tree("");
    assert_eq!((t.entries.len(), t.more), (2_000, false));
    // 늦은 이름의 폴더도 잘리지 않고 앞에 온다.
    std::fs::create_dir(bed.dir.join("zz")).unwrap();
    let t = bed.tree("");
    assert_eq!((t.entries.len(), t.more), (2_000, true));
    assert_eq!((t.entries[0].name.as_str(), t.entries[0].dir), ("zz", true));
}
