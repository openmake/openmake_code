//! 읽기 전용 도구 — `read`·`code_nav` 를 [`BridgeCore`] 에 넘긴다. 폴더 스코프·시간 제한은 코어의 것이다.
//!
//! 실행 호스트(`with_exec_host`)와 브라우저를 얹지 않은 코어를 쓴다 — 이름 검사가 뚫려도 셸 실행은 코어가 거절한다.
//! 요청은 허용한 인자만 옮겨 새로 만든다. 모델이 준 JSON 을 그대로 넘기지 않는다(`kind`·`folder` 를 끼워 넣지 못하게).

use std::path::{Component, Path};
use std::time::Duration;

use omk_bridge_core::code_nav::is_secret_file;
use omk_bridge_core::constants::SECRET_SUBPATHS;
use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
use omk_bridge_core::msg::{BridgeMsg, BridgeResult, CodeNavResult, ToolOutput};
use omk_bridge_core::scope::safe_from;
use serde_json::{Map, Value, json};

/// 모델에 돌려주는 결과 하나의 상한(bytes).
const RESULT_MAX_BYTES: usize = 64 * 1024;
/// `read` 가 여는 파일의 상한(bytes) — 코어의 read 는 크기를 보지 않고 다 읽는다.
const READ_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// 자격증명 목록 밖에서 더 막는 폴더 — CLI 의 API 키와 git 원격의 토큰이 있다. code_nav 의 훑기도 이 둘을 뺀다.
const PRIVATE_DIRS: [&str; 2] = [".openmake", ".git"];

const READ: &str = "read";
const CODE_NAV: &str = "code_nav";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResult {
    pub ok: bool,
    /// 모델에 돌려줄 글(실패면 까닭).
    pub text: String,
}

pub struct ReadOnlyTools {
    core: BridgeCore,
    check_timeout: Duration,
}

fn private_name(name: &str) -> bool {
    is_secret_file(name) || PRIVATE_DIRS.iter().any(|d| name.eq_ignore_ascii_case(d))
}

/// 루트 아래 경로가 자격증명 자리를 지나는가.
fn private_path(rel: &Path) -> bool {
    let names: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    names.iter().any(|n| private_name(n))
        || SECRET_SUBPATHS.iter().any(|s| {
            let s: Vec<String> = s.split('/').map(str::to_ascii_lowercase).collect();
            names.windows(s.len()).any(|w| w == s)
        })
}

/// 코어에 넘기기 전 검사(동기) — 받은 이름과 심링크를 푼 이름을 둘 다 본다.
fn check(root: &str, path: Option<&str>, read: bool) -> Result<(), String> {
    const PRIVATE: &str = "자격증명이 있을 수 있는 경로라 읽지 않습니다";
    let abs = safe_from(root, path)?;
    let inside = |p: &Path| p.strip_prefix(root).is_ok_and(|rel| !private_path(rel));
    if !inside(Path::new(&abs)) {
        return Err(PRIVATE.to_owned());
    }
    // 없는 파일의 문구는 코어가 만든다.
    let Ok(real) = omk_bridge_core::realpath::native(&abs) else {
        return Ok(());
    };
    if !inside(Path::new(&real)) {
        return Err(PRIVATE.to_owned());
    }
    if read && let Ok(m) = std::fs::metadata(&real) {
        if !m.is_file() {
            return Err("파일이 아닙니다 — 폴더는 code_nav 의 files 로 보세요".to_owned());
        }
        if m.len() > READ_MAX_BYTES {
            return Err(format!(
                "파일이 너무 큽니다({} bytes, 상한 {READ_MAX_BYTES}) — code_nav 의 grep 을 쓰세요",
                m.len()
            ));
        }
    }
    Ok(())
}

fn cut(mut text: String) -> String {
    if text.len() > RESULT_MAX_BYTES {
        let total = text.len();
        text.truncate(text.floor_char_boundary(RESULT_MAX_BYTES));
        text.push_str(&format!(
            "\n…(결과가 길어 {total} bytes 중 앞부분만 보냄 — 나머지는 code_nav 의 grep 으로 찾을 것)"
        ));
    }
    text
}

fn nav_text(r: &CodeNavResult) -> String {
    let (mut lines, truncated, skipped) = match r {
        CodeNavResult::Grep {
            matches,
            truncated,
            skipped,
        } => (matches.clone(), *truncated, *skipped),
        CodeNavResult::Files {
            files,
            truncated,
            skipped,
        } => {
            let lines = files.iter().map(|(p, n)| format!("{p} ({n}줄)")).collect();
            (lines, *truncated, *skipped)
        }
    };
    if lines.is_empty() {
        lines.push("(결과 없음)".to_owned());
    }
    // 알림은 앞에 둔다 — 뒤에 두면 크기 상한에 잘린다.
    if skipped > 0 {
        lines.insert(0, format!("(자격증명 파일 {skipped}개 건너뜀)"));
    }
    if truncated {
        lines.insert(0, "(상한에 걸려 일부만 나옴)".to_owned());
    }
    lines.join("\n")
}

