#![allow(clippy::unwrap_used)]
use super::*;
use std::path::PathBuf;

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tmp(tag: &str) -> Tmp {
    let d = std::env::temp_dir().join(format!("omk-undo-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Tmp(d)
}

const ID: &str = "12345678-1234-1234-1234-123456789abc";

fn record(path: &str, before: Option<&str>, after: Option<&str>) -> ChangeRecord {
    ChangeRecord {
        path: path.into(),
        before: before.map(str::to_owned),
        after: after.map(str::to_owned),
    }
}

#[test]
fn added_entries_survive_a_reopen_and_share_blobs() {
    let t = tmp("reopen");
    let mut store = UndoStore::open(&t.0, ID).unwrap();
    assert!(
        !t.0.join(format!("{ID}.undo")).exists(),
        "빈 저장소는 만들지 않는다"
    );
    store.add(1, &record("a.txt", None, Some("가\n"))).unwrap();
    store
        .add(1, &record("b.txt", Some("가\n"), Some("나\n")))
        .unwrap();
    store.add(2, &record("a.txt", Some("가\n"), None)).unwrap();
    let blobs = std::fs::read_dir(t.0.join(format!("{ID}.undo/blobs")))
        .unwrap()
        .count();
    assert_eq!(blobs, 2, "같은 내용은 조각 하나다");
    let again = UndoStore::open(&t.0, ID).unwrap();
    assert_eq!(again.all(), store.all());
    assert_eq!(again.last_question(), 2);
    assert_eq!(again.of(1).len(), 2);
    let sha = again.of(1)[0].after.clone().unwrap();
    assert_eq!(again.blob(&sha).unwrap(), "가\n");
    assert!(again.blob("../index.jsonl").is_err());
}

/// 너무 큰 파일은 앞이든 뒤든 담지 않고, 그 변경을 되돌릴 수 있다고 적지도 않는다.
#[test]
fn a_file_over_the_limit_is_not_kept() {
    let t = tmp("large");
    let mut store = UndoStore::open(&t.0, ID).unwrap();
    let max = usize::try_from(FILE_MAX).unwrap();
    let (fits, large) = ("a".repeat(max), "a".repeat(max + 1));
    assert!(store.add(1, &record("a", Some(&large), None)).is_err());
    assert!(store.add(1, &record("a", None, Some(&large))).is_err());
    assert!(store.all().is_empty());
    store.add(1, &record("a", None, Some(&fits))).unwrap();
    assert_eq!(store.all().len(), 1);
}

#[test]
fn undo_and_redo_follow_the_table() {
    let mut store = UndoStore::in_memory();
    for q in 1..=3 {
        store
            .add(q, &record("a.txt", Some("전"), Some("후")))
            .unwrap();
    }
    assert_eq!(store.next_undo(), Some(3));
    assert_eq!(store.next_redo(), None);
    store.mark(3, true).unwrap();
    store.mark(2, true).unwrap();
    assert_eq!(store.next_redo(), Some(2));
    store.mark(2, false).unwrap();
    assert_eq!(store.next_redo(), Some(3));
    // 되돌린 뒤 새 변경이 생기면 다시 할 수 없다.
    store
        .add(4, &record("a.txt", Some("후"), Some("새")))
        .unwrap();
    assert_eq!(store.next_redo(), None);
    assert_eq!(store.next_undo(), Some(4));
}

#[test]
fn broken_lines_are_skipped_and_told() {
    let t = tmp("broken");
    let root = t.0.join(format!("{ID}.undo"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("index.jsonl"),
        "{\"type\":\"change\",\"question\":1,\"path\":\"a\",\"before\":\"../../etc/passwd\",\"after\":null}\n깨짐\n",
    )
    .unwrap();
    let mut store = UndoStore::open(&t.0, ID).unwrap();
    assert!(store.all().is_empty());
    assert!(store.take_notice().unwrap().contains("깨진 줄 2개"));
    assert!(store.take_notice().is_none());
}

#[test]
fn sweep_only_removes_orphan_folders() {
    let t = tmp("sweep");
    let orphan = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
    std::fs::create_dir_all(t.0.join(format!("{orphan}.undo"))).unwrap();
    std::fs::create_dir_all(t.0.join(format!("{ID}.undo"))).unwrap();
    std::fs::write(t.0.join(format!("{ID}.jsonl")), "{}").unwrap();
    #[cfg(unix)]
    {
        let link = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
        std::os::unix::fs::symlink(
            t.0.join(format!("{ID}.undo")),
            t.0.join(format!("{link}.undo")),
        )
        .unwrap();
    }
    assert_eq!(sweep(&t.0), 1);
    assert!(!t.0.join(format!("{orphan}.undo")).exists());
    assert!(t.0.join(format!("{ID}.undo")).exists());
}
