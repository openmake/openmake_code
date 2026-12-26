//! tsc 가 물은 파일을 실제로 봤나. `tsc -p` 는 tsconfig 가 넣은 파일(과 그것이 부르는 파일)만 보고 나머지는 말없이 지나간다 — `files: []` 에
//! `references` 만 있는 루트, `exclude` 한 시험 파일, `allowJs` 없는 `.js`. 그 0건을 "오류 없음" 으로 읽으면 안 된다.
//!
//! 넣었는지가 tsconfig 만으로 확실하지 않을 때만 같은 실행에 `--listFiles` 를 붙여 본 파일의 목록을 받는다(tsc 는 진단을 다 낸 뒤에 적는다 —
//! 5.4·6.0·7.1 에서 쟀다). 확실할 때의 인자는 계약의 시험 사례가 정한 그대로다.

use std::cell::OnceCell;
use std::collections::HashSet;

use serde_json::Value;

use crate::node_path;

/// 목록까지 받을 때의 출력 상한 — 한 줄이 100자면 파일 8만 개다.
pub(crate) const LIST_MAX: usize = 8 * 1024 * 1024;

const JS: [&str; 4] = [".js", ".jsx", ".mjs", ".cjs"];
/// tsconfig 가 따로 말하지 않아도 넣지 않는 폴더. `.` 으로 시작하는 것도 넣지 않는다.
const SKIPPED: [&str; 3] = ["node_modules", "bower_components", "jspm_packages"];

/// 물은 파일이 tsc 의 실행에 드는가.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Seen {
    Yes,
    /// `allowJs` 가 없는 `.js` — 다른 파일이 불러도 보지 않는다.
    No,
    /// 목록을 봐야 안다.
    Ask,
}

/// tsconfig 만 보고 아는 만큼. 주석이 있거나 `extends` 하는 설정은 풀지 않고 묻는다. FS 를 보므로 관문 안에서 부른다.
pub(crate) fn seen(config: &str, file: &str) -> Seen {
    let text = std::fs::read_to_string(config).unwrap_or_default();
    let Ok(Value::Object(o)) = serde_json::from_str(&text) else {
        return Seen::Ask;
    };
    let options = o.get("compilerOptions").and_then(Value::as_object);
    let has = |k: &str| options.is_some_and(|o| o.keys().any(|n| n.eq_ignore_ascii_case(k)));
    if o.contains_key("extends") {
        return Seen::Ask;
    }
    if JS.contains(&node_path::extname(file).as_str()) {
        return match has("allowJs") || has("checkJs") {
            true => Seen::Ask,
            false => Seen::No,
        };
    }
    let narrowed = ["files", "include", "exclude", "references"];
    if narrowed.iter().any(|k| o.contains_key(*k)) || has("outDir") || has("declarationDir") {
        return Seen::Ask;
    }
    let below = node_path::relative_slash(&node_path::dirname(config), file);
    let mut parts = below.split('/');
    match parts.any(|p| p.starts_with('.') || SKIPPED.contains(&p)) || shadowed(file) {
        true => Seen::Ask,
        false => Seen::Yes,
    }
}

/// 같은 이름의 `.ts` 가 있으면 tsc 는 `.tsx`·`.d.ts` 를 넣지 않는다.
fn shadowed(file: &str) -> bool {
    let twins: [(&str, &[&str]); 4] = [
        (".d.ts", &[".ts", ".tsx"]),
        (".d.mts", &[".mts"]),
        (".d.cts", &[".cts"]),
        (".tsx", &[".ts"]),
    ];
    let found = twins
        .iter()
        .find_map(|(end, by)| Some((file.strip_suffix(end)?, by)));
    found.is_some_and(|(stem, by)| {
        by.iter()
            .any(|e| std::path::Path::new(&format!("{stem}{e}")).exists())
    })
}

fn slash(p: &str) -> String {
    p.replace(node_path::SEP, "/")
}

