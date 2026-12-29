#![allow(clippy::unwrap_used)]

use super::*;

/// 색이 있는 토막만 `종류:글` 로. 줄은 ` / ` 로 나눈다.
fn colored(lang: Lang, text: &str) -> String {
    let painted = paint(Some(lang), text, View::ALL);
    assert_eq!(joined(&painted.lines), text, "{lang:?}");
    assert_eq!(painted.lines.len(), painted.total);
    let line = |line: &Line| {
        line.iter()
            .filter(|s| s.k != Kind::Plain)
            .map(|s| format!("{}:{}", name(s.k), s.s))
            .collect::<Vec<_>>()
            .join(" ")
    };
    painted
        .lines
        .iter()
        .map(line)
        .collect::<Vec<_>>()
        .join(" / ")
}

fn name(k: Kind) -> &'static str {
    match k {
        Kind::Plain => "",
        Kind::Comment => "com",
        Kind::Text => "str",
        Kind::Number => "num",
        Kind::Word => "kw",
        Kind::Name => "fn",
    }
}

fn joined(lines: &[Line]) -> String {
    let line = |l: &Line| l.iter().map(|s| s.s.as_str()).collect::<String>();
    lines.iter().map(line).collect::<Vec<_>>().join("\n")
}

const LANGS: [Lang; 9] = [
    Lang::Rust,
    Lang::Script,
    Lang::Python,
    Lang::Go,
    Lang::Json,
    Lang::Toml,
    Lang::Yaml,
    Lang::Shell,
    Lang::Markdown,
];

