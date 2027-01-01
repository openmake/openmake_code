//! 엔진이 하는 말([`Said`])을 앱의 말로. 엔진의 글은 터미널의 것이라 앱에 없는 옵션과 명령을 시킨다 — 이름으로 앱의 문구를 고르고, 값은 문장에
//! 끼우지 않고 곁에 둔다. 모르는 이름이면 받은 글을 그대로 보인다.

use omk_desk::front::Said;

use crate::chat::model::Action;
use crate::key;
use crate::l10n::{Given, Line, Strings, Text, Told};

/// 읽은 것이 이 PC 밖으로 나간다는 알림. 먼저 보인다.
pub fn leaves_this_pc(name: &str) -> bool {
    matches!(
        name,
        "remote" | "external_model" | "remote_talk" | "external_model_talk" | "external_subagent"
    )
}

/// 이 이름으로 멈췄을 때 사용자가 할 일.
pub fn action(name: &str) -> Option<Action> {
    match name {
        "step_limit" => Some(Action::Resume),
        "same_failure" | "same_result" => Some(Action::Retry),
        _ => mends_in_connect(name).then_some(Action::Connect),
    }
}

/// 이 이름으로 멈췄으면 모델 연결 창에서 고칠 수 있다.
fn mends_in_connect(name: &str) -> bool {
    [
        "link",
        "key",
        "offline",
        "offline_port",
        "offline_slow",
        "not_found",
        "not_found_v1",
        "turned_down",
        "server_error",
        "no_model",
        "many_models",
    ]
    .contains(&name)
}

pub fn line(said: &Said, s: &Strings) -> Line {
    match told(said) {
        Some(told) => s.line(&told),
        None => uncolored(&said.text).into(),
    }
}

