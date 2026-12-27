//! Linux 의 exec 샌드박스 — bubblewrap(`bwrap`)이 있고 이 PC 에서 실제로 돌 때만 쓴다(TS `linux-sandbox.ts`). macOS 의 exec 프로파일
//! (`sandbox_profile`)과 같은 정책을 마운트로 옮긴다.
//!
//! 결함: 샌드박스가 macOS 에만 있어, Linux 에서 허용한 명령은 `~/.ssh`·CLI 의 토큰·대화 기록을 그대로 읽을 수 있었다.
//!
//! 전체를 읽기 전용으로 두고 연결 폴더·git 디렉터리·전용 캐시만 쓰기로 다시 붙인다. 비밀 자리는 빈 것으로 덮는다. 다른 프로세스를 거쳐 나가는
//! 길도 닫는다: `/run`(docker·systemd·D-Bus 소켓)과 `/tmp`(tmux·ssh-agent·X11 소켓)는 비우고, 사용자 네임스페이스를 나눠 다른 프로세스의
//! `/proc/<pid>/root` 를 못 쓰게 한다. 네트워크는 macOS 와 같이 연다. 남는 것: 추상 유닉스 소켓(X11 등), 홈 안에 소켓을 두는 데몬(받은
//! 서버에는 띄울 때 있던 것을 덮는다 — [`cover_sockets`]), `.git` 에 아직 없는 `config.worktree`·`commondir`.

use std::collections::{BTreeMap, HashSet};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt};

use crate::constants::{
    BWRAP_PATHS, BWRAP_PROBE_TIMEOUT_MS, EXEC_CACHE_SHARED_TMP_SUFFIX, HOME_PRIVACY_SUBPATHS,
    OWN_DIR, OWN_READ_SUBPATHS, SECRET_SUBPATHS, SETPRIV_PATHS, TOOL_SECRET_SUBPATHS,
};
use crate::git_trust::GitPaths;
use crate::node_path::posix::{dirname, join};
use crate::proc::{self, ProcEnd, ProcSpec, Stderr, Stdin};
use crate::sandbox_profile::within;

/// 가둘 자리 — `home` 은 푼 경로, `cache` 는 이 폴더의 전용 캐시(`exec_cache`).
#[derive(Debug, Clone)]
pub struct LinuxSandboxSpec {
    pub root: String,
    pub protect: Vec<GitPaths>,
    pub home: String,
    pub cache: String,
}

/// 이 PC 에서 돌려 본 bwrap.
#[derive(Debug, Clone)]
pub struct Bwrap {
    pub bin: String,
    spec: LinuxSandboxSpec,
    /// 안의 셸 앞에 붙이는 앞말([`die_with_bwrap`]) — 없으면 빈 목록.
    die: Vec<String>,
}

/// 사용자 네임스페이스는 반드시 나눈다 — 그래야 같은 사용자의 다른 프로세스를 `/proc/<pid>/root`·ptrace 로 거쳐 나가지 못한다(setuid 로 설치된
/// bwrap 은 말하지 않으면 나누지 않는다). pid 는 나누지 않는다: 나누면 명령이 끝날 때 뒤에 띄워 둔 개발 서버까지 죽는다. 시간 초과로 bwrap 이
/// 죽으면 안의 셸도 함께 끝나야 한다 — `--die-with-parent` 만으로는 모자라 [`die_with_bwrap`] 을 함께 쓴다.
const FIXED: [&str; 9] = [
    "--die-with-parent",
    "--unshare-user",
    "--unshare-ipc",
    "--new-session",
    "--ro-bind",
    "/",
    "/",
    "--dev",
    "/dev",
];
/// 비우되 쓸 수 있게 두는 자리 — 원래 임시인 곳이다.
const SCRATCH: [&str; 4] = ["/run", "/var/run", "/tmp", "/var/tmp"];
/// 커널이 적어 주는, 열려 있는 유닉스 소켓의 목록.
const SOCKETS: &str = "/proc/net/unix";
/// 이름을 풀 때 쓰는 소켓이 있는 곳 — 덮지 않는다(macOS 의 mDNSResponder 와 같다).
const RESOLVER_DIR: &str = "/run/systemd/resolve";
/// 빈 것으로 덮는 마운트.
const HIDDEN: &str = "--tmpfs";
/// git 디렉터리 안에서 나중에 샌드박스 밖의 git 이 읽고 실행하는 것 — macOS 의 git 금지 줄과 같다.
const GIT_RUNS_LATER: [&str; 4] = ["hooks", "config", "config.worktree", "commondir"];

