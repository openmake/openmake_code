//! Linux 의 exec 샌드박스 — bubblewrap(`bwrap`)이 있고 이 PC 에서 실제로 돌 때만 쓴다(TS `linux-sandbox.ts`). macOS 의 exec 프로파일
//! (`sandbox_profile`)과 같은 정책을 마운트로 옮긴다.
//!
//! 결함: 샌드박스가 macOS 에만 있어, Linux 에서 허용한 명령은 `~/.ssh`·CLI 의 토큰·대화 기록을 그대로 읽을 수 있었다.
//!
//! 전체를 읽기 전용으로 두고 연결 폴더·git 디렉터리·전용 캐시만 쓰기로 다시 붙인다. 비밀 자리는 빈 것으로 덮는다. 다른 프로세스를 거쳐 나가는
//! 길도 닫는다: `/run`(docker·systemd·D-Bus 소켓)과 `/tmp`(tmux·ssh-agent·X11 소켓)는 비우고, 사용자 네임스페이스를 나눠 다른 프로세스의
//! `/proc/<pid>/root` 를 못 쓰게 한다. 네트워크는 macOS 와 같이 연다. 남는 것: 추상 유닉스 소켓(X11 등), 홈 안에 소켓을 두는 데몬(받은
//! 서버에는 띄울 때 있던 것을 덮는다 — [`cover_sockets`]). 마운트로 지키지 못하는 자리는 바뀌면 알리고 멈춘다([`Seen`]).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt};

use crate::constants::{
    BWRAP_PATHS, BWRAP_PROBE_TIMEOUT_MS, EXEC_CACHE_SHARED_TMP_SUFFIX, HOME_PRIVACY_SUBPATHS,
    LINUX_SANDBOX_RECORD, OWN_DIR, OWN_READ_SUBPATHS, SECRET_SUBPATHS, SETPRIV_PATHS,
    TOOL_SECRET_SUBPATHS,
};
use crate::git_trust::GitPaths;
use crate::node_path::posix::{dirname, join};
use crate::proc::{self, ProcEnd, ProcSpec, Stderr, Stdin};
use crate::sandbox_profile::within;

mod seen;

pub use seen::Seen;
pub(crate) use seen::{Record, once};
use seen::{clean, git_dirs};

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
    seen: Seen,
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

/// 있는 폴더이고, 그리로 가는 길에 링크가 없는가 — 연결할 때 푼 경로도 쓰기 앞에서 다시 본다.
fn in_place(d: &str) -> bool {
    is_dir(d) && real(d).as_deref() == Some(d)
}

/// git 디렉터리 자신은 그 자리에 고정하고(마운트 지점은 이름을 못 바꾼다), 훅·config 처럼 나중에 샌드박스 밖에서 실행되는 것은 읽기 전용으로
/// 덮는다. 고정은 얕은 것부터 모두 끝낸 뒤 덮는다 — 서브모듈의 git 디렉터리는 상위 레포의 것 안에 있어, 나중에 고정하면 먼저 덮은 것이 벗겨진다.
///
/// 링크의 자리에는 붙이지 않는다. 붙여도 되는 곳을 가리킬 때만([`can_cover`]) 그곳을 덮는다.
fn git_protect(out: &mut Vec<String>, list: &[GitPaths], seen: &Seen) {
    let mut pins: Vec<String> = git_dirs(list).into_iter().map(str::to_owned).collect();
    pins.sort_by_key(String::len);
    out.extend(pins.iter().flat_map(|d| bind(d)));
    for n in seen.keeps() {
        // 글자가 깨진 이름은 푼 경로가 없는 곳을 가리킨다.
        let Some(to) = real(n.at).filter(|to| exists(to)) else {
            continue;
        };
        if (n.link || to == n.at) && can_cover(&mounted(out), &to) {
            out.extend(owned(&["--ro-bind", &to, &to]));
        }
    }
}

/// 링크가 가리키는 `t` 를 그 자리에 읽기 전용으로 붙여도 되는가 — 쓰기로 열려 있고, 그 안에 먼저 붙인 것이 없어야 한다(붙이면 그것이 벗겨진다).
fn can_cover(mounts: &[(&String, &str)], t: &str) -> bool {
    let over = mounts.iter().rfind(|(q, _)| within(t, q));
    over.is_some_and(writable) && !mounts.iter().any(|(q, _)| *q != t && within(q, t))
}

/// 이 PC 의 그 자리를 쓰기로 연 것인가 — `/tmp` 는 붙인 것이 이 PC 의 `/tmp` 가 아니다.
fn writable((p, how): &(&String, &str)) -> bool {
    *how == "--bind" && !SCRATCH.contains(&p.as_str())
}

/// 붙인 자리의 상위 폴더 가운데 명령이 이름을 바꿀 수 있는 것을 그 자리에 고정한다(마운트 지점은 이름을 못 바꾼다). 고정하는 것은
/// 그 폴더를 연 바로 뒤에 넣는다 — 나중에 붙이면 안에 붙인 것이 벗겨진다.
fn hold_parents(args: &[String]) -> Vec<String> {
    let mounts = mounted(args);
    let mut held: Vec<BTreeSet<String>> = vec![BTreeSet::new(); mounts.len()];
    for (i, (p, _)) in mounts.iter().enumerate() {
        let mut up = dirname(p);
        while let Some(j) = mounts[..i].iter().rposition(|(q, _)| within(&up, q)) {
            if !writable(&mounts[j]) || *mounts[j].0 == up {
                break;
            }
            held[j].insert(up.clone());
            up = dirname(&up);
        }
    }
    let mut out = Vec::with_capacity(args.len());
    let (mut rest, mut held) = (args.iter(), held.iter());
    while let Some(a) = rest.next() {
        out.push(a.clone());
        let values = match a.as_str() {
            HIDDEN => 1,
            "--bind" | "--ro-bind" => 2,
            _ => continue,
        };
        out.extend(rest.by_ref().take(values).cloned());
        // 차례가 이름순이라 상위가 먼저다.
        out.extend(held.next().into_iter().flatten().flat_map(|d| bind(d)));
    }
    out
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
    shut(&mounted(args), p)
}
fn shut(mounts: &[(&String, &str)], p: &str) -> bool {
    let over = mounts.iter().rposition(|(q, _)| within(p, q));
    over.is_some_and(|i| {
        mounts[i].1 == HIDDEN
            && !mounts[i + 1..]
                .iter()
                .any(|(q, how)| *how != HIDDEN && within(q, p))
    })
}

