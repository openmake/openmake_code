//! 확장 모으기 — 사용자 스킬부터. 뒤 작업이 명령·에이전트를 여기에 더한다.

#![allow(dead_code)] // P27b·P29a 가 잇고 뗀다

use std::path::Path;

use omk_agent::{Origin, Skill, scan_skills};
use omk_bridge_core::realpath;
use omk_bridge_host::visible;

use crate::agent_config::inside;

#[derive(Default)]
pub(crate) struct Gathered {
    pub(crate) skills: Vec<Skill>,
    pub(crate) notices: Vec<String>,
    // P29a가 commands·agents를 더한다.
}

/// 쓸 확장을 모은다 — 지금은 사용자 스킬(`~/.agents/skills`, `~/.claude/skills`)뿐이다.
/// 홈이 작업 폴더 안이면 사용자 것이 없다(D17) — 알릴 글을 남긴다. 작업 폴더 안에 있는 스킬도 같은 까닭으로 뺀다:
/// 모델이 고칠 수 있는 글이라 사용자가 둔 것이라고 말할 수 없다.
pub(crate) fn gather(home: &str, folder: &str) -> Gathered {
    let home = Path::new(home);
    // 홈을 모르면 상대 경로가 되어 작업 폴더의 것을 사용자 것으로 읽는다.
    if !home.is_absolute() {
        return Gathered::default();
    }
    if inside(home, folder) {
        return Gathered {
            skills: Vec::new(),
            notices: vec!["홈이 작업 폴더 안에 있어 사용자 스킬을 쓰지 않습니다".to_owned()],
        };
    }
    let dirs = [".agents/skills", ".claude/skills"].map(|d| (home.join(d), Origin::User));
    let (mut skills, notices) = scan_skills(&dirs);
    // 알릴 글에는 규칙에 어긋난 폴더 이름이 그대로 든다.
    let mut notices: Vec<String> = notices.iter().map(|n| visible::line(n)).collect();
    skills.retain(|s| {
        let mine = !inside(&s.dir, folder);
        if !mine {
            notices.push(format!(
                "스킬 {}: 작업 폴더 안에 있어 사용자 스킬로 쓰지 않습니다",
                s.id
            ));
        }
        mine
    });
    Gathered { skills, notices }
}

/// 명령 글에 어느 스킬의 폴더 경로가 들어 있으면 확인 창에 더할 줄. 여럿이면 명령에서 처음 나온 것.
/// 알림이지 경계가 아니다 — `cd` 로 옮기거나 링크를 거치면 지나간다.
pub(crate) fn skill_note(command: &str, skills: &[Skill]) -> Option<String> {
    let home = std::env::home_dir().and_then(|h| realpath::native(h).ok());
    note_from(command, skills, home.as_deref())
}

fn note_from(command: &str, skills: &[Skill], home: Option<&str>) -> Option<String> {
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
        let dir = skill.dir.to_string_lossy();
        let short = home
            .and_then(|h| skill.dir.strip_prefix(h).ok())
            .map(|rest| format!("~/{}", rest.to_string_lossy()));
        for form in [Some(dir.as_ref()), short.as_deref()].into_iter().flatten() {
            if let Some(at) = find_folder(&text, &slashed(form))
                && first.is_none_or(|(was, ..)| at < was)
            {
                first = Some((at, form.len(), &skill.id));
            }
        }
    }
    let (at, len, id) = first?;
    let rest = &command[at + len..];
    let end = rest
        .find(|c: char| c.is_whitespace() || "\"'`;|&<>()".contains(c))
        .unwrap_or(rest.len());
    let path = visible::line(&command[at..at + len + end]);
    Some(format!(
        "스킬 {id} 의 파일을 실행합니다: {path} — 샌드박스는 네트워크를 막지 않습니다"
    ))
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
    use std::path::PathBuf;

    use super::*;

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
    fn agents_folder_wins_and_home_inside_folder_is_skipped() {
        let t = tmp("gather");
        let home = t.0.join("home");
        make(&home.join(".agents/skills"), "agents 쪽");
        make(&home.join(".claude/skills"), "claude 쪽");
        let work = t.0.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let g = gather(home.to_str().unwrap(), work.to_str().unwrap());
        assert_eq!(g.skills.len(), 1);
        assert_eq!(g.skills[0].description, "agents 쪽");
        let g = gather(home.to_str().unwrap(), t.0.to_str().unwrap());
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
        let g = gather(home.to_str().unwrap(), root.to_str().unwrap());
        assert!(g.skills.is_empty());
        assert!(g.notices[0].contains("작업 폴더 안에"), "{:?}", g.notices);
        // 홈을 모르면 아무것도 읽지 않는다.
        assert!(gather("", root.to_str().unwrap()).skills.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn folder_names_are_shown_not_obeyed() {
        let t = tmp("names");
        let home = t.0.join("home");
        std::fs::create_dir_all(home.join(".agents/skills/a\u{1b}[2Jb")).unwrap();
        let work = t.0.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let g = gather(home.to_str().unwrap(), work.to_str().unwrap());
        assert!(g.notices[0].contains("a\\x1b[2Jb"), "{:?}", g.notices);
    }

    #[test]
    fn skill_note_finds_the_path() {
        let skill = |id: &str| Skill {
            id: id.into(),
            dir: PathBuf::from(format!("/home/me/.agents/skills/{id}")),
            origin: Origin::User,
            name: None,
            description: "x".into(),
            hidden: false,
        };
        let skills = [skill("review"), skill("review-2")];
        let note = |command: &str| note_from(command, &skills, Some("/home/me"));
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
        assert_eq!(note("ls ~/.agents/skills/reviewer"), None);
    }
}
