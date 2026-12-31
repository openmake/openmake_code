//! exec OS 샌드박스(macOS sandbox-exec) 프로파일 텍스트 — TS `sandbox.ts` `sandboxProfileText` 와
//! `constants.ts` 의 `sbq`·`sbSub` 이식. 파일 쓰기·git 디렉터리 탐지는 하지 않는다.
//!
//! 정책: 기본 allow → 쓰기는 폴더·임시 이름·전용 캐시로 제한, 비밀 경로는 읽기 차단.
//! SBPL 은 last-match-wins 라 deny 뒤에 allow 를 두어야 예외가 성립하고, 줄 순서가 곧 보안이다.

use crate::constants::{
    CACHE_SUBPATHS, GIT_CONFIG_READ_MAX, HOME_PRIVACY_SUBPATHS, OUTSIDE_AGENT_DENY, OWN_DIR,
    OWN_READ_SUBPATHS, SECRET_SUBPATHS, TOOL_ANCESTOR_MAX, TOOL_ANCESTOR_READ_NAMES,
    TOOL_HOME_READ_SUBPATHS, TOOL_READ_EXTRA_MAX, TOOL_SECRET_SUBPATHS, USER_TMP_WRITE_REGEX,
};
use crate::exec_cache;
use crate::git_trust::GitPaths;
// macOS(`sandbox-exec`) 전용이라 빌드 OS 와 상관없이 POSIX 경로다.
use crate::node_path::posix as node_path;

/// SBPL 문자열 리터럴 escape — 경로 속 `\`·`"` 로 프로파일 문법을 깨지 못하게 한다.
pub fn sbq(p: &str) -> String {
    format!("\"{}\"", p.replace('\\', "\\\\").replace('"', "\\\""))
}

/// 홈 하위 경로 목록을 SBPL subpath 절로.
pub fn sb_sub(base: &str, list: &[&str]) -> String {
    list.iter()
        .map(|d| format!("(subpath {})", sbq(&node_path::join(&[base, d]))))
        .collect::<Vec<_>>()
        .join(" ")
}

