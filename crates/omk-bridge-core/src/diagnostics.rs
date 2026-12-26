//! 편집 후 진단(lsp_diagnostics) — TS `diagnostics.ts`.
//!
//! 언어 서버 없이 프로젝트에 이미 있는 도구만 쓴다: TS/JS 는 레포의 `node_modules/.bin/tsc --noEmit -p <가장 가까운 tsconfig>`
//! (tsconfig 마다 1회, 물은 파일을 봤는지는 [`tsc_files`], Windows 는 [`tsc_file`]), Python 은 `python3 -I -m py_compile <파일>`(파일마다 1회). 도구가 없으면 실행하지 않는다.
//! 실행 파일·인자는 코어가 고정 조립한다(서버 문자열은 명령줄에 들어가지 않는다). 자식은 exec 와 같은 샌드박스·환경
//! 허용 목록 안에서 돈다(`tool_env`, D-65 — TS 는 밖에서 돈다). 파일 확인은 관문 안, 자식 실행은 관문 밖이다(D-64).
//! 샌드박스가 꺼진 기기에서는 코어가 띄울 자식을 모두 정한 뒤([`jobs`]) 사용자 확인을 거쳐 띄운다([`run_jobs`], `tool_gate`).

use std::sync::LazyLock;

use serde_json::{Value, json};

use crate::constants::{
    DIAG_MAX_PER_FILE, DIAG_MAX_TOTAL, DIAG_MSG_MAX, MAX_BUFFER, PY_FATAL_MARKER,
    TSC_CONFIG_UNREADABLE, TSC_LINK_SCAN_MAX,
};
use crate::js_regex::{self, JsRegex};
use crate::js_text::{js_trim, utf16_prefix};
use crate::node_path;
use crate::platform::Platform;
use crate::proc::ProcEnd;
use crate::sandbox_profile::{ReadScope, reachable};
use crate::timed_fs::FsGate;
use crate::tool_env::{ToolEnv, exists};
use crate::tool_gate::ToolCommand;
use crate::tsc_files::{self, Listed, Seen};

const LABEL: &str = "lsp_diagnostics";
const TS_EXT: [&str; 8] = [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"];
const PY_EXT: &str = ".py";
const OUT_OF_REACH: &str = "설정이나 의존이 샌드박스가 읽지 못하는 곳에 있음";

/// `path/to/a.ts(12,5): error TS2322: msg` — TS `TSC_LINE.source` 와 같은 글자. 게으른 수량자·역추적에 기대는 패턴이라
/// 손으로 옮기지 않고 regress 로 컴파일한다(D-69).
pub const TSC_LINE: &str = r"^(.+?)\((\d+),(\d+)\):\s+(error|warning)\s+([A-Z]+\d+):\s+(.*)$";
static TSC_RE: LazyLock<Option<JsRegex>> =
    LazyLock::new(|| js_regex::compile(TSC_LINE, false).ok());

/// 진단 한 건 — TS `BridgeDiagnostic`. `code` 는 tsc 만 있다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub path: String,
    pub line: u64,
    pub col: u64,
    pub severity: &'static str,
    pub code: Option<String>,
    pub message: String,
    pub source: &'static str,
}

impl Diagnostic {
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "path": self.path, "line": self.line, "col": self.col, "severity": self.severity,
            "message": self.message, "source": self.source,
        });
        if let Some(code) = &self.code {
            v["code"] = json!(code);
        }
        v
    }
}

/// 확인하지 못한 프로젝트나 파일 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unchecked {
    /// `tsc`·`py_compile`.
    pub tool: &'static str,
    /// 연결 폴더 기준 — tsconfig 이거나, 돌릴 도구가 없는 파일.
    pub path: String,
    pub why: String,
    /// 도구가 돈 것으로는 센다(`serverKind` 에 든다) — 계약의 시험 사례가 그렇게 정한다.
    pub ran: bool,
}

/// 서버로 보내는 진단 목록. 확인하지 못한 것이 있는데 목록이 비면 서버와 모델이 "오류 없음" 으로 읽으므로(계약: 빈 배열 = 도구가 돌았고 문제가
/// 없었다), 도구마다 경고 한 줄로 그 자리를 알린다. 진단이 하나라도 있으면 계약의 시험 사례대로 그것만 보낸다.
pub(crate) fn for_server(
    found: &[Diagnostic],
    unchecked: &[Unchecked],
    server_kind: &str,
) -> Vec<Value> {
    let mut list: Vec<Value> = found.iter().map(Diagnostic::to_json).collect();
    if !list.is_empty() || server_kind == "none" {
        return list;
    }
    for tool in ["tsc", "py_compile"] {
        let missed = || unchecked.iter().filter(|u| u.tool == tool && !u.ran);
        let Some(u) = missed().next() else { continue };
        let more = match missed().count() {
            1 => String::new(),
            n => format!(", 외 {}곳", n - 1),
        };
        let note = Diagnostic {
            path: u.path.clone(),
            line: 1,
            col: 1,
            severity: "warning",
            code: None,
            message: format!(
                "확인하지 못했다({}{more}) — 오류가 없다는 뜻이 아니다",
                u.why
            ),
            source: u.tool,
        };
        list.push(note.to_json());
    }
    list
}

/// `collectDiagnostics` 의 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collected {
    pub diagnostics: Vec<Diagnostic>,
    /// 상한에서 잘랐거나, 도구가 진단을 내다가 끊겼다.
    pub truncated: bool,
    /// 확인하지 못한 것 — `diagnostics` 가 비어도 이것이 있으면 "오류 없음" 이 아니다.
    pub unchecked: Vec<Unchecked>,
    /// 처음 나온 순서의 중복 없는 `+` 이음 — tsc 가 언제나 앞이라 넷 중 하나다.
    pub server_kind: &'static str,
}

/// 파일에서 위로 올라가며 `rel` 이 있는 첫 자리 — 그 폴더를 **검사한 뒤** base 또는 루트에서 멈춘다(TS 순서).
fn find_upward(file: &str, base: &str, rel: &str) -> Option<String> {
    let mut dir = node_path::dirname(file);
    loop {
        let candidate = node_path::join(&[&dir, rel]);
        if exists(&candidate) {
            return Some(candidate);
        }
        let parent = node_path::dirname(&dir);
        if dir == base || dir == parent {
            return None;
        }
        dir = parent;
    }
}

/// tsconfig 하나와 그것으로 볼 파일들.
#[derive(Debug)]
struct Project {
    config: String,
    tsc: String,
    files: Vec<(String, Seen)>,
}

/// 실행 계획 — tsconfig 를 처음 본 순서로(같은 것은 한 번), 그리고 .py 파일들. `no_tool` 은 tsconfig 나 tsc 를 찾지 못한 TS·JS 파일이다.
struct Plan {
    projects: Vec<Project>,
    py: Vec<String>,
    no_tool: Vec<String>,
}

