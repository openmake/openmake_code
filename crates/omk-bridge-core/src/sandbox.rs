//! exec 샌드박스 준비 — TS `sandbox.ts`(`buildSandboxProfile`)와 `constants.ts` `SANDBOX_ENABLED`. git 디렉터리 탐지는 `git_trust`.
//! 프로파일 텍스트는 `sandbox_profile::build_sandbox_profile` 이 만든다(TS 와 바이트 단위로 같다).

use crate::constants::{
    LINK_HOP_MAX, OWN_DIR, PATH_PROBE_ENV_EXTRA_POSIX, SECRET_LINK_SCAN_DEPTH,
    SECRET_LINK_SCAN_MAX, SECRET_SUBPATHS, TOOL_HOME_READ_SUBPATHS, TOOL_SECRET_SUBPATHS,
};
use crate::exec_path::env_get;
use crate::git_trust::GitPaths;
// macOS(`sandbox-exec`) 전용이라 빌드 OS 와 상관없이 POSIX 경로다.
use crate::node_path::posix as node_path;
use crate::platform::Platform;
use crate::sandbox_profile::{
    ReadScope, SecretLinks, ToolRead, build_sandbox_profile, build_sandbox_profile_with,
    link_followable, tool_read_scope, within,
};

/// macOS 에서만, `OMK_BRIDGE_SANDBOX` 가 정확히 `"0"` 일 때만 끈다. 코어는 환경을 읽지 않는다 — 호스트가 이것으로 채운다.
pub fn sandbox_enabled(platform: Platform, env_value: Option<&str>) -> bool {
    platform == Platform::Darwin && env_value != Some("0")
}

/// Linux 에서 bwrap 가둠을 쓰려 하는가 — 실제로 쓰는지는 연결할 때 띄워 보고 안다(`linux_sandbox`). `"0"` 으로만 끈다.
#[cfg(unix)]
pub(crate) fn linux_sandbox_requested(platform: Platform, env: &[(String, String)]) -> bool {
    platform == Platform::Linux && env_get(env, "OMK_BRIDGE_SANDBOX") != Some("0")
}

/// 프로파일 파일 이름 — **더 쓰지 않는다**(프로파일은 파일 없이 `sandbox-exec -p` 로 넘긴다, 리뷰 F1). 호스트 코드가 부르고
/// 있을 수 있어 남겨 둔다.
pub fn profile_file_name(kind: &str, pid: u32, seq: usize) -> String {
    format!("omk-{kind}-sandbox-{pid}-{seq}.sb")
}

/// 연결 때 만드는 프로파일 텍스트 — 홈 realpath 가 실패하면 `None`(exec·도구는 fail-closed). 파일로 쓰지 않는다 — 파일이면
/// 샌드박스 안의 자식이 고칠 수 있는 자리(CLI 는 임시 폴더 — 프로파일이 쓰기를 연 `/private/var/folders`)에 놓일 때 확인 없는
/// 자식이 `(allow default)` 로 덮어써 다음 실행이 샌드박스 밖에서 돌았다(리뷰 F1). 호스트가 어디를 주든 같다.
/// 블록될 수 있는 FS 호출(홈 realpath)이라 부르는 쪽이 `FsGate` 안에서 부른다.
/// 테스트 전용(제품은 [`sandbox_profiles`] 를 쓴다).
pub fn sandbox_profile(
    root: &str,
    git: Option<&GitPaths>,
    protect: &[GitPaths],
    home: &str,
    tool: bool,
) -> Option<String> {
    let home = std::fs::canonicalize(home).ok()?;
    Some(build_sandbox_profile(
        root,
        git,
        protect,
        &home.to_string_lossy(),
        tool,
    ))
}

/// env 로 옮긴 mise 위치 후보(설계 §8 M2·§9 L5) — `PATH_PROBE_ENV_EXTRA_POSIX` 순서로 `XDG_*` 넷은 값 + `/mise`, `MISE_` 항목은
/// 값 그대로(`MISE_SHARED_INSTALL_DIRS` 는 `:` 로 나눈다). 절대경로만, realpath 전. `ZDOTDIR` 는 넣지 않는다.
pub fn mise_env_dirs(env: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for name in PATH_PROBE_ENV_EXTRA_POSIX {
        let Some(v) = env_get(env, name) else {
            continue;
        };
        let values: Vec<&str> = if *name == "MISE_SHARED_INSTALL_DIRS" {
            v.split(':').collect()
        } else {
            vec![v]
        };
        for v in values.into_iter().filter(|v| v.starts_with('/')) {
            if name.starts_with("XDG_") {
                out.push(node_path::join(&[v, "mise"]));
            } else if name.starts_with("MISE_") {
                out.push(node_path::join(&[v]));
            }
        }
    }
    out
}

/// 연결 때 도구 프로파일 홈 읽기 입력(FS 를 보기 전) — top, env 위치 후보, git 설정이 가리키는 파일.
#[derive(Debug, Clone, Default)]
pub struct ReadInputs {
    pub top: Option<String>,
    pub env_dirs: Vec<String>,
    pub git_config: Vec<String>,
}