fn subs(list: &[String]) -> String {
    list.iter()
        .map(|p| format!("(subpath {})", sbq(p)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// SBPL literal 용 정규화 — `path.join` 결과에서 끝 구분자를 뗀다(TS `literalPath`).
fn literal_path(p: &str) -> String {
    let j = node_path::join(&[p]);
    let t = j.trim_end_matches('/');
    if t.is_empty() {
        "/".to_owned()
    } else {
        t.to_owned()
    }
}

/// 도구 프로파일 홈 읽기의 연결 때 입력(설계 2026-11-16 D-15·D-18·D-19·§8) — 모두 FS 를 보는 층이 realpath 로 넘긴다.
/// 가드·중복 제거·상한은 [`build_sandbox_profile_with`] 가 건다(같은 값으로 [`tool_read_scope`] 도 만든다).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolRead {
    /// 믿는 git 의 작업 트리 최상위 — 가드를 통과하고 root 와 다를 때만 다시 연다(두 프로파일).
    pub top: Option<String>,
    /// 추가 subpath — env 로 옮긴 mise 위치, 허용 항목 심링크의 realpath 순서.
    pub extra: Vec<String>,
    /// git 설정이 가리키는 파일(literal).
    pub literals: Vec<String>,
    /// 닫는 자리가 링크일 때 가리키는 곳(두 프로파일) — 커널은 링크를 다 푼 경로로 견주므로 링크 이름과 함께 적는다.
    pub links: SecretLinks,
}

/// 닫는 자리가 가리키는 곳 — 링크가 아닌 것은 싣지 않는다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretLinks {
    /// `~/.openmake`.
    pub own: Option<String>,
    /// [`SECRET_SUBPATHS`].
    pub secrets: Vec<String>,
    /// [`TOOL_SECRET_SUBPATHS`].
    pub tool_secrets: Vec<String>,
    /// 닫는 자리에서 가리키는 곳까지 거치는 링크들의 자리(닫는 자리 자신은 뺀다) — 읽기는 그대로 두고 바꾸지 못하게 한다.
    pub ways: Vec<String>,
    /// [`TOOL_SECRET_SUBPATHS`] 의 것 — 승인된 명령은 그 파일을 쓰므로 도구 프로파일에서만 지킨다.
    pub tool_ways: Vec<String>,
    /// 훑는 한계를 넘어 지키지 못하는 것이 있으면 사용자에게 알릴 글.
    pub missed: Option<String>,
}

impl SecretLinks {
    fn own_at(&self, home: &str) -> String {
        self.own
            .clone()
            .unwrap_or_else(|| node_path::join(&[home, OWN_DIR]))
    }
}

/// 홈의 닫는 자리들과 그 링크가 가리키는 곳을 한 묶음으로.
fn shut(home: &str, list: &[&str], links: &[String]) -> Vec<String> {
    let mut all: Vec<String> = list.iter().map(|d| node_path::join(&[home, d])).collect();
    all.extend(links.iter().cloned());
    all
}

/// 쓸 수 있는 폴더(`roots`) 안에서 닫힌 자리까지 가는 폴더(그 폴더 자신은 뺀다) — 앞의 자리부터, 자리마다 가까운 것부터, 겹치는 것은 한 번.
fn steps_inside(roots: &[&str], closed: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for root in roots {
        for p in closed {
            let mut d = node_path::dirname(&literal_path(p));
            while within(&d, root) && !within(root, &d) {
                out.push(d.clone());
                d = node_path::dirname(&d);
            }
        }
    }
    dedupe(out.into_iter())
}

/// `p` 가 든 사용자 임시 폴더(`/private/var/folders/…/…/T`).
fn user_tmp(p: &str) -> Option<&str> {
    let rest = p.strip_prefix("/private/var/folders/")?;
    let end: usize = rest.splitn(3, '/').take(2).map(|s| s.len() + 1).sum();
    let tail = rest.get(end..)?;
    let inside = tail.strip_prefix('T')?;
    inside
        .starts_with('/')
        .then(|| &p[..p.len() - inside.len()])
}

/// 도구 프로파일이 홈에서 읽기를 여는 범위 — 프로파일을 만들 때 쓴 값 그대로(설계 D-22·§9 N2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadScope {
    pub home: String,
    /// subpath 들(허용 목록·조상 이름·추가·root·git dir·common dir·top).
    pub allow: Vec<String>,
    pub literals: Vec<String>,
    /// 닫는 자리의 링크가 가리키는 곳 — 홈 밖이어도 닿지 않는다.
    pub closed: Vec<String>,
}

pub(crate) fn within(p: &str, dir: &str) -> bool {
    let (p, dir) = (literal_path(p), literal_path(dir));
    p == dir || dir == "/" || p.strip_prefix(&dir).is_some_and(|r| r.starts_with('/'))
}

/// 가드(설계 §8 M1·§9 N3) — top·env 위치·심링크 realpath·git 설정 literal 이 같이 쓴다. 참이면 쓴다.
/// 버리는 것: ① 홈의 엄격한 하위가 아님(top 은 홈 밖이면 통과, 홈 자신·조상이면 버림) ② 개인 폴더 항목 자신이거나 그 조상
/// ③ 개인 폴더 항목 안(top 은 예외 — 사용자가 고른 폴더의 레포).
pub fn read_guard(home: &str, p: &str, top: bool) -> bool {
    let items: Vec<String> = HOME_PRIVACY_SUBPATHS
        .iter()
        .map(|d| node_path::join(&[home, d]))
        .collect();
    if top {
        return !within(home, p) && !items.iter().any(|i| within(i, p));
    }
    if within(home, p) || !within(p, home) {
        return false;
    }
    !items.iter().any(|i| within(i, p) || within(p, i))
}

/// 홈 밖에서 샌드박스 자식이 쓸 수 있는 임시 자리 — 프로파일이 쓰기를 여는 두 곳과 그 `/tmp`·`/var/folders` 표기.
const TMP_WRITE_DIRS: &[&str] = &[
    "/private/tmp",
    "/private/var/folders",
    "/tmp",
    "/var/folders",
];

