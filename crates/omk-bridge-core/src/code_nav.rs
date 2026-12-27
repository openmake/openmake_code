//! 코드 탐색(code_nav) — TS `code-nav.ts` 의 `isSecretFile`·`walkFiles`·grep·files.
//!
//! 읽기 전용이라 사용자 확인 없이 처리한다 — 폭주를 막는 것은 캡(파일 수·파일 크기·매치 수·시간 예산·역추적 스택)뿐이다.
//! 외부 실행 파일을 쓰지 않고, 훑기는 심링크를 따라가지 않는다. 훑은 뒤 여는 사이에 바뀐 것도 따라가지 않는다 — 시작 경로를 한 번 풀어
//! 그 실경로 아래로만 열고(`open_real`), 열리지 않으면 뺀다(보안 점검 F-3). 자격증명 이름(파일·폴더)은 훑지 않고 수만 센다.
//! 모두 동기 함수다 — 코어가 code_nav 전용 관문(설계 D-62) 안에서 부른다. 시간 예산은 주입한 "지났나" 함수로 본다.
//! TS 는 예산을 파일 사이에서만 보지만, 여기서는 줄마다(판정 직전)도 본다. 한 줄 안에서도 예산·스택 상한에 멈춘다 —
//! 판정은 한도를 둔 엔진(`js_regex::test_units_limited`)으로 하고, 예산에 멈추면 잘림, 스택 상한을 넘으면 요청 오류다.

use std::fs;
use std::io::Read;
use std::sync::LazyLock;

use crate::closed::Closed;
use crate::constants::{
    CODE_NAV_EXCLUDED_DIRS, CODE_NAV_EXCLUDED_FILES, CODE_NAV_LINE_MAX_CHARS,
    CODE_NAV_MAX_FILE_BYTES, CODE_NAV_MAX_FILES, CODE_NAV_MAX_MATCHES, CODE_NAV_MAX_PER_FILE,
    CODE_NAV_PATTERN_MAX_CHARS, SECRET_TEMPLATE_NAMES,
};
use crate::fs_kinds::read_dir_sorted;
use crate::glob::Glob;
use crate::js_regex::{self, Halt};
use crate::js_text::{js_trim, utf16_cmp, utf16_prefix};
use crate::msg::{BridgeMsg, CodeNavResult};
use crate::node_error;
use crate::node_path;
use crate::open_real::{Places, options_nonblock};
use crate::realpath::native;

/// 판정이 역추적 스택 상한을 넘었을 때의 요청 오류(TS 는 같은 자리의 스택 초과를 같은 문구로 답한다 — fixture `grep-regex-too-deep`).
const REGEX_TOO_DEEP: &str =
    "정규식 판정이 너무 깊어 중단했습니다 (역추적 한도 초과) — 패턴을 단순하게 바꾸세요";

/// 바이너리 추정 범위 — 앞부분에 NUL 이 있으면 텍스트가 아니다(grep -I 과 같은 판정).
const BINARY_SNIFF: usize = 8192;

static SECRET_GLOBS: LazyLock<Vec<Glob>> = LazyLock::new(|| {
    CODE_NAV_EXCLUDED_FILES
        .iter()
        .map(|g| Glob::parse(g))
        .collect()
});

/// 자격증명 파일인지 — 이름(basename)만 본다. 대소문자는 ASCII 만 무시한다(TS `new RegExp(…, 'i')` 와 같다 — 표가 ASCII 뿐이다).
pub fn is_secret_file(name: &str) -> bool {
    SECRET_GLOBS.iter().any(|g| g.is_match_ascii_icase(name))
}

/// 내용을 서버로 보내지 않는 파일 이름인가(read·list·diff) — 자격증명 이름이되 본보기 파일은 뺀다.
pub fn is_read_restricted(name: &str) -> bool {
    is_secret_file(name) && !SECRET_TEMPLATE_NAMES.contains(&name.to_lowercase().as_str())
}

