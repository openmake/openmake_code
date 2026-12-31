//! exec 샌드박스 준비 — TS `sandbox.ts`(`buildSandboxProfile`)와 `constants.ts` `SANDBOX_ENABLED`. git 디렉터리 탐지는 `git_trust`.
//! 프로파일 텍스트는 `sandbox_profile::build_sandbox_profile` 이 만든다(TS 와 바이트 단위로 같다).

use crate::constants::{
    APP_SUBPATHS, LINK_HOP_MAX, OWN_DIR, PATH_PROBE_ENV_EXTRA_POSIX, SECRET_LINK_LOOK_MAX,
    SECRET_LINK_SCAN_DEPTH, SECRET_LINK_SCAN_MAX, SECRET_SUBPATHS, TOOL_HOME_READ_SUBPATHS,
    TOOL_SECRET_SUBPATHS,
};
use crate::exec_path::env_get;
use crate::git_trust::GitPaths;
// macOS(`sandbox-exec`) 전용이라 빌드 OS 와 상관없이 POSIX 경로다.
use crate::node_path::posix as node_path;
#[cfg(windows)]
use crate::node_path::win32::within;
use crate::platform::Platform;
#[cfg(not(windows))]
use crate::sandbox_profile::within;
use crate::sandbox_profile::{
    ReadScope, SecretLinks, ToolRead, build_offline_profile, build_sandbox_profile,
    build_sandbox_profile_with, link_followable, tool_read_scope,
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
    /// 네트워크 없이 도는 명령용.
    pub offline: String,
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
        links: secret_links(home, root),
    }
}

/// 프로그램인가 — 실행 권한이 있고 머리도 프로그램의 것인 보통 파일. 권한만 보면 권한을 그대로 옮긴 사본이나 권한이 없는 디스크
/// (모두 0777 로 보인다)의 비밀까지 프로그램이 된다. 머리를 읽지 못하면 아니라고 본다 — 연결 폴더 안이면 명령이 권한을 바꿔 읽을 수 있다.
#[cfg(unix)]
fn is_program(p: &str) -> bool {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    if !std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) {
        return false;
    }
    let mut head = Vec::new();
    let read = std::fs::File::open(p).and_then(|f| f.take(4).read_to_end(&mut head));
    read.is_ok() && PROGRAM_HEADS.iter().any(|h| head.starts_with(h))
}

/// 스크립트, ELF, Mach-O(한 구조와 여러 구조, 두 바이트 차례), Windows 실행 파일(WSL 이 띄운다).
#[cfg(unix)]
const PROGRAM_HEADS: [&[u8]; 9] = [
    b"#!",
    b"\x7fELF",
    b"\xfe\xed\xfa\xce",
    b"\xfe\xed\xfa\xcf",
    b"\xce\xfa\xed\xfe",
    b"\xcf\xfa\xed\xfe",
    b"\xca\xfe\xba\xbe",
    b"\xca\xfe\xba\xbf",
    b"MZ",
];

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

/// `p` 를 풀며 거치는 링크들의 자리 — 폴더까지는 푼 경로다. `p` 자신이 링크면 그것도 든다.
fn ways(p: &str) -> Vec<String> {
    use std::path::{Component, PathBuf};
    let parts = |p: &std::path::Path| -> Vec<PathBuf> {
        let all = p.components().rev();
        all.map(|c| PathBuf::from(c.as_os_str())).collect()
    };
    let mut out = Vec::new();
    let mut left = parts(p.as_ref());
    let mut at = PathBuf::new();
    while let Some(part) = left.pop() {
        match part.components().next() {
            Some(Component::ParentDir) => {
                at.pop();
            }
            Some(Component::CurDir) | None => {}
            // 뿌리면 앞의 것을 갈음한다.
            Some(_) => {
                let next = at.join(part);
                match std::fs::read_link(&next) {
                    Ok(to) if out.len() < LINK_HOPS_MAX => {
                        // 폴더는 디스크의 표기로 — 링크에 적힌 대소문자는 다를 수 있다.
                        let on_disk = real(&at.to_string_lossy()).map(PathBuf::from);
                        let on_disk = on_disk.unwrap_or_else(|| at.clone());
                        let name = next.file_name().unwrap_or_default();
                        out.push(on_disk.join(name).to_string_lossy().into_owned());
                        left.extend(parts(&to));
                    }
                    _ => at = next,
                }
            }
        }
    }
    out
}