fn owned(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}
fn exists(p: &str) -> bool {
    std::path::Path::new(p).exists()
}
fn is_dir(p: &str) -> bool {
    std::path::Path::new(p).is_dir()
}
fn real(p: &str) -> Option<String> {
    crate::realpath::native(p).ok()
}

/// 있는 자리를 빈 것으로 덮는다 — 심링크면 가리키는 곳을 덮는다(링크 자신에는 마운트하지 못한다). 없으면 덮을 것도 없다.
fn hide(p: &str) -> Vec<String> {
    match real(p) {
        None => Vec::new(),
        Some(t) if is_dir(&t) => owned(&["--tmpfs", &t]),
        Some(t) => owned(&["--ro-bind", "/dev/null", &t]),
    }
}
fn bind(p: &str) -> Vec<String> {
    owned(&["--bind", p, p])
}
fn read_only(p: &str) -> Vec<String> {
    if exists(p) {
        owned(&["--ro-bind", p, p])
    } else {
        Vec::new()
    }
}

/// `/run` 을 비우되 이름 풀이 설정(`/etc/resolv.conf` 가 가리키는 곳)과 NixOS 의 시스템 폴더는 남긴다.
fn run_dirs() -> Vec<String> {
    let mut out = owned(&["--tmpfs", "/run"]);
    if real("/var/run").as_deref() == Some("/var/run") {
        out.extend(owned(&["--tmpfs", "/var/run"]));
    }
    if let Some(resolv) = real("/etc/resolv.conf").filter(|r| within(r, "/run")) {
        out.extend(read_only(&dirname(&resolv)));
    }
    out.extend(read_only("/run/current-system"));
    out
}

/// `~/.openmake` 는 비우고 도구 자리만 읽기로, worktree 는 홈을 연결했을 때만 쓰기로 되돌린다(프로파일의 `own_read_lines` 와 같은 정책).
fn own_dir(own: &str, root: &str) -> Vec<String> {
    let mut out = hide(own);
    if out.is_empty() {
        return out;
    }
    for d in OWN_READ_SUBPATHS {
        let p = join(&[own, d]);
        if exists(&p) {
            let how = if within(&p, root) {
                "--bind"
            } else {
                "--ro-bind"
            };
            out.extend(owned(&[how, &p, &p]));
        }
    }
    out
}

/// git 디렉터리 자신은 그 자리에 고정하고(마운트 지점은 이름을 못 바꾼다), 훅·config 처럼 나중에 샌드박스 밖에서 실행되는 것은 읽기 전용으로
/// 덮는다. 고정은 얕은 것부터 모두 끝낸 뒤 덮는다 — 서브모듈의 git 디렉터리는 상위 레포의 것 안에 있어, 나중에 고정하면 먼저 덮은 것이 벗겨진다.
///
/// 저장소 안은 명령이 쓰는 곳이라 이 이름들이 링크로 바뀌어 있을 수 있다. 링크의 자리에 붙이면 가려 둔 파일이 그리로 읽히고, 절대 경로 링크면
/// bwrap 이 뜨지 못한다. 그래서 가리키는 곳이 `out` 에서 쓰기로 열려 있을 때만 그곳을 읽기 전용으로 덮는다(`/tmp` 는
/// 붙인 것이 이 PC 의 `/tmp` 가 아니라 뺀다).
fn git_protect(out: &mut Vec<String>, list: &[GitPaths]) {
    let common = |p: &GitPaths| {
        if p.common_dir.is_empty() {
            p.git_dir.clone()
        } else {
            p.common_dir.clone()
        }
    };
    let list: Vec<&GitPaths> = list.iter().filter(|p| !p.git_dir.is_empty()).collect();
    let mut seen = HashSet::new();
    let dirs: Vec<String> = list
        .iter()
        .flat_map(|p| [common(p), p.git_dir.clone()])
        .filter(|d| seen.insert(d.clone()) && is_dir(d))
        .collect();
    let mut pins = dirs.clone();
    let worktrees = list.iter().map(|p| join(&[&common(p), "worktrees"]));
    pins.extend(worktrees.filter(|d| is_dir(d) && real(d).as_ref() == Some(d)));
    pins.sort_by_key(String::len);
    out.extend(pins.iter().flat_map(|d| bind(d)));
    for d in &dirs {
        for n in GIT_RUNS_LATER {
            let p = join(&[d, n]);
            if let Some(t) = real(&p)
                && (t == p
                    || mounted(out)
                        .iter()
                        .rfind(|(q, _)| within(&t, q))
                        .is_some_and(|(q, how)| *how == "--bind" && !SCRATCH.contains(&q.as_str())))
            {
                out.extend(owned(&["--ro-bind", &t, &t]));
            }
        }
    }
}

