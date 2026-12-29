//! 5개 언어의 표와 쓰는 곳을 대조한다 — 빠진 키, 어긋난 인자 자리, 없는 키를 쓰는 코드, 아무도 쓰지 않는 문구를 막는다(0.7.2 의
//! `check-l10n.sh` 몫). `cargo test` 로 두 OS 의 CI 에서 돈다.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::Path;

use omk_app_core::l10n::{Lang, Strings};

/// 0.7.2 에서 온 표에 남겨 둔, 이 앱이 쓰지 않는 문구. 표를 그대로 두려고 지우지 않는다.
/// 지난 대화를 지우는 것은 화면이 아직 부르지 않는다 — 붙이면 여기서 뺀다.
const UNUSED: &[&str] = &[
    "chat.past.deleteAll",
    "chat.past.deleted",
    "chat.past.deleting",
    "chat.past.keptBusy",
    "chat.past.notDeleted",
    "chat.past.nothing",
    "chat.past.wasGone",
];

/// 문구가 아니라 웹뷰에 탭의 번호를 두는 칸의 이름.
const TABS: &str = "omk.tabs";

/// 문구의 인자 자리 — 차례 없는 것은 나온 대로, 번호 있는 것은 번호로.
fn holes(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut n = 0;
    for part in s.split('%').skip(1) {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        let rest = &part[digits.len()..];
        let (at, rest) = match rest.strip_prefix('$') {
            Some(r) => (digits.parse().unwrap(), r),
            None => {
                n += 1;
                (n, part)
            }
        };
        let kind = ["@", "ld"].into_iter().find(|k| rest.starts_with(k));
        out.push(format!("{at}{}", kind.unwrap_or("?")));
    }
    out.sort();
    out
}

fn files(dir: &Path, ext: &[&str], out: &mut Vec<(String, String)>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            files(&p, ext, out);
        } else if p.extension().is_some_and(|x| ext.iter().any(|e| x == *e)) {
            let text = std::fs::read_to_string(&p).unwrap();
            out.push((p.display().to_string(), text));
        }
    }
}

/// `before` 바로 뒤에서 `end` 까지의 글.
fn after<'a>(text: &'a str, before: &str, end: char) -> Vec<&'a str> {
    text.split(before)
        .skip(1)
        .filter_map(|r| r.split(end).next())
        .collect()
}

/// (파일, 키) — Rust 는 `key!("…")`, 화면은 `t('…'` 와 `data-t…="…"`.
fn used() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    let mut rust = Vec::new();
    files(&root.join("src"), &["rs"], &mut rust);
    files(&root.join("../omk-app/src"), &["rs"], &mut rust);
    let mut ui = Vec::new();
    files(&root.join("../omk-app/ui"), &["html", "js"], &mut ui);
    for (f, text) in &rust {
        // 줄이 나뉜 `key!(` 도 본다.
        for k in after(&text.split_whitespace().collect::<String>(), "key!(\"", '"') {
            out.push((f.clone(), k.to_owned()));
        }
    }
    for (f, text) in &ui {
        let mut keys = Vec::new();
        for attr in ["data-t=\"", "data-t-label=\"", "data-t-placeholder=\""] {
            keys.extend(after(text, attr, '"'));
        }
        // `t('a')` 와 `t(x ? "a" : "b")` — 따옴표 안의 점이 든 글은 모두 키다. 줄마다 따로 짝을 맞춘다.
        if f.ends_with(".js") {
            for (line, q) in text.lines().flat_map(|l| [(l, '\''), (l, '"')]) {
                keys.extend(line.split(q).skip(1).step_by(2).filter(|s| {
                    s.contains('.')
                        && !s.starts_with('.') // `.atList` 같은 고르개
                        && *s != TABS
                        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
                }));
            }
        }
        out.extend(keys.into_iter().map(|k| (f.clone(), k.to_owned())));
    }
    out
}

