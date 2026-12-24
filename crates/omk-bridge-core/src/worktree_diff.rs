//! worktree diff 에서 자격증명 파일의 **내용**을 뺀다 — TS `worktree-diff.ts`.
//!
//! 변경분은 서버로 가서 저장되고 화면에 보인다. read·code_nav 가 막는 파일이라도 에이전트가 고치거나(추적 파일) 새로 만들면(`add -N`)
//! 내용이 그대로 실렸다. 자격증명 이름은 본문을 빼고 "내용 생략"만 적은 머리를 붙인다.
//!
//! 이름 목록과 본문은 **git 한 번**의 출력(`--raw -p`)에서 나온다 — 두 번 부르면 그 사이 고친 파일이 본문에만 실린다. 출력은 바이트 그대로
//! 견준다 — UTF-8 로 읽으면 깨진 바이트가 든 이름이 달라져 맞지 않는다. 목록의 이름과 맞지 않는 본문은 싣지 않는다(닫히는 쪽).

use std::collections::HashMap;

use crate::code_nav::is_read_restricted;
use crate::constants::{DIFF_SECRET_OMITTED_LINE, GIT_DIFF_FIXED_ARGS};
use crate::node_path::posix::basename;

const HEADER: &[u8] = b"diff --git ";
const UNMERGED: &[u8] = b"* Unmerged path ";

/// [`redact_diff`] 가 읽는 꼴로 내는 diff — 머리의 접두사와 색을 정하는 사용자 설정을 덮는다.
pub(crate) fn worktree_diff_args(base: &str) -> Vec<&str> {
    let mut args = vec!["diff"];
    args.extend(GIT_DIFF_FIXED_ARGS);
    args.extend(["--no-color", "--src-prefix=a/", "--dst-prefix=b/"]);
    args.extend(["--raw", "-p", base]);
    args
}

/// git 이 인용한 이름(`"…"`, C 방식) → 바이트. 인용하지 않은 이름은 그대로.
fn unquote(name: &[u8]) -> Vec<u8> {
    let Some(quoted) = name.strip_prefix(b"\"") else {
        return name.to_vec();
    };
    let mut rest = quoted.strip_suffix(b"\"").unwrap_or(quoted);
    let mut out = Vec::with_capacity(rest.len());
    while let Some((&c, tail)) = rest.split_first() {
        rest = tail;
        if c != b'\\' {
            out.push(c);
            continue;
        }
        if let [a @ b'0'..=b'7', b @ b'0'..=b'7', c @ b'0'..=b'7', tail @ ..] = rest {
            let octal = [a, b, c]
                .iter()
                .fold(0u32, |n, d| n * 8 + u32::from(**d - b'0'));
            out.push((octal & 0xff) as u8);
            rest = tail;
            continue;
        }
        let Some((&e, tail)) = rest.split_first() else {
            break;
        };
        rest = tail;
        out.push(match e {
            b'a' => 0x07,
            b'b' => 0x08,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 0x0b,
            b'f' => 0x0c,
            b'r' => b'\r',
            other => other,
        });
    }
    out
}

/// 본문 머리에 나오는 꼴 — 인용한 이름은 접두사까지 따옴표 안에 든다.
fn prefixed(prefix: &[u8], name: &[u8]) -> Vec<u8> {
    match name.strip_prefix(b"\"") {
        Some(rest) => [b"\"", prefix, rest].concat(),
        None => [prefix, name].concat(),
    }
}

/// 첫 줄(줄바꿈 빼고)과 그 뒤.
fn first_line(b: &[u8]) -> (&[u8], &[u8]) {
    match b.iter().position(|c| *c == b'\n') {
        Some(i) => (&b[..i], &b[i + 1..]),
        None => (b, &[]),
    }
}

/// 본문을 파일별로 나눈다 — 줄은 `\n` 으로만 나눈다(내용의 `\r` 뒤에 적은 가짜 머리에 속지 않게). 본문의 내용 줄은 늘 ` `·`+`·`-` 로
/// 시작하고 이름의 줄바꿈은 git 이 늘 인용하므로, `\n` 바로 뒤의 `diff --git ` 은 git 이 쓴 머리뿐이다.
fn sections(body: &[u8]) -> Vec<&[u8]> {
    let starts = |at: usize| body[at..].starts_with(HEADER) || body[at..].starts_with(UNMERGED);
    let ends = body.iter().enumerate().filter(|(_, c)| **c == b'\n');
    let cuts = ends.map(|(i, _)| i + 1).filter(|at| starts(*at));
    let mut out = Vec::new();
    let mut from = 0;
    for at in cuts.chain([body.len()]) {
        out.push(&body[from..at]);
        from = at;
    }
    out
}

