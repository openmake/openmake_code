//! 되돌리기 저장소 — 세션마다 `<id>.undo/`에 내용 조각과 목록을 둔다. 조각을 먼저 쓰고 줄을 덧붙인다.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use omk_agent::ChangeRecord;
use omk_bridge_conn::sha256_hex;
use omk_bridge_host::visible;
use serde_json::{Value, json};

use crate::private_file::{append_to, folder_ok, look, private_dir, write_new};

pub const FILE_MAX: u64 = 8 << 20;
pub const TOTAL_MAX: u64 = 256 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub question: usize,
    pub path: String,
    /// 내용 조각의 sha256(16진). 없던 파일이면 None.
    pub before: Option<String>,
    pub after: Option<String>,
    /// 바꾸기 전 파일의 권한.
    pub mode: Option<u32>,
    /// 바뀌었지만 내용을 담지 못했다 — 되돌릴 수 없다.
    pub lost: bool,
}

/// 되돌린(다시 한) 경로 — `None` 이면 그 질문의 모두.
type Paths = Option<Vec<String>>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    Change,
    Undone(usize, Paths),
    Redone(usize, Paths),
}

/// 되돌리거나 다시 하며 실제로 바꾼 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    pub redo: bool,
    /// 그때까지 물은 수.
    pub asked: usize,
    pub paths: Vec<String>,
}

#[derive(Default)]
pub struct UndoStore {
    /// `<id>.undo` 폴더. 저장하지 않는 대화면 None.
    dir: Option<PathBuf>,
    entries: Vec<Entry>,
    events: Vec<Event>,
    dropped: BTreeSet<usize>,
    /// 하나도 못 해 지나간 질문 — (되돌리기, 다시 하기). 다음에는 그 너머로 간다.
    passed: [BTreeSet<usize>; 2],
    /// 되돌리거나 다시 하며 지운 파일의 그때 권한.
    modes: BTreeMap<(usize, String), u32>,
    /// 목록에서 읽은 되돌리기 — 모델에 알렸는지는 [`UndoStore::moved_after`] 가 가린다.
    moved: Vec<Moved>,
    /// 저장하지 않는 대화의 조각.
    memory: BTreeMap<String, String>,
    /// 조각 크기 — 상한 계산용.
    sizes: BTreeMap<String, u64>,
    notices: Vec<String>,
}

impl UndoStore {
    /// `<세션 폴더>/<id>.undo/`를 연다. 폴더가 없으면 만들지 않는다 — 첫 add 때 만든다. 읽지 못해도 대화는 열려야 한다: 알리고, 이 창에서
    /// 바꾼 것만 되돌린다.
    pub fn open(dir: &Path, id: &str) -> UndoStore {
        let root = dir.join(format!("{id}.undo"));
        UndoStore::read(&root).unwrap_or_else(|why| UndoStore {
            notices: vec![format!(
                "되돌리기 자료를 읽지 못해 이 창에서 바꾼 것만 되돌립니다 — {why}. 앞의 것을 버리려면 이 폴더를 지우세요: {}",
                root.display()
            )],
            ..UndoStore::default()
        })
    }

    fn read(root: &Path) -> Result<UndoStore, String> {
        let mut store = UndoStore {
            dir: Some(root.to_owned()),
            ..UndoStore::default()
        };
        if !folder_ok(root)? {
            return Ok(store);
        }
        let index = root.join("index.jsonl");
        let Some(meta) = look(&index)? else {
            return Ok(store);
        };
        if !meta.is_file() {
            return Err(format!("파일이 아닙니다: {}", index.display()));
        }
        // 쓰다 꺼지면 글자 가운데서 끊긴다 — 줄마다 따로 본다.
        let bytes =
            std::fs::read(&index).map_err(|e| format!("되돌리기 목록을 읽지 못했습니다: {e}"))?;
        let mut broken = 0;
        for line in bytes.split(|b| *b == b'\n') {
            let ok = std::str::from_utf8(line).is_ok_and(|l| l.is_empty() || store.apply(l));
            if !ok {
                broken += 1;
            }
        }
        if broken > 0 {
            store.notices.push(format!(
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
    pub fn in_memory() -> UndoStore {
        UndoStore::default()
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
                    mode: v.get("mode").and_then(mode),
                    lost: v.get("lost") == Some(&Value::Bool(true)),
                });
                self.events.push(Event::Change);
                true
            }
            Some(kind @ ("undone" | "redone")) => {
                let paths = match v.get("paths") {
                    None => None,
                    Some(v) => match names(v) {
                        Some(paths) => Some(paths),
                        None => return false,
                    },
                };
                let asked = v.get("asked").and_then(Value::as_u64);
                if let Some(asked) = asked.and_then(|n| usize::try_from(n).ok())
                    && let Some(paths) = v.get("moved").and_then(names)
                {
                    let redo = kind == "redone";
                    self.moved.push(Moved { redo, asked, paths });
                }
                for (path, m) in v
                    .get("modes")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                {
                    if let Some(m) = mode(m) {
                        self.modes.insert((question, path.clone()), m);
                    }
                }
                self.events.push(if kind == "undone" {
                    Event::Undone(question, paths)
                } else {
                    Event::Redone(question, paths)
                });
                true
            }
            Some("dropped") => {
                self.dropped.insert(question);
                true
            }
            _ => false,
        }
    }

