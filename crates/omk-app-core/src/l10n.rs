//! 화면의 문구(ko·en) — `l10n/<언어>.lproj` 의 표 둘을 실행 파일에 묻는다. `Localizable.strings` 는 0.7.2 의 표 그대로이고 새 키는
//! `Extra.strings` 에만 둔다. 키는 코드에서 [`key!`](crate::key) 로만 적는다 — `tests/l10n.rs` 가 그것을 모아 표와 대조한다.

use std::collections::BTreeMap;

use omk_bridge_host::visible;
use serde::Serialize;

/// 문구 키 — 그대로 돌려준다. 이 꼴로 적은 키만 시험이 찾는다.
#[macro_export]
macro_rules! key {
    ($k:literal) => {
        $k
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Ko,
    En,
    Ja,
    ZhHans,
    De,
}

impl Lang {
    pub const ALL: [Lang; 5] = [Lang::Ko, Lang::En, Lang::Ja, Lang::ZhHans, Lang::De];

    /// BCP 47 — 화면의 `lang` 과 날짜 표시에 쓴다.
    pub fn tag(self) -> &'static str {
        match self {
            Lang::Ko => "ko",
            Lang::En => "en",
            Lang::Ja => "ja",
            Lang::ZhHans => "zh-Hans",
            Lang::De => "de",
        }
    }

    /// 화면이 말하는 언어. 나머지의 표는 남겨 두지만 새 문구를 넣지 않는다 — 없는 문구는 영어로 읽힌다([`Strings::for_os`]).
    pub const SPOKEN: [Lang; 2] = [Lang::Ko, Lang::En];

    /// OS 의 언어 목록(앞이 먼저)에서 화면이 말하는 언어 — 하나도 없으면 영어.
    pub fn pick<S: AsRef<str>>(preferred: impl IntoIterator<Item = S>) -> Lang {
        preferred
            .into_iter()
            .find_map(|p| {
                let p = p.as_ref().to_ascii_lowercase();
                match p.split(['-', '_']).next()? {
                    "ko" => Some(Lang::Ko),
                    "en" => Some(Lang::En),
                    _ => None,
                }
            })
            .unwrap_or(Lang::En)
    }

    fn sources(self) -> [&'static str; 2] {
        macro_rules! tables {
            ($d:literal) => {
                [
                    include_str!(concat!("../l10n/", $d, ".lproj/Localizable.strings")),
                    include_str!(concat!("../l10n/", $d, ".lproj/Extra.strings")),
                ]
            };
        }
        match self {
            Lang::Ko => tables!("ko"),
            Lang::En => tables!("en"),
            Lang::Ja => tables!("ja"),
            Lang::ZhHans => tables!("zh-Hans"),
            Lang::De => tables!("de"),
        }
    }
}

/// 화면 글 — 키(와 인자) 또는 원문. 그리는 순간에 [`Strings::text`] 가 글자로 바꾼다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Text {
    Key(&'static str, Vec<Text>),
    Raw(String),
}

impl Text {
    pub fn key(k: &'static str) -> Text {
        Text::Key(k, Vec::new())
    }

    pub fn with(k: &'static str, arg: impl Into<String>) -> Text {
        Text::Key(k, vec![Text::Raw(arg.into())])
    }
}

/// 말 하나와 곁에 둘 것. 문장에 끼우지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub text: Text,
    pub given: Vec<Given>,
}

/// 말 곁에 둘 것 하나. 받은 글은 무엇이라고 적혀 있든 앱이 시키는 명령으로 보이면 안 된다 — 갈래를 글이 아니라 여기서 정한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Given {
    /// 받은 글. 앞은 누구의 무엇인지를 적은 문구의 키다. 문장의 끝이 이미 말하면(`까닭:`) 비운다.
    Got(Option<&'static str>, String),
    /// 앱이 주는 명령.
    Run(Text),
    /// 앱의 말.
    Word(Text),
}

impl From<Text> for Told {
    fn from(text: Text) -> Told {
        Told {
            text,
            given: Vec::new(),
        }
    }
}

/// 화면이 그리는 말 하나 — 우리가 하는 말과, 제 칸에 보일 것(하나가 한 줄).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Line {
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub given: Vec<Beside>,
    /// 터미널용 실행 파일을 받는 법의 단추를 단다.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub guide: bool,
}

/// 제 칸에 그리는 것 하나.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Beside {
    /// 칸 위에 적는 이름.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub text: String,
    /// 앱이 주는 명령이다. 이것만 명령의 모양으로 그린다.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub run: bool,
}

impl From<String> for Line {
    fn from(text: String) -> Line {
        Line {
            text,
            ..Line::default()
        }
    }
}

impl From<&str> for Line {
    fn from(text: &str) -> Line {
        text.to_owned().into()
    }
}

/// 한 언어의 표.
#[derive(Debug, Clone)]
pub struct Strings {
    pub lang: Lang,
    table: BTreeMap<String, String>,
}

impl Strings {
    pub fn new(lang: Lang) -> Strings {
        Strings::for_os(lang, cfg!(windows))
    }

    /// Windows 에서는 `<키>.windows` 가 있으면 그것이 `<키>` 의 문구다(Finder·키체인·샌드박스처럼 OS 마다 다른 말).
    pub fn for_os(lang: Lang, windows: bool) -> Strings {
        let own = lang.sources().into_iter().flat_map(parse);
        let mut table: BTreeMap<String, String> = if Lang::SPOKEN.contains(&lang) {
            own.collect()
        } else {
            let en = Lang::En.sources().into_iter().flat_map(parse);
            en.chain(own).collect()
        };
        if windows {
            let own: Vec<(String, String)> = table
                .iter()
                .filter_map(|(k, v)| Some((k.strip_suffix(".windows")?.to_owned(), v.clone())))
                .collect();
            table.extend(own);
        }
        Strings { lang, table }
    }