/// 프로젝트의 tsc. npm 이 Windows 에 두는 `.bin/tsc` 는 sh 스크립트라 띄울 수 없고 `tsc.cmd` 는 셸을 거쳐야 한다 — 그것들이 부르는 JS 를 node 로
/// 직접 띄운다.
fn tsc_file(platform: Platform) -> &'static str {
    if platform == Platform::Win32 {
        "node_modules/typescript/bin/tsc"
    } else {
        "node_modules/.bin/tsc"
    }
}

fn plan(base: &str, abs_paths: &[String], platform: Platform) -> Plan {
    // base 의 엄격한 하위만 — 대상이 연결 폴더 자신이면(`paths: ['.']`, 이름이 `.ts` 로 끝나는 폴더) 위로 찾기가 폴더 **밖**에서
    // 시작해 조상의 tsconfig·tsc 를 실행했다(설계 D-9). 그 밖은 조용히 건너뛴다(디렉터리는 진단 대상이 아니다).
    let under = format!("{base}{}", node_path::SEP);
    let abs_paths: Vec<&String> = abs_paths
        .iter()
        .filter(|p| p.as_str() != base && p.starts_with(&under))
        .collect();
    let mut projects: Vec<Project> = Vec::new();
    let mut no_tool = Vec::new();
    for f in abs_paths.iter().copied() {
        if !TS_EXT.contains(&node_path::extname(f).as_str()) {
            continue;
        }
        let cfg = find_upward(f, base, "tsconfig.json");
        let tsc = find_upward(f, base, tsc_file(platform));
        let (Some(config), Some(tsc)) = (cfg, tsc) else {
            no_tool.push(f.clone());
            continue;
        };
        let file = (f.clone(), tsc_files::seen(&config, f));
        match projects.iter_mut().find(|p| p.config == config) {
            Some(p) => p.files.push(file),
            None => projects.push(Project {
                config,
                tsc,
                files: vec![file],
            }),
        }
    }
    let py = abs_paths
        .into_iter()
        .filter(|f| node_path::extname(f) == PY_EXT)
        .cloned()
        .collect();
    Plan {
        projects,
        py,
        no_tool,
    }
}

/// tsc 의 글에서 이 말 바로 뒤의 작은따옴표 안은 파일이나 폴더의 자리다(tsc 의 메시지 표에서 추렸다). 다른 자리의 것은 소스에 적힌 글일 수 있다 —
/// `Property '/home/x' …`, `Cannot find module '/app/x' …`.
const PATH_AFTER: [&str; 6] = [
    "file",
    "file name",
    "'rootDir'",
    "project",
    "was resolved to",
    "untyped module at",
];

/// 여는 작은따옴표 앞의 말로 그 안이 경로인지 본다. `before` 는 따옴표 앞의 끝부분, `after` 는 닫는
/// 따옴표 뒤의 앞부분이다 — 글 전체를 다시 훑지 않는다.
fn single_quote_path(before: &str, after: &str, os_error: bool) -> bool {
    // 선언이 없는 모듈(TS7016)은 앞말 없이 문장이 그 파일로 시작한다.
    if before.ends_with("'. ") && after.starts_with(" implicitly has an 'any' type") {
        return true;
    }
    // 파이썬의 OSError 는 까닭 뒤에 경로를 적는다.
    if os_error && (before.ends_with(": ") || before.ends_with(" -> ")) {
        return true;
    }
    let Some(before) = before.strip_suffix(' ') else {
        return false;
    };
    PATH_AFTER.iter().any(|w| {
        let at = before.len().checked_sub(w.len());
        at.and_then(|at| before.split_at_checked(at))
            .is_some_and(|(rest, end)| {
                end.eq_ignore_ascii_case(w) && !rest.ends_with(char::is_alphanumeric)
            })
    })
}

/// 여는 큰따옴표 앞의 말로 그 안이 모듈의 자리인지 본다 — 글자 타입(`"/home"`)은 그대로 둔다.
fn double_quote_path(before: &str) -> bool {
    before == "'"
        || before.ends_with("import(")
        || before.ends_with("Module '")
        || before.ends_with("Namespace '")
        || before.ends_with("module '")
        || before.ends_with("module ")
        || before.ends_with("} from ")
}

/// 파이썬의 OSError 는 이름에 `'` 가 든 경로를 큰따옴표로 적는다. 그 글은 `…Error: [Errno 2] ` 로 시작하므로 앞부분만 본다.
fn os_error_path(msg: &str, before: &str) -> bool {
    let head = &msg[..msg.floor_char_boundary(64)];
    (before.ends_with(": ") || before.ends_with(" -> "))
        && ["[Errno ", "[WinError "].iter().any(|e| head.contains(e))
}

/// 글의 끝부분 — 따옴표 앞의 말만 보면 되므로 상한을 둔다.
fn tail(text: &str) -> &str {
    &text[text.floor_char_boundary(text.len().saturating_sub(64))..]
}

/// 작은따옴표가 여는 것인가 — 메시지 표에서 `'{0}'` 의 앞에는 글의 처음·빈칸·`(`·`[` 만 온다.
fn opens_quote(msg: &str, at: usize) -> bool {
    msg[..at]
        .chars()
        .next_back()
        .is_none_or(|c| matches!(c, ' ' | '\t' | '(' | '['))
}

/// 여는 작은따옴표 뒤에서 닫는 자리 — 뒤에는 글의 끝·빈칸·`?.),:]-;` 만 온다. 안에 든
/// 작은따옴표(`it's`)는 뒤의 글자로 가른다.
fn closing_quote(msg: &str, from: usize) -> Option<usize> {
    msg[from..].match_indices('\'').find_map(|(i, _)| {
        let at = from + i;
        let after = msg[at + 1..].chars().next();
        after
            .is_none_or(|c| " \t?.),:]-;".contains(c))
            .then_some(at)
    })
}