/// 출력에 든 파일 목록. 보통은 한 줄이 절대경로 하나다. 설정이 `explainFiles` 를 켰으면(4.2 부터) 대신 도는 폴더 `cwd` 기준의 경로와, 그 아래에 두 칸
/// 들여 쓴 까닭이 온다 — 끄는 인자는 앞 판에서 오류라 붙이지 않고 읽는다.
fn listed(out: &str, cwd: &str) -> Vec<String> {
    let absolute = |l: &str| {
        let b = l.as_bytes();
        let drive =
            b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && b"/\\".contains(&b[2]);
        l.starts_with('/') || drive
    };
    let source = |l: &str| {
        let ends = [".ts", ".tsx", ".mts", ".cts", ".json"];
        ends.iter().chain(&JS).any(|e| l.ends_with(e))
    };
    let mut lines = out.split('\n').map(|l| l.trim_end_matches('\r')).peekable();
    let mut found = Vec::new();
    while let Some(l) = lines.next() {
        if !source(l) || l.starts_with(char::is_whitespace) {
            continue;
        }
        if absolute(l) {
            found.push(slash(l));
        } else if lines.peek().is_some_and(|n| n.starts_with("  ")) && !l.contains(": error TS") {
            found.push(slash(&node_path::resolve(cwd, l)));
        }
    }
    found
}

/// tsc 가 본 파일들. 파일마다 다시 풀지 않게 realpath 는 한 번만, 필요할 때 구한다.
pub(crate) struct Listed {
    files: HashSet<String>,
    real: OnceCell<HashSet<String>>,
}