/// [`worktree_diff_args`] 출력 → 자격증명 내용을 뺀 diff. 이름 바꾸기는 한쪽만 자격증명이어도 둘 다 뺀다 — 한쪽만 빼면 남은 쪽이 전체
/// 내용의 추가·삭제로 나온다.
pub(crate) fn redact_diff(out: &[u8]) -> String {
    let mut rest = out;
    // 본문 머리 → 뺄 것인가. 같은 머리가 여럿이면 하나만 걸려도 뺀다.
    let mut headers: HashMap<Vec<u8>, bool> = HashMap::new();
    let mut secrets: Vec<String> = Vec::new();
    // `:모드 모드 해시 해시 상태\t이름[\t새 이름]`
    while rest.starts_with(b":") {
        let (line, tail) = first_line(rest);
        rest = tail;
        let names: Vec<&[u8]> = line.split(|c| *c == b'\t').skip(1).collect();
        let (Some(old), Some(new)) = (names.first(), names.last()) else {
            continue; // 이름이 없는 줄 — 그 본문은 목록에 없는 것이 된다
        };
        let shown: Vec<String> = names
            .iter()
            .map(|n| String::from_utf8_lossy(&unquote(n)).into_owned())
            .collect();
        let secret = shown.iter().any(|n| is_read_restricted(&basename(n)));
        if secret {
            for n in shown {
                if !secrets.contains(&n) {
                    secrets.push(n);
                }
            }
        }
        let header = [HEADER, &prefixed(b"a/", old), b" ", &prefixed(b"b/", new)].concat();
        *headers.entry(header).or_default() |= secret;
    }
    let mut kept: Vec<u8> = Vec::with_capacity(rest.len());
    for section in sections(rest.strip_prefix(b"\n").unwrap_or(rest)) {
        // 이름뿐이다
        if section.is_empty() || section.starts_with(UNMERGED) {
            kept.extend_from_slice(section);
            continue;
        }
        let (header, _) = first_line(section);
        match headers.get(header) {
            Some(false) => kept.extend_from_slice(section),
            Some(true) => {}
            None => {
                let known = header.starts_with(HEADER);
                kept.extend_from_slice(if known { header } else { b"diff --git a/? b/?" });
                kept.extend_from_slice(format!("\n{DIFF_SECRET_OMITTED_LINE}\n").as_bytes());
            }
        }
    }
    String::from_utf8_lossy(&kept).into_owned() + &omitted_sections(&secrets)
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
fn omitted_sections(paths: &[String]) -> String {
    paths
        .iter()
        .map(|p| shown(p))
        .map(|p| format!("diff --git a/{p} b/{p}\n{DIFF_SECRET_OMITTED_LINE}\n"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{omitted_sections, redact_diff};
    use crate::constants::DIFF_SECRET_OMITTED_LINE as OMITTED;

    fn raw(status: &str, names: &[&str]) -> String {
        format!(":100644 100644 aaa bbb {status}\t{}\n", names.join("\t"))
    }
    fn redact(parts: &[&str]) -> String {
        redact_diff(parts.concat().as_bytes())
    }

    #[test]
    fn rename_with_one_secret_side_drops_both() {
        let out = redact(&[
            &raw("R090", &[".env", "b.txt"]),
            &raw("M", &["c.txt"]),
            "\n",
            "diff --git a/.env b/b.txt\n-S\n",
            "diff --git a/c.txt b/c.txt\n+c\n",
        ]);
        assert_eq!(
            out,
            format!(
                "diff --git a/c.txt b/c.txt\n+c\ndiff --git a/.env b/.env\n{OMITTED}\ndiff --git a/b.txt b/b.txt\n{OMITTED}\n"
            )
        );
    }

    #[test]
    fn body_with_unlisted_header_is_not_sent() {
        let out = redact(&[
            &raw("M", &["c.txt"]),
            "\n",
            "diff --git a/z b/z\n+S\n",
            "diff --git a/c.txt b/c.txt\n+c\n",
        ]);
        assert_eq!(
            out,
            format!("diff --git a/z b/z\n{OMITTED}\ndiff --git a/c.txt b/c.txt\n+c\n")
        );
        assert_eq!(
            redact(&["+S\n"]),
            format!("diff --git a/? b/?\n{OMITTED}\n")
        );
    }

    /// `.env` → `q b/x b/q` 와 `.env b/q b/x` → `q` 는 머리의 글자가 같다 — 하나만 자격증명이어도 뺀다.
    #[test]
    fn same_header_twice_is_dropped_if_either_is_secret() {
        let header = "diff --git a/.env b/q b/x b/q\n";
        let out = redact(&[
            &raw("R090", &[".env", "q b/x b/q"]),
            &raw("R090", &[".env b/q b/x", "q"]),
            "\n",
            header,
            "-S\n",
            header,
            "-S\n",
        ]);
        assert!(!out.contains("-S"), "{out}");
    }

    #[test]
    fn unmerged_lines_stay_and_empty_diff_is_empty() {
        let out = redact(&[
            &raw("U", &["u.txt"]),
            &raw("M", &[".env"]),
            "\n",
            "diff --git a/.env b/.env\n-S\n",
            "* Unmerged path u.txt\n",
        ]);
        assert_eq!(
            out,
            format!("* Unmerged path u.txt\ndiff --git a/.env b/.env\n{OMITTED}\n")
        );
        assert_eq!(redact(&[]), "");
    }

    #[test]
    fn newline_in_name_stays_on_one_line() {
        assert_eq!(
            omitted_sections(&["a\n+x/.env".to_owned()]),
            "diff --git a/a\\n+x/.env b/a\\n+x/.env\n# 내용 생략 — 자격증명 파일\n"
        );
    }
}
