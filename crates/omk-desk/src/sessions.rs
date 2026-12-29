//! 로컬 에이전트의 세션 파일 — `~/.openmake/sessions/<폴더 해시>/<세션 id>.jsonl`. 형식은 `omk-agent` 의 `load`·`Header` 가 정한다.
//!
//! 파일 내용과 명령 출력이 들어 있어 나만 읽게 둔다(폴더 0700, 파일 0600). 길목에 심볼릭 링크나 남의 것이 있으면 읽지도 쓰지도 않는다.
//! Windows 에서는 소유자와 권한을 보지 않는다 — 사용자 폴더의 ACL 을 물려받는다.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use omk_agent::{Conversation, Header, Journal, Loaded, load};
use omk_bridge_conn::device_id::{root_device_id, uuid_v4};
use omk_bridge_core::realpath;
use time::OffsetDateTime;

use crate::front::Said;
use crate::link::OPENMAKE;
use crate::private_file::{self, IN_USE, busy, failed, folder_ok, look, private_dir, writer};
use crate::undo_store;

const DIR_NAME: &str = "sessions";
const EXT: &str = "jsonl";
/// 읽는 세션 파일의 상한(bytes).
const FILE_MAX: u64 = 256 * 1024 * 1024;
/// 이 폴더에 없는 세션 — 지운 것도 이렇다.
pub const NONE_HERE: &str = "이 폴더에 그런 세션이 없습니다";
const ELSEWHERE: &str = "다른 폴더에서 시작한 세션입니다 — 그 폴더에서 이어 하세요(--dir)";

const FOLDER_GONE: &str = "이 대화를 나눈 폴더가 없어졌습니다";
const OTHER_FOLDER: &str = "다른 폴더에서 시작한 세션입니다";
/// 세션 파일의 첫 줄에서 읽는 길이.
const HEAD_MAX: u64 = 64 * 1024;

/// 한 작업 폴더의 세션들.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    /// `~/.openmake`.
    base: PathBuf,
    /// 심링크를 푼 작업 폴더.
    folder: String,
    dir: PathBuf,
}

/// 목록의 한 줄.
pub struct Row {
    pub id: String,
    /// 든 곳. 모든 폴더의 것을 볼 때 읽지 못한 것이면 작업 폴더를 몰라 [`Store::folder`] 가 비어 있다 — 지울 수는 있다.
    pub at: Store,
    /// 읽지 못했으면 까닭.
    pub loaded: Result<Loaded, String>,
}

/// 파일 이름이 될 수 있는 id 인가 — 경로를 끼워 넣지 못하게 만든 꼴(UUID)만 받는다.
fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
}

/// 혼자 쓰는 세션 파일. 버릴 때 직접 푼다 — 닫기만 하면 그 순간 띄우던 자식이 복제한 디스크립터가 잠금을 잠깐 더 쥔다.
struct Locked(File);

#[cfg(not(windows))]
impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Windows 는 여는 방식([`writer`])이 이미 혼자 쓰게 한다.
#[cfg(windows)]
fn lock(f: File, _: impl FnOnce()) -> Result<Locked, String> {
    Ok(Locked(f))
}

/// 막혔으면 `wait` 뒤에 한 번만 더 해 본다.
#[cfg(not(windows))]
fn lock(f: File, wait: impl FnOnce()) -> Result<Locked, String> {
    use std::fs::TryLockError;
    let mut tried = f.try_lock();
    if matches!(tried, Err(TryLockError::WouldBlock)) {
        wait();
        tried = f.try_lock();
    }
    match tried {
        Ok(()) => Ok(Locked(f)),
        Err(TryLockError::WouldBlock) => Err(IN_USE.to_owned()),
        Err(TryLockError::Error(e)) => Err(format!("세션 파일을 잠그지 못했습니다: {e}")),
    }
}

/// 이어 쓸 세션 파일을 열어 쥔다. Windows 는 잠그기 전에 여는 데서 막혀, 거기서도 한 번 기다린다.
fn hold(p: &Path, wait: impl FnOnce()) -> Result<Locked, String> {
    let f = match open(p, true) {
        Err(e) if e == IN_USE => {
            wait();
            lock(open(p, true)?, || ())
        }
        f => lock(f?, wait),
    };
    still(f?, p)
}

/// 쥔 것이 아직 그 자리에 있는가. 연 뒤 잠그기 전에 다른 창이 지웠으면 이름 없는 파일이다 — 거기에 쓴 기록은 사라진다.
fn still(f: Locked, p: &Path) -> Result<Locked, String> {
    match look(p)? {
        Some(_) => Ok(f),
        None => Err(NONE_HERE.to_owned()),
    }
}

/// 다른 창이 쓰는 중인지 본다 — 돌려준 것을 쥔 동안 남은 쓰지 못한다. 보는 쪽끼리는 막지 않는다. 혼자 쥐고 보면 둘이 함께 볼 때
/// 서로를 쓰는 중으로 읽어, 아무도 쓰지 않는 대화가 열리지 않는다.
fn peek(p: &Path) -> Result<Locked, String> {
    let f = private_file::open_to_look(p, FILE_MAX)?.ok_or_else(|| NONE_HERE.to_owned())?;
    #[cfg(not(windows))]
    if matches!(f.try_lock_shared(), Err(fs::TryLockError::WouldBlock)) {
        return Err(IN_USE.to_owned());
    }
    Ok(Locked(f))
}

/// 쓰려는 쪽의 기다림 — 목록이 쓰는 중인지 보는 동안([`Store::is_open`])만 막힌 것이면 이 안에 풀린다. 새 세션은 여기서 막히면 끝까지
/// 저장되지 않는다.
fn nap() {
    std::thread::sleep(Duration::from_millis(10));
}

