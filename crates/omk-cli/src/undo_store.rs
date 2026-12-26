//! 되돌리기 저장소 — 세션마다 `<id>.undo/`에 내용 조각과 목록을 둔다. 조각을 먼저 쓰고 줄을 덧붙인다.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use omk_agent::ChangeRecord;
use omk_bridge_conn::sha256_hex;
use serde_json::{Value, json};

use crate::private_file::{append_to, folder_ok, look, private_dir, write_new};

pub(crate) const FILE_MAX: u64 = 8 << 20;
pub(crate) const TOTAL_MAX: u64 = 256 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) question: usize,
    pub(crate) path: String,
    /// 내용 조각의 sha256(16진). 없던 파일이면 None.
    pub(crate) before: Option<String>,
    pub(crate) after: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Change(usize),
    Undone(usize),
    Redone(usize),
}

pub(crate) struct UndoStore {
    /// `<id>.undo` 폴더. 저장하지 않는 대화면 None.
    dir: Option<PathBuf>,
    entries: Vec<Entry>,
    events: Vec<Event>,
    dropped: BTreeSet<usize>,
    /// 저장하지 않는 대화의 조각.
    memory: BTreeMap<String, String>,
    /// 조각 크기 — 상한 계산용.
    sizes: BTreeMap<String, u64>,
    notice: Option<String>,
}

impl UndoStore {
    /// `<세션 폴더>/<id>.undo/`를 연다. 폴더가 없으면 만들지 않는다 — 첫 add 때 만든다.
    pub(crate) fn open(dir: &Path, id: &str) -> Result<UndoStore, String> {
        let root = dir.join(format!("{id}.undo"));
        let mut store = UndoStore {
            dir: Some(root.clone()),
            entries: Vec::new(),
            events: Vec::new(),
            dropped: BTreeSet::new(),
            memory: BTreeMap::new(),
            sizes: BTreeMap::new(),
            notice: None,
        };
        if !folder_ok(&root)? {
            return Ok(store);
        }
        let index = root.join("index.jsonl");
        let Some(meta) = look(&index)? else {
            return Ok(store);
        };
        if !meta.is_file() {
            return Err(format!("파일이 아닙니다: {}", index.display()));
        }
        let text = std::fs::read_to_string(&index)
            .map_err(|e| format!("되돌리기 목록을 읽지 못했습니다: {e}"))?;
        let mut broken = 0;
        for line in text.lines() {
            if !line.is_empty() && !store.apply(line) {
                broken += 1;
            }
        }
        if broken > 0 {
            store.notice = Some(format!(
                "되돌리기 목록의 깨진 줄 {broken}개를 건너뛰었습니다"
            ));
        }
        for e in &store.entries {
            for sha in [&e.before, &e.after].into_iter().flatten() {
                if let Ok(Some(m)) = look(&root.join("blobs").join(sha)) {
                    store.sizes.insert(sha.clone(), m.len());
                }
            }
        }
        Ok(store)
    }

    /// 저장하지 않는 대화용.
    pub(crate) fn in_memory() -> UndoStore {
        UndoStore {
            dir: None,
            entries: Vec::new(),
            events: Vec::new(),
            dropped: BTreeSet::new(),
            memory: BTreeMap::new(),
            sizes: BTreeMap::new(),
            notice: None,
        }
    }