impl Listed {
    pub(crate) fn new(out: &str, cwd: &str) -> Listed {
        Listed {
            files: listed(out, cwd).into_iter().collect(),
            real: OnceCell::new(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// 그 파일이 있나. 글자가 같지 않으면(대소문자, 자모를 풀어 쓴 한글, 이름이 다른 링크) realpath 로 견준다. FS 를 보므로 관문 안에서 부른다.
    pub(crate) fn holds(&self, file: &str) -> bool {
        if self.files.contains(&slash(file)) {
            return true;
        }
        let Ok(file) = crate::realpath::native(file) else {
            return false;
        };
        let real = || {
            let all = self.files.iter();
            all.filter_map(|f| crate::realpath::native(f).ok())
                .collect()
        };
        self.real.get_or_init(real).contains(&file)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::{Listed, Seen, listed, seen};
    use crate::node_path::join;

    /// 비운 폴더 하나 — 시험이 끝나면 지운다.
    struct Dir(String);
    impl Dir {
        fn new(tag: &str) -> Dir {
            let raw = std::env::temp_dir().join(format!("omk-tsc-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&raw);
            std::fs::create_dir_all(&raw).expect("폴더");
            Dir(crate::realpath::native(&raw).expect("realpath"))
        }
        fn put(&self, rel: &str, text: &str) -> String {
            let p = join(&[&self.0, rel]);
            std::fs::create_dir_all(crate::node_path::dirname(&p)).expect("폴더");
            std::fs::write(&p, text).expect("쓰기");
            p
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 확실한 것만 목록 없이 가른다. tsc 5.4·6.0·7.1 의 `--listFiles` 와 맞는 것을 쟀다.
    #[test]
    fn only_a_plain_config_is_decided_without_the_list() {
        use Seen::{Ask, No, Yes};
        let d = Dir::new("seen");
        for f in ["t.ts", "t.d.ts", "t.tsx", "u.d.ts"] {
            d.put(f, "");
        }
        let strict = r#"{"compilerOptions":{"strict":true,"target":"es2022"}}"#;
        let cases = [
            ("{}", "a.ts", Yes),
            ("{}", "src/한글/a.tsx", Yes),
            (strict, "src/a.mts", Yes),
            (strict, "u.d.ts", Yes),
            ("{}", "a.js", No),
            (strict, "src/a.mjs", No),
            (r#"{"include":["src"]}"#, "src/a.jsx", No),
            // 넣고 빼는 규칙이 있거나, 다른 설정을 잇거나, 다 읽지 못한다.
            (r#"{"files":[],"references":[]}"#, "src/a.ts", Ask),
            (r#"{"files":["src/b.ts"]}"#, "src/a.ts", Ask),
            (r#"{"include":["src"]}"#, "src/a.ts", Ask),
            (r#"{"exclude":["**/*.test.ts"]}"#, "a.test.ts", Ask),
            (r#"{"extends":"./base.json"}"#, "a.ts", Ask),
            (r#"{"extends":"./base.json"}"#, "a.js", Ask),
            (r#"{"compilerOptions":{"allowJs":true}}"#, "a.js", Ask),
            (r#"{"compilerOptions":{"CheckJS":true}}"#, "a.js", Ask),
            (r#"{"compilerOptions":{"outDir":"dist"}}"#, "dist/a.ts", Ask),
            (
                r#"{"compilerOptions":{"declarationDir":"types"}}"#,
                "types/a.ts",
                Ask,
            ),
            ("{ // 설명\n}", "a.ts", Ask),
            ("", "a.js", Ask),
            // 따로 말하지 않아도 넣지 않는 자리와, 같은 이름의 `.ts` 에 가린 것.
            ("{}", "node_modules/x/a.ts", Ask),
            ("{}", ".next/types/a.ts", Ask),
            ("{}", "t.d.ts", Ask),
            ("{}", "t.tsx", Ask),
        ];
        for (config, file, want) in cases {
            let config_at = d.put("tsconfig.json", config);
            assert_eq!(
                seen(&config_at, &join(&[&d.0, file])),
                want,
                "{config} {file}"
            );
        }
    }

    #[test]
    fn the_list_is_absolute_source_paths_only() {
        let out = "src/a.ts(1,1): error TS1: '/x/no.ts\n/w/lib/lib.d.ts\r\nC:/w/a b.tsx\nD:\\w\\c.js\n  /w/indent.ts\n/w/README.md\nerror TS5: /w/z.ts\n/w/가.mts";
        let want = [
            "/w/lib/lib.d.ts",
            "C:/w/a b.tsx",
            "D:\\w\\c.js",
            "/w/가.mts",
        ];
        let want = want.map(|p| p.replace(crate::node_path::SEP, "/"));
        assert_eq!(listed(out, "/w"), want);
        assert!(listed("", "/w").is_empty() && Listed::new("x", "/w").is_empty());
    }

    /// `explainFiles` 를 켠 설정의 출력 — 4.2·4.9·5.4·6.0·7.1 이 같은 꼴이다. 까닭이 따르지 않는 줄은 목록이 아니다.
    #[test]
    fn an_explained_list_is_read_too() {
        let d = Dir::new("explained");
        let out = "src/bad.ts(1,14): error TS2322: Type 'x' is not assignable to './b.ts\n  Types of property 'a' are incompatible.\n../shared/b.ts\r\n  Imported via \"../shared/b\" from file 'src/a.ts'\nsrc/가 a.ts\n  Matched by include pattern 'src' in 'tsconfig.json'\n  File is ECMAScript module\nsrc/c.ts\nsrc/d.ts";
        let cwd = join(&[&d.0, "app"]);
        let want = ["shared/b.ts", "app/src/가 a.ts"];
        let want = want.map(|p| join(&[&d.0, p]).replace('\\', "/"));
        assert_eq!(listed(out, &cwd), want);
    }

    /// 목록의 글자가 달라도 같은 파일이면 본 것이다 — 아니면 멀쩡한 프로젝트에 경고가 간다.
    #[test]
    fn the_same_file_is_found_however_it_is_written() {
        let holds = |list: &[&str], f: &str| Listed::new(&list.join("\n"), "/").holds(f);
        let d = Dir::new("holds");
        let (a, other) = (d.put("src/App.ts", ""), d.put("lib/App.ts", ""));
        let slash = a.replace('\\', "/");
        assert!(holds(&[&slash], &a));
        assert!(!holds(&[&other], &a));
        assert!(!holds(&[], &a));
        // 대소문자를 가리지 않는 디스크에서는 다르게 적힌 것도 같은 파일이다.
        let upper = slash.replace("/src/App.ts", "/SRC/app.ts");
        assert_eq!(holds(&[&upper], &a), std::path::Path::new(&upper).exists());
        // 자모를 풀어 쓴 한글 — macOS 의 디스크는 같은 파일로 본다.
        let ga = d.put("src/가.ts", "");
        let split = ga.replace('가', "\u{1100}\u{1161}");
        assert_eq!(holds(&[&split], &ga), std::path::Path::new(&split).exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link = join(&[&d.0, "link"]);
            symlink(join(&[&d.0, "src"]), &link).expect("링크");
            assert!(holds(&[&format!("{link}/App.ts")], &a));
            assert!(holds(&[&a], &format!("{link}/App.ts")));
            // 이름이 다른 링크로 본 것.
            let named = join(&[&d.0, "src/l.ts"]);
            symlink(&other, &named).expect("링크");
            assert!(holds(&[&named], &other) && !holds(&[&named], &a));
            // 목록은 한 번만 푼다 — 파일마다 다시 풀면 큰 프로젝트에서 몇 초가 걸린다.
            let list = Listed::new(&named, "/");
            assert!(!list.holds(&a));
            std::fs::remove_file(&named).expect("지우기");
            assert!(list.holds(&other));
        }
    }
}
