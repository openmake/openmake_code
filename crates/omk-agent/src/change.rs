//! 파일 변경(`write`·`edit`·`delete`) — 무엇이 바뀌는지 만들어 묻고, 물은 그대로일 때만 코어에 넘긴다.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use omk_bridge_core::closed::Closed;
use omk_bridge_core::turn::Turn;

use crate::diff::{Diff, diff, stat};
use crate::paths::{FILE_MAX_BYTES, Spot, locate_file};
use crate::spec::{DELETE, EDIT, text};
use crate::tools::{Cause, Failed, Tools};
use crate::undo::{ChangeLog, ChangeRecord, Restored};
use serde_json::{Map, Value, json};

/// 사용자에게 보일 변경 하나. 글은 모두 믿지 않는 입력이다 — 찍는 쪽이 보이는 꼴로 바꾼다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// 폴더 기준 경로.
    pub path: String,
    /// 심링크라 실제로는 다른 파일이 바뀔 때 그 경로.
    pub real: Option<String>,
    pub what: ChangeKind,
}

impl Change {
    /// 바뀐 파일의 이름 — 되돌리기의 기록에 적히는 것과 같다. 링크를 지운 것만 링크의 이름이다.
    pub fn changed(&self) -> &str {
        let real = self
            .real
            .as_ref()
            .filter(|_| self.what != ChangeKind::Unlink);
        real.unwrap_or(&self.path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    /// 새 파일의 내용.
    New(String),
    Edit(Diff),
    /// 지울 파일의 크기(bytes).
    Delete(u64),
    /// 링크를 지운다 — 가리키는 파일은 그대로다.
    Unlink,
}

impl ChangeKind {
    /// 줄마다 견주지 못했다([`Diff::rough`]).
    pub fn rough(&self) -> bool {
        matches!(self, ChangeKind::Edit(d) if d.rough)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeAnswer {
    Yes,
    /// 이 세션 동안 파일 변경 모두.
    All,
    No,
}

/// 확인에서 거부한 변경의 결과 — 이 글자와 같은가로 가린다.
pub(crate) const CHANGE_REJECTED: &str = "사용자가 파일 변경을 거절했습니다";

pub type ChangeConfirm =
    Box<dyn Fn(Change) -> Pin<Box<dyn Future<Output = ChangeAnswer> + Send>> + Send + Sync>;

/// 파일 변경을 어떻게 허용할지.
pub enum ChangePolicy {
    Ask(ChangeConfirm),
    /// 묻지 않고 한다.
    Allow,
    /// 물을 수 없어 모두 거절한다 — 모델에 돌려줄 까닭.
    Refuse(String),
}

pub(crate) struct Changes {
    policy: ChangePolicy,
    all: AtomicBool,
    /// 명령의 관문과 같은 칸이다.
    turn: Turn,
    log: Mutex<Option<ChangeLog>>,
    last: Mutex<Option<Change>>,
}

impl Changes {
    pub(crate) fn new(policy: ChangePolicy, turn: Turn) -> Changes {
        Changes {
            policy,
            all: AtomicBool::new(false),
            turn,
            log: Mutex::new(None),
            last: Mutex::new(None),
        }
    }

    async fn approve(&self, change: Change) -> Result<(), Failed> {
        let ask = match &self.policy {
            ChangePolicy::Allow => return Ok(()),
            ChangePolicy::Refuse(why) => return Err(Failed::new(Cause::Denied, why.clone())),
            // 다른 화면이 시킨 차례에서는 듣지 않는다(지우지도 않는다).
            ChangePolicy::Ask(_) if self.turn.hears_all() && self.all.load(Ordering::SeqCst) => {
                return Ok(());
            }
            ChangePolicy::Ask(ask) => ask,
        };
        match ask(change).await {
            ChangeAnswer::Yes => Ok(()),
            ChangeAnswer::All => {
                self.all.store(true, Ordering::SeqCst);
                Ok(())
            }
            ChangeAnswer::No => Err(Failed::new(Cause::Denied, CHANGE_REJECTED)),
        }
    }
}

/// `old` 가 나오는 자리의 수 — 겹치는 것도 센다("aaa" 의 "aa" 는 둘이라 어느 쪽인지 알 수 없다).
fn places(content: &str, old: &str) -> usize {
    let step = old.chars().next().map_or(1, char::len_utf8);
    let (mut n, mut from) = (0, 0);
    while let Some(i) = content[from..].find(old) {
        n += 1;
        from += i + step;
    }
    n
}

fn edited(content: &str, args: &Map<String, Value>) -> Result<String, Failed> {
    let (old, new) = (text(args, "old"), text(args, "new"));
    if old == new {
        return Err("old 와 new 가 같습니다 — 바뀌는 것이 없습니다".into());
    }
    let all = args.get("replace_all") == Some(&Value::Bool(true));
    match places(content, old) {
        0 => {
            let crlf = if content.contains("\r\n") && !old.contains('\r') && old.contains('\n') {
                "(이 파일의 줄바꿈은 \\r\\n 입니다) "
            } else {
                ""
            };
            let text = format!(
                "old 를 파일에서 찾지 못했습니다 {crlf}— 파일을 다시 읽고 공백까지 똑같이 옮기세요"
            );
            Err(Failed::new(Cause::EditNoMatch, text))
        }
        n if n > 1 && !all => {
            let text = format!(
                "old 가 {n}곳에 있습니다 — 앞뒤 줄을 더 넣어 한 곳만 맞게 하거나 replace_all 을 쓰세요"
            );
            Err(Failed::new(Cause::EditAmbiguous, text))
        }
        _ => {
            let n = content.matches(old).count();
            let len = (content.len() - n * old.len()).saturating_add(n.saturating_mul(new.len()));
            fits(len)?;
            Ok(content.replace(old, new))
        }
    }
}

fn fits(len: usize) -> Result<(), String> {
    if len as u64 > FILE_MAX_BYTES {
        return Err(format!(
            "쓴 뒤의 파일이 너무 큽니다({len} bytes, 상한 {FILE_MAX_BYTES}) — 쓰지 않았습니다"
        ));
    }
    Ok(())
}

/// 쓰고 나면 다시 읽지 못할 글은 쓰지 않는다 — 다음 고침도 되돌리기도 할 수 없게 된다([`Tools::content`] 가 거절하는 것과 같다).
fn readable(after: &str) -> Result<(), String> {
    fits(after.len())?;
    if after.contains(UNREADABLE) {
        return Err(
            "쓸 글에 깨진 글자(U+FFFD)나 NUL 이 있어 쓰지 않았습니다 — 그 글자를 빼거나 이스케이프로 적으세요"
                .to_owned(),
        );
    }
    Ok(())
}

/// 글이 아닌 파일로 보는 글자.
const UNREADABLE: [char; 2] = ['\u{fffd}', '\0'];

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let at = |i: usize| usize::from(c.get(i).copied().unwrap_or(0));
        let n = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            out.push(if i <= c.len() {
                char::from(ABC[(n >> (18 - 6 * i)) & 63])
            } else {
                '='
            });
        }
    }
    out
}

/// 그 이름에 있는 것.
struct OnDisk {
    link: bool,
    mode: Option<u32>,
}

fn on_disk_entry(p: &Path) -> Option<OnDisk> {
    let m = std::fs::symlink_metadata(p).ok()?;
    let link = m.file_type().is_symlink();
    #[cfg(unix)]
    let mode = Some(std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777);
    #[cfg(not(unix))]
    let mode = None;
    Some(OnDisk {
        link,
        mode: mode.filter(|_| !link),
    })
}

/// 그 이름이나 그 위의 폴더가 링크인가.
fn through_link(root: &Path, rel: &str) -> bool {
    Path::new(rel)
        .ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .any(|p| on_disk_entry(&root.join(p)).is_some_and(|e| e.link))
}

/// 되돌릴 권한에서 지금 닫혀 있는 것을 뺀다. 새 파일은 누구나 읽고 주인이 쓰므로, 그것이 없으면 그 뒤에 좁힌 것이다.
/// 실행 권한은 파일을 다시 만들며 빠지는 것이라 좁힌 것으로 보지 않는다.
fn narrowed(mode: u32, now: Option<u32>) -> u32 {
    let mut closed = 0o644 & !now.unwrap_or(0o777);
    for others in [0o070, 0o007] {
        if closed & others != 0 {
            closed |= others;
        }
    }
    mode & !closed
}

/// 보통 파일의 권한을 바꾼다. 연 것이 본 그 파일일 때만 — 링크를 따라가 다른 파일을 바꾸지 않는다.
#[cfg(unix)]
fn set_mode(p: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let failed = |e: std::io::Error| format!("권한을 맞추지 못했습니다: {e}");
    let seen = std::fs::symlink_metadata(p).map_err(failed)?;
    if !seen.is_file() {
        return Err("권한을 맞추지 못했습니다: 보통 파일이 아닙니다".to_owned());
    }
    let f = std::fs::File::open(p).map_err(failed)?;
    let opened = f.metadata().map_err(failed)?;
    if (opened.dev(), opened.ino()) != (seen.dev(), seen.ino()) {
        return Err("권한을 맞추지 못했습니다: 그 사이 파일이 바뀌었습니다".to_owned());
    }
    f.set_permissions(std::fs::Permissions::from_mode(mode & 0o777))
        .map_err(failed)
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: u32) -> Result<(), String> {
    Ok(())
}

/// 곁의 임시 파일 `temp` 를 `path` 로 옮긴다. 둘은 같은 폴더라, 그 사이 폴더가 링크로 바뀌면 임시 파일을 찾지 못해 멈춘다.
fn put(root: &str, temp: &str, path: &str, closed: &Closed) -> Result<(), String> {
    let spot = locate_file(root, path, closed)?;
    let to = Path::new(root).join(&spot.rel);
    if on_disk_entry(&to).is_some() || through_link(Path::new(root), &spot.rel) {
        return Err(CHANGED_MEANWHILE.to_owned());
    }
    std::fs::rename(Path::new(root).join(temp), to).map_err(|e| format!("되살리지 못했습니다: {e}"))
}

const CHANGED_MEANWHILE: &str = "되돌리는 사이에 바뀌었습니다";

impl Tools {
    /// 방금 끝난 호출이 바꾼 것 — 한 번 꺼내면 비운다. 도구는 한 번에 하나씩 돈다.
    pub(crate) fn take_change(&self) -> Option<Change> {
        self.changes
            .last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// 파일을 바꿀 때마다 `log`에 넘긴다 — 코어에 쓴 뒤, 성공했을 때만.
    pub fn log_changes(self, log: ChangeLog) -> Tools {
        *self
            .changes
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(log);
        self
    }

    async fn file(&self, path: &str) -> Result<Spot, String> {
        let path = path.to_owned();
        self.on_disk(move |root, closed| locate_file(root, &path, closed))
            .await
    }

    /// 있는 파일의 내용. 글이 아니면 거절한다 — 깨진 바이트가 바뀐 채 다시 쓰인다.
    async fn content(&self, spot: &Spot) -> Result<Option<String>, String> {
        let content = self.taken(spot).await?;
        if content.as_ref().is_some_and(|c| c.contains(UNREADABLE)) {
            return Err("UTF-8 글 파일이 아니라 고치지 않습니다".to_owned());
        }
        Ok(content)
    }

    /// 있는 파일을 읽은 그대로 — UTF-8 이 아닌 바이트는 U+FFFD 로 온다.
    async fn taken(&self, spot: &Spot) -> Result<Option<String>, String> {
        if spot.len.is_none() {
            return Ok(None);
        }
        let r = self
            .send(&json!({"kind": "read", "path": spot.rel}))
            .await?;
        Ok(Some(r.content.unwrap_or_default()))
    }

    /// 파일에 정말 그 글로 적혀 있는가 — U+FFFD 가 든 글은 읽은 것만으로 깨진 것과 가를 수 없다.
    async fn spelled(&self, spot: &Spot, content: &str) -> bool {
        let (rel, want) = (spot.rel.clone(), content.to_owned());
        let same = move |root: &str, _: &Closed| {
            let on_disk = std::fs::read(Path::new(root).join(rel));
            Ok(on_disk.is_ok_and(|b| b == want.as_bytes()))
        };
        self.on_disk(same).await.unwrap_or(false)
    }

    /// 파일의 내용(없으면 None) — 경로 검사는 다른 도구와 같다. 글이 아니면 Err.
    pub async fn text(&self, path: &str) -> Result<Option<String>, String> {
        let spot = self.file(path).await?;
        let content = self.taken(&spot).await?;
        if let Some(c) = &content
            && (c.contains('\0') || c.contains('\u{fffd}') && !self.spelled(&spot, c).await)
        {
            return Err("UTF-8 글 파일이 아닙니다".to_owned());
        }
        Ok(content)
    }

    /// 지금 파일의 권한(유닉스의 아홉 비트) — 없거나 링크면 `None`.
    pub async fn mode(&self, path: &str) -> Option<u32> {
        let spot = self.file(path).await.ok()?;
        self.entry(&spot.rel).await.and_then(|e| e.mode)
    }

    async fn entry(&self, rel: &str) -> Option<OnDisk> {
        let rel = rel.to_owned();
        self.on_disk(move |root, _| Ok(on_disk_entry(&Path::new(root).join(rel))))
            .await
            .ok()?
    }

    /// 기록한 이름의 자리가 그 뒤에 링크로 바뀌었는가 — 기록은 언제나 링크를 푼 이름이다.
    pub async fn relinked(&self, path: &str) -> bool {
        let path = path.to_owned();
        self.on_disk(move |root, _| Ok(through_link(Path::new(root), &path)))
            .await
            .unwrap_or(true)
    }

    /// 묻지 않고 그 모양으로 되돌린다. 사용자가 친 명령(/undo·/redo)만 부른다. `ChangePolicy`를 보지 않고 `log`에도 넘기지 않는다.
    /// `still` 은 지금 내용이 기대한 것인가 — 쓰기 직전에 다시 읽어 묻고, 아니면 건드리지 않는다.
    pub async fn restore(
        &self,
        path: &str,
        to: Restored<'_>,
        still: impl Fn(Option<&str>) -> bool,
    ) -> Result<(), String> {
        if self.relinked(path).await {
            return Err(CHANGED_MEANWHILE.to_owned());
        }
        // 쓰기 직전에 경로 검사를 다시 지난다 — 링크가 끼어들면 거절한다.
        let spot = self.file(path).await?;
        let now = self.content(&spot).await?;
        if !still(now.as_deref()) || self.relinked(&spot.rel).await {
            return Err(CHANGED_MEANWHILE.to_owned());
        }
        let Some(new) = to.content else {
            if now.is_some() {
                self.send(&json!({"kind": "delete", "path": spot.rel}))
                    .await?;
            }
            return Ok(());
        };
        let mode = to.mode.unwrap_or(0o600);
        if now.is_some() {
            return match to.remade {
                true => {
                    let now = self.entry(&spot.rel).await.and_then(|e| e.mode);
                    self.fill(&spot.rel, new, narrowed(mode, now)).await
                }
                false => self.write(&spot.rel, new).await,
            };
        }
        // 없는 파일은 곁에 다 쓴 뒤 이름을 바꾼다 — 도중에 끊겨도 반쯤 쓴 것이 그 이름에 남아 다음 되돌리기를 막지 않는다.
        let at = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
        let name = format!(".omk-undo-{}-{}.tmp", std::process::id(), at.as_nanos());
        let temp = match spot.rel.rsplit_once('/') {
            Some((folder, _)) => format!("{folder}/{name}"),
            None => name,
        };
        // 이미 있으면 우리 것이 아니다 — 쓰지도 지우지도 않는다.
        if self.file(&temp).await?.len.is_some() {
            return Err(CHANGED_MEANWHILE.to_owned());
        }
        let done = async {
            self.write(&temp, "").await?;
            self.fill(&temp, new, mode).await?;
            let (from, to) = (temp.clone(), spot.rel.clone());
            self.on_disk(move |root, closed| put(root, &from, &to, closed))
                .await
        }
        .await;
        if done.is_err() {
            let _ = self.send(&json!({"kind": "delete", "path": temp})).await;
        }
        done
    }

    async fn write(&self, rel: &str, text: &str) -> Result<(), String> {
        let text = base64(text.as_bytes());
        self.send(&json!({"kind": "write", "path": rel, "contentB64": text}))
            .await?;
        Ok(())
    }

    /// 있는 파일의 권한을 맞추고 내용을 쓴다 — 내용이 들어가기 전에 권한부터다. 나만 읽던 파일이 잠깐도 남에게 열리지 않게.
    async fn fill(&self, rel: &str, text: &str, mode: u32) -> Result<(), String> {
        // 주인이 쓰지 못하는 권한은 다 쓴 뒤에 맞춘다.
        self.set_mode(rel, mode | 0o600).await?;
        self.write(rel, text).await?;
        if mode & 0o600 != 0o600 {
            self.set_mode(rel, mode).await?;
        }
        Ok(())
    }

    async fn set_mode(&self, rel: &str, mode: u32) -> Result<(), String> {
        let rel = rel.to_owned();
        self.on_disk(move |root, _| set_mode(&Path::new(root).join(rel), mode))
            .await
    }

    /// 한 일을 한 줄로 돌려준다.
    pub(crate) async fn change(
        &self,
        name: &str,
        args: &Map<String, Value>,
    ) -> Result<String, Failed> {
        if let ChangePolicy::Refuse(why) = &self.changes.policy {
            return Err(Failed::new(Cause::Denied, why.clone()));
        }
        let spot = self.file(text(args, "path")).await?;
        let missing = || Failed::new(Cause::NoFile, format!("파일이 없습니다: {}", spot.rel));
        let mut lost = false;
        let (before, after) = if name == DELETE {
            // 글이 아닌 파일은 지우되, 되돌릴 앞 내용은 없다.
            let before = match self.content(&spot).await {
                Ok(before) => before,
                Err(_) => {
                    lost = true;
                    None
                }
            };
            (before, None)
        } else {
            let before = self.content(&spot).await?;
            let after = match &before {
                _ if name != EDIT => text(args, "content").to_owned(),
                Some(content) => edited(content, args)?,
                None => return Err(missing()),
            };
            readable(&after)?;
            (before, Some(after))
        };
        let link = name == DELETE && self.entry(&spot.rel).await.is_some_and(|e| e.link);
        let (what, done) = match (&before, &after) {
            (_, None) if link && spot.len.is_some() => (ChangeKind::Unlink, DELETED.to_owned()),
            (_, None) => {
                let len = spot.len.ok_or_else(missing)?;
                (ChangeKind::Delete(len), DELETED.to_owned())
            }
            (None, Some(new)) => (
                ChangeKind::New(new.clone()),
                format!("{MADE}{} bytes)", new.len()),
            ),
            (Some(old), Some(new)) if old == new => {
                return Ok(format!("{SAME}{}", spot.rel));
            }
            (Some(old), Some(new)) => {
                let diff = diff(old, new);
                let done = format!("{EDITED}{})", stat(&diff.lines));
                (ChangeKind::Edit(diff), done)
            }
        };
        let change = Change {
            path: spot.rel.clone(),
            real: spot.real.clone(),
            what,
        };
        self.changes.approve(change.clone()).await?;
        // 묻는 동안 파일이 바뀌었으면 본 것과 다른 것을 쓰게 된다.
        let now = self.file(&spot.rel).await?;
        if now != spot
            || ((after.is_some() || before.is_some()) && self.content(&now).await? != before)
        {
            return Err("확인하는 동안 파일이 바뀌어 그만두었습니다 — 다시 읽고 하세요".into());
        }
        let logged = self
            .changes
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        let entry = match logged {
            true => self.entry(&spot.rel).await,
            false => None,
        };
        let req = match &after {
            Some(new) => {
                json!({"kind": "write", "path": spot.rel, "contentB64": base64(new.as_bytes())})
            }
            None => json!({"kind": "delete", "path": spot.rel}),
        };
        self.send(&req).await?;
        *self
            .changes
            .last
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(change);
        if let Some(log) = self
            .changes
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            // 지운 것이 링크면 내용으로는 되살릴 수 없다.
            let link = after.is_none() && entry.as_ref().is_some_and(|e| e.link);
            // 같은 파일을 다른 이름(대소문자, 폴더 안의 링크)으로 고쳐도 한 파일로 적는다.
            let real = spot.real.clone().filter(|_| !link);
            log(&ChangeRecord {
                path: real.unwrap_or_else(|| spot.rel.clone()),
                before,
                after,
                mode: entry.and_then(|e| e.mode),
                lost: lost || link,
            });
        }
        Ok(format!("{done}: {}", spot.rel))
    }
}

const MADE: &str = "새로 만들었습니다(";
const EDITED: &str = "고쳤습니다(";
const DELETED: &str = "지웠습니다";
const SAME: &str = "이미 같은 내용입니다: ";

/// 결과 글에 적힌 변경.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToldChange {
    pub path: String,
    pub what: ChangeTold,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeTold {
    Made {
        bytes: usize,
    },
    Edited {
        added: usize,
        removed: usize,
    },
    Deleted,
    /// 이미 그 내용이라 바꾸지 않았다.
    Same,
}

/// 파일을 바꾸는 도구의 결과 글을 다시 읽는다. 바꾸지 못한 까닭이면 `None`.
pub fn told_change(text: &str) -> Option<ToldChange> {
    let of = |path: &str, what| {
        Some(ToldChange {
            path: path.to_owned(),
            what,
        })
    };
    if let Some(path) = text.strip_prefix(SAME) {
        return of(path, ChangeTold::Same);
    }
    if let Some(rest) = text.strip_prefix(MADE) {
        let (bytes, path) = rest.split_once(" bytes): ")?;
        let bytes = bytes.parse().ok()?;
        return of(path, ChangeTold::Made { bytes });
    }
    if let Some(rest) = text.strip_prefix(EDITED) {
        let (stat, path) = rest.split_once("): ")?;
        let (added, removed) = stat.strip_prefix('+')?.split_once(" -")?;
        let (added, removed) = (added.parse().ok()?, removed.parse().ok()?);
        return of(path, ChangeTold::Edited { added, removed });
    }
    let path = text.strip_prefix(DELETED)?.strip_prefix(": ")?;
    of(path, ChangeTold::Deleted)
}

#[cfg(test)]
mod told_tests {
    use super::*;

