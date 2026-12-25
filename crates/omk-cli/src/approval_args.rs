//! 서버 도구를 승인하기 전에 무엇을 하려는지 보이는 글 — 위험 등급, 인자, 바뀌는 내용. 웹의 승인 카드와 같은 것을 보인다.
//! 비밀 값은 서버가 가려서 보내고 여기서도 가린다([`approval_redact`]). 키와 값은 모두 에이전트가 정한 글이라 보이는 꼴로 찍고, 우리가 붙이는 말은
//! 색으로 구별한다(에이전트의 글은 색을 내지 못한다).

use omk_api::types::PendingApproval;
use omk_bridge_host::visible;
use serde_json::{Map, Value};

use crate::approval_redact;
use crate::confirm::{self, PREVIEW_CHARS};
use crate::text::{head16, len16};

/// 먼저 보이는 값의 글자 수. 명령은 기기의 확인 창과 같이, 저장할 기억은 읽고 정하는 것이 그 문장이라 [`PREVIEW_CHARS`] 까지 보인다.
const VALUE_CHARS: usize = 160;
/// 먼저 보이는 인자의 수 — [`LEAD`] 는 세지 않는다.
const MAX_ARGS: usize = 8;

const COMMAND: &str = "command";
const CONTENT: &str = "content";
/// 언제나 먼저 보이는 인자와 그 차례 — 무엇을 어디에 하는지를 말하는 이름이다. 모델이 이 이름이나 쓸모없는 인자를 아무리 넣어도 `외 N개` 뒤로
/// 밀리지 않는다.
const LEAD: [&str; 16] = [
    COMMAND,
    "script",
    "sql",
    "path",
    "file_path",
    "filePath",
    "file",
    "url",
    "destination",
    "target",
    "host",
    "server",
    "tool",
    "to",
    "cwd",
    "query",
];
/// 그다음 차례 — 이름에 이 낱말이 든 것(`filePath`·`target_url`).
const LEAD_WORDS: [&str; 10] = [
    "path",
    "paths",
    "url",
    "urls",
    "uri",
    "file",
    "files",
    "target",
    "host",
    "destination",
];
const BROWSER: &str = "browser";
const MEMORY_SAVE: &str = "memory_save";
const SKILL_RUN: &str = "skill_run";
/// 브라우저 도구의 인자에 서버가 채우는 것 — 모델이 같은 이름을 넣어도 서버가 덮어쓴다. 다른 도구에서는 모델의 글일 뿐이다.
const SITES: [(&str, &str, &str); 2] = [
    ("siteUploads", "files", "내 PC 파일을 이 사이트에 올립니다"),
    (
        "offListWrites",
        "detail",
        "허용 목록에 없는 사이트로 보냅니다",
    ),
];

pub(crate) struct Details {
    /// 먼저 보이는 줄들(저마다 앞에 두 칸).
    pub(crate) brief: Vec<String>,
    /// 전체 보기 — 먼저 보인 것이 전부면 `None`.
    pub(crate) full: Option<String>,
}

/// ` (코드 실행 · 자격증명 파일)` — 모르는 등급은 온 그대로.
pub(crate) fn risk(p: &PendingApproval) -> String {
    let class = match p.risk_class.as_str() {
        _ if p.tool_name == MEMORY_SAVE => "메모리에 저장".to_owned(),
        "read" => "읽기".to_owned(),
        "write" => "파일 쓰기".to_owned(),
        "destructive" => "삭제".to_owned(),
        "exec" => "코드 실행".to_owned(),
        "network" => "네트워크 접근".to_owned(),
        "external" => "외부 도구".to_owned(),
        "control" => "제어".to_owned(),
        other => visible::line(other),
    };
    let parts = [
        class.as_str(),
        if p.sensitive {
            "자격증명 파일"
        } else {
            ""
        },
    ];
    let parts: Vec<_> = parts.into_iter().filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return String::new();
    }
    format!(" ({})", parts.join(" · "))
}

/// 작을수록 먼저 보인다.
fn rank(tool: &str, key: &str) -> usize {
    if tool == MEMORY_SAVE && key == CONTENT {
        return 0;
    }
    let words = || approval_redact::words(key);
    match LEAD.iter().position(|l| *l == key) {
        Some(i) => 1 + i,
        None if words().iter().any(|w| LEAD_WORDS.contains(&w.as_str())) => 1 + LEAD.len(),
        None => 2 + LEAD.len(),
    }
}

