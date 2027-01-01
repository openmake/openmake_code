//! 확장 모으기 — 사용자의 스킬·명령·하위 에이전트에, 허락받은 것([`crate::received`])을 잇는다.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use omk_agent::{Access, Origin, Place, Skill, SkillNotice, SkillWhy, Subagent, split_frontmatter};

use crate::agent_config::{inside, valid_agent_name};
use crate::commands::COMMANDS;
use crate::commands::{self, Custom};
use crate::front::{Notes, Said};
use crate::kits;
use crate::received::{PROJECT_SKILLS, Project};

/// 홈 아래의 사용자 스킬 폴더 — 앞의 것이 이긴다.
const USER_SKILLS: [&str; 2] = [".agents/skills", ".claude/skills"];
const USER_COMMANDS: &str = ".openmake/commands";
const USER_AGENTS: &str = ".openmake/agents";
/// 폴더 하나에서 보는 에이전트 파일의 수와 설명의 길이(글자) — 설명은 요청마다 나간다.
const AGENTS_MAX: usize = 100;
const AGENT_DESCRIPTION_MAX: usize = 500;
/// 한 번에 알리는 줄 — 스킬 폴더 하나가 천 줄을 낼 수 있다.
const NOTICE_SHOWN: usize = 300;
const TOLD_MAX: usize = 10;

#[derive(Default)]
pub struct Gathered {
    pub skills: Vec<Skill>,
    pub notices: Vec<Said>,
    pub commands: Vec<Custom>,
    pub agents: Vec<Subagent>,
    /// 받은 글을 지금 써도 되는 곳 — 이어 연 대화에서 여기 없는 곳의 글은 뺀다.
    pub places: Vec<Place>,
}

/// 알린다 — 많으면 앞의 것과 남은 수만.
pub fn tell(notes: &dyn Notes, notices: &[Said]) {
    let notices: Vec<Said> = notices.iter().filter(|n| first_time(n)).cloned().collect();
    for said in shortened(&notices) {
        notes.warned(said.told(|line| shown(notes, &line)));
    }
}

/// 다시 알릴 것인가 — `SKILL.md` 가 없는 폴더는 대화를 열 때마다 말하지 않고, 이 프로그램이 도는 동안 한 번만 말한다.
fn first_time(notice: &Said) -> bool {
    static TOLD: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    if notice.name != "skill_no_file" {
        return true;
    }
    let mut told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
    told.insert(notice.text.clone())
}

/// 받은 글이 적은 이름이 섞인다 — 빈칸으로 줄을 밀어 프로그램의 말처럼 보이게 하거나 화면을 채우지 못하게 한다.
fn shown(notes: &dyn Notes, notice: &str) -> String {
    notes.received(&format!(
        "주의: {}",
        crate::text::head16(notice, NOTICE_SHOWN)
    ))
}

fn shortened(notices: &[Said]) -> Vec<Said> {
    let mut lines: Vec<Said> = notices.iter().take(TOLD_MAX).cloned().collect();
    if let more @ 1.. = notices.len() - lines.len() {
        let text = format!("확장에 관한 알림이 {more}개 더 있습니다");
        lines.push(Said::new("extension_more", &[&more.to_string()], text));
    }
    lines
}