/// 비밀 폴더 안의 링크가 가리키는 곳 `links`(푼 경로)를 덮는다. 이 PC 의 것이 보이지 않는 자리는 두고, `/dev/null` 로 가는 링크
/// (`~/.ssh/known_hosts`)는 비밀이 아니다 — 덮으면 명령마다 `/dev/null` 을 쓰지 못한다.
fn cover_links(args: &[String], links: Vec<String>, root: &str) -> Vec<String> {
    let mounts = mounted(args);
    let open = |t: &String| {
        let last = mounts.iter().rfind(|(q, _)| within(t, q));
        let there = last.is_none_or(|(q, _)| !SCRATCH.contains(&q.as_str()));
        there && !within(t, "/dev") && !shut(&mounts, t)
    };
    let links: BTreeSet<String> = links.into_iter().filter(open).collect();
    let inner = |t: &str| {
        let ups = std::iter::successors(Some(dirname(t)), |p| Some(dirname(p)).filter(|u| u != p));
        ups.into_iter().any(|up| links.contains(&up))
    };
    let mut out: Vec<String> = links
        .iter()
        .filter(|t| !inner(t))
        .flat_map(|t| hide(t))
        .collect();
    // 비밀의 안쪽을 연결했다 — 연결한 자리를 빈 폴더로 둔다.
    if links.iter().any(|t| within(root, t)) {
        out.extend(hide(root));
    }
    out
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
    // 캐시를 연결 폴더 안으로 옮긴 PC 에서도 두 자리가 연결할 때 그대로인지 본다.
    let moved = || std::io::Error::other(format!("전용 캐시 자리({cache})가 바뀌었습니다"));
    if !in_place(cache) {
        return Err(moved());
    }
    make_private(&dir)?;
    if !in_place(&dir) {
        return Err(moved());
    }
    Ok(dir)
}
fn make_private(p: &str) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)
}

/// 띄울 파일 앞에 붙이는 bwrap 인자(`--` 까지) — 뒤에 붙인 마운트가 앞의 것을 덮는다.
pub fn bwrap_args(spec: &LinuxSandboxSpec, seen: &Seen, cwd: &str) -> std::io::Result<Vec<String>> {
    let tmp = owned(&["--bind", &shared_tmp(&spec.cache)?, "/tmp"]);
    let args = all_args(&[], spec, seen, &tmp, &[], SECRET_SUBPATHS, "");
    Ok(start_in(cwd, args))
}

/// 네트워크 없이 도는 명령의 인자 — [`bwrap_args`] 에 네트워크 네임스페이스를 더 나눈다. 경로로 여는 유닉스 소켓은 그것으로 막히지 않아
/// (밖에서 도는 docker 에게 시킬 수 있다) 지금 열려 있는 것을 덮는다([`cover_sockets`] 의 한계 그대로다).
fn offline_args(spec: &LinuxSandboxSpec, seen: &Seen, cwd: &str) -> std::io::Result<Vec<String>> {
    let tmp = owned(&["--bind", &shared_tmp(&spec.cache)?, "/tmp"]);
    let table = open_sockets();
    let more = owned(&["--unshare-net"]);
    let args = all_args(&more, spec, seen, &tmp, &[], SECRET_SUBPATHS, &table);
    Ok(start_in(cwd, args))
}

/// 읽지 못하면 빈 글이다 — 덮지 않을 뿐 가둔 것은 그대로다.
fn open_sockets() -> String {
    let table = std::fs::read(SOCKETS).unwrap_or_default();
    String::from_utf8_lossy(&table).into_owned()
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
    seen: &Seen,
    open: &[String],
    cwd: &str,
    received: bool,
) -> Vec<String> {
    let more = if received { TOOL_SECRET_SUBPATHS } else { &[] };
    let secrets = [SECRET_SUBPATHS, more].concat();
    let tmp = owned(&["--tmpfs", "/tmp"]);
    let table = if received {
        open_sockets()
    } else {
        String::new()
    };
    let args = all_args(&own_pids(), spec, seen, &tmp, open, &secrets, &table);
    start_in(cwd, args)
}

fn own_pids() -> Vec<String> {
    owned(&["--unshare-pid", "--proc", "/proc"])
}

/// 폴더와 상관없는 앞부분.
fn base_args(more: &[String], tmp: &[String]) -> Vec<String> {
    let mut out = owned(&FIXED);
    out.extend_from_slice(more);
    out.extend(run_dirs());
    out.extend_from_slice(tmp);
    out.extend(owned(&["--tmpfs", "/var/tmp"]));
    out
}

fn start_in(cwd: &str, mut args: Vec<String>) -> Vec<String> {
    args.extend(owned(&["--chdir", cwd, "--"]));
    args
}

/// 폴더와 상관없는 것만으로 띄우는 인자.
fn bare_args(more: &[String]) -> Vec<String> {
    let mut out = base_args(more, &owned(&["--tmpfs", "/tmp"]));
    out.push("--".to_owned());
    out
}