/// 글 속의 절대경로를 연결 폴더 기준으로 바꾼다(위의 폴더는 `../`) — 서버로 가는 글에 이 기기의 폴더 이름을 싣지 않는다. 틀린 값을 보이느니 절대경로를
/// 남긴다: 경로가 오는 자리([`single_quote_path`]·[`double_quote_path`])만 보고, 글자 타입(`"/home"`)은 그대로 둔다. 맨 위 폴더 하나(`/app`, `/home`)는
/// 웹 주소로도 흔해 바꾸지 않는다. Windows 의 경로는 `\`·`/` 로도, 파이썬이 따옴표 안에 쓰는 `\\` 로도 온다.
fn inside(msg: &str, base: &str, windows: bool) -> String {
    let seps: &[char] = if windows { &['\\', '/'] } else { &['/'] };
    let (mut dirs, mut dir, mut up) = (Vec::new(), base.trim_end_matches(seps), String::new());
    while dir.split(seps).filter(|p| !p.is_empty()).count() > 1 {
        dirs.push((dir, up.clone()));
        up.push_str("../");
        dir = &dir[..dir.rfind(seps).unwrap_or(0)];
    }
    // 파이썬 OSError 표시가 나온 자리 — 따옴표마다 앞글을 다시 훑지 않는다.
    let mut os_at: Vec<usize> = ["[Errno ", "[WinError "]
        .iter()
        .flat_map(|e| msg.match_indices(e).map(|(i, _)| i))
        .collect();
    os_at.sort_unstable();
    let mut out = String::with_capacity(msg.len());
    let mut at = 0;
    while at < msg.len() {
        let Some(c) = msg[at..].chars().next() else {
            break;
        };
        match c {
            '"' | '`' => {
                at = append_literal(&mut out, msg, at, msg.len(), &dirs, seps, windows);
            }
            '\'' if opens_quote(msg, at) => {
                let path = relative_to(&dirs, seps, windows, &msg[at + 1..], '\'');
                // 폴더 이름에도 닫는 꼴(`parents' docs`)이 있을 수 있다 — 바꿀 앞부분은 건너뛰고 찾는다.
                let from = at + 1 + path.as_ref().map_or(0, |(_, n)| *n);
                out.push('\'');
                let Some(close) = closing_quote(msg, from) else {
                    append_inner(&mut out, msg, at + 1, msg.len(), &dirs, seps, windows);
                    break;
                };
                let after = &msg[close + 1..];
                let after = &after[..after.floor_char_boundary(after.len().min(64))];
                let os_error = os_at.partition_point(|&i| i < at) > 0;
                match path.filter(|_| single_quote_path(tail(&msg[..at]), after, os_error)) {
                    Some((to, _)) => {
                        out.push_str(&to);
                        out.push_str(&msg[from..=close]);
                    }
                    None => {
                        append_inner(&mut out, msg, at + 1, close, &dirs, seps, windows);
                        out.push('\'');
                    }
                }
                at = close + 1;
            }
            _ => {
                out.push(c);
                at += c.len_utf8();
            }
        }
    }
    out
}

/// 작은따옴표 안의 글 — 작은따옴표는 소스에 적힌 글로 보고, 큰따옴표로 묶인 모듈의 자리만 바꾼다.
fn append_inner(
    out: &mut String,
    msg: &str,
    mut at: usize,
    end: usize,
    dirs: &[(&str, String)],
    seps: &[char],
    windows: bool,
) {
    while at < end {
        let Some(c) = msg[at..end].chars().next() else {
            break;
        };
        if c == '"' || c == '`' {
            at = append_literal(out, msg, at, end, dirs, seps, windows);
        } else {
            out.push(c);
            at += c.len_utf8();
        }
    }
}

/// 큰따옴표·백틱으로 묶인 글 하나를 옮긴다 — 모듈의 자리면 앞부분을 바꾸고, 나머지는 벗긴 글자까지 그대로다.
fn append_literal(
    out: &mut String,
    msg: &str,
    at: usize,
    end: usize,
    dirs: &[(&str, String)],
    seps: &[char],
    windows: bool,
) -> usize {
    let Some(quote) = msg[at..end].chars().next() else {
        return at;
    };
    out.push(quote);
    let mut at = at + quote.len_utf8();
    let before = tail(&msg[..at - 1]);
    if quote == '"'
        && (double_quote_path(before) || os_error_path(msg, before))
        && let Some((to, n)) = relative_to(dirs, seps, windows, &msg[at..end], '"')
    {
        out.push_str(&to);
        at += n;
    }
    while at < end {
        let Some(c) = msg[at..end].chars().next() else {
            break;
        };
        out.push(c);
        at += c.len_utf8();
        if c == '\\' {
            if let Some(next) = msg[at..end].chars().next() {
                out.push(next);
                at += next.len_utf8();
            }
        } else if c == quote {
            break;
        }
    }
    at
}

/// 따옴표 `quote` 안의 글 `text` 가 그 폴더들에 들면, 바꾼 앞부분과 남은 글의 길이.
fn relative_to(
    dirs: &[(&str, String)],
    seps: &[char],
    windows: bool,
    text: &str,
    quote: char,
) -> Option<(String, usize)> {
    let closed = |t: &str| {
        t.strip_prefix(quote)
            .is_some_and(|t| !t.starts_with(char::is_alphanumeric))
    };
    dirs.iter().find_map(|(dir, up)| {
        let after = after_dir(text, dir, windows)?;
        let below = after.trim_start_matches(seps);
        if closed(below) {
            let here = if up.is_empty() {
                "."
            } else {
                up.trim_end_matches('/')
            };
            return Some((here.to_owned(), text.len() - below.len()));
        }
        // 이름의 앞부분만 같은 옆 폴더(`app2`, `app 2`)가 아니다.
        after
            .starts_with(seps)
            .then(|| (up.clone(), text.len() - below.len()))
    })
}

/// `text` 가 폴더 `dir` 로 시작하면 그 뒤. Windows 에서는 대소문자를 가리지 않고, 이어진 구분자를 하나로 본다.
fn after_dir<'a>(text: &'a str, dir: &str, windows: bool) -> Option<&'a str> {
    if !windows {
        return text.strip_prefix(dir);
    }
    let sep: &[char] = &['\\', '/'];
    let mut rest = text;
    for (i, part) in dir.split(sep).filter(|p| !p.is_empty()).enumerate() {
        if i > 0 || dir.starts_with(sep) {
            rest = rest.strip_prefix(sep)?.trim_start_matches(sep);
        }
        let head = rest.get(..part.len())?;
        rest = head
            .eq_ignore_ascii_case(part)
            .then(|| &rest[part.len()..])?;
    }
    Some(rest)
}

/// 도구의 글 한 줄 — 연결 폴더 기준으로 바꾸고 상한에서 자른다.
fn message(text: &str, base: &str) -> String {
    let text = inside(text, base, node_path::SEP == '\\');
    utf16_prefix(&text, DIAG_MSG_MAX).to_owned()
}

/// tsc 출력 해석 — 줄마다 `trim` 후 형식이 맞는 줄만. 경로는 `relative(base, resolve(cwd, m[1]))`(base 밖이면 `../` 그대로).
/// 줄·열 번호가 u64 를 넘으면 그 줄을 버린다(TS 는 실수로 싣는다 — tsc 는 그런 값을 내지 않는다, D-69).
fn parse_tsc(out: &str, base: &str, cwd: &str) -> Vec<Diagnostic> {
    let Some(re) = TSC_RE.as_ref() else {
        return Vec::new();
    };
    let mut diags = Vec::new();
    for raw in out.split('\n') {
        let Some(g) = re.exec(js_trim(raw)) else {
            continue;
        };
        let group = |i: usize| g.get(i).cloned().flatten().unwrap_or_default();
        let (Ok(line), Ok(col)) = (group(2).parse::<u64>(), group(3).parse::<u64>()) else {
            continue;
        };
        let abs = node_path::resolve(cwd, &group(1));
        let severity = if group(4) == "warning" {
            "warning"
        } else {
            "error"
        };
        diags.push(Diagnostic {
            path: node_path::relative_slash(base, &abs),
            line,
            col,
            severity,
            code: Some(group(5)),
            message: message(&group(6), base),
            source: "tsc",
        });
    }
    diags
}