/// 앱의 문구. 앱에서 할 수 없는 일이면 그렇다고 적고 터미널의 명령을 곁에 준다.
pub fn told(said: &Said) -> Option<Told> {
    let nth = |i: usize| said.given.get(i).cloned().unwrap_or_default();
    // 문장의 끝이 값의 이름을 말한다.
    let all = || said.given.iter().cloned().map(|g| Given::Got(None, g));
    // 이름을 하나씩 단다. 값이 더 오면 앞의 이름을 잇는다.
    let named = |names: &[&'static str]| -> Vec<Given> {
        let names = names.iter().chain(names.last().into_iter().cycle());
        (said.given.iter().cloned().zip(names))
            .map(|(g, &name)| Given::Got(Some(name), g))
            .collect()
    };
    let own = |name: &'static str, path: &str| vec![Given::Got(Some(name), path.to_owned())];
    let run = |k: &'static str| Given::Run(Text::key(k));
    let to_open = || run(key!("said.command.open"));
    let (text, given) = match said.name {
        // 자료가 나간다.
        "remote" | "external_model" => (Text::key(key!("said.remote")), all().collect()),
        "remote_talk" | "external_model_talk" => {
            (Text::key(key!("said.remoteTalk")), all().collect())
        }
        "external_subagent" => (Text::key(key!("said.remoteSubagent")), all().collect()),
        "insecure_http" => (
            Text::key(key!("said.insecure")),
            named(&[key!("connect.address")]),
        ),
        "server_exposed" => (Text::key(key!("said.exposed")), all().collect()),
        // 지키지 못한다.
        "unconfined_key" => (
            Text::key(key!("said.keyFile")),
            own(key!("said.from.file"), "~/.openmake/providers.json"),
        ),
        "short_key" => (Text::key(key!("said.shortKey")), vec![]),
        "old_providers" => (
            Text::with(key!("said.oldFiles"), nth(0)),
            own(key!("said.from.folder"), "~/.openmake/broken"),
        ),
        "old_providers_stuck" => (Text::key(key!("said.oldFilesStuck")), all().collect()),
        "mcp_off" => (Text::key(key!("said.mcpOff")), all().collect()),
        "mcp_broken" => (
            Text::key(key!("said.mcpBroken")),
            named(&[key!("said.from.mcp")]),
        ),
        // 모델 연결.
        "offline" => (
            Text::key(key!("said.offline")),
            named(&[key!("connect.address")]),
        ),
        "offline_port" => (
            Text::key(key!("said.offlinePort")),
            named(&[key!("connect.address")]),
        ),
        "offline_slow" => (
            Text::key(key!("said.offlineSlow")),
            named(&[key!("connect.address")]),
        ),
        "key" => (Text::key(key!("chat.key.refused")), vec![]),
        "not_found" => (
            Text::key(key!("said.notFound")),
            named(&[key!("connect.address"), key!("connect.model")]),
        ),
        "not_found_v1" => (
            Text::key(key!("said.notFoundV1")),
            named(&[key!("connect.address"), key!("connect.model")]),
        ),
        "turned_down" => (
            Text::key(key!("said.turnedDown")),
            named(&[key!("said.from.server")]),
        ),
        "server_error" => (
            Text::with(key!("said.serverError"), nth(0)),
            (said.given.iter().skip(1).cloned())
                .map(|g| Given::Got(Some(key!("said.from.server")), g))
                .collect(),
        ),
        "no_model" => (Text::key(key!("said.noModel")), vec![]),
        "many_models" => (Text::key(key!("said.manyModels")), vec![]),
        // 답.
        "auto_edit" => (Text::key(key!("chat.autoEdit")), vec![]),
        "step_limit" => (Text::key(key!("chat.stepLimit")), vec![]),
        "same_failure" => (
            Text::with(key!("said.sameFailure"), nth(1)),
            vec![Given::Got(None, nth(0))],
        ),
        "same_result" => (
            Text::with(key!("said.sameResult"), nth(1)),
            vec![Given::Got(None, nth(0))],
        ),
        "cut_off" => (Text::key(key!("said.cutOff")), vec![]),
        // 저장한 대화.
        "not_moved" => (Text::key(key!("said.notMoved")), vec![]),
        "session_busy" => (Text::key(key!("said.sessionBusy")), vec![]),
        "session_elsewhere" => (Text::key(key!("said.sessionElsewhere")), vec![]),
        "session_gone" => (Text::key(key!("said.sessionGone")), vec![]),
        "session_folder_gone" => (Text::key(key!("said.sessionFolderGone")), vec![]),
        "session" => (Text::key(key!("said.sessionPartly")), all().collect()),
        "undo" => (Text::key(key!("said.undoPartly")), all().collect()),
        "session_unopened" => (Text::key(key!("said.sessionUnopened")), all().collect()),
        // 받은 확장. 허락을 적은 파일 하나를 셋이 함께 본다.
        "folder_trust" | "bundle_trust" | "mcp_trust" => {
            (Text::key(key!("said.trust")), all().collect())
        }
        "folder_changed" => (
            Text::key(key!("said.folderChanged")),
            vec![run(key!("said.command.forget"))],
        ),
        "folder_denied" => (
            Text::key(key!("said.folderDenied")),
            vec![run(key!("said.command.forget")), to_open()],
        ),
        "folder_unasked" => (Text::key(key!("said.folderUnasked")), vec![to_open()]),
        "folder_home" => (Text::key(key!("said.folderHome")), vec![]),
        "bundle_changed" => (
            Text::key(key!("said.bundleChanged")),
            all().chain([run(key!("said.command.bundle"))]).collect(),
        ),
        "bundle_mcp" => (Text::key(key!("said.bundleMcp")), all().collect()),
        "mcp_unread" => (Text::key(key!("said.mcpUnread")), all().collect()),
        "mcp_comments" => (Text::key(key!("said.mcpComments")), vec![]),
        "mcp_home" => (Text::key(key!("said.mcpHome")), all().collect()),
        "mcp_same" => (Text::key(key!("said.mcpSame")), all().collect()),
        "mcp_unconfined" => (Text::key(key!("said.mcpUnconfined")), all().collect()),
        "mcp_denied" => (
            Text::key(key!("said.mcpDenied")),
            all()
                .chain([run(key!("said.command.forget")), to_open()])
                .collect(),
        ),
        "mcp_denied_bundle" => (
            Text::key(key!("said.mcpDenied")),
            all()
                .chain([run(key!("said.command.bundle")), to_open()])
                .collect(),
        ),
        "mcp_unasked" => (
            Text::key(key!("said.mcpUnasked")),
            all().chain([to_open()]).collect(),
        ),
        "extension_more" => (Text::with(key!("said.extensionMore"), nth(0)), vec![]),
        // 읽지 못한 명령과 스킬. 문장의 끝이 값의 이름을 말한다.
        "command_too_many" => (Text::with(key!("said.commandTooMany"), nth(0)), vec![]),
        "command_ignored_key" => (
            Text::key(key!("said.commandIgnoredKey")),
            named(&[key!("said.from.command"), key!("said.from.key")]),
        ),
        "skill_too_many" => (Text::with(key!("said.skillTooMany"), nth(0)), vec![]),
        "command_bad_name" => (Text::key(key!("said.commandBadName")), all().collect()),
        "command_builtin" => (Text::key(key!("said.commandBuiltin")), all().collect()),
        "command_front_open" => (Text::key(key!("said.commandFrontOpen")), all().collect()),
        "command_front_big" => (Text::key(key!("said.commandFrontBig")), all().collect()),
        "command_description_skipped" => (
            Text::key(key!("said.commandDescriptionSkipped")),
            all().collect(),
        ),
        "command_agent_not_plan_build" => (
            Text::key(key!("said.commandAgentNotPlanBuild")),
            all().collect(),
        ),
        "command_agent_line_unread" => (
            Text::key(key!("said.commandAgentLineUnread")),
            all().collect(),
        ),
        "command_build_not_mine" => (Text::key(key!("said.commandBuildNotMine")), all().collect()),
        "command_empty_template" => (
            Text::key(key!("said.commandEmptyTemplate")),
            all().collect(),
        ),
        "command_unreadable" => (Text::key(key!("said.commandUnreadable")), all().collect()),
        "command_link" => (Text::key(key!("said.commandLink")), all().collect()),
        "command_not_file" => (Text::key(key!("said.commandNotFile")), all().collect()),
        "command_too_big" => (Text::key(key!("said.commandTooBig")), all().collect()),
        "command_not_utf8" => (Text::key(key!("said.commandNotUtf8")), all().collect()),
        "skill_linked" => (Text::key(key!("said.skillLinked")), all().collect()),
        "skill_bad_name" => (Text::key(key!("said.skillBadName")), all().collect()),
        "skill_twice" => (Text::key(key!("said.skillTwice")), all().collect()),
        "skill_no_folder" => (Text::key(key!("said.skillNoFolder")), all().collect()),
        "skill_no_file" => (Text::key(key!("said.skillNoFile")), all().collect()),
        "skill_unreadable" => (Text::key(key!("said.skillUnreadable")), all().collect()),
        "skill_not_file" => (Text::key(key!("said.skillNotFile")), all().collect()),
        "skill_too_big" => (Text::key(key!("said.skillTooBig")), all().collect()),
        "skill_not_utf8" => (Text::key(key!("said.skillNotUtf8")), all().collect()),
        "skill_front_open" => (Text::key(key!("said.skillFrontOpen")), all().collect()),
        "skill_front_big" => (Text::key(key!("said.skillFrontBig")), all().collect()),
        "skill_description_unread" => (
            Text::key(key!("said.skillDescriptionUnread")),
            all().collect(),
        ),
        "skill_no_description" => (Text::key(key!("said.skillNoDescription")), all().collect()),
        "skill_private" => (Text::key(key!("said.skillPrivate")), all().collect()),
        // 연결 파일.
        "file_private" => (
            Text::key(key!("connect.err.filePrivate")),
            // 엔진이 만든 `chmod` 한 줄이다.
            (said.given.iter().cloned())
                .map(|g| Given::Run(Text::Raw(g)))
                .collect(),
        ),
        "file_busy" => (Text::key(key!("connect.err.fileBusy")), vec![]),
        "file_gone" => (Text::key(key!("connect.err.gone")), vec![]),
        _ => return None,
    };
    Some(Told { text, given })
}