/// 폴더 안을 훑은 것 — 링크와 그것이 가리키는 곳.
#[derive(Default)]
struct Inside {
    found: Vec<(String, String)>,
    /// 한계를 넘은 곳에 있어 닫지 않는 것.
    beyond: Vec<(String, String)>,
    /// 연결 폴더를 품은 곳으로 가서 닫지 않는 것.
    over: Vec<(String, String)>,
    /// 다 보지 못하고 멈춘 폴더.
    stopped: Option<String>,
    /// 읽지 못한 폴더.
    unread: Vec<String>,
}

/// 폴더 안의 것 — 넘칠 때 같은 것이 남게 모두 읽어 이름순으로 놓는다(TS 의 `readdir` 과 같다). 둘째는 다 읽었는가. 폴더가 아니거나 없으면
/// 빈 폴더와 같다.
fn entries(dir: &str) -> (Vec<std::fs::DirEntry>, bool) {
    use std::io::ErrorKind;
    let list = match std::fs::read_dir(dir) {
        Ok(list) => list,
        Err(e) => {
            let none = matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory);
            return (Vec::new(), none);
        }
    };
    let mut all = Vec::new();
    let mut whole = true;
    for e in list {
        match e {
            Ok(e) => all.push(e),
            Err(_) => {
                whole = false;
                break;
            }
        }
    }
    all.sort_by_cached_key(std::fs::DirEntry::file_name);
    (all, whole)
}

/// 링크가 가리키는 폴더 `t` 의 안도 볼 것인가 — 주인이 홈의 주인과 같을 때만이다. 시스템의 폴더 안에서 링크를 따라가면 시스템 파일을 닫는다.
#[cfg(unix)]
fn ours(home: &str, t: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    let of = |p: &str| std::fs::metadata(p).ok().map(|m| (m.is_dir(), m.uid()));
    of(t).is_some_and(|(dir, owner)| dir && of(home).is_some_and(|(_, me)| me == owner))
}
#[cfg(not(unix))]
fn ours(_: &str, t: &str) -> bool {
    std::path::Path::new(t).is_dir()
}

/// 비밀 폴더(`dirs` — 푼 경로) **안의** 링크와 그것이 가리키는 곳 — 얕은 것부터, 정한 단계와 개수까지만 닫는다. 그 너머는 닫지 못한 링크가
/// 있는지만 본다. 실행 파일은 뺀다: docker 의 플러그인처럼 폴더 안에 도구로 가는 링크를 두는 것이 있고, 닫으면 그 도구가 돌지 않는다.
/// 폴더를 가리키는 링크는 보통 하위 폴더처럼 다음 단계에서 본다 — 보통 하위 폴더가 먼저다.
/// `open` 은 닫지 않을 폴더다 — 그것이나 그 위를 가리키는 링크는 따로 담고 따라가지 않는다. `flat` 의 폴더는 바로 아래의 링크만 본다.
fn links_inside(home: &str, open: Option<&str>, mut dirs: Vec<String>, flat: &[String]) -> Inside {
    let mut out = Inside::default();
    let mut been = std::collections::HashSet::new();
    let mut seen = 0;
    let mut depth = 0;
    while !dirs.is_empty() {
        let (mut next, mut linked) = (Vec::new(), Vec::new());
        for dir in dirs {
            if !been.insert(dir.clone()) {
                continue;
            }
            let (entries, whole) = entries(&dir);
            let deeper = !flat.contains(&dir);
            for e in entries {
                if seen == SECRET_LINK_LOOK_MAX {
                    out.stopped = Some(dir);
                    return out;
                }
                let kept = depth < SECRET_LINK_SCAN_DEPTH && seen < SECRET_LINK_SCAN_MAX;
                seen += 1;
                let (Ok(kind), Ok(name)) = (e.file_type(), e.file_name().into_string()) else {
                    continue;
                };
                let p = node_path::join(&[&dir, &name]);
                if kind.is_dir() {
                    if deeper {
                        next.push(p);
                    }
                } else if kind.is_symlink() {
                    let Some(t) = led(&p).filter(|t| !is_program(t)) else {
                        continue;
                    };
                    if open.is_some_and(|o| within(o, &t)) && !within(home, &t) {
                        out.over.push((p, t));
                        continue;
                    }
                    if deeper && !within(home, &t) && ours(home, &t) {
                        linked.push(t.clone());
                    }
                    let to = if kept {
                        &mut out.found
                    } else {
                        &mut out.beyond
                    };
                    to.push((p, t));
                }
            }
            if !whole {
                out.unread.push(dir);
            }
        }
        next.append(&mut linked);
        dirs = next;
        depth += 1;
    }
    out
}

