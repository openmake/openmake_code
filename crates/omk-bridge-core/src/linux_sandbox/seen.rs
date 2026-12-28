//! 연결할 때 본 것([`Seen`])과, 다시 켠 뒤에도 알아야 하는 것([`Record`]).
//!
//! 연결할 때의 모습이 기준이고, 명령마다 그것과 견준다.

use std::collections::{BTreeMap, HashSet};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use rustix::fs::{Mode, OFlags};
use serde_json::{Value, json};

use super::{LEFT, LinuxSandboxSpec, exists, in_place, make_private, real};
use crate::closed::Once;
use crate::constants::{
    HOME_PRIVACY_SUBPATHS, LINUX_SANDBOX_RECORD as RECORD, OWN_DIR, SECRET_LINK_SCAN_MAX,
    SECRET_SUBPATHS, TOOL_SECRET_SUBPATHS,
};
use crate::git_trust::GitPaths;
use crate::node_path::posix::join;
use crate::sandbox_profile::{common_of, within};

/// git 디렉터리 안에서 나중에 샌드박스 밖의 git 이 읽고 실행하는 것 — macOS 의 git 금지 줄에 `gitdir` 을 더했다.
const GIT_RUNS_LATER: [&str; 5] = ["hooks", "config", "config.worktree", "commondir", "gitdir"];
/// git 디렉터리 안의 git 자신의 폴더 — 서브모듈을 찾을 때 내려가지 않는다. 이름이 같은 서브모듈(`terraform/modules`)은 [`is_git_dir`] 로 가른다.
const GIT_OWN_DIRS: [&str; 11] = [
    "objects",
    "refs",
    "logs",
    "hooks",
    "info",
    "lfs",
    "rr-cache",
    "branches",
    "reftable",
    // 이 둘은 `walk` 가 본다.
    "modules",
    "worktrees",
];
/// 서브모듈과 다른 worktree 를 이만큼만 본다 — 붙이는 자리가 많으면 명령마다 느려진다.
const OTHERS_MAX: usize = 100;
const RECORD_MAX: u64 = 1 << 18;
/// 비밀 자리 하나가 가리키던 곳을 이만큼 기억한다 — 오래된 것을 남긴다.
const PLACES_MAX: usize = 32;
/// 비밀 폴더 **안의** 링크가 가리키던 곳을 적는 칸 — 비밀 자리마다의 한계([`PLACES_MAX`])를 쓰지 않게 따로 둔다.
const LINKS: &str = "links";
/// 도구 전용 자격 폴더 안의 링크가 가리키던 곳 — 도구의 자격과 같은 때만 덮는다.
const TOOL_LINKS: &str = "toolLinks";
/// 이보다 긴 경로는 적지 않는다 — Linux 의 경로 한계다.
const PLACE_MAX: usize = 4096;

/// 사람이 보는 글에 넣을 이름 — 제어 문자와, 보이지 않거나 글의 방향을 바꾸는 글자를 뺀다.
pub(super) fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| {
            !matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e0fff}')
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Was {
    Absent,
    Link(PathBuf),
    File,
    Dir,
}

fn look(p: &str) -> Was {
    match std::fs::symlink_metadata(p) {
        Err(_) => Was::Absent,
        Ok(m) if m.is_symlink() => Was::Link(std::fs::read_link(p).unwrap_or_default()),
        Ok(m) if m.is_dir() => Was::Dir,
        Ok(_) => Was::File,
    }
}

/// 지웠다 다시 만들면 달라지는 것.
type Id = (u64, Option<SystemTime>);

fn id(p: &str) -> Option<Id> {
    let m = std::fs::symlink_metadata(p).ok()?;
    Some((m.ino(), m.created().ok()))
}

