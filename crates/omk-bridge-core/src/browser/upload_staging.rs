//! 업로드할 파일의 사본 — 확인한 파일을 이 기기 전용 폴더에 복사해 그 사본을 Chrome 에 넘긴다(2026-12-24 보안 점검 F-5, TS
//! `upload-staging.ts`).
//!
//! Chrome 은 파일을 경로로 받아 페이지가 읽을 때(제출·`fetch`)에야 연다. 연결 폴더의 경로를 그대로 넘기면, 사용자가 허용한 뒤 폴더 안의
//! 다른 프로세스가 그 자리를 다른 파일이나 폴더 밖 심링크로 바꿔 두어 확인하지 않은 내용이 올라갔다. 사본은 연 파일에서 뜬다.
//!
//! 폴더는 `<프로필>-uploads/<한 번에 하나>/<순번>/<원래 이름>` 이다. 임시 폴더(TMPDIR)를 쓰지 않는다 — 샌드박스의 자식도 거기에 쓸 수
//! 있다. 페이지가 언제 읽을지 알 수 없어 사본은 그 작업의 탭이 닫힐 때까지 둔다. 넣지 못했으면 곧바로, 정리하거나 Chrome 을 새로 띄울
//! 때 모두 지운다.

use std::collections::HashMap;
use std::fs::{DirBuilder, File, FileTimes, OpenOptions};
use std::io::{Error, ErrorKind, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::constants::UPLOAD_FILES_CHANGED_ERROR;
use crate::node_error;
use crate::node_path;
use crate::open_real;

/// 한 번에 읽어 옮기는 크기(bytes).
const COPY_CHUNK_BYTES: usize = 256 * 1024;

/// 이 업로드의 빈 폴더를 만든다(처음 부를 때 한 번) — 지우는 것은 브라우저가 한다.
pub type Stage = Arc<dyn Fn() -> Result<String, String> + Send + Sync>;

/// 나만 쓰는 폴더 하나(0700).
fn private_dir(recursive: bool) -> DirBuilder {
    let mut b = DirBuilder::new();
    b.recursive(recursive);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b
}

fn mkdir(b: &DirBuilder, dir: &str) -> Result<(), String> {
    b.create(dir)
        .map_err(|e| node_error::format(&e, "mkdir", Some(dir)))
}

pub struct UploadStaging {
    root: String,
    seq: AtomicU64,
    /// 작업 키 → 그 작업이 쓰는 사본 폴더
    dirs: Mutex<HashMap<String, Vec<String>>>,
}

impl UploadStaging {
    pub fn new(root: String) -> UploadStaging {
        UploadStaging {
            root,
            seq: AtomicU64::new(0),
            dirs: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Vec<String>>> {
        self.dirs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 업로드 한 번의 빈 폴더(0700). 이미 있는 이름은 쓰지 않는다.
    pub fn create(&self, task: &str) -> Result<String, String> {
        mkdir(&private_dir(true), &self.root)?;
        loop {
            let n = self.seq.fetch_add(1, Ordering::Relaxed);
            let name = format!("u-{}-{n}", std::process::id());
            let dir = node_path::join(&[&self.root, &name]);
            match private_dir(false).create(&dir) {
                Ok(()) => {
                    self.lock()
                        .entry(task.to_owned())
                        .or_default()
                        .push(dir.clone());
                    return Ok(dir);
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(node_error::format(&e, "mkdir", Some(&dir))),
            }
        }
    }

    /// 넣지 못한 업로드의 사본을 지운다.
    pub fn remove(&self, task: &str, dir: &str) {
        if let Some(dirs) = self.lock().get_mut(task) {
            dirs.retain(|d| d != dir);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 작업의 탭이 닫혔다 — 그 작업의 사본을 모두 지운다.
    pub fn forget(&self, task: &str) {
        let dirs = self.lock().remove(task).unwrap_or_default();
        for dir in dirs {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// 모두 지운다 — 못 지운 것은 다음 기동이 다시 지운다.
    pub fn clear(&self) {
        self.lock().clear();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// 검사를 통과한 실경로 목록(`resolve_upload_files`) → `dir` 안의 사본 목록. 사본은 0600 이고 이름과 고친 시각은 원래 파일과 같다(페이지가
/// 본다). 그 자리의 파일이 바뀌었으면(심링크·없음·다른 종류) 실패한다. 파일을 읽고 쓰므로 호출부가 관문 안에서 부른다.
pub fn copy_uploads(
    dir: &str,
    reals: &[String],
    max_file_bytes: u64,
) -> Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(reals.len());
    for (i, real) in reals.iter().enumerate() {
        let sub = node_path::join(&[dir, &i.to_string()]); // 이름이 같은 파일끼리 겹치지 않게
        mkdir(&private_dir(false), &sub)?;
        let copy = node_path::join(&[&sub, &node_path::basename(real)]);
        copy_one(real, &copy, max_file_bytes)?;
        out.push(copy);
    }
    Ok(out)
}

fn open_checked(real: &str) -> Result<(File, std::fs::Metadata), String> {
    let changed = || UPLOAD_FILES_CHANGED_ERROR.to_owned();
    let gone = |e: &Error| {
        open_real::is_link_error(e)
            || matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
    };
    let src = open_real::options_nonblock()
        .read(true)
        .open(real)
        .map_err(|e| {
            if gone(&e) {
                changed()
            } else {
                node_error::format(&e, "open", Some(real))
            }
        })?;
    let st = src
        .metadata()
        .map_err(|e| node_error::format(&e, "fstat", None))?;
    if !st.is_file() || !open_real::is_opened_at(&src, real) {
        return Err(changed());
    }
    Ok((src, st))
}

fn copy_one(real: &str, copy: &str, max_file_bytes: u64) -> Result<(), String> {
    let (mut src, st) = open_checked(real)?;
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut dst = o
        .open(copy)
        .map_err(|e| node_error::format(&e, "open", Some(copy)))?;
    let mut buf = vec![0; COPY_CHUNK_BYTES];
    let mut total = 0;
    // 크기는 읽으면서 센다 — 확인한 뒤에도 커질 수 있다
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(node_error::format(&e, "read", None)),
        };
        total += n as u64;
        if total > max_file_bytes {
            return Err(format!(
                "파일이 너무 큽니다({max_file_bytes}b 초과): {}",
                node_path::basename(real)
            ));
        }
        dst.write_all(&buf[..n])
            .map_err(|e| node_error::format(&e, "write", None))?;
    }
    let times = |st: &std::fs::Metadata| -> std::io::Result<FileTimes> {
        Ok(FileTimes::new()
            .set_accessed(st.accessed()?)
            .set_modified(st.modified()?))
    };
    times(&st)
        .and_then(|t| dst.set_times(t))
        .map_err(|e| node_error::format(&e, "futime", None))
}