fn all_args(
    more: &[String],
    spec: &LinuxSandboxSpec,
    seen: &Seen,
    tmp: &[String],
    open: &[String],
    secrets: &[&str],
    sockets: &str,
) -> Vec<String> {
    let (root, home) = (spec.root.as_str(), spec.home.as_str());
    let mut out = base_args(more, tmp);
    for p in HOME_PRIVACY_SUBPATHS
        .iter()
        .flat_map(|d| seen.places(home, d))
    {
        out.extend(hide(&p));
    }
    out.extend(open.iter().flat_map(|p| bind(p)));
    // 설치본을 연결했다 — 그 폴더는 열려야 하니 `.openmake` 를 먼저 덮는다.
    let (over, beside): (Vec<_>, Vec<_>) = seen
        .places(home, OWN_DIR)
        .into_iter()
        .partition(|own| within(root, own));
    out.extend(over.iter().flat_map(|own| own_dir(own, root)));
    out.extend(bind(root));
    out.extend(beside.iter().flat_map(|own| own_dir(own, root)));
    out.extend(bind(&spec.cache));
    // 캐시를 연결 폴더 안으로 옮긴 PC — `/tmp` 로 붙이는 폴더도 고정한다.
    if let [how, dir, _] = tmp
        && how == "--bind"
        && within(dir, root)
    {
        out.extend(bind(dir));
    }
    git_protect(&mut out, &spec.protect, seen);
    // 기록은 `~/.openmake` 자신을 연결했을 때만 드러난다.
    let record = join(&[OWN_DIR, LINUX_SANDBOX_RECORD]);
    // 도구의 자격까지 덮는 때는 그 폴더 안의 링크도 덮는다.
    let tools = secrets.contains(&TOOL_SECRET_SUBPATHS[0]);
    let secrets = secrets.iter().copied().chain([record.as_str()]);
    for s in secrets.flat_map(|s| seen.places(home, s)) {
        if !is_shut(&out, &s) {
            out.extend(hide(&s));
        }
        // 비밀의 안쪽을 연결했다 — 연결한 자리를 빈 폴더로 둔다. 비밀을 덮기만 하면 작업 폴더가 사라져 bwrap 이 뜨지 못하고, 가두지 못하는
        // PC 로 보아 명령이 갇히지 않은 채 돈다.
        if s != root && within(root, &s) {
            out.extend(hide(root));
        }
    }
    out.extend(cover_links(&out, seen.linked(tools, root), root));
    out.extend(cover_sockets(&out, sockets, root, &spec.cache));
    let mut out = hold_parents(&out);
    let locked = lock_hidden(&out);
    out.extend(locked);
    out
}

/// 시험 삼아 한 번 띄운 결과.
enum Tried {
    Works,
    /// 이 PC 에서 돌지 않는다.
    Fails(String),
    /// 시간 안에 끝나지 않는 등 되는지 알 수 없다.
    Unsure,
}

async fn try_run(file: &str, args: Vec<String>) -> Tried {
    let out = proc::run(ProcSpec {
        file: file.to_owned(),
        args,
        cwd: None,
        env: BTreeMap::new(),
        timeout_ms: BWRAP_PROBE_TIMEOUT_MS,
        max_buffer: 1 << 16,
        stdin: Stdin::Null,
        stderr: Stderr::Capture,
        verbatim: false,
    });
    let out = out.await;
    match out.end {
        ProcEnd::Exited(0) => Tried::Works,
        ProcEnd::Exited(_) => Tried::Fails(out.stderr),
        ProcEnd::SpawnFailed(e)
            if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::PermissionDenied) =>
        {
            Tried::Fails(e.to_string())
        }
        _ => Tried::Unsure,
    }
}

async fn runs(file: &str, args: Vec<String>) -> bool {
    matches!(try_run(file, args).await, Tried::Works)
}

/// 명령을 거절하는 까닭.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    pub why: String,
    /// 시간이 모자라 알지 못한 것 — 다시 보면 달라질 수 있다.
    pub late: bool,
}

fn refuse(why: String) -> Refusal {
    Refusal { why, late: false }
}

/// 시간 안에 알지 못했을 때.
fn late() -> Refusal {
    Refusal {
        why: "샌드박스가 시간 안에 준비되지 않아 실행하지 않았습니다. 뒤에 띄워 둔 명령이 남아 있으면 끝내고 다시 실행하세요. 그래도 같으면 PC 를 다시 켠 뒤 다시 연결하세요.".to_owned(),
        late: true,
    }
}

/// 이 폴더로 만든 인자(`full`)로 bwrap 이 뜨는가. `Ok(false)` 는 이 PC 가 가두지 못한다는 뜻이다. `full` 이 없으면 준비가 늦은 것이다.
///
/// 인자에는 그때의 폴더 모습이 들어간다. 뜨지 않으면 그것을 뺀 `bare` 로 한 번 더 띄워 보고, 그것이 되면 가두지 못하는 PC 로
/// 보지 않고 까닭을 돌려준다 — 부르는 쪽은 명령을 거절한다. 그것도 되지 않는데 전에 된 적이 있는 PC 면(`record`) 자원이 모자란 것으로 보고 역시
/// 거절한다. `how` 는 인자의 종류다.
async fn confines(
    bin: &str,
    full: Option<std::io::Result<Vec<String>>>,
    mut bare: Vec<String>,
    record: &mut Record,
    how: &str,
) -> Result<bool, Refusal> {
    let probe = owned(&["/bin/sh", "-c", ":"]);
    // `None` 은 시간이 모자랐다는 뜻이다.
    let why = match full {
        None => None,
        Some(Err(e)) => Some(e.to_string()),
        Some(Ok(mut args)) => {
            args.extend(probe.clone());
            match try_run(bin, args).await {
                Tried::Works => {
                    record.mark(how, bin);
                    return Ok(true);
                }
                Tried::Fails(why) => Some(why),
                Tried::Unsure => None,
            }
        }
    };
    bare.extend(probe);
    match try_run(bin, bare).await {
        Tried::Fails(_) if !record.worked(how, bin) => return Ok(false),
        Tried::Fails(last) if why.is_some() => return Err(refuse(worn_out(&last))),
        Tried::Works => record.mark(how, bin),
        Tried::Fails(_) | Tried::Unsure => return Err(late()),
    }
    Err(why.map_or_else(late, |why| refuse(blocked(&why))))
}