/// 화면이 말하는 두 언어(ko·en)는 표가 같아야 한다. 나머지는 빠진 문구가 영어로 채워지므로, 여기서 걸리는 것은 지운 문구가 남은 것과
/// 어긋난 인자 자리다.
#[test]
fn every_language_has_the_same_keys_and_arguments() {
    let ko = Strings::for_os(Lang::Ko, false);
    assert!(ko.keys().count() > 140);
    for lang in Lang::ALL {
        let s = Strings::for_os(lang, false);
        assert_eq!(
            ko.keys().collect::<Vec<_>>(),
            s.keys().collect::<Vec<_>>(),
            "{lang:?}"
        );
        for k in ko.keys() {
            assert!(!s.get(k).trim().is_empty(), "{lang:?} {k}");
            let (a, b) = (holes(ko.get(k)), holes(s.get(k)));
            assert_eq!(a, b, "{lang:?} {k}");
            assert!(a.iter().all(|h| !h.ends_with('?')), "{lang:?} {k}");
        }
    }
}

/// 새 글은 한국어와 영어만 만든다 — 다른 언어에서는 키 이름이 아니라 영어로 보인다.
#[test]
fn a_word_not_yet_translated_is_said_in_english() {
    let (ko, en) = (
        Strings::for_os(Lang::Ko, false),
        Strings::for_os(Lang::En, false),
    );
    assert_ne!(ko.get("chat.delete.one"), en.get("chat.delete.one"));
    for lang in [Lang::De, Lang::Ja, Lang::ZhHans] {
        let s = Strings::for_os(lang, false);
        assert_eq!(s.get("chat.delete.one"), en.get("chat.delete.one"));
        // 옮긴 것은 그 언어 그대로다.
        assert_ne!(s.get("chat.past.busyWhy"), en.get("chat.past.busyWhy"));
    }
}

#[test]
fn every_key_in_use_exists_and_every_key_is_used() {
    let ko = Strings::for_os(Lang::Ko, false);
    let all: BTreeSet<&str> = ko.keys().collect();
    let used = used();
    assert!(used.iter().any(|(f, _)| f.ends_with(".js")));
    for (f, k) in &used {
        assert!(all.contains(k.as_str()), "{f}: {k}");
    }
    let used: BTreeSet<&str> = used.iter().map(|(_, k)| k.as_str()).collect();
    let idle: Vec<&str> = all
        .iter()
        .copied()
        .filter(|k| !used.contains(k.strip_suffix(".windows").unwrap_or(k)))
        .collect();
    assert_eq!(idle, UNUSED);
}

#[test]
fn windows_words_replace_the_mac_ones_only_on_windows() {
    for lang in Lang::ALL {
        let (mac, win) = (Strings::for_os(lang, false), Strings::for_os(lang, true));
        let own: Vec<&str> = mac.keys().filter(|k| k.ends_with(".windows")).collect();
        assert!(!own.is_empty());
        for k in own {
            let base = k.strip_suffix(".windows").unwrap();
            assert_ne!(mac.get(base), base, "{lang:?} {k}: 짝이 없다");
            assert_eq!(win.get(base), mac.get(k));
            assert_ne!(mac.get(base), mac.get(k), "{lang:?} {k}");
        }
        for word in ["Finder", "Keychain"] {
            let left: Vec<&str> = win.keys().filter(|k| win.get(k).contains(word)).collect();
            assert!(left.is_empty(), "{lang:?} {left:?}");
        }
    }
}

/// 엔진이 이름을 바꾸면 앱은 받은 글(터미널의 말)로 돌아간다. 앱이 아는 이름은 모두 엔진에 있어야 한다.
#[test]
fn every_name_the_app_words_is_said_by_the_engine() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ours = std::fs::read_to_string(root.join("src/said.rs")).unwrap();
    let ours = ours.split("#[cfg(test)]").next().unwrap();
    // 이름은 낱말과 밑줄뿐이다 — 문구 키와 파일에는 점이 있다.
    let names: Vec<&str> = ours
        .split('"')
        .skip(1)
        .step_by(2)
        .filter(|s| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_lowercase() || "_1".contains(c))
        })
        .collect();
    assert!(names.len() > 40, "{names:?}");
    let mut engine = Vec::new();
    files(&root.join("../omk-desk/src"), &["rs"], &mut engine);
    for name in names {
        let quoted = format!("\"{name}\"");
        assert!(
            engine.iter().any(|(_, text)| text.contains(&quoted)),
            "{name}"
        );
    }
}