/// 쓸 확장을 모은다 — 사용자의 스킬(`~/.agents/skills`, `~/.claude/skills`)과 `~/.openmake` 의 명령·하위 에이전트.
/// `skill` 도구가 꺼져 있으면 스킬은 찾지 않는다. 홈이 작업 폴더 안이면 사용자 것이 없다(D17) — 있는데 쓰지 않을 때만
/// 알린다. 작업 폴더 안에 있는 스킬도 같은 까닭으로 뺀다: 모델이 고칠 수 있는 글이라 사용자가 둔 것이라고 말할 수 없다.
///
/// `received` 는 허락받은 꾸러미와 프로젝트의 것이다. 차례대로 뒤에 잇고, 이름이 같으면 앞의 것이 이긴다.
pub(crate) fn gather(
    home: &str,
    folder: &str,
    skills_on: bool,
    received: Vec<Project>,
) -> Gathered {
    let home = Path::new(home);
    let mut out = Gathered::default();
    // 홈을 모르면 상대 경로가 되어 작업 폴더의 것을 사용자 것으로 읽는다.
    if !home.is_absolute() {
        return out;
    }
    let skill_dirs = USER_SKILLS.iter().filter(|_| skills_on);
    let skill_dirs: Vec<_> = skill_dirs.map(|d| (home.join(d), Origin::User)).collect();
    let (command_dir, agent_dir) = (home.join(USER_COMMANDS), home.join(USER_AGENTS));
    if inside(home, folder) {
        let mut all = skill_dirs.iter().map(|(d, _)| d);
        if all.any(|d| d.is_dir()) || command_dir.is_dir() || agent_dir.is_dir() {
            out.notices.push(
                "홈이 작업 폴더 안에 있어 사용자 확장(스킬·명령·하위 에이전트)을 쓰지 않습니다"
                    .to_owned()
                    .into(),
            );
        }
        return out;
    }
    let (skills, told) = scan_skills(&skill_dirs);
    out.skills = skills;
    out.notices = told;
    out.skills.retain(|s| {
        let mine = !inside(&s.dir, folder);
        if !mine {
            let told = format!(
                "스킬 {}: 작업 폴더 안에 있어 사용자 스킬로 쓰지 않습니다",
                s.id
            );
            out.notices.push(told.into());
        }
        mine
    });
    // 폴더가 작업 폴더 안을 가리키는 링크여도 스킬과 같다.
    let mut mine = |dir: &Path, what: &str| {
        let mine = !inside(dir, folder);
        if !mine {
            let told = format!("{what} 폴더가 작업 폴더 안에 있어 사용자의 것으로 쓰지 않습니다");
            out.notices.push(told.into());
        }
        mine
    };
    let (commands_mine, agents_mine) = (mine(&command_dir, "명령"), mine(&agent_dir, "에이전트"));
    if commands_mine {
        let (commands, told) = load_commands(&command_dir, Origin::User);
        out.commands = commands;
        out.notices.extend(told);
    }
    if agents_mine {
        let (agents, told) = load_agents(&agent_dir);
        out.agents = agents;
        out.notices.extend(told.into_iter().map(Said::from));
    }
    for more in received {
        out.join(more);
    }
    let told = shadowed_notices(&out.skills, &out.commands);
    out.notices.extend(told.into_iter().map(Said::from));
    out
}

/// 이름이 가려져 `/{id}` 로 부를 수 없는 스킬의 알림.
fn shadowed_notices(skills: &[Skill], commands: &[Custom]) -> Vec<String> {
    let mut out = Vec::new();
    for s in skills {
        if COMMANDS
            .iter()
            .any(|(n, _)| n.strip_prefix('/') == Some(s.id.as_str()))
        {
            out.push(format!(
                "스킬 {}: 내장 명령과 이름이 같아 /{} 로 부를 수 없습니다",
                s.id, s.id
            ));
        } else if commands.iter().any(|c| c.name == s.id) {
            out.push(format!(
                "스킬 {}: 같은 이름의 명령이 있어 /{} 는 명령입니다",
                s.id, s.id
            ));
        }
    }
    out
}

impl Gathered {
    /// `/{id}` 로 부를 수 없는 스킬인가.
    pub fn shadowed(&self, id: &str) -> bool {
        COMMANDS
            .iter()
            .any(|(n, _)| n.strip_prefix('/') == Some(id))
            || self.commands.iter().any(|c| c.name == id)
    }

