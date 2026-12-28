//! 사용자 명령 — 폴더의 `*.md`가 `/이름` 명령이 된다. 템플릿의 자리 표시만 채운다.

use std::io::Read;
use std::path::{Path, PathBuf};

use omk_agent::{Access, Origin, Place, split_frontmatter};
use omk_bridge_host::visible;

pub const FILE_MAX: u64 = 64 * 1024;
/// 프로그램의 명령과 짧은 설명 — CLI 의 `HELP` 와 같은 것이어야 한다(시험이 본다). 사용자 명령은 이 이름을 쓰지 못한다.
pub const COMMANDS: [(&str, &str); 17] = [
    ("/help", "명령 목록"),
    ("/model", "모델 목록을 보거나 바꾼다"),
    ("/plan", "계획 모드 — 읽기만 한다"),
    ("/build", "계획 모드를 끝낸다"),
    ("/mcp", "MCP 서버의 상태"),
    ("/clear", "새 세션을 시작한다"),
    ("/compact", "앞부분을 요약해 컨텍스트를 비운다"),
    (
        "/sessions",
        "이 폴더에 저장된 세션. /sessions <말> 은 찾는다",
    ),
    ("/provider", "지금 연결과 저장된 제공자"),
    ("/undo", "마지막 질문에서 바뀐 파일을 되돌린다"),
    ("/redo", "되돌린 것을 다시 한다"),
    ("/diff", "바뀐 파일의 차이"),
    ("/todo", "모델이 적은 할 일"),
    ("/skills", "설치된 스킬"),
    ("/servers", "띄운 서버. /servers stop <이름> 은 끝낸다"),
    ("/open", "띄운 서버의 주소를 연다. /open <주소나 파일>"),
    ("/exit", "끝낸다"),
];