/// 있는 세션 파일을 연다.
fn open(p: &Path, append: bool) -> Result<File, String> {
    private_file::open(p, append, FILE_MAX)?.ok_or_else(|| NONE_HERE.to_owned())
}

fn read(mut f: &File) -> Result<Vec<u8>, String> {
    let mut all = Vec::new();
    f.read_to_end(&mut all).map_err(|e| {
        if busy(&e) {
            IN_USE.to_owned()
        } else {
            format!("세션 파일을 읽지 못했습니다: {e}")
        }
    })?;
    Ok(all)
}

fn append(f: &mut Locked, text: &str) -> Result<(), String> {
    f.0.write_all(text.as_bytes())
        .map_err(|e| format!("세션 파일에 쓰지 못했습니다: {e}"))
}

/// `YYYY-MM-DD`.
pub fn day(t: OffsetDateTime) -> String {
    format!("{:04}-{:02}-{:02}", t.year(), u8::from(t.month()), t.day())
}

/// 지금(초, UNIX).
pub fn unix_now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

/// 지금([`stamp`]).
pub fn now() -> String {
    stamp(OffsetDateTime::now_utc())
}

/// RFC 3339, UTC, 초까지 — 글자 순서가 시간 순서다.
pub fn stamp(t: OffsetDateTime) -> String {
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        day(t),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// 저장된 대화가 마지막으로 붙은 곳(제공자, 주소). 붙은 곳을 적지 않던 판은 OpenMake 로만 이었으므로 기록이 없으면 OpenMake 이고,
/// 주소는 모르니 비운다.
pub fn linked(c: &Conversation) -> (String, String) {
    let (provider, dest) = c.last_link().unwrap_or((OPENMAKE, ""));
    (provider.to_owned(), dest.to_owned())
}

/// 세션을 열지 못한 까닭에 이름을 단다.
pub fn unopened(why: String) -> Said {
    let name = match why.as_str() {
        IN_USE => "session_busy",
        ELSEWHERE => "session_elsewhere",
        NONE_HERE => "session_gone",
        FOLDER_GONE => "session_folder_gone",
        _ => "session_unopened",
    };
    Said::new(name, &[&why], why.as_str())
}

/// 세션 폴더 하나에 든 것 — 마지막으로 쓴 때와 id.
fn ids_in(dir: &Path) -> Result<Vec<(SystemTime, String)>, String> {
    let list = fs::read_dir(dir).map_err(|e| failed("세션 폴더를 읽지 못했습니다", dir, &e))?;
    Ok(list
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let id = name.strip_suffix(&format!(".{EXT}"))?;
            let at = e.metadata().and_then(|m| m.modified());
            valid_id(id).then(|| (at.unwrap_or(SystemTime::UNIX_EPOCH), id.to_owned()))
        })
        .collect())
}

/// 모든 폴더의 세션들. 어느 폴더의 것인지는 세션 파일의 첫 줄이 말한다.
pub struct Everywhere {
    base: PathBuf,
}

impl Everywhere {
    pub fn new(base: &Path) -> Everywhere {
        Everywhere {
            base: base.to_owned(),
        }
    }

    /// 세션 폴더들. 링크이거나 남의 것이면 뺀다 — 하나 때문에 나머지를 못 보지 않게 한다.
    fn dirs(&self) -> Result<Vec<PathBuf>, String> {
        let all = self.base.join(DIR_NAME);
        if !folder_ok(&self.base)? || !folder_ok(&all)? {
            return Ok(Vec::new());
        }
        let list =
            fs::read_dir(&all).map_err(|e| failed("세션 폴더를 읽지 못했습니다", &all, &e))?;
        let dirs = list.flatten().map(|e| e.path());
        Ok(dirs.filter(|d| folder_ok(d) == Ok(true)).collect())
    }

    /// 최근에 쓴 것부터 하나씩 읽는다.
    pub fn rows(&self) -> Result<impl Iterator<Item = Row> + use<>, String> {
        let mut found = Vec::new();
        for dir in self.dirs()? {
            let here = ids_in(&dir).unwrap_or_default();
            found.extend(here.into_iter().map(|(at, id)| (at, id, dir.clone())));
        }
        found.sort_by(|a, b| b.cmp(a));
        let base = self.base.clone();
        Ok(found.into_iter().map(move |(_, id, dir)| {
            let read = open(&file_in(&dir, &id), false)
                .and_then(|f| read(&f))
                .and_then(|bytes| load(&bytes));
            let mut at = Store::within(&base, dir);
            let loaded = read.and_then(|l| {
                let store = Store::recorded(&base, l.header.folder.clone());
                if store.dir != at.dir {
                    return Err(OTHER_FOLDER.to_owned());
                }
                at = store;
                Ok(l)
            });
            Row { id, at, loaded }
        }))
    }

    fn dir_of(&self, id: &str) -> Result<PathBuf, String> {
        let mut dirs = match valid_id(id) {
            true => self.dirs()?.into_iter(),
            false => Vec::new().into_iter(),
        };
        dirs.find(|d| matches!(look(&file_in(d, id)), Ok(Some(_))))
            .ok_or_else(|| NONE_HERE.to_owned())
    }