/// 연결 때 층이 이 심링크(사슬의 hop 하나)를 따라가도 되는가(설계 D-15 보완·보완 2, 코드 검증 R1 A1·R2 A1-R2) — 심링크의 자리가
/// 샌드박스 자식이 쓸 수 있는 자리 안이면 거짓이다(자식이 그 고리를 홈의 다른 폴더를 가리키게 바꿔 다음 연결의 읽기를 넓히는 길).
/// 연결 폴더·쓰기 허용된 git dir·common dir(`git_dirs`)은 늘 보고, 홈 안이면 홈의 `CACHE_SUBPATHS` 를, 홈 밖이면 임시 자리를
/// 더 본다(홈이 임시 폴더 아래인 테스트에서도 같은 판정).
pub fn link_followable(home: &str, root: &str, git_dirs: &[String], p: &str) -> bool {
    let places: Vec<String> = if within(p, home) {
        CACHE_SUBPATHS
            .iter()
            .map(|d| node_path::join(&[home, d]))
            .collect()
    } else {
        TMP_WRITE_DIRS.iter().map(|d| (*d).to_owned()).collect()
    };
    !within(p, root)
        && !git_dirs.iter().any(|g| within(p, g))
        && !places.iter().any(|d| within(p, d))
}

/// 도구 프로파일 읽기 범위 안인가(설계 D-22·§9 N2) — 홈 밖은 닿는다. 홈 안은 허용 subpath·literal 안이어야 하고 비밀 목록 밖이어야 한다.
/// `closed` 안은 홈 밖이어도 닿지 않는다.
pub fn reachable(scope: &ReadScope, p: &str) -> bool {
    if scope.closed.iter().any(|c| within(p, c)) {
        return false;
    }
    let home = scope.home.as_str();
    if !within(p, home) {
        return true;
    }
    let secret = SECRET_SUBPATHS
        .iter()
        .chain(TOOL_SECRET_SUBPATHS)
        .any(|s| within(p, &node_path::join(&[home, s])));
    !secret
        && (scope.allow.iter().any(|a| within(p, a))
            || scope
                .literals
                .iter()
                .any(|l| literal_path(l) == literal_path(p)))
}

/// 연결 폴더와 홈 사이 조상(홈의 엄격한 하위·root 의 엄격한 상위, root 에 가까운 것부터 상한까지)의 조상 이름 경로(설계 §8 M2).
fn ancestor_reads(root: &str, home: &str) -> Vec<String> {
    if within(home, root) || !within(root, home) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut d = node_path::dirname(root);
    let mut n = 0;
    while !within(home, &d) && n < TOOL_ANCESTOR_MAX {
        out.extend(
            TOOL_ANCESTOR_READ_NAMES
                .iter()
                .map(|name| node_path::join(&[&d, name])),
        );
        n += 1;
        d = node_path::dirname(&d);
    }
    out
}

fn dedupe(list: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for x in list {
        if !out.contains(&x) {
            out.push(x);
        }
    }
    out
}

/// 가드·중복 제거·상한을 건 추가 subpath 와 literal — literal 은 `GIT_CONFIG_READ_MAX`, 둘을 합쳐 `TOOL_READ_EXTRA_MAX`(앞에서부터).
fn guarded_extra(home: &str, read: &ToolRead) -> (Vec<String>, Vec<String>) {
    let keep = |v: &[String]| -> Vec<String> {
        dedupe(v.iter().filter(|p| read_guard(home, p, false)).cloned())
    };
    let mut extra = keep(&read.extra);
    extra.truncate(TOOL_READ_EXTRA_MAX);
    let mut lits = keep(&read.literals);
    lits.truncate(GIT_CONFIG_READ_MAX.min(TOOL_READ_EXTRA_MAX - extra.len()));
    (extra, lits)
}