/// 지킬 이름 하나와 연결할 때의 모습.
#[derive(Debug, Clone)]
struct Name {
    at: String,
    was: Was,
    /// 이것이 연결할 때의 것이 아니면 이 이름을 보지 않는다 — 갇힌 명령은 바꾸지 못하니 다른 창이나 이 프로그램이 worktree 를 지웠거나 다시 만든
    /// 것이다. 다시 만든 것은 나중에 생긴 이름이라 붙이지 않는다.
    of: Option<(String, Option<Id>)>,
    /// 링크여도 가리키는 곳을 덮지 않고 견주기만 한다.
    watch: bool,
}

impl Name {
    fn stands(&self) -> bool {
        self.of.as_ref().is_none_or(|(p, was)| id(p) == *was)
    }
}

/// 연결할 때 본 것.
///
/// 연결할 때 있던 이름은 첫 명령부터 마운트 지점이라 갇힌 명령이 바꾸지 못한다. 없던 것과 링크는 명령마다 견준다(링크에는 마운트하지
/// 못하고, 없는 것에 붙이면 이 PC 에 빈 파일이 생긴다). 나중에 생긴 이름은 붙이지 않는다.
#[derive(Debug, Clone, Default)]
pub struct Seen {
    names: Vec<Name>,
    /// 비밀 자리(홈 기준)가 링크를 거쳐 가리키는, 또는 전에 가리키던 곳. 띄울 때마다 더한다([`Seen::look_again`]).
    places: Arc<Mutex<Places>>,
    /// 비밀 폴더 안의 링크가 연결할 때 가리킨 곳. 전에 가리키던 것까지는 `places` 의 [`LINKS`] 에 있다.
    links_now: Vec<String>,
    /// 서브모듈·worktree 가 많아 다 보지 못했다.
    pub(super) cut: bool,
}

/// 읽기 전용으로 덮을 이름.
pub(super) struct Keep<'a> {
    pub(super) at: &'a str,
    /// 연결할 때 링크였다 — 가리키는 곳을 덮는다.
    pub(super) link: bool,
}

impl Seen {
    pub(crate) fn see(spec: &LinuxSandboxSpec, record: &mut Record) -> Seen {
        let mut seen = Seen {
            links_now: record.links_now(&spec.home, &spec.root),
            places: Arc::new(Mutex::new(record.places_now(&spec.home))),
            ..Seen::default()
        };
        let own = join(&[&spec.home, OWN_DIR]);
        if matches!(look(&own), Was::Link(_)) {
            seen.add(own, None, true);
        }
        let mine: Vec<String> = git_dirs(&spec.protect)
            .into_iter()
            .map(str::to_owned)
            .collect();
        for n in mine
            .iter()
            .flat_map(|d| GIT_RUNS_LATER.map(|n| join(&[d, n])))
        {
            seen.add(n, None, false);
        }
        let mut others = Others::default();
        mine.iter().for_each(|d| others.walk(d));
        seen.cut = others.cut;
        let others: Vec<String> = others
            .found
            .into_iter()
            .filter(|d| !mine.contains(d))
            .collect();
        // 연결 폴더의 것이 먼저다 — 연결 폴더가 worktree 면 아래에도 나오는데, 이것은 다른 창이 바꿔도 알린다.
        let own_git = join(&[&spec.root, ".git"]);
        let files = others.iter().filter_map(|d| checkout_of(d));
        let files = files.map(|f| (f.clone(), Some(f)));
        for (f, of) in std::iter::once((own_git, None)).chain(files) {
            if within(&f, &spec.root) && matches!(look(&f), Was::File | Was::Link(_)) {
                seen.add(f, of, true);
            }
        }
        for d in &others {
            for n in GIT_RUNS_LATER {
                seen.add(join(&[d, n]), Some(d.clone()), false);
            }
        }
        seen
    }

    fn add(&mut self, at: String, of: Option<String>, watch: bool) {
        if !self.names.iter().any(|n| n.at == at) {
            let was = look(&at);
            let of = of.map(|p| (p.clone(), id(&p)));
            self.names.push(Name { at, was, of, watch });
        }
    }