fn result_of(r: BridgeResult) -> ToolResult {
    let text = if !r.ok {
        r.error.unwrap_or_else(|| "실패했습니다".to_owned())
    } else if let Some(ToolOutput::CodeNav(n)) = r.tool.as_deref() {
        nav_text(n)
    } else {
        r.content.unwrap_or_default()
    };
    ToolResult {
        ok: r.ok,
        text: cut(text),
    }
}

impl ReadOnlyTools {
    /// `folder` 밖은 읽지 못한다. `fs_timeout_ms` 는 코어의 파일 처리 시간 제한이다.
    pub fn new(folder: &str, fs_timeout_ms: u64) -> Result<ReadOnlyTools, String> {
        let core = BridgeCore::new(BridgeCoreOptions {
            folder: folder.to_owned(),
            fs_timeout_ms,
            on_task_end: None,
        })?;
        let private_root = Path::new(core.folder_root()).components().any(|c| {
            PRIVATE_DIRS
                .iter()
                .any(|d| c.as_os_str().eq_ignore_ascii_case(d))
        });
        if private_root {
            return Err("자격증명이 있을 수 있는 폴더에서는 실행하지 않습니다".to_owned());
        }
        Ok(ReadOnlyTools {
            core,
            check_timeout: Duration::from_millis(fs_timeout_ms),
        })
    }

    /// 모델에 알리는 도구 정의. 서버가 인자마다 `type`·`description`·`enum` 만 남기므로 평평하게 적는다.
    pub fn definitions() -> Vec<Value> {
        let tool = |name: &str, description: &str, properties: Value, required: Value| {
            json!({"type": "function", "function": {
                "name": name,
                "description": description,
                "parameters": {"type": "object", "properties": properties, "required": required},
            }})
        };
        vec![
            tool(
                READ,
                "Read a text file inside the working folder.",
                json!({"path": {"type": "string", "description": "File path relative to the working folder"}}),
                json!(["path"]),
            ),
            tool(
                CODE_NAV,
                "Search the working folder. op=grep finds lines matching a JavaScript regular expression; op=files lists files with line counts.",
                json!({
                    "op": {"type": "string", "enum": ["grep", "files"]},
                    "path": {"type": "string", "description": "Folder or file to start from, relative to the working folder (default: all)"},
                    "pattern": {"type": "string", "description": "Regular expression (grep only, required)"},
                    "glob": {"type": "string", "description": "File name filter such as *.rs (grep only)"},
                    "ignoreCase": {"type": "boolean", "description": "Case-insensitive match (grep only)"},
                    "maxResults": {"type": "integer", "description": "Maximum matches (grep only)"},
                }),
                json!(["op"]),
            ),
        ]
    }

    /// 도구 호출 하나. 실패도 모델에 돌려줄 글이다.
    pub async fn call(&self, name: &str, arguments: &str) -> ToolResult {
        match self.request(name, arguments).await {
            Ok(m) => result_of(self.core.handle_exec(&m).await),
            Err(text) => ToolResult {
                ok: false,
                text: cut(text),
            },
        }
    }

    async fn request(&self, name: &str, arguments: &str) -> Result<BridgeMsg, String> {
        let allowed: &[&str] = match name {
            READ => &["path"],
            CODE_NAV => &["op", "path", "pattern", "glob", "ignoreCase", "maxResults"],
            _ => return Err("쓸 수 없는 도구입니다 — read 와 code_nav 만 있습니다".to_owned()),
        };
        let args: Map<String, Value> = serde_json::from_str(arguments)
            .map_err(|_| "도구 인자가 JSON 객체가 아닙니다".to_owned())?;
        let mut req = json!({ "kind": name });
        for k in allowed {
            if let Some(v) = args.get(*k) {
                req[*k] = v.clone();
            }
        }
        let m = BridgeMsg::from_json(&req);
        if let Some(field) = m.invalid_field {
            return Err(format!("인자 형식이 올바르지 않습니다: {field}"));
        }
        if name == READ && m.path.is_none() {
            return Err("path 가 필요합니다".to_owned());
        }
        let (root, path) = (self.core.folder_root().to_owned(), m.path.clone());
        let read = name == READ;
        let job = tokio::task::spawn_blocking(move || check(&root, path.as_deref(), read));
        match tokio::time::timeout(self.check_timeout, job).await {
            Ok(Ok(r)) => r?,
            _ => return Err("경로를 확인하지 못했습니다(시간 초과)".to_owned()),
        }
        Ok(m)
    }
}