/// 훑기 결과 — base 기준 상대경로(UTF-16 순 정렬)·잘림·민감 정책으로 건너뛴 수.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Walk {
    pub files: Vec<String>,
    pub truncated: bool,
    pub skipped: usize,
}

fn looks_binary(buf: &[u8]) -> bool {
    buf[..buf.len().min(BINARY_SNIFF)].contains(&0)
}

/// base 아래 파일을 나열한다. TS 반복문 모양 그대로 — 스택에 넣고 뒤에서 꺼낸다, 상한 검사 두 자리, 폴더 읽기 실패는
/// 빈 폴더, 심링크·제외 이름·민감 이름(1건으로 셈)·그 밖의 종류 건너뛰기. 폴더 한 개의 항목은 이름 바이트순이다
/// (TS 는 OS 가 주는 순서 — 상한·예산에 걸렸을 때 남는 집합은 다를 수 있다, D-67). `start` 가 파일이면 그 파일 하나.
/// 닫힌 자리(`closed`)도 민감 이름처럼 건너뛰고 센다.
pub fn walk_files(
    base: &str,
    start: &str,
    closed: &Closed,
    expired: &dyn Fn() -> bool,
) -> Result<Walk, String> {
    walk(base, start, closed, expired).map(|(walk, _)| walk)
}

/// [`walk_files`] 와 훑기 시작 때 푼 시작 경로의 실경로 — 파일은 이 아래로만 연다. 없는 경로면 빈 문자열.
fn walk(
    base: &str,
    start: &str,
    closed: &Closed,
    expired: &dyn Fn() -> bool,
) -> Result<(Walk, String), String> {
    let mut walk = Walk {
        files: Vec::new(),
        truncated: false,
        skipped: 0,
    };
    let (Ok(start_real), Ok(base_real)) = (native(start), native(base)) else {
        return Ok((walk, String::new()));
    };
    let Ok(st) = fs::metadata(&start_real) else {
        return Ok((walk, start_real));
    };
    // 부르는 쪽의 스코프 확인 뒤에 바뀌었을 수 있다 — 여기서 푼 값으로 다시 보고, 이 값 아래로만 연다.
    if !node_path::within(&start_real, &base_real) {
        let rel = node_path::relative_slash(base, start);
        return Err(format!("심링크 스코프 탈출 거부: {rel}"));
    }
    // 시작 경로가 심링크면 가리키는 대상의 이름으로도 판정한다 — `notes.txt → .env` 를 path 로 지목하면 받은 이름만 보고 제외를
    // 지났다(훑기 중의 심링크는 따라가지 않으므로 남은 길은 시작 경로뿐, 설계 D-10). 파일·디렉터리 모두, realpath 실패는 "없음".
    let real_name = node_path::basename(&start_real);
    let linked = real_name != node_path::basename(start)
        || fs::symlink_metadata(start).is_ok_and(|m| m.file_type().is_symlink());
    if (linked && is_secret_file(&real_name)) || closed.has(&start_real) {
        walk.skipped = 1;
        return Ok((walk, start_real));
    }
    if st.is_file() {
        if is_secret_file(&node_path::basename(start)) {
            walk.skipped = 1;
        } else {
            walk.files.push(node_path::relative_slash(base, start));
        }
        return Ok((walk, start_real));
    }
    let mut stack = vec![start_real.clone()];
    while !stack.is_empty() {
        if walk.files.len() >= CODE_NAV_MAX_FILES || expired() {
            walk.truncated = true;
            break;
        }
        let Some(dir) = stack.pop() else { break };
        for e in read_dir_sorted(&dir).unwrap_or_default() {
            if e.is_symlink || CODE_NAV_EXCLUDED_DIRS.contains(&e.name.as_str()) {
                continue;
            }
            let abs = node_path::join(&[&dir, &e.name]);
            if is_secret_file(&e.name) || closed.has(&abs) {
                walk.skipped += 1;
                continue;
            }
            if e.is_dir {
                stack.push(abs);
            } else if e.is_file {
                if walk.files.len() >= CODE_NAV_MAX_FILES {
                    walk.truncated = true;
                    break;
                }
                let asked =
                    node_path::join(&[start, &node_path::relative_slash(&start_real, &abs)]);
                walk.files.push(node_path::relative_slash(base, &asked));
            }
        }
    }
    walk.files.sort_by(|a, b| utf16_cmp(a, b));
    Ok((walk, start_real))
}