    pub(super) fn keeps(&self) -> impl Iterator<Item = Keep<'_>> {
        self.names.iter().filter_map(|n| {
            let link = matches!(n.was, Was::Link(_));
            (n.was != Was::Absent && !(link && n.watch) && n.stands())
                .then_some(Keep { at: &n.at, link })
        })
    }

    fn known(&self) -> MutexGuard<'_, Places> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 비밀 자리가 지금 가리키는 곳을 더하고 적어 둔다 — 명령과 서버를 띄우기 바로 앞에 부른다. 연결한 뒤에 바뀐 링크가 가리키는 곳도
    /// 덮고, 그 링크가 다시 바뀌어도 잊지 않는다.
    pub(crate) fn look_again(&self, home: &str, root: &str) {
        let mut known = self.known();
        let mut record = Record::at(home);
        record.places = std::mem::take(&mut known);
        // 다른 창과 서버가 본 것도 안다. 읽지 못하면 여기서 본 것만으로 덮는다.
        let _ = record.merge();
        record.links_now(home, root);
        *known = record.places_now(home);
        record.save();
    }

    /// 비밀 자리 `sub`(홈 기준)로 덮을 곳들 — 지금 것과 전에 가리키던 곳. 모두 푼 경로다.
    pub(super) fn places(&self, home: &str, sub: &str) -> Vec<String> {
        let mut all: Vec<String> = real(&join(&[home, sub])).into_iter().collect();
        for p in self.known().get(sub).into_iter().flatten() {
            if !all.contains(p) && real(p).as_deref() == Some(p) {
                all.push(p.clone());
            }
        }
        all
    }

    /// 비밀 폴더 안의 링크로 덮을 곳들 — 지금 것과 전에 가리키던 곳 가운데 지금 있는 것. 모두 푼 경로다.
    /// `tool` 이면 도구 전용 자격 폴더의 것도 준다 — 연결 폴더 `root` 를 품은 것은 뺀다(다른 폴더를 연결했을 때 적은 것이다).
    pub(super) fn linked(&self, tool: bool, root: &str) -> Vec<String> {
        let known = self.known();
        let more = if tool { known.get(TOOL_LINKS) } else { None };
        let more = more.into_iter().flatten().filter(|p| !within(root, p));
        let all = known.get(LINKS).into_iter().flatten().chain(more);
        all.filter(|p| real(p).as_deref() == Some(p.as_str()))
            .cloned()
            .collect()
    }

    /// `root` 가 전에 비밀 자리가 가리키던 곳이면 거절하는 글 — 덮으면 까닭 없이 빈 폴더로 보인다.
    pub(super) fn once_secret(&self, spec: &LinuxSandboxSpec) -> Option<String> {
        let old = |all: Vec<String>, now: &[String]| {
            all.iter()
                .any(|p| !now.contains(p) && within(&spec.root, p))
        };
        let sub = SECRET_SUBPATHS.iter().find(|sub| {
            let now: Vec<String> = real(&join(&[&spec.home, sub])).into_iter().collect();
            old(self.places(&spec.home, sub), &now)
        });
        let (key, what) = match sub {
            Some(sub) => (*sub, format!("~/{sub} 가")),
            None if old(self.linked(false, &spec.root), &self.links_now) => {
                (LINKS, "비밀 폴더 안의 링크가".to_owned())
            }
            None => return None,
        };
        Some(format!(
            "이 폴더는 전에 {what} 가리키던 곳이라 명령을 실행하지 않습니다. 비밀이 들어 있지 않은 폴더면 ~/{OWN_DIR}/{RECORD} 의 \"{key}\" 에서 이 폴더를 지우세요. 그런 다음 {LEFT} 다시 연결하세요(openmake-code agent 는 다시 켜세요)."
        ))
    }

    /// 연결한 뒤 바뀐 것이 있으면 명령을 거절하는 글.
    pub(super) fn changed(&self) -> Option<String> {
        let n = self
            .names
            .iter()
            .find(|n| look(&n.at) != n.was && n.stands())?;
        let what = if n.at.ends_with(&format!("/{OWN_DIR}")) {
            "이 프로그램의 설정과 비밀이 있는 자리라 명령을 더 실행하지 않습니다. 이 프로그램을 쓰기 전에"
        } else {
            "git 이 샌드박스 밖에서 읽거나 실행하는 자리라 명령을 더 실행하지 않습니다. 그 폴더에서 git 을 쓰기 전에"
        };
        Some(format!(
            "{} 가 연결한 뒤에 바뀌었습니다. {what} 내용을 보고, 직접 바꾼 것이 아니면 되돌리세요. 그런 다음 {LEFT} 다시 연결하세요(openmake-code agent 는 다시 켜세요).",
            clean(&n.at)
        ))
    }
}