/// `asked` 는 이미 제목에 보인 인자(`question`) — 되풀이하지 않는다.
pub(crate) fn details(p: &PendingApproval, asked: Option<&str>) -> Details {
    // 목록이 아니면 사이트 줄로 보일 수 없다 — 숨기지 않고 보통 인자로 보인다.
    let sites = |k: &str, v: &Value| {
        p.tool_name == BROWSER && v.is_array() && SITES.iter().any(|s| s.0 == k)
    };
    // 아래의 모든 줄은 가린 사본만 본다.
    let mut hidden = 0;
    let shown_args = p.args.iter();
    let shown_args: Map<_, _> = shown_args
        .map(|(k, v)| {
            (
                approval_redact::own(k),
                approval_redact::entry(k, v, &mut hidden),
            )
        })
        .collect();
    let mut args: Vec<_> = shown_args.iter().collect();
    args.retain(|(k, _)| Some(k.as_str()) != asked);
    args.sort_by_key(|(k, _)| rank(&p.tool_name, k));
    // 사이트 줄은 호스트와 하는 일만 말한다 — 온 그대로는 전체 보기에 남긴다.
    let every = args.clone();
    args.retain(|(k, v)| !sites(k, v));

    let mut brief = site_lines(&p.tool_name, &shown_args);
    let lead = args.iter().filter(|(k, _)| LEAD.contains(&k.as_str()));
    let most = MAX_ARGS + lead.count();
    let mut cut = args.len() > most || args.len() < every.len();
    for (k, v) in args.iter().take(most) {
        let max = match (p.tool_name.as_str(), k.as_str()) {
            (MEMORY_SAVE, CONTENT) | (_, COMMAND | "script" | "sql") => PREVIEW_CHARS,
            _ => VALUE_CHARS,
        };
        let text = plain(v);
        let long = len16(&text) > max;
        cut |= long;
        let shown = if long {
            head16(&text, max)
        } else {
            text.clone()
        };
        let shown = if *k == COMMAND {
            confirm::command(&shown, text.split('\n').count(), "여러 줄 명령")
        } else {
            visible::line(&shown)
        };
        let more = match long {
            true => ours(&format!("… 전체 {}자", len16(&text))),
            false => String::new(),
        };
        brief.push(format!("  {}: {shown}{more}", visible::line(k)));
    }
    if args.len() > most {
        let rest = format!("… 외 {}개", args.len() - most);
        brief.push(format!("  {}", ours(&rest)));
    }
    let preview = p.preview.as_deref().filter(|t| !t.is_empty());
    let preview = preview.map(|t| approval_redact::text(t, &mut hidden));
    let name = match p.tool_name == SKILL_RUN {
        true => "실행될 절차",
        false => "바뀌는 내용",
    };
    if let Some(t) = &preview {
        brief.push(format!("  {}: {}줄", ours(name), t.lines().count()));
    }
    // 서버가 가린 자리(`[REDACTED]`)는 세지 않는다 — 에이전트도 적을 수 있는 글이다.
    let note =
        (hidden > 0).then(|| format!("  {}", ours(&format!("비밀 값 {hidden}개를 가렸습니다"))));
    brief.extend(note.clone());
    let full = (cut || preview.is_some()).then(|| {
        let mut out = site_lines(&p.tool_name, &shown_args);
        out.extend(every.iter().map(|(k, v)| whole(&visible::line(k), v)));
        out.extend(preview.map(|t| block(&ours(name), &t)));
        out.extend(note);
        out.join("\n")
    });
    Details { brief, full }
}

/// 서버가 계산한 사이트 줄 — 승인을 묻는 까닭이 이것이라 맨 위에, 자르지 않고 보인다.
fn site_lines(tool: &str, args: &Map<String, Value>) -> Vec<String> {
    let mut out = Vec::new();
    if tool != BROWSER {
        return out;
    }
    for (key, what, title) in SITES {
        let Some(list) = args.get(key).and_then(Value::as_array) else {
            continue;
        };
        if !list.is_empty() {
            out.push(format!("  {}", ours(title)));
        }
        for one in list {
            let host = one["host"].as_str().filter(|h| !h.is_empty());
            let files = one[what].as_array().map(|f| {
                let names: Vec<_> = f.iter().filter_map(Value::as_str).collect();
                names.join(", ")
            });
            let what = files.unwrap_or_else(|| one[what].as_str().unwrap_or_default().to_owned());
            let sep = if what.is_empty() { "" } else { ": " };
            out.push(format!(
                "    {}{sep}{}",
                visible::line(host.unwrap_or("?")),
                visible::line(&what)
            ));
        }
    }
    out
}

fn ours(s: &str) -> String {
    format!("\x1b[33m{s}\x1b[0m")
}

fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

/// 자르지 않은 인자 하나. 여러 줄은 줄마다 표를 붙여 우리 줄과 구별한다.
fn whole(key: &str, v: &Value) -> String {
    let text = match v {
        Value::Array(_) | Value::Object(_) => format!("{v:#}"),
        v => plain(v),
    };
    if text.contains('\n') {
        return block(key, &text);
    }
    format!("  {key}: {}", visible::line(&text))
}

fn block(title: &str, text: &str) -> String {
    let lines = text.lines().map(|l| format!("    │ {}", visible::line(l)));
    format!("  {title}:\n{}", lines.collect::<Vec<_>>().join("\n"))
}