/// 연결 때 만든 두 프로파일 텍스트와 도구 프로파일의 읽기 범위.
#[derive(Debug, Clone)]
pub struct Profiles {
    pub exec: String,
    pub tool: String,
    pub scope: ReadScope,
}

fn real(p: &str) -> Option<String> {
    crate::realpath::native(p).ok()
}

/// 심링크를 hop 단위로 푼다(설계 D-15 보완 2, 코드 검증 R2 A1-R2) — 끝 대상(심링크가 아닌 것)의 경로, 아니면 `None`.
/// 버리는 것: 없는 경로·끊긴 링크, `dirname` 이 심링크를 거침(중간 구성 요소), 거치는 심링크 하나라도 쓸 수 있는 자리 안
/// ([`link_followable`]), 심링크가 `LINK_HOP_MAX` 개를 넘음. 끝 대상의 자리는 가드가 본다.
fn follow_link(home: &str, root: &str, git_dirs: &[String], p: &str) -> Option<String> {
    let mut cur = node_path::resolve("/", p);
    for hop in 0..=LINK_HOP_MAX {
        let dir = node_path::dirname(&cur);
        if real(&dir)? != dir {
            return None;
        }
        if !std::fs::symlink_metadata(&cur)
            .ok()?
            .file_type()
            .is_symlink()
        {
            return Some(cur);
        }
        if hop == LINK_HOP_MAX || !link_followable(home, root, git_dirs, &cur) {
            return None;
        }
        let target = std::fs::read_link(&cur).ok()?;
        cur = node_path::resolve(&dir, &target.to_string_lossy());
    }
    None
}

/// env 위치의 홈 표기를 realpath 홈으로 맞춘다(설계 D-15 보완 2) — 받은 홈(`spelled`) 안이 아니면 그대로.
fn in_real_home(home: &str, spelled: &str, p: &str) -> String {
    let rel = node_path::relative(spelled, p);
    if rel == ".." || rel.starts_with("../") {
        p.to_owned()
    } else {
        node_path::join(&[home, &rel])
    }
}

/// 입력을 realpath 로 — env 위치(없으면 버림), 허용 항목 가운데 심링크인 것(dotfiles), git 설정 파일. 가드는 순수 함수가 건다.
/// env 위치·허용 항목은 [`follow_link`] 로 푼다(쓸 수 있는 자리의 고리·중간 구성 요소 심링크는 따라가지 않는다).
fn tool_read(
    home: &str,
    spelled: &str,
    root: &str,
    git: Option<&GitPaths>,
    inputs: &ReadInputs,
) -> ToolRead {
    let git_dirs: Vec<String> = git
        .into_iter()
        .flat_map(|g| [g.git_dir.clone(), g.common_dir.clone()])
        .filter(|d| !d.is_empty())
        .collect();
    let follow = |p: &str| follow_link(home, root, &git_dirs, p);
    let mut extra: Vec<String> = inputs
        .env_dirs
        .iter()
        .filter_map(|p| follow(&in_real_home(home, spelled, p)))
        .collect();
    for d in TOOL_HOME_READ_SUBPATHS {
        let p = node_path::join(&[home, d]);
        if let Some(r) = follow(&p).filter(|r| *r != p) {
            extra.push(r);
        }
    }
    ToolRead {
        top: inputs.top.clone(),
        extra,
        literals: inputs.git_config.iter().filter_map(|p| real(p)).collect(),
        links: secret_links(home),
    }
}