/// `/line (\d+)/` 의 첫 일치 — `\d` 는 ASCII 숫자. 그 값이 u64 를 넘으면 없음(→ 1)으로 본다(TS 는 정밀도를 잃은 실수 —
/// py_compile 은 그런 값을 내지 않는다, D-69 와 같은 종류).
fn first_line_number(out: &str) -> Option<u64> {
    let digits = out.match_indices("line ").find_map(|(i, _)| {
        let digits: String = out[i + 5..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        (!digits.is_empty()).then_some(digits)
    })?;
    digits.parse().ok()
}

/// py_compile 출력 해석 — 줄 번호는 처음 나오는 `line N`(없으면 1), 메시지는 마지막 줄.
fn parse_py_compile(out: &str, base: &str, file: &str) -> Vec<Diagnostic> {
    let trimmed = js_trim(out);
    if trimmed.is_empty() {
        return Vec::new();
    }
    let last = trimmed.split('\n').rfind(|l| !l.is_empty()).unwrap_or(out);
    vec![Diagnostic {
        path: node_path::relative_slash(base, file),
        line: first_line_number(out).unwrap_or(1),
        col: 1,
        severity: "error",
        code: None,
        message: message(js_trim(last), base),
        source: "py_compile",
    }]
}

/// 파일당 상한 → 전체 상한 순으로 자른다. 파일당 초과는 건너뛰고(`continue`) 전체 초과는 멈춘다(`break`) — TS 그대로.
fn cap(all: Vec<Diagnostic>) -> (Vec<Diagnostic>, bool) {
    let mut per_file: Vec<(String, usize)> = Vec::new();
    let mut kept = Vec::new();
    let mut truncated = false;
    for d in all {
        let i = match per_file.iter().position(|(p, _)| *p == d.path) {
            Some(i) => i,
            None => {
                per_file.push((d.path.clone(), 0));
                per_file.len() - 1
            }
        };
        if per_file[i].1 >= DIAG_MAX_PER_FILE {
            truncated = true;
            continue;
        }
        if kept.len() >= DIAG_MAX_TOTAL {
            truncated = true;
            break;
        }
        per_file[i].1 += 1;
        kept.push(d);
    }
    (kept, truncated)
}

/// 도구가 끝난 꼴.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// 스스로 끝났을 때의 종료 코드.
    Code(i32),
    /// 끝나지 못했다 — 그 까닭.
    Cut(&'static str),
}

/// 끝난 이유와 무관하게 `stdout + "\n" + stderr`(띄우지 못하면 빈 출력)와 끝난 꼴. sandbox-exec 자체 실패는 거절(`ToolEnv::run`).
async fn run_tool(
    tool: &ToolEnv,
    c: &ToolCommand,
    cwd: &str,
    ms: u64,
    max: usize,
) -> Result<(String, End), String> {
    let args: Vec<&str> = c.args.iter().map(String::as_str).collect();
    let out = tool.run_up_to(max, &c.file, &args, cwd, ms).await?;
    let end = match out.end {
        // 도구는 끝났고 뒤에 남긴 프로세스가 출력을 쥐고 있던 것이면 나올 것은 다 나왔다.
        ProcEnd::Exited(n) | ProcEnd::TimedOut { exited: Some(n) } => End::Code(n),
        ProcEnd::TimedOut { exited: None } => End::Cut("시간 안에 끝나지 않음"),
        ProcEnd::Overflow => End::Cut("출력이 너무 많아 끊음"),
        ProcEnd::SpawnFailed(_) => End::Cut("띄우지 못함"),
        ProcEnd::Signaled => End::Cut("중간에 죽음"),
    };
    Ok((format!("{}\n{}", out.stdout, out.stderr), end))
}

/// 진단을 하나도 내지 않은 tsc 가 실은 검사하지 못했나 — "오류 없음" 으로 읽히면 안 된다. 띄우지 못함·시간 초과·신호, tsc 가 검사를 마치고 내는
/// 코드(0, 오류가 있으면 2)가 아닌 것(node 없음 127, 깨진 설치 1), 그리고 자리가 없는 오류(`error TS18003: …`)다 — 설정이 잘못되면 tsc 는
/// 그것만 말하고 타입은 보지 않는다. 실제 tsc 의 번호는 네 자리부터다. 검사하지 못했으면 그 까닭.
fn tsc_unchecked(out: &str, end: End) -> Option<String> {
    let placeless = |l: &str| {
        let (number, _) = js_trim(l).strip_prefix("error TS")?.split_once(':')?;
        let real = number.len() >= 4 && number.bytes().all(|b| b.is_ascii_digit());
        // 글에는 절대경로가 들 수 있어 번호만 싣는다 — 서버로도 간다.
        real.then(|| format!("설정 오류 TS{number}"))
    };
    match end {
        End::Cut(why) => Some(why.to_owned()),
        End::Code(0 | 2) => out.split('\n').find_map(placeless),
        End::Code(n) => Some(failed(n)),
    }
}

/// 물은 파일 가운데 tsc 가 보지 않은 것. 진단이 나온 파일은 본 것이다.
fn unseen(
    base: &str,
    files: &[(String, Seen)],
    found: &[Diagnostic],
    list: &Listed,
) -> Vec<(String, Seen)> {
    let saw = |(f, seen): &(String, Seen)| {
        let path = node_path::relative_slash(base, f);
        let told = || found.iter().any(|d| d.path == path);
        match seen {
            Seen::Yes => true,
            Seen::No => told(),
            Seen::Ask => told() || list.holds(f),
        }
    };
    files.iter().filter(|f| !saw(f)).cloned().collect()
}

/// 진단을 내던 tsc 가 끝까지 돌지 못했으면 그 까닭. tsc 가 스스로 내는 코드는 4 까지다 — 메모리가 모자라 죽으면 Windows 에서는 신호 대신 큰 코드로 끝난다.
fn cut_short(end: End) -> Option<String> {
    match end {
        End::Cut(why) => Some(why.to_owned()),
        End::Code(n) => (!(0..=4).contains(&n)).then(|| failed(n)),
    }
}

fn failed(code: i32) -> String {
    format!("끝까지 돌지 못함, 종료 코드 {code}")
}

/// py_compile 이 그 파일을 검사하지 못했나(설계 D-21·§9 L1·A1) — 어떤 줄이 `PY_FATAL_MARKER` 로 시작하거나(인터프리터가 못 뜸),
/// 정상 종료(코드 0)가 아닌데(띄우지 못함·python3 없음·시간 초과·신호·0 아닌 코드) 출력에 `Error`·`error` 가 없다.
fn py_unchecked(out: &str, ok: bool) -> bool {
    out.split('\n').any(|l| l.starts_with(PY_FATAL_MARKER))
        || (!ok && !(out.contains("Error") || out.contains("error")))
}

/// tsc 를 찾은 `node_modules` 의 1단계 항목과 `@scope` 아래 1단계 가운데, 도구 프로파일이 읽지 못하는 곳을 가리키는 심링크가
/// 있나(설계 D-22·§9 N2) — 첫 발견에서 멈춘다. 살펴본 심링크가 `TSC_LINK_SCAN_MAX` 개면 "없음". 끊어진 링크는 세지만 닿지 않는
/// 것으로 보지 않는다. 폴더를 읽지 못하면 "없음"(종전 동작 쪽). 그 전에 `tsc` 자신과 `node_modules` 의 realpath 가 닿는지 본다
/// (코드 검증 R1 B1 — `node_modules` 자체가 닿지 않는 곳을 가리키는 심링크면 tsc 가 제 스크립트를 못 읽고 0건으로 끝난다).
/// FS 를 보므로 관문 안에서 부른다.
fn unreachable_link(tsc: &str, scope: &ReadScope) -> bool {
    let modules = node_path::dirname(&node_path::dirname(tsc));
    let unreachable = |p: &str| crate::realpath::native(p).is_ok_and(|r| !reachable(scope, &r));
    if unreachable(tsc) || unreachable(&modules) {
        return true;
    }
    let mut seen = 0usize;
    let mut stack = vec![(modules, true)];
    while let Some((dir, top)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut scoped = Vec::new();
        for e in entries.flatten() {
            // UTF-8 이 아닌 이름은 APFS 에서 생기지 않는다.
            let name = e.file_name().to_string_lossy().into_owned();
            let p = node_path::join(&[&dir, &name]);
            let Ok(t) = e.file_type() else { continue };
            if t.is_symlink() {
                if seen == TSC_LINK_SCAN_MAX {
                    return false;
                }
                seen += 1;
                let real = crate::realpath::native(&p).ok();
                if real.is_some_and(|r| !reachable(scope, &r)) {
                    return true;
                }
            } else if top && t.is_dir() && name.starts_with('@') {
                scoped.push((p, false));
            }
        }
        stack.extend(scoped.into_iter().rev());
    }
    false
}

/// 지정한 파일들(스코프 확인을 마친 절대경로)의 진단. 실행할 도구가 없으면 빈 결과 + `serverKind: "none"`.
/// 프로파일이 없는데(fail-closed) 자식을 띄워야 하면 그 요청을 거절한다.
/// 테스트 전용 — 확인을 거치지 않는다(제품은 [`jobs`] → 확인 → [`run_jobs`]).
pub async fn collect(
    base: &str,
    abs_paths: &[String],
    tool: &ToolEnv,
    timeout_ms: u64,
    gate: &FsGate,
) -> Result<Collected, String> {
    collect_with(base, abs_paths, tool, timeout_ms, gate, None).await
}

/// [`collect`] + 도구 프로파일 읽기 범위(`reach` — 샌드박스가 켜졌을 때 코어가 준다, 설계 D-22). 있으면 닿지 않는 의존이 보이는
/// tsconfig 묶음은 tsc 를 띄우지 않고, 출력에 `TSC_CONFIG_UNREADABLE` 이 있는 묶음의 진단은 버린다. 검사하지 못한 도구는
/// `serverKind` 에서 뺀다(§9 N1 — py_compile 은 모든 파일이, tsc 는 모든 묶음이 "검사 못 함"일 때). 일부만 못 했으면 `serverKind` 로는 알 수 없어
/// [`Collected::unchecked`] 에 적는다.
pub async fn collect_with(
    base: &str,
    abs_paths: &[String],
    tool: &ToolEnv,
    timeout_ms: u64,
    gate: &FsGate,
    reach: Option<&ReadScope>,
) -> Result<Collected, String> {
    let jobs = jobs(base, abs_paths, tool, gate).await?;
    run_jobs(base, &jobs, tool, timeout_ms, gate, reach).await
}

/// 띄울 자식 전부 — 확인 창에 보인 것과 띄우는 것이 같도록 먼저 정한다.
#[derive(Debug)]
pub(crate) struct Jobs {
    /// (tsconfig 와 그것으로 볼 파일들, tsc) — Windows 에서 node 가 PATH 에 없으면 띄우지 않고 "검사 못 함"이다.
    tsc: Vec<(Project, Option<ToolCommand>)>,
    /// (.py 파일, python3) — python3 가 PATH 에 없으면 띄우지 않고 "검사 못 함"이다.
    py: Vec<(String, Option<ToolCommand>)>,
    /// 돌릴 도구를 찾지 못한 TS·JS 파일 — "검사 못 함"이다.
    no_tool: Vec<String>,
}

impl Jobs {
    pub(crate) fn commands(&self) -> Vec<ToolCommand> {
        let tsc = self.tsc.iter().filter_map(|(_, c)| c.as_ref());
        let py = self.py.iter().filter_map(|(_, c)| c.as_ref());
        tsc.chain(py).cloned().collect()
    }
}

/// 진단이 띄울 자식을 정한다 — 아무것도 띄우지 않는다. 프로파일이 없는데(fail-closed) python3 를 띄워야 하면 거절한다.
pub(crate) async fn jobs(
    base: &str,
    abs_paths: &[String],
    tool: &ToolEnv,
    gate: &FsGate,
) -> Result<Jobs, String> {
    let (b, paths, platform) = (base.to_owned(), abs_paths.to_vec(), tool.platform);
    let plan = gate
        .run(LABEL, move || Ok(plan(&b, &paths, platform)))
        .await?;
    let by_node = platform == Platform::Win32;
    let mut node = None;
    if by_node && !plan.projects.is_empty() {
        let finder = tool.clone();
        node = gate
            .run(LABEL, move || Ok(finder.find_tool("node")))
            .await?;
    }
    let tsc = plan
        .projects
        .into_iter()
        .map(|p| {
            let tsc = p.tsc.as_str();
            let mut args = vec![tsc, "--noEmit", "--pretty", "false", "-p", &p.config];
            if p.files.iter().any(|(_, s)| *s == Seen::Ask) {
                args.push("--listFiles");
            }
            let c = if by_node {
                node.as_deref().map(|n| ToolCommand::new(n, &args))
            } else {
                Some(ToolCommand::new(tsc, &args[1..]))
            };
            (p, c)
        })
        .collect();
    let mut python = None;
    if !plan.py.is_empty() {
        tool.ensure_profile()?;
        // python3 는 감싸기 전에 PATH 에서 직접 찾는다 — 없으면 띄우지 않는다(sandbox-exec 의 실패 문구가 해석에 섞이지 않게).
        let finder = tool.clone();
        python = gate
            .run(LABEL, move || Ok(finder.find_tool("python3")))
            .await?;
    }
    let py = plan
        .py
        .into_iter()
        .map(|f| {
            let args = ["-I", "-m", "py_compile", f.as_str()];
            let c = python.as_deref().map(|p| ToolCommand::new(p, &args));
            (f, c)
        })
        .collect();
    Ok(Jobs {
        tsc,
        py,
        no_tool: plan.no_tool,
    })
}

/// [`jobs`] 가 정한 자식을 그대로 띄워 진단을 모은다. 샌드박스가 꺼졌으면 부르는 쪽이 먼저 확인을 받는다.
pub(crate) async fn run_jobs(
    base: &str,
    jobs: &Jobs,
    tool: &ToolEnv,
    timeout_ms: u64,
    gate: &FsGate,
    reach: Option<&ReadScope>,
) -> Result<Collected, String> {
    let mut all = Vec::new();
    let mut tsc_ran = 0usize;
    let mut cut = false;
    let mut unchecked = Vec::new();
    let mut missed = |tool, path: &str, why: String, ran| {
        let path = node_path::relative_slash(base, path);
        unchecked.push(Unchecked {
            tool,
            path,
            why,
            ran,
        });
    };
    for (project, tsc) in &jobs.tsc {
        let (config, cwd) = (&project.config, &node_path::dirname(&project.config));
        let Some(tsc) = tsc else {
            missed("tsc", config, "PATH 에 node 가 없음".to_owned(), false);
            continue;
        };
        if let Some(scope) = reach {
            let (t, s) = (tsc.file.clone(), scope.clone());
            if gate
                .run(LABEL, move || Ok(unreachable_link(&t, &s)))
                .await?
            {
                missed("tsc", config, OUT_OF_REACH.to_owned(), false);
                continue;
            }
        }
        let ask = project.files.iter().any(|(_, s)| *s == Seen::Ask);
        let max = if ask {
            tsc_files::LIST_MAX
        } else {
            MAX_BUFFER as usize
        };
        let (out, mut end) = run_tool(tool, tsc, cwd, timeout_ms, max).await?;
        if reach.is_some() && out.contains(TSC_CONFIG_UNREADABLE) {
            missed("tsc", config, OUT_OF_REACH.to_owned(), false);
            continue;
        }
        // 목록은 진단을 다 낸 뒤에 나온다 — 목록을 적다가 끊겼으면 진단은 빠진 것이 없다.
        let part = cut_short(end).is_some();
        let list = Listed::new(&out, cwd);
        if ask && matches!(end, End::Cut(_)) && !list.is_empty() {
            end = End::Code(0);
        }
        let found = parse_tsc(&out, base, cwd);
        if found.is_empty() {
            if let Some(why) = tsc_unchecked(&out, end) {
                missed("tsc", config, why, false);
                continue;
            }
            if end == End::Code(2) {
                let why = "오류가 있다며 끝났지만(종료 코드 2) 읽을 수 있는 줄이 없음";
                missed("tsc", config, why.to_owned(), true);
            }
        } else if let Some(why) = cut_short(end) {
            cut = true;
            missed("tsc", config, format!("{why}, 나온 것은 일부"), true);
        }
        let (files, said) = (project.files.clone(), found.clone());
        let b = base.to_owned();
        let unseen = gate
            .run(LABEL, move || Ok(unseen(&b, &files, &said, &list)))
            .await?;
        for (f, seen) in &unseen {
            let why = match seen {
                Seen::No => "allowJs 가 없어 tsc 가 보지 않음",
                _ if part => "파일 목록이 끊겨 tsc 가 봤는지 알 수 없음",
                _ => "tsconfig 에 들지 않아 tsc 가 보지 않음",
            };
            missed("tsc", f, why.to_owned(), false);
        }
        // 물은 것을 하나도 보지 않았고 다른 말도 없으면 검사한 것이 아니다.
        if found.is_empty() && unseen.len() == project.files.len() {
            continue;
        }
        all.extend(found);
        tsc_ran += 1;
    }
    for f in &jobs.no_tool {
        let why = "가까운 tsconfig.json 이나 node_modules 의 typescript 가 없음";
        missed("tsc", f, why.to_owned(), false);
    }
    let mut py_checked = 0usize;
    for (f, python) in &jobs.py {
        let Some(python) = python else {
            let why = "PATH 에 python3 가 없음";
            missed("py_compile", f, why.to_owned(), false);
            continue;
        };
        let (out, end) = run_tool(tool, python, base, timeout_ms, MAX_BUFFER as usize).await?;
        if py_unchecked(&out, end == End::Code(0)) {
            let why = match end {
                End::Cut(why) => why.to_owned(),
                End::Code(n) => failed(n),
            };
            missed("py_compile", f, why, false);
            continue;
        }
        py_checked += 1;
        if out.contains("Error") || out.contains("error") {
            all.extend(parse_py_compile(&out, base, f));
        }
    }
    let (diagnostics, truncated) = cap(all);
    let server_kind = match (tsc_ran > 0, py_checked > 0) {
        (true, true) => "tsc+py_compile",
        (true, false) => "tsc",
        (false, true) => "py_compile",
        (false, false) => "none",
    };
    Ok(Collected {
        diagnostics,
        truncated: truncated || cut,
        unchecked,
        server_kind,
    })
}

#[cfg(test)]
mod tests {
    use super::{DIAG_MSG_MAX, TSC_RE, first_line_number, inside, message, parse_tsc};
    use crate::node_path::SEP;

    /// TS `TSC_LINE.exec(줄)` — Node 24.22.2 실측 캡처(경로·줄·열·심각도·코드·메시지).
    #[test]
    fn tsc_line_matches_node_captures() {
        let re = TSC_RE.as_ref();
        let cap = |s: &str| {
            re.and_then(|r| r.exec(s)).map(|g| {
                g[1..]
                    .iter()
                    .map(|x| x.clone().unwrap_or_default())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            cap("a(1).ts(3,1): error TS1: p").as_deref(),
            Some(
                ["a(1).ts", "3", "1", "error", "TS1", "p"]
                    .map(str::to_owned)
                    .as_slice()
            )
        );
        assert_eq!(
            cap("c.ts(5,6)(7,8): error TS3: r")
                .map(|g| g[0].clone())
                .as_deref(),
            Some("c.ts(5,6)")
        );
        assert_eq!(cap("a.ts(1,1): error ts1: x"), None);
        assert_eq!(cap("a.ts(1,1): error TS1:"), None);
        assert_eq!(cap("a.ts(1,1): info TS1: x"), None);
    }

    /// 줄·열이 u64 를 넘는 줄은 버린다(D-69).
    #[test]
    fn huge_numbers_drop_the_line() {
        let out = "a.ts(99999999999999999999,1): error TS1: x\na.ts(2,3): error TS1: y\n";
        let d = parse_tsc(out, "/work", "/work");
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].line, d[0].col), (2, 3));
    }

    /// 경로가 오는 자리의 절대경로는 연결 폴더 기준이 된다. 글은 tsc 와 파이썬의 실측 캡처다(폴더 이름만 바꿈).
    #[test]
    fn paths_in_messages_are_relative() {
        let posix = [
            (
                "Output file '/w/me/app/lib/dist/x.d.ts' has not been built from source file '/w/me/app/lib/x.ts'.",
                "Output file 'lib/dist/x.d.ts' has not been built from source file 'lib/x.ts'.",
            ),
            (
                "FileNotFoundError: [Errno 2] No such file or directory: '/w/me/app/없음.py'",
                "FileNotFoundError: [Errno 2] No such file or directory: '없음.py'",
            ),
            (
                "PermissionError: [Errno 13] Permission denied: '/w/me/app/a' -> '/w/me/b'",
                "PermissionError: [Errno 13] Permission denied: 'a' -> '../b'",
            ),
            (
                "File '/w/me/lib/x.ts' is not under 'rootDir' '/w/me/app'. 'rootDir' is expected to contain all source files.",
                "File '../lib/x.ts' is not under 'rootDir' '.'. 'rootDir' is expected to contain all source files.",
            ),
            (
                "File name '/w/me/app/A.ts' differs from already included file name '/w/me/app/a.ts' only in casing.",
                "File name 'A.ts' differs from already included file name 'a.ts' only in casing.",
            ),
            (
                "Module './b' was resolved to '/w/me/app/src/b.tsx', but '--jsx' is not set.",
                "Module './b' was resolved to 'src/b.tsx', but '--jsx' is not set.",
            ),
            (
                "File '/w/me/lib/x.ts' is not listed within the file list of project '/w/me/app/tsconfig.json'.",
                "File '../lib/x.ts' is not listed within the file list of project 'tsconfig.json'.",
            ),
            (
                "Module 'x' resolves to an untyped module at '/w/me/app/node_modules/x/i.js', which cannot be augmented.",
                "Module 'x' resolves to an untyped module at 'node_modules/x/i.js', which cannot be augmented.",
            ),
            (
                "Could not find a declaration file for module 'x'. '/w/me/app/node_modules/x/i.js' implicitly has an 'any' type.",
                "Could not find a declaration file for module 'x'. 'node_modules/x/i.js' implicitly has an 'any' type.",
            ),
            (
                r#"Type 'typeof import("/w/me/app/src/b")' is not assignable to type '(a: typeof import("/w/me/c")) => "/w/me/app/x"'."#,
                r#"Type 'typeof import("src/b")' is not assignable to type '(a: typeof import("../c")) => "/w/me/app/x"'."#,
            ),
            (
                "File '/w/me/app/[id]/(g)/+page.ts' is not a module.",
                "File '[id]/(g)/+page.ts' is not a module.",
            ),
            ("File '/w/me/app/' or file '/w/me'", "File '.' or file '..'"),
            // 이름의 앞부분만 같은 옆 폴더.
            (
                "file '/w/me/app2/a.ts' file '/w/me/app-x/a.ts' file '/w/me/app 2/a.ts'",
                "file '../app2/a.ts' file '../app-x/a.ts' file '../app 2/a.ts'",
            ),
            (
                "file '/w/me/app@2/a.ts' file '/w/me/app's/a.ts' file '/w/me/app, b/a.ts'",
                "file '../app@2/a.ts' file '../app's/a.ts' file '../app, b/a.ts'",
            ),
            // 맨 위 폴더만 같은 것과 다른 곳의 것은 그대로다.
            (
                "file '/w/other/a.ts' file '/opt/w/me/app/a.ts' file 'src/w/me/app/a.ts'",
                "file '/w/other/a.ts' file '/opt/w/me/app/a.ts' file 'src/w/me/app/a.ts'",
            ),
            (
                "Module '\"/w/me/app/lib/b\"' has no default export.",
                "Module '\"lib/b\"' has no default export.",
            ),
            (
                "Module '\"/w/me/app/lib/eq\"' can only be default-imported using the 'esModuleInterop' flag",
                "Module '\"lib/eq\"' can only be default-imported using the 'esModuleInterop' flag",
            ),
            (
                "Module '\"/w/me/app/lib/m\"' has no default export. Did you mean to use 'import { Foo } from \"/w/me/app/lib/m\"' instead?",
                "Module '\"lib/m\"' has no default export. Did you mean to use 'import { Foo } from \"lib/m\"' instead?",
            ),
            (
                "Namespace '\"/w/me/app/lib/b\"' has no exported member 'Nope'.",
                "Namespace '\"lib/b\"' has no exported member 'Nope'.",
            ),
            (
                "'\"/w/me/app/lib/b\"' has no exported member named 'Named2'. Did you mean 'Named'?",
                "'\"lib/b\"' has no exported member named 'Named2'. Did you mean 'Named'?",
            ),
            (
                "Exported variable 's' has or is using name 'Secret' from external module \"/w/me/app/lib/inner\" but cannot be named.",
                "Exported variable 's' has or is using name 'Secret' from external module \"lib/inner\" but cannot be named.",
            ),
            (
                "Exported type alias 'A' has or is using private name 'B' from module \"/w/me/app/b\".",
                "Exported type alias 'A' has or is using private name 'B' from module \"b\".",
            ),
            (
                "Declaration emit for this file requires using private name 'B' from module '\"/w/me/app/b\"'. An explicit type annotation may unblock declaration emit.",
                "Declaration emit for this file requires using private name 'B' from module '\"b\"'. An explicit type annotation may unblock declaration emit.",
            ),
            (
                "FileNotFoundError: [Errno 2] No such file or directory: \"/w/me/app/it's.py\"",
                "FileNotFoundError: [Errno 2] No such file or directory: \"it's.py\"",
            ),
            // 빈칸으로 끝나는 글 뒤에서도 여닫는 짝을 잃지 않는다.
            ("('b ') in file '/w/me/app/b.ts'", "('b ') in file 'b.ts'"),
            ("['c '] in file '/w/me/app/b.ts'", "['c '] in file 'b.ts'"),
            // 다른 곳의 모듈과, 큰따옴표 안이 글자 타입인 것은 그대로다.
            (
                "Module '\"/w/other/lib/b\"' has no default export.",
                "Module '\"/w/other/lib/b\"' has no default export.",
            ),
            (
                "Type 'A' is not assignable to type '{ a: \"/w/me/app/x\"; }'.",
                "Type 'A' is not assignable to type '{ a: \"/w/me/app/x\"; }'.",
            ),
        ];
        for (msg, want) in posix {
            assert_eq!(inside(msg, "/w/me/app", false), want);
        }
        assert_eq!(
            inside(
                "Module '\"/w/me/app/lib/b\"' has no default export.",
                "/w/me/app/src",
                false
            ),
            "Module '\"../lib/b\"' has no default export."
        );
        let windows = [
            ("file 'C:/Users/me/app/lib/x.ts'", "file 'lib/x.ts'"),
            (r"file 'c:\users\Me\app\lib\x.ts'", r"file 'lib\x.ts'"),
            (
                r"[Errno 2] No such file or directory: 'C:\\Users\\me\\app\\b.py'",
                "[Errno 2] No such file or directory: 'b.py'",
            ),
            (r"file 'C:\Users\me\app2\a.ts'", r"file '../app2\a.ts'"),
            (r"file 'C:\Users\me\app 2\a.ts'", r"file '../app 2\a.ts'"),
            (r"file 'C:\Users\me\app\'", "file '.'"),
            (
                r#"typeof import("C:/Users/me/app/b") | "C:\\Users\\me\\app""#,
                r#"typeof import("b") | "C:\\Users\\me\\app""#,
            ),
            (
                r"file 'D:\Users\me\app\a.ts'",
                r"file 'D:\Users\me\app\a.ts'",
            ),
            (
                "Module '\"C:/Users/me/app/lib/b\"' has no default export.",
                "Module '\"lib/b\"' has no default export.",
            ),
            (
                r"PermissionError: [WinError 5] Access is denied: 'C:\\Users\\me\\app\\a' -> 'C:\\Users\\me\\b'",
                r"PermissionError: [WinError 5] Access is denied: 'a' -> '../b'",
            ),
        ];
        for (msg, want) in windows {
            assert_eq!(inside(msg, r"C:\Users\me\app", true), want);
        }
        let share = r"file '\\srv\s\app\a.ts'";
        assert_eq!(inside(share, r"\\srv\s\app", true), "file 'a.ts'");
        assert_eq!(
            inside(r"file 'C:\app\a.ts'", r"C:\app", true),
            "file 'a.ts'"
        );
        for (msg, base, windows) in [
            ("file '/a.ts' file '/'", "/", false),
            (r"file 'C:\a.ts'", r"C:\", true),
        ] {
            assert_eq!(inside(msg, base, windows), msg);
        }
    }

    /// 소스에 적힌 글은 폴더 이름과 같아도 그대로다 — 웹 주소를 `../..` 로 보이면 틀린 말이 된다. 글은 tsc 6.0 의 실측 캡처다.
    #[test]
    fn text_from_the_source_is_not_a_path() {
        let said = [
            r#"Type '"/home"' is not assignable to type '"/login" | "/home/settings"'."#,
            r#"Type '"/home/me/app/a"' is not assignable to type '"/home/me/app/b"'. Did you mean '"/home/me/app/c"'?"#,
            r#"Property '"/home/me/app/users"' is missing in type '{}' but required in type 'M'."#,
            "Property '/home/me/app/none' does not exist on type 'M'. Did you mean '/home/me/app/users'?",
            "Cannot find module '/home/me/app/logo.svg' or its corresponding type declarations.",
            r#"Type '"POST /home/me/app/x"' is not assignable to type '"GET /home/me/app/x"'."#,
            "Type 'string' is not assignable to type '`/home/me/app/${number}`'.",
            // 글자 타입 안에 경로의 자리처럼 보이는 글이 있어도.
            r#"Type '"no file '/home/me/app/x'"' is not assignable to type '"a\" file '/home/me/app/y'"'."#,
            r#"Type '`import("/home/me/app/x")`' is not assignable to type 'number'."#,
            // 작은따옴표 안의 글, 경로의 자리가 아닌 문장의 처음, OSError 의 앞.
            "Cannot find module 'it's file '/home/me/app/zz' or its corresponding type declarations.",
            "Property 'a'. '/home/me/app/zz' does not exist on type 'M'.",
            "SyntaxError: '/home/me/app/x' [Errno 2]",
            // 말의 끝만 같은 것, 따옴표가 없는 것, 주소.
            "profile '/home/me/app/x' at /home/me/app/x or file:///home/me/app/x",
        ];
        for msg in said {
            assert_eq!(inside(msg, "/home/me/app", false), msg);
        }
        for msg in [
            "Cannot find module or type declarations for side-effect import of 'a file '/w/me/app/zz'.",
            "Cannot find module or type declarations for side-effect import of 'b file '/w/me/app/zz''.",
            "Cannot find module 'a file '/w/me/app/zz' or its corresponding type declarations.",
        ] {
            assert_eq!(inside(msg, "/w/me/app", false), msg);
        }
        // 작은따옴표가 글 안에 있어도 경로의 자리는 바꾼다.
        assert_eq!(
            inside("Can't use file '/w/me/app/b.ts'", "/w/me/app", false),
            "Can't use file 'b.ts'"
        );
        assert_eq!(
            inside(
                "Module 'it's' was resolved to '/w/me/app/it's.tsx', but '--jsx' is not set.",
                "/w/me/app",
                false
            ),
            "Module 'it's' was resolved to 'it's.tsx', but '--jsx' is not set."
        );
        // 폴더 이름에 닫는 꼴의 작은따옴표가 있어도 멈추지 않고 끝까지 바꾼다.
        for (msg, want) in [
            (
                "no file '/w/parents' docs/app/a.ts' here",
                "no file 'a.ts' here",
            ),
            (
                "[Errno 2] No such file: '/w/parents' docs/app'",
                "[Errno 2] No such file: '.'",
            ),
            (
                "type '/w/parents' docs/app/a.ts' is",
                "type '/w/parents' docs/app/a.ts' is",
            ),
        ] {
            assert_eq!(inside(msg, "/w/parents' docs/app", false), want);
        }
        // 맨 위 폴더는 경로의 자리에서도 바꾸지 않는다.
        for (msg, base) in [
            (
                r#"Type '"/app/users"' is not assignable to type 'R'."#,
                "/app",
            ),
            ("File '/app/users' is not a module.", "/app"),
            ("File '/private/settings' is not a module.", "/private/x"),
        ] {
            assert_eq!(inside(msg, base, false), msg);
        }
    }

    /// 따옴표마다 앞뒤의 글 전체를 다시 훑으면 제곱으로 는다.
    #[test]
    fn many_quotes_are_quick() {
        use std::time::{Duration, Instant};
        for unit in ["x ' ", "'. '"] {
            let msg = unit.repeat(50_000);
            let started = Instant::now();
            assert_eq!(inside(&msg, "/w/me/app", false), msg);
            assert!(started.elapsed() < Duration::from_secs(2), "{unit:?}");
        }
    }

    /// 바꾼 뒤에 자른다 — 먼저 자르면 긴 폴더 이름이 자리를 다 쓴다.
    #[test]
    fn a_message_is_cut_after_its_paths_are_shortened() {
        let base = if SEP == '\\' { r"C:\w\me" } else { "/w/me" };
        let base = format!("{base}{SEP}{}", "d".repeat(DIAG_MSG_MAX));
        let text = format!("File '{base}{SEP}a.ts' is not a module.");
        assert_eq!(message(&text, &base), "File 'a.ts' is not a module.");
        let long = "x".repeat(DIAG_MSG_MAX + 5);
        assert_eq!(message(&long, &base).len(), DIAG_MSG_MAX);
    }

    #[test]
    fn first_line_number_follows_regex() {
        assert_eq!(first_line_number("line x line 12 line 3"), Some(12));
        assert_eq!(first_line_number("inline 4"), Some(4));
        assert_eq!(first_line_number("Line 4"), None);
        assert_eq!(first_line_number("line \u{0663}"), None);
        // 첫 일치만 본다 — u64 를 넘으면 다음 `line N` 으로 넘어가지 않고 없음(→ 1)이다.
        assert_eq!(first_line_number("line 99999999999999999999 line 7"), None);
    }
}