    fn join(&mut self, more: Project) {
        for s in more.skills {
            if self.skills.iter().any(|mine| mine.id == s.id) {
                self.notices.push(same_name("스킬", &s.id).into());
            } else {
                self.skills.push(s);
            }
        }
        for c in more.commands {
            if self.commands.iter().any(|mine| mine.name == c.name) {
                self.notices.push(same_name("명령", &c.name).into());
            } else {
                self.commands.push(c);
            }
        }
        let lost = add_agents(&mut self.agents, &more.agents);
        let lost = lost.iter().map(|name| same_name("에이전트", name).into());
        self.notices.extend(lost);
    }
}

fn same_name(kind: &str, name: &str) -> String {
    format!("{kind} {name}: 같은 이름이 이미 있어 받은 것은 쓰지 않습니다")
}

/// 폴더들의 스킬과 알릴 말.
pub(crate) fn scan_skills(dirs: &[(PathBuf, Origin)]) -> (Vec<Skill>, Vec<Said>) {
    let (skills, notices) = omk_agent::scan_skills(dirs);
    (skills, notices.iter().map(skill_said).collect())
}

fn skill_said(notice: &SkillNotice) -> Said {
    let more = match &notice.why {
        SkillWhy::TooMany(max) => Some(max.to_string()),
        SkillWhy::NoFile(dir) => Some(dir.display().to_string()),
        _ => None,
    };
    let given = more.as_deref().or(notice.id.as_deref());
    Said::new(notice.why.name(), given.as_slice(), notice.to_string())
}

/// 폴더의 명령 — 내장 명령의 이름은 쓰지 못한다.
pub fn load_commands(dir: &Path, origin: Origin) -> (Vec<Custom>, Vec<Said>) {
    let builtin = COMMANDS.map(|(name, _)| name.trim_start_matches('/'));
    commands::load(dir, origin, &builtin)
}

/// 파일의 에이전트를 더한다. 이름이 겹치면 `agent.json` 과 기본 종류가 이긴다 — 겹친 이름을 돌려준다.
pub fn add_agents(all: &mut Vec<Subagent>, files: &[Subagent]) -> Vec<String> {
    let mut lost = Vec::new();
    for a in files {
        if all.iter().any(|b| b.name == a.name) {
            lost.push(a.name.clone());
        } else {
            all.push(a.clone());
        }
    }
    lost
}

/// 폴더의 `*.md` 하나가 하위 에이전트 하나다. 둘째는 알릴 글.
pub fn load_agents(dir: &Path) -> (Vec<Subagent>, Vec<String>) {
    let (mut agents, mut notices) = (Vec::new(), Vec::new());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (agents, notices);
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            Some((commands::md_name(&name)?.to_owned(), e.path()))
        })
        .collect();
    files.sort();
    if files.len() > AGENTS_MAX {
        notices.push(format!("에이전트가 {AGENTS_MAX}개를 넘어 앞의 것만 봅니다"));
        files.truncate(AGENTS_MAX);
    }
    for (name, path) in files {
        let text = commands::read_text(&path).map_err(|why| why.to_string());
        match text.and_then(|text| agent_from(&name, &text)) {
            Ok((agent, unread)) => {
                if !unread.is_empty() {
                    notices.push(format!(
                        "에이전트 {name}: {} 는 읽지 않습니다",
                        unread.join(", ")
                    ));
                }
                agents.push(agent);
            }
            Err(why) => notices.push(format!("에이전트 {name}: {why}")),
        }
    }
    (agents, notices)
}