/// 인자가 붙이는 자리와 그 방법을 차례대로.
fn mounted(args: &[String]) -> Vec<(&String, &str)> {
    let mut mounts = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--tmpfs" => mounts.extend(it.next().map(|p| (p, a.as_str()))),
            "--bind" | "--ro-bind" => mounts.extend(it.nth(1).map(|p| (p, a.as_str()))),
            _ => {}
        }
    }
    mounts
}

/// `p`(푼 경로)가 이미 빈 것 아래에 있고, 그 뒤로 `p` 안에 다시 연 것(연결 폴더·git 디렉터리)도 없는가.
fn is_shut(args: &[String], p: &str) -> bool {
    let mounts = mounted(args);
    let over = mounts.iter().rposition(|(q, _)| within(p, q));
    over.is_some_and(|i| {
        mounts[i].1 == HIDDEN
            && !mounts[i + 1..]
                .iter()
                .any(|(q, how)| *how != HIDDEN && within(q, p))
    })
}

/// `table`([`SOCKETS`])에 적힌 소켓 파일 가운데 `args` 로 가둔 안에서 보이는 것을 덮는다. 붙으면 `Connection refused` 다.
///
/// 줄이는 것이지 막는 것이 아니다. 남는 것: 추상 소켓, 띄운 뒤에 생긴 것, 다른 네트워크 네임스페이스(컨테이너)가 연 것, `root` 가 아닌 곳에서
/// 상대 경로나 `/proc/self/fd` 로 연 것, 이름에 줄바꿈이나 UTF-8 이 아닌 글자가 있는 것, 연 뒤에 이름을 바꾸거나 하드링크한 것. 홈을 뒤지지 않는
/// 까닭은 느려서다 — 이 목록은 홈의 크기와 상관없다.
///
/// `data`(그 서버의 전용 폴더)의 것은 두고 본다 — 다른 창에서 도는 같은 서버가 연 것이다. 덮으면 정해진 이름을 지우고 다시 여는 도구가 둘째
/// 창에서 뜨지 못한다(`tsx` 의 `$TMPDIR/tsx-<uid>/<pid>.pipe` — 안의 pid 는 창마다 같다).
fn cover_sockets(args: &[String], table: &str, root: &str, data: &str) -> Vec<String> {
    let mounts = mounted(args);
    let mut seen = HashSet::new();
    let found = table.lines().filter_map(|l| {
        // `Num RefCount Protocol Flags Type St Inode Path` — 경로에는 빈칸이 있을 수 있다.
        let path = (0..7).try_fold(l, |l, _| Some(l.trim_start().split_once(' ')?.1))?;
        let path = if path.starts_with('/') {
            real(path)
        } else {
            real(&join(&[root, path]))
        };
        path.filter(|p| std::fs::metadata(p).is_ok_and(|m| m.file_type().is_socket()))
    });
    found
        .filter(|p| {
            let last = mounts.iter().rev().find(|(d, _)| within(p, d));
            !last.is_some_and(|(_, how)| *how == HIDDEN)
                && !within(p, RESOLVER_DIR)
                && !within(p, data)
                && seen.insert(p.clone())
        })
        .flat_map(|p| hide(&p))
        .collect()
}

