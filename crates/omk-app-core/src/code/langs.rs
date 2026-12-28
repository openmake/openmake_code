//! 아는 언어와 그 표.

/// 문자열 하나를 여닫는 꼴.
pub(super) struct Quote {
    pub open: &'static str,
    pub close: &'static str,
    /// `\` 뒤의 글자는 닫는 것이 아니다.
    pub escape: bool,
    /// 줄을 넘는다. 아니면 닫지 않아도 줄 끝에서 끝난다.
    pub multi: bool,
}

const fn quote(mark: &'static str, escape: bool, multi: bool) -> Quote {
    Quote {
        open: mark,
        close: mark,
        escape,
        multi,
    }
}

/// 표로 적기 어려운 것 — 그 언어에만 있는 읽는 법.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Style {
    /// 수명(`'a`)과 글자(`'a'`), `r#"…"#`, 매크로.
    Rust,
    /// 정규식과 꾸밈(`@name`).
    Script,
    /// 문자열의 앞 글자(`f"…"`)와 꾸밈.
    Python,
    Go,
    /// 키가 문자열이다.
    Json,
    /// `[표]` 와 `키 = 값`.
    Toml,
    /// `키: 값`. 따옴표는 값의 처음에서만 연다.
    Yaml,
    /// 여기 문서(`<<EOF`)와 따옴표 밖의 `\`.
    Shell,
    Markdown,
}

pub(super) struct Rules {
    pub style: Style,
    pub line: &'static [&'static str],
    pub block: Option<(&'static str, &'static str)>,
    /// 긴 것을 앞에 둔다.
    pub quotes: &'static [Quote],
    pub words: &'static [&'static str],
    /// 글자·숫자·`_` 말고 이름에 드는 글자.
    pub name: &'static [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    Script,
    Python,
    Go,
    Json,
    Toml,
    Yaml,
    Shell,
    Markdown,
}

impl Lang {
    pub(super) const fn rules(self) -> &'static Rules {
        match self {
            Self::Rust => &RUST,
            Self::Script => &SCRIPT,
            Self::Python => &PYTHON,
            Self::Go => &GO,
            Self::Json => &JSON,
            Self::Toml => &TOML,
            Self::Yaml => &YAML,
            Self::Shell => &SHELL,
            Self::Markdown => &MARKDOWN,
        }
    }
}

/// 코드 울타리에 적힌 이름이나 파일의 확장자.
pub fn of_name(name: &str) -> Option<Lang> {
    Some(match name.to_ascii_lowercase().as_str() {
        "rust" | "rs" => Lang::Rust,
        "typescript" | "ts" | "tsx" | "mts" | "cts" | "javascript" | "js" | "jsx" | "mjs"
        | "cjs" => Lang::Script,
        "python" | "python3" | "py" | "pyi" => Lang::Python,
        "go" | "golang" => Lang::Go,
        "json" | "jsonc" | "json5" | "jsonl" => Lang::Json,
        "toml" => Lang::Toml,
        "yaml" | "yml" => Lang::Yaml,
        "shell" | "sh" | "bash" | "zsh" => Lang::Shell,
        "markdown" | "md" => Lang::Markdown,
        _ => return None,
    })
}

/// 파일의 이름으로 고른다. 두 OS 의 경로를 다 받는다.
pub fn of_path(path: &str) -> Option<Lang> {
    let name = path.rsplit(['/', '\\']).next()?;
    match name {
        "Cargo.lock" | "poetry.lock" | "uv.lock" => return Some(Lang::Toml),
        ".bashrc" | ".bash_profile" | ".profile" | ".zshrc" | ".zprofile" => {
            return Some(Lang::Shell);
        }
        _ => {}
    }
    // 이름이 점으로 시작하기만 하는 것(`.json`)은 확장자가 아니다.
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty()).then(|| of_name(ext))?
}

const RUST: Rules = Rules {
    style: Style::Rust,
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[quote("\"", true, true)],
    words: &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
        "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move",
        "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait",
        "true", "type", "union", "unsafe", "use", "where", "while",
    ],
    name: b"",
};

const SCRIPT: Rules = Rules {
    style: Style::Script,
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[
        quote("\"", true, false),
        quote("'", true, false),
        quote("`", true, true),
    ],
    words: &[
        "abstract",
        "as",
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "declare",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "from",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "interface",
        "keyof",
        "let",
        "namespace",
        "new",
        "null",
        "of",
        "private",
        "protected",
        "public",
        "readonly",
        "return",
        "satisfies",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "type",
        "typeof",
        "undefined",
        "var",
        "void",
        "while",
        "with",
        "yield",
    ],
    name: b"$",
};

const PYTHON: Rules = Rules {
    style: Style::Python,
    line: &["#"],
    block: None,
    quotes: &[
        quote("\"\"\"", true, true),
        quote("'''", true, true),
        quote("\"", true, false),
        quote("'", true, false),
    ],
    words: &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "case", "class",
        "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
        "if", "import", "in", "is", "lambda", "match", "nonlocal", "not", "or", "pass", "raise",
        "return", "self", "try", "while", "with", "yield",
    ],
    name: b"",
};

const GO: Rules = Rules {
    style: Style::Go,
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[
        quote("\"", true, false),
        quote("'", true, false),
        quote("`", false, true),
    ],
    words: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "fallthrough",
        "false",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "iota",
        "map",
        "nil",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "true",
        "type",
        "var",
    ],
    name: b"",
};

const JSON: Rules = Rules {
    style: Style::Json,
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[quote("\"", true, false)],
    words: &["false", "null", "true"],
    name: b"",
};

const TOML: Rules = Rules {
    style: Style::Toml,
    line: &["#"],
    block: None,
    quotes: &[
        quote("\"\"\"", true, true),
        quote("'''", false, true),
        quote("\"", true, false),
        quote("'", false, false),
    ],
    words: &["false", "inf", "nan", "true"],
    name: b"-+.:",
};

const YAML: Rules = Rules {
    style: Style::Yaml,
    line: &["#"],
    block: None,
    quotes: &[quote("\"", true, false), quote("'", false, false)],
    words: &[
        "False", "No", "Null", "True", "Yes", "false", "no", "null", "off", "on", "true", "yes",
    ],
    name: b"-+./",
};

const SHELL: Rules = Rules {
    style: Style::Shell,
    line: &["#"],
    block: None,
    quotes: &[quote("\"", true, true), quote("'", false, true)],
    words: &[
        "break", "case", "continue", "do", "done", "elif", "else", "esac", "exec", "exit",
        "export", "fi", "for", "function", "if", "in", "local", "readonly", "return", "set",
        "shift", "source", "then", "trap", "unset", "until", "while",
    ],
    name: b"-+./$:",
};

const MARKDOWN: Rules = Rules {
    style: Style::Markdown,
    line: &[],
    block: Some(("<!--", "-->")),
    quotes: &[],
    words: &[],
    name: b"",
};