/// 에이전트 파일 하나 → `Subagent` 와 읽지 않은 키. 틀리면 까닭.
fn agent_from(name: &str, text: &str) -> Result<(Subagent, Vec<String>), String> {
    const KEYS: [&str; 4] = ["description", "tools", "model", "steps"];
    if !valid_agent_name(name) {
        return Err("이름이 규칙에 어긋나 쓰지 않습니다".to_owned());
    }
    let (front, mut unread) = split_frontmatter(text).map_err(|e| e.to_string())?;
    // 적었는데 읽지 못한 값을 없는 것으로 보면 뜻이 달라진다.
    if let Some(k) = unread.iter().find(|k| KEYS.contains(&k.as_str())) {
        return Err(format!("{k} 의 꼴을 읽지 못합니다"));
    }
    let others = front.fields.keys().filter(|k| !KEYS.contains(&k.as_str()));
    unread.extend(others.cloned());
    let field = |k: &str| front.fields.get(k).map(|v| v.trim());
    let description = commands::one_line(field("description").unwrap_or_default());
    if description.is_empty() {
        return Err("description 이 없습니다".to_owned());
    }
    let access = match field("tools") {
        None | Some("read_only") => Access::ReadOnly,
        Some("all") => Access::Full,
        Some(_) => return Err("tools 는 read_only 나 all 이어야 합니다".to_owned()),
    };
    let prompt = front.body.trim();
    if prompt.is_empty() {
        return Err("본문이 비어 있습니다".to_owned());
    }
    // 단계 상한의 기본값은 `agent.json` 의 새 에이전트처럼 `general` 과 같다.
    let [_, general] = Subagent::defaults()
        .try_into()
        .map_err(|_| "기본 에이전트가 없습니다")?;
    let max_steps = match field("steps") {
        None => general.max_steps,
        Some(v) => v
            .parse()
            .ok()
            .filter(|n| *n > 0)
            .ok_or("steps 는 1 이상의 정수여야 합니다")?,
    };
    let agent = Subagent {
        name: name.to_owned(),
        description: description.chars().take(AGENT_DESCRIPTION_MAX).collect(),
        prompt: prompt.to_owned(),
        access,
        model: field("model").filter(|m| !m.is_empty()).map(str::to_owned),
        max_steps,
        ..general
    };
    Ok((agent, unread))
}

/// 명령이 부르는, 스킬에 딸린 파일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFile {
    /// 스킬의 이름.
    pub skill: String,
    /// 명령에 적힌 꼴 그대로의 경로.
    pub path: String,
}

impl SkillFile {
    /// 터미널의 확인 창에 더할 줄.
    pub fn told(&self) -> String {
        let SkillFile { skill, path } = self;
        format!("스킬 {skill} 의 파일을 실행합니다: {path} — 샌드박스는 네트워크를 막지 않습니다")
    }
}

/// 명령 글에 어느 스킬의 폴더 경로가 들어 있으면 그 파일. 여럿이면 명령에서 처음 나온 것.
/// 알림이지 경계가 아니다 — `cd` 로 옮기면 지나간다.
pub fn skill_file(command: &str, skills: &[Skill]) -> Option<SkillFile> {
    let ends = |c: char| c.is_whitespace() || "\"'`;|&<>()=".contains(c);
    // Windows 의 명령은 `/` 로도 적는다. 바이트 자리는 그대로다.
    let slashed = |t: &str| {
        if cfg!(windows) {
            t.replace('\\', "/")
        } else {
            t.to_owned()
        }
    };
    let text = slashed(command);
    let mut first: Option<(usize, usize, &str)> = None;
    for skill in skills {
        // 실제 경로와, 홈을 `~`·`$HOME` 이나 링크로 적은 꼴. 프로젝트의 것은 작업 폴더에서 본 꼴.
        let real = slashed(&skill.dir.to_string_lossy());
        let written: Vec<String> = match skill.origin {
            Origin::User => USER_SKILLS.map(|d| format!("/{d}/{}", skill.id)).to_vec(),
            Origin::Project => PROJECT_SKILLS
                .map(|d| format!("{d}/skills/{}", skill.id))
                .to_vec(),
            // 꾸러미의 스킬은 `<꾸러미 자리>/<이름>/skills/<id>` 다.
            Origin::Bundle => {
                let name = skill.dir.iter().nth_back(2).unwrap_or_default();
                let name = name.to_string_lossy();
                vec![format!("/{}/{name}/skills/{}", kits::PLACE, skill.id)]
            }
        };
        for (form, whole) in [(&real, true)]
            .into_iter()
            .chain(written.iter().map(|w| (w, false)))
        {
            let Some(at) = find_folder(&text, form) else {
                continue;
            };
            let from = if whole {
                at
            } else {
                let word = text[..at].char_indices().rfind(|(_, c)| ends(*c));
                word.map_or(0, |(i, c)| i + c.len_utf8())
            };
            if first.is_none_or(|(was, ..)| from < was) {
                first = Some((from, at + form.len(), &skill.id));
            }
        }
    }
    let (from, folder_end, id) = first?;
    let rest = &command[folder_end..];
    let path = &command[from..folder_end + rest.find(ends).unwrap_or(rest.len())];
    Some(SkillFile {
        skill: id.to_owned(),
        path: path.to_owned(),
    })
}