/// 덮은 폴더를 읽기 전용으로 잠근다. 빈 tmpfs 는 쓸 수 있어, 거기 쓴 명령은 성공했다고 답하는데 파일은 명령이 끝날 때 사라진다 — macOS 처럼
/// 실패해야 한다. 안에 마운트 지점을 다 만든 뒤라야 하므로 맨 끝에 붙인다. 뒤에서 그 자리를 통째로 다시 연 것은 건너뛴다.
fn lock_hidden(args: &[String]) -> Vec<String> {
    let mounts = mounted(args);
    let locked = mounts.iter().enumerate().filter(|(i, (p, how))| {
        *how == HIDDEN
            && !SCRATCH.contains(&p.as_str())
            && !mounts[i + 1..].iter().any(|(q, _)| within(p, q))
    });
    locked
        .flat_map(|(_, (p, _))| owned(&["--remount-ro", p]))
        .collect()
}

/// 명령이 보는 `/tmp` — 연결 폴더마다 따로 두고 명령 사이에 남는다. 전용 캐시 **옆**에 둔다: 캐시 안은 자식이 바꿀 수 있어, 심링크로 바꿔 두면
/// 다음 명령의 `/tmp` 로 비밀 폴더가 붙는다.
fn shared_tmp(cache: &str) -> std::io::Result<String> {
    let dir = format!("{cache}{EXEC_CACHE_SHARED_TMP_SUFFIX}");
    make_private(&dir)?;
    Ok(dir)
}
fn make_private(p: &str) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)
}

/// 띄울 파일 앞에 붙이는 bwrap 인자(`--` 까지) — 뒤에 붙인 마운트가 앞의 것을 덮는다.
pub fn bwrap_args(spec: &LinuxSandboxSpec, cwd: &str) -> std::io::Result<Vec<String>> {
    let tmp = owned(&["--bind", &shared_tmp(&spec.cache)?, "/tmp"]);
    Ok(all_args(&[], spec, &tmp, &[], cwd, SECRET_SUBPATHS, ""))
}

/// 상주 서버(MCP)를 띄울 때의 인자 — 정책은 exec 와 같고 세 가지가 다르다. `spec.cache` 는 그 서버의 전용 폴더다.
///
/// - `open` 을 읽기·쓰기로 더 연다(자격 파일은 그 안이어도 덮는다).
/// - pid 네임스페이스를 나눈다. 서버는 여러 프로세스로 돌고(`npx` 아래의 node) 끝낼 때 모두 끝나야 하는데, 안쪽은 다른 세션이라 그룹 신호가 닿지
///   않는다. 나누면 bwrap 이 끝날 때 커널이 안의 것을 모두 끝낸다 — 부모 종료 신호를 다시 거는 앞말([`die_with_bwrap`])도 필요 없다: 그 신호를
///   받는 것은 exec 를 거치지 않는 bwrap 자신(안의 1번)이라 지워지지 않는다.
/// - `/tmp` 는 서버마다 빈 것이고 서버가 끝나면 사라진다. 도구들의 임시 폴더(`TMPDIR`)는 전용 폴더 안이라 남는다.
/// - `received` 는 남이 준 서버다 — 도구의 자격 파일도, 지금 열려 있는 소켓 파일도 덮는다.
pub(crate) fn server_args(
    spec: &LinuxSandboxSpec,
    open: &[String],
    cwd: &str,
    received: bool,
) -> Vec<String> {
    let own_pids = owned(&["--unshare-pid", "--proc", "/proc"]);
    let more = if received { TOOL_SECRET_SUBPATHS } else { &[] };
    let secrets = [SECRET_SUBPATHS, more].concat();
    let tmp = owned(&["--tmpfs", "/tmp"]);
    // 읽지 못하면 덮지 않는다 — 가둔 것은 그대로다.
    let table = if received {
        std::fs::read(SOCKETS).unwrap_or_default()
    } else {
        Vec::new()
    };
    let table = String::from_utf8_lossy(&table);
    all_args(&own_pids, spec, &tmp, open, cwd, &secrets, &table)
}

