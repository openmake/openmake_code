//! 사용자가 작업 폴더를 보는 길 — 폴더 하나의 이름, 파일 하나의 글, 파일 이름 모두. 모델의 도구와 같은 문([`locate`]·닫힌 자리)을 지난다.
//! 거절한 까닭은 글이 아니라 값으로 준다. 부르는 쪽이 제 화면의 말로 바꾼다.

use std::collections::VecDeque;
use std::path::Path;
use std::time::Instant;

use omk_bridge_core::closed::Closed;
use omk_bridge_core::constants::CODE_NAV_EXCLUDED_DIRS;
use omk_bridge_core::msg::ToolOutput;
use serde_json::json;

use crate::paths::{FILE_MAX_BYTES, PRIVATE, Spot, locate, private_path};
use crate::spec::{LIST, READ};
use crate::tools::Tools;

/// 앞의 이만큼에 0 바이트가 있으면 글이 아니다(git 과 같은 가늠).
const SNIFF: usize = 8 * 1024;
/// 이름 찾기가 내놓는 파일의 상한. 이름만이라 코드 찾기(`code_nav`)의 것보다 넉넉하다.
const FOUND_MAX: usize = 50_000;

/// 보이지 않는 까닭.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unread {
    /// 자격증명이 있을 수 있는 자리.
    Private,
    /// 폴더 밖이거나, 밖을 가리키거나 끊긴 링크.
    Outside,
    /// 그런 폴더가 없다.
    Gone,
    NotFolder,
    NotFile,
    /// 그 밖의 실패(시간 초과, 권한). 엔진의 글이다.
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
    /// 폴더가 앞, 그 안에서 이름 차례.
    pub entries: Vec<Entry>,
    /// 한도에서 잘렸다.
    pub more: bool,
    /// 가려서 뺀 수.
    pub hidden: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Text(String),
    Binary,
    /// 읽는 상한을 넘는다 — 읽지 않았다.
    Big,
    None,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// 폴더 기준 경로, 이름 차례.
    pub files: Vec<String>,
    /// 한도나 시간에서 잘렸거나, 읽지 못한 폴더가 있다.
    pub more: bool,
    /// 가려서 뺀 수. 폴더는 하나로 센다.
    pub hidden: usize,
}

fn place(root: &str, path: &str, closed: &Closed) -> Result<Spot, Unread> {
    let path = Some(path).filter(|p| !p.is_empty());
    locate(root, path, closed).map_err(|why| {
        if why == PRIVATE {
            Unread::Private
        } else {
            Unread::Outside
        }
    })
}

impl Tools {
    /// 폴더 하나의 이름을 `max` 개까지. `folder` 가 비면 작업 폴더다. 도구가 거절할 자리는 내놓지 않고 센다.
    pub async fn listed(&self, folder: &str, max: usize) -> Result<Listed, Unread> {
        let at = folder.to_owned();
        self.seen(move |root, closed| {
            let spot = place(root, &at, closed)?;
            match std::fs::metadata(Path::new(root).join(spot.rel)) {
                Ok(m) if m.is_dir() => Ok(()),
                Ok(_) => Err(Unread::NotFolder),
                Err(_) => Err(Unread::Gone),
            }
        })
        .await?;
        let mut req = json!({"kind": LIST});
        if !folder.is_empty() {
            req["path"] = folder.into();
        }
        let got = self.send(&req).await.map_err(Unread::Failed)?;
        let hidden = match got.tool.as_deref() {
            Some(ToolOutput::Skipped(n)) => *n,
            _ => 0,
        };
        let names = got.entries.unwrap_or_default();
        let at = folder.to_owned();
        self.seen(move |root, closed| Ok(sorted(root, &at, closed, names, hidden, max)))
            .await
    }

    /// 파일 하나의 글. 없는 것과 글이 아닌 것은 실패가 아니다.
    pub async fn body(&self, path: &str) -> Result<Body, Unread> {
        let at = path.to_owned();
        let early = self
            .seen(move |root, closed| {
                let spot = place(root, &at, closed)?;
                // 여는 것은 코어가 한다 — 여기서는 열면 멈추는 것(파이프)과 큰 것을 가려낸다.
                match std::fs::metadata(Path::new(root).join(spot.rel)) {
                    Err(_) => Ok(Some(Body::None)),
                    Ok(m) if !m.is_file() => Err(Unread::NotFile),
                    Ok(m) if m.len() > FILE_MAX_BYTES => Ok(Some(Body::Big)),
                    Ok(_) => Ok(None),
                }
            })
            .await?;
        if let Some(early) = early {
            return Ok(early);
        }
        let req = json!({"kind": READ, "path": path});
        let got = self.send(&req).await.map_err(Unread::Failed)?;
        let text = got.content.unwrap_or_default();
        Ok(if text.bytes().take(SNIFF).any(|b| b == 0) {
            Body::Binary
        } else {
            Body::Text(text)
        })
    }

