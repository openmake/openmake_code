//! 브라우저 주인 잠금 — 한 PC 에서 브라우저(`OMK_BRIDGE_BROWSER=1`)를 맡는 CLI 는 하나다. 폴더별 CLI 여럿이 같은 프로필의 Chrome 을 따로
//! 조종하지 않게 한다. 파일 이름·내용(`{pid, token}`)·단계가 Node 판 `browser-owner.ts` 와 같아 두 판이 함께 돌아도 주인은 하나다.
//!
//! 1. 다 쓴 임시 파일을 `link` 로 올린다 — 잠금이 없으면 하나만 성공한다.
//! 2. 있으면 읽는다(그 사이 놓였으면 1 을 한 번 더). 깨졌거나 pid 가 살아 있으면 잡힌 것이다(자기 pid 는 재시작으로 다시 쓰인 것).
//! 3. pid 가 죽었으면 읽은 token T 로 회수 권리 파일(`reclaim.<T>`)을 새로 만든다 — 하나만 만든다.
//! 4. 잠금의 token 이 여전히 T 인지 다시 본다. 다르면 물러난다.
//! 5. `rename` 으로 덮어쓴다(잠금이 없는 순간이 없다). 그 뒤 권리 파일을 지운다.
//!
//! 회수하던 프로세스가 3~5 사이에 죽으면 아무도 주인이 되지 않는다(둘이 아니라 없는 쪽으로 실패).
//! Node 판의 "남은 Chrome 에 잠금 넘기기"는 없다 — 코어의 `dispose_browser` 가 Chrome 이 끝날 때까지 기다린 뒤 잠금을 놓는다.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use omk_bridge_conn::device_id::uuid_v4;
use omk_bridge_core::node_error;
use serde_json::Value;

const LOCK: &str = "browser-owner.lock";

fn reclaim_name(token: &str) -> String {
    format!("browser-owner.reclaim.{token}")
}

fn tmp_name(token: &str) -> String {
    format!("browser-owner.{token}.tmp")
}

/// 잡은 잠금 — 버리면 놓는다.
#[derive(Debug)]
pub(crate) struct Owner {
    lock: PathBuf,
    token: String,
}

enum Held {
    Missing,
    /// 읽지 못하거나 형식이 다르다.
    Broken,
    By {
        pid: u32,
        token: String,
    },
}

pub(crate) fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn read_lock(file: &Path) -> Held {
    let bytes = match fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Held::Missing,
        Err(_) => return Held::Broken,
    };
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let pid = v["pid"].as_u64().and_then(|p| u32::try_from(p).ok());
    match (pid, v["token"].as_str()) {
        (Some(pid), Some(token)) if pid > 0 && is_uuid(token) => Held::By {
            pid,
            token: token.to_owned(),
        },
        _ => Held::Broken,
    }
}

/// 그 pid 의 프로세스가 있는가. 알아내지 못하면 살아 있는 것으로 본다(남의 잠금을 빼앗지 않는다).
/// `kill(pid, 0)`·`OpenProcess` 는 unsafe 라 OS 도구에 묻는다 — 남은 잠금이 있을 때만 부른다.
fn is_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        Command::new("/bin/ps")
            .args(["-p", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_or(true, |s| s.code() != Some(1))
    }
    #[cfg(windows)]
    {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_owned());
        Command::new(format!("{root}\\System32\\tasklist.exe"))
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_or(true, |o| {
                // 찾으면 `"이름","pid",…` 한 줄, 없으면 (언어마다 다른) 안내 문장이다.
                !o.status.success()
                    || String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\""))
            })
    }
}

/// 시험 주입 — 단계 사이에 다른 프로세스의 진행을 끼워 넣는다.
#[derive(Default)]
struct Hooks<'a> {
    before_read: Option<&'a dyn Fn()>,
    after_read: Option<&'a dyn Fn()>,
    after_reclaim: Option<&'a dyn Fn()>,
}

fn call(hook: Option<&dyn Fn()>) {
    if let Some(f) = hook {
        f();
    }
}