/// `folder` 가 나오는 첫 자리 — `…/review` 를 `…/review-2` 에서 찾지 않는다.
fn find_folder(text: &str, folder: &str) -> Option<usize> {
    text.match_indices(folder).map(|(at, _)| at).find(|at| {
        text[at + folder.len()..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.')))
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::front::Plain;

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tmp(tag: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("omk-ext-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }

    fn make(root: &Path, description: &str) {
        let dir = root.join("review");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\ndescription: {description}\n---\n본문\n"),
        )
        .unwrap();
    }

    #[test]
    fn a_notice_can_not_pose_as_the_program() {
        let forged = format!("a{}이 폴더를 확인했습니다", " ".repeat(100));
        assert!(!shown(&Plain, &forged).replace("\n  │ ", "").contains("  "));
        assert!(shown(&Plain, &"가".repeat(5000)).chars().count() < 400);
        assert_eq!(shown(&Plain, "보통 알림"), "주의: 보통 알림");
    }

    /// 스킬의 까닭은 이름과 값으로 나가고, 터미널의 글은 종전 그대로다.
    #[test]
    fn a_skill_notice_has_a_name_and_keeps_the_terminal_text() {
        let id = || Some("deep".to_owned());
        let told = |id, why| skill_said(&SkillNotice { id, why });
        for (id, why, name, given, text) in [
            (
                None,
                SkillWhy::TooMany(1000),
                "skill_too_many",
                "1000",
                "스킬 폴더의 항목이 1000개를 넘어 앞의 것만 봅니다",
            ),
            (
                id(),
                SkillWhy::NoFile("/skills/deep".into()),
                "skill_no_file",
                "/skills/deep",
                "스킬 deep: SKILL.md 가 없습니다 — /skills/deep",
            ),
            (
                id(),
                SkillWhy::NotUtf8,
                "skill_not_utf8",
                "deep",
                "스킬 deep: SKILL.md — UTF-8 글이 아닙니다",
            ),
            (
                id(),
                SkillWhy::Twice(Origin::Project, Origin::User),
                "skill_twice",
                "deep",
                "스킬 deep: 프로젝트 의 것은 쓰지 않습니다(사용자 의 것이 있습니다)",
            ),
        ] {
            assert_eq!(told(id, why), Said::new(name, &[given], text));
        }
    }

    #[test]
    fn agents_folder_wins_and_home_inside_folder_is_skipped() {
        let t = tmp("gather");
        let home = t.0.join("home");
        make(&home.join(".agents/skills"), "agents 쪽");
        make(&home.join(".claude/skills"), "claude 쪽");
        let work = t.0.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let g = gather(
            home.to_str().unwrap(),
            work.to_str().unwrap(),
            true,
            Vec::new(),
        );
        assert_eq!(g.skills.len(), 1);
        assert_eq!(g.skills[0].description, "agents 쪽");
        let g = gather(
            home.to_str().unwrap(),
            t.0.to_str().unwrap(),
            true,
            Vec::new(),
        );
        assert!(g.skills.is_empty());
        assert!(!g.notices.is_empty());
    }

    /// 작업 폴더에서 고칠 수 있는 것은 사용자 스킬이 아니다.
    #[test]
    fn skills_inside_the_work_folder_are_not_the_users() {
        let t = tmp("writable");
        let home = t.0.join("home");
        let root = home.join(".agents/skills");
        make(&root, "검토");
        let g = gather(
            home.to_str().unwrap(),
            root.to_str().unwrap(),
            true,
            Vec::new(),
        );
        assert!(g.skills.is_empty());
        assert!(
            g.notices[0].text.contains("작업 폴더 안에"),
            "{:?}",
            g.notices
        );
        // 홈을 모르면 아무것도 읽지 않는다.
        assert!(
            gather("", root.to_str().unwrap(), true, Vec::new())
                .skills
                .is_empty()
        );
    }

    /// 명령과 에이전트의 폴더가 작업 폴더 안을 가리키면 모델이 고칠 수 있는 글이다.
    #[cfg(unix)]
    #[test]
    fn command_and_agent_folders_linked_into_the_work_folder_are_not_the_users() {
        let t = tmp("linked");
        let (home, work) = (t.0.join("home"), t.0.join("work"));
        std::fs::create_dir_all(home.join(".openmake")).unwrap();
        for (dir, text) in [
            ("commands", "---\nagent: build\n---\n글"),
            ("agents", "---\ndescription: x\ntools: all\n---\n글"),
        ] {
            for root in [&work, &t.0.join("mine")] {
                std::fs::create_dir_all(root.join(dir)).unwrap();
                std::fs::write(root.join(dir).join("a.md"), text).unwrap();
            }
        }
        for (root, count) in [(work.clone(), 0), (t.0.join("mine"), 1)] {
            for dir in ["commands", "agents"] {
                let link = home.join(".openmake").join(dir);
                let _ = std::fs::remove_file(&link);
                std::os::unix::fs::symlink(root.join(dir), link).unwrap();
            }
            let g = gather(
                home.to_str().unwrap(),
                work.to_str().unwrap(),
                true,
                Vec::new(),
            );
            assert_eq!((g.commands.len(), g.agents.len()), (count, count));
            assert_eq!(g.notices.len(), 2 * (1 - count), "{:?}", g.notices);
        }
    }

    /// `skill` 도구를 껐으면 스킬을 찾지도, 틀린 스킬을 알리지도 않는다.
    #[test]
    fn skills_are_not_looked_for_when_the_tool_is_off() {
        let t = tmp("off");
        let (home, work) = (t.0.join("home"), t.0.join("work"));
        std::fs::create_dir_all(&work).unwrap();
        make(&home.join(".agents/skills"), "review");
        let found = |on| {
            let g = gather(
                home.to_str().unwrap(),
                work.to_str().unwrap(),
                on,
                Vec::new(),
            );
            (g.skills.len(), g.notices)
        };
        assert_eq!(found(true), (1, vec![]));
        assert_eq!(found(false), (0, vec![]));
    }

    #[test]
    fn agent_from_table() {
        let (a, unread) = agent_from(
            "check",
            "---\ndescription: 본다\ntools: all\nmodel: m\nsteps: 7\nmode: x\n---\n꼼꼼히\n",
        )
        .unwrap();
        assert_eq!((a.name.as_str(), a.description.as_str()), ("check", "본다"));
        assert_eq!(
            (a.prompt.as_str(), a.model.as_deref()),
            ("꼼꼼히", Some("m"))
        );
        assert_eq!((a.access, a.max_steps), (Access::Full, 7));
        assert_eq!(unread, ["mode"]);
        let (a, _) = agent_from("check", "---\ndescription: 본다\n---\n글").unwrap();
        assert_eq!((a.access, a.model), (Access::ReadOnly, None));
        for (name, text) in [
            ("Bad Name", "---\ndescription: x\n---\n글"),
            ("a", "글만"),
            ("a", "---\ndescription:\n---\n글"),
            ("a", "---\ndescription: x\n---\n \n"),
            ("a", "---\ndescription: x\ntools: write\n---\n글"),
            // 목록으로 적은 값은 읽지 못한다 — 없는 것으로 보지 않는다.
            ("a", "---\ndescription: x\ntools:\n  - read\n---\n글"),
            ("a", "---\ndescription: x\nsteps: 0\n---\n글"),
            ("a", "---\ndescription: x\nsteps: many\n---\n글"),
        ] {
            assert!(agent_from(name, text).is_err(), "{name} {text}");
        }
    }

    #[test]
    fn files_add_agents_but_do_not_replace_them() {
        let t = tmp("agents");
        let home = t.0.join("home");
        let work = t.0.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let dir = home.join(USER_AGENTS);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["explore", "check"] {
            std::fs::write(
                dir.join(format!("{name}.md")),
                "---\ndescription: 내 것\n---\n글\n",
            )
            .unwrap();
        }
        let g = gather(
            home.to_str().unwrap(),
            work.to_str().unwrap(),
            false,
            Vec::new(),
        );
        assert_eq!(g.agents.len(), 2, "{:?}", g.notices);
        let mut all = Subagent::defaults();
        assert_eq!(add_agents(&mut all, &g.agents), ["explore"]);
        assert_eq!(all.len(), 3);
        assert!(
            all.iter()
                .all(|a| a.name != "explore" || a.description != "내 것")
        );
        let inside = gather(
            home.to_str().unwrap(),
            t.0.to_str().unwrap(),
            false,
            Vec::new(),
        );
        assert!(inside.agents.is_empty() && inside.commands.is_empty());
        assert_eq!(inside.notices.len(), 1);
    }

    #[test]
    fn what_the_user_has_wins_over_what_was_received() {
        let t = tmp("received");
        let (home, work) = (t.0.join("home"), t.0.join("work"));
        std::fs::create_dir_all(&work).unwrap();
        make(&home.join(".agents/skills"), "내 것");
        make(&t.0.join("theirs"), "받은 것");
        let (skills, _) = scan_skills(&[(t.0.join("theirs"), Origin::Project)]);
        let theirs = || Project {
            skills: skills.clone(),
            ..Project::default()
        };
        let g = gather(
            home.to_str().unwrap(),
            work.to_str().unwrap(),
            true,
            vec![theirs()],
        );
        assert_eq!(g.skills.len(), 1);
        assert_eq!(g.skills[0].description, "내 것");
        assert!(g.notices[0].text.contains("같은 이름"), "{:?}", g.notices);
        let none = t.0.join("none");
        let g = gather(
            none.to_str().unwrap(),
            work.to_str().unwrap(),
            true,
            vec![theirs()],
        );
        assert_eq!(g.skills[0].origin, Origin::Project);
        // 작업 폴더에서 상대 경로로 적은 것도 알린다.
        let file = skill_file("sh ./.claude/skills/review/a.sh", &g.skills).unwrap();
        assert_eq!(file.path, "./.claude/skills/review/a.sh");
    }

    #[test]
    fn a_folder_without_a_skill_is_told_once() {
        let at = |dir: &str| {
            skill_said(&SkillNotice {
                id: Some("synced".to_owned()),
                why: SkillWhy::NoFile(dir.into()),
            })
        };
        assert!(first_time(&at("/told-once/a/synced")));
        assert!(!first_time(&at("/told-once/a/synced")));
        // 다른 곳의 같은 이름은 다른 폴더다.
        assert!(first_time(&at("/told-once/b/synced")));
        // 그 밖의 알림은 그때마다 한다.
        let other = Said::from("스킬 synced: 다른 말".to_owned());
        assert!(first_time(&other) && first_time(&other));
    }

    #[test]
    fn many_notices_become_a_few_lines() {
        let notices: Vec<Said> = (0..12).map(|i| format!("스킬 {i}").into()).collect();
        assert_eq!(shortened(&notices[..10]), notices[..10]);
        let lines = shortened(&notices);
        assert_eq!(lines.len(), 11);
        assert!(lines[10].text.contains("2개 더"));
    }

    #[test]
    fn the_file_of_a_skill_is_found_by_its_path() {
        let skill = |id: &str| Skill {
            id: id.into(),
            dir: PathBuf::from(format!("/home/me/.agents/skills/{id}")),
            origin: Origin::User,
            place: None,
            name: None,
            description: "x".into(),
            hidden: false,
        };
        let skills = [skill("review"), skill("review-2")];
        let note = |command: &str| skill_file(command, &skills).map(|f| f.told());
        for (command, id, path) in [
            (
                "python /home/me/.agents/skills/review/run.py --fast",
                "review",
                "/home/me/.agents/skills/review/run.py",
            ),
            (
                "sh ~/.agents/skills/review/run.sh; ls",
                "review",
                "~/.agents/skills/review/run.sh",
            ),
            (
                "sh '/home/me/.agents/skills/review-2/run.sh'",
                "review-2",
                "/home/me/.agents/skills/review-2/run.sh",
            ),
            (
                "sh ~/.agents/skills/review-2/b.sh && sh ~/.agents/skills/review/a.sh",
                "review-2",
                "~/.agents/skills/review-2/b.sh",
            ),
            // 모델이 아는 것은 링크를 풀기 전의 자리일 수 있다.
            (
                "P=\"$HOME/.claude/skills/review/a.sh\"; sh $P",
                "review",
                "$HOME/.claude/skills/review/a.sh",
            ),
            (
                "ls ~/.agents/skills/review",
                "review",
                "~/.agents/skills/review",
            ),
        ] {
            assert_eq!(
                note(command).as_deref(),
                Some(format!("스킬 {id} 의 파일을 실행합니다: {path} — 샌드박스는 네트워크를 막지 않습니다").as_str()),
                "{command}"
            );
        }
        assert_eq!(note("ls -la"), None);

        // 꾸러미의 것도 홈을 줄여 적은 꼴까지 알아본다.
        let store = kits::store("/home/me", None);
        assert!(store.ends_with(kits::PLACE));
        assert!(kits::store("", Some("/local")).ends_with(kits::PLACE));
        let kit = Skill {
            dir: store.join("kit/skills/review"),
            origin: Origin::Bundle,
            ..skill("review")
        };
        for home in ["/home/me", "~", "$HOME", "${HOME}"] {
            let path = format!("{home}/.local/share/openmake-code/bundles/kit/skills/review/a.sh");
            let note = skill_file(&format!("sh \"{path}\" x"), std::slice::from_ref(&kit));
            assert!(
                note.is_some_and(|f| f.skill == "review" && f.path == path),
                "{path}"
            );
        }
        let other = "sh ~/.local/share/openmake-code/bundles/kit2/skills/review/a.sh";
        assert_eq!(skill_file(other, &[kit]), None);
        assert_eq!(note("ls ~/.agents/skills/reviewer"), None);
    }

    #[test]
    fn shadowed_skills_are_told() {
        let skill = |id: &str| Skill {
            id: id.into(),
            dir: PathBuf::from("/s"),
            origin: Origin::User,
            place: None,
            name: None,
            description: String::new(),
            hidden: false,
        };
        let command = Custom {
            name: "look".into(),
            description: String::new(),
            mode: None,
            template: "글".into(),
            origin: Origin::User,
            place: None,
        };
        let skills = [skill("open"), skill("look"), skill("deep")];
        let told = shadowed_notices(&skills, std::slice::from_ref(&command));
        assert_eq!(
            told,
            [
                "스킬 open: 내장 명령과 이름이 같아 /open 로 부를 수 없습니다",
                "스킬 look: 같은 이름의 명령이 있어 /look 는 명령입니다",
            ]
        );
        let gathered = Gathered {
            skills: skills.to_vec(),
            commands: vec![command],
            ..Gathered::default()
        };
        assert!(gathered.shadowed("open") && gathered.shadowed("look"));
        assert!(!gathered.shadowed("deep"));
    }
}