    /// 작업 폴더 아래의 파일 이름 모두. 내용은 읽지 않는다. 링크는 따라가지 않고, 코드 찾기가 건너뛰는 폴더(`node_modules` 들)와 cargo 가
    /// 만든 `target` 도 뺀다.
    pub async fn found(&self) -> Result<Found, Unread> {
        // 시간에 걸리면 읽은 데까지 준다 — 제한보다 먼저 멈춰야 그것이 온다.
        let until = Instant::now() + self.check_timeout * 4 / 5;
        self.seen(move |root, closed| {
            place(root, "", closed)?;
            Ok(find(root, closed, FOUND_MAX, until))
        })
        .await
    }

    async fn seen<T: Send + 'static>(
        &self,
        f: impl FnOnce(&str, &Closed) -> Result<T, Unread> + Send + 'static,
    ) -> Result<T, Unread> {
        self.on_disk(move |root, closed| Ok(f(root, closed)))
            .await
            .map_err(Unread::Failed)?
    }
}

/// 얕은 폴더부터 훑는다 — 깊은 폴더 하나가 한도를 다 써도 위쪽의 파일은 남는다.
fn find(root: &str, closed: &Closed, max: usize, until: Instant) -> Found {
    let mut out = Found::default();
    let mut left = VecDeque::from([String::new()]);
    'all: while let Some(at) = left.pop_front() {
        let Ok(read) = std::fs::read_dir(Path::new(root).join(&at)) else {
            out.more = true;
            continue;
        };
        let mut names: Vec<_> = read
            .flatten()
            .filter_map(|e| Some((e.file_name(), e.file_type().ok()?)))
            .collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        let crated = names.iter().any(|(n, _)| n == "Cargo.toml");
        for (name, kind) in names {
            if Instant::now() >= until {
                out.more = true;
                break 'all;
            }
            // UTF-8 이 아닌 이름은 그 이름으로 다시 열 수 없다.
            let Some(name) = name.to_str() else {
                out.hidden += 1;
                continue;
            };
            let skipped = CODE_NAV_EXCLUDED_DIRS.contains(&name) || crated && name == "target";
            if kind.is_symlink() || skipped && kind.is_dir() {
                continue;
            }
            let path = match at.as_str() {
                "" => name.to_owned(),
                at => format!("{at}/{name}"),
            };
            let abs = Path::new(root).join(&path);
            let shut = abs.to_str().is_none_or(|p| closed.has(p));
            if shut || private_path(Path::new(&path)) {
                out.hidden += 1;
            } else if kind.is_dir() {
                left.push_back(path);
            } else if kind.is_file() {
                if out.files.len() == max {
                    out.more = true;
                    break 'all;
                }
                out.files.push(path);
            }
        }
    }
    out.files.sort();
    out
}

fn sorted(
    root: &str,
    at: &str,
    closed: &Closed,
    names: Vec<String>,
    hidden: usize,
    max: usize,
) -> Listed {
    let mut out = Listed {
        hidden,
        ..Listed::default()
    };
    let (dirs, files): (Vec<_>, Vec<_>) = names.into_iter().partition(|n| n.ends_with('/'));
    for listed in dirs.into_iter().chain(files) {
        if out.entries.len() == max {
            out.more = true;
            break;
        }
        let name = listed.strip_suffix('/').unwrap_or(&listed);
        let path = if at.is_empty() {
            name.to_owned()
        } else {
            format!("{at}/{name}")
        };
        if place(root, &path, closed).is_err() {
            out.hidden += 1;
            continue;
        }
        out.entries.push(Entry {
            // 폴더를 가리키는 링크는 코어가 파일처럼 준다.
            dir: std::fs::metadata(Path::new(root).join(&path)).is_ok_and(|m| m.is_dir()),
            name: name.to_owned(),
        });
    }
    // 링크로 온 폴더도 앞에 세운다.
    out.entries.sort_by_key(|e| !e.dir);
    out
}