/// 다 지키지 못한 까닭과 그 자리들.
#[derive(Default)]
struct Missed {
    /// 닫지 못한 링크.
    links: Vec<String>,
    stopped: Vec<String>,
    unread: Vec<String>,
    /// 연결 폴더를 품은 곳으로 가는 링크.
    over: Vec<String>,
}

/// 닫지 못한 것을 사용자에게 알리는 글 — 까닭마다 한 마디.
fn missed(home: &str, m: &Missed) -> Option<String> {
    let shown = |list: &[String]| {
        let p = list.first()?;
        let rel = node_path::relative(home, p);
        let p = if rel.starts_with("..") {
            p.clone()
        } else {
            format!("~/{rel}")
        };
        let p = p.replace(crate::shown::hidden, "?");
        Some(match list.len() {
            1 => p,
            n => format!("{p} 등 {n}개"),
        })
    };
    let told = [
        shown(&m.links).map(|p| format!(
            "자격증명 폴더 안의 링크가 너무 깊거나 많아 다 지키지 못합니다. {p} 가 가리키는 파일은 명령과 도구가 읽을 수 있습니다. 링크를 그 폴더의 {SECRET_LINK_SCAN_DEPTH}단계 안으로 옮기거나 쓰지 않는 파일을 지운 뒤 다시 연결하세요."
        )),
        shown(&m.stopped).map(|p| format!(
            "자격증명 폴더에 파일이 너무 많아 {p} 부터는 링크가 있는지 보지 못했습니다. 그 링크가 가리키는 파일은 명령과 도구가 읽을 수 있습니다. 쓰지 않는 파일을 지운 뒤 다시 연결하세요."
        )),
        shown(&m.unread).map(|p| format!(
            "자격증명 폴더 안의 {p} 는 읽을 권한이 없어 링크가 있는지 보지 못했습니다. 그 링크가 가리키는 파일은 명령과 도구가 읽을 수 있습니다. 폴더의 권한을 고친 뒤 다시 연결하세요."
        )),
        shown(&m.over).map(|p| format!(
            "도구의 자격증명 폴더 안의 링크 {p} 가 연결한 폴더나 그 위를 가리킵니다. 그 폴더에서 일할 수 있게 닫지 않으므로 그 안의 파일은 도구가 읽을 수 있습니다."
        )),
    ];
    let told: Vec<String> = told.into_iter().flatten().collect();
    (!told.is_empty()).then(|| told.join(" "))
}