    /// 바뀐 것을 남긴다. 내용을 담지 못해도 바뀐 것은 적는다 — 적지 않으면 `/undo` 가 엉뚱한 앞 질문을 되돌린다.
    pub fn add(&mut self, question: usize, r: &ChangeRecord) {
        let kept = if r.lost {
            Err("글이 아닌 파일이거나 링크입니다".to_owned())
        } else {
            self.keep(r)
        };
        let (before, after, why) = match kept {
            Ok((before, after)) => (before, after, None),
            Err(why) => (None, None, Some(why)),
        };
        let mut entry = Entry {
            question,
            path: r.path.clone(),
            before,
            after,
            mode: r.mode,
            lost: why.is_some(),
        };
        let mut line = json!({
            "type": "change",
            "question": question,
            "path": entry.path,
            "before": entry.before,
            "after": entry.after,
        });
        if let Some(mode) = entry.mode {
            line["mode"] = json!(mode);
        }
        if entry.lost {
            line["lost"] = json!(true);
        }
        let why = match self.append(&line) {
            Ok(()) => why,
            Err(e) => {
                entry.lost = true;
                why.or(Some(e))
            }
        };
        if let Some(why) = why {
            self.notices.push(format!(
                "되돌리기 자료를 남기지 못해 /undo 로 되돌릴 수 없습니다: {} — {why}",
                visible::line(&r.path)
            ));
        }
        self.entries.push(entry);
        self.events.push(Event::Change);
        self.passed = Default::default();
        if let Err(why) = self.enforce(question) {
            self.notices.push(why);
        }
    }