fn all_args(
    more: &[String],
    spec: &LinuxSandboxSpec,
    tmp: &[String],
    open: &[String],
    cwd: &str,
    secrets: &[&str],
    sockets: &str,
) -> Vec<String> {
    let (root, home) = (spec.root.as_str(), spec.home.as_str());
    // `root` 와 캐시는 푼 경로라 이것도 푼다. 링크인 채 그 안의 자리를 붙이면 bwrap 이 뜨지 못한다.
    let own = join(&[home, OWN_DIR]);
    let own = real(&own).unwrap_or(own);
    // 설치본을 연결했다 — 그 폴더는 열려야 하니 `.openmake` 를 먼저 덮는다.
    let in_own = within(root, &own);
    let closed = own_dir(&own, root);
    let mut out = owned(&FIXED);
    out.extend_from_slice(more);
    out.extend(run_dirs());
    out.extend_from_slice(tmp);
    out.extend(owned(&["--tmpfs", "/var/tmp"]));
    for d in HOME_PRIVACY_SUBPATHS {
        out.extend(hide(&join(&[home, d])));
    }
    out.extend(open.iter().flat_map(|p| bind(p)));
    if in_own {
        out.extend(closed);
        out.extend(bind(root));
    } else {
        out.extend(bind(root));
        out.extend(closed);
    }
    out.extend(bind(&spec.cache));
    git_protect(&mut out, &spec.protect);
    for s in secrets.iter().filter_map(|s| real(&join(&[home, s]))) {
        if !is_shut(&out, &s) {
            out.extend(hide(&s));
        }
        // 비밀의 안쪽을 연결했다 — 연결한 자리를 빈 폴더로 둔다. 비밀을 덮기만 하면 작업 폴더가 사라져 bwrap 이 뜨지 못하고, 가두지 못하는
        // PC 로 보아 명령이 갇히지 않은 채 돈다.
        if s != root && within(root, &s) {
            out.extend(hide(root));
        }
    }
    out.extend(cover_sockets(&out, sockets, root, &spec.cache));
    let locked = lock_hidden(&out);
    out.extend(locked);
    out.extend(owned(&["--chdir", cwd, "--"]));
    out
}

/// 시험 삼아 한 번 띄운다 — 0 으로 끝났는가.
async fn runs(file: &str, args: Vec<String>) -> bool {
    let out = proc::run(ProcSpec {
        file: file.to_owned(),
        args,
        cwd: None,
        env: BTreeMap::new(),
        timeout_ms: BWRAP_PROBE_TIMEOUT_MS,
        max_buffer: 1 << 16,
        stdin: Stdin::Null,
        stderr: Stderr::Null,
        verbatim: false,
    });
    matches!(out.await.end, ProcEnd::Exited(0))
}

/// 안의 셸에 부모 종료 신호를 다시 거는 앞말. `--die-with-parent` 가 건 신호는 bwrap 이 셸을 띄우는 순간 지워질 수 있다 — AppArmor 가 exec 에서
/// 라벨을 바꾸면 커널이 지우는데, Ubuntu 가 기본으로 싣는 bwrap 프로파일이 그렇게 한다. 그러면 시간이 초과됐다고 답한 명령이 뒤에서 계속 돈다.
/// 라벨이 바뀐 뒤에 건 것은 남으므로 샌드박스 **안에서** 건다. 이 옵션이 없는 setpriv(busybox)뿐이면 붙이지 않는다.
async fn die_with_bwrap() -> Vec<String> {
    for p in SETPRIV_PATHS {
        let rest = ["--pdeathsig", "KILL", "--"];
        let probe = owned(&[&rest[..], &["/bin/sh", "-c", ":"]].concat());
        if exists(p) && runs(p, probe).await {
            return owned(&[&[*p], &rest[..]].concat());
        }
    }
    Vec::new()
}

fn installed() -> Option<String> {
    BWRAP_PATHS
        .iter()
        .find(|p| exists(p))
        .map(|p| (*p).to_owned())
}

/// 이 PC 에서 상주 서버를 가둘 수 있는 bwrap — [`server_args`] 로 한 번 띄워 본다. `spec.cache` 는 있는 폴더여야 한다. 못 쓰면 `None`.
pub(crate) async fn find_for_servers(spec: &LinuxSandboxSpec) -> Option<String> {
    let bin = installed()?;
    let mut args = server_args(spec, &[], "/", false);
    args.extend(owned(&["/bin/sh", "-c", ":"]));
    runs(&bin, args).await.then_some(bin)
}

