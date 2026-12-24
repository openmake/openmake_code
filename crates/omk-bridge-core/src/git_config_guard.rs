//! 샌드박스 없이 띄우는 git 의 설정 가드 — TS `git-config-guard.ts`.
//!
//! 확인 없이 띄우는 git(worktree 연산)은 macOS 에서 도구 프로파일이 가둔다. 그 밖(Windows, `OMK_BRIDGE_SANDBOX=0`)에서는 레포 설정이
//! 정한 프로그램이 사용자 권한으로 돈다. 연산마다 실제로 실행되는 키(TS 쪽 실측, git 2.56):
//!
//! | 연산                        | 실행됨                                                                    |
//! |-----------------------------|---------------------------------------------------------------------------|
//! | rev-parse · config          | 없음                                                                      |
//! | worktree add                | filter.*.smudge/process · hook.*.command · (부분 클론) uploadpack 등       |
//! | add -A -N · status          | filter.*.clean/process · hook.*.command                                   |
//! | diff                        | filter.*.clean/process · diff.external · diff.*.command · diff.*.textconv |
//! | worktree remove · branch -D | hook.*.command                                                            |
//!
//! `hook.*.command`(설정으로 적는 훅)는 `core.hooksPath=/dev/null` 로 꺼지지 않는다.
//!
//! 끄는 방법은 모두 **필터·훅의 이름을 몰라도** 닫힌다. 처음에는 설정을 읽어 이름마다 `-c` 로 덮었는데, UTF-8 이 아닌 이름은 다른 글자로
//! 읽혀 덮이지 않았고, 새 worktree·새 브랜치에서만 켜지는 `includeIf` 뒤의 이름은 읽을 때 보이지 않았으며, 읽고 띄우는 사이에 서버가
//! 파일을 바꿀 수 있었다.
//!  - 외부 diff·textconv 는 `GIT_DIFF_FIXED_ARGS`, 내려받기는 `GIT_CHILD_ENV`, 설정 훅은 이벤트 단위 스위치([`hooks_off_args`], git 2.55+).
//!  - 필터는 속성이 이름을 골라야 돈다. **서버가 확인 없이 고칠 수 있는 설정**이 섞일 수 있으면([`config_exposed`]) 속성의 출처를 빈 트리로
//!    돌리고(`--attr-source`, git 2.41+) 폴더 밖 속성 파일도 읽지 않는다([`exposed_git_args`]). 그때는 사용자의 필터(git-lfs)와 줄 끝 변환도
//!    꺼진다 — git-lfs 파일은 포인터 그대로 보인다. 끌 수 없는 git 판이거나 레포의 `info/attributes` 가 필터를 정해 두었으면 실행하지 않는다.
//!
//! 섞일 수 있는지는 **서버가 고칠 수 없는 설정 파일의 글만으로** 정한다 — 레포 자신의 `config` 는 파일 kind 가드(`git_trust`)가 막고 폴더
//! 밖 파일은 쓸 수 없다. 그 파일들이 연결 폴더 안을 `include` 하지 않으면(조건이 맞지 않는 includeIf·아직 없는 파일도 센다) 서버가 무엇을
//! 써도 git 이 읽지 않으므로 필터는 종전대로 돈다.
//!
//! 남는 것(TS 와 같다): 폴더 밖 설정 파일이 조건부로 끌어오는(지금은 조건이 맞지 않는) 폴더 밖 파일이 다시 폴더 안을 include 하는 경우,
//! 채워진 서브모듈 자신의 설정(코어가 만드는 worktree 의 서브모듈은 비어 있다).

use std::io::ErrorKind;

use crate::constants::{GIT_EMPTY_TREE, GIT_HOOK_EVENTS};
use crate::git_trust::GitPaths;
use crate::node_path;