#[test]
fn each_language_is_read_by_its_own_table() {
    use Lang::*;
    let mut wrong = Vec::new();
    for (lang, text, want) in [
        (
            Rust,
            "let n = add(1_0, 2.5);",
            "kw:let fn:add num:1_0 num:2.5",
        ),
        (Rust, "for i in 0..5 {}", "kw:for kw:in num:0 num:5"),
        (Rust, "/* a /* b */ c */ x", "com:/* a /* b */ c */"),
        (
            Rust,
            "r#\"a \" b\"# + b\"c\" + 'x' + '\\n'",
            "str:r#\"a \" b\"# str:b\"c\" str:'x' str:'\\n'",
        ),
        (Rust, "fn f<'a>(s: &'a str) -> '가'", "kw:fn str:'가'"),
        (Rust, "vec![r#type] != a.r#match", "fn:vec"),
        (Rust, "a.await; b.type()", "kw:await fn:type"),
        (
            Rust,
            "\"가\n// 나\" // 다",
            "str:\"가 / str:// 나\" com:// 다",
        ),
        (
            Script,
            "const res = await api.post(\"/login\", { a });",
            "kw:const kw:await fn:post str:\"/login\"",
        ),
        (
            Script,
            "s.replace(/[/*\"]/g, '') // 끝",
            "fn:replace str:/[/*\"]/g str:'' com:// 끝",
        ),
        (Script, "a / b / c; return /x/;", "kw:return str:/x/"),
        (Script, "<b>it</b> or </b>", ""),
        (
            Script,
            "`a\n${b}` + 'it\\'s'",
            "str:`a / str:${b}` str:'it\\'s'",
        ),
        (Script, "'열린\nlet x", "str:'열린 / kw:let"),
        (Script, "p.catch(e); $(a)", "fn:catch fn:$"),
        (
            Python,
            "@app.route('/')\ndef f(a): # b",
            "fn:@app.route str:'/' / kw:def fn:f com:# b",
        ),
        (
            Python,
            "f\"{a}\" + rb'\\'' + '''b\nc'''",
            "str:f\"{a}\" str:rb'\\'' str:'''b / str:c'''",
        ),
        (
            Python,
            "re.match(p, s) if x else None",
            "fn:match kw:if kw:else kw:None",
        ),
        (
            Go,
            "func main() { s := `a\\` + \"b\" }",
            "kw:func fn:main str:`a\\` str:\"b\"",
        ),
        (
            Json,
            "{\"a\" : [1, -2.5e3, true, \"b\"]}",
            "fn:\"a\" num:1 num:2.5e3 kw:true str:\"b\"",
        ),
        (
            Toml,
            "[a.b] # c\nd-e = 1979-05-27\n\"f\" = '\\'",
            "fn:[a.b] com:# c / fn:d-e num:1979-05-27 / fn:\"f\" str:'\\'",
        ),
        (Toml, "x = [\n  [\"a\", 1],\n]", "fn:x / str:\"a\" num:1 / "),
        (
            Yaml,
            "- name: it's a#b # c\n  url: http://x:80/y",
            "fn:name com:# c / fn:url",
        ),
        (
            Yaml,
            "\"a b\": 'c'\nn: -1.5\nv: 1.2.3\nid: 9abc",
            "fn:\"a b\" str:'c' / fn:n num:-1.5 / fn:v num:1.2.3 / fn:id",
        ),
        (
            Shell,
            "if [ $# -gt 0 ]; then echo \"a\nb\"; fi # c",
            "kw:if num:0 kw:then str:\"a / str:b\" kw:fi com:# c",
        ),
        (Shell, "run --if a\\'b x.if\nrun() {", " / fn:run"),
        (
            Shell,
            "a=\"$(tr -d '\"' < \"$b\" | f \"$(g)\")\" # c\nexit",
            "str:\"$(tr -d '\"' < \"$b\" | f \"$(g)\")\" com:# c / kw:exit",
        ),
        (
            Script,
            "`a ${b ? `c ${'}'}` : \"`\"} \\` d` + 1",
            "str:`a ${b ? `c ${'}'}` : \"`\"} \\` d` num:1",
        ),
        (
            Shell,
            "cat <<'EOF' > x\nit's\nEOF\nexit 1",
            " / str:it's /  / kw:exit num:1",
        ),
        (
            Shell,
            "echo $((1 << 2))\nx <<< y\nexit",
            "num:1 num:2 /  / kw:exit",
        ),
        (
            Markdown,
            "# 가 `나`\n다 `라` 마 `",
            "kw:# 가 `나` / str:`라`",
        ),
        (
            Markdown,
            "```rs\n# a `b`\n~~~\n```\n<!-- c\nd --> e",
            "com:```rs /  /  / com:``` / com:<!-- c / com:d -->",
        ),
    ] {
        let got = colored(lang, text);
        if got != want {
            wrong.push(format!("{lang:?} {text:?}\n  나옴 {got}\n  바람 {want}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_language_comes_from_the_fence_or_the_file_name() {
    for (path, want) in [
        ("src/main.rs", Some(Lang::Rust)),
        ("a\\b\\C.TSX", Some(Lang::Script)),
        ("a.d/Cargo.lock", Some(Lang::Toml)),
        ("x/.zshrc", Some(Lang::Shell)),
        ("a.rs/README", None),
        (".json", None),
        ("a.", None),
        ("", None),
    ] {
        assert_eq!(of_path(path), want, "{path}");
    }
    assert_eq!(of_name("Python"), Some(Lang::Python));
    assert_eq!(of_name("console"), None);
    assert_eq!(of_name(""), None);
}

#[test]
fn a_view_gives_the_lines_asked_for_in_the_colors_of_the_whole() {
    let text = "/* 하나\n둘\n셋 */ let x\n넷";
    let view = View {
        from: 1,
        lines: 2,
        ..View::ALL
    };
    let got = paint(Some(Lang::Rust), text, view);
    assert_eq!(
        (got.total, got.plain, joined(&got.lines).as_str()),
        (4, false, "둘\n셋 */ let x")
    );
    assert_eq!(
        got.lines[0],
        [Span {
            s: "둘".into(),
            k: Kind::Comment
        }]
    );
    // 글 밖의 줄은 없다.
    for from in [4, usize::MAX] {
        assert!(
            paint(Some(Lang::Rust), text, View { from, ..View::ALL })
                .lines
                .is_empty()
        );
    }
    assert!(
        paint(
            Some(Lang::Rust),
            text,
            View {
                lines: 0,
                ..View::ALL
            }
        )
        .lines
        .is_empty()
    );
    // 빈 글은 빈 줄 하나다.
    assert_eq!(paint(None, "", View::ALL).lines, [Line::new()]);
}

#[test]
fn a_view_stops_at_its_limits() {
    let width = View {
        width: 3,
        ..View::ALL
    };
    for lang in [None, Some(Lang::Rust)] {
        assert_eq!(
            joined(&paint(lang, "가나다라\n\"ab\"cd\nlet", width).lines),
            "가나다\n\"ab\nlet"
        );
    }
    let bytes = |bytes| paint(None, "1234\n56\n7", View { bytes, ..View::ALL });
    assert_eq!(joined(&bytes(6).lines), "1234\n56");
    // 첫 줄은 한도를 넘어도 준다 — 다음을 물을 때 나아간다.
    assert_eq!(joined(&bytes(1).lines), "1234");
    assert_eq!(bytes(1).total, 3);
}

#[test]
fn an_unknown_or_very_long_text_comes_without_color() {
    let unknown = paint(None, "let x", View::ALL);
    assert!(unknown.plain && unknown.lines[0].iter().all(|s| s.k == Kind::Plain));
    let at = "a".repeat(COLOR_MAX);
    assert!(!paint(Some(Lang::Rust), &at, View::ALL).plain);
    assert!(paint(Some(Lang::Rust), &(at + "a"), View::ALL).plain);
}

/// 어떤 글에도 패닉하지 않고 글자를 잃지 않는다.
#[test]
fn no_short_text_panics_or_loses_letters() {
    const UNITS: [&str; 20] = [
        "'", "\"", "`", "\\", "/", "*", "#", "\n", " ", "가", "r", "1", ".", "<", "=", "[", "]",
        "$", ":", "-",
    ];
    for lang in LANGS {
        for n in 0..UNITS.len().pow(4) {
            let text: String = (0..4)
                .map(|i| UNITS[n / UNITS.len().pow(i) % UNITS.len()])
                .collect();
            let got = paint(Some(lang), &text, View::ALL);
            assert_eq!(joined(&got.lines), text, "{lang:?}");
        }
    }
}

/// 내다보기가 헛일이 되는 글에서도 걸리는 시간이 길이에 비례한다. 제곱이면 몇 분이 걸린다.
#[test]
fn hostile_text_takes_time_in_proportion_to_its_length() {
    let started = std::time::Instant::now();
    for unit in [
        "'", "\"", "`", "/", "/*", "/[", "= /[ ", "<<A ", "<<A\n", "r#", "r#\"", "'\\", "[", "[a",
        "\"$(", "`${", "\"$('", "a ", "a  \t", "``` ", "<!-", "\\", "가", "@a", "- ", "'''",
    ] {
        let text = unit.repeat(COLOR_MAX / unit.len());
        for lang in LANGS {
            let got = paint(Some(lang), &text, View::ALL);
            assert!(!got.plain && got.lines.len() == got.total);
        }
    }
    assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
}

#[test]
fn a_span_travels_as_text_and_a_short_kind() {
    let lines = paint(Some(Lang::Rust), "let a", View::ALL).lines;
    assert_eq!(
        serde_json::to_string(&lines).unwrap(),
        r#"[[{"s":"let","k":"kw"},{"s":" a","k":""}]]"#
    );
}