    /// 화면(JS)에 넘기는 표.
    pub fn table(&self) -> &BTreeMap<String, String> {
        &self.table
    }

    /// 문구 — 없는 키는 키를 그대로 보인다(0.7.2 의 `NSLocalizedString` 과 같다. 시험이 그런 키를 막는다).
    pub fn get<'a>(&'a self, key: &'a str) -> &'a str {
        self.table.get(key).map_or(key, String::as_str)
    }

    pub fn text(&self, t: &Text) -> String {
        match t {
            Text::Raw(s) => s.clone(),
            Text::Key(k, args) if args.is_empty() => self.get(k).to_owned(),
            Text::Key(k, args) => {
                let args: Vec<String> = args.iter().map(|a| self.text(a)).collect();
                fill(self.get(k), &args)
            }
        }
    }

    /// 받은 값은 숨은 글자를 드러낸다.
    pub fn line(&self, t: &Told) -> Line {
        let shown = |t: &Text| match t {
            Text::Raw(s) => visible::name_plain(s),
            words => self.text(words),
        };
        let given = t.given.iter().map(|g| match g {
            Given::Got(from, text) => Beside {
                from: from.map(|k| self.get(k).to_owned()),
                text: visible::name_plain(text),
                run: false,
            },
            Given::Run(t) | Given::Word(t) => Beside {
                from: None,
                text: shown(t),
                run: matches!(g, Given::Run(_)),
            },
        });
        Line {
            text: self.text(&t.text),
            given: given.collect(),
            guide: false,
        }
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.table.keys().map(String::as_str)
    }
}

/// `%@`·`%ld`(차례대로)와 `%1$@`(번호)를 채운다. 인자 안의 `%` 는 다시 해석하지 않는다.
fn fill(format: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(format.len());
    let mut rest = format;
    let mut next = 0;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let spec = &rest[i + 1..];
        let digits = spec.bytes().take_while(u8::is_ascii_digit).count();
        let (index, tail) = match spec[digits..].strip_prefix('$') {
            Some(t) if digits > 0 => (spec[..digits].parse::<usize>().ok(), t),
            _ => (None, spec),
        };
        let Some(tail) = tail.strip_prefix('@').or_else(|| tail.strip_prefix("ld")) else {
            out.push('%');
            rest = spec;
            continue;
        };
        let at = index.map_or(next, |n| n.saturating_sub(1));
        if index.is_none() {
            next += 1;
        }
        out.push_str(args.get(at).map_or("", String::as_str));
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// Apple `.strings` — `"키" = "값";` 과 주석만. 표는 저장소 안의 것이라 깨진 줄은 건너뛰고, 시험이 개수로 잡는다.
fn parse(src: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut it = src.char_indices().peekable();
    let mut key: Option<String> = None;
    while let Some((i, c)) = it.next() {
        match c {
            '/' if src[i..].starts_with("/*") => {
                let end = src[i..].find("*/").map_or(src.len(), |e| i + e + 2);
                while it.next_if(|(j, _)| *j < end).is_some() {}
            }
            '"' => {
                let mut s = String::new();
                while let Some((_, c)) = it.next() {
                    match c {
                        '"' => break,
                        '\\' => match it.next() {
                            Some((_, 'n')) => s.push('\n'),
                            Some((_, 't')) => s.push('\t'),
                            Some((_, e)) => s.push(e),
                            None => break,
                        },
                        c => s.push(c),
                    }
                }
                match key.take() {
                    None => key = Some(s),
                    Some(k) => out.push((k, s)),
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Lang, Strings, Text, fill, parse};

    #[test]
    fn language_follows_the_order_of_the_os_list() {
        assert_eq!(Lang::pick(["ko-KR", "en-US"]), Lang::Ko);
        assert_eq!(Lang::pick(["fr-FR", "de-AT", "ko-KR", "en-US"]), Lang::Ko);
        assert_eq!(Lang::pick(["en_US.UTF-8"]), Lang::En);
        for other in ["zh-Hant-TW", "ja", "de-DE", "fr", "eng", "kok"] {
            assert_eq!(Lang::pick([other]), Lang::En, "{other}");
        }
        assert_eq!(Lang::pick(Vec::<String>::new()), Lang::En);
    }

    #[test]
    fn placeholders_are_filled_once() {
        let a = ["%@".to_owned(), "둘".to_owned()];
        assert_eq!(fill("가 %@ 나 %@", &a), "가 %@ 나 둘");
        assert_eq!(fill("%2$@-%1$@", &a), "둘-%@");
        assert_eq!(fill("%ld개 50% 100%", &a), "%@개 50% 100%");
        assert_eq!(fill("%@ %@ %@", &a), "%@ 둘 ");
    }

    #[test]
    fn the_table_format_is_read() {
        let got = parse("/* \"x\" = \"y\"; */\n\"a.b\" = \"줄\\n\\\"둘\\\"\";\n\"c\"=\"\";");
        assert_eq!(
            got,
            [
                ("a.b".to_owned(), "줄\n\"둘\"".to_owned()),
                ("c".to_owned(), String::new())
            ]
        );
    }

    #[test]
    fn nested_text_is_translated() {
        let ko = Strings::new(Lang::Ko);
        let t = Text::Key(
            "notify.question.bodyAbout",
            vec![Text::key("notify.question.modelSwitch")],
        );
        assert_eq!(
            ko.text(&t),
            "답을 기다립니다: 배정한 모델을 지금 쓸 수 없어요\n눌러서 웹에서 답하세요."
        );
        assert_eq!(ko.text(&Text::Raw("%@".into())), "%@");
        assert_eq!(ko.get("없는.키"), "없는.키");
    }
}