/// D-19 다시 여는 subpath — root, 믿는 git dir, 따로인 common dir, 가드를 통과하고 root 와 다른 top(받은 표기 그대로).
fn reopen(root: &str, git: Option<&GitPaths>, home: &str, top: Option<&str>) -> Vec<String> {
    let mut out = vec![root.to_owned()];
    if let Some(g) = git {
        out.push(g.git_dir.clone());
        if literal_path(common_of(g)) != literal_path(&g.git_dir) {
            out.push(common_of(g).to_owned());
        }
    }
    if let Some(t) =
        top.filter(|t| read_guard(home, t, true) && literal_path(t) != literal_path(root))
    {
        out.push(t.to_owned());
    }
    out
}

/// 함께 쓰는 git 디렉터리 — 따로 없으면 git 디렉터리다.
pub(crate) fn common_of(g: &GitPaths) -> &str {
    if g.common_dir.is_empty() {
        g.git_dir.as_str()
    } else {
        g.common_dir.as_str()
    }
}

/// D-15 허용 줄의 subpath(허용 목록·조상 이름·추가)와 literal.
fn tool_allow(root: &str, home: &str, read: &ToolRead) -> (Vec<String>, Vec<String>) {
    let (extra, lits) = guarded_extra(home, read);
    let mut subs: Vec<String> = TOOL_HOME_READ_SUBPATHS
        .iter()
        .map(|d| node_path::join(&[home, d]))
        .collect();
    subs.extend(ancestor_reads(root, home));
    subs.extend(extra);
    (subs, lits)
}

/// 도구 프로파일이 읽기를 여는 범위 — 프로파일 텍스트와 같은 계산(설계 D-22 실행 전 훑기가 쓴다).
pub fn tool_read_scope(
    root: &str,
    git: Option<&GitPaths>,
    home: &str,
    read: &ToolRead,
) -> ReadScope {
    let git = git.filter(|g| !g.git_dir.is_empty());
    let (mut allow, literals) = tool_allow(root, home, read);
    allow.extend(reopen(root, git, home, read.top.as_deref()));
    let links = &read.links;
    ReadScope {
        home: home.to_owned(),
        allow,
        literals,
        closed: [links.secrets.as_slice(), &links.tool_secrets].concat(),
    }
}

/// `~/.openmake` 의 읽기를 닫는 줄 — 여는 자리([`OWN_READ_SUBPATHS`]·`open`)를 뺀 나머지. 그 자리들까지 가는 폴더는 메타데이터만 연다
/// (`realpath` 가 길목마다 lstat 한다). 연결 폴더 재허용 줄의 **뒤**에 두어 홈을 연결해도 닫힌 채고, 쓰기도 함께 닫는다. 연결 폴더가 이 안이면
/// (설치본을 연결) 앞에 두어 그 폴더는 열리고, 쓰기는 첫 쓰기 금지 줄이 이미 닫아 둔 채다. `own` 은 `~/.openmake`, 링크면 가리키는 곳이다.
fn own_read_lines(own: &str, root: &str, open: &[String]) -> [String; 2] {
    let write = if within(root, own) {
        ""
    } else {
        " file-write*"
    };
    let mut kept: Vec<String> = OWN_READ_SUBPATHS
        .iter()
        .map(|d| node_path::join(&[own, d]))
        .collect();
    kept.extend(open.iter().cloned());
    let mut steps = vec![own.to_owned()];
    for p in std::iter::once(root).chain(open.iter().map(String::as_str)) {
        let mut d = node_path::dirname(p);
        while within(&d, own) && d != own {
            steps.push(d.clone());
            d = node_path::dirname(&d);
        }
    }
    let steps = dedupe(steps.into_iter())
        .iter()
        .map(|d| format!("(literal {})", sbq(d)))
        .collect::<Vec<_>>()
        .join(" ");
    [
        format!(
            "(deny file-read*{write} (require-all (subpath {}) (require-not (require-any {}))))",
            sbq(own),
            subs(&kept)
        ),
        format!("(allow file-read-metadata {steps})"),
    ]
}