    #[test]
    fn a_result_is_read_back() {
        let of = |t: &str| told_change(t).map(|t| (t.path, t.what));
        let made = ChangeTold::Made { bytes: 12 };
        let edited = ChangeTold::Edited {
            added: 1,
            removed: 20,
        };
        for (text, want) in [
            (format!("{MADE}12 bytes): a): b"), Some(made)),
            (format!("{EDITED}+1 -20): a): b"), Some(edited)),
            (format!("{DELETED}: a): b"), Some(ChangeTold::Deleted)),
            (format!("{SAME}a): b"), Some(ChangeTold::Same)),
            ("파일이 없습니다: a".to_owned(), None),
            (format!("{EDITED}+x -1): a"), None),
        ] {
            assert_eq!(of(&text), want.map(|w| ("a): b".to_owned(), w)), "{text}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{base64, edited, places};

    #[test]
    fn overlapping_places_are_counted() {
        assert_eq!(places("aaa", "aa"), 2);
        assert_eq!(places("가나가나", "가나"), 2);
        assert_eq!(places("가", "나"), 0);
    }

    /// 넘칠 글을 만들어 보고 나서 거절하지 않는다 — 만드는 동안 메모리를 다 쓴다.
    #[test]
    fn a_change_that_grows_too_big_is_refused_before_it_is_made() {
        let args = [
            ("old", "a".into()),
            ("new", "b".repeat(50).into()),
            ("replace_all", true.into()),
        ];
        let args = &args.map(|(k, v)| (k.to_owned(), v)).into_iter().collect();
        assert!(edited(&"a".repeat(200_000), args).is_err());
        assert!(edited(&"a".repeat(1_000), args).is_ok_and(|s| s.len() == 50_000));
    }

    #[test]
    fn base64_is_read_back_by_the_core() {
        for s in ["", "a", "ab", "abc", "가나\r\n\t😀"] {
            let back = omk_bridge_core::base64_lenient::decode(&base64(s.as_bytes()));
            assert_eq!(back, s.as_bytes());
        }
        assert_eq!(base64(b"ab"), "YWI=");
    }
}
