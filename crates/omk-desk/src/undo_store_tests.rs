#![allow(clippy::unwrap_used)]
use std::collections::BTreeMap;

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
        path: path.to_owned(),
        before: before.map(str::to_owned),
        after: after.map(str::to_owned),
        mode: None,
        lost: false,
    }
}

fn all_of(store: &mut UndoStore, question: usize, undone: bool) {
    let paths = store.of(question).into_iter().map(|e| e.path).collect();
    store
        .mark(question, undone, paths, BTreeMap::new(), (0, &[]))
        .unwrap();
}

#[test]
fn added_entries_survive_a_reopen_and_share_blobs() {
    let t = tmp("reopen");
    let mut store = UndoStore::open(&t.0, ID);
    assert!(
        !t.0.join(format!("{ID}.undo")).exists(),
        "빈 저장소는 만들지 않는다"
    );
    store.add(1, &record("a.txt", None, Some("가\n")));
    store.add(1, &record("b.txt", Some("가\n"), Some("나\n")));
    store.add(2, &record("a.txt", Some("가\n"), None));
    let blobs = std::fs::read_dir(t.0.join(format!("{ID}.undo/blobs")))
        .unwrap()
        .count();
    assert_eq!(blobs, 2, "같은 내용은 조각 하나다");
    let again = UndoStore::open(&t.0, ID);
    assert_eq!(again.all(), store.all());
    assert_eq!(again.last_question(), 2);
    assert_eq!(again.of(1).len(), 2);
    let sha = again.of(1)[0].after.clone().unwrap();
    assert_eq!(again.blob(&sha).unwrap(), "가\n");
    assert!(again.blob("../index.jsonl").is_err());
}

/// 너무 큰 파일은 앞이든 뒤든 담지 않는다. 바뀐 것은 되돌릴 수 없다고 적는다.
#[test]
fn a_file_over_the_limit_is_not_kept() {
    let t = tmp("large");
    let mut store = UndoStore::open(&t.0, ID);
    let max = usize::try_from(FILE_MAX).unwrap();
    let (fits, large) = ("a".repeat(max), "a".repeat(max + 1));
    store.add(1, &record("a", Some(&large), None));
    store.add(1, &record("a", None, Some(&large)));
    assert!(
        store
            .all()
            .iter()
            .all(|e| e.lost && e.before.is_none() && e.after.is_none())
    );
    assert!(store.take_notice().unwrap().contains("너무 큽니다"));
    store.add(1, &record("a", None, Some(&fits)));
    assert_eq!(store.all().len(), 3);
    assert!(!store.all()[2].lost);
    // 다시 열어도 못 담은 것을 안다.
    assert_eq!(UndoStore::open(&t.0, ID).all(), store.all());
}

