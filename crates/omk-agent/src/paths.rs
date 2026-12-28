//! 도구가 닿을 수 있는 경로 — 폴더 스코프(코어와 같은 `safe_from`)와 자격증명 자리. 모두 동기 함수다.

use std::path::{Component, Path, PathBuf};

use omk_bridge_core::closed::Closed;
use omk_bridge_core::code_nav::is_secret_file;
use omk_bridge_core::constants::SECRET_SUBPATHS;
use omk_bridge_core::realpath;
use omk_bridge_core::scope::safe_from;

/// 읽고 고치는 파일의 상한(bytes) — 코어의 read 는 크기를 보지 않고 다 읽는다.
pub(crate) const FILE_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// 자격증명 목록 밖에서 더 막는 폴더 — CLI 의 API 키와 git 원격의 토큰이 있다. code_nav 의 훑기도 이 둘을 뺀다.
const PRIVATE_DIRS: [&str; 2] = [".openmake", ".git"];
pub(crate) const PRIVATE: &str = "자격증명이 있을 수 있는 경로라 다루지 않습니다";

/// 확인한 자리.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Spot {
    /// 폴더 기준 경로(`..`·`.` 을 푼 것).
    pub(crate) rel: String,
    /// 심링크를 풀면 다른 자리일 때 그 경로(폴더 기준).
    pub(crate) real: Option<String>,
    /// 있는 파일의 크기 — 없으면 `None`.
    pub(crate) len: Option<u64>,
}

fn private_name(name: &str) -> bool {
    // Windows 는 이름 끝의 점·공백을 떼고 `:` 뒤를 스트림으로 본다 — `.env ` 를 만들면 `.env` 가 생긴다.
    let name = if cfg!(windows) {
        name.split(':')
            .next()
            .unwrap_or(name)
            .trim_end_matches(['.', ' '])
    } else {
        name
    };
    is_secret_file(name) || PRIVATE_DIRS.iter().any(|d| name.eq_ignore_ascii_case(d))
}

/// 루트 아래 경로가 자격증명 자리를 지나는가.
pub(crate) fn private_path(rel: &Path) -> bool {
    let names: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    names.iter().any(|n| private_name(n))
        || SECRET_SUBPATHS.iter().any(|s| {
            let s: Vec<String> = s.split('/').map(str::to_ascii_lowercase).collect();
            names.windows(s.len()).any(|w| w == s)
        })
}

/// 작업 폴더 자신이 자격증명 폴더 안인가.
pub(crate) fn private_root(root: &str) -> bool {
    Path::new(root).components().any(|c| {
        PRIVATE_DIRS
            .iter()
            .any(|d| c.as_os_str().eq_ignore_ascii_case(d))
    })
}

/// 심링크를 푼 경로 — 없는 파일이면 있는 가장 가까운 조상까지만 풀고 나머지를 잇는다.
fn resolved(abs: &str) -> Option<PathBuf> {
    let abs = Path::new(abs);
    abs.ancestors().find_map(|p| {
        let real = realpath::native(p.to_str()?).ok()?;
        let rest = abs.strip_prefix(p).ok()?;
        // 빈 나머지를 이으면 끝에 구분자가 붙는다.
        Some(if rest.as_os_str().is_empty() {
            PathBuf::from(real)
        } else {
            Path::new(&real).join(rest)
        })
    })
}

/// 받은 이름과 심링크를 푼 이름을 둘 다 보고, 푼 자리가 닫힌 곳(`closed`)이면 이름이 무엇이든 거절한다. 폴더도 된다.
pub(crate) fn locate(root: &str, path: Option<&str>, closed: &Closed) -> Result<Spot, String> {
    let abs = safe_from(root, path)?;
    let inside = |p: &Path| {
        let rel = p.strip_prefix(root).ok()?;
        let shown = || {
            let s = rel.to_string_lossy();
            // 모델과 화면에는 어느 OS 에서나 `/` 로 보인다(folders·code_nav 와 같다).
            if cfg!(windows) {
                s.replace('\\', "/")
            } else {
                s.into_owned()
            }
        };
        let shut = p.to_str().is_none_or(|p| closed.has(p));
        (!shut && !private_path(rel)).then(shown)
    };
    let rel = inside(Path::new(&abs)).ok_or(PRIVATE)?;
    let real = resolved(&abs).and_then(|r| inside(&r)).ok_or(PRIVATE)?;
    let len = std::fs::metadata(&abs).ok().map(|m| m.len());
    Ok(Spot {
        real: (real != rel).then_some(real),
        rel,
        len,
    })
}

/// 파일 하나 — 있으면 다룰 수 있는 크기의 일반 파일이어야 한다. 없는 것은 `len` 으로 알린다.
pub(crate) fn locate_file(root: &str, path: &str, closed: &Closed) -> Result<Spot, String> {
    let spot = locate(root, Some(path), closed)?;
    let Ok(m) = std::fs::metadata(Path::new(root).join(&spot.rel)) else {
        return Ok(spot);
    };
    if !m.is_file() {
        return Err("파일이 아닙니다 — 폴더는 list 로 보세요".to_owned());
    }
    if m.len() > FILE_MAX_BYTES {
        return Err(format!(
            "파일이 너무 큽니다({} bytes, 상한 {FILE_MAX_BYTES}) — 찾는 것은 code_nav 의 grep 으로 하세요",
            m.len()
        ));
    }
    Ok(spot)
}