    /// 이 세션이 든 곳. 첫 줄만 읽는다.
    pub fn find(&self, id: &str) -> Result<Store, String> {
        let dir = self.dir_of(id)?;
        let mut line = Vec::new();
        BufReader::new(open(&file_in(&dir, id), false)?)
            .take(HEAD_MAX)
            .read_until(b'\n', &mut line)
            .map_err(|e| {
                if busy(&e) {
                    IN_USE.to_owned()
                } else {
                    format!("세션 파일을 읽지 못했습니다: {e}")
                }
            })?;
        let store = Store::recorded(&self.base, load(&line)?.header.folder);
        if store.dir == dir {
            Ok(store)
        } else {
            Err(OTHER_FOLDER.to_owned())
        }
    }

    /// 어느 창이 쓰는 중인가([`Store::is_open`]). 읽지 못한 것도 본다.
    pub fn is_open(&self, id: &str) -> bool {
        self.dir_of(id)
            .is_ok_and(|dir| Store::within(&self.base, dir).is_open(id))
    }
}

fn file_in(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.{EXT}"))
}

impl Store {
    pub fn new(base: &Path, folder: &str) -> Result<Store, String> {
        let folder =
            realpath::native(folder).map_err(|_| format!("폴더가 존재하지 않습니다: {folder}"))?;
        Ok(Store::recorded(base, folder))
    }

    /// 세션 폴더만 안다.
    fn within(base: &Path, dir: PathBuf) -> Store {
        Store {
            base: base.to_owned(),
            folder: String::new(),
            dir,
        }
    }

    /// 세션 파일에 적힌 폴더([`Header::folder`])의 것 — 폴더가 없어졌어도 된다.
    pub fn recorded(base: &Path, folder: String) -> Store {
        // 폴더 해시는 기기 id 와 같은 셈이다(sha256 앞 12자). 겹쳐도 파일 첫 줄의 폴더로 가린다.
        let hash = root_device_id("", &folder);
        let dir = base.join(DIR_NAME).join(hash.trim_start_matches("-r-"));
        Store {
            base: base.to_owned(),
            folder,
            dir,
        }
    }

    /// 작업 폴더가 그 자리에 그대로 있는가. 링크로 바뀌었으면 같은 폴더가 아니다.
    pub fn is_there(&self) -> bool {
        Path::new(&self.folder).is_dir()
            && realpath::native(&self.folder).is_ok_and(|real| real == self.folder)
    }

    /// 여기서 이어 할 수 있는가 — 폴더가 없어졌으면 까닭.
    pub fn check_there(&self) -> Result<(), String> {
        if self.is_there() {
            Ok(())
        } else {
            Err(FOLDER_GONE.to_owned())
        }
    }

    /// 심링크를 푼 작업 폴더.
    pub fn folder(&self) -> &str {
        &self.folder
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, id: &str) -> PathBuf {
        file_in(&self.dir, id)
    }