/// 거절하는 글 — `why` 에는 폴더 안의 이름이 섞이므로 보이지 않는 글자를 빼고 줄인다.
fn blocked(why: &str) -> String {
    format!(
        "이 폴더에서는 샌드박스가 뜨지 않아 실행하지 않았습니다({}). 폴더나 .git 안에 직접 만들지 않은 링크가 있으면 지우세요. 그런 다음 {LEFT} 다시 연결하세요(openmake-code agent 는 다시 켜세요).",
        shown(why)
    )
}

/// 전에는 가두었는데 지금은 무엇으로도 뜨지 않을 때 — 자원이 모자란 것으로 본다.
fn worn_out(why: &str) -> String {
    format!(
        "이 PC 에서 전에는 뜨던 샌드박스가 지금은 뜨지 않아 실행하지 않았습니다({}). 메모리나 프로세스가 모자랄 수 있으니 {LEFT} 다시 연결하세요. PC 를 다시 켜도 같으면 bwrap 을 허용하던 시스템 설정(AppArmor 프로필 등)이 없어졌을 수 있으니 되돌리세요. 이제 이 PC 에서 샌드박스를 쓸 수 없는 것이면 ~/{OWN_DIR}/{LINUX_SANDBOX_RECORD} 에서 \"worked\" 를 지우고 다시 연결하세요. 그 뒤로는 명령을 가두지 않고 실행합니다.",
        shown(why)
    )
}

/// 다시 연결하라는 글의 앞말 — 뒤에 남은 명령을 먼저 끝내게 한다.
const LEFT: &str = "뒤에 띄워 둔 명령이 남아 있으면 끝내거나 PC 를 다시 켠 뒤";

fn shown(why: &str) -> String {
    let why: String = clean(why).chars().take(300).collect();
    why.trim().to_owned()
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

pub(crate) fn installed() -> Option<String> {
    BWRAP_PATHS
        .iter()
        .find(|p| exists(p))
        .map(|p| (*p).to_owned())
}

/// 이 PC 의 bwrap(`bin`)으로 상주 서버를 가둘 수 있는가 — [`server_args`] 로 한 번 띄워 본다. `spec.cache` 는 있는 폴더여야 한다. 이 폴더에서만
/// 뜨지 않으면 까닭.
pub(crate) async fn confines_servers(
    bin: &str,
    spec: &LinuxSandboxSpec,
    seen: &Seen,
    record: &mut Record,
) -> Result<bool, String> {
    if let Some(why) = seen.once_secret(spec) {
        return Err(why);
    }
    let full = server_args(spec, seen, &[], "/", false);
    let bare = bare_args(&own_pids());
    confines(bin, Some(Ok(full)), bare, record, "server")
        .await
        .map_err(|r| r.why)
}

/// 살펴본 결과. `found` 는 이 PC 의 bwrap 과 연결할 때 본 것 — 가두지 못해도 있다.
pub struct Looked {
    pub found: Option<Bwrap>,
    pub works: Result<bool, Refusal>,
}

/// 이 PC 에서 쓸 수 있는 bwrap — 연결할 때 같은 인자로 한 번 띄워 본다(사용자 네임스페이스를 막은 배포판이 있다). `spec` 이 없으면 연결 준비가 늦어
/// 만들지 못한 것이다.
pub async fn find(home: &str, spec: Option<LinuxSandboxSpec>) -> Looked {
    let looked = |works| Looked { found: None, works };
    let Some(bin) = installed() else {
        return looked(Ok(false));
    };
    let mut record = match Record::load(home) {
        Ok(r) => r,
        Err(why) => return looked(Err(refuse(why))),
    };
    let Some(spec) = spec else {
        return looked(confines(&bin, None, bare_args(&[]), &mut record, "exec").await);
    };
    let found = Bwrap {
        bin,
        die: die_with_bwrap().await,
        seen: Seen::see(&spec, &mut record),
        spec,
    };
    found.look(record).await
}

impl Bwrap {
    /// 시간이 모자라 알지 못한 것을 다시 본다. 연결할 때 본 것은 그대로 쓴다.
    pub(crate) async fn again(self) -> Looked {
        match Record::load(&self.spec.home) {
            Ok(record) => self.look(record).await,
            Err(why) => Looked {
                found: Some(self),
                works: Err(refuse(why)),
            },
        }
    }

    async fn look(self, mut record: Record) -> Looked {
        let works = match self.seen.once_secret(&self.spec) {
            Some(why) => Err(refuse(why)),
            None => {
                let made = make_private(&self.spec.cache);
                let full = made.and_then(|()| self.args(&self.spec.root, false));
                confines(&self.bin, Some(full), bare_args(&[]), &mut record, "exec").await
            }
        };
        record.save();
        Looked {
            found: Some(self),
            works,
        }
    }

    /// 전용 캐시.
    pub(crate) fn cache(&self) -> &str {
        &self.spec.cache
    }

    /// 샌드박스 밖의 git 이 읽는 자리가 연결한 뒤 바뀌었으면 명령을 거절하는 글.
    pub fn changed(&self) -> Option<String> {
        self.seen.changed()
    }

    /// 다 지키지 못하는 것이 있으면 알리는 글.
    pub(crate) fn notice(&self) -> Option<&'static str> {
        self.seen.cut.then_some(
            "서브모듈과 worktree 가 많아 앞의 것만 지킵니다. 나머지의 git 설정은 명령이 바꿔도 알리지 못합니다.",
        )
    }

    /// 띄울 파일 앞에 붙이는 인자 — 명령마다 새로 만든다(그 사이 생긴 비밀 자리도 덮게).
    /// `offline` 이면 네트워크를 끊는다.
    pub fn args(&self, cwd: &str, offline: bool) -> std::io::Result<Vec<String>> {
        self.seen.look_again(&self.spec.home, &self.spec.root);
        // 연결한 폴더가 그 사이 비밀 자리가 되었으면 까닭을 말한다 — 덮기만 하면 빈 폴더로 보인다.
        if let Some(why) = self.seen.once_secret(&self.spec) {
            return Err(std::io::Error::other(why));
        }
        let args = if offline { offline_args } else { bwrap_args };
        let mut out = args(&self.spec, &self.seen, cwd)?;
        out.extend(self.die.iter().cloned());
        Ok(out)
    }
}