/// 매치 상한 — TS `Math.min(유한하고 0 보다 크면 그 값, 400)`. 소수는 `>=` 비교라 올림과 같다.
fn cap_of(v: Option<f64>) -> usize {
    match v {
        Some(n) if n.is_finite() && n > 0.0 => {
            let cap = CODE_NAV_MAX_MATCHES as f64;
            // n 은 (0, 400] 범위로 잘린 뒤라 usize 로 그대로 바뀐다.
            n.ceil().min(cap) as usize
        }
        _ => CODE_NAV_MAX_MATCHES,
    }
}

/// 훑은 파일 하나를 읽은 결과.
enum Body {
    /// 그 자리에 그 파일이 없다(사라졌거나 심링크로 바뀜) — 이름도 싣지 않는다.
    Gone,
    /// 있지만 읽지 않았다(권한 없음·크기 상한 초과·바이너리).
    Unread,
    Text(String),
}

/// 훑은 파일의 내용을 한 번 열어 읽는다 — 크기 확인과 읽기를 같은 핸들로 한다.
fn read_walked(places: &mut Places, base: &str, start: &str, start_real: &str, rel: &str) -> Body {
    let asked = node_path::join(&[base, rel]);
    let real = node_path::join(&[start_real, &node_path::relative_slash(start, &asked)]);
    let mut f = match options_nonblock().read(true).open(&real) {
        Ok(f) => f,
        Err(e) if matches!(node_error::code(&e), Some("EACCES" | "EPERM")) => return Body::Unread,
        Err(_) => return Body::Gone,
    };
    let Ok(md) = f.metadata() else {
        return Body::Gone;
    };
    if !md.is_file() || !places.is_opened_at(&f, &real) {
        return Body::Gone;
    }
    let mut buf = Vec::new();
    if md.len() > CODE_NAV_MAX_FILE_BYTES || f.read_to_end(&mut buf).is_err() || looks_binary(&buf)
    {
        return Body::Unread;
    }
    Body::Text(String::from_utf8_lossy(&buf).into_owned())
}