/// 닫는 자리의 링크가 가리키는 곳 — 중간 폴더가 링크인 것(`~/.config` 등)과 비밀 폴더 안의 링크도 담는다. 홈 자신이나 그 위를 가리키면
/// 버린다: 막으면 아무 명령도 돌지 못한다. `~/.openmake` 의 비밀은 이 프로그램이 쓰는 폴더라 안을 훑지 않고, 앱의 지원 폴더는 바로 아래만 본다.
/// 도구 자격 폴더 안의 링크가 연결 폴더 `root` 나 그 위를 가리키면 닫지 않고 알린다 — 만드는 플러그인을 링크해 둔 것이고, 닫으면 그 폴더에서
/// 일하지 못한다. `home` 과 `root` 는 푼 경로다.
pub(crate) fn secret_links(home: &str, root: &str) -> SecretLinks {
    let target = |d: &str, passed: &mut Vec<String>| {
        let p = node_path::join(&[home, d]);
        let t = led(&p).filter(|t| *t != p && !within(home, t))?;
        passed.extend(ways(&p).into_iter().filter(|w| *w != p));
        Some(t)
    };
    let targets = |list: &[&str], passed: &mut Vec<String>| -> Vec<String> {
        list.iter().filter_map(|d| target(d, passed)).collect()
    };
    let (mut passed, mut tool_passed) = (Vec::new(), Vec::new());
    let mut secrets = targets(SECRET_SUBPATHS, &mut passed);
    let mut tool_secrets = targets(TOOL_SECRET_SUBPATHS, &mut tool_passed);
    let own = target(OWN_DIR, &mut passed);
    let folders = |list: &[&str]| -> Vec<String> {
        list.iter()
            .filter(|d| !within(d, OWN_DIR))
            .filter_map(|d| real(&node_path::join(&[home, d])))
            .filter(|p| !within(home, p))
            .collect()
    };
    let places = folders(SECRET_SUBPATHS);
    let inside = links_inside(home, None, places.clone(), &folders(APP_SUBPATHS));
    for (p, t) in inside.found {
        if within(home, &t) {
            continue;
        }
        passed.extend(ways(&p));
        if !places.iter().chain(&secrets).any(|s| within(&t, s)) {
            secrets.push(t);
        }
    }
    let tool_places = folders(TOOL_SECRET_SUBPATHS);
    let tool_inside = links_inside(home, Some(root), tool_places.clone(), &[]);
    for (p, t) in tool_inside.found {
        if within(home, &t) {
            continue;
        }
        tool_passed.extend(ways(&p));
        let mut shut = places.iter().chain(&secrets).chain(&tool_places);
        if !shut.any(|s| within(&t, s)) && !tool_secrets.iter().any(|s| within(&t, s)) {
            tool_secrets.push(t);
        }
    }
    let left = |t: &String, more: &[&Vec<String>]| {
        let mut shut = places
            .iter()
            .chain(&secrets)
            .chain(more.iter().copied().flatten());
        !within(home, t) && !shut.any(|s| within(t, s))
    };
    let tools = [&tool_places, &tool_secrets];
    let own_left = inside.beyond.iter().filter(|(_, t)| left(t, &[]));
    let tool_left = tool_inside.beyond.iter().filter(|(_, t)| left(t, &tools));
    let missed = missed(
        home,
        &Missed {
            links: own_left.chain(tool_left).map(|(p, _)| p.clone()).collect(),
            stopped: inside
                .stopped
                .into_iter()
                .chain(tool_inside.stopped)
                .collect(),
            unread: [inside.unread, tool_inside.unread].concat(),
            over: tool_inside
                .over
                .iter()
                .filter(|(_, t)| left(t, &tools))
                .map(|(p, _)| p.clone())
                .collect(),
        },
    );
    // 닫는 자리 안의 것은 이미 바꾸지 못한다.
    let mut seen = std::collections::BTreeSet::new();
    let mut once = |list: Vec<String>, more: &[String]| -> Vec<String> {
        let shut = |w: &String| {
            let mut all = places.iter().chain(&secrets).chain(more);
            all.any(|s| within(w, s))
        };
        let list = list.into_iter().filter(|w| !shut(w));
        list.filter(|w| seen.insert(w.clone())).collect()
    };
    let ways = once(passed, &[]);
    let tool_ways = once(tool_passed, &tool_places);
    SecretLinks {
        own,
        secrets,
        tool_secrets,
        ways,
        tool_ways,
        missed,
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
        offline: build_offline_profile(root, git, protect, &home, &read, cache),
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