/// 실행 권한이 있는 보통 파일인가.
#[cfg(unix)]
fn is_program(p: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(_: &str) -> bool {
    false
}

/// 링크를 이만큼 따라간다 — 넘으면(고리) 가리키는 곳이 없다.
const LINK_HOPS_MAX: usize = 32;

/// `p` 가 가리키는 곳 — 있으면 푼 경로, 없으면 있는 데까지 풀고 나머지는 링크에 적힌 대로 잇는다. 나중에 생길 자리도 닫으려는 것이다.
fn aim(p: &str, hops: usize) -> Option<String> {
    // 파일 도구도 쓰므로 이 OS 의 경로 규칙이다.
    use crate::node_path;
    if let Some(r) = real(p) {
        return Some(r);
    }
    let hops = hops.checked_sub(1)?;
    let up = node_path::dirname(p);
    if up == p {
        return None;
    }
    let up = aim(&up, hops)?;
    let at = node_path::join(&[&up, &node_path::basename(p)]);
    match std::fs::read_link(&at) {
        Ok(to) => aim(&node_path::resolve(&up, to.to_str()?), hops),
        Err(_) => Some(at),
    }
}

/// 닫는 자리의 링크 `p` 가 가리키는 곳. `/dev` 자신과 그 아래는 뺀다 — 비우려고 `/dev/null` 로 잇는 설정(`~/.ssh/known_hosts`)이 흔하고, 닫으면
/// 그것을 쓰는 명령이 모두 실패한다.
fn led(p: &str) -> Option<String> {
    aim(p, LINK_HOPS_MAX).filter(|t| !within(t, "/dev"))
}

/// 비밀 폴더(`dirs` — 푼 경로) **안의** 링크가 가리키는 곳 — 얕은 것부터, 정한 단계와 개수까지만 본다. 실행 파일은 뺀다: docker 의
/// 플러그인처럼 폴더 안에 도구로 가는 링크를 두는 것이 있고, 닫으면 그 도구가 돌지 않는다.
fn links_inside(mut dirs: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut left = SECRET_LINK_SCAN_MAX;
    for _ in 0..SECRET_LINK_SCAN_DEPTH {
        let mut next = Vec::new();
        for dir in &dirs {
            // 폴더가 아니거나 읽지 못하면 건너뛴다. 넘칠 때 같은 것이 남게 이름순으로 본다(TS 의 `readdir` 과 같다).
            let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
            let mut entries: Vec<_> = entries.collect();
            entries.sort_by_cached_key(std::fs::DirEntry::file_name);
            for e in entries {
                if left == 0 {
                    return out;
                }
                left -= 1;
                let (Ok(kind), Ok(name)) = (e.file_type(), e.file_name().into_string()) else {
                    continue;
                };
                let p = node_path::join(&[dir, &name]);
                if kind.is_dir() {
                    next.push(p);
                } else if kind.is_symlink() {
                    out.extend(led(&p).filter(|t| !is_program(t)));
                }
            }
        }
        dirs = next;
    }
    out
}

/// 닫는 자리의 링크가 가리키는 곳 — 중간 폴더가 링크인 것(`~/.config` 등)과 비밀 폴더 안의 링크도 담는다. 홈 자신이나 그 위를 가리키면
/// 버린다: 막으면 아무 명령도 돌지 못한다. `~/.openmake` 의 비밀은 이 프로그램이 쓰는 폴더라 안을 훑지 않는다. `home` 은 푼 경로다.
pub(crate) fn secret_links(home: &str) -> SecretLinks {
    let target = |d: &str| {
        let p = node_path::join(&[home, d]);
        led(&p).filter(|t| *t != p && !within(home, t))
    };
    let targets =
        |list: &[&str]| -> Vec<String> { list.iter().filter_map(|d| target(d)).collect() };
    let mut secrets = targets(SECRET_SUBPATHS);
    let places: Vec<String> = SECRET_SUBPATHS
        .iter()
        .filter(|d| !within(d, OWN_DIR))
        .filter_map(|d| real(&node_path::join(&[home, d])))
        .filter(|p| !within(home, p))
        .collect();
    for t in links_inside(places.clone()) {
        if !within(home, &t) && !places.iter().chain(&secrets).any(|s| within(&t, s)) {
            secrets.push(t);
        }
    }
    SecretLinks {
        own: target(OWN_DIR),
        secrets,
        tool_secrets: targets(TOOL_SECRET_SUBPATHS),
    }
}

/// 연결 때 프로파일 두 개(exec·도구, `cache` 는 이 폴더의 전용 캐시)와 읽기 범위 — 홈 realpath 가 실패하면 `None`(fail-closed). FS 를 보므로 관문 안에서 부른다.
pub fn sandbox_profiles(
    root: &str,
    git: Option<&GitPaths>,
    protect: &[GitPaths],
    home: &str,
    inputs: &ReadInputs,
    cache: &str,
) -> Option<Profiles> {
    let spelled = home;
    let home = real(home)?;
    let read = tool_read(&home, spelled, root, git, inputs);
    let text = |tool| build_sandbox_profile_with(root, git, protect, &home, tool, &read, cache);
    Some(Profiles {
        exec: text(false),
        tool: text(true),
        scope: tool_read_scope(root, git, &home, &read),
    })
}

// Unix 전용 — macOS exec 샌드박스(POSIX 경로·홈 realpath).
#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{profile_file_name, sandbox_profile};
    use crate::git_trust::GitPaths;
    use crate::sandbox_profile::build_sandbox_profile;

    #[test]
    fn profile_text_uses_real_home_and_fails_without_it() {
        let raw = std::env::temp_dir().join(format!("omk-sandbox-unit-{}", std::process::id()));
        std::fs::create_dir_all(raw.join("home")).unwrap();
        let t = std::fs::canonicalize(&raw)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let git = GitPaths {
            git_dir: "/work/repo/.git".to_owned(),
            common_dir: "/work/repo/.git".to_owned(),
        };
        let got = sandbox_profile(
            "/work/repo",
            Some(&git),
            std::slice::from_ref(&git),
            &format!("{t}/home"),
            true,
        );
        let want = build_sandbox_profile(
            "/work/repo",
            Some(&git),
            std::slice::from_ref(&git),
            &format!("{t}/home"),
            true,
        );
        assert_eq!(got.as_deref(), Some(want.as_str()));
        assert_eq!(
            sandbox_profile("/w", None, &[], &format!("{t}/no-home"), false),
            None
        );
        assert!(profile_file_name("tool", 7, 3).ends_with("omk-tool-sandbox-7-3.sb"));
        let _ = std::fs::remove_dir_all(t);
    }
}