    /// 이 폴더의 세션 폴더가 있는가. 길목에 링크나 남의 것이 있으면 오류다.
    fn exists(&self) -> Result<bool, String> {
        for p in [&self.base, &self.base.join(DIR_NAME), &self.dir] {
            if !folder_ok(p)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn create(&self, id: &str) -> Result<Locked, String> {
        self.create_when(id, || ())
    }

    /// `ready` 는 폴더를 만든 뒤, 파일을 만들기 전에 부른다.
    fn create_when(&self, id: &str, mut ready: impl FnMut()) -> Result<Locked, String> {
        if !folder_ok(&self.base)? {
            return Err(format!("폴더가 없습니다: {}", self.base.display()));
        }
        let path = self.file(id);
        let mut o = writer();
        o.create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let mut made = || {
            private_dir(&self.base.join(DIR_NAME))?;
            private_dir(&self.dir)?;
            ready();
            o.open(&path)
                .map_err(|e| failed("세션 파일을 만들지 못했습니다", &path, &e))
        };
        // 다른 창이 세션을 모두 지우며 빈 폴더를 거두는 때와 겹칠 수 있다 — 폴더부터 한 번 더 한다.
        let f = made().or_else(|_| made())?;
        let mut f = still(lock(f, nap)?, &path)?;
        let head = Header {
            id: id.to_owned(),
            folder: self.folder.clone(),
            created: now(),
        };
        // 머리가 없는 파일은 열리지 않아, 남기면 `--continue` 가 그 앞의 세션까지 가지 못한다.
        if let Err(e) = append(&mut f, &format!("{}\n", head.line())) {
            drop(f);
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        Ok(f)
    }

    /// 새 세션 — 파일은 첫 기록 때 만든다.
    pub fn start(&self) -> Result<(String, Journal), String> {
        let id = uuid_v4()?;
        let (store, name) = (self.clone(), id.clone());
        let mut file = None;
        let journal: Journal = Box::new(move |line| {
            let f = match &mut file {
                Some(f) => f,
                None => file.insert(store.create(&name)?),
            };
            append(f, &format!("{line}\n"))
        });
        Ok((id, journal))
    }

    /// 이어 할 세션. 돌려준 `Journal` 을 쥔 동안 다른 창은 이 세션을 열지 못한다.
    pub fn resume(&self, id: &str) -> Result<(Loaded, Journal), Said> {
        self.reopen(id).map_err(unopened)
    }

    fn reopen(&self, id: &str) -> Result<(Loaded, Journal), String> {
        if !valid_id(id) {
            return Err(
                "세션 id 의 꼴이 아닙니다 — id 없이 `openmake-code agent --resume` 을 쓰면 골라 엽니다".to_owned(),
            );
        }
        let path = self.file(id);
        if !self.exists()? || look(&path)?.is_none() {
            return Err(if self.elsewhere(id) {
                ELSEWHERE
            } else {
                NONE_HERE
            }
            .to_owned());
        }
        let mut f = hold(&path, nap)?;
        #[cfg(unix)]
        f.0.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .map_err(|e| failed("권한을 바꾸지 못했습니다", &path, &e))?;
        let bytes = read(&f.0)?;
        let loaded = self.check(&bytes)?;
        // 쓰다 끊긴 마지막 줄 뒤에 붙이면 새 기록까지 깨진다.
        let mut gap = if bytes.ends_with(b"\n") { "" } else { "\n" };
        let journal: Journal =
            Box::new(move |line| append(&mut f, &format!("{}{line}\n", std::mem::take(&mut gap))));
        Ok((loaded, journal))
    }

    fn check(&self, bytes: &[u8]) -> Result<Loaded, String> {
        let loaded = load(bytes)?;
        if loaded.header.folder != self.folder {
            return Err(OTHER_FOLDER.to_owned());
        }
        Ok(loaded)
    }

    fn elsewhere(&self, id: &str) -> bool {
        let dirs = fs::read_dir(self.base.join(DIR_NAME)).into_iter().flatten();
        dirs.flatten()
            .any(|d| d.path().join(format!("{id}.{EXT}")).is_file())
    }

    /// 최근에 쓴 것부터.
    pub fn ids(&self) -> Result<Vec<String>, String> {
        if !self.exists()? {
            return Ok(Vec::new());
        }
        let mut found = ids_in(&self.dir)?;
        found.sort_by(|a, b| b.cmp(a));
        Ok(found.into_iter().map(|(_, id)| id).collect())
    }

    /// 세션이 마지막으로 붙은 곳([`linked`]) — 열어 이어 쓰지 않고 읽기만 한다. 읽지 못하는 세션은 [`resume`](Self::resume) 이 까닭을 말한다.
    pub fn last_link(&self, id: &str) -> Option<(String, String)> {
        self.linked_to(id).ok()
    }

    /// [`last_link`](Self::last_link) 와 같되, 읽지 못하면 까닭을 준다.
    pub fn linked_to(&self, id: &str) -> Result<(String, String), String> {
        Ok(linked(&self.read(id)?.conversation))
    }

    /// 읽기만 한다 — 잠그지 않아 쓰는 창을 막지 않는다. Windows 는 쓰는 중인 것을 읽지 못한다.
    pub fn read(&self, id: &str) -> Result<Loaded, String> {
        if !valid_id(id) || !self.exists()? {
            return Err(NONE_HERE.to_owned());
        }
        self.check(&read(&open(&self.file(id), false)?)?)
    }

    /// 어느 창이 쓰는 중인가. 보는 동안만 잠근다 — 파일은 바꾸지 않는다.
    pub fn is_open(&self, id: &str) -> bool {
        valid_id(id) && peek(&self.file(id)).is_err_and(|e| e == IN_USE)
    }

    /// 마지막으로 쓴 세션의 id.
    pub fn last(&self) -> Result<Option<String>, String> {
        // 만들자마자 죽어 빈 파일은 세션이 아니다.
        let empty = |id: &String| fs::metadata(self.file(id)).is_ok_and(|m| m.len() == 0);
        Ok(self.ids()?.into_iter().find(|id| !empty(id)))
    }

    /// 최근에 쓴 것부터 하나씩 읽는다 — 모두 쥐면 큰 세션이 많을 때 메모리를 많이 쓴다.
    pub fn rows(&self) -> Result<impl Iterator<Item = Row> + use<>, String> {
        let store = self.clone();
        let row = move |id: String| Row {
            loaded: open(&store.file(&id), false)
                .and_then(|f| read(&f))
                .and_then(|b| store.check(&b)),
            id,
            at: store.clone(),
        };
        Ok(self.ids()?.into_iter().map(row))
    }

    /// 깨진 세션도 지운다. 쓰는 중인 것은 지우지 않는다. 되돌리기에 쓰는 앞의 내용(`<id>.undo`)을 먼저 지운다 — 그것이 남았는데 세션이
    /// 없으면 다시 지울 길이 없다.
    pub fn delete(&self, id: &str) -> Result<(), String> {
        let path = self.file(id);
        let none = || NONE_HERE.to_owned();
        if !valid_id(id) || !self.exists()? {
            return Err(none());
        }
        // 볼 수 없는 것은 없는 것이 아니다.
        fs::symlink_metadata(&path).map_err(|e| match e.kind() {
            ErrorKind::NotFound => none(),
            _ => failed("세션 파일을 보지 못했습니다", &path, &e),
        })?;
        // 다 지울 때까지 쥔다 — 놓은 사이에 다른 창이 열면 그 창의 기록이 사라진 파일에 쌓인다. 링크이거나 남의 것이면 열지 않고 그 이름만
        // 지운다.
        let mut held = None;
        if look(&path).is_ok() {
            let mut opened = writer().open(&path);
            if opened.as_ref().is_err_and(busy) {
                nap();
                opened = writer().open(&path);
            }
            match opened {
                Ok(f) => held = Some(lock(f, nap)?),
                Err(e) if busy(&e) => return Err(IN_USE.to_owned()),
                Err(e) if e.kind() == ErrorKind::NotFound => return Err(none()),
                Err(e) => {
                    return Err(failed(
                        "쓰는 중인지 알 수 없어 지우지 않았습니다",
                        &path,
                        &e,
                    ));
                }
            }
        }
        let undo = self.dir.join(format!("{id}.undo"));
        remove_undo(&undo)
            .map_err(|e| failed("되돌리기에 쓰는 앞의 내용을 지우지 못했습니다", &undo, &e))?;
        // Windows 는 쥔 파일을 지우지 못한다. 놓은 사이에 다른 창이 열면 아래가 막힌다.
        if cfg!(windows) {
            held = None;
        }
        fs::remove_file(&path).map_err(|e| {
            if busy(&e) {
                IN_USE.to_owned()
            } else if e.kind() == ErrorKind::NotFound {
                none()
            } else {
                failed("지우지 못했습니다", &path, &e)
            }
        })?;
        drop(held);
        Ok(())
    }

    /// 이 폴더의 세션을 모두 지운다 — 지운 수와, 지우지 못한 것(id, 까닭).
    pub fn delete_all(&self) -> Result<(usize, Vec<(String, String)>), String> {
        let done = self.delete_these(self.ids()?);
        self.sweep();
        Ok(done)
    }

    /// 이것들만 지운다. 돌려주는 것은 [`delete_all`](Self::delete_all) 과 같다.
    pub fn delete_these(&self, ids: Vec<String>) -> (usize, Vec<(String, String)>) {
        let (mut gone, mut kept) = (0, Vec::new());
        for id in ids {
            match self.delete(&id) {
                Ok(()) => gone += 1,
                Err(e) => kept.push((id, e)),
            }
        }
        // 남은 것이 있으면 실패한다 — 그대로 둔다.
        let _ = fs::remove_dir(&self.dir);
        (gone, kept)
    }

    /// 대화 없이 남은 되돌리기의 내용을 지운다.
    pub fn sweep(&self) {
        if self.exists() == Ok(true) {
            undo_store::sweep(&self.dir);
            let _ = fs::remove_dir(&self.dir);
        }
    }
}

/// 되돌리기의 폴더를 지운다. 조각을 먼저, 목록을 나중에 — 조각을 다 지우지 못했을 때 목록이 남아야 무엇을 되돌리지 못하는지 말할 수 있다.
fn remove_undo(p: &Path) -> std::io::Result<()> {
    // 링크를 따라가 남의 것을 지우지 않는다.
    if fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()) {
        remove_all(&p.join("blobs"))?;
    }
    remove_all(p)
}

/// 폴더째 지운다. 링크면 그 이름만 지운다. 없으면 할 일이 없다.
fn remove_all(p: &Path) -> std::io::Result<()> {
    let done = match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(p),
        // Windows 의 폴더 링크는 폴더를 지우듯 지운다.
        Ok(_) => fs::remove_file(p).or_else(|e| fs::remove_dir(p).map_err(|_| e)),
        Err(e) => Err(e),
    };
    match done {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::fs::{self, File};
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    use super::{Everywhere, NONE_HERE, OTHER_FOLDER, Store, unopened};

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// 홈의 `.openmake` 와 작업 폴더 `a`·`b`.
    fn tmp(tag: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("omk-cli-sessions-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        for n in [".openmake", "a", "b"] {
            fs::create_dir_all(d.join(n)).unwrap();
        }
        Tmp(d)
    }

    fn store(t: &Tmp, folder: &str) -> Store {
        Store::new(&t.0.join(".openmake"), t.0.join(folder).to_str().unwrap()).unwrap()
    }

    const USER: &str = r#"{"type":"user","n":0,"text":"질문"}"#;

    fn written(s: &Store) -> String {
        let (id, mut j) = s.start().unwrap();
        j(USER).unwrap();
        id
    }

    fn why<T>(r: Result<T, impl Into<String>>) -> String {
        r.err().unwrap().into()
    }

    #[test]
    fn a_session_is_only_for_its_folder_and_one_window() {
        let t = tmp("folder");
        let (a, b) = (store(&t, "a"), store(&t, "b"));
        let (id, mut j) = a.start().unwrap();
        // 아무것도 묻지 않은 세션은 파일을 남기지 않는다.
        assert!(!t.0.join(".openmake/sessions").exists());
        assert_eq!(a.last().unwrap(), None);
        j(USER).unwrap();
        assert_eq!(a.last().unwrap(), Some(id.clone()));
        assert!(why(a.resume(&id)).contains("다른 창"));
        assert!(why(a.delete(&id)).contains("다른 창"));
        assert_eq!(a.delete_all().unwrap().0, 0);
        drop(j);
        assert!(why(b.resume(&id)).contains("다른 폴더"));
        // 파일을 옮겨 놓아도 첫 줄의 폴더로 가린다.
        fs::create_dir_all(&b.dir).unwrap();
        fs::copy(a.file(&id), b.file(&id)).unwrap();
        assert!(why(b.resume(&id)).contains("다른 폴더"));
        let (loaded, _j) = a.resume(&id).unwrap();
        assert_eq!(loaded.conversation.first_question(), Some("질문"));
        for bad in ["", "..", "../a", "ZZ", &"/".repeat(36), &"-".repeat(36)] {
            assert!(a.resume(bad).is_err() && a.delete(bad).is_err(), "{bad}");
        }
    }

    /// 쓰는 중인 세션(이 창의 것도)은 목록에 내용이 보인다. Windows 의 파일 잠금은 남의 읽기까지 막아 "읽지 못함"이었다.
    /// 모든 폴더의 것을 최근에 쓴 것부터 준다. 폴더가 없어져도 읽히고, 적힌 폴더와 든 곳이 다르면 열지 않는다.
    #[test]
    fn sessions_of_every_folder_are_found() {
        let t = tmp("every");
        let base = t.0.join(".openmake");
        let all = Everywhere::new(&base);
        assert_eq!(all.rows().unwrap().count(), 0);
        let (a, b) = (store(&t, "a"), store(&t, "b"));
        let (old, new) = (written(&a), written(&b));
        let f = File::options().append(true).open(a.file(&old)).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(60))
            .unwrap();
        drop(f);
        let ids = || -> Vec<String> { all.rows().unwrap().map(|r| r.id).collect() };
        assert_eq!(ids(), [new.clone(), old.clone()]);
        assert_eq!(all.find(&old).unwrap().folder(), a.folder());
        assert!(all.find(&old).unwrap().check_there().is_ok());

        fs::remove_dir(t.0.join("a")).unwrap();
        let gone = all.find(&old).unwrap();
        assert_eq!(
            unopened(why(gone.check_there())).name,
            "session_folder_gone"
        );
        assert!(gone.read(&old).is_ok());
        assert_eq!(ids().len(), 2);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(t.0.join("b"), t.0.join("a")).unwrap();
            assert!(!gone.is_there());
        }

        // 다른 폴더의 자리로 옮긴 파일, 없는 것, 경로를 끼운 것.
        fs::rename(a.file(&old), b.file(&old)).unwrap();
        assert_eq!(why(all.find(&old)), OTHER_FOLDER);
        assert!(
            all.rows()
                .unwrap()
                .any(|r| r.id == old && r.loaded.is_err())
        );
        for id in ["00000000-0000-4000-8000-000000000000", "../config"] {
            assert_eq!(why(all.find(id)), NONE_HERE);
        }
        #[cfg(unix)]
        {
            let out = t.0.join("out");
            fs::rename(b.dir(), &out).unwrap();
            std::os::unix::fs::symlink(&out, b.dir()).unwrap();
            assert_eq!(ids().len(), 0);
            assert_eq!(why(all.find(&new)), NONE_HERE);
        }
    }