/// 이 PC 에서 쓸 수 있는 bwrap — 연결할 때 같은 인자로 한 번 띄워 본다(사용자 네임스페이스를 막은 배포판이 있다). 못 쓰면 `None`.
pub async fn find(spec: LinuxSandboxSpec) -> Option<Bwrap> {
    let bin = installed()?;
    make_private(&spec.cache).ok()?;
    let found = Bwrap {
        bin,
        die: die_with_bwrap().await,
        spec,
    };
    let mut args = found.args(&found.spec.root).ok()?;
    args.extend(owned(&["/bin/sh", "-c", ":"]));
    runs(&found.bin, args).await.then_some(found)
}

impl Bwrap {
    /// 띄울 파일 앞에 붙이는 인자 — 명령마다 새로 만든다(그 사이 생긴 비밀 자리도 덮게).
    pub fn args(&self, cwd: &str) -> std::io::Result<Vec<String>> {
        let mut out = bwrap_args(&self.spec, cwd)?;
        out.extend(self.die.iter().cloned());
        Ok(out)
    }
}

// 인자 시험은 macOS 에서도 돈다. 커널 시험은 `tests/linux_sandbox.rs` 가 bwrap 이 도는 Linux 에서 한다.
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{LinuxSandboxSpec, bwrap_args};
    use crate::git_trust::GitPaths;
    use std::fs;

    const FILES: [&str; 7] = [
        ".ssh/id_ed25519",
        ".aws/credentials",
        ".openmake/config.json",
        ".openmake/online/llm/.env",
        ".openmake/bin/omk",
        "Documents/private.txt",
        "Documents/repo/.git/config",
    ];

    struct Lab(LinuxSandboxSpec);
    impl Lab {
        fn new(tag: &str) -> Lab {
            let raw = std::env::temp_dir().join(format!("omk-bwrap-{tag}-{}", std::process::id()));
            for f in FILES {
                fs::create_dir_all(raw.join(f).parent().unwrap()).unwrap();
                fs::write(raw.join(f), "body").unwrap();
            }
            let home = crate::realpath::native(raw).unwrap();
            let root = format!("{home}/Documents/repo");
            fs::create_dir_all(format!("{root}/.git/hooks")).unwrap();
            let cache = format!("{home}/.openmake/exec-cache/k");
            fs::create_dir_all(format!("{cache}/tmp")).unwrap();
            Lab(LinuxSandboxSpec {
                protect: vec![git(format!("{root}/.git"))],
                root,
                home,
                cache,
            })
        }
        fn at(&self, rel: &str) -> String {
            format!("{}/{rel}", self.0.home)
        }
        fn args(&self, root: &str, protect: Vec<GitPaths>) -> Vec<String> {
            let spec = LinuxSandboxSpec {
                root: root.to_owned(),
                protect,
                ..self.0.clone()
            };
            bwrap_args(&spec, root).unwrap()
        }
    }
    impl Drop for Lab {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0.home);
        }
    }
    fn git(d: String) -> GitPaths {
        GitPaths {
            common_dir: d.clone(),
            git_dir: d,
        }
    }
    /// 그 경로에 붙는 마운트들(뒤의 것이 이긴다)과 마지막 자리.
    fn mounts<'a>(args: &'a [String], p: &str) -> Vec<&'a str> {
        let mut out = Vec::new();
        for (i, a) in args.iter().enumerate().filter(|(_, a)| *a == p) {
            if args[i - 1] == "--tmpfs" {
                out.push("tmpfs");
            } else if args[i - 1] == *a {
                out.push(&args[i - 2]);
            }
        }
        out
    }
    fn last(args: &[String], p: &str) -> usize {
        args.iter().rposition(|a| a == p).unwrap()
    }
    fn first(args: &[String], p: &str) -> usize {
        args.iter().position(|a| a == p).unwrap()
    }

    /// 비밀 자리는 연결 폴더 뒤에서 덮는다 — 심링크면 가리키는 곳을.
    #[test]
    fn secrets_are_covered_after_the_folder() {
        let l = Lab::new("secret");
        fs::rename(l.at(".aws"), l.at("elsewhere")).unwrap();
        std::os::unix::fs::symlink(l.at("elsewhere"), l.at(".aws")).unwrap();
        let home = l.0.home.clone();
        let args = l.args(&home, Vec::new());
        for p in [".ssh", "elsewhere", ".openmake"] {
            assert_eq!(mounts(&args, &l.at(p)), ["tmpfs"], "{p}");
            assert!(last(&args, &l.at(p)) > first(&args, &home), "{p}");
        }
        assert!(!args.contains(&l.at(".aws")));
        assert!(!args.contains(&l.at(".gnupg"))); // 없는 자리는 만들지 않는다
        assert_eq!(mounts(&args, &l.0.cache), ["--bind"]);
        assert_eq!(args.last().unwrap(), "--");
    }

    /// 설치본을 연결하면 `.openmake` 를 먼저 덮고 그 폴더를 다시 연다.
    #[test]
    fn a_connected_install_is_opened_again() {
        let l = Lab::new("own");
        let root = l.at(".openmake/online/llm");
        let args = l.args(&root, Vec::new());
        assert!(first(&args, &l.at(".openmake")) < first(&args, &root));
        assert_eq!(mounts(&args, &root), ["--bind"]);
        // 도구는 읽기로만, 홈을 연결했으면 연결 폴더 안이라 쓰기로 되돌린다.
        let bin = l.at(".openmake/bin");
        assert_eq!(mounts(&args, &bin), ["--ro-bind"]);
        assert_eq!(mounts(&l.args(&l.0.home, Vec::new()), &bin), ["--bind"]);
    }

    /// 훅·config 는 읽기 전용이고, 서브모듈은 상위 git 디렉터리를 고정한 뒤에 덮는다.
    #[test]
    fn what_git_runs_later_is_read_only() {
        let l = Lab::new("git");
        let top = format!("{}/.git", l.0.root);
        let sub = format!("{top}/modules/s");
        fs::create_dir_all(format!("{sub}/hooks")).unwrap();
        let args = l.args(&l.0.root, vec![git(sub.clone()), git(top.clone())]);
        let hooks = format!("{sub}/hooks");
        assert_eq!(mounts(&args, &hooks), ["--ro-bind"]);
        assert_eq!(mounts(&args, &format!("{top}/config")), ["--ro-bind"]);
        assert!(last(&args, &top) < first(&args, &hooks));
    }

    /// 명령의 `/tmp` 는 캐시 옆 — 안에 두면 자식이 심링크로 바꿔 비밀 폴더를 붙일 수 있다.
    #[test]
    fn tmp_is_beside_the_cache() {
        let l = Lab::new("tmp");
        let args = l.args(&l.0.root, Vec::new());
        let at = first(&args, &format!("{}-tmp", l.0.cache));
        assert_eq!((&args[at - 1][..], &args[at + 1][..]), ("--bind", "/tmp"));
        assert!(fs::metadata(&args[at]).unwrap().is_dir());
    }

    /// 덮은 폴더에 쓴 것이 성공했다고 답하고 사라지지 않게 잠근다. 연결 폴더로 다시 연 자리와 임시 자리는 잠그지 않는다.
    #[test]
    fn covered_folders_are_locked() {
        let l = Lab::new("lock");
        let locked = |root: &str| -> Vec<String> {
            let args = l.args(root, Vec::new());
            let at = args.iter().position(|a| a == "--remount-ro").unwrap();
            // 마운트를 다 붙인 뒤에 잠근다.
            assert!(
                !args[at..]
                    .iter()
                    .any(|a| a.ends_with("bind") || a == "--tmpfs")
            );
            let ends = args.windows(2).filter(|w| w[0] == "--remount-ro");
            ends.map(|w| w[1].clone()).collect()
        };
        let at = |list: &[&str]| -> Vec<String> { list.iter().map(|p| l.at(p)).collect() };
        assert_eq!(
            locked(&l.0.root),
            at(&["Documents", ".openmake", ".ssh", ".aws"])
        );
        assert_eq!(
            locked(&l.at("Documents")),
            at(&[".openmake", ".ssh", ".aws"])
        );
        assert_eq!(locked(&l.0.home), at(&[".openmake", ".ssh", ".aws"]));
    }

    /// 안에서 보이는 소켓 파일만 한 번씩 덮는다. 이미 가린 폴더의 것을 덮으면 그 이름이 안에 드러난다.
    #[test]
    fn sockets_that_can_be_seen_are_covered() {
        use std::os::unix::net::UnixListener;
        // 소켓 경로는 짧아야 한다(macOS 104 자).
        let raw = format!("/tmp/omk-so-{}", std::process::id());
        fs::create_dir_all(format!("{raw}/repo/a b")).unwrap();
        fs::create_dir_all(format!("{raw}/.ssh")).unwrap();
        let home = crate::realpath::native(&raw).unwrap();
        let at = |rel: &str| format!("{home}/{rel}");
        let made = ["x", "x (deleted)", "repo/a b/y", "repo/z", ".ssh/c"]
            .map(|p| UnixListener::bind(at(p)));
        std::os::unix::fs::symlink(&home, at("link")).unwrap();
        fs::write(at("file"), "").unwrap();
        let line =
            |p: &str| format!("0000000000000000: 00000002 00000000 00010000 0001 01  4321{p}\n");
        let table: String = [
            "Num       RefCount Protocol Flags    Type St Inode Path\n".to_owned(),
            line(""),
            line(" @abstract"),
            line(&format!(" {}", at("x"))),
            line(&format!(" {}", at("link/x"))),
            // 커널이 붙인 글이 아니라 이름이다 — 지운 소켓에도 붙이지 않는다.
            line(&format!(" {}", at("x (deleted)"))),
            line(&format!(" {}", at("repo/a b/y"))),
            line(" z"),
            line(&format!(" {}", at(".ssh/c"))),
            line(&format!(" {}", at("file"))),
            line(&format!(" {}", at("gone"))),
        ]
        .concat();
        let args = super::owned(&["--ro-bind", "/", "/", "--tmpfs", &at(".ssh")]);
        let got = super::cover_sockets(&args, &table, &at("repo"), "/none");
        // 가린 뒤에 다시 연 것은 보인다.
        let opened = [args, super::bind(&home)].concat();
        let all = super::cover_sockets(&opened, &table, &at("repo"), "/none");
        // 그 서버의 전용 폴더에 있는 것은 둔다.
        let own = super::cover_sockets(&opened, &table, &at("repo"), &at(".ssh"));
        let _ = fs::remove_dir_all(&home);
        assert!(made.iter().all(Result::is_ok));
        let covered = |list: &[&str]| -> Vec<String> {
            let one = |p: &&str| super::owned(&["--ro-bind", "/dev/null", &at(p)]);
            list.iter().flat_map(one).collect()
        };
        assert_eq!(got, covered(&["x", "x (deleted)", "repo/a b/y", "repo/z"]));
        assert_eq!(
            all,
            covered(&["x", "x (deleted)", "repo/a b/y", "repo/z", ".ssh/c"])
        );
        assert_eq!(own, got);
    }

    /// 상주 서버 — 더 연 폴더는 개인 폴더를 덮은 뒤에 열리고, 그 안의 자격 자리는 그래도 덮인다. 안의 것은 bwrap 과 함께 끝난다.
    #[test]
    fn a_server_opens_what_it_was_given() {
        let l = Lab::new("server");
        let open = [l.at("Documents"), l.0.home.clone()];
        let args = super::server_args(&l.0, &open, "/", false);
        std::fs::write(l.at(".netrc"), "x").unwrap();
        let received = super::server_args(&l.0, &open, "/", true);
        let hidden = ["--ro-bind", "/dev/null", &l.at(".netrc")].map(str::to_owned);
        let has = |args: &[String]| args.windows(3).any(|w| w == hidden);
        assert_eq!((has(&args), has(&received)), (false, true));
        let docs = l.at("Documents");
        assert_eq!(mounts(&args, &docs), ["tmpfs", "--bind"]);
        assert_eq!(mounts(&args, &l.at(".ssh")), ["tmpfs"]);
        assert!(first(&args, &l.0.home) < first(&args, &l.at(".ssh")));
        assert_eq!(mounts(&args, "/tmp"), ["tmpfs"]);
        assert!(args.contains(&"--unshare-pid".to_owned()));
        // 다시 연 폴더는 잠그지 않는다.
        let locked = |p: &str| args.windows(2).any(|w| w[0] == "--remount-ro" && w[1] == p);
        assert_eq!((locked(&docs), locked(&l.at(".ssh"))), (false, true));
    }
}