/// 지킬 git 디렉터리 — 겹치는 것과 자리가 바뀐 것은 뺀다.
pub(super) fn git_dirs(list: &[GitPaths]) -> Vec<&str> {
    let mut seen = HashSet::new();
    let list = list.iter().filter(|p| !p.git_dir.is_empty());
    list.flat_map(|p| [common_of(p), &p.git_dir])
        .filter(|d| seen.insert(*d) && in_place(d))
        .collect()
}

/// git 이 git 디렉터리로 읽을 폴더인가. `HEAD` 만으로는 모자란다 — 보통 저장소의 `logs` 에도 `HEAD` 가 있다.
fn is_git_dir(d: &str) -> bool {
    ["HEAD", "objects"].iter().all(|n| exists(&join(&[d, n])))
}

/// 한 git 디렉터리에 딸린 서브모듈과 worktree 의 git 디렉터리.
#[derive(Default)]
struct Others {
    found: Vec<String>,
    looked: usize,
    cut: bool,
}

impl Others {
    fn walk(&mut self, git: &str) {
        let trees = join(&[git, "worktrees"]);
        // 그런 이름의 서브모듈이면 안의 것은 worktree 가 아니다.
        if !self.found.contains(&trees) {
            for d in self.dirs(&trees, &[]) {
                self.take(d);
            }
        }
        self.modules(&join(&[git, "modules"]));
    }

    /// 서브모듈의 이름에는 `/` 가 있을 수 있다(`libs/foo`). `HEAD` 가 있어도 그 아래를 마저 본다.
    fn modules(&mut self, at: &str) {
        if self.found.iter().any(|d| d == at) {
            return;
        }
        for d in self.dirs(at, &[]) {
            self.module(d);
        }
    }

    fn module(&mut self, d: String) {
        let git = exists(&join(&[&d, "HEAD"]));
        let skip: &[&str] = if git { &GIT_OWN_DIRS } else { &[] };
        // 아래가 먼저다 — `modules` 라는 서브모듈을 `walk` 가 서브모듈을 담은 폴더로 보고 객체까지 훑지 않게 한다.
        for d in self.dirs(&d, skip) {
            self.module(d);
        }
        if git {
            self.take(d);
        }
    }

    fn take(&mut self, d: String) {
        if self.found.contains(&d) {
            return;
        }
        if self.found.len() >= OTHERS_MAX {
            self.cut = true;
            return;
        }
        self.found.push(d.clone());
        self.walk(&d);
    }

    /// 안의 폴더를 이름순으로 — 링크는 따라가지 않는다.
    fn dirs(&mut self, at: &str, skip: &[&str]) -> Vec<String> {
        if self.cut || !in_place(at) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for e in std::fs::read_dir(at).into_iter().flatten().flatten() {
            self.looked += 1;
            if self.looked > OTHERS_MAX * 20 {
                self.cut = true;
                break;
            }
            if e.file_type().is_ok_and(|t| t.is_dir())
                && let Some(n) = e.file_name().to_str()
                && let d = join(&[at, n])
                && (!skip.contains(&n) || is_git_dir(&d))
            {
                out.push(d);
            }
        }
        out.sort();
        out
    }
}