/// `dir`(보통 `~/.openmake`)의 잠금을 잡는다. 못 잡으면 터미널에 보일 문구.
pub(crate) fn acquire(dir: &Path) -> Result<Owner, String> {
    acquire_with(dir, &Hooks::default())
}

fn acquire_with(dir: &Path, hooks: &Hooks<'_>) -> Result<Owner, String> {
    let lock = dir.join(LOCK);
    let token = uuid_v4()?;
    let tmp = dir.join(tmp_name(&token));
    let got = take(dir, &lock, &tmp, &token, hooks);
    let _ = fs::remove_file(&tmp);
    match got {
        Ok(()) => Ok(Owner { lock, token }),
        Err((why, files)) => Err(format!(
            "이 연결에서는 브라우저를 끕니다 — {why} ({})",
            files.unwrap_or_else(|| lock.display().to_string())
        )),
    }
}

/// 못 잡은 까닭과, 잠금 말고 다른 파일을 보여야 하면 그 글.
type Off = (String, Option<String>);

fn io_off(e: &std::io::Error, syscall: &str, path: &Path) -> Off {
    let m = node_error::format(e, syscall, Some(&path.to_string_lossy()));
    (format!("브라우저 주인 잠금을 잡지 못했습니다: {m}"), None)
}

fn take(dir: &Path, lock: &Path, tmp: &Path, token: &str, hooks: &Hooks<'_>) -> Result<(), Off> {
    let off = |why: &str| (why.to_owned(), None);
    fs::create_dir_all(dir).map_err(|e| io_off(&e, "mkdir", dir))?;
    let me = std::process::id();
    fs::write(tmp, format!("{{\"pid\":{me},\"token\":\"{token}\"}}"))
        .map_err(|e| io_off(&e, "open", tmp))?;
    // 올리기에 진 직후 주인이 잠금을 놓았으면(읽으니 없다) 한 번 더 올린다.
    let mut held = Held::Missing;
    for _ in 0..2 {
        match fs::hard_link(tmp, lock) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io_off(&e, "link", tmp)),
        }
        call(hooks.before_read);
        held = read_lock(lock);
        if !matches!(held, Held::Missing) {
            break;
        }
    }
    call(hooks.after_read);
    let (pid, old) = match held {
        Held::Missing => {
            return Err(off(
                "브라우저 주인 잠금이 잡혔다 놓이기를 되풀이합니다. 다시 실행하세요",
            ));
        }
        Held::Broken => return Err(off("브라우저 주인 잠금 파일을 읽지 못했습니다")),
        Held::By { pid, token } => (pid, token),
    };
    // 자기 pid 가 남아 있으면 재시작으로 pid 가 다시 쓰인 것이다(잡기 전이라 이 프로세스의 잠금일 수 없다).
    if pid != me && is_alive(pid) {
        return Err(off(&format!(
            "브라우저는 다른 openmake-code(pid {pid})가 쓰고 있습니다"
        )));
    }
    let reclaim = dir.join(reclaim_name(&old));
    if fs::File::create_new(&reclaim).is_err() {
        return Err((
            "남은 브라우저 주인 잠금을 회수하지 못했습니다. 회수하던 프로세스가 중간에 끝났다면 두 파일을 지우고 다시 실행하세요".to_owned(),
            Some(format!("{}, {}", lock.display(), reclaim.display())),
        ));
    }
    call(hooks.after_reclaim);
    let same = matches!(read_lock(lock), Held::By { token, .. } if token == old);
    let moved = if same {
        fs::rename(tmp, lock).map_err(|e| io_off(&e, "rename", tmp))
    } else {
        Err(off("다른 openmake-code 가 먼저 브라우저를 맡았습니다"))
    };
    let _ = fs::remove_file(&reclaim);
    moved
}

impl Drop for Owner {
    /// 잠금에 자기 token 이 남아 있을 때만 지운다.
    fn drop(&mut self) {
        if matches!(read_lock(&self.lock), Held::By { token, .. } if token == self.token) {
            let _ = fs::remove_file(&self.lock);
        }
    }
}

#[cfg(test)]
#[path = "browser_owner_tests.rs"]
mod tests;