/// 홈 읽기 입력 없이, 전용 캐시는 기본 자리로 만든 프로파일 텍스트 — [`build_sandbox_profile_with`] 에 빈 [`ToolRead`].
/// 테스트 전용(제품은 `sandbox::sandbox_profiles` 를 거쳐 [`build_sandbox_profile_with`] 를 쓴다).
pub fn build_sandbox_profile(
    root: &str,
    git: Option<&GitPaths>,
    protect: &[GitPaths],
    home: &str,
    tool: bool,
) -> String {
    let cache = exec_cache::dir(&exec_cache::base(home, None), root);
    let read = ToolRead::default();
    build_sandbox_profile_with(root, git, protect, home, tool, &read, &cache)
}

/// 프로파일 텍스트. `home` 은 호출 쪽이 realpath 로 넘긴다. 빈 `git_dir` 은 TS(빈 문자열은 거짓)처럼 없음으로 본다.
/// `tool`: 확인 없이 뜨는 자식용 **도구 프로파일** — exec 프로파일에서 전용 캐시 쓰기를 뺀 줄 + 홈 읽기 허용 목록(D-15, 나머지 홈은
/// 메타데이터만) + 자격 파일 읽기 금지(`TOOL_SECRET_SUBPATHS`, 설계 D-7) + 비밀의 메타데이터 금지(D-17) + `(deny network*)`(설계 D-1).
/// 두 프로파일 모두 개인 폴더 내용 읽기를 막고(D-16) 연결 폴더·git 디렉터리·top 은 다시 연다(D-19). 읽기 규칙은 `file-read*`
/// 로만, 구체 연산은 `file-read-metadata` 만 쓴다(구체 연산이 묶음 연산을 순서와 무관하게 이긴다, 설계 §2.3).
/// `git`(믿는 git 디렉터리)은 **쓰기 허용** — 받은 표기 그대로. linked worktree(common dir 가 따로)는 common dir 쓰기도 연다.
/// `protect` 는 끝 금지 줄을 걸 git 디렉터리들(하나에 한 줄) — 보통 `[git]` 이고, 믿지 않아도 연결 폴더의 `.git` 디렉터리와 폴더
/// 안을 가리키는 gitfile·심링크의 대상은 지킨다(리뷰 F2·N2, `git_trust::protected_git_dirs`).
/// 금지 줄은 `path.join` 정규화 결과를 쓴다(TS 와 같다).
/// `cache`: 이 폴더의 전용 캐시(`exec_cache`) — exec 만 쓴다. 홈의 캐시에는 쓰기를 하나도 열지 않는다.
/// `file-write-unlink` 금지: 연결 폴더·전용 캐시 **자신**의 이름을 바꾸거나 지우지 못하게 한다. 비켜 놓고 그 이름의 심링크를 두면 샌드박스
/// 밖의 코어가 심링크 너머를 폴더로 알았다. 구체 연산이라 순서와 무관하게 묶음 허용을 이긴다 — 폴더 안의 것은 막지 않는다.
/// 비밀 자리는 읽기와 함께 쓰기도 닫고, 연결 폴더 안에서 그 자리(와 지키는 git 디렉터리)까지 가는 폴더도 같은 줄에 두어 이름을
/// 지킨다. 그 폴더들 안에 만들고 쓰는 것은 막지 않는다.
#[allow(clippy::too_many_arguments)]
pub fn build_sandbox_profile_with(
    root: &str,
    git: Option<&GitPaths>,
    protect: &[GitPaths],
    home: &str,
    tool: bool,
    read: &ToolRead,
    cache: &str,
) -> String {
    let cache = [cache.to_owned()];
    let mode = if tool {
        Mode::Tool(&cache)
    } else {
        Mode::Exec(&cache)
    };
    profile(root, git, protect, home, read, mode)
}

/// 네트워크 없이 도는 명령의 프로파일 — exec 프로파일([`build_sandbox_profile_with`])에 네트워크를 막는 줄만 더한다.
pub fn build_offline_profile(
    root: &str,
    git: Option<&GitPaths>,
    protect: &[GitPaths],
    home: &str,
    read: &ToolRead,
    cache: &str,
) -> String {
    let cache = [cache.to_owned()];
    profile(root, git, protect, home, read, Mode::Offline(&cache))
}

