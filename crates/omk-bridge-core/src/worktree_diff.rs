//! worktree diff 에서 자격증명 파일의 **내용**을 뺀다 — TS `worktree-diff.ts`.
//!
//! 변경분은 서버로 가서 저장되고 화면에 보인다. read·code_nav 가 막는 파일이라도 에이전트가 고치거나(추적 파일) 새로 만들면(`add -N`)
//! 내용이 그대로 실렸다. 바뀐 파일 이름을 먼저 뽑아, 자격증명 이름은 본문 diff 에서 빼고 "내용 생략"만 적은 머리를 붙인다.

use crate::code_nav::is_read_restricted;
use crate::constants::DIFF_SECRET_OMITTED_LINE;
use crate::node_path::posix::basename;

/// `git diff --name-status -z` 출력 → 내용을 뺄 경로(레포 맨 위 기준). 항목은 `상태\0경로\0`, 이름 바꾸기·복사(R·C)는
/// `상태\0옛 경로\0새 경로\0`. 이름 바꾸기는 한쪽만 자격증명이어도 둘 다 뺀다 — 한쪽만 빼면 남은 쪽이 전체 내용의 추가·삭제로 나온다.
pub(crate) fn secret_diff_paths(name_status: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut fields = name_status.split('\0');
    while let Some(status) = fields.next() {
        let n = if status.starts_with(['R', 'C']) { 2 } else { 1 };
        let paths: Vec<&str> = fields.by_ref().take(n).collect();
        if paths.iter().any(|p| is_read_restricted(&basename(p))) {
            for p in paths {
                if !out.iter().any(|o| o == p) {
                    out.push(p.to_owned());
                }
            }
        }
    }
    out
}

/// 그 경로들을 뺀 pathspec — 글롭으로 읽히지 않게 글자 그대로(literal), 레포 맨 위 기준(top). 뺄 것이 없으면 빈 목록.
pub(crate) fn exclude_pathspec(paths: &[String]) -> Vec<String> {
    if paths.is_empty() {
        return Vec::new();
    }
    let mut out = vec!["--".to_owned(), ":(top)".to_owned()];
    out.extend(paths.iter().map(|p| format!(":(top,exclude,literal){p}")));
    out
}

/// 이름에 든 제어 문자가 다른 diff 줄로 읽히지 않게 JSON 이스케이프로 바꾼다(TS 의 `JSON.stringify` — DEL 은 그대로다).
fn shown(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    for c in p.chars() {
        if c < ' ' {
            out.push_str(
                serde_json::Value::from(c.to_string())
                    .to_string()
                    .trim_matches('"'),
            );
        } else {
            out.push(c);
        }
    }
    out
}

/// 뺀 파일의 diff 머리 — 화면은 `diff --git a/… b/…` 로 파일을 나누고 본문이 한 줄 이상이어야 보인다.
pub(crate) fn omitted_sections(paths: &[String]) -> String {
    paths
        .iter()
        .map(|p| shown(p))
        .map(|p| format!("diff --git a/{p} b/{p}\n{DIFF_SECRET_OMITTED_LINE}\n"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{exclude_pathspec, omitted_sections, secret_diff_paths};

    #[test]
    fn rename_with_one_secret_side_drops_both() {
        let got = secret_diff_paths("M\0a.txt\0R090\0.env\0b.txt\0A\0k/x.pem\0");
        assert_eq!(got, [".env", "b.txt", "k/x.pem"]);
        assert!(secret_diff_paths("").is_empty());
    }

    #[test]
    fn nothing_to_drop_leaves_git_output_alone() {
        assert!(exclude_pathspec(&[]).is_empty());
        assert_eq!(omitted_sections(&[]), "");
    }

    #[test]
    fn newline_in_name_stays_on_one_line() {
        assert_eq!(
            omitted_sections(&["a\n+x/.env".to_owned()]),
            "diff --git a/a\\n+x/.env b/a\\n+x/.env\n# 내용 생략 — 자격증명 파일\n"
        );
    }
}