fn grep(
    base: &str,
    start: &str,
    m: &BridgeMsg,
    closed: &Closed,
    expired: &dyn Fn() -> bool,
) -> Result<CodeNavResult, String> {
    let src = m.pattern.as_str();
    if js_trim(src).is_empty() {
        return Err("pattern 이 필요합니다".to_owned());
    }
    if src.encode_utf16().count() > CODE_NAV_PATTERN_MAX_CHARS {
        return Err(format!(
            "pattern 이 너무 깁니다 ({CODE_NAV_PATTERN_MAX_CHARS}자 이하)"
        ));
    }
    let re = js_regex::compile(src, m.ignore_case)?;
    let glob = m.glob.as_deref().map(Glob::parse);
    let cap = cap_of(m.max_results);
    let (walked, start_real) = walk(base, start, closed, expired)?;
    let mut matches: Vec<String> = Vec::new();
    let mut truncated = walked.truncated;
    let mut units: Vec<u16> = Vec::new();
    let mut places = Places::default();
    for rel in &walked.files {
        if matches.len() >= cap || expired() {
            truncated = true;
            break;
        }
        if let Some(g) = &glob {
            let target = if g.basename_only() {
                node_path::basename(rel)
            } else {
                rel.clone()
            };
            if !g.is_match(&target) {
                continue;
            }
        }
        let Body::Text(text) = read_walked(&mut places, base, start, &start_real, rel) else {
            continue;
        };
        let mut per_file = 0;
        // `split('\n')` 그대로 — 마지막 개행 뒤의 빈 줄도 한 줄로 판정한다. CRLF 의 `\r` 은 판정 때 붙어 있다.
        for (i, line) in text.split('\n').enumerate() {
            if per_file >= CODE_NAV_MAX_PER_FILE || matches.len() >= cap {
                truncated = true;
                break;
            }
            // 줄 단위 시간 검사(Rust 만) — 멈추면 바깥 반복 맨 위에서 다시 걸려 끝난다.
            if expired() {
                truncated = true;
                break;
            }
            units.clear();
            units.extend(line.encode_utf16());
            match re.test_units_limited(&units, expired) {
                Ok(true) => {}
                Ok(false) => continue,
                // 줄 안에서 예산이 끝났다 — 줄 단위 검사와 같은 길(바깥 반복 맨 위의 `expired()` 로 끝난다).
                Err(Halt::Stopped) => {
                    truncated = true;
                    break;
                }
                Err(Halt::TooDeep) => return Err(REGEX_TOO_DEEP.to_owned()),
            }
            let shown = line.strip_suffix('\r').unwrap_or(line);
            let shown = if shown.encode_utf16().count() > CODE_NAV_LINE_MAX_CHARS {
                format!("{}…", utf16_prefix(shown, CODE_NAV_LINE_MAX_CHARS))
            } else {
                shown.to_owned()
            };
            matches.push(format!("{rel}:{}:{shown}", i + 1));
            per_file += 1;
        }
    }
    Ok(CodeNavResult::Grep {
        matches,
        truncated,
        skipped: walked.skipped,
    })
}

/// 줄 수 — 빈 파일 0, 끝 개행은 줄을 늘리지 않는다. 크기 초과·읽기 실패·바이너리도 0(빈 파일과 구분되지 않는다 — TS 그대로).
fn files(
    base: &str,
    start: &str,
    closed: &Closed,
    expired: &dyn Fn() -> bool,
) -> Result<CodeNavResult, String> {
    let (walked, start_real) = walk(base, start, closed, expired)?;
    let mut out = Vec::new();
    let mut truncated = walked.truncated;
    let mut places = Places::default();
    for rel in walked.files {
        if expired() {
            truncated = true;
            break;
        }
        let lines = match read_walked(&mut places, base, start, &start_real, &rel) {
            Body::Gone => continue,
            Body::Text(t) if !t.is_empty() => {
                t.split('\n').count() - usize::from(t.ends_with('\n'))
            }
            _ => 0,
        };
        out.push((rel, lines));
    }
    Ok(CodeNavResult::Files {
        files: out,
        truncated,
        skipped: walked.skipped,
    })
}

/// code_nav 진입점. `start` 는 부르는 쪽이 스코프를 확정한 절대경로여야 한다. 연산은 `grep`·`files` 만.
pub fn run(
    base: &str,
    start: &str,
    m: &BridgeMsg,
    closed: &Closed,
    expired: &dyn Fn() -> bool,
) -> Result<CodeNavResult, String> {
    match m.op.as_deref() {
        Some("grep") => grep(base, start, m, closed, expired),
        Some("files") => files(base, start, closed, expired),
        _ => Err(format!("지원하지 않는 code_nav op: {}", m.op_text)),
    }
}

#[cfg(test)]
mod tests {
    use super::cap_of;

    #[test]
    fn cap_follows_ts_min_and_ge() {
        for (v, want) in [
            (Some(2.0), 2),
            (Some(1.5), 2),
            (Some(0.1), 1),
            (Some(401.0), 400),
            (Some(-1.0), 400),
            (Some(f64::INFINITY), 400),
            (None, 400),
        ] {
            assert_eq!(cap_of(v), want, "{v:?}");
        }
    }
}