/// 보통 파일만 연다 — FIFO 를 열다 멈추지 않게 기다리지 않고 연다.
fn open_plain(p: &str) -> std::io::Result<std::fs::File> {
    let how = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let f = std::fs::File::from(rustix::fs::open(p, how, Mode::empty())?);
    if f.metadata()?.is_file() {
        Ok(f)
    } else {
        Err(std::io::Error::other("보통 파일이 아닙니다"))
    }
}

fn read_small(p: &str, max: u64) -> Option<String> {
    let mut text = String::new();
    let f = open_plain(p).ok()?;
    f.take(max).read_to_string(&mut text).ok()?;
    Some(text)
}

/// 이 git 디렉터리를 가리키는 작업 폴더의 `.git` 파일 — worktree 는 `gitdir` 에, 서브모듈은 `core.worktree` 에 적혀 있다. 읽은 값이 틀려도
/// 연결 폴더 안의 파일 하나를 읽기 전용으로 둘 뿐이다.
fn checkout_of(git: &str) -> Option<String> {
    let at = |p: &str| {
        if p.starts_with('/') {
            join(&[p])
        } else {
            join(&[git, p])
        }
    };
    if let Some(t) = read_small(&join(&[git, "gitdir"]), 1 << 13) {
        return Some(at(t.trim_end_matches('\n'))).filter(|p| p.ends_with("/.git"));
    }
    let config = read_small(&join(&[git, "config"]), 1 << 16)?;
    let tree = config.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        k.trim()
            .eq_ignore_ascii_case("worktree")
            .then(|| v.trim().trim_matches('"'))
    })?;
    Some(join(&[&at(tree), ".git"]))
}

type Places = BTreeMap<String, Vec<String>>;
type Worked = BTreeMap<String, String>;

/// 다시 켠 뒤에도 알아야 하는 것 — 비밀 자리가 가리키던 곳과, 이 PC 에서 bwrap 으로 가둔 적이 있는가.
#[derive(Debug, Default)]
pub(crate) struct Record {
    dir: String,
    places: Places,
    worked: Worked,
}

impl Record {
    fn at(home: &str) -> Record {
        let own = join(&[home, OWN_DIR]);
        Record {
            dir: real(&own).unwrap_or(own),
            ..Record::default()
        }
    }

    /// 파일이 없으면 빈 기록이다. 있는데 다 읽지 못하면 까닭을 돌려준다 — 잊은 채 이어 가지 않는다.
    pub(crate) fn load(home: &str) -> Result<Record, String> {
        let mut r = Record::at(home);
        r.merge().map_err(|e| {
            format!(
                "~/{OWN_DIR}/{RECORD} 을 읽지 못해 명령을 실행하지 않습니다({}). 비밀이 있던 자리를 적어 둔 파일입니다. ~/.ssh 같은 비밀 폴더가 링크였던 적이 있으면 가리키던 폴더에 비밀이 남아 있지 않은지 보고, 이 파일을 지우세요. 그런 다음 {LEFT} 다시 연결하세요(openmake-code agent 는 다시 켜세요).",
                clean(&e.to_string())
            )
        })?;
        Ok(r)
    }