/// 폴더 하나에서 보는 명령의 수.
const COMMANDS_MAX: usize = 1_000;
/// 설명의 상한(글자) — 목록의 한 줄이다.
const DESCRIPTION_MAX: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Custom {
    pub name: String,
    pub description: String,
    pub mode: Option<Access>,
    pub template: String,
    pub origin: Origin,
    /// 받은 것이면 온 곳.
    pub place: Option<Place>,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// 폴더의 `*.md` — 깊이 2까지. `builtin`은 내장 명령의 이름들. 둘째는 알릴 글.
pub fn load(dir: &Path, origin: Origin, builtin: &[&str]) -> (Vec<Custom>, Vec<String>) {
    let mut out = Vec::new();
    let mut notices = Vec::new();
    let mut files = Vec::new();
    collect(dir, None, &mut files);
    files.sort();
    if files.len() > COMMANDS_MAX {
        notices.push(format!("명령이 {COMMANDS_MAX}개를 넘어 앞의 것만 봅니다"));
        files.truncate(COMMANDS_MAX);
    }
    for (name, path) in files {
        // 규칙에 어긋난 이름은 파일 이름 그대로다 — 알릴 때는 보이는 꼴로.
        let shown = visible::line(&name);
        match load_one(&name, &path, origin, builtin) {
            Ok((command, told)) => {
                notices.extend(told.iter().map(|t| format!("명령 {shown}: {t}")));
                out.push(command);
            }
            Err(why) => notices.push(format!("명령 {shown}: {why}")),
        }
    }
    (out, notices)
}

/// 명령 하나와 알릴 것들. 쓰지 않는 것은 `Err`(까닭).
fn load_one(
    name: &str,
    path: &Path,
    origin: Origin,
    builtin: &[&str],
) -> Result<(Custom, Vec<String>), String> {
    if !name.split(':').all(valid_name) {
        return Err("이름이 규칙에 어긋나 쓰지 않습니다".to_owned());
    }
    if builtin.contains(&name) {
        return Err("내장 명령과 같아 쓰지 않습니다".to_owned());
    }
    let text = read_text(path)?;
    let (front, skipped) = split_frontmatter(&text)
        .map_err(|e| format!("프론트매터를 읽지 못해 쓰지 않습니다 — {e}"))?;
    let mut told = Vec::new();
    for key in ["model", "subagent", "subtask"] {
        if front.fields.contains_key(key) || skipped.iter().any(|k| k == key) {
            told.push(format!("{key} 는 읽지 않습니다"));
        }
    }
    if skipped.iter().any(|k| k == "description") {
        told.push("description 의 꼴을 읽지 못해 건너뜁니다".to_owned());
    }
    // 읽지 못한 것을 없는 것으로 보면, 읽기만 하려던 명령이 고칠 수 있는 채로 돈다.
    let unread_agent = || "agent 가 plan·build 가 아니라 쓰지 않습니다".to_owned();
    if skipped.iter().any(|k| k == "agent") {
        return Err(unread_agent());
    }
    if front.unread("agent") {
        return Err(
            "agent 를 적은 줄을 읽지 못해 쓰지 않습니다 — 줄 맨 앞에 소문자로 agent: 라고 적습니다"
                .to_owned(),
        );
    }
    let mode = match front.fields.get("agent").map(|v| v.trim()) {
        None => None,
        Some("plan") => Some(Access::ReadOnly),
        Some("build") if origin == Origin::User => Some(Access::Full),
        // 받은 저장소의 글이 모드를 넓히지 못한다(D16).
        Some("build") => {
            told.push("사용자의 것이 아니어서 agent: build 를 읽지 않습니다".to_owned());
            None
        }
        Some(_) => return Err(unread_agent()),
    };
    let template = front.body.trim().to_owned();
    if template.is_empty() {
        return Err("보낼 글이 없어 쓰지 않습니다".to_owned());
    }
    let given = front.fields.get("description").map(|d| one_line(d));
    let description = match given.filter(|d| !d.is_empty()) {
        Some(d) => d.chars().take(DESCRIPTION_MAX).collect(),
        None => one_line(template.lines().next().unwrap_or(""))
            .chars()
            .take(60)
            .collect(),
    };
    let command = Custom {
        name: name.to_owned(),
        description,
        mode,
        template,
        origin,
        place: None,
    };
    Ok((command, told))
}

pub fn one_line(text: &str) -> String {
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    spaced.trim().to_owned()
}

/// 일반 파일만 — 링크는 따라가지 않고, FIFO·장치는 열지 않는다(멈출 수 있다). 읽는 동안에도 상한을 센다.
pub fn read_text(path: &Path) -> Result<String, String> {
    let unreadable = |_| "읽지 못해 쓰지 않습니다".to_owned();
    let meta = std::fs::symlink_metadata(path).map_err(unreadable)?;
    if meta.file_type().is_symlink() {
        return Err("링크는 따라가지 않습니다".to_owned());
    }
    if !meta.is_file() {
        return Err("파일이 아니라 쓰지 않습니다".to_owned());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(FILE_MAX + 1).read_to_end(&mut bytes))
        .map_err(unreadable)?;
    if bytes.len() as u64 > FILE_MAX {
        return Err("파일이 너무 커서 쓰지 않습니다".to_owned());
    }
    String::from_utf8(bytes).map_err(|_| "UTF-8 글이 아니라 쓰지 않습니다".to_owned())
}

/// `x.md` 의 이름 `x`. 대문자가 섞인 확장자(`x.MD`)는 이름 그대로다 — 점이 있어 규칙에 어긋난다고 알리게 된다.
pub fn md_name(file: &str) -> Option<&str> {
    let odd = || file.to_ascii_lowercase().ends_with(".md").then_some(file);
    file.strip_suffix(".md").or_else(odd)
}

/// 명령 파일과 하위 폴더 한 겹. 링크인 폴더는 이름만 올린다 — 읽을 때 링크라고 알린다.
fn collect(dir: &Path, group: Option<&str>, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        // 링크를 따라가지 않는 종류다.
        let kind = entry.file_type();
        let linked_folder = kind.as_ref().is_ok_and(|k| k.is_symlink()) && path.is_dir();
        if group.is_none() && kind.is_ok_and(|k| k.is_dir()) {
            collect(&path, Some(&file_name), out);
        } else if let Some(stem) = md_name(&file_name).or(linked_folder.then_some(&file_name)) {
            let name = match group {
                Some(g) => format!("{g}:{stem}"),
                None => stem.to_owned(),
            };
            out.push((name, path));
        }
    }
}