    #[test]
    fn a_session_in_use_is_listed_with_its_question() {
        let t = tmp("in-use");
        let s = store(&t, "a");
        let (id, mut j) = s.start().unwrap();
        j(USER).unwrap();
        let question = |s: &Store| {
            let rows: Vec<_> = s.rows().unwrap().collect();
            assert_eq!(rows.len(), 1);
            let l = rows.into_iter().next().unwrap().loaded.unwrap();
            l.conversation.first_question().map(str::to_owned)
        };
        assert_eq!(question(&s).as_deref(), Some("질문"));
        drop(j);
        let (_, mut j) = s.resume(&id).unwrap();
        j(&USER.replace(":0", ":1")).unwrap();
        assert_eq!(question(&s).as_deref(), Some("질문"));
        assert!(why(s.resume(&id)).contains("다른 창"));
        // 읽는 쪽이 있어도 이어 쓴다.
        let _reading = fs::File::open(s.file(&id)).unwrap();
        j(&USER.replace(":0", ":2")).unwrap();
        drop(j);
        assert!(s.resume(&id).is_ok());
    }

    /// v0.9.0 은 파일을 잠근다 — 읽을 수는 없지만 까닭을 말하고, 지우거나 이어 하지 않는다.
    #[cfg(windows)]
    #[test]
    fn a_file_locked_by_the_previous_version_says_it_is_in_use() {
        let t = tmp("locked");
        let s = store(&t, "a");
        let id = written(&s);
        let old = fs::OpenOptions::new()
            .read(true)
            .append(true)
            .open(s.file(&id))
            .unwrap();
        old.lock().unwrap();
        let rows: Vec<_> = s.rows().unwrap().collect();
        assert!(why(rows.into_iter().next().unwrap().loaded).contains("다른 창"));
        assert!(why(s.resume(&id)).contains("다른 창"));
        assert!(why(s.delete(&id)).contains("다른 창"));
        drop(old);
        assert!(s.resume(&id).is_ok());
    }

