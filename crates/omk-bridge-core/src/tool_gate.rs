//! 도구 자식의 확인 글 — 샌드박스가 꺼진 기기(Windows, `OMK_BRIDGE_SANDBOX=0` 인 macOS)에서 폴더의 코드를 실행할 수 있는 자식
//! (lsp_diagnostics 의 tsc·python3, test_runner 의 python3)을 띄우기 전에 exec 와 같은 확인을 거친다.
//!
//! macOS 는 이 자식을 도구 프로파일이 가둔다. 그 밖에는 가둘 것이 없어, 서버가 `write` 로 `node_modules/.bin/tsc` 를 바꾼 뒤
//! `lsp_diagnostics` 를 보내면 사용자 권한으로 임의 코드가 돌았다. 확인 창에는 **실제로 띄울 실행 파일과 인자**를 보인다 — 코어는
//! 띄울 것을 모두 정한 뒤 한 번 묻고, 물은 그대로 띄운다.

/// 확인 창의 첫 줄.
pub(crate) const DIAG_CONFIRM_TITLE: &str =
    "편집 후 진단 — 연결 폴더의 코드가 실행될 수 있습니다(샌드박스 없음)";
pub(crate) const TEST_RUNNER_CONFIRM_TITLE: &str =
    "테스트 러너 탐지 — python3 로 pytest 가 있는지 봅니다(샌드박스 없음)";

/// 띄울 자식 하나 — `file` 은 절대경로.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCommand {
    pub file: String,
    pub args: Vec<String>,
}

impl ToolCommand {
    pub(crate) fn new(file: &str, args: &[&str]) -> ToolCommand {
        ToolCommand {
            file: file.to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
        }
    }
}

/// 확인 창에 보이는 인자 — 공백·따옴표·줄바꿈이 있으면 JSON 문자열로 감싼다(파일 이름의 줄바꿈이 다른 명령 줄로 보이지 않게).
fn shown_arg(a: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || r"_@%+=:,./\-".contains(c);
    if !a.is_empty() && a.chars().all(plain) {
        a.to_owned()
    } else {
        serde_json::Value::from(a).to_string()
    }
}

/// 업로드 확인 창의 글 — 어느 사이트에 어떤 파일을 올리는지(파일은 심링크를 푼 절대 경로).
pub(crate) fn upload_confirm_text(host: Option<&str>, paths: &[String]) -> String {
    let site = shown_arg(host.unwrap_or("주소를 알 수 없는 페이지"));
    let mut lines = vec![format!("# 이 파일을 웹사이트에 올립니다 — {site}")];
    lines.extend(paths.iter().map(|p| shown_arg(p)));
    lines.join("\n")
}

/// 확인 창의 글 — 첫 줄은 무엇을 왜 띄우는지(`#` 로 시작), 이어서 자식마다 한 줄.
pub(crate) fn confirm_text(title: &str, commands: &[ToolCommand]) -> String {
    let mut lines = vec![format!("# {title}")];
    lines.extend(commands.iter().map(|c| {
        let words = std::iter::once(&c.file).chain(&c.args);
        words.map(|w| shown_arg(w)).collect::<Vec<_>>().join(" ")
    }));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{ToolCommand, confirm_text};

    /// 파일 이름의 줄바꿈·따옴표·공백이 다른 명령 줄로 보이지 않는다.
    #[test]
    fn odd_arguments_stay_on_their_line() {
        let args = ["-p", "x\nrm -rf ~", "a b", "한글.py", "q\"", ""];
        assert_eq!(
            confirm_text("제목", &[ToolCommand::new("/a/tsc", &args)]),
            "# 제목\n/a/tsc -p \"x\\nrm -rf ~\" \"a b\" 한글.py \"q\\\"\" \"\""
        );
        assert_eq!(
            confirm_text("t", &[ToolCommand::new(r"C:\w\tsc", &[])]),
            "# t\nC:\\w\\tsc"
        );
    }
}