    fn apply(&mut self, line: &str) -> bool {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return false;
        };
        let question = v.get("question").and_then(Value::as_u64);
        let Some(question) = question.and_then(|q| usize::try_from(q).ok()) else {
            return false;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("change") => {
                let sha = |k: &str| match v.get(k) {
                    Some(Value::Null) => Some(None),
                    Some(Value::String(s)) if valid_sha(s) => Some(Some(s.clone())),
                    _ => None,
                };
                let (Some(path), Some(before), Some(after)) = (
                    v.get("path").and_then(Value::as_str),
                    sha("before"),
                    sha("after"),
                ) else {
                    return false;
                };
                self.entries.push(Entry {
                    question,
                    path: path.to_owned(),
                    before,
                    after,
                });
                self.events.push(Event::Change(question));
                true
            }
            Some("undone") => {
                self.events.push(Event::Undone(question));
                true
            }
            Some("redone") => {
                self.events.push(Event::Redone(question));
                true
            }
            Some("dropped") => {
                self.dropped.insert(question);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn add(&mut self, question: usize, r: &ChangeRecord) -> Result<(), String> {
        for content in [&r.before, &r.after].into_iter().flatten() {
            if content.len() as u64 > FILE_MAX {
                return Err("파일이 너무 커서 되돌리기 자료를 남기지 못했습니다".to_owned());
            }
        }
        let before = self.put(r.before.as_deref())?;
        let after = self.put(r.after.as_deref())?;
        let entry = Entry {
            question,
            path: r.path.clone(),
            before,
            after,
        };
        self.append(&json!({
            "type": "change",
            "question": question,
            "path": entry.path,
            "before": entry.before,
            "after": entry.after,
        }))?;
        self.entries.push(entry);
        self.events.push(Event::Change(question));
        self.enforce(question)
    }

    fn put(&mut self, content: Option<&str>) -> Result<Option<String>, String> {
        let Some(content) = content else {
            return Ok(None);
        };
        let sha = sha256_hex(content.as_bytes());
        self.sizes.insert(sha.clone(), content.len() as u64);
        match &self.dir {
            None => {
                self.memory.insert(sha.clone(), content.to_owned());
            }
            Some(root) => {
                private_dir(root)?;
                private_dir(&root.join("blobs"))?;
                let path = root.join("blobs").join(&sha);
                if look(&path)?.is_none() {
                    match write_new(&path, content, true) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(format!("되돌리기 조각을 쓰지 못했습니다: {e}")),
                    }
                }
            }
        }
        Ok(Some(sha))
    }

    fn append(&self, line: &Value) -> Result<(), String> {
        let Some(root) = &self.dir else {
            return Ok(());
        };
        private_dir(root)?;
        let index = root.join("index.jsonl");
        let text = format!("{line}\n");
        // append_to는 상한을 넘으면 말없이 Ok다 — 크기를 직접 본다.
        let len = look(&index)?.map_or(0, |m| m.len());
        // 쓰다 꺼져 마지막 줄이 줄바꿈 없이 끊겼으면 먼저 줄을 바꾼다.
        let text = if len > 0 && !ends_with_newline(&index) {
            format!("\n{text}")
        } else {
            text
        };
        if len + text.len() as u64 > TOTAL_MAX {
            return Err("되돌리기 목록이 너무 큽니다".to_owned());
        }
        append_to(&index, &text, TOTAL_MAX)
    }

    fn enforce(&mut self, just_added: usize) -> Result<(), String> {
        loop {
            let referenced: BTreeSet<&str> = self
                .entries
                .iter()
                .filter(|e| !self.dropped.contains(&e.question))
                .flat_map(|e| [&e.before, &e.after])
                .flatten()
                .map(String::as_str)
                .collect();
            let total: u64 = referenced
                .iter()
                .map(|sha| self.sizes.get(*sha).copied().unwrap_or(0))
                .sum();
            if total <= TOTAL_MAX {
                return Ok(());
            }
            let Some(earliest) = self
                .entries
                .iter()
                .map(|e| e.question)
                .filter(|q| *q != just_added && !self.dropped.contains(q))
                .min()
            else {
                return Ok(());
            };
            self.append(&json!({"type": "dropped", "question": earliest}))?;
            self.dropped.insert(earliest);
            self.notice = Some(format!(
                "되돌리기 자료가 상한을 넘어 질문 {earliest}의 것을 버렸습니다"
            ));
            self.sweep_blobs();
        }
    }

    fn sweep_blobs(&mut self) {
        let referenced: BTreeSet<String> = self
            .entries
            .iter()
            .filter(|e| !self.dropped.contains(&e.question))
            .flat_map(|e| [&e.before, &e.after])
            .flatten()
            .cloned()
            .collect();
        self.memory.retain(|sha, _| referenced.contains(sha));
        if let Some(root) = &self.dir {
            let blobs = root.join("blobs");
            for e in std::fs::read_dir(&blobs).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if valid_sha(&name) && !referenced.contains(&name) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }

    /// 그 질문의 것(쓴 차례).
    pub(crate) fn of(&self, question: usize) -> Vec<Entry> {
        if self.dropped.contains(&question) {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter(|e| e.question == question)
            .cloned()
            .collect()
    }

    pub(crate) fn all(&self) -> &[Entry] {
        &self.entries
    }

    pub(crate) fn blob(&self, sha: &str) -> Result<String, String> {
        if !valid_sha(sha) {
            return Err("되돌리기 조각의 이름이 올바르지 않습니다".to_owned());
        }
        let text = match &self.dir {
            None => self
                .memory
                .get(sha)
                .cloned()
                .ok_or_else(|| "되돌리기 조각이 없습니다".to_owned())?,
            Some(root) => std::fs::read_to_string(root.join("blobs").join(sha))
                .map_err(|_| "되돌리기 조각을 읽지 못했습니다".to_owned())?,
        };
        if sha256_hex(text.as_bytes()) != sha {
            return Err("되돌리기 조각이 깨졌습니다".to_owned());
        }
        Ok(text)
    }

    /// 가장 큰 질문 번호(없으면 0).
    pub(crate) fn last_question(&self) -> usize {
        self.entries.iter().map(|e| e.question).max().unwrap_or(0)
    }

    fn undone(&self) -> BTreeSet<usize> {
        let mut undone = BTreeSet::new();
        for event in &self.events {
            match event {
                Event::Undone(q) => {
                    undone.insert(*q);
                }
                Event::Redone(q) => {
                    undone.remove(q);
                }
                Event::Change(_) => {}
            }
        }
        undone
    }

    /// `/undo`가 되돌릴 질문.
    pub(crate) fn next_undo(&self) -> Option<usize> {
        let undone = self.undone();
        self.entries
            .iter()
            .map(|e| e.question)
            .filter(|q| !self.dropped.contains(q) && !undone.contains(q))
            .max()
    }

    /// `/redo`가 다시 할 질문 — 마지막 change 뒤에 되돌린 것 가운데 가장 이른 것.
    pub(crate) fn next_redo(&self) -> Option<usize> {
        let last_change = self
            .events
            .iter()
            .rposition(|e| matches!(e, Event::Change(_)))?;
        let undone = self.undone();
        self.events[last_change + 1..]
            .iter()
            .filter_map(|e| match e {
                Event::Undone(q) if undone.contains(q) && !self.dropped.contains(q) => Some(*q),
                _ => None,
            })
            .min()
    }

    pub(crate) fn mark(&mut self, question: usize, undone: bool) -> Result<(), String> {
        let kind = if undone { "undone" } else { "redone" };
        self.append(&json!({"type": kind, "question": question}))?;
        self.events.push(if undone {
            Event::Undone(question)
        } else {
            Event::Redone(question)
        });
        Ok(())
    }

    /// 상한을 넘겨 버린 것이 있으면 한 번 알릴 글.
    pub(crate) fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }
}

fn ends_with_newline(p: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(p) else {
        return true;
    };
    if f.seek(SeekFrom::End(-1)).is_err() {
        return true;
    }
    let mut byte = [0_u8; 1];
    f.read_exact(&mut byte).is_ok() && byte[0] == b'\n'
}

fn valid_sha(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 세션 폴더에서 주인(`<id>.jsonl`) 없는 `<id>.undo`를 지운다 — 지운 수.
pub(crate) fn sweep(dir: &Path) -> usize {
    let mut gone = 0;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".undo") else {
            continue;
        };
        if id.len() != 36 {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            continue;
        }
        if std::fs::symlink_metadata(dir.join(format!("{id}.jsonl"))).is_ok() {
            continue;
        }
        if std::fs::remove_dir_all(e.path()).is_ok() {
            gone += 1;
        }
    }
    gone
}

#[cfg(test)]
#[path = "undo_store_tests.rs"]
mod tests;