/// 샌드박스 없이 git 을 띄울 때 아는 것 — 연결 폴더 realpath 와 믿기로 한 git 디렉터리.
#[derive(Debug, Clone)]
pub(crate) struct GitArea {
    pub(crate) root: String,
    pub(crate) git: Option<GitPaths>,
}

/// git 이 전역 설정을 찾는 자리 — git 에 줄 환경의 `HOME`(없으면 호스트의 홈)과 `XDG_CONFIG_HOME`.
#[derive(Debug, Clone)]
pub(crate) struct GitHome {
    pub(crate) home: String,
    pub(crate) xdg_config: Option<String>,
}

/// 설정 훅을 이벤트째 끄는 인자.
pub(crate) fn hooks_off_args() -> Vec<String> {
    GIT_HOOK_EVENTS
        .iter()
        .flat_map(|e| ["-c".to_owned(), format!("hook.{e}.enabled=false")])
        .collect()
}

/// git 이 그 글자로 열 파일의 실경로 — `..` 는 OS 처럼 심링크를 푼 뒤에 올라간다(그래서 미리 정리하지 않는다). 없는 파일은 있는 데까지
/// 풀고 나머지를 붙인다. 끊긴 심링크이거나 없는 폴더 뒤에 `..` 가 오면 알 수 없으므로 `None`.
fn real_target(p: &str) -> Option<String> {
    let mut rest: Vec<String> = Vec::new();
    let mut cur = p.to_owned();
    loop {
        if let Ok(real) = crate::realpath::native(&cur) {
            let tail = rest.iter().rev().map(String::as_str);
            let parts: Vec<&str> = std::iter::once(real.as_str()).chain(tail).collect();
            return Some(node_path::join(&parts));
        }
        match std::fs::symlink_metadata(&cur) {
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            _ => return None,
        }
        let (up, name) = (node_path::dirname(&cur), node_path::basename(&cur));
        if up == cur || name == ".." || name == "." {
            return None;
        }
        rest.push(name);
        cur = up;
    }
}

/// `from` 폴더에서 읽는 `file` 의 글자 — 정리하지 않는다([`real_target`]).
fn from_dir(from: &str, file: &str) -> String {
    if node_path::is_absolute(file) {
        file.to_owned()
    } else {
        format!("{from}{}{file}", node_path::SEP)
    }
}

/// 서버가 확인 없이 고칠 수 없는 설정 파일인가 — 연결 폴더 밖이거나, 파일 kind 가드가 막는 자리(`.git` 구성 요소 아래, 믿는 git
/// 디렉터리의 `config`·`config.worktree`)다. 적힌 경로와 실경로를 모두 본다(폴더 안 심링크를 지나 밖으로 나가는 길은 서버가 갈아 끼울 수
/// 있다). origin 의 상대경로는 `from`(작업 트리 맨 위) 기준이다. 풀지 못하면 믿지 않는다. FS 를 보므로 관문 안에서 부른다.
fn trusted_config_file(file: &str, from: &str, area: &GitArea) -> bool {
    let raw = from_dir(from, file);
    let Some(real) = real_target(&raw) else {
        return false;
    };
    let guarded = |p: &str| {
        !node_path::within(p, &area.root)
            || node_path::relative(&area.root, p)
                .split(node_path::SEP)
                .any(|n| n.to_lowercase() == ".git")
            || area.git.as_ref().is_some_and(|g| {
                [&g.git_dir, &g.common_dir].iter().any(|d| {
                    ["config", "config.worktree"]
                        .iter()
                        .any(|n| p == node_path::join(&[d, n]))
                })
            })
    };
    guarded(&node_path::resolve(from, &raw)) && guarded(&real)
}

/// `include.path`·`includeif.<조건>.path` 키인가. 조건은 아무 바이트나 올 수 있다.
fn is_include(key: &[u8]) -> bool {
    key == b"include.path"
        || key
            .strip_prefix(b"includeif.")
            .is_some_and(|rest| rest.ends_with(b".path"))
}