// 인자 시험은 macOS 에서도 돈다. 커널 시험은 `tests/linux_sandbox.rs` 가 bwrap 이 도는 Linux 에서 한다.
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{Bwrap, LinuxSandboxSpec, Record, Seen, bwrap_args, confines};
    use crate::git_trust::GitPaths;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const FILES: [&str; 7] = [
        ".ssh/id_ed25519",
        ".aws/credentials",
        ".openmake/config.json",
        ".openmake/online/llm/.env",
        ".openmake/bin/omk",
        "Documents/private.txt",
        "Documents/repo/.git/config",
    ];

    fn see(spec: &LinuxSandboxSpec) -> Seen {
        Seen::see(spec, &mut Record::load(&spec.home).unwrap())
    }

    struct Lab(LinuxSandboxSpec);
    impl Lab {
        /// `tag` 가 같아도 폴더는 따로다 — 함께 도는 시험이 끝나며 남의 것을 지우지 않게.
        fn new(tag: &str) -> Lab {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let name = format!("omk-bwrap-{tag}-{}-{n}", std::process::id());
            let raw = std::env::temp_dir().join(name);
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
            bwrap_args(&spec, &see(&spec), root).unwrap()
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

    /// 네트워크를 끊는 인자는 `--` 앞에 있어야 bwrap 의 것이다. 보통의 명령은 붙지 않는다.
    #[test]
    fn offline_args_unshare_the_network() {
        let l = Lab::new("offline");
        let b = Bwrap {
            bin: "bwrap".into(),
            spec: l.0.clone(),
            seen: see(&l.0),
            die: Vec::new(),
        };
        let plain = b.args(&l.0.root, false).unwrap();
        assert_eq!(plain, bwrap_args(&l.0, &b.seen, &l.0.root).unwrap());
        assert!(!plain.iter().any(|a| a == "--unshare-net"), "{plain:?}");
        let offline = b.args(&l.0.root, true).unwrap();
        assert!(
            first(&offline, "--unshare-net") < first(&offline, "--"),
            "{offline:?}"
        );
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

    /// 연결할 때 푼 경로라도 길이 링크로 바뀌었으면 붙이지 않는다.
    #[test]
    fn a_path_that_became_a_link_is_not_opened() {
        let l = Lab::new("moved");
        let dir = l.at("Documents/gits/x");
        fs::create_dir_all(&dir).unwrap();
        let root = l.0.root.clone();
        let args = |l: &Lab| l.args(&root, vec![git(dir.clone())]);
        assert_eq!(mounts(&args(&l), &dir), ["--bind"]);
        fs::rename(l.at("Documents/gits"), l.at("Documents/g2")).unwrap();
        std::os::unix::fs::symlink("g2", l.at("Documents/gits")).unwrap();
        assert!(mounts(&args(&l), &dir).is_empty());
        // 캐시는 거절한다.
        let cache = &l.0.cache;
        fs::rename(cache, l.at("k")).unwrap();
        std::os::unix::fs::symlink(l.at("k"), cache).unwrap();
        let why = bwrap_args(&l.0, &Seen::default(), &root)
            .unwrap_err()
            .to_string();
        assert!(why.contains("바뀌었습니다"), "{why}");
    }

    /// 연결할 때 없던 이름과, 있다가 링크로 바뀐 이름은 붙이지 않고 바뀌었다고 알린다. 처음부터 링크였으면 가리키는 곳을 덮는다.
    #[test]
    fn a_name_that_appeared_later_is_not_opened() {
        let l = Lab::new("later");
        let git = format!("{}/.git", l.0.root);
        let dir = l.at("Documents/repo/d");
        fs::create_dir(&dir).unwrap();
        let link = |n: &str| std::os::unix::fs::symlink(&dir, format!("{git}/{n}")).unwrap();
        let args = |seen: &Seen| bwrap_args(&l.0, seen, &l.0.root).unwrap();
        let names = see(&l.0);
        assert_eq!(names.changed(), None);
        link("commondir");
        assert!(names.changed().unwrap().contains("commondir"));
        assert!(mounts(&args(&names), &dir).is_empty());
        fs::remove_file(format!("{git}/commondir")).unwrap();
        fs::remove_dir(format!("{git}/hooks")).unwrap();
        link("hooks");
        assert!(names.changed().unwrap().contains("hooks"));
        assert!(mounts(&args(&names), &dir).is_empty());
        let names = see(&l.0);
        assert_eq!(names.changed(), None);
        assert_eq!(mounts(&args(&names), &dir), ["--ro-bind"]);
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
        let args = super::server_args(&l.0, &Seen::default(), &open, "/", false);
        std::fs::write(l.at(".netrc"), "x").unwrap();
        let received = super::server_args(&l.0, &Seen::default(), &open, "/", true);
        let hidden = ["--ro-bind", "/dev/null", &l.at(".netrc")].map(str::to_owned);
        let has = |args: &[String]| args.windows(3).any(|w| w == hidden);
        assert_eq!((has(&args), has(&received)), (false, true));
        let docs = l.at("Documents");
        // 마지막 것은 홈을 연 뒤에 연결 폴더의 상위로 고정한 것이다.
        assert_eq!(mounts(&args, &docs), ["tmpfs", "--bind", "--bind"]);
        assert_eq!(mounts(&args, &l.at(".ssh")), ["tmpfs"]);
        assert!(first(&args, &l.0.home) < first(&args, &l.at(".ssh")));
        assert_eq!(mounts(&args, "/tmp"), ["tmpfs"]);
        assert!(args.contains(&"--unshare-pid".to_owned()));
        // 다시 연 폴더는 잠그지 않는다.
        let locked = |p: &str| args.windows(2).any(|w| w[0] == "--remount-ro" && w[1] == p);
        assert_eq!((locked(&docs), locked(&l.at(".ssh"))), (false, true));
    }

    /// 전에 가둔 적이 있는 PC 에서 무엇으로도 뜨지 않으면, 가두지 않고 돌리지 않고 거절한다.
    #[test]
    fn a_pc_that_confined_before_is_not_taken_for_one_that_cannot() {
        let l = Lab::new("worn");
        let sh = |code: &str| vec!["-c".to_owned(), code.to_owned()];
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let tried = |full: &str, bare: &str, how: &str| {
            let mut record = Record::load(&l.0.home).unwrap();
            let full = (full != "late").then(|| Ok(sh(full)));
            let all = confines("/bin/sh", full, sh(bare), &mut record, how);
            let r = rt.block_on(all);
            record.save();
            r
        };
        assert_eq!(tried("late", "exit 1", "exec"), Ok(false));
        assert_eq!(tried("exit 1", "exit 1", "exec"), Ok(false));
        assert!(
            tried("exit 1", "exit 0", "exec")
                .unwrap_err()
                .why
                .contains("이 폴더")
        );
        let why = tried("exit 1", "echo no >&2; exit 1", "exec").unwrap_err();
        assert!(!why.late);
        let why = why.why;
        assert!(why.contains("(no)") && why.contains("다시 켠 뒤"), "{why}");
        assert!(why.contains("~/.openmake/linux-sandbox.json"), "{why}");
        // 시간이 모자랐으면 정한 것으로 치지 않는다.
        assert!(tried("late", "exit 1", "exec").unwrap_err().late);
        assert!(tried("late", "exit 0", "exec").unwrap_err().late);
        assert_eq!(tried("exit 1", "exit 1", "server"), Ok(false));
        assert_eq!(tried("exit 0", "exit 1", "server"), Ok(true));
        assert!(tried("exit 1", "exit 1", "server").is_err());
        // 글에 적은 대로 `worked` 를 지우면 풀리고, 가리키던 곳은 남는다.
        let file = l.at(".openmake/linux-sandbox.json");
        let mut v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        v["places"] = serde_json::json!({".ssh": ["/gone"]});
        v.as_object_mut().unwrap().remove("worked");
        fs::write(&file, v.to_string()).unwrap();
        assert_eq!(tried("exit 1", "exit 1", "exec"), Ok(false));
        assert!(fs::read_to_string(&file).unwrap().contains("/gone"));
    }

    /// 기록이 있는데 다 읽지 못하면 잊은 채 이어 가지 않고 거절한다. 읽지 못한 파일은 덮어쓰지 않는다.
    #[test]
    fn an_unreadable_record_is_not_forgotten() {
        use std::os::unix::fs::PermissionsExt;
        let l = Lab::new("record");
        let file = l.at(".openmake/linux-sandbox.json");
        fs::create_dir_all(l.at("dots/ssh")).unwrap();
        fs::remove_dir_all(l.at(".ssh")).unwrap();
        std::os::unix::fs::symlink("dots/ssh", l.at(".ssh")).unwrap();
        let big = format!("{{\"places\":{{\".ssh\":[\"/{}\"]}}}}", "x".repeat(1 << 18));
        for bad in [
            "",
            "{",
            "[1]",
            r#"{"places":{".ssh":[1]}}"#,
            r#"{"worked":3}"#,
            &big,
        ] {
            let _ = fs::remove_file(&file);
            let mut held = Record::load(&l.0.home).unwrap();
            held.mark("exec", "/bin/sh");
            fs::write(&file, bad).unwrap();
            let why = Record::load(&l.0.home).unwrap_err();
            assert!(why.contains("~/.openmake/linux-sandbox.json"), "{why}");
            held.save();
            assert_eq!(fs::read_to_string(&file).unwrap(), bad);
        }
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(Record::load(&l.0.home).is_err());
        fs::remove_dir(&file).unwrap();
        let mut r = Record::load(&l.0.home).unwrap();
        Seen::see(&l.0, &mut r);
        r.save();
        let now: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        let want = serde_json::json!({".ssh": [l.at("dots/ssh")]});
        assert_eq!(now["places"], want);
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // 전에 비밀이던 폴더를 연결하면 빈 폴더로 보이는 대신 까닭을 알린다.
        fs::remove_file(l.at(".ssh")).unwrap();
        let old = LinuxSandboxSpec {
            root: l.at("dots/ssh"),
            protect: Vec::new(),
            ..l.0.clone()
        };
        assert!(see(&old).once_secret(&old).unwrap().contains("~/.ssh"));
        assert_eq!(see(&l.0).once_secret(&l.0), None);
    }

    /// 도구 전용 자격 폴더 안의 링크가 가리키는 곳은 따로 적고, 링크가 없어져도 기억한다.
    #[test]
    fn links_inside_tool_credential_folders_are_remembered_apart() {
        let l = Lab::new("tool-links");
        fs::create_dir_all(l.at(".config/gh")).unwrap();
        fs::create_dir_all(l.at("dots")).unwrap();
        fs::write(l.at("dots/hosts"), "").unwrap();
        let link = l.at(".config/gh/hosts.yml");
        std::os::unix::fs::symlink(l.at("dots/hosts"), &link).unwrap();
        for _ in 0..2 {
            let mut r = Record::load(&l.0.home).unwrap();
            let seen = Seen::see(&l.0, &mut r);
            r.save();
            let has = |tool| seen.linked(tool, &l.0.root).contains(&l.at("dots/hosts"));
            assert_eq!((has(true), has(false)), (true, false));
            let once = super::once(&l.0.home, &l.0.root).unwrap();
            assert!(once.secrets.contains(&l.at("dots/hosts")));
            let _ = fs::remove_file(&link);
        }
    }

    /// 비밀 폴더 안의 링크가 많아도 비밀 자리마다 기억하는 것은 줄지 않는다.
    #[test]
    fn links_inside_do_not_use_up_the_other_places() {
        let l = Lab::new("many");
        let mut r = Record::load(&l.0.home).unwrap();
        let far = "x".repeat(200);
        fs::create_dir_all(l.at(&format!("dots/{far}/{far}/{far}"))).unwrap();
        for i in 0..400 {
            let to = l.at(&format!("dots/{far}/{far}/{far}/f{i}"));
            fs::write(&to, "").unwrap();
            std::os::unix::fs::symlink(&to, l.at(&format!(".ssh/f{i}"))).unwrap();
        }
        let seen = Seen::see(&l.0, &mut r);
        assert_eq!(seen.linked(false, &l.0.root).len(), 400);
        fs::create_dir_all(l.at("dots/aws")).unwrap();
        fs::remove_dir_all(l.at(".aws")).unwrap();
        std::os::unix::fs::symlink(l.at("dots/aws"), l.at(".aws")).unwrap();
        Seen::see(&l.0, &mut r);
        r.save();
        let text = fs::read_to_string(l.at(".openmake/linux-sandbox.json")).unwrap();
        assert!(text.len() <= 1 << 18 && text.contains(&format!("\"{}\"", l.at("dots/aws"))));
        let kept = Record::load(&l.0.home).unwrap();
        assert!(kept_links(&kept) > 32);
    }

    /// 기록이 넘치면 비밀 자리가 가리키던 곳보다 비밀 폴더 안의 링크부터 버린다.
    #[test]
    fn links_inside_are_dropped_first() {
        let l = Lab::new("first");
        let file = l.at(".openmake/linux-sandbox.json");
        let long = |n: usize| format!("/{n}/{}", "x".repeat(4000));
        let ssh: Vec<String> = (0..30).map(long).collect();
        let text = |pad: usize| {
            let links: Vec<String> = (0..29)
                .map(|n| format!("/f{n}{}", "y".repeat(pad)))
                .collect();
            serde_json::json!({"places": {".ssh": ssh, ".aws": ssh[..15], "links": links}})
                .to_string()
        };
        let pad = ((1 << 18) - text(0).len()) / 29;
        fs::write(&file, text(pad)).unwrap();
        let mut r = Record::load(&l.0.home).unwrap();
        r.mark("exec", "/bin/sh");
        r.save();
        let now: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(now["places"][".ssh"].as_array().unwrap().len(), 30);
        assert!(now["places"]["links"].as_array().unwrap().len() < 29);
        assert!(now["worked"]["exec"].is_string());
    }
    fn kept_links(r: &Record) -> usize {
        serde_json::to_string(&format!("{r:?}"))
            .unwrap()
            .matches("/f")
            .count()
    }

    /// 자리가 아무리 많아도 다음에 읽을 수 있게 적는다 — 오래된 자리와 `worked` 는 남는다.
    #[test]
    fn the_record_stays_readable_however_much_is_added() {
        let l = Lab::new("full");
        let file = l.at(".openmake/linux-sandbox.json");
        let long = |n: usize| format!("/{n}/{}", "x".repeat(4080));
        let subs = [".ssh", ".aws", ".kube", ".gnupg"];
        let mut places = serde_json::Map::new();
        for sub in subs {
            let list: Vec<String> = (0..16).map(long).collect();
            places.insert(sub.to_owned(), list.into());
        }
        let v = serde_json::json!({"places": places, "worked": {"exec": "was"}});
        fs::write(&file, v.to_string()).unwrap();
        let mut mine = Record::load(&l.0.home).unwrap();
        mine.mark("server", "/bin/sh");
        for sub in subs {
            let deep = l.at(&format!("deep-{}", &sub[1..]));
            fs::create_dir_all(&deep).unwrap();
            let _ = fs::remove_dir_all(l.at(sub));
            std::os::unix::fs::symlink(&deep, l.at(sub)).unwrap();
        }
        Seen::see(&l.0, &mut mine);
        mine.save();
        assert!(fs::metadata(&file).unwrap().len() <= 1 << 18);
        let now = Record::load(&l.0.home).unwrap();
        assert!(now.worked("server", "/bin/sh"));
        let text = fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("\"was\"") && text.contains(&long(0)),
            "잊었다"
        );
    }

    /// 이름에 `/` 가 있는 서브모듈도 모두 지킨다.
    #[test]
    fn modules_with_a_slash_in_the_name_are_all_kept() {
        let l = Lab::new("below");
        let git = l.at("Documents/repo/.git");
        let real = format!("{git}/modules/libs/foo");
        for d in ["objects/ab", "modules/in/ner"] {
            fs::create_dir_all(format!("{real}/{d}")).unwrap();
        }
        for d in [real.clone(), format!("{real}/modules/in/ner")] {
            fs::write(format!("{d}/HEAD"), "").unwrap();
            fs::write(format!("{d}/config"), "").unwrap();
        }
        let kept = || {
            let args = bwrap_args(&l.0, &see(&l.0), &l.0.root).unwrap();
            let has = |p: &str| args.iter().any(|a| *a == format!("{real}/{p}config"));
            has("") && has("modules/in/ner/")
        };
        assert!(kept());
        fs::write(format!("{git}/modules/libs/HEAD"), "").unwrap();
        fs::write(format!("{git}/modules/libs/foo/modules/in/HEAD"), "").unwrap();
        assert!(kept());
        // `gitdir` 이 생기면 알린다.
        let seen = see(&l.0);
        assert_eq!(seen.changed(), None);
        fs::write(format!("{real}/gitdir"), "/x/.git").unwrap();
        assert!(seen.changed().unwrap().contains("libs/foo/gitdir"));
    }

    /// 이름이 git 의 폴더와 같은 서브모듈도 찾는다 — 보통 저장소의 `logs/HEAD` 를 git 디렉터리로 보지는 않는다.
    #[test]
    fn a_module_named_like_a_git_folder_is_kept() {
        let l = Lab::new("named");
        let git = l.at("Documents/repo/.git");
        let names = [
            "modules",
            "worktrees",
            "logs",
            "info",
            "lfs",
            "objects",
            "refs",
            "branches",
        ];
        let up = format!("{git}/modules/terraform");
        for n in names {
            for d in ["objects/ab", "refs", "hooks", "logs", "worktrees/t"] {
                fs::create_dir_all(format!("{up}/{n}/{d}")).unwrap();
            }
            for f in ["HEAD", "config", "logs/HEAD", "logs/config"] {
                fs::write(format!("{up}/{n}/{f}"), "").unwrap();
            }
        }
        for planted in [false, true] {
            if planted {
                fs::write(format!("{up}/HEAD"), "").unwrap();
            }
            let seen = see(&l.0);
            let args = bwrap_args(&l.0, &seen, &l.0.root).unwrap();
            for n in names {
                let config = format!("{up}/{n}/config");
                assert!(args.contains(&config), "{planted} {n}");
                let log = format!("{up}/{n}/logs/config");
                assert!(!args.contains(&log), "{planted} {n}");
            }
            assert!(!seen.cut);
        }
    }

    /// 연결 폴더 자신이 worktree 일 때 그 `.git` 파일이 바뀌면 알린다.
    #[test]
    fn the_own_git_file_of_a_connected_worktree_is_watched() {
        let l = Lab::new("own-git");
        let git = l.at("Documents/repo/.git");
        let root = l.at("work/tree");
        let own = format!("{git}/worktrees/tree");
        fs::create_dir_all(&own).unwrap();
        fs::create_dir_all(&root).unwrap();
        // 같은 자리를 가리키는 옛 worktree 의 기록이 남아 있어도 같다.
        for d in [own.clone(), format!("{git}/worktrees/old")] {
            fs::create_dir_all(&d).unwrap();
            fs::write(format!("{d}/gitdir"), format!("{root}/.git\n")).unwrap();
        }
        fs::write(format!("{root}/.git"), format!("gitdir: {own}\n")).unwrap();
        for link in [false, true] {
            if link {
                fs::remove_file(format!("{root}/.git")).unwrap();
                std::os::unix::fs::symlink(&own, format!("{root}/.git")).unwrap();
            }
            let spec = LinuxSandboxSpec {
                root: root.clone(),
                protect: vec![GitPaths {
                    git_dir: own.clone(),
                    common_dir: git.clone(),
                }],
                ..l.0.clone()
            };
            let seen = see(&spec);
            assert_eq!(seen.changed(), None);
            let _ = fs::remove_file(format!("{root}/.git"));
            fs::create_dir(format!("{root}/.git")).unwrap();
            assert!(seen.changed().unwrap().contains("work/tree/.git"), "{link}");
            fs::remove_dir(format!("{root}/.git")).unwrap();
            fs::write(format!("{root}/.git"), "x").unwrap();
        }
    }

    /// 이름에 넣은 제어 문자나 방향을 바꾸는 글자가 알리는 글에 나오지 않는다.
    #[test]
    fn names_in_the_text_cannot_disguise_it() {
        let mut l = Lab::new("text");
        let git = l.at("Documents/a\u{202e}b\u{1b}[2J\nc\u{200b}/.git");
        fs::create_dir_all(&git).unwrap();
        l.0.protect = vec![self::git(git.clone())];
        let seen = see(&l.0);
        fs::write(format!("{git}/commondir"), "").unwrap();
        for why in [
            seen.changed().unwrap(),
            super::blocked(&git),
            super::worn_out(&git),
        ] {
            assert!(why.contains("ab [2J c/.git"), "{why:?}");
            assert!(why.contains("뒤에 띄워 둔 명령"), "{why:?}");
            assert!(
                !why.chars().any(|c| c.is_control() || c == '\u{202e}'),
                "{why:?}"
            );
        }
    }

    /// 서브모듈·worktree 가 많으면 앞의 것만 보고 그렇다고 알린다.
    #[test]
    fn too_many_checkouts_are_told() {
        let l = Lab::new("many");
        let make = |n: usize| {
            let d = l.at(&format!("Documents/repo/.git/modules/a/m{n:03}"));
            fs::create_dir_all(&d).unwrap();
            fs::write(format!("{d}/HEAD"), "").unwrap();
            fs::write(format!("{d}/config"), "").unwrap();
        };
        (0..100).for_each(make);
        // 보통 파일이 아닌 것을 읽다 멈추지 않는다.
        let fifo = l.at("Documents/repo/.git/modules/a/m000/gitdir");
        let made = std::process::Command::new("mkfifo").arg(fifo).status();
        assert!(made.unwrap().success());
        assert!(!see(&l.0).cut);
        make(100);
        let seen = see(&l.0);
        assert!(seen.cut);
        let args = bwrap_args(&l.0, &seen, &l.0.root).unwrap();
        assert_eq!(
            args.iter().filter(|a| a.ends_with("/m099/config")).count(),
            2
        );
    }

    /// 쓰기로 연 폴더 안의 자리는 고정하거나 아예 붙이지 않는다.
    #[test]
    fn places_in_writable_folders_are_pinned_or_not_mounted() {
        let mut l = Lab::new("swap");
        l.0.cache = l.at("Documents/repo/cache/k");
        fs::create_dir_all(l.at("Documents/repo/cache/k/tmp")).unwrap();
        fs::create_dir_all(l.at("Documents/repo/.git/worktrees")).unwrap();
        let args = bwrap_args(&l.0, &see(&l.0), &l.0.root).unwrap();
        let tmp = l.at("Documents/repo/cache/k-tmp");
        let has = |want: [&str; 3]| args.windows(3).any(|w| w == want);
        assert!(has(["--bind", &tmp, "/tmp"]) && has(["--bind", &tmp, &tmp]));
        assert!(!args.contains(&l.at("Documents/repo/.git/worktrees")));
    }
}