#[test]
fn undo_and_redo_follow_the_table() {
    let mut store = UndoStore::in_memory();
    for q in 1..=3 {
        store.add(q, &record("a.txt", Some("전"), Some("후")));
    }
    assert_eq!(store.next_undo(), Some(3));
    assert_eq!(store.next_redo(), None);
    all_of(&mut store, 3, true);
    all_of(&mut store, 2, true);
    assert_eq!(store.next_redo(), Some(2));
    all_of(&mut store, 2, false);
    assert_eq!(store.next_redo(), Some(3));
    // 되돌린 뒤 새 변경이 생기면 다시 할 수 없다.
    store.add(4, &record("a.txt", Some("후"), Some("새")));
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
    let mut store = UndoStore::open(&t.0, ID);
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

/// 끊긴 마지막 줄과 읽을 수 없는 목록 — 어느 쪽이든 대화는 열리고 까닭을 알린다.
#[test]
fn a_damaged_list_does_not_stop_the_session() {
    let t = tmp("damaged");
    let mut store = UndoStore::open(&t.0, ID);
    store.add(1, &record("가.txt", None, Some("1")));
    store.add(2, &record("가.txt", Some("1"), Some("2")));
    let index = t.0.join(format!("{ID}.undo/index.jsonl"));
    let mut bytes = std::fs::read(&index).unwrap();
    let cut = bytes
        .iter()
        .rposition(|b| *b == "가".as_bytes()[0])
        .unwrap()
        + 1;
    bytes.truncate(cut);
    std::fs::write(&index, &bytes).unwrap();
    let mut again = UndoStore::open(&t.0, ID);
    assert_eq!(again.next_undo(), Some(1));
    assert!(again.take_notice().unwrap().contains("깨진 줄 1개"));
    // 끊긴 줄 뒤에 이어 적어도 새 줄은 읽힌다.
    again.add(2, &record("나.txt", None, Some("3")));
    assert_eq!(UndoStore::open(&t.0, ID).next_undo(), Some(2));

    std::fs::remove_file(&index).unwrap();
    std::fs::create_dir(&index).unwrap();
    let mut other = UndoStore::open(&t.0, ID);
    let told = other.take_notice().unwrap();
    assert!(
        told.contains("이 창에서 바꾼 것만") && told.contains(".undo"),
        "{told}"
    );
    other.add(1, &record("다.txt", None, Some("4")));
    assert_eq!(other.next_undo(), Some(1));
    assert!(other.take_notice().is_none());
}

/// 못 되돌린 파일은 남고, 하나도 못 되돌린 질문은 지나갈 수 있다.
#[test]
fn what_could_not_be_undone_stays_and_can_be_passed() {
    let t = tmp("partial");
    let mut store = UndoStore::open(&t.0, ID);
    store.add(1, &record("a", None, Some("1")));
    store.add(2, &record("a", Some("1"), Some("2")));
    store.add(2, &record("b", None, Some("3")));
    let b = BTreeMap::from([("b".to_owned(), 0o600)]);
    store
        .mark(2, true, vec!["b".to_owned()], b, (0, &[]))
        .unwrap();
    for store in [&mut store, &mut UndoStore::open(&t.0, ID)] {
        let paths = |store: &UndoStore, redo| -> Vec<String> {
            store.left(2, redo).into_iter().map(|e| e.path).collect()
        };
        assert_eq!(store.next_undo(), Some(2));
        assert_eq!(
            (paths(store, false), paths(store, true)),
            (vec!["a".to_owned()], vec!["b".to_owned()])
        );
        assert_eq!(store.next_redo(), Some(2));
        assert_eq!(
            (store.mode(2, "b"), store.mode(2, "a")),
            (Some(0o600), None)
        );
        assert!(store.pass(2, false));
        assert_eq!(store.next_undo(), Some(1));
        assert_eq!(
            store.next_redo(),
            Some(2),
            "되돌리기를 지나가도 다시 하기는 그대로다"
        );
        // 더 갈 곳이 없으면 처음부터 다시 본다.
        assert!(!store.pass(1, false));
        assert_eq!(store.next_undo(), Some(2));
    }
}

/// 더 앞의 질문을 되돌린 뒤에도 지나간 질문에 다시 닿는다 — 그 사이 막던 까닭을 치웠을 수 있다.
#[test]
fn a_passed_question_is_reached_again() {
    let t = tmp("again");
    let mut store = UndoStore::open(&t.0, ID);
    store.add(1, &record("a", None, Some("1")));
    store.add(2, &record("b", None, Some("2")));
    assert_eq!(store.next(false), Some(2));
    assert!(store.pass(2, false));
    assert_eq!(store.next(false), Some(1));
    let a = vec!["a".to_owned()];
    store.mark(1, true, a, BTreeMap::new(), (0, &[])).unwrap();
    assert_eq!(store.next(false), Some(2));
}

/// 되돌릴 수 없는 변경도 마지막 질문이다 — 그 앞 질문으로 넘어가지 않는다.
#[test]
fn a_question_with_only_lost_changes_is_the_last_one() {
    let t = tmp("lost");
    let mut store = UndoStore::open(&t.0, ID);
    store.add(1, &record("a", None, Some("1")));
    let mut lost = record("img\x1b.png", None, None);
    lost.lost = true;
    store.add(2, &lost);
    let told = store.take_notice().unwrap();
    assert!(
        told.contains("되돌릴 수 없습니다: img") && !told.contains('\x1b'),
        "{told}"
    );
    assert_eq!(store.next_undo(), Some(2));
    assert_eq!(UndoStore::open(&t.0, ID).next_undo(), Some(2));
}

/// 다시 열어도 마지막 질문 뒤에 되돌린 것을 안다. 그 뒤에 물었으면 이미 알린 것이다.
#[test]
fn what_was_undone_after_the_last_question_is_known_again() {
    let t = tmp("untold");
    let mut store = UndoStore::open(&t.0, ID);
    store.add(1, &record("a", None, Some("1")));
    store.add(1, &record("b", None, Some("1")));
    let (a, both) = (vec!["a".to_owned()], vec!["a".to_owned(), "b".to_owned()]);
    let mut mark = |undone, paths: &[String], seen: (usize, &[String])| {
        let paths = paths.to_vec();
        store.mark(1, undone, paths, BTreeMap::new(), seen).unwrap();
    };
    mark(true, &both, (1, &a));
    mark(false, &both, (2, &both));
    // 이미 그 내용이라 바꾼 것이 없으면 알릴 것도 없다.
    mark(true, &both, (2, &[]));
    let mut again = UndoStore::open(&t.0, ID);
    let of = |asked| -> Vec<Moved> { again.moved_after(asked).cloned().collect() };
    let redone = Moved {
        redo: true,
        asked: 2,
        paths: both.clone(),
    };
    assert_eq!(of(3), []);
    assert_eq!(of(2), [redone]);
    assert_eq!(of(1).len(), 2);
    assert!(again.take_notice().is_none());
}

/// 되돌린 것은 밖에서 바뀐 것이 아니다 — 지금 있어야 할 내용은 남은 변경의 끝이다.
#[test]
fn what_should_be_there_follows_undo_and_redo() {
    let mut store = UndoStore::in_memory();
    store.add(1, &record("a", Some("0"), Some("1")));
    store.add(2, &record("a", Some("1"), Some("2")));
    store.add(2, &record("new", None, Some("n")));
    let text = |store: &UndoStore, path: &str| {
        let sha = store.settled(path)?.map(str::to_owned);
        Some(sha.map(|sha| store.blob(&sha).unwrap()))
    };
    let some = |s: &str| Some(Some(s.to_owned()));
    assert_eq!(text(&store, "a"), some("2"));
    all_of(&mut store, 2, true);
    assert_eq!(
        (text(&store, "a"), text(&store, "new")),
        (some("1"), Some(None))
    );
    all_of(&mut store, 1, true);
    assert_eq!(text(&store, "a"), some("0"));
    all_of(&mut store, 1, false);
    assert_eq!(text(&store, "a"), some("1"));
    let lost = ChangeRecord {
        lost: true,
        ..record("a", None, None)
    };
    store.add(3, &lost);
    assert_eq!((text(&store, "a"), text(&store, "없음")), (None, None));
}
