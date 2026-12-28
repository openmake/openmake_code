//! 엔진이 하는 말([`Said`])을 앱의 말로. 엔진의 글은 터미널의 것이라 앱에 없는 옵션과 명령을 시킨다 — 이름으로 앱의 문구를 고르고, 값은 문장에
//! 끼우지 않고 곁에 둔다. 모르는 이름이면 받은 글을 그대로 보인다.

use omk_desk::front::Said;

use crate::key;
use crate::l10n::{Line, Strings, Text, Told};

/// 읽은 것이 이 PC 밖으로 나간다는 알림. 먼저 보인다.
pub fn leaves_this_pc(name: &str) -> bool {
    matches!(
        name,
        "remote" | "external_model" | "remote_talk" | "external_model_talk" | "external_subagent"
    )
}

/// 이 이름으로 멈췄으면 모델 연결 창에서 고칠 수 있다.
pub fn mends_in_connect(name: &str) -> bool {
    [
        "link",
        "key",
        "offline",
        "offline_port",
        "offline_slow",
        "not_found",
        "not_found_v1",
        "turned_down",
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
    let all = || said.given.iter().cloned().map(Text::Raw);
    let to_open = || Text::key(key!("said.command.open"));
    let (text, given) = match said.name {
        // 자료가 나간다.
        "remote" | "external_model" => (Text::key(key!("said.remote")), all().collect()),
        "remote_talk" | "external_model_talk" => {
            (Text::key(key!("said.remoteTalk")), all().collect())
        }
        "external_subagent" => (Text::key(key!("said.remoteSubagent")), all().collect()),
        "insecure_http" => (Text::key(key!("said.insecure")), all().collect()),
        "server_exposed" => (Text::key(key!("said.exposed")), all().collect()),
        // 지키지 못한다.
        "unconfined_key" => (
            Text::key(key!("said.keyFile")),
            vec![Text::Raw("~/.openmake/providers.json".to_owned())],
        ),
        "short_key" => (Text::key(key!("said.shortKey")), vec![]),
        "old_providers" => (
            Text::with(key!("said.oldFiles"), nth(0)),
            vec![Text::Raw("~/.openmake/broken".to_owned())],
        ),
        "old_providers_stuck" => (Text::key(key!("said.oldFilesStuck")), all().collect()),
        "mcp_off" => (Text::key(key!("said.mcpOff")), all().collect()),
        "mcp_broken" => (Text::key(key!("said.mcpBroken")), all().collect()),
        // 모델 연결.
        "offline" => (Text::key(key!("said.offline")), all().collect()),
        "offline_port" => (Text::key(key!("said.offlinePort")), all().collect()),
        "offline_slow" => (Text::key(key!("said.offlineSlow")), all().collect()),
        "key" => (Text::key(key!("chat.key.refused")), vec![]),
        "not_found" => (Text::key(key!("said.notFound")), all().collect()),
        "not_found_v1" => (Text::key(key!("said.notFoundV1")), all().collect()),
        "turned_down" => (Text::key(key!("said.turnedDown")), all().collect()),
        "no_model" => (Text::key(key!("said.noModel")), vec![]),
        "many_models" => (Text::key(key!("said.manyModels")), vec![]),
        // 답.
        "auto_edit" => (Text::key(key!("chat.autoEdit")), vec![]),
        "step_limit" => (Text::key(key!("chat.stepLimit")), vec![]),
        "same_failure" => (
            Text::with(key!("said.sameFailure"), nth(1)),
            vec![Text::Raw(nth(0))],
        ),
        "cut_off" => (Text::key(key!("said.cutOff")), vec![]),
        // 저장한 대화.
        "not_moved" => (Text::key(key!("said.notMoved")), vec![]),
        "session_busy" => (Text::key(key!("said.sessionBusy")), vec![]),
        "session_elsewhere" => (Text::key(key!("said.sessionElsewhere")), vec![]),
        "session_unopened" => (Text::key(key!("said.sessionUnopened")), all().collect()),
        // 받은 확장. 허락을 적은 파일 하나를 셋이 함께 본다.
        "folder_trust" | "bundle_trust" | "mcp_trust" => {
            (Text::key(key!("said.trust")), all().collect())
        }
        "folder_changed" => (
            Text::key(key!("said.folderChanged")),
            vec![Text::key(key!("said.command.forget"))],
        ),
        "folder_denied" => (
            Text::key(key!("said.folderDenied")),
            vec![Text::key(key!("said.command.forget")), to_open()],
        ),
        "folder_unasked" => (Text::key(key!("said.folderUnasked")), vec![to_open()]),
        "folder_home" => (Text::key(key!("said.folderHome")), vec![]),
        "bundle_changed" => (
            Text::key(key!("said.bundleChanged")),
            all()
                .chain([Text::key(key!("said.command.bundle"))])
                .collect(),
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
                .chain([Text::key(key!("said.command.forget")), to_open()])
                .collect(),
        ),
        "mcp_denied_bundle" => (
            Text::key(key!("said.mcpDenied")),
            all()
                .chain([Text::key(key!("said.command.bundle")), to_open()])
                .collect(),
        ),
        "mcp_unasked" => (
            Text::key(key!("said.mcpUnasked")),
            all().chain([to_open()]).collect(),
        ),
        "extension_more" => (Text::with(key!("said.extensionMore"), nth(0)), vec![]),
        // 연결 파일.
        "file_private" => (Text::key(key!("connect.err.filePrivate")), all().collect()),
        "file_busy" => (Text::key(key!("connect.err.fileBusy")), vec![]),
        "file_gone" => (Text::key(key!("connect.err.gone")), vec![]),
        _ => return None,
    };
    Some(Told { text, given })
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
    fn given_values_stay_beside_the_words() {
        let en = Strings::new(Lang::En);
        let url = "https://m.example.com/\u{202e}v1";
        let shown = line(&Said::new("remote", &[url], "터미널"), &en);
        assert_eq!(shown.text, en.get("said.remote"));
        assert_eq!(shown.given.len(), 1);
        assert!(!shown.given[0].contains('\u{202e}'), "{shown:?}");
        let many = line(&Said::new("same_failure", &["exec", "3"], "터미널"), &en);
        assert!(
            many.text.contains(" 3 ") && !many.text.contains("exec"),
            "{many:?}"
        );
        assert_eq!(many.given, ["exec"]);
    }
}