    /// 파일에 있는 것. 이 프로그램이 쓰지 않는 모양이면 오류다.
    fn read(file: &str) -> std::io::Result<(Places, Worked)> {
        let f = match open_plain(file) {
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(Default::default());
            }
            f => f?,
        };
        let mut text = String::new();
        f.take(RECORD_MAX + 1).read_to_string(&mut text)?;
        if text.len() as u64 > RECORD_MAX {
            return Err(std::io::Error::other("너무 큽니다"));
        }
        let mut v: Value = serde_json::from_str(&text)?;
        if !v.is_object() {
            return Err(std::io::Error::other("모양이 다릅니다"));
        }
        let mut part = |k: &str| match v[k].take() {
            Value::Null => json!({}),
            v => v,
        };
        let (places, worked) = (part("places"), part("worked"));
        Ok((
            serde_json::from_value(places)?,
            serde_json::from_value(worked)?,
        ))
    }

    /// 파일에 있는 것을 더한다 — 다른 창이 그 사이 적었을 수 있다.
    fn merge(&mut self) -> std::io::Result<()> {
        let (places, worked) = Record::read(&join(&[&self.dir, RECORD]))?;
        for (sub, mut all) in places {
            all.retain(|p| p.starts_with('/'));
            for p in self.places.remove(&sub).unwrap_or_default() {
                if !all.contains(&p) {
                    all.push(p);
                }
            }
            self.places.insert(sub, all);
        }
        for (k, s) in worked {
            self.worked.entry(k).or_insert(s);
        }
        Ok(())
    }

    /// 파일에 적을 글 — 읽을 수 있는 크기에 맞춘다. 넘치면 [`LINKS`], 그다음 가장 많이 차지한 자리의 새것부터 버리고 `worked` 는
    /// 늘 남긴다.
    fn text(&mut self) -> String {
        for (sub, all) in &mut self.places {
            all.retain(|p| p.len() <= PLACE_MAX);
            all.truncate(if sub == LINKS || sub == TOOL_LINKS {
                SECRET_LINK_SCAN_MAX
            } else {
                PLACES_MAX
            });
        }
        loop {
            let v = json!({ "places": self.places, "worked": self.worked });
            let text = format!("{v:#}\n");
            let size = |sub: &str, all: &[String]| {
                let all = all.iter().map(String::len).sum::<usize>();
                ((sub == LINKS || sub == TOOL_LINKS) && all > 0, all)
            };
            let most = self
                .places
                .iter_mut()
                .max_by_key(|(sub, all)| size(sub, all));
            let most = most.map(|(_, all)| all);
            match most {
                Some(all) if text.len() as u64 > RECORD_MAX && !all.is_empty() => drop(all.pop()),
                _ => return text,
            }
        }
    }

    /// 비밀 폴더 안의 링크가 지금 가리키는 곳을 더하고 돌려준다. 비밀 자리로 이미 덮는 것은 뺀다.
    fn links_now(&mut self, home: &str, root: &str) -> Vec<String> {
        let shut = |list: &[&str]| -> Vec<String> {
            let all = list.iter();
            all.filter_map(|s| real(&join(&[home, s]))).collect()
        };
        let links = crate::sandbox::secret_links(home, root);
        let (mut now, mut tool) = (links.secrets, links.tool_secrets);
        let (secret, own) = (shut(SECRET_SUBPATHS), shut(TOOL_SECRET_SUBPATHS));
        now.retain(|t| !secret.iter().any(|s| within(t, s)));
        tool.retain(|t| !own.iter().any(|s| within(t, s)));
        for (key, list) in [(LINKS, &now), (TOOL_LINKS, &tool)] {
            if list.is_empty() {
                continue;
            }
            let all = self.places.entry(key.to_owned()).or_default();
            for t in list {
                if !all.contains(t) {
                    all.push(t.clone());
                }
            }
        }
        now
    }

    /// 지금 가리키는 곳을 더해 돌려준다 — 링크를 거치지 않는 자리는 적지 않는다.
    fn places_now(&mut self, home: &str) -> Places {
        let own = join(&[home, OWN_DIR]);
        let own_real = real(&own).unwrap_or(own);
        let subs = [
            &[OWN_DIR],
            HOME_PRIVACY_SUBPATHS,
            SECRET_SUBPATHS,
            TOOL_SECRET_SUBPATHS,
        ]
        .concat();
        for sub in subs {
            let at = join(&[home, sub]);
            // `~/.openmake` 만 링크면 그 안의 것은 그 폴더 하나로 덮인다.
            let plain = match sub.strip_prefix(OWN_DIR).and_then(|r| r.strip_prefix('/')) {
                Some(rest) => join(&[&own_real, rest]),
                None => at.clone(),
            };
            let Some(t) = real(&at).filter(|t| *t != plain) else {
                continue;
            };
            let all = self.places.entry(sub.to_owned()).or_default();
            if !all.contains(&t) {
                all.push(t);
            }
        }
        self.places.clone()
    }

    pub(super) fn worked(&self, how: &str, bin: &str) -> bool {
        self.worked.get(how).is_some_and(|s| *s == stamp(bin))
    }

    pub(super) fn mark(&mut self, how: &str, bin: &str) {
        self.worked.insert(how.to_owned(), stamp(bin));
    }

    /// 못 적으면 두고 본다 — 이 연결에서는 [`Seen`] 이 안다. 그 사이 읽지 못하게 된 파일은 덮어쓰지 않는다.
    pub(crate) fn save(mut self) {
        let mine = self.worked.clone();
        if self.merge().is_err() {
            return;
        }
        self.worked.extend(mine);
        let text = self.text();
        let file = join(&[&self.dir, RECORD]);
        let same = read_small(&file, RECORD_MAX).is_some_and(|t| t == text);
        if same || text.len() as u64 > RECORD_MAX {
            return;
        }
        let tmp = format!(
            "{file}.{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        );
        let write = || -> std::io::Result<()> {
            make_private(&self.dir)?;
            let _ = std::fs::remove_file(&tmp);
            let mut open = std::fs::OpenOptions::new();
            let mut f = open.write(true).create_new(true).mode(0o600).open(&tmp)?;
            f.write_all(text.as_bytes())?;
            // 이름을 바꾼 뒤 전원이 나가 빈 파일이 남으면 다음에 거절한다.
            f.sync_all()?;
            std::fs::rename(&tmp, &file)
        };
        if write().is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// 비밀 자리가 전에 가리키던 곳 — 파일 도구도 함께 닫는다(`closed`). 기록을 읽지 못하면 까닭이다.
pub(crate) fn once(home: &str, root: &str) -> Result<Once, String> {
    let mut places = Record::load(home)?.places;
    // [`Seen::linked`] 와 같이 연결 폴더를 품은 것은 뺀다.
    if let Some(tool) = places.get_mut(TOOL_LINKS) {
        tool.retain(|p| !within(root, p));
    }
    let mut take = |sub: &str| places.remove(sub).unwrap_or_default();
    Ok(Once {
        own: take(OWN_DIR),
        secrets: SECRET_SUBPATHS
            .iter()
            .chain(TOOL_SECRET_SUBPATHS)
            .chain(&[LINKS, TOOL_LINKS])
            .flat_map(|s| take(s))
            .collect(),
    })
}

/// 이 bwrap 이 이 PC 에서 돌지를 정하는 것 — 관리자만 바꿀 수 있다. 달라졌으면 전에 된 것은 근거가 아니다(배포판이 막았을 수 있다).
fn stamp(bin: &str) -> String {
    let m = std::fs::metadata(bin);
    let m = m.map(|m| format!("{} {} {} {:o}", m.ino(), m.len(), m.mtime(), m.mode()));
    let kernel = [
        "kernel/osrelease",
        "kernel/apparmor_restrict_unprivileged_userns",
        "kernel/unprivileged_userns_clone",
        "user/max_user_namespaces",
    ];
    let kernel = kernel.map(|k| read_small(&format!("/proc/sys/{k}"), 256).unwrap_or_default());
    format!(
        "{bin} {} {}",
        m.unwrap_or_default(),
        kernel.map(|k| k.trim().to_owned()).join(" ")
    )
}
