//! 모델에 알리는 도구 정의와 인자 검사 — 표 하나로 둘 다 한다. 서버가 인자마다 `type`·`description`·`enum` 만 남기므로 평평하게 적는다.

use serde_json::{Map, Value, json};

pub(crate) const READ: &str = "read";
pub(crate) const LIST: &str = "list";
pub(crate) const CODE_NAV: &str = "code_nav";
pub(crate) const WRITE: &str = "write";
pub(crate) const EDIT: &str = "edit";
pub(crate) const DELETE: &str = "delete";
pub(crate) const EXEC: &str = "exec";
pub(crate) const DIAGNOSTICS: &str = "diagnostics";
pub(crate) const TEST_DETECT: &str = "test_detect";

pub(crate) const OFFSET: &str = "offset";
pub(crate) const LIMIT: &str = "limit";
pub(crate) const LINE_NUMBERS: &str = "line_numbers";

struct Arg {
    name: &'static str,
    /// JSON 스키마의 `type`.
    kind: &'static str,
    need: Need,
    description: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Need {
    Optional,
    /// 있어야 하고 빈 글이면 안 된다.
    Required,
    /// 있어야 하지만 빈 글도 뜻이 있다(빈 파일, 지우는 편집).
    MayBeEmpty,
}

struct Spec {
    name: &'static str,
    description: &'static str,
    args: &'static [Arg],
}

const fn arg(name: &'static str, kind: &'static str, need: Need, description: &'static str) -> Arg {
    Arg {
        name,
        kind,
        need,
        description,
    }
}

const FILE: Arg = arg(
    "path",
    "string",
    Need::Required,
    "File path relative to the working folder",
);
const FOLDER: Arg = arg(
    "path",
    "string",
    Need::Optional,
    "Folder relative to the working folder (default: the working folder)",
);
const NAV_OPS: [&str; 2] = ["grep", "files"];

const SPECS: &[Spec] = &[
    Spec {
        name: READ,
        description: "Read a text file. A long file is returned in parts: the end of the result says which offset to read next.",
        args: &[
            FILE,
            arg(
                OFFSET,
                "integer",
                Need::Optional,
                "First line to return, counted from 1 (default: 1)",
            ),
            arg(
                LIMIT,
                "integer",
                Need::Optional,
                "Maximum number of lines to return (default: as many as fit)",
            ),
            arg(
                LINE_NUMBERS,
                "boolean",
                Need::Optional,
                "Put the line number and a tab before each line (default: false). They are not part of the file: leave them out of `old` in edit.",
            ),
        ],
    },
    Spec {
        name: LIST,
        description: "List one folder. Subfolders end with '/'.",
        args: &[FOLDER],
    },
    Spec {
        name: CODE_NAV,
        description: "Search the working folder. op=grep finds lines matching a JavaScript regular expression; op=files lists files with line counts.",
        args: &[
            arg("op", "string", Need::Required, "grep or files"),
            arg(
                "path",
                "string",
                Need::Optional,
                "Folder or file to start from, relative to the working folder (default: all)",
            ),
            arg(
                "pattern",
                "string",
                Need::Optional,
                "Regular expression (required for grep)",
            ),
            arg(
                "glob",
                "string",
                Need::Optional,
                "File name filter such as *.rs (grep only)",
            ),
            arg(
                "ignoreCase",
                "boolean",
                Need::Optional,
                "Case-insensitive match (grep only)",
            ),
            arg(
                "maxResults",
                "integer",
                Need::Optional,
                "Maximum matches (grep only)",
            ),
        ],
    },
    Spec {
        name: EDIT,
        description: "Replace text in an existing file. `old` must match the file exactly, including whitespace, and appear exactly once unless replace_all is true.",
        args: &[
            FILE,
            arg(
                "old",
                "string",
                Need::Required,
                "Exact text to replace, copied from the file",
            ),
            arg(
                "new",
                "string",
                Need::MayBeEmpty,
                "Text to put in its place (empty deletes it)",
            ),
            arg(
                "replace_all",
                "boolean",
                Need::Optional,
                "Replace every occurrence (default: false)",
            ),
        ],
    },
    Spec {
        name: WRITE,
        description: "Create a file, or replace the whole content of an existing one. Missing parent folders are created.",
        args: &[
            FILE,
            arg(
                "content",
                "string",
                Need::MayBeEmpty,
                "The complete new content of the file",
            ),
        ],
    },
    Spec {
        name: DELETE,
        description: "Delete one file. Folders are not deleted.",
        args: &[FILE],
    },
    Spec {
        name: EXEC,
        description: "Run a shell command in the working folder and return its exit code and output. No input is given; it is stopped after two minutes.",
        args: &[arg(
            "command",
            "string",
            Need::Required,
            "The shell command",
        )],
    },
    Spec {
        name: DIAGNOSTICS,
        description: "Type or syntax errors of a TypeScript, JavaScript or Python file, from the project's own tsc or python3.",
        args: &[FILE],
    },
    Spec {
        name: TEST_DETECT,
        description: "Detect the test runner of a folder. It does not run the tests.",
        args: &[FOLDER],
    },
];

pub(crate) fn definitions() -> Vec<Value> {
    let tool = |s: &Spec| {
        let mut properties = Map::new();
        for a in s.args {
            let mut p = json!({"type": a.kind, "description": a.description});
            if a.name == "op" {
                p["enum"] = json!(NAV_OPS);
            }
            properties.insert(a.name.to_owned(), p);
        }
        let required: Vec<&str> = s
            .args
            .iter()
            .filter(|a| a.need != Need::Optional)
            .map(|a| a.name)
            .collect();
        json!({"type": "function", "function": {
            "name": s.name,
            "description": s.description,
            "parameters": {"type": "object", "properties": properties, "required": required},
        }})
    };
    SPECS.iter().map(tool).collect()
}

/// 잘린 호출일 수 있음을 알린다 — 서버는 길이 상한에 잘린 인자를 `{}` 로 바꾸고 `finish_reason` 은 `tool_calls` 로 준다.
fn not_run(why: &str) -> String {
    format!(
        "실행하지 않았습니다 — {why}. 인자가 길이 상한에 잘렸을 수 있습니다: 내용을 작게 나눠 다시 부르세요"
    )
}

/// 도구 이름과 인자를 검사하고, 표에 있는 인자만 남긴다(모델이 `kind`·`folder` 를 끼워 넣지 못하게). 하나라도 어긋나면 실행하지 않는다.
pub(crate) fn parse(
    name: &str,
    arguments: &str,
) -> Result<(&'static str, Map<String, Value>), String> {
    let Some(spec) = SPECS.iter().find(|s| s.name == name) else {
        let names: Vec<&str> = SPECS.iter().map(|s| s.name).collect();
        return Err(format!(
            "쓸 수 없는 도구입니다 — 있는 것: {}",
            names.join(", ")
        ));
    };
    let mut given: Map<String, Value> = serde_json::from_str(arguments)
        .map_err(|_| not_run("인자가 온전한 JSON 객체가 아닙니다"))?;
    let mut args = Map::new();
    let mut missing = Vec::new();
    for a in spec.args {
        let v = given.remove(a.name).filter(|v| !v.is_null());
        let empty = v.as_ref().and_then(Value::as_str) == Some("");
        match v {
            None if a.need == Need::Optional => {}
            None => missing.push(a.name),
            Some(_) if empty && a.need == Need::Required => missing.push(a.name),
            Some(v) => {
                let fits = match a.kind {
                    "string" => v.is_string(),
                    "boolean" => v.is_boolean(),
                    _ => v.is_number(),
                };
                if !fits {
                    return Err(format!(
                        "인자 형식이 올바르지 않습니다: {} 는 {} 여야 합니다",
                        a.name, a.kind
                    ));
                }
                args.insert(a.name.to_owned(), v);
            }
        }
    }
    if name == CODE_NAV && text(&args, "op") == "grep" && text(&args, "pattern").is_empty() {
        missing.push("pattern");
    }
    if !missing.is_empty() {
        return Err(not_run(&format!(
            "필수 인자가 없습니다: {}",
            missing.join(", ")
        )));
    }
    Ok((spec.name, args))
}

/// 글 인자 — 없으면 빈 글.
pub(crate) fn text<'a>(args: &'a Map<String, Value>, name: &str) -> &'a str {
    args.get(name).and_then(Value::as_str).unwrap_or("")
}