    /// 목록이 보느라 잠깐 쥔 것에 막히면 풀리기를 한 번 기다린다. 계속 쥔 것이면 쓰는 중이다.
    #[test]
    fn a_short_look_does_not_stop_a_writer() {
        use super::{Duration, IN_USE, hold, peek};
        let t = tmp("look");
        let s = store(&t, "a");
        let id = written(&s);
        let file = s.file(&id);
        let looking = peek(&file).unwrap();
        assert!(hold(&file, || ()).is_err_and(|e| e == IN_USE));
        let from = std::time::Instant::now();
        assert!(why(s.resume(&id)).contains("다른 창"));
        assert!(why(s.delete(&id)).contains("다른 창"));
        assert!(from.elapsed() >= Duration::from_millis(20));
        assert!(hold(&file, || drop(looking)).is_ok());
        assert!(s.resume(&id).is_ok());
    }

    /// 두 번 누르거나 두 창이 함께 목록을 읽으면 보는 것이 겹친다. 쓰는 창이 있을 때만 쓰는 중이다.
    #[test]
    fn looking_together_is_not_writing() {
        let t = tmp("looks");
        let s = store(&t, "a");
        let id = written(&s);
        let looking = super::peek(&s.file(&id)).unwrap();
        assert!(!s.is_open(&id));
        drop(looking);
        let wrong = std::thread::scope(|scope| {
            let look = || (0..2000).filter(|_| s.is_open(&id)).count();
            let all: Vec<_> = (0..4).map(|_| scope.spawn(look)).collect();
            all.into_iter().map(|h| h.join().unwrap()).sum::<usize>()
        });
        assert_eq!(wrong, 0);
        let kept = s.resume(&id).unwrap();
        assert!(s.is_open(&id));
        drop(kept);
        assert!(!s.is_open(&id));
    }