/// include 값이 가리키는 파일. 풀 수 없는 꼴(`~사용자`·`%(prefix)`·`:(optional)`)이나 UTF-8 이 아닌 값(다른 글자로 읽으면 다른 파일을
/// 가리킨다)이면 `None`.
fn include_target(value: &[u8], file: &str, home: &str) -> Option<String> {
    let v = std::str::from_utf8(value).ok().filter(|v| !v.is_empty())?;
    if let Some(rest) = v.strip_prefix("~/") {
        return Some(format!("{home}/{rest}"));
    }
    if v.starts_with('~') || v.starts_with("%(") || v.starts_with(":(") {
        return None;
    }
    Some(from_dir(&node_path::dirname(file), v))
}

/// 이 git 이 서버가 고칠 수 있는 설정을 읽을 수 있는가. `listed` 는 `git config --includes --show-origin --list -z` 출력(origin·본문이
/// 번갈아 `\0` 로 나뉜다)의 바이트, `from` 은 작업 트리 맨 위다. 읽지 못한 것은 있는 것으로 본다. `file:` 이 아닌 origin(코어가 준
/// `-c`)은 건너뛴다. FS 를 보므로 관문 안에서 부른다.
pub(crate) fn config_exposed(listed: &[u8], from: &str, at: &GitHome, area: &GitArea) -> bool {
    let trusted = |f: &str| trusted_config_file(f, from, area);
    // 아직 없는 전역 설정은 목록에 나오지 않는다 — 홈이 연결 폴더 안이면 서버가 만들 수 있다.
    let xdg = match &at.xdg_config {
        Some(x) => x.clone(),
        None => node_path::join(&[&at.home, ".config"]),
    };
    let global = [
        node_path::join(&[&at.home, ".gitconfig"]),
        node_path::join(&[&xdg, "git", "config"]),
    ];
    if !global.iter().all(|f| trusted(f)) {
        return true;
    }
    let tokens: Vec<&[u8]> = listed.split(|b| *b == 0).collect();
    tokens.as_chunks::<2>().0.iter().any(|[origin, entry]| {
        let Some(file) = origin.strip_prefix(b"file:") else {
            return false;
        };
        let Some(file) = std::str::from_utf8(file).ok().filter(|f| trusted(f)) else {
            return true;
        };
        let mut parts = entry.splitn(2, |b| *b == b'\n');
        if !is_include(parts.next().unwrap_or_default()) {
            return false;
        }
        // 값 없는 include 는 빈 값과 같이 본다.
        !include_target(parts.next().unwrap_or_default(), file, &at.home)
            .is_some_and(|t| trusted(&t))
    })
}

/// 서버가 고칠 수 있는 설정이 섞여도 필터가 돌지 않게 하는 인자. 끌 수 없으면 `None` — `--attr-source` 는 git 2.41 부터이고, 설정 훅이 생긴
/// 2.54 에는 이벤트 단위 스위치(2.55)가 없다. `version` 은 `git --version`, `format` 은 `rev-parse --show-object-format` 출력.
pub(crate) fn exposed_git_args(version: &str, format: &str) -> Option<[String; 3]> {
    let (major, rest) = version.strip_prefix("git version ")?.split_once('.')?;
    let digits = rest.find(|c: char| !c.is_ascii_digit());
    let minor = &rest[..digits.unwrap_or(rest.len())];
    let v: (u32, u32) = (major.parse().ok()?, minor.parse().ok()?);
    if v < (2, 41) || v == (2, 54) {
        return None;
    }
    let format = format.trim();
    let (_, tree) = GIT_EMPTY_TREE.iter().find(|(name, _)| *name == format)?;
    Some([
        format!("--attr-source={tree}"),
        "-c".to_owned(),
        "core.attributesFile=/dev/null".to_owned(),
    ])
}

#[cfg(test)]
#[path = "git_config_guard_tests.rs"]
mod tests;
