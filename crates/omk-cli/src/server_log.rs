//! 띄운 서버의 기록 — 우리가 강제로 죽으면 서버가 남을 수 있어 다음 실행이 알린다. 우리가 끝내 주지는 않는다: 시간이 지난 pid 는 다른
//! 프로그램일 수 있다.
//!
//! 파일은 프로세스마다 하나(`servers-<우리 pid>.json`)이고 살아 있는 동안 잠가 둔다. 잠겨 있지 않으면 주인이 죽은 것이다.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use omk_agent::ServerEvent;
use omk_bridge_host::visible;
use serde_json::{Value, json};

use crate::private_file;
use crate::sessions::now;
use crate::text;

const FILE_MAX: u64 = 64 * 1024;
/// 기록과 알림에 남길 명령의 길이(UTF-16).
const COMMAND_SHOWN: usize = 200;

pub(crate) struct ServerLog {
    dir: PathBuf,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    file: Option<File>,
    up: BTreeMap<u32, (String, String)>,
}

fn path(dir: &Path) -> PathBuf {
    dir.join(format!("servers-{}.json", std::process::id()))
}

/// 잠갔으면 참. Windows 는 쓰려고 여는 데서 이미 막힌다.
fn locked(f: &File) -> bool {
    cfg!(windows) || f.try_lock().is_ok()
}

fn create(dir: &Path) -> std::io::Result<File> {
    // 세션을 저장하지 않는 한 번 묻기에서는 아직 폴더가 없을 수 있다.
    for d in dir.parent().into_iter().chain([dir]) {
        private_file::private_dir(d).map_err(std::io::Error::other)?;
    }
    let path = path(dir);
    // 같은 pid 를 쓰던 지난 실행의 것 — 알림은 시작할 때 끝났다.
    let _ = std::fs::remove_file(&path);
    let mut o = File::options();
    o.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    // 쥔 동안 남은 읽기만 한다 — `private_file::writer` 와 같다.
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 1);
    let f = o.open(&path)?;
    let _ = locked(&f);
    Ok(f)
}

fn write(f: &mut File, up: &BTreeMap<u32, (String, String)>) -> std::io::Result<()> {
    let all: Vec<Value> = up
        .iter()
        .map(|(pid, (command, at))| json!({"pid": pid, "command": command, "started": at}))
        .collect();
    f.set_len(0)?;
    f.seek(SeekFrom::Start(0))?;
    f.write_all(Value::from(all).to_string().as_bytes())
}

impl ServerLog {
    pub(crate) fn new(dir: PathBuf) -> ServerLog {
        ServerLog {
            dir,
            state: Mutex::default(),
        }
    }

    /// 적지 못해도 서버는 그대로 돈다 — 알림만 없다.
    pub(crate) fn see(&self, e: ServerEvent) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let s = &mut *s;
        match e {
            ServerEvent::Up { pid, command } => {
                let command = text::head16(&text::one_line(&command), COMMAND_SHOWN);
                s.up.insert(pid, (command, now()));
            }
            ServerEvent::Down { pid } => {
                s.up.remove(&pid);
            }
        }
        if s.up.is_empty() {
            if s.file.take().is_some() {
                let _ = std::fs::remove_file(path(&self.dir));
            }
            return;
        }
        if s.file.is_none() {
            s.file = create(&self.dir).ok();
        }
        if let Some(f) = &mut s.file {
            let _ = write(f, &s.up);
        }
    }
}

/// 주인이 죽은 기록을 지우고, 남았을 수 있는 서버를 알릴 글을 돌려준다.
pub(crate) fn leftovers(dir: &Path) -> Vec<String> {
    let Ok(list) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in list.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let ours = name
            .strip_prefix("servers-")
            .and_then(|n| n.strip_suffix(".json"))
            .is_some_and(|n| n.parse::<u32>().is_ok());
        if !ours {
            continue;
        }
        let Ok(Some(mut f)) = private_file::open(&e.path(), true, FILE_MAX) else {
            continue;
        };
        if !locked(&f) {
            continue;
        }
        let mut body = String::new();
        // 갓 만들어 아직 적지 않은 것일 수 있다.
        if f.read_to_string(&mut body).is_err() || body.is_empty() {
            continue;
        }
        drop(f);
        let _ = std::fs::remove_file(e.path());
        let all: Vec<Value> = serde_json::from_str(&body).unwrap_or_default();
        for v in all {
            let Some(pid) = v["pid"].as_u64() else {
                continue;
            };
            out.push(format!(
                "지난 실행이 남긴 서버가 있을 수 있습니다 — pid {pid}, {}, {} 시작. 직접 확인하고 끝내세요.",
                visible::line(v["command"].as_str().unwrap_or("?")),
                text::when(v["started"].as_str())
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn only_records_without_an_owner_are_told_and_removed() {
        let root = std::env::temp_dir().join(format!("omk-server-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // 세션 자리는 아직 없다.
        let dir = root.join("sessions").join("folder");
        let log = ServerLog::new(dir.clone());
        let up = |pid| ServerEvent::Up {
            pid,
            command: "npm run\u{1b}[2J dev".to_owned(),
        };
        log.see(up(4242));
        log.see(up(4243));
        log.see(ServerEvent::Down { pid: 4243 });
        let mine = path(&dir);
        let body = std::fs::read_to_string(&mine).unwrap();
        assert!(body.contains("4242") && !body.contains("4243"), "{body}");
        // 우리가 살아 있다 — 다른 실행이 지우지 않는다.
        #[cfg(unix)]
        assert!(leftovers(&dir).is_empty() && mine.exists());

        // 주인이 죽었다.
        private_file::write_new(&dir.join("servers-1.json"), &body, true).unwrap();
        std::fs::write(dir.join("servers-x.json"), "[]").unwrap();
        let told = leftovers(&dir);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("pid 4242") && !told[0].contains('\u{1b}'));
        assert!(!dir.join("servers-1.json").exists() && dir.join("servers-x.json").exists());

        log.see(ServerEvent::Down { pid: 4242 });
        assert!(!mine.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