    #[test]
    fn writing_goes_on_after_a_cut_line() {
        let t = tmp("cut");
        let s = store(&t, "a");
        let id = written(&s);
        let whole = fs::read_to_string(s.file(&id)).unwrap();
        fs::write(s.file(&id), format!("{whole}{{\"type\":\"us")).unwrap();
        let (loaded, mut j) = s.resume(&id).unwrap();
        assert!(loaded.notices[0].contains("깨진 줄 1개"));
        j(&USER.replace(":0", ":1")).unwrap();
        j(&USER.replace(":0", ":2")).unwrap();
        drop(j);
        let (loaded, _j) = s.resume(&id).unwrap();
        assert_eq!(
            (loaded.conversation.questions(), loaded.notices.len()),
            (3, 1)
        );
    }

    #[test]
    fn an_empty_file_does_not_hide_the_last_session() {
        let t = tmp("empty");
        let s = store(&t, "a");
        let id = written(&s);
        let empty = "00000000-0000-4000-8000-000000000000";
        fs::write(s.file(empty), "").unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(9);
        // 연 것을 쥐고 있으면 Windows 는 아래의 지우기를 막는다.
        fs::File::options()
            .append(true)
            .open(s.file(empty))
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(s.last().unwrap(), Some(id));
        // 목록에는 보여 지울 수 있다.
        assert_eq!(s.rows().unwrap().count(), 2);
        s.delete(empty).unwrap();
    }

    #[test]
    fn deleting_takes_broken_ones_too() {
        let t = tmp("delete");
        let s = store(&t, "a");
        let (x, y) = (written(&s), written(&s));
        fs::write(s.file(&y), "깨짐").unwrap();
        assert_eq!(s.rows().unwrap().filter(|r| r.loaded.is_err()).count(), 1);
        s.delete(&x).unwrap();
        assert_eq!(why(s.delete(&x)), NONE_HERE);
        // 대화 없이 남은 되돌리기의 내용도 함께 지운다.
        let (orphan, undo) = with_undo(&s);
        fs::remove_file(s.file(&orphan)).unwrap();
        assert_eq!(s.delete_all().unwrap().0, 1);
        assert!(!undo.exists() && !s.dir.exists());
    }

    /// 작업 폴더가 없어졌거나 읽지 못하는 것도 모든 폴더의 목록에서 지운다. 다른 폴더의 것은 그대로다.
    #[test]
    fn a_session_is_deleted_where_it_was_listed() {
        let t = tmp("listed");
        let all = Everywhere::new(&t.0.join(".openmake"));
        let (a, b) = (store(&t, "a"), store(&t, "b"));
        let ((lost, undo), broken, other) = (with_undo(&a), written(&b), written(&b));
        fs::write(b.file(&broken), "깨짐").unwrap();
        fs::remove_dir(t.0.join("a")).unwrap();
        for r in all.rows().unwrap().filter(|r| r.id != other) {
            assert_eq!(r.at.dir() == a.dir(), r.id == lost);
            r.at.delete(&r.id).unwrap();
        }
        assert!(!undo.exists() && !a.file(&lost).exists());
        assert!(!b.file(&broken).exists() && b.file(&other).exists());
    }

    /// 쓰는 중이면 되돌리기의 내용도 그대로다.
    #[test]
    fn a_session_in_use_keeps_its_undo() {
        let t = tmp("undo-in-use");
        let s = store(&t, "a");
        let (id, undo) = with_undo(&s);
        let kept = s.resume(&id).unwrap();
        assert!(why(s.delete(&id)).contains("다른 창"));
        assert!(s.file(&id).exists() && undo.join("blobs/b").exists());
        drop(kept);
        s.delete(&id).unwrap();
        assert!(!s.file(&id).exists() && !undo.exists());
    }

    /// 볼 수 없는 것을 없다고 하지 않고, 쓰는 중인지 알 수 없는 것을 지우지 않는다.
    #[cfg(unix)]
    #[test]
    fn what_cannot_be_checked_is_not_deleted() {
        use std::os::unix::fs::PermissionsExt;
        let t = tmp("unseen");
        let s = store(&t, "a");
        let id = written(&s);
        let mode = |p: &std::path::Path, m| {
            fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
        };
        mode(&s.dir, 0o400);
        let unseen = why(s.delete(&id));
        mode(&s.dir, 0o700);
        assert!(unseen.contains("보지 못했습니다"), "{unseen}");
        let kept = s.resume(&id).unwrap();
        mode(&s.file(&id), 0o400);
        assert!(why(s.delete(&id)).contains("쓰는 중인지"));
        drop(kept);
        mode(&s.file(&id), 0o600);
        s.delete(&id).unwrap();
    }

    /// 쥐기를 기다리는 사이에 지워진 것은 열지 않는다.
    #[cfg(unix)]
    #[test]
    fn a_session_deleted_while_waiting_is_not_held() {
        let t = tmp("hold-gone");
        let s = store(&t, "a");
        let file = s.file(&written(&s));
        let looking = super::peek(&file).unwrap();
        let held = super::hold(&file, || {
            fs::remove_file(&file).unwrap();
            drop(looking);
        });
        assert!(held.is_err_and(|e| e == NONE_HERE));
    }

    /// 되돌리기에 쓰는 앞의 내용이 있는 대화.
    fn with_undo(s: &Store) -> (String, PathBuf) {
        let id = written(s);
        let undo = s.dir.join(format!("{id}.undo"));
        fs::create_dir_all(undo.join("blobs")).unwrap();
        fs::write(undo.join("blobs/b"), "앞의 내용").unwrap();
        (id, undo)
    }