/// 상주 서버용 프로파일(`server_sandbox`) — exec 프로파일에서 전용 캐시 대신 `open` 의 읽기·쓰기를 연다. 자격 파일은 `open` 안이어도
/// 읽지도 쓰지도 못한다. `received` 는 남이 준 서버다 — 도구의 자격 파일도 그렇고, 유닉스 소켓으로 밖에서 도는 tmux·docker 에게 시키지
/// 못한다. `read` 는 `top` 과 `links` 만 쓴다.
pub(crate) fn build_server_profile(
    root: &str,
    git: Option<&GitPaths>,
    protect: &[GitPaths],
    home: &str,
    read: &ToolRead,
    open: &[String],
    received: bool,
) -> String {
    let mode = Mode::Server(open, received);
    let mut out = profile(root, git, protect, home, read, mode);
    if received {
        // 이름 풀이는 mDNSResponder 의 소켓을 쓴다.
        out.push_str(&format!(
            "(deny file-read* file-write* {})\n(deny network-outbound (remote unix-socket))\n(allow network-outbound (literal \"/private/var/run/mDNSResponder\"))\n",
            subs(&shut(home, TOOL_SECRET_SUBPATHS, &read.links.tool_secrets))
        ));
    }
    out
}

/// 값은 연결 폴더 말고 더 여는 자리 — exec·도구는 전용 캐시 하나.
#[derive(Clone, Copy)]
enum Mode<'a> {
    Exec(&'a [String]),
    /// 네트워크만 더 끊은 exec.
    Offline(&'a [String]),
    Tool(&'a [String]),
    /// 둘째는 남이 준 서버인가 — 도구의 자격 파일까지 닫는다.
    Server(&'a [String], bool),
}

fn profile(
    root: &str,
    git: Option<&GitPaths>,
    protect: &[GitPaths],
    home: &str,
    read: &ToolRead,
    mode: Mode<'_>,
) -> String {
    let (Mode::Exec(open) | Mode::Offline(open) | Mode::Tool(open) | Mode::Server(open, _)) = mode;
    let tool = matches!(mode, Mode::Tool(_));
    let server = matches!(mode, Mode::Server(..));
    let git = git.filter(|g| !g.git_dir.is_empty());
    let common = git.map(common_of);
    let separate = git
        .zip(common)
        .is_some_and(|(g, c)| literal_path(c) != literal_path(&g.git_dir));
    let mut lines = vec![
        "(version 1)".to_owned(),
        "(allow default)".to_owned(),
        OUTSIDE_AGENT_DENY.to_owned(),
        "(deny file-write*)".to_owned(),
        format!("(allow file-write* (subpath {}))", sbq(root)),
    ];
    // 레포 하위 폴더·linked worktree 를 연결하면 git 디렉터리는 폴더 밖이다 — git(커밋·인덱스) 쓰기를 열어 준다.
    if let Some(g) = git {
        lines.push(format!("(allow file-write* (subpath {}))", sbq(&g.git_dir)));
    }
    if let (true, Some(c)) = (separate, common) {
        lines.push(format!("(allow file-write* (subpath {}))", sbq(c)));
    }
    lines.push(format!(
        r#"(allow file-write* (subpath "/private/tmp") (subpath "/dev") (regex {}))"#,
        sbq(USER_TMP_WRITE_REGEX)
    ));
    let mut pinned = format!("(literal {})", sbq(&literal_path(root)));
    if !tool {
        lines.push(format!("(allow file-write* {})", subs(open)));
        for p in open {
            pinned.push_str(&format!(" (literal {})", sbq(p)));
        }
    }
    let own_at = read.links.own_at(home);
    let secret = shut(home, SECRET_SUBPATHS, &read.links.secrets);
    let tool_secret = shut(home, TOOL_SECRET_SUBPATHS, &read.links.tool_secrets);
    let mut closed = secret.clone();
    let mut ways = read.links.ways.clone();
    // 링크에서 온 자리 — 가운데 링크와 가리키는 곳.
    let mut linked = [ways.clone(), read.links.secrets.clone()].concat();
    if tool || matches!(mode, Mode::Server(_, true)) {
        closed.extend(tool_secret.iter().cloned());
        ways.extend(read.links.tool_ways.iter().cloned());
        linked.extend(read.links.tool_ways.iter().cloned());
        linked.extend(read.links.tool_secrets.iter().cloned());
    }
    closed.push(own_at.clone());
    closed.extend(ways.iter().cloned());
    for p in protect.iter().filter(|p| !p.git_dir.is_empty()) {
        closed.extend([common_of(p).to_owned(), p.git_dir.clone()]);
    }
    // 서버는 `allow_paths` 의 폴더에도 쓴다.
    let more = if server { open } else { &[] };
    let roots: Vec<&str> = std::iter::once(root)
        .chain(more.iter().map(String::as_str))
        .collect();
    // 연결 폴더 밖에서 쓰기를 여는 자리에는 링크에서 온 것만 본다 — git 폴더까지 보면 git 이 `worktrees` 를 치우지 못한다.
    let mut beside: Vec<&str> = git
        .iter()
        .flat_map(|g| [g.git_dir.as_str(), common_of(g)])
        .chain(["/private/tmp"])
        .chain(linked.iter().filter_map(|p| user_tmp(p)))
        .chain(open.iter().filter(|_| !tool).map(String::as_str))
        .collect();
    // 링크마다 같은 임시 폴더가 온다 — 한 번만 본다.
    let mut seen = std::collections::HashSet::new();
    beside.retain(|d| seen.insert(*d));
    let steps = steps_inside(&roots, &closed).into_iter();
    for d in dedupe(steps.chain(steps_inside(&beside, &linked))) {
        pinned.push_str(&format!(" (literal {})", sbq(&d)));
    }
    lines.push(format!("(deny file-write-unlink {pinned})"));
    let privacy = sb_sub(home, HOME_PRIVACY_SUBPATHS);
    lines.push(format!("(deny file-read* {privacy})"));
    lines.push(format!("(allow file-read-metadata {privacy})"));
    if tool {
        let (allow, lits) = tool_allow(root, home, read);
        let mut items = subs(&allow);
        for l in &lits {
            items.push_str(&format!(" (literal {})", sbq(l)));
        }
        lines.push(format!("(deny file-read* (subpath {}))", sbq(home)));
        lines.push(format!(
            "(allow file-read-metadata (subpath {}))",
            sbq(home)
        ));
        lines.push(format!("(allow file-read* {items})"));
    }
    let mut again = reopen(root, git, home, read.top.as_deref());
    if server {
        again.extend(open.iter().cloned());
    }
    let again = format!("(allow file-read* {})", subs(&again));
    let own = own_read_lines(&own_at, root, open);
    if within(root, &own_at) {
        lines.extend(own);
        lines.push(again);
    } else {
        lines.push(again);
        lines.extend(own);
    }
    let secret = subs(&secret);
    lines.push(format!("(deny file-read* file-write* {secret})"));
    if !ways.is_empty() {
        let ways = ways.iter().map(|w| format!(" (literal {})", sbq(w)));
        lines.push(format!("(deny file-write*{})", ways.collect::<String>()));
    }
    if tool {
        let tool_secret = subs(&tool_secret);
        lines.push(format!("(deny file-read* file-write* {tool_secret})"));
        lines.push(format!("(deny file-read-metadata {secret} {tool_secret})"));
    }
    if tool || matches!(mode, Mode::Offline(_)) {
        lines.push("(deny network*)".to_owned());
    }
    lines.extend(protect.iter().filter_map(git_deny_line));
    lines.push(String::new());
    lines.join("\n")
}

/// 끝 금지 줄 — 훅·config 는 커밋에 필요 없으면서 샌드박스 밖에서 실행되는 영구 코드 주입 경로다. `config.worktree`
/// (extensions.worktreeConfig 레포에서 config 와 같은 급)·`commondir`(바꿔 두면 후속 git 이 다른 common dir 의 config 를
/// 읽는다)도 같다. git 디렉터리 자신도 막는다 — 금지는 경로 글자 기준이라 `.git` 을 옮겼다 되돌리면 빗나갔다(E2). linked 배치는
/// `<common>/worktrees`(이름을 바꿔 자기 메타 금지를 비키는 길, 리뷰 F4)와 자기 git dir 의 자신·commondir·config.worktree 도
/// 막는다 — 그 배치는 `worktrees` 가 이미 있어 `worktree add` 가 만들 일이 없다. last-match-wins 라 맨 끝이어야 한다.
fn git_deny_line(p: &GitPaths) -> Option<String> {
    if p.git_dir.is_empty() {
        return None;
    }
    let c = common_of(p);
    let lit = |x: &str| format!(" (literal {})", sbq(x));
    let mut items = lit(&node_path::join(&[c, "config"]));
    items.push_str(&lit(&literal_path(c)));
    items.push_str(&lit(&node_path::join(&[c, "commondir"])));
    items.push_str(&lit(&node_path::join(&[c, "config.worktree"])));
    if literal_path(c) != literal_path(&p.git_dir) {
        items.push_str(&lit(&node_path::join(&[c, "worktrees"])));
        items.push_str(&lit(&literal_path(&p.git_dir)));
        items.push_str(&lit(&node_path::join(&[&p.git_dir, "commondir"])));
        items.push_str(&lit(&node_path::join(&[&p.git_dir, "config.worktree"])));
    }
    let hooks = sbq(&node_path::join(&[c, "hooks"]));
    Some(format!("(deny file-write* (subpath {hooks}){items})"))
}

#[cfg(test)]
mod tests {
    use super::{
        ToolRead, build_offline_profile, build_sandbox_profile, build_sandbox_profile_with,
    };
    use crate::git_trust::GitPaths;

    fn git(g: &str, c: &str) -> GitPaths {
        GitPaths {
            git_dir: g.to_owned(),
            common_dir: c.to_owned(),
        }
    }

    #[test]
    fn empty_git_dir_is_no_git_dir() {
        let none = build_sandbox_profile("/work/repo", None, &[], "/h", false);
        let empty = git("", "");
        assert_eq!(
            build_sandbox_profile(
                "/work/repo",
                Some(&empty),
                std::slice::from_ref(&empty),
                "/h",
                false
            ),
            none
        );
        assert!(!none.contains("hooks"));
    }

    #[test]
    fn git_deny_is_last_line_and_text_ends_with_one_newline() {
        let g = git("/work/repo/.git", "/work/repo/.git");
        for tool in [false, true] {
            let p =
                build_sandbox_profile("/work/repo", Some(&g), std::slice::from_ref(&g), "/h", tool);
            assert!(p.ends_with(")\n") && !p.ends_with("\n\n"));
            let last = p.trim_end().lines().last().unwrap_or_default();
            assert_eq!(
                last,
                r#"(deny file-write* (subpath "/work/repo/.git/hooks") (literal "/work/repo/.git/config") (literal "/work/repo/.git") (literal "/work/repo/.git/commondir") (literal "/work/repo/.git/config.worktree"))"#
            );
            assert_eq!(p.contains("(deny network*)"), tool);
        }
    }

    /// 네트워크 없이 도는 명령의 프로파일은 exec 프로파일에 한 줄만 더한 것이고, 끝 금지 줄은 그대로 맨 끝이다.
    #[test]
    fn the_offline_text_is_the_exec_text_and_one_line() {
        let g = git("/work/repo/.git", "/work/repo/.git");
        for git in [None, Some(&g)] {
            let protect = git.map(std::slice::from_ref).unwrap_or_default();
            let read = ToolRead::default();
            let of = |tool| {
                build_sandbox_profile_with("/work/repo", git, protect, "/h", tool, &read, "/c")
            };
            let offline = build_offline_profile("/work/repo", git, protect, "/h", &read, "/c");
            assert_eq!(offline.replacen("(deny network*)\n", "", 1), of(false));
            if git.is_some() {
                assert_eq!(offline.lines().last(), of(false).lines().last());
            }
        }
    }
}