/// 따옴표로 묶인 낱말은 하나로(따옴표는 뗀다). 닫히지 않은 따옴표는 끝까지 한 낱말이다.
/// 낱말 가운데의 따옴표는 글자다 — `don't` 뒤가 모두 한 낱말이 되지 않는다.
pub fn split_args(args: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in args.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if !started && (c == '"' || c == '\'') => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            None => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(current);
    }
    out
}

/// `$ARGUMENTS`·`$1`…`$9`. 이스케이프는 없다 — `\$1`의 `$1`도 바뀐다. 가장 큰 번호가 나머지 낱말을 모두 받는다 —
/// `$ARGUMENTS`가 함께 있으면 전체를 이미 받으므로 그 낱말만이다. 채운 글은 다시 채우지 않는다.
pub fn expand(template: &str, args: &str) -> String {
    let words = split_args(args);
    let mut max_used = 0;
    let mut scan = template;
    while let Some(at) = scan.find('$') {
        let rest = &scan[at + 1..];
        if let Some(c) = rest.chars().next()
            && c.is_ascii_digit()
            && c != '0'
        {
            max_used = max_used.max(c as usize - '0' as usize);
        }
        scan = rest;
    }
    let whole = template.contains("$ARGUMENTS");
    if !whole && max_used == 0 {
        return if args.trim().is_empty() {
            template.to_owned()
        } else {
            format!("{template}\n\n{args}")
        };
    }
    let mut out = String::new();
    let mut rest = template;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if let Some(tail) = after.strip_prefix("ARGUMENTS") {
            out.push_str(args);
            rest = tail;
        } else if let Some(c) = after
            .chars()
            .next()
            .filter(|c| c.is_ascii_digit() && *c != '0')
        {
            let n = c as usize - '0' as usize;
            if n == max_used && !whole {
                out.push_str(&words.get(n - 1..).unwrap_or_default().join(" "));
            } else if let Some(word) = words.get(n - 1) {
                out.push_str(word);
            }
            rest = &after[c.len_utf8()..];
        } else {
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// 템플릿에 `` !`…` ``가 있는가 — 돌리지 않는다고 알리는 데 쓴다.
pub fn has_shell(template: &str) -> bool {
    template
        .split_once("!`")
        .is_some_and(|(_, rest)| rest.contains('`'))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn expand_table() {
        assert_eq!(expand("검토: $ARGUMENTS", "a b"), "검토: a b");
        assert_eq!(expand("$1 을 $2 로", "x y"), "x 을 y 로");
        assert_eq!(expand("$1 을 $2 로", "x y z"), "x 을 y z 로");
        assert_eq!(expand("$1 을 $2 로", "x"), "x 을  로");
        assert_eq!(
            expand("$1 그리고 $ARGUMENTS", "\"a b\" c"),
            "a b 그리고 \"a b\" c"
        );
        assert_eq!(expand("고정 글", "a"), "고정 글\n\na");
        assert_eq!(expand("고정 글", ""), "고정 글");
        assert_eq!(expand("$10", "x"), "x0");
        assert_eq!(expand("값은 \\$1", "x"), "값은 \\x");
        assert_eq!(split_args("\"a b\" 'c d' e"), ["a b", "c d", "e"]);
        assert_eq!(split_args("\"열린"), ["열린"]);
        assert!(has_shell("!`ls`"));
        assert!(!has_shell("그냥 글") && !has_shell("닫히지 않은 !`ls"));
        assert_eq!(split_args("don't stop '' x"), ["don't", "stop", "", "x"]);
        // 인자에 든 자리 표시는 글자다.
        assert_eq!(expand("$1 / $2", "'$2' b"), "$2 / b");
    }

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// (파일, 내용)들로 만든 임시 폴더.
    fn folder(tag: &str, files: &[(&str, &str)]) -> Tmp {
        let d = std::env::temp_dir().join(format!("omk-cmd-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for (name, text) in files {
            let path = d.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Tmp(d)
    }

    fn names(commands: &[Custom]) -> Vec<&str> {
        commands.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn load_rules() {
        let t = folder(
            "rules",
            &[
                (
                    "review.md",
                    "---\ndescription: 검토\nagent: build\nmodel: x\nsubtask: [a]\n---\n검토해: $ARGUMENTS\n",
                ),
                ("look.md", "---\nagent: plan\n---\n둘러봐\n둘째 줄\n"),
                (
                    "odd.md",
                    "---\nagent: other\ndescription: |\n  첫\n  둘\n---\n글\n",
                ),
                ("upper.md", "---\nagent: Plan\n---\n글\n"),
                ("upperkey.md", "---\nAgent: plan\n---\n글\n"),
                ("shifted.md", "---\ndescription: d\n agent: plan\n---\n글\n"),
                ("listed.md", "---\nagent:\n  - plan\n---\n글\n"),
                (
                    "noted.md",
                    "---\nagent: plan # 읽기만\ndescription: |\n  첫\n  둘\n---\n글\n",
                ),
                ("help.md", "도움말\n"),
                ("git/commit.md", "커밋해\n"),
                ("git/deep/x.md", "너무 깊다\n"),
                ("Bad.md", "글\n"),
                ("caps.MD", "글\n"),
                ("notes.txt", "글\n"),
                ("empty.md", "---\ndescription: x\n---\n\n"),
                ("open.md", "---\na: b\n"),
                ("big.md", &"x".repeat(FILE_MAX as usize + 1)),
                ("note.txt", "명령이 아니다\n"),
            ],
        );
        let (commands, notices) = load(&t.0, Origin::Project, &["help"]);
        assert_eq!(names(&commands), ["git:commit", "look", "noted", "review"]);
        assert_eq!(commands[0].description, "커밋해");
        assert_eq!(commands[1].mode, Some(Access::ReadOnly));
        assert_eq!(commands[1].description, "둘러봐");
        assert_eq!(commands[2].description, "첫 둘");
        assert_eq!(commands[2].mode, Some(Access::ReadOnly));
        assert_eq!(commands[3].mode, None, "프로젝트의 build 는 읽지 않는다");
        assert_eq!(commands[3].template, "검토해: $ARGUMENTS");
        for want in [
            "명령 review: model 는 읽지",
            "명령 review: subtask 는 읽지",
            "명령 review: 사용자의 것이 아니어서",
            "명령 odd: agent 가",
            "명령 upper: agent 가",
            "명령 upperkey: agent 를 적은",
            "명령 shifted: agent 를 적은",
            "명령 listed: agent 가",
            "명령 help: 내장 명령",
            "명령 Bad: 이름이",
            "명령 caps.MD: 이름이",
            "명령 empty: 보낼 글이",
            "명령 open: 프론트매터를",
            "명령 big: 파일이 너무 커서",
        ] {
            assert!(
                notices.iter().any(|n| n.starts_with(want)),
                "{want}: {notices:?}"
            );
        }
        assert_eq!(notices.len(), 14, "{notices:?}");
        let (commands, _) = load(&t.0, Origin::Bundle, &["help"]);
        assert_eq!(commands[3].mode, None);
        let (commands, _) = load(&t.0, Origin::User, &["help"]);
        assert_eq!(commands[3].mode, Some(Access::Full));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed_and_names_are_shown() {
        use std::os::unix::fs::symlink;
        let t = folder("links", &[("sub/a.md", "글\n"), ("x\u{1b}[2J.md", "글\n")]);
        symlink(t.0.join("sub/a.md"), t.0.join("linked.md")).unwrap();
        symlink(t.0.join("sub"), t.0.join("folder")).unwrap();
        let (commands, notices) = load(&t.0, Origin::User, &[]);
        assert_eq!(names(&commands), ["sub:a"]);
        assert_eq!(
            notices,
            [
                "명령 folder: 링크는 따라가지 않습니다",
                "명령 linked: 링크는 따라가지 않습니다",
                "명령 x\\x1b[2J: 이름이 규칙에 어긋나 쓰지 않습니다",
            ]
        );
    }
}