/// 터미널용 실행 파일은 앱에 들어 있지 않다. 그 명령을 주는 첫 줄 바로 뒤에 한 번만 말한다.
pub fn needs_cli(lines: &mut Vec<Line>, s: &Strings) {
    let first = lines
        .iter()
        .position(|l| (l.given.iter()).any(|g| g.run && g.text.starts_with("openmake-code ")));
    if let Some(i) = first {
        let need = Line {
            text: s.get(key!("said.needsCli")).to_owned(),
            guide: true,
            ..Line::default()
        };
        lines.insert(i + 1, need);
    }
}

/// 터미널의 색을 뗀다. 받은 글의 제어 문자는 이미 보이는 꼴이라, 남은 `ESC [ … 글자` 는 프로그램이 넣은 것뿐이다.
fn uncolored(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("\x1b[") {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 2..];
        rest = tail
            .find(|c: char| ('@'..='~').contains(&c))
            .map_or("", |end| &tail[end + 1..]);
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::l10n::Lang;

    #[test]
    fn terminal_colors_do_not_reach_the_app() {
        assert_eq!(uncolored("\x1b[33m주의: a\x1b[0m b"), "주의: a b");
        assert_eq!(uncolored("a\x1b[1"), "a");
    }

    /// 새 이름이나 이름 없는 말도 빈 줄이 되지 않는다.
    #[test]
    fn an_unknown_name_shows_the_text_as_it_came() {
        let en = Strings::new(Lang::En);
        for name in ["", "from_a_later_version"] {
            let said = Said::new(name, &["값"], "\x1b[33m주의: 글\x1b[0m");
            assert_eq!(line(&said, &en), Line::from("주의: 글"));
        }
    }

    /// 받은 값은 문장에 섞이지 않고, 숨은 글자가 드러난다.
    #[test]
    fn what_to_do_follows_why_it_stopped() {
        assert_eq!(action("step_limit"), Some(Action::Resume));
        assert_eq!(action("same_failure"), Some(Action::Retry));
        assert_eq!(action("same_result"), Some(Action::Retry));
        assert_eq!(action("key"), Some(Action::Connect));
        assert_eq!(action("없는 이름"), None);
    }

    #[test]
    fn given_values_stay_beside_the_words() {
        let en = Strings::new(Lang::En);
        let url = "https://m.example.com/\u{202e}v1";
        let shown = line(&Said::new("remote", &[url], "터미널"), &en);
        assert_eq!(shown.text, en.get("said.remote"));
        assert_eq!(shown.given.len(), 1);
        assert!(!shown.given[0].text.contains('\u{202e}'), "{shown:?}");
        let many = line(&Said::new("same_failure", &["exec", "3"], "터미널"), &en);
        assert!(
            many.text.contains(" 3 ") && !many.text.contains("exec"),
            "{many:?}"
        );
        assert_eq!(many.given.len(), 1);
        assert_eq!(many.given[0].text, "exec");
    }

    /// 받은 글에는 누구의 무엇인지가 적힌다 — 칸의 이름이거나, 값을 부르는 문장의 끝이다. 명령의 칸에 받은 글은 가지 않는다.
    #[test]
    fn what_was_received_is_named_and_is_never_a_command() {
        const ORDER: &str = "openmake-code agent trust forget /";
        let source = include_str!("said.rs").split("#[cfg(test)]").next();
        let names: Vec<&str> = (source.unwrap_or_default().split('"').skip(1).step_by(2))
            .filter(|s| s.chars().all(|c| c.is_ascii_lowercase() || c == '_') && !s.is_empty())
            .collect();
        assert!(names.len() > 40, "{names:?}");
        for lang in Lang::ALL {
            let s = Strings::new(lang);
            for name in &names {
                // `file_private` 의 값은 엔진이 만든 명령이다.
                if *name == "file_private" {
                    continue;
                }
                let line = line(&Said::new(name, &[ORDER, ORDER, ORDER], ""), &s);
                let named = line.text.ends_with([':', '：']);
                for g in line.given {
                    assert!(!g.run || g.text != ORDER, "{lang:?} {name}");
                    assert!(g.run || g.from.is_some() || named, "{lang:?} {name}");
                }
            }
        }
    }

    /// 앱에 없는 실행 파일의 명령을 주면 그렇다고 한 번만 말한다. 받은 글이 그 명령을 흉내 내도 마찬가지다.
    #[test]
    fn the_terminal_program_is_asked_for_once() {
        let s = Strings::new(Lang::Ko);
        let say = |name, given: &[&str]| line(&Said::new(name, given, ""), &s);
        let need = s.get("said.needsCli");
        let mut lines = vec![
            say("remote", &["https://m.example.com"]),
            say("folder_denied", &[]),
            say("mcp_unasked", &["a", "opencode.json"]),
        ];
        needs_cli(&mut lines, &s);
        assert_eq!(lines.len(), 4);
        assert_eq!((lines[2].text.as_str(), lines[2].guide), (need, true));
        assert_eq!(lines.iter().filter(|l| l.guide).count(), 1);
        let mut none = vec![
            say("turned_down", &["openmake-code agent trust forget /"]),
            say("file_private", &["chmod 600 /home/a/providers.json"]),
        ];
        needs_cli(&mut none, &s);
        assert_eq!(none.len(), 2);
    }

    /// 읽지 못한 명령·스킬의 까닭은 화면의 언어로 나온다 — 터미널의 한국어 글을 그대로 붙이지 않는다.
    #[test]
    fn why_a_command_or_a_skill_was_not_read_follows_the_language() {
        const TERMINAL: &str = "명령 x: 터미널의 글";
        let source = include_str!("said.rs").split("#[cfg(test)]").next();
        let names: Vec<&str> = (source.unwrap_or_default().split('"').skip(1).step_by(2))
            .filter(|s| s.starts_with("command_") || s.starts_with("skill_"))
            .collect();
        assert_eq!(names.len(), 31, "{names:?}");
        let hangul = |s: &str| s.chars().any(|c| ('가'..='힣').contains(&c));
        for name in names {
            let said = Said::new(name, &["7", "model"], TERMINAL);
            let (ko, en) = (
                line(&said, &Strings::new(Lang::Ko)),
                line(&said, &Strings::new(Lang::En)),
            );
            assert!(
                hangul(&ko.text) && !ko.text.contains(TERMINAL),
                "{name}: {ko:?}"
            );
            assert!(!hangul(&en.text), "{name}: {en:?}");
            for l in [ko, en] {
                let beside: Vec<&str> = l.given.iter().map(|g| &*g.text).collect();
                assert!(
                    l.text.contains('7') || beside.contains(&"7"),
                    "{name}: {l:?}"
                );
                assert!(!beside.contains(&TERMINAL), "{name}");
            }
        }
    }

    /// 꾸러미의 폴더와 대화의 폴더는 다른 곳이다. 한 알림에서 같은 이름으로 부르지 않는다.
    #[test]
    fn two_folders_have_two_names() {
        for lang in Lang::ALL {
            let s = Strings::new(lang);
            let told = line(&Said::new("mcp_denied_bundle", &["a", "b"], ""), &s);
            let folders: Vec<&str> = (told.given.iter().filter(|g| g.run))
                .filter_map(|g| g.text.split('<').nth(1))
                .collect();
            assert_eq!(folders.len(), 2, "{told:?}");
            assert_ne!(folders[0], folders[1], "{lang:?}");
        }
    }
}