    /// 앞의 내용이 남았는데 "지웠습니다"라고 하지 않는다 — 대화가 남아야 다시 지울 수 있다.
    #[cfg(unix)]
    #[test]
    fn a_session_stays_when_its_undo_cannot_be_deleted() {
        use std::os::unix::fs::PermissionsExt;
        let t = tmp("undo-stuck");
        let s = store(&t, "a");
        let (id, undo) = with_undo(&s);
        let mode = |m| fs::set_permissions(undo.join("blobs"), fs::Permissions::from_mode(m));
        mode(0o500).unwrap();
        let one = s.delete(&id);
        let all = s.delete_all().unwrap();
        mode(0o700).unwrap();
        assert!(why(one).contains("되돌리기"));
        assert_eq!((all.0, all.1.len()), (0, 1));
        assert!(s.file(&id).exists() && undo.join("blobs/b").exists());
        s.delete(&id).unwrap();
        assert!(!undo.exists());
    }

    /// 조각을 지우지 못하면 목록도 남는다 — 목록만 없으면 되돌릴 것이 처음부터 없던 대화로 보인다.
    #[cfg(unix)]
    #[test]
    fn the_undo_list_goes_after_its_contents() {
        use std::os::unix::fs::PermissionsExt;
        let t = tmp("undo-order");
        let s = store(&t, "a");
        let (id, undo) = with_undo(&s);
        let list = undo.join("index.jsonl");
        fs::write(&list, "{}\n").unwrap();
        let mode = |m| fs::set_permissions(undo.join("blobs"), fs::Permissions::from_mode(m));
        mode(0o500).unwrap();
        let stuck = s.delete(&id);
        mode(0o700).unwrap();
        assert!(why(stuck).contains("되돌리기"));
        assert!(list.exists());
        s.delete(&id).unwrap();
        assert!(!undo.exists());
    }

    /// 다른 창이 모두 지우며 빈 폴더를 거두는 사이에 만든 첫 기록도 남는다.
    #[test]
    fn a_first_record_survives_the_folder_being_cleared() {
        let t = tmp("first-record");
        let s = store(&t, "a");
        let id = super::uuid_v4().unwrap();
        let mut times = 0;
        let made = s.create_when(&id, || {
            times += 1;
            if times == 1 {
                fs::remove_dir(&s.dir).unwrap();
            }
        });
        drop(made.unwrap());
        assert_eq!((times, s.ids().unwrap()), (2, vec![id]));
    }

    /// 지우는 동안 다른 창이 열면, 그 창의 기록이 사라진 파일에 쌓인다.
    #[cfg(unix)]
    #[test]
    fn a_session_being_deleted_is_not_opened() {
        let t = tmp("undo-race");
        let s = store(&t, "a");
        for _ in 0..40 {
            let (id, _) = with_undo(&s);
            let (go, other) = (std::sync::Barrier::new(2), s.clone());
            std::thread::scope(|scope| {
                let opened = scope.spawn(|| {
                    go.wait();
                    (0..200).find_map(|_| other.resume(&id).ok())
                });
                go.wait();
                let gone = s.delete(&id).is_ok();
                let opened = opened.join().unwrap();
                assert!(!(gone && opened.is_some()), "지운 대화를 열었다");
            });
            let _ = s.delete(&id);
        }
    }

    /// 링크는 그 이름만 지운다.
    #[cfg(unix)]
    #[test]
    fn a_linked_undo_is_unlinked() {
        let t = tmp("undo-link");
        let s = store(&t, "a");
        let (id, undo) = with_undo(&s);
        let away = t.0.join("away");
        fs::rename(&undo, &away).unwrap();
        std::os::unix::fs::symlink(&away, &undo).unwrap();
        s.delete(&id).unwrap();
        assert!(fs::symlink_metadata(&undo).is_err());
        assert!(away.join("blobs/b").exists());
    }

    #[cfg(unix)]
    #[test]
    fn files_are_private_and_links_are_refused() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let t = tmp("private");
        let s = store(&t, "a");
        let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let widen = |p: &std::path::Path, m| {
            fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
        };
        let id = written(&s);
        let sessions = t.0.join(".openmake/sessions");
        assert_eq!(
            (mode(&sessions), mode(&s.dir), mode(&s.file(&id))),
            (0o700, 0o700, 0o600)
        );
        // 넓혀진 권한은 다시 좁힌다.
        widen(&s.file(&id), 0o644);
        widen(&s.dir, 0o755);
        drop(s.resume(&id).unwrap());
        written(&s);
        assert_eq!((mode(&s.dir), mode(&s.file(&id))), (0o700, 0o600));

        // 파일·세션 폴더·`.openmake` 가 링크인 경우.
        let away = t.0.join("away");
        fs::rename(s.file(&id), &away).unwrap();
        symlink(&away, s.file(&id)).unwrap();
        assert!(why(s.resume(&id)).contains("심볼릭 링크"));
        s.delete(&id).unwrap();
        assert!(away.exists(), "링크가 가리키는 파일은 지우지 않는다");
        for dir in [s.dir.clone(), sessions, t.0.join(".openmake")] {
            let moved = t.0.join("moved");
            fs::rename(&dir, &moved).unwrap();
            symlink(&moved, &dir).unwrap();
            let before = fs::read_dir(&moved).unwrap().count();
            let (_, mut j) = s.start().unwrap();
            assert!(why(j(USER)).contains("심볼릭 링크"), "{}", dir.display());
            assert!(s.rows().is_err() && s.last().is_err());
            assert_eq!(fs::read_dir(&moved).unwrap().count(), before);
            fs::remove_file(&dir).unwrap();
            fs::rename(&moved, &dir).unwrap();
        }
    }
}