    fn keep(&mut self, r: &ChangeRecord) -> Result<(Option<String>, Option<String>), String> {
        for content in [&r.before, &r.after].into_iter().flatten() {
            if content.len() as u64 > FILE_MAX {
                return Err("파일이 너무 큽니다".to_owned());
            }
        }
        Ok((
            self.put(r.before.as_deref())?,
            self.put(r.after.as_deref())?,
        ))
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
            self.notices.push(format!(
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
    pub fn of(&self, question: usize) -> Vec<Entry> {
        if self.dropped.contains(&question) {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter(|e| e.question == question)
            .cloned()
            .collect()
    }

    /// 되돌려 두지 않은 것(쓴 차례). `question` 이 없으면 모든 질문의 것이다.
    pub fn standing(&self, question: Option<usize>) -> Vec<Entry> {
        let undone = self.undone();
        let stands = |e: &&Entry| {
            question.is_none_or(|q| q == e.question)
                && !undone
                    .get(&e.question)
                    .is_some_and(|paths| paths.contains(e.path.as_str()))
        };
        self.entries.iter().filter(stands).cloned().collect()
    }

    pub fn all(&self) -> &[Entry] {
        &self.entries
    }

    pub fn blob(&self, sha: &str) -> Result<String, String> {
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

    /// 조각이 있는 자리 — 사용자가 직접 열어 볼 수 있게 알린다. 저장하지 않는 대화면 `None`.
    pub fn blob_path(&self, sha: &str) -> Option<PathBuf> {
        let path = self.dir.as_ref()?.join("blobs").join(sha);
        (valid_sha(sha) && path.is_file()).then_some(path)
    }

    /// 가장 큰 질문 번호(없으면 0).
    pub fn last_question(&self) -> usize {
        self.entries.iter().map(|e| e.question).max().unwrap_or(0)
    }

    /// 질문마다 되돌려 둔 경로.
    fn undone(&self) -> BTreeMap<usize, BTreeSet<&str>> {
        let mut undone: BTreeMap<usize, BTreeSet<&str>> = BTreeMap::new();
        for event in &self.events {
            let (q, paths, add) = match event {
                Event::Undone(q, paths) => (*q, paths, true),
                Event::Redone(q, paths) => (*q, paths, false),
                Event::Change => continue,
            };
            let named: Vec<&str> = match paths {
                Some(paths) => paths.iter().map(String::as_str).collect(),
                None => self.paths(q).collect(),
            };
            let set = undone.entry(q).or_default();
            for path in named {
                if add {
                    set.insert(path);
                } else {
                    set.remove(path);
                }
            }
        }
        undone
    }

    fn paths(&self, question: usize) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .filter(move |e| e.question == question)
            .map(|e| e.path.as_str())
    }

    /// 그 질문에서 아직 되돌리지 않은(`redo` 면 되돌려 둔) 것.
    pub fn left(&self, question: usize, redo: bool) -> Vec<Entry> {
        let undone = self.undone().remove(&question).unwrap_or_default();
        let mut left = self.of(question);
        left.retain(|e| undone.contains(e.path.as_str()) == redo);
        left
    }

    /// 우리가 마지막으로 둔 내용(조각의 이름, 없는 파일이면 안쪽이 `None`) — 되돌린 변경은 치지 않는다. 바꾼 적이 없거나 담지 못했으면
    /// `None`.
    pub fn settled(&self, path: &str) -> Option<Option<&str>> {
        let undone = self.undone();
        let of = || self.entries.iter().filter(|e| e.path == path);
        let kept = |e: &&Entry| !undone.get(&e.question).is_some_and(|p| p.contains(path));
        let (e, sha) = match of().rfind(kept) {
            Some(e) => (e, &e.after),
            // 모두 되돌렸다.
            None => of().next().map(|e| (e, &e.before))?,
        };
        (!e.lost).then_some(sha.as_deref())
    }

    /// `/undo`가 되돌릴 질문.
    pub fn next_undo(&self) -> Option<usize> {
        let undone = self.undone();
        self.entries
            .iter()
            .filter(|e| {
                !undone
                    .get(&e.question)
                    .is_some_and(|paths| paths.contains(e.path.as_str()))
            })
            .map(|e| e.question)
            .filter(|q| !self.dropped.contains(q) && !self.passed[0].contains(q))
            .max()
    }

    /// `/redo`가 다시 할 질문 — 마지막 change 뒤에 되돌린 것 가운데 가장 이른 것.
    pub fn next_redo(&self) -> Option<usize> {
        let last_change = self
            .events
            .iter()
            .rposition(|e| matches!(e, Event::Change))?;
        let undone = self.undone();
        self.events[last_change + 1..]
            .iter()
            .filter_map(|e| match e {
                Event::Undone(q, _) => Some(*q),
                _ => None,
            })
            .filter(|q| undone.get(q).is_some_and(|paths| !paths.is_empty()))
            .filter(|q| !self.dropped.contains(q) && !self.passed[1].contains(q))
            .min()
    }

    /// `asked` 번 물은 대화에서 마지막 질문 뒤에 한 되돌리기 — 모델은 아직 모른다. 적힌 것만 안다.
    pub fn moved_after(&self, asked: usize) -> impl Iterator<Item = &Moved> {
        self.moved.iter().filter(move |m| m.asked >= asked)
    }

    /// 그 질문의 `paths` 를 되돌렸다(다시 했다). `modes` 는 그러면서 지운 파일의 권한이다. `moved` 는 (그때까지 물은 수, 실제로 바꾼 경로).
    pub fn mark(
        &mut self,
        question: usize,
        undone: bool,
        paths: Vec<String>,
        modes: BTreeMap<String, u32>,
        (asked, moved): (usize, &[String]),
    ) -> Result<(), String> {
        let kind = if undone { "undone" } else { "redone" };
        let mut line = json!({"type": kind, "question": question, "paths": paths});
        if !modes.is_empty() {
            line["modes"] = json!(modes);
        }
        if !moved.is_empty() {
            line["asked"] = json!(asked);
            line["moved"] = json!(moved);
        }
        for (path, mode) in modes {
            self.modes.insert((question, path), mode);
        }
        // 적지 못해도 이 창에서는 되돌린 것이다.
        self.events.push(if undone {
            Event::Undone(question, Some(paths))
        } else {
            Event::Redone(question, Some(paths))
        });
        self.append(&line)
    }

    /// 되돌리거나 다시 하며 그 파일을 지울 때의 권한.
    pub fn mode(&self, question: usize, path: &str) -> Option<u32> {
        self.modes.get(&(question, path.to_owned())).copied()
    }

    /// `/undo`(`/redo`)가 이번에 볼 질문 — 없으면 지나간 것을 처음부터 다시 본다. 그 사이 막던 까닭이 없어졌을 수 있다.
    pub fn next(&mut self, redo: bool) -> Option<usize> {
        let look = |s: &Self| match redo {
            true => s.next_redo(),
            false => s.next_undo(),
        };
        look(self).or_else(|| {
            self.passed[usize::from(redo)].clear();
            look(self)
        })
    }

    /// 하나도 못 한 질문을 지나간다 — 더 갈 곳이 있는가를 돌려준다. 없으면 처음부터 다시 본다.
    pub fn pass(&mut self, question: usize, redo: bool) -> bool {
        self.passed[usize::from(redo)].insert(question);
        let more = if redo {
            self.next_redo()
        } else {
            self.next_undo()
        };
        if more.is_none() {
            self.passed[usize::from(redo)].clear();
        }
        more.is_some()
    }

    /// 알릴 글 — 한 번 꺼내면 비운다.
    pub fn take_notice(&mut self) -> Option<String> {
        const SHOWN: usize = 5;
        let mut lines = std::mem::take(&mut self.notices);
        let more = lines.len().saturating_sub(SHOWN);
        lines.truncate(SHOWN);
        if more > 0 {
            lines.push(format!("… 그 밖에 {more}개"));
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

fn names(v: &Value) -> Option<Vec<String>> {
    let all = v.as_array()?.iter();
    all.map(|p| p.as_str().map(str::to_owned)).collect()
}

fn mode(v: &Value) -> Option<u32> {
    v.as_u64()
        .and_then(|m| u32::try_from(m).ok())
        .filter(|m| *m <= 0o777)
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
pub fn sweep(dir: &Path) -> usize {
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
